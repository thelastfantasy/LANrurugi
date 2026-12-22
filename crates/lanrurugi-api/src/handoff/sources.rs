//! 039: whether each download source of an `options` answer can be used — read by the host, not
//! claimed by the plugin.

use std::collections::HashMap;

use lanrurugi_plugin::protocol::HandoffSource;
use serde::Serialize;

use crate::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceStatus {
    /// A plugin handles it, and its account (if it needs one) is filled in.
    Ready,
    /// A plugin handles it, but its login plugin's required settings are empty.
    NeedsAccount,
    /// No installed download plugin handles its links.
    NoPlugin,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SourceState {
    pub id: String,
    pub name: String,
    pub status: SourceStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_plugin: Option<String>,
}

/// Every source's state, by source id.
pub(crate) async fn statuses(
    state: &AppState,
    sources: &[HandoffSource],
) -> HashMap<String, SourceState> {
    let mut out = HashMap::new();
    for source in sources {
        let (status, plugin, login_plugin) = status_of(state, &source.sample_url).await;
        out.insert(
            source.id.clone(),
            SourceState {
                id: source.id.clone(),
                name: source.name.clone(),
                status,
                plugin,
                login_plugin,
            },
        );
    }
    out
}

async fn status_of(state: &AppState, url: &str) -> (SourceStatus, Option<String>, Option<String>) {
    let Some((namespace, info)) = crate::plugins::resolve_download_plugin_for_url(state, url).await
    else {
        return (SourceStatus::NoPlugin, None, None);
    };
    let Some(login_from) = &info.login_from else {
        return (SourceStatus::Ready, Some(namespace), None);
    };
    let Some((login_ns, login_info)) =
        crate::plugins::resolve_declared_namespace(state, login_from).await
    else {
        return (SourceStatus::NeedsAccount, Some(namespace), None);
    };
    let values =
        crate::plugins::get_plugin_customargs(state, &login_ns, &login_info.parameters).await;
    let filled = login_info
        .parameters
        .iter()
        .zip(&values)
        .filter(|(p, _)| p.required)
        .all(|(_, v)| v.as_str().map_or(!v.is_null(), |s| !s.trim().is_empty()));
    let status = if filled {
        SourceStatus::Ready
    } else {
        SourceStatus::NeedsAccount
    };
    (status, Some(namespace), Some(login_ns))
}
