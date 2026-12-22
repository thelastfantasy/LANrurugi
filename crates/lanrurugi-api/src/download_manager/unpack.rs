//! 039: a handed-off item's parts, extracted with 7-Zip (`lanrurugi-unpack`) into the one file
//! that is catalogued. Works in `<temp>/handoff/<item>/`; one extraction at a time.

use std::path::PathBuf;
use std::sync::OnceLock;

use lanrurugi_core::queue_error::QueueError;
use lanrurugi_unpack::UnpackError;
use tokio::sync::Semaphore;

use crate::download_manager::stream::DownloadedFile;
use crate::AppState;

pub(crate) const DIR: &str = "handoff";

/// The catalogued file, and what to remove once it is in the library.
pub(crate) struct Unpacked {
    pub file: DownloadedFile,
    pub work_dir: PathBuf,
    pub parts: Vec<PathBuf>,
}

impl Unpacked {
    /// Drops the working directory and the downloaded parts — only after the archive is in.
    pub(crate) async fn clean_up(self) {
        lanrurugi_unpack::clean_up(&self.work_dir, &self.parts).await;
    }
}

fn gate() -> &'static Semaphore {
    static GATE: OnceLock<Semaphore> = OnceLock::new();
    GATE.get_or_init(|| Semaphore::new(1))
}

pub(crate) fn work_dir(state: &AppState, item_id: &str) -> PathBuf {
    state.library.temp_dir.join(DIR).join(item_id)
}

fn queue_error(e: UnpackError) -> QueueError {
    match e {
        UnpackError::ToolMissing => QueueError::UnpackToolMissing,
        UnpackError::PasswordRequired => QueueError::ArchivePasswordRequired,
        UnpackError::PasswordWrong => QueueError::ArchivePasswordWrong,
        UnpackError::NoImages => QueueError::UnpackNoImages,
        UnpackError::NoSpace => QueueError::UnpackNoSpace {
            needed: 0,
            available: 0,
        },
        UnpackError::TimedOut | UnpackError::Failed(_) => QueueError::UnpackFailed {
            detail: e.to_string(),
        },
    }
}

/// The name the catalogued archive gets: the parts' common name (`Title.part1.rar` → `Title.zip`).
fn archive_name(first: &str, catalogued: &std::path::Path) -> String {
    let ext = catalogued
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("zip")
        .to_ascii_lowercase();
    let mut stem = first.to_string();
    static PART: OnceLock<regex::Regex> = OnceLock::new();
    let part = PART.get_or_init(|| {
        regex::Regex::new(r"(?i)(\.part0*1)?\.(rar|7z|zip|r00|cbr|cbz|cb7)(\.0*1)?$")
            .expect("part pattern")
    });
    if let Some(found) = part.find(&stem) {
        stem.truncate(found.start());
    }
    if stem.is_empty() {
        stem = "archive".into();
    }
    format!("{stem}.{ext}")
}

pub(crate) async fn unpack(
    state: &AppState,
    item_id: &str,
    parts: Vec<DownloadedFile>,
    password: Option<&str>,
) -> Result<Unpacked, QueueError> {
    let Some(first) = parts.first() else {
        return Err(QueueError::UnpackNoImages);
    };
    let first_name = first.filename.clone();
    let work = work_dir(state, item_id);
    let downloaded: u64 = parts
        .iter()
        .filter_map(|p| std::fs::metadata(&p.path).ok())
        .map(|m| m.len())
        .sum();
    // Extracted pictures, then the zip packed from them: about twice the download.
    let needed = downloaded.saturating_mul(2);
    if let Some(available) = lanrurugi_unpack::available_space(&state.library.temp_dir)
        && available < needed
    {
        return Err(QueueError::UnpackNoSpace { needed, available });
    }
    let _turn = gate().acquire().await.map_err(|_| QueueError::Internal)?;
    let gathered: Vec<(PathBuf, String)> = parts
        .iter()
        .map(|p| (p.path.clone(), p.filename.clone()))
        .collect();
    let parts_dir = work.join("parts");
    let out_dir = work.join("out");
    let first_part = {
        let parts_dir = parts_dir.clone();
        tokio::task::spawn_blocking(move || lanrurugi_unpack::gather_parts(&parts_dir, &gathered))
            .await
            .map_err(|_| QueueError::Internal)?
            .map_err(queue_error)?
    };
    lanrurugi_unpack::remove_tree(&out_dir).await;
    let extracted =
        lanrurugi_unpack::extract(&first_part, &out_dir, password, lanrurugi_unpack::TIMEOUT).await;
    if let Err(e) = extracted {
        // The parts stay (a retry needs them); the half-extracted tree and the links do not.
        lanrurugi_unpack::remove_tree(&out_dir).await;
        lanrurugi_unpack::remove_tree(&parts_dir).await;
        return Err(queue_error(e));
    }
    let catalogued = {
        let (out_dir, work) = (out_dir.clone(), work.clone());
        tokio::task::spawn_blocking(move || {
            let zip = work.join(format!("joined-{}.zip", uuid::Uuid::new_v4().simple()));
            let file = lanrurugi_unpack::catalogue_file(&out_dir, &zip)?;
            lanrurugi_unpack::keep_outside(&file, &work)
        })
        .await
        .map_err(|_| QueueError::Internal)?
        .map_err(queue_error)?
    };
    lanrurugi_unpack::remove_tree(&out_dir).await;
    lanrurugi_unpack::remove_tree(&parts_dir).await;
    Ok(Unpacked {
        file: DownloadedFile {
            filename: archive_name(&first_name, &catalogued),
            path: catalogued,
            bytes_downloaded: downloaded,
            blake3: None,
        },
        work_dir: work,
        parts: parts.into_iter().map(|p| p.path).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_is_named_after_its_parts() {
        let zip = std::path::Path::new("/t/joined-1.zip");
        assert_eq!(archive_name("Title.part1.rar", zip), "Title.zip");
        assert_eq!(archive_name("Title.7z.001", zip), "Title.zip");
        assert_eq!(archive_name("Title_v05.rar", zip), "Title_v05.zip");
        assert_eq!(
            archive_name("Title.rar", std::path::Path::new("/t/inner.cbz")),
            "Title.cbz"
        );
        assert_eq!(archive_name(".rar", zip), "archive.zip");
    }
}
