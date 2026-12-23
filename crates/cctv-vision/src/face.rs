//! Face geometry: alignment for SFace and the quality score.
use crate::{geom::Rect, image::Bgr};

pub const ALIGNED: usize = 112;

/// Landmark positions SFace was trained on, in YuNet order: right eye, left
/// eye, nose tip, right mouth corner, left mouth corner (subject's right).
const TEMPLATE: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

#[derive(Debug, Clone, Copy)]
pub struct Face {
    pub rect: Rect,
    pub landmarks: [[f32; 2]; 5],
    pub score: f32,
}

impl Face {
    /// Undo a crop at `(dx, dy)` that was then multiplied by `scale`.
    pub fn unproject(&self, scale: f32, dx: f32, dy: f32) -> Face {
        let r = self.rect;
        Face {
            rect: Rect::new(r.x / scale + dx, r.y / scale + dy, r.w / scale, r.h / scale),
            landmarks: self
                .landmarks
                .map(|[x, y]| [x / scale + dx, y / scale + dy]),
            score: self.score,
        }
    }
}

/// Rotation, uniform scale and translation:
/// `x' = a*x - b*y + tx`, `y' = b*x + a*y + ty`.
#[derive(Debug, Clone, Copy)]
pub struct Similarity {
    pub a: f32,
    pub b: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Similarity {
    /// Least-squares fit without reflection. In two dimensions this closed
    /// form equals the SVD solution in OpenCV's `FaceRecognizerSF`.
    pub fn fit(src: &[[f32; 2]; 5], dst: &[[f32; 2]; 5]) -> Option<Self> {
        let mean = |p: &[[f32; 2]; 5]| {
            let s = p.iter().fold([0f64; 2], |s, q| {
                [s[0] + f64::from(q[0]), s[1] + f64::from(q[1])]
            });
            [s[0] / 5.0, s[1] / 5.0]
        };
        let (ms, md) = (mean(src), mean(dst));
        let (mut dot, mut cross, mut var) = (0.0, 0.0, 0.0);
        for (s, d) in src.iter().zip(dst) {
            let (sx, sy) = (f64::from(s[0]) - ms[0], f64::from(s[1]) - ms[1]);
            let (dx, dy) = (f64::from(d[0]) - md[0], f64::from(d[1]) - md[1]);
            dot += sx * dx + sy * dy;
            cross += sx * dy - sy * dx;
            var += sx * sx + sy * sy;
        }
        let (a, b) = (dot / var, cross / var);
        if !(a.is_finite() && b.is_finite()) || a.hypot(b) < 1e-6 {
            return None;
        }
        Some(Self {
            a: a as f32,
            b: b as f32,
            tx: (md[0] - a * ms[0] + b * ms[1]) as f32,
            ty: (md[1] - b * ms[0] - a * ms[1]) as f32,
        })
    }

    pub fn scale(&self) -> f32 {
        self.a.hypot(self.b)
    }

    pub fn inverse(&self, x: f32, y: f32) -> (f32, f32) {
        let (x, y) = (x - self.tx, y - self.ty);
        let d = self.a * self.a + self.b * self.b;
        ((self.a * x + self.b * y) / d, (self.a * y - self.b * x) / d)
    }
}

/// OpenCV `alignCrop`. Faces more than twice too large are averaged down,
/// which the reference does not do and which avoids aliasing on big photos.
pub fn align(img: &Bgr, landmarks: &[[f32; 2]; 5]) -> Option<Bgr> {
    let m = Similarity::fit(landmarks, &TEMPLATE)?;
    let n = ((1.0 / m.scale()).floor() as usize).clamp(1, 12);
    let mut out = Bgr::new(ALIGNED, ALIGNED);
    for y in 0..ALIGNED {
        for x in 0..ALIGNED {
            let mut acc = [0f32; 3];
            for j in 0..n {
                for i in 0..n {
                    let off = |k: usize| (k as f32 + 0.5) / n as f32 - 0.5;
                    let (u, v) = m.inverse(x as f32 + off(i), y as f32 + off(j));
                    let p = img.sample(u, v);
                    (0..3).for_each(|c| acc[c] += p[c]);
                }
            }
            let o = (y * ALIGNED + x) * 3;
            (0..3).for_each(|c| out.data[o + c] = (acc[c] / (n * n) as f32).round() as u8);
        }
    }
    Some(out)
}

fn ramp(v: f32, lo: f32, hi: f32) -> f32 {
    ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// 1 facing the camera, 0 in profile or looking far down.
pub fn frontality(lm: &[[f32; 2]; 5]) -> f32 {
    let mid = |a: [f32; 2], b: [f32; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
    let (eyes, mouth) = (mid(lm[0], lm[1]), mid(lm[3], lm[4]));
    let eye = [lm[1][0] - lm[0][0], lm[1][1] - lm[0][1]];
    let (d_eye, d_vert) = (
        eye[0].hypot(eye[1]),
        (mouth[0] - eyes[0]).hypot(mouth[1] - eyes[1]),
    );
    if d_eye < 1.0 || d_vert < 1.0 {
        return 0.0;
    }
    let u = [eye[0] / d_eye, eye[1] / d_eye];
    let nose = [lm[2][0] - eyes[0], lm[2][1] - eyes[1]];
    let yaw = (nose[0] * u[0] + nose[1] * u[1]).abs() / d_eye;
    let drop = (nose[1] * u[0] - nose[0] * u[1]) / d_vert;
    let width = d_eye / d_vert / 0.87;
    (1.0 - ramp(yaw, 0.08, 0.5))
        * (1.0 - ramp((drop - 0.5).abs(), 0.12, 0.45))
        * ramp(width, 0.25, 0.75)
}

fn grey(img: &Bgr, x: usize, y: usize) -> f32 {
    let i = (y * img.w + x) * 3;
    let p = &img.data[i..i + 3];
    0.114 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.299 * f32::from(p[2])
}

fn variance(values: impl Iterator<Item = f32>) -> f32 {
    let (mut sum, mut sq, mut n) = (0f64, 0f64, 0f64);
    for v in values.map(f64::from) {
        sum += v;
        sq += v * v;
        n += 1.0;
    }
    (sq / n - (sum / n).powi(2)) as f32
}

/// How much of the contrast of the inner face is fine detail: the variance of
/// the Laplacian over that of the brightness. The Laplacian alone takes a
/// blurred face in strong light for a sharper one than a clear face in the
/// dark. On the aligned crop, so it does not depend on the size in the frame.
pub fn detail(aligned: &Bgr) -> f32 {
    let inner = || (24..104).flat_map(|y| (24..88).map(move |x| (x, y)));
    let g = |x, y| grey(aligned, x, y);
    let edges = variance(
        inner().map(|(x, y)| g(x - 1, y) + g(x + 1, y) + g(x, y - 1) + g(x, y + 1) - 4.0 * g(x, y)),
    );
    // The constant keeps noise on an even area from counting as detail.
    edges / (variance(inner().map(|(x, y)| g(x, y))) + 8.0)
}

/// 1 for a well lit face, 0 for one that is white or black. Looks at the area
/// from the eyes to the mouth only: hair and background may be anything.
pub fn exposure(aligned: &Bgr) -> f32 {
    let (mut white, mut sum, mut n) = (0.0, 0.0, 0.0);
    for (x, y) in (44..100).flat_map(|y| (34..78).map(move |x| (x, y))) {
        let v = grey(aligned, x, y);
        sum += v;
        n += 1.0;
        if v >= 235.0 {
            white += 1.0;
        }
    }
    (1.0 - ramp(white / n, 0.05, 0.8)) * ramp(sum / n, 5.0, 40.0)
}

/// Weighted geometric mean, so one bad factor cannot be hidden by the rest.
/// Fitted on ChokePoint, also blurred, darkened and overexposed, to how much a
/// face resembles the same person in other recordings.
pub fn quality(face: &Face, aligned: &Bgr) -> f32 {
    let size = ramp(face.rect.w.min(face.rect.h), 16.0, 112.0);
    let sharp = ramp(detail(aligned).max(1e-4).ln(), 0.008f32.ln(), 0.1f32.ln());
    let score = ramp(face.score, 0.5, 0.93);
    size.powf(0.25)
        * (sharp * exposure(aligned) * score).sqrt()
        * frontality(&face.landmarks).powf(0.25)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transform(p: [f32; 2], s: f32, deg: f32, t: [f32; 2]) -> [f32; 2] {
        let (sin, cos) = deg.to_radians().sin_cos();
        [
            s * (cos * p[0] - sin * p[1]) + t[0],
            s * (sin * p[0] + cos * p[1]) + t[1],
        ]
    }

    #[test]
    fn fit_recovers_a_known_transform() {
        let src = TEMPLATE.map(|p| transform(p, 2.5, 25.0, [300.0, 140.0]));
        let m = Similarity::fit(&src, &TEMPLATE).unwrap();
        assert!((m.scale() - 0.4).abs() < 1e-4);
        for (s, d) in src.iter().zip(TEMPLATE) {
            let (x, y) = m.inverse(d[0], d[1]);
            assert!((x - s[0]).abs() < 0.01 && (y - s[1]).abs() < 0.01);
        }
    }

    #[test]
    fn degenerate_landmarks_do_not_align() {
        assert!(align(&Bgr::new(10, 10), &[[3.0, 3.0]; 5]).is_none());
        assert!(align(&Bgr::new(10, 10), &[[f32::NAN, 3.0]; 5]).is_none());
    }

    #[test]
    fn identity_alignment_copies_pixels() {
        let mut img = Bgr::new(ALIGNED, ALIGNED);
        for (i, v) in img.data.iter_mut().enumerate() {
            *v = (i * 7 % 251) as u8;
        }
        let out = align(&img, &TEMPLATE).unwrap();
        let inner = (60 * ALIGNED + 60) * 3;
        assert_eq!(out.data[inner..inner + 30], img.data[inner..inner + 30]);
    }

    /// A face-like pattern: brightness and contrast as given, then blurred
    /// along a line of `blur` pixels.
    fn pattern(mean: f32, contrast: f32, blur: usize) -> Bgr {
        let at = |x: usize, y: usize| {
            let (x, y) = (x as f32, y as f32);
            let shape = (x * 0.09).sin() + (y * 0.08).cos();
            let v = shape + 0.8 * ((x * 0.9).sin() + (y * 0.7).cos());
            (mean + contrast * v).clamp(0.0, 255.0)
        };
        let mut img = Bgr::new(ALIGNED, ALIGNED);
        for y in 0..ALIGNED {
            for x in 0..ALIGNED {
                let v = (0..blur).map(|k| at(x + k, y + k)).sum::<f32>() / blur as f32;
                let i = (y * ALIGNED + x) * 3;
                img.data[i..i + 3].fill(v.round() as u8);
            }
        }
        img
    }

    #[test]
    fn blurred_white_and_black_faces_are_poor() {
        let face = Face {
            rect: Rect::new(0.0, 0.0, 100.0, 120.0),
            landmarks: TEMPLATE,
            score: 0.92,
        };
        let q = |mean, contrast, blur| quality(&face, &pattern(mean, contrast, blur));
        let good = q(130.0, 25.0, 1);
        assert!(good > 0.9, "{good}");
        assert!(q(60.0, 8.0, 1) > 0.9, "dim, but all there");
        assert!(q(130.0, 25.0, 16) < 0.6 * good, "moved");
        assert!(q(250.0, 25.0, 1) < 0.6 * good, "washed out");
        assert!(q(8.0, 4.0, 1) < 0.6 * good, "black");
    }

    #[test]
    fn frontality_falls_with_yaw_and_pitch() {
        assert!(frontality(&TEMPLATE) > 0.95);
        let mut yawed = TEMPLATE;
        yawed[2][0] += 14.0;
        assert!(frontality(&yawed) < 0.4);
        let mut down = TEMPLATE;
        down[2][1] += 14.0;
        assert!(frontality(&down) < 0.5);
        assert!(frontality(&TEMPLATE.map(|p| transform(p, 1.0, 30.0, [0.0, 0.0]))) > 0.95);
    }
}
