//! SVG output in real-world millimetres: film positives (solid black), screen placement
//! guides and per-layer separations.

use crate::doc::{Document, LABEL_H, Settings, rgb_hex};
use crate::geom::{Pt, Shapes};
use crate::layout::{self, Layout, SheetKind};
use std::fmt::Write;

fn path_data(out: &mut String, shapes: &Shapes, f: &impl Fn(Pt) -> Pt) {
    for s in shapes {
        for c in s {
            for (i, p) in c.iter().enumerate() {
                let q = f(*p);
                let _ = write!(
                    out,
                    "{}{:.3} {:.3}",
                    if i == 0 { "M" } else { "L" },
                    q[0],
                    q[1]
                );
            }
            out.push('Z');
        }
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn header(w: f64, h: f64) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}mm\" height=\"{h:.3}mm\" viewBox=\"0 0 {w:.3} {h:.3}\">\n"
    )
}

/// One SVG per sheet of a layout.
pub fn sheet_svg(layout: &Layout, sheet: usize, doc: &Document, s: &Settings) -> String {
    let [w, h] = layout.sheet;
    let mut svg = header(w, h);
    let film = layout.kind == SheetKind::Film;
    let mirror = film && s.mirror_films;
    if mirror {
        let _ = writeln!(svg, "<g transform=\"translate({w:.3} 0) scale(-1 1)\">");
    }
    if !film {
        // Placement guide: frame, inside edge and print area.
        let sc = s.screen();
        let p = sc.profile;
        let _ = writeln!(
            svg,
            "<g fill=\"none\" stroke=\"#888\" stroke-width=\"0.3\"><rect x=\"0\" y=\"0\" width=\"{w:.3}\" height=\"{h:.3}\"/><rect x=\"{p:.3}\" y=\"{p:.3}\" width=\"{:.3}\" height=\"{:.3}\"/><rect x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{:.3}\" stroke-dasharray=\"3 2\"/></g>",
            w - 2.0 * p,
            h - 2.0 * p,
            layout.safe.min[0],
            layout.safe.min[1],
            layout.safe.width(),
            layout.safe.height()
        );
    }
    for p in layout.placements.iter().filter(|p| p.sheet == sheet) {
        let piece = &layout.pieces[p.piece];
        let Some(l) = doc.layer(piece.layer) else {
            continue;
        };
        let fill = if film {
            "#000000".to_string()
        } else {
            rgb_hex(l.ink)
        };
        let f = |q: Pt| layout::tile_to_sheet(layout, p, q);
        let _ = writeln!(svg, "<g id=\"{}\">", esc(&piece.label));
        let mut d = String::new();
        path_data(&mut d, &piece.art, &f);
        if !d.is_empty() {
            let _ = writeln!(svg, "<path fill=\"{fill}\" d=\"{d}\"/>");
        }
        let mut md = String::new();
        path_data(&mut md, &piece.marks, &f);
        if !md.is_empty() {
            let _ = writeln!(svg, "<path fill=\"#000000\" d=\"{md}\"/>");
        }
        if s.marks.label && !piece.label.is_empty() {
            let lp = f(piece.label_pos);
            let rot = if p.rotated {
                format!(" transform=\"rotate(90 {:.3} {:.3})\"", lp[0], lp[1])
            } else {
                String::new()
            };
            let _ = writeln!(
                svg,
                "<text x=\"{:.3}\" y=\"{:.3}\" font-family=\"Helvetica, Arial, sans-serif\" font-size=\"{LABEL_H}\" fill=\"#000000\"{rot}>{}</text>",
                lp[0],
                lp[1],
                esc(&piece.label)
            );
        }
        svg.push_str("</g>\n");
    }
    if mirror {
        svg.push_str("</g>\n");
    }
    svg.push_str("</svg>\n");
    svg
}

/// Colour composite of all printed layers at print size (proof).
pub fn composite_svg(doc: &Document, print: [f64; 2]) -> String {
    let mut svg = header(print[0], print[1]);
    for l in doc.printed_layers() {
        let mut d = String::new();
        path_data(&mut d, &l.processed, &|p| p);
        let _ = writeln!(
            svg,
            "<path id=\"{}\" fill=\"{}\" d=\"{d}\"/>",
            esc(&l.name),
            rgb_hex(l.ink)
        );
    }
    svg.push_str("</svg>\n");
    svg
}

pub fn file_slug(s: &str) -> String {
    let slug: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "design".into()
    } else {
        slug
    }
}

/// Every output file for the current document: films, screen guides and a colour proof.
pub fn all_files(
    doc: &Document,
    s: &Settings,
    films: &Layout,
    screens: &Layout,
    print: [f64; 2],
) -> Vec<(String, String)> {
    let _ = print;
    let base = file_slug(&doc.name);
    let mut files = Vec::new();
    for i in 0..films.sheets {
        files.push((
            format!("{base}-film-{}.svg", i + 1),
            sheet_svg(films, i, doc, s),
        ));
    }
    for i in 0..screens.sheets {
        files.push((
            format!("{base}-screen-{}-guide.svg", i + 1),
            sheet_svg(screens, i, doc, s),
        ));
    }
    files.push((format!("{base}-proof.svg"), composite_svg(doc, print)));
    files
}
