//! Importers: SVG (vector, separated by fill colour) and raster (quantized to N inks, then traced).

use crate::doc::{Document, Layer, Rgb, luminance};
use crate::geom::{self, Contour, FLATTEN_TOL_MM, Flattener, Rect, Shapes};
use i_overlay::core::fill_rule::FillRule;
use usvg::tiny_skia_path::{PathSegment, Transform};

pub enum Source {
    Svg(Vec<u8>),
    Raster(image::RgbaImage),
}

pub fn detect(name: &str, bytes: Vec<u8>) -> Result<Source, String> {
    let lower = name.to_lowercase();
    let looks_svg = lower.ends_with(".svg")
        || bytes
            .iter()
            .take(512)
            .collect::<Vec<_>>()
            .windows(4)
            .any(|w| w == [&b'<', &b's', &b'v', &b'g']);
    if looks_svg {
        return Ok(Source::Svg(bytes));
    }
    let img = image::load_from_memory(&bytes).map_err(|e| format!("Unsupported file: {e}"))?;
    Ok(Source::Raster(img.to_rgba8()))
}

pub fn stem(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(base)
        .to_string()
}

fn color_dist(a: Rgb, b: Rgb) -> f32 {
    let d = |i: usize| a[i] as f32 - b[i] as f32;
    (d(0) * d(0) + d(1) * d(1) + d(2) * d(2)).sqrt()
}

fn name_for(i: usize, c: Rgb) -> String {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let sat = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };
    let tone = if sat < 0.18 || d < 0.08 {
        match l {
            l if l > 0.92 => "White",
            l if l < 0.12 => "Black",
            l if l > 0.75 && r > b + 0.04 => "Cream",
            l if l < 0.45 && r > b + 0.04 && g > b + 0.04 => "Olive",
            _ => "Grey",
        }
        .to_string()
    } else {
        let h = if max == r {
            60.0 * (((g - b) / d).rem_euclid(6.0))
        } else if max == g {
            60.0 * ((b - r) / d + 2.0)
        } else {
            60.0 * ((r - g) / d + 4.0)
        };
        let hue = match h {
            h if !(15.0..345.0).contains(&h) => "Red",
            h if h < 40.0 => "Orange",
            h if h < 65.0 => "Yellow",
            h if h < 160.0 => "Green",
            h if h < 195.0 => "Teal",
            h if h < 255.0 => "Blue",
            h if h < 290.0 => "Violet",
            _ => "Magenta",
        };
        if l > 0.8 && (20.0..65.0).contains(&h) && d < 0.35 {
            return format!("Cream {}", i + 1);
        }
        if (35.0..65.0).contains(&h) && (0.2..0.62).contains(&l) && sat < 0.5 {
            return format!("Ochre {}", i + 1);
        }
        if (40.0..100.0).contains(&h) && l < 0.35 {
            return format!("Olive {}", i + 1);
        }
        let shade = if l > 0.78 {
            if sat < 0.6 { "Pale " } else { "Light " }
        } else if l < 0.28 {
            "Dark "
        } else {
            ""
        };
        format!("{shade}{hue}")
    };
    format!("{tone} {}", i + 1)
}

#[cfg(test)]
#[test]
fn colour_names() {
    assert_eq!(name_for(0, [242, 227, 198]), "Cream 1");
    assert_eq!(name_for(0, [230, 57, 70]), "Red 1");
    assert_eq!(name_for(0, [47, 125, 74]), "Green 1");
    assert_eq!(name_for(0, [29, 29, 29]), "Black 1");
    assert_eq!(name_for(0, [0, 48, 73]), "Dark Blue 1");
    assert_eq!(name_for(0, [147, 127, 81]), "Ochre 1");
    assert_eq!(name_for(0, [75, 73, 59]), "Olive 1");
}

// ---------------------------------------------------------------------------
// SVG
// ---------------------------------------------------------------------------

const PX_TO_MM: f64 = 25.4 / 96.0;

struct Piece {
    color: Rgb,
    contours: Vec<Contour>,
    rule: FillRule,
}

fn flatten(path: &usvg::tiny_skia_path::Path, ts: Transform) -> Vec<Contour> {
    let tp = |p: usvg::tiny_skia_path::Point| {
        let x = p.x as f64;
        let y = p.y as f64;
        [
            (ts.sx as f64 * x + ts.kx as f64 * y + ts.tx as f64) * PX_TO_MM,
            (ts.ky as f64 * x + ts.sy as f64 * y + ts.ty as f64) * PX_TO_MM,
        ]
    };
    let mut f = Flattener::new(FLATTEN_TOL_MM);
    for seg in path.segments() {
        match seg {
            PathSegment::MoveTo(p) => f.move_to(tp(p)),
            PathSegment::LineTo(p) => f.line_to(tp(p)),
            PathSegment::QuadTo(c, p) => f.quad_to(tp(c), tp(p)),
            PathSegment::CubicTo(c1, c2, p) => f.cubic_to(tp(c1), tp(c2), tp(p)),
            PathSegment::Close => f.close(),
        }
    }
    f.finish()
}

fn paint_color(p: &usvg::Paint) -> Option<Rgb> {
    let c = match p {
        usvg::Paint::Color(c) => *c,
        usvg::Paint::LinearGradient(g) => g.stops().first()?.color(),
        usvg::Paint::RadialGradient(g) => g.stops().first()?.color(),
        usvg::Paint::Pattern(_) => return None,
    };
    Some([c.red, c.green, c.blue])
}

fn walk(group: &usvg::Group, out: &mut Vec<Piece>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => walk(g, out),
            usvg::Node::Path(p) => {
                if !p.is_visible() {
                    continue;
                }
                let ts = p.abs_transform();
                if let Some(fill) = p.fill()
                    && fill.opacity().get() > 0.01
                    && let Some(color) = paint_color(fill.paint())
                {
                    let rule = match fill.rule() {
                        usvg::FillRule::EvenOdd => FillRule::EvenOdd,
                        usvg::FillRule::NonZero => FillRule::NonZero,
                    };
                    out.push(Piece {
                        color,
                        contours: flatten(p.data(), ts),
                        rule,
                    });
                }
                if let Some(stroke) = p.stroke()
                    && stroke.opacity().get() > 0.01
                    && let Some(color) = paint_color(stroke.paint())
                    && let Some(outline) = p.data().stroke(&stroke.to_tiny_skia(), 4.0)
                {
                    out.push(Piece {
                        color,
                        contours: flatten(&outline, ts),
                        rule: FillRule::NonZero,
                    });
                }
            }
            _ => {} // images and live text are not separated; convert text to outlines first
        }
    }
}

/// Imports an SVG. Fills with colours closer than `tolerance` (RGB distance) share a layer.
pub fn import_svg(name: &str, data: &[u8], tolerance: f32) -> Result<Document, String> {
    let tree = usvg::Tree::from_data(data, &usvg::Options::default())
        .map_err(|e| format!("Invalid SVG: {e}"))?;
    let mut pieces = Vec::new();
    walk(tree.root(), &mut pieces);
    if pieces.is_empty() {
        return Err(
            "The SVG contains no filled shapes (text must be converted to outlines).".into(),
        );
    }

    // Group by colour in order of first appearance (SVG paints bottom → top = print order).
    let mut groups: Vec<(Rgb, Shapes)> = Vec::new();
    for piece in pieces {
        let shapes = geom::normalize(&piece.contours, piece.rule);
        if shapes.is_empty() {
            continue;
        }
        match groups
            .iter_mut()
            .find(|(c, _)| color_dist(*c, piece.color) <= tolerance)
        {
            Some((_, g)) => *g = geom::union(g, &shapes),
            None => groups.push((piece.color, shapes)),
        }
    }

    let size = tree.size();
    let mut art = Rect::from_xywh(
        0.0,
        0.0,
        size.width() as f64 * PX_TO_MM,
        size.height() as f64 * PX_TO_MM,
    );
    let ink_bounds = groups
        .iter()
        .fold(Rect::EMPTY, |r, (_, g)| r.union(&geom::bounds(g)));
    if !ink_bounds.is_empty() {
        art = ink_bounds;
    }
    let layers = groups
        .into_iter()
        .enumerate()
        .map(|(i, (color, raw))| Layer {
            id: i as u64 + 1,
            name: name_for(i, color),
            ink: color,
            visible: true,
            printed: true,
            spread_mm: 0.0,
            overprint: crate::doc::default_overprint(color),
            raw,
            processed: Vec::new(),
            edits: Vec::new(),
            hidden: Vec::new(),
            pieces: Vec::new(),
            visible_raw: Vec::new(),
            resolved: Vec::new(),
        })
        .collect();
    Ok(Document::new(stem(name), art, layers))
}

// ---------------------------------------------------------------------------
// Raster
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TraceOptions {
    /// Number of printed inks. With `drop_background` one extra colour is found for the substrate.
    pub colors: usize,
    pub dpi: f64,
    /// Islands smaller than this many pixels (edge length) are dropped.
    pub speckle: usize,
    /// Curves (true) or straight polygon edges (false).
    pub smooth: bool,
    /// Degrees; sharper turns become corners.
    pub corner_threshold: f64,
    /// Disable the colour most common along the image border (usually the garment).
    pub drop_background: bool,
    /// Edge smoothing radius in source pixels: each colour's coverage is blurred and every pixel
    /// takes the strongest colour. Removes notches and scan noise along boundaries.
    pub edge_smooth: f32,
    /// Ink regions touching the image edge become background (scan borders, page edges).
    pub ignore_edges: bool,
    /// Gaussian pre-blur in source pixels; suppresses grain before colours are separated.
    pub blur: f32,
    /// Ink colours picked by the user; they stay fixed while the rest are found automatically.
    pub pinned: Vec<Rgb>,
}

impl Default for TraceOptions {
    fn default() -> Self {
        // Conservative defaults: keep detail; slightly jagged edges are preferable to lost detail.
        Self {
            colors: 2,
            dpi: 300.0,
            speckle: 2,
            smooth: true,
            corner_threshold: 60.0,
            drop_background: true,
            edge_smooth: 0.3,
            ignore_edges: true,
            blur: 0.25,
            pinned: Vec::new(),
        }
    }
}

/// Long side of the working image. Small images are upsampled so edges follow the
/// anti-aliased sub-pixel boundary instead of the pixel grid; huge ones are reduced.
pub const WORK_SIDE: u32 = 3000;
pub const MAX_UPSCALE: f64 = 4.0;

/// Resamples to the working resolution and applies the pre-blur.
/// Returns the image and the scale factor relative to the original.
pub fn prepare(img: &image::RgbaImage, blur_px: f32) -> (image::RgbaImage, f64) {
    use image::imageops::{self, FilterType};
    let (w, h) = img.dimensions();
    let side = w.max(h).max(1);
    let k = (WORK_SIDE as f64 / side as f64).min(MAX_UPSCALE);
    let mut out = if (k - 1.0).abs() < 0.05 {
        img.clone()
    } else {
        let nw = ((w as f64 * k).round() as u32).max(1);
        let nh = ((h as f64 * k).round() as u32).max(1);
        let filter = if k > 1.0 {
            FilterType::CatmullRom
        } else {
            FilterType::Triangle
        };
        imageops::resize(img, nw, nh, filter)
    };
    let sigma = blur_px * k as f32;
    if sigma > 0.3 {
        out = imageops::fast_blur(&out, sigma);
    }
    (out, k)
}

// CIE Lab (D65) — perceptual distances for palette fitting and assignment.
fn srgb_to_linear_lut() -> [f32; 256] {
    let mut t = [0f32; 256];
    for (i, v) in t.iter_mut().enumerate() {
        let c = i as f32 / 255.0;
        *v = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    t
}

fn lab(lut: &[f32; 256], c: [u8; 3]) -> [f32; 3] {
    let (r, g, b) = (lut[c[0] as usize], lut[c[1] as usize], lut[c[2] as usize]);
    let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
    let f = |t: f32| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// k-means palette in Lab with farthest-point initialisation (deterministic).
/// `pinned` colours stay fixed (picked inks); the remaining clusters are found automatically.
/// Returned colours are the pinned colours and the sRGB means of the free clusters.
pub fn quantize(img: &image::RgbaImage, k: usize, pinned: &[Rgb]) -> Vec<Rgb> {
    let lut = srgb_to_linear_lut();
    let opaque: Vec<[u8; 3]> = img
        .pixels()
        .filter(|p| p[3] >= 128)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    if opaque.is_empty() {
        return Vec::new();
    }
    let step = (opaque.len() / 80_000).max(1);
    let sample: Vec<([f32; 3], [u8; 3])> = opaque
        .iter()
        .step_by(step)
        .map(|c| (lab(&lut, *c), *c))
        .collect();
    let d2 = |a: &[f32; 3], b: &[f32; 3]| {
        (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
    };

    // Seed with the most frequent coarse Lab bucket (usually paper/garment), then farthest points.
    let mut hist = std::collections::HashMap::<[i32; 3], (usize, [f32; 3])>::new();
    for (l, _) in &sample {
        let key = [
            (l[0] / 6.0) as i32,
            (l[1] / 6.0) as i32,
            (l[2] / 6.0) as i32,
        ];
        let e = hist.entry(key).or_insert((0, *l));
        e.0 += 1;
    }
    let fixed = pinned.len().min(k);
    let mut centers: Vec<[f32; 3]> = pinned[..fixed].iter().map(|c| lab(&lut, *c)).collect();
    let dominant = hist.values().max_by_key(|(n, _)| *n).unwrap().1;
    if centers.len() < k && centers.iter().all(|c| d2(c, &dominant) > 100.0) {
        centers.push(dominant);
    }
    while centers.len() < k {
        let far = sample
            .iter()
            .map(|(p, _)| (p, centers.iter().map(|c| d2(p, c)).fold(f32::MAX, f32::min)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        if far.1 < 4.0 {
            break; // fewer distinct colours than requested
        }
        centers.push(*far.0);
    }
    let nearest = |p: &[f32; 3], centers: &[[f32; 3]]| {
        centers
            .iter()
            .enumerate()
            .map(|(i, c)| (i, d2(p, c)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
            .0
    };
    let mut rgb_mean = vec![[0f64; 4]; centers.len()];
    for _ in 0..15 {
        let mut sum = vec![[0f64; 4]; centers.len()];
        rgb_mean = vec![[0f64; 4]; centers.len()];
        for (p, c) in &sample {
            let i = nearest(p, &centers);
            for j in 0..3 {
                sum[i][j] += p[j] as f64;
                rgb_mean[i][j] += c[j] as f64;
            }
            sum[i][3] += 1.0;
            rgb_mean[i][3] += 1.0;
        }
        for (c, s) in centers.iter_mut().zip(&sum).skip(fixed) {
            if s[3] > 0.0 {
                *c = [
                    (s[0] / s[3]) as f32,
                    (s[1] / s[3]) as f32,
                    (s[2] / s[3]) as f32,
                ];
            }
        }
    }
    let mut out: Vec<Rgb> = pinned[..fixed].to_vec();
    for m in rgb_mean.iter().skip(fixed).filter(|m| m[3] > 0.0) {
        let c = [
            (m[0] / m[3]).round() as u8,
            (m[1] / m[3]).round() as u8,
            (m[2] / m[3]).round() as u8,
        ];
        if out.iter().all(|o| color_dist(*o, c) > 12.0) {
            out.push(c);
        }
    }
    out
}

/// Average colour of a (2r+1)² neighbourhood — a steadier eyedropper than one pixel.
pub fn sample_color(img: &image::RgbaImage, x: u32, y: u32, r: u32) -> Rgb {
    let (w, h) = img.dimensions();
    let mut sum = [0u32; 4];
    for yy in y.saturating_sub(r)..(y + r + 1).min(h) {
        for xx in x.saturating_sub(r)..(x + r + 1).min(w) {
            let p = img.get_pixel(xx, yy);
            for i in 0..3 {
                sum[i] += p[i] as u32;
            }
            sum[3] += 1;
        }
    }
    let n = sum[3].max(1);
    [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8]
}

/// Per-pixel palette index by nearest Lab colour, with the chroma channels blurred by
/// `chroma_sigma` px first. JPEG stores colour at reduced resolution in blocks; letting edges
/// follow the full-resolution lightness avoids block-shaped sawtooth boundaries.
pub fn assign_lab(img: &image::RgbaImage, palette: &[Rgb], chroma_sigma: f32) -> Vec<u8> {
    let lut = srgb_to_linear_lut();
    let (w, h) = img.dimensions();
    let n = (w * h) as usize;
    let mut l_ch = vec![0f32; n];
    let mut a_ch = image::ImageBuffer::<image::Luma<f32>, Vec<f32>>::new(w, h);
    let mut b_ch = image::ImageBuffer::<image::Luma<f32>, Vec<f32>>::new(w, h);
    let mut cache = std::collections::HashMap::<[u8; 3], [f32; 3]>::new();
    for (i, p) in img.pixels().enumerate() {
        let c = [p[0], p[1], p[2]];
        let v = *cache.entry(c).or_insert_with(|| lab(&lut, c));
        l_ch[i] = v[0];
        let (x, y) = (i as u32 % w, i as u32 / w);
        a_ch.put_pixel(x, y, image::Luma([v[1]]));
        b_ch.put_pixel(x, y, image::Luma([v[2]]));
    }
    if chroma_sigma > 0.3 {
        a_ch = image::imageops::blur(&a_ch, chroma_sigma);
        b_ch = image::imageops::blur(&b_ch, chroma_sigma);
    }
    let pal: Vec<[f32; 3]> = palette.iter().map(|c| lab(&lut, *c)).collect();
    let (a_raw, b_raw) = (a_ch.as_raw(), b_ch.as_raw());
    img.pixels()
        .enumerate()
        .map(|(i, p)| {
            if p[3] < 128 {
                return 255;
            }
            let v = [l_ch[i], a_raw[i], b_raw[i]];
            pal.iter()
                .enumerate()
                .map(|(j, q)| {
                    (
                        j,
                        (v[0] - q[0]).powi(2) + (v[1] - q[1]).powi(2) + (v[2] - q[2]).powi(2),
                    )
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(j, _)| j as u8)
                .unwrap_or(255)
        })
        .collect()
}

/// Per-pixel palette index by nearest Lab colour (255 = transparent).
#[allow(dead_code)]
pub fn assign(img: &image::RgbaImage, palette: &[Rgb]) -> Vec<u8> {
    let lut = srgb_to_linear_lut();
    let pal: Vec<[f32; 3]> = palette.iter().map(|c| lab(&lut, *c)).collect();
    let mut cache = std::collections::HashMap::<[u8; 3], u8>::new();
    img.pixels()
        .map(|p| {
            if p[3] < 128 {
                return 255;
            }
            let c = [p[0], p[1], p[2]];
            *cache.entry(c).or_insert_with(|| {
                let l = lab(&lut, c);
                pal.iter()
                    .enumerate()
                    .map(|(i, q)| {
                        (
                            i,
                            (l[0] - q[0]).powi(2) + (l[1] - q[1]).powi(2) + (l[2] - q[2]).powi(2),
                        )
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i as u8)
                    .unwrap_or(255)
            })
        })
        .collect()
}

pub fn trace_raster(
    name: &str,
    original: &image::RgbaImage,
    opts: &TraceOptions,
) -> Result<Document, String> {
    use visioncortex::{BinaryImage, CompoundPathElement, PathSimplifyMode};

    let (img, k) = prepare(original, opts.blur);
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mm_per_px = 25.4 / (opts.dpi * k);
    let palette = quantize(
        &img,
        opts.colors.max(1) + usize::from(opts.drop_background),
        &opts.pinned,
    );
    if palette.is_empty() {
        return Err("The image is fully transparent.".into());
    }
    let mut labels = assign_lab(&img, &palette, 1.0 * k as f32);
    smooth_labels(
        &mut labels,
        w,
        h,
        palette.len(),
        opts.edge_smooth * k as f32,
    );
    // Small islands are absorbed by the surrounding colour instead of leaving holes.
    let speck = (opts.speckle as f64 * k).round() as usize;
    despeckle(&mut labels, w, h, (speck * speck).max(1));
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(path) = std::env::var("MELONSLICER_DEBUG_LABELS") {
        // Dev aid: dump the work image and the label map.
        let _ = img.save(format!("{path}-work.png"));
        let lab_img = image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
            let l = labels[y as usize * w + x as usize];
            image::Rgb(palette.get(l as usize).copied().unwrap_or([255, 0, 255]))
        });
        let _ = lab_img.save(format!("{path}-labels.png"));
    }
    let background = if opts.drop_background {
        border_color(&labels, w, h)
    } else {
        None
    };
    if let (true, Some(bg)) = (opts.ignore_edges, background) {
        clear_edge_regions(&mut labels, w, h, bg as u8);
    }

    // Smooth mode: exact pixel boundaries, smoothed and simplified by us (no staircase jogs).
    let mode = if opts.smooth {
        PathSimplifyMode::None
    } else {
        PathSimplifyMode::Polygon
    };
    // Contour smoothing tracks the edge-smoothing setting (source px → working px).
    let sigma = 1.0 + 1.5 * opts.edge_smooth as f64 * k;
    let mut layers = Vec::new();
    for (ci, color) in palette.iter().enumerate() {
        let mut mask = BinaryImage::new_w_h(w, h);
        let mut any = false;
        for (i, l) in labels.iter().enumerate() {
            if *l as usize == ci {
                mask.set_pixel(i % w, i / w, true);
                any = true;
            }
        }
        if !any {
            continue;
        }
        let mut contours: Vec<Contour> = Vec::new();
        let clusters = mask.to_clusters(false);
        for cluster in clusters.iter() {
            let path = cluster.to_compound_path(
                mode,
                opts.corner_threshold.to_radians(),
                4.0 * k.max(1.0),
                10,
                45f64.to_radians(),
            );
            for el in path.iter() {
                let mut f = Flattener::new(FLATTEN_TOL_MM / mm_per_px);
                match el {
                    CompoundPathElement::PathI32(p) => {
                        for (j, q) in p.path.iter().enumerate() {
                            let q = [q.x as f64, q.y as f64];
                            if j == 0 { f.move_to(q) } else { f.line_to(q) }
                        }
                    }
                    CompoundPathElement::PathF64(p) => {
                        for (j, q) in p.path.iter().enumerate() {
                            let q = [q.x, q.y];
                            if j == 0 { f.move_to(q) } else { f.line_to(q) }
                        }
                    }
                    CompoundPathElement::Spline(s) => {
                        if let Some(first) = s.points.first() {
                            f.move_to([first.x, first.y]);
                            for c in s.points[1..].chunks_exact(3) {
                                f.cubic_to([c[0].x, c[0].y], [c[1].x, c[1].y], [c[2].x, c[2].y]);
                            }
                        }
                    }
                }
                for c in f.finish() {
                    let c = if opts.smooth {
                        smooth_contour(&c, sigma, 0.15)
                    } else {
                        c
                    };
                    if c.len() >= 3 {
                        contours.push(
                            c.into_iter()
                                .map(|p| [p[0] * mm_per_px, p[1] * mm_per_px])
                                .collect(),
                        );
                    }
                }
            }
        }
        // Outer boundaries and holes come as separate contours; even-odd rebuilds the shapes.
        let raw = geom::normalize(&contours, FillRule::EvenOdd);
        if raw.is_empty() {
            continue;
        }
        layers.push((ci, *color, raw));
    }

    // Light inks first, dark last — the usual print order.
    layers.sort_by(|a, b| luminance(b.1).total_cmp(&luminance(a.1)));
    let layers: Vec<Layer> = layers
        .into_iter()
        .enumerate()
        .map(|(i, (ci, color, raw))| {
            let bg = background == Some(ci);
            Layer {
                id: i as u64 + 1,
                name: if bg {
                    "Background (substrate)".into()
                } else {
                    name_for(i, color)
                },
                ink: color,
                visible: true,
                printed: !bg,
                spread_mm: 0.0,
                overprint: crate::doc::default_overprint(color),
                raw,
                processed: Vec::new(),
                edits: Vec::new(),
                hidden: Vec::new(),
                pieces: Vec::new(),
                visible_raw: Vec::new(),
                resolved: Vec::new(),
            }
        })
        .collect();

    let art = Rect::from_xywh(0.0, 0.0, w as f64 * mm_per_px, h as f64 * mm_per_px);
    let mut doc = Document::new(stem(name), art, layers);
    if let Some(l) = doc.layers.iter().find(|l| !l.printed) {
        doc.substrate = l.ink;
    }
    doc.fit_art_to_ink();
    Ok(doc)
}

/// Resamples a closed pixel-boundary contour at 1 px spacing, applies a circular Gaussian
/// (σ in px) and simplifies the result with Ramer–Douglas–Peucker (`tol` in px).
pub fn smooth_contour(c: &[[f64; 2]], sigma: f64, tol: f64) -> Vec<[f64; 2]> {
    let n = c.len();
    if n < 3 {
        return c.to_vec();
    }
    // Uniform resampling.
    let mut pts: Vec<[f64; 2]> = Vec::with_capacity(n * 2);
    for i in 0..n {
        let a = c[i];
        let b = c[(i + 1) % n];
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let steps = len.ceil().max(1.0) as usize;
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            pts.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    let m = pts.len();
    // Tiny loops: keep their shape, the kernel would collapse them.
    let r = ((3.0 * sigma).ceil() as usize).min(m.saturating_sub(1) / 4);
    let smoothed: Vec<[f64; 2]> = if r == 0 {
        pts
    } else {
        let kernel: Vec<f64> = (0..=r)
            .map(|i| (-((i * i) as f64) / (2.0 * sigma * sigma)).exp())
            .collect();
        let norm: f64 = kernel[0] + 2.0 * kernel[1..].iter().sum::<f64>();
        (0..m)
            .map(|i| {
                let mut acc = [pts[i][0] * kernel[0], pts[i][1] * kernel[0]];
                for (d, w) in kernel.iter().enumerate().skip(1) {
                    let a = pts[(i + d) % m];
                    let b = pts[(i + m - d) % m];
                    acc[0] += (a[0] + b[0]) * w;
                    acc[1] += (a[1] + b[1]) * w;
                }
                [acc[0] / norm, acc[1] / norm]
            })
            .collect()
    };
    rdp_closed(&smoothed, tol)
}

fn rdp_closed(pts: &[[f64; 2]], tol: f64) -> Vec<[f64; 2]> {
    let n = pts.len();
    if n < 4 {
        return pts.to_vec();
    }
    // Split the loop at the point farthest from the start, simplify both halves.
    let far = (1..n)
        .max_by(|&a, &b| {
            let d = |i: usize| (pts[i][0] - pts[0][0]).powi(2) + (pts[i][1] - pts[0][1]).powi(2);
            d(a).total_cmp(&d(b))
        })
        .unwrap();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[far] = true;
    let mut stack = vec![(0usize, far), (far, n)];
    while let Some((a, b)) = stack.pop() {
        let pa = pts[a];
        let pb = pts[b % n];
        let (dx, dy) = (pb[0] - pa[0], pb[1] - pa[1]);
        let len = (dx * dx + dy * dy).sqrt().max(1e-12);
        let mut best = (0.0, 0);
        for (i, p) in pts.iter().enumerate().take(b).skip(a + 1) {
            let d = ((p[0] - pa[0]) * dy - (p[1] - pa[1]) * dx).abs() / len;
            if d > best.0 {
                best = (d, i);
            }
        }
        if best.0 > tol {
            keep[best.1] = true;
            stack.push((a, best.1));
            stack.push((best.1, b));
        }
    }
    pts.iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(p, _)| *p)
        .collect()
}

/// Soft label smoothing: blur each colour's coverage mask and give every pixel the colour with
/// the highest blurred coverage. Unlike per-colour smoothing this never opens gaps between colours.
pub fn smooth_labels(labels: &mut [u8], w: usize, h: usize, n: usize, sigma: f32) {
    if sigma < 0.3 || n < 2 {
        return;
    }
    let mut best = vec![0u8; labels.len()];
    let mut out = labels.to_vec();
    for c in 0..n as u8 {
        let mask = image::GrayImage::from_fn(w as u32, h as u32, |x, y| {
            image::Luma([if labels[y as usize * w + x as usize] == c {
                255
            } else {
                0
            }])
        });
        let blurred = image::imageops::fast_blur(&mask, sigma);
        for (i, v) in blurred.as_raw().iter().enumerate() {
            if *v > best[i] {
                best[i] = *v;
                out[i] = c;
            }
        }
    }
    // Keep transparency as it was.
    for (o, l) in out.iter_mut().zip(labels.iter()) {
        if *l == 255 {
            *o = 255;
        }
    }
    labels.copy_from_slice(&out);
}

/// Turns every non-background region that touches the image border into background.
pub fn clear_edge_regions(labels: &mut [u8], w: usize, h: usize, bg: u8) {
    let mut stack: Vec<usize> = Vec::new();
    for x in 0..w {
        stack.push(x);
        stack.push((h - 1) * w + x);
    }
    for y in 0..h {
        stack.push(y * w);
        stack.push(y * w + w - 1);
    }
    while let Some(i) = stack.pop() {
        let l = labels[i];
        if l == bg || l == 255 {
            continue;
        }
        // Flood this region (same label) to background.
        let mut region = vec![i];
        labels[i] = bg;
        while let Some(j) = region.pop() {
            let (x, y) = (j % w, j / w);
            let mut push = |k: usize| {
                if labels[k] == l {
                    labels[k] = bg;
                    region.push(k);
                }
            };
            if x > 0 {
                push(j - 1);
            }
            if x + 1 < w {
                push(j + 1);
            }
            if y > 0 {
                push(j - w);
            }
            if y + 1 < h {
                push(j + w);
            }
        }
    }
}

/// Relabels 4-connected components smaller than `min_area` pixels to their most common neighbour.
pub fn despeckle(labels: &mut [u8], w: usize, h: usize, min_area: usize) {
    if min_area <= 1 {
        return;
    }
    let mut seen = vec![false; labels.len()];
    let mut stack = Vec::new();
    let mut comp = Vec::new();
    for start in 0..labels.len() {
        if seen[start] {
            continue;
        }
        let l = labels[start];
        let mut neigh = [0u32; 256];
        comp.clear();
        stack.push(start);
        seen[start] = true;
        while let Some(i) = stack.pop() {
            comp.push(i);
            let (x, y) = (i % w, i / w);
            let mut visit = |j: usize| {
                if labels[j] == l {
                    if !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                } else {
                    neigh[labels[j] as usize] += 1;
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < w {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y + 1 < h {
                visit(i + w);
            }
        }
        if comp.len() < min_area
            && let Some((nl, _)) = neigh
                .iter()
                .enumerate()
                .filter(|(_, n)| **n > 0)
                .max_by_key(|(_, n)| **n)
        {
            for &i in &comp {
                labels[i] = nl as u8;
            }
        }
    }
}

/// Palette index covering most of the image border, if it dominates (>60 %).
fn border_color(labels: &[u8], w: usize, h: usize) -> Option<usize> {
    let mut counts = std::collections::HashMap::<u8, usize>::new();
    let mut total = 0;
    for x in 0..w {
        for y in [0, h - 1] {
            *counts.entry(labels[y * w + x]).or_default() += 1;
            total += 1;
        }
    }
    for y in 0..h {
        for x in [0, w - 1] {
            *counts.entry(labels[y * w + x]).or_default() += 1;
            total += 1;
        }
    }
    let (l, n) = counts.into_iter().max_by_key(|(_, n)| *n)?;
    (l != 255 && n * 10 > total * 6).then_some(l as usize)
}
