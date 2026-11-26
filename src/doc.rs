//! The document: color-separated layers plus the production settings
//! (screens, film, registration marks) that drive size limits and layout.

use crate::geom::{self, Rect, Shapes};
use serde::{Deserialize, Serialize};

pub type Rgb = [u8; 3];

pub fn rgb_hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Black-ish inks (every channel dark) overprint by default.
pub fn default_overprint(c: Rgb) -> bool {
    c.iter().all(|v| *v < 60)
}

pub fn luminance(c: Rgb) -> f32 {
    0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32
}

#[derive(Clone)]
pub struct Layer {
    pub id: u64,
    pub name: String,
    /// Ink colour (used for previews only; films are always opaque black).
    pub ink: Rgb,
    /// Shown in the composite preview.
    pub visible: bool,
    /// Gets a film/screen. Disabled layers are e.g. the shirt colour.
    pub printed: bool,
    /// Grow (+) or shrink (−) this layer in mm. A small spread on upper colours hides misregistration.
    pub spread_mm: f32,
    /// Overprint: printed on top without knocking out the colours below (typical for black).
    pub overprint: bool,
    /// Geometry at import scale (mm), before knockout/spread/print scaling.
    pub raw: Shapes,
    /// Final printable geometry at print size, relative to the artwork origin.
    pub processed: Shapes,
    /// User edits of how this colour is split into pieces, in import coordinates (like `raw`),
    /// applied in order.
    pub edits: Vec<PieceEdit>,
    /// Points (import coordinates) inside pieces the user hid.
    pub hidden: Vec<geom::Pt>,
    /// The colour's pieces (derived from `raw` + `edits` + `hidden`).
    pub pieces: Vec<PieceInfo>,
    /// `raw` without hidden pieces — what actually gets printed.
    pub visible_raw: Shapes,
    /// Pieces each edit targeted (resolved on `raw`, reused for the print geometry).
    pub resolved: Vec<crate::layout::Resolved>,
}

#[derive(Clone, Debug)]
pub struct PieceInfo {
    /// Stable identity across coordinate systems (see `layout::partition`).
    pub key: u64,
    /// 1-based number in reading order (top to bottom, left to right).
    pub number: usize,
    /// Bounds in import coordinates.
    pub bounds: Rect,
    pub hidden: bool,
    /// Geometry in import coordinates.
    pub shapes: Shapes,
}

/// A manual change to the automatic piece split.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PieceEdit {
    /// Cut region: the geometry inside becomes separate from the geometry outside. With a scope
    /// point, only the piece containing that point is cut (razor); otherwise every piece.
    Cut(geom::Contour, Option<geom::Pt>),
    /// Points inside pieces that belong together (one interior point per combined piece).
    Combine(Vec<geom::Pt>),
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Debug)]
pub enum PrintSizeMode {
    /// Use the size given by the source file.
    Native,
    /// Explicit print width in mm (height follows aspect ratio).
    Width,
    /// Largest size that satisfies every constraint.
    Max,
    /// As large as possible inside a paper format (index into `DIN_FORMATS`), either orientation.
    Format(usize),
}

/// DIN A paper formats (short × long side, mm).
pub const DIN_FORMATS: [(&str, [f64; 2]); 7] = [
    ("A6", [105.0, 148.0]),
    ("A5", [148.0, 210.0]),
    ("A4", [210.0, 297.0]),
    ("A3", [297.0, 420.0]),
    ("A2", [420.0, 594.0]),
    ("A1", [594.0, 841.0]),
    ("A0", [841.0, 1189.0]),
];

/// Width of the largest design with aspect `h/w = aspect` that fits a format in either orientation.
pub fn fit_format_width(format: [f64; 2], aspect: f64) -> f64 {
    let [a, b] = format;
    let portrait = a.min(b / aspect);
    let landscape = b.min(a / aspect);
    portrait.max(landscape)
}

#[derive(Clone)]
pub struct Document {
    pub name: String,
    /// Artwork bounds at import scale, in mm. Every layer shares this frame, which keeps them registered.
    pub art: Rect,
    pub layers: Vec<Layer>,
    /// Remove areas covered by higher layers from lower ones (no ink stacking).
    pub knockout: bool,
    pub size_mode: PrintSizeMode,
    pub print_width_mm: f64,
    /// Garment/substrate colour for previews.
    pub substrate: Rgb,
    pub dirty: bool,
    /// Bumped whenever `processed` geometry changes (render caches key on it).
    pub generation: u64,
}

impl Document {
    pub fn new(name: String, art: Rect, layers: Vec<Layer>) -> Self {
        let mut doc = Self {
            name,
            art,
            layers,
            knockout: true,
            // Start at the largest print the screens and films allow; the user can go smaller.
            size_mode: PrintSizeMode::Max,
            print_width_mm: art.width(),
            substrate: [245, 245, 240],
            dirty: true,
            generation: 0,
        };
        doc.rebuild_pieces();
        doc
    }

    /// Tightens the shared artwork frame to the printed ink. Keeps print width stable in Width mode
    /// by scaling it with the frame change.
    pub fn fit_art_to_ink(&mut self) {
        let b = self
            .printed_layers()
            .fold(Rect::EMPTY, |r, l| r.union(&geom::bounds(&l.raw)));
        if !b.is_empty() && b.width() > 0.0 && b.height() > 0.0 && b != self.art {
            let scale = self.print_width_mm / self.art.width().max(1e-9);
            self.art = b;
            self.print_width_mm = b.width() * scale;
            self.dirty = true;
        }
    }

    pub fn native_size(&self) -> [f64; 2] {
        [self.art.width(), self.art.height()]
    }

    pub fn aspect(&self) -> f64 {
        let [w, h] = self.native_size();
        if w > 0.0 { h / w } else { 1.0 }
    }

    /// Print scale relative to import size, given the max width allowed by the constraints.
    pub fn scale(&self, max_width: f64) -> f64 {
        let w = self.art.width().max(1e-9);
        match self.size_mode {
            PrintSizeMode::Native => 1.0,
            PrintSizeMode::Width => self.print_width_mm / w,
            PrintSizeMode::Max => max_width / w,
            PrintSizeMode::Format(i) => {
                fit_format_width(DIN_FORMATS[i.min(DIN_FORMATS.len() - 1)].1, self.aspect()) / w
            }
        }
    }

    pub fn print_size(&self, max_width: f64) -> [f64; 2] {
        let s = self.scale(max_width);
        let [w, h] = self.native_size();
        [w * s, h * s]
    }

    pub fn printed_layers(&self) -> impl Iterator<Item = &Layer> {
        self.layers.iter().filter(|l| l.printed)
    }

    pub fn layer(&self, id: u64) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    /// Rebuilds every colour's pieces from its geometry, cuts, combines and hidden points.
    pub fn rebuild_pieces(&mut self) {
        for l in &mut self.layers {
            let (mut parts, resolved) = crate::layout::partition_resolved(&l.raw, &l.edits, None);
            l.resolved = resolved;
            let bounds: Vec<Rect> = parts.iter().map(|p| geom::bounds(&p.1)).collect();
            let mut order: Vec<usize> = (0..parts.len()).collect();
            order.sort_by(|&a, &b| {
                (bounds[a].min[1], bounds[a].min[0])
                    .partial_cmp(&(bounds[b].min[1], bounds[b].min[0]))
                    .unwrap()
            });
            let mut pieces = Vec::with_capacity(parts.len());
            let mut visible = Shapes::new();
            for (n, &i) in order.iter().enumerate() {
                let (key, shapes) = std::mem::take(&mut parts[i]);
                let hidden = l
                    .hidden
                    .iter()
                    .any(|p| crate::layout::piece_contains(&shapes, *p));
                if !hidden {
                    visible.extend(shapes.iter().cloned());
                }
                pieces.push(PieceInfo {
                    key,
                    number: n + 1,
                    bounds: bounds[i],
                    hidden,
                    shapes,
                });
            }
            l.visible_raw = if l.edits.is_empty() && l.hidden.is_empty() {
                l.raw.clone()
            } else {
                visible
            };
            l.pieces = pieces;
        }
    }

    /// Rebuilds `processed` for every layer: knockout → spread → scale to print size.
    /// Layers are in print order: index 0 is printed first (bottom).
    pub fn process(&mut self, max_width: f64) {
        let s = self.scale(max_width);
        let origin = self.art.min;
        let n = self.layers.len();
        let mut above: Shapes = Vec::new();
        let mut out: Vec<Shapes> = vec![Vec::new(); n];
        for i in (0..n).rev() {
            let l = &self.layers[i];
            if !l.printed {
                continue;
            }
            // Hidden pieces are not printed and do not knock out the colours below; overprinting
            // colours (black) don't knock out either.
            let mut g = if self.knockout {
                geom::difference(&l.visible_raw, &above)
            } else {
                l.visible_raw.clone()
            };
            if self.knockout && !l.overprint {
                above = geom::union(&above, &l.visible_raw);
            }
            // Spread is specified at print size, so convert it back to import units.
            g = geom::offset(&g, l.spread_mm as f64 / s.max(1e-9));
            g = geom::drop_specks(g, 0.01 / (s * s).max(1e-9));
            out[i] = geom::map_points(&g, |p| [(p[0] - origin[0]) * s, (p[1] - origin[1]) * s]);
        }
        for (l, g) in self.layers.iter_mut().zip(out) {
            l.processed = g;
        }
        self.dirty = false;
        self.generation += 1;
    }

    pub fn merge_layers(&mut self, ids: &[u64]) {
        if ids.len() < 2 {
            return;
        }
        let first = self
            .layers
            .iter()
            .position(|l| ids.contains(&l.id))
            .unwrap();
        let mut merged = Vec::new();
        for l in self.layers.iter().filter(|l| ids.contains(&l.id)) {
            merged = geom::union(&merged, &l.raw);
        }
        self.layers[first].raw = merged;
        self.layers[first].edits.clear();
        self.layers[first].hidden.clear();
        let keep = self.layers[first].id;
        self.layers.retain(|l| l.id == keep || !ids.contains(&l.id));
        self.dirty = true;
    }
}

// ---------------------------------------------------------------------------
// Production settings
// ---------------------------------------------------------------------------

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct ScreenSpec {
    pub name: String,
    /// Outer frame dimensions in mm.
    pub outer_w: f64,
    pub outer_h: f64,
    /// Width of the frame profile (aluminium/wood bar) in mm.
    pub profile: f64,
    /// Clearance between frame inside and print area, left/right (perpendicular to squeegee stroke).
    pub side_clearance: f64,
    /// Clearance at top/bottom for ink reservoir and squeegee run-out (along the stroke).
    pub head_clearance: f64,
}

impl ScreenSpec {
    pub fn inner(&self) -> [f64; 2] {
        [
            (self.outer_w - 2.0 * self.profile).max(0.0),
            (self.outer_h - 2.0 * self.profile).max(0.0),
        ]
    }
    /// Usable image area on the mesh.
    pub fn print_area(&self) -> [f64; 2] {
        let [w, h] = self.inner();
        [
            (w - 2.0 * self.side_clearance).max(0.0),
            (h - 2.0 * self.head_clearance).max(0.0),
        ]
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct FilmSpec {
    pub name: String,
    pub w: f64,
    pub h: f64,
    /// Unprintable border of the printer.
    pub margin: f64,
}

impl FilmSpec {
    pub fn printable(&self) -> [f64; 2] {
        [
            (self.w - 2.0 * self.margin).max(0.0),
            (self.h - 2.0 * self.margin).max(0.0),
        ]
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub enum MarkStyle {
    CrossCircle,
    Cross,
    Corner,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub enum MarkPlacement {
    /// Centre of each side (4 marks).
    Sides,
    /// Each corner (4 marks).
    Corners,
    /// Corners and sides (8 marks).
    All,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct MarkSpec {
    pub enabled: bool,
    pub style: MarkStyle,
    pub placement: MarkPlacement,
    /// Overall mark size in mm.
    pub size: f64,
    /// Gap between artwork bounds and the mark.
    pub gap: f64,
    /// Line weight in mm.
    pub stroke: f64,
    /// Print the layer name / ink / order next to the artwork.
    pub label: bool,
}

impl MarkSpec {
    /// Space added around the artwork on every side by marks and labels.
    pub fn margin(&self) -> f64 {
        let marks = if self.enabled {
            self.gap + self.size
        } else {
            0.0
        };
        let label = if self.label { LABEL_H + 1.0 } else { 0.0 };
        marks.max(label).max(1.0)
    }
}

pub const LABEL_H: f64 = 3.0;

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub screens: Vec<ScreenSpec>,
    pub screen: usize,
    pub films: Vec<FilmSpec>,
    pub film: usize,
    pub marks: MarkSpec,
    /// Spacing between layers when several share one film or screen.
    pub gap: f64,
    /// Mirror films (print emulsion side down / wrong reading).
    pub mirror_films: bool,
    /// Allow placing film pieces rotated 90°.
    pub allow_rotation: bool,
    /// The design may sit rotated 90° on the screen (substrate is placed rotated on the press).
    pub rotate_on_screen: bool,
    /// Arrange the pieces freely on screens too (ganged motifs) instead of keeping the design
    /// together for a registered multi-colour print.
    pub screen_free: bool,
    /// Burn more than one colour onto a single screen if they fit.
    pub multi_per_screen: bool,
    /// Registration marks must also fit inside the screen print area.
    pub marks_on_screen: bool,
    /// Import resolution assumed for raster images.
    pub raster_dpi: f64,
    /// UI colour theme (name).
    pub theme: String,
    /// L-shaped corner marks around each sliced piece (for aligning film pieces on the screen).
    pub piece_ticks: bool,
    /// Gap between the piece artwork and its corner marks (mm).
    pub tick_gap: f64,
    /// Arm length of the corner marks (mm).
    pub tick_len: f64,
}

impl Default for Settings {
    fn default() -> Self {
        let screen = |name: &str, w, h, profile| ScreenSpec {
            name: name.into(),
            outer_w: w,
            outer_h: h,
            profile,
            side_clearance: 30.0,
            head_clearance: 70.0,
        };
        let film = |name: &str, w, h| FilmSpec {
            name: name.into(),
            w,
            h,
            margin: 5.0,
        };
        Self {
            screens: vec![
                screen("Small 30×40", 300.0, 400.0, 25.0),
                screen("Standard 40×50", 400.0, 500.0, 30.0),
                screen("Large 50×60", 500.0, 600.0, 35.0),
                screen("Jumbo 58×80", 580.0, 800.0, 40.0),
            ],
            screen: 1,
            films: vec![
                film("A4", 210.0, 297.0),
                film("A3", 297.0, 420.0),
                film("A3+ / Super B", 329.0, 483.0),
                film("Letter", 215.9, 279.4),
                film("Tabloid", 279.4, 431.8),
            ],
            film: 1,
            marks: MarkSpec {
                enabled: true,
                style: MarkStyle::CrossCircle,
                placement: MarkPlacement::Sides,
                size: 8.0,
                gap: 5.0,
                stroke: 0.25,
                label: true,
            },
            gap: 10.0,
            mirror_films: false,
            allow_rotation: true,
            rotate_on_screen: true,
            screen_free: false,
            multi_per_screen: false,
            marks_on_screen: true,
            raster_dpi: 300.0,
            theme: "Arc EolStorm".into(),
            piece_ticks: true,
            tick_gap: 2.0,
            tick_len: 4.0,
        }
    }
}

impl Settings {
    pub fn screen(&self) -> &ScreenSpec {
        &self.screens[self.screen.min(self.screens.len() - 1)]
    }
    pub fn film(&self) -> &FilmSpec {
        &self.films[self.film.min(self.films.len() - 1)]
    }
}
