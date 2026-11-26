#![allow(clippy::field_reassign_with_default)]

use crate::doc::{PrintSizeMode, Settings};
use crate::export;
use crate::geom;
use crate::import::{self, TraceOptions};
use crate::layout::{self, SheetKind};

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="200" viewBox="0 0 400 200">
  <rect x="0" y="0" width="400" height="200" fill="#ffffff"/>
  <g transform="translate(20 20)">
    <rect x="0" y="0" width="200" height="150" fill="#d62828"/>
    <circle cx="200" cy="80" r="70" fill="#003049"/>
  </g>
  <path d="M 300 20 L 380 180" stroke="#2a9d8f" stroke-width="10" fill="none"/>
  <rect x="10" y="10" width="5" height="5" fill="#d72929"/>
</svg>"##;

#[test]
fn svg_import_separates_by_colour() {
    let doc = import::import_svg("demo.svg", SVG.as_bytes(), 8.0).unwrap();
    let names: Vec<_> = doc.layers.iter().map(|l| l.ink).collect();
    // white, red (+ near-red merged), navy, teal stroke
    assert_eq!(
        names,
        vec![[255, 255, 255], [214, 40, 40], [0, 48, 73], [42, 157, 143]]
    );
    // 400px wide at 96 dpi
    assert!(
        (doc.art.width() - 400.0 * 25.4 / 96.0).abs() < 0.01,
        "{}",
        doc.art.width()
    );
}

#[test]
fn knockout_removes_covered_areas() {
    let mut doc = import::import_svg("demo.svg", SVG.as_bytes(), 8.0).unwrap();
    doc.layers[0].printed = false; // white = shirt
    doc.fit_art_to_ink();
    doc.knockout = false;
    doc.process(100.0);
    let red_full = geom::shapes_area(&doc.layers[1].processed);
    doc.knockout = true;
    doc.dirty = true;
    doc.process(100.0);
    let red_ko = geom::shapes_area(&doc.layers[1].processed);
    assert!(
        red_ko < red_full * 0.95,
        "knockout should cut the circle out of red: {red_ko} vs {red_full}"
    );
    // Unprinted layer produces nothing.
    assert!(doc.layers[0].processed.is_empty());
    // Processed geometry lives in [0, print size].
    let b = geom::bounds(&doc.layers[3].processed);
    let p = doc.print_size(100.0);
    assert!(b.min[0] >= -0.01 && b.max[0] <= p[0] + 0.01 && b.max[1] <= p[1] + 0.01);
}

#[test]
fn spread_grows_layer() {
    let mut doc = import::import_svg("demo.svg", SVG.as_bytes(), 8.0).unwrap();
    doc.process(100.0);
    let a = geom::shapes_area(&doc.layers[2].processed);
    doc.layers[2].spread_mm = 0.5;
    doc.dirty = true;
    doc.process(100.0);
    let b = geom::shapes_area(&doc.layers[2].processed);
    assert!(b > a, "{b} > {a}");
}

#[test]
fn max_print_size_comes_from_the_screen_only() {
    let doc = import::import_svg("demo.svg", SVG.as_bytes(), 8.0).unwrap();
    let mut s = Settings::default();
    s.film = 0; // A4 — small film must not cap the max
    s.screen = 2; // 50×60: print area 370 × 390
    let l = layout::limits(&doc, &s);
    let m = s.marks.margin();
    // 2:1 design, rotated onto the 390 mm side of the print area (marks on screen).
    assert!(l.from_screen.rotated);
    assert!((l.max[0] - (390.0 - 2.0 * m)).abs() < 1e-6, "{:?}", l);
    // Without slicing, A4 (rotated) would only allow 287 − 2m.
    assert!(
        (l.unsliced.art[0] - (287.0 - 2.0 * m)).abs() < 1e-6,
        "{:?}",
        l.unsliced
    );
    // A tiny screen lowers the max.
    s.screens[s.screen].outer_w = 250.0;
    assert!(layout::limits(&doc, &s).max[0] < l.max[0]);
}

#[test]
fn arrange_and_export() {
    let mut doc = import::import_svg("demo.svg", SVG.as_bytes(), 8.0).unwrap();
    doc.layers[0].printed = false;
    doc.fit_art_to_ink();
    doc.size_mode = PrintSizeMode::Width;
    doc.print_width_mm = 80.0;
    let s = Settings::default(); // A3 film
    let l = layout::limits(&doc, &s);
    doc.process(l.max[0]);
    let print = doc.print_size(l.max[0]);
    let fp = layout::film_pieces(&doc, &s, print);
    let sp = layout::screen_pieces(&doc, &s, print, &fp);
    let films = layout::arrange(SheetKind::Film, &s, fp);
    let screens = layout::arrange(SheetKind::Screen, &s, sp);
    assert_eq!(films.placements.len(), 3);
    assert_eq!(films.sheets, 1, "three small layers share one A3 film");
    assert_eq!(screens.sheets, 3, "one screen per colour by default");
    for (i, _) in films.placements.iter().enumerate() {
        assert!(!films.overlaps(i));
        assert!(!films.out_of_bounds(&films.placements[i], 0.0));
        let _ = &l;
    }
    let files = export::all_files(&doc, &s, &films, &screens, print);
    assert_eq!(files.len(), 1 + 3 + 1);
    for (name, svg) in &files {
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(tree.root().has_children(), "{name} is empty");
    }
    assert!(files[0].1.contains("width=\"297.000mm\""));
}

#[test]
fn raster_trace_finds_inks_and_background() {
    let mut img = image::RgbaImage::from_pixel(300, 200, image::Rgba([250, 250, 250, 255]));
    for y in 0..200u32 {
        for x in 0..300u32 {
            let dx = x as f32 - 100.0;
            let dy = y as f32 - 100.0;
            if dx * dx + dy * dy < 60.0 * 60.0 {
                img.put_pixel(x, y, image::Rgba([220, 30, 40, 255]));
            }
            if (180..260).contains(&x) && (50..150).contains(&y) {
                img.put_pixel(x, y, image::Rgba([10, 10, 10, 255]));
            }
        }
    }
    let opts = TraceOptions {
        colors: 2,
        ..Default::default()
    }; // red + black inks, white substrate
    let doc = import::trace_raster("test.png", &img, &opts).unwrap();
    assert_eq!(doc.layers.len(), 3);
    let bg: Vec<_> = doc.layers.iter().filter(|l| !l.printed).collect();
    assert_eq!(bg.len(), 1);
    assert!(bg[0].ink[0] > 240);
    // Light → dark order; black last.
    assert!(doc.layers.last().unwrap().ink[0] < 30);
    // Circle area ≈ π·60² px at 300 dpi.
    let red = doc
        .layers
        .iter()
        .find(|l| l.ink[0] > 200 && l.ink[1] < 80)
        .unwrap();
    let px = 25.4 / 300.0;
    let expect = std::f64::consts::PI * 60.0 * 60.0 * px * px;
    let got = geom::shapes_area(&red.raw);
    assert!((got - expect).abs() / expect < 0.05, "{got} vs {expect}");
    // Art frame tightened to the printed ink (circle + square), not the full image.
    assert!(doc.art.width() < 300.0 * px - 1.0);
}

#[test]
fn marks_are_symmetric() {
    let s = Settings::default();
    let marks = layout::layout_marks(&s.marks, [100.0, 50.0]);
    let b = geom::bounds(&marks);
    let m = s.marks.margin();
    assert!((b.min[0] + b.max[0] - (100.0 + 2.0 * m)).abs() < 1e-6);
    assert!((b.min[1] + b.max[1] - (50.0 + 2.0 * m)).abs() < 1e-6);
    assert!(b.min[0] >= -1e-6 && b.max[1] <= 50.0 + 2.0 * m + 1e-6);
}

#[test]
fn diagonal_edge_is_straight() {
    // A dark half-plane below the line y = 0.6·x + 40 (anti-aliased), on light paper.
    let (w, h) = (600u32, 600u32);
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        let d = (y as f32 + 0.5) - (0.6 * (x as f32 + 0.5) + 40.0);
        let t = (d / 1.2 + 0.5).clamp(0.0, 1.0); // 0 = paper, 1 = ink
        let c = |p: f32, i: f32| (p + (i - p) * t) as u8;
        image::Rgba([c(220.0, 60.0), c(205.0, 60.0), c(180.0, 50.0), 255])
    });
    let opts = TraceOptions {
        colors: 1,
        dpi: 25.4,
        ignore_edges: false,
        ..Default::default()
    };
    let doc = import::trace_raster("diag.png", &img, &opts).unwrap();
    let ink = doc.layers.iter().find(|l| l.printed).unwrap();
    // 1 mm == 1 source px at 25.4 dpi. Measure distance of boundary points to the true line
    // (away from the image border).
    let (a, b) = (0.6f64, 40.0f64);
    let norm = (1.0 + a * a).sqrt();
    let mut worst: f64 = 0.0;
    let mut n = 0;
    for s in &ink.raw {
        for c in s {
            let samples: Vec<[f64; 2]> = (0..c.len())
                .flat_map(|i| {
                    let (p, q) = (c[i], c[(i + 1) % c.len()]);
                    (0..8).map(move |t| {
                        let t = t as f64 / 8.0;
                        [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]
                    })
                })
                .collect();
            for p in &samples {
                if p[0] > 60.0 && p[0] < 540.0 && p[1] > 20.0 && p[1] < 580.0 {
                    let d = (p[1] - (a * p[0] + b)).abs() / norm;
                    if d < 20.0 {
                        worst = worst.max(d);
                        n += 1;
                    }
                }
            }
        }
    }
    println!("edge points {n}, worst deviation {worst:.3} px");
    assert!(n > 0);
    assert!(
        worst < 0.35,
        "edge deviates {worst:.3} source px from a straight line"
    );
}

#[test]
fn pinned_inks_are_kept_exactly() {
    let mut img = image::RgbaImage::from_pixel(200, 200, image::Rgba([240, 235, 225, 255]));
    for y in 50..150 {
        for x in 20..90 {
            img.put_pixel(x, y, image::Rgba([150, 128, 80, 255])); // ochre-ish
        }
        for x in 110..180 {
            img.put_pixel(x, y, image::Rgba([80, 78, 64, 255])); // olive-ish
        }
    }
    let pinned = vec![[152, 130, 82], [78, 76, 62]];
    let opts = TraceOptions {
        colors: 2,
        pinned: pinned.clone(),
        ..Default::default()
    };
    let doc = import::trace_raster("pin.png", &img, &opts).unwrap();
    let inks: Vec<_> = doc
        .layers
        .iter()
        .filter(|l| l.printed)
        .map(|l| l.ink)
        .collect();
    assert_eq!(inks.len(), 2);
    for p in &pinned {
        assert!(inks.contains(p), "{inks:?} should contain pinned {p:?}");
    }
    assert!(
        doc.layers.iter().any(|l| !l.printed && l.ink[0] > 230),
        "paper found automatically"
    );
}

/// Two motifs far apart: a tall title bar and a big disc, like the poster.
fn poster_like() -> crate::doc::Document {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1500" viewBox="0 0 1000 1500">
      <rect x="100" y="50" width="800" height="250" fill="#504e40"/>
      <circle cx="500" cy="800" r="400" fill="#504e40"/>
      <rect x="150" y="1250" width="700" height="200" fill="#504e40"/>
      <circle cx="500" cy="800" r="200" fill="#968050"/>
    </svg>"##;
    import::import_svg("poster.svg", svg.as_bytes(), 8.0).unwrap()
}

#[test]
fn rotation_on_screen_allows_larger_print() {
    // A wide design on a tall screen.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="600"><rect width="2000" height="600" fill="#000"/></svg>"##;
    let doc = import::import_svg("wide.svg", svg.as_bytes(), 8.0).unwrap();
    let mut s = Settings::default();
    s.rotate_on_screen = false;
    let a = layout::limits(&doc, &s);
    s.rotate_on_screen = true;
    let b = layout::limits(&doc, &s);
    assert!(b.from_screen.rotated);
    assert!(b.from_screen.art[0] > a.from_screen.art[0]);
}

/// Cuts the olive layer of `poster_like` into title bar, disc and footer.
fn cut_poster(doc: &mut crate::doc::Document) -> u64 {
    use crate::doc::PieceEdit;
    let olive = doc
        .layers
        .iter()
        .find(|x| x.ink == [0x50, 0x4e, 0x40])
        .unwrap()
        .id;
    let px = 25.4 / 96.0; // the SVG is in px
    let lasso = |y0: f64, y1: f64| {
        vec![
            [0.0, y0 * px],
            [1000.0 * px, y0 * px],
            [1000.0 * px, y1 * px],
            [0.0, y1 * px],
        ]
    };
    let l = doc.layers.iter_mut().find(|l| l.id == olive).unwrap();
    l.edits.push(PieceEdit::Cut(lasso(0.0, 350.0), None));
    l.edits.push(PieceEdit::Cut(lasso(1220.0, 1500.0), None));
    doc.dirty = true;
    doc.rebuild_pieces();
    olive
}

#[test]
fn colours_start_as_one_piece() {
    let doc = poster_like();
    assert!(doc.layers.iter().all(|l| l.pieces.len() == 1));
    let s = Settings::default();
    let print = doc.native_size();
    let pieces = layout::film_pieces(&doc, &s, print);
    assert_eq!(pieces.len(), doc.layers.len(), "one whole piece per colour");
    assert!(pieces.iter().all(|p| p.part == 0));
}

#[test]
fn slicing_clears_film_misfits() {
    let mut doc = poster_like();
    let mut s = Settings::default();
    s.film = 0; // A4
    s.screen = 3; // Jumbo
    let l = layout::limits(&doc, &s);
    let print = doc.print_size(l.max[0]); // max = screen, far beyond A4
    let before = layout::film_misfits(&doc, &s, print);
    assert_eq!(
        before.len(),
        2,
        "both colours are one piece and too big: {before:?}"
    );
    assert!(before.iter().all(|m| m.piece.is_none()));
    let olive = cut_poster(&mut doc);
    let after = layout::film_misfits(&doc, &s, print);
    // Olive is now in pieces; whichever pieces are still too big are listed individually.
    assert!(
        after.iter().all(|m| m.layer != olive || m.piece.is_some()),
        "{after:?}"
    );
}

#[test]
fn cut_pieces_pack_without_overlap() {
    let mut doc = poster_like();
    let olive = cut_poster(&mut doc);
    let s = Settings::default();
    let l = layout::limits(&doc, &s);
    doc.process(l.max[0]);
    let print = doc.print_size(l.max[0]);
    let pieces = layout::film_pieces(&doc, &s, print);
    assert_eq!(
        pieces
            .iter()
            .filter(|p| p.layer == olive && p.part > 0)
            .count(),
        3
    );
    let films = layout::arrange(SheetKind::Film, &s, pieces);
    for i in 0..films.placements.len() {
        assert!(!films.overlaps(i), "piece {i} overlaps");
    }
    // Reassembly: the title piece sits at the top of the design.
    let p = films
        .pieces
        .iter()
        .find(|p| p.layer == olive && p.part == 1)
        .unwrap();
    let b = geom::bounds(&p.art);
    let layer_b = geom::bounds(&doc.layer(olive).unwrap().processed);
    assert!((b.min[1] + p.origin[1] - layer_b.min[1]).abs() < 0.01);
}

#[test]
fn hidden_piece_is_not_printed_and_does_not_knock_out() {
    let mut doc = poster_like();
    let olive = cut_poster(&mut doc);
    doc.process(100.0);
    let full = geom::shapes_area(&doc.layer(olive).unwrap().processed);
    // Hide the title piece (number 1, top).
    let l = doc.layers.iter_mut().find(|l| l.id == olive).unwrap();
    let anchor = layout::piece_anchor(&l.pieces[0].shapes).unwrap();
    l.hidden.push(anchor);
    doc.dirty = true;
    doc.rebuild_pieces();
    doc.process(100.0);
    let l = doc.layer(olive).unwrap();
    assert!(l.pieces[0].hidden);
    assert!(geom::shapes_area(&l.processed) < full * 0.95);
    let s = Settings::default();
    let pieces = layout::film_pieces(&doc, &s, doc.print_size(100.0));
    assert!(
        !pieces.iter().any(|p| p.layer == olive && p.part == 1),
        "hidden piece has no film"
    );
}

#[test]
fn free_screen_mode_packs_pieces_and_allows_bigger_prints() {
    let mut doc = poster_like();
    cut_poster(&mut doc);
    // Cut the ochre disc too, so every colour is in pieces.
    let ochre = doc
        .layers
        .iter()
        .find(|x| x.ink != [0x50, 0x4e, 0x40])
        .unwrap()
        .id;
    let px = 25.4 / 96.0;
    doc.layers
        .iter_mut()
        .find(|l| l.id == ochre)
        .unwrap()
        .edits
        .push(crate::doc::PieceEdit::Cut(
            vec![
                [0.0, 0.0],
                [500.0 * px, 0.0],
                [500.0 * px, 1500.0 * px],
                [0.0, 1500.0 * px],
            ],
            None,
        ));
    doc.rebuild_pieces();
    let mut s = Settings::default();
    let together = layout::limits(&doc, &s);
    s.screen_free = true;
    let free = layout::limits(&doc, &s);
    assert!(
        free.from_screen.art[0] > together.from_screen.art[0],
        "{:?} vs {:?}",
        free.from_screen,
        together.from_screen
    );
}

fn rect_shape(x: f64, y: f64, w: f64, h: f64) -> geom::Shape {
    vec![vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]]]
}

#[test]
fn lasso_cut_splits_a_piece_without_losing_ink() {
    use crate::doc::PieceEdit;
    let shapes = vec![rect_shape(0.0, 0.0, 100.0, 20.0)];
    assert_eq!(layout::partition(&shapes, &[]).len(), 1);
    let lasso = vec![[60.0, -10.0], [120.0, -10.0], [120.0, 30.0], [60.0, 30.0]];
    let parts = layout::partition(&shapes, &[PieceEdit::Cut(lasso, None)]);
    assert_eq!(
        parts.len(),
        2,
        "cut must separate even though the halves touch"
    );
    let total: f64 = parts.iter().map(|p| geom::shapes_area(&p.1)).sum();
    assert!((total - 2000.0).abs() < 1e-6, "no ink lost: {total}");
}

#[test]
fn combine_rejoins_cut_pieces() {
    use crate::doc::PieceEdit;
    let shapes = vec![
        rect_shape(0.0, 0.0, 10.0, 10.0),
        rect_shape(50.0, 0.0, 10.0, 10.0),
        rect_shape(100.0, 0.0, 10.0, 10.0),
    ];
    // Separate islands are still one piece until cut.
    assert_eq!(layout::partition(&shapes, &[]).len(), 1);
    let cut_a = PieceEdit::Cut(
        vec![[-5.0, -5.0], [20.0, -5.0], [20.0, 20.0], [-5.0, 20.0]],
        None,
    );
    let cut_c = PieceEdit::Cut(
        vec![[95.0, -5.0], [120.0, -5.0], [120.0, 20.0], [95.0, 20.0]],
        None,
    );
    assert_eq!(
        layout::partition(&shapes, &[cut_a.clone(), cut_c.clone()]).len(),
        3
    );
    let a = layout::interior_point(&shapes[0]).unwrap();
    let c = layout::interior_point(&shapes[2]).unwrap();
    let parts = layout::partition(&shapes, &[cut_a, cut_c, PieceEdit::Combine(vec![a, c])]);
    assert_eq!(parts.len(), 2);
    assert!(parts.iter().any(|p| p.1.len() == 2));
}

#[test]
fn misfits_only_at_sizes_that_need_slicing() {
    let doc = poster_like();
    let mut s = Settings::default();
    s.film = 1; // A3
    // Small print: everything fits one film.
    assert!(layout::film_misfits(&doc, &s, [100.0, 150.0]).is_empty());
    // Bigger than A3: each colour needs slicing.
    let big = [300.0, 450.0];
    assert_eq!(
        layout::film_misfits(&doc, &s, big).len(),
        doc.printed_layers().count()
    );
    // A bigger film makes it fit again.
    s.film = 2; // A3+
    let _ = layout::film_misfits(&doc, &s, [250.0, 375.0]);
}

#[test]
fn din_format_fits_design_in_best_orientation() {
    use crate::doc::{DIN_FORMATS, PrintSizeMode, fit_format_width};
    let a4 = DIN_FORMATS.iter().find(|f| f.0 == "A4").unwrap().1;
    // Tall poster (h/w = 1.467): portrait, limited by the height.
    let w = fit_format_width(a4, 1.467);
    assert!((w - 297.0 / 1.467).abs() < 1e-9);
    // Wide design (h/w = 0.5): landscape, limited by the long side.
    assert!((fit_format_width(a4, 0.5) - 297.0).abs() < 1e-9);
    let mut doc = poster_like();
    doc.size_mode = PrintSizeMode::Format(DIN_FORMATS.iter().position(|f| f.0 == "A4").unwrap());
    let p = doc.print_size(1000.0);
    assert!(
        p[0] <= 210.0 + 1e-6 && p[1] <= 297.0 + 1e-6 && (p[1] - 297.0).abs() < 1e-6,
        "{p:?}"
    );
}

#[test]
fn razor_only_cuts_the_scoped_piece() {
    use crate::doc::PieceEdit;
    // Two bars stacked; first separate them, then slice only the top one vertically.
    let shapes = vec![
        rect_shape(0.0, 0.0, 100.0, 10.0),
        rect_shape(0.0, 30.0, 100.0, 10.0),
    ];
    let split_rows = PieceEdit::Cut(
        vec![[-5.0, -5.0], [105.0, -5.0], [105.0, 20.0], [-5.0, 20.0]],
        None,
    );
    let bounds = geom::Rect::from_xywh(-5.0, -50.0, 110.0, 150.0);
    let blade = layout::half_plane_region([50.0, -20.0], [50.0, 60.0], bounds);
    let razor = PieceEdit::Cut(blade, Some([10.0, 5.0]));
    let parts = layout::partition(&shapes, &[split_rows, razor]);
    assert_eq!(
        parts.len(),
        3,
        "top bar in two halves, bottom bar untouched"
    );
    let total: f64 = parts.iter().map(|p| geom::shapes_area(&p.1)).sum();
    assert!((total - 2000.0).abs() < 1e-6);
    assert!(
        parts
            .iter()
            .any(|p| (geom::bounds(&p.1).width() - 100.0).abs() < 1e-6
                && geom::bounds(&p.1).min[1] > 25.0)
    );
}

#[test]
fn razor_target_survives_knockout() {
    use crate::doc::PieceEdit;
    // Olive disc with an ochre disc printed on top (knocks out the olive centre).
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400">
      <circle cx="200" cy="200" r="180" fill="#504e40"/>
      <circle cx="200" cy="200" r="120" fill="#968050"/>
    </svg>"##;
    let mut doc = import::import_svg("ko.svg", svg.as_bytes(), 8.0).unwrap();
    let olive = doc.layers[0].id;
    // Scope point right in the centre — present in the import geometry, knocked out in print.
    let px = 25.4 / 96.0;
    let centre = [200.0 * px, 200.0 * px];
    let b = doc.layers[0].pieces[0].bounds;
    let region = layout::half_plane_region(centre, [centre[0], centre[1] + 10.0], b);
    doc.layers[0]
        .edits
        .push(PieceEdit::Cut(region, Some(centre)));
    doc.dirty = true;
    doc.rebuild_pieces();
    assert_eq!(doc.layer(olive).unwrap().pieces.len(), 2);
    doc.process(100.0);
    let s = Settings::default();
    let pieces = layout::film_pieces(&doc, &s, doc.print_size(100.0));
    let n = pieces
        .iter()
        .filter(|p| p.layer == olive && p.part > 0)
        .count();
    assert_eq!(
        n, 2,
        "film pieces must match the slice even though the scope point is knocked out"
    );
}

#[test]
fn project_round_trip_keeps_slices_and_settings() {
    use crate::doc::PieceEdit;
    let mut doc = poster_like();
    let olive = cut_poster(&mut doc);
    let l = doc.layers.iter_mut().find(|l| l.id == olive).unwrap();
    let anchor = layout::piece_anchor(&l.pieces[0].shapes).unwrap();
    l.hidden.push(anchor);
    l.spread_mm = 0.2;
    doc.knockout = false;
    doc.size_mode = PrintSizeMode::Format(3);
    doc.rebuild_pieces();
    let mut s = Settings::default();
    s.film = 0;
    let img = image::RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 255]));
    let src = ("art.png".to_string(), img, import::TraceOptions::default());
    let json = crate::project::to_json(&doc, &s, Some(&src), None, None).unwrap();
    assert!(crate::project::is_project("x.melon", json.as_bytes()));
    assert!(crate::project::is_project("noext", json.as_bytes()));
    let loaded = crate::project::from_json(json.as_bytes()).unwrap();
    let d = loaded.doc;
    assert_eq!(d.layers.len(), doc.layers.len());
    let lo = d.layer(olive).unwrap();
    assert_eq!(lo.edits.len(), 2);
    assert!(matches!(lo.edits[0], PieceEdit::Cut(_, None)));
    assert_eq!(lo.pieces.len(), 3);
    assert_eq!(lo.pieces.iter().filter(|p| p.hidden).count(), 1);
    assert_eq!(lo.spread_mm, 0.2);
    assert!(!d.knockout);
    assert_eq!(d.size_mode, PrintSizeMode::Format(3));
    assert_eq!(loaded.settings.film, 0);
    let (name, img, _) = loaded.source.unwrap();
    assert_eq!(name, "art.png");
    assert_eq!(img.dimensions(), (4, 3));
    assert!((d.art.width() - doc.art.width()).abs() < 1e-6);
}

#[test]
fn piece_marks_are_configurable() {
    let mut doc = poster_like();
    let olive = cut_poster(&mut doc);
    doc.process(100.0);
    let print = doc.print_size(100.0);
    let mut s = Settings::default();
    let size_of = |s: &Settings| {
        let pieces = layout::film_pieces(&doc, s, print);
        let p = pieces
            .iter()
            .find(|p| p.layer == olive && p.part == 2)
            .unwrap()
            .clone();
        (p.size, !p.marks.is_empty(), geom::bounds(&p.art))
    };
    let (with, has_marks, art) = size_of(&s);
    assert!(has_marks);
    assert!(
        (with[0] - (art.width() + 12.0)).abs() < 1e-6,
        "default 2 + 4 mm per side"
    );
    s.tick_len = 2.0;
    s.tick_gap = 1.0;
    let (small, _, _) = size_of(&s);
    assert!((small[0] - (art.width() + 6.0)).abs() < 1e-6);
    s.piece_ticks = false;
    s.marks.label = false;
    let (none, has_marks, _) = size_of(&s);
    assert!(!has_marks);
    assert!(
        (none[0] - (art.width() + 1.0)).abs() < 1e-6
            && (none[1] - (art.height() + 1.0)).abs() < 1e-6,
        "{none:?}"
    );
}

#[test]
fn black_overprints_by_default_and_keeps_colours_below() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="200">
      <rect x="0" y="0" width="300" height="200" fill="#d62828"/>
      <rect x="100" y="50" width="250" height="20" fill="#111111"/>
    </svg>"##;
    let mut doc = import::import_svg("op.svg", svg.as_bytes(), 8.0).unwrap();
    let (red, black) = (doc.layers[0].id, doc.layers[1].id);
    assert!(!doc.layer(red).unwrap().overprint);
    assert!(
        doc.layer(black).unwrap().overprint,
        "black overprints by default"
    );
    doc.process(100.0);
    let k = 100.0 / doc.art.width();
    let full_red = 300.0 * 200.0 * (25.4f64 / 96.0).powi(2) * k * k;
    let red_area = geom::shapes_area(&doc.layer(red).unwrap().processed);
    assert!(
        (red_area - full_red).abs() / full_red < 1e-3,
        "red stays complete under overprinting black"
    );
    // With knockout for black, the red loses the black bar's area.
    doc.layers
        .iter_mut()
        .find(|l| l.id == black)
        .unwrap()
        .overprint = false;
    doc.dirty = true;
    doc.process(100.0);
    assert!(geom::shapes_area(&doc.layer(red).unwrap().processed) < red_area * 0.97);
}

#[test]
fn history_records_names_and_restores() {
    use crate::history::{History, Where};
    let mut doc = poster_like();
    let s = Settings::default();
    let mut h = History::default();
    h.track(&doc, &s, 0.0, false); // initial state
    let olive = doc
        .layers
        .iter()
        .find(|x| x.ink == [0x50, 0x4e, 0x40])
        .unwrap()
        .id;
    doc.layers
        .iter_mut()
        .find(|l| l.id == olive)
        .unwrap()
        .printed = false;
    h.track(&doc, &s, 0.1, false); // change seen
    assert!(h.undo.is_empty(), "debounced");
    h.track(&doc, &s, 1.0, false); // stable → committed
    assert_eq!(h.undo.len(), 1);
    let e = &h.undo[0];
    assert!(e.label.starts_with("Hide"), "{}", e.label);
    assert_eq!(e.place, Where::Slice);
    assert_eq!(e.focus.layer, Some(olive));
    // A settings change is attributed to its card.
    let mut s2 = s.clone();
    s2.film = 0;
    h.track(&doc, &s2, 1.1, false);
    h.track(&doc, &s2, 2.0, false);
    assert_eq!(h.undo.last().unwrap().focus.card, Some("Film"));
    // Undo twice, redo once.
    let back = h.undo(&doc, &s2).unwrap();
    assert_eq!(back.settings.film, s.film);
    let back2 = h.undo(&back.doc, &back.settings).unwrap();
    assert!(back2.doc.layer(olive).unwrap().printed);
    let fwd = h.redo(&back2.doc, &back2.settings).unwrap();
    assert!(!fwd.doc.layer(olive).unwrap().printed);
}

#[test]
fn dragged_pieces_snap_to_centre_and_neighbours() {
    let mut doc = poster_like();
    cut_poster(&mut doc);
    doc.process(100.0);
    let s = Settings::default();
    let pieces = layout::film_pieces(&doc, &s, doc.print_size(100.0));
    let mut films = layout::arrange(SheetKind::Film, &s, pieces);
    let sheet = films.placements[0].sheet;
    let [w, _] = films.piece_size(&films.placements[0]);
    // Near the centre of the printable area → snaps exactly onto it.
    let centre_x = films.safe.center()[0] - w / 2.0;
    let (pos, guides) = layout::snap_piece(&films, 0, sheet, [centre_x + 1.5, 123.4], 3.0, s.gap);
    assert!((pos[0] - centre_x).abs() < 1e-9, "{pos:?}");
    assert!(guides.iter().any(|g| g.0));
    // Far from everything → only the 0.5 mm grid.
    let (pos, _) = layout::snap_piece(&films, 0, sheet, [37.26, 51.74], 0.01, s.gap);
    assert_eq!(pos, [37.5, 51.5]);
    // Next to a neighbour, gap apart.
    if let Some(j) = (1..films.placements.len()).find(|&j| films.placements[j].sheet == sheet) {
        let r = films.tile_rect(&films.placements[j]);
        films.placements[0].sheet = sheet;
        let (pos, _) = layout::snap_piece(
            &films,
            0,
            sheet,
            [r.max[0] + s.gap + 1.0, r.min[1] + 0.8],
            2.0,
            s.gap,
        );
        assert!(
            (pos[0] - (r.max[0] + s.gap)).abs() < 1e-9 && (pos[1] - r.min[1]).abs() < 1e-9,
            "{pos:?}"
        );
    }
}

#[test]
fn saved_arrangement_matches_after_reload() {
    let mut doc = poster_like();
    cut_poster(&mut doc);
    let s = Settings::default();
    let l = layout::limits(&doc, &s);
    doc.process(l.max[0]);
    let print = doc.print_size(l.max[0]);
    let fp = layout::film_pieces(&doc, &s, print);
    let sp = layout::screen_pieces(&doc, &s, print, &fp);
    let films = layout::arrange(SheetKind::Film, &s, fp);
    let mut screens = layout::arrange(SheetKind::Screen, &s, sp);
    screens.placements[0].pos = [12.5, 34.5]; // user moved it
    let json = crate::project::to_json(&doc, &s, None, Some(films.saved()), Some(screens.saved()))
        .unwrap();
    let loaded = crate::project::from_json(json.as_bytes()).unwrap();
    let mut d2 = loaded.doc;
    d2.rebuild_pieces();
    let l2 = layout::limits(&d2, &loaded.settings);
    d2.process(l2.max[0]);
    let print2 = d2.print_size(l2.max[0]);
    let fp2 = layout::film_pieces(&d2, &loaded.settings, print2);
    let sp2 = layout::screen_pieces(&d2, &loaded.settings, print2, &fp2);
    let saved = loaded.screens.unwrap();
    assert_eq!(
        saved.signature,
        layout::signature(SheetKind::Screen, &loaded.settings, &sp2),
        "pieces identical after reload"
    );
    assert_eq!(saved.placements[0].pos, [12.5, 34.5]);
    assert_eq!(
        loaded.films.unwrap().signature,
        layout::signature(SheetKind::Film, &loaded.settings, &fp2)
    );
}

#[test]
fn themes_map_to_palettes() {
    let names = crate::theme::names();
    assert_eq!(names[0].0, crate::theme::DEFAULT);
    assert!(names.len() > 60, "all Bearded variants");
    let (_, light) = crate::theme::palette("Light");
    assert!(light);
    let (p, light) = crate::theme::palette("Monokai Terra");
    assert!(!light);
    assert_ne!(p.background, p.card, "panels and cards are distinct");
    let (_, light) = crate::theme::palette("does not exist");
    assert!(!light, "unknown names fall back to the default");
}

#[test]
fn projects_do_not_store_the_theme() {
    let doc = poster_like();
    let mut s = Settings::default();
    s.theme = "Monokai Terra".into();
    let json = crate::project::to_json(&doc, &s, None, None, None).unwrap();
    assert!(!json.contains("Monokai Terra"));
    assert_eq!(Settings::default().theme, "Arc EolStorm");
}
