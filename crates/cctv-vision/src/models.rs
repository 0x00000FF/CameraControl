//! ONNX sessions and output decoding for YOLOX, YuNet and SFace.
use anyhow::{Context, Result, anyhow, ensure};
use cctv_core::{EMBEDDING_DIM, Embedding, Frame};
use ort::{
    environment::Environment,
    logging::LogLevel,
    session::{Session, SessionOutputs, builder::GraphOptimizationLevel},
    value::TensorRef,
};
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
};

use crate::{
    face::{ALIGNED, Face},
    geom::{Rect, nms},
    image::{Bgr, frame_resized},
};

/// Person models with their width and height, best first; the first one present
/// is used. Cameras are wide, so a square is padding for almost half its area.
const PERSON_FILES: [(&str, (usize, usize)); 3] = [
    ("yolox_tiny_512x320_int8.onnx", (512, 320)),
    ("yolox_tiny_512x320.onnx", (512, 320)),
    ("yolox_tiny.onnx", (416, 416)),
];
const FACE_FILE: &str = "face_detection_yunet_2023mar.onnx";
const EMBED_FILE: &str = "face_recognition_sface_2021dec.onnx";

/// The published YuNet file has a fixed input size.
pub const FACE_SIDE: usize = 640;

/// Weak person boxes are kept to continue tracks, not to start them.
const PERSON_MIN_SCORE: f32 = 0.15;
const PERSON_NMS: f32 = 0.5;
const FACE_MIN_SCORE: f32 = 0.6;
const FACE_NMS: f32 = 0.3;

/// A model that is dropped on failure and loaded again on the next call.
struct Model {
    path: PathBuf,
    threads: usize,
    session: Mutex<Option<Session>>,
}

impl Model {
    fn open(dir: &Path, file: &str, threads: usize) -> Result<Self> {
        let path = dir.join(file);
        let session = Mutex::new(Some(load(&path, threads)?));
        Ok(Self {
            path,
            threads,
            session,
        })
    }

    fn run<R>(
        &self,
        (width, height): (usize, usize),
        input: &[f32],
        read: impl FnOnce(&SessionOutputs) -> Result<R>,
    ) -> Result<R> {
        let mut slot = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        let mut session = match slot.take() {
            Some(s) => s,
            None => load(&self.path, self.threads)?,
        };
        let result = (|| {
            let tensor =
                TensorRef::from_array_view(([1usize, 3, height, width], input)).map_err(ort_err)?;
            let outputs = session.run(ort::inputs![tensor]).map_err(ort_err)?;
            read(&outputs)
        })()
        .with_context(|| format!("running {}", self.path.display()));
        if result.is_ok() {
            *slot = Some(session);
        }
        result
    }
}

fn ort_err<T>(e: ort::Error<T>) -> anyhow::Error {
    anyhow!("{e}")
}

/// ONNX Runtime allows one environment per process and it cannot be rebuilt,
/// so it lives for good.
fn environment() -> Result<&'static Environment> {
    static ENV: OnceLock<Environment> = OnceLock::new();
    static INIT: Mutex<()> = Mutex::new(());
    let _guard = INIT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init()
        .with_name("cctv")
        .with_telemetry(false)
        .build()
        .map_err(ort_err)?;
    // The published models trigger harmless warnings by the hundred.
    env.set_log_level(LogLevel::Error);
    Ok(ENV.get_or_init(|| env))
}

fn load(path: &Path, threads: usize) -> Result<Session> {
    ensure!(
        path.is_file(),
        "model {} not found; run scripts/fetch-models.sh",
        path.display()
    );
    let build = || -> Result<Session> {
        Session::builder(environment()?)
            .map_err(ort_err)?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(ort_err)?
            .with_intra_threads(threads)
            .map_err(ort_err)?
            // Spinning would burn cores the encoder needs between frames.
            .with_intra_op_spinning(false)
            .map_err(ort_err)?
            .commit_from_file(path)
            .map_err(ort_err)
    };
    build().with_context(|| format!("loading model {}", path.display()))
}

fn output<'a>(outputs: &'a SessionOutputs, name: &str, len: usize) -> Result<&'a [f32]> {
    let value = outputs
        .get(name)
        .with_context(|| format!("no output {name}"))?;
    let (_, data) = value.try_extract_tensor::<f32>().map_err(ort_err)?;
    ensure!(
        data.len() == len,
        "output {name} has {} values, expected {len}",
        data.len()
    );
    Ok(data)
}

fn person_file(dir: &Path) -> (&'static str, (usize, usize)) {
    let present = PERSON_FILES.iter().find(|(f, _)| dir.join(f).is_file());
    *present.unwrap_or(&PERSON_FILES[0])
}

pub struct Models {
    person: Model,
    person_size: (usize, usize),
    face: Model,
    embed: Model,
}

impl Models {
    pub fn open(dir: &Path, threads: usize) -> Result<Self> {
        let threads = threads.max(1);
        let (file, person_size) = person_file(dir);
        if file != PERSON_FILES[0].0 {
            tracing::warn!(
                "{} not found in {}, using {file}; run scripts/fetch-models.sh",
                PERSON_FILES[0].0,
                dir.display()
            );
        }
        Ok(Self {
            person: Model::open(dir, file, threads)?,
            person_size,
            face: Model::open(dir, FACE_FILE, threads)?,
            embed: Model::open(dir, EMBED_FILE, threads)?,
        })
    }

    /// People in the whole frame, in frame pixels.
    pub fn persons(&self, frame: &Frame) -> Result<Vec<(Rect, f32)>> {
        let (fw, fh) = (frame.width as f32, frame.height as f32);
        let (pw, ph) = self.person_size;
        let scale = (pw as f32 / fw).min(ph as f32 / fh);
        let small = frame_resized(frame, (fw * scale) as usize, (fh * scale) as usize);
        let input = small.to_tensor(self.person_size, 114.0, false);
        let cells: usize = [8, 16, 32].iter().map(|s| (pw / s) * (ph / s)).sum();
        let found = self.person.run(self.person_size, &input, |out| {
            Ok(decode_persons(
                output(out, "output", cells * 85)?,
                self.person_size,
            ))
        })?;
        Ok(found
            .into_iter()
            .map(|(r, s)| {
                (
                    Rect::new(r.x / scale, r.y / scale, r.w / scale, r.h / scale).clip(fw, fh),
                    s,
                )
            })
            .collect())
    }

    /// Faces in an image no larger than [`FACE_SIDE`] on either side.
    pub fn faces(&self, img: &Bgr) -> Result<Vec<Face>> {
        ensure!(
            img.w <= FACE_SIDE && img.h <= FACE_SIDE,
            "face input {}x{} too large",
            img.w,
            img.h
        );
        let input = img.to_tensor((FACE_SIDE, FACE_SIDE), 0.0, false);
        self.face.run((FACE_SIDE, FACE_SIDE), &input, |out| {
            let mut faces = Vec::new();
            for stride in [8, 16, 32] {
                let n = (FACE_SIDE / stride).pow(2);
                let get =
                    |kind: &str, width: usize| output(out, &format!("{kind}_{stride}"), n * width);
                decode_faces(
                    stride,
                    get("cls", 1)?,
                    get("obj", 1)?,
                    get("bbox", 4)?,
                    get("kps", 10)?,
                    &mut faces,
                );
            }
            Ok(nms(faces, FACE_NMS, |f| (f.rect, f.score)))
        })
    }

    /// L2-normalised feature of an aligned 112x112 face.
    pub fn embed(&self, aligned: &Bgr) -> Result<Embedding> {
        ensure!(
            aligned.w == ALIGNED && aligned.h == ALIGNED,
            "face is not aligned"
        );
        let input = aligned.to_tensor((ALIGNED, ALIGNED), 0.0, true);
        let raw = self.embed.run((ALIGNED, ALIGNED), &input, |out| {
            let mut e = [0f32; EMBEDDING_DIM];
            e.copy_from_slice(output(out, "fc1", EMBEDDING_DIM)?);
            Ok(e)
        })?;
        crate::identity::normalised(raw).context("SFace returned an empty feature")
    }
}

/// YOLOX without in-graph decoding: centre offsets and log sizes per cell.
fn decode_persons(out: &[f32], (width, height): (usize, usize)) -> Vec<(Rect, f32)> {
    let mut rows = out.as_chunks::<85>().0.iter();
    let mut found = Vec::new();
    for stride in [8usize, 16, 32] {
        let n = width / stride;
        let s = stride as f32;
        for (i, p) in rows.by_ref().take(n * (height / stride)).enumerate() {
            let score = p[4] * p[5];
            if score < PERSON_MIN_SCORE {
                continue;
            }
            let (cx, cy) = ((p[0] + (i % n) as f32) * s, (p[1] + (i / n) as f32) * s);
            let (w, h) = (p[2].exp() * s, p[3].exp() * s);
            if w.is_finite() && h.is_finite() {
                found.push((Rect::new(cx - w / 2.0, cy - h / 2.0, w, h), score));
            }
        }
    }
    nms(found, PERSON_NMS, |d| *d)
}

/// OpenCV `FaceDetectorYN::postProcess` for one stride.
fn decode_faces(
    stride: usize,
    cls: &[f32],
    obj: &[f32],
    bbox: &[f32],
    kps: &[f32],
    faces: &mut Vec<Face>,
) {
    let n = FACE_SIDE / stride;
    let s = stride as f32;
    for i in 0..n * n {
        let score = (cls[i].clamp(0.0, 1.0) * obj[i].clamp(0.0, 1.0)).sqrt();
        if score.is_nan() || score < FACE_MIN_SCORE {
            continue;
        }
        let (c, r) = ((i % n) as f32, (i / n) as f32);
        let b = &bbox[i * 4..][..4];
        let k = &kps[i * 10..][..10];
        let (cx, cy) = ((c + b[0]) * s, (r + b[1]) * s);
        let (w, h) = (b[2].exp() * s, b[3].exp() * s);
        faces.push(Face {
            rect: Rect::new(cx - w / 2.0, cy - h / 2.0, w, h),
            landmarks: std::array::from_fn(|j| [(k[2 * j] + c) * s, (k[2 * j + 1] + r) * s]),
            score,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yolox_cells_decode_to_pixels() {
        let side = 64;
        let cells = 64 + 16 + 4;
        let mut out = vec![0f32; cells * 85];
        // Second row, third column of the stride 16 grid.
        let i = 64 + 4 + 2;
        out[i * 85..][..6].copy_from_slice(&[0.5, 0.5, 0.0, 2f32.ln(), 0.9, 0.9]);
        let got = decode_persons(&out, (side, side));
        assert_eq!(got.len(), 1);
        let (r, s) = got[0];
        assert!((s - 0.81).abs() < 1e-5);
        assert!((r.cx() - 40.0).abs() < 1e-3 && (r.cy() - 24.0).abs() < 1e-3);
        assert!((r.w - 16.0).abs() < 1e-3 && (r.h - 32.0).abs() < 1e-3);
    }

    #[test]
    fn yunet_cells_decode_to_pixels() {
        let n = (FACE_SIDE / 32) * (FACE_SIDE / 32);
        let (mut cls, mut obj, mut bbox, mut kps) = (
            vec![0.0; n],
            vec![0.0; n],
            vec![0.0; n * 4],
            vec![0.0; n * 10],
        );
        let i = FACE_SIDE / 32 + 3;
        (cls[i], obj[i]) = (0.81, 1.5);
        bbox[i * 4] = 0.25;
        kps[i * 10 + 1] = 0.5;
        cls[0] = f32::NAN;
        let mut faces = vec![];
        decode_faces(32, &cls, &obj, &bbox, &kps, &mut faces);
        assert_eq!(faces.len(), 1);
        assert!((faces[0].score - 0.9).abs() < 1e-5);
        assert_eq!(faces[0].rect, Rect::new(88.0, 16.0, 32.0, 32.0));
        assert_eq!(faces[0].landmarks[0], [96.0, 48.0]);
    }

    #[test]
    #[ignore = "needs CCTV_MODELS"]
    fn model_is_reloaded_after_a_failure() {
        let dir = std::env::var("CCTV_MODELS").expect("CCTV_MODELS");
        let m = Model::open(Path::new(&dir), EMBED_FILE, 1).unwrap();
        let bad = m.run((64, 64), &[0.0; 3 * 64 * 64], |_| Ok(()));
        assert!(format!("{:#}", bad.unwrap_err()).contains(EMBED_FILE));
        assert!(m.session.lock().unwrap().is_none());
        m.run(
            (ALIGNED, ALIGNED),
            &[0.0; 3 * ALIGNED * ALIGNED],
            |_| Ok(()),
        )
        .unwrap();
        assert!(m.session.lock().unwrap().is_some());
    }

    #[test]
    fn missing_model_is_an_error_naming_the_file() {
        let e = Models::open(Path::new("/nonexistent"), 1).err().unwrap();
        assert!(format!("{e:#}").contains("/nonexistent/yolox_tiny_512x320_int8.onnx"));
    }

    #[test]
    fn older_person_model_is_used_until_the_new_one_is_there() {
        let dir = std::env::temp_dir().join(format!("cctv-models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("yolox_tiny.onnx"), b"").unwrap();
        assert_eq!(person_file(&dir), ("yolox_tiny.onnx", (416, 416)));
        std::fs::write(dir.join("yolox_tiny_512x320_int8.onnx"), b"").unwrap();
        assert_eq!(person_file(&dir).1, (512, 320));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
