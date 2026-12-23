//! Records once what the models see in a clip and answers from that later.
//! Rules for tracking, direction and identity can then be compared in seconds,
//! on the same detections.
use anyhow::{Context, Result, ensure};
use cctv_capture::replay::{self, Pace, Replay};
use cctv_core::{EMBEDDING_DIM, Embedding, Frame, Gallery, MotionState, NormRect};
use cctv_vision::{
    Engine,
    engine::{Candidate, Eyes, head_region},
    face::Face,
    geom::Rect,
    image::Bgr,
    offline::Stepper,
    tracker::Appearance,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{manifest::Clip, run};

/// People shorter than this part of the frame are not searched for faces.
const MIN_BODY: f32 = 0.08;

#[derive(Serialize, Deserialize)]
struct SeenFace {
    rect: [f32; 4],
    landmarks: [[f32; 2]; 5],
    score: f32,
    /// Quality and embedding, unless the face was too small.
    feature: Option<(f32, Vec<f32>)>,
}

#[derive(Serialize, Deserialize)]
struct Seen {
    /// Counted from zero.
    frame: u64,
    at: DateTime<Utc>,
    motion: Option<Vec<NormRect>>,
    /// x, y, w, h, score.
    people: Vec<[f32; 5]>,
    looks: Vec<Vec<f32>>,
    faces: Vec<SeenFace>,
}

fn file(dir: &Path, clip: &Clip) -> PathBuf {
    dir.join(format!("{}.json", clip.id.replace('/', "_")))
}

/// Looks at every `every`th frame in which something moves, and twice a
/// second at the others.
pub async fn record(
    clip: &Clip,
    engine: Arc<Engine>,
    o: &run::Options,
    dir: &Path,
    every: u64,
) -> Result<usize> {
    let out = file(dir, clip);
    if out.exists() {
        return Ok(0);
    }
    std::fs::create_dir_all(dir)?;
    let data = o.out.join("data").join(clip.id.replace('/', "_"));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data)?;
    let cfg = run::config(clip, o, &data)?;
    let seen = Arc::new(Mutex::new((Vec::<Seen>::new(), None::<anyhow::Error>)));
    let calm = u64::from(clip.fps / 2).max(1);
    let on_frame: replay::OnFrame = {
        let seen = seen.clone();
        Box::new(move |frame, motion| {
            let n = frame.seq - 1;
            if !n.is_multiple_of(if motion.active { every } else { calm }) {
                return;
            }
            let Ok(mut s) = seen.lock() else { return };
            if s.1.is_none() {
                match look(&engine, frame, motion) {
                    Ok(v) => s.0.push(v),
                    Err(e) => s.1 = Some(e),
                }
            }
        })
    };
    let lose = clip
        .lose_every
        .map(|k| Box::new(move |n: u64| n % k == k - 1) as Box<dyn FnMut(u64) -> bool + Send>);
    let replay = Replay {
        input: vec!["-i".into(), o.footage.join(&clip.file).into()],
        filter: clip.filter.clone(),
        pace: Pace::Fast,
        start_at: run::start_time(),
        clock_steps: vec![],
        lose,
        on_frame: Some(on_frame),
    };
    let (tx, mut rx) = mpsc::channel(256);
    let handle = replay::start(&cfg, replay, tx, CancellationToken::new())?;
    handle.join().await;
    while rx.recv().await.is_some() {}
    let _ = std::fs::remove_dir_all(&data);
    let (steps, failed) =
        std::mem::take(&mut *seen.lock().map_err(|_| anyhow::anyhow!("panicked"))?);
    if let Some(e) = failed {
        return Err(e);
    }
    ensure!(!steps.is_empty(), "no pictures came out of {}", clip.file);
    std::fs::write(&out, serde_json::to_vec(&steps)?)?;
    Ok(steps.len())
}

fn look(engine: &Engine, frame: &Arc<Frame>, motion: &MotionState) -> Result<Seen> {
    let people = engine.persons(frame)?;
    let tall: Vec<Rect> = people
        .iter()
        .map(|p| p.0)
        .filter(|r| r.h >= MIN_BODY * frame.height as f32)
        .collect();
    let mut faces = vec![];
    for f in engine.faces_of(frame, &tall)? {
        let feature = match engine.candidate(frame, &f) {
            Some(c) => Some((c.quality, engine.embed(&c)?.to_vec())),
            None => None,
        };
        faces.push(SeenFace {
            rect: [f.rect.x, f.rect.y, f.rect.w, f.rect.h],
            landmarks: f.landmarks,
            score: f.score,
            feature,
        });
    }
    Ok(Seen {
        frame: frame.seq - 1,
        at: frame.captured_at,
        motion: motion.active.then(|| motion.regions.clone()),
        looks: people
            .iter()
            .map(|p| engine.look(frame, &p.0).0.to_vec())
            .collect(),
        people: people
            .iter()
            .map(|(r, s)| [r.x, r.y, r.w, r.h, *s])
            .collect(),
        faces,
    })
}

/// The engine's answers of one clip.
struct Memory(HashMap<u64, Seen>);

impl Memory {
    fn of(&self, frame: &Frame) -> Result<&Seen> {
        self.0.get(&(frame.seq - 1)).context("frame not recorded")
    }
}

impl Eyes for Memory {
    fn persons(&self, frame: &Frame) -> Result<Vec<(Rect, f32)>> {
        let rect = |v: &[f32; 5]| (Rect::new(v[0], v[1], v[2], v[3]), v[4]);
        Ok(self.of(frame)?.people.iter().map(rect).collect())
    }
    fn look(&self, frame: &Frame, body: &Rect) -> Appearance {
        let found = self.of(frame).ok().and_then(|s| {
            let i = s
                .people
                .iter()
                .position(|p| p[..4] == [body.x, body.y, body.w, body.h])?;
            s.looks[i].as_slice().try_into().ok()
        });
        Appearance(found.expect("asked for a body that was not recorded"))
    }
    fn faces_of(&self, frame: &Frame, bodies: &[Rect]) -> Result<Vec<Face>> {
        let faces = self.of(frame)?.faces.iter().map(|f| Face {
            rect: Rect::new(f.rect[0], f.rect[1], f.rect[2], f.rect[3]),
            landmarks: f.landmarks,
            score: f.score,
        });
        Ok(faces
            .filter(|f| {
                bodies
                    .iter()
                    .any(|b| head_region(b).contains(f.rect.cx(), f.rect.cy()))
            })
            .collect())
    }
    fn candidate(&self, frame: &Frame, face: &Face) -> Option<Candidate> {
        let faces = &self.of(frame).ok()?.faces;
        let r = face.rect;
        let f = faces.iter().find(|f| f.rect == [r.x, r.y, r.w, r.h])?;
        let (quality, embedding) = f.feature.as_ref()?;
        // The picture is not kept, so its place carries the feature.
        let data = embedding.iter().flat_map(|v| v.to_le_bytes()).collect();
        Some(Candidate {
            quality: *quality,
            aligned: Bgr { w: 0, h: 0, data },
        })
    }
    fn embed(&self, c: &Candidate) -> Result<Embedding> {
        let (values, _) = c.aligned.data.as_chunks::<4>();
        let mut e = [0.0; EMBEDDING_DIM];
        ensure!(values.len() == e.len(), "not a recorded face");
        e.iter_mut()
            .zip(values)
            .for_each(|(e, v)| *e = f32::from_le_bytes(*v));
        Ok(e)
    }
    fn face_crop(&self, _: &Frame, _: Rect) -> Bgr {
        Bgr::new(1, 1)
    }
    fn picture(&self, _: &Frame) -> Bgr {
        Bgr::new(1, 1)
    }
}

/// Runs the pipeline on recorded detections. What concerns motion, files and
/// speed is taken from `whole`, an earlier full run of the clip.
pub fn replay(
    clip: &Clip,
    dir: &Path,
    o: &run::Options,
    whole: run::Outcome,
) -> Result<run::Outcome> {
    let from = file(dir, clip);
    let bytes = std::fs::read(&from).with_context(|| format!("reading {}", from.display()))?;
    let steps: Vec<Seen> = serde_json::from_slice(&bytes)?;
    let cfg = run::config(clip, o, Path::new("/nonexistent"))?;
    let frames: Vec<(Arc<Frame>, MotionState)> = steps
        .iter()
        .map(|s| {
            let motion = MotionState {
                active: s.motion.is_some(),
                person: false,
                score: 0.0,
                regions: s.motion.clone().unwrap_or_default(),
            };
            let frame = Frame {
                seq: s.frame + 1,
                captured_at: s.at,
                width: clip.size[0],
                height: clip.size[1],
                nv12: vec![],
            };
            (Arc::new(frame), motion)
        })
        .collect();
    let memory = Memory(steps.into_iter().map(|s| (s.frame, s)).collect());
    let mut stepper = Stepper::new(Arc::new(memory), &cfg, Gallery::default());
    stepper.jitter = o.jitter;
    let mut notes = run::Notes::default();
    for (frame, motion) in &frames {
        if let Some(events) = stepper.offer(frame, motion) {
            notes.steps.push(frame.seq - 1);
            notes.events(events);
        }
    }
    notes.events(stepper.finish());
    let mut faces = run::faces_of(&mut stepper, &mut notes);
    Ok(run::Outcome {
        clip: clip.clone(),
        tracks: run::tracks(&mut notes, &mut faces, clip),
        steps: notes.steps,
        ..whole
    })
}
