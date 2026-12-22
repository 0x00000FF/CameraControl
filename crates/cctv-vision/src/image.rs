//! Pixel work: NV12 to BGR, resampling, tensors, JPEG.
use anyhow::{Context, Result, ensure};
use cctv_core::Frame;
use image::{ExtendedColorType, ImageDecoder, ImageReader, codecs::jpeg::JpegEncoder};
use std::io::Cursor;

use crate::geom::Rect;

/// Largest side accepted from an uploaded image.
const MAX_UPLOAD_SIDE: u32 = 12_000;

/// Packed 8-bit image in OpenCV channel order.
#[derive(Debug, Clone, PartialEq)]
pub struct Bgr {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl Bgr {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            data: vec![0; w * h * 3],
        }
    }

    /// Decodes JPEG, PNG or WebP and applies the EXIF orientation that phone
    /// photos depend on.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_UPLOAD_SIDE);
        limits.max_image_height = Some(MAX_UPLOAD_SIDE);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().context("unsupported image")?;
        let orientation = decoder.orientation()?;
        let mut img = image::DynamicImage::from_decoder(decoder).context("decoding image")?;
        img.apply_orientation(orientation);
        let rgb = img.into_rgb8();
        let (w, h) = (rgb.width() as usize, rgb.height() as usize);
        let mut data = rgb.into_raw();
        data.as_chunks_mut::<3>()
            .0
            .iter_mut()
            .for_each(|p| p.swap(0, 2));
        Ok(Self { w, h, data })
    }

    pub fn encode_jpeg(&self, quality: u8) -> Result<Vec<u8>> {
        let mut rgb = self.data.clone();
        rgb.as_chunks_mut::<3>()
            .0
            .iter_mut()
            .for_each(|p| p.swap(0, 2));
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, quality).encode(
            &rgb,
            self.w as u32,
            self.h as u32,
            ExtendedColorType::Rgb8,
        )?;
        Ok(out)
    }

    fn px(&self, x: usize, y: usize) -> [i32; 3] {
        let i = (y * self.w + x) * 3;
        [
            self.data[i] as i32,
            self.data[i + 1] as i32,
            self.data[i + 2] as i32,
        ]
    }

    /// Bilinear sample; `border` outside pixels are zero as in warpAffine.
    pub fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let mut out = [0.0; 3];
        for (dy, wy) in [(0, 1.0 - fy), (1, fy)] {
            for (dx, wx) in [(0, 1.0 - fx), (1, fx)] {
                let (xi, yi) = (x0 + dx, y0 + dy);
                if xi < 0 || yi < 0 || xi >= self.w as i64 || yi >= self.h as i64 {
                    continue;
                }
                let p = self.px(xi as usize, yi as usize);
                for c in 0..3 {
                    out[c] += p[c] as f32 * wx * wy;
                }
            }
        }
        out
    }

    /// Resize, averaging samples when shrinking so detail does not alias.
    pub fn resize(&self, w: usize, h: usize) -> Bgr {
        if (w, h) == (self.w, self.h) {
            return self.clone();
        }
        let (sx, sy) = (self.w as f32 / w as f32, self.h as f32 / h as f32);
        let n = (sx.max(sy).floor() as usize).clamp(1, 8);
        let mut out = Bgr::new(w, h);
        let max = ((self.w - 1) as f32, (self.h - 1) as f32);
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 3];
                for j in 0..n {
                    let v = (y as f32 + (j as f32 + 0.5) / n as f32) * sy - 0.5;
                    for i in 0..n {
                        let u = (x as f32 + (i as f32 + 0.5) / n as f32) * sx - 0.5;
                        let p = self.sample(u.clamp(0.0, max.0), v.clamp(0.0, max.1));
                        (0..3).for_each(|c| acc[c] += p[c]);
                    }
                }
                let o = (y * w + x) * 3;
                (0..3).for_each(|c| out.data[o + c] = (acc[c] / (n * n) as f32).round() as u8);
            }
        }
        out
    }

    /// Crop, clipped to the image.
    pub fn crop(&self, r: Rect) -> Bgr {
        let (x0, y0, w, h) = pixel_bounds(r, self.w, self.h);
        let mut out = Bgr::new(w, h);
        for y in 0..h {
            let s = ((y0 + y) * self.w + x0) * 3;
            out.data[y * w * 3..(y + 1) * w * 3].copy_from_slice(&self.data[s..s + w * 3]);
        }
        out
    }

    /// Planar float tensor of `w` by `h`, image at the top left.
    pub fn to_tensor(&self, (w, h): (usize, usize), pad: f32, rgb: bool) -> Vec<f32> {
        let plane = w * h;
        let mut out = vec![pad; plane * 3];
        for c in 0..3 {
            let src_c = if rgb { 2 - c } else { c };
            for y in 0..self.h.min(h) {
                let row = &self.data[y * self.w * 3..(y + 1) * self.w * 3];
                let dst = &mut out[c * plane + y * w..][..self.w.min(w)];
                for (d, s) in dst.iter_mut().zip(row.as_chunks::<3>().0.iter()) {
                    *d = f32::from(s[src_c]);
                }
            }
        }
        out
    }
}

/// Integer bounds of `r` in a `w` by `h` image, at least one pixel.
fn pixel_bounds(r: Rect, w: usize, h: usize) -> (usize, usize, usize, usize) {
    let c = r.clip(w as f32, h as f32);
    let x0 = (c.x.floor() as usize).min(w - 1);
    let y0 = (c.y.floor() as usize).min(h - 1);
    let x1 = (c.right().ceil() as usize).clamp(x0 + 1, w);
    let y1 = (c.bottom().ceil() as usize).clamp(y0 + 1, h);
    (x0, y0, x1 - x0, y1 - y0)
}

pub fn check_frame(f: &Frame) -> Result<()> {
    let (w, h) = (f.width as usize, f.height as usize);
    ensure!(
        w >= 2 && h >= 2 && w % 2 == 0 && h % 2 == 0,
        "bad frame size {w}x{h}"
    );
    ensure!(
        f.nv12.len() >= w * h * 3 / 2,
        "short NV12 buffer: {} bytes for {w}x{h}",
        f.nv12.len()
    );
    Ok(())
}

/// Limited-range BT.601, 16-bit fixed point.
#[inline]
fn yuv_to_bgr(y: i32, u: i32, v: i32) -> [u8; 3] {
    let y = (y - 16) * 76309 + 32768;
    let (u, v) = (u - 128, v - 128);
    [
        ((y + 132_201 * u) >> 16).clamp(0, 255) as u8,
        ((y - 25_675 * u - 53_279 * v) >> 16).clamp(0, 255) as u8,
        ((y + 104_597 * v) >> 16).clamp(0, 255) as u8,
    ]
}

/// Converts part of a frame at native resolution. Returns it with the frame
/// position of its top-left pixel.
pub fn frame_region(f: &Frame, r: Rect) -> (Bgr, f32, f32) {
    let (fw, fh) = (f.width as usize, f.height as usize);
    let (x0, y0, w, h) = pixel_bounds(r, fw, fh);
    let mut out = Bgr::new(w, h);
    let (luma, chroma) = f.nv12.split_at(fw * fh);
    for y in 0..h {
        let fy = y0 + y;
        let ys = &luma[fy * fw + x0..][..w];
        let cs = &chroma[fy / 2 * fw..][..fw];
        let row = &mut out.data[y * w * 3..(y + 1) * w * 3];
        for (i, (d, &l)) in row.as_chunks_mut::<3>().0.iter_mut().zip(ys).enumerate() {
            let c = (x0 + i) & !1;
            d.copy_from_slice(&yuv_to_bgr(l.into(), cs[c].into(), cs[c + 1].into()));
        }
    }
    (out, x0 as f32, y0 as f32)
}

pub fn frame_to_bgr(f: &Frame) -> Bgr {
    frame_region(f, Rect::new(0.0, 0.0, f.width as f32, f.height as f32)).0
}

/// Whole frame shrunk to `w` by `h`, bilinear without averaging like the
/// `cv2.resize` the person model was trained with.
pub fn frame_resized(f: &Frame, w: usize, h: usize) -> Bgr {
    let (fw, fh) = (f.width as usize, f.height as usize);
    let (luma, chroma) = f.nv12.split_at(fw * fh);
    let axis = |n: usize, full: usize| -> Vec<(usize, usize, i32)> {
        let s = full as f32 / n as f32;
        (0..n)
            .map(|i| {
                let p = ((i as f32 + 0.5) * s - 0.5).clamp(0.0, (full - 1) as f32);
                let a = p as usize;
                (a, (a + 1).min(full - 1), ((p - a as f32) * 256.0) as i32)
            })
            .collect()
    };
    let (xs, ys) = (axis(w, fw), axis(h, fh));
    let mut out = Bgr::new(w, h);
    for (y, &(ya, yb, fy)) in ys.iter().enumerate() {
        let (ra, rb) = (&luma[ya * fw..][..fw], &luma[yb * fw..][..fw]);
        let cs = &chroma[ya / 2 * fw..][..fw];
        let row = &mut out.data[y * w * 3..(y + 1) * w * 3];
        for (d, &(xa, xb, fx)) in row.as_chunks_mut::<3>().0.iter_mut().zip(&xs) {
            let lerp = |r: &[u8]| i32::from(r[xa]) * (256 - fx) + i32::from(r[xb]) * fx;
            let l = (lerp(ra) * (256 - fy) + lerp(rb) * fy + 32768) >> 16;
            let c = xa & !1;
            d.copy_from_slice(&yuv_to_bgr(l, cs[c].into(), cs[c + 1].into()));
        }
    }
    out
}

/// Inverse of the conversion above; used to build synthetic frames.
pub fn bgr_to_nv12(img: &Bgr) -> Vec<u8> {
    let (w, h) = (img.w & !1, img.h & !1);
    let mut out = vec![0u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            let [b, g, r] = img.px(x, y);
            out[y * w + x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
            if x % 2 == 0 && y % 2 == 0 {
                let mut s = [0; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = img.px(x + dx, y + dy);
                    (0..3).for_each(|c| s[c] += p[c]);
                }
                let [b, g, r] = s.map(|v| v / 4);
                let i = w * h + y / 2 * w + x;
                out[i] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
                out[i + 1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(img: &Bgr) -> Frame {
        Frame {
            seq: 1,
            captured_at: Default::default(),
            width: img.w as u32,
            height: img.h as u32,
            nv12: bgr_to_nv12(img),
        }
    }

    #[test]
    fn nv12_round_trip_keeps_colour() {
        for colour in [
            [0u8, 0, 255],
            [0, 255, 0],
            [255, 0, 0],
            [255, 255, 255],
            [0, 0, 0],
            [30, 90, 200],
        ] {
            let mut img = Bgr::new(8, 8);
            img.data
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .for_each(|p| p.copy_from_slice(&colour));
            for back in [
                frame_to_bgr(&frame(&img)),
                frame_resized(&frame(&img), 4, 4),
            ] {
                for (a, b) in back
                    .data
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .next()
                    .unwrap()
                    .iter()
                    .zip(colour)
                {
                    assert!(
                        (i32::from(*a) - i32::from(b)).abs() <= 4,
                        "{colour:?} became {:?}",
                        &back.data[..3]
                    );
                }
            }
        }
    }

    #[test]
    fn regions_are_clipped_to_the_frame() {
        let f = frame(&Bgr::new(16, 12));
        let (r, x, y) = frame_region(&f, Rect::new(-5.0, 4.0, 100.0, 100.0));
        assert_eq!((r.w, r.h, x, y), (16, 8, 0.0, 4.0));
        let (r, ..) = frame_region(&f, Rect::new(50.0, 50.0, 5.0, 5.0));
        assert_eq!((r.w, r.h), (1, 1));
    }

    #[test]
    fn tensor_is_planar_padded_and_ordered() {
        let img = Bgr {
            w: 1,
            h: 1,
            data: vec![1, 2, 3],
        };
        assert_eq!(
            img.to_tensor((2, 2), 9.0, false),
            [1., 9., 9., 9., 2., 9., 9., 9., 3., 9., 9., 9.]
        );
        assert_eq!(img.to_tensor((1, 1), 9.0, true), [3., 2., 1.]);
    }

    #[test]
    fn short_buffers_are_rejected() {
        let mut f = frame(&Bgr::new(8, 8));
        f.nv12.pop();
        assert!(check_frame(&f).is_err());
    }

    #[test]
    fn phone_photos_are_turned_upright() {
        let mut jpeg = Bgr::new(32, 16).encode_jpeg(90).unwrap();
        let mut exif = b"\xff\xe1\x00\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
        // Orientation = 6: rotate a quarter turn clockwise.
        exif.extend(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
        jpeg.splice(2..2, exif);
        let img = Bgr::decode(&jpeg).unwrap();
        assert_eq!((img.w, img.h), (16, 32));
    }

    #[test]
    fn garbage_upload_is_an_error() {
        assert!(Bgr::decode(b"not an image").is_err());
    }
}
