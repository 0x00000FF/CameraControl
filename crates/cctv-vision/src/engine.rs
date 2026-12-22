//! The models and what is asked of them.
use anyhow::Result;
use cctv_core::{Config, Embedding, FaceSample, Frame, config::Vision};
use std::path::Path;

use crate::{
    face::{Face, align, quality},
    geom::{Rect, nms},
    image::{Bgr, check_frame, frame_region, frame_to_bgr},
    models::{FACE_SIDE, Models},
    tracker::Appearance,
};

/// Faces below this quality are never used for identity.
pub const QUALITY_FLOOR: f32 = 0.35;
/// In an enrolment photo, faces narrower than this part of the largest are
/// background, such as a picture on the wall.
const BACKGROUND_FACE: f32 = 0.25;
const CROP_SIDE: usize = 256;

/// Loaded models, shared by the live pipeline and enrolment.
pub struct Engine {
    models: Models,
    min_face_px: f32,
}

/// What the pipeline asks about a picture. The engine answers with the models;
/// crates/cctv-bench answers from a recording of such answers, so that tracking
/// and identity rules can be compared without decoding or inference.
#[doc(hidden)]
pub trait Eyes: Send + Sync {
    fn persons(&self, frame: &Frame) -> Result<Vec<(Rect, f32)>>;
    fn look(&self, frame: &Frame, body: &Rect) -> Appearance;
    fn faces_of(&self, frame: &Frame, bodies: &[Rect]) -> Result<Vec<Face>>;
    fn candidate(&self, frame: &Frame, face: &Face) -> Option<Candidate>;
    fn embed(&self, c: &Candidate) -> Result<Embedding>;
    /// Picture of a face for people to look at.
    fn face_crop(&self, frame: &Frame, face: Rect) -> Bgr;
    fn picture(&self, frame: &Frame) -> Bgr;
}

/// A face cut out and scored, not yet embedded.
pub struct Candidate {
    pub quality: f32,
    pub aligned: Bgr,
}

impl Engine {
    /// Loads every model. Fails when a file is missing or damaged.
    pub fn new(cfg: &Config) -> Result<Self> {
        Self::open(&cfg.models.dir, &cfg.vision)
    }

    #[doc(hidden)]
    pub fn open(models: &Path, cfg: &Vision) -> Result<Self> {
        Ok(Self {
            models: Models::open(models, cfg.threads)?,
            min_face_px: cfg.min_face_px as f32,
        })
    }

    /// Finds, scores and embeds the faces of an uploaded JPEG, PNG or WebP,
    /// largest first. Blocks for some tens of milliseconds. An empty result
    /// means no face; low quality is reported, not filtered.
    pub fn analyze_image(&self, bytes: &[u8]) -> Result<Vec<FaceSample>> {
        let img = Bgr::decode(bytes)?;
        let mut faces = self.photo_faces(&img)?;
        faces.sort_by(|a, b| b.rect.w.total_cmp(&a.rect.w));
        let floor = faces.first().map_or(0.0, |f| f.rect.w * BACKGROUND_FACE);
        faces.retain(|f| f.rect.w >= floor);
        faces
            .iter()
            .filter_map(|f| {
                let aligned = align(&img, &f.landmarks)?;
                Some(self.models.embed(&aligned).and_then(|embedding| {
                    Ok(FaceSample {
                        embedding,
                        quality: quality(f, &aligned),
                        crop_jpeg: face_crop(&img, f.rect).encode_jpeg(90)?,
                    })
                }))
            })
            .collect()
    }

    /// YuNet misses faces that fill its input, so the photo is also tried at
    /// smaller scales.
    fn photo_faces(&self, img: &Bgr) -> Result<Vec<Face>> {
        let side = img.w.max(img.h) as f32;
        let mut found: Vec<Face> = Vec::new();
        for target in [FACE_SIDE as f32, FACE_SIDE as f32 / 2.5] {
            let scale = (target / side).min(1.0);
            let small = img.resize(scaled(img.w, scale), scaled(img.h, scale));
            for f in self.models.faces(&small)? {
                let f = f.unproject(scale, 0.0, 0.0);
                // Landmarks from the larger scale are more exact.
                if found.iter().all(|k| k.rect.iou(&f.rect) < 0.3) {
                    found.push(f);
                }
            }
        }
        Ok(found)
    }
}

impl Eyes for Engine {
    fn persons(&self, frame: &Frame) -> Result<Vec<(Rect, f32)>> {
        check_frame(frame)?;
        self.models.persons(frame)
    }

    /// Faces near the top of the given bodies, in frame pixels. The area is
    /// taken at native resolution, because shrinking 1080p to the model input
    /// would leave a face at the door with a third of its pixels.
    fn faces_of(&self, frame: &Frame, bodies: &[Rect]) -> Result<Vec<Face>> {
        check_frame(frame)?;
        let mut found = Vec::new();
        for body in bodies {
            let (region, dx, dy) = frame_region(frame, head_region(body));
            let scale = (FACE_SIDE as f32 / region.w.max(region.h) as f32).min(1.0);
            let region = region.resize(scaled(region.w, scale), scaled(region.h, scale));
            found.extend(
                self.models
                    .faces(&region)?
                    .iter()
                    .map(|f| f.unproject(scale, dx, dy)),
            );
        }
        Ok(nms(found, 0.3, |f| (f.rect, f.score)))
    }

    /// The face cut out for embedding, or `None` when it is too small.
    fn candidate(&self, frame: &Frame, face: &Face) -> Option<Candidate> {
        if face.rect.w.max(face.rect.h) < self.min_face_px {
            return None;
        }
        let (region, dx, dy) = frame_region(frame, grown(face.rect, 2.4));
        let local = face.unproject(1.0, -dx, -dy);
        let aligned = align(&region, &local.landmarks)?;
        Some(Candidate {
            quality: quality(face, &aligned),
            aligned,
        })
    }

    fn embed(&self, c: &Candidate) -> Result<Embedding> {
        self.models.embed(&c.aligned)
    }

    fn look(&self, frame: &Frame, body: &Rect) -> Appearance {
        Appearance::of(frame, body)
    }

    fn face_crop(&self, frame: &Frame, face: Rect) -> Bgr {
        shrink_crop(frame_region(frame, grown(face, 1.6)).0)
    }

    fn picture(&self, frame: &Frame) -> Bgr {
        frame_to_bgr(frame)
    }
}

fn scaled(n: usize, scale: f32) -> usize {
    ((n as f32 * scale).round() as usize).max(1)
}

/// Where the head of a person can be. A body cut off by the frame or seen
/// steeply from above is short, so the head takes up more of it.
pub fn head_region(body: &Rect) -> Rect {
    let h = (body.h * 0.5).max(body.h.min(body.w * 0.9));
    Rect::new(
        body.x - body.w * 0.1,
        body.y - body.h * 0.08,
        body.w * 1.2,
        h + body.h * 0.08,
    )
}

fn grown(r: Rect, factor: f32) -> Rect {
    let side = r.w.max(r.h) * factor;
    Rect::new(r.cx() - side / 2.0, r.cy() - side / 2.0, side, side)
}

fn shrink_crop(img: Bgr) -> Bgr {
    let side = img.w.max(img.h);
    if side <= CROP_SIDE {
        return img;
    }
    let s = CROP_SIDE as f32 / side as f32;
    img.resize(scaled(img.w, s), scaled(img.h, s))
}

fn face_crop(img: &Bgr, face: Rect) -> Bgr {
    shrink_crop(img.crop(grown(face, 1.6)))
}
