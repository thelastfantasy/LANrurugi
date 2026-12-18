//! Settings-page tag tool: look up existing tags in a namespace and, when nothing fits
//! confidently, let the model propose a canonical tag value that is registered as a permanent
//! (archive-free) tag. Registered tags live in the storage tag registry and stay in autocomplete
//! even after every archive that carried them is deleted.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use lanrurugi_llm::{CallSpec, FeatureId, LlmClient};
use lanrurugi_storage::tag_registry::TagRegistryRepository;
use serde::{Deserialize, Serialize};

use crate::common;
use crate::llm_prompts;
use crate::repair;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/tags/tool/search", get(search))
        .route("/tags/tool/generate", post(generate))
        .route("/tags/tool/register", post(register).delete(unregister))
        .route("/tags/tool/permanent", get(list_permanent))
}

fn namespace_alias(namespace: &str) -> &str {
    match namespace {
        "f" => "female",
        "m" => "male",
        "x" => "mixed",
        "o" => "other",
        "a" => "artist",
        "g" => "group",
        "c" => "character",
        "p" => "parody",
        "l" => "language",
        "cos" => "cosplayer",
        "s" => "source",
        other => other,
    }
}

fn normalize_namespace(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches(':').to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 40 {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == ',')
    {
        return None;
    }
    Some(namespace_alias(&trimmed).to_string())
}

fn normalize_value(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || collapsed.len() > 200 {
        return None;
    }
    if collapsed.chars().any(|c| c.is_control() || c == ',') {
        return None;
    }
    Some(collapsed)
}

/// Normalizes a model-generated tag into the English, lowercase, space-separated naming style
/// common tag libraries use (E-Hentai/Danbooru-like). Non-ASCII values are rejected so a model
/// can never register a Chinese/Japanese-only tag here.
fn normalize_english_tag(raw: &str) -> Option<String> {
    let spaced = raw.replace('_', " ");
    let value = spaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if value.is_empty() || value.len() > 120 {
        return None;
    }
    if !value.is_ascii()
        || !value.chars().any(|c| c.is_ascii_alphabetic())
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '\''))
    {
        return None;
    }
    Some(value)
}

fn normalize_search_text(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || collapsed.len() > 300 {
        return None;
    }
    if collapsed.chars().any(char::is_control) {
        return None;
    }
    Some(collapsed)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn registry(state: &AppState) -> TagRegistryRepository {
    TagRegistryRepository::new(state.redis.config.clone())
}

fn registry_error(operation: &str, error: impl std::fmt::Display) -> Response {
    common::error(
        StatusCode::INTERNAL_SERVER_ERROR,
        operation,
        format!("tag registry error: {error}"),
    )
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    namespace: String,
    #[serde(default)]
    query: String,
}

#[derive(Debug, Clone, Serialize)]
struct TagMatch {
    tag: String,
    namespace: String,
    value: String,
    weight: i64,
    permanent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<u64>,
}

/// `0..=100`; higher means a better textual match. Exact (and space/case-normalized exact) is
/// highest, then prefix, then token/substring matches.
fn match_score(value: &str, query: &str) -> u8 {
    let v = value.trim().trim_matches('"').to_lowercase();
    let q = query.trim().trim_matches('"').to_lowercase();
    if q.is_empty() {
        return 1;
    }
    if v == q {
        return 100;
    }
    let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    if compact(&v) == compact(&q) {
        return 95;
    }
    if v.starts_with(&q) || compact(&v).starts_with(&compact(&q)) {
        return 80;
    }
    if q.split_whitespace().all(|token| v.contains(token)) {
        return 70;
    }
    if v.contains(&q) {
        return 60;
    }
    30
}

const HIGH_MATCH: u8 = 75;

#[derive(Debug, Serialize, Deserialize)]
struct TagSearchReply {
    #[serde(default)]
    queries: Vec<String>,
    #[serde(default)]
    existing_tags: Vec<String>,
    #[serde(default)]
    reason: String,
}

fn tag_value_of(tag: &str) -> String {
    tag.split_once(':')
        .map(|(_, value)| value.trim().trim_matches('"').to_string())
        .unwrap_or_else(|| tag.trim().trim_matches('"').to_string())
}

fn build_tag_matches(
    namespace: &str,
    counts: &HashMap<String, i64>,
    manual_by_tag: &HashMap<String, lanrurugi_storage::tag_registry::ManualTag>,
    terms: &[String],
) -> Vec<(u8, TagMatch)> {
    let prefix = format!("{namespace}:");
    let mut matches: Vec<(u8, TagMatch)> = Vec::new();
    for (tag, weight) in counts {
        let lower = tag.to_lowercase();
        if !lower.starts_with(&prefix) {
            continue;
        }
        let value = tag_value_of(tag);
        let score = terms
            .iter()
            .map(|term| match_score(&value, term))
            .max()
            .unwrap_or(1);
        if !terms.is_empty() && terms.iter().all(|t| !t.trim().is_empty()) && score < 40 {
            continue;
        }
        let registered = manual_by_tag.get(&lower);
        matches.push((
            score,
            TagMatch {
                tag: tag.clone(),
                namespace: namespace.to_string(),
                value,
                weight: *weight,
                permanent: registered.is_some(),
                source: registered.map(|m| m.source.clone()),
                created_at: registered.map(|m| m.created_at),
            },
        ));
    }
    for entry in manual_by_tag.values() {
        if !entry.tag.to_lowercase().starts_with(&prefix) || counts.contains_key(&entry.tag) {
            continue;
        }
        let score = terms
            .iter()
            .map(|term| match_score(&entry.value, term))
            .max()
            .unwrap_or(1);
        if !terms.is_empty() && terms.iter().all(|t| !t.trim().is_empty()) && score < 40 {
            continue;
        }
        matches.push((
            score,
            TagMatch {
                tag: entry.tag.clone(),
                namespace: namespace.to_string(),
                value: entry.value.trim().trim_matches('"').to_string(),
                weight: 0,
                permanent: true,
                source: Some(entry.source.clone()),
                created_at: Some(entry.created_at),
            },
        ));
    }
    matches
}

async fn search(State(state): State<AppState>, Query(params): Query<SearchQuery>) -> Response {
    let Some(namespace) = normalize_namespace(&params.namespace) else {
        return common::error(
            StatusCode::BAD_REQUEST,
            "tag-tool.search",
            "namespace is required (without spaces or commas)",
        );
    };
    let prefix = format!("{namespace}:");
    let raw_query = params.query.trim();
    let query = raw_query
        .strip_prefix(&prefix)
        .unwrap_or(raw_query)
        .trim()
        .trim_matches('"')
        .to_string();
    let counts = match crate::database::all_tag_counts(&state).await {
        Ok(counts) => counts,
        Err(error) => {
            return common::error(StatusCode::INTERNAL_SERVER_ERROR, "tag-tool.search", error);
        }
    };
    let manual = match registry(&state).list().await {
        Ok(tags) => tags,
        Err(error) => return registry_error("tag-tool.search", error),
    };
    let manual_by_tag: HashMap<String, lanrurugi_storage::tag_registry::ManualTag> = manual
        .into_iter()
        .map(|entry| (entry.tag.to_lowercase(), entry))
        .collect();

    let mut terms: Vec<String> = if query.is_empty() {
        vec![String::new()]
    } else {
        vec![query.clone()]
    };
    let mut matches = build_tag_matches(&namespace, &counts, &manual_by_tag, &terms);
    let best_local = matches.iter().map(|(score, _)| *score).max().unwrap_or(0);
    let mut ai_assisted = false;
    let mut ai_reason = String::new();

    if !query.is_empty() && best_local < HIGH_MATCH {
        // Let the model translate/synonymise the query and pick from frequent existing tags.
        // Availability failures fall back to the plain text search instead of failing lookup.
        if state.redis.config.ensure_available().await.is_ok() {
            let mut existing: Vec<(&String, &i64)> = counts
                .iter()
                .filter(|(tag, _)| tag.to_lowercase().starts_with(&prefix))
                .collect();
            existing.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            let candidate_lines = existing
                .iter()
                .take(250)
                .map(|(tag, weight)| format!("- {tag} ({weight})"))
                .collect::<Vec<_>>()
                .join("\n");
            let user = format!(
                "namespace: {namespace}\nquery: {query}\n\nExisting tags in this namespace (most used first):\n{}",
                if candidate_lines.is_empty() {
                    "(none)".to_string()
                } else {
                    candidate_lines
                }
            );
            let spec = CallSpec::new(FeatureId::TAG_GENERATION);
            if let Ok(reply) = repair::json_chat_checked::<TagSearchReply>(
                &state.redis.config,
                &spec,
                &llm_prompts::tag_search_system(),
                &user,
                0.1,
                500,
                |reply| {
                    if reply.queries.len() > 8 || reply.existing_tags.len() > 20 {
                        return Err("too many search terms or tags".to_string());
                    }
                    for item in reply.queries.iter().chain(reply.existing_tags.iter()) {
                        if item.trim().is_empty() || item.len() > 240 {
                            return Err(
                                "search term must be non-empty and under 240 bytes".to_string()
                            );
                        }
                    }
                    Ok(())
                },
            )
            .await
            {
                let reply = reply.value;
                for term in &reply.queries {
                    if let Some(value) = normalize_value(term)
                        && !terms.contains(&value)
                    {
                        terms.push(value);
                    }
                }
                let mut local = build_tag_matches(&namespace, &counts, &manual_by_tag, &terms);
                // Model picked existing tags: force them to the top even if their spelling
                // differs from local token matching.
                for picked in &reply.existing_tags {
                    let raw = picked.trim();
                    let with_ns = if raw.contains(':') {
                        raw.to_string()
                    } else {
                        format!("{namespace}:{raw}")
                    };
                    let lower = with_ns.to_lowercase();
                    if let Some((score, _)) = local
                        .iter_mut()
                        .find(|(_, m)| m.tag.to_lowercase() == lower)
                    {
                        if *score < 90 {
                            *score = 90;
                        }
                    } else if let Some(weight) = counts
                        .iter()
                        .find(|(tag, _)| tag.to_lowercase() == lower)
                        .map(|(_, weight)| *weight)
                    {
                        let tag = counts
                            .iter()
                            .find(|(tag, _)| tag.to_lowercase() == lower)
                            .map(|(tag, _)| tag.clone())
                            .unwrap_or_else(|| with_ns.clone());
                        let registered = manual_by_tag.get(&lower);
                        local.push((
                            90,
                            TagMatch {
                                tag: tag.clone(),
                                namespace: namespace.clone(),
                                value: tag_value_of(&tag),
                                weight,
                                permanent: registered.is_some(),
                                source: registered.map(|m| m.source.clone()),
                                created_at: registered.map(|m| m.created_at),
                            },
                        ));
                    }
                }
                ai_reason = reply.reason.trim().to_string();
                ai_assisted = !reply.queries.is_empty() || !reply.existing_tags.is_empty();
                matches = local;
            }
        }
    }

    matches.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa)
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| a.tag.cmp(&b.tag))
    });
    let high_match = (!terms.iter().all(|t| t.is_empty()) || ai_assisted)
        && matches
            .first()
            .is_some_and(|(score, _)| *score >= HIGH_MATCH);
    let tags: Vec<TagMatch> = matches.into_iter().take(50).map(|(_, m)| m).collect();
    Json(serde_json::json!({
        "namespace": namespace,
        "query": query,
        "matches": tags,
        "high_match": high_match,
        "generated": false,
        "ai_assisted": ai_assisted,
        "ai_reason": ai_reason,
    }))
    .into_response()
}

async fn list_permanent(State(state): State<AppState>) -> Response {
    match registry(&state).list().await {
        Ok(mut tags) => {
            tags.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| a.tag.cmp(&b.tag))
            });
            Json(tags).into_response()
        }
        Err(error) => registry_error("tag-tool.permanent", error),
    }
}

#[derive(Debug, Deserialize)]
struct TagRequest {
    namespace: String,
    query: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct GeneratedTag {
    value: String,
    reason: String,
}

fn validate_generated(entry: &GeneratedTag) -> Result<(), String> {
    normalize_english_tag(&entry.value)
        .map(|_| ())
        .ok_or_else(|| {
            "value must be an English (ASCII), lowercase tag value with words separated by spaces \
         (hyphen or apostrophe allowed), without a namespace prefix, commas or control characters"
                .to_string()
        })
}

async fn generate(State(state): State<AppState>, Json(body): Json<TagRequest>) -> Response {
    let Some(namespace) = normalize_namespace(&body.namespace) else {
        return common::error(
            StatusCode::BAD_REQUEST,
            "tag-tool.generate",
            "namespace is required (without spaces or commas)",
        );
    };
    let Some(query) = normalize_value(&body.query) else {
        return common::error(
            StatusCode::BAD_REQUEST,
            "tag-tool.generate",
            "query words are required",
        );
    };
    let counts = match crate::database::all_tag_counts(&state).await {
        Ok(counts) => counts,
        Err(error) => {
            return common::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "tag-tool.generate",
                error,
            );
        }
    };
    let prefix = format!("{namespace}:");
    let mut existing: Vec<(&String, &i64)> = counts
        .iter()
        .filter(|(tag, _)| tag.to_lowercase().starts_with(&prefix))
        .collect();
    existing.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let existing_lines = existing
        .iter()
        .take(80)
        .map(|(tag, weight)| format!("- {tag} ({weight})"))
        .collect::<Vec<_>>()
        .join("\n");
    let user = format!(
        "namespace: {namespace}\nquery: {query}\n\nExisting tags in this namespace:\n{}",
        if existing_lines.is_empty() {
            "(none)".to_string()
        } else {
            existing_lines
        }
    );

    if let Err(error) = state.redis.config.ensure_available().await {
        return common::llm_error("tag-tool.generate", &error);
    }
    let spec = CallSpec::new(FeatureId::TAG_GENERATION);
    let checked = match repair::json_chat_checked::<GeneratedTag>(
        &state.redis.config,
        &spec,
        &llm_prompts::tag_generation_system(),
        &user,
        0.2,
        300,
        validate_generated,
    )
    .await
    {
        Ok(checked) => checked,
        Err(error) => return common::llm_error("tag-tool.generate", &error),
    };
    let mut value = checked.value.value.trim().to_string();
    if let Some(rest) = value.strip_prefix(&format!("{namespace}:")) {
        value = rest.to_string();
    }
    let value = match normalize_english_tag(&value) {
        Some(value) => value,
        None => {
            return common::error(
                StatusCode::BAD_GATEWAY,
                "tag-tool.generate",
                "the model returned an unusable tag value",
            );
        }
    };
    let tag = format!("{namespace}:{value}");
    let entry = match registry(&state)
        .add(
            &tag,
            &namespace,
            &value,
            "llm",
            Some(query.as_str()),
            now_secs(),
        )
        .await
    {
        Ok(entry) => entry,
        Err(error) => return registry_error("tag-tool.generate", error),
    };
    Json(serde_json::json!({
        "namespace": namespace,
        "query": query,
        "generated": true,
        "tag": entry.tag,
        "value": entry.value,
        "reason": checked.value.reason.trim(),
        "source": entry.source,
        "permanent": true,
        "created_at": entry.created_at,
        "search_text": entry.search_text,
        "repaired": checked.repaired,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct RegisterRequest {
    namespace: String,
    value: String,
    #[serde(default)]
    query: String,
}

async fn register(State(state): State<AppState>, Json(body): Json<RegisterRequest>) -> Response {
    let Some(namespace) = normalize_namespace(&body.namespace) else {
        return common::error(
            StatusCode::BAD_REQUEST,
            "tag-tool.register",
            "namespace is required (without spaces or commas)",
        );
    };
    let Some(value) = normalize_value(&body.value) else {
        return common::error(
            StatusCode::BAD_REQUEST,
            "tag-tool.register",
            "a tag value is required",
        );
    };
    let tag = format!("{namespace}:{value}");
    let search_text = normalize_search_text(&body.query);
    match registry(&state)
        .add(
            &tag,
            &namespace,
            &value,
            "manual",
            search_text.as_deref(),
            now_secs(),
        )
        .await
    {
        Ok(entry) => Json(serde_json::json!({
            "tag": entry.tag,
            "namespace": entry.namespace,
            "value": entry.value,
            "source": entry.source,
            "created_at": entry.created_at,
            "search_text": entry.search_text,
            "permanent": true,
        }))
        .into_response(),
        Err(error) => registry_error("tag-tool.register", error),
    }
}

#[derive(Debug, Deserialize)]
struct UnregisterQuery {
    tag: String,
}

async fn unregister(
    State(state): State<AppState>,
    Query(params): Query<UnregisterQuery>,
) -> Response {
    let tag = params.tag.trim();
    if tag.is_empty() || tag.len() > 240 {
        return common::error(
            StatusCode::BAD_REQUEST,
            "tag-tool.unregister",
            "tag is required",
        );
    }
    match registry(&state).remove(tag).await {
        Ok(removed) => Json(serde_json::json!({ "tag": tag, "removed": removed })).into_response(),
        Err(error) => registry_error("tag-tool.unregister", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_expand_aliases_and_reject_garbage() {
        assert_eq!(normalize_namespace(" a ").as_deref(), Some("artist"));
        assert_eq!(normalize_namespace("Group").as_deref(), Some("group"));
        assert_eq!(normalize_namespace("artist:").as_deref(), Some("artist"));
        assert!(normalize_namespace("").is_none());
        assert!(normalize_namespace("a b").is_none());
        assert!(normalize_namespace("a,b").is_none());
    }

    #[test]
    fn values_collapse_whitespace_and_reject_empty_or_commas() {
        assert_eq!(
            normalize_value("  yagami   hiroki ").as_deref(),
            Some("yagami hiroki")
        );
        assert_eq!(normalize_value("八神ひろき").as_deref(), Some("八神ひろき"));
        assert!(normalize_value("   ").is_none());
        assert!(normalize_value("a,b").is_none());
        assert!(normalize_value(&"x".repeat(201)).is_none());
    }

    #[test]
    fn generated_tags_are_english_lowercase_and_conventionally_spaced() {
        assert_eq!(
            normalize_english_tag(" Long_Nipples ").as_deref(),
            Some("long nipples")
        );
        assert_eq!(
            normalize_english_tag("Yagami Hiroki").as_deref(),
            Some("yagami hiroki")
        );
        assert_eq!(normalize_english_tag("sci-fi"), Some("sci-fi".into()));
        assert!(normalize_english_tag("长乳首").is_none());
        assert!(normalize_english_tag("八神ひろき").is_none());
        assert!(normalize_english_tag("a:b").is_none());
        assert!(normalize_english_tag("a, b").is_none());
        assert!(normalize_english_tag("123").is_none());
        assert!(validate_generated(&GeneratedTag {
            value: "长乳首".into(),
            reason: "x".into()
        })
        .is_err());
        assert!(validate_generated(&GeneratedTag {
            value: "Long Nipples".into(),
            reason: "x".into()
        })
        .is_ok());
    }

    #[test]
    fn match_score_ranks_exact_and_prefix_above_substring() {
        assert_eq!(match_score("yagami hiroki", "yagami hiroki"), 100);
        assert_eq!(match_score("yagami hiroki", "YagamiHiroki"), 95);
        assert_eq!(match_score("yagami hiroki", "yagami"), 80);
        assert_eq!(match_score("yagami hiroki", "hiroki"), 70);
        assert_eq!(match_score("abcdef", "cde"), 70);
        assert!(match_score("some long tag", "other") < 40);
        assert!(match_score("yagami hiroki", "yagami") >= HIGH_MATCH);
        assert!(match_score("yagami hiroki", "hiroki") < HIGH_MATCH);
    }
}
