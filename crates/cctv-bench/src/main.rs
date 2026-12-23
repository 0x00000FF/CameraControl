//! Runs recorded footage through capture and vision and scores the result.
//! See docs/TESTING.md.
//!
//!   cctv-bench run   --manifest FILE --footage DIR --models DIR --out DIR
//!                    [--only TEXT] [--part tune|held] [--jobs N] [--threads N]
//!                    [--real-time [--enrol DIR]] [--software] [--keep] [--again]
//!   cctv-bench record ... --memory DIR [--every N]     what the models see, once
//!   cctv-bench again  ... --memory DIR --whole DIR [--fps N] [--jitter SEED]    rules only, in seconds
//!   cctv-bench score --out DIR [--part tune|held] [--only TEXT] [--failures]
//!   cctv-bench truth --manifest FILE --footage DIR [--only TEXT]
mod identity;
mod manifest;
mod recall;
mod report;
mod run;
mod score;
mod truth;

use anyhow::{Context, Result, bail};
use cctv_core::config::Vision;
use cctv_vision::Engine;
use manifest::{Clip, Manifest, Part};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

struct Args {
    values: HashMap<String, String>,
    flags: HashSet<String>,
}

impl Args {
    fn parse(args: impl Iterator<Item = String>) -> Result<Self> {
        let mut a = Self {
            values: HashMap::new(),
            flags: HashSet::new(),
        };
        let mut args = args.peekable();
        while let Some(k) = args.next() {
            let k = k
                .strip_prefix("--")
                .with_context(|| format!("unexpected {k}"))?
                .to_owned();
            match args.next_if(|v| !v.starts_with("--")) {
                Some(v) => drop(a.values.insert(k, v)),
                None => drop(a.flags.insert(k)),
            }
        }
        Ok(a)
    }
    fn path(&self, k: &str) -> Result<PathBuf> {
        Ok(self
            .values
            .get(k)
            .with_context(|| format!("--{k} is required"))?
            .into())
    }
    fn number(&self, k: &str, default: usize) -> Result<usize> {
        self.values.get(k).map_or(Ok(default), |v| {
            v.parse().with_context(|| format!("--{k} needs a number"))
        })
    }
    /// Whether the options select this clip.
    fn wants(&self, c: &Clip) -> Result<bool> {
        let part = match self.values.get("part").map(String::as_str) {
            None => None,
            Some("tune") => Some(Part::Tune),
            Some("held") => Some(Part::Held),
            Some(p) => bail!("no part {p}"),
        };
        let named = self
            .values
            .get("only")
            .is_none_or(|t| t.split(',').any(|t| c.id.contains(t)));
        Ok(named && part.is_none_or(|p| p == c.part))
    }
    fn clips(&self) -> Result<Vec<Clip>> {
        let mut clips = Manifest::load(&self.path("manifest")?)?.clip;
        let mut bad = Ok(());
        clips.retain(|c| {
            self.wants(c).unwrap_or_else(|e| {
                bad = Err(e);
                false
            })
        });
        bad.map(|()| clips)
    }
}

fn result_file(out: &Path, clip: &Clip) -> PathBuf {
    out.join("clips")
        .join(format!("{}.json", clip.id.replace('/', "_")))
}

fn options(a: &Args) -> Result<run::Options> {
    Ok(run::Options {
        footage: a.path("footage")?,
        models: a.path("models")?,
        out: a.path("out")?,
        real_time: a.flags.contains("real-time"),
        threads: a.number("threads", Vision::default().threads)?,
        gallery: match a.values.get("enrol") {
            Some(dir) => identity::gallery(&identity::samples(&read_outcomes(Path::new(dir))?)),
            None => vec![],
        },
        fps: a
            .values
            .get("fps")
            .map(|v| v.parse())
            .transpose()
            .context("--fps")?,
        jitter: a.number("jitter", 0)? as u64,
        software: a.flags.contains("software"),
        keep: a.flags.contains("keep"),
    })
}

/// Runs the rules again on what `record` kept.
fn again(a: &Args) -> Result<()> {
    let (o, memory, whole) = (options(a)?, a.path("memory")?, a.path("whole")?);
    std::fs::create_dir_all(o.out.join("clips"))?;
    let clips = a.clips()?;
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..a.number("jobs", 4).unwrap_or(4) {
            s.spawn(|| {
                while let Some(c) = clips.get(next.fetch_add(1, Relaxed)) {
                    let done = || {
                        let whole =
                            serde_json::from_slice(&std::fs::read(result_file(&whole, c))?)?;
                        let r = recall::replay(c, &memory, &o, whole)?;
                        anyhow::Ok(std::fs::write(
                            result_file(&o.out, c),
                            serde_json::to_vec(&r)?,
                        )?)
                    };
                    if let Err(e) = done() {
                        eprintln!("{} skipped: {e:#}", c.id);
                    }
                }
            });
        }
    });
    Ok(())
}

fn run_clips(a: &Args, memory: Option<PathBuf>) -> Result<()> {
    let clips = a.clips()?;
    let every = a.number("every", 2)? as u64;
    let o = Arc::new(options(a)?);
    std::fs::create_dir_all(o.out.join("clips"))?;
    let jobs = a.number("jobs", 1)?.max(1);
    if o.real_time && jobs > 1 {
        bail!("--real-time measures speed, so it runs one clip at a time");
    }
    let clips: Arc<Vec<Clip>> = Arc::new(
        clips
            .into_iter()
            .filter(|c| {
                memory.is_some() || a.flags.contains("again") || !result_file(&o.out, c).exists()
            })
            .collect(),
    );
    println!("{} clips to run", clips.len());
    let next = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    let runtime = tokio::runtime::Runtime::new()?;
    let workers: Vec<_> = (0..jobs)
        .map(|_| {
            let (clips, next, failed, o, memory) = (
                clips.clone(),
                next.clone(),
                failed.clone(),
                o.clone(),
                memory.clone(),
            );
            // One engine each: a session serves one caller at a time.
            let engine = Arc::new(Engine::open(
                &o.models,
                &Vision {
                    threads: o.threads,
                    ..Default::default()
                },
            )?);
            Ok(runtime.spawn(async move {
                while let Some(c) = clips.get(next.fetch_add(1, Relaxed)) {
                    if let Some(dir) = &memory {
                        match recall::record(c, engine.clone(), &o, dir, every).await {
                            Ok(n) => println!("{} {n} pictures", c.id),
                            Err(e) => {
                                failed.fetch_add(1, Relaxed);
                                eprintln!("{} FAILED: {e:#}", c.id);
                            }
                        }
                        continue;
                    }
                    let done = async {
                        let r = run::clip(c, engine.clone(), &o).await?;
                        std::fs::write(result_file(&o.out, c), serde_json::to_vec(&r)?)?;
                        anyhow::Ok(r)
                    };
                    match done.await {
                        Ok(r) => println!(
                            "{} {:.0} s in {:.0} s, {} annotated, {} logged",
                            c.id,
                            r.seconds,
                            r.load.wall_s,
                            r.truth.passed.len(),
                            r.tracks.iter().filter(|t| t.logged).count()
                        ),
                        Err(e) => {
                            failed.fetch_add(1, Relaxed);
                            eprintln!("{} FAILED: {e:#}", c.id);
                        }
                    }
                }
            }))
        })
        .collect::<Result<_>>()?;
    runtime.block_on(async {
        for w in workers {
            w.await?;
        }
        anyhow::Ok(())
    })?;
    let failed = failed.load(Relaxed);
    if failed > 0 {
        bail!("{failed} clips failed");
    }
    Ok(())
}

fn outcomes(a: &Args) -> Result<Vec<run::Outcome>> {
    let mut all = read_outcomes(&a.path("out")?)?;
    if let Some(f) = a.values.get("manifest") {
        // Doors and tags may have been corrected since the run.
        let clips = Manifest::load(Path::new(f))?.clip;
        let mut now: HashMap<String, Clip> = clips.into_iter().map(|c| (c.id.clone(), c)).collect();
        for o in &mut all {
            if let Some(c) = now.remove(&o.clip.id) {
                o.clip = c;
            }
        }
    }
    let mut wanted = vec![];
    for o in all {
        if a.wants(&o.clip)? {
            wanted.push(o);
        }
    }
    Ok(wanted)
}

fn read_outcomes(out: &Path) -> Result<Vec<run::Outcome>> {
    let dir = out.join("clips");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|f| f.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|f| {
            serde_json::from_slice(&std::fs::read(f)?)
                .with_context(|| format!("reading {}", f.display()))
        })
        .collect()
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let a = Args::parse(args)?;
    match command.as_str() {
        "run" => run_clips(&a, None),
        "record" => run_clips(&a, Some(a.path("memory")?)),
        "again" => again(&a),
        "score" => report::print(&outcomes(&a)?, a.flags.contains("failures")),
        "truth" => {
            for c in a.clips()? {
                let t = truth::load(&c, &a.path("footage")?)?;
                let known = t.passed.iter().filter(|p| p.direction.is_some()).count();
                println!(
                    "{} {} passages, {known} with a direction",
                    c.id,
                    t.passed.len()
                );
            }
            Ok(())
        }
        _ => bail!("see the top of crates/cctv-bench/src/main.rs"),
    }
}
