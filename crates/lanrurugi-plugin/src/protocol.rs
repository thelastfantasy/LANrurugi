//! Newline-delimited JSON request/response protocol client, per
//! `contracts/plugin-protocol.md` (constitution Principle IV).

use lanrurugi_core::queue_error::PluginSettingsTarget;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct Request {
    pub request_id: String,
    pub plugin: String,
    pub method: String,
    pub args: Value,
}

/// A plugin's own HTTP request, relayed to the host over the same stdin/stdout channel as plugin
/// calls (`dispatcher.ts` overrides `globalThis.fetch` to write one of these). Distinguished from a
/// normal response line by `type`, since both directions share the stream.
#[derive(Debug, Clone, Deserialize)]
pub struct HostHttpCall {
    pub call_id: String,
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub redirect_limit: Option<usize>,
}

/// The host's answer to a [`HostHttpCall`]. `ok: false` carries `error` and is turned into a
/// rejected `fetch()` promise plugin-side.
#[derive(Debug, Clone, serde::Serialize)]
pub struct HostHttpResult {
    /// Always `"host_http_result"`. Both directions share one stream, so the dispatcher tells this
    /// apart from a plugin request by this tag alone — leaving it off made every relayed `fetch()`
    /// hang forever (the answer was parsed as a normal request and dropped).
    #[serde(rename = "type")]
    pub line_type: &'static str,
    pub call_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<std::collections::BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Response {
    pub request_id: String,
    pub ok: bool,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<ResponseError>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResponseError {
    pub message: String,
    pub kind: String,
    /// A plugin-authored structured error's `error_code` (`plugin-sdk.ts`'s `PluginError`/
    /// `PluginErrorException`) — an i18n lookup key, present only when the plugin actually threw
    /// or returned one; `None` for an unexpected/unstructured fault (a genuine bug, a network
    /// library's own exception), which `lanrurugi-api::plugins` maps to
    /// `QueueError::PluginExecutionFailed` instead of `QueueError::PluginReported`.
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub data:
        Option<std::collections::HashMap<String, lanrurugi_core::queue_error::PluginErrorValue>>,
    /// Same as [`PluginError::settings`], from a thrown `PluginErrorException`.
    /// Where the plugin says this error is fixed (`plugin-sdk.ts`'s `PluginError.settings`).
    #[serde(default, deserialize_with = "lenient_settings_target")]
    pub settings: Option<PluginSettingsTarget>,
    /// 039: the login behind this call has expired; the host logs in again and retries once.
    #[serde(default)]
    pub relogin: bool,
}

/// A plugin's `settings` hint; any value other than `"self"`/`"login"` reads as no hint, so a
/// typo in a plugin never turns its error into an unparseable response.
fn lenient_settings_target<'de, D>(
    deserializer: D,
) -> Result<Option<PluginSettingsTarget>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<String> = Deserialize::deserialize(deserializer)?;
    Ok(value.as_deref().and_then(PluginSettingsTarget::parse))
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeclaredPermissions {
    #[serde(default)]
    pub net: Vec<String>,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub write: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PluginParameter {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub required: bool,
    /// Matches `plugin-sdk.ts`'s own `PluginParameter.type` docs — see that comment for why
    /// `Some("color")`, though technically valid on the wire, is never emitted by any real plugin
    /// in this corpus and legacy's own equivalent default is a quirk this SDK deliberately doesn't
    /// mirror. `None` (absent `type`) is treated the same as `Some("string")` by the frontend.
    #[serde(default, rename = "type")]
    pub param_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PluginInfo {
    pub namespace: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub parameters: Vec<PluginParameter>,
    pub declared_permissions: DeclaredPermissions,
    /// Namespace of another (`login`-type) plugin to run before this one — legacy's
    /// `exec_login_plugin($pluginfo{login_from})`
    /// (`~/LANraragi/lib/LANraragi/Model/Plugins.pm:107-135`), re-run fresh before *every* call
    /// rather than a cached session. `None` when the plugin needs no login (most metadata/script
    /// plugins) or is itself a `login`-type plugin (which never chases another login).
    #[serde(default)]
    pub login_from: Option<String>,
    // Display-only fields, matching legacy's `PluginInfo` schema (`tools/openapi.yaml`) — not part
    // of `contracts/plugin-protocol.md`'s minimal wire contract, but needed to answer
    // `GET /plugins/{type}` with the shape existing UI/tooling expects (Principle II).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub oneshot_arg: Option<String>,
    /// A regex (source only, no delimiters) matched case-insensitively against a full candidate
    /// URL to decide whether this plugin should handle it — the precise trigger condition for a
    /// real download/metadata fetch (`lanrurugi-api::plugins::find_matching_plugin`, the Upload
    /// page's own URL-queue grouping). NOT what a domain-ownership lookup should match against —
    /// see `domain_match` below for that.
    #[serde(default)]
    pub url_pattern: Option<String>,
    /// Bare domains (no scheme, no path, e.g. `["e-hentai.org", "exhentai.org"]`) this plugin
    /// considers itself the owner of — used only for "does this domain belong to this plugin"
    /// lookups (Upload page's metadata-button enablement, the AI wizard's domain-coverage check),
    /// never for real download/metadata-fetch dispatch (still `url_pattern`'s job, unchanged).
    /// Empty when undeclared — the host then falls back to treating `url_pattern` itself as a
    /// loose domain regex (see `plugins.rs::domain_covers`), so a plugin that never declares this
    /// keeps working exactly as before.
    #[serde(default)]
    pub domain_match: Vec<String>,
    /// `true` only for a plugin the AI plugin creation wizard generated (`specs/
    /// 006-ai-plugin-wizard` FR-026/FR-027) — declared by the plugin's own `pluginInfo()`, never
    /// inferred by the host. Display-only, same category as the other fields below `login_from`.
    #[serde(default)]
    pub generated_by_wizard: bool,
    /// Sidecar metadata filenames (basename suffixes, e.g. `"api.json"`, `"ComicInfo.xml"`) this
    /// plugin wants read out of the archive it's currently processing — `lanrurugi-plugin-converter`
    /// populates this automatically from every `is_file_in_archive(...)` call it finds in a
    /// converted plugin's source (see its own `SIDECAR_FILE_RE` docs). The host resolves each name
    /// against the current archive *before* invoking `exec_metadata` (see
    /// `lanrurugi-api::plugins::with_sidecar_files`) and hands back whatever it found as
    /// `hostArgs.sidecar_files: Record<string, string>` — content, not a path, since there's no
    /// real temp-file extraction step to hand a path *to* anymore (constitution Principle IV: the
    /// plugin itself never gets raw filesystem access for this, only these specific,
    /// host-mediated file contents).
    #[serde(default)]
    pub sidecar_files: Vec<String>,
    /// Host-computed arguments this plugin's calls need, by name — `"other_archive_tags"`,
    /// `"archives"`, `"library_path"`, `"archive_id_by_path"`. Declaring one is what makes the
    /// host compute it (a whole-library tag scan is not free, and only a plugin that rewrites
    /// tags across the library needs one); the host resolves each into `hostArgs` under the same
    /// name before the call. An unknown name is warned about and skipped, never fatal.
    #[serde(default)]
    pub host_arguments: Vec<String>,
    /// Effects the host applies to this plugin's own `execute` result, by name —
    /// `"tag_updates"`, `"category_changes"`. The write half of a read-compute-return-write
    /// split: the plugin returns what it wants written and the host performs the writes.
    #[serde(default)]
    pub host_results: Vec<String>,
    /// Position in an auto-run chain, highest first. `0` when undeclared.
    ///
    /// Deliberately not the same thing as the user-configurable `priority` the Plugins page stores
    /// in Redis (`lanrurugi-api::plugins::get_plugin_priority`) — that one is a display/reorder
    /// index the user drags, while this one is the plugin pinning itself ahead of the rest because
    /// everything after it reads what it produced. Only meaningful where the host runs several
    /// plugins on its own: legacy always ran its filename-parsing plugin before the rest.
    #[serde(default)]
    pub run_order: i64,
    /// Version of the shape of what a discovery plugin reports per candidate. A plugin bumps it when
    /// a field's source changes (e.g. tags from an API instead of a listing row), so the host does
    /// not read the first check after an upgrade as every work having changed. `1` when undeclared.
    #[serde(default = "default_data_version")]
    pub data_version: u32,
    /// Optional calls this plugin answers beyond what its `type` implies. Declared rather than found
    /// by scanning the source. Known: `"refresh_sources"` (see `PluginPool::refresh_sources`) and
    /// `"check_revisions"` (see `PluginPool::check_revisions`).
    #[serde(default)]
    pub capabilities: Vec<String>,
}

fn default_data_version() -> u32 {
    1
}

impl PluginInfo {
    pub fn has_capability(&self, name: &str) -> bool {
        self.capabilities.iter().any(|c| c == name)
    }
}

/// Mirrors `crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts`'s `DomainRule` field-for-field —
/// a plugin's own declared default (`pluginOptions()`) for one domain pattern's concurrency/
/// rate-limit caps (`specs/005-download-plugin-progress/data-model.md`'s `Domain Rule`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DomainRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes_per_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Mirrors `plugin-sdk.ts`'s `PluginOptionsResult.bundle_as_archive` field-for-field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BundleAsArchiveOption {
    pub default: bool,
    pub description: String,
}

/// Mirrors `plugin-sdk.ts`'s `PluginOptionsResult.overwrite_on_duplicate` field-for-field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverwriteOnDuplicateOption {
    pub default: bool,
    pub description: String,
}

/// What to do when an incoming download is a *newer* revision of an already-catalogued archive —
/// mirrors `plugin-sdk.ts`'s `RelativeNewerPolicy`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RelativeNewerPolicy {
    /// Delete the old archive unconditionally, regardless of filename. The default: a download the
    /// site itself marks as a later revision of something already in the library is normally meant
    /// to replace it, and keeping both leaves a superseded duplicate the user then has to find and
    /// remove by hand. Safe to make the default because the old archive is only removed *after* the
    /// new revision is catalogued (see `plugins.rs`'s deletion site).
    #[default]
    AlwaysOverwrite,
    /// Only overwrite when destination filenames actually collide; otherwise keep both.
    OverwriteIfSameName,
}

/// What to do when an incoming download is an *older* revision than an already-catalogued archive —
/// mirrors `plugin-sdk.ts`'s `RelativeOlderPolicy`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RelativeOlderPolicy {
    /// Refuse before any bytes transfer, reporting which in-library archive is newer.
    Block,
    /// Hold for explicit user confirmation before transferring.
    #[default]
    WarnThenConflictMenu,
    /// Proceed silently; only the existing filename-collision menu may appear afterwards.
    SilentThenConflictMenu,
}

/// Mirrors `plugin-sdk.ts`'s `PluginOptionsResult.relative_newer_policy` field-for-field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RelativeNewerPolicyOption {
    pub default: RelativeNewerPolicy,
    pub description: String,
}

/// Mirrors `plugin-sdk.ts`'s `PluginOptionsResult.relative_older_policy` field-for-field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RelativeOlderPolicyOption {
    pub default: RelativeOlderPolicy,
    pub description: String,
}

/// A download plugin's `pluginOptions()` response (spec FR-015) — absent/`null` when the plugin
/// exports no such function (the common case: every non-download plugin, and a download plugin
/// with nothing to configure). Mirrors `plugin-sdk.ts`'s `PluginOptionsResult` field-for-field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginOptionsResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domain_rules: Vec<DomainRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_as_archive: Option<BundleAsArchiveOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite_on_duplicate: Option<OverwriteOnDuplicateOption>,
    /// Optional even for a plugin that populates `version_history` — the host offers both policies
    /// in the settings UI based on static analysis of the plugin's source
    /// ([`PluginIntrospection::returns_version_history`]), not on this declaration. Present only
    /// when the plugin wants a different default than the type's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_newer_policy: Option<RelativeNewerPolicyOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_older_policy: Option<RelativeOlderPolicyOption>,
    /// Interval guidance for subscriptions against this source (issue #55). `minimum_secs` is a
    /// floor the host enforces; see `CheckIntervalOption`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_interval: Option<CheckIntervalOption>,
    /// 039: a plugin that returns `options` names its download sources' default order here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HandoffDeclaration>,
}

/// Mirrors `plugin-sdk.ts`'s `PluginOptionsResult.handoff`: the download sources the plugin's
/// pages offer, in its suggested order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct HandoffDeclaration {
    #[serde(default)]
    pub sources: Vec<HandoffSource>,
}

/// Mirrors `plugin-sdk.ts`'s `PluginOptionsResult.check_interval` field-for-field.
///
/// Two values rather than one because the knowledge is split: the extension knows what its site
/// tolerates, the user knows how closely they want to follow something. The minimum is enforced
/// rather than advisory — a user has no way to know a site's ban threshold, so leaving it to them
/// would be leaving it to trial and error.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckIntervalOption {
    pub suggested_secs: u64,
    pub minimum_secs: u64,
    pub description: String,
}

/// What a subscription is looking for — mirrors `plugin-sdk.ts`'s `DiscoveryCriteria`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiscoveryCriteria {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// A feed or index page supplied by the user, for sources whose extension cannot search unaided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_url: Option<String>,
    /// How many listing pages the extension may read. Set by the host, not the user.
    ///
    /// A ceiling rather than a target: reading one page misses works that entered the result set by
    /// being edited (they sort by original publication date, so they land mid-list), while reading all
    /// of a tag search means tens of thousands of requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pages: Option<u32>,
    /// Where to resume, as returned by the previous call's `next_cursor`. Opaque to the host: only
    /// the extension knows what its listing pages by (an id, an offset, a token).
    ///
    /// Present because the host, not the extension, decides when to stop paging: only the host can
    /// see which works a subscription has already handled, and a long look-back must be broken into
    /// calls short enough to stay within one request's timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_after: Option<String>,
    /// Unix seconds. Candidates older than this are outside the scan's time window. An extension may
    /// stop reading once a whole page predates it, rather than paging to the end of a tag search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted_after: Option<i64>,
    /// The extension must return no more than this many candidates across this call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_candidates: Option<u32>,
}

/// Why a `discover` call stopped before exhausting `max_pages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryStop {
    /// The listing had no further page.
    End,
    /// The next page would have been entirely older than `posted_after`.
    Age,
    /// `max_candidates` was reached.
    Cap,
}

/// A work's titles, keyed by language tag, plus `"origin"` for the source's own wording.
pub type Titles = std::collections::HashMap<String, String>;

/// Key under which a title the source gives without naming a language is filed.
pub const TITLE_ORIGIN: &str = "origin";

/// Accepts either the map or a bare string, so an extension written before the map existed keeps
/// working rather than silently losing its titles.
fn titles_from_value<'de, D>(deserializer: D) -> Result<Titles, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        One(String),
        Many(Titles),
    }
    Ok(match Option::<Either>::deserialize(deserializer)? {
        None => Titles::new(),
        Some(Either::One(s)) => Titles::from([(TITLE_ORIGIN.to_string(), s)]),
        Some(Either::Many(m)) => m,
    })
}

/// One work a listing offered — mirrors `plugin-sdk.ts`'s `DiscoveredCandidate`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct DiscoveredCandidate {
    /// Already normalised through the plugin's own `canonicalizeSource`.
    pub source: String,
    /// The work's title, by language. Keys are language tags (`"ja"`, `"en"`, …) plus `"origin"` for
    /// the title as the source itself writes it.
    ///
    /// A map rather than a single string because the same work legitimately has several titles, and a
    /// viewer reading Japanese wants a different one from a viewer reading English. Naming the
    /// languages in the protocol (`title_jpn` and friends) would mean changing it again for the next
    /// source, so the source decides which keys it can fill.
    ///
    /// A plugin may still return a bare string; it is read as `{"origin": "..."}` so extensions
    /// written against the older shape keep working.
    #[serde(default, deserialize_with = "crate::protocol::titles_from_value")]
    pub title: Titles,
    #[serde(default)]
    pub posted_at: Option<String>,
    #[serde(default)]
    pub rating: Option<f32>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// The source's own classification (e.g. "Doujinshi", "Manga"), for the excluded-category rule.
    #[serde(default)]
    pub category: Option<String>,
    /// Who posted it — what a creator-scoped subscription matches on.
    #[serde(default)]
    pub uploader: Option<String>,
    /// Length, so download cost can be judged before approving.
    #[serde(default)]
    pub pages: Option<u32>,
    /// Whole-gallery size in bytes, when the source reports it. `u64` rather than `f64` because it is
    /// a byte count and comparisons must be exact; a rule over it reads as "not yet known" when absent.
    #[serde(default)]
    pub size: Option<u64>,
    /// The source has withdrawn the work (E-Hentai's "expunged"); `false` when it cannot tell.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withdrawn: bool,
}

/// `discover`'s return shape — mirrors `plugin-sdk.ts`'s `DiscoveryResult`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DiscoveryResult {
    #[serde(default)]
    pub candidates: Option<Vec<DiscoveredCandidate>>,
    /// `true` when the listing was read without the sign-in it needed.
    ///
    /// Load-bearing: many sources answer a signed-out search with a *smaller result set* rather than
    /// an error, so the call succeeds having simply seen less. The host must treat this as an
    /// inconclusive check and refuse to record its candidates as seen — otherwise works it never had
    /// access to are marked handled and hidden permanently, with no error anywhere to reveal it.
    #[serde(default)]
    pub degraded: bool,
    #[serde(default)]
    pub error: Option<PluginError>,
    /// Where the next call should resume; absent when the listing ended or the extension cannot page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// How many listing pages this call actually read.
    #[serde(default)]
    pub pages_read: u32,
    /// Why reading stopped short, when the extension can tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<DiscoveryStop>,
}

/// What a `plugin_introspect` dispatcher call reports about a plugin's *source code*, without
/// running it — see `dispatcher.ts`'s own `plugin_introspect` case.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PluginIntrospection {
    /// Whether `execDownload`'s body ever returns a `version_history` key. Drives whether the
    /// settings UI offers the two relative-revision policies at all. Static analysis, not runtime
    /// observation, so a freshly-edited plugin takes effect on the next options request with no
    /// download ever having run.
    ///
    /// Whether the plugin exports `canonicalizeSource` is deliberately *not* reported here: the
    /// host learns that from `canonicalize_sources` returning `None`, at the exact moment it
    /// matters, so a second separately-derived signal for the same fact would only be one more
    /// thing that can disagree.
    #[serde(default)]
    pub returns_version_history: bool,
    /// Whether the plugin exports `discover`, i.e. whether it can back a subscription at all. Read
    /// before offering a source for subscription so an unusable source is excluded with a stated
    /// reason, rather than accepted and failing at its first scheduled check.
    #[serde(default)]
    pub exports_discover: bool,
    /// Which candidate fields this extension's `discover` actually writes, so the settings form offers
    /// filters only over fields that will be populated. Static analysis for the same reason
    /// `returns_version_history` is: a filter the UI could not offer until after a check had run would
    /// be unavailable at exactly the moment the user is setting the subscription up.
    #[serde(default)]
    pub candidate_fields: Vec<String>,
}

/// A plugin-authored error — mirrors `plugin-sdk.ts`'s `PluginError` field-for-field. `error_code`
/// doubles as an i18n lookup key (see that interface's own docs for the full naming convention);
/// `data` is its interpolation params.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PluginError {
    pub error_code: String,
    #[serde(default)]
    pub data:
        Option<std::collections::HashMap<String, lanrurugi_core::queue_error::PluginErrorValue>>,
    #[serde(default, deserialize_with = "lenient_settings_target")]
    pub settings: Option<PluginSettingsTarget>,
    /// 039: the login behind this call has expired; the host logs in again and retries once.
    #[serde(default)]
    pub relogin: bool,
}

/// A single cookie exactly as `plugin-sdk.ts`'s `LegacyCookie`/`plugins/legacy-globals.d.ts`
/// shapes it — round-tripped host-side between `exec_login`'s result and the next
/// `exec_metadata`/`exec_download`/`exec_script` call's `hostArgs.user_agent_cookies` (see
/// `lanrurugi-api::plugins::with_login_cookies`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
}

/// `execMetadata`'s return shape — mirrors `plugin-sdk.ts`'s `MetadataResult` field-for-field.
#[derive(Debug, Clone, Deserialize)]
pub struct MetadataResult {
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub error: Option<PluginError>,
}

/// `execLogin`'s return shape — mirrors `plugin-sdk.ts`'s `LoginResult` field-for-field. Only
/// `cookies`/`headers` are ever read by the host (`lanrurugi-api::plugins::with_login_cookies`).
#[derive(Debug, Clone, Deserialize)]
pub struct LoginResult {
    #[serde(default)]
    pub cookies: Option<Vec<PluginCookie>>,
    /// Header/token-based credentials (e.g. `Authorization`) — the only way a login plugin that
    /// authenticates via a header rather than a cookie can pass that credential to a downstream
    /// metadata/download call at all (issue #78/#93: `plugins/login/nhentai.ts`'s API-Key
    /// `Authorization` header used to have no way to cross this boundary before this field
    /// existed).
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    pub error: Option<PluginError>,
}

/// One archive's `id`/`tags`, as passed into or returned from a `"script"`-type plugin — mirrors
/// `plugin-sdk.ts`'s `ScriptArchiveTags` field-for-field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptArchiveTags {
    pub id: String,
    pub tags: String,
}

/// `runScript`'s return shape — mirrors `plugin-sdk.ts`'s `ScriptResult` field-for-field. A
/// deliberately loose bag of fields (see that interface's own docs for why): each real script
/// plugin only ever populates the subset it needs.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScriptResult {
    #[serde(default)]
    pub total: Option<u32>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub error: Option<PluginError>,
    #[serde(default)]
    pub modified: Option<u32>,
    #[serde(default)]
    pub updates: Option<Vec<ScriptArchiveTags>>,
    #[serde(default)]
    pub categories_to_create: Option<Vec<ScriptCategoryToCreate>>,
    #[serde(default)]
    pub delete_old_categories: Option<bool>,
    #[serde(default)]
    pub elapsed_ms: Option<f64>,
}

/// One static Category `runScript`'s result asks the host to create — mirrors `plugin-sdk.ts`'s
/// `ScriptResult.categories_to_create` element shape field-for-field.
#[derive(Debug, Clone, Deserialize)]
pub struct ScriptCategoryToCreate {
    pub name: String,
    pub archive_ids: Vec<String>,
}

/// One `downloads[]` entry as `execDownload` returns it — mirrors `plugin-sdk.ts`'s
/// `DownloadRequest` and `contracts/plugin-download-protocol.md`'s wire shape field-for-field.
#[derive(Debug, Clone, Deserialize)]
pub struct DownloadRequest {
    pub url: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub headers: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub filename_hint: Option<String>,
}

/// `execDownload`'s full return shape — mirrors `plugin-sdk.ts`'s `DownloadResult` and
/// `contracts/plugin-download-protocol.md`'s extended `DownloadResult`. Exactly one of
/// `downloads`/`file_path`/`error` is expected to be present.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DownloadResult {
    #[serde(default)]
    pub downloads: Option<Vec<DownloadRequest>>,
    #[serde(default)]
    pub file_path: Option<String>,
    /// Every revision of this download's series the plugin's site exposes, each already normalized
    /// through the plugin's own `canonicalizeSource`. The plugin reaches no conclusion; the host
    /// compares this against its own catalogue (`download_manager::version_history`).
    #[serde(default)]
    pub version_history: Option<Vec<VersionHistoryEntry>>,
    #[serde(default)]
    pub error: Option<PluginError>,
    /// 039: links for other download plugins, one queue item per entry.
    #[serde(default)]
    pub handoff: Option<Vec<HandoffItem>>,
    /// 039: choices to make before anything is handed off.
    #[serde(default)]
    pub options: Option<HandoffOptions>,
}

/// One entry of [`DownloadResult::handoff`] (SDK `HandoffItem`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffItem {
    pub key: String,
    pub label: String,
    pub source: String,
    pub parts: Vec<HandoffPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// One file of a [`HandoffItem`] (SDK `HandoffPart`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffPart {
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// [`DownloadResult::options`] (SDK `HandoffOptions`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffOptions {
    pub title: String,
    pub sources: Vec<HandoffSource>,
    pub items: Vec<HandoffOptionItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffSource {
    pub id: String,
    pub name: String,
    /// Any one of this source's links: which plugin handles the source is read from it.
    pub sample_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffOptionItem {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volumes: Option<VolumeRange>,
    #[serde(default)]
    pub variant: bool,
    pub sources: std::collections::BTreeMap<String, HandoffOptionCell>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct VolumeRange {
    pub from: u32,
    pub to: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandoffOptionCell {
    #[serde(default = "one_part")]
    pub parts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

fn one_part() -> u32 {
    1
}

/// A login plugin's `testLogin` answer (SDK `TestLoginResult`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TestLoginResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<TestLoginDetail>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TestLoginDetail {
    pub label: String,
    pub value: String,
}

/// A download plugin's `checkRevisions` answer for one asked source (SDK `RevisionCheck`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RevisionCheck {
    pub source: String,
    /// The site's newest revision; `None` when the asked source already is the newest.
    #[serde(default)]
    pub newest: Option<String>,
    #[serde(default)]
    pub newest_posted_at: Option<String>,
    #[serde(default)]
    pub newest_title: Option<String>,
    /// The site could not answer for this source; never read as "up to date".
    #[serde(default)]
    pub error: Option<String>,
    /// Whether the site knows another revision of this work (older or newer); `None` when the
    /// plugin does not say (SDK 2.5.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_other_revisions: Option<bool>,
    /// The whole chain, when asked `with_history` (SDK 2.5.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_history: Option<Vec<VersionHistoryEntry>>,
}

/// `checkRevisions`'s whole reply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CheckRevisionsResult {
    #[serde(default)]
    pub results: Vec<RevisionCheck>,
}

/// One node of a [`DownloadResult::version_history`] chain — mirrors `plugin-sdk.ts`'s
/// `VersionHistoryEntry` field-for-field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionHistoryEntry {
    pub source: String,
    /// ISO 8601, as the plugin converted it from whatever its site reports natively.
    pub posted_at: String,
}
