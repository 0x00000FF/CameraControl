//! Supervises the ffmpeg child: raw frames in, one-frame MP4 fragments out.
use crate::{clock, mkv, mp4, recorder::Message};
use anyhow::{Context, Result, anyhow, bail, ensure};
use bytes::{Bytes, BytesMut};
use cctv_core::{Config, Frame, LiveChunk, config::EncoderKind};
use chrono::{DateTime, Utc};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::{fd::{AsRawFd, OwnedFd}, unix::process::CommandExt},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, channel},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

/// A healthy ffmpeg takes a frame, and returns it encoded, well within this.
const STALL: Duration = Duration::from_secs(5);
/// A pause in the camera longer than this ends the encoder session.
const IDLE: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(10);
const PIPE_SIZE: libc::c_int = 1 << 20;

/// Counters shared by the threads of this crate.
#[derive(Default)]
pub struct Shared {
    pub dropped: AtomicU64,
    pub restarts: AtomicU32,
    pub recording: AtomicBool,
    pub encoder: Mutex<String>,
}
impl Shared {
    fn set_encoder(&self, name: &str) {
        *self.encoder.lock().unwrap_or_else(PoisonError::into_inner) = name.to_owned();
    }
}

pub struct Input {
    pub frame: Arc<Frame>,
    pub mono_us: i64,
    pub motion: bool,
}

/// One encoded frame.
pub struct Fragment {
    pub init: Arc<mp4::Init>,
    /// `moof` and `mdat`.
    pub data: Bytes,
    pub moof_len: usize,
    pub sample: mp4::Sample,
    pub keyframe: bool,
    pub captured_at: DateTime<Utc>,
    pub mono_us: i64,
    pub motion: bool,
}

struct Meta {
    ticks: i64,
    captured_at: DateTime<Utc>,
    mono_us: i64,
    motion: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Codec {
    Vaapi,
    X264,
}
impl Codec {
    fn name(self) -> &'static str {
        match self {
            Codec::Vaapi => "h264_vaapi",
            Codec::X264 => "libx264",
        }
    }
}

/// Maps capture times to stream times whose whole seconds are wall-clock
/// seconds. ffmpeg forces a keyframe whenever the second changes, which puts
/// keyframes on clock boundaries.
#[derive(Default)]
struct Timeline {
    /// Stream minus monotonic time, and wall minus monotonic time.
    shift: Option<(i64, i64)>,
    last: i64,
}
impl Timeline {
    fn stream_us(&mut self, mono_us: i64, wall_us: i64) -> i64 {
        let offset = wall_us - mono_us;
        let shift = match self.shift {
            Some((shift, old)) if (offset - old).abs() <= crate::recorder::MAX_CLOCK_ERROR_US => shift,
            // First frame, or the clock was stepped: go to the next second, so
            // that a keyframe is forced and the recorder can start a new file.
            old => {
                let second = if old.is_some() { self.last.div_euclid(1_000_000) + 1 } else { 0 };
                let shift = second * 1_000_000 + wall_us.rem_euclid(1_000_000) - mono_us;
                self.shift = Some((shift, offset));
                shift
            }
        };
        self.last = (mono_us + shift).max(self.last + 1);
        self.last
    }
}

fn ticks(stream_us: i64) -> i64 {
    stream_us * mkv::TICKS_PER_SECOND / 1_000_000
}

pub struct Encoder {
    cfg: cctv_core::config::Encoder,
    fps: f32,
    shared: Arc<Shared>,
    init: watch::Sender<Option<Bytes>>,
    chunks: broadcast::Sender<LiveChunk>,
    recorder: SyncSender<Message>,
}

impl Encoder {
    pub fn new(
        cfg: &Config,
        shared: Arc<Shared>,
        init: watch::Sender<Option<Bytes>>,
        chunks: broadcast::Sender<LiveChunk>,
        recorder: SyncSender<Message>,
    ) -> Self {
        Self { cfg: cfg.encoder.clone(), fps: cfg.camera.fps as f32, shared, init, chunks, recorder }
    }

    /// Runs until the capture side drops its sender, then drains the queue.
    pub fn run(self, rx: Receiver<Input>, cancel: CancellationToken) {
        let mut codec = match self.cfg.kind {
            EncoderKind::X264 => Codec::X264,
            EncoderKind::Vaapi => Codec::Vaapi,
            EncoderKind::Auto => match self.probe_vaapi() {
                Ok(()) => Codec::Vaapi,
                Err(e) => {
                    warn!("VAAPI encoding is not available, using x264: {e:#}");
                    Codec::X264
                }
            },
        };
        let mut failures = 0u32;
        let mut next: Option<Input> = None;
        loop {
            let first = match next.take() {
                Some(f) => f,
                None => match rx.recv() {
                    Ok(f) => f,
                    Err(_) => break,
                },
            };
            let began = Instant::now();
            let result = self.session(codec, first, &rx, &mut next);
            self.shared.set_encoder("");
            self.init.send_replace(None);
            if self.recorder.send(Message::End).is_err() {
                error!("recorder thread is gone");
            }
            let Err(e) = result else {
                failures = 0;
                continue;
            };
            if began.elapsed() > Duration::from_secs(60) {
                failures = 0;
            }
            failures += 1;
            self.shared.restarts.fetch_add(1, Relaxed);
            error!(encoder = codec.name(), failures, "encoder failed: {e:#}");
            if self.cfg.kind == EncoderKind::Auto && codec == Codec::Vaapi && failures >= 3 {
                warn!("VAAPI keeps failing, switching to x264");
                (codec, failures) = (Codec::X264, 0);
            }
            // The first retry is immediate: queued frames bridge the gap.
            if failures > 1 {
                let wait = (Duration::from_millis(125) * 2u32.pow(failures.min(8))).min(MAX_BACKOFF);
                let until = Instant::now() + wait;
                while Instant::now() < until && !cancel.is_cancelled() {
                    thread::sleep(Duration::from_millis(50));
                }
            }
            if cancel.is_cancelled() && failures > 1 {
                break;
            }
        }
    }

    /// Feeds one ffmpeg. `Ok` means a clean end: input over, camera paused or
    /// picture size changed; a frame for the next session is left in `next`.
    fn session(&self, codec: Codec, first: Input, rx: &Receiver<Input>, next: &mut Option<Input>) -> Result<()> {
        let (width, height) = (first.frame.width, first.frame.height);
        let mut timeline = Timeline::default();
        let mut at = timeline.stream_us(first.mono_us, first.frame.captured_at.timestamp_micros());
        let mut cmd = self.command(codec, ticks(at));
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = spawn(&mut cmd, &self.cfg.ffmpeg)?;
        let stdin = child.0.stdin.take().context("no stdin")?;
        let stdout = child.0.stdout.take().context("no stdout")?;
        let stderr = child.0.stderr.take().context("no stderr")?;
        info!(encoder = codec.name(), pid = child.0.id(), width, height, "encoder started");
        for fd in [stdin.as_raw_fd(), stdout.as_raw_fd()] {
            // SAFETY: plain fcntl on fds owned here. Only an optimisation.
            unsafe { libc::fcntl(fd, libc::F_SETPIPE_SZ, PIPE_SIZE) };
        }
        let mut stdin = TimedPipe::new(stdin.into())?;

        let (meta_tx, meta_rx) = channel::<Meta>();
        let (done_tx, done_rx) = channel::<Result<()>>();
        let encoded = AtomicU64::new(0);
        let last_words = Mutex::new(VecDeque::new());
        let mut sent = 0u64;

        let result = thread::scope(|scope| {
            scope.spawn(|| {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    debug!(target: "ffmpeg", "{line}");
                    let mut l = last_words.lock().unwrap_or_else(PoisonError::into_inner);
                    l.push_back(line);
                    if l.len() > 5 {
                        l.pop_front();
                    }
                }
            });
            let encoded = &encoded;
            scope.spawn(move || {
                let r = self.read_output(codec, stdout, &meta_rx, encoded);
                let _ = done_tx.send(r);
            });

            let feed = || -> Result<()> {
                stdin.write(&mkv::stream_header(width, height, self.fps))?;
                let mut input = first;
                loop {
                    let _ = meta_tx.send(Meta { ticks: ticks(at), captured_at: input.frame.captured_at, mono_us: input.mono_us, motion: input.motion });
                    sent += 1;
                    stdin.write(&mkv::frame_header(ticks(at), input.frame.nv12.len()))?;
                    stdin.write(&input.frame.nv12)?;
                    let behind = sent - encoded.load(Relaxed);
                    ensure!((behind as f32) < self.fps * STALL.as_secs_f32(), "ffmpeg accepts frames but returns none");
                    let last_us = input.mono_us;
                    input = match rx.recv_timeout(IDLE) {
                        Ok(i) => i,
                        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return Ok(()),
                    };
                    let paused = input.mono_us - last_us > IDLE.as_micros() as i64;
                    if paused || (input.frame.width, input.frame.height) != (width, height) {
                        *next = Some(input);
                        return Ok(());
                    }
                    at = timeline.stream_us(input.mono_us, input.frame.captured_at.timestamp_micros());
                }
            };
            let fed = feed();
            // End of input makes ffmpeg flush and exit; a broken one is killed.
            drop(stdin);
            drop(meta_tx);
            if fed.is_err() {
                child.kill();
            }
            let read = done_rx.recv_timeout(STALL).unwrap_or_else(|_| Err(anyhow!("ffmpeg did not finish in time")));
            let exited = child.wait(Duration::from_secs(2));
            // The threads end now that the pipes are closed.
            fed.and(read).and(exited).and_then(|()| {
                let encoded = encoded.load(Relaxed);
                ensure!(sent == encoded, "ffmpeg took {sent} frames but returned {encoded}");
                Ok(())
            })
        });
        self.shared.dropped.fetch_add(sent - encoded.load(Relaxed), Relaxed);
        result.map_err(|e| {
            let words = last_words.into_inner().unwrap_or_else(PoisonError::into_inner);
            if words.is_empty() { e } else { e.context(format!("ffmpeg said: {}", Vec::from(words).join(" | "))) }
        })
    }

    fn read_output(&self, codec: Codec, mut out: impl Read, metas: &Receiver<Meta>, encoded: &AtomicU64) -> Result<()> {
        let mut split = mp4::Splitter::default();
        let mut buf = vec![0; 256 << 10];
        let mut ftyp = None;
        let mut init: Option<Arc<mp4::Init>> = None;
        let mut moof: Option<Bytes> = None;
        let mut origin: Option<(i64, i64)> = None;
        loop {
            let n = match out.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e).context("reading from ffmpeg"),
            };
            split.push(&buf[..n]);
            while let Some((kind, data)) = split.next_box()? {
                match &kind {
                    b"ftyp" => ftyp = Some(data),
                    b"moov" => {
                        let track = mp4::parse_moov(&data)?;
                        let new = mp4::Init { ftyp: ftyp.take().context("stream without ftyp")?, moov: data, track };
                        self.init.send_replace(Some([&new.ftyp[..], &new.moov].concat().into()));
                        self.shared.set_encoder(codec.name());
                        init = Some(Arc::new(new));
                    }
                    b"moof" => moof = Some(data),
                    b"mdat" => {
                        let init = init.as_ref().context("fragment before header")?;
                        let moof = moof.take().context("mdat without moof")?;
                        let parsed = mp4::parse_moof(&moof, &init.track)?;
                        let [sample] = parsed.samples[..] else { bail!("expected one frame per fragment, got {}", parsed.samples.len()) };
                        // One frame out per frame in, in order: no B-frames,
                        // no rate conversion.
                        let meta = metas.try_recv().context("ffmpeg returned more frames than it was given")?;
                        // The burned-in time must belong to this very frame, so
                        // a frame lost or repeated inside ffmpeg is an error.
                        let out_us = (parsed.decode_time as i128 * 1_000_000 / init.track.timescale as i128) as i64;
                        let in_us = meta.ticks * (1_000_000 / mkv::TICKS_PER_SECOND);
                        let (out_0, in_0) = *origin.get_or_insert((out_us, in_us));
                        ensure!(((out_us - out_0) - (in_us - in_0)).abs() < 500, "ffmpeg output does not line up with its input");
                        let mut joined = BytesMut::with_capacity(moof.len() + data.len());
                        joined.extend_from_slice(&moof);
                        joined.extend_from_slice(&data);
                        let joined = joined.freeze();
                        encoded.fetch_add(1, Relaxed);
                        // Fails only when nobody is watching.
                        let _ = self.chunks.send(LiveChunk { keyframe: sample.keyframe, data: joined.clone() });
                        let fragment = Fragment {
                            init: init.clone(),
                            data: joined,
                            moof_len: moof.len(),
                            sample,
                            keyframe: sample.keyframe,
                            captured_at: meta.captured_at,
                            mono_us: meta.mono_us,
                            motion: meta.motion,
                        };
                        // Waits if the disk is slow: pressure ends up in the
                        // frame queue, where capture drops instead of waiting.
                        self.recorder.send(Message::Fragment(fragment)).ok().context("recorder thread is gone")?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// `start` is the first frame's stream time, in Matroska ticks.
    fn command(&self, codec: Codec, start: i64) -> Command {
        let mut c = Command::new(&self.cfg.ffmpeg);
        c.args(["-hide_banner", "-nostdin", "-loglevel", "warning"]);
        self.device_args(&mut c, codec);
        c.args(["-probesize", "32", "-analyzeduration", "0", "-copyts", "-f", "matroska", "-i", "pipe:0"]);
        self.codec_args(&mut c, codec);
        c.args(["-fps_mode", "passthrough", "-enc_time_base", "demux"]);
        // In the expression, t counts from the first frame.
        let start = start as f64 / mkv::TICKS_PER_SECOND as f64;
        let keyframes = format!("expr:isnan(prev_forced_t)+gt(floor(t+{start:.4}+0.00001),floor(prev_forced_t+{start:.4}+0.00001))");
        c.args(["-force_key_frames", &keyframes]);
        c.args(["-video_track_timescale", "90000", "-movflags", "+empty_moov+default_base_moof+frag_every_frame"]);
        c.args(["-flush_packets", "1", "-f", "mp4", "pipe:1"]);
        c
    }

    fn device_args(&self, c: &mut Command, codec: Codec) {
        if codec == Codec::Vaapi {
            c.arg("-init_hw_device").arg(format!("vaapi=va:{}", self.cfg.vaapi_device.display()));
            c.args(["-filter_hw_device", "va"]);
        }
    }

    fn codec_args(&self, c: &mut Command, codec: Codec) {
        // JPEG is BT.601 with sRGB-like primaries; players assume BT.709 for
        // HD unless told.
        let color = "setparams=range=tv:colorspace=smpte170m:color_primaries=bt709:color_trc=bt709";
        let gop = (self.fps * 2.0).ceil().to_string();
        let rate = self.cfg.bitrate_kbps;
        match codec {
            Codec::Vaapi => {
                c.args(["-vf", &format!("format=nv12,{color},hwupload"), "-c:v", "h264_vaapi", "-rc_mode", "VBR", "-async_depth", "1"]);
            }
            Codec::X264 => {
                c.args(["-vf", &format!("{color},format=yuv420p"), "-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency"]);
                c.args(["-forced-idr", "1"]);
            }
        }
        c.args(["-profile:v", "high", "-bf", "0", "-g", &gop]);
        c.args(["-b:v", &format!("{rate}k"), "-maxrate", &format!("{}k", rate * 3 / 2), "-bufsize", &format!("{}k", rate * 2)]);
    }

    fn probe_vaapi(&self) -> Result<()> {
        let mut c = Command::new(&self.cfg.ffmpeg);
        c.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
        self.device_args(&mut c, Codec::Vaapi);
        c.args(["-f", "lavfi", "-i", "color=black:s=1280x720:r=30", "-frames:v", "3"]);
        self.codec_args(&mut c, Codec::Vaapi);
        c.args(["-f", "null", "-"]);
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = spawn(&mut c, &self.cfg.ffmpeg)?;
        let result = child.wait(Duration::from_secs(10));
        let mut said = String::new();
        if let Some(mut e) = child.0.stderr.take() {
            let _ = e.read_to_string(&mut said);
        }
        result.with_context(|| said.trim().replace('\n', " | "))
    }
}

/// Killed and reaped on drop, whatever happens in between.
struct Ffmpeg(Child);

fn spawn(cmd: &mut Command, program: &std::path::Path) -> Result<Ffmpeg> {
    // Its own group, so that Ctrl+C in a terminal reaches only us and the
    // open recording can be finished.
    cmd.process_group(0);
    // SAFETY: prctl is async-signal-safe. The child dies with the encoder
    // thread, even if this process is killed outright.
    unsafe {
        cmd.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        })
    };
    Ok(Ffmpeg(cmd.spawn().with_context(|| format!("starting {}", program.display()))?))
}

impl Ffmpeg {
    fn kill(&mut self) {
        let _ = self.0.kill();
    }
    /// Kills the process if it does not exit by itself.
    fn wait(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait()? {
                ensure!(status.success(), "ffmpeg ended with {status}");
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.kill();
        self.0.wait()?;
        bail!("ffmpeg did not exit in time")
    }
}
impl Drop for Ffmpeg {
    fn drop(&mut self) {
        self.kill();
        let _ = self.0.wait();
    }
}

/// A pipe whose writes give up instead of blocking forever.
struct TimedPipe(File);
impl TimedPipe {
    fn new(fd: OwnedFd) -> Result<Self> {
        // SAFETY: fcntl on an fd owned here; this end is not shared.
        let ok = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_WRONLY | libc::O_NONBLOCK) };
        ensure!(ok == 0, "making pipe non-blocking: {}", io::Error::last_os_error());
        Ok(Self(fd.into()))
    }
    fn write(&mut self, mut data: &[u8]) -> Result<()> {
        let deadline = clock::monotonic_us() + STALL.as_micros() as i64;
        while !data.is_empty() {
            match self.0.write(data) {
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let left = deadline - clock::monotonic_us();
                    ensure!(left > 0, "ffmpeg stopped reading");
                    let mut p = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
                    // SAFETY: one valid pollfd.
                    unsafe { libc::poll(&mut p, 1, (left / 1000) as i32 + 1) };
                }
                Err(e) => return Err(e).context("writing to ffmpeg"),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_follows_the_clock_and_survives_steps() {
        let mut t = Timeline::default();
        let wall = 1_700_000_000_400_000;
        assert_eq!(t.stream_us(50, wall), 400_000);
        // Ordinary jitter between the clocks does not move the stream.
        assert_eq!(t.stream_us(33_050, wall + 33_020), 433_000);
        // Set back by 10 s: on to the next second, keeping the new fraction.
        assert_eq!(t.stream_us(66_050, wall + 66_000 - 10_250_000), 1_216_000);
        assert_eq!(t.stream_us(99_050, wall + 99_000 - 10_250_000), 1_249_000);
        // Set forward.
        assert_eq!(t.stream_us(132_050, wall + 132_000), 2_532_000);
    }
}
