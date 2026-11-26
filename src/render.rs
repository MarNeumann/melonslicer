//! Tessellated geometry for egui plus a pan/zoom canvas in millimetre space.

use crate::geom::{Pt, Rect, Shapes};
use egui::{Color32, Mesh, Pos2, Rect as ERect, Vec2};
use lyon_tessellation::path::Path;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
};
use std::collections::HashMap;

#[derive(Default, Clone)]
pub struct Tess {
    pub verts: Vec<[f32; 2]>,
    pub idx: Vec<u32>,
}

pub fn tessellate(shapes: &Shapes) -> Tess {
    let mut b = Path::builder();
    for s in shapes {
        for c in s {
            if c.len() < 3 {
                continue;
            }
            b.begin(lyon_tessellation::math::point(
                c[0][0] as f32,
                c[0][1] as f32,
            ));
            for p in &c[1..] {
                b.line_to(lyon_tessellation::math::point(p[0] as f32, p[1] as f32));
            }
            b.end(true);
        }
    }
    let path = b.build();
    let mut buf: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
    let opts = FillOptions::tolerance(0.01).with_fill_rule(FillRule::NonZero);
    let _ = FillTessellator::new().tessellate_path(
        &path,
        &opts,
        &mut BuffersBuilder::new(&mut buf, |v: FillVertex| v.position().to_array()),
    );
    Tess {
        verts: buf.vertices,
        idx: buf.indices,
    }
}

/// Caches tessellations by key; entries from an older generation are rebuilt.
#[derive(Default)]
pub struct TessCache {
    map: HashMap<String, (u64, Tess)>,
}

impl TessCache {
    pub fn get(&mut self, key: &str, generation: u64, build: impl FnOnce() -> Shapes) -> &Tess {
        let stale = self
            .map
            .get(key)
            .map(|(g, _)| *g != generation)
            .unwrap_or(true);
        if stale {
            self.map
                .insert(key.to_string(), (generation, tessellate(&build())));
        }
        &self.map[key].1
    }
}

pub fn mesh(t: &Tess, color: Color32, f: impl Fn([f32; 2]) -> Pos2) -> Mesh {
    let mut m = Mesh::default();
    m.vertices.reserve(t.verts.len());
    for v in &t.verts {
        m.colored_vertex(f(*v), color);
    }
    m.indices.extend_from_slice(&t.idx);
    m
}

/// World (mm) ↔ screen transform with pan and zoom.
#[derive(Clone, Copy)]
pub struct View {
    /// Screen position of world origin, relative to the canvas rect.
    pub offset: Vec2,
    /// Pixels per mm.
    pub zoom: f32,
    pub fitted: bool,
    /// Canvas size and content bounds at the last fit; a change triggers a refit.
    pub fitted_size: Vec2,
    pub fitted_world: [f64; 4],
}

impl Default for View {
    fn default() -> Self {
        Self {
            offset: Vec2::ZERO,
            zoom: 1.0,
            fitted: false,
            fitted_size: Vec2::ZERO,
            fitted_world: [0.0; 4],
        }
    }
}

impl View {
    pub fn fit(&mut self, canvas: ERect, world: Rect) {
        if world.is_empty() || world.width() <= 0.0 || world.height() <= 0.0 {
            return;
        }
        let pad = 32.0;
        let zx = (canvas.width() - 2.0 * pad) / world.width() as f32;
        let zy = (canvas.height() - 2.0 * pad) / world.height() as f32;
        self.zoom = zx.min(zy).max(0.01);
        let c = world.center();
        self.offset = canvas.size() / 2.0 - Vec2::new(c[0] as f32, c[1] as f32) * self.zoom;
        self.fitted = true;
        self.fitted_size = canvas.size();
        self.fitted_world = [world.min[0], world.min[1], world.max[0], world.max[1]];
    }

    /// Fits `world` into `area` (a part of `canvas`, e.g. left of floating cards), with the
    /// transform still relative to `canvas`.
    pub fn fit_into(&mut self, canvas: ERect, area: ERect, world: Rect) {
        if world.is_empty() || world.width() <= 0.0 || world.height() <= 0.0 {
            return;
        }
        let pad = 28.0;
        let zx = (area.width() - 2.0 * pad) / world.width() as f32;
        let zy = (area.height() - 2.0 * pad) / world.height() as f32;
        self.zoom = zx.min(zy).max(0.01);
        let c = world.center();
        self.offset = area.center() - canvas.min - Vec2::new(c[0] as f32, c[1] as f32) * self.zoom;
        self.fitted = true;
        self.fitted_size = canvas.size();
        self.fitted_world = [world.min[0], world.min[1], world.max[0], world.max[1]];
    }

    /// Like `ensure_fit`, fitting into a sub-area of the canvas.
    pub fn ensure_fit_in(&mut self, canvas: ERect, area: ERect, world: Rect, force: bool) {
        let w = [world.min[0], world.min[1], world.max[0], world.max[1]];
        let world_changed = w
            .iter()
            .zip(self.fitted_world)
            .any(|(a, b)| (a - b).abs() > 0.5);
        if force
            || !self.fitted
            || world_changed
            || (self.fitted_size - canvas.size()).length() > 1.0
        {
            self.fit_into(canvas, area, world);
        }
    }

    /// Fits when asked, when never fitted, or when the canvas changed size (page/panel switch).
    pub fn ensure_fit(&mut self, canvas: ERect, world: Rect, force: bool) {
        let w = [world.min[0], world.min[1], world.max[0], world.max[1]];
        let world_changed = w
            .iter()
            .zip(self.fitted_world)
            .any(|(a, b)| (a - b).abs() > 0.5);
        if force
            || !self.fitted
            || world_changed
            || (self.fitted_size - canvas.size()).length() > 1.0
        {
            self.fit(canvas, world);
        }
    }

    pub fn to_screen(self, canvas: ERect, p: Pt) -> Pos2 {
        canvas.min + self.offset + Vec2::new(p[0] as f32, p[1] as f32) * self.zoom
    }

    pub fn to_world(self, canvas: ERect, p: Pos2) -> Pt {
        let v = (p - canvas.min - self.offset) / self.zoom;
        [v.x as f64, v.y as f64]
    }

    pub fn rect(&self, canvas: ERect, r: Rect) -> ERect {
        ERect::from_two_pos(self.to_screen(canvas, r.min), self.to_screen(canvas, r.max))
    }

    /// Scroll / pinch zoom around the pointer, pan with middle or right drag (or space+drag).
    pub fn interact(
        &mut self,
        ui: &egui::Ui,
        canvas: ERect,
        response: &egui::Response,
        pan_with_primary: bool,
    ) {
        if response.hovered() {
            let (scroll, zoom, pointer) =
                ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
            let mut factor = zoom;
            let ctrl_or_plain_wheel =
                scroll.y != 0.0 && ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
            if ctrl_or_plain_wheel {
                factor *= (scroll.y * 0.0025).exp();
            } else if scroll != Vec2::ZERO {
                self.offset += scroll;
            }
            if factor != 1.0
                && let Some(p) = pointer
            {
                let w = self.to_world(canvas, p);
                self.zoom = (self.zoom * factor).clamp(0.05, 400.0);
                self.offset = p - canvas.min - Vec2::new(w[0] as f32, w[1] as f32) * self.zoom;
            }
        }
        let space = ui.input(|i| i.key_down(egui::Key::Space));
        if response.dragged_by(egui::PointerButton::Middle)
            || response.dragged_by(egui::PointerButton::Secondary)
            || ((pan_with_primary || space) && response.dragged_by(egui::PointerButton::Primary))
        {
            self.offset += response.drag_delta();
        }
    }
}

/// Checkerboard-free canvas background with a subtle dot grid.
pub fn background(painter: &egui::Painter, rect: ERect, fill: Color32, dot: Color32) {
    painter.rect_filled(rect, 0.0, fill);
    let step = 24.0;
    let mut y = rect.min.y + step / 2.0;
    while y < rect.max.y {
        let mut x = rect.min.x + step / 2.0;
        while x < rect.max.x {
            painter.circle_filled(Pos2::new(x, y), 0.8, dot);
            x += step;
        }
        y += step;
    }
}
