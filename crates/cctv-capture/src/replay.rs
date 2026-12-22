//! Plays video files through the capture pipeline in place of the camera, for
//! tests and crates/cctv-bench only: behind a feature the server does not
//! enable, and no setting leads here.
//!
//! From the decoded picture on, everything is the code the camera uses: motion,
//! timestamp, encoder, recorder and live feed.
use crate::{Capture, CaptureHandle, Source, overlay::Overlay, start_with};
use anyhow::{Context, Result, ensure};
use cctv_core::{Config, Frame, MotionState, SegmentClosed};
use chrono::{DateTime, Utc};
use std::{
    ffi::OsString,
    io::{ErrorKind, Read},
    process::{Child, Command, Stdio},
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    /// Frames come at the camera's rate and are dropped if nobody keeps up.
    RealTime,
    /// As fast as the encoder and `on_frame` take them; nothing is dropped.
    Fast,
}

/// Called on the capture thread with every published frame.
pub type OnFrame = Box<dyn FnMut(&Arc<Frame>, &MotionState) + Send>;

pub struct Replay {
    /// ffmpeg input arguments, ending with `-i <file>`.
    pub input: Vec<OsString>,
    /// Filters before the picture is scaled to the camera size.
    pub filter: Option<String>,
    pub pace: Pace,
    /// Wall-clock time of the first frame.
    pub start_at: DateTime<Utc>,
    /// Steps of the wall clock: seconds into the clip, and by how much.
    pub clock_steps: Vec<(f64, chrono::TimeDelta)>,
    /// Frames, counted from 0, that are lost before they reach the pipeline.
    pub lose: Option<Box<dyn FnMut(u64) -> bool + Send>>,
    pub on_frame: Option<OnFrame>,
}

pub struct Player {
    replay: Replay,
    played: bool,
}

/// Like [`crate::start`], with a file as the camera. `cfg.camera` gives the
/// size and rate; the device is ignored. Ends by itself after the last frame.
pub fn start(
    cfg: &Config,
    replay: Replay,
    segments: mpsc::Sender<SegmentClosed>,
    cancel: CancellationToken,
) -> Result<CaptureHandle> {
    start_with(
        cfg,
        Source::Replay(Box::new(Player {
            replay,
            played: false,
        })),
        segments,
        cancel,
    )
}

struct Decoder(Child);
impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Capture {
    /// The whole clip. `Ok` at its end or when cancelled.
    pub(crate) fn stream_replay(&mut self) -> Result<()> {
        let (width, height, fps) = (
            self.cfg.camera.width,
            self.cfg.camera.height,
            self.cfg.camera.fps,
        );
        #[allow(irrefutable_let_patterns)]
        let Source::Replay(player) = &mut self.source else {
            unreachable!()
        };
        // Playing it again after an error would log everybody twice.
        ensure!(
            !std::mem::replace(&mut player.played, true),
            "the clip was already played"
        );
        let r = &player.replay;
        let filter = r.filter.iter().map(|f| format!("{f},")).collect::<String>();
        // The range and matrix that the camera's JPEG decoder delivers.
        let filter = format!(
            "{filter}scale={width}:{height}:flags=area:out_range=tv:out_color_matrix=bt601,format=nv12"
        );
        let mut child = Command::new(&self.cfg.encoder.ffmpeg)
            .args(["-hide_banner", "-nostdin", "-loglevel", "error"])
            .args(&r.input)
            .args([
                "-an",
                "-vf",
                &filter,
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map(Decoder)
            .context("starting ffmpeg to decode the clip")?;
        let mut pixels = child.0.stdout.take().context("no stdout")?;
        let (pace, start_us) = (r.pace, r.start_at.timestamp_micros());
        let mut steps = r.clock_steps.clone();
        steps.sort_by(|a, b| a.0.total_cmp(&b.0));

        let began = Instant::now();
        // Any origin serves; far from zero, as on a machine that has been up.
        let mono_0 = 1_000_000_000i64;
        self.last_us = mono_0;
        for n in 0u64.. {
            if self.cancel.is_cancelled() {
                return Ok(());
            }
            let at_us = (n as i128 * 1_000_000 / i128::from(fps)) as i64;
            let mut end = false;
            let step: i64 = steps
                .iter()
                .take_while(|s| s.0 * 1e6 <= at_us as f64)
                .filter_map(|s| s.1.num_microseconds())
                .sum();
            #[allow(irrefutable_let_patterns)]
            let Source::Replay(player) = &mut self.source else {
                unreachable!()
            };
            if player.replay.lose.as_mut().is_some_and(|f| f(n)) {
                let mut skipped = vec![0; (width * height * 3 / 2) as usize];
                if !fill(&mut pixels, &mut skipped)? {
                    return Ok(());
                }
                self.seq += 1;
                self.shared.dropped.fetch_add(1, Relaxed);
                continue;
            }
            if pace == Pace::RealTime {
                thread::sleep(
                    (began + Duration::from_micros(at_us as u64))
                        .saturating_duration_since(Instant::now()),
                );
            }
            self.seq += 1;
            let done = self.publish(mono_0 + at_us, start_us - mono_0 + step, |_, nv12| {
                nv12.resize((width * height * 3 / 2) as usize, 0);
                end = !fill(&mut pixels, nv12)?;
                ensure!(!end, "end of clip");
                Ok((width, height))
            });
            if end {
                return Ok(());
            }
            done?;
            self.stats.online = true;
            self.publish_stats();
        }
        Ok(())
    }

    /// False when frames must not be dropped.
    pub(crate) fn hand_to_replay(&mut self, frame: &Arc<Frame>, motion: &MotionState) -> bool {
        #[allow(irrefutable_let_patterns)]
        let Source::Replay(player) = &mut self.source else {
            return true;
        };
        if let Some(f) = &mut player.replay.on_frame {
            f(frame, motion);
        }
        player.replay.pace == Pace::RealTime
    }
}

/// False at a clean end of the stream.
fn fill(from: &mut impl Read, buf: &mut [u8]) -> Result<bool> {
    let mut have = 0;
    while have < buf.len() {
        match from.read(&mut buf[have..]) {
            Ok(0) => return Ok(false),
            Ok(n) => have += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e).context("reading the decoded clip"),
        }
    }
    Ok(true)
}

/// Reads which of several timestamps is burned into a picture, by drawing each
/// of them and comparing. Returns its index and the correlation, 0 to 1.
pub struct TimestampReader {
    overlay: Overlay,
    width: u32,
    height: u32,
}

impl TimestampReader {
    pub fn new(cfg: &Config) -> Result<Self> {
        let c = &cfg.camera;
        Ok(Self {
            overlay: Overlay::new(&c.name, c.timezone, c.width, c.height)?,
            width: c.width,
            height: c.height,
        })
    }

    pub fn best(
        &mut self,
        luma: &[u8],
        candidates: &[(DateTime<Utc>, u64)],
    ) -> Result<Option<(usize, f32)>> {
        let (w, h) = (self.width as usize, self.height as usize);
        ensure!(luma.len() >= w * h, "picture has the wrong size");
        let mut best = None;
        for (i, (at, seq)) in candidates.iter().enumerate() {
            let mut drawn = vec![16u8; w * h * 3 / 2];
            self.overlay
                .draw(&mut drawn, self.width, self.height, *at, *seq)?;
            let rows = drawn[..w * h]
                .chunks_exact(w)
                .rposition(|r| r.iter().any(|&p| p > 40))
                .unwrap_or(0)
                + 1;
            let cols = (0..w)
                .rev()
                .find(|&x| (0..rows).any(|y| drawn[y * w + x] > 40))
                .unwrap_or(0)
                + 1;
            let (mut n, mut a, mut b, mut aa, mut bb, mut ab) =
                (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
            for y in 0..rows {
                for x in 0..cols {
                    let (p, q) = (f64::from(drawn[y * w + x]), f64::from(luma[y * w + x]));
                    (n, a, b, aa, bb, ab) =
                        (n + 1.0, a + p, b + q, aa + p * p, bb + q * q, ab + p * q);
                }
            }
            let r =
                ((n * ab - a * b) / ((n * aa - a * a) * (n * bb - b * b)).max(1e-9).sqrt()) as f32;
            if best.is_none_or(|(_, s)| r > s) {
                best = Some((i, r));
            }
        }
        Ok(best)
    }
}
