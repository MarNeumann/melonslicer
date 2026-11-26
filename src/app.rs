//! The editor, organised as workflow pages (like DaVinci Resolve's page bar):
//! Import → Separate → Size → Films → Screens → Export. Each page has its own layout.

use crate::doc::{Document, MarkPlacement, MarkStyle, PrintSizeMode, Rgb, Settings, rgb_hex};
use crate::geom::{self, Pt};
use crate::import::{self, TraceOptions};
use crate::io::{self, FileIo, OpenedFile};
use crate::layout::{self, Layout, Limits, SheetKind};
use crate::render::{self, TessCache, View};
use egui::{Color32, Context, CornerRadius, Pos2, RichText, Sense, Stroke, Vec2};
use egui_shadcn::{
    BadgeProps, BadgeVariant, Button, ButtonSize, ButtonVariant, ControlSize, ControlVariant,
    Theme, badge, switch,
};
use std::sync::mpsc::Receiver;

const SETTINGS_KEY: &str = "melonslicer.settings";
/// Example files bundled with the app (Import page, File → Examples).
struct Example {
    title: &'static str,
    description: &'static str,
    file: &'static str,
    bytes: &'static [u8],
}

const EXAMPLES: &[Example] = &[
    Example {
        title: "Schablonen kombiniert v4",
        description: "Project · 2 colours, sliced and arranged on films and screens",
        file: "schablonen-kombiniert-v4.melon",
        bytes: include_bytes!("../assets/examples/schablonen-kombiniert-v4.melon"),
    },
    Example {
        title: "Kolo Moser poster, 1900",
        description: "Raster scan (public domain) · start by vectorizing into 2 inks",
        file: "moser-1900.png",
        bytes: include_bytes!("../assets/examples/moser-1900.png"),
    },
    Example {
        title: "Melon",
        description: "Small SVG · 4 colours, ready to slice",
        file: "melon-sample.svg",
        bytes: include_bytes!("../assets/examples/melon-sample.svg"),
    },
];

/// Width of the cards floating over the canvas.
const FLOAT_W: f32 = 300.0;
/// Height of the bar above each canvas (title, Fit, Auto-arrange…).
const CANVAS_HEADER_H: f32 = 42.0;

fn c32(c: Rgb) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Workflow steps, shown in the page bar at the bottom.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Page {
    Import,
    Separate,
    Size,
    Films,
    Screens,
    Export,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::Import,
        Page::Size,
        Page::Separate,
        Page::Films,
        Page::Screens,
        Page::Export,
    ];
    fn label(self) -> &'static str {
        match self {
            Page::Import => "Import",
            Page::Separate => "Slice",
            Page::Size => "Size",
            Page::Films => "Films",
            Page::Screens => "Screens",
            Page::Export => "Export",
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Page::Import => "Open artwork, vectorize raster images",
            Page::Separate => "Slice colours into pieces, hide pieces, print order, knockout",
            Page::Size => "Screens, film, marks and the print size",
            Page::Films => "Pieces packed onto film sheets",
            Page::Screens => "Each colour on its screen + placement guide",
            Page::Export => "Write films, screen guides and a proof",
        }
    }
}

/// A raster image waiting to be vectorized (the "trace" step before the editor).
struct TraceSession {
    name: String,
    image: image::RgbaImage,
    texture: Option<egui::TextureHandle>,
    opts: TraceOptions,
    traced_opts: Option<TraceOptions>,
    result: Option<Result<Document, String>>,
    job: Option<Receiver<Result<Document, String>>>,
    view: View,
    cache: TessCache,
    generation: u64,
    /// Options of the trace currently used as the document (None = not applied yet).
    applied: Option<TraceOptions>,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Tool {
    Select,
    /// Polygon path: click points around what to cut off.
    Path,
    /// Drag a rectangle; it becomes a new piece.
    Rect,
    /// Drag a straight line across a piece; it is sliced boundary to boundary.
    Razor,
}

/// Maps print coordinates through a view that lives in design units (print / k).
#[derive(Clone, Copy)]
struct DesignView {
    view: View,
    canvas: egui::Rect,
    k: f64,
}

impl DesignView {
    fn pt(&self, p: Pt) -> Pos2 {
        self.view
            .to_screen(self.canvas, [p[0] / self.k, p[1] / self.k])
    }
    fn rect(&self, r: geom::Rect) -> egui::Rect {
        egui::Rect::from_two_pos(self.pt(r.min), self.pt(r.max))
    }
    fn world(&self, pos: Pos2) -> Pt {
        let w = self.view.to_world(self.canvas, pos);
        [w[0] * self.k, w[1] * self.k]
    }
}

struct TileDrag {
    index: usize,
    grab: Pt,
}

pub struct App {
    theme: Theme,
    settings: Settings,
    doc: Option<Document>,
    /// Original SVG bytes, kept so the import can be redone with another colour tolerance.
    source_svg: Option<(String, Vec<u8>)>,
    io: FileIo,
    page: Page,
    history: crate::history::History,
    /// What to highlight after undo/redo, and since when.
    flash: Option<(crate::history::Focus, f64)>,
    /// Small message at the bottom (text, since when).
    toast: Option<(String, f64)>,
    /// Theme currently applied to the UI.
    applied_theme: String,
    /// Theme shown while hovering an entry in the picker.
    theme_preview: Option<String>,
    /// Signature of the last saved / opened state (unsaved-changes dot).
    saved_sig: Option<u64>,
    /// Last status message shown as a toast.
    shown_status: String,
    /// Where the project was last saved / loaded from (native).
    project_path: Option<String>,
    trace: Option<TraceSession>,
    selected: Vec<u64>,
    design_view: View,
    size_view: View,
    prod_view: View,
    prod_kind: SheetKind,
    films: Option<Layout>,
    screens: Option<Layout>,
    limits: Option<Limits>,
    last_scale: f64,
    cache: TessCache,
    status: String,
    drag: Option<TileDrag>,
    /// Arrangements loaded from a project, applied once the pieces match: (films, screens).
    pending_layouts: (Option<layout::SavedLayout>, Option<layout::SavedLayout>),
    /// Snap guide lines while dragging: (vertical?, coordinate in sheet mm, sheet).
    snap_guides: Vec<(bool, f64, usize)>,
    /// Placement index selected in the production view.
    selected_tile: Option<usize>,
    solo: bool,
    tool: Tool,
    /// Selected pieces on the Separate page: (layer id, piece number).
    sel_pieces: Vec<(u64, usize)>,
    /// Path polygon in progress (print coordinates).
    lasso: Vec<Pt>,
    /// Rectangle / razor drag start (print coordinates).
    tool_drag: Option<Pt>,
    /// Last pointer position during that drag (screen).
    tool_drag_end: Option<Pos2>,
    /// After a cut: select the new piece once pieces are rebuilt (layer, cut bit).
    pending_select: Option<(u64, usize)>,
    /// Colours whose pieces are listed in the layer tree.
    expanded: std::collections::HashSet<u64>,
    /// Piece under the pointer in the layer tree (highlighted in the design).
    hover_piece: Option<(u64, usize)>,
    svg_tolerance: f32,
    saved_settings: Settings,
    limits_key: String,
    /// Colours/pieces that don't fit a film at the current print size (slice guidance).
    misfits: Vec<layout::Misfit>,
    pieces_key: String,
    /// Bumped whenever layout pieces are rebuilt (tessellation cache key).
    layout_gen: u64,
    export_films: bool,
    export_guides: bool,
    export_proof: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings: Settings = io::load_settings(SETTINGS_KEY).unwrap_or_default();
        let (palette, light) = crate::theme::palette(&settings.theme);
        let theme = Theme::new(palette);
        apply_style(&cc.egui_ctx, &theme, light);
        Self {
            theme,
            doc: None,
            source_svg: None,
            io: FileIo::default(),
            page: Page::Import,
            history: Default::default(),
            flash: None,
            toast: None,
            applied_theme: String::new(),
            theme_preview: None,
            saved_sig: None,
            shown_status: String::new(),
            project_path: None,
            trace: None,
            selected: Vec::new(),
            design_view: View::default(),
            size_view: View::default(),
            prod_view: View::default(),
            prod_kind: SheetKind::Film,
            films: None,
            screens: None,
            limits: None,
            last_scale: 0.0,
            cache: TessCache::default(),
            status: String::new(),
            drag: None,
            pending_layouts: (None, None),
            snap_guides: Vec::new(),
            selected_tile: None,
            solo: false,
            tool: Tool::Select,
            sel_pieces: Vec::new(),
            lasso: Vec::new(),
            tool_drag: None,
            tool_drag_end: None,
            pending_select: None,
            expanded: Default::default(),
            hover_piece: None,
            svg_tolerance: 8.0,
            saved_settings: settings.clone(),
            limits_key: String::new(),
            misfits: Vec::new(),
            pieces_key: String::new(),
            layout_gen: 0,
            export_films: true,
            export_guides: true,
            export_proof: true,
            settings,
        }
    }

    // -----------------------------------------------------------------------
    // Loading
    // -----------------------------------------------------------------------

    /// Dev helper: `MELONSLICER_VIEW=production,screens` opens those views (handy for screenshots).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn apply_view_hint(&mut self, hint: &str) {
        for part in hint.split(',') {
            match part.trim() {
                "import" => self.go(Page::Import),
                "separate" => self.go(Page::Separate),
                "size" | "production" => self.go(Page::Size),
                "films" => self.go(Page::Films),
                "screens" => self.go(Page::Screens),
                "export" => self.go(Page::Export),
                "max" => {
                    if let Some(d) = self.doc.as_mut() {
                        d.size_mode = PrintSizeMode::Max;
                    }
                }
                "demorazor" => {
                    // Dev: razor the selected colour with a vertical line through the middle.
                    self.refresh();
                    let p = self.print_size();
                    self.apply_razor([p[0] * 0.5, p[1] * 0.45], [p[0] * 0.5, p[1] * 0.55]);
                    self.refresh();
                }
                "tool=razor" => self.tool = Tool::Razor,
                t if t.starts_with("theme=") => {
                    self.settings.theme = t["theme=".len()..].replace('_', " ")
                }
                "democut" => {
                    // Dev: cut the selected colour with a lasso around the top 37 % of the design.
                    self.refresh();
                    let p = self.print_size();
                    let lasso = vec![
                        [-5.0, -5.0],
                        [p[0] + 5.0, -5.0],
                        [p[0] + 5.0, p[1] * 0.37],
                        [-5.0, p[1] * 0.37],
                    ];
                    self.apply_cut(lasso, None);
                    self.refresh();
                }
                other => {
                    if let Some(v) = other.strip_prefix("select=") {
                        if let Some(l) = self.doc.as_ref().and_then(|d| {
                            d.layers
                                .iter()
                                .find(|l| l.name.to_lowercase().starts_with(&v.to_lowercase()))
                        }) {
                            self.selected = vec![l.id];
                            self.expanded.insert(l.id);
                        }
                        self.refresh();
                        continue;
                    }
                    if let Some(v) = other.strip_prefix("hide=") {
                        if let (Some(id), Ok(n)) =
                            (self.selected.first().copied(), v.parse::<usize>())
                        {
                            if let Some(l) = self
                                .doc
                                .as_mut()
                                .and_then(|d| d.layers.iter_mut().find(|l| l.id == id))
                                && let Some(a) = l
                                    .pieces
                                    .iter()
                                    .find(|p| p.number == n)
                                    .and_then(|p| crate::layout::piece_anchor(&p.shapes))
                            {
                                l.hidden.push(a);
                            }
                            if let Some(d) = self.doc.as_mut() {
                                d.dirty = true;
                            }
                            self.refresh();
                        }
                        continue;
                    }
                    if let Some(v) = other.strip_prefix("pick=") {
                        if let (Some(id), Ok(n)) =
                            (self.selected.first().copied(), v.parse::<usize>())
                        {
                            self.sel_pieces.push((id, n));
                        }
                        continue;
                    }
                    let pick = |names: Vec<String>, v: &str| {
                        names
                            .iter()
                            .position(|n| n.to_lowercase().starts_with(&v.to_lowercase()))
                    };
                    if let Some(v) = other.strip_prefix("film=") {
                        if let Some(i) = pick(
                            self.settings.films.iter().map(|f| f.name.clone()).collect(),
                            v,
                        ) {
                            self.settings.film = i;
                        }
                    } else if let Some(v) = other.strip_prefix("screen=")
                        && let Some(i) = pick(
                            self.settings
                                .screens
                                .iter()
                                .map(|f| f.name.clone())
                                .collect(),
                            v,
                        )
                    {
                        self.settings.screen = i;
                    }
                }
            }
        }
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn open(&mut self, file: OpenedFile) {
        self.load(file);
    }

    fn load(&mut self, file: OpenedFile) {
        if crate::project::is_project(&file.name, &file.bytes) {
            match crate::project::from_json(&file.bytes) {
                Ok(loaded) => {
                    self.settings = loaded.settings;
                    self.pending_layouts = (loaded.films, loaded.screens);
                    self.trace = None;
                    self.source_svg = None;
                    if let Some((name, image, opts)) = loaded.source {
                        // Restore the vectorize step as applied, without re-tracing.
                        self.start_trace(name, image, opts.clone());
                        if let Some(t) = self.trace.as_mut() {
                            t.traced_opts = Some(opts.clone());
                            t.applied = Some(opts);
                            t.result = Some(Ok(loaded.doc.clone()));
                        }
                    }
                    self.status = format!("Opened project {0}", loaded.doc.name);
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.project_path =
                            Some(file.name.clone()).filter(|n| n.contains('/') || n.contains('\\'));
                    }
                    self.set_doc(loaded.doc);
                    self.saved_sig = self
                        .doc
                        .as_ref()
                        .map(|d| crate::history::signature(d, &self.settings));
                    self.go(Page::Separate);
                }
                Err(e) => self.status = e,
            }
            return;
        }
        self.project_path = None;
        match import::detect(&file.name, file.bytes) {
            Ok(import::Source::Svg(bytes)) => {
                match import::import_svg(&file.name, &bytes, self.svg_tolerance) {
                    Ok(doc) => {
                        self.status =
                            format!("Imported {0} — {1} colours", doc.name, doc.layers.len());
                        self.trace = None;
                        self.source_svg = Some((file.name, bytes));
                        self.set_doc(doc);
                        self.page = Page::Size;
                    }
                    Err(e) => self.status = e,
                }
            }
            Ok(import::Source::Raster(image)) => {
                let opts = TraceOptions {
                    dpi: self.settings.raster_dpi,
                    ..Default::default()
                };
                self.source_svg = None;
                self.start_trace(file.name, image, opts);
                self.page = Page::Import;
            }
            Err(e) => self.status = e,
        }
    }

    fn start_trace(&mut self, name: String, image: image::RgbaImage, opts: TraceOptions) {
        self.trace = Some(TraceSession {
            name,
            image,
            texture: None,
            opts,
            traced_opts: None,
            result: None,
            job: None,
            view: View::default(),
            cache: TessCache::default(),
            generation: 0,
            applied: None,
        });
    }

    fn set_doc(&mut self, doc: Document) {
        self.history.reset();
        self.selected.clear();
        self.sel_pieces.clear();
        self.lasso.clear();
        self.films = None;
        self.screens = None;
        self.last_scale = 0.0;
        self.limits = None;
        self.pieces_key.clear();
        self.design_view.fitted = false;
        self.prod_view.fitted = false;
        self.cache = TessCache::default();
        self.doc = Some(doc);
    }

    /// Recompute limits, geometry and layouts when anything they depend on changed.
    fn refresh(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        if doc.dirty {
            doc.rebuild_pieces();
        }
        // Limits depend on the settings and the printed geometry only; cache them.
        let lkey = format!(
            "{:?}|{:?}|{:?}",
            self.settings,
            doc.art,
            doc.printed_layers()
                .map(|l| (
                    l.id,
                    geom::point_count(&l.raw),
                    format!("{:?}{:?}", l.edits, l.hidden)
                ))
                .collect::<Vec<_>>()
        );
        if lkey != self.limits_key || self.limits.is_none() {
            self.limits = Some(layout::limits(doc, &self.settings));
            self.limits_key = lkey;
        }
        let limits = self.limits.clone().unwrap();
        let scale = doc.scale(limits.max[0]);
        if (scale - self.last_scale).abs() > 1e-9 {
            doc.dirty = true;
            self.last_scale = scale;
        }
        if doc.dirty {
            doc.process(limits.max[0]);
        }
        let print = doc.print_size(limits.max[0]);
        self.misfits = layout::film_misfits(doc, &self.settings, print);
        let pkey = format!(
            "{}|{:?}|{:.4}x{:.4}",
            doc.generation, self.settings, print[0], print[1]
        );
        if pkey == self.pieces_key {
            return;
        }
        self.pieces_key = pkey;
        self.layout_gen += 1;
        let film = layout::film_pieces(doc, &self.settings, print);
        let screen = layout::screen_pieces(doc, &self.settings, print, &film);
        for (kind, pieces) in [(SheetKind::Film, film), (SheetKind::Screen, screen)] {
            let sig = layout::signature(kind, &self.settings, &pieces);
            let slot = match kind {
                SheetKind::Film => &mut self.films,
                SheetKind::Screen => &mut self.screens,
            };
            let pending = match kind {
                SheetKind::Film => &mut self.pending_layouts.0,
                SheetKind::Screen => &mut self.pending_layouts.1,
            };
            if let Some(saved) = pending.take()
                && saved.signature == sig
                && saved.placements.iter().all(|p| p.piece < pieces.len())
            {
                // Restore the arrangement saved in the project.
                let mut l = layout::arrange(kind, &self.settings, pieces);
                l.placements = saved.placements;
                l.sheets = saved.sheets.max(1);
                *slot = Some(l);
                continue;
            }
            match slot {
                // Same pieces and sheets: keep the user's arrangement, refresh the geometry.
                Some(l) if l.signature == sig => l.pieces = pieces,
                _ => {
                    *slot = Some(layout::arrange(kind, &self.settings, pieces));
                    if kind == self.prod_kind {
                        self.prod_view.fitted = false;
                    }
                }
            }
        }
    }

    fn print_size(&self) -> [f64; 2] {
        match (&self.doc, &self.limits) {
            (Some(d), Some(l)) => d.print_size(l.max[0]),
            _ => [0.0, 0.0],
        }
    }

    // -----------------------------------------------------------------------
    // Panels
    // -----------------------------------------------------------------------

    fn top_bar(&mut self, ctx: &Context) {
        let theme = self.theme.clone();
        let pal = theme.palette.clone();
        egui::TopBottomPanel::top("top")
            .exact_height(44.0)
            .frame(
                egui::Frame::new()
                    .fill(pal.background)
                    .inner_margin(egui::Margin::symmetric(12, 0)),
            )
            .show(ctx, |ui| {
                let bar = ui.max_rect();
                // Bottom hairline.
                ui.painter().line_segment(
                    [bar.left_bottom(), bar.right_bottom()],
                    Stroke::new(1.0, pal.border),
                );
                ui.horizontal_centered(|ui| {
                    // Wordmark.
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    ui.painter()
                        .circle_filled(dot.center(), 6.0, Color32::from_rgb(235, 87, 87));
                    ui.painter()
                        .circle_filled(dot.center(), 3.2, Color32::from_rgb(120, 200, 110));
                    ui.label(RichText::new("melonslicer").strong().size(14.5));
                    ui.add_space(10.0);
                    // File menu.
                    let has_doc = self.doc.is_some();
                    let mut action = None;
                    ui.menu_button(RichText::new("File").size(13.0), |ui| {
                        ui.set_min_width(190.0);
                        let item = |ui: &mut egui::Ui, label: &str, key: &str, enabled: bool| {
                            ui.add_enabled(enabled, egui::Button::new(label).shortcut_text(key))
                        };
                        if item(ui, "Open…", "⌘O", true).clicked() {
                            action = Some(0);
                            ui.close();
                        }
                        ui.separator();
                        if item(ui, "Save", "⌘S", has_doc).clicked() {
                            action = Some(1);
                            ui.close();
                        }
                        if item(ui, "Save as…", "Shift+⌘S", has_doc).clicked() {
                            action = Some(2);
                            ui.close();
                        }
                        ui.menu_button("Examples", |ui| {
                            for (i, ex) in EXAMPLES.iter().enumerate() {
                                if ui.button(ex.title).clicked() {
                                    action = Some(10 + i);
                                    ui.close();
                                }
                            }
                        });
                        ui.separator();
                        if item(ui, "Export…", "", has_doc).clicked() {
                            action = Some(3);
                            ui.close();
                        }
                    });
                    match action {
                        Some(0) => self.io.open_dialog(ctx),
                        Some(1) => self.save_project(false),
                        Some(2) => self.save_project(true),
                        Some(3) => self.go(Page::Export),
                        Some(n) if n >= 10 => self.open_example(n - 10),
                        _ => {}
                    }

                    // Document name (centred) with an unsaved-changes dot.
                    if let Some(doc) = &self.doc {
                        let unsaved =
                            self.saved_sig != Some(crate::history::signature(doc, &self.settings));
                        let galley = ui.painter().layout_no_wrap(
                            doc.name.clone(),
                            egui::FontId::proportional(13.5),
                            pal.foreground,
                        );
                        let pos = Pos2::new(
                            bar.center().x - galley.size().x / 2.0,
                            bar.center().y - galley.size().y / 2.0,
                        );
                        let r = egui::Rect::from_min_size(pos, galley.size());
                        ui.painter().galley(pos, galley, pal.foreground);
                        if unsaved {
                            ui.painter().circle_filled(
                                r.right_center() + Vec2::new(8.0, 0.0),
                                3.0,
                                pal.muted_foreground,
                            );
                        }
                        let _ = ui
                            .interact(
                                r.expand2(Vec2::new(12.0, 4.0)),
                                ui.id().with("docname"),
                                Sense::hover(),
                            )
                            .on_hover_text(if unsaved {
                                "Unsaved changes (⌘S)"
                            } else {
                                "Saved"
                            });
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let redo_tip = self
                            .history
                            .redo
                            .last()
                            .map(|e| format!("Redo: {}  Shift+⌘Z", e.label))
                            .unwrap_or_else(|| "Nothing to redo".into());
                        let undo_tip = self
                            .history
                            .undo
                            .last()
                            .map(|e| format!("Undo: {}  ⌘Z", e.label))
                            .unwrap_or_else(|| "Nothing to undo".into());
                        if icon_button(
                            ui,
                            &theme,
                            Icon::Redo,
                            !self.history.redo.is_empty(),
                            &redo_tip,
                        )
                        .clicked()
                        {
                            self.redo(ctx);
                        }
                        if icon_button(
                            ui,
                            &theme,
                            Icon::Undo,
                            !self.history.undo.is_empty(),
                            &undo_tip,
                        )
                        .clicked()
                        {
                            self.undo(ctx);
                        }
                        ui.add_space(4.0);
                        self.theme_picker(ui);
                        // Compact info chip.
                        if let (Some(doc), Some(l)) = (&self.doc, &self.limits) {
                            ui.add_space(10.0);
                            let p = doc.print_size(l.max[0]);
                            let films = self.films.as_ref().map(|f| f.sheets).unwrap_or(0);
                            let screens = self.screens.as_ref().map(|f| f.sheets).unwrap_or(0);
                            let text = format!(
                                "{:.0} × {:.0} mm  ·  {} inks  ·  {} films  ·  {} screens",
                                p[0],
                                p[1],
                                doc.printed_layers().count(),
                                films,
                                screens
                            );
                            let galley = ui.painter().layout_no_wrap(
                                text,
                                egui::FontId::proportional(12.0),
                                pal.muted_foreground,
                            );
                            let size = galley.size() + Vec2::new(20.0, 10.0);
                            let (r, resp) = ui.allocate_exact_size(size, Sense::hover());
                            ui.painter().rect_filled(r, 12.0, pal.card);
                            ui.painter().rect_stroke(
                                r,
                                12.0,
                                Stroke::new(1.0, pal.border),
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().galley(
                                r.min + Vec2::new(10.0, 5.0),
                                galley,
                                pal.muted_foreground,
                            );
                            resp.on_hover_text(format!(
                                "Print size (max {:.0} × {:.0} mm from the screen)",
                                l.max[0], l.max[1]
                            ));
                        }
                    });
                });
            });
    }

    /// Theme switcher (palette icon) with all themes, grouped dark / light.
    fn theme_picker(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let current = self.settings.theme.clone();
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 6.0, theme.palette.accent);
        }
        // Palette icon: three swatch dots of the current theme.
        let sw = crate::theme::swatches(&current);
        let cpos = r.center();
        ui.painter()
            .circle_stroke(cpos, 7.5, Stroke::new(1.4, theme.palette.foreground));
        for (i, col) in sw.iter().enumerate() {
            let a = -1.9 + i as f32 * 1.25;
            ui.painter()
                .circle_filled(cpos + Vec2::angled(a) * 3.6, 2.0, *col);
        }
        let resp = resp.on_hover_text(format!("Theme: {current}"));
        let mut hovered: Option<&'static str> = None;
        let shown = egui::Popup::menu(&resp).width(260.0).show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(460.0)
                .show(ui, |ui| {
                    let mut row = |ui: &mut egui::Ui, name: &'static str| {
                        let on = name == current;
                        let resp = ui
                            .horizontal(|ui| {
                                let (sr, _) =
                                    ui.allocate_exact_size(Vec2::new(34.0, 14.0), Sense::hover());
                                let sw = crate::theme::swatches(name);
                                for (i, col) in sw.iter().enumerate() {
                                    let x = sr.min.x + 5.0 + i as f32 * 11.0;
                                    ui.painter().circle_filled(
                                        Pos2::new(x, sr.center().y),
                                        5.0,
                                        *col,
                                    );
                                    ui.painter().circle_stroke(
                                        Pos2::new(x, sr.center().y),
                                        5.0,
                                        Stroke::new(1.0, theme.palette.border),
                                    );
                                }
                                ui.selectable_label(on, name)
                            })
                            .inner;
                        if resp.hovered() {
                            hovered = Some(name);
                        }
                        if resp.clicked() {
                            self.settings.theme = name.to_string();
                            self.theme_preview = None;
                        }
                    };
                    let names = crate::theme::names();
                    row(ui, crate::theme::DEFAULT);
                    ui.separator();
                    ui.label(
                        RichText::new("Bearded Theme · dark")
                            .small()
                            .color(theme.palette.muted_foreground),
                    );
                    for (n, light) in names.iter().skip(1) {
                        if !light {
                            row(ui, n);
                        }
                    }
                    ui.separator();
                    ui.label(
                        RichText::new("Bearded Theme · light")
                            .small()
                            .color(theme.palette.muted_foreground),
                    );
                    for (n, light) in names.iter().skip(1) {
                        if *light {
                            row(ui, n);
                        }
                    }
                });
        });
        // Hover preview: show the hovered theme while the list is open, otherwise the chosen one.
        // (Between rows nothing is hovered for a moment — keep the last preview to avoid flicker.)
        match (shown.is_some(), hovered) {
            (true, Some(n)) => self.theme_preview = Some(n.to_string()),
            (true, None) => {}
            (false, _) => self.theme_preview = None,
        }
        if self.theme_preview.is_some() {
            ui.ctx().request_repaint();
        }
    }

    /// The workflow page bar (bottom), à la DaVinci Resolve.
    fn page_bar(&mut self, ctx: &Context) {
        let theme = self.theme.clone();
        let pal = theme.palette.clone();
        egui::TopBottomPanel::bottom("pages")
            .exact_height(56.0)
            .show(ctx, |ui| {
                let n = Page::ALL.len() as f32;
                let (w, gap) = (132.0, 6.0);
                let total = n * w + (n - 1.0) * gap;
                let r = ui.max_rect();
                let x0 = r.center().x - total / 2.0;
                let slot = |i: f32| {
                    egui::Rect::from_min_size(
                        Pos2::new(x0 + i * (w + gap), r.min.y + 6.0),
                        Vec2::new(w, r.height() - 12.0),
                    )
                };
                for (i, page) in Page::ALL.into_iter().enumerate() {
                    let enabled = page == Page::Import || self.doc.is_some();
                    let rect = slot(i as f32);
                    let resp = ui.interact(
                        rect,
                        ui.id().with(("page", i)),
                        if enabled {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
                    let active = self.page == page;
                    let fill = if active {
                        pal.secondary
                    } else if resp.hovered() && enabled {
                        pal.accent
                    } else {
                        Color32::TRANSPARENT
                    };
                    let p = ui.painter();
                    p.rect_filled(rect, 8.0, fill);
                    let fg = if !enabled {
                        pal.muted_foreground.gamma_multiply(0.5)
                    } else if active {
                        pal.foreground
                    } else {
                        pal.muted_foreground
                    };
                    p.text(
                        rect.center() - Vec2::new(0.0, 8.0),
                        egui::Align2::CENTER_CENTER,
                        format!("{}", i + 1),
                        egui::FontId::monospace(11.0),
                        fg,
                    );
                    p.text(
                        rect.center() + Vec2::new(0.0, 8.0),
                        egui::Align2::CENTER_CENTER,
                        page.label(),
                        egui::FontId::proportional(14.0),
                        fg,
                    );
                    if resp.hovered() && enabled {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        self.go(page);
                    }
                    resp.on_hover_text(page.hint());
                }
                // Indicator: a rounded accent bar with a soft glow that slides to the active tab.
                let active_i = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0) as f32;
                let x = ctx.animate_value_with_time(egui::Id::new("page_indicator"), active_i, 0.2);
                let tab = slot(x);
                let bar = egui::Rect::from_min_max(
                    Pos2::new(tab.min.x + 6.0, tab.max.y - 4.0),
                    Pos2::new(tab.max.x - 6.0, tab.max.y - 1.0),
                );
                let p = ui.painter();
                p.add(
                    egui::epaint::RectShape::filled(
                        bar.expand2(Vec2::new(4.0, 1.5)),
                        4.0,
                        pal.primary.gamma_multiply(0.35),
                    )
                    .with_blur_width(8.0),
                );
                p.rect_filled(bar, 1.5, pal.primary);
            });
    }

    fn go(&mut self, page: Page) {
        if self.page == page {
            return;
        }
        self.page = page;
        self.selected_tile = None;
        match page {
            Page::Films => {
                self.prod_kind = SheetKind::Film;
                self.prod_view.fitted = false;
            }
            Page::Screens => {
                self.prod_kind = SheetKind::Screen;
                self.prod_view.fitted = false;
            }
            Page::Export => self.prod_view.fitted = false,
            Page::Size => self.size_view.fitted = false,
            _ => {}
        }
    }

    fn undo(&mut self, ctx: &Context) {
        let (Some(doc), settings) = (&self.doc, &self.settings) else {
            return;
        };
        if let Some(e) = self.history.undo(doc, settings) {
            self.restore(e, "Undo", ctx);
        }
    }

    fn redo(&mut self, ctx: &Context) {
        let (Some(doc), settings) = (&self.doc, &self.settings) else {
            return;
        };
        if let Some(e) = self.history.redo(doc, settings) {
            self.restore(e, "Redo", ctx);
        }
    }

    /// Applies an undo/redo state, jumps to where the change happened and highlights it.
    fn restore(&mut self, e: crate::history::Entry, verb: &str, ctx: &Context) {
        let mut doc = e.doc;
        doc.dirty = true;
        self.doc = Some(doc);
        self.settings = e.settings;
        let page = match e.place {
            crate::history::Where::Size => Page::Size,
            crate::history::Where::Slice => Page::Separate,
            crate::history::Where::Films => Page::Films,
            crate::history::Where::Screens => Page::Screens,
        };
        self.go(page);
        if let Some(id) = e.focus.layer
            && self.doc.as_ref().and_then(|d| d.layer(id)).is_some()
        {
            self.selected = vec![id];
            self.expanded.insert(id);
        }
        self.sel_pieces = e.focus.pieces.clone();
        let now = ctx.input(|i| i.time);
        if let Some(c) = e.focus.card {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("flash_card"), (c.to_string(), now)));
        }
        self.flash = Some((e.focus, now));
        self.toast = Some((format!("{verb}: {}", e.label), now));
    }

    /// Small message above the page bar after undo/redo.
    fn paint_toast(&mut self, ctx: &Context) {
        let Some((text, since)) = self.toast.clone() else {
            return;
        };
        let now = ctx.input(|i| i.time);
        let age = now - since;
        if age > 2.6 {
            self.toast = None;
            return;
        }
        let alpha = if age > 2.1 {
            (1.0 - (age - 2.1) / 0.5) as f32
        } else {
            1.0
        };
        let p = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("toast"),
        ));
        let screen = ctx.content_rect();
        let galley = p.layout_no_wrap(
            text,
            egui::FontId::proportional(13.0),
            self.theme.palette.foreground.gamma_multiply(alpha),
        );
        let size = galley.size() + Vec2::new(28.0, 14.0);
        let r = egui::Rect::from_center_size(
            Pos2::new(screen.center().x, screen.max.y - 56.0 - 30.0),
            size,
        );
        p.rect_filled(
            r.translate(Vec2::new(0.0, 3.0)),
            10.0,
            Color32::from_black_alpha((90.0 * alpha) as u8),
        );
        p.rect_filled(r, 10.0, self.theme.palette.card.gamma_multiply(alpha));
        p.rect_stroke(
            r,
            10.0,
            Stroke::new(1.0, self.theme.palette.border.gamma_multiply(alpha)),
            egui::StrokeKind::Inside,
        );
        p.galley(
            r.min + Vec2::new(14.0, 7.0),
            galley,
            self.theme.palette.foreground,
        );
        ctx.request_repaint();
    }

    fn save_project(&mut self, save_as: bool) {
        let Some(doc) = &self.doc else { return };
        let source = self.trace.as_ref().map(|t| {
            (
                t.name.clone(),
                t.image.clone(),
                t.applied.clone().unwrap_or_else(|| t.opts.clone()),
            )
        });
        let films = self.films.as_ref().map(|l| l.saved());
        let screens = self.screens.as_ref().map(|l| l.saved());
        let json =
            match crate::project::to_json(doc, &self.settings, source.as_ref(), films, screens) {
                Ok(j) => j,
                Err(e) => {
                    self.status = format!("Save failed: {0}", e);
                    return;
                }
            };
        let path = if save_as {
            None
        } else {
            self.project_path.clone()
        };
        let name = crate::export::file_slug(&doc.name);
        match io::save_project(&name, path.as_deref(), &json) {
            Ok(Some(p)) => {
                self.status = format!("Saved {0}", p.rsplit(['/', '\\']).next().unwrap_or(&p));
                self.project_path = Some(p);
            }
            Ok(None) => {
                if cfg!(target_arch = "wasm32") {
                    self.status = "Project downloaded".into();
                }
            }
            Err(e) => self.status = format!("Save failed: {0}", e),
        }
    }

    fn export(&mut self) {
        let print = self.print_size();
        if let (Some(doc), Some(f), Some(sc)) = (&self.doc, &self.films, &self.screens) {
            let files: Vec<(String, String)> =
                crate::export::all_files(doc, &self.settings, f, sc, print)
                    .into_iter()
                    .filter(|(name, _)| {
                        (self.export_films && name.contains("-film-"))
                            || (self.export_guides && name.contains("-screen-"))
                            || (self.export_proof && name.ends_with("-proof.svg"))
                    })
                    .collect();
            if files.is_empty() {
                self.status = "Nothing selected to export".into();
            } else {
                self.status = io::save_files(files);
            }
        }
    }

    fn side(&self, id: &'static str, left: bool, width: f32) -> egui::SidePanel {
        let p = if left {
            egui::SidePanel::left(id)
        } else {
            egui::SidePanel::right(id)
        };
        p.resizable(true).default_width(width).frame(
            egui::Frame::new()
                .fill(self.theme.palette.background)
                .inner_margin(egui::Margin::same(12)),
        )
    }

    // -----------------------------------------------------------------------
    // Pages
    // -----------------------------------------------------------------------

    fn page_separate(&mut self, ctx: &Context) {
        // One panel like Figma: layer tree on top, properties of the selection below.
        self.side("sep_left", true, 300.0).show(ctx, |ui| {
            let tree_h = (ui.available_height() * 0.55).max(200.0);
            ui.allocate_ui(Vec2::new(ui.available_width(), tree_h), |ui| {
                self.layers_tree(ui);
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("sep_props")
                .show(ui, |ui| {
                    self.layer_card(ui);
                    self.separation_card(ui);
                });
        });
        self.central_canvas(ctx, |app, ui, rect| app.design_canvas(ui, rect, true));
    }

    fn page_size(&mut self, ctx: &Context) {
        self.side("size_left", true, 300.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.print_size_card(ui);
                self.screen_card(ui);
                self.film_card(ui);
                self.marks_card(ui);
            });
        });
        self.central_canvas(ctx, |app, ui, rect| app.size_canvas(ui, rect));
        self.floating_cards(ctx, "size_float", |app, ui| app.calculator(ui));
    }

    fn page_films(&mut self, ctx: &Context) {
        self.central_canvas(ctx, |app, ui, rect| app.production_canvas(ui, rect));
        self.floating_cards(ctx, "films_float", |app, ui| {
            app.film_arrangement_card(ui);
            app.pieces_card(ui);
        });
    }

    fn page_screens(&mut self, ctx: &Context) {
        self.central_canvas(ctx, |app, ui, rect| app.production_canvas(ui, rect));
        self.floating_cards(ctx, "screens_float", |app, ui| {
            app.screen_arrangement_card(ui)
        });
    }

    /// Cards floating over the right side of the canvas (no sidebar).
    /// Cards floating over the right side of the canvas (no sidebar, no scrolling).
    fn floating_cards(
        &mut self,
        ctx: &Context,
        id: &'static str,
        add: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let top = 44.0 + CANVAS_HEADER_H + 12.0;
        egui::Area::new(egui::Id::new(id))
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-14.0, top))
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                ui.set_width(FLOAT_W);
                add(self, ui);
            });
    }

    fn page_export(&mut self, ctx: &Context) {
        let theme = self.theme.clone();
        self.side("export_left", true, 300.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                section(
                    ui,
                    &theme,
                    "Export",
                    Some("SVG in real millimetres, one file per sheet"),
                    |ui| {
                        let films = self.films.as_ref().map(|f| f.sheets).unwrap_or(0);
                        let screens = self.screens.as_ref().map(|f| f.sheets).unwrap_or(0);
                        toggle(
                            ui,
                            &theme,
                            &mut self.export_films,
                            &format!("Film positives ({0} sheets)", films),
                        );
                        toggle(
                            ui,
                            &theme,
                            &mut self.export_guides,
                            &format!("Screen placement guides ({0})", screens),
                        );
                        toggle(ui, &theme, &mut self.export_proof, "Colour proof");
                        ui.add_space(6.0);
                        toggle(
                            ui,
                            &theme,
                            &mut self.settings.mirror_films,
                            "Mirror films (emulsion down)",
                        );
                        toggle(
                            ui,
                            &theme,
                            &mut self.settings.marks.label,
                            "Labels on films",
                        );
                        ui.add_space(10.0);
                        if primary_button(ui, &theme, "Export…", true).clicked() {
                            self.export();
                        }
                    },
                );
                ui.add_space(8.0);
                section(ui, &theme, "Preview", None, |ui| {
                    for (kind, label) in [
                        (SheetKind::Film, "Films"),
                        (SheetKind::Screen, "Screen guides"),
                    ] {
                        let v = if self.prod_kind == kind {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Ghost
                        };
                        if Button::new(label)
                            .variant(v)
                            .size(ButtonSize::Sm)
                            .show(ui, &theme)
                            .clicked()
                        {
                            self.prod_kind = kind;
                            self.prod_view.fitted = false;
                        }
                    }
                });
            });
        });
        self.central_canvas(ctx, |app, ui, rect| app.production_canvas(ui, rect));
    }

    /// List of film pieces; clicking one selects it on the canvas.
    fn pieces_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let (Some(doc), Some(films)) = (&self.doc, &self.films) else {
            return;
        };
        section(
            ui,
            &theme,
            "Pieces",
            Some("Click a piece on the sheets to select it"),
            |ui| {
                egui::Grid::new("pieces_summary")
                    .num_columns(2)
                    .min_col_width(104.0)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        for layer in doc.printed_layers() {
                            let mine: Vec<&layout::Placement> = films
                                .placements
                                .iter()
                                .filter(|p| {
                                    films.pieces[p.piece].layer == layer.id
                                        && !films.pieces[p.piece].art.is_empty()
                                })
                                .collect();
                            ui.horizontal(|ui| {
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                                ui.painter().rect_filled(r, 3.0, c32(layer.ink));
                                ui.label(&layer.name);
                            });
                            let mut sheets: Vec<usize> = mine.iter().map(|p| p.sheet + 1).collect();
                            sheets.sort_unstable();
                            sheets.dedup();
                            let sheets = sheets
                                .iter()
                                .map(|s| s.to_string())
                                .collect::<Vec<_>>()
                                .join(", ");
                            let n = mine.len();
                            let text = if n == 1 {
                                format!("1 piece · film {sheets}")
                            } else {
                                format!("{n} pieces · films {sheets}")
                            };
                            ui.label(RichText::new(text).color(theme.palette.muted_foreground));
                            ui.end_row();
                        }
                    });
            },
        );
    }

    /// Runs `draw` with the full central area.
    fn central_canvas(
        &mut self,
        ctx: &Context,
        draw: impl FnOnce(&mut Self, &mut egui::Ui, egui::Rect),
    ) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                draw(self, ui, rect);
            });
    }

    fn layers_tree(&mut self, ui: &mut egui::Ui) {
        {
            ui.label(RichText::new("Layers").size(13.5).strong());
            ui.label(
                RichText::new("Top = printed last. Eye = print / don't print.")
                    .size(11.5)
                    .color(self.theme.palette.muted_foreground),
            );
            ui.add_space(6.0);
            let Some(doc) = self.doc.as_mut() else {
                ui.label(
                    RichText::new("No artwork yet").color(self.theme.palette.muted_foreground),
                );
                return;
            };
            let palette = self.theme.palette.clone();
            let multi = ui.input(|i| i.modifiers.command || i.modifiers.shift);
            let printed_ids: Vec<u64> = doc.printed_layers().map(|l| l.id).collect();
            // Only warn when the limit matters: at max size, or when the chosen size reaches it.
            let misfits = self.misfits.clone();
            let film_name = self.settings.film().name.clone();
            let film_area = self.settings.film().printable();
            let misfit_tip = |m: &layout::Misfit| match m.piece {
                None => format!(
                    "Not sliced: the whole design + marks is {:.0} × {:.0} mm, the {film_name} film takes {:.0} × {:.0} mm. Slice this colour to print it at this size.",
                    m.size[0], m.size[1], film_area[0], film_area[1]
                ),
                Some(n) => format!(
                    "Piece {n} is {:.0} × {:.0} mm on film (incl. ticks), the {film_name} film takes {:.0} × {:.0} mm. Slice it smaller.",
                    m.size[0], m.size[1], film_area[0], film_area[1]
                ),
            };
            let mut hovered_piece = None;
            let mut changed = false;
            egui::ScrollArea::vertical().id_salt("tree").max_height((ui.available_height() - 44.0).max(60.0)).show(ui, |ui| {
                for i in (0..doc.layers.len()).rev() {
                    let l = &mut doc.layers[i];
                    let sel = self.selected.contains(&l.id);
                    let n_pieces = l.pieces.len();
                    let open = self.expanded.contains(&l.id) && n_pieces > 1;

                    // Colour row.
                    let (row, row_resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
                    let fill = if sel { palette.accent } else if row_resp.hovered() { palette.accent.gamma_multiply(0.5) } else { Color32::TRANSPARENT };
                    ui.painter().rect_filled(row, 6.0, fill);
                    if let Some(a) = flash_alpha(&self.flash, ui, |f| f.layer == Some(l.id) && f.pieces.is_empty()) {
                        ui.painter().rect_stroke(row, 6.0, Stroke::new(2.0, palette.primary.gamma_multiply(a)), egui::StrokeKind::Inside);
                    }
                    let mut x = row.min.x + 4.0;
                    // Disclosure triangle.
                    let tri = egui::Rect::from_min_size(Pos2::new(x, row.center().y - 7.0), Vec2::splat(14.0));
                    let tri_resp = ui.interact(tri, ui.id().with(("tri", l.id)), Sense::click());
                    if n_pieces > 1 {
                        let c = tri.center();
                        let pts = if open {
                            vec![c + Vec2::new(-4.0, -2.0), c + Vec2::new(4.0, -2.0), c + Vec2::new(0.0, 3.0)]
                        } else {
                            vec![c + Vec2::new(-2.0, -4.0), c + Vec2::new(3.0, 0.0), c + Vec2::new(-2.0, 4.0)]
                        };
                        let col = if tri_resp.hovered() { palette.foreground } else { palette.muted_foreground };
                        ui.painter().add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
                        if tri_resp.clicked() {
                            if open {
                                self.expanded.remove(&l.id);
                            } else {
                                self.expanded.insert(l.id);
                            }
                        }
                    }
                    x += 18.0;
                    // Swatch (colour picker).
                    let sw = egui::Rect::from_min_size(Pos2::new(x, row.center().y - 8.0), Vec2::new(22.0, 16.0));
                    let mut c = l.ink;
                    ui.scope_builder(egui::UiBuilder::new().max_rect(sw), |ui| {
                        ui.spacing_mut().interact_size = Vec2::new(22.0, 16.0);
                        if ui.color_edit_button_srgb(&mut c).changed() {
                            l.ink = c;
                        }
                    });
                    x += 30.0;
                    let text_col = if l.printed { palette.foreground } else { palette.muted_foreground.gamma_multiply(0.7) };
                    ui.painter().text(Pos2::new(x, row.center().y), egui::Align2::LEFT_CENTER, &l.name, egui::FontId::proportional(14.0), text_col);
                    // Eye.
                    let eye = egui::Rect::from_center_size(Pos2::new(row.max.x - 16.0, row.center().y), Vec2::splat(22.0));
                    let eye_resp = ui.interact(eye, ui.id().with(("eye", l.id)), Sense::click());
                    paint_eye(ui.painter(), eye.center(), l.printed, if eye_resp.hovered() { palette.foreground } else { palette.muted_foreground });
                    if eye_resp.on_hover_text(if l.printed { "Printed — click to hide (no film, no screen)" } else { "Hidden — click to print" }).clicked() {
                        l.printed = !l.printed;
                        l.visible = true;
                        changed = true;
                    }
                    let mine: Vec<&layout::Misfit> = misfits.iter().filter(|m| m.layer == l.id).collect();
                    let whole = mine.iter().find(|m| m.piece.is_none());
                    let collapsed_pieces = !open && mine.iter().any(|m| m.piece.is_some());
                    if let Some(m) = whole {
                        warning_badge(ui, Pos2::new(row.max.x - 60.0, row.center().y), &misfit_tip(m), ("warn", l.id, 0));
                    } else if collapsed_pieces {
                        let n = mine.len();
                        let tip = format!("{0} piece(s) are larger than the {1} film at this print size. Expand to see which, then slice them smaller.", n, film_name);
                        warning_badge(ui, Pos2::new(row.max.x - 60.0, row.center().y), &tip, ("warn", l.id, 0));
                    }
                    if l.overprint && l.printed {
                        let tag = egui::Rect::from_center_size(Pos2::new(row.max.x - 84.0, row.center().y), Vec2::new(22.0, 14.0));
                        ui.painter().rect_stroke(tag, 3.0, Stroke::new(1.0, palette.muted_foreground), egui::StrokeKind::Inside);
                        ui.painter().text(tag.center(), egui::Align2::CENTER_CENTER, "OP", egui::FontId::proportional(9.5), palette.muted_foreground);
                        let _ = ui.interact(tag, ui.id().with(("op", l.id)), Sense::hover()).on_hover_text("Overprint: doesn't knock out colours below");
                    }
                    if let Some(o) = printed_ids.iter().position(|id| *id == l.id) {
                        ui.painter().text(
                            Pos2::new(row.max.x - 34.0, row.center().y),
                            egui::Align2::RIGHT_CENTER,
                            format!("#{}", o + 1),
                            egui::FontId::proportional(11.0),
                            palette.muted_foreground,
                        );
                    }
                    if row_resp.clicked() {
                        if multi {
                            if sel {
                                self.selected.retain(|x| *x != l.id);
                            } else {
                                self.selected.push(l.id);
                            }
                        } else {
                            self.selected = vec![l.id];
                            self.expanded.insert(l.id);
                        }
                        self.sel_pieces.clear();
                    }

                    // Piece rows.
                    if open {
                        let mut toggle_hide: Option<usize> = None;
                        for (pi, p) in l.pieces.iter().enumerate() {
                            let key = (l.id, p.number);
                            let on = self.sel_pieces.contains(&key);
                            let (row, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
                            let fill = if on { palette.primary.gamma_multiply(0.16) } else if resp.hovered() { palette.accent.gamma_multiply(0.6) } else { Color32::TRANSPARENT };
                            ui.painter().rect_filled(row, 4.0, fill);
                            if let Some(a) = flash_alpha(&self.flash, ui, |f| f.pieces.contains(&key)) {
                                ui.painter().rect_stroke(row, 4.0, Stroke::new(2.0, palette.primary.gamma_multiply(a)), egui::StrokeKind::Inside);
                            }
                            ui.painter().line_segment(
                                [Pos2::new(row.min.x + 11.0, row.min.y), Pos2::new(row.min.x + 11.0, row.max.y)],
                                Stroke::new(1.0, palette.border),
                            );
                            let dim = p.hidden || !l.printed;
                            let tag = egui::Rect::from_min_size(Pos2::new(row.min.x + 24.0, row.center().y - 7.0), Vec2::new(20.0, 14.0));
                            ui.painter().rect_filled(tag, 3.0, if on { palette.primary } else if dim { palette.muted } else { palette.ring });
                            ui.painter().text(tag.center(), egui::Align2::CENTER_CENTER, format!("{}", p.number), egui::FontId::proportional(10.0), Color32::BLACK);
                            ui.painter().text(
                                Pos2::new(tag.max.x + 8.0, row.center().y),
                                egui::Align2::LEFT_CENTER,
                                format!("Piece {0}", p.number),
                                egui::FontId::proportional(13.0),
                                if dim { palette.muted_foreground.gamma_multiply(0.7) } else if on { palette.foreground } else { palette.muted_foreground },
                            );
                            ui.painter().text(
                                Pos2::new(row.max.x - 34.0, row.center().y),
                                egui::Align2::RIGHT_CENTER,
                                format!("{:.0}×{:.0}", p.bounds.width(), p.bounds.height()),
                                egui::FontId::proportional(11.0),
                                palette.muted_foreground,
                            );
                            if let Some(m) = misfits.iter().find(|m| m.layer == l.id && m.piece == Some(p.number)) {
                                warning_badge(ui, Pos2::new(row.max.x - 92.0, row.center().y), &misfit_tip(m), ("warn", l.id, p.number));
                            }
                            let eye = egui::Rect::from_center_size(Pos2::new(row.max.x - 16.0, row.center().y), Vec2::splat(20.0));
                            let eye_resp = ui.interact(eye, ui.id().with(("peye", l.id, p.number)), Sense::click());
                            paint_eye(ui.painter(), eye.center(), !p.hidden, if eye_resp.hovered() { palette.foreground } else { palette.muted_foreground });
                            if eye_resp.on_hover_text(if p.hidden { "Hidden piece — click to print it" } else { "Click to hide this piece" }).clicked() {
                                toggle_hide = Some(pi);
                            } else if resp.clicked() {
                                let same_layer = self.sel_pieces.first().map(|(lid, _)| *lid == l.id).unwrap_or(true);
                                if multi && same_layer {
                                    if on {
                                        self.sel_pieces.retain(|k| *k != key);
                                    } else {
                                        self.sel_pieces.push(key);
                                    }
                                } else {
                                    self.sel_pieces = vec![key];
                                }
                                self.selected = vec![l.id];
                            }
                            if resp.hovered() {
                                hovered_piece = Some(key);
                            }
                        }
                        if let Some(pi) = toggle_hide {
                            let p = &l.pieces[pi];
                            if p.hidden {
                                let shapes = p.shapes.clone();
                                l.hidden.retain(|q| !crate::layout::piece_contains(&shapes, *q));
                            } else if let Some(a) = crate::layout::piece_anchor(&p.shapes) {
                                l.hidden.push(a);
                            }
                            changed = true;
                        }
                    }
                }
            });
            if changed {
                doc.dirty = true;
            }
            self.hover_piece = hovered_piece;

            ui.separator();
            let has_sel = !self.selected.is_empty();
            ui.horizontal_wrapped(|ui| {
                let theme = &self.theme;
                let b = |ui: &mut egui::Ui, t: &str, en: bool| {
                    Button::new(t)
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .enabled(en)
                        .show(ui, theme)
                };
                if b(ui, "Later", has_sel)
                    .on_hover_text("Print later (move up)")
                    .clicked()
                {
                    move_selected(doc, &self.selected, 1);
                }
                if b(ui, "Earlier", has_sel)
                    .on_hover_text("Print earlier (move down)")
                    .clicked()
                {
                    move_selected(doc, &self.selected, -1);
                }
                if b(ui, "Merge", self.selected.len() > 1)
                    .on_hover_text("Merge the selected colours into one")
                    .clicked()
                {
                    doc.merge_layers(&self.selected);
                    self.selected.truncate(1);
                }
                if Button::new("Delete")
                    .variant(ButtonVariant::Destructive)
                    .size(ButtonSize::Sm)
                    .enabled(has_sel)
                    .show(ui, theme)
                    .clicked()
                {
                    doc.layers.retain(|l| !self.selected.contains(&l.id));
                    self.selected.clear();
                    doc.dirty = true;
                }
            });
        }
    }

    fn layer_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let Some(doc) = self.doc.as_mut() else { return };
        if self.selected.is_empty() {
            ui.label(
                RichText::new("Select a layer on the left or click the artwork.")
                    .color(theme.palette.muted_foreground),
            );
            ui.add_space(8.0);
        }
        if let Some(id) = self.selected.first().copied()
            && let Some(l) = doc.layers.iter_mut().find(|l| l.id == id)
        {
            section(ui, &theme, "Layer", None, |ui| {
                egui::Grid::new("layer_grid").num_columns(2).min_col_width(104.0).spacing([10.0, 7.0]).show(ui, |ui| {
                        prop_label(ui, "Name");
                        ui.text_edit_singleline(&mut l.name);
                        ui.end_row();
                        prop_label(ui, "Ink");
                        ui.horizontal(|ui| {
                            ui.color_edit_button_srgb(&mut l.ink);
                            ui.label(RichText::new(rgb_hex(l.ink)).monospace());
                        });
                        ui.end_row();
                        prop_label(ui, "Spread / choke");
                        let mut sp = l.spread_mm;
                        if ui
                            .add(egui::Slider::new(&mut sp, -1.0..=1.0).suffix(" mm").step_by(0.05))
                            .on_hover_text("Grow (+) or shrink (−) this colour. A small spread on upper colours hides misregistration.")
                            .changed()
                        {
                            l.spread_mm = sp;
                            doc.dirty = true;
                        }
                        ui.end_row();
                        prop_label(ui, "Overprint");
                        let mut op = l.overprint;
                        if toggle(ui, &theme, &mut op, "Don't knock out colours below")
                            .on_hover_text("This colour is printed on top of the colours below, which stay complete. Typical for black outlines: no gaps if the registration is slightly off.")
                            .changed()
                        {
                            l.overprint = op;
                            doc.dirty = true;
                        }
                        ui.end_row();
                        prop_label(ui, "Coverage");
                        ui.label(format!("{:.0} mm² · {} pts", geom::shapes_area(&l.processed), geom::point_count(&l.processed)));
                        ui.end_row();
                        let n = l.pieces.len();
                        let hidden = l.pieces.iter().filter(|p| p.hidden).count();
                        prop_label(ui, "Pieces");
                        ui.label(match (n, hidden) {
                            (0 | 1, _) => "1 (slice it on this page)".to_string(),
                            (n, 0) => format!("{n}"),
                            (n, h) => format!("{0} ({1} hidden)", n, h),
                        });
                        ui.end_row();
                    });
            });
            ui.add_space(8.0);
        }
    }

    fn print_size_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let Some(doc) = self.doc.as_mut() else { return };
        let limits = self.limits.clone();
        section(ui, &theme, "Print size", None, |ui| {
            let mode_before = doc.size_mode;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut doc.size_mode, PrintSizeMode::Max, "Max");
                ui.selectable_value(&mut doc.size_mode, PrintSizeMode::Width, "Custom");
                ui.selectable_value(&mut doc.size_mode, PrintSizeMode::Native, "As imported");
            });
            // DIN formats: the design is fitted into the format (portrait or landscape).
            if let Some(l) = &limits {
                let current = match doc.size_mode {
                    PrintSizeMode::Format(i) => format!("Fit to {0}", crate::doc::DIN_FORMATS[i].0),
                    _ => "Fit to format…".to_string(),
                };
                let aspect = doc.aspect();
                egui::ComboBox::from_id_salt("din_format")
                    .selected_text(current)
                    .width(ui.available_width() - 8.0)
                    .show_ui(ui, |ui| {
                        for (fi, (name, f)) in crate::doc::DIN_FORMATS.into_iter().enumerate() {
                            let w = crate::doc::fit_format_width(f, aspect);
                            let _ = l;
                            let label = RichText::new(format!(
                                "{name}  ({:.0} × {:.0} mm print)",
                                w,
                                w * aspect
                            ));
                            let on = doc.size_mode == PrintSizeMode::Format(fi);
                            if ui.selectable_label(on, label).clicked() {
                                doc.size_mode = PrintSizeMode::Format(fi);
                            }
                        }
                    });
            }
            if let Some(l) = &limits {
                let p = doc.print_size(l.max[0]);
                if mode_before != doc.size_mode && doc.size_mode == PrintSizeMode::Width {
                    doc.print_width_mm = p[0];
                }
                egui::Grid::new("size_grid")
                    .num_columns(2)
                    .min_col_width(104.0)
                    .spacing([10.0, 7.0])
                    .show(ui, |ui| {
                        prop_label(ui, "Width");
                        if doc.size_mode == PrintSizeMode::Width {
                            ui.add(
                                egui::DragValue::new(&mut doc.print_width_mm)
                                    .range(1.0..=2000.0)
                                    .speed(0.5)
                                    .suffix(" mm"),
                            );
                        } else {
                            ui.label(format!("{:.1} mm", p[0]));
                        }
                        ui.end_row();
                        prop_label(ui, "Height");
                        if doc.size_mode == PrintSizeMode::Width {
                            let mut hgt = doc.print_width_mm * doc.aspect();
                            if ui
                                .add(
                                    egui::DragValue::new(&mut hgt)
                                        .range(1.0..=2000.0)
                                        .speed(0.5)
                                        .suffix(" mm"),
                                )
                                .changed()
                            {
                                doc.print_width_mm = hgt / doc.aspect();
                            }
                        } else {
                            ui.label(format!("{:.1} mm", p[1]));
                        }
                        ui.end_row();
                        prop_label(ui, "Max (screen)");
                        ui.label(format!("{:.1} × {:.1} mm", l.max[0], l.max[1]));
                        ui.end_row();
                    });
            }
        });
    }

    fn separation_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let Some(doc) = self.doc.as_mut() else { return };
        section(ui, &theme, "Separation", None, |ui| {
            if toggle(ui, &theme, &mut doc.knockout, "Knock out lower colours")
                .on_hover_text("Areas covered by a later colour are removed from earlier films, so inks don't stack.")
                .changed()
            {
                doc.dirty = true;
            }
            ui.horizontal(|ui| {
                ui.label("Garment / substrate");
                ui.color_edit_button_srgb(&mut doc.substrate);
            });
            ui.checkbox(&mut self.solo, "Show selected layer as film (black)");
        });
    }

    fn screen_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let s = &mut self.settings;
        section(
            ui,
            &theme,
            "Screen",
            Some("Frame size and the clearance the press needs"),
            |ui| {
                preset_combo(
                    ui,
                    "screen_combo",
                    &mut s.screen,
                    &s.screens.iter().map(|x| x.name.clone()).collect::<Vec<_>>(),
                );
                let idx = s.screen.min(s.screens.len() - 1);
                let sc = &mut s.screens[idx];
                egui::Grid::new("screen_grid")
                    .num_columns(2)
                    .min_col_width(104.0)
                    .spacing([10.0, 7.0])
                    .show(ui, |ui| {
                        prop_label(ui, "Name");
                        ui.text_edit_singleline(&mut sc.name);
                        ui.end_row();
                        mm_row(ui, "Outer width", &mut sc.outer_w);
                        mm_row(ui, "Outer height", &mut sc.outer_h);
                        mm_row(ui, "Frame profile", &mut sc.profile);
                        mm_row(ui, "Side clearance", &mut sc.side_clearance);
                        mm_row(ui, "Head clearance", &mut sc.head_clearance);
                    });
                ui.label(
                    RichText::new(
                        "Head clearance = ink reservoir + squeegee run-out at top/bottom.",
                    )
                    .small()
                    .color(theme.palette.muted_foreground),
                );
                ui.horizontal(|ui| {
                    if Button::new("Duplicate")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .show(ui, &theme)
                        .clicked()
                    {
                        let mut c = s.screens[idx].clone();
                        c.name.push_str(" copy");
                        s.screens.push(c);
                        s.screen = s.screens.len() - 1;
                    }
                    if Button::new("Remove")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Sm)
                        .enabled(s.screens.len() > 1)
                        .show(ui, &theme)
                        .clicked()
                    {
                        s.screens.remove(idx);
                        s.screen = 0;
                    }
                });
            },
        );
    }

    fn film_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let s = &mut self.settings;
        section(
            ui,
            &theme,
            "Film",
            Some("Largest transparency your printer takes"),
            |ui| {
                preset_combo(
                    ui,
                    "film_combo",
                    &mut s.film,
                    &s.films.iter().map(|x| x.name.clone()).collect::<Vec<_>>(),
                );
                let idx = s.film.min(s.films.len() - 1);
                let f = &mut s.films[idx];
                egui::Grid::new("film_grid")
                    .num_columns(2)
                    .min_col_width(104.0)
                    .spacing([10.0, 7.0])
                    .show(ui, |ui| {
                        prop_label(ui, "Name");
                        ui.text_edit_singleline(&mut f.name);
                        ui.end_row();
                        mm_row(ui, "Width", &mut f.w);
                        mm_row(ui, "Height", &mut f.h);
                        mm_row(ui, "Printer margin", &mut f.margin);
                    });
                ui.horizontal(|ui| {
                    if Button::new("Duplicate")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .show(ui, &theme)
                        .clicked()
                    {
                        let mut c = s.films[idx].clone();
                        c.name.push_str(" copy");
                        s.films.push(c);
                        s.film = s.films.len() - 1;
                    }
                    if Button::new("Remove")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Sm)
                        .enabled(s.films.len() > 1)
                        .show(ui, &theme)
                        .clicked()
                    {
                        s.films.remove(idx);
                        s.film = 0;
                    }
                });
            },
        );
    }

    fn marks_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let s = &mut self.settings;
        section(ui, &theme, "Registration marks", None, |ui| {
            let mk = &mut s.marks;
            toggle(ui, &theme, &mut mk.enabled, "Add marks");
            ui.add_enabled_ui(mk.enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut mk.style, MarkStyle::CrossCircle, "Target");
                    ui.selectable_value(&mut mk.style, MarkStyle::Cross, "Cross");
                    ui.selectable_value(&mut mk.style, MarkStyle::Corner, "Corner crops");
                });
                if mk.style != MarkStyle::Corner {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut mk.placement, MarkPlacement::Sides, "Sides");
                        ui.selectable_value(&mut mk.placement, MarkPlacement::Corners, "Corners");
                        ui.selectable_value(&mut mk.placement, MarkPlacement::All, "Both");
                    });
                }
                egui::Grid::new("marks_grid")
                    .num_columns(2)
                    .min_col_width(104.0)
                    .spacing([10.0, 7.0])
                    .show(ui, |ui| {
                        mm_row(ui, "Size", &mut mk.size);
                        mm_row(ui, "Gap to artwork", &mut mk.gap);
                        prop_label(ui, "Line weight");
                        ui.add(
                            egui::DragValue::new(&mut mk.stroke)
                                .range(0.05..=2.0)
                                .speed(0.01)
                                .suffix(" mm"),
                        );
                        ui.end_row();
                    });
            });
            toggle(
                ui,
                &theme,
                &mut mk.label,
                "Label films (colour, order, job)",
            );
        });
    }

    fn film_arrangement_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let s = &mut self.settings;
        section(ui, &theme, "Film arrangement", None, |ui| {
            ui.set_min_width(250.0);
            ui.label(
                RichText::new("Colours are sliced into pieces on the Slice page.")
                    .small()
                    .color(theme.palette.muted_foreground),
            );
            toggle(ui, &theme, &mut s.piece_ticks, "Corner marks on pieces")
                .on_hover_text("L-shaped marks at the corners of each piece. The screen guide shows the same marks, so film pieces can be placed exactly. They need space around every piece.");
            ui.add_enabled_ui(s.piece_ticks, |ui| {
                egui::Grid::new("tick_grid")
                    .num_columns(2)
                    .min_col_width(104.0)
                    .spacing([10.0, 7.0])
                    .show(ui, |ui| {
                        prop_label(ui, "Mark length");
                        ui.add(
                            egui::DragValue::new(&mut s.tick_len)
                                .range(0.5..=20.0)
                                .speed(0.1)
                                .suffix(" mm"),
                        );
                        ui.end_row();
                        prop_label(ui, "Gap to artwork");
                        ui.add(
                            egui::DragValue::new(&mut s.tick_gap)
                                .range(0.0..=20.0)
                                .speed(0.1)
                                .suffix(" mm"),
                        );
                        ui.end_row();
                    });
            });
            let (side, bottom) = layout::part_margins(s);
            ui.label(
                RichText::new(format!(
                    "Space around each piece: {side:.1} mm (bottom {bottom:.1} mm incl. label)"
                ))
                .size(11.5)
                .color(theme.palette.muted_foreground),
            );
            toggle(
                ui,
                &theme,
                &mut s.allow_rotation,
                "Rotate pieces on film to save space",
            );
            toggle(
                ui,
                &theme,
                &mut s.mirror_films,
                "Mirror films (emulsion down)",
            );
            egui::Grid::new("arr_grid")
                .num_columns(2)
                .min_col_width(104.0)
                .spacing([10.0, 7.0])
                .show(ui, |ui| {
                    mm_row(ui, "Gap between pieces", &mut s.gap);
                });
        });
    }

    fn screen_arrangement_card(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let s = &mut self.settings;
        section(ui, &theme, "Screen arrangement", None, |ui| {
            ui.set_min_width(250.0);
            toggle(ui, &theme, &mut s.screen_free, "Arrange pieces freely (ganged motifs)")
                .on_hover_text("Packs the individual pieces onto the screens instead of keeping the design together. Tape off what you don't print in a pass. Not for registered multi-colour prints of the whole design.");
            toggle(ui, &theme, &mut s.rotate_on_screen, "Design may be rotated 90° on the screen")
                .on_hover_text("Uses the longer side of the print area. The substrate is placed rotated on the press.");
            toggle(
                ui,
                &theme,
                &mut s.multi_per_screen,
                "Several colours per screen",
            );
            toggle(
                ui,
                &theme,
                &mut s.marks_on_screen,
                "Marks must fit on screen",
            );
        });
    }

    /// The constraint calculator: shows how the max print size is derived and what the
    /// arrangement needs.
    fn calculator(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let s = &self.settings;
        let sc = s.screen();
        let f = s.film();
        let [iw, ih] = sc.inner();
        let [pw, ph] = sc.print_area();
        let [fw, fh] = f.printable();
        let m = s.marks.margin();
        section(ui, &theme, "Size calculator", None, |ui| {
            let row = |ui: &mut egui::Ui, k: &str, v: String| {
                ui.label(RichText::new(k).color(theme.palette.muted_foreground));
                ui.label(RichText::new(v).monospace());
                ui.end_row();
            };
            egui::Grid::new("calc_grid")
                .num_columns(2)
                .min_col_width(104.0)
                .spacing([10.0, 5.0])
                .show(ui, |ui| {
                    row(ui, "Screen inside", format!("{iw:.0} × {ih:.0}"));
                    row(ui, "Screen print area", format!("{pw:.0} × {ph:.0}"));
                    row(ui, "Film printable", format!("{fw:.0} × {fh:.0}"));
                    row(ui, "Marks + label border", format!("{m:.1} each side"));
                });
            let (Some(doc), Some(l)) = (&self.doc, &self.limits) else {
                ui.label(
                    RichText::new("Open artwork to get its max print size.")
                        .color(theme.palette.muted_foreground),
                );
                return;
            };
            ui.separator();
            let print = doc.print_size(l.max[0]);
            egui::Grid::new("calc_grid2")
                .num_columns(2)
                .min_col_width(104.0)
                .spacing([10.0, 5.0])
                .show(ui, |ui| {
                    row(ui, "Design aspect", format!("1 : {:.3}", doc.aspect()));
                    row(
                        ui,
                        "Max (screen)",
                        format!(
                            "{:.1} × {:.1}{}",
                            l.max[0],
                            l.max[1],
                            if l.from_screen.rotated {
                                " (rotated)"
                            } else {
                                ""
                            }
                        ),
                    );
                    row(
                        ui,
                        "Without slicing",
                        format!("{:.1} × {:.1}", l.unsliced.art[0], l.unsliced.art[1]),
                    );
                    row(
                        ui,
                        "Current print size",
                        format!("{:.1} × {:.1}", print[0], print[1]),
                    );
                });
            if let Some(films) = &self.films {
                ui.separator();
                egui::Grid::new("calc_grid3")
                    .num_columns(2)
                    .min_col_width(104.0)
                    .spacing([10.0, 5.0])
                    .show(ui, |ui| {
                        for layer in doc.printed_layers() {
                            let n = layer.pieces.iter().filter(|p| !p.hidden).count();
                            let text = if n <= 1 {
                                "1 piece".to_string()
                            } else {
                                format!("{n} pieces")
                            };
                            row(ui, &layer.name, text);
                        }
                        row(
                            ui,
                            "Film sheets",
                            format!(
                                "{} ({:.0}% used)",
                                films.sheets,
                                films.utilisation() * 100.0
                            ),
                        );
                        if let Some(screens) = &self.screens {
                            row(ui, "Screens", format!("{}", screens.sheets));
                        }
                    });
            }
            ui.add_space(4.0);
            let n = self.misfits.len();
            let text = if n == 0 {
                "Everything fits the film".to_string()
            } else {
                format!("{0} to slice smaller (see Slice)", n)
            };
            badge(
                ui,
                &theme,
                BadgeProps::new(&text).variant(if n == 0 {
                    BadgeVariant::Secondary
                } else {
                    BadgeVariant::Destructive
                }),
            );
            if n > 0 {
                ui.label(
                    RichText::new("Pieces larger than the film are marked with a warning on the Slice page. Slice them, then films are arranged automatically.")
                        .small()
                        .color(theme.palette.muted_foreground),
                );
            }
        });
    }

    // -----------------------------------------------------------------------
    // Canvases
    // -----------------------------------------------------------------------

    fn empty_state(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let p = ui.painter_at(rect);
        render::background(
            &p,
            rect,
            self.theme.palette.background,
            self.theme.palette.border,
        );
        let card_rect = egui::Rect::from_center_size(rect.center(), Vec2::new(460.0, 420.0));
        let theme = self.theme.clone();
        let mut open_example = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(card_rect), |ui| {
            section(
                ui,
                &theme,
                "Start with your artwork",
                Some("Drop an SVG (vector), a PNG/JPG (will be vectorized) or a .melon project anywhere in this window."),
                |ui| {
                    ui.label(
                        RichText::new("Colours become layers → slice them into pieces → films and screens with registration marks.")
                            .color(theme.palette.muted_foreground),
                    );
                    ui.add_space(8.0);
                    if primary_button(ui, &theme, "Open artwork or project…", true).clicked() {
                        self.io.open_dialog(ui.ctx());
                    }
                },
            );
            section(ui, &theme, "Examples", Some("Try the workflow with a bundled file"), |ui| {
                for (i, ex) in EXAMPLES.iter().enumerate() {
                    let resp = ui
                        .horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(ex.title).strong());
                                ui.label(RichText::new(ex.description).size(11.5).color(theme.palette.muted_foreground));
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                Button::new("Open").variant(ButtonVariant::Outline).size(ButtonSize::Sm).show(ui, &theme)
                            })
                            .inner
                        })
                        .inner;
                    if resp.clicked() {
                        open_example = Some(i);
                    }
                    if i + 1 < EXAMPLES.len() {
                        ui.separator();
                    }
                }
            });
        });
        if let Some(i) = open_example {
            self.open_example(i);
        }
    }

    fn open_example(&mut self, i: usize) {
        let ex = &EXAMPLES[i];
        self.load(OpenedFile {
            name: ex.file.to_string(),
            bytes: ex.bytes.to_vec(),
        });
        // Examples are not files on disk: Save asks for a location.
        self.project_path = None;
    }

    fn canvas_header(&self, ui: &mut egui::Ui, rect: egui::Rect, title: &str) -> egui::Rect {
        let bar = egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), CANVAS_HEADER_H));
        ui.painter()
            .rect_filled(bar, 0.0, self.theme.palette.background);
        ui.painter().line_segment(
            [bar.left_bottom(), bar.right_bottom()],
            Stroke::new(1.0, self.theme.palette.border),
        );
        ui.painter().text(
            bar.left_center() + Vec2::new(12.0, 0.0),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(13.0),
            self.theme.palette.foreground,
        );
        egui::Rect::from_min_max(Pos2::new(rect.min.x, bar.max.y), rect.max)
    }

    /// Design view. With `edit` (Separate page) it offers piece selection, combine and the
    /// scissors (lasso) tool.
    fn design_canvas(&mut self, ui: &mut egui::Ui, rect: egui::Rect, edit: bool) {
        let canvas = self.canvas_header(ui, rect, if edit { "" } else { "Design" });
        let print = self.print_size();
        let theme = self.theme.clone();
        let mut fit = false;
        // Header: tools (left) and fit (right).
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(
                rect.min + Vec2::new(8.0, 0.0),
                Pos2::new(rect.max.x - 8.0, rect.min.y + CANVAS_HEADER_H),
            )),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::new("Fit")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Sm)
                            .show(ui, &theme)
                            .clicked()
                        {
                            fit = true;
                        }
                        ui.label(
                            RichText::new(format!("{:.0} × {:.0} mm", print[0], print[1]))
                                .color(theme.palette.muted_foreground),
                        );
                    });
                });
            },
        );

        let resp = ui.interact(
            canvas,
            ui.id().with("design_canvas"),
            Sense::click_and_drag(),
        );
        let world = geom::Rect::from_xywh(0.0, 0.0, print[0], print[1]);
        // The view works in design units (import scale), so changing the print size or
        // switching colours never moves or zooms the canvas.
        let art_w = self
            .doc
            .as_ref()
            .map(|d| d.art.width())
            .unwrap_or(1.0)
            .max(1e-9);
        let art_h = self
            .doc
            .as_ref()
            .map(|d| d.art.height())
            .unwrap_or(1.0)
            .max(1e-9);
        let k = (print[0] / art_w).max(1e-9);
        let pad = 0.08 * art_w.max(art_h);
        self.design_view.ensure_fit(
            canvas,
            geom::Rect::from_xywh(-pad, -pad, art_w + 2.0 * pad, art_h + 2.0 * pad),
            fit,
        );
        self.design_view
            .interact(ui, canvas, &resp, self.tool == Tool::Select || !edit);
        let dv = DesignView {
            view: self.design_view,
            canvas,
            k,
        };
        let painter = ui.painter_at(canvas);
        render::background(
            &painter,
            canvas,
            self.theme.palette.muted,
            self.theme.palette.border,
        );

        let Some(doc) = &self.doc else { return };
        let pad = 0.06 * print[0].max(print[1]);
        let garment = geom::Rect {
            min: [-pad, -pad],
            max: [print[0] + pad, print[1] + pad],
        };
        painter.rect_filled(dv.rect(garment), 4.0, c32(doc.substrate));

        let solo = self.solo && !self.selected.is_empty();
        for l in &doc.layers {
            if !l.printed || !(l.visible || solo) {
                continue;
            }
            let color = if solo {
                if self.selected.contains(&l.id) {
                    Color32::BLACK
                } else {
                    continue;
                }
            } else {
                c32(l.ink)
            };
            let t = self
                .cache
                .get(&format!("layer{}", l.id), doc.generation, || {
                    l.processed.clone()
                });
            painter.add(render::mesh(t, color, |v| {
                dv.pt([v[0] as f64, v[1] as f64])
            }));
        }
        painter.rect_stroke(
            dv.rect(world),
            0.0,
            Stroke::new(1.0, Color32::from_black_alpha(60)),
            egui::StrokeKind::Outside,
        );

        // Pieces of the selected colour(s), numbered as on the films.
        if let Some(films) = &self.films {
            for p in films
                .pieces
                .iter()
                .filter(|p| p.part > 0 && self.selected.contains(&p.layer))
            {
                let b = geom::bounds(&p.art);
                let r = geom::Rect {
                    min: [b.min[0] + p.origin[0], b.min[1] + p.origin[1]],
                    max: [b.max[0] + p.origin[0], b.max[1] + p.origin[1]],
                };
                let sr = dv.rect(r).expand(2.0);
                let picked = self.sel_pieces.contains(&(p.layer, p.part));
                if self.hover_piece == Some((p.layer, p.part)) {
                    painter.rect_filled(sr, 0.0, theme.palette.ring.gamma_multiply(0.25));
                }
                if picked {
                    painter.rect_filled(sr, 0.0, theme.palette.ring.gamma_multiply(0.12));
                    painter.rect_stroke(
                        sr,
                        0.0,
                        Stroke::new(2.0, theme.palette.ring),
                        egui::StrokeKind::Outside,
                    );
                } else {
                    dashed_rect(&painter, sr, theme.palette.ring);
                }
                let tag = egui::Rect::from_min_size(
                    sr.left_top() - Vec2::new(0.0, 16.0),
                    Vec2::new(22.0, 15.0),
                );
                painter.rect_filled(
                    tag,
                    3.0,
                    if picked {
                        theme.palette.primary
                    } else {
                        theme.palette.ring
                    },
                );
                painter.text(
                    tag.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("{}", p.part),
                    egui::FontId::proportional(11.0),
                    Color32::BLACK,
                );
            }
        }

        if !edit {
            return;
        }
        self.floating_toolbar(ui, canvas);

        let cut_col = Color32::from_rgb(255, 80, 60);
        let tool_hint = |text: &str| {
            let galley = painter.layout_no_wrap(
                text.to_string(),
                egui::FontId::proportional(12.0),
                theme.palette.foreground,
            );
            let r = egui::Rect::from_min_size(
                Pos2::new(
                    canvas.center().x - galley.size().x / 2.0 - 10.0,
                    canvas.max.y - galley.size().y - 26.0,
                ),
                galley.size() + Vec2::new(20.0, 10.0),
            );
            painter.rect_filled(r, 8.0, theme.palette.card);
            painter.rect_stroke(
                r,
                8.0,
                Stroke::new(1.0, theme.palette.border),
                egui::StrokeKind::Inside,
            );
            painter.galley(
                r.min + Vec2::new(10.0, 5.0),
                galley,
                theme.palette.foreground,
            );
        };
        if self.tool != Tool::Select && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        match self.tool {
            Tool::Path => {
                let pts: Vec<Pos2> = self.lasso.iter().map(|p| dv.pt(*p)).collect();
                if pts.len() >= 2 {
                    painter.add(egui::Shape::dashed_line(
                        &pts,
                        Stroke::new(1.5, cut_col),
                        6.0,
                        3.0,
                    ));
                }
                if let (Some(last), Some(hover)) = (pts.last(), resp.hover_pos()) {
                    painter.line_segment(
                        [*last, hover],
                        Stroke::new(1.0, cut_col.gamma_multiply(0.6)),
                    );
                }
                for (i, p) in pts.iter().enumerate() {
                    painter.circle_filled(*p, if i == 0 { 5.0 } else { 3.0 }, cut_col);
                }
                if self.lasso.is_empty() {
                    tool_hint(
                        "Path: click points around the part to cut off · click the first point, double-click or Enter to cut · Esc cancels",
                    );
                }
            }
            Tool::Rect => {
                if let (Some(a), Some(pos)) = (self.tool_drag, ui.input(|i| i.pointer.latest_pos()))
                {
                    let r = egui::Rect::from_two_pos(dv.pt(a), pos);
                    painter.rect_filled(r, 0.0, cut_col.gamma_multiply(0.08));
                    dashed_rect(&painter, r, cut_col);
                    let b = dv.world(pos);
                    painter.text(
                        r.right_bottom() + Vec2::new(6.0, 4.0),
                        egui::Align2::LEFT_TOP,
                        format!("{:.0} × {:.0} mm", (b[0] - a[0]).abs(), (b[1] - a[1]).abs()),
                        egui::FontId::proportional(11.0),
                        cut_col,
                    );
                } else {
                    tool_hint(
                        "Rectangle: drag around the part to cut off · release to make it a new piece",
                    );
                }
            }
            Tool::Razor => {
                if let (Some(a), Some(pos)) = (self.tool_drag, ui.input(|i| i.pointer.latest_pos()))
                {
                    let pa = dv.pt(a);
                    let dir = (pos - pa).normalized();
                    if dir.is_finite() && (pos - pa).length() > 2.0 {
                        // Faint extension: the cut runs to the piece boundary on both sides.
                        let far = canvas.width().max(canvas.height()) * 2.0;
                        painter.add(egui::Shape::dashed_line(
                            &[pa - dir * far, pa + dir * far],
                            Stroke::new(1.0, cut_col.gamma_multiply(0.45)),
                            5.0,
                            4.0,
                        ));
                        painter.line_segment([pa, pos], Stroke::new(2.0, cut_col));
                        painter.circle_filled(pa, 3.0, cut_col);
                    }
                } else {
                    tool_hint(
                        "Razor: drag a straight line across a piece · it is sliced from boundary to boundary",
                    );
                }
            }
            Tool::Select => {}
        }

        let (enter, esc, backspace) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Backspace),
            )
        });
        let typing = ui.ctx().wants_keyboard_input();
        let (cmd, cmd_g, cmd_shift_g, cmd_z) = ui.input(|i| {
            let g = i.key_pressed(egui::Key::G) && i.modifiers.command;
            (
                i.modifiers.command,
                g && !i.modifiers.shift,
                g && i.modifiers.shift,
                i.key_pressed(egui::Key::Z) && i.modifiers.command,
            )
        });
        if !typing {
            if cmd_g {
                self.combine_selected();
            }
            if cmd_shift_g {
                self.separate_selected();
            }
            let _ = cmd_z; // handled globally
            if !cmd {
                for (key, tool) in [
                    (egui::Key::V, Tool::Select),
                    (egui::Key::P, Tool::Path),
                    (egui::Key::M, Tool::Rect),
                    (egui::Key::K, Tool::Razor),
                ] {
                    if ui.input(|i| i.key_pressed(key)) {
                        self.tool = tool;
                        self.lasso.clear();
                        self.tool_drag = None;
                    }
                }
            }
        }

        match self.tool {
            Tool::Path => {
                if esc {
                    self.lasso.clear();
                }
                if backspace && !typing {
                    self.lasso.pop();
                }
                let mut close = enter && self.lasso.len() >= 3;
                if resp.double_clicked() && self.lasso.len() >= 3 {
                    close = true;
                } else if resp.clicked_by(egui::PointerButton::Primary)
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    let near_start = self
                        .lasso
                        .first()
                        .map(|p| dv.pt(*p).distance(pos) < 9.0)
                        .unwrap_or(false);
                    if near_start && self.lasso.len() >= 3 {
                        close = true;
                    } else {
                        self.lasso.push(dv.world(pos));
                    }
                }
                if close {
                    let lasso = std::mem::take(&mut self.lasso);
                    self.apply_cut(lasso, None);
                }
            }
            Tool::Rect | Tool::Razor => {
                if esc {
                    self.tool_drag = None;
                }
                if resp.drag_started_by(egui::PointerButton::Primary) {
                    // Start where the button went down, not where the drag was recognised.
                    let origin = ui
                        .input(|i| i.pointer.press_origin())
                        .or_else(|| resp.interact_pointer_pos());
                    self.tool_drag = origin.map(|p| dv.world(p));
                }
                if self.tool_drag.is_some()
                    && let Some(p) = ui.input(|i| i.pointer.latest_pos())
                {
                    self.tool_drag_end = Some(p);
                }
                if resp.drag_stopped() {
                    let end = self
                        .tool_drag_end
                        .take()
                        .or_else(|| resp.interact_pointer_pos());
                    if let (Some(a), Some(pos)) = (self.tool_drag.take(), end) {
                        let b = dv.world(pos);
                        if self.tool == Tool::Rect {
                            if (b[0] - a[0]).abs() > 0.5 && (b[1] - a[1]).abs() > 0.5 {
                                let r = vec![a, [b[0], a[1]], b, [a[0], b[1]]];
                                self.apply_cut(r, None);
                            }
                        } else if ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt() > 0.5 {
                            self.apply_razor(a, b);
                        }
                    }
                }
            }
            Tool::Select => {
                if esc {
                    self.sel_pieces.clear();
                }
                if resp.clicked()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    let w = dv.world(p);
                    let multi = ui.input(|i| i.modifiers.command || i.modifiers.shift);
                    self.click_select(w, multi);
                }
            }
        }

        // Right-click menu.
        let n_sel = self.sel_pieces.len();
        resp.context_menu(|ui| {
            if ui
                .add_enabled(
                    n_sel >= 2,
                    egui::Button::new(format!("Combine {0} pieces", n_sel)),
                )
                .clicked()
            {
                self.combine_selected();
                ui.close();
            }
            if ui
                .add_enabled(n_sel >= 1, egui::Button::new("Split apart (undo combine)"))
                .clicked()
            {
                self.separate_selected();
                ui.close();
            }
            for (label, tool) in [
                ("Path tool", Tool::Path),
                ("Rectangle tool", Tool::Rect),
                ("Razor tool", Tool::Razor),
            ] {
                if ui.button(label).clicked() {
                    self.tool = tool;
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .add_enabled(!self.history.undo.is_empty(), egui::Button::new("Undo"))
                .clicked()
            {
                self.undo(ui.ctx());
                ui.close();
            }
            if ui.button("Reset pieces of this colour").clicked() {
                self.reset_piece_edits();
                ui.close();
            }
        });
    }

    /// Floating toolbar at the top of the design canvas: tools | piece actions | history.
    fn floating_toolbar(&mut self, ui: &mut egui::Ui, canvas: egui::Rect) {
        let theme = self.theme.clone();
        let n = self.sel_pieces.len();
        let layer = self
            .selected
            .first()
            .and_then(|id| self.doc.as_ref().and_then(|d| d.layer(*id)));
        let edits = layer.map(|l| l.edits.len() + l.hidden.len()).unwrap_or(0);
        let has_layer = layer.is_some();

        enum Item {
            Btn(Icon, bool, bool, &'static str),
            Sep,
        }
        let items = [
            Item::Btn(
                Icon::Select,
                self.tool == Tool::Select,
                true,
                "Select  V\nClick pieces · Shift/⌘-click for more",
            ),
            Item::Btn(
                Icon::Path,
                self.tool == Tool::Path,
                has_layer,
                "Path  P\nClick points around what to cut off · click the first point, double-click or Enter to cut · Esc cancels",
            ),
            Item::Btn(
                Icon::Rect,
                self.tool == Tool::Rect,
                has_layer,
                "Rectangle  M\nDrag a rectangle · on release it becomes a new piece",
            ),
            Item::Btn(
                Icon::Razor,
                self.tool == Tool::Razor,
                has_layer,
                "Razor  K\nDrag a straight line across a piece · sliced from boundary to boundary",
            ),
            Item::Sep,
            Item::Btn(
                Icon::Combine,
                false,
                n >= 2,
                "Combine  ⌘G\nJoin the selected pieces",
            ),
            Item::Btn(
                Icon::Split,
                false,
                n >= 1,
                "Split apart  Shift+⌘G\nUndo combines of the selected pieces",
            ),
            Item::Sep,
            Item::Btn(
                Icon::Undo,
                false,
                !self.history.undo.is_empty(),
                "Undo  ⌘Z\nUndo the last change (anywhere)",
            ),
            Item::Btn(
                Icon::Reset,
                false,
                edits > 0,
                "Reset\nMake this colour one piece again",
            ),
        ];
        let btn = 30.0;
        let gap = 2.0;
        let sep_w = 11.0;
        let pad = 5.0;
        let width: f32 = items
            .iter()
            .map(|i| match i {
                Item::Btn(..) => btn + gap,
                Item::Sep => sep_w,
            })
            .sum::<f32>()
            - gap
            + 2.0 * pad;
        let bar = egui::Rect::from_min_size(
            Pos2::new(canvas.center().x - width / 2.0, canvas.min.y + 12.0),
            Vec2::new(width, btn + 2.0 * pad),
        );
        let p = ui.painter();
        p.add(
            egui::epaint::RectShape::filled(
                bar.translate(Vec2::new(0.0, 3.0)),
                10.0,
                Color32::from_black_alpha(70),
            )
            .with_blur_width(10.0),
        );
        p.rect_filled(bar, 10.0, theme.palette.card);
        p.rect_stroke(
            bar,
            10.0,
            Stroke::new(1.0, theme.palette.border),
            egui::StrokeKind::Inside,
        );
        // Swallow clicks on the bar background so they don't reach the canvas.
        let _ = ui.interact(bar, ui.id().with("toolbar_bg"), Sense::click_and_drag());

        let mut x = bar.min.x + pad;
        let mut clicked = None;
        for (idx, item) in items.iter().enumerate() {
            match item {
                Item::Sep => {
                    let cx = x + sep_w / 2.0 - gap / 2.0;
                    ui.painter().line_segment(
                        [
                            Pos2::new(cx, bar.min.y + 9.0),
                            Pos2::new(cx, bar.max.y - 9.0),
                        ],
                        Stroke::new(1.0, theme.palette.border),
                    );
                    x += sep_w;
                }
                Item::Btn(icon, active, enabled, tip) => {
                    let r =
                        egui::Rect::from_min_size(Pos2::new(x, bar.min.y + pad), Vec2::splat(btn));
                    let resp = ui.interact(
                        r,
                        ui.id().with(("tb", idx)),
                        if *enabled {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
                    let bg = if *active {
                        theme.palette.primary
                    } else if resp.hovered() && *enabled {
                        theme.palette.accent
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(r, 7.0, bg);
                    let col = if *active {
                        theme.palette.primary_foreground
                    } else if *enabled {
                        theme.palette.foreground
                    } else {
                        theme.palette.muted_foreground.gamma_multiply(0.45)
                    };
                    paint_icon(ui.painter(), r.center(), *icon, col);
                    if resp.on_hover_text(*tip).clicked() {
                        clicked = Some(*icon);
                    }
                    x += btn + gap;
                }
            }
        }
        if n > 0 {
            let chip = egui::Rect::from_min_size(
                Pos2::new(bar.max.x + 8.0, bar.center().y - 11.0),
                Vec2::new(86.0, 22.0),
            );
            ui.painter().rect_filled(chip, 11.0, theme.palette.card);
            ui.painter().rect_stroke(
                chip,
                11.0,
                Stroke::new(1.0, theme.palette.border),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                chip.center(),
                egui::Align2::CENTER_CENTER,
                format!("{0} selected", n),
                egui::FontId::proportional(12.0),
                theme.palette.foreground,
            );
        }
        match clicked {
            Some(Icon::Select) => {
                self.tool = Tool::Select;
                self.lasso.clear();
            }
            Some(Icon::Path) => {
                self.tool = Tool::Path;
                self.lasso.clear();
            }
            Some(Icon::Rect) => {
                self.tool = Tool::Rect;
                self.lasso.clear();
            }
            Some(Icon::Razor) => {
                self.tool = Tool::Razor;
                self.lasso.clear();
            }
            Some(Icon::Combine) => self.combine_selected(),
            Some(Icon::Split) => self.separate_selected(),
            Some(Icon::Undo) => self.undo(ui.ctx()),
            Some(Icon::Redo) => self.redo(ui.ctx()),
            Some(Icon::Reset) => self.reset_piece_edits(),
            None => {}
        }
    }

    /// Selects the piece (or at least the colour) under a design point.
    fn click_select(&mut self, w: Pt, multi: bool) {
        let Some(doc) = &self.doc else { return };
        // Pieces first: prefer the currently selected colour, then top-most printed colours.
        let mut order: Vec<u64> = self.selected.clone();
        order.extend(
            doc.layers
                .iter()
                .rev()
                .filter(|l| l.printed && l.visible)
                .map(|l| l.id),
        );
        let mut hit_piece: Option<(u64, usize)> = None;
        if let Some(films) = &self.films {
            'outer: for id in &order {
                for p in films.pieces.iter().filter(|p| p.layer == *id && p.part > 0) {
                    let local = [w[0] - p.origin[0], w[1] - p.origin[1]];
                    if p.art.iter().any(|sh| layout::inside_shape(sh, local)) {
                        hit_piece = Some((p.layer, p.part));
                        break 'outer;
                    }
                }
            }
        }
        match hit_piece {
            Some((layer, part)) => {
                let same_layer = self
                    .sel_pieces
                    .first()
                    .map(|(l, _)| *l == layer)
                    .unwrap_or(true);
                if multi && same_layer {
                    if let Some(i) = self.sel_pieces.iter().position(|x| *x == (layer, part)) {
                        self.sel_pieces.remove(i);
                    } else {
                        self.sel_pieces.push((layer, part));
                    }
                } else {
                    self.sel_pieces = vec![(layer, part)];
                }
                self.selected = vec![layer];
            }
            None => {
                let hit = doc
                    .layers
                    .iter()
                    .rev()
                    .find(|l| l.printed && l.visible && hit_shapes(&l.processed, w))
                    .map(|l| l.id);
                self.sel_pieces.clear();
                match (hit, multi) {
                    (Some(id), true) => {
                        if !self.selected.contains(&id) {
                            self.selected.push(id)
                        }
                    }
                    (Some(id), false) => self.selected = vec![id],
                    (None, false) => self.selected.clear(),
                    _ => {}
                }
            }
        }
    }

    /// Print coordinates → import coordinates (where piece edits are stored).
    fn to_raw(&self, p: Pt) -> Pt {
        let Some(doc) = &self.doc else { return p };
        let k = self.print_size()[0] / doc.art.width().max(1e-9);
        [
            p[0] / k.max(1e-9) + doc.art.min[0],
            p[1] / k.max(1e-9) + doc.art.min[1],
        ]
    }

    fn piece_edited(&mut self, msg: String) {
        if let Some(doc) = self.doc.as_mut() {
            doc.dirty = true;
        }
        self.sel_pieces.clear();
        self.status = msg;
    }

    fn apply_cut(&mut self, lasso: Vec<Pt>, scope: Option<Pt>) {
        let Some(doc) = &self.doc else { return };
        // Target colour: the selected one, else the top-most colour under the lasso.
        let target = self.selected.first().copied().or_else(|| {
            let c = lasso
                .iter()
                .fold([0.0, 0.0], |a, p| [a[0] + p[0], a[1] + p[1]]);
            let c = [c[0] / lasso.len() as f64, c[1] / lasso.len() as f64];
            doc.layers
                .iter()
                .rev()
                .find(|l| l.printed && hit_shapes(&l.processed, c))
                .map(|l| l.id)
        });
        let Some(id) = target else {
            self.status = "Select a colour first, then cut".into();
            return;
        };
        let raw: Vec<Pt> = lasso.iter().map(|p| self.to_raw(*p)).collect();
        self.push_cut(id, raw, scope);
    }

    /// Stores a cut (import coordinates) and selects the new piece once pieces are rebuilt.
    fn push_cut(&mut self, id: u64, region: Vec<Pt>, scope: Option<Pt>) {
        if let Some(l) = self
            .doc
            .as_mut()
            .and_then(|d| d.layers.iter_mut().find(|l| l.id == id))
        {
            let bit = layout::cut_count(&l.edits);
            l.edits.push(crate::doc::PieceEdit::Cut(region, scope));
            let name = l.name.clone();
            self.selected = vec![id];
            self.expanded.insert(id);
            self.piece_edited(format!("Cut {0}", name));
            self.pending_select = Some((id, bit));
        }
    }

    /// Razor: slice the piece crossed by the line a→b (print coordinates) from boundary to
    /// boundary — the line is extended across the whole piece.
    fn apply_razor(&mut self, a: Pt, b: Pt) {
        let Some(doc) = &self.doc else { return };
        let (ra, rb) = (self.to_raw(a), self.to_raw(b));
        // Candidate colours: the selected one first, then all printed ones top-down.
        let mut order: Vec<u64> = self.selected.clone();
        order.extend(doc.layers.iter().rev().filter(|l| l.printed).map(|l| l.id));
        let samples: Vec<Pt> = (0..=64)
            .map(|i| {
                let t = i as f64 / 64.0;
                [ra[0] + (rb[0] - ra[0]) * t, ra[1] + (rb[1] - ra[1]) * t]
            })
            .collect();
        let mut target: Option<(u64, Pt, geom::Rect)> = None;
        'outer: for id in order {
            let Some(l) = doc.layer(id) else { continue };
            let mut best: Option<(usize, &crate::doc::PieceInfo)> = None;
            for p in l.pieces.iter().filter(|p| !p.hidden) {
                let hits = samples
                    .iter()
                    .filter(|q| layout::piece_contains(&p.shapes, **q))
                    .count();
                if hits > 0 && best.map(|b| hits > b.0).unwrap_or(true) {
                    best = Some((hits, p));
                }
            }
            if let Some((_, p)) = best
                && let Some(anchor) = layout::piece_anchor(&p.shapes)
            {
                target = Some((id, anchor, p.bounds));
                break 'outer;
            }
        }
        let Some((id, anchor, bounds)) = target else {
            self.status = "Razor: draw the line across a piece".into();
            return;
        };
        let pad = 1.0 + bounds.width().max(bounds.height()) * 0.01;
        let area = geom::Rect {
            min: [bounds.min[0] - pad, bounds.min[1] - pad],
            max: [bounds.max[0] + pad, bounds.max[1] + pad],
        };
        let region = layout::half_plane_region(ra, rb, area);
        if region.len() < 3 {
            self.status = "Razor: the line misses the piece".into();
            return;
        }
        self.push_cut(id, region, Some(anchor));
    }

    fn combine_selected(&mut self) {
        let (Some(films), Some(&(layer, _))) = (&self.films, self.sel_pieces.first()) else {
            return;
        };
        let mut points = Vec::new();
        for (l, part) in &self.sel_pieces {
            if let Some(p) = films
                .pieces
                .iter()
                .find(|p| p.layer == *l && p.part == *part)
            {
                // Interior point of the piece's largest shape, in design coordinates.
                let big = p.art.iter().max_by(|a, b| {
                    geom::shapes_area(&vec![(*a).clone()])
                        .total_cmp(&geom::shapes_area(&vec![(*b).clone()]))
                });
                if let Some(q) = big.and_then(layout::interior_point) {
                    points.push(self.to_raw([q[0] + p.origin[0], q[1] + p.origin[1]]));
                }
            }
        }
        if points.len() < 2 {
            return;
        }
        let n = points.len();
        if let Some(l) = self
            .doc
            .as_mut()
            .and_then(|d| d.layers.iter_mut().find(|l| l.id == layer))
        {
            l.edits.push(crate::doc::PieceEdit::Combine(points));
            self.piece_edited(format!("Combined {0} pieces", n));
        }
    }

    /// Removes the combines that involve the selected pieces.
    fn separate_selected(&mut self) {
        let (Some(films), Some(doc)) = (&self.films, &self.doc) else {
            return;
        };
        let k = self.print_size()[0] / doc.art.width().max(1e-9);
        let o = doc.art.min;
        let sel: Vec<&layout::Piece> = self
            .sel_pieces
            .iter()
            .filter_map(|(l, part)| {
                films
                    .pieces
                    .iter()
                    .find(|p| p.layer == *l && p.part == *part)
            })
            .collect();
        let Some(layer) = sel.first().map(|p| p.layer) else {
            return;
        };
        let inside = |q: Pt| {
            let d = [(q[0] - o[0]) * k, (q[1] - o[1]) * k];
            sel.iter().any(|p| {
                p.art
                    .iter()
                    .any(|sh| layout::inside_shape(sh, [d[0] - p.origin[0], d[1] - p.origin[1]]))
            })
        };
        let Some(l) = self.doc.as_ref().and_then(|d| d.layer(layer)) else {
            return;
        };
        let keep: Vec<crate::doc::PieceEdit> = l
            .edits
            .iter()
            .filter(|e| !matches!(e, crate::doc::PieceEdit::Combine(ps) if ps.iter().any(|q| inside(*q))))
            .cloned()
            .collect();
        let removed = l.edits.len() - keep.len();
        if let Some(l) = self
            .doc
            .as_mut()
            .and_then(|d| d.layers.iter_mut().find(|l| l.id == layer))
        {
            l.edits = keep;
        }
        self.piece_edited(if removed > 0 {
            format!("Separated ({0} combine removed)", removed)
        } else {
            "Nothing combined here".into()
        });
    }

    fn reset_piece_edits(&mut self) {
        let Some(id) = self.selected.first().copied() else {
            return;
        };
        if let Some(l) = self
            .doc
            .as_mut()
            .and_then(|d| d.layers.iter_mut().find(|l| l.id == id))
        {
            l.edits.clear();
            l.hidden.clear();
            self.piece_edited("Colour is one piece again".into());
        }
    }

    /// Size page: the design on the screen at print size, with the max-size outline and the
    /// film sheet for comparison.
    fn size_canvas(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let theme = self.theme.clone();
        let canvas = self.canvas_header(ui, rect, "Fit on screen");
        let resp = ui.interact(canvas, ui.id().with("size_canvas"), Sense::click_and_drag());
        let painter = ui.painter_at(canvas);
        render::background(&painter, canvas, theme.palette.muted, theme.palette.border);
        let (Some(doc), Some(screens), Some(limits)) =
            (&self.doc, self.screens.clone(), self.limits.clone())
        else {
            return;
        };
        let Some(first) = screens.placements.first().cloned() else {
            return;
        };
        let sc = self.settings.screen().clone();
        let film = self.settings.film().clone();
        let world = geom::Rect::from_xywh(0.0, 0.0, screens.sheet[0], screens.sheet[1]);
        let area = egui::Rect::from_min_max(
            canvas.min,
            Pos2::new(canvas.max.x - FLOAT_W - 20.0, canvas.max.y),
        );
        self.size_view.ensure_fit_in(canvas, area, world, false);
        self.size_view.interact(ui, canvas, &resp, true);
        let view = self.size_view;

        // Screen: frame, mesh, print area.
        let inner = geom::Rect::from_xywh(sc.profile, sc.profile, sc.inner()[0], sc.inner()[1]);
        painter.rect_filled(
            view.rect(canvas, world),
            2.0,
            Color32::from_rgb(120, 124, 130),
        );
        painter.rect_filled(
            view.rect(canvas, inner),
            0.0,
            Color32::from_rgb(222, 206, 120),
        );
        dashed_rect(
            &painter,
            view.rect(canvas, screens.safe),
            Color32::from_rgb(120, 100, 30),
        );

        // Design composite in ink colours, positioned like colour 1 on its screen.
        let to = |q: [f32; 2]| {
            let r = layout::tile_to_sheet(&screens, &first, [q[0] as f64, q[1] as f64]);
            view.to_screen(canvas, r)
        };
        let m = self.settings.marks.margin();
        let print = doc.print_size(limits.max[0]);
        let art_rect = {
            let a = layout::tile_to_sheet(&screens, &first, [m, m]);
            let b = layout::tile_to_sheet(&screens, &first, [m + print[0], m + print[1]]);
            geom::Rect {
                min: [a[0].min(b[0]), a[1].min(b[1])],
                max: [a[0].max(b[0]), a[1].max(b[1])],
            }
        };
        painter.rect_filled(view.rect(canvas, art_rect), 0.0, c32(doc.substrate));
        for (i, p) in screens.pieces.iter().enumerate() {
            let Some(l) = doc.layer(p.layer) else {
                continue;
            };
            let t = self
                .cache
                .get(&format!("sart{i}"), self.layout_gen, || p.art.clone());
            painter.add(render::mesh(t, c32(l.ink), to));
        }

        // Max print size outline around the same centre.
        let c = art_rect.center();
        let (mw, mh) = if first.rotated {
            (limits.max[1], limits.max[0])
        } else {
            (limits.max[0], limits.max[1])
        };
        let max_r = geom::Rect::from_xywh(c[0] - mw / 2.0, c[1] - mh / 2.0, mw, mh);
        dashed_rect(
            &painter,
            view.rect(canvas, max_r),
            Color32::from_rgb(34, 160, 90),
        );

        // Film sheet outline (orientation that best matches the design).
        let (fw, fh) = if (art_rect.width() > art_rect.height()) == (film.w > film.h) {
            (film.w, film.h)
        } else {
            (film.h, film.w)
        };
        let film_r = geom::Rect::from_xywh(c[0] - fw / 2.0, c[1] - fh / 2.0, fw, fh);
        dashed_rect(
            &painter,
            view.rect(canvas, film_r),
            Color32::from_rgb(70, 130, 220),
        );

        let font = egui::FontId::proportional(12.0);
        let fr = view.rect(canvas, film_r);
        painter.text(
            fr.left_top() + Vec2::new(4.0, 4.0),
            egui::Align2::LEFT_TOP,
            format!("{0} film", film.name),
            font.clone(),
            Color32::from_rgb(40, 90, 180),
        );
        let mr = view.rect(canvas, max_r);
        painter.text(
            mr.right_bottom() + Vec2::new(-4.0, -4.0),
            egui::Align2::RIGHT_BOTTOM,
            format!("max {:.0} × {:.0}", limits.max[0], limits.max[1]),
            font.clone(),
            Color32::from_rgb(20, 110, 60),
        );
        let ar = view.rect(canvas, art_rect);
        painter.text(
            ar.center_bottom() + Vec2::new(0.0, 4.0),
            egui::Align2::CENTER_TOP,
            format!("{:.0} × {:.0} mm", print[0], print[1]),
            egui::FontId::proportional(13.0),
            Color32::BLACK,
        );

        // Legend
        let legend = [
            (Color32::from_rgb(120, 100, 30), "screen print area"),
            (Color32::from_rgb(34, 160, 90), "max print size"),
            (Color32::from_rgb(70, 130, 220), "film sheet"),
        ];
        for (i, (col, text)) in legend.iter().enumerate() {
            let pos = canvas.left_bottom() + Vec2::new(14.0, -14.0 - i as f32 * 18.0);
            painter.line_segment([pos, pos + Vec2::new(18.0, 0.0)], Stroke::new(2.0, *col));
            painter.text(
                pos + Vec2::new(24.0, 0.0),
                egui::Align2::LEFT_CENTER,
                *text,
                font.clone(),
                theme.palette.foreground,
            );
        }
    }

    fn production_canvas(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let title = match self.prod_kind {
            SheetKind::Film => "Film sheets",
            SheetKind::Screen => "Screens",
        };
        let canvas = self.canvas_header(ui, rect, title);
        let theme = self.theme.clone();
        let mut fit = false;
        let mut rearrange = false;
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(rect.min + Vec2::new(8.0, 0.0), Pos2::new(rect.max.x - 8.0, rect.min.y + CANVAS_HEADER_H))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::new("Fit").variant(ButtonVariant::Ghost).size(ButtonSize::Sm).show(ui, &theme).clicked() {
                            fit = true;
                        }
                        if Button::new("Auto-arrange").variant(ButtonVariant::Outline).size(ButtonSize::Sm).show(ui, &theme).clicked() {
                            rearrange = true;
                        }
                        if Button::new("+ Sheet").variant(ButtonVariant::Ghost).size(ButtonSize::Sm).show(ui, &theme).clicked()
                            && let Some(l) = self.layout_mut() {
                                l.sheets += 1;
                                fit = true;
                            }
                        let empty = self.layout().and_then(|l| (0..l.sheets).rev().find(|&i| !l.placements.iter().any(|p| p.sheet == i)));
                        let can_remove = empty.is_some() && self.layout().map(|l| l.sheets > 1).unwrap_or(false);
                        let tip = if can_remove { "Remove an empty sheet" } else { "Only empty sheets can be removed — move their pieces first (or Auto-arrange)" };
                        if Button::new("− Sheet")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Sm)
                            .enabled(can_remove)
                            .show(ui, &theme)
                            .on_hover_text(tip)
                            .on_disabled_hover_text(tip)
                            .clicked()
                            && let (Some(i), Some(l)) = (empty, self.layout_mut()) {
                                // Drop the sheet and renumber the ones after it.
                                for p in l.placements.iter_mut().filter(|p| p.sheet > i) {
                                    p.sheet -= 1;
                                }
                                l.sheets -= 1;
                                fit = true;
                            }
                    });
                });
            },
        );

        if rearrange && let Some(old) = self.layout().cloned() {
            let l = layout::arrange(self.prod_kind, &self.settings, old.pieces);
            *self.layout_slot() = Some(l);
        }

        let resp = ui.interact(canvas, ui.id().with("prod_canvas"), Sense::click_and_drag());
        let painter = ui.painter_at(canvas);
        render::background(
            &painter,
            canvas,
            self.theme.palette.muted,
            self.theme.palette.border,
        );
        let (Some(doc), Some(layout)) = (&self.doc, self.layout().cloned()) else {
            return;
        };
        // Leave room for the floating cards (right) and the sheet titles (top).
        let floating = matches!(self.page, Page::Films | Page::Screens);
        let right = if floating { FLOAT_W + 20.0 } else { 0.0 };
        let area = egui::Rect::from_min_max(
            canvas.min + Vec2::new(0.0, 14.0),
            Pos2::new(canvas.max.x - right, canvas.max.y),
        );
        self.prod_view
            .ensure_fit_in(canvas, area, layout.canvas_bounds(), fit);
        self.prod_view.interact(ui, canvas, &resp, false);
        let view = self.prod_view;
        let film = layout.kind == SheetKind::Film;
        let m = self.settings.marks.margin();
        let s = &self.settings;

        // Sheets
        for i in 0..layout.sheets {
            let o = layout.sheet_origin(i);
            let sheet = geom::Rect::from_xywh(o[0], o[1], layout.sheet[0], layout.sheet[1]);
            let safe = geom::Rect {
                min: [o[0] + layout.safe.min[0], o[1] + layout.safe.min[1]],
                max: [o[0] + layout.safe.max[0], o[1] + layout.safe.max[1]],
            };
            let sr = view.rect(canvas, sheet);
            if film {
                painter.rect_filled(
                    sr.translate(Vec2::new(3.0, 3.0)),
                    2.0,
                    Color32::from_black_alpha(50),
                );
                painter.rect_filled(sr, 2.0, Color32::from_rgb(236, 242, 248));
                painter.rect_stroke(
                    view.rect(canvas, safe),
                    0.0,
                    Stroke::new(1.0, Color32::from_rgb(170, 190, 215)),
                    egui::StrokeKind::Middle,
                );
            } else {
                let sc = s.screen();
                let inner = geom::Rect::from_xywh(
                    o[0] + sc.profile,
                    o[1] + sc.profile,
                    sc.inner()[0],
                    sc.inner()[1],
                );
                painter.rect_filled(sr, 2.0, Color32::from_rgb(120, 124, 130));
                painter.rect_filled(
                    view.rect(canvas, inner),
                    0.0,
                    Color32::from_rgb(222, 206, 120),
                );
                dashed_rect(
                    &painter,
                    view.rect(canvas, safe),
                    Color32::from_rgb(120, 100, 30),
                );
                // Squeegee stroke direction hint
                let c = view.to_screen(
                    canvas,
                    [
                        o[0] + layout.sheet[0] / 2.0,
                        o[1] + sc.profile + sc.head_clearance / 2.0,
                    ],
                );
                let size = (sc.head_clearance as f32 * 0.25 * view.zoom).clamp(0.0, 14.0);
                if size >= 6.0 {
                    painter.text(
                        c,
                        egui::Align2::CENTER_CENTER,
                        "ink well · squeegee start",
                        egui::FontId::proportional(size),
                        Color32::from_rgb(90, 75, 20),
                    );
                }
            }
            let title = format!("{} {}", if film { "Film" } else { "Screen" }, i + 1);
            painter.text(
                sr.left_top() - Vec2::new(0.0, 6.0),
                egui::Align2::LEFT_BOTTOM,
                title,
                egui::FontId::proportional(12.0),
                self.theme.palette.foreground,
            );
        }

        // Pieces
        let mut problems = 0;
        let marks_inset = if film || s.marks_on_screen { 0.0 } else { m };
        let kind_key = if film { "f" } else { "s" };
        for (pi, p) in layout.placements.iter().enumerate() {
            let piece = &layout.pieces[p.piece];
            let Some(l) = doc.layer(piece.layer) else {
                continue;
            };
            let o = layout.sheet_origin(p.sheet);
            let to = |q: [f32; 2]| {
                let r = layout::tile_to_sheet(&layout, p, [q[0] as f64, q[1] as f64]);
                view.to_screen(canvas, [r[0] + o[0], r[1] + o[1]])
            };
            let ink = if film { Color32::BLACK } else { c32(l.ink) };
            let art = self.cache.get(
                &format!("{kind_key}art{}", p.piece),
                self.layout_gen,
                || piece.art.clone(),
            );
            painter.add(render::mesh(art, ink, to));
            let mk = self
                .cache
                .get(&format!("{kind_key}mk{}", p.piece), self.layout_gen, || {
                    piece.marks.clone()
                });
            painter.add(render::mesh(mk, Color32::BLACK, to));
            if s.marks.label && !piece.label.is_empty() && view.zoom > 0.8 {
                let pos = to([piece.label_pos[0] as f32, piece.label_pos[1] as f32]);
                let mut job = egui::text::LayoutJob::simple_singleline(
                    piece.label.clone(),
                    egui::FontId::proportional((crate::doc::LABEL_H as f32 * view.zoom).max(6.0)),
                    Color32::BLACK,
                );
                job.halign = egui::Align::LEFT;
                let galley = painter.layout_job(job);
                let angle = if p.rotated {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.0
                };
                let anchor =
                    pos - Vec2::angled(angle - std::f32::consts::FRAC_PI_2) * galley.size().y * 0.8;
                painter.add(
                    egui::epaint::TextShape::new(anchor, galley, Color32::BLACK).with_angle(angle),
                );
            }
            let tr = view.rect(canvas, offset_rect(layout.tile_rect(p), o));
            let bad = layout.out_of_bounds(p, marks_inset)
                || layout.overlaps(pi)
                || p.sheet >= layout.sheets;
            problems += usize::from(bad);
            let selected = self.selected_tile == Some(pi)
                || (self.selected_tile.is_none() && self.selected.contains(&piece.layer));
            let stroke = if bad {
                Stroke::new(2.0, self.theme.palette.destructive)
            } else if selected {
                Stroke::new(1.5, self.theme.palette.ring)
            } else {
                Stroke::new(1.0, Color32::from_black_alpha(40))
            };
            painter.rect_stroke(tr, 0.0, stroke, egui::StrokeKind::Outside);
        }
        if film {
            let util = layout.utilisation() * 100.0;
            painter.text(
                canvas.right_bottom() + Vec2::new(-12.0, -12.0),
                egui::Align2::RIGHT_BOTTOM,
                format!(
                    "{} pieces · {} sheets · {util:.0}% film used",
                    layout.placements.len(),
                    layout.sheets
                ),
                egui::FontId::proportional(12.0),
                self.theme.palette.muted_foreground,
            );
        }
        if problems > 0 {
            painter.text(
                canvas.left_bottom() + Vec2::new(12.0, -12.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{0} piece(s) overlap or leave the usable area", problems),
                egui::FontId::proportional(13.0),
                self.theme.palette.destructive,
            );
        } else {
            painter.text(
                canvas.left_bottom() + Vec2::new(12.0, -12.0),
                egui::Align2::LEFT_BOTTOM,
                if film { "Drag to rearrange (snaps to edges, centres, neighbours · Alt = free) · R rotates" } else { "Drag to position (snaps to the print-area centre, edges, neighbours · Alt = free) · R rotates" },
                egui::FontId::proportional(12.0),
                self.theme.palette.muted_foreground,
            );
        }

        // Snap guides (from the previous drag update).
        let guide = Color32::from_rgb(236, 72, 153);
        for (vertical, c, sheet) in &self.snap_guides {
            let o = layout.sheet_origin(*sheet);
            let (a, b) = if *vertical {
                (
                    [o[0] + c, o[1] - 6.0],
                    [o[0] + c, o[1] + layout.sheet[1] + 6.0],
                )
            } else {
                (
                    [o[0] - 6.0, o[1] + c],
                    [o[0] + layout.sheet[0] + 6.0, o[1] + c],
                )
            };
            painter.line_segment(
                [view.to_screen(canvas, a), view.to_screen(canvas, b)],
                Stroke::new(1.0, guide),
            );
        }
        self.tile_interaction(ui, canvas, &resp, &layout);
    }

    fn tile_interaction(
        &mut self,
        ui: &egui::Ui,
        canvas: egui::Rect,
        resp: &egui::Response,
        layout: &Layout,
    ) {
        let view = self.prod_view;
        let space = ui.input(|i| i.key_down(egui::Key::Space));
        let hit = |p: Pos2| -> Option<usize> {
            let w = view.to_world(canvas, p);
            layout
                .placements
                .iter()
                .enumerate()
                .rev()
                .find_map(|(i, pl)| {
                    let o = layout.sheet_origin(pl.sheet);
                    offset_rect(layout.tile_rect(pl), o)
                        .contains(w)
                        .then_some(i)
                })
        };
        if resp.drag_started_by(egui::PointerButton::Primary)
            && !space
            && let Some(p) = resp.interact_pointer_pos()
            && let Some(i) = hit(p)
        {
            let w = view.to_world(canvas, p);
            let pl = &layout.placements[i];
            let o = layout.sheet_origin(pl.sheet);
            self.drag = Some(TileDrag {
                index: i,
                grab: [w[0] - o[0] - pl.pos[0], w[1] - o[1] - pl.pos[1]],
            });
            self.selected = vec![layout.pieces[pl.piece].layer];
            self.selected_tile = Some(i);
        }
        if let (Some(d), Some(p)) = (&self.drag, resp.interact_pointer_pos())
            && resp.dragged_by(egui::PointerButton::Primary)
        {
            let w = view.to_world(canvas, p);
            let (index, grab) = (d.index, d.grab);
            let free = ui.input(|i| i.modifiers.alt);
            let tol = 8.0 / view.zoom.max(1e-3) as f64; // 8 screen px in mm
            let gap = self.settings.gap;
            let mut guides = Vec::new();
            if let Some(l) = self.layout_mut() {
                let sheet = l.sheet_at(w).unwrap_or(l.placements[index].sheet);
                let o = l.sheet_origin(sheet);
                let grid = |v: f64| (v * 2.0).round() / 2.0;
                let raw = [w[0] - o[0] - grab[0], w[1] - o[1] - grab[1]];
                l.placements[index].sheet = sheet;
                let pos = if free {
                    [grid(raw[0]), grid(raw[1])]
                } else {
                    let (pos, g) = layout::snap_piece(l, index, sheet, raw, tol, gap);
                    guides = g;
                    pos
                };
                l.placements[index].pos = pos;
            }
            self.snap_guides = guides;
        }
        if resp.drag_stopped() {
            self.drag = None;
            self.snap_guides.clear();
        }
        if resp.clicked() {
            match resp.interact_pointer_pos().and_then(hit) {
                Some(i) => {
                    self.selected = vec![layout.pieces[layout.placements[i].piece].layer];
                    self.selected_tile = Some(i);
                }
                None => {
                    self.selected.clear();
                    self.selected_tile = None;
                }
            }
        }
        let allow_rot = match layout.kind {
            SheetKind::Film => self.settings.allow_rotation,
            SheetKind::Screen => self.settings.rotate_on_screen,
        };
        if allow_rot
            && resp.hovered()
            && ui.input(|i| i.key_pressed(egui::Key::R))
            && let Some(t) = self.selected_tile
            && let Some(l) = self.layout_mut()
            && let Some(p) = l.placements.get_mut(t)
        {
            // Rotate around the piece centre.
            let s = l.pieces[p.piece].size;
            let (w, h) = if p.rotated {
                (s[1], s[0])
            } else {
                (s[0], s[1])
            };
            let c = [p.pos[0] + w / 2.0, p.pos[1] + h / 2.0];
            p.rotated = !p.rotated;
            p.pos = [c[0] - h / 2.0, c[1] - w / 2.0];
        }
    }

    fn layout_slot(&mut self) -> &mut Option<Layout> {
        match self.prod_kind {
            SheetKind::Film => &mut self.films,
            SheetKind::Screen => &mut self.screens,
        }
    }
    fn layout_mut(&mut self) -> Option<&mut Layout> {
        self.layout_slot().as_mut()
    }
    fn layout(&self) -> Option<&Layout> {
        match self.prod_kind {
            SheetKind::Film => self.films.as_ref(),
            SheetKind::Screen => self.screens.as_ref(),
        }
    }

    // -----------------------------------------------------------------------
    // Vectorize step
    // -----------------------------------------------------------------------

    /// Collects finished trace jobs and starts a new one when the options changed.
    fn poll_trace(&mut self, ctx: &Context) {
        let Some(t) = self.trace.as_mut() else { return };
        if let Some(rx) = &t.job {
            if let Ok(r) = rx.try_recv() {
                t.result = Some(r);
                t.job = None;
                t.generation += 1;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        if t.job.is_none() && t.traced_opts.as_ref() != Some(&t.opts) {
            t.traced_opts = Some(t.opts.clone());
            t.job = Some(spawn_trace(
                t.name.clone(),
                t.image.clone(),
                t.opts.clone(),
                ctx.clone(),
            ));
        }
        if t.texture.is_none() {
            let (small, _) = thumbnail(&t.image, 1024);
            let ci = egui::ColorImage::from_rgba_unmultiplied(
                [small.width() as usize, small.height() as usize],
                small.as_raw(),
            );
            t.texture = Some(ctx.load_texture("trace_src", ci, egui::TextureOptions::LINEAR));
        }
    }

    fn page_import(&mut self, ctx: &Context) {
        let theme = self.theme.clone();
        if self.trace.is_none() {
            // SVG source or nothing loaded yet.
            if let Some((name, bytes)) = self.source_svg.clone() {
                let mut reimport = false;
                self.side("import_left", true, 300.0).show(ctx, |ui| {
                    section(
                        ui,
                        &theme,
                        "Vector import",
                        Some(&import::stem(&name)),
                        |ui| {
                            if let Some(doc) = &self.doc {
                                ui.label(format!("{} colour layers found", doc.layers.len()));
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                prop_label(ui, "Merge similar colours");
                                ui.add(
                                    egui::DragValue::new(&mut self.svg_tolerance).range(0.0..=80.0),
                                );
                            })
                            .response
                            .on_hover_text("Fills closer than this RGB distance share one layer.");
                            ui.add_space(6.0);
                            if Button::new("Re-import")
                                .variant(ButtonVariant::Outline)
                                .size(ButtonSize::Sm)
                                .show(ui, &theme)
                                .clicked()
                            {
                                reimport = true;
                            }
                        },
                    );
                });
                if reimport {
                    self.load(OpenedFile { name, bytes });
                }
                self.central_canvas(ctx, |app, ui, rect| app.design_canvas(ui, rect, false));
            } else {
                self.central_canvas(ctx, |app, ui, rect| app.empty_state(ui, rect));
            }
            return;
        }

        let apply = self.side_panel_trace_settings(ctx, &theme);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme.palette.muted))
            .show(ctx, |ui| {
                let t = self.trace.as_mut().unwrap();
                let full = ui.max_rect().shrink(8.0);
                let half = (full.width() - 8.0) / 2.0;
                let src = egui::Rect::from_min_size(full.min, Vec2::new(half, full.height()));
                let dst = egui::Rect::from_min_size(
                    Pos2::new(src.max.x + 8.0, full.min.y),
                    Vec2::new(half, full.height()),
                );
                // Both panes share one view in image millimetres, so zoom and position are linked.
                let src_in = src
                    .shrink2(Vec2::new(0.0, 16.0))
                    .translate(Vec2::new(0.0, 8.0));
                let dst_in = dst
                    .shrink2(Vec2::new(0.0, 16.0))
                    .translate(Vec2::new(0.0, 8.0));
                let (iw, ih) = t.image.dimensions();
                let mm = 25.4 / t.opts.dpi;
                let image_mm = geom::Rect::from_xywh(0.0, 0.0, iw as f64 * mm, ih as f64 * mm);

                let src_resp = ui.interact(src, ui.id().with("trace_src"), Sense::click_and_drag());
                let dst_resp =
                    ui.interact(dst, ui.id().with("trace_preview"), Sense::click_and_drag());
                // Refit only on double-click, pane resize or a DPI change — not after each re-trace,
                // so a zoomed-in comparison stays put while tweaking settings.
                t.view.ensure_fit(
                    src_in,
                    image_mm,
                    src_resp.double_clicked() || dst_resp.double_clicked(),
                );
                // Pan/zoom from either pane (left-drag pans in the vector pane; the original pans
                // with right/middle drag or space, since left-click picks colours).
                t.view.interact(ui, src_in, &src_resp, false);
                t.view.interact(ui, dst_in, &dst_resp, true);
                let v = t.view;

                // Original with eyedropper.
                let p = ui.painter_at(src);
                p.rect_filled(src, 6.0, theme.palette.background);
                if let Some(tex) = &t.texture {
                    let r = v.rect(src_in, image_mm);
                    p.image(
                        tex.id(),
                        r,
                        egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    let at = |pos: Pos2| {
                        let w = v.to_world(src_in, pos);
                        let x = (w[0] / mm).clamp(0.0, iw as f64 - 1.0) as u32;
                        let y = (w[1] / mm).clamp(0.0, ih as f64 - 1.0) as u32;
                        let radius = (iw.max(ih) / 400).max(1);
                        import::sample_color(&t.image, x, y, radius)
                    };
                    let over_image = |pos: Pos2| r.contains(pos) && src.contains(pos);
                    if let Some(pos) = src_resp.hover_pos().filter(|p| over_image(*p)) {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                        let c = at(pos);
                        let sw = egui::Rect::from_min_size(
                            pos + Vec2::new(14.0, 14.0),
                            Vec2::new(34.0, 22.0),
                        );
                        p.rect_filled(sw, 4.0, c32(c));
                        p.rect_stroke(
                            sw,
                            4.0,
                            Stroke::new(1.0, Color32::WHITE),
                            egui::StrokeKind::Outside,
                        );
                    }
                    if let Some(pos) = src_resp
                        .clicked()
                        .then(|| src_resp.interact_pointer_pos())
                        .flatten()
                        .filter(|p| over_image(*p))
                    {
                        let c = at(pos);
                        if t.opts.pinned.len() >= t.opts.colors {
                            t.opts.pinned.remove(0);
                        }
                        t.opts.pinned.push(c);
                    }
                }
                // Mirror the pointer as a crosshair in the other pane.
                let pointer_world = src_resp
                    .hover_pos()
                    .map(|p| v.to_world(src_in, p))
                    .or_else(|| dst_resp.hover_pos().map(|p| v.to_world(dst_in, p)));
                p.text(
                    src.left_top() + Vec2::new(12.0, 10.0),
                    egui::Align2::LEFT_TOP,
                    "Original · click to pin an ink colour",
                    egui::FontId::proportional(12.0),
                    theme.palette.foreground,
                );

                // Vector result.
                let p = ui.painter_at(dst);
                p.rect_filled(dst, 6.0, theme.palette.background);
                if let Some(Ok(doc)) = &t.result {
                    if let Some(bg) = doc.layers.iter().find(|l| !l.printed) {
                        p.rect_filled(v.rect(dst_in, image_mm), 0.0, c32(bg.ink));
                    }
                    for l in doc.layers.iter().filter(|l| l.printed) {
                        let tess = t
                            .cache
                            .get(&format!("l{}", l.id), t.generation, || l.raw.clone());
                        p.add(render::mesh(tess, c32(l.ink), |q| {
                            v.to_screen(dst_in, [q[0] as f64, q[1] as f64])
                        }));
                    }
                }
                p.text(
                    dst.left_top() + Vec2::new(12.0, 10.0),
                    egui::Align2::LEFT_TOP,
                    "Vector · linked view: ⌘-scroll zooms, drag pans, double-click fits",
                    egui::FontId::proportional(12.0),
                    theme.palette.foreground,
                );
                if let Some(w) = pointer_world {
                    for (pane, inner, painter) in [
                        (src, src_in, ui.painter_at(src)),
                        (dst, dst_in, ui.painter_at(dst)),
                    ] {
                        let q = v.to_screen(inner, w);
                        if pane.contains(q) {
                            let st = Stroke::new(1.0, Color32::from_rgb(255, 80, 60));
                            painter.line_segment(
                                [q - Vec2::new(9.0, 0.0), q - Vec2::new(3.0, 0.0)],
                                st,
                            );
                            painter.line_segment(
                                [q + Vec2::new(3.0, 0.0), q + Vec2::new(9.0, 0.0)],
                                st,
                            );
                            painter.line_segment(
                                [q - Vec2::new(0.0, 9.0), q - Vec2::new(0.0, 3.0)],
                                st,
                            );
                            painter.line_segment(
                                [q + Vec2::new(0.0, 3.0), q + Vec2::new(0.0, 9.0)],
                                st,
                            );
                        }
                    }
                }
            });

        if apply {
            let t = self.trace.as_mut().unwrap();
            if let Some(Ok(doc)) = &t.result {
                let doc = doc.clone();
                t.applied = Some(t.opts.clone());
                self.settings.raster_dpi = t.opts.dpi;
                self.status = format!(
                    "Vectorized {0} — {1} inks",
                    doc.name,
                    doc.printed_layers().count()
                );
                self.set_doc(doc);
                self.go(Page::Size);
            }
        }
    }

    /// Import page sidebar: trace settings, the result and the apply button. Returns true when
    /// the user applies the result.
    fn side_panel_trace_settings(&mut self, ctx: &Context, theme: &Theme) -> bool {
        let has_doc = self.doc.is_some();
        let mut apply = false;
        let Some(t) = self.trace.as_mut() else {
            return false;
        };
        egui::SidePanel::left("import_left")
            .resizable(true)
            .default_width(300.0)
            .frame(
                egui::Frame::new()
                    .fill(theme.palette.background)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let o = &mut t.opts;
                    section(ui, theme, "Inks", Some(&import::stem(&t.name)), |ui| {
                        ui.add(egui::Slider::new(&mut o.colors, 1..=12).text("printed inks"));
                        if o.drop_background {
                            ui.label(
                                RichText::new(
                                    "+ background (garment/paper) is detected separately",
                                )
                                .small()
                                .color(theme.palette.muted_foreground),
                            );
                        }
                        ui.label(
                            RichText::new("Click the original to pin an exact ink colour.")
                                .small()
                                .color(theme.palette.muted_foreground),
                        );
                        let mut remove = None;
                        ui.horizontal_wrapped(|ui| {
                            for (i, c) in o.pinned.iter().enumerate() {
                                let (r, resp) =
                                    ui.allocate_exact_size(Vec2::new(28.0, 20.0), Sense::click());
                                ui.painter().rect_filled(r, 4.0, c32(*c));
                                ui.painter().rect_stroke(
                                    r,
                                    4.0,
                                    Stroke::new(1.0, theme.palette.border),
                                    egui::StrokeKind::Inside,
                                );
                                if resp
                                    .on_hover_text(format!("{} · click to unpin", rgb_hex(*c)))
                                    .clicked()
                                {
                                    remove = Some(i);
                                }
                            }
                        });
                        if let Some(i) = remove {
                            o.pinned.remove(i);
                        }
                    });
                    ui.add_space(8.0);
                    section(ui, theme, "Resolution", None, |ui| {
                        ui.add(
                            egui::DragValue::new(&mut o.dpi)
                                .range(30.0..=2400.0)
                                .suffix(" dpi"),
                        );
                        let (w, h) = t.image.dimensions();
                        ui.label(
                            RichText::new(format!(
                                "{w}×{h} px = {:.0} × {:.0} mm",
                                w as f64 * 25.4 / o.dpi,
                                h as f64 * 25.4 / o.dpi
                            ))
                            .small()
                            .color(theme.palette.muted_foreground),
                        );
                    });
                    ui.add_space(8.0);
                    section(ui, theme, "Clean-up", None, |ui| {
                        ui.add(egui::Slider::new(&mut o.speckle, 1..=32).text("min speck (px)"));
                        ui.add(
                            egui::Slider::new(&mut o.blur, 0.0..=3.0)
                                .step_by(0.1)
                                .text("grain smoothing"),
                        );
                        ui.add(
                            egui::Slider::new(&mut o.edge_smooth, 0.0..=4.0)
                                .step_by(0.1)
                                .text("edge smoothing"),
                        );
                        toggle(ui, theme, &mut o.smooth, "Smooth curves");
                        toggle(ui, theme, &mut o.drop_background, "Background = garment");
                        ui.add_enabled_ui(o.drop_background, |ui| {
                            toggle(
                                ui,
                                theme,
                                &mut o.ignore_edges,
                                "Ignore ink touching the image edge",
                            )
                            .on_hover_text("Removes scan borders and page edges.");
                        });
                    });
                    ui.add_space(8.0);
                    let ready = matches!(t.result, Some(Ok(_)));
                    let applied = t.applied.as_ref() == Some(&t.opts) && has_doc;
                    section(ui, theme, "Result", None, |ui| {
                        match &t.result {
                            Some(Ok(doc)) => {
                                for l in &doc.layers {
                                    ui.horizontal(|ui| {
                                        let (r, _) = ui
                                            .allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                        ui.painter().rect_filled(r, 3.0, c32(l.ink));
                                        ui.label(format!(
                                            "{}{}",
                                            l.name,
                                            if l.printed || l.name.contains("substrate") {
                                                ""
                                            } else {
                                                " (substrate)"
                                            }
                                        ));
                                    });
                                }
                                ui.label(
                                    RichText::new(format!(
                                        "{:.0} × {:.0} mm at {:.0} dpi",
                                        doc.art.width(),
                                        doc.art.height(),
                                        t.opts.dpi
                                    ))
                                    .small()
                                    .color(theme.palette.muted_foreground),
                                );
                            }
                            Some(Err(e)) => {
                                ui.colored_label(theme.palette.destructive, e);
                            }
                            None => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Tracing…");
                                });
                            }
                        }
                        if t.job.is_some() && t.result.is_some() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Updating…").small());
                            });
                        }
                        ui.add_space(8.0);
                        let label = if applied {
                            "Applied ✓"
                        } else if has_doc {
                            "Apply changes"
                        } else {
                            "Use these layers"
                        };
                        if primary_button(ui, theme, label, ready && !applied).clicked() {
                            apply = true;
                        }
                        if has_doc && !applied {
                            ui.label(
                                RichText::new(
                                    "Applying replaces the current layers (slices are lost).",
                                )
                                .small()
                                .color(theme.palette.muted_foreground),
                            );
                        }
                    });
                });
            });
        apply
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let wanted = self
            .theme_preview
            .clone()
            .unwrap_or_else(|| self.settings.theme.clone());
        if self.applied_theme != wanted {
            let (palette, light) = crate::theme::palette(&wanted);
            self.theme = Theme::new(palette);
            apply_style(ctx, &self.theme, light);
            self.applied_theme = wanted;
        }
        if let Some(f) = self.io.poll().or_else(|| FileIo::dropped(ctx)) {
            self.load(f);
        }
        let typing = ctx.wants_keyboard_input();
        let (undo, redo) = ctx.input_mut(|i| {
            if typing {
                return (false, false);
            }
            let redo = i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Z,
            );
            let undo = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
            (undo, redo)
        });
        if redo {
            self.redo(ctx);
        } else if undo {
            self.undo(ctx);
        }
        let (save, save_as, open) = ctx.input_mut(|i| {
            let save_as = i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::S,
            );
            let save = i.consume_key(egui::Modifiers::COMMAND, egui::Key::S);
            let open = i.consume_key(egui::Modifiers::COMMAND, egui::Key::O);
            (save, save_as, open)
        });
        if save_as {
            self.save_project(true);
        } else if save {
            self.save_project(false);
        }
        if open {
            self.io.open_dialog(ctx);
        }
        self.poll_trace(ctx);
        self.refresh();
        if let Some((id, bit)) = self.pending_select.take() {
            // Select the piece(s) the last cut created (inside part carries the new key bit).
            if let Some(l) = self.doc.as_ref().and_then(|d| d.layer(id)) {
                let mask = 1u64 << bit;
                let newest: Vec<(u64, usize)> = l
                    .pieces
                    .iter()
                    .filter(|p| p.key & mask != 0 && !p.hidden)
                    .map(|p| (id, p.number))
                    .collect();
                if !newest.is_empty() {
                    self.sel_pieces = newest;
                }
            }
        }
        self.top_bar(ctx);
        self.page_bar(ctx);
        if self.doc.is_none() && self.page != Page::Import {
            self.page = Page::Import;
        }
        match self.page {
            Page::Import => self.page_import(ctx),
            Page::Separate => self.page_separate(ctx),
            Page::Size => self.page_size(ctx),
            Page::Films => self.page_films(ctx),
            Page::Screens => self.page_screens(ctx),
            Page::Export => self.page_export(ctx),
        }
        // Record undo steps (after this frame's edits).
        if let Some(doc) = &self.doc {
            let (now, down) = ctx.input(|i| (i.time, i.pointer.any_down()));
            self.history
                .track(doc, &self.settings, now, down || ctx.wants_keyboard_input());
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        if self.status != self.shown_status {
            self.shown_status = self.status.clone();
            if !self.status.is_empty() {
                self.toast = Some((self.status.clone(), ctx.input(|i| i.time)));
            }
        }
        self.paint_toast(ctx);
        // Persist production settings as soon as they change (no pointer button held = edit finished).
        if self.settings != self.saved_settings && !ctx.input(|i| i.pointer.any_down()) {
            io::save_settings(SETTINGS_KEY, &self.settings);
            self.saved_settings = self.settings.clone();
        }
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let r = ctx.content_rect();
            let p = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop"),
            ));
            p.rect_filled(r, 0.0, Color32::from_black_alpha(160));
            p.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                "Drop artwork to import",
                egui::FontId::proportional(22.0),
                Color32::WHITE,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn apply_style(ctx: &Context, theme: &Theme, light: bool) {
    let p = &theme.palette;
    let mut v = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.panel_fill = p.background;
    v.window_fill = p.popover;
    v.extreme_bg_color = p.input;
    v.faint_bg_color = p.card;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.foreground);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.foreground);
    v.selection.bg_fill = p.primary.linear_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.ring);
    v.window_stroke = Stroke::new(1.0, p.border);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.noninteractive.bg_fill = p.background;
    v.widgets.inactive.bg_fill = p.secondary;
    v.widgets.inactive.weak_bg_fill = p.secondary;
    v.widgets.hovered.bg_fill = p.accent;
    v.widgets.hovered.weak_bg_fill = p.accent;
    v.widgets.active.bg_fill = p.accent;
    v.window_corner_radius = CornerRadius::same(10);
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(6);
    }
    // Pin egui to the theme's mode so it doesn't follow the OS appearance.
    let mode = if light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    ctx.options_mut(|o| {
        o.theme_preference = if light {
            egui::ThemePreference::Light
        } else {
            egui::ThemePreference::Dark
        }
    });
    ctx.set_visuals_of(mode, v);
    ctx.style_mut_of(mode, |s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Icon {
    Redo,
    Select,
    Path,
    Rect,
    Razor,
    Combine,
    Split,
    Undo,
    Reset,
}

/// Small line icons drawn with the painter (no icon font needed), ~16 px.
fn paint_icon(p: &egui::Painter, c: Pos2, icon: Icon, col: Color32) {
    let st = Stroke::new(1.5, col);
    let v = |x: f32, y: f32| c + Vec2::new(x, y);
    match icon {
        Icon::Select => {
            let pts = vec![
                v(-4.5, -7.0),
                v(5.0, 1.5),
                v(0.8, 1.9),
                v(3.2, 6.8),
                v(1.2, 7.6),
                v(-1.2, 2.8),
                v(-4.5, 5.6),
            ];
            p.add(egui::Shape::closed_line(pts, st));
        }
        Icon::Path => {
            // Pen path: a polyline through three nodes.
            let pts = [v(-6.5, 5.0), v(-1.5, -5.5), v(6.5, 2.0)];
            p.add(egui::Shape::line(pts.to_vec(), st));
            for q in pts {
                p.rect_filled(egui::Rect::from_center_size(q, Vec2::splat(4.0)), 0.5, col);
            }
        }
        Icon::Rect => {
            let r = egui::Rect::from_center_size(c, Vec2::new(14.0, 11.0));
            let pts = [
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
                r.left_top(),
            ];
            p.extend(egui::Shape::dashed_line(&pts, st, 3.0, 2.0));
            p.rect_filled(
                egui::Rect::from_center_size(r.right_bottom(), Vec2::splat(4.0)),
                0.5,
                col,
            );
        }
        Icon::Razor => {
            // Utility blade: a trapezoid with a slot, cutting along a line.
            let blade = vec![v(-7.0, 2.5), v(-2.5, -5.5), v(7.0, -5.5), v(7.0, 2.5)];
            p.add(egui::Shape::closed_line(blade, st));
            p.line_segment([v(0.5, -2.0), v(4.0, -2.0)], st);
            p.extend(egui::Shape::dashed_line(
                &[v(-8.0, 6.5), v(8.0, 6.5)],
                Stroke::new(1.2, col),
                2.0,
                1.5,
            ));
        }
        Icon::Combine => {
            let a = egui::Rect::from_min_size(v(-7.0, -7.0), Vec2::splat(9.0));
            let b = egui::Rect::from_min_size(v(-2.0, -2.0), Vec2::splat(9.0));
            p.rect_filled(a, 2.0, col.gamma_multiply(0.35));
            p.rect_filled(b, 2.0, col.gamma_multiply(0.35));
            p.rect_stroke(a.union(b), 2.0, st, egui::StrokeKind::Middle);
        }
        Icon::Split => {
            let a = egui::Rect::from_min_size(v(-7.5, -7.0), Vec2::new(6.0, 14.0));
            let b = egui::Rect::from_min_size(v(1.5, -7.0), Vec2::new(6.0, 14.0));
            p.rect_stroke(a, 2.0, st, egui::StrokeKind::Middle);
            p.rect_stroke(b, 2.0, st, egui::StrokeKind::Middle);
            p.extend(egui::Shape::dashed_line(
                &[v(0.0, -8.5), v(0.0, 8.5)],
                Stroke::new(1.0, col),
                2.0,
                2.0,
            ));
        }
        Icon::Undo | Icon::Redo => {
            // Flat hooked arrow: tail curves from bottom right up and left to an open chevron.
            let flip = if icon == Icon::Redo { -1.0 } else { 1.0 };
            let q = |x: f32, y: f32| c + Vec2::new(x * flip, y);
            let (p0, p1, p2) = (q(6.0, 5.0), q(6.0, -3.0), q(-5.5, -3.0));
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let t = i as f32 / 16.0;
                    let mt = 1.0 - t;
                    Pos2::new(
                        mt * mt * p0.x + 2.0 * mt * t * p1.x + t * t * p2.x,
                        mt * mt * p0.y + 2.0 * mt * t * p1.y + t * t * p2.y,
                    )
                })
                .collect();
            let st = Stroke::new(1.6, col);
            p.add(egui::Shape::line(pts, st));
            p.add(egui::Shape::line(vec![q(-2.5, -6.0), p2, q(-2.5, 0.0)], st));
        }
        Icon::Reset => {
            let (start, end) = (-0.6f32, 4.9f32);
            let r = 6.0;
            let pts: Vec<Pos2> = (0..=20)
                .map(|i| {
                    let a = start + (end - start) * i as f32 / 20.0;
                    v(r * a.cos(), r * a.sin())
                })
                .collect();
            let tip = pts[0];
            p.add(egui::Shape::line(pts, st));
            // Arrow head at the start of the arc, pointing against the sweep.
            let a = start;
            let tangent = Vec2::new(a.sin(), -a.cos());
            let normal = Vec2::new(a.cos(), a.sin());
            p.add(egui::Shape::convex_polygon(
                vec![tip + tangent * 3.5, tip - normal * 2.8, tip + normal * 2.8],
                col,
                Stroke::NONE,
            ));
        }
    }
}

/// Highlight strength (1 → 0 over ~1.6 s, pulsing) for a flash target, if active.
fn flash_alpha(
    flash: &Option<(crate::history::Focus, f64)>,
    ui: &egui::Ui,
    matches: impl Fn(&crate::history::Focus) -> bool,
) -> Option<f32> {
    let (f, since) = flash.as_ref()?;
    if !matches(f) {
        return None;
    }
    flash_curve(ui.input(|i| i.time) - since, ui.ctx())
}

fn flash_curve(age: f64, ctx: &Context) -> Option<f32> {
    const DUR: f64 = 1.6;
    if !(0.0..DUR).contains(&age) {
        return None;
    }
    ctx.request_repaint();
    let pulse = 0.55 + 0.45 * (age * std::f64::consts::TAU * 1.5).cos();
    Some((pulse * (1.0 - age / DUR)) as f32)
}

/// Small square icon button (top bar).
fn icon_button(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: Icon,
    enabled: bool,
    tip: &str,
) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(
        Vec2::splat(28.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if resp.hovered() && enabled {
        ui.painter().rect_filled(r, 6.0, theme.palette.accent);
    }
    let col = if enabled {
        theme.palette.foreground
    } else {
        theme.palette.muted_foreground.gamma_multiply(0.45)
    };
    paint_icon(ui.painter(), r.center(), icon, col);
    resp.on_hover_text(tip)
}

/// Amber warning triangle with the explanation as tooltip.
fn warning_badge(ui: &mut egui::Ui, c: Pos2, tip: &str, id: impl std::hash::Hash) {
    let r = egui::Rect::from_center_size(c, Vec2::splat(18.0));
    let resp = ui.interact(r, ui.id().with(id), Sense::hover());
    let col = if resp.hovered() {
        Color32::from_rgb(255, 196, 64)
    } else {
        Color32::from_rgb(240, 170, 40)
    };
    let pts = vec![
        c + Vec2::new(0.0, -7.0),
        c + Vec2::new(7.5, 6.0),
        c + Vec2::new(-7.5, 6.0),
    ];
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
    ui.painter().line_segment(
        [c + Vec2::new(0.0, -2.5), c + Vec2::new(0.0, 2.0)],
        Stroke::new(1.6, Color32::BLACK),
    );
    ui.painter()
        .circle_filled(c + Vec2::new(0.0, 4.2), 0.9, Color32::BLACK);
    resp.on_hover_ui(|ui| {
        ui.set_max_width(320.0);
        ui.label(RichText::new("Limits the print size").strong());
        ui.label(tip);
    });
}

/// Eye icon: open (visible) or closed (a lid line).
fn paint_eye(p: &egui::Painter, c: Pos2, open: bool, col: Color32) {
    let w = 7.0;
    let h = 4.2;
    let n = 16;
    let top: Vec<Pos2> = (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            Pos2::new(
                c.x - w + 2.0 * w * t,
                c.y - h * (std::f32::consts::PI * t).sin(),
            )
        })
        .collect();
    let bottom: Vec<Pos2> = (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            Pos2::new(
                c.x - w + 2.0 * w * t,
                c.y + h * (std::f32::consts::PI * t).sin(),
            )
        })
        .collect();
    let stroke = Stroke::new(1.3, col);
    if open {
        p.add(egui::Shape::line(top, stroke));
        p.add(egui::Shape::line(bottom, stroke));
        p.circle_filled(c, 2.0, col);
    } else {
        // Closed lid with lashes.
        p.add(egui::Shape::line(bottom, stroke));
        for dx in [-4.0, 0.0, 4.0] {
            let base = Pos2::new(
                c.x + dx,
                c.y + h * (std::f32::consts::PI * ((dx + w) / (2.0 * w))).sin(),
            );
            p.line_segment([base, base + Vec2::new(dx * 0.25, 2.5)], stroke);
        }
    }
}

/// The app's card: calm heading, optional muted description, consistent padding, full width.
/// Floating over the canvas (in an `Area`) it gets a drop shadow.
fn section(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &str,
    desc: Option<&str>,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let p = &theme.palette;
    let floating = ui.layer_id().order != egui::Order::Background;
    let mut frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin {
            left: 14,
            right: 14,
            top: 12,
            bottom: 14,
        });
    if floating {
        frame = frame.shadow(egui::epaint::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(90),
        });
    }
    // Highlight after undo/redo jumped here.
    let flash = ui
        .ctx()
        .data(|d| d.get_temp::<(String, f64)>(egui::Id::new("flash_card")))
        .filter(|(t, _)| t == title)
        .and_then(|(_, since)| flash_curve(ui.input(|i| i.time) - since, ui.ctx()));
    if let Some(a) = flash {
        frame = frame.stroke(Stroke::new(2.0, p.primary.gamma_multiply(a.max(0.35))));
    }
    let r = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(13.5).strong().color(p.foreground));
            if let Some(d) = desc {
                ui.label(RichText::new(d).size(11.5).color(p.muted_foreground));
            }
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 7.0);
            add(ui);
        })
        .response;
    ui.add_space(10.0);
    r
}

/// A muted label for the left column of property grids.
fn prop_label(ui: &mut egui::Ui, text: &str) {
    let c = ui.visuals().weak_text_color();
    ui.label(RichText::new(text).color(c));
}

/// A primary (filled) button. Cards set a text colour override that would otherwise turn the
/// label white on the white button, so it is cleared here.
fn primary_button(ui: &mut egui::Ui, theme: &Theme, label: &str, enabled: bool) -> egui::Response {
    ui.scope(|ui| {
        ui.visuals_mut().override_text_color = None;
        Button::new(RichText::new(label).color(theme.palette.primary_foreground))
            .variant(ButtonVariant::Default)
            .enabled(enabled)
            .show(ui, theme)
    })
    .inner
}

/// A shadcn switch with its label on the same line.
fn toggle(ui: &mut egui::Ui, theme: &Theme, value: &mut bool, label: &str) -> egui::Response {
    ui.horizontal(|ui| {
        let mut r = switch(
            ui,
            theme,
            value,
            "",
            ControlVariant::Primary,
            ControlSize::Sm,
            true,
        );
        let l = ui.add(egui::Label::new(label).sense(Sense::click()));
        if l.clicked() {
            *value = !*value;
            r.mark_changed();
        }
        r.union(l)
    })
    .inner
}

fn mm_row(ui: &mut egui::Ui, label: &str, v: &mut f64) {
    prop_label(ui, label);
    ui.add(
        egui::DragValue::new(v)
            .range(0.0..=3000.0)
            .speed(0.5)
            .suffix(" mm"),
    );
    ui.end_row();
}

fn preset_combo(ui: &mut egui::Ui, id: &str, current: &mut usize, names: &[String]) {
    let sel = names.get(*current).cloned().unwrap_or_default();
    egui::ComboBox::from_id_salt(id)
        .selected_text(sel)
        .width(ui.available_width() - 8.0)
        .show_ui(ui, |ui| {
            for (i, n) in names.iter().enumerate() {
                ui.selectable_value(current, i, n);
            }
        });
}

fn move_selected(doc: &mut Document, sel: &[u64], dir: i32) {
    let n = doc.layers.len();
    let idx: Vec<usize> = (0..n)
        .filter(|&i| sel.contains(&doc.layers[i].id))
        .collect();
    if dir > 0 {
        for &i in idx.iter().rev() {
            if i + 1 < n && !sel.contains(&doc.layers[i + 1].id) {
                doc.layers.swap(i, i + 1);
            }
        }
    } else {
        for &i in &idx {
            if i > 0 && !sel.contains(&doc.layers[i - 1].id) {
                doc.layers.swap(i, i - 1);
            }
        }
    }
    doc.dirty = true;
}

fn hit_shapes(shapes: &geom::Shapes, p: Pt) -> bool {
    shapes.iter().any(|s| {
        let mut inside = false;
        for c in s {
            let n = c.len();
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
    })
}

fn offset_rect(r: geom::Rect, o: Pt) -> geom::Rect {
    geom::Rect {
        min: [r.min[0] + o[0], r.min[1] + o[1]],
        max: [r.max[0] + o[0], r.max[1] + o[1]],
    }
}

fn dashed_rect(p: &egui::Painter, r: egui::Rect, c: Color32) {
    let pts = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    p.extend(egui::Shape::dashed_line(
        &pts,
        Stroke::new(1.0, c),
        6.0,
        4.0,
    ));
}

fn thumbnail(img: &image::RgbaImage, max: u32) -> (image::RgbaImage, f64) {
    let (w, h) = img.dimensions();
    if w.max(h) <= max {
        return (img.clone(), 1.0);
    }
    let k = max as f64 / w.max(h) as f64;
    (
        image::imageops::resize(
            img,
            (w as f64 * k) as u32,
            (h as f64 * k) as u32,
            image::imageops::FilterType::Triangle,
        ),
        k,
    )
}

fn spawn_trace(
    name: String,
    image: image::RgbaImage,
    opts: TraceOptions,
    ctx: Context,
) -> Receiver<Result<Document, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let work = move || {
        let r = import::trace_raster(&name, &image, &opts);
        let _ = tx.send(r);
        ctx.request_repaint();
    };
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(work);
    #[cfg(target_arch = "wasm32")]
    work();
    rx
}
