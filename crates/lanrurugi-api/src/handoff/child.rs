//! 039: starting a handed-off row — each part's link traded for a real download through the row's
//! own plugin (which brings its own login), mirrors tried in turn.

use lanrurugi_core::queue_error::QueueError;
use lanrurugi_plugin::protocol::{DownloadRequest, DownloadResult, PluginInfo};
use lanrurugi_storage::download_queue::HandoffChild;
use serde_json::json;

use crate::download_manager::stream::DownloadedFile;
use crate::AppState;

/// What `run_managed_downloads` needs on top of the downloads themselves.
#[derive(Clone)]
pub(crate) struct HandoffRun {
    /// The part each entry of the downloads belongs to.
    pub part_indexes: Vec<u32>,
    /// Parts a previous attempt already downloaded in full.
    pub staged: Vec<(u32, DownloadedFile)>,
    pub password: Option<String>,
    /// Several parts, or a password: the download is extracted before it is catalogued.
    pub unpack: bool,
    /// The `source:` the archive gets.
    pub source: String,
}

pub(crate) enum Resolved {
    Ready(Vec<DownloadRequest>, HandoffRun),
    /// A failure another source cannot fix (an account problem, a hand-off too deep).
    Failed(QueueError),
    /// Every mirror of a part failed; another source may still have it.
    Exhausted(QueueError),
}

/// A part's earlier download, when its file is still there at the recorded size.
async fn still_staged(
    part: &lanrurugi_storage::download_queue::HandoffChildPart,
) -> Option<DownloadedFile> {
    let staged = part.staged.as_ref()?;
    let meta = tokio::fs::metadata(&staged.path).await.ok()?;
    if part.size.is_some_and(|size| size != meta.len()) {
        return None;
    }
    Some(DownloadedFile {
        path: staged.path.clone().into(),
        filename: staged.filename.clone(),
        bytes_downloaded: 0,
        blake3: staged.blake3.clone(),
    })
}

/// Whether a failed answer is about this link (dead, removed) rather than about the account or the
/// plugin — only those are worth another mirror.
fn link_failure(error: &QueueError) -> bool {
    match error {
        QueueError::PluginReported { settings, .. } => settings.is_none(),
        QueueError::PluginExecutionFailed { .. }
        | QueueError::EmptyPluginResult { .. }
        | QueueError::MalformedPluginResponse { .. } => true,
        _ => false,
    }
}

/// The real download for one link, or why there is none.
async fn resolve_link(
    state: &AppState,
    namespace: &str,
    info: &PluginInfo,
    url: &str,
    customargs: &[serde_json::Value],
) -> Result<DownloadRequest, QueueError> {
    let args = json!({ "url": url, "customargs": customargs });
    let value = crate::plugins::execute_with_login(state, namespace, info, "exec_download", args)
        .await
        .map_err(|e| crate::plugins::queue_error_from_pool_error(namespace, &e))?;
    let result: DownloadResult =
        serde_json::from_value(value).map_err(|_| QueueError::MalformedPluginResponse {
            plugin: namespace.to_string(),
        })?;
    if let Some(error) = result.error {
        return Err(crate::plugins::queue_error_from_plugin_error(
            namespace, &error,
        ));
    }
    if result.handoff.is_some() || result.options.is_some() {
        return Err(QueueError::HandoffTooDeep {
            plugin: namespace.to_string(),
        });
    }
    result
        .downloads
        .and_then(|d| d.into_iter().next())
        .ok_or(QueueError::EmptyPluginResult {
            plugin: namespace.to_string(),
        })
}

/// Resolves every part still missing, moving to the next mirror when a link has failed. The
/// mirror in use is saved on the row so a retry starts from it.
pub(crate) async fn resolve(
    state: &AppState,
    item_id: &str,
    namespace: &str,
    info: &PluginInfo,
    customargs: &[serde_json::Value],
    mut child: HandoffChild,
) -> Resolved {
    let mut downloads = Vec::new();
    let mut part_indexes = Vec::new();
    let mut staged = Vec::new();
    let mut mirrors_moved = false;
    for (index, part) in child.parts.iter_mut().enumerate() {
        let index = index as u32;
        if let Some(file) = still_staged(part).await {
            staged.push((index, file));
            continue;
        }
        part.staged = None;
        loop {
            match resolve_link(state, namespace, info, part.current_url(), customargs).await {
                Ok(request) => {
                    downloads.push(request);
                    part_indexes.push(index);
                    break;
                }
                Err(error) if link_failure(&error) && part.next_mirror() => {
                    tracing::info!(item_id, part = index, error = ?error, "hand-off: link failed, trying a mirror");
                    mirrors_moved = true;
                }
                Err(error) if link_failure(&error) => return Resolved::Exhausted(error),
                Err(error) => return Resolved::Failed(error),
            }
        }
    }
    if mirrors_moved && let Ok(Some(mut row)) = state.download_queue.get(item_id).await {
        row.handoff = Some(child.clone());
        let _ = state.download_queue.update(&row).await;
    }
    let unpack = child.parts.len() > 1 || child.password.is_some();
    Resolved::Ready(
        downloads,
        HandoffRun {
            part_indexes,
            staged,
            password: child.password,
            unpack,
            source: child.source,
        },
    )
}

/// Records a part that downloaded in full, so a retry after another part failed skips it.
pub(crate) async fn record_part(
    state: &AppState,
    item_id: &str,
    index: u32,
    file: &DownloadedFile,
) {
    let Ok(Some(mut row)) = state.download_queue.get(item_id).await else {
        return;
    };
    let Some(part) = row
        .handoff
        .as_mut()
        .and_then(|h| h.parts.get_mut(index as usize))
    else {
        return;
    };
    part.staged = Some(lanrurugi_storage::download_queue::StagedDownload {
        path: file.path.to_string_lossy().into_owned(),
        filename: file.filename.clone(),
        blake3: file.blake3.clone(),
    });
    if let Err(e) = state.download_queue.update(&row).await {
        tracing::warn!(item_id, error = %e, "hand-off: could not record a finished part");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_link_failures_move_to_a_mirror() {
        let dead = QueueError::PluginReported {
            plugin: "p".into(),
            error_code: "File not found".into(),
            data: Default::default(),
            settings: None,
        };
        let account = QueueError::PluginReported {
            plugin: "p".into(),
            error_code: "premium required".into(),
            data: Default::default(),
            settings: Some(lanrurugi_core::queue_error::PluginSettingsTarget::Login),
        };
        assert!(link_failure(&dead));
        assert!(!link_failure(&account));
        assert!(!link_failure(&QueueError::HandoffTooDeep {
            plugin: "p".into()
        }));
    }
}
