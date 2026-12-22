//! Runs recorded footage through capture and vision and scores the result.
//! See docs/TESTING.md.
//!
//!   cctv-bench run   --manifest FILE --footage DIR --models DIR --out DIR
//!                    [--only TEXT] [--part tune|held] [--jobs N] [--threads N]
//!                    [--cache DIR] [--real-time] [--software] [--keep] [--again]
//!   cctv-bench score --out DIR [--part tune|held] [--only TEXT] [--failures]
//!   cctv-bench truth --manifest FILE --footage DIR [--only TEXT]
mod identity;
mod manifest;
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

fn run_clips(a: &Args) -> Result<()> {
    let clips = a.clips()?;
    let o = Arc::new(run::Options {
        footage: a.path("footage")?,
        models: a.path("models")?,
        out: a.path("out")?,
        real_time: a.flags.contains("real-time"),
        threads: a.number("threads", Vision::default().threads)?,
        software: a.flags.contains("software"),
        keep: a.flags.contains("keep"),
        cache: a.values.get("cache").map(PathBuf::from),
    });
    std::fs::create_dir_all(o.out.join("clips"))?;
    let jobs = a.number("jobs", 1)?.max(1);
    if o.real_time && jobs > 1 {
        bail!("--real-time measures speed, so it runs one clip at a time");
    }
    let clips: Arc<Vec<Clip>> = Arc::new(
        clips
            .into_iter()
            .filter(|c| a.flags.contains("again") || !result_file(&o.out, c).exists())
            .collect(),
    );
    println!("{} clips to run", clips.len());
    let next = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    let runtime = tokio::runtime::Runtime::new()?;
    let workers: Vec<_> = (0..jobs)
        .map(|_| {
            let (clips, next, failed, o) = (clips.clone(), next.clone(), failed.clone(), o.clone());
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
    let dir = a.path("out")?.join("clips");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .collect();
    files.sort();
    let mut all = vec![];
    for f in files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "json"))
    {
        let o: run::Outcome = serde_json::from_slice(&std::fs::read(f)?)
            .with_context(|| format!("reading {}", f.display()))?;
        if a.wants(&o.clip)? {
            all.push(o);
        }
    }
    Ok(all)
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
        "run" => run_clips(&a),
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
