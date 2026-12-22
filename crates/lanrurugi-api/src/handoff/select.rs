//! 039: choosing items and sources from an `options` answer — the defaults the selection dialog
//! starts from, and the automatic choice a subscription (or the plugin's setting) makes.

use std::collections::{HashMap, HashSet};

use lanrurugi_plugin::protocol::HandoffOptions;
use lanrurugi_storage::plugin_options::HandoffVolumePolicy;

use super::sources::{SourceState, SourceStatus};
use crate::AppState;

/// A hand-off plugin's settings: the plugin's declared source order with the user's override.
pub(crate) struct Settings {
    pub declared_order: Vec<String>,
    pub user_order: Option<Vec<String>>,
    pub auto_select: bool,
    pub volume_policy: HandoffVolumePolicy,
}

impl Settings {
    pub(crate) async fn load(state: &AppState, namespace: &str) -> Self {
        let declared = crate::plugins::declared_options_of(state, namespace)
            .await
            .and_then(|o| o.handoff)
            .map(|h| h.sources.into_iter().map(|s| s.id).collect())
            .unwrap_or_default();
        let user = state.plugin_options.get(namespace).await.ok().flatten();
        Self {
            declared_order: declared,
            user_order: user.as_ref().and_then(|u| u.handoff_source_order.clone()),
            auto_select: user
                .as_ref()
                .and_then(|u| u.handoff_auto_select)
                .unwrap_or(false),
            volume_policy: user
                .and_then(|u| u.handoff_volume_policy)
                .unwrap_or_default(),
        }
    }

    /// Every source of `options`, best first: the user's order, then the plugin's, then the order
    /// the answer listed them in.
    pub(crate) fn order(&self, options: &HandoffOptions) -> Vec<String> {
        order_sources(
            self.user_order.as_deref().unwrap_or(&[]),
            &self.declared_order,
            options.sources.iter().map(|s| s.id.as_str()),
        )
    }
}

pub(crate) fn order_sources<'a>(
    user: &[String],
    declared: &[String],
    listed: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let listed: Vec<&str> = listed.collect();
    let mut out: Vec<String> = Vec::new();
    for id in user
        .iter()
        .chain(declared)
        .map(String::as_str)
        .chain(listed.iter().copied())
    {
        if listed.contains(&id) && !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    }
    out
}

/// 039: what the plugin settings page shows for a plugin that declares `handoff` — its sources in
/// the effective order with each one's state, and the two choices.
pub(crate) async fn settings_view(state: &AppState, namespace: &str) -> Option<serde_json::Value> {
    let declared = crate::plugins::declared_options_of(state, namespace)
        .await?
        .handoff?;
    let settings = Settings::load(state, namespace).await;
    let order = order_sources(
        settings.user_order.as_deref().unwrap_or(&[]),
        &settings.declared_order,
        declared.sources.iter().map(|s| s.id.as_str()),
    );
    let statuses = super::sources::statuses(state, &declared.sources).await;
    let sources: Vec<_> = order.iter().filter_map(|id| statuses.get(id)).collect();
    Some(serde_json::json!({
        "sources": sources,
        "default_order": settings.declared_order,
        "auto_select": settings.auto_select,
        "volume_policy": settings.volume_policy,
    }))
}

/// Usable sources for one item, best first.
fn usable_for<'a>(
    options: &'a HandoffOptions,
    key: &str,
    order: &'a [String],
    statuses: &HashMap<String, SourceState>,
) -> Vec<String> {
    let Some(item) = options.items.iter().find(|i| i.key == key) else {
        return Vec::new();
    };
    order
        .iter()
        .filter(|id| item.sources.contains_key(*id))
        .filter(|id| {
            statuses
                .get(*id)
                .is_some_and(|s| s.status == SourceStatus::Ready)
        })
        .cloned()
        .collect()
}

/// The source each item starts with in the dialog: the best usable one, or none for an item the
/// library already holds or that is another release of listed volumes.
pub(crate) fn suggest(
    options: &HandoffOptions,
    order: &[String],
    statuses: &HashMap<String, SourceState>,
    owned: &HashSet<String>,
) -> HashMap<String, Option<String>> {
    options
        .items
        .iter()
        .map(|item| {
            let pick = if owned.contains(&item.key) || item.variant {
                None
            } else {
                usable_for(options, &item.key, order, statuses)
                    .into_iter()
                    .next()
            };
            (item.key.clone(), pick)
        })
        .collect()
}

/// One item the automatic choice took: its source (`None` when no source is usable) and the
/// sources to fall back to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pick {
    pub key: String,
    pub source: Option<String>,
    pub fallbacks: Vec<String>,
}

pub(crate) fn auto_select(
    options: &HandoffOptions,
    order: &[String],
    statuses: &HashMap<String, SourceState>,
    owned: &HashSet<String>,
    policy: HandoffVolumePolicy,
) -> Vec<Pick> {
    let primary: Vec<_> = options.items.iter().filter(|i| !i.variant).collect();
    let pool = if primary.is_empty() {
        options.items.iter().collect()
    } else {
        primary
    };
    let chosen: Vec<&str> = match policy {
        HandoffVolumePolicy::All => pool.iter().map(|i| i.key.as_str()).collect(),
        HandoffVolumePolicy::Missing => pool
            .iter()
            .filter(|i| !owned.contains(&i.key))
            .map(|i| i.key.as_str())
            .collect(),
        HandoffVolumePolicy::Latest => pool
            .iter()
            .filter(|i| i.volumes.is_some())
            .max_by_key(|i| i.volumes.map(|v| v.to))
            .filter(|i| !owned.contains(&i.key))
            .map(|i| vec![i.key.as_str()])
            .unwrap_or_default(),
    };
    chosen
        .into_iter()
        .map(|key| {
            let mut usable = usable_for(options, key, order, statuses).into_iter();
            Pick {
                key: key.to_string(),
                source: usable.next(),
                fallbacks: usable.collect(),
            }
        })
        .collect()
}

/// Checks a submitted choice against the options it answers.
pub(crate) fn validate(
    options: &HandoffOptions,
    choices: &[(String, String)],
) -> Result<(), String> {
    if choices.is_empty() {
        return Err("nothing chosen".into());
    }
    let mut seen = HashSet::new();
    for (key, source) in choices {
        if !seen.insert(key) {
            return Err(format!("item {key:?} chosen twice"));
        }
        let Some(item) = options.items.iter().find(|i| &i.key == key) else {
            return Err(format!("no item {key:?}"));
        };
        if !item.sources.contains_key(source) {
            return Err(format!("item {key:?} is not on source {source:?}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_plugin::protocol::{
        HandoffOptionCell, HandoffOptionItem, HandoffSource, VolumeRange,
    };

    fn options() -> HandoffOptions {
        let cell = || HandoffOptionCell {
            parts: 1,
            size: None,
        };
        let item = |key: &str, from, to, variant, sources: &[&str]| HandoffOptionItem {
            key: key.into(),
            label: key.into(),
            volumes: Some(VolumeRange { from, to }),
            variant,
            sources: sources.iter().map(|s| (s.to_string(), cell())).collect(),
        };
        HandoffOptions {
            title: "t".into(),
            sources: ["kf", "rg", "tb"]
                .iter()
                .map(|id| HandoffSource {
                    id: id.to_string(),
                    name: id.to_string(),
                    sample_url: String::new(),
                })
                .collect(),
            items: vec![
                item("v01", 1, 1, false, &["kf", "rg", "tb"]),
                item("v01b", 1, 1, true, &["rg"]),
                item("v02", 2, 2, false, &["kf", "tb"]),
                item("v03", 3, 3, false, &["kf"]),
            ],
        }
    }

    fn statuses(ready: &[&str]) -> HashMap<String, SourceState> {
        ["kf", "rg", "tb"]
            .iter()
            .map(|id| {
                let status = if ready.contains(id) {
                    SourceStatus::Ready
                } else {
                    SourceStatus::NoPlugin
                };
                (
                    id.to_string(),
                    SourceState {
                        id: id.to_string(),
                        name: id.to_string(),
                        status,
                        plugin: None,
                        login_plugin: None,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn the_users_order_comes_first_then_the_plugins() {
        let order = order_sources(
            &["tb".into()],
            &["rg".into(), "zz".into()],
            ["kf", "rg", "tb"].into_iter(),
        );
        assert_eq!(order, vec!["tb", "rg", "kf"]);
    }

    #[test]
    fn suggestions_skip_owned_items_and_variants() {
        let o = options();
        let order = vec!["rg".to_string(), "tb".to_string(), "kf".to_string()];
        let s = suggest(
            &o,
            &order,
            &statuses(&["rg", "tb"]),
            &["v03".to_string()].into(),
        );
        assert_eq!(s["v01"], Some("rg".into()));
        assert_eq!(s["v01b"], None);
        assert_eq!(s["v02"], Some("tb".into()));
        assert_eq!(s["v03"], None);
    }

    #[test]
    fn the_automatic_choice_follows_the_policy_and_falls_back() {
        let o = options();
        let order = vec!["rg".to_string(), "tb".to_string(), "kf".to_string()];
        let ready = statuses(&["rg", "tb"]);
        let missing = auto_select(
            &o,
            &order,
            &ready,
            &["v01".to_string()].into(),
            HandoffVolumePolicy::Missing,
        );
        assert_eq!(
            missing,
            vec![
                Pick {
                    key: "v02".into(),
                    source: Some("tb".into()),
                    fallbacks: vec![]
                },
                Pick {
                    key: "v03".into(),
                    source: None,
                    fallbacks: vec![]
                },
            ]
        );
        let all = auto_select(
            &o,
            &order,
            &ready,
            &HashSet::new(),
            HandoffVolumePolicy::All,
        );
        assert_eq!(
            all[0],
            Pick {
                key: "v01".into(),
                source: Some("rg".into()),
                fallbacks: vec!["tb".into()]
            }
        );
        assert_eq!(all.len(), 3);
        let latest = auto_select(
            &o,
            &order,
            &ready,
            &HashSet::new(),
            HandoffVolumePolicy::Latest,
        );
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].key, "v03");
        let latest_owned = auto_select(
            &o,
            &order,
            &ready,
            &["v03".to_string()].into(),
            HandoffVolumePolicy::Latest,
        );
        assert!(latest_owned.is_empty());
    }

    #[test]
    fn a_choice_must_name_offered_items_and_sources() {
        let o = options();
        assert!(validate(&o, &[("v01".into(), "rg".into())]).is_ok());
        assert!(validate(&o, &[]).is_err());
        assert!(validate(&o, &[("v09".into(), "rg".into())]).is_err());
        assert!(validate(&o, &[("v03".into(), "rg".into())]).is_err());
        assert!(validate(
            &o,
            &[("v01".into(), "rg".into()), ("v01".into(), "kf".into())]
        )
        .is_err());
    }
}
