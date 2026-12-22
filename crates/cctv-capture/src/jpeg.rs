//! Camera JPEG to limited-range NV12.
use anyhow::{Result, bail, ensure};
use zune_core::{bytestream::ZCursor, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

/// Keeps the chroma scratch planes between frames.
#[derive(Default)]
pub struct Decoder {
    cb: Vec<u8>,
    cr: Vec<u8>,
}

impl Decoder {
    /// Decodes into `nv12`, resizing it as needed, and returns the dimensions.
    /// JPEG samples are full range; the output is limited range (see `Frame`).
    pub fn decode(&mut self, jpeg: &[u8], nv12: &mut Vec<u8>) -> Result<(u32, u32)> {
        // A frame cut short on USB decodes "fine" with a grey bottom, so the
        // end marker is checked first. Some cameras pad with zeros after it.
        let end = jpeg.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        ensure!(
            jpeg[..end].starts_with(&[0xff, 0xd8]),
            "no JPEG start marker"
        );
        ensure!(jpeg[..end].ends_with(&[0xff, 0xd9]), "truncated JPEG");

        let mut dec =
            JpegDecoder::new_with_options(ZCursor::new(&jpeg[..end]), DecoderOptions::new_fast());
        dec.decode_headers()?;
        let mut raw = dec.raw_output();
        let (Some(3), Some(l)) = (raw.num_components(), raw.layout()) else {
            bail!("not a YCbCr JPEG")
        };
        let (w, h, cw, ch) = (l[0].width, l[0].height, l[1].width, l[1].height);
        ensure!(
            w % 2 == 0 && h % 2 == 0 && cw == w / 2 && l[2].width == cw && l[2].height == ch,
            "unsupported chroma layout"
        );
        ensure!(ch == h || ch == h / 2, "unsupported chroma layout");

        nv12.resize(w * h * 3 / 2, 0);
        self.cb.resize(cw * ch, 0);
        self.cr.resize(cw * ch, 0);
        let (luma, chroma) = nv12.split_at_mut(w * h);
        raw.decode_into_planes_strided(
            &mut [&mut *luma, &mut self.cb, &mut self.cr],
            &[w, cw, cw],
        )?;

        for y in luma.iter_mut() {
            *y = luma_limited(*y);
        }
        let rows = ch / (h / 2);
        for (i, out) in chroma.chunks_exact_mut(w).enumerate() {
            let top = i * rows * cw;
            let bottom = top + (rows - 1) * cw;
            interleave(
                [&self.cb[top..top + cw], &self.cb[bottom..bottom + cw]],
                [&self.cr[top..top + cw], &self.cr[bottom..bottom + cw]],
                out,
            );
        }
        Ok((w as u32, h as u32))
    }
}

fn luma_limited(y: u8) -> u8 {
    ((y as u16 * 220) >> 8) as u8 + 16
}

/// Mean of two chroma rows, 0..255 centred on 128 to 16..240.
fn chroma_limited(a: u8, b: u8) -> u8 {
    let mean = (a as u16 + b as u16 + 1) >> 1;
    ((mean * 225 + 31 * 128 + 128) >> 8) as u8
}

fn interleave(cb: [&[u8]; 2], cr: [&[u8]; 2], out: &mut [u8]) {
    let blue = cb[0].iter().zip(cb[1]);
    let red = cr[0].iter().zip(cr[1]);
    for ((o, (b0, b1)), (r0, r1)) in out.as_chunks_mut::<2>().0.iter_mut().zip(blue).zip(red) {
        o[0] = chroma_limited(*b0, *b1);
        o[1] = chroma_limited(*r0, *r1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_mapping_hits_the_limits() {
        assert_eq!([0, 255].map(luma_limited), [16, 235]);
        assert_eq!([0, 128, 255].map(|c| chroma_limited(c, c)), [16, 128, 240]);
    }

    #[test]
    fn rejects_damaged_input() {
        let mut out = Vec::new();
        let mut d = Decoder::default();
        assert!(d.decode(&[], &mut out).is_err());
        assert!(d.decode(&[0xff, 0xd8, 1, 2, 3], &mut out).is_err());
        assert!(d.decode(&[0xff, 0xd8, 0xff, 0xd9], &mut out).is_err());
    }
}
