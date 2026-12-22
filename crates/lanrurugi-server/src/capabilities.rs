//! One start-up summary of the optional native components, so a native install says up front which
//! features it cannot offer instead of each one failing later. Presence checks only: nothing is
//! loaded into this process.

use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Directories the dynamic loader searches by default on the supported systems.
const LIBRARY_DIRS: &[&str] = &[
    "/usr/local/lib",
    "/usr/lib",
    "/usr/lib64",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/opt/homebrew/lib",
];

/// `explicit` if it exists, else the first `name` in the loader's search directories.
fn find_library(explicit: Option<OsString>, name: &str, extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path) = explicit {
        let path = PathBuf::from(path);
        // A bare file name is handed to the loader as-is; it is only checkable by searching.
        if path.components().count() > 1 {
            return path.exists().then_some(path);
        }
    }
    extra_dirs
        .iter()
        .cloned()
        .chain(LIBRARY_DIRS.iter().map(PathBuf::from))
        .map(|dir| dir.join(name))
        .find(|path| path.exists())
}

/// `program` as given if it is a path, else its first match on `PATH`.
fn find_program(program: &Path) -> Option<PathBuf> {
    if program.components().count() > 1 {
        return program.exists().then(|| program.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

fn loader_path_dirs() -> Vec<PathBuf> {
    ["LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"]
        .iter()
        .filter_map(std::env::var_os)
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .collect()
}

/// A binary the server spawns from its own directory (`lanrurugi-*-worker`), found the same way
/// `embed_worker_client::worker_binary_path` does. Missing ones are a packaging mistake, not a
/// platform limitation — the beta.1/beta.2 images shipped without two of them and nothing said so.
fn sibling_binary(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = exe.parent()?.join(name);
    path.is_file().then_some(path)
}

/// Where each optional component was found (`None`: missing).
pub struct Components {
    pub pdfium: Option<PathBuf>,
    pub onnxruntime: Option<PathBuf>,
    pub djvulibre: Option<PathBuf>,
    pub deno: Option<PathBuf>,
    pub ocr_model: Option<PathBuf>,
    pub inpaint_model: Option<PathBuf>,
    pub bubble_model: Option<PathBuf>,
    pub book_worker: Option<PathBuf>,
    pub embed_worker: Option<PathBuf>,
    pub gpu_worker: Option<PathBuf>,
    pub sevenzip: Option<PathBuf>,
}

impl Components {
    /// Looks for every component the way the features that use them do.
    pub fn probe(deno_bin: &str) -> Self {
        let extra = loader_path_dirs();
        let djvu_tool = match std::env::var_os("LANRURUGI_DJVU_BIN_DIR") {
            Some(dir) => PathBuf::from(dir).join("ddjvu"),
            None => PathBuf::from("ddjvu"),
        };
        Self {
            pdfium: find_library(
                std::env::var_os("LANRURUGI_PDFIUM_LIB"),
                &format!("{DLL_PREFIX}pdfium{DLL_SUFFIX}"),
                &extra,
            ),
            onnxruntime: find_library(
                std::env::var_os("ORT_DYLIB_PATH"),
                &format!("{DLL_PREFIX}onnxruntime{DLL_SUFFIX}"),
                &extra,
            ),
            djvulibre: find_program(&djvu_tool),
            deno: find_program(Path::new(deno_bin)),
            ocr_model: lanrurugi_ocr::find_model_dir().ok(),
            inpaint_model: lanrurugi_inpaint::model_discovery::find_model_dir().ok(),
            bubble_model: lanrurugi_ocr::bubble_segment::model_discovery::find_model_dir().ok(),
            book_worker: sibling_binary("lanrurugi-book-worker"),
            embed_worker: sibling_binary("lanrurugi-embed-worker"),
            gpu_worker: sibling_binary("lanrurugi-gpu-worker"),
            sevenzip: lanrurugi_unpack::tool().filter(|p| p.is_file()),
        }
    }
}

/// Logs what is available, and one warning naming every feature that is not.
pub fn log_summary(deno_bin: &str) {
    let c = Components::probe(deno_bin);
    let show = |found: &Option<PathBuf>| match found {
        Some(path) => path.display().to_string(),
        None => "not found".to_owned(),
    };
    tracing::info!(
        pdfium = %show(&c.pdfium),
        onnxruntime = %show(&c.onnxruntime),
        djvulibre = %show(&c.djvulibre),
        deno = %show(&c.deno),
        ocr_model = %show(&c.ocr_model),
        inpaint_model = %show(&c.inpaint_model),
        bubble_model = %show(&c.bubble_model),
        book_worker = %show(&c.book_worker),
        embed_worker = %show(&c.embed_worker),
        gpu_worker = %show(&c.gpu_worker),
        sevenzip = %show(&c.sevenzip),
        // "bundled": no system CA certificates; HTTPS trusts the Mozilla roots in the binary.
        tls_roots = lanrurugi_core::http_client::root_source().as_str(),
        "optional components"
    );

    let mut unavailable = Vec::new();
    if c.pdfium.is_none() {
        unavailable.push("PDF books (PDFium)");
    }
    if c.djvulibre.is_none() {
        unavailable.push("DjVu books (DjVuLibre)");
    }
    if c.deno.is_none() {
        unavailable.push("plugins, downloads and subscriptions (Deno)");
    }
    if c.sevenzip.is_none() {
        unavailable.push("multi-part and password-protected downloads (7-Zip)");
    }
    if c.onnxruntime.is_none() {
        unavailable.push("recommendations, OCR and translation (ONNX Runtime)");
    } else if c.ocr_model.is_none() || c.inpaint_model.is_none() {
        unavailable.push("translation (models not downloaded — run fetch-models.sh)");
    }
    // A missing worker is a packaging bug, never something an operator can fix from settings — and
    // it fails silently everywhere else (each call site degrades to "no result"), so this warning
    // is the only place it surfaces at all.
    if c.book_worker.is_none() {
        unavailable.push("e-books (lanrurugi-book-worker missing next to the server)");
    }
    if c.embed_worker.is_none() {
        unavailable.push(
            "recommendations and AI grouping (lanrurugi-embed-worker missing next to the server)",
        );
    }
    if c.gpu_worker.is_none() {
        unavailable.push(
            "local translation, inpainting (lanrurugi-gpu-worker missing next to the server)",
        );
    }
    if !unavailable.is_empty() {
        tracing::warn!(
            features = %unavailable.join("; "),
            "some features are unavailable on this system"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_library_paths_are_checked_and_bare_names_searched() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("libdemo.so");
        std::fs::write(&lib, b"").unwrap();
        let extra = [dir.path().to_path_buf()];
        assert_eq!(
            find_library(Some(lib.clone().into()), "x", &[]),
            Some(lib.clone())
        );
        assert_eq!(
            find_library(
                Some(dir.path().join("nope.so").into()),
                "libdemo.so",
                &extra
            ),
            None
        );
        assert_eq!(
            find_library(Some("libdemo.so".into()), "libdemo.so", &extra),
            Some(lib.clone())
        );
        assert_eq!(find_library(None, "libdemo.so", &extra), Some(lib));
        assert_eq!(
            find_library(None, "libnot-installed-anywhere.so", &[]),
            None
        );
    }

    #[test]
    fn programs_are_found_on_path_or_by_path() {
        assert!(find_program(Path::new("sh")).is_some());
        assert!(find_program(Path::new("/bin/sh")).is_some());
        assert!(find_program(Path::new("definitely-not-a-program-here")).is_none());
    }
}
