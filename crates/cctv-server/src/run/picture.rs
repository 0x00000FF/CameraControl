//! Pictures from camera frames and uploads.
use anyhow::{Result, ensure};
use cctv_core::Frame;
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage, codecs::jpeg::JpegEncoder,
};
use std::io::Cursor;

pub const PREVIEW_WIDTH: u32 = 320;
/// Uploads: more than any phone delivers, less than a decompression bomb.
const MAX_SIDE: u32 = 12_000;
const MAX_PIXELS: u64 = 60_000_000;
/// Larger ones are reduced; recognition gains nothing beyond.
const WORK_SIDE: u32 = 2560;

/// Limited-range BT.601 NV12 to JPEG, reduced to `width` by averaging.
pub fn frame_jpeg(f: &Frame, width: u32, quality: u8) -> Result<Vec<u8>> {
    let (w, h) = (f.width as usize, f.height as usize);
    ensure!(
        w > 1 && h > 1 && f.nv12.len() >= w * h * 3 / 2,
        "incomplete frame"
    );
    let out_w = (width as usize).min(w);
    let out_h = (h * out_w / w).max(1);
    let (luma, chroma) = f.nv12.split_at(w * h);
    let mut rgb = Vec::with_capacity(out_w * out_h * 3);
    for y in 0..out_h {
        let (y0, y1) = (y * h / out_h, ((y + 1) * h / out_h).max(y * h / out_h + 1));
        for x in 0..out_w {
            let (x0, x1) = (x * w / out_w, ((x + 1) * w / out_w).max(x * w / out_w + 1));
            let sum: u32 = (y0..y1)
                .map(|r| {
                    luma[r * w + x0..r * w + x1]
                        .iter()
                        .map(|v| *v as u32)
                        .sum::<u32>()
                })
                .sum();
            let l = 1.164 * (sum as f32 / ((y1 - y0) * (x1 - x0)) as f32 - 16.0);
            let c = (y0 + y1) / 4 * w + (x0 + x1) / 4 * 2;
            let c = c.min(chroma.len() - 2);
            let (u, v) = (chroma[c] as f32 - 128.0, chroma[c + 1] as f32 - 128.0);
            // Casts saturate.
            rgb.extend([
                (l + 1.596 * v) as u8,
                (l - 0.392 * u - 0.813 * v) as u8,
                (l + 2.017 * u) as u8,
            ]);
        }
    }
    let mut out = vec![];
    JpegEncoder::new_with_quality(&mut out, quality).encode(
        &rgb,
        out_w as u32,
        out_h as u32,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

/// Checks an upload and returns it upright, reduced and as JPEG, free of
/// metadata. The size is judged before anything is decoded.
pub fn normalize_upload(data: &[u8]) -> Result<Vec<u8>> {
    let mut r = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    ensure!(
        matches!(
            r.format(),
            Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)
        ),
        "unsupported format"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_PIXELS * 4);
    r.limits(limits);
    let mut d = r.into_decoder()?;
    let (w, h) = d.dimensions();
    ensure!(u64::from(w) * u64::from(h) <= MAX_PIXELS, "too many pixels");
    let turn = d.orientation()?;
    let mut img = DynamicImage::from_decoder(d)?;
    if w.max(h) > WORK_SIDE {
        img = img.resize(WORK_SIDE, WORK_SIDE, image::imageops::FilterType::Triangle);
    }
    img.apply_orientation(turn);
    encode(&img.into_rgb8(), 95)
}

pub fn encode(img: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = vec![];
    img.write_with_encoder(JpegEncoder::new_with_quality(&mut out, quality))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_colours_and_size() {
        let (w, h) = (640usize, 360usize);
        let mut nv12 = vec![81u8; w * h];
        nv12.extend([90u8, 240].repeat(w * h / 4)); // red
        let f = Frame {
            seq: 0,
            captured_at: Default::default(),
            width: w as u32,
            height: h as u32,
            nv12,
        };
        for (width, size) in [(320, (320, 180)), (9999, (640, 360))] {
            let img = image::load_from_memory(&frame_jpeg(&f, width, 90).unwrap())
                .unwrap()
                .into_rgb8();
            assert_eq!(img.dimensions(), size);
            let p = img.get_pixel(5, 5).0;
            assert!(p[0] > 240 && p[1] < 15 && p[2] < 15, "{p:?}");
        }
        let short = Frame {
            nv12: vec![0; 10],
            ..f
        };
        assert!(frame_jpeg(&short, 320, 90).is_err());
    }

    #[test]
    fn refuses_bombs_and_junk() {
        assert!(normalize_upload(b"junk").is_err());
        assert!(normalize_upload(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").is_err());
        // A PNG header that claims 50000 x 50000.
        let mut png = vec![];
        RgbImage::new(4, 4)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        assert!(normalize_upload(&png).is_ok());
        png[16..20].copy_from_slice(&50_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&50_000u32.to_be_bytes());
        assert!(normalize_upload(&png).is_err());
    }
}
