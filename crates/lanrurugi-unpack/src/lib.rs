//! 039: joining and extracting multi-part or password-protected downloads with 7-Zip (`7zz`).
//!
//! libarchive, which reads every archive in the library, cannot decrypt RAR or 7z and does not
//! read split archives as one, so a hand-off item made of parts (or carrying a password) is
//! extracted here first and catalogued as one ordinary archive. The password goes to 7-Zip on its
//! standard input, never on the command line.

#![allow(
    clippy::disallowed_methods,
    reason = "resource-owner: subprocess, fs-write"
)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;

/// The environment variable naming the 7-Zip to run.
pub const TOOL_ENV: &str = "LANRURUGI_7ZZ";

/// Longest an extraction may run.
pub const TIMEOUT: Duration = Duration::from_secs(30 * 60);

const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "avif", "jxl", "bmp", "tif", "tiff",
];
const ARCHIVE_EXTENSIONS: &[&str] = &["zip", "cbz", "rar", "cbr", "7z", "cb7", "pdf", "epub"];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UnpackError {
    #[error("7-Zip is not installed")]
    ToolMissing,
    #[error("the archive needs a password")]
    PasswordRequired,
    #[error("the archive password is wrong")]
    PasswordWrong,
    #[error("not enough disk space")]
    NoSpace,
    #[error("extraction took too long")]
    TimedOut,
    #[error("nothing readable in the archive")]
    NoImages,
    #[error("{0}")]
    Failed(String),
}

/// The 7-Zip to run: `LANRURUGI_7ZZ`, else `7zz`, else `7z` on the `PATH`.
pub fn tool() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(TOOL_ENV).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH")?;
    ["7zz", "7z"].iter().find_map(|name| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
    })
}

/// Threads for one extraction: about 30% of the cores, at least one.
fn threads() -> usize {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    (cores * 3 / 10).max(1)
}

/// What a failed 7-Zip run means, from its exit code and output.
pub fn classify(code: Option<i32>, output: &str, had_password: bool) -> UnpackError {
    let lower = output.to_lowercase();
    if lower.contains("wrong password") || lower.contains("enter password") {
        return if had_password {
            UnpackError::PasswordWrong
        } else {
            UnpackError::PasswordRequired
        };
    }
    if lower.contains("not enough space") || lower.contains("no space left") {
        return UnpackError::NoSpace;
    }
    let reason = output
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with("ERROR:"))
        .unwrap_or("7-Zip failed")
        .to_string();
    match code {
        Some(8) => UnpackError::NoSpace,
        _ => UnpackError::Failed(reason),
    }
}

/// Extracts `first_part` (the first file of a split archive, or the only one) into `out_dir`.
pub async fn extract(
    first_part: &Path,
    out_dir: &Path,
    password: Option<&str>,
    timeout: Duration,
) -> Result<(), UnpackError> {
    let tool = tool().ok_or(UnpackError::ToolMissing)?;
    tokio::fs::create_dir_all(out_dir)
        .await
        .map_err(|e| UnpackError::Failed(e.to_string()))?;
    let mut child = tokio::process::Command::new(&tool)
        .arg("x")
        .arg("-y")
        .arg("-bd")
        .arg(format!("-mmt={}", threads()))
        .arg(format!("-o{}", out_dir.display()))
        .arg(first_part)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => UnpackError::ToolMissing,
            _ => UnpackError::Failed(e.to_string()),
        })?;
    // Asked for only when the archive is encrypted; an empty line answers "no password" instead
    // of leaving 7-Zip waiting.
    if let Some(mut stdin) = child.stdin.take() {
        let line = format!("{}\n", password.unwrap_or(""));
        let _ = stdin.write_all(line.as_bytes()).await;
    }
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => return Err(UnpackError::Failed(e.to_string())),
        Err(_) => return Err(UnpackError::TimedOut),
    };
    if output.status.success() {
        return Ok(());
    }
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Err(classify(output.status.code(), &text, password.is_some()))
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Every file under `dir`, relative to it.
fn files_under(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                out.push(entry.path());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// What the extracted tree should be catalogued as: the archive it holds when it is just one
/// archive (a zip inside the rar), else its pictures packed into an uncompressed zip at `zip_path`.
pub fn catalogue_file(out_dir: &Path, zip_path: &Path) -> Result<PathBuf, UnpackError> {
    let files = files_under(out_dir).map_err(|e| UnpackError::Failed(e.to_string()))?;
    let images: Vec<&PathBuf> = files
        .iter()
        .filter(|p| IMAGE_EXTENSIONS.contains(&extension(p).as_str()))
        .collect();
    if images.is_empty() {
        let archives: Vec<&PathBuf> = files
            .iter()
            .filter(|p| ARCHIVE_EXTENSIONS.contains(&extension(p).as_str()))
            .collect();
        return match archives.as_slice() {
            [only] => Ok((*only).clone()),
            _ => Err(UnpackError::NoImages),
        };
    }
    let file = std::fs::File::create(zip_path).map_err(|e| UnpackError::Failed(e.to_string()))?;
    let mut writer = zip::ZipWriter::new(std::io::BufWriter::with_capacity(1 << 20, file));
    // Stored: the pictures are compressed already.
    let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);
    for image in images {
        let name = image
            .strip_prefix(out_dir)
            .unwrap_or(image)
            .to_string_lossy()
            .replace('\\', "/");
        writer
            .start_file(name, options)
            .map_err(|e| UnpackError::Failed(e.to_string()))?;
        let mut source =
            std::fs::File::open(image).map_err(|e| UnpackError::Failed(e.to_string()))?;
        std::io::copy(&mut source, &mut writer).map_err(|e| UnpackError::Failed(e.to_string()))?;
    }
    let mut buffered = writer
        .finish()
        .map_err(|e| UnpackError::Failed(e.to_string()))?;
    std::io::Write::flush(&mut buffered).map_err(|e| UnpackError::Failed(e.to_string()))?;
    Ok(zip_path.to_path_buf())
}

/// Puts `parts` (staged path, real filename), in order, side by side under `dir` with their real
/// names — a split archive is only read as one when its parts are named and placed so — and
/// returns the first. Hard links where possible, so the staged files stay where a retry finds them.
pub fn gather_parts(dir: &Path, parts: &[(PathBuf, String)]) -> Result<PathBuf, UnpackError> {
    std::fs::create_dir_all(dir).map_err(|e| UnpackError::Failed(e.to_string()))?;
    let mut first = None;
    for (staged, filename) in parts {
        let name = Path::new(filename)
            .file_name()
            .map(|n| n.to_os_string())
            .ok_or_else(|| UnpackError::Failed(format!("bad part name {filename:?}")))?;
        let target = dir.join(name);
        let _ = std::fs::remove_file(&target);
        if std::fs::hard_link(staged, &target).is_err() {
            std::fs::copy(staged, &target).map_err(|e| UnpackError::Failed(e.to_string()))?;
        }
        first.get_or_insert(target);
    }
    first.ok_or_else(|| UnpackError::Failed("no parts".into()))
}

/// Moves the file to catalogue out of the extraction tree, so the tree can go.
pub fn keep_outside(file: &Path, work_dir: &Path) -> Result<PathBuf, UnpackError> {
    if file.parent() == Some(work_dir) {
        return Ok(file.to_path_buf());
    }
    let name = file
        .file_name()
        .ok_or_else(|| UnpackError::Failed("bad file name".into()))?;
    let target = work_dir.join(name);
    std::fs::rename(file, &target).map_err(|e| UnpackError::Failed(e.to_string()))?;
    Ok(target)
}

/// Removes a directory tree (an extraction or the gathered parts).
pub async fn remove_tree(dir: &Path) {
    let _ = tokio::fs::remove_dir_all(dir).await;
}

/// Bytes the extracted tree takes.
pub fn tree_size(dir: &Path) -> u64 {
    files_under(dir)
        .map(|files| {
            files
                .iter()
                .filter_map(|f| std::fs::metadata(f).ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

/// Removes a working directory and the parts it was made from.
pub async fn clean_up(work_dir: &Path, parts: &[PathBuf]) {
    let _ = tokio::fs::remove_dir_all(work_dir).await;
    for part in parts {
        let _ = tokio::fs::remove_file(part).await;
    }
}

/// Free bytes on the filesystem holding `dir`, when the platform can say.
pub fn available_space(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: `path` is a valid NUL-terminated string and `stat` a writable struct of the
        // type the call fills.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statvfs(path.as_ptr(), &mut stat) };
        #[allow(
            clippy::unnecessary_cast,
            reason = "the field types differ between platforms"
        )]
        let free = stat.f_bavail as u64 * stat.f_frsize as u64;
        (rc == 0).then_some(free)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_told_apart() {
        let wrong = "ERROR: arc.7z.001\nCannot open encrypted archive. Wrong password?\n";
        assert_eq!(classify(Some(2), wrong, true), UnpackError::PasswordWrong);
        assert_eq!(
            classify(Some(2), wrong, false),
            UnpackError::PasswordRequired
        );
        assert_eq!(
            classify(
                Some(2),
                "ERROR: x\nData Error in encrypted file. Wrong password? : a.jpg",
                true
            ),
            UnpackError::PasswordWrong
        );
        assert_eq!(
            classify(
                Some(2),
                "ERROR: bad.rar\nCannot open the file as archive\n",
                false
            ),
            UnpackError::Failed("Cannot open the file as archive".into())
        );
        assert_eq!(
            classify(Some(2), "There is not enough space on the disk", false),
            UnpackError::NoSpace
        );
    }

    #[test]
    fn one_archive_inside_is_catalogued_as_it_is_and_pictures_are_packed() {
        let root = std::env::temp_dir().join(format!("lrr-unpack-test-{}", std::process::id()));
        let out = root.join("out");
        std::fs::create_dir_all(out.join("sub")).unwrap();
        std::fs::write(out.join("inner.zip"), b"PK").unwrap();
        std::fs::write(out.join("readme.txt"), b"x").unwrap();
        assert_eq!(
            catalogue_file(&out, &root.join("a.zip")).unwrap(),
            out.join("inner.zip")
        );

        std::fs::write(out.join("sub").join("01.jpg"), b"jpg").unwrap();
        std::fs::write(out.join("02.png"), b"png").unwrap();
        let packed = catalogue_file(&out, &root.join("a.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&packed).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["02.png", "sub/01.jpg"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_empty_tree_has_nothing_to_catalogue() {
        let root = std::env::temp_dir().join(format!("lrr-unpack-empty-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(
            catalogue_file(&root, &root.join("a.zip")),
            Err(UnpackError::NoImages)
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
