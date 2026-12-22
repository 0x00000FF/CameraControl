//! Timestamp and camera name burned into NV12. The timestamp is evidence, so
//! anything that cannot be drawn in full is an error.
use anyhow::{Context, Result, anyhow, ensure};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use std::{collections::HashMap, fmt::Write};
use tracing::warn;

/// Noto Sans Mono CJK KR Bold, SIL OFL 1.1 (assets/NotoSansMonoCJK-OFL.txt),
/// cut down to Latin, all Hangul syllables, kana and the common kanji.
const FONT: &[u8] = include_bytes!("../assets/NotoSansMonoCJKkr-Bold-subset.otf");
const WHITE: u16 = 235;
const MIN_PX: f32 = 12.0;

struct Glyph {
    width: usize,
    height: usize,
    /// Offset of the bitmap from the pen position and the top of the line.
    left: i32,
    top: i32,
    advance: usize,
    coverage: Vec<u8>,
}

pub struct Overlay {
    glyphs: HashMap<char, Glyph>,
    tz: Tz,
    name: String,
    text: String,
    line_height: usize,
    pad: usize,
}

impl Overlay {
    /// Fails only if the picture is too small for a timestamp. A name that is
    /// too long is shortened; characters without a glyph become boxes.
    pub fn new(name: &str, tz: Tz, width: u32, height: u32) -> Result<Self> {
        let font = fontdue::Font::from_bytes(FONT, fontdue::FontSettings::default())
            .map_err(|e| anyhow!("overlay font: {e}"))?;
        for c in name.chars().filter(|&c| font.lookup_glyph_index(c) == 0) {
            warn!("the overlay font has no glyph for {c:?} in the camera name, showing a box");
        }
        let mut name = name.to_owned();
        let mut px = (height as f32 / 38.0).max(16.0);
        loop {
            let o = Self::at_size(&font, &name, tz, px);
            let widest = format!("0000-00-00 00:00:00.000 WWWWW  {name}  #0000000000");
            if o.box_width(&widest)? <= width as usize && o.box_height() <= height as usize {
                return Ok(o);
            }
            if px > MIN_PX {
                px = (px - 1.0).max(MIN_PX);
                continue;
            }
            ensure!(
                name.pop().is_some(),
                "a {width}x{height} picture is too small for the timestamp"
            );
            if name.pop().is_some() {
                name.push('…');
            }
            warn!("camera name is too long for the picture, shortened to {name:?}");
        }
    }

    /// Digits, Latin letters and punctuation take one cell, CJK two.
    fn at_size(font: &fontdue::Font, name: &str, tz: Tz, px: f32) -> Self {
        let cell = (px / 2.0).ceil() as usize;
        let baseline = px * 0.92;
        // ASCII covers the date, the number and every zone abbreviation.
        let glyphs = (' '..='~')
            .chain(name.chars())
            .map(|c| {
                if font.lookup_glyph_index(c) == 0 {
                    return (c, replacement_box(cell, px));
                }
                let (m, coverage) = font.rasterize(c, px);
                let advance = if m.advance_width > px * 0.75 {
                    2 * cell
                } else {
                    cell
                };
                let glyph = Glyph {
                    width: m.width,
                    height: m.height,
                    left: m.xmin + (advance as f32 - m.advance_width) as i32 / 2,
                    top: (baseline - m.ymin as f32 - m.height as f32).round() as i32,
                    advance,
                    coverage,
                };
                (c, glyph)
            })
            .collect();
        let line_height = (px * 1.15).ceil() as usize;
        Self {
            glyphs,
            tz,
            name: name.to_owned(),
            text: String::new(),
            line_height,
            pad: (px * 0.25) as usize,
        }
    }

    fn box_width(&self, text: &str) -> Result<usize> {
        let mut width = 2 * self.pad;
        for c in text.chars() {
            width += self
                .glyphs
                .get(&c)
                .with_context(|| format!("no overlay glyph for {c:?}"))?
                .advance;
        }
        Ok(width.next_multiple_of(2))
    }

    fn box_height(&self) -> usize {
        (self.line_height + 2 * self.pad).next_multiple_of(2)
    }

    /// Draws into the top-left corner; touches only the text box.
    pub fn draw(
        &mut self,
        nv12: &mut [u8],
        width: u32,
        height: u32,
        at: DateTime<Utc>,
        seq: u64,
    ) -> Result<()> {
        self.text.clear();
        let local = at.with_timezone(&self.tz);
        write!(
            self.text,
            "{}  {}  #{seq}",
            local.format("%Y-%m-%d %H:%M:%S%.3f %Z"),
            self.name
        )?;

        let (w, h) = (width as usize, height as usize);
        let (box_w, box_h) = (self.box_width(&self.text)?, self.box_height());
        ensure!(
            box_w <= w && box_h <= h && nv12.len() == w * h * 3 / 2,
            "timestamp does not fit a {w}x{h} frame"
        );
        let (luma, chroma) = nv12.split_at_mut(w * h);

        // A darkened, desaturated plate keeps white text readable anywhere.
        for row in luma.chunks_exact_mut(w).take(box_h) {
            for y in &mut row[..box_w] {
                *y = 16 + (y.saturating_sub(16) >> 2);
            }
        }
        for row in chroma.chunks_exact_mut(w).take(box_h / 2) {
            for c in &mut row[..box_w] {
                *c = 96 + (*c >> 2);
            }
        }

        let mut pen = self.pad as i32;
        for glyph in self.text.chars().filter_map(|c| self.glyphs.get(&c)) {
            for (gy, line) in glyph
                .coverage
                .chunks_exact(glyph.width.max(1))
                .take(glyph.height)
                .enumerate()
            {
                let y = self.pad as i32 + glyph.top + gy as i32;
                if !(0..box_h as i32).contains(&y) {
                    continue;
                }
                let row = &mut luma[y as usize * w..][..box_w];
                for (gx, &alpha) in line.iter().enumerate() {
                    let x = pen + glyph.left + gx as i32;
                    if let Some(p) = usize::try_from(x).ok().and_then(|x| row.get_mut(x)) {
                        let old = *p as u16;
                        *p = (old + WHITE.saturating_sub(old) * alpha as u16 / 255) as u8;
                    }
                }
            }
            pen += glyph.advance as i32;
        }
        Ok(())
    }
}

/// An outlined square two cells wide, for characters the font lacks.
fn replacement_box(cell: usize, px: f32) -> Glyph {
    let side = 2 * cell - 4;
    let edge = (px / 12.0).ceil() as usize;
    let inside = edge..side - edge;
    let coverage = (0..side * side)
        .map(|i| {
            if inside.contains(&(i % side)) && inside.contains(&(i / side)) {
                0
            } else {
                255
            }
        })
        .collect();
    Glyph {
        width: side,
        height: side,
        left: 2,
        top: (px * 0.95) as i32 - side as i32,
        advance: 2 * cell,
        coverage,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_in_camera_timezone_with_contrast() {
        for background in [16u8, 235] {
            let mut o = Overlay::new("현관 CAM", chrono_tz::Asia::Seoul, 1280, 720).unwrap();
            let mut f = vec![background; 1280 * 720 * 3 / 2];
            let at = DateTime::from_timestamp_millis(1_766_404_983_042).unwrap();
            o.draw(&mut f, 1280, 720, at, 7).unwrap();
            assert_eq!(o.text, "2025-12-22 21:03:03.042 KST  현관 CAM  #7");
            let plate = &f[..1280 * 20];
            assert!(plate.iter().any(|&y| y > 220));
            assert!(plate.iter().filter(|&&y| y < 90).count() > 1000);
            // Nothing below the plate changes.
            assert!(f[1280 * 60..1280 * 720].iter().all(|&y| y == background));
        }
    }

    #[test]
    fn covers_korean_and_japanese() {
        let font = fontdue::Font::from_bytes(FONT, fontdue::FontSettings::default()).unwrap();
        let samples = "뷁정문현관玄関入口出口駐車場カメラひらがなー々・（１）";
        for c in ('가'..='힣')
            .chain('ぁ'..='ん')
            .chain('ァ'..='ヶ')
            .chain(' '..='~')
            .chain(samples.chars())
        {
            assert_ne!(font.lookup_glyph_index(c), 0, "{c}");
        }
    }

    #[test]
    fn unknown_characters_become_boxes() {
        let mut o = Overlay::new("CAM \u{1F6AA}\n", chrono_tz::UTC, 1280, 720).unwrap();
        let door = &o.glyphs[&'\u{1F6AA}'];
        assert_eq!(door.advance, 2 * o.glyphs[&'0'].advance);
        assert!(door.coverage.contains(&255) && door.coverage.contains(&0));
        o.draw(&mut vec![0; 1280 * 720 * 3 / 2], 1280, 720, Utc::now(), 1)
            .unwrap();
    }

    #[test]
    fn long_names_shrink_then_shorten() {
        for name in ["정문 카메라 ".repeat(5), "玄関".repeat(100)] {
            let mut o = Overlay::new(&name, chrono_tz::UTC, 1280, 720).unwrap();
            assert!(o.name == name || o.name.ends_with('…'));
            o.draw(
                &mut vec![0; 1280 * 720 * 3 / 2],
                1280,
                720,
                Utc::now(),
                4_000_000_000,
            )
            .unwrap();
        }
    }

    #[test]
    fn refuses_a_picture_without_room() {
        assert!(Overlay::new("CAM", chrono_tz::UTC, 64, 48).is_err());
        let mut o = Overlay::new("CAM", chrono_tz::UTC, 1280, 720).unwrap();
        assert!(
            o.draw(&mut vec![0; 320 * 240 * 3 / 2], 320, 240, Utc::now(), 1)
                .is_err()
        );
    }
}
