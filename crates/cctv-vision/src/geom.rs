//! Pixel rectangles, suppression and assignment.
use cctv_core::NormRect;

/// Rectangle in frame pixels. May reach past the frame border.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn area(&self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }
    pub fn intersection(&self, o: &Rect) -> f32 {
        let w = self.right().min(o.right()) - self.x.max(o.x);
        let h = self.bottom().min(o.bottom()) - self.y.max(o.y);
        w.max(0.0) * h.max(0.0)
    }
    pub fn iou(&self, o: &Rect) -> f32 {
        let i = self.intersection(o);
        let u = self.area() + o.area() - i;
        if u > 0.0 { i / u } else { 0.0 }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    /// The part inside a `w` by `h` frame.
    pub fn clip(&self, w: f32, h: f32) -> Rect {
        let (x0, y0) = (self.x.clamp(0.0, w), self.y.clamp(0.0, h));
        let (x1, y1) = (self.right().clamp(0.0, w), self.bottom().clamp(0.0, h));
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
    pub fn to_norm(self, w: f32, h: f32) -> NormRect {
        let c = self.clip(w, h);
        NormRect {
            x: c.x / w,
            y: c.y / h,
            w: c.w / w,
            h: c.h / h,
        }
    }
    pub fn from_norm(r: NormRect, w: f32, h: f32) -> Rect {
        Rect::new(r.x * w, r.y * h, r.w * w, r.h * h)
    }
}

/// Greedy non-maximum suppression, best score first.
pub fn nms<T>(mut items: Vec<T>, threshold: f32, key: impl Fn(&T) -> (Rect, f32)) -> Vec<T> {
    items.sort_by(|a, b| key(b).1.total_cmp(&key(a).1));
    let mut kept: Vec<T> = Vec::new();
    for item in items {
        let rect = key(&item).0;
        if kept.iter().all(|k| key(k).0.iou(&rect) <= threshold) {
            kept.push(item);
        }
    }
    kept
}

/// Minimum-cost one-to-one assignment. `None` forbids a pair. As many
/// allowed pairs as possible are made, then the total cost is minimal.
pub fn assign(
    rows: usize,
    cols: usize,
    cost: impl Fn(usize, usize) -> Option<f32>,
) -> Vec<(usize, usize)> {
    const FORBIDDEN: f64 = 1e6;
    if rows == 0 || cols == 0 {
        return vec![];
    }
    let n = rows.max(cols);
    let at = |r: usize, c: usize| match (r < rows && c < cols).then(|| cost(r, c)).flatten() {
        Some(v) => f64::from(v),
        None => FORBIDDEN,
    };
    // Hungarian algorithm with potentials, 1-based with a virtual column 0.
    let (mut u, mut v) = (vec![0.0; n + 1], vec![0.0; n + 1]);
    let (mut row_of, mut way) = (vec![0usize; n + 1], vec![0usize; n + 1]);
    for r in 1..=n {
        row_of[0] = r;
        let mut c0 = 0;
        let mut min = vec![f64::INFINITY; n + 1];
        let mut used = vec![false; n + 1];
        while row_of[c0] != 0 {
            used[c0] = true;
            let r0 = row_of[c0];
            let (mut delta, mut c1) = (f64::INFINITY, 0);
            for c in 1..=n {
                if used[c] {
                    continue;
                }
                let d = at(r0 - 1, c - 1) - u[r0] - v[c];
                if d < min[c] {
                    min[c] = d;
                    way[c] = c0;
                }
                if min[c] < delta {
                    delta = min[c];
                    c1 = c;
                }
            }
            for c in 0..=n {
                if used[c] {
                    u[row_of[c]] += delta;
                    v[c] -= delta;
                } else {
                    min[c] -= delta;
                }
            }
            c0 = c1;
        }
        while c0 != 0 {
            row_of[c0] = row_of[way[c0]];
            c0 = way[c0];
        }
    }
    (1..=n)
        .map(|c| (row_of[c] - 1, c - 1))
        .filter(|&(r, c)| at(r, c) < FORBIDDEN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iou_of_half_overlap() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!((a.iou(&Rect::new(5.0, 0.0, 10.0, 10.0)) - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(a.iou(&Rect::new(20.0, 0.0, 10.0, 10.0)), 0.0);
    }

    #[test]
    fn nms_keeps_best_and_distinct() {
        let boxes = vec![
            (Rect::new(1.0, 0.0, 10.0, 10.0), 0.6),
            (Rect::new(0.0, 0.0, 10.0, 10.0), 0.9),
            (Rect::new(30.0, 0.0, 10.0, 10.0), 0.5),
        ];
        let kept = nms(boxes, 0.3, |b| *b);
        assert_eq!(kept.iter().map(|k| k.1).collect::<Vec<_>>(), [0.9, 0.5]);
    }

    #[test]
    fn assignment_is_globally_optimal() {
        // Greedy would take (0,0)=1 and be left with (1,1)=10.
        let m = [[1.0, 2.0], [2.0, 10.0]];
        let mut got = assign(2, 2, |r, c| Some(m[r][c]));
        got.sort();
        assert_eq!(got, [(0, 1), (1, 0)]);
    }

    #[test]
    fn assignment_respects_forbidden_and_shape() {
        assert_eq!(assign(1, 3, |_, c| (c == 2).then_some(5.0)), [(0, 2)]);
        assert!(assign(2, 2, |_, _| None).is_empty());
        assert!(assign(0, 2, |_, _| Some(0.0)).is_empty());
    }
}
