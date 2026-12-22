//! Drives `start` with generated video: a cut-out person moving over a plain
//! room. Needs models and a photo of full-length people with visible faces:
//!
//!   CCTV_MODELS=<dir> CCTV_PEOPLE=<image> cargo test -p cctv-vision -- --ignored --test-threads=1
use arc_swap::ArcSwap;
use cctv_core::{
    Config, Direction, Frame, Gallery, GalleryEntry, MotionState, NormRect, Passage, VisionEvent,
};
use cctv_vision::{
    Engine,
    engine::Eyes,
    geom::Rect,
    image::{Bgr, bgr_to_nv12},
    start,
};
use chrono::Utc;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

const W: usize = 1920;
const H: usize = 1080;

fn config() -> Config {
    let models = std::env::var("CCTV_MODELS").expect("CCTV_MODELS");
    let path = std::env::temp_dir().join(format!(
        "cctv-e2e-{}-{:?}.toml",
        std::process::id(),
        std::thread::current().id()
    ));
    let text = format!(
        "[storage]\ndata_dir='/nonexistent/data'\nkey_file='/nonexistent/key'\n[database]\nurl='postgresql:///unused'\n\
         [models]\ndir='{models}'\n[camera]\ndevice='/nonexistent'\ndoor={{x=0.29,y=0.10,w=0.26,h=0.85}}\n[vision]\ntrack_timeout_ms=1000\n"
    );
    std::fs::write(&path, text).unwrap();
    let cfg = Config::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    cfg
}

/// People cut out of the photo, best visible face first, 850 px tall.
fn people(engine: &Engine) -> Vec<Bgr> {
    let path = PathBuf::from(std::env::var("CCTV_PEOPLE").expect("CCTV_PEOPLE"));
    let img = Bgr::decode(&std::fs::read(path).unwrap()).unwrap();
    let img = img.resize(img.w & !1, img.h & !1);
    let f = frame_of(&img, 0);
    let mut found: Vec<(f32, Bgr)> = engine
        .persons(&f)
        .unwrap()
        .into_iter()
        .filter(|p| p.1 > 0.6)
        .filter_map(|(r, _)| {
            let face = *engine
                .faces_of(&f, &[r])
                .unwrap()
                .iter()
                .find(|x| r.contains(x.rect.cx(), x.rect.cy()))?;
            let cut = img.crop(r);
            let width = (cut.w * 850 / cut.h).max(1);
            Some((face.score, cut.resize(width, 850)))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    assert!(!found.is_empty(), "no usable person in the photo");
    found.into_iter().map(|f| f.1).collect()
}

fn frame_of(img: &Bgr, seq: u64) -> Frame {
    Frame {
        seq,
        captured_at: Utc::now(),
        width: img.w as u32,
        height: img.h as u32,
        nv12: bgr_to_nv12(img),
    }
}

fn room() -> Bgr {
    let mut img = Bgr::new(W, H);
    for y in 0..H {
        for x in 0..W {
            let door = (557..1056).contains(&x) && (108..1026).contains(&y);
            let c = if door { [60, 45, 40] } else { [195, 200, 205] };
            img.data[(y * W + x) * 3..][..3].copy_from_slice(&c);
        }
    }
    img
}

fn paste(img: &mut Bgr, what: &Bgr, x: i32, y: i32) {
    for j in 0..what.h as i32 {
        for i in 0..what.w as i32 {
            let (px, py) = (x + i, y + j);
            if (0..W as i32).contains(&px) && (0..H as i32).contains(&py) {
                let s = ((j * what.w as i32 + i) * 3) as usize;
                img.data[(py as usize * W + px as usize) * 3..][..3]
                    .copy_from_slice(&what.data[s..s + 3]);
            }
        }
    }
}

struct Rig {
    frames: watch::Sender<Option<Arc<Frame>>>,
    motion: watch::Sender<MotionState>,
    gallery: Gallery,
    events: mpsc::Receiver<VisionEvent>,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    seq: u64,
}

impl Rig {
    fn new(engine: Arc<Engine>, cfg: &Config) -> Self {
        let (frames, frames_rx) = watch::channel(None);
        let (motion, motion_rx) = watch::channel(MotionState::default());
        let (tx, events) = mpsc::channel(1000);
        let gallery: Gallery = Arc::new(ArcSwap::from_pointee(vec![]));
        let cancel = CancellationToken::new();
        let task = start(
            engine,
            cfg,
            frames_rx,
            motion_rx,
            gallery.clone(),
            tx,
            cancel.clone(),
        );
        Self {
            frames,
            motion,
            gallery,
            events,
            cancel,
            task,
            seq: 0,
        }
    }

    /// Shows `sprites` (image, x, y) for one frame at about 25 fps.
    async fn show(&mut self, sprites: &[(&Bgr, i32, i32)], moving: bool) {
        let mut img = room();
        sprites
            .iter()
            .for_each(|(s, x, y)| paste(&mut img, s, *x, *y));
        // Something always moves in the corner, away from the people.
        let corner = NormRect {
            x: 0.95,
            y: 0.0,
            w: 0.05,
            h: 0.05,
        };
        let regions = sprites
            .iter()
            .filter(|_| moving)
            .map(|(s, x, y)| {
                Rect::new(*x as f32, *y as f32, s.w as f32, s.h as f32).to_norm(W as f32, H as f32)
            })
            .chain([corner])
            .collect::<Vec<NormRect>>();
        self.seq += 1;
        self.motion.send_replace(MotionState {
            active: true,
            person: false,
            score: 0.1,
            regions,
        });
        self.frames
            .send_replace(Some(Arc::new(frame_of(&img, self.seq))));
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    async fn finish(mut self) -> (Vec<Passage>, usize) {
        self.cancel.cancel();
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .expect("vision did not stop")
            .unwrap();
        let (mut passages, mut updates) = (vec![], 0);
        while let Some(e) = self.events.recv().await {
            match e {
                VisionEvent::Passage(p) => passages.push(*p),
                VisionEvent::Tracks(_) => updates += 1,
                VisionEvent::Following(_) => {}
            }
        }
        (passages, updates)
    }
}

fn embedding(engine: &Engine, person: &Bgr) -> cctv_core::Embedding {
    let faces = engine
        .analyze_image(&person.encode_jpeg(95).unwrap())
        .unwrap();
    println!(
        "enrolment quality {:?}",
        faces.iter().map(|f| f.quality).collect::<Vec<_>>()
    );
    faces[0].embedding
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs models and a photo"]
async fn walking_in_is_one_identified_passage() {
    let cfg = config();
    let engine = Arc::new(Engine::new(&cfg).unwrap());
    let who = &people(&engine)[0];
    let mut rig = Rig::new(engine.clone(), &cfg);
    let gallery = rig.gallery.clone();
    for i in 0..90 {
        if i == 45 {
            // Registered while already in view.
            gallery.store(Arc::new(vec![GalleryEntry {
                person_id: 42,
                embedding: embedding(&engine, who),
            }]));
        }
        let x = 640 + (i - 15).max(0) * 12;
        rig.show(&[(who, x, 160)], true).await;
    }
    for _ in 0..60 {
        rig.show(&[], false).await;
    }
    let (passages, updates) = rig.finish().await;
    assert_eq!(passages.len(), 1);
    let p = &passages[0];
    println!(
        "{:?} person {:?} similarity {:?} updates {updates}",
        p.direction, p.person_id, p.similarity
    );
    assert_eq!(p.direction, Direction::In);
    assert_eq!(p.person_id, Some(42));
    assert!(p.ended_at > p.started_at && updates > 10);
    let face = p.face.as_ref().expect("face");
    assert!((cctv_vision::identity::dot(&face.embedding, &face.embedding) - 1.0).abs() < 1e-3);
    assert!(Bgr::decode(&face.crop_jpeg).unwrap().w > 40);
    let shot = Bgr::decode(&p.snapshot_jpeg).unwrap();
    assert_eq!((shot.w, shot.h), (W, H));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs models and a photo"]
async fn walking_out_is_reported_on_cancellation() {
    let cfg = config();
    let engine = Arc::new(Engine::new(&cfg).unwrap());
    let who = &people(&engine)[0];
    let mut rig = Rig::new(engine.clone(), &cfg);
    for i in 0..80 {
        rig.show(&[(who, (1500 - i * 14).max(640), 160)], true)
            .await;
    }
    let (passages, _) = rig.finish().await;
    assert_eq!(passages.len(), 1);
    assert_eq!(passages[0].direction, Direction::Out);
    assert_eq!(passages[0].person_id, None);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs models and a photo"]
async fn motionless_figure_is_not_logged() {
    let cfg = config();
    let engine = Arc::new(Engine::new(&cfg).unwrap());
    let who = &people(&engine)[0];
    let mut rig = Rig::new(engine.clone(), &cfg);
    let begin = std::time::Instant::now();
    while begin.elapsed() < Duration::from_secs(16) {
        rig.show(&[(who, 1300, 200)], false).await;
    }
    let (passages, updates) = rig.finish().await;
    assert!(passages.is_empty());
    // 16 s at 10 a second, but ignored after 10 s.
    assert!((50..125).contains(&updates), "{updates} updates");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs models and a photo"]
async fn two_people_crossing_are_two_passages() {
    let cfg = config();
    let engine = Arc::new(Engine::new(&cfg).unwrap());
    let all = people(&engine);
    assert!(all.len() >= 2, "the photo needs two people");
    let mut rig = Rig::new(engine.clone(), &cfg);
    let entry = |id, p| GalleryEntry {
        person_id: id,
        embedding: embedding(&engine, p),
    };
    rig.gallery
        .store(Arc::new(vec![entry(1, &all[0]), entry(2, &all[1])]));
    for i in 0..90 {
        rig.show(
            &[
                (&all[1], (1500 - i * 12).max(640), 160),
                (&all[0], 640 + i * 10, 160),
            ],
            true,
        )
        .await;
    }
    let (passages, _) = rig.finish().await;
    let mut got: Vec<_> = passages
        .iter()
        .map(|p| (p.person_id, p.direction))
        .collect();
    got.sort_by_key(|g| g.0);
    assert_eq!(got, [(Some(1), Direction::In), (Some(2), Direction::Out)]);
}
