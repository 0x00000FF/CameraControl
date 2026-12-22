//! Accuracy and speed checks on images the operator supplies.
//!
//!   eval lfw     <models> <lfw-dir> <pairs.txt>
//!   eval faces   <models> <image>...
//!   eval persons <models> <image>...
//!   eval bench   <models> <image>
//!   ffmpeg -re -i <video> -f rawvideo -pix_fmt nv12 - | eval video <models> <width> <height>
use anyhow::{Context, Result, bail};
use cctv_core::{Embedding, Frame, MotionState, VisionEvent, config::Vision};
use cctv_vision::{
    Engine,
    engine::Eyes,
    identity::dot,
    image::{Bgr, bgr_to_nv12},
};
use std::{collections::HashMap, io::Read, path::Path, sync::Arc, time::Instant};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

fn engine(models: &str, threads: usize) -> Result<Engine> {
    Engine::open(
        Path::new(models),
        &Vision {
            threads,
            ..Default::default()
        },
    )
}

fn frame(path: &str) -> Result<Frame> {
    let img = Bgr::decode(&std::fs::read(path)?)?;
    let img = img.resize(img.w & !1, img.h & !1);
    Ok(Frame {
        seq: 0,
        captured_at: Default::default(),
        width: img.w as u32,
        height: img.h as u32,
        nv12: bgr_to_nv12(&img),
    })
}

fn lfw(e: &Engine, dir: &str, pairs: &str) -> Result<()> {
    let mut cache: HashMap<String, Option<(Embedding, f32)>> = HashMap::new();
    let mut get = |name: &str, n: &str| -> Result<Option<(Embedding, f32)>> {
        let file = format!("{name}/{name}_{:0>4}.jpg", n);
        if let Some(v) = cache.get(&file) {
            return Ok(*v);
        }
        let bytes = std::fs::read(Path::new(dir).join(&file)).context(file.clone())?;
        let v = e
            .analyze_image(&bytes)?
            .first()
            .map(|f| (f.embedding, f.quality));
        cache.insert(file, v);
        Ok(v)
    };
    let (mut same, mut diff, mut missed) = (vec![], vec![], 0);
    for line in std::fs::read_to_string(pairs)?.lines() {
        let f: Vec<_> = line.split_whitespace().collect();
        let (a, b, is_same) = match f[..] {
            [n, a, b] => (get(n, a)?, get(n, b)?, true),
            [n, a, m, b] => (get(n, a)?, get(m, b)?, false),
            _ => continue,
        };
        match (a, b) {
            (Some(a), Some(b)) => {
                let entry = (dot(&a.0, &b.0), a.1.min(b.1));
                if is_same {
                    same.push(entry)
                } else {
                    diff.push(entry)
                }
            }
            _ => missed += 1,
        }
    }
    let mean = |v: &[(f32, f32)]| v.iter().map(|x| x.0).sum::<f32>() / v.len() as f32;
    println!(
        "same {} mean {:.3} | different {} mean {:.3} | no face {missed}",
        same.len(),
        mean(&same),
        diff.len(),
        mean(&diff)
    );
    for floor in [0.0, 0.35, 0.5] {
        let s: Vec<f32> = same.iter().filter(|x| x.1 >= floor).map(|x| x.0).collect();
        let d: Vec<f32> = diff.iter().filter(|x| x.1 >= floor).map(|x| x.0).collect();
        println!(
            "quality >= {floor}: {} same, {} different",
            s.len(),
            d.len()
        );
        for t in [0.30, 0.363, 0.40, 0.45] {
            let tp = s.iter().filter(|v| **v >= t).count() as f32;
            let fp = d.iter().filter(|v| **v >= t).count() as f32;
            let acc = (tp + d.len() as f32 - fp) / (s.len() + d.len()) as f32;
            println!(
                "  t={t:.3} accept same {:.2}%  accept different {:.2}%  accuracy {:.2}%",
                100.0 * tp / s.len() as f32,
                100.0 * fp / d.len() as f32,
                100.0 * acc
            );
        }
    }
    let mut q: Vec<f32> = cache.values().flatten().map(|v| v.1).collect();
    q.sort_by(f32::total_cmp);
    println!(
        "quality p5 {:.2} p50 {:.2} p95 {:.2}",
        q[q.len() / 20],
        q[q.len() / 2],
        q[q.len() * 19 / 20]
    );
    Ok(())
}

fn faces(e: &Engine, path: &str) -> Result<()> {
    let f = frame(path)?;
    let bodies: Vec<_> = e.persons(&f)?.iter().map(|p| p.0).collect();
    for face in e.faces_of(&f, &bodies)? {
        let q = e.candidate(&f, &face).map(|c| c.quality);
        println!(
            "{path} frame face {:?} score {:.3} quality {q:?}",
            face.rect, face.score
        );
    }
    for s in e.analyze_image(&std::fs::read(path)?)? {
        let v: Vec<String> = s.embedding.iter().map(|v| format!("{v:.5}")).collect();
        println!(
            "{path} photo quality {:.3} embedding {}",
            s.quality,
            v.join(",")
        );
    }
    Ok(())
}

fn bench(path: &str, models: &str) -> Result<()> {
    let f = frame(path)?;
    for threads in [1, 2, 4] {
        let e = engine(models, threads)?;
        let bodies: Vec<_> = e.persons(&f)?.iter().map(|p| p.0).take(1).collect();
        let face = *e
            .faces_of(&f, &bodies)?
            .first()
            .context("no face in the benchmark image")?;
        let cand = e.candidate(&f, &face).context("face too small")?;
        let time = |name: &str, run: &mut dyn FnMut() -> Result<()>| -> Result<()> {
            let mut ms = vec![];
            for _ in 0..60 {
                let t = Instant::now();
                run()?;
                ms.push(t.elapsed().as_secs_f64() * 1e3);
            }
            ms.sort_by(f64::total_cmp);
            println!(
                "threads {threads} {name:<22} median {:6.2} ms  p95 {:6.2} ms",
                ms[30], ms[57]
            );
            Ok(())
        };
        time("person detection", &mut || e.persons(&f).map(drop))?;
        time("face detection (1)", &mut || {
            e.faces_of(&f, &bodies).map(drop)
        })?;
        time("align + quality", &mut || {
            e.candidate(&f, &face);
            Ok(())
        })?;
        time("embedding", &mut || e.embed(&cand).map(drop))?;
        time("snapshot JPEG", &mut || {
            cctv_vision::image::frame_to_bgr(&f)
                .encode_jpeg(85)
                .map(drop)
        })?;
    }
    Ok(())
}

/// Runs the live worker on raw NV12 from standard input, paced by the writer.
fn video(e: Engine, models: &str, w: u32, h: u32) -> Result<()> {
    let text = format!(
        "[storage]\ndata_dir='/unused/data'\nkey_file='/unused/key'\n[database]\nurl='postgresql:///unused'\n\
         [models]\ndir='{models}'\n[camera]\ndevice='/unused'\n"
    );
    let path = std::env::temp_dir().join(format!("cctv-eval-{}.toml", std::process::id()));
    std::fs::write(&path, text)?;
    let cfg = cctv_core::Config::load(&path);
    std::fs::remove_file(&path)?;
    let cfg = cfg?;
    tokio::runtime::Runtime::new()?.block_on(async {
        let (frames, frames_rx) = watch::channel(None);
        let (_motion, motion_rx) = watch::channel(MotionState {
            active: true,
            ..Default::default()
        });
        let (tx, mut rx) = mpsc::channel(256);
        let cancel = CancellationToken::new();
        let task = cctv_vision::start(
            Arc::new(e),
            &cfg,
            frames_rx,
            motion_rx,
            Default::default(),
            tx,
            cancel.clone(),
        );
        let reader = tokio::task::spawn_blocking(move || {
            let mut seq = 0;
            let mut nv12 = vec![0; (w * h * 3 / 2) as usize];
            while std::io::stdin().lock().read_exact(&mut nv12).is_ok() {
                seq += 1;
                let f = Frame {
                    seq,
                    captured_at: chrono::Utc::now(),
                    width: w,
                    height: h,
                    nv12: nv12.clone(),
                };
                frames.send_replace(Some(Arc::new(f)));
            }
            cancel.cancel();
            frames
        });
        let (mut updates, mut boxes, mut passages) = (0, 0, 0);
        while let Some(event) = rx.recv().await {
            match event {
                VisionEvent::Tracks(t) => {
                    updates += 1;
                    boxes += t.tracks.len();
                }
                VisionEvent::Following(_) => {}
                VisionEvent::Passage(p) => {
                    passages += 1;
                    let s = (p.ended_at - p.started_at).num_milliseconds() as f32 / 1e3;
                    println!(
                        "track {} {s:.1} s face {:?}",
                        p.track_id,
                        p.face.as_ref().map(|f| f.quality)
                    );
                }
            }
        }
        reader.await?;
        task.await?;
        println!(
            "{passages} passages, {updates} updates, {:.1} people on average",
            boxes as f32 / updates.max(1) as f32
        );
        Ok(())
    })
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["lfw", models, dir, pairs] => lfw(&engine(models, 4)?, dir, pairs),
        ["faces", models, ref images @ ..] => {
            let e = engine(models, 4)?;
            images.iter().try_for_each(|i| faces(&e, i))
        }
        ["persons", models, ref images @ ..] => {
            let e = engine(models, 4)?;
            for i in images {
                println!("{i}: {:?}", e.persons(&frame(i)?)?);
            }
            Ok(())
        }
        ["video", models, w, h] => video(engine(models, 4)?, models, w.parse()?, h.parse()?),
        ["bench", models, image] => bench(image, models),
        _ => bail!("see the usage at the top of examples/eval.rs"),
    }
}
