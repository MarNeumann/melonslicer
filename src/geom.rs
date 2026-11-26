//! Polygon geometry. All artwork is stored as flattened polygons in millimetres (y down).
//! Curves are flattened at import with a tolerance well below film-printer resolution.

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::simplify::SimplifyShape;
use i_overlay::float::single::SingleFloatOverlay;
use i_overlay::mesh::float::outline::offset::OutlineOffset;
use i_overlay::mesh::float::style::{LineJoin, OutlineStyle};

pub type Pt = [f64; 2];
pub type Contour = Vec<Pt>;
/// A shape is an outer contour followed by its holes.
pub type Shape = Vec<Contour>;
pub type Shapes = Vec<Shape>;

/// Curve flattening tolerance in mm (film printers resolve ~0.01–0.02 mm).
pub const FLATTEN_TOL_MM: f64 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub min: Pt,
    pub max: Pt,
}

impl Rect {
    pub const EMPTY: Rect = Rect {
        min: [f64::INFINITY; 2],
        max: [f64::NEG_INFINITY; 2],
    };

    pub fn from_xywh(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect {
            min: [x, y],
            max: [x + w, y + h],
        }
    }
    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0] || self.min[1] > self.max[1]
    }
    pub fn width(&self) -> f64 {
        (self.max[0] - self.min[0]).max(0.0)
    }
    pub fn height(&self) -> f64 {
        (self.max[1] - self.min[1]).max(0.0)
    }
    pub fn include(&mut self, p: Pt) {
        self.min[0] = self.min[0].min(p[0]);
        self.min[1] = self.min[1].min(p[1]);
        self.max[0] = self.max[0].max(p[0]);
        self.max[1] = self.max[1].max(p[1]);
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let mut r = *self;
        if !o.is_empty() {
            r.include(o.min);
            r.include(o.max);
        }
        r
    }
    pub fn contains(&self, p: Pt) -> bool {
        p[0] >= self.min[0] && p[0] <= self.max[0] && p[1] >= self.min[1] && p[1] <= self.max[1]
    }
    pub fn center(&self) -> Pt {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
        ]
    }
}

pub fn bounds(shapes: &Shapes) -> Rect {
    let mut r = Rect::EMPTY;
    for s in shapes {
        if let Some(outer) = s.first() {
            for p in outer {
                r.include(*p);
            }
        }
    }
    r
}

pub fn map_points(shapes: &Shapes, f: impl Fn(Pt) -> Pt) -> Shapes {
    shapes
        .iter()
        .map(|s| {
            s.iter()
                .map(|c| c.iter().map(|p| f(*p)).collect())
                .collect()
        })
        .collect()
}

pub fn point_count(shapes: &Shapes) -> usize {
    shapes.iter().flat_map(|s| s.iter()).map(|c| c.len()).sum()
}

/// Normalises arbitrary (possibly self-intersecting, overlapping) contours into clean shapes.
pub fn normalize(contours: &[Contour], rule: FillRule) -> Shapes {
    let contours: Vec<Contour> = contours.iter().filter(|c| c.len() >= 3).cloned().collect();
    if contours.is_empty() {
        return Vec::new();
    }
    contours.simplify_shape(rule)
}

pub fn union(a: &Shapes, b: &Shapes) -> Shapes {
    if a.is_empty() {
        return b.clone();
    }
    if b.is_empty() {
        return a.clone();
    }
    a.overlay(b, OverlayRule::Union, FillRule::NonZero)
}

pub fn difference(a: &Shapes, b: &Shapes) -> Shapes {
    if a.is_empty() || b.is_empty() {
        return a.clone();
    }
    a.overlay(b, OverlayRule::Difference, FillRule::NonZero)
}

/// Grows (spread, `d > 0`) or shrinks (choke, `d < 0`) shapes by `d` mm.
pub fn offset(shapes: &Shapes, d: f64) -> Shapes {
    if d.abs() < 1e-6 || shapes.is_empty() {
        return shapes.clone();
    }
    let style = OutlineStyle::new(d).line_join(LineJoin::Round(0.05));
    shapes.outline(&style)
}

/// Removes islands smaller than `min_area` mm² (dust from vectorizing).
pub fn drop_specks(shapes: Shapes, min_area: f64) -> Shapes {
    shapes
        .into_iter()
        .filter(|s| {
            s.first()
                .map(|c| contour_area(c).abs() >= min_area)
                .unwrap_or(false)
        })
        .collect()
}

pub fn contour_area(c: &Contour) -> f64 {
    let n = c.len();
    let mut a = 0.0;
    for i in 0..n {
        let p = c[i];
        let q = c[(i + 1) % n];
        a += p[0] * q[1] - q[0] * p[1];
    }
    a * 0.5
}

pub fn shapes_area(shapes: &Shapes) -> f64 {
    shapes
        .iter()
        .flat_map(|s| s.iter())
        .map(contour_area)
        .sum::<f64>()
        .abs()
}

/// Incrementally flattens Bézier paths into contours.
#[derive(Default)]
pub struct Flattener {
    pub contours: Vec<Contour>,
    cur: Contour,
    tol: f64,
}

impl Flattener {
    pub fn new(tol: f64) -> Self {
        Self {
            contours: Vec::new(),
            cur: Vec::new(),
            tol,
        }
    }
    fn last(&self) -> Pt {
        *self.cur.last().unwrap_or(&[0.0, 0.0])
    }
    pub fn move_to(&mut self, p: Pt) {
        self.close();
        self.cur.push(p);
    }
    pub fn line_to(&mut self, p: Pt) {
        self.cur.push(p);
    }
    pub fn quad_to(&mut self, c: Pt, p: Pt) {
        let s = self.last();
        let c1 = [
            s[0] + 2.0 / 3.0 * (c[0] - s[0]),
            s[1] + 2.0 / 3.0 * (c[1] - s[1]),
        ];
        let c2 = [
            p[0] + 2.0 / 3.0 * (c[0] - p[0]),
            p[1] + 2.0 / 3.0 * (c[1] - p[1]),
        ];
        self.cubic_to(c1, c2, p);
    }
    pub fn cubic_to(&mut self, c1: Pt, c2: Pt, p: Pt) {
        let s = self.last();
        // Segment count from the control polygon length (conservative, cheap).
        let dd = |a: Pt, b: Pt| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
        let len = dd(s, c1) + dd(c1, c2) + dd(c2, p);
        let n = (((len / self.tol).sqrt() * 0.5).ceil() as usize).clamp(1, 256);
        for i in 1..=n {
            let t = i as f64 / n as f64;
            let mt = 1.0 - t;
            let a = mt * mt * mt;
            let b = 3.0 * mt * mt * t;
            let c = 3.0 * mt * t * t;
            let d = t * t * t;
            self.cur.push([
                a * s[0] + b * c1[0] + c * c2[0] + d * p[0],
                a * s[1] + b * c1[1] + c * c2[1] + d * p[1],
            ]);
        }
    }
    pub fn close(&mut self) {
        if self.cur.len() >= 3 {
            self.contours.push(std::mem::take(&mut self.cur));
        } else {
            self.cur.clear();
        }
    }
    pub fn finish(mut self) -> Vec<Contour> {
        self.close();
        self.contours
    }
}
