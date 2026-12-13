//! Account-scoped display preferences.
//!
//! The Library homepage's sort field/direction used to live only in `localStorage`, so every
//! browser/device had its own answer even for the same account. These routes persist the few
//! display preferences that should follow the logged-in account instead, under a small Redis hash
//! in the config logical DB.
//!
//! The deployment currently has one real account (the admin session, or an Admin-role API token),
//! so every authenticated principal maps to the same `"admin"` owner. Keeping the owner resolver
//! separate means a future multi-user auth model can key by a real user id without moving the
//! storage shape again.

use std::collections::HashMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use lanrurugi_storage::api_tokens::TokenRole;
use lanrurugi_storage::user_preferences::UserPreferencesRepository;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::auth_context::{AuthContext, AuthMethod};
use crate::common::{error, ok};
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/preferences", get(get_preferences).put(put_preferences))
        .route(
            "/preferences/saved-searches/{id}/use",
            axum::routing::post(use_saved_search),
        )
}

/// Newest first. Legacy defaulted to title order; a fresh library is easier to use this way.
const DEFAULT_SORTBY: &str = "date_added";
const DEFAULT_SORTDIR: &str = "desc";

/// The only authenticated principals this app currently has share the single admin account.
/// Shared with `search_history`, which scopes its list the same way.
pub(crate) fn account_owner(auth: Option<&AuthContext>) -> Option<&'static str> {
    match auth.map(|context| &context.method) {
        Some(AuthMethod::Session)
        | Some(AuthMethod::Token {
            role: TokenRole::Admin,
            ..
        }) => Some("admin"),
        _ => None,
    }
}

/// Search sites offered next to each missing volume (`specs/037-missing-volumes`).
const SEARCH_SITES_FIELD: &str = "missing_volume_search_sites";
const MAX_SEARCH_SITES: usize = 20;

/// Searches kept as badges under the library's search bar (#475).
const SAVED_SEARCHES_FIELD: &str = "saved_searches";
const MAX_SAVED_SEARCHES: usize = 50;
/// The preset badge colours: each is a class with a value per theme (`saved-search-c-<colour>` in
/// every theme file), so a badge stays readable whichever theme is on. Empty is the theme's own
/// button. `my:<id>` names one of the user's kept styles ([`NamedBadgeStyle`]), followed wherever
/// it is used; a `#rrggbb` the user picked is an older form still read.
const SAVED_SEARCH_COLOURS: &[&str] = &[
    "", "red", "orange", "yellow", "green", "teal", "blue", "purple", "gray",
];
/// How the badges are ordered after the pinned ones: as arranged, or by how often each is used.
const SAVED_SEARCH_ORDER_FIELD: &str = "saved_search_order";
const SAVED_SEARCH_ORDERS: &[&str] = &["manual", "frequency"];
/// One counter field per saved search: how many times its badge was clicked.
const SAVED_SEARCH_USE_PREFIX: &str = "saved_search_use:";

/// `my:<id>`: a badge drawn with one of the kept styles, by reference (a missing one falls back to
/// the theme's own look).
fn is_kept_style_ref(colour: &str) -> bool {
    colour
        .strip_prefix("my:")
        .is_some_and(|id| !id.is_empty() && id.len() <= 64)
}

fn is_picked_colour(colour: &str) -> bool {
    colour.len() == 7
        && colour.starts_with('#')
        && colour[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// One saved search: `search` is the filter it applies, `name` what its badge reads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct SavedSearch {
    id: String,
    name: String,
    search: String,
    #[serde(default)]
    colour: String,
    /// Shown before the others, whatever the order.
    #[serde(default)]
    pinned: bool,
    /// The user's own colours over the preset, unset parts falling back to it.
    #[serde(default, skip_serializing_if = "BadgeStyle::is_empty")]
    style: BadgeStyle,
}

/// A saved-search badge's own look: colours as `#rrggbb` for when it is off and when it is the
/// search on, and a corner radius in pixels. Anything unset comes from the preset colour.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct BadgeStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    radius: Option<u8>,
}

impl BadgeStyle {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn colours(&self) -> [&Option<String>; 6] {
        [
            &self.background,
            &self.text,
            &self.border,
            &self.active_background,
            &self.active_text,
            &self.active_border,
        ]
    }
}

/// Badge looks the user kept, to copy onto any saved search.
const BADGE_STYLES_FIELD: &str = "badge_styles";
const MAX_BADGE_STYLES: usize = 30;

/// A named [`BadgeStyle`] the user kept.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct NamedBadgeStyle {
    id: String,
    name: String,
    style: BadgeStyle,
}

/// Why a badge style is refused, or `None` when it is usable.
fn badge_style_problem(style: &BadgeStyle) -> Option<String> {
    if style
        .colours()
        .iter()
        .any(|c| c.as_deref().is_some_and(|c| !is_picked_colour(c)))
    {
        return Some("a badge style's colours must be #rrggbb".to_string());
    }
    if style.radius.is_some_and(|r| r > MAX_BADGE_RADIUS) {
        return Some(format!("a badge's radius is at most {MAX_BADGE_RADIUS}px"));
    }
    None
}

/// Why a submitted list of kept badge styles is refused, or `None` when every entry is usable.
fn badge_styles_problem(styles: &[NamedBadgeStyle]) -> Option<String> {
    if styles.len() > MAX_BADGE_STYLES {
        return Some(format!("at most {MAX_BADGE_STYLES} badge styles"));
    }
    let mut ids = std::collections::HashSet::new();
    for s in styles {
        if s.id.is_empty() || s.id.len() > 64 || !ids.insert(s.id.as_str()) {
            return Some("each badge style needs its own id".to_string());
        }
        if s.name.trim().is_empty() || s.name.chars().count() > 30 {
            return Some("a badge style's name must be 1..30 characters".to_string());
        }
        if let Some(problem) = badge_style_problem(&s.style) {
            return Some(problem);
        }
    }
    None
}

/// Largest corner radius a badge may ask for; beyond it a short badge is already a pill.
const MAX_BADGE_RADIUS: u8 = 24;

/// Why a submitted saved-search list is refused, or `None` when every entry is usable.
fn saved_searches_problem(searches: &[SavedSearch]) -> Option<String> {
    if searches.len() > MAX_SAVED_SEARCHES {
        return Some(format!("at most {MAX_SAVED_SEARCHES} saved searches"));
    }
    let mut ids = std::collections::HashSet::new();
    for s in searches {
        if s.id.is_empty() || s.id.len() > 64 || !ids.insert(s.id.as_str()) {
            return Some("each saved search needs its own id".to_string());
        }
        if s.name.trim().is_empty() || s.name.chars().count() > 40 {
            return Some("a saved search's name must be 1..40 characters".to_string());
        }
        if s.search.trim().is_empty() || s.search.chars().count() > 1000 {
            return Some("a saved search's filter must be 1..1000 characters".to_string());
        }
        if !SAVED_SEARCH_COLOURS.contains(&s.colour.as_str())
            && !is_picked_colour(&s.colour)
            && !is_kept_style_ref(&s.colour)
        {
            return Some(format!("unknown colour {:?}", s.colour));
        }
        if let Some(problem) = badge_style_problem(&s.style) {
            return Some(problem);
        }
    }
    None
}

/// One external search page: `url` holds `{q}`, replaced by the search words.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct SearchSite {
    name: String,
    url: String,
}

/// The sites an account starts with, until it saves its own list (an empty one included).
fn default_search_sites() -> Vec<SearchSite> {
    vec![SearchSite {
        name: "Google".to_string(),
        url: "https://www.google.com/search?q={q}".to_string(),
    }]
}

fn preferences_from_fields(fields: &HashMap<String, String>) -> serde_json::Value {
    let search_sites: Vec<SearchSite> = match fields.get(SEARCH_SITES_FIELD) {
        Some(raw) => serde_json::from_str(raw).unwrap_or_default(),
        None => default_search_sites(),
    };
    let saved_searches: Vec<SavedSearch> = fields
        .get(SAVED_SEARCHES_FIELD)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    let uses: serde_json::Map<String, serde_json::Value> = fields
        .iter()
        .filter_map(|(field, count)| {
            let id = field.strip_prefix(SAVED_SEARCH_USE_PREFIX)?;
            Some((id.to_string(), json!(count.parse::<u64>().unwrap_or(0))))
        })
        .collect();
    let badge_styles: Vec<NamedBadgeStyle> = fields
        .get(BADGE_STYLES_FIELD)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    json!({
        SAVED_SEARCHES_FIELD: saved_searches,
        BADGE_STYLES_FIELD: badge_styles,
        SAVED_SEARCH_ORDER_FIELD: fields
            .get(SAVED_SEARCH_ORDER_FIELD)
            .map_or("manual", String::as_str),
        "saved_search_uses": uses,
        "library_sortby": fields
            .get("library_sortby")
            .cloned()
            .unwrap_or_else(|| DEFAULT_SORTBY.to_string()),
        "library_sortdir": fields
            .get("library_sortdir")
            .cloned()
            .unwrap_or_else(|| DEFAULT_SORTDIR.to_string()),
        SEARCH_SITES_FIELD: search_sites,
    })
}

/// Why a submitted site list is refused, or `None` when every entry is usable.
fn search_sites_problem(sites: &[SearchSite]) -> Option<String> {
    if sites.len() > MAX_SEARCH_SITES {
        return Some(format!("at most {MAX_SEARCH_SITES} search sites"));
    }
    for site in sites {
        let name = site.name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Some("a search site's name must be 1..40 characters".to_string());
        }
        let url = site.url.trim();
        if url.len() > 500 || !url.contains("{q}") {
            return Some(
                "a search site's address must contain {q} and stay under 500 characters"
                    .to_string(),
            );
        }
        let scheme_ok = url::Url::parse(&url.replace("{q}", "q"))
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
        if !scheme_ok {
            return Some("a search site's address must be an http(s) URL".to_string());
        }
    }
    None
}

fn repository(state: &AppState) -> UserPreferencesRepository {
    UserPreferencesRepository::new(state.redis.config.clone())
}

async fn get_preferences(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
) -> Response {
    let Some(owner) = account_owner(auth.as_deref()) else {
        return axum::Json(preferences_from_fields(&HashMap::new())).into_response();
    };
    match repository(&state).all(owner).await {
        Ok(fields) => axum::Json(preferences_from_fields(&fields)).into_response(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_preferences",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct UpdatePreferencesBody {
    library_sortby: Option<String>,
    library_sortdir: Option<String>,
    missing_volume_search_sites: Option<Vec<SearchSite>>,
    saved_searches: Option<Vec<SavedSearch>>,
    saved_search_order: Option<String>,
    badge_styles: Option<Vec<NamedBadgeStyle>>,
}

async fn put_preferences(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    axum::Json(body): axum::Json<UpdatePreferencesBody>,
) -> Response {
    let Some(owner) = account_owner(auth.as_deref()) else {
        return error(
            StatusCode::FORBIDDEN,
            "put_preferences",
            "display preferences require an authenticated account".to_string(),
        );
    };

    let sortby = body.library_sortby.map(|value| value.trim().to_string());
    if let Some(sortby) = &sortby
        && (sortby.is_empty() || sortby.len() > 64 || sortby.contains(['\r', '\n']))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "put_preferences",
            "library_sortby must be 1..64 characters without newlines".to_string(),
        );
    }
    if let Some(sortdir) = &body.library_sortdir
        && sortdir != "asc"
        && sortdir != "desc"
    {
        return error(
            StatusCode::BAD_REQUEST,
            "put_preferences",
            "library_sortdir must be \"asc\" or \"desc\"".to_string(),
        );
    }
    let sites = body.missing_volume_search_sites.map(|sites| {
        sites
            .into_iter()
            .map(|s| SearchSite {
                name: s.name.trim().to_string(),
                url: s.url.trim().to_string(),
            })
            .collect::<Vec<_>>()
    });
    if let Some(problem) = sites.as_deref().and_then(search_sites_problem) {
        return error(StatusCode::BAD_REQUEST, "put_preferences", problem);
    }
    let saved = body.saved_searches.map(|searches| {
        searches
            .into_iter()
            .map(|s| SavedSearch {
                name: s.name.trim().to_string(),
                search: s.search.trim().to_string(),
                ..s
            })
            .collect::<Vec<_>>()
    });
    if let Some(problem) = saved.as_deref().and_then(saved_searches_problem) {
        return error(StatusCode::BAD_REQUEST, "put_preferences", problem);
    }
    let badge_styles = body.badge_styles.map(|styles| {
        styles
            .into_iter()
            .map(|s| NamedBadgeStyle {
                name: s.name.trim().to_string(),
                ..s
            })
            .collect::<Vec<_>>()
    });
    if let Some(problem) = badge_styles.as_deref().and_then(badge_styles_problem) {
        return error(StatusCode::BAD_REQUEST, "put_preferences", problem);
    }
    if let Some(order) = &body.saved_search_order
        && !SAVED_SEARCH_ORDERS.contains(&order.as_str())
    {
        return error(
            StatusCode::BAD_REQUEST,
            "put_preferences",
            "saved_search_order must be \"manual\" or \"frequency\"".to_string(),
        );
    }

    let mut fields: Vec<(&str, String)> = Vec::new();
    if let Some(sortby) = sortby {
        fields.push(("library_sortby", sortby));
    }
    if let Some(sortdir) = body.library_sortdir {
        fields.push(("library_sortdir", sortdir));
    }
    if let Some(sites) = &sites {
        fields.push((SEARCH_SITES_FIELD, json!(sites).to_string()));
    }
    if let Some(saved) = &saved {
        fields.push((SAVED_SEARCHES_FIELD, json!(saved).to_string()));
    }
    if let Some(order) = body.saved_search_order {
        fields.push((SAVED_SEARCH_ORDER_FIELD, order));
    }
    if let Some(styles) = &badge_styles {
        fields.push((BADGE_STYLES_FIELD, json!(styles).to_string()));
    }
    let repo = repository(&state);
    // A deleted saved search's use counter goes with it.
    if let Some(saved) = &saved
        && let Ok(existing) = repo.all(owner).await
    {
        let stale: Vec<String> = existing
            .keys()
            .filter(|field| {
                field
                    .strip_prefix(SAVED_SEARCH_USE_PREFIX)
                    .is_some_and(|id| !saved.iter().any(|s| s.id == id))
            })
            .cloned()
            .collect();
        if let Err(e) = repo.remove(owner, &stale).await {
            tracing::warn!(error = %e, "preferences: could not drop stale saved-search counters");
        }
    }
    match repo.set(owner, &fields).await {
        Ok(()) => ok("put_preferences", []).into_response(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "put_preferences",
            e.to_string(),
        ),
    }
}

/// `POST /preferences/saved-searches/{id}/use` — counts one click on a saved-search badge, for the
/// "by how often" order.
async fn use_saved_search(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    const OP: &str = "use_saved_search";
    let Some(owner) = account_owner(auth.as_deref()) else {
        return error(
            StatusCode::FORBIDDEN,
            OP,
            "saved searches belong to an authenticated account".to_string(),
        );
    };
    let repo = repository(&state);
    let known = repo
        .all(owner)
        .await
        .ok()
        .and_then(|fields| fields.get(SAVED_SEARCHES_FIELD).cloned())
        .and_then(|raw| serde_json::from_str::<Vec<SavedSearch>>(&raw).ok())
        .is_some_and(|saved| saved.iter().any(|s| s.id == id));
    if !known {
        return error(
            StatusCode::NOT_FOUND,
            OP,
            "no such saved search".to_string(),
        );
    }
    match repo
        .increment(owner, &format!("{SAVED_SEARCH_USE_PREFIX}{id}"))
        .await
    {
        Ok(uses) => ok(OP, [("uses", json!(uses))]).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, OP, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(method: AuthMethod) -> AuthContext {
        AuthContext {
            method,
            client_ip: None,
            user_agent: None,
            client_reported: None,
            session_family_id: None,
        }
    }

    fn site(name: &str, url: &str) -> SearchSite {
        SearchSite {
            name: name.to_string(),
            url: url.to_string(),
        }
    }

    #[test]
    fn search_sites_need_a_name_an_http_address_and_a_query_slot() {
        assert!(search_sites_problem(&[site("Web", "https://example.org/search?q={q}")]).is_none());
        assert!(search_sites_problem(&[site("", "https://example.org/?q={q}")]).is_some());
        assert!(search_sites_problem(&[site("x", "https://example.org/")]).is_some());
        assert!(search_sites_problem(&[site("x", "javascript:alert({q})")]).is_some());
        let many: Vec<_> = (0..21)
            .map(|i| site(&i.to_string(), "https://e.org/?q={q}"))
            .collect();
        assert!(search_sites_problem(&many).is_some());
    }

    #[test]
    fn stored_sites_are_read_back_and_bad_json_reads_as_none() {
        let mut fields = HashMap::new();
        fields.insert(
            SEARCH_SITES_FIELD.to_string(),
            r#"[{"name":"Web","url":"https://e.org/?q={q}"}]"#.to_string(),
        );
        assert_eq!(
            preferences_from_fields(&fields)[SEARCH_SITES_FIELD][0]["name"],
            "Web"
        );
        fields.insert(SEARCH_SITES_FIELD.to_string(), "not json".to_string());
        assert_eq!(
            preferences_from_fields(&fields)[SEARCH_SITES_FIELD],
            json!([])
        );
    }

    #[test]
    fn saved_searches_need_an_id_a_name_a_filter_and_a_known_colour() {
        let ok = |id: &str, colour: &str| SavedSearch {
            id: id.to_string(),
            name: "New".to_string(),
            search: "is:new".to_string(),
            colour: colour.to_string(),
            pinned: false,
            style: BadgeStyle::default(),
        };
        assert!(saved_searches_problem(&[ok("a", ""), ok("b", "teal")]).is_none());
        assert!(saved_searches_problem(&[ok("a", ""), ok("a", "")]).is_some());
        assert!(saved_searches_problem(&[ok("a", "#ff00aa")]).is_none());
        assert!(saved_searches_problem(&[ok("a", "#ff00")]).is_some());
        assert!(saved_searches_problem(&[ok("a", "pink")]).is_some());
        assert!(saved_searches_problem(&[ok("a", "my:abc123")]).is_none());
        assert!(saved_searches_problem(&[ok("a", "my:")]).is_some());
        let styled = |style: BadgeStyle| SavedSearch {
            style,
            ..ok("a", "")
        };
        assert!(saved_searches_problem(&[styled(BadgeStyle {
            background: Some("#112233".to_string()),
            active_border: Some("#abcdef".to_string()),
            radius: Some(12),
            ..BadgeStyle::default()
        })])
        .is_none());
        assert!(saved_searches_problem(&[styled(BadgeStyle {
            text: Some("red".to_string()),
            ..BadgeStyle::default()
        })])
        .is_some());
        assert!(saved_searches_problem(&[styled(BadgeStyle {
            radius: Some(40),
            ..BadgeStyle::default()
        })])
        .is_some());
        let kept = |id: &str, name: &str| NamedBadgeStyle {
            id: id.to_string(),
            name: name.to_string(),
            style: BadgeStyle {
                background: Some("#000000".to_string()),
                ..BadgeStyle::default()
            },
        };
        assert!(badge_styles_problem(&[kept("a", "Ink"), kept("b", "Ink 2")]).is_none());
        assert!(badge_styles_problem(&[kept("a", "Ink"), kept("a", "Again")]).is_some());
        assert!(badge_styles_problem(&[kept("a", " ")]).is_some());
        assert!(saved_searches_problem(&[SavedSearch {
            search: " ".to_string(),
            ..ok("a", "")
        }])
        .is_some());
        let mut fields = HashMap::new();
        fields.insert(
            SAVED_SEARCHES_FIELD.to_string(),
            json!([ok("a", "red")]).to_string(),
        );
        assert_eq!(
            preferences_from_fields(&fields)[SAVED_SEARCHES_FIELD][0]["colour"],
            "red"
        );
        assert_eq!(
            preferences_from_fields(&HashMap::new())[SAVED_SEARCHES_FIELD],
            json!([])
        );
        fields.insert(format!("{SAVED_SEARCH_USE_PREFIX}a"), "3".to_string());
        let read = preferences_from_fields(&fields);
        assert_eq!(read["saved_search_uses"]["a"], 3);
        assert_eq!(read[SAVED_SEARCH_ORDER_FIELD], "manual");
    }

    #[test]
    fn google_is_offered_until_the_account_saves_its_own_list() {
        let mut fields = HashMap::new();
        assert_eq!(
            preferences_from_fields(&fields)[SEARCH_SITES_FIELD][0]["name"],
            "Google"
        );
        fields.insert(SEARCH_SITES_FIELD.to_string(), "[]".to_string());
        assert_eq!(
            preferences_from_fields(&fields)[SEARCH_SITES_FIELD],
            json!([])
        );
    }

    #[test]
    fn maps_authenticated_admin_principals_to_the_admin_owner() {
        assert_eq!(
            account_owner(Some(&context(AuthMethod::Session))),
            Some("admin")
        );
        assert_eq!(
            account_owner(Some(&context(AuthMethod::Token {
                id: "token-1".to_string(),
                role: TokenRole::Admin,
            }))),
            Some("admin")
        );
        assert_eq!(
            account_owner(Some(&context(AuthMethod::Token {
                id: "token-2".to_string(),
                role: TokenRole::Guest,
            }))),
            None
        );
        assert_eq!(account_owner(None), None);
    }

    #[test]
    fn applies_defaults_and_reads_saved_sort_preferences() {
        let mut fields = HashMap::new();
        assert_eq!(
            preferences_from_fields(&fields),
            json!({ "library_sortby": "date_added", "library_sortdir": "desc" })
        );

        fields.insert("library_sortby".to_string(), "title".to_string());
        fields.insert("library_sortdir".to_string(), "asc".to_string());
        assert_eq!(
            preferences_from_fields(&fields),
            json!({ "library_sortby": "title", "library_sortdir": "asc" })
        );
    }
}
