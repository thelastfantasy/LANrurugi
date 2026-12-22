//! Where a quick-view page's original bytes come from, and the per-site gate every fetch passes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Semaphore;

use super::remote_zip::{FetchError, OpenError, RangeSource, RemoteZip};
use crate::download_manager::domain_rules::{self, DomainRule};
use crate::AppState;

/// Concurrent fetches per site rule, whatever the plugin allows: quick view reads a few pages
/// ahead, and a site's image quota is shared with real downloads.
const MAX_CONCURRENT: u32 = 3;
/// Attempts per request when the site says to slow down (429/503).
const ATTEMPTS: u32 = 3;
/// The longest `Retry-After` honoured; a site asking for more is reported as an error instead.
const MAX_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// Sends `build()`'s request, waiting out a 429/503 the way the site asks (or 2 s) and retrying.
async fn send_patiently(
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, String> {
    let mut attempt = 1;
    loop {
        let response = build().send().await.map_err(|e| e.to_string())?;
        let status = response.status();
        let busy = status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status == reqwest::StatusCode::SERVICE_UNAVAILABLE;
        if !busy || attempt >= ATTEMPTS {
            return Ok(response);
        }
        let wait = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(std::time::Duration::from_secs)
            .unwrap_or(std::time::Duration::from_secs(2));
        if wait > MAX_RETRY_AFTER {
            return Ok(response);
        }
        tokio::time::sleep(wait * attempt).await;
        attempt += 1;
    }
}

/// A single page larger than this is refused rather than held in memory.
const MAX_PAGE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PageRef {
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) headers: HashMap<String, String>,
}

/// `openGallery`'s answer (contracts/plugin-quick-view.md).
#[derive(Debug, Deserialize)]
pub(crate) struct Gallery {
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) tags: Option<String>,
    pub(crate) pages: PagesSpec,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum PagesSpec {
    List {
        pages: Vec<PageRef>,
    },
    Lazy {
        count: usize,
        #[serde(default)]
        state: Option<Value>,
    },
    Archive {
        url: String,
        #[serde(default)]
        headers: HashMap<String, String>,
    },
}

pub(crate) enum PageSource {
    List(Vec<PageRef>),
    Lazy { count: usize, state: Option<Value> },
    Archive(RemoteZip),
}

impl PageSource {
    /// The names the reader addresses pages by: an archive's entry names, else `0001`, `0002`…
    pub(crate) fn page_names(&self) -> Vec<String> {
        let numbered = |count: usize| (1..=count).map(|n| format!("{n:04}")).collect();
        match self {
            Self::List(pages) => numbered(pages.len()),
            Self::Lazy { count, .. } => numbered(*count),
            Self::Archive(zip) => zip.names.clone(),
        }
    }
}

/// One gate per plugin and matching domain rule, shared by every session of that plugin.
fn gate(plugin: &str, rules: &[DomainRule], host: &str) -> Arc<Semaphore> {
    static GATES: OnceLock<Mutex<HashMap<String, Arc<Semaphore>>>> = OnceLock::new();
    let limit = domain_rules::resolve(rules, host)
        .max_concurrent
        .unwrap_or(MAX_CONCURRENT)
        .clamp(1, MAX_CONCURRENT);
    let key = format!("{plugin}\u{0}{}", domain_rules::resolved_key(rules, host));
    let mut gates = GATES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("quick view gates");
    gates
        .entry(key)
        .or_insert_with(|| Arc::new(Semaphore::new(limit as usize)))
        .clone()
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
}

fn request(
    client: &reqwest::Client,
    url: &str,
    headers: &HashMap<String, String>,
) -> reqwest::RequestBuilder {
    headers.iter().fold(client.get(url), |req, (name, value)| {
        req.header(name, value)
    })
}

/// Fetches one page's bytes through the plugin's site gate.
pub(crate) async fn fetch_page(
    plugin: &str,
    rules: &[DomainRule],
    page: &PageRef,
) -> Result<Bytes, String> {
    let gate = gate(plugin, rules, &host_of(&page.url));
    let _permit = gate.acquire().await.map_err(|e| e.to_string())?;
    let client = crate::download_manager::outbound::outbound_client().map_err(|e| e.to_string())?;
    // Image hosts (E-Hentai's H@H nodes especially) sometimes cut a body off midway; one more
    // request almost always gets the whole picture.
    let mut cut_off = false;
    loop {
        let response = send_patiently(|| request(&client, &page.url, &page.headers))
            .await?
            .error_for_status()
            .map_err(|e| e.to_string())?;
        if response
            .content_length()
            .is_some_and(|n| n as usize > MAX_PAGE_BYTES)
        {
            return Err("the page is too large".to_string());
        }
        match response.bytes().await {
            Ok(bytes) if bytes.len() > MAX_PAGE_BYTES => {
                return Err("the page is too large".to_string());
            }
            Ok(bytes) => return Ok(bytes),
            Err(e) if !cut_off => {
                tracing::debug!(error = %e, "quick view page body cut off, retrying once");
                cut_off = true;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// A ZIP's byte ranges over HTTP. The first answer's final URL (after redirects) is reused, so a
/// redirecting download link costs its redirect once.
pub(crate) struct HttpRanges {
    url: Mutex<String>,
    headers: HashMap<String, String>,
    gate: Arc<Semaphore>,
}

impl HttpRanges {
    pub(crate) fn new(
        plugin: &str,
        rules: &[DomainRule],
        url: String,
        headers: HashMap<String, String>,
    ) -> Self {
        let gate = gate(plugin, rules, &host_of(&url));
        Self {
            url: Mutex::new(url),
            headers,
            gate,
        }
    }

    async fn get(&self, range: String) -> Result<reqwest::Response, FetchError> {
        let _permit = self
            .gate
            .acquire()
            .await
            .map_err(|e| FetchError::Other(e.to_string()))?;
        let client = crate::download_manager::outbound::outbound_client()
            .map_err(|e| FetchError::Other(e.to_string()))?;
        let url = self.url.lock().expect("range url").clone();
        let response = send_patiently(|| {
            request(&client, &url, &self.headers).header(reqwest::header::RANGE, range.clone())
        })
        .await
        .map_err(FetchError::Other)?;
        if response.status() == reqwest::StatusCode::OK {
            return Err(FetchError::NoRange);
        }
        let response = response
            .error_for_status()
            .map_err(|e| FetchError::Other(e.to_string()))?;
        *self.url.lock().expect("range url") = response.url().to_string();
        Ok(response)
    }
}

impl RangeSource for HttpRanges {
    fn tail(&self, len: u64) -> BoxFuture<'_, Result<(u64, Bytes), FetchError>> {
        Box::pin(async move {
            let response = self.get(format!("bytes=-{len}")).await?;
            let total = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit('/').next())
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or(FetchError::NoRange)?;
            let bytes = response
                .bytes()
                .await
                .map_err(|e| FetchError::Other(e.to_string()))?;
            Ok((total, bytes))
        })
    }

    fn range(&self, offset: u64, len: u64) -> BoxFuture<'_, Result<Bytes, FetchError>> {
        Box::pin(async move {
            let end = offset + len.max(1) - 1;
            let response = self.get(format!("bytes={offset}-{end}")).await?;
            response
                .bytes()
                .await
                .map_err(|e| FetchError::Other(e.to_string()))
        })
    }
}

/// Builds a session's page source from the plugin's answer.
pub(crate) async fn open(
    plugin: &str,
    rules: &[DomainRule],
    pages: PagesSpec,
) -> Result<PageSource, OpenError> {
    Ok(match pages {
        PagesSpec::List { pages } => PageSource::List(pages),
        PagesSpec::Lazy { count, state } => PageSource::Lazy { count, state },
        PagesSpec::Archive { url, headers } => PageSource::Archive(
            RemoteZip::open(Box::new(HttpRanges::new(plugin, rules, url, headers))).await?,
        ),
    })
}

/// The `PageRef` for page `index` of a `lazy` gallery, from the plugin.
pub(crate) async fn resolve_lazy(
    state: &AppState,
    plugin: &str,
    info: &lanrurugi_plugin::protocol::PluginInfo,
    url: &str,
    index: usize,
    count: usize,
    page_state: Option<&Value>,
) -> Result<PageRef, String> {
    let value =
        crate::plugins::quick_view_resolve(state, plugin, info, url, index, count, page_state)
            .await?
            .ok_or_else(|| "the plugin does not resolve pages".to_string())?;
    serde_json::from_value(value).map_err(|e| format!("the plugin's page answer is malformed: {e}"))
}
