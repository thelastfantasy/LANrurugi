//! DeepSeek's Search and Fetch APIs (`/v1/tools/search`, `/v1/tools/fetch`): the same account and
//! key as the chat calls, run on DeepSeek's side. Callers expose them to a model as their own
//! function tools; a model never reaches them directly.

use std::time::Duration;

use deadpool_redis::Pool;
use serde::Deserialize;
use serde_json::json;
use tracing::warn;

use crate::error::LlmError;

/// Per request; Fetch reads a whole page server-side.
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Deserialize)]
pub struct SearchResult {
    #[serde(default)]
    pub title: String,
    pub url: String,
    /// ~600–800 characters meant for a model to read.
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub date: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FetchedPage {
    #[serde(default)]
    pub title: String,
    /// The page as Markdown.
    #[serde(default)]
    pub content: String,
}

/// One web search; `count` results at most (1–50). An empty list means nothing matched.
pub async fn search(
    redis_config: &Pool,
    query: &str,
    count: u8,
) -> Result<Vec<SearchResult>, LlmError> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        results: Vec<SearchResult>,
    }
    let query: String = query.chars().take(128).collect();
    let body = json!({ "query": query, "count": count.clamp(1, 50) });
    let answer: Answer = post(redis_config, "/v1/tools/search", &body).await?;
    Ok(answer.results)
}

/// One page, read by DeepSeek and returned as Markdown.
pub async fn fetch(redis_config: &Pool, url: &str) -> Result<FetchedPage, LlmError> {
    post(redis_config, "/v1/tools/fetch", &json!({ "url": url })).await
}

async fn post<T: serde::de::DeserializeOwned>(
    redis_config: &Pool,
    path: &str,
    body: &serde_json::Value,
) -> Result<T, LlmError> {
    let key = crate::resolve_api_key(redis_config)
        .await
        .ok_or_else(LlmError::not_configured)?;
    let resp = lanrurugi_core::http_client::default_client()
        .post(format!("{}{path}", crate::deepseek_base_url()))
        .header("Authorization", format!("Bearer {key}"))
        .timeout(TIMEOUT)
        .json(body)
        .send()
        .await
        .map_err(|e| {
            warn!(error = %e, path, "DeepSeek tool request failed");
            LlmError::request_failed(e)
        })?;
    let status = resp.status();
    let text = resp.text().await.map_err(LlmError::body_read_failed)?;
    if !status.is_success() {
        warn!(%status, path, body = %text, "DeepSeek tool request refused");
        return Err(LlmError::from_status(
            status.as_u16(),
            &crate::provider_message(&text),
            None,
        ));
    }
    serde_json::from_str(&text).map_err(LlmError::not_json)
}
