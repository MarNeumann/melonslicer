mod app;
mod doc;
mod export;
mod geom;
mod history;
mod import;
mod io;
mod layout;
mod project;
mod render;
#[cfg(test)]
mod tests;
mod theme;
mod themes_bearded;

/// Headless pipeline: `melonslicer --export <dir> [--colors N] [--dpi D] [--width MM] <file>`.
/// Writes films, screen guides and a proof with the saved production settings.
#[cfg(not(target_arch = "wasm32"))]
fn export_cli(args: &[String]) -> Result<(), String> {
    let mut out = None;
    let mut file = None;
    let mut opts = import::TraceOptions::default();
    let mut width = None;
    let mut film: Option<String> = None;
    let mut screen: Option<String> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--export" => out = Some(val()?),
            "--colors" => opts.colors = val()?.parse().map_err(|e| format!("{e}"))?,
            "--dpi" => opts.dpi = val()?.parse().map_err(|e| format!("{e}"))?,
            "--width" => width = Some(val()?.parse::<f64>().map_err(|e| format!("{e}"))?),
            "--max" => width = Some(f64::INFINITY),
            "--film" => film = Some(val()?),
            "--screen" => screen = Some(val()?),
            f => file = Some(f.to_string()),
        }
    }
    let (out, file) = (
        out.ok_or("missing --export dir")?,
        file.ok_or("missing input file")?,
    );
    let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
    let mut settings: doc::Settings = io::load_settings("melonslicer.settings").unwrap_or_default();
    // --film / --screen pick a preset by (case-insensitive) name prefix.
    if let Some(f) = film {
        settings.film = settings
            .films
            .iter()
            .position(|x| x.name.to_lowercase().starts_with(&f.to_lowercase()))
            .ok_or(format!("no film preset {f}"))?;
    }
    if let Some(sc) = screen {
        settings.screen = settings
            .screens
            .iter()
            .position(|x| x.name.to_lowercase().starts_with(&sc.to_lowercase()))
            .ok_or(format!("no screen preset {sc}"))?;
    }
    let mut doc = match import::detect(&file, bytes)? {
        import::Source::Svg(b) => import::import_svg(&file, &b, 8.0)?,
        import::Source::Raster(img) => import::trace_raster(&file, &img, &opts)?,
    };
    match width {
        Some(w) if w.is_infinite() => doc.size_mode = doc::PrintSizeMode::Max,
        Some(w) => {
            doc.size_mode = doc::PrintSizeMode::Width;
            doc.print_width_mm = w;
        }
        None => {}
    }
    let limits = layout::limits(&doc, &settings);
    doc.process(limits.max[0]);
    let print = doc.print_size(limits.max[0]);
    let film_pieces = layout::film_pieces(&doc, &settings, print);
    let screen_pieces = layout::screen_pieces(&doc, &settings, print, &film_pieces);
    let films = layout::arrange(layout::SheetKind::Film, &settings, film_pieces);
    let screens = layout::arrange(layout::SheetKind::Screen, &settings, screen_pieces);
    for l in &doc.layers {
        println!(
            "{:>2} {:<24} {} printed={} area={:.0}mm² pts={}",
            l.id,
            l.name,
            doc::rgb_hex(l.ink),
            l.printed,
            geom::shapes_area(&l.processed),
            geom::point_count(&l.processed)
        );
    }
    println!(
        "print {:.1}×{:.1} mm, max (screen) {:.1}×{:.1}{}, without slicing {:.1}×{:.1}; {} to slice",
        print[0],
        print[1],
        limits.max[0],
        limits.max[1],
        if limits.from_screen.rotated {
            " rotated"
        } else {
            ""
        },
        limits.unsliced.art[0],
        limits.unsliced.art[1],
        layout::film_misfits(&doc, &settings, print).len()
    );
    for l in doc.printed_layers() {
        let n = films
            .pieces
            .iter()
            .filter(|p| p.layer == l.id && p.part > 0)
            .count();
        println!("  {}: {} pieces", l.name, n.max(1));
    }
    println!(
        "films: {} pieces on {} sheet(s), {:.0}% used; screens: {}",
        films.placements.len(),
        films.sheets,
        films.utilisation() * 100.0,
        screens.sheets
    );
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    for (name, svg) in export::all_files(&doc, &settings, &films, &screens, print) {
        std::fs::write(std::path::Path::new(&out).join(&name), svg).map_err(|e| e.to_string())?;
        println!("wrote {name}");
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result<()> {
    env_logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--export") {
        if let Err(e) = export_cli(&args) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("melonslicer")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    // `melonslicer path/to/artwork.svg` opens a file straight away.
    let startup = std::env::args().nth(1).and_then(|path| {
        let bytes = std::fs::read(&path).ok()?;
        Some(io::OpenedFile { name: path, bytes })
    });
    eframe::run_native(
        "melonslicer",
        options,
        Box::new(|cc| {
            let mut app = app::App::new(cc);
            if let Some(f) = startup {
                app.open(f);
            }
            if let Ok(hint) = std::env::var("MELONSLICER_VIEW") {
                app.apply_view_hint(&hint);
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast;
    console_error_panic_hook::set_once();
    wasm_bindgen_futures::spawn_local(async {
        let canvas = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("melonslicer_canvas"))
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .expect("canvas #melonslicer_canvas missing");
        eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
            )
            .await
            .expect("failed to start eframe");
    });
}
