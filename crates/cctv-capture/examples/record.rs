//! Runs capture on a real camera and prints what happens.
//!
//! record --config FILE [--seconds N] [--live FILE] [--kill-ffmpeg-at S]...
//!        [--stop-ffmpeg-at S] [--stall-camera-at S] [--break-camera-at S]
//!
//! --live joins the feed after five seconds and saves what a viewer would get.
//! The fault options act on this process and its own ffmpeg only.
use anyhow::{Context, Result, bail};
use cctv_core::Config;
use std::{
    io::Write,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let (mut config, mut seconds, mut live, mut faults) = (None, 30.0, None, vec![]);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().with_context(|| format!("{a} needs a value"))?;
        match a.as_str() {
            "--config" => config = Some(PathBuf::from(v)),
            "--seconds" => seconds = v.parse()?,
            "--live" => live = Some(PathBuf::from(v)),
            "--kill-ffmpeg-at" | "--stop-ffmpeg-at" | "--stall-camera-at" | "--break-camera-at" => faults.push((v.parse::<f64>()?, a)),
            _ => bail!("unknown option {a}"),
        }
    }
    let cfg = Config::load(&config.context("--config is required")?)?;
    let device = std::fs::canonicalize(&cfg.camera.device).unwrap_or_default();

    let (tx, mut rx) = mpsc::channel(16);
    let cancel = CancellationToken::new();
    let handle = cctv_capture::start(&cfg, tx, cancel.clone())?;
    let start = Instant::now();
    let segments = tokio::spawn(async move {
        while let Some(s) = rx.recv().await {
            println!(
                "SEGMENT {} start={} end={} len={:.3} bytes={} motion={}",
                s.path.display(),
                s.started_at.to_rfc3339(),
                s.ended_at.to_rfc3339(),
                (s.ended_at - s.started_at).num_microseconds().unwrap_or(0) as f64 / 1e6,
                s.bytes,
                s.had_motion
            );
        }
    });
    if let Some(path) = live {
        let feed = handle.live.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if let Err(e) = watch_live(feed, &path).await {
                println!("LIVE ended: {e:#}");
            }
        });
    }

    let mut motion = handle.motion.clone();
    let mut frames = handle.frames.clone();
    let mut stats = handle.stats.clone();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut report = tokio::time::interval(Duration::from_secs(5));
    let (mut active, mut peak) = (false, 0f32);
    let (mut last_seq, mut latency_ms, mut seen) = (None, 0i64, 0u32);
    let mut cpu = (Instant::now(), cpu_seconds(std::process::id())?, 0.0);
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    while start.elapsed().as_secs_f64() < seconds {
        let t = start.elapsed().as_secs_f64();
        tokio::select! {
            _ = &mut ctrl_c => break,
            Ok(()) = motion.changed() => {
                let m = motion.borrow_and_update().clone();
                peak = peak.max(m.score);
                if m.active != active {
                    active = m.active;
                    println!("[{t:7.2}] MOTION {active} score={:.4} regions={:.2?}", m.score, m.regions.first());
                }
            }
            Ok(()) = frames.changed() => {
                if let Some(f) = frames.borrow_and_update().as_ref() {
                    latency_ms += (chrono::Utc::now() - f.captured_at).num_milliseconds();
                    seen += 1;
                    if let Some(last) = last_seq && f.seq != last + 1 {
                        println!("[{t:7.2}] frames {last} -> {}", f.seq);
                    }
                    last_seq = Some(f.seq);
                }
            }
            Ok(()) = stats.changed() => {
                let s = stats.borrow_and_update().clone();
                if !s.online || s.encoder.is_empty() {
                    println!("[{t:7.2}] {s:?}");
                }
            }
            _ = report.tick() => {
                let ff: f64 = children()?.iter().filter_map(|&p| cpu_seconds(p).ok()).sum();
                let own = cpu_seconds(std::process::id())?;
                let dt = cpu.0.elapsed().as_secs_f64();
                println!(
                    "[{t:7.2}] {:?} peak={peak:.4} latency={}ms cpu: self {:.0}% ffmpeg {:.0}%",
                    *handle.stats.borrow(), latency_ms / seen.max(1) as i64,
                    (own - cpu.1) / dt * 100.0, (ff - cpu.2).max(0.0) / dt * 100.0
                );
                cpu = (Instant::now(), own, ff);
                (peak, latency_ms, seen) = (0.0, 0, 0);
            }
            _ = tick.tick() => {
                while let Some(i) = faults.iter().position(|f| f.0 <= t) {
                    let (_, what) = faults.swap_remove(i);
                    println!("[{t:7.2}] FAULT {what}");
                    fault(&what, &device)?;
                }
            }
        }
    }
    cancel.cancel();
    let stopping = Instant::now();
    handle.join().await;
    segments.await?;
    println!("stopped in {:?}, ffmpeg children left: {}", stopping.elapsed(), children()?.len());
    Ok(())
}

async fn watch_live(feed: cctv_core::LiveFeed, path: &Path) -> Result<()> {
    let mut chunks = feed.chunks.subscribe();
    let mut file = std::fs::File::create(path)?;
    file.write_all(&feed.init.borrow().clone().context("no init yet")?)?;
    let (mut started, mut n, begin) = (false, 0, Instant::now());
    while begin.elapsed() < Duration::from_secs(10) {
        match chunks.recv().await {
            Ok(c) => {
                started |= c.keyframe;
                if started {
                    file.write_all(&c.data)?;
                    n += 1;
                }
            }
            Err(RecvError::Lagged(k)) => bail!("lagged by {k}"),
            Err(RecvError::Closed) => break,
        }
    }
    println!("LIVE saved {n} chunks");
    Ok(())
}

fn fault(what: &str, device: &Path) -> Result<()> {
    if let "--kill-ffmpeg-at" | "--stop-ffmpeg-at" = what {
        let signal = if what.starts_with("--kill") { libc::SIGKILL } else { libc::SIGSTOP };
        for pid in children()? {
            // SAFETY: plain kill on our own child.
            unsafe { libc::kill(pid as i32, signal) };
        }
        return Ok(());
    }
    // Replaces the camera descriptor behind the library's back: a pipe that
    // never becomes readable looks like a hung camera, /dev/null like a
    // device that is gone.
    for entry in std::fs::read_dir("/proc/self/fd")?.flatten() {
        if std::fs::read_link(entry.path()).is_ok_and(|t| t == device) {
            let fd: i32 = entry.file_name().to_string_lossy().parse()?;
            if what == "--break-camera-at" {
                let null = std::fs::File::open("/dev/null")?;
                // SAFETY: both descriptors are valid.
                unsafe { libc::dup2(null.as_raw_fd(), fd) };
            } else {
                // SAFETY: as documented above; STREAMOFF takes a pointer to int.
                unsafe {
                    let mut kind = 1i32;
                    libc::ioctl(fd, 0x4004_5613, &mut kind);
                    let mut p = [0; 2];
                    libc::pipe(p.as_mut_ptr());
                    libc::dup2(p[0], fd);
                }
            }
        }
    }
    Ok(())
}

fn children() -> Result<Vec<u32>> {
    let me = std::process::id().to_string();
    let mut out = vec![];
    for e in std::fs::read_dir("/proc")?.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse() else { continue };
        let stat = std::fs::read_to_string(e.path().join("stat")).unwrap_or_default();
        let after = stat.rsplit(") ").next().unwrap_or("");
        if after.split(' ').nth(1) == Some(&me) {
            out.push(pid);
        }
    }
    Ok(out)
}

fn cpu_seconds(pid: u32) -> Result<f64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let f: Vec<&str> = stat.rsplit(") ").next().unwrap_or("").split(' ').collect();
    Ok((f[11].parse::<f64>()? + f[12].parse::<f64>()?) / 100.0)
}
