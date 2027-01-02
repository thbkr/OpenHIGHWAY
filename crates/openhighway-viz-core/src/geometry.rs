//! Boxes, affine transforms, and the decomposition of polygons into rectangles.

/// `[min_x, min_y, max_x, max_y]`
pub(crate) type Bounds = [f64; 4];
/// Rectangle in database units.
pub(crate) type DbuRect = [i32; 4];
pub(crate) type Point = [f64; 2];

pub(crate) const EMPTY: Bounds = [
    f64::INFINITY,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
];

pub(crate) fn union(a: Bounds, b: Bounds) -> Bounds {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

pub(crate) fn intersects(a: &Bounds, b: &Bounds) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

pub(crate) fn area(b: &Bounds) -> f64 {
    (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0)
}

/// Rounds a length in micrometers. Database units are not exact in binary, and no layout has any that are
/// this small.
pub(crate) fn without_noise(um: f64) -> f64 {
    (um * 1e6).round() / 1e6
}

pub(crate) fn to_bounds(r: &DbuRect) -> Bounds {
    r.map(f64::from)
}

/// `x' = m[0] x + m[1] y + t[0]`, `y' = m[2] x + m[3] y + t[1]`
#[derive(Debug, Clone, Copy)]
pub(crate) struct Affine {
    pub(crate) m: [f64; 4],
    pub(crate) t: Point,
}

impl Affine {
    pub(crate) const IDENTITY: Self = Self {
        m: [1.0, 0.0, 0.0, 1.0],
        t: [0.0, 0.0],
    };

    pub(crate) fn apply(&self, p: Point) -> Point {
        let Self { m, t } = self;
        [
            m[0] * p[0] + m[1] * p[1] + t[0],
            m[2] * p[0] + m[3] * p[1] + t[1],
        ]
    }

    /// Transform that applies `inner` first.
    pub(crate) fn compose(&self, inner: &Self) -> Self {
        let (a, b) = (&self.m, &inner.m);
        Self {
            m: [
                a[0] * b[0] + a[1] * b[2],
                a[0] * b[1] + a[1] * b[3],
                a[2] * b[0] + a[3] * b[2],
                a[2] * b[1] + a[3] * b[3],
            ],
            t: self.apply(inner.t),
        }
    }

    pub(crate) fn inverse(&self) -> Self {
        let Self { m, t } = self;
        let det = self.determinant();
        let inv = [m[3] / det, -m[1] / det, -m[2] / det, m[0] / det];
        Self {
            m: inv,
            t: [
                -(inv[0] * t[0] + inv[1] * t[1]),
                -(inv[2] * t[0] + inv[3] * t[1]),
            ],
        }
    }

    pub(crate) fn determinant(&self) -> f64 {
        self.m[0] * self.m[3] - self.m[1] * self.m[2]
    }

    /// Whether rectangles stay rectangles.
    pub(crate) fn is_orthogonal(&self) -> bool {
        (self.m[1] == 0.0 && self.m[2] == 0.0) || (self.m[0] == 0.0 && self.m[3] == 0.0)
    }

    /// Box around the transformed box. Exact for orthogonal transforms.
    pub(crate) fn apply_bounds(&self, b: &Bounds) -> Bounds {
        let Self { m, t } = self;
        // Interval arithmetic per matrix entry; skipping zeros keeps infinite bounds valid.
        let term = |k: f64, lo: f64, hi: f64| match k {
            0.0 => (0.0, 0.0),
            k if k > 0.0 => (k * lo, k * hi),
            k => (k * hi, k * lo),
        };
        let (xx, xy) = (term(m[0], b[0], b[2]), term(m[1], b[1], b[3]));
        let (yx, yy) = (term(m[2], b[0], b[2]), term(m[3], b[1], b[3]));
        [
            xx.0 + xy.0 + t[0],
            yx.0 + yy.0 + t[1],
            xx.1 + xy.1 + t[0],
            yx.1 + yy.1 + t[1],
        ]
    }

    pub(crate) fn corners(&self, b: &Bounds) -> [Point; 4] {
        [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]].map(|p| self.apply(p))
    }
}

/// Edges that are not axis-parallel become stairs with at most this many steps per slab.
const MAX_STEPS: f64 = 16.0;

struct Edge {
    y0: f64,
    y1: f64,
    x0: f64,
    /// dx/dy
    slope: f64,
    winding: i32,
}

/// Splits the union of closed contours into rectangles that do not overlap, so translucent
/// colors are not blended twice. Exact for Manhattan shapes, stairs otherwise.
pub(crate) fn decompose(contours: &[&[Point]], out: &mut Vec<DbuRect>) {
    let mut edges = Vec::new();
    for contour in contours {
        let pairs = || contour.iter().zip(contour.iter().cycle().skip(1));
        // Contours may have either orientation, but have to add up in the union.
        let doubled: f64 = pairs().map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum();
        let orientation = if doubled < 0.0 { -1 } else { 1 };
        for (a, b) in pairs().filter(|(a, b)| a[1] != b[1]) {
            let (low, high, winding) = if a[1] < b[1] { (a, b, 1) } else { (b, a, -1) };
            edges.push(Edge {
                y0: low[1],
                y1: high[1],
                x0: low[0],
                slope: (high[0] - low[0]) / (high[1] - low[1]),
                winding: winding * orientation,
            });
        }
    }
    edges.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
    let mut levels: Vec<f64> = edges.iter().flat_map(|e| [e.y0, e.y1]).collect();
    levels.sort_unstable_by(f64::total_cmp);
    levels.dedup();

    let mut upcoming = edges.iter().peekable();
    let mut active: Vec<&Edge> = Vec::new();
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    // Rectangles [x0, x1, y0] that may continue upwards, sorted by x.
    let mut open: Vec<[f64; 3]> = Vec::new();
    let mut next: Vec<[f64; 3]> = Vec::new();
    let mut emit = |[x0, x1, y0]: [f64; 3], y1: f64| {
        let rect = [x0, y0, x1, y1].map(|v| v.round() as i32);
        if rect[0] < rect[2] && rect[1] < rect[3] {
            out.push(rect);
        }
    };
    for slab in levels.windows(2) {
        let (bottom, top) = (slab[0], slab[1]);
        active.retain(|e| e.y1 > bottom);
        while let Some(edge) = upcoming.next_if(|e| e.y0 <= bottom) {
            active.push(edge);
        }
        let steps = if active.iter().any(|e| e.slope != 0.0) {
            (top - bottom).ceil().clamp(1.0, MAX_STEPS) as u32
        } else {
            1
        };
        for step in 0..steps {
            let at = |i: u32| bottom + (top - bottom) * f64::from(i) / f64::from(steps);
            let (y0, y1) = (at(step), at(step + 1));
            let middle = (y0 + y1) / 2.0;
            crossings.clear();
            crossings.extend(
                active
                    .iter()
                    .map(|e| (e.x0 + (middle - e.y0) * e.slope, e.winding)),
            );
            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

            next.clear();
            let mut winding = 0;
            for &(x, change) in &crossings {
                let was_inside = winding != 0;
                winding += change;
                match (was_inside, winding != 0) {
                    // Continues the previous interval if they touch.
                    (false, true) if next.last().is_none_or(|l| l[1] < x) => next.push([x, x, y0]),
                    (true, false) => next.last_mut().expect("inside an interval")[1] = x,
                    _ => {}
                }
            }
            // Extend rectangles that go on with the same width, finish the others.
            let mut candidates = next.iter_mut().peekable();
            for rect in &open {
                while candidates.next_if(|n| n[0] < rect[0]).is_some() {}
                match candidates.next_if(|n| n[0] == rect[0] && n[1] == rect[1]) {
                    Some(same) => same[2] = rect[2],
                    None => emit(*rect, y0),
                }
            }
            std::mem::swap(&mut open, &mut next);
        }
    }
    if let Some(&top) = levels.last() {
        open.into_iter().for_each(|rect| emit(rect, top));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(contours: &[&[Point]]) -> Vec<DbuRect> {
        let mut out = Vec::new();
        decompose(contours, &mut out);
        out
    }

    fn total(rects: &[DbuRect]) -> f64 {
        rects.iter().map(|r| area(&to_bounds(r))).sum()
    }

    #[test]
    fn manhattan_polygons_are_exact() {
        let l_shape: &[Point] = &[
            [0.0, 0.0],
            [30.0, 0.0],
            [30.0, 10.0],
            [10.0, 10.0],
            [10.0, 40.0],
            [0.0, 40.0],
        ];
        assert_eq!(split(&[l_shape]), [[0, 0, 30, 10], [0, 10, 10, 40]]);
        let reversed: Vec<Point> = l_shape.iter().rev().copied().collect();
        assert_eq!(split(&[&reversed]), split(&[l_shape]));
    }

    #[test]
    fn a_hole_with_a_cut_line_stays_open() {
        let ring: &[Point] = &[
            [0.0, 0.0],
            [30.0, 0.0],
            [30.0, 30.0],
            [0.0, 30.0],
            [0.0, 10.0],
            [10.0, 10.0],
            [10.0, 20.0],
            [20.0, 20.0],
            [20.0, 10.0],
            [0.0, 10.0],
        ];
        let rects = split(&[ring]);
        assert_eq!(total(&rects), 800.0);
        assert!(
            !rects
                .iter()
                .any(|r| r[0] < 15 && 15 < r[2] && r[1] < 15 && 15 < r[3])
        );
    }

    #[test]
    fn overlapping_contours_are_merged() {
        let a: &[Point] = &[[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]];
        let b: &[Point] = &[[10.0, 0.0], [10.0, 10.0], [40.0, 10.0], [40.0, 0.0]];
        assert_eq!(split(&[a, b]), [[0, 0, 40, 10]]);
        // Separate shapes in the same slabs, one above the other.
        let c: &[Point] = &[[0.0, 50.0], [20.0, 50.0], [20.0, 60.0], [0.0, 60.0]];
        assert_eq!(split(&[a, c]), [[0, 0, 20, 10], [0, 50, 20, 60]]);
    }

    #[test]
    fn slanted_edges_become_stairs_of_the_same_area() {
        let triangle: &[Point] = &[[0.0, 0.0], [1600.0, 0.0], [0.0, 1600.0]];
        let rects = split(&[triangle]);
        assert_eq!(rects.len(), 16);
        assert!((total(&rects) / 1_280_000.0 - 1.0).abs() < 1e-3);
    }

    #[test]
    fn transforms_compose_and_invert() {
        let rotate = Affine {
            m: [0.0, -1.0, 1.0, 0.0],
            t: [5.0, 7.0],
        };
        let scale = Affine {
            m: [2.0, 0.0, 0.0, -2.0],
            t: [1.0, 0.0],
        };
        let both = rotate.compose(&scale);
        let p = [3.0, 4.0];
        assert_eq!(both.apply(p), rotate.apply(scale.apply(p)));
        assert_eq!(both.inverse().apply(both.apply(p)), p);
        assert_eq!(
            rotate.apply_bounds(&[0.0, 0.0, 2.0, 1.0]),
            [4.0, 7.0, 5.0, 9.0]
        );
    }
}
