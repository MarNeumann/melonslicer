//! File open/save that works natively and in the browser.

use std::sync::mpsc::{Receiver, Sender, channel};

pub struct OpenedFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

pub struct FileIo {
    tx: Sender<OpenedFile>,
    rx: Receiver<OpenedFile>,
}

impl Default for FileIo {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { tx, rx }
    }
}

const EXTENSIONS: &[&str] = &["melon", "svg", "png", "jpg", "jpeg", "gif", "bmp", "webp"];

impl FileIo {
    pub fn open_dialog(&self, ctx: &egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let fut = async move {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("Project or artwork", EXTENSIONS)
                .add_filter("melonslicer project", &["melon"])
                .pick_file()
                .await;
            if let Some(f) = file {
                let bytes = f.read().await;
                // Natively keep the full path (so a project can be saved back in place).
                #[cfg(not(target_arch = "wasm32"))]
                let name = f.path().to_string_lossy().into_owned();
                #[cfg(target_arch = "wasm32")]
                let name = f.file_name();
                let _ = tx.send(OpenedFile { name, bytes });
                ctx.request_repaint();
            }
        };
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(fut);
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(move || pollster::block_on(fut));
    }

    pub fn poll(&self) -> Option<OpenedFile> {
        self.rx.try_recv().ok()
    }

    /// Files dropped onto the window (bytes on web, paths natively).
    pub fn dropped(ctx: &egui::Context) -> Option<OpenedFile> {
        ctx.input(|i| {
            let f = i.raw.dropped_files.first()?;
            if let Some(bytes) = &f.bytes {
                return Some(OpenedFile {
                    name: f.name.clone(),
                    bytes: bytes.to_vec(),
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = &f.path {
                let bytes = std::fs::read(path).ok()?;
                return Some(OpenedFile {
                    name: path.to_string_lossy().into_owned(),
                    bytes,
                });
            }
            None
        })
    }
}

/// Saves a batch of text files. Natively asks for a folder; on the web downloads each file.
/// Returns a status message.
pub fn save_files(files: Vec<(String, String)>) -> String {
    let n = files.len();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(dir) = rfd::FileDialog::new()
            .set_title("Export to folder")
            .pick_folder()
        else {
            return "Export cancelled".into();
        };
        for (name, content) in &files {
            if let Err(e) = std::fs::write(dir.join(name), content) {
                return format!("Export failed: {e}");
            }
        }
        format!("Exported {0} files to {1}", n, dir.display())
    }
    #[cfg(target_arch = "wasm32")]
    {
        for (name, content) in &files {
            if let Err(e) = download(name, content) {
                return format!("Export failed: {e:?}");
            }
        }
        format!("Downloaded {0} files", n)
    }
}

#[cfg(target_arch = "wasm32")]
fn download(name: &str, content: &str) -> Result<(), wasm_bindgen::JsValue> {
    use wasm_bindgen::JsCast;
    let parts = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(content));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("image/svg+xml");
    let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &opts)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)?;
    let doc = web_sys::window().unwrap().document().unwrap();
    let a: web_sys::HtmlAnchorElement = doc.create_element("a")?.dyn_into()?;
    a.set_href(&url);
    a.set_download(name);
    a.click();
    web_sys::Url::revoke_object_url(&url)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Settings persistence (JSON). egui's own persistence feature is incompatible with egui-shadcn.
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
fn settings_path(key: &str) -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("APPDATA"))?;
    let base = std::path::PathBuf::from(home);
    let dir = if cfg!(target_os = "macos") {
        base.join("Library/Application Support/melonslicer")
    } else if cfg!(windows) {
        base.join("melonslicer")
    } else {
        base.join(".config/melonslicer")
    };
    Some(dir.join(format!("{key}.json")))
}

pub fn load_settings<T: serde::de::DeserializeOwned>(key: &str) -> Option<T> {
    #[cfg(not(target_arch = "wasm32"))]
    let text = std::fs::read_to_string(settings_path(key)?).ok()?;
    #[cfg(target_arch = "wasm32")]
    let text = web_sys::window()?
        .local_storage()
        .ok()??
        .get_item(key)
        .ok()??;
    serde_json::from_str(&text).ok()
}

pub fn save_settings<T: serde::Serialize>(key: &str, value: &T) {
    let Ok(text) = serde_json::to_string_pretty(value) else {
        return;
    };
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = settings_path(key) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.set_item(key, &text);
    }
}

/// Saves a project. Natively: to `path`, or asks for one (returns the chosen path).
/// On the web the file is downloaded.
pub fn save_project(
    default_name: &str,
    path: Option<&str>,
    content: &str,
) -> Result<Option<String>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = match path {
            Some(p) => std::path::PathBuf::from(p),
            None => {
                let Some(p) = rfd::FileDialog::new()
                    .add_filter("melonslicer project", &["melon"])
                    .set_file_name(format!("{default_name}.melon"))
                    .save_file()
                else {
                    return Ok(None);
                };
                p
            }
        };
        let path = if path.extension().is_none() {
            path.with_extension("melon")
        } else {
            path
        };
        std::fs::write(&path, content).map_err(|e| e.to_string())?;
        Ok(Some(path.to_string_lossy().into_owned()))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        download_typed(
            &format!("{default_name}.melon"),
            content,
            "application/json",
        )
        .map_err(|e| format!("{e:?}"))?;
        Ok(None)
    }
}

#[cfg(target_arch = "wasm32")]
fn download_typed(name: &str, content: &str, mime: &str) -> Result<(), wasm_bindgen::JsValue> {
    use wasm_bindgen::JsCast;
    let parts = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(content));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &opts)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)?;
    let doc = web_sys::window().unwrap().document().unwrap();
    let a: web_sys::HtmlAnchorElement = doc.create_element("a")?.dyn_into()?;
    a.set_href(&url);
    a.set_download(name);
    a.click();
    web_sys::Url::revoke_object_url(&url)?;
    Ok(())
}
