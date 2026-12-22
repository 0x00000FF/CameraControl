//! Turns encoded fragments into recording files.
//!
//! Every fragment holds one frame. While idle, the last GOPs stay in memory;
//! motion writes them out first. Recording starts and stops only on keyframes,
//! so a fragment is either written once or still in memory, never both.
use crate::{
    encoder::{Fragment, Shared},
    mp4,
};
use anyhow::{Context, Result, bail, ensure};
use cctv_core::{Config, SegmentClosed, config::RecordingMode};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::Ordering::Relaxed,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{self, error::TrySendError};
use tracing::{error, info, warn};

const PART: &str = "part";
/// `2026-12-22T21-03-00.123+0900.mp4`, in camera time.
const NAME: &str = "%Y-%m-%dT%H-%M-%S%.3f%z";
/// At most this much is lost to a power cut.
const SYNC_EVERY: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// A longer pause between frames starts a new file.
const MAX_GAP_US: i64 = 2_000_000;
/// Burned-in time and file position may differ by this much before a new file
/// is started. Only a step of the system clock causes that.
pub const MAX_CLOCK_ERROR_US: i64 = 10_000;

pub enum Message {
    Fragment(Fragment),
    /// The encoder stopped; what follows, if anything, comes from a new one.
    End,
}

struct Settings {
    root: PathBuf,
    tz: Tz,
    continuous: bool,
    segment_us: i64,
    pre_roll_us: i64,
    post_roll_us: i64,
    frame_us: i64,
}

pub struct Recorder {
    set: Settings,
    shared: Arc<Shared>,
    closed: mpsc::Sender<SegmentClosed>,
    unsent: VecDeque<SegmentClosed>,
    /// Unwritten fragments, starting at a keyframe.
    ring: VecDeque<Fragment>,
    segment: Option<Segment>,
    recording: bool,
    /// Monotonic time of the last frame with motion.
    motion_us: Option<i64>,
    retry_at: Option<Instant>,
}

impl Recorder {
    pub fn new(cfg: &Config, shared: Arc<Shared>, closed: mpsc::Sender<SegmentClosed>) -> Self {
        let us = |s: u32| s as i64 * 1_000_000;
        Self {
            set: Settings {
                root: cfg.storage.recordings_dir(),
                tz: cfg.camera.timezone,
                continuous: cfg.recording.mode == RecordingMode::Continuous,
                segment_us: us(cfg.encoder.segment_seconds.max(1)),
                pre_roll_us: us(cfg.recording.pre_roll_seconds),
                post_roll_us: us(cfg.recording.post_roll_seconds),
                frame_us: 1_000_000 / cfg.camera.fps as i64,
            },
            shared,
            closed,
            unsent: VecDeque::new(),
            ring: VecDeque::new(),
            segment: None,
            recording: false,
            motion_us: None,
            retry_at: None,
        }
    }

    pub fn run(mut self, rx: Receiver<Message>) {
        self.recover();
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Message::Fragment(f)) => self.push(f),
                Ok(Message::End) => self.close(None),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.report();
        }
        self.close(None);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.unsent.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            self.report();
        }
        for s in &self.unsent {
            error!(path = %s.path.display(), "recording is complete but nobody took the report; it is not indexed");
        }
    }

    fn push(&mut self, f: Fragment) {
        if f.motion {
            self.motion_us = Some(f.mono_us);
        }
        let wanted = self.set.continuous
            || self
                .motion_us
                .is_some_and(|m| f.mono_us - m <= self.set.post_roll_us);
        if self.recording && f.keyframe && !wanted {
            self.close(Some(&f));
            self.recording = false;
        }
        if self.recording || wanted {
            self.recording = true;
            while let Some(old) = self.ring.pop_front() {
                self.write(old);
            }
            return self.write(f);
        }
        // Idle: keep whole GOPs reaching back at least pre_roll.
        if f.keyframe || !self.ring.is_empty() {
            self.ring.push_back(f);
        }
        let Some(newest) = self.ring.back().map(|f| f.mono_us) else {
            return;
        };
        while let Some(next_gop) = self
            .ring
            .iter()
            .skip(1)
            .position(|f| f.keyframe)
            .map(|i| i + 1)
        {
            // Older than the pre-roll even at its end: not needed any more.
            if newest - self.ring[next_gop].mono_us < self.set.pre_roll_us {
                break;
            }
            self.ring.drain(..next_gop);
        }
    }

    fn write(&mut self, f: Fragment) {
        if f.keyframe
            && self
                .segment
                .as_ref()
                .is_some_and(|s| s.must_end_before(&f, &self.set))
        {
            self.close(Some(&f));
        }
        if self.segment.is_none() {
            if !f.keyframe || self.retry_at.is_some_and(|t| Instant::now() < t) {
                self.shared.dropped.fetch_add(1, Relaxed);
                return;
            }
            match Segment::create(&f, &self.set) {
                Ok(s) => {
                    self.retry_at = None;
                    self.segment = Some(s);
                    self.shared.recording.store(true, Relaxed);
                }
                Err(e) => return self.write_failed(e),
            }
        }
        if let Some(s) = &mut self.segment
            && let Err(e) = s.append(&f)
        {
            self.write_failed(e);
            self.close(None);
        }
    }

    fn write_failed(&mut self, e: anyhow::Error) {
        error!("RECORDING FAILED, footage is being lost: {e:#}");
        self.shared.dropped.fetch_add(1, Relaxed);
        self.retry_at = Some(Instant::now() + RETRY_AFTER);
    }

    /// `next` is the fragment that follows directly, if there is one.
    fn close(&mut self, next: Option<&Fragment>) {
        self.shared.recording.store(false, Relaxed);
        let Some(s) = self.segment.take() else { return };
        let part = s.part.clone();
        match s.finish(next, &self.set) {
            Ok(closed) => {
                info!(path = %closed.path.display(), bytes = closed.bytes, "recording closed");
                self.unsent.push_back(closed);
            }
            Err(e) => {
                error!(path = %part.display(), "could not finish recording, will repair it on the next start: {e:#}")
            }
        }
    }

    fn report(&mut self) {
        while let Some(s) = self.unsent.pop_front() {
            match self.closed.try_send(s) {
                Ok(()) => {}
                Err(TrySendError::Full(s)) => return self.unsent.push_front(s),
                Err(TrySendError::Closed(s)) => {
                    error!(path = %s.path.display(), "recording is complete but the receiver is gone; it is not indexed");
                }
            }
        }
    }

    /// Finishes files left open by a crash or power cut.
    fn recover(&mut self) {
        let mut parts = vec![];
        find_parts(&self.set.root, &mut parts);
        parts.sort();
        for part in parts {
            match repair(&part, &self.set) {
                Ok(Some(s)) => {
                    warn!(path = %s.path.display(), "recovered a recording interrupted by an unclean stop");
                    self.unsent.push_back(s);
                }
                Ok(None) => {}
                Err(e) => {
                    let broken = part.with_extension("broken");
                    let _ = fs::rename(&part, &broken);
                    error!(path = %broken.display(), "could not repair interrupted recording, kept as is: {e:#}");
                }
            }
        }
    }
}

struct Segment {
    file: File,
    part: PathBuf,
    started_at: DateTime<Utc>,
    start_us: i64,
    init: Arc<mp4::Init>,
    samples: Vec<mp4::Sample>,
    /// Decode time of the last sample, from the start of the file.
    last_time: u64,
    last_us: i64,
    len: u64,
    motion: bool,
    synced: Instant,
}

impl Segment {
    fn create(f: &Fragment, set: &Settings) -> Result<Self> {
        // Gone if the disk was unmounted; do not fill the one below it.
        ensure!(set.root.is_dir(), "{} is gone", set.root.display());
        let local = f.captured_at.with_timezone(&set.tz);
        let dir = set.root.join(local.format("%Y/%m/%d").to_string());
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let stem = local.format(NAME).to_string();
        // The name is taken only if the clock was set back exactly this far.
        let free = |n: u32| {
            dir.join(if n == 0 {
                format!("{stem}.mp4")
            } else {
                format!("{stem}_{n}.mp4")
            })
        };
        let path = (0..1000)
            .map(free)
            .find(|p| !p.exists() && !p.with_added_extension(PART).exists())
            .context("no free file name")?;
        let part = path.with_added_extension(PART);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&part)
            .with_context(|| format!("creating {}", part.display()))?;
        // Tells a second instance that this file is not a leftover.
        file.try_lock().context("locking new recording")?;
        let head = [&f.init.ftyp[..], &mp4::PLACEHOLDER, &f.init.moov].concat();
        file.write_all_at(&head, 0)
            .context("writing recording header")?;
        Ok(Self {
            file,
            part,
            started_at: f.captured_at,
            start_us: f.mono_us,
            init: f.init.clone(),
            samples: vec![],
            last_time: 0,
            last_us: f.mono_us,
            len: head.len() as u64,
            motion: false,
            synced: Instant::now(),
        })
    }

    fn must_end_before(&self, f: &Fragment, set: &Settings) -> bool {
        let elapsed = f.mono_us - self.start_us;
        let slot = |t: DateTime<Utc>| t.timestamp_micros().div_euclid(set.segment_us);
        let full = if set.continuous {
            slot(f.captured_at) != slot(self.started_at)
        } else {
            // Keyframes come once a second; half a second absorbs jitter.
            elapsed + 500_000 > set.segment_us
        };
        let clock_error = (f.captured_at - self.started_at)
            .num_microseconds()
            .unwrap_or(i64::MAX)
            .saturating_sub(elapsed);
        full || !Arc::ptr_eq(&f.init, &self.init)
            || f.mono_us - self.last_us > MAX_GAP_US
            || clock_error.abs() > MAX_CLOCK_ERROR_US
    }

    fn ticks(&self, us: i64) -> u64 {
        (us.max(0) as i128 * self.init.track.timescale as i128 / 1_000_000) as u64
    }

    fn append(&mut self, f: &Fragment) -> Result<()> {
        let time = self.ticks(f.mono_us - self.start_us);
        if let Some(last) = self.samples.last_mut() {
            last.duration = time.saturating_sub(self.last_time) as u32;
        }
        let mut data = f.data.to_vec();
        mp4::set_decode_time(&mut data[..f.moof_len], time)?;
        if let Err(e) = self.file.write_all_at(&data, self.len) {
            // Cut off the partial fragment so that the rest can be finished.
            let _ = self.file.set_len(self.len);
            return Err(e).context("writing recording");
        }
        self.samples.push(mp4::Sample {
            offset: self.len + f.sample.offset,
            ..f.sample
        });
        self.len += data.len() as u64;
        self.last_time = time;
        self.last_us = f.mono_us;
        self.motion |= f.motion;
        if self.synced.elapsed() > SYNC_EVERY {
            self.synced = Instant::now();
            self.file.sync_data().context("flushing recording")?;
        }
        Ok(())
    }

    fn finish(mut self, next: Option<&Fragment>, set: &Settings) -> Result<SegmentClosed> {
        let shown_us = next
            .map(|n| n.mono_us - self.last_us)
            .filter(|d| (1..=MAX_GAP_US).contains(d))
            .unwrap_or(set.frame_us);
        let end = self.ticks(self.last_us + shown_us - self.start_us);
        let last = self.samples.last_mut().context("no frames in recording")?;
        last.duration = (end - self.last_time) as u32;
        let ended_at = self.started_at
            + Duration::from_micros((self.last_us + shown_us - self.start_us) as u64);
        // Clock readings differ by a microsecond or so; give files that follow
        // each other the very same boundary.
        let ended_at = next
            .map(|n| n.captured_at)
            .filter(|t| (*t - ended_at).num_milliseconds() == 0)
            .unwrap_or(ended_at);
        let (path, bytes) = finalize(
            &self.file,
            &self.part,
            &self.init.moov,
            self.init.ftyp.len() as u64,
            &self.samples,
            self.len,
            self.started_at,
        )?;
        Ok(SegmentClosed {
            path,
            started_at: self.started_at,
            ended_at,
            bytes,
            had_motion: self.motion,
        })
    }
}

/// Appends the index, then switches the file over to it by overwriting the
/// placeholder. A crash at any point leaves a file `repair` understands.
fn finalize(
    file: &File,
    part: &Path,
    init: &[u8],
    placeholder: u64,
    samples: &[mp4::Sample],
    len: u64,
    start: DateTime<Utc>,
) -> Result<(PathBuf, u64)> {
    let moov = mp4::build_moov(init, samples, start.timestamp())?;
    file.write_all_at(&moov, len).context("writing index")?;
    file.sync_data()?;
    file.write_all_at(&mp4::mdat_header(len - placeholder), placeholder)
        .context("activating index")?;
    file.sync_all()?;
    Ok((publish(part)?, len + moov.len() as u64))
}

fn publish(part: &Path) -> Result<PathBuf> {
    let path = part.with_extension("");
    fs::rename(part, &path).context("renaming finished recording")?;
    if let Some(dir) = path.parent() {
        File::open(dir)?.sync_all()?;
    }
    Ok(path)
}

fn find_parts(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            find_parts(&path, out);
        } else if path.extension().is_some_and(|e| e == PART) {
            out.push(path);
        }
    }
}

fn start_from_name(part: &Path) -> Result<DateTime<Utc>> {
    let name = part
        .file_name()
        .and_then(|n| n.to_str())
        .context("unreadable file name")?;
    let stem = name.split(".mp4").next().unwrap_or(name);
    let stem = stem.split('_').next().unwrap_or(stem);
    Ok(DateTime::parse_from_str(stem, NAME)
        .with_context(|| format!("no start time in file name {name}"))?
        .to_utc())
}

fn repair(part: &Path, set: &Settings) -> Result<Option<SegmentClosed>> {
    let mut file = OpenOptions::new().read(true).write(true).open(part)?;
    if file.try_lock().is_err() {
        warn!(path = %part.display(), "recording is in use by another process, left alone");
        return Ok(None);
    }
    let started_at = start_from_name(part)?;
    let size = file.metadata()?.len();
    let closed = |path, seconds: f64, bytes| SegmentClosed {
        path,
        started_at,
        ended_at: started_at + Duration::from_micros((seconds * 1e6).round() as u64),
        bytes,
        // Not stored in the file; assume the footage matters.
        had_motion: true,
    };

    let mut init: Option<(Vec<u8>, mp4::Track)> = None;
    let mut placeholder = None;
    let mut times = vec![];
    let mut samples: Vec<mp4::Sample> = vec![];
    let mut pending: Option<(u64, mp4::Moof)> = None;
    let (mut at, mut end) = (0u64, 0u64);
    while at + 8 <= size {
        let mut head = [0; 16];
        file.seek(SeekFrom::Start(at))?;
        let n = file.read(&mut head)?;
        // A torn write ends the usable part.
        let Ok(Some((kind, len, _))) = mp4::box_header(&head[..n]) else {
            break;
        };
        if len > size - at {
            break;
        }
        let body = || -> Result<Vec<u8>> {
            ensure!(len < 64 << 20, "implausible box");
            let mut b = vec![0; len as usize];
            file.read_exact_at(&mut b, at)?;
            Ok(b)
        };
        match &kind {
            b"free" if init.is_none() => placeholder = Some(at),
            b"mdat" if init.is_none() => {
                // Already switched over; only the rename is missing.
                let moov_at = at + len;
                let mut moov = vec![0; (size - moov_at) as usize];
                file.read_exact_at(&mut moov, moov_at)?;
                let seconds = mp4::moov_duration(&moov)?;
                return Ok(Some(closed(publish(part)?, seconds, size)));
            }
            b"moov" if init.is_none() => {
                let b = body()?;
                let track = mp4::parse_moov(&b)?;
                init = Some((b, track));
                end = at + len;
            }
            b"moof" => {
                let (_, track) = init.as_ref().context("fragment before header")?;
                let Ok(m) = mp4::parse_moof(&body()?, track) else {
                    break;
                };
                pending = Some((at, m));
            }
            b"mdat" => {
                let Some((base, m)) = pending.take() else {
                    break;
                };
                let mut time = m.decode_time;
                for s in m.samples {
                    times.push(time);
                    time += s.duration as u64;
                    samples.push(mp4::Sample {
                        offset: base + s.offset,
                        ..s
                    });
                }
                end = at + len;
            }
            b"ftyp" => {}
            // Includes the index of a file that was not switched over yet.
            _ => break,
        }
        at += len;
    }
    if samples.is_empty() {
        warn!(path = %part.display(), "interrupted recording holds no complete frame, removed");
        fs::remove_file(part)?;
        return Ok(None);
    }
    let (Some((moov, track)), Some(placeholder)) = (init, placeholder) else {
        bail!("no recording header")
    };
    // Exact times are in the decode times; durations are the encoder's guess.
    for (s, w) in samples.iter_mut().zip(times.windows(2)) {
        s.duration = w[1].saturating_sub(w[0]) as u32;
    }
    if let Some(last) = samples.last_mut() {
        last.duration = (set.frame_us * track.timescale as i64 / 1_000_000) as u32;
    }
    file.set_len(end)?;
    let seconds = mp4::total_duration(&samples) as f64 / track.timescale as f64;
    let (path, bytes) = finalize(&file, part, &moov, placeholder, &samples, end, started_at)?;
    Ok(Some(closed(path, seconds, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::tests::{fragment, init_moov};
    use bytes::Bytes;

    const T0: i64 = 1_766_404_980_000_000;

    struct Rig {
        dir: PathBuf,
        rec: Recorder,
        rx: mpsc::Receiver<SegmentClosed>,
        init: Arc<mp4::Init>,
        n: i64,
    }
    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
    impl Rig {
        fn new(name: &str, continuous: bool) -> Self {
            let dir =
                std::env::temp_dir().join(format!("cctv-recorder-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let (tx, rx) = mpsc::channel(64);
            let rec = Recorder {
                set: Settings {
                    root: dir.clone(),
                    tz: chrono_tz::Asia::Seoul,
                    continuous,
                    segment_us: 10_000_000,
                    pre_roll_us: 2_000_000,
                    post_roll_us: 3_000_000,
                    frame_us: 100_000,
                },
                shared: Arc::default(),
                closed: tx,
                unsent: VecDeque::new(),
                ring: VecDeque::new(),
                segment: None,
                recording: false,
                motion_us: None,
                retry_at: None,
            };
            let moov = init_moov();
            let track = mp4::parse_moov(&moov).unwrap();
            let init = Arc::new(mp4::Init {
                ftyp: Bytes::from_static(&[0, 0, 0, 8, b'f', b't', b'y', b'p']),
                moov: moov.into(),
                track,
            });
            Self {
                dir,
                rec,
                rx,
                init,
                n: 0,
            }
        }
        /// Ten frames a second, a keyframe each second, payload = frame number.
        fn feed(&mut self, frames: i64, motion: bool, clock_shift_us: i64) {
            for _ in 0..frames {
                let us = self.n * 100_000;
                let keyframe = self.n % 10 == 0;
                let (moof, mdat) = fragment(777, &(self.n as u32).to_be_bytes(), keyframe);
                let sample = mp4::parse_moof(&moof, &self.init.track).unwrap().samples[0];
                self.rec.push(Fragment {
                    init: self.init.clone(),
                    moof_len: moof.len(),
                    data: [moof, mdat].concat().into(),
                    sample,
                    keyframe,
                    captured_at: DateTime::from_timestamp_micros(T0 + us + clock_shift_us).unwrap(),
                    mono_us: us,
                    motion,
                });
                self.n += 1;
            }
            self.rec.report();
        }
        fn closed(&mut self) -> Vec<SegmentClosed> {
            std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
        }
    }

    /// Frame numbers read back through the finished file's own index.
    fn frames(path: &Path) -> Vec<u32> {
        let b = fs::read(path).unwrap();
        let (_, mdat_len, _) = mp4::box_header(&b[8..]).unwrap().unwrap();
        let moov = &b[8 + mdat_len as usize..];
        assert_eq!(&moov[4..8], b"moov");
        let at = moov.windows(4).position(|w| w == b"co64").unwrap();
        let n = mp4::u32_at(moov, at + 8).unwrap() as usize;
        (0..n)
            .map(|i| mp4::u64_at(moov, at + 12 + i * 8).unwrap() as usize)
            .map(|o| mp4::u32_at(&b, o).unwrap())
            .collect()
    }

    #[test]
    fn idle_writes_nothing() {
        let mut r = Rig::new("idle", false);
        r.feed(300, false, 0);
        assert_eq!(fs::read_dir(&r.dir).unwrap().count(), 0);
        assert!(r.rec.ring.len() <= 40, "{}", r.rec.ring.len());
    }

    #[test]
    fn motion_writes_pre_roll_and_post_roll_once() {
        let mut r = Rig::new("motion", false);
        r.feed(55, false, 0);
        r.feed(10, true, 0);
        r.feed(65, false, 0); // ends at the first keyframe after 6.4 s + 3 s
        let got = r.closed();
        assert_eq!(got.len(), 1);
        assert_eq!(frames(&got[0].path), (30..100).collect::<Vec<_>>());
        assert_eq!(got[0].started_at.timestamp_micros(), T0 + 3_000_000);
        assert_eq!(
            (got[0].ended_at - got[0].started_at).num_milliseconds(),
            7000
        );
        assert!(got[0].had_motion);
        assert_eq!(got[0].bytes, fs::metadata(&got[0].path).unwrap().len());
        // The next trigger continues where the file ended, without overlap.
        r.feed(1, true, 0);
        r.rec.close(None);
        r.rec.report();
        assert_eq!(frames(&r.closed()[0].path)[0], 100);
    }

    #[test]
    fn long_motion_is_cut_without_gap() {
        let mut r = Rig::new("long", false);
        r.feed(350, true, 0);
        r.rec.close(None);
        r.rec.report();
        let got = r.closed();
        assert_eq!(got.len(), 4);
        assert_eq!(
            got.iter().flat_map(|s| frames(&s.path)).collect::<Vec<_>>(),
            (0..350).collect::<Vec<_>>()
        );
        assert!(got.windows(2).all(|w| w[0].ended_at == w[1].started_at));
        assert!(
            got.iter()
                .all(|s| (s.ended_at - s.started_at).num_seconds() <= 10)
        );
    }

    #[test]
    fn unmounted_disk_is_not_written_below() {
        let mut r = Rig::new("unmounted", true);
        fs::remove_dir_all(&r.dir).unwrap();
        r.feed(20, false, 0);
        assert!(!r.dir.exists());
        assert_eq!(r.rec.shared.dropped.load(Relaxed), 20);
        // Back again: recording resumes with the next try.
        fs::create_dir_all(&r.dir).unwrap();
        r.rec.retry_at = None;
        r.feed(10, false, 0);
        assert!(r.rec.segment.is_some());
    }

    #[test]
    fn clock_step_starts_a_new_file() {
        let mut r = Rig::new("step", true);
        r.feed(30, false, 0);
        r.feed(30, false, -500_000);
        r.rec.close(None);
        r.rec.report();
        let got = r.closed();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].started_at.timestamp_micros(), T0 + 2_500_000);
    }

    #[test]
    fn repairs_every_kind_of_interruption() {
        let mut r = Rig::new("repair", true);
        r.feed(25, true, 0);
        let part = r.rec.segment.take().unwrap().part;
        let whole = fs::read(&part).unwrap();
        // Torn in the last fragment, garbage tail, index written but not active.
        let moov = init_moov();
        for (tail, cut, expect) in [(&[][..], 3, 24), (&[9; 40][..], 0, 25), (&moov[..], 0, 25)] {
            fs::write(&part, [&whole[..whole.len() - cut], tail].concat()).unwrap();
            r.rec.recover();
            r.rec.report();
            let got = r.closed();
            assert_eq!(got.len(), 1);
            assert_eq!(frames(&got[0].path), (0..expect).collect::<Vec<_>>());
            assert_eq!(got[0].started_at.timestamp_micros(), T0);
            assert_eq!(
                (got[0].ended_at - got[0].started_at).num_milliseconds(),
                expect as i64 * 100
            );
            // Finished but not renamed.
            fs::rename(&got[0].path, &part).unwrap();
            r.rec.recover();
            r.rec.report();
            let again = r.closed();
            assert_eq!(again[0].ended_at, got[0].ended_at);
            fs::remove_file(&again[0].path).unwrap();
        }
        fs::write(&part, b"not an mp4 file at all").unwrap();
        r.rec.recover();
        assert!(!part.exists());
    }
}
