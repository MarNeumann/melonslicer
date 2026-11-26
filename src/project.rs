//! Project files (`.melon`): the separated, sliced document plus production settings and,
//! for vectorized artwork, the source image with its trace settings.

use crate::doc::{Document, Layer, PieceEdit, PrintSizeMode, Rgb, Settings};
use crate::geom::{Pt, Rect, Shapes};
use crate::import::TraceOptions;
use base64::Engine;
use serde::{Deserialize, Serialize};

pub const EXTENSION: &str = "melon";
const FORMAT: &str = "melonslicer-project";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct ProjectFile {
    format: String,
    version: u32,
    name: String,
    /// Artwork frame: min x, min y, max x, max y (import mm).
    art: [f64; 4],
    knockout: bool,
    size_mode: PrintSizeMode,
    print_width_mm: f64,
    substrate: Rgb,
    layers: Vec<LayerFile>,
    settings: Settings,
    #[serde(default)]
    source: Option<SourceFile>,
    /// Arrangements on films and screens (restored when the pieces are unchanged).
    #[serde(default)]
    films: Option<crate::layout::SavedLayout>,
    #[serde(default)]
    screens: Option<crate::layout::SavedLayout>,
}

#[derive(Serialize, Deserialize)]
struct LayerFile {
    id: u64,
    name: String,
    ink: Rgb,
    visible: bool,
    printed: bool,
    spread_mm: f32,
    #[serde(default)]
    overprint: bool,
    raw: Shapes,
    #[serde(default)]
    edits: Vec<PieceEdit>,
    #[serde(default)]
    hidden: Vec<Pt>,
}

#[derive(Serialize, Deserialize)]
struct SourceFile {
    name: String,
    /// PNG, base64.
    png: String,
    trace: TraceOptions,
}

/// A raster source kept for re-vectorizing: file name, image, trace settings.
pub type Source = (String, image::RgbaImage, TraceOptions);

pub struct Loaded {
    pub doc: Document,
    pub settings: Settings,
    pub source: Option<Source>,
    pub films: Option<crate::layout::SavedLayout>,
    pub screens: Option<crate::layout::SavedLayout>,
}

/// Rounds to 0.1 µm — far below print resolution, keeps files small.
fn round_shapes(shapes: &Shapes) -> Shapes {
    crate::geom::map_points(shapes, |p| {
        [(p[0] * 1e4).round() / 1e4, (p[1] * 1e4).round() / 1e4]
    })
}

pub fn to_json(
    doc: &Document,
    settings: &Settings,
    source: Option<&Source>,
    films: Option<crate::layout::SavedLayout>,
    screens: Option<crate::layout::SavedLayout>,
) -> Result<String, String> {
    let source = match source {
        Some((name, img, trace)) => {
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            Some(SourceFile {
                name: name.clone(),
                png: base64::engine::general_purpose::STANDARD.encode(png),
                trace: trace.clone(),
            })
        }
        None => None,
    };
    let file = ProjectFile {
        format: FORMAT.into(),
        version: VERSION,
        name: doc.name.clone(),
        art: [
            doc.art.min[0],
            doc.art.min[1],
            doc.art.max[0],
            doc.art.max[1],
        ],
        knockout: doc.knockout,
        size_mode: doc.size_mode,
        print_width_mm: doc.print_width_mm,
        substrate: doc.substrate,
        layers: doc
            .layers
            .iter()
            .map(|l| LayerFile {
                id: l.id,
                name: l.name.clone(),
                ink: l.ink,
                visible: l.visible,
                printed: l.printed,
                spread_mm: l.spread_mm,
                overprint: l.overprint,
                raw: round_shapes(&l.raw),
                edits: l.edits.clone(),
                hidden: l.hidden.clone(),
            })
            .collect(),
        settings: {
            // The UI theme is a personal preference, not part of a project.
            let mut s = settings.clone();
            s.theme.clear();
            s
        },
        source,
        films,
        screens,
    };
    serde_json::to_string(&file).map_err(|e| e.to_string())
}

pub fn is_project(name: &str, bytes: &[u8]) -> bool {
    name.to_lowercase().ends_with(&format!(".{EXTENSION}"))
        || (bytes.first() == Some(&b'{')
            && bytes
                .windows(FORMAT.len())
                .take(200)
                .any(|w| w == FORMAT.as_bytes()))
}

pub fn from_json(bytes: &[u8]) -> Result<Loaded, String> {
    let file: ProjectFile =
        serde_json::from_slice(bytes).map_err(|e| format!("Not a valid project file: {e}"))?;
    if file.format != FORMAT {
        return Err("Not a melonslicer project".into());
    }
    if file.version > VERSION {
        return Err(format!(
            "Project was saved by a newer version (format {})",
            file.version
        ));
    }
    let layers: Vec<Layer> = file
        .layers
        .into_iter()
        .map(|l| Layer {
            id: l.id,
            name: l.name,
            ink: l.ink,
            visible: l.visible,
            printed: l.printed,
            spread_mm: l.spread_mm,
            overprint: l.overprint,
            raw: l.raw,
            processed: Vec::new(),
            edits: l.edits,
            hidden: l.hidden,
            pieces: Vec::new(),
            visible_raw: Vec::new(),
            resolved: Vec::new(),
        })
        .collect();
    let art = Rect {
        min: [file.art[0], file.art[1]],
        max: [file.art[2], file.art[3]],
    };
    let mut doc = Document::new(file.name, art, layers);
    doc.knockout = file.knockout;
    doc.size_mode = file.size_mode;
    doc.print_width_mm = file.print_width_mm;
    doc.substrate = file.substrate;
    doc.art = art;
    doc.dirty = true;
    let source = match file.source {
        Some(src) => {
            let png = base64::engine::general_purpose::STANDARD
                .decode(src.png)
                .map_err(|e| e.to_string())?;
            let img = image::load_from_memory(&png)
                .map_err(|e| e.to_string())?
                .to_rgba8();
            Some((src.name, img, src.trace))
        }
        None => None,
    };
    Ok(Loaded {
        doc,
        settings: file.settings,
        source,
        films: file.films,
        screens: file.screens,
    })
}
