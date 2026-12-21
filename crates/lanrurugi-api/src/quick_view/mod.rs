//! 038 quick view: read a third-party gallery in the reader without downloading it.
//!
//! A download plugin that declares `quick_view` describes the gallery (`openGallery`); this module
//! keeps the session in memory, fetches each page's original bytes the way the plugin says (page
//! addresses, page-by-page `resolvePage`, or a ZIP read by byte range), caches them under
//! `<temp>/quickview/`, and serves them through the same rendering as `/archives/{id}/page`.
//! Nothing here touches the library: no record, no index, no progress, no activity entry.

mod cache;
mod remote_zip;
mod source;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::archives::{cached_rendering, page_response, render_raw_page, PageParams, PageRequest};
use crate::auth_context::AuthContext;
use crate::common::{coded_error, error, not_found};
use crate::download_manager::domain_rules::DomainRule;
use crate::AppState;
use remote_zip::OpenError;
use source::PageSource;

pub(crate) use cache::DIR as CACHE_DIR;

/// A session nobody has read from for this long is dropped with its cached pages.
const IDLE: Duration = Duration::from_secs(2 * 60 * 60);
const SWEEP_EVERY: Duration = Duration::from_secs(10 * 60);
/// Original pages kept across all sessions; converted renderings stay longer, in the conversion
/// cache.
const KEEP_ORIGINALS: usize = 100;
const ID_PREFIX: &str = "QV";
/// The overview tile for a page the reader has not fetched yet.
const NOT_FETCHED_TILE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="600" height="840" viewBox="0 0 600 840"><rect width="600" height="840" fill="#8884"/></svg>"##;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/quickview", post(create))
        .route("/quickview/{id}", axum::routing::delete(close))
        .route("/quickview/{id}/metadata", get(metadata))
        .route("/quickview/{id}/files", get(files))
        .route("/quickview/{id}/page", get(page))
        .route("/quickview/{id}/thumbnails", get(thumbnails))
        .route("/quickview/{id}/thumbnail", get(thumbnail))
}

/// Whether `id` names a quick-view session rather than an archive.
pub(crate) fn is_session_id(id: &str) -> bool {
    id.len() == ID_PREFIX.len() + 32
        && id.starts_with(ID_PREFIX)
        && id[ID_PREFIX.len()..].bytes().all(|b| b.is_ascii_hexdigit())
}

struct Session {
    id: String,
    owner: String,
    url: String,
    plugin: String,
    info: lanrurugi_plugin::protocol::PluginInfo,
    rules: Vec<DomainRule>,
    title: String,
    tags: String,
    source: PageSource,
    names: Vec<String>,
    /// Each fetched page's original size, for the reader's file-info bar once only the converted
    /// rendering is left.
    sizes: Mutex<HashMap<usize, u64>>,
    last_used: Mutex<Instant>,
}

impl Session {
    fn touch(&self) {
        *self.last_used.lock().expect("session clock") = Instant::now();
    }

    fn idle(&self) -> bool {
        self.last_used.lock().expect("session clock").elapsed() > IDLE
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }
}

fn sessions() -> &'static Mutex<HashMap<String, Arc<Session>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<Session>>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Sessions belong to the login that opened them; another login gets a 404, like a missing one.
fn owner_of(auth: Option<&AuthContext>) -> String {
    auth.and_then(|a| a.session_family_id.clone())
        .unwrap_or_else(|| "session".to_string())
}

fn lookup(id: &str, auth: Option<&AuthContext>) -> Option<Arc<Session>> {
    let owner = owner_of(auth);
    let found = sessions()
        .lock()
        .expect("quick view sessions")
        .get(id)
        .filter(|s| s.owner == owner)
        .cloned()?;
    found.touch();
    Some(found)
}

/// Started with the first session: drops idle sessions and, once, whatever an earlier process left
/// in the cache directory.
fn start_sweeper(state: &AppState) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let temp_dir = state.library.temp_dir.clone();
    tokio::spawn(async move {
        cache::clear_all(&temp_dir).await;
        let mut interval = tokio::time::interval(SWEEP_EVERY);
        loop {
            interval.tick().await;
            let expired: Vec<String> = {
                let mut table = sessions().lock().expect("quick view sessions");
                let ids: Vec<String> = table
                    .values()
                    .filter(|s| s.idle())
                    .map(|s| s.id.clone())
                    .collect();
                for id in &ids {
                    table.remove(id);
                }
                ids
            };
            for id in expired {
                cache::remove_session(&temp_dir, &id).await;
            }
        }
    });
}

#[derive(Deserialize)]
struct CreateBody {
    url: String,
}

const CREATE: &str = "quick_view";

async fn create(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Json(body): Json<CreateBody>,
) -> Response {
    let url = body.url.trim();
    // A pasted address without a scheme (`panda.chaika.moe/archive/1`) means https.
    let url = if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    if !(url.starts_with("http://") || url.starts_with("https://"))
        || url::Url::parse(&url).is_err()
    {
        return coded_error(
            StatusCode::BAD_REQUEST,
            CREATE,
            "invalid_url",
            "not an http(s) address",
        );
    }
    let owner = owner_of(auth.as_deref());
    let existing = sessions()
        .lock()
        .expect("quick view sessions")
        .values()
        .find(|s| s.owner == owner && s.url == url)
        .cloned();
    if let Some(session) = existing {
        session.touch();
        return Json(summary(&session)).into_response();
    }

    let Some((plugin, info)) = crate::plugins::quick_view_plugin_for(&state, &url).await else {
        return coded_error(
            StatusCode::NOT_FOUND,
            CREATE,
            "no_plugin",
            "no installed download plugin offers quick view for this site",
        );
    };
    let gallery = match crate::plugins::quick_view_open(&state, &plugin, &info, &url).await {
        Ok(Some(value)) => match serde_json::from_value::<source::Gallery>(value) {
            Ok(gallery) => gallery,
            Err(e) => {
                return coded_error(
                    StatusCode::BAD_GATEWAY,
                    CREATE,
                    "plugin_error",
                    format!("the plugin's gallery answer is malformed: {e}"),
                )
            }
        },
        Ok(None) => {
            return coded_error(
                StatusCode::NOT_FOUND,
                CREATE,
                "no_plugin",
                "the plugin declares quick view but does not export openGallery",
            )
        }
        Err(message) => {
            return coded_error(StatusCode::BAD_GATEWAY, CREATE, "plugin_error", message)
        }
    };
    let rules = crate::plugins::quick_view_domain_rules(&state, &plugin).await;
    let source = match source::open(&plugin, &rules, gallery.pages).await {
        Ok(source) => source,
        Err(OpenError::Unsupported(message)) => {
            return coded_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                CREATE,
                "unsupported",
                message,
            )
        }
        Err(OpenError::Network(message)) => {
            return coded_error(StatusCode::BAD_GATEWAY, CREATE, "network", message)
        }
    };
    let names = source.page_names();
    if names.is_empty() {
        return coded_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            CREATE,
            "unsupported",
            "the gallery has no pages",
        );
    }
    let session = Arc::new(Session {
        id: format!("{ID_PREFIX}{}", uuid::Uuid::new_v4().simple()),
        owner,
        url,
        plugin,
        info,
        rules,
        title: gallery.title,
        tags: gallery.tags.unwrap_or_default(),
        source,
        names,
        sizes: Mutex::new(HashMap::new()),
        last_used: Mutex::new(Instant::now()),
    });
    start_sweeper(&state);
    sessions()
        .lock()
        .expect("quick view sessions")
        .insert(session.id.clone(), session.clone());
    tracing::info!(id = %session.id, plugin = %session.plugin, pages = session.names.len(), "quick view opened");
    Json(summary(&session)).into_response()
}

fn summary(session: &Session) -> serde_json::Value {
    json!({
        "id": session.id,
        "title": session.title,
        "pagecount": session.names.len(),
        "plugin": session.plugin,
        "url": session.url,
    })
}

async fn close(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    if lookup(&id, auth.as_deref()).is_some() {
        sessions().lock().expect("quick view sessions").remove(&id);
        cache::remove_session(&state.library.temp_dir, &id).await;
    }
    Json(json!({ "success": 1 })).into_response()
}

fn missing(operation: &str, id: &str) -> Response {
    not_found(operation, format!("quick view session {id} does not exist"))
}

/// The subset of `/archives/{id}/metadata` the reader reads, plus where the gallery came from.
async fn metadata(auth: Option<Extension<AuthContext>>, Path(id): Path<String>) -> Response {
    let Some(session) = lookup(&id, auth.as_deref()) else {
        return missing("quick_view_metadata", &id);
    };
    Json(json!({
        "arcid": session.id,
        "title": session.title,
        "filename": session.title,
        "tags": session.tags,
        "summary": "",
        "isnew": false,
        "extension": "",
        "progress": 0,
        "pagecount": session.names.len(),
        "lastreadtime": 0,
        "size": 0,
        "toc": [],
        "archive_count": null,
        "quick_view": { "url": session.url, "plugin": session.plugin },
    }))
    .into_response()
}

fn page_url(id: &str, name: &str) -> String {
    let encoded = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    format!("/api/quickview/{id}/page?path={encoded}&optimize=1")
}

async fn files(auth: Option<Extension<AuthContext>>, Path(id): Path<String>) -> Response {
    let Some(session) = lookup(&id, auth.as_deref()) else {
        return missing("quick_view_files", &id);
    };
    let pages: Vec<_> = session
        .names
        .iter()
        .map(|name| json!({ "url": page_url(&session.id, name), "is_patch": false }))
        .collect();
    Json(json!({ "job": 0, "pages": pages })).into_response()
}

/// A page's original bytes, fetched once however many requests ask at the same moment: the reader
/// asks for a page's preview, its full image and its size together, and each asking the site on
/// its own was enough to be rate-limited.
async fn raw_page(
    state: &AppState,
    session: &Arc<Session>,
    index: usize,
) -> Result<(std::path::PathBuf, bytes::Bytes), String> {
    type RawFlights = lanrurugi_core::singleflight::Singleflight<
        (String, usize),
        Result<(std::path::PathBuf, bytes::Bytes), String>,
    >;
    static FLIGHTS: OnceLock<RawFlights> = OnceLock::new();
    let flights = FLIGHTS.get_or_init(|| RawFlights::new(16));
    let state = state.clone();
    let session = session.clone();
    flights
        .run((session.id.clone(), index), move || async move {
            fetch_raw_page(&state, &session, index).await
        })
        .await
}

/// The cache, else the site. The cache path doubles as the ETag source.
async fn fetch_raw_page(
    state: &AppState,
    session: &Session,
    index: usize,
) -> Result<(std::path::PathBuf, bytes::Bytes), String> {
    let path = cache::page_path(&state.library.temp_dir, &session.id, index);
    if let Some(bytes) = cache::read_page(&path).await {
        return Ok((path, bytes));
    }
    let bytes = match &session.source {
        PageSource::List(pages) => {
            let page = pages.get(index).ok_or("no such page")?;
            source::fetch_page(&session.plugin, &session.rules, page).await?
        }
        PageSource::Lazy {
            count,
            state: page_state,
        } => {
            let page = source::resolve_lazy(
                state,
                &session.plugin,
                &session.info,
                &session.url,
                index,
                *count,
                page_state.as_ref(),
            )
            .await?;
            source::fetch_page(&session.plugin, &session.rules, &page).await?
        }
        PageSource::Archive(zip) => {
            let name = session.names.get(index).ok_or("no such page")?;
            zip.read(name).await.map_err(|e| match e {
                OpenError::Unsupported(m) | OpenError::Network(m) => m,
            })?
        }
    };
    session
        .sizes
        .lock()
        .expect("page sizes")
        .insert(index, bytes.len() as u64);
    if let Err(e) = cache::write_page(&path, &bytes).await {
        tracing::warn!(id = %session.id, index, error = %e, "could not cache a quick view page");
    }
    cache::prune_originals(&state.library.temp_dir, KEEP_ORIGINALS).await;
    Ok((path, bytes))
}

async fn page(
    State(state): State<AppState>,
    method: Method,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(params): Query<PageParams>,
    headers: HeaderMap,
) -> Response {
    let Some(session) = lookup(&id, auth.as_deref()) else {
        return missing("quick_view_page", &id);
    };
    let Some(index) = session.index_of(&params.path) else {
        return not_found("quick_view_page", format!("no page {}", params.path));
    };
    let request = PageRequest::from_request(&params, &headers, method == Method::HEAD);
    let key = (session.id.clone(), request.flight_key(&params.path, false));
    // Like `/archives/{id}/page`: the work runs in its own task so a reader that flips past the
    // page does not cancel the fetch and conversion it already paid for.
    let flight = tokio::spawn({
        let state = state.clone();
        let session = session.clone();
        let path = params.path.clone();
        async move {
            let flights = state.page_singleflight.clone();
            flights
                .run(key, move || async move {
                    // A page read before is served from its rendering even after its original
                    // has been pruned, rather than fetched from the site again.
                    if let Some(mut page) =
                        cached_rendering(&state, &session.id, &path, &request).await
                    {
                        if let Some(size) = session.sizes.lock().expect("page sizes").get(&index) {
                            page.orig_size = *size;
                        }
                        return Ok(page);
                    }
                    let (raw_path, raw) = raw_page(&state, &session, index).await?;
                    render_raw_page(
                        &state,
                        &session.id,
                        &path,
                        &raw_path.to_string_lossy(),
                        raw,
                        request.optimize,
                        request.mobile,
                        request.preview_variant,
                        request.requested_short_edge,
                        request.client_support,
                        request.head_only,
                        request.jxl_threads(),
                    )
                    .await
                })
                .await
        }
    });
    let result = flight
        .await
        .unwrap_or_else(|e| Err(format!("page worker stopped: {e}")));
    if let Err(message) = &result {
        tracing::warn!(id = %session.id, index, error = %message, "quick view page failed");
        return error(StatusCode::BAD_GATEWAY, "quick_view_page", message.clone());
    }
    page_response(result, &headers, &params.path, &request).await
}

#[derive(Deserialize)]
struct ThumbnailsQuery {
    #[serde(default = "first_page")]
    from: usize,
    #[serde(default = "default_count")]
    count: usize,
}

fn first_page() -> usize {
    1
}

fn default_count() -> usize {
    60
}

/// Same shape as `/archives/{id}/thumbnails`: one entry per page in the window.
async fn thumbnails(
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(query): Query<ThumbnailsQuery>,
) -> Response {
    let Some(session) = lookup(&id, auth.as_deref()) else {
        return missing("quick_view_thumbnails", &id);
    };
    let total = session.names.len();
    let from = query.from.max(1);
    let pages: Vec<_> = (from..=total)
        .take(query.count.min(500))
        .map(|page| {
            json!({
                "page": page,
                "arcId": session.id,
                "localPage": page,
                "name": session.names[page - 1],
            })
        })
        .collect();
    Json(json!({ "pages": pages, "total": total })).into_response()
}

#[derive(Deserialize)]
struct ThumbnailQuery {
    #[serde(default = "first_page")]
    page: usize,
}

/// A page's preview, only once the reader has fetched that page: an overview of a 200-page
/// gallery must not become 200 requests to the site.
async fn thumbnail(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(query): Query<ThumbnailQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(session) = lookup(&id, auth.as_deref()) else {
        return missing("quick_view_thumbnail", &id);
    };
    let index = query.page.max(1) - 1;
    let Some(name) = session.names.get(index) else {
        return not_found("quick_view_thumbnail", format!("no page {}", query.page));
    };
    let params = PageParams::preview(name.clone());
    let request = PageRequest::from_request(&params, &headers, false);
    if let Some(page) = cached_rendering(&state, &session.id, name, &request).await {
        return page_response(Ok(page), &headers, name, &request).await;
    }
    let raw_path = cache::page_path(&state.library.temp_dir, &session.id, index);
    let Some(raw) = cache::read_page(&raw_path).await else {
        // A plain tile rather than a 404, uncached, so the overview shows the real preview once
        // the reader has fetched the page.
        return (
            [
                (axum::http::header::CONTENT_TYPE, "image/svg+xml"),
                (axum::http::header::CACHE_CONTROL, "no-store"),
            ],
            NOT_FETCHED_TILE,
        )
            .into_response();
    };
    let result = render_raw_page(
        &state,
        &session.id,
        name,
        &raw_path.to_string_lossy(),
        raw,
        true,
        request.mobile,
        true,
        request.requested_short_edge,
        request.client_support,
        false,
        request.jxl_threads(),
    )
    .await;
    page_response(result, &headers, name, &request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_recognised_and_archive_ids_are_not() {
        let id = format!("{ID_PREFIX}{}", uuid::Uuid::new_v4().simple());
        assert!(is_session_id(&id));
        assert!(!is_session_id("0dc17d6955c7b87ae24c5a59ccfd08a4df0e1972"));
        assert!(!is_session_id("TANK_1786090216"));
        assert!(!is_session_id("QVnot-hex-at-all-but-the-right-length!!"));
    }

    #[test]
    fn page_urls_carry_archive_entry_names_safely() {
        let url = page_url("QVabc", "第1話/01 & 02.jpg");
        assert!(url.starts_with("/api/quickview/QVabc/page?path="));
        assert!(!url.contains(' ') && !url.contains("& "));
        assert!(url.ends_with("&optimize=1"));
    }
}
