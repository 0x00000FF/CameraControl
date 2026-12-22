//! Motion detection on 16x16 block means of the luma plane.
//!
//! Averaging 256 pixels removes sensor noise. Exposure and lighting changes
//! are fitted as one gain and offset over the whole picture and removed before
//! blocks are compared with their background.
use cctv_core::NormRect;

const BLOCK: usize = 16;
/// Smallest and largest luma difference that can count as a change.
const MIN_DIFF: f32 = 6.0;
const MAX_DIFF: f32 = 25.0;
/// Nothing is reported this long after start; the picture is still building up.
const BLIND_MS: f32 = 1500.0;
/// Exposure and white balance of a camera settle within this.
const WARMUP_MS: f32 = 3000.0;
/// Motion must last this long, so a single damaged frame does not trigger.
const CONFIRM_MS: f32 = 80.0;
/// A changed block that then holds still this long becomes background:
/// moved objects, and the gap left by someone who had stood still.
const SETTLE_MS: f32 = 4000.0;
/// Above this fraction the whole picture changed: lights switched.
const GLOBAL: f32 = 0.5;
/// How long a whole-picture change may be explained as lighting. A person
/// filling the picture lasts longer and then counts as motion.
const GLOBAL_MS: f32 = 1000.0;
/// Recent brightness change, relative, above which exposure counts as moving.
const EXPOSURE_DRIFT: f32 = 0.05;
/// Blocks this bright are close to clipping and do not follow the exposure.
const CLIPPED: f32 = 215.0;
const MAX_REGIONS: usize = 8;

#[derive(Clone, Copy, Default)]
struct Block {
    background: f32,
    /// Typical deviation from the background while nothing happens.
    noise: f32,
    recent: f32,
    previous: f32,
    still_ms: f32,
}

pub struct Motion {
    threshold: f32,
    hold_ms: f32,
    cols: usize,
    rows: usize,
    blocks: Vec<Block>,
    current: Vec<f32>,
    changed: Vec<bool>,
    scratch: Vec<f32>,
    age_ms: f32,
    above_ms: f32,
    global_ms: f32,
    /// Brightness change over about the last second.
    drift: f32,
    quiet_ms: f32,
    active: bool,
}

pub struct Outcome {
    pub active: bool,
    /// Fraction of blocks changed in this frame.
    pub score: f32,
    /// Boxes around what is moving now; empty while only the hold is running.
    pub regions: Vec<NormRect>,
}

impl Motion {
    pub fn new(threshold: f32, hold_ms: u64) -> Self {
        Self {
            threshold,
            hold_ms: hold_ms as f32,
            cols: 0,
            rows: 0,
            blocks: vec![],
            current: vec![],
            changed: vec![],
            scratch: vec![],
            age_ms: 0.0,
            above_ms: 0.0,
            global_ms: 0.0,
            drift: 0.0,
            quiet_ms: 0.0,
            active: false,
        }
    }

    /// Forget the scene, for example after the camera was reopened.
    pub fn reset(&mut self) {
        *self = Self::new(self.threshold, self.hold_ms as u64);
    }

    pub fn update(&mut self, luma: &[u8], width: u32, height: u32, elapsed_ms: f32) -> Outcome {
        let (w, h) = (width as usize, height as usize);
        let fresh = (self.cols, self.rows) != (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
        if fresh {
            self.reset();
            (self.cols, self.rows) = (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
        }
        // The first frame has no predecessor to measure from.
        let dt = if fresh {
            1.0
        } else {
            elapsed_ms.clamp(1.0, 500.0)
        };
        block_means(luma, w, self.cols, &mut self.current);
        if fresh {
            self.blocks = self
                .current
                .iter()
                .map(|&c| Block {
                    background: c,
                    noise: 1.0,
                    recent: c,
                    previous: c,
                    still_ms: 0.0,
                })
                .collect();
            self.changed = vec![false; self.current.len()];
        }

        let (gain, offset) = self.fit_lighting();
        self.age_ms += dt;

        self.drift = self.drift * (-dt / 1000.0).exp() + gain - 1.0 + offset / 128.0;
        // Tone curves differ from the straight line fitted here, so parts of
        // the picture stay off for a while after exposure moved. During that
        // time only what moves from frame to frame counts, and everything else
        // is taken into the background quickly.
        let exposing = self.drift.abs() > EXPOSURE_DRIFT || self.age_ms < WARMUP_MS;

        let mut raw = std::mem::take(&mut self.changed);
        for ((b, &cur), changed) in self
            .blocks
            .iter_mut()
            .zip(&self.current)
            .zip(raw.iter_mut())
        {
            // What a clipped block hides cannot be predicted, so look again.
            b.background = if exposing && b.background > CLIPPED && cur > CLIPPED * 0.5 {
                cur
            } else {
                (b.background * gain + offset).clamp(16.0, 235.0)
            };
            let diff = (cur - b.background).abs();
            let step = (cur - (b.previous * gain + offset)).abs();
            b.previous = cur;
            let moving = step > (3.0 * b.noise).clamp(3.0, 10.0);
            *changed = diff > (5.0 * b.noise).clamp(MIN_DIFF, MAX_DIFF) && (moving || !exposing);
        }
        let total = raw.len().max(1) as f32;
        let global = raw.iter().filter(|&&c| c).count() as f32 / total > GLOBAL;
        self.global_ms = if global { self.global_ms + dt } else { 0.0 };
        let lighting = global && self.global_ms < GLOBAL_MS;

        for ((b, &cur), &changed) in self.blocks.iter_mut().zip(&self.current).zip(&raw) {
            let still = (cur - b.recent).abs() < (3.0 * b.noise).clamp(2.0, 8.0);
            b.still_ms = if changed && still {
                b.still_ms + dt
            } else {
                0.0
            };
            b.recent += (cur - b.recent) * rate(dt, 300.0);
            let diff = cur - b.background;
            if b.still_ms > SETTLE_MS {
                b.background = b.recent;
                b.still_ms = 0.0;
            } else {
                let tau = match (lighting, changed, exposing) {
                    (true, ..) | (_, false, true) => 200.0,
                    (_, true, _) => 30_000.0,
                    _ => 2_000.0,
                };
                b.background += diff * rate(dt, tau);
            }
            // Learning slowly while changed lets a permanent flicker, such as
            // a screen, stop triggering in the end.
            b.noise += (diff.abs() - b.noise) * rate(dt, if changed { 60_000.0 } else { 3_000.0 });
        }

        // Lone blocks are compression noise; people cover several.
        self.changed.clear();
        for i in 0..raw.len() {
            let keep = raw[i] && self.neighbours(i).filter(|&n| raw[n]).count() >= 2;
            self.changed.push(keep);
        }
        let score = self.changed.iter().filter(|&&c| c).count() as f32 / total;

        let above = score >= self.threshold && self.age_ms > BLIND_MS && !lighting;
        self.above_ms = if above { self.above_ms + dt } else { 0.0 };
        if above && (self.active || self.above_ms >= CONFIRM_MS) {
            self.active = true;
            self.quiet_ms = 0.0;
        } else {
            self.quiet_ms += dt;
            self.active &= self.quiet_ms < self.hold_ms;
        }
        let regions = if self.active && above {
            self.regions(w, h)
        } else {
            vec![]
        };
        Outcome {
            active: self.active,
            score,
            regions,
        }
    }

    /// Robust `current = gain * background + offset`; people are outliers.
    fn fit_lighting(&mut self) -> (f32, f32) {
        let (mut gain, mut offset) = (1.0, 0.0);
        for round in 0..4 {
            self.scratch.clear();
            self.scratch.extend(
                self.blocks
                    .iter()
                    .zip(&self.current)
                    .map(|(b, c)| c - (gain * b.background + offset)),
            );
            let mid = self.scratch.len() / 2;
            if round == 0 {
                offset = *self.scratch.select_nth_unstable_by(mid, f32::total_cmp).1;
                continue;
            }
            self.scratch.iter_mut().for_each(|r| *r = r.abs());
            let spread = *self.scratch.select_nth_unstable_by(mid, f32::total_cmp).1;
            let limit = (3.0 * spread).max(2.0);
            let (mut n, mut sx, mut sy, mut sxx, mut sxy) =
                (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
            for (b, &c) in self.blocks.iter().zip(&self.current) {
                // Clipped blocks do not follow the gain.
                let usable = (20.0..230.0).contains(&b.background) && (20.0..230.0).contains(&c);
                if usable && (c - (gain * b.background + offset)).abs() <= limit {
                    let (x, y) = (b.background as f64, c as f64);
                    n += 1.0;
                    sx += x;
                    sy += y;
                    sxx += x * x;
                    sxy += x * y;
                }
            }
            let det = n * sxx - sx * sx;
            // Too few or too uniform blocks: the offset alone must do.
            if n < self.blocks.len() as f64 * 0.2 || det < n * n * 25.0 {
                return (gain, offset);
            }
            gain = (((n * sxy - sx * sy) / det) as f32).clamp(0.3, 3.0);
            offset = ((sy - gain as f64 * sx) / n) as f32;
        }
        (gain, offset)
    }

    fn neighbours(&self, i: usize) -> impl Iterator<Item = usize> + use<> {
        let (cols, rows) = (self.cols, self.rows);
        let (x, y) = (i % cols, i / cols);
        (y.saturating_sub(1)..=(y + 1).min(rows - 1))
            .flat_map(move |ny| {
                (x.saturating_sub(1)..=(x + 1).min(cols - 1)).map(move |nx| ny * cols + nx)
            })
            .filter(move |&n| n != i)
    }

    /// Bounding boxes of connected changed blocks, largest first.
    fn regions(&self, w: usize, h: usize) -> Vec<NormRect> {
        let mut todo = self.changed.clone();
        let mut found = vec![];
        for start in 0..todo.len() {
            if !std::mem::take(&mut todo[start]) {
                continue;
            }
            let (mut x0, mut y0, mut x1, mut y1, mut size) = (self.cols, self.rows, 0, 0, 0);
            let mut stack = vec![start];
            while let Some(i) = stack.pop() {
                let (x, y) = (i % self.cols, i / self.cols);
                (x0, y0, x1, y1, size) =
                    (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1), size + 1);
                for n in self.neighbours(i) {
                    if std::mem::take(&mut todo[n]) {
                        stack.push(n);
                    }
                }
            }
            found.push((size, x0, y0, x1, y1));
        }
        found.sort_unstable_by(|a, b| b.cmp(a));
        let nx = |b: usize| (b * BLOCK).min(w) as f32 / w as f32;
        let ny = |b: usize| (b * BLOCK).min(h) as f32 / h as f32;
        found
            .into_iter()
            .take(MAX_REGIONS)
            .map(|(_, x0, y0, x1, y1)| NormRect {
                x: nx(x0),
                y: ny(y0),
                w: nx(x1) - nx(x0),
                h: ny(y1) - ny(y0),
            })
            .collect()
    }
}

/// Weight of a new sample in an exponential average with time constant `tau`.
fn rate(dt: f32, tau: f32) -> f32 {
    1.0 - (-dt / tau).exp()
}

fn block_means(luma: &[u8], w: usize, cols: usize, out: &mut Vec<f32>) {
    out.clear();
    let mut sums = vec![0u32; cols];
    for band in luma.chunks(w * BLOCK) {
        sums.fill(0);
        for row in band.chunks_exact(w) {
            for (s, px) in sums.iter_mut().zip(row.chunks(BLOCK)) {
                *s += px.iter().map(|&p| p as u32).sum::<u32>();
            }
        }
        let rows = band.len() / w;
        out.extend(
            sums.iter()
                .enumerate()
                .map(|(x, &s)| s as f32 / (rows * BLOCK.min(w - x * BLOCK)) as f32),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 640;
    const H: usize = 360;
    const DT: f32 = 33.3;

    struct Scene {
        rng: u32,
        motion: Motion,
    }
    impl Scene {
        fn new() -> Self {
            let mut s = Self {
                rng: 1,
                motion: Motion::new(0.004, 3000),
            };
            for _ in 0..90 {
                s.step(|_, _, y| y);
            }
            s
        }
        /// A textured scene with sensor noise of about ±12, then `f`.
        fn step(&mut self, f: impl Fn(usize, usize, f32) -> f32) -> Outcome {
            let mut px = vec![0u8; W * H];
            for y in 0..H {
                for x in 0..W {
                    self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (self.rng >> 24) as f32 / 255.0 * 24.0 - 12.0;
                    let base = 40.0 + ((x / 40) * 37 % 120) as f32 + (y / 60) as f32 * 8.0;
                    px[y * W + x] = (f(x, y, base) + noise).clamp(16.0, 235.0) as u8;
                }
            }
            self.motion.update(&px, W as u32, H as u32, DT)
        }
    }

    #[test]
    fn noise_is_not_motion() {
        let mut s = Scene::new();
        assert!((0..100).all(|_| !s.step(|_, _, y| y).active));
    }

    #[test]
    fn exposure_step_is_not_motion() {
        let mut s = Scene::new();
        assert!((0..60).all(|_| !s.step(|_, _, y| y * 1.3 + 5.0).active));
        assert!((0..60).all(|_| !s.step(|_, _, y| y * 0.7).active));
    }

    #[test]
    fn gradual_light_is_not_motion() {
        let mut s = Scene::new();
        assert!((0..300).all(|i| !s.step(|_, _, y| y * (1.0 + i as f32 / 600.0)).active));
    }

    #[test]
    fn walking_person_is_motion_with_region_then_holds() {
        let mut s = Scene::new();
        let mut last = None;
        for i in 0..60 {
            let left = 100 + i * 4;
            last = Some(s.step(|x, y, v| {
                if (left..left + 60).contains(&x) && y > 150 {
                    25.0
                } else {
                    v
                }
            }));
        }
        let o = last.unwrap();
        assert!(o.active && o.score > 0.02);
        let r = o.regions[0];
        assert!(
            r.x < 0.53 && r.x + r.w > 0.6 && r.y > 0.3 && r.y + r.h > 0.97,
            "{r:?}"
        );
        // hold_ms keeps it on, then it ends.
        assert!((0..60).all(|_| s.step(|_, _, y| y).active));
        assert!(!(0..200).map(|_| s.step(|_, _, y| y)).last().unwrap().active);
    }

    #[test]
    fn person_walking_during_exposure_step_is_seen() {
        let mut s = Scene::new();
        let seen = (0..20).any(|i| {
            let left = 200 + i * 5;
            let o = s.step(|x, y, v| {
                if (left..left + 80).contains(&x) && y > 100 {
                    200.0
                } else {
                    v * 1.3
                }
            });
            o.active && o.score < 0.2
        });
        assert!(seen);
    }

    #[test]
    fn moved_object_becomes_background() {
        let mut s = Scene::new();
        let moved = |x: usize, y: usize, v: f32| {
            if (200..280).contains(&x) && (100..200).contains(&y) {
                220.0
            } else {
                v
            }
        };
        assert!((0..30).map(|_| s.step(moved)).last().unwrap().active);
        assert!(!(0..300).map(|_| s.step(moved)).last().unwrap().active);
    }

    #[test]
    fn single_bad_frame_is_ignored() {
        let mut s = Scene::new();
        assert!(!s.step(|_, y, v| if y > 200 { 128.0 } else { v }).active);
        assert!((0..30).all(|_| !s.step(|_, _, y| y).active));
    }

    /// Prints what the detector makes of real footage, a raw MJPEG file named
    /// by CCTV_MJPEG at 29.6 fps. CCTV_PERSON="contrast height" adds a figure
    /// that walks through every ten seconds, for measuring misses.
    #[test]
    #[ignore = "needs a recording"]
    fn replay() {
        let data = std::fs::read(std::env::var("CCTV_MJPEG").unwrap()).unwrap();
        let person: Vec<f32> = std::env::var("CCTV_PERSON")
            .unwrap_or_default()
            .split(' ')
            .filter_map(|v| v.parse().ok())
            .collect();
        let starts: Vec<usize> = data
            .windows(3)
            .enumerate()
            .filter(|(_, w)| w == b"\xff\xd8\xff")
            .map(|(i, _)| i)
            .chain([data.len()])
            .collect();
        let mut decoder = crate::jpeg::Decoder::default();
        let mut motion = Motion::new(0.004, 3000);
        let (mut nv12, mut was, mut peak) = (vec![], false, 0f32);
        for (n, span) in starts.windows(2).enumerate() {
            let t = n as f32 * 0.03382;
            let Ok((w, h)) = decoder.decode(&data[span[0]..span[1]], &mut nv12) else {
                continue;
            };
            if let [contrast, height] = person[..]
                && t > 10.0
                && t % 10.0 < 3.0
            {
                let (ph, pw) = (
                    (height * h as f32) as usize,
                    (height * h as f32 * 0.35) as usize,
                );
                let left = (t % 10.0 / 3.0 * (w as usize - pw) as f32) as usize;
                for row in nv12
                    .chunks_exact_mut(w as usize)
                    .take(h as usize * 9 / 10)
                    .skip(h as usize * 9 / 10 - ph)
                {
                    row[left..left + pw]
                        .iter_mut()
                        .for_each(|p| *p = (*p as f32 + contrast).clamp(16.0, 235.0) as u8);
                }
            }
            let o = motion.update(&nv12[..(w * h) as usize], w, h, 33.82);
            peak = peak.max(o.score);
            if o.active != was {
                was = o.active;
                println!(
                    "{t:7.2} active={was} score={:.4} {:.2?}",
                    o.score,
                    o.regions.first()
                );
            }
            if n % 15 == 14 {
                println!(
                    "{t:7.2}   peak={peak:.4} drift={:+.3} global={:.0}",
                    motion.drift, motion.global_ms
                );
                peak = 0.0;
            }
        }
    }
}
