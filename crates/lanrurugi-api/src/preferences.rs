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
        .route(
            "/preferences/saved-searches/shared",
            get(get_shared_saved_searches),
        )
}

/// Newest first. Legacy defaulted to title order; a fresh library is easier to use this way.
const DEFAULT_SORTBY: &str = "date_added";
const DEFAULT_SORTDIR: &str = "desc";

/// The library's layout switches, account-scoped like the sort above: the same shelf on every
/// device, not a per-browser `localStorage` answer. The browser keeps a cache of them only so the
/// first paint does not have to wait for `/preferences`.
const LIBRARY_VIEW_MODE_FIELD: &str = "library_view_mode";
const LIBRARY_COLUMNS_FIELD: &str = "library_columns";
const LIBRARY_CROP_THUMBS_FIELD: &str = "library_crop_thumbs";
const LIBRARY_HIDE_COMPLETED_FIELD: &str = "library_hide_completed";
const LIBRARY_GROUP_TANKS_FIELD: &str = "library_group_tanks";
const LIBRARY_VIEW_MODES: &[&str] = &["thumbnail", "compact"];
const DEFAULT_LIBRARY_VIEW_MODE: &str = "thumbnail";
const DEFAULT_LIBRARY_COLUMNS: u8 = 2;
const MAX_LIBRARY_COLUMNS: u8 = 8;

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
/// Set once this account has been offered the language-built-in badge, so deleting it later sticks
/// instead of the read path handing it out again.
const BUILTIN_SEEDED_FIELD: &str = "builtin_saved_search_seeded";
const MAX_SAVED_SEARCHES: usize = 50;
/// The preset badge colours: each is a class with a value per theme (`saved-search-c-<colour>` in
/// every theme file), so a badge stays readable whichever theme is on. Empty is the theme's own
/// button. `my:<id>` names one of the user's kept styles ([`NamedBadgeStyle`]), followed wherever
/// it is used; a `#rrggbb` the user picked is an older form still read.
const SAVED_SEARCH_COLOURS: &[&str] = &[
    "dynamic", "", "red", "orange", "yellow", "green", "teal", "blue", "purple", "gray",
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

/// A badge colour is a picked `#rrggbb` or a theme variable (`var(--badge-accent)`), so one saved
/// style can follow whichever theme is active.
fn is_badge_colour(colour: &str) -> bool {
    is_picked_colour(colour)
        || colour
            .strip_prefix("var(--")
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|name| {
                !name.is_empty()
                    && name.len() <= 40
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            })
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
    /// A category the badge switches to as well, so one click lands on that category's shelf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    /// The user's own colours over the preset, unset parts falling back to it.
    #[serde(default, skip_serializing_if = "BadgeStyle::is_empty")]
    style: BadgeStyle,
    /// How the badge lays the results out, when it pins that as well: the shelf is one click away
    /// with its sort order, view mode and filters already in place. An unset field keeps whatever
    /// the library was using.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view: Option<SavedSearchView>,
    /// Whether a guest visitor sees this badge on the library's search bar. Guests can only run
    /// shared searches, never edit or save one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    visible_to_guest: bool,
}

/// The display state a saved search can pin. Every field is optional: absent means "leave the
/// library as it is", so a badge can pin only the sort, only the view mode, or both.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct SavedSearchView {
    /// A `/database/search` order: `date_added`, `title`, `lastread_all`, `relevance` or a tag
    /// namespace such as `artist`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sortby: Option<String>,
    /// `asc` or `desc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sortdir: Option<String>,
    /// `thumbnail` or `compact`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    /// Compact table columns, matching the library's own 1..=8 range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    columns: Option<u8>,
    /// Crop thumbnails to a uniform shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    crop: Option<bool>,
    /// Hide the archives already read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hide_read: Option<bool>,
    /// Show a Tankoubon as one row rather than its members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_tanks: Option<bool>,
}

impl SavedSearchView {
    /// Whether nothing is pinned at all, so the badge can drop the empty object.
    fn is_empty(&self) -> bool {
        self.sortby.is_none()
            && self.sortdir.is_none()
            && self.mode.is_none()
            && self.columns.is_none()
            && self.crop.is_none()
            && self.hide_read.is_none()
            && self.group_tanks.is_none()
    }

    /// Guest visitors have no reading progress of their own, so a shared search drops the parts
    /// that depend on it: hiding read archives and the last-read sort orders.
    fn without_guest_unusable(mut self) -> Self {
        self.hide_read = None;
        if matches!(self.sortby.as_deref(), Some("lastread" | "lastread_all")) {
            self.sortby = None;
            self.sortdir = None;
        }
        self
    }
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
        .any(|c| c.as_deref().is_some_and(|c| !is_badge_colour(c)))
    {
        return Some("a badge style's colours must be #rrggbb or var(--name)".to_string());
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
fn saved_search_view_problem(view: &SavedSearchView) -> Option<String> {
    if let Some(sortby) = &view.sortby
        && (sortby.trim().is_empty()
            || sortby.len() > 64
            || !sortby
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
    {
        return Some("a saved search's sort must be a sort key".to_string());
    }
    if let Some(sortdir) = &view.sortdir
        && sortdir != "asc"
        && sortdir != "desc"
    {
        return Some("a saved search's sort direction must be \"asc\" or \"desc\"".to_string());
    }
    if let Some(mode) = &view.mode
        && mode != "thumbnail"
        && mode != "compact"
    {
        return Some("a saved search's view mode must be \"thumbnail\" or \"compact\"".to_string());
    }
    if let Some(columns) = view.columns
        && !(1..=8).contains(&columns)
    {
        return Some("a saved search's column count must be 1..=8".to_string());
    }
    None
}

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
        if s.search.chars().count() > 1000 {
            return Some("a saved search's filter must be at most 1000 characters".to_string());
        }
        if let Some(category) = &s.category
            && (category.is_empty()
                || category.len() > 32
                || !category
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        {
            return Some("a saved search's category must be a category id".to_string());
        }
        if let Some(view) = &s.view
            && let Some(problem) = saved_search_view_problem(view)
        {
            return Some(problem);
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

/// The 14 interface languages this build ships, each with the tag the library labels a work's
/// language with. The badge seeded for a fresh account reads "内置" rather than the language's own
/// name, so one stored string reads right whatever UI language is on.
const INTERFACE_LANGUAGES: &[(&str, &str)] = &[
    ("en", "english"),
    ("ja", "japanese"),
    ("zh", "chinese"),
    ("zh_Hant", "chinese"),
    ("ko", "korean"),
    ("fr", "french"),
    ("de", "german"),
    ("es", "spanish"),
    ("it", "italian"),
    ("pt", "portuguese"),
    ("vi", "vietnamese"),
    ("id", "indonesian"),
    ("nb_NO", "norwegian"),
    ("as", "assamese"),
];

fn builtin_saved_search(code: &str) -> Option<SavedSearch> {
    let (_, tag) = INTERFACE_LANGUAGES.iter().find(|(c, _)| *c == code)?;
    Some(SavedSearch {
        id: "builtin-language".to_string(),
        name: "内置".to_string(),
        search: format!("language:{tag}"),
        colour: "dynamic".to_string(),
        pinned: false,
        category: None,
        style: BadgeStyle::default(),
        view: None,
        visible_to_guest: false,
    })
}

/// Maps a browser tag (`zh-TW`, `ja-JP`) to one of [`INTERFACE_LANGUAGES`]' codes, keeping the two
/// Chinese scripts apart because the UI has a translation for each.
fn interface_language_of(tag: &str) -> Option<&'static str> {
    let lower = tag.trim().to_ascii_lowercase();
    let primary = lower.split(['-', '_']).next()?;
    let code = match primary {
        "zh" => {
            if lower.contains("hant")
                || lower.ends_with("-tw")
                || lower.ends_with("-hk")
                || lower.ends_with("-mo")
            {
                "zh_Hant"
            } else {
                "zh"
            }
        }
        "en" => "en",
        "ja" => "ja",
        "ko" => "ko",
        "fr" => "fr",
        "de" => "de",
        "es" => "es",
        "it" => "it",
        "pt" => "pt",
        "vi" => "vi",
        "id" => "id",
        "nb" | "no" => "nb_NO",
        "as" => "as",
        _ => return None,
    };
    Some(code)
}

/// The language whose works a fresh account's badge searches for: the stored preference first (the
/// same ordered list the client reads), else the browser's own `Accept-Language` — which is what
/// the client's `auto` setting detects anyway.
fn default_saved_search(
    stored: Option<&str>,
    accept_language: Option<&str>,
) -> Option<SavedSearch> {
    let stored = stored.unwrap_or("auto").trim();
    if !stored.is_empty() && stored != "auto" {
        return stored
            .split(',')
            .filter_map(|code| builtin_saved_search(code.trim()))
            .next();
    }
    accept_language
        .unwrap_or_default()
        .split(',')
        .filter_map(|entry| entry.split(';').next())
        .filter_map(interface_language_of)
        .find_map(builtin_saved_search)
}

/// The sites an account starts with, until it saves its own list (an empty one included).
fn default_search_sites() -> Vec<SearchSite> {
    vec![SearchSite {
        name: "Google".to_string(),
        url: "https://www.google.com/search?q={q}".to_string(),
    }]
}

/// A stored `"true"`/`"false"`, or `fallback` when the field is absent or unreadable.
fn stored_flag(fields: &HashMap<String, String>, field: &str, fallback: bool) -> bool {
    match fields.get(field).map(String::as_str) {
        Some("true") => true,
        Some("false") => false,
        _ => fallback,
    }
}

fn preferences_from_fields(fields: &HashMap<String, String>) -> serde_json::Value {
    preferences_from_fields_with_default(fields, None)
}

/// [`preferences_from_fields`] with the badge a fresh account starts from (`None` when the stored
/// list — possibly an empty one the user saved after deleting it — is the whole answer).
fn preferences_from_fields_with_default(
    fields: &HashMap<String, String>,
    default_search: Option<SavedSearch>,
) -> serde_json::Value {
    let search_sites: Vec<SearchSite> = match fields.get(SEARCH_SITES_FIELD) {
        Some(raw) => serde_json::from_str(raw).unwrap_or_default(),
        None => default_search_sites(),
    };
    let saved_searches: Vec<SavedSearch> = match fields.get(SAVED_SEARCHES_FIELD) {
        Some(raw) => serde_json::from_str(raw).unwrap_or_default(),
        None => default_search.into_iter().collect(),
    };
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
        LIBRARY_VIEW_MODE_FIELD: fields
            .get(LIBRARY_VIEW_MODE_FIELD)
            .map_or(DEFAULT_LIBRARY_VIEW_MODE, String::as_str),
        LIBRARY_COLUMNS_FIELD: fields
            .get(LIBRARY_COLUMNS_FIELD)
            .and_then(|raw| raw.parse::<u8>().ok())
            .filter(|count| (1..=MAX_LIBRARY_COLUMNS).contains(count))
            .unwrap_or(DEFAULT_LIBRARY_COLUMNS),
        LIBRARY_CROP_THUMBS_FIELD: stored_flag(fields, LIBRARY_CROP_THUMBS_FIELD, true),
        LIBRARY_HIDE_COMPLETED_FIELD: stored_flag(fields, LIBRARY_HIDE_COMPLETED_FIELD, false),
        LIBRARY_GROUP_TANKS_FIELD: stored_flag(fields, LIBRARY_GROUP_TANKS_FIELD, true),
        SEARCH_SITES_FIELD: search_sites,
    })
}

/// `GET /preferences/saved-searches/shared` — the read-only projection guest visitors get: the
/// account's saved searches marked `visible_to_guest`, plus the ordering/use data and kept styles
/// needed to draw them. Nothing else from the account's preferences leaves the server.
fn shared_saved_searches_from_fields(fields: &HashMap<String, String>) -> serde_json::Value {
    let saved: Vec<SavedSearch> = fields
        .get(SAVED_SEARCHES_FIELD)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    let shared_searches: Vec<SavedSearch> = saved
        .into_iter()
        .filter(|search| search.visible_to_guest)
        .map(|mut search| {
            search.view = search
                .view
                .take()
                .map(SavedSearchView::without_guest_unusable)
                .filter(|view| !view.is_empty());
            search
        })
        .collect();
    let uses: serde_json::Map<String, serde_json::Value> = fields
        .iter()
        .filter_map(|(field, count)| {
            let id = field.strip_prefix(SAVED_SEARCH_USE_PREFIX)?;
            if !shared_searches.iter().any(|search| search.id == id) {
                return None;
            }
            Some((id.to_string(), json!(count.parse::<u64>().unwrap_or(0))))
        })
        .collect();
    let badge_styles: Vec<NamedBadgeStyle> = fields
        .get(BADGE_STYLES_FIELD)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    json!({
        SAVED_SEARCHES_FIELD: shared_searches,
        BADGE_STYLES_FIELD: badge_styles,
        SAVED_SEARCH_ORDER_FIELD: fields
            .get(SAVED_SEARCH_ORDER_FIELD)
            .map_or("manual", String::as_str),
        "saved_search_uses": uses,
    })
}

async fn get_shared_saved_searches(State(state): State<AppState>) -> Response {
    const OP: &str = "get_shared_saved_searches";
    match repository(&state).all("admin").await {
        Ok(fields) => axum::Json(shared_saved_searches_from_fields(&fields)).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, OP, e.to_string()),
    }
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
    headers: axum::http::HeaderMap,
    auth: Option<axum::extract::Extension<AuthContext>>,
) -> Response {
    let Some(owner) = account_owner(auth.as_deref()) else {
        return axum::Json(preferences_from_fields(&HashMap::new())).into_response();
    };
    let accept_language = headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok());
    match repository(&state).all(owner).await {
        Ok(mut fields) => {
            // The language-built-in badge is offered once per account and then materialised into
            // the stored list: an account that already had saved searches before this feature
            // would otherwise never see it, and re-offering it after a delete would undo that
            // delete. `BUILTIN_SEEDED_FIELD` records the offer.
            if !fields.contains_key(BUILTIN_SEEDED_FIELD) {
                let language = crate::settings::fetch_language(&state).await;
                if let Some(builtin) = default_saved_search(language.as_deref(), accept_language) {
                    let stored = fields
                        .get(SAVED_SEARCHES_FIELD)
                        .and_then(|raw| serde_json::from_str::<Vec<SavedSearch>>(raw).ok())
                        .unwrap_or_default();
                    let mut list = stored;
                    if !list.iter().any(|s| s.id == builtin.id) {
                        list.insert(0, builtin);
                        if let Ok(json) = serde_json::to_string(&list) {
                            fields.insert(SAVED_SEARCHES_FIELD.to_string(), json.clone());
                            let _: Result<(), _> = repository(&state)
                                .set(
                                    owner,
                                    &[
                                        (SAVED_SEARCHES_FIELD, json),
                                        (BUILTIN_SEEDED_FIELD, "1".to_string()),
                                    ],
                                )
                                .await;
                        }
                    } else {
                        let _: Result<(), _> = repository(&state)
                            .set(owner, &[(BUILTIN_SEEDED_FIELD, "1".to_string())])
                            .await;
                    }
                    fields.insert(BUILTIN_SEEDED_FIELD.to_string(), "1".to_string());
                }
            }
            // Read only when there is still nothing stored to answer with: the language setting
            // costs a Redis round trip of its own.
            let default_search = if fields.contains_key(SAVED_SEARCHES_FIELD) {
                None
            } else {
                let language = crate::settings::fetch_language(&state).await;
                default_saved_search(language.as_deref(), accept_language)
            };
            axum::Json(preferences_from_fields_with_default(
                &fields,
                default_search,
            ))
            .into_response()
        }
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
    library_view_mode: Option<String>,
    library_columns: Option<u8>,
    library_crop_thumbs: Option<bool>,
    library_hide_completed: Option<bool>,
    library_group_tanks: Option<bool>,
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

    if let Some(mode) = &body.library_view_mode
        && !LIBRARY_VIEW_MODES.contains(&mode.as_str())
    {
        return error(
            StatusCode::BAD_REQUEST,
            "put_preferences",
            "library_view_mode must be \"thumbnail\" or \"compact\"".to_string(),
        );
    }
    if let Some(columns) = body.library_columns
        && !(1..=MAX_LIBRARY_COLUMNS).contains(&columns)
    {
        return error(
            StatusCode::BAD_REQUEST,
            "put_preferences",
            "library_columns must be 1..=8".to_string(),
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
    if let Some(mode) = body.library_view_mode {
        fields.push((LIBRARY_VIEW_MODE_FIELD, mode));
    }
    if let Some(columns) = body.library_columns {
        fields.push((LIBRARY_COLUMNS_FIELD, columns.to_string()));
    }
    if let Some(crop) = body.library_crop_thumbs {
        fields.push((LIBRARY_CROP_THUMBS_FIELD, crop.to_string()));
    }
    if let Some(hide) = body.library_hide_completed {
        fields.push((LIBRARY_HIDE_COMPLETED_FIELD, hide.to_string()));
    }
    if let Some(group) = body.library_group_tanks {
        fields.push((LIBRARY_GROUP_TANKS_FIELD, group.to_string()));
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
            category: None,
            view: None,
            style: BadgeStyle::default(),
            visible_to_guest: false,
        };
        assert!(saved_searches_problem(&[ok("a", ""), ok("b", "teal")]).is_none());
        assert!(saved_searches_problem(&[ok("a", ""), ok("a", "")]).is_some());
        assert!(saved_searches_problem(&[ok("a", "#ff00aa")]).is_none());
        assert!(saved_searches_problem(&[ok("a", "#ff00")]).is_some());
        assert!(saved_searches_problem(&[ok("a", "pink")]).is_some());
        assert!(saved_searches_problem(&[ok("a", "my:abc123")]).is_none());
        assert!(saved_searches_problem(&[ok("a", "my:")]).is_some());
        let locked = |category: &str| SavedSearch {
            category: Some(category.to_string()),
            ..ok("a", "")
        };
        assert!(saved_searches_problem(&[locked("12")]).is_none());
        assert!(saved_searches_problem(&[locked("SET_1796088688")]).is_none());
        assert!(saved_searches_problem(&[locked("")]).is_some());
        assert!(saved_searches_problem(&[locked("1 2")]).is_some());
        assert!(saved_searches_problem(&[locked(&"1".repeat(33))]).is_some());
        let pinned_view = |view: SavedSearchView| SavedSearch {
            view: Some(view),
            ..ok("a", "")
        };
        assert!(saved_searches_problem(&[pinned_view(SavedSearchView {
            sortby: Some("date_added".to_string()),
            sortdir: Some("desc".to_string()),
            mode: Some("compact".to_string()),
            columns: Some(4),
            crop: Some(false),
            hide_read: Some(true),
            group_tanks: Some(false),
        })])
        .is_none());
        for refused in [
            SavedSearchView {
                sortby: Some("".to_string()),
                ..SavedSearchView::default()
            },
            SavedSearchView {
                sortdir: Some("up".to_string()),
                ..SavedSearchView::default()
            },
            SavedSearchView {
                mode: Some("grid".to_string()),
                ..SavedSearchView::default()
            },
            SavedSearchView {
                columns: Some(0),
                ..SavedSearchView::default()
            },
        ] {
            assert!(
                saved_searches_problem(&[pinned_view(refused)]).is_some(),
                "a view binding with an invalid field is refused"
            );
        }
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
        // A theme variable instead of a picked colour: one saved style follows every theme.
        assert!(saved_searches_problem(&[styled(BadgeStyle {
            background: Some("var(--badge-accent)".to_string()),
            active_text: Some("var(--badge-accent-ink)".to_string()),
            ..BadgeStyle::default()
        })])
        .is_none());
        for refused in ["var(--)", "var(--Badge)", "var(--a b)", "#11223"] {
            assert!(
                saved_searches_problem(&[styled(BadgeStyle {
                    background: Some(refused.to_string()),
                    ..BadgeStyle::default()
                })])
                .is_some(),
                "{refused} should be refused"
            );
        }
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
        // An empty filter is the library with nothing applied — a useful "everything" badge.
        assert!(saved_searches_problem(&[SavedSearch {
            search: String::new(),
            ..ok("a", "")
        }])
        .is_none());
        assert!(saved_searches_problem(&[SavedSearch {
            search: " ".to_string(),
            ..ok("a", "")
        }])
        .is_none());
        assert!(saved_searches_problem(&[SavedSearch {
            search: "x".repeat(1001),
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

    fn saved_search(id: &str, colour: &str) -> SavedSearch {
        SavedSearch {
            id: id.to_string(),
            name: "New".to_string(),
            search: "is:new".to_string(),
            colour: colour.to_string(),
            pinned: false,
            category: None,
            style: BadgeStyle::default(),
            view: None,
            visible_to_guest: false,
        }
    }

    #[test]
    fn guest_shared_searches_are_a_read_only_projection() {
        let mut fields = HashMap::new();
        fields.insert(
            SAVED_SEARCHES_FIELD.to_string(),
            json!([
                saved_search("public", "red"),
                SavedSearch {
                    visible_to_guest: true,
                    ..saved_search("shared", "teal")
                }
            ])
            .to_string(),
        );
        fields.insert(format!("{SAVED_SEARCH_USE_PREFIX}public"), "4".to_string());
        fields.insert(format!("{SAVED_SEARCH_USE_PREFIX}shared"), "2".to_string());
        fields.insert(
            SAVED_SEARCH_ORDER_FIELD.to_string(),
            "frequency".to_string(),
        );
        fields.insert(BADGE_STYLES_FIELD.to_string(), json!([]).to_string());
        let shared = shared_saved_searches_from_fields(&fields);
        assert_eq!(shared[SAVED_SEARCHES_FIELD].as_array().unwrap().len(), 1);
        assert_eq!(shared[SAVED_SEARCHES_FIELD][0]["id"], "shared");
        assert_eq!(shared[SAVED_SEARCHES_FIELD][0]["visible_to_guest"], true);
        assert_eq!(shared["saved_search_uses"]["shared"], 2);
        assert!(shared["saved_search_uses"].get("public").is_none());
        assert_eq!(shared[SAVED_SEARCH_ORDER_FIELD], "frequency");
        assert_eq!(shared[SAVED_SEARCHES_FIELD][0]["search"], "is:new");
    }

    #[test]
    fn guest_shared_views_drop_reading_progress_options() {
        let mut fields = HashMap::new();
        let mut shared = saved_search("shared", "teal");
        shared.visible_to_guest = true;
        shared.view = Some(SavedSearchView {
            sortby: Some("lastread_all".to_string()),
            sortdir: Some("desc".to_string()),
            mode: Some("compact".to_string()),
            columns: Some(3),
            crop: Some(false),
            hide_read: Some(true),
            group_tanks: Some(false),
        });
        fields.insert(
            SAVED_SEARCHES_FIELD.to_string(),
            json!([
                saved_search("public", "red"),
                shared,
                SavedSearch {
                    visible_to_guest: true,
                    view: Some(SavedSearchView {
                        hide_read: Some(true),
                        ..SavedSearchView::default()
                    }),
                    ..saved_search("empty-view", "blue")
                }
            ])
            .to_string(),
        );
        let projection = shared_saved_searches_from_fields(&fields);
        let list = projection[SAVED_SEARCHES_FIELD].as_array().unwrap();
        assert_eq!(list.len(), 2);
        let view = &list[0]["view"];
        assert!(view.get("sortby").is_none());
        assert!(view.get("sortdir").is_none());
        assert!(view.get("hide_read").is_none());
        assert_eq!(view["mode"], "compact");
        assert_eq!(view["columns"], 3);
        assert!(list[1].get("view").is_none());
    }

    #[test]
    fn a_fresh_account_starts_with_one_badge_in_its_interface_language() {
        let chinese = default_saved_search(Some("zh,en"), None).expect("zh is a shipped language");
        assert_eq!(chinese.search, "language:chinese");
        assert_eq!(chinese.name, "内置");
        assert_eq!(chinese.colour, "dynamic");
        // `auto` (the stock setting) follows the browser header, the same signal the client's own
        // detection reads.
        assert_eq!(
            default_saved_search(Some("auto"), Some("ja-JP,en;q=0.8"))
                .map(|badge| badge.search)
                .as_deref(),
            Some("language:japanese")
        );
        assert_eq!(
            default_saved_search(None, Some("zh-TW"))
                .map(|badge| badge.search)
                .as_deref(),
            Some("language:chinese")
        );
        // A language this build has no translation for gets no badge rather than a wrong one.
        assert!(default_saved_search(Some("tlh"), None).is_none());
        assert!(default_saved_search(None, Some("tlh;q=0.9")).is_none());
        // A fresh account sees it; a list already saved — an empty one included — is the answer.
        let fresh = preferences_from_fields_with_default(
            &HashMap::new(),
            default_saved_search(Some("zh"), None),
        );
        assert_eq!(fresh[SAVED_SEARCHES_FIELD][0]["search"], "language:chinese");
        let mut fields = HashMap::new();
        fields.insert(SAVED_SEARCHES_FIELD.to_string(), "[]".to_string());
        assert_eq!(
            preferences_from_fields_with_default(&fields, default_saved_search(Some("zh"), None))
                [SAVED_SEARCHES_FIELD],
            json!([])
        );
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
        let defaults = preferences_from_fields(&fields);
        assert_eq!(defaults["library_sortby"], "date_added");
        assert_eq!(defaults["library_sortdir"], "desc");

        fields.insert("library_sortby".to_string(), "title".to_string());
        fields.insert("library_sortdir".to_string(), "asc".to_string());
        let stored = preferences_from_fields(&fields);
        assert_eq!(stored["library_sortby"], "title");
        assert_eq!(stored["library_sortdir"], "asc");
    }

    #[test]
    fn layout_switches_are_account_scoped_with_readable_defaults() {
        let defaults = preferences_from_fields(&HashMap::new());
        assert_eq!(defaults[LIBRARY_VIEW_MODE_FIELD], "thumbnail");
        assert_eq!(defaults[LIBRARY_COLUMNS_FIELD], DEFAULT_LIBRARY_COLUMNS);
        assert_eq!(defaults[LIBRARY_CROP_THUMBS_FIELD], true);
        assert_eq!(defaults[LIBRARY_HIDE_COMPLETED_FIELD], false);
        assert_eq!(defaults[LIBRARY_GROUP_TANKS_FIELD], true);

        let mut fields = HashMap::new();
        fields.insert(LIBRARY_VIEW_MODE_FIELD.to_string(), "compact".to_string());
        fields.insert(LIBRARY_COLUMNS_FIELD.to_string(), "5".to_string());
        fields.insert(LIBRARY_CROP_THUMBS_FIELD.to_string(), "false".to_string());
        fields.insert(LIBRARY_HIDE_COMPLETED_FIELD.to_string(), "true".to_string());
        fields.insert(LIBRARY_GROUP_TANKS_FIELD.to_string(), "false".to_string());
        let stored = preferences_from_fields(&fields);
        assert_eq!(stored[LIBRARY_VIEW_MODE_FIELD], "compact");
        assert_eq!(stored[LIBRARY_COLUMNS_FIELD], 5);
        assert_eq!(stored[LIBRARY_CROP_THUMBS_FIELD], false);
        assert_eq!(stored[LIBRARY_HIDE_COMPLETED_FIELD], true);
        assert_eq!(stored[LIBRARY_GROUP_TANKS_FIELD], false);

        // A hand-edited or older value outside the accepted range reports the default rather than
        // echoing a count the grid cannot lay out.
        fields.insert(LIBRARY_COLUMNS_FIELD.to_string(), "0".to_string());
        assert_eq!(
            preferences_from_fields(&fields)[LIBRARY_COLUMNS_FIELD],
            DEFAULT_LIBRARY_COLUMNS
        );
    }
}
