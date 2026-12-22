//! Lists cameras, controls and encoders, then starts and stops capture in one
//! process with every available encoder, alternating size and directory.
//!
//! cycle --config FILE. Recordings go below its data_dir. Controls that are
//! changed are put back.
use anyhow::{Context, Result, ensure};
use cctv_core::{
    Config,
    config::{BootConfig, RecordingMode},
};
use std::{
    collections::BTreeMap,
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter("warn").init();
    let path = PathBuf::from(std::env::args().nth(2).context("--config FILE")?);
    let base = Config::load(&path)?;
    let device = &base.camera.device;

    println!("{:#?}", cctv_capture::list_cameras());
    let before = cctv_capture::controls(device)?;
    for c in &before {
        println!(
            "{} {:?} {}..{} step {} default {} value {} inactive {} {:?}",
            c.name,
            c.kind,
            c.min,
            c.max,
            c.step,
            c.default,
            c.value,
            c.inactive,
            c.menu
                .iter()
                .map(|m| (m.value, &m.label))
                .collect::<Vec<_>>()
        );
    }

    let boot = BootConfig {
        database: base.database.clone(),
        models: base.models.clone(),
        key_file: base.storage.key_file.clone(),
        storage_roots: vec![base.storage.data_dir.clone()],
        server: base.server.clone(),
        ffmpeg: base.encoder.ffmpeg.clone(),
    };
    let t = Instant::now();
    let encoders = tokio::task::spawn_blocking(move || cctv_capture::probe_encoders(&boot)).await?;
    println!("probed in {:?}: {encoders:#?}", t.elapsed());

    for (fps, width) in [(30, 1234), (25, base.camera.width)] {
        let mut cfg = base.clone();
        (cfg.camera.fps, cfg.camera.width) = (fps, width);
        let e = cctv_capture::start(&cfg, mpsc::channel(1).0, CancellationToken::new())
            .err()
            .context("unsupported mode was accepted")?;
        println!("refused: {e:#}");
    }

    for (i, enc) in encoders.iter().filter(|e| e.available).enumerate() {
        let mut cfg = base.clone();
        cfg.recording.mode = RecordingMode::Continuous;
        (cfg.encoder.kind, cfg.encoder.codec) = (enc.encoder, enc.codec);
        if i % 2 == 1 {
            (cfg.camera.width, cfg.camera.height) = (1280, 720);
        }
        let name = format!("{:?}-{:?}", enc.encoder, enc.codec).to_lowercase();
        cfg.storage.data_dir = base.storage.data_dir.join(&name);
        std::fs::create_dir_all(&cfg.storage.data_dir)?;
        // Brightness is applied on open; an inactive one must be skipped.
        cfg.camera.controls = BTreeMap::from([
            ("brightness".into(), 5),
            ("white_balance_temperature".into(), 5000),
        ]);

        let (tx, mut rx) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        let began = Instant::now();
        let mut handle = cctv_capture::start(&cfg, tx, cancel.clone())?;
        let mut chunks = handle.live.chunks.subscribe();
        handle.live.init.wait_for(Option::is_some).await?;
        let up = began.elapsed();
        let mut live = std::fs::File::create(cfg.storage.data_dir.join("live.mp4"))?;
        live.write_all(&handle.live.init.borrow().clone().context("no init")?)?;
        let mut started = false;
        while began.elapsed() < Duration::from_secs(8) {
            let c = chunks.recv().await?;
            // Join late, as a viewer would.
            started |= c.keyframe && began.elapsed() > Duration::from_secs(3);
            if started {
                live.write_all(&c.data)?;
            }
        }
        ensure!(started, "no keyframe in the live feed");
        let stats = handle.stats.borrow().clone();
        let applied = cctv_capture::controls(device)?
            .into_iter()
            .find(|c| c.name == "brightness")
            .map(|c| c.value);
        let in_use = cctv_capture::list_cameras().iter().any(|c| c.in_use);
        let stopping = Instant::now();
        cancel.cancel();
        handle.join().await;
        let down = stopping.elapsed();
        let released = !cctv_capture::list_cameras().iter().any(|c| c.in_use);
        let mut files = vec![];
        while let Some(s) = rx.recv().await {
            files.push(s.path);
        }
        println!(
            "{name}: up {up:?}, down {down:?}, in use {in_use}, released {released}, brightness {applied:?}, {stats:?}\n  {files:?}"
        );
    }
    let old = before
        .iter()
        .filter(|c| c.name == "brightness")
        .map(|c| (c.name.clone(), c.value))
        .collect();
    cctv_capture::set_controls(device, &old)?;
    println!(
        "controls restored: {}",
        before
            .iter()
            .zip(cctv_capture::controls(device)?)
            .all(|(a, b)| a.inactive || a.value == b.value)
    );
    Ok(())
}
