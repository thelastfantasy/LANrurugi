//! Storage problems found at start-up, shown to an administrator as a homepage toast next to the
//! default-password one (`GET /login/status`'s `storage_warnings`).

use std::sync::Mutex;

use axum::{extract::State, response::IntoResponse, routing::post, Router};
use deadpool_redis::redis::AsyncCommands;

use crate::AppState;

/// Set once an administrator chose to go on without a mounted cache directory and to stop being
/// asked (config DB).
const CACHE_UNMOUNTED_OK_KEY: &str = "LANRURUGI_CACHE_UNMOUNTED_OK";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageWarning {
    /// The library directory is not a mounted volume in this container.
    LibraryUnmounted,
    /// The thumbnail directory is not a mounted volume in this container.
    ThumbnailsUnmounted,
    /// The bundled Redis's data directory is not a mounted volume in this container.
    DatabaseUnmounted,
    /// The cache directory (fingerprints, indexes) is not a mounted volume in this container.
    CacheUnmounted,
    /// No archive file the database knows of exists; the records were kept.
    LibraryMissing,
}

static WARNINGS: Mutex<Vec<StorageWarning>> = Mutex::new(Vec::new());

/// Records `warning` for the rest of this process's life.
pub fn report(warning: StorageWarning) {
    let mut warnings = WARNINGS.lock().unwrap_or_else(|e| e.into_inner());
    if !warnings.contains(&warning) {
        warnings.push(warning);
    }
}

pub fn current() -> Vec<StorageWarning> {
    WARNINGS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// At start-up, after the mount checks: with the cache directory unmounted, fingerprint work
/// nobody asked for waits for the administrator's answer (mount it, or go ahead), unless they
/// already said to go ahead for good.
pub async fn hold_cache_work_if_unmounted(config: &deadpool_redis::Pool) {
    if !current().contains(&StorageWarning::CacheUnmounted) {
        return;
    }
    let go_ahead = match config.get().await {
        Ok(mut conn) => conn
            .exists::<_, bool>(CACHE_UNMOUNTED_OK_KEY)
            .await
            .unwrap_or(false),
        Err(_) => false,
    };
    if !go_ahead {
        tracing::warn!(
            "the cache directory is not mounted: page fingerprint work waits for the administrator"
        );
        lanrurugi_scanner::fingerprints::set_paused(true);
    }
}

/// Whether fingerprint work is held back for an unmounted cache directory (`GET /login/status`).
pub fn cache_work_held() -> bool {
    lanrurugi_scanner::fingerprints::paused()
}

pub fn router() -> Router<AppState> {
    Router::new().route("/storage/cache-unmounted", post(go_ahead_without_cache))
}

#[derive(serde::Deserialize, Default)]
struct GoAhead {
    /// Remember the answer: later start-ups neither hold the work back nor ask again.
    #[serde(default)]
    remember: bool,
}

/// `POST /storage/cache-unmounted` — go on computing fingerprints in the unmounted cache directory.
async fn go_ahead_without_cache(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<GoAhead>,
) -> axum::response::Response {
    if body.remember {
        match state.redis.config.get().await {
            Ok(mut conn) => {
                let _: Result<(), _> = conn.set(CACHE_UNMOUNTED_OK_KEY, "1").await;
            }
            Err(e) => tracing::warn!(error = %e, "could not remember the cache-directory answer"),
        }
    }
    let was_held = cache_work_held();
    lanrurugi_scanner::fingerprints::set_paused(false);
    if was_held {
        // The start-up pass that anchors bookmarks and stamps was skipped while held.
        let state = state.clone();
        tokio::spawn(async move { crate::page_identity_jobs::anchor_marks_once(&state).await });
    }
    axum::Json(serde_json::json!({ "operation": "cache_unmounted", "success": 1 })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warning_is_reported_once() {
        report(StorageWarning::LibraryMissing);
        report(StorageWarning::LibraryMissing);
        let count = current()
            .iter()
            .filter(|w| **w == StorageWarning::LibraryMissing)
            .count();
        assert_eq!(count, 1);
        assert_eq!(
            serde_json::to_value(StorageWarning::ThumbnailsUnmounted).unwrap(),
            "thumbnails_unmounted"
        );
    }
}
