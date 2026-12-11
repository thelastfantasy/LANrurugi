//! Installing a plugin file: write it to a staging path (where `plugin_info` can be asked what it
//! is), then move it into its type's directory, or throw it away. The plugins directory is this
//! crate's to write (docs/dev/resource-access.md).

use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// A file of that name is already there.
    #[error("already installed")]
    Exists,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Writes `bytes` to `dir/file_name`, creating `dir`. With `refuse_existing`, an existing file is
/// [`InstallError::Exists`] and is left alone.
pub async fn stage(
    dir: &Path,
    file_name: &str,
    bytes: &[u8],
    refuse_existing: bool,
) -> Result<PathBuf, InstallError> {
    tokio::fs::create_dir_all(dir).await?;
    let path = dir.join(file_name);
    if refuse_existing && path.exists() {
        return Err(InstallError::Exists);
    }
    tokio::fs::write(&path, bytes).await?;
    Ok(path)
}

/// Removes a staged file; a file already gone is fine.
pub async fn discard(staged: &Path) {
    let _ = tokio::fs::remove_file(staged).await;
}

/// Moves `staged` to `dir/kind/file_name`. Without `allow_overwrite`, an existing file there is
/// [`InstallError::Exists`]; with it, the rename replaces it atomically. The staged file is removed
/// on any failure.
pub async fn place(
    dir: &Path,
    staged: &Path,
    file_name: &str,
    kind: &str,
    allow_overwrite: bool,
) -> Result<PathBuf, InstallError> {
    let result = async {
        let final_dir = dir.join(kind);
        tokio::fs::create_dir_all(&final_dir).await?;
        let final_path = final_dir.join(file_name);
        if final_path.exists() && !allow_overwrite {
            return Err(InstallError::Exists);
        }
        tokio::fs::rename(staged, &final_path).await?;
        Ok(final_path)
    }
    .await;
    if result.is_err() {
        discard(staged).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stage_then_place_and_refusals() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let staged = stage(dir, "a.ts", b"x", true).await.unwrap();
        assert!(matches!(
            stage(dir, "a.ts", b"y", true).await,
            Err(InstallError::Exists)
        ));
        assert_eq!(std::fs::read(&staged).unwrap(), b"x");

        let placed = place(dir, &staged, "a.ts", "metadata", false)
            .await
            .unwrap();
        assert_eq!(placed, dir.join("metadata/a.ts"));
        assert!(!staged.exists());

        // A second one of the same name: refused, and its staged copy removed.
        let staged = stage(dir, "a.ts", b"z", true).await.unwrap();
        assert!(matches!(
            place(dir, &staged, "a.ts", "metadata", false).await,
            Err(InstallError::Exists)
        ));
        assert!(!staged.exists());
        assert_eq!(std::fs::read(&placed).unwrap(), b"x");

        // Allowed to overwrite: replaced.
        let staged = stage(dir, "a.ts", b"w", true).await.unwrap();
        place(dir, &staged, "a.ts", "metadata", true).await.unwrap();
        assert_eq!(std::fs::read(&placed).unwrap(), b"w");
    }
}
