//! Size constraints, splitting layers into film parts, and packing pieces onto film sheets and
//! screens.
//!
//! Model:
//! - A **screen** always carries a colour's complete design (it prints in one pass), optionally
//!   rotated 90° on the mesh.
//! - A **film** may carry a colour in **parts**: when a layer is larger than the film, it is cut
//!   along gaps in the artwork into parts. Each part gets corner ticks; the screen guide shows the
//!   same ticks so the film pieces can be reassembled on the screen.
//! - Pieces from all layers are packed onto as few film sheets as possible (max-rects, with
//!   rotation).

use crate::doc::{Document, LABEL_H, MarkPlacement, MarkSpec, MarkStyle, Settings};
use crate::geom::{self, Contour, Pt, Rect, Shapes};

// ---------------------------------------------------------------------------
// Pieces
// ---------------------------------------------------------------------------

/// Line width of the corner ticks (mm).
pub const TICK_W: f64 = 0.25;

/// Space around a sliced piece on film: (left/right/top, bottom). The ticks need gap + length on
/// every side; the label only sits below.
pub fn part_margins(s: &Settings) -> (f64, f64) {
    let side = if s.piece_ticks {
        s.tick_gap.max(0.0) + s.tick_len.max(0.0)
    } else {
        0.5
    };
    let bottom = if s.marks.label {
        side.max(LABEL_H + 1.5)
    } else {
        side
    };
    (side, bottom)
}

/// Film size of a piece whose artwork is `w × h` mm (margins included).
pub fn piece_film_size(s: &Settings, w: f64, h: f64) -> [f64; 2] {
    let (side, bottom) = part_margins(s);
    [w + 2.0 * side, h + side + bottom]
}

/// One piece of film/screen content, in its own local coordinates `0..size`.
#[derive(Clone, Debug)]
pub struct Piece {
    pub layer: u64,
    /// Part number within its layer (1-based), 0 when the piece is the whole layer.
    pub part: usize,
    pub art: Shapes,
    pub marks: Shapes,
    pub size: [f64; 2],
    /// Design (print) coordinates of local (0, 0), for reassembly.
    pub origin: Pt,
    pub label: String,
    /// Label baseline-left in local coordinates.
    pub label_pos: Pt,
}

/// Even-odd point-in-shape test (outer contour plus holes).
pub fn inside_shape(shape: &geom::Shape, p: Pt) -> bool {
    let mut inside = false;
    for c in shape {
        let n = c.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let (a, b) = (c[i], c[j]);
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
            {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

/// A point strictly inside a shape (not on its boundary): the middle of the widest span of a
/// horizontal scanline through the shape.
pub fn interior_point(shape: &geom::Shape) -> Option<Pt> {
    let b = shape_bounds(shape);
    if b.is_empty() {
        return None;
    }
    let mut best: Option<(f64, Pt)> = None;
    for k in 1..8 {
        let y = b.min[1] + b.height() * k as f64 / 8.0;
        let mut xs: Vec<f64> = Vec::new();
        for c in shape {
            let n = c.len();
            for i in 0..n {
                let (a, q) = (c[i], c[(i + 1) % n]);
                if (a[1] > y) != (q[1] > y) {
                    xs.push(a[0] + (y - a[1]) * (q[0] - a[0]) / (q[1] - a[1]));
                }
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        for pair in xs.chunks_exact(2) {
            let w = pair[1] - pair[0];
            if best.map(|(bw, _)| w > bw).unwrap_or(true) {
                best = Some((w, [(pair[0] + pair[1]) / 2.0, y]));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Interior point of the largest shape of a piece.
pub fn piece_anchor(shapes: &Shapes) -> Option<Pt> {
    shapes
        .iter()
        .max_by(|a, b| {
            geom::shapes_area(&vec![(*a).clone()])
                .total_cmp(&geom::shapes_area(&vec![(*b).clone()]))
        })
        .and_then(interior_point)
}

pub fn piece_contains(shapes: &Shapes, p: Pt) -> bool {
    shapes
        .iter()
        .any(|sh| shape_bounds(sh).contains(p) && inside_shape(sh, p))
}

/// Splits a colour into pieces. A colour starts as one piece; every lasso cut separates the
/// geometry inside it from the geometry outside (no ink is lost), and combines join pieces again.
/// Returns `(key, shapes)` — the key identifies a piece by the cuts it lies inside of and stays
/// the same in every coordinate system, so pieces can be matched between the import geometry and
/// the processed print geometry.
#[cfg_attr(not(test), allow(dead_code))]
pub fn partition(shapes: &Shapes, edits: &[crate::doc::PieceEdit]) -> Vec<(u64, Shapes)> {
    partition_resolved(shapes, edits, None).0
}

/// Which pieces (by key) each edit targeted — resolved once on the import geometry and reused
/// for the print geometry, where knockout may have removed the point a scope or combine refers to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    pub cut_target: Option<u64>,
    pub combine: Vec<u64>,
}

/// `partition` that records (or, given `resolved`, reuses) the targeted pieces per edit.
pub fn partition_resolved(
    shapes: &Shapes,
    edits: &[crate::doc::PieceEdit],
    resolved: Option<&[Resolved]>,
) -> (Vec<(u64, Shapes)>, Vec<Resolved>) {
    use crate::doc::PieceEdit;
    use i_overlay::core::fill_rule::FillRule;
    use i_overlay::core::overlay_rule::OverlayRule;
    use i_overlay::float::single::SingleFloatOverlay;

    // Edits apply in order. The k-th cut gives the part inside it the key bit k, so keys stay the
    // same in every coordinate system.
    let mut pieces: Vec<(u64, Shapes)> = vec![(0, shapes.clone())];
    let mut cut_no = 0;
    let mut out_resolved: Vec<Resolved> = Vec::with_capacity(edits.len());
    for (ei, e) in edits.iter().enumerate() {
        let given = resolved.and_then(|r| r.get(ei));
        out_resolved.push(Resolved::default());
        match e {
            PieceEdit::Cut(region, scope) => {
                if region.len() < 3 || cut_no >= 63 {
                    continue;
                }
                let mut rb = Rect::EMPTY;
                for p in region {
                    rb.include(*p);
                }
                let bit = 1u64 << cut_no;
                cut_no += 1;
                let target = match given {
                    Some(g) if scope.is_some() => g
                        .cut_target
                        .and_then(|k| pieces.iter().position(|pc| pc.0 == k)),
                    _ => scope.and_then(|p| pieces.iter().position(|pc| piece_contains(&pc.1, p))),
                };
                if scope.is_some() && target.is_none() {
                    continue;
                }
                out_resolved[ei].cut_target = target.map(|t| pieces[t].0);
                let clip = vec![region.clone()];
                let mut next: Vec<(u64, Shapes)> = Vec::with_capacity(pieces.len() + 1);
                for (idx, (key, sh)) in pieces.into_iter().enumerate() {
                    if target.is_some_and(|t| t != idx) {
                        next.push((key, sh));
                        continue;
                    }
                    let (mut inside, mut outside) = (Shapes::new(), Shapes::new());
                    for one in sh {
                        let b = shape_bounds(&one);
                        let disjoint = b.min[0] > rb.max[0]
                            || b.max[0] < rb.min[0]
                            || b.min[1] > rb.max[1]
                            || b.max[1] < rb.min[1];
                        if disjoint {
                            outside.push(one);
                            continue;
                        }
                        let one = vec![one];
                        inside.extend(one.overlay(
                            &clip,
                            OverlayRule::Intersect,
                            FillRule::NonZero,
                        ));
                        outside.extend(one.overlay(
                            &clip,
                            OverlayRule::Difference,
                            FillRule::NonZero,
                        ));
                    }
                    if !outside.is_empty() {
                        next.push((key, outside));
                    }
                    if !inside.is_empty() {
                        next.push((key | bit, inside));
                    }
                }
                pieces = next;
            }
            PieceEdit::Combine(points) => {
                let mut hit: Vec<usize> = Vec::new();
                match given {
                    Some(g) => {
                        for k in &g.combine {
                            if let Some(i) = pieces.iter().position(|pc| pc.0 == *k)
                                && !hit.contains(&i)
                            {
                                hit.push(i);
                            }
                        }
                    }
                    None => {
                        for p in points {
                            if let Some(i) = pieces.iter().position(|pc| piece_contains(&pc.1, *p))
                                && !hit.contains(&i)
                            {
                                hit.push(i);
                            }
                        }
                    }
                }
                out_resolved[ei].combine = hit.iter().map(|&i| pieces[i].0).collect();
                if hit.len() < 2 {
                    continue;
                }
                hit.sort_unstable();
                let key = hit.iter().map(|&i| pieces[i].0).min().unwrap();
                let first = hit[0];
                for &i in hit[1..].iter().rev() {
                    let moved = pieces.remove(i);
                    pieces[first].1.extend(moved.1);
                }
                pieces[first].0 = key;
            }
        }
    }
    pieces.retain(|p| !p.1.is_empty());
    (pieces, out_resolved)
}

/// Number of cuts in an edit list (the bit the next cut will get).
pub fn cut_count(edits: &[crate::doc::PieceEdit]) -> usize {
    edits
        .iter()
        .filter(|e| matches!(e, crate::doc::PieceEdit::Cut(c, _) if c.len() >= 3))
        .count()
}

/// Half of the plane left of the line a→b, clipped to `bounds` — a razor cut region.
pub fn half_plane_region(a: Pt, b: Pt, bounds: Rect) -> Contour {
    let side = |p: Pt| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let poly = [
        bounds.min,
        [bounds.max[0], bounds.min[1]],
        bounds.max,
        [bounds.min[0], bounds.max[1]],
    ];
    let mut out = Vec::new();
    for i in 0..4 {
        let (p, q) = (poly[i], poly[(i + 1) % 4]);
        let (sp, sq) = (side(p), side(q));
        if sp >= 0.0 {
            out.push(p);
        }
        if (sp >= 0.0) != (sq >= 0.0) {
            let t = sp / (sp - sq);
            out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
        }
    }
    out
}

fn shape_bounds(s: &geom::Shape) -> Rect {
    let mut r = Rect::EMPTY;
    if let Some(outer) = s.first() {
        for p in outer {
            r.include(*p);
        }
    }
    r
}

fn translate(shapes: &Shapes, d: Pt) -> Shapes {
    geom::map_points(shapes, |p| [p[0] + d[0], p[1] + d[1]])
}

/// Corner ticks around a rectangle (local coordinates).
fn corner_ticks(r: Rect, gap: f64, len: f64) -> Shapes {
    let g = gap;
    let (l, t, w) = (len, TICK_W, TICK_W / 2.0);
    let mut out = Shapes::new();
    let corners = [
        (r.min[0] - g, r.min[1] - g, -1.0, -1.0),
        (r.max[0] + g, r.min[1] - g, 1.0, -1.0),
        (r.min[0] - g, r.max[1] + g, -1.0, 1.0),
        (r.max[0] + g, r.max[1] + g, 1.0, 1.0),
    ];
    for (x, y, dx, dy) in corners {
        let hx = if dx < 0.0 { x - l } else { x };
        let vy = if dy < 0.0 { y - l } else { y };
        out.push(vec![rect(hx, y - w, l, t)]);
        out.push(vec![rect(x - w, vy, t, l)]);
    }
    out
}

/// Whole-layer piece: artwork plus the global registration marks.
fn whole_piece(
    doc: &Document,
    s: &Settings,
    layer: &crate::doc::Layer,
    print: [f64; 2],
    extra_marks: &Shapes,
) -> Piece {
    let m = s.marks.margin();
    let mut marks = layout_marks(&s.marks, print);
    marks.extend(translate(extra_marks, [m, m]));
    Piece {
        layer: layer.id,
        part: 0,
        art: translate(&layer.processed, [m, m]),
        marks,
        size: [print[0] + 2.0 * m, print[1] + 2.0 * m],
        origin: [-m, -m],
        label: label_text(doc, layer.id),
        label_pos: label_pos(&s.marks, print),
    }
}

/// Film pieces of a colour that the user cut into several pieces.
fn split_layer(
    doc: &Document,
    s: &Settings,
    layer: &crate::doc::Layer,
    print: [f64; 2],
) -> Vec<Piece> {
    let (side, _) = part_margins(s);
    let k = print[0] / doc.art.width().max(1e-9);
    let o = doc.art.min;
    let to_print = |p: Pt| [(p[0] - o[0]) * k, (p[1] - o[1]) * k];
    let edits: Vec<crate::doc::PieceEdit> = layer
        .edits
        .iter()
        .map(|e| match e {
            crate::doc::PieceEdit::Cut(c, scope) => crate::doc::PieceEdit::Cut(
                c.iter().map(|p| to_print(*p)).collect(),
                scope.map(to_print),
            ),
            crate::doc::PieceEdit::Combine(ps) => {
                crate::doc::PieceEdit::Combine(ps.iter().map(|p| to_print(*p)).collect())
            }
        })
        .collect();
    let n = layer.pieces.len();
    let printed: Vec<u64> = doc.printed_layers().map(|l| l.id).collect();
    let ink_no = printed
        .iter()
        .position(|id| *id == layer.id)
        .map(|i| i + 1)
        .unwrap_or(0);
    let mut out = Vec::new();
    for (key, art) in partition_resolved(&layer.processed, &edits, Some(&layer.resolved)).0 {
        // Number and visibility come from the piece model (hidden pieces are already gone).
        let Some(info) = layer.pieces.iter().find(|p| p.key == key) else {
            continue;
        };
        if info.hidden {
            continue;
        }
        let b = geom::bounds(&art);
        if b.is_empty() {
            continue;
        }
        let label = format!("{ink_no} {} · {}/{n}", layer.name, info.number);
        let label_w = if s.marks.label {
            label.chars().count() as f64 * LABEL_H * 0.55
        } else {
            0.0
        };
        let label_x = if s.piece_ticks {
            side - s.tick_gap
        } else {
            side
        };
        let origin = [b.min[0] - side, b.min[1] - side];
        let local = Rect {
            min: [side, side],
            max: [side + b.width(), side + b.height()],
        };
        let mut size = piece_film_size(s, b.width(), b.height());
        size[0] = size[0].max(label_x + label_w + 0.5);
        out.push(Piece {
            layer: layer.id,
            part: info.number,
            art: translate(&art, [-origin[0], -origin[1]]),
            marks: if s.piece_ticks {
                corner_ticks(local, s.tick_gap, s.tick_len)
            } else {
                Vec::new()
            },
            size,
            origin,
            label,
            label_pos: [label_x, side + b.height() + 1.0 + LABEL_H * 0.9],
        });
    }
    out.sort_by_key(|p| p.part);
    out
}

/// Registration marks as separate small film pieces (used when a layer is split).
fn mark_pieces(s: &Settings, layer: u64, print: [f64; 2]) -> Vec<Piece> {
    let m = s.marks.margin();
    let pad = 1.5;
    mark_items(&s.marks, print)
        .into_iter()
        .map(|item| {
            let b = geom::bounds(&item);
            let origin = [b.min[0] - pad - m, b.min[1] - pad - m];
            Piece {
                layer,
                part: 0,
                art: Vec::new(),
                marks: translate(&item, [-(b.min[0] - pad), -(b.min[1] - pad)]),
                size: [b.width() + 2.0 * pad, b.height() + 2.0 * pad],
                origin,
                label: String::new(),
                label_pos: [0.0, 0.0],
            }
        })
        .collect()
}

/// Film content for every printed layer: whole when it fits the film, otherwise in parts.
pub fn film_pieces(doc: &Document, s: &Settings, print: [f64; 2]) -> Vec<Piece> {
    let area = s.film().printable();
    let mut out = Vec::new();
    for l in doc.printed_layers() {
        let _ = area;
        if l.pieces.len() <= 1 {
            out.push(whole_piece(doc, s, l, print, &Vec::new()));
        } else {
            out.extend(split_layer(doc, s, l, print));
            if s.marks.enabled {
                out.extend(mark_pieces(s, l.id, print));
            }
        }
    }
    out
}

/// Screen content: each colour's full design. Where its film is split, the part ticks are
/// shown in place so the film pieces can be positioned.
pub fn screen_pieces(doc: &Document, s: &Settings, print: [f64; 2], films: &[Piece]) -> Vec<Piece> {
    if s.screen_free {
        // Ganged motifs: the same pieces as on film, packed onto the screens.
        return films.to_vec();
    }
    let m = s.marks.margin();
    doc.printed_layers()
        .map(|l| {
            let mut ticks = Shapes::new();
            for p in films.iter().filter(|p| p.layer == l.id && p.part > 0) {
                // Part ticks live in part-local coords; move them to design coords.
                ticks.extend(translate(&p.marks, p.origin));
            }
            let mut piece = whole_piece(doc, s, l, print, &Vec::new());
            piece.marks.extend(translate(&ticks, [m, m]));
            piece
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Constraint solver
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Fit {
    /// Max artwork size (w, h) at the design's aspect ratio.
    pub art: [f64; 2],
    /// Reached with the design rotated 90°.
    pub rotated: bool,
}

/// Size limits. Only the screen is a hard limit: films can always be added and pieces sliced
/// smaller, so the film only tells which pieces still need slicing (see `film_misfits`).
#[derive(Clone, Debug)]
pub struct Limits {
    /// Max print size (screen).
    pub max: [f64; 2],
    pub from_screen: Fit,
    /// Largest print whose colours each fit one film without slicing.
    pub unsliced: Fit,
}

/// Something that doesn't fit a film sheet at the current print size.
#[derive(Clone, Debug)]
pub struct Misfit {
    pub layer: u64,
    /// `None`: the colour is a single piece (the whole design with marks must fit).
    pub piece: Option<usize>,
    /// Size on film at the current print size (incl. marks / ticks).
    pub size: [f64; 2],
}

/// Largest artwork with aspect `h/w = aspect` that fits `area` with `margin` on all sides.
fn fit(area: [f64; 2], margin: f64, aspect: f64, allow_rotation: bool) -> Fit {
    let aw = (area[0] - 2.0 * margin).max(0.0);
    let ah = (area[1] - 2.0 * margin).max(0.0);
    let upright = aw.min(ah / aspect);
    let rotated = if allow_rotation {
        ah.min(aw / aspect)
    } else {
        0.0
    };
    if rotated > upright + 1e-9 {
        Fit {
            art: [rotated, rotated * aspect],
            rotated: true,
        }
    } else {
        Fit {
            art: [upright, upright * aspect],
            rotated: false,
        }
    }
}

/// Largest scale (relative to import size) at which every visible piece of every sliced colour
/// fits `area` (with tick margin).
fn pieces_scale(doc: &Document, s: &Settings, area: [f64; 2], allow_rotation: bool) -> Option<f64> {
    let (side, bottom) = part_margins(s);
    let (mx, my) = (2.0 * side, side + bottom);
    let mut best: Option<f64> = None;
    for l in doc.printed_layers().filter(|l| l.pieces.len() > 1) {
        for p in l.pieces.iter().filter(|p| !p.hidden) {
            let (w, h) = (p.bounds.width().max(1e-9), p.bounds.height().max(1e-9));
            let up = ((area[0] - mx) / w).min((area[1] - my) / h);
            let rot = if allow_rotation {
                ((area[0] - my) / h).min((area[1] - mx) / w)
            } else {
                0.0
            };
            let f = up.max(rot).max(0.0);
            best = Some(best.map_or(f, |b: f64| b.min(f)));
        }
    }
    best
}

pub fn limits(doc: &Document, s: &Settings) -> Limits {
    let aspect = doc.aspect().max(1e-6);
    let margin = s.marks.margin();
    let screen_area = s.screen().print_area();
    let native_w = doc.art.width().max(1e-9);
    let all_sliced = doc.printed_layers().all(|l| l.pieces.len() > 1);
    let mut from_screen = fit(
        screen_area,
        if s.marks_on_screen { margin } else { 0.0 },
        aspect,
        s.rotate_on_screen,
    );
    if s.screen_free && all_sliced {
        // Pieces are placed individually: only each piece has to fit a screen.
        if let Some(scale) = pieces_scale(doc, s, screen_area, s.rotate_on_screen) {
            let w = native_w * scale;
            from_screen = Fit {
                art: [w, w * aspect],
                rotated: false,
            };
        }
    }
    let unsliced = fit(s.film().printable(), margin, aspect, s.allow_rotation);
    Limits {
        max: from_screen.art,
        from_screen,
        unsliced,
    }
}

/// Colours and pieces that don't fit a film sheet at print size `print` — the ones to slice.
pub fn film_misfits(doc: &Document, s: &Settings, print: [f64; 2]) -> Vec<Misfit> {
    let area = s.film().printable();
    let k = print[0] / doc.art.width().max(1e-9);
    let m = s.marks.margin();
    let fits = |w: f64, h: f64| {
        (w <= area[0] + 1e-6 && h <= area[1] + 1e-6)
            || (s.allow_rotation && h <= area[0] + 1e-6 && w <= area[1] + 1e-6)
    };
    let mut out = Vec::new();
    for l in doc.printed_layers() {
        if l.pieces.len() <= 1 {
            let size = [print[0] + 2.0 * m, print[1] + 2.0 * m];
            if !fits(size[0], size[1]) {
                out.push(Misfit {
                    layer: l.id,
                    piece: None,
                    size,
                });
            }
        } else {
            for p in l.pieces.iter().filter(|p| !p.hidden) {
                let size = piece_film_size(s, p.bounds.width() * k, p.bounds.height() * k);
                if !fits(size[0], size[1]) {
                    out.push(Misfit {
                        layer: l.id,
                        piece: Some(p.number),
                        size,
                    });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Sheets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SheetKind {
    Film,
    Screen,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Placement {
    pub piece: usize,
    pub sheet: usize,
    /// Top-left corner of the (possibly rotated) piece in sheet coordinates (mm).
    pub pos: Pt,
    pub rotated: bool,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub kind: SheetKind,
    pub sheet: [f64; 2],
    /// Region of the sheet that may hold artwork (printable area / screen print area).
    pub safe: Rect,
    pub sheets: usize,
    pub pieces: Vec<Piece>,
    pub placements: Vec<Placement>,
    /// Inputs the arrangement depends on; a change triggers re-arranging.
    pub signature: String,
}

pub const SHEET_SPACING: f64 = 40.0;

impl Layout {
    pub fn piece_size(&self, p: &Placement) -> [f64; 2] {
        let s = self.pieces[p.piece].size;
        if p.rotated { [s[1], s[0]] } else { s }
    }
    pub fn tile_rect(&self, p: &Placement) -> Rect {
        let [w, h] = self.piece_size(p);
        Rect::from_xywh(p.pos[0], p.pos[1], w, h)
    }
    /// Does the placement leave the safe area? `inset` shrinks the checked rect (marks that may
    /// hang outside).
    pub fn out_of_bounds(&self, p: &Placement, inset: f64) -> bool {
        let r = self.tile_rect(p);
        let e = 1e-6;
        r.min[0] + inset < self.safe.min[0] - e
            || r.min[1] + inset < self.safe.min[1] - e
            || r.max[0] - inset > self.safe.max[0] + e
            || r.max[1] - inset > self.safe.max[1] + e
    }
    pub fn overlaps(&self, i: usize) -> bool {
        let a = &self.placements[i];
        let ra = self.tile_rect(a);
        self.placements.iter().enumerate().any(|(j, b)| {
            if j == i || b.sheet != a.sheet {
                return false;
            }
            let rb = self.tile_rect(b);
            ra.min[0] < rb.max[0] - 1e-6
                && rb.min[0] < ra.max[0] - 1e-6
                && ra.min[1] < rb.max[1] - 1e-6
                && rb.min[1] < ra.max[1] - 1e-6
        })
    }
    /// Sheet origins when all sheets are laid out side by side in one canvas.
    pub fn sheet_origin(&self, i: usize) -> Pt {
        [i as f64 * (self.sheet[0] + SHEET_SPACING), 0.0]
    }
    pub fn canvas_bounds(&self) -> Rect {
        let n = self.sheets.max(1) as f64;
        Rect::from_xywh(
            0.0,
            0.0,
            n * self.sheet[0] + (n - 1.0) * SHEET_SPACING,
            self.sheet[1],
        )
    }
    pub fn sheet_at(&self, p: Pt) -> Option<usize> {
        (0..self.sheets).find(|&i| {
            let o = self.sheet_origin(i);
            Rect::from_xywh(o[0], o[1], self.sheet[0], self.sheet[1]).contains(p)
        })
    }
    /// Fraction of the usable film area covered by pieces.
    pub fn utilisation(&self) -> f64 {
        let used: f64 = self
            .placements
            .iter()
            .map(|p| self.pieces[p.piece].size[0] * self.pieces[p.piece].size[1])
            .sum();
        used / (self.safe.width() * self.safe.height() * self.sheets.max(1) as f64).max(1e-9)
    }
}

/// Snaps a dragged piece to the usable area (edges, centre), the other pieces on the same sheet
/// (edges, centres) and to "flush with gap" next to them. Returns the position and the guides
/// that fired (vertical?, coordinate, sheet).
pub fn snap_piece(
    l: &Layout,
    index: usize,
    sheet: usize,
    raw: Pt,
    tol: f64,
    gap: f64,
) -> (Pt, Vec<(bool, f64, usize)>) {
    let p = &l.placements[index];
    let [w, h] = l.piece_size(p);
    let safe = l.safe;
    // Targets per axis: (coordinate, which edge of the moving piece it applies to: 0 min, 1 centre, 2 max).
    let mut xs: Vec<(f64, u8)> = vec![
        (safe.min[0], 0),
        (safe.center()[0], 1),
        (safe.max[0], 2),
        (l.sheet[0] / 2.0, 1),
    ];
    let mut ys: Vec<(f64, u8)> = vec![
        (safe.min[1], 0),
        (safe.center()[1], 1),
        (safe.max[1], 2),
        (l.sheet[1] / 2.0, 1),
    ];
    for (j, q) in l.placements.iter().enumerate() {
        if j == index || q.sheet != sheet {
            continue;
        }
        let r = l.tile_rect(q);
        let c = r.center();
        for v in [r.min[0], r.max[0]] {
            xs.push((v, 0));
            xs.push((v, 2));
        }
        xs.push((c[0], 1));
        xs.push((r.max[0] + gap, 0)); // to the right of it, gap apart
        xs.push((r.min[0] - gap, 2)); // to the left of it
        for v in [r.min[1], r.max[1]] {
            ys.push((v, 0));
            ys.push((v, 2));
        }
        ys.push((c[1], 1));
        ys.push((r.max[1] + gap, 0));
        ys.push((r.min[1] - gap, 2));
    }
    let best = |start: f64, size: f64, targets: &[(f64, u8)]| -> Option<(f64, f64)> {
        let edges = [start, start + size / 2.0, start + size];
        targets
            .iter()
            .map(|(t, which)| (t - edges[*which as usize], *t))
            .filter(|(d, _)| d.abs() <= tol)
            .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
    };
    let mut pos = raw;
    let mut guides = Vec::new();
    match best(raw[0], w, &xs) {
        Some((d, t)) => {
            pos[0] += d;
            guides.push((true, t, sheet));
        }
        None => pos[0] = (raw[0] * 2.0).round() / 2.0,
    }
    match best(raw[1], h, &ys) {
        Some((d, t)) => {
            pos[1] += d;
            guides.push((false, t, sheet));
        }
        None => pos[1] = (raw[1] * 2.0).round() / 2.0,
    }
    (pos, guides)
}

/// A user arrangement as stored in a project: valid for pieces with the same `signature`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SavedLayout {
    pub signature: String,
    pub sheets: usize,
    pub placements: Vec<Placement>,
}

impl Layout {
    pub fn saved(&self) -> SavedLayout {
        SavedLayout {
            signature: self.signature.clone(),
            sheets: self.sheets,
            placements: self.placements.clone(),
        }
    }
}

/// Maps a point inside an (unrotated) piece into sheet coordinates for a placement.
pub fn tile_to_sheet(layout: &Layout, p: &Placement, q: Pt) -> Pt {
    if p.rotated {
        // 90° clockwise: (x, y) → (H − y, x)
        let h = layout.pieces[p.piece].size[1];
        [p.pos[0] + h - q[1], p.pos[1] + q[0]]
    } else {
        [p.pos[0] + q[0], p.pos[1] + q[1]]
    }
}

pub fn signature(kind: SheetKind, s: &Settings, pieces: &[Piece]) -> String {
    let sizes: Vec<String> = pieces
        .iter()
        .map(|p| format!("{}:{}:{:.2}x{:.2}", p.layer, p.part, p.size[0], p.size[1]))
        .collect();
    let sheet = match kind {
        SheetKind::Film => format!("{:?}{}", s.film(), s.allow_rotation),
        SheetKind::Screen => format!(
            "{:?}{}{}{}",
            s.screen(),
            s.multi_per_screen,
            s.marks_on_screen,
            s.rotate_on_screen
        ),
    };
    format!("{}|{sheet}|{}", sizes.join(","), s.gap)
}

fn sheet_geometry(kind: SheetKind, s: &Settings) -> ([f64; 2], Rect) {
    match kind {
        SheetKind::Film => {
            let f = s.film();
            (
                [f.w, f.h],
                Rect::from_xywh(
                    f.margin,
                    f.margin,
                    (f.w - 2.0 * f.margin).max(0.0),
                    (f.h - 2.0 * f.margin).max(0.0),
                ),
            )
        }
        SheetKind::Screen => {
            let sc = s.screen();
            let [pw, ph] = sc.print_area();
            (
                [sc.outer_w, sc.outer_h],
                Rect::from_xywh((sc.outer_w - pw) / 2.0, (sc.outer_h - ph) / 2.0, pw, ph),
            )
        }
    }
}

pub fn arrange(kind: SheetKind, s: &Settings, pieces: Vec<Piece>) -> Layout {
    let (sheet, safe) = sheet_geometry(kind, s);
    let mut layout = Layout {
        kind,
        sheet,
        safe,
        sheets: 0,
        signature: signature(kind, s, &pieces),
        pieces,
        placements: Vec::new(),
    };
    match kind {
        SheetKind::Film => pack_maxrects(&mut layout, s.gap, s.allow_rotation),
        SheetKind::Screen => {
            if s.screen_free || s.multi_per_screen {
                pack_maxrects(&mut layout, s.gap, s.rotate_on_screen);
            } else {
                // One colour per screen, centred in the print area, rotated if that fits better.
                let m = if s.marks_on_screen {
                    0.0
                } else {
                    s.marks.margin()
                };
                let area = [safe.width() + 2.0 * m, safe.height() + 2.0 * m];
                for i in 0..layout.pieces.len() {
                    let sz = layout.pieces[i].size;
                    let upright = sz[0] <= area[0] + 1e-6 && sz[1] <= area[1] + 1e-6;
                    let rotated = s.rotate_on_screen
                        && !upright
                        && sz[1] <= area[0] + 1e-6
                        && sz[0] <= area[1] + 1e-6;
                    let (w, h) = if rotated {
                        (sz[1], sz[0])
                    } else {
                        (sz[0], sz[1])
                    };
                    let c = safe.center();
                    layout.placements.push(Placement {
                        piece: i,
                        sheet: i,
                        pos: [c[0] - w / 2.0, c[1] - h / 2.0],
                        rotated,
                    });
                }
                layout.sheets = layout.pieces.len();
            }
        }
    }
    layout.sheets = layout.sheets.max(1);
    layout
}

/// Max-rects bin packing (best short side fit) across as many sheets as needed.
fn pack_maxrects(layout: &mut Layout, gap: f64, allow_rot: bool) {
    let safe = layout.safe;
    // Each piece reserves its size + gap; the bin gets the same allowance on the far edges.
    let bin = [safe.width() + gap, safe.height() + gap];
    let mut order: Vec<usize> = (0..layout.pieces.len()).collect();
    order.sort_by(|&a, &b| {
        let (sa, sb) = (layout.pieces[a].size, layout.pieces[b].size);
        (sb[0].max(sb[1]), sb[0] * sb[1])
            .partial_cmp(&(sa[0].max(sa[1]), sa[0] * sa[1]))
            .unwrap()
    });
    let mut bins: Vec<Vec<Rect>> = Vec::new();
    for i in order {
        let sz = layout.pieces[i].size;
        let need = [sz[0] + gap, sz[1] + gap];
        let mut best: Option<(usize, Rect, bool, f64)> = None;
        for (bi, free) in bins.iter().enumerate() {
            if let Some((r, rot, score)) = best_fit(free, need, allow_rot)
                && best.as_ref().map(|b| score < b.3).unwrap_or(true)
            {
                best = Some((bi, r, rot, score));
            }
            // Prefer filling earlier sheets.
            if best.is_some() {
                break;
            }
        }
        if best.is_none() {
            bins.push(vec![Rect::from_xywh(0.0, 0.0, bin[0], bin[1])]);
            let bi = bins.len() - 1;
            best = match best_fit(&bins[bi], need, allow_rot) {
                Some((r, rot, score)) => Some((bi, r, rot, score)),
                None => {
                    // Larger than the sheet: give it its own sheet (flagged as out of bounds).
                    let rot = allow_rot && sz[1] <= safe.width() && sz[0] > safe.width();
                    let (w, h) = if rot {
                        (need[1], need[0])
                    } else {
                        (need[0], need[1])
                    };
                    Some((bi, Rect::from_xywh(0.0, 0.0, w, h), rot, 0.0))
                }
            };
        }
        let (bi, r, rot, _) = best.unwrap();
        split_free(&mut bins[bi], r);
        layout.placements.push(Placement {
            piece: i,
            sheet: bi,
            pos: [safe.min[0] + r.min[0], safe.min[1] + r.min[1]],
            rotated: rot,
        });
    }
    layout.sheets = bins.len();
    // Centre each sheet's content within the safe area so the film edges stay balanced.
    for sheet in 0..layout.sheets {
        let mut b = Rect::EMPTY;
        for p in layout.placements.iter().filter(|p| p.sheet == sheet) {
            b = b.union(&layout.tile_rect(p));
        }
        if b.is_empty() {
            continue;
        }
        let dx = safe.min[0] + ((safe.width() - b.width()) / 2.0).max(0.0) - b.min[0];
        let dy = safe.min[1] + ((safe.height() - b.height()) / 2.0).max(0.0) - b.min[1];
        for p in layout.placements.iter_mut().filter(|p| p.sheet == sheet) {
            p.pos = [p.pos[0] + dx, p.pos[1] + dy];
        }
    }
}

fn best_fit(free: &[Rect], need: [f64; 2], allow_rot: bool) -> Option<(Rect, bool, f64)> {
    let mut best: Option<(Rect, bool, f64)> = None;
    let e = 1e-6;
    for f in free {
        for rot in [false, true] {
            if rot && !allow_rot {
                continue;
            }
            let (w, h) = if rot {
                (need[1], need[0])
            } else {
                (need[0], need[1])
            };
            if w <= f.width() + e && h <= f.height() + e {
                let score = (f.width() - w).min(f.height() - h);
                if best.as_ref().map(|b| score < b.2).unwrap_or(true) {
                    best = Some((Rect::from_xywh(f.min[0], f.min[1], w, h), rot, score));
                }
            }
        }
    }
    best
}

fn split_free(free: &mut Vec<Rect>, used: Rect) {
    let mut out = Vec::new();
    for f in free.drain(..) {
        let disjoint = used.min[0] >= f.max[0]
            || used.max[0] <= f.min[0]
            || used.min[1] >= f.max[1]
            || used.max[1] <= f.min[1];
        if disjoint {
            out.push(f);
            continue;
        }
        if used.min[0] > f.min[0] {
            out.push(Rect {
                min: f.min,
                max: [used.min[0], f.max[1]],
            });
        }
        if used.max[0] < f.max[0] {
            out.push(Rect {
                min: [used.max[0], f.min[1]],
                max: f.max,
            });
        }
        if used.min[1] > f.min[1] {
            out.push(Rect {
                min: f.min,
                max: [f.max[0], used.min[1]],
            });
        }
        if used.max[1] < f.max[1] {
            out.push(Rect {
                min: [f.min[0], used.max[1]],
                max: f.max,
            });
        }
    }
    // Drop free rects contained in others.
    let mut keep = vec![true; out.len()];
    for i in 0..out.len() {
        for j in 0..out.len() {
            if i != j && keep[j] {
                let (a, b) = (out[i], out[j]);
                let inside = a.min[0] >= b.min[0]
                    && a.min[1] >= b.min[1]
                    && a.max[0] <= b.max[0]
                    && a.max[1] <= b.max[1];
                if inside && (a != b || i > j) {
                    keep[i] = false;
                    break;
                }
            }
        }
    }
    *free = out
        .into_iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(r, _)| r)
        .collect();
}

// ---------------------------------------------------------------------------
// Registration marks
// ---------------------------------------------------------------------------

fn rect(x: f64, y: f64, w: f64, h: f64) -> Contour {
    vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]]
}

fn circle(c: Pt, r: f64, reverse: bool) -> Contour {
    let n = 64;
    let mut v: Contour = (0..n)
        .map(|i| {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect();
    if reverse {
        v.reverse();
    }
    v
}

/// Each registration mark as its own group of shapes, in tile coordinates
/// (artwork occupies `[m, m] .. [m+w, m+h]`).
pub fn mark_items(spec: &MarkSpec, art: [f64; 2]) -> Vec<Shapes> {
    let mut out = Vec::new();
    if !spec.enabled {
        return out;
    }
    let m = spec.margin();
    let (w, h) = (art[0], art[1]);
    let d = spec.gap + spec.size / 2.0; // distance from art edge to mark centre
    let t = spec.stroke;
    let s = spec.size;

    if spec.style == MarkStyle::Corner {
        // L-shaped corner marks just outside the artwork corners, arms pointing away.
        let g = spec.gap;
        let corners = [
            (m - g, m - g, 1.0, 1.0),
            (m + w + g, m - g, -1.0, 1.0),
            (m - g, m + h + g, 1.0, -1.0),
            (m + w + g, m + h + g, -1.0, -1.0),
        ];
        for (x, y, dx, dy) in corners {
            let hx = if dx > 0.0 { x - s } else { x };
            let vy = if dy > 0.0 { y - s } else { y };
            out.push(vec![
                vec![rect(hx, y - t / 2.0, s, t)],
                vec![rect(x - t / 2.0, vy, t, s)],
            ]);
        }
        return out;
    }

    let mut centres: Vec<Pt> = Vec::new();
    if matches!(spec.placement, MarkPlacement::Sides | MarkPlacement::All) {
        centres.extend([
            [m + w / 2.0, m - d],
            [m + w / 2.0, m + h + d],
            [m - d, m + h / 2.0],
            [m + w + d, m + h / 2.0],
        ]);
    }
    if matches!(spec.placement, MarkPlacement::Corners | MarkPlacement::All) {
        centres.extend([
            [m - d, m - d],
            [m + w + d, m - d],
            [m - d, m + h + d],
            [m + w + d, m + h + d],
        ]);
    }
    for c in centres {
        let mut item: Shapes = vec![
            vec![rect(c[0] - s / 2.0, c[1] - t / 2.0, s, t)],
            vec![rect(c[0] - t / 2.0, c[1] - s / 2.0, t, s)],
        ];
        if spec.style == MarkStyle::CrossCircle {
            let r = s * 0.3;
            item.push(vec![
                circle(c, r + t / 2.0, false),
                circle(c, r - t / 2.0, true),
            ]);
        }
        out.push(item);
    }
    out
}

/// All registration marks for one whole-layer tile.
pub fn layout_marks(spec: &MarkSpec, art: [f64; 2]) -> Shapes {
    mark_items(spec, art).into_iter().flatten().collect()
}

/// Where the label baseline-left goes in tile coordinates.
pub fn label_pos(spec: &MarkSpec, art: [f64; 2]) -> Pt {
    let m = spec.margin();
    [m, m + art[1] + 1.0 + LABEL_H * 0.8]
}

pub fn label_text(doc: &Document, layer_id: u64) -> String {
    let printed: Vec<_> = doc.printed_layers().collect();
    let idx = printed
        .iter()
        .position(|l| l.id == layer_id)
        .map(|i| i + 1)
        .unwrap_or(0);
    let l = doc.layer(layer_id);
    let name = l.map(|l| l.name.as_str()).unwrap_or("?");
    let hex = l.map(|l| crate::doc::rgb_hex(l.ink)).unwrap_or_default();
    format!("{idx}/{} · {name} · {hex} · {}", printed.len(), doc.name)
}
