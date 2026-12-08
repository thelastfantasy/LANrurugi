//! `settings` endpoint group — additive, no legacy REST contract equivalent (legacy's `/config`
//! page is a server-rendered HTML form posting back to itself, verified via
//! `~/LANraragi/public/js/mod/server.js::saveFormData`, not part of `tools/openapi.yaml`).
//!
//! Backed by the **same** `LRR_CONFIG` hash on the config logical DB that legacy itself reads and
//! writes (`Model/Config.pm::get_redis_conf`), so a value already set through legacy's own
//! settings page (e.g. `theme`) is read correctly here with zero migration step (Principle I),
//! and a value written here is equally visible to a legacy instance sharing the same Redis.
//!
//! `password` is deliberately excluded from the generic get/put here — it needs bcrypt hashing on
//! the way in (see [`change_password`]) and must never be echoed back out in plaintext-hash form
//! to a settings-page GET, so it gets its own dedicated endpoint instead.

use std::collections::HashMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::password;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::common::error;
use crate::AppState;
use lanrurugi_storage::keys::CONFIG_KEY;

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_secs() as i64
}

/// `NUMBER_FIELDS`' own defaults, re-exported so other modules' fallbacks (when a value is missing
/// from `LRR_CONFIG` entirely, e.g. a fresh install before the Settings page's own defaulting
/// logic below has ever run) can't drift out of sync with the one true default declared here.
pub(crate) const DEFAULT_PAGE_SIZE: i64 = 100;
/// Reader resize trigger: pages over this many KB get downscaled/re-encoded to WebP (1.5 MB —
/// large enough that normal manga pages pass through untouched, small enough that a
/// multi-megabyte PNG/webtoon strip still gets compressed for the reader).
pub(crate) const DEFAULT_SIZE_THRESHOLD: i64 = 1536;
pub(crate) const DEFAULT_READER_QUALITY: i64 = 85;
/// See `NUMBER_FIELDS`' own entry for what this bounds.
pub(crate) const DEFAULT_QUEUE_RETENTION_DAYS: i64 = 30;
/// How long a work skipped from the approval list keeps its "skipped" record. Only the label and
/// the history row go: the work stays seen, so a later check still does not offer it again.
pub(crate) const DEFAULT_SKIPPED_RETENTION_DAYS: i64 = 30;
pub(crate) const DEFAULT_WEBP_QUALITY: i64 = 85;
/// specs/019: how long a recycled archive stays recoverable. `0` means "keep forever".
pub(crate) const DEFAULT_RECYCLE_RETENTION_DAYS: i64 = 30;
/// specs/019: the recycle bin's total size cap in GiB. `0` means "unlimited", which is the
/// default — the retention window is the bound until an operator opts into a cap. GiB rather than
/// MiB so the smallest meaningful cap is 1 GiB instead of a one-megabyte foot-gun.
pub(crate) const DEFAULT_RECYCLE_MAX_SIZE_GB: i64 = 0;
/// specs/028: how long a deletion-journal entry stays restorable. `0` turns the journal off
/// (nothing recorded, and the sweep clears what an earlier setting left behind).
pub(crate) const DEFAULT_DELETION_JOURNAL_DAYS: i64 = 30;
/// specs/028: a clean that plans to delete `> deletion_guard_min` records *and* at least this
/// percentage of the library is refused unless the request repeats it with `force=1`.
pub(crate) const DEFAULT_DELETION_GUARD_PERCENT: i64 = 25;
pub(crate) const DEFAULT_DELETION_GUARD_MIN: i64 = 50;
/// specs/028: automatic snapshot retention.
pub(crate) const DEFAULT_SNAPSHOT_DAILY_KEEP: i64 = 7;
pub(crate) const DEFAULT_SNAPSHOT_WEEK_KEEP: i64 = 4;
/// Full Redis backups kept **per schedule**. Three is the shipped default: enough to cover "I broke
/// it yesterday and noticed today", which is the case the safety net exists for. Each schedule gets
/// its own budget, so adding a second plan does not evict the first one's history.
pub(crate) const DEFAULT_SNAPSHOT_FULL_KEEP: i64 = 3;
/// specs/028 follow-up: the automatic snapshot schedule. On by default (a deployment that never
/// touches these fields keeps the behaviour the feature shipped with), fired by a crontab
/// expression evaluated in the server's local timezone.
pub(crate) const DEFAULT_SNAPSHOT_SCHEDULE_ENABLED: bool = true;
/// Monday 03:00:00 — quiet hours, and the one full backup a week a production-sized library wants
/// unless the operator asks for more.
pub(crate) const DEFAULT_SNAPSHOT_CRON: &str = crate::snapshots::cron::DEFAULT_CRON;
/// Which preset the settings UI should highlight. Only an echo for the UI: the expression itself is
/// authoritative, so a hand-edited `snapshot_cron` in Redis still schedules what it says.
pub(crate) const DEFAULT_SNAPSHOT_CRON_PRESET: &str = "weekly";
/// The scheduled snapshots themselves: a JSON array of
/// `{id, label, enabled, preset, cron}`. Empty means "never configured", which the scheduler
/// resolves to one default schedule built from the three legacy single-schedule keys.
/// A fresh install ships one enabled plan: every Sunday at 03:00 **in the instance's own
/// timezone** (`read_timezone`), not UTC — a schedule is only meaningful as local wall-clock time.
pub(crate) const DEFAULT_SNAPSHOT_SCHEDULES: &str =
    r#"[{"id":"plan-1","label":"","enabled":true,"preset":"weekly","cron":"0 0 3 * * 0 *"}]"#;
/// How many scheduled snapshots the UI may configure. Every enabled one takes a full Redis backup
/// on its own cadence, and each keeps its own `FULL_BACKUP_KEEP` files.
pub(crate) const MAX_SNAPSHOT_SCHEDULES: usize = 10;

pub fn router() -> Router<AppState> {
    // `/settings/password` ("账号安全类" danger) — no API token, admin-role or not, may change the
    // admin password; only a real session cookie can. Enforced by `require_api_key` itself
    // (issue #91's `route_policy.csv` `deny` rule for `token_admin`/`token_guest` against this
    // exact route) — see `procedure.rs`'s own module docs for why this used to be a separate
    // `route_layer`-gated sub-router and no longer is. `PUT /settings` itself stays outside this
    // rule — see that handler's own docs for why its dangerous fields need a narrower, field-level
    // check instead.
    Router::new()
        .route("/settings", get(get_settings).put(put_settings))
        .route("/settings/library-status", get(library_status))
        .route("/settings/password", post(change_password))
}

/// Deliberately separate from [`router`] and exposed via the unified `/api` router in
/// `lanrurugi-server`'s `build_app` (same pattern as `lanrurugi_api::login::router()`) — the
/// Login page needs the saved theme to render itself correctly, but it runs before any session
/// exists, so `route_policy.csv` allows `anonymous`/`guest_visitor` to this route while the rest
/// of `/settings` stays auth-gated. Exposes only `theme`, not the full settings payload (which
/// includes things like `apikey`).
pub fn public_router() -> Router<AppState> {
    Router::new().route("/theme", get(get_theme))
}

/// Every legacy theme filename this app ships CSS for (`apps/frontend/public/legacy/themes/`),
/// mirroring the frontend's own `theme.ts::THEMES` list — the one other place this exact set is
/// declared (that file can't be imported from Rust, so the two must be kept in sync by hand). Used
/// only by `fetch_theme_for_html_injection` below — plain `fetch_theme`/`get_theme` deliberately
/// stay permissive (any string round-trips through `/settings`/`/theme`, matching every other
/// generic settings field), since a value the *React* Login page consumes and renders through
/// ordinary JSX has no injection surface of its own to defend.
const KNOWN_THEME_FILES: &[&str] = &[
    "modern.css",
    "modern_red.css",
    "modern_clear.css",
    "g.css",
    "ex.css",
];

/// Raw `theme` field lookup, no validation — `None` only on an actual failure to reach Redis or
/// read the field (connection pool exhausted, command error, etc.), never on the *value* found.
async fn fetch_theme(state: &AppState) -> Option<String> {
    let mut conn = state.redis.config.get().await.ok()?;
    let theme: Option<String> = conn.hget(CONFIG_KEY, "theme").await.ok()?;
    Some(theme.unwrap_or_else(|| "modern.css".to_string()))
}

/// Same shape as [`fetch_theme`], for the guest-only `guest_theme` field (see its own doc in
/// [`STRING_FIELDS`]).
async fn fetch_guest_theme(state: &AppState) -> Option<String> {
    let mut conn = state.redis.config.get().await.ok()?;
    let theme: Option<String> = conn.hget(CONFIG_KEY, "guest_theme").await.ok()?;
    Some(theme.unwrap_or_else(|| "ex.css".to_string()))
}

/// Used by `lanrurugi-server`'s own `serve_index` handler (the `index.html`-serving SPA fallback),
/// which substitutes this value directly into that file's inline anti-flash-of-default-theme
/// `<script>` body via a plain string replace — not an HTML/JS-aware templating step — so an
/// unconstrained value would be a real reflected-script-injection vector for anyone able to write
/// an arbitrary string to `LRR_CONFIG`'s `theme` field. `PUT /settings` itself now also validates
/// `theme` against this exact same `KNOWN_THEME_FILES` list before ever writing it (issue #65's
/// `validate_setting_field`), so this filter here is defense-in-depth against a value written some
/// other way (directly in Redis, a legacy instance sharing the same database, etc.) rather than the
/// only thing standing between a bad value and this `<script>` tag. `None` whenever `fetch_theme`
/// itself fails *or* the stored value isn't recognized — both already mean "fall back to
/// `serve_index`'s own built-in default", so this doesn't distinguish them either. `path` is the
/// SPA route being served; `/login` bypasses the guest-eligible branch and always reads the admin
/// theme, so the password screen never flashes/settles on the guest theme.
pub async fn fetch_theme_for_html_injection(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    path: &str,
) -> Option<String> {
    // The Login page is an admin surface, not a guest browsing surface — it should never flash or
    // settle on the guest theme, even when guest mode is on. Every other SPA route keeps the
    // existing guest-eligible behavior (`theme` = guest theme for an eligible guest request).
    let theme = if path == "/login" || path == "/login/" {
        fetch_theme(state).await
    } else if is_guest_eligible_request(state, headers).await {
        fetch_guest_theme(state).await
    } else {
        fetch_theme(state).await
    };
    theme.filter(|theme| KNOWN_THEME_FILES.contains(&theme.as_str()))
}

/// The site title (`htmltitle`), HTML-escaped for `serve_index` to put in `index.html`'s `<title>`
/// before any script runs — so a page whose app fails to start still shows the configured name.
/// `None` on a Redis failure or an empty value, leaving the file's default.
pub async fn fetch_html_title_for_injection(state: &AppState) -> Option<String> {
    let mut conn = state.redis.config.get().await.ok()?;
    let title: Option<String> = conn.hget(CONFIG_KEY, "htmltitle").await.ok()?;
    let title = title?;
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    Some(escape_html(title))
}

/// Text made safe to place in HTML content or a quoted attribute.
pub fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            c => escaped.push(c),
        }
    }
    escaped
}

/// Raw `language` field lookup, same shape as [`fetch_theme`] — `None` only on an actual Redis
/// failure, defaulting to `"auto"` (matching `STRING_FIELDS`'s own default) whenever the field
/// itself was never set.
/// The configured direct download host, if any — see [`crate::direct_download`].
pub async fn direct_download_url(state: &AppState) -> Option<String> {
    let mut conn = state.redis.config.get().await.ok()?;
    let value: Option<String> = conn.hget(CONFIG_KEY, "direct_download_url").await.ok()?;
    let value = value?.trim().trim_end_matches('/').to_string();
    (!value.is_empty()).then_some(value)
}

/// The `language` setting: an ordered, comma-separated list of codes, or `auto`.
pub async fn fetch_language(state: &AppState) -> Option<String> {
    let mut conn = state.redis.config.get().await.ok()?;
    let language: Option<String> = conn.hget(CONFIG_KEY, "language").await.ok()?;
    Some(language.unwrap_or_else(|| "auto".to_string()))
}

/// issue #92: this response also carries `language` now, not just `theme` — `useApplyTheme`/
/// `useApplySettingsLanguage` (`apps/frontend/src/theme.ts`/`i18n/index.ts`) both used to read
/// their respective field off the full, auth-gated `GET /settings` (which 401s pre-login, since
/// that response also carries the API key and other genuinely secret fields that can't be made
/// public) — every page rendered before a session exists (the Login page's own bespoke
/// `usePublicTheme` fallback aside) hit that 401, and the *global* 401 handler in `client.ts`
/// force-navigates to `/login` on every single one regardless of whether the calling hook itself
/// already had a fallback ready, defeating issue #92's own "stay on the page, don't redirect"
/// requirement for anything rendered while logged out (the new 404 page very much included —
/// live-reported as a real double-navigation: the 404 content flashes, then `/login` anyway).
/// `theme`/`language` are the only two fields anything needs before a session exists, and neither
/// is remotely secret, so folding `language` into this already-public endpoint is simpler than
/// standing up a whole second public settings surface for one more field. The response also
/// carries `admin_theme` — always the administrator's own `theme`, regardless of guest-eligibility
/// — so the Login page can render with the admin theme even when guest mode is on and the guest
/// theme is a different one.
async fn get_theme(State(state): State<AppState>, headers: axum::http::HeaderMap) -> Response {
    let admin_theme = fetch_theme(&state).await;
    let theme = if is_guest_eligible_request(&state, &headers).await {
        fetch_guest_theme(&state).await
    } else {
        admin_theme.clone()
    };
    let language = fetch_language(&state).await;
    match (theme, admin_theme, language) {
        (Some(theme), Some(admin_theme), Some(language)) => {
            axum::Json(json!({ "theme": theme, "admin_theme": admin_theme, "language": language }))
                .into_response()
        }
        _ => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_theme",
            "failed to reach redis".to_string(),
        ),
    }
}

/// Mirrors `procedure::require_api_key`'s own "is this request eligible for `AuthMethod::
/// GuestVisitor`" branch (session invalid, `guestmode` on, at least one archive actually guest-
/// visible), but standalone — `GET /theme` sits in `public_router()` and, while it now passes
/// through the same unified `require_api_key` middleware, it is allowed for anonymous callers by
/// `route_policy.csv` (it must work with no session at all, e.g. on the Login page itself), so
/// this helper still cannot rely on an `AuthContext` being present. A request carrying *any* bearer
/// token is treated as non-guest without validating the token itself: a soon-to-be-authenticated
/// client asking "what theme should I render right now" should see the admin theme it's about to
/// actually use, not flicker through the guest one first, and an invalid token is about to 401 on
/// its very next real request regardless of what this endpoint answers.
async fn is_guest_eligible_request(state: &AppState, headers: &axum::http::HeaderMap) -> bool {
    if headers.contains_key(axum::http::header::AUTHORIZATION) {
        return false;
    }
    let cfg = match crate::auth::load(state).await {
        Ok(cfg) => cfg,
        Err(_) => return false,
    };
    if crate::auth::session_is_live(state, &cfg, headers).await {
        return false;
    }
    if !cfg.guest_mode_enabled {
        return false;
    }
    crate::search::guest_has_any_visible_archive(state)
        .await
        .unwrap_or(false)
}

/// Reads `LRR_CONFIG`'s `newbadgemode` (see that field's own doc in [`STRING_FIELDS`]),
/// defaulting to `until_opened` when unset — the one mode that matches legacy's own behavior, so
/// a fresh/legacy-shared Redis starts with the exact badge semantics legacy has.
/// How many days a finished download-queue entry is kept. `0` means it is kept indefinitely; the
/// default is [`DEFAULT_QUEUE_RETENTION_DAYS`]. Read by the subscription scheduler's hourly sweep.
pub(crate) async fn read_queue_retention_days(state: &AppState) -> i64 {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "download_queue_retention_days")
            .await
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(DEFAULT_QUEUE_RETENTION_DAYS),
        Err(_) => DEFAULT_QUEUE_RETENTION_DAYS,
    }
}

/// How many days a skip record is kept; `0` keeps them indefinitely. Read by the same hourly sweep.
pub(crate) async fn read_skipped_retention_days(state: &AppState) -> i64 {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "skipped_retention_days")
            .await
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(DEFAULT_SKIPPED_RETENTION_DAYS),
        Err(_) => DEFAULT_SKIPPED_RETENTION_DAYS,
    }
}

/// One numeric `LRR_CONFIG` field, with the declared default when it was never written or is
/// unparsable. specs/028's four settings all come through here rather than each repeating the
/// pattern.
async fn read_number(state: &AppState, key: &str, default: i64) -> i64 {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, key)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(default),
        Err(_) => default,
    }
}

/// A string setting, with `default` for a field that was never written (and for one stored as
/// blank, which a truncated write or a cleared form can leave behind).
async fn read_string(state: &AppState, key: &str, default: &str) -> String {
    let stored = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, key)
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    match stored.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => value.to_string(),
        _ => default.to_string(),
    }
}

/// `read_number`'s boolean counterpart: an absent field means "never saved", not "off", so it takes
/// `default` rather than `false`.
async fn read_bool(state: &AppState, key: &str, default: bool) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, key)
            .await
            .ok()
            .flatten()
            .map(|v| v != "0")
            .unwrap_or(default),
        Err(_) => default,
    }
}

/// 035: whether guests' read events are recorded.
pub(crate) async fn read_guest_read_stats(state: &AppState) -> bool {
    read_bool(state, "guest_read_stats", false).await
}

/// specs/028: journal retention in days; `0` disables recording.
pub(crate) async fn read_deletion_journal_days(state: &AppState) -> i64 {
    read_number(
        state,
        "deletion_journal_days",
        DEFAULT_DELETION_JOURNAL_DAYS,
    )
    .await
}

/// specs/028: batch-deletion guard, in percent of the library and an absolute floor.
pub(crate) async fn read_deletion_guard_percent(state: &AppState) -> i64 {
    read_number(
        state,
        "deletion_guard_percent",
        DEFAULT_DELETION_GUARD_PERCENT,
    )
    .await
}

pub(crate) async fn read_deletion_guard_min(state: &AppState) -> i64 {
    read_number(state, "deletion_guard_min", DEFAULT_DELETION_GUARD_MIN).await
}

/// The IANA timezone the operator chose (`Asia/Tokyo`, `UTC`, …). Read live like every other
/// scheduling input; an unset, empty or unparseable value falls back to UTC, matching the search
/// side's own fallback (`lanrurugi_search::engine`).
pub async fn read_timezone(state: &AppState) -> chrono_tz::Tz {
    let stored = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "timezone")
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    let Some(name) = stored
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return chrono_tz::UTC;
    };
    match name.parse::<chrono_tz::Tz>() {
        Ok(tz) => {
            lanrurugi_core::display_timezone::set(tz.name());
            tz
        }
        Err(_) => {
            // A stored but unreadable value schedules snapshots at the wrong hour, so it is
            // reported rather than silently treated as "no timezone configured".
            tracing::warn!(timezone = %name, "stored timezone is not a valid IANA name; using UTC");
            chrono_tz::UTC
        }
    }
}

/// specs/028: how many daily / weekly snapshots the retention sweep keeps.
pub(crate) async fn read_snapshot_daily_keep(state: &AppState) -> i64 {
    read_number(state, "snapshot_daily_keep", DEFAULT_SNAPSHOT_DAILY_KEEP).await
}

pub(crate) async fn read_snapshot_week_keep(state: &AppState) -> i64 {
    read_number(state, "snapshot_week_keep", DEFAULT_SNAPSHOT_WEEK_KEEP).await
}

/// Full backups kept per schedule (`retention_plan`'s third budget).
pub(crate) async fn read_snapshot_full_keep(state: &AppState) -> i64 {
    read_number(state, "snapshot_full_keep", DEFAULT_SNAPSHOT_FULL_KEEP).await
}

/// specs/028 follow-up: the automatic snapshot schedule — the master switch, the crontab
/// expression and the UI's preset echo. All three are read live on every scheduler tick, so a saved
/// change applies on the next tick rather than at the next restart.
pub(crate) async fn read_snapshot_schedule_enabled(state: &AppState) -> bool {
    read_bool(
        state,
        "snapshot_schedule_enabled",
        DEFAULT_SNAPSHOT_SCHEDULE_ENABLED,
    )
    .await
}

/// The crontab expression (`秒 分 时 日 月 星期 [年]`). Validation happens on write; a stored value
/// that no longer parses is handled by the scheduler (warn + default) rather than here.
pub(crate) async fn read_snapshot_cron(state: &AppState) -> String {
    read_string(state, "snapshot_cron", DEFAULT_SNAPSHOT_CRON).await
}

/// The scheduled snapshots as stored (a JSON array), or the empty string when never configured.
pub(crate) async fn read_snapshot_schedules(state: &AppState) -> String {
    read_string(state, "snapshot_schedules", DEFAULT_SNAPSHOT_SCHEDULES).await
}

/// Which preset button the settings UI should show as selected (`hourly` / `daily` / `weekly` /
/// `monthly` / `custom`). Purely an echo — never used to compute a schedule.
pub(crate) async fn read_snapshot_cron_preset(state: &AppState) -> String {
    read_string(state, "snapshot_cron_preset", DEFAULT_SNAPSHOT_CRON_PRESET).await
}

/// Which release line the update check follows. An explicit setting wins; otherwise the track the
/// artifact was *built* for (`docker pull …:beta` gets beta updates without any configuration).
/// Anything unset or unrecognised falls back to `stable`: a corrupted field must not silently put a
/// deployment on the beta track.
pub(crate) async fn read_release_track(state: &AppState) -> String {
    let stored = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "release_track")
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    match stored.as_deref() {
        Some("beta") => "beta".to_string(),
        Some("stable") => "stable".to_string(),
        _ => crate::version::build_track().to_string(),
    }
}

/// The default `source_equivalences` value: e-hentai's two front ends. Both names are read from
/// [`parse_source_equivalences`] at request time, never only here, so an unset field behaves the
/// same through every entry point.
pub(crate) const DEFAULT_SOURCE_EQUIVALENCES: &str = "e-hentai.org, exhentai.org";

/// Parses `source_equivalences` into the groups the search engine matches against: one group per
/// line, one `host` or `*.domain` pattern per comma-separated member. Blank lines are ignored; a
/// malformed pattern, a line with fewer than two members, or a duplicate member within a line is an
/// error rather than being silently dropped (a typo must not quietly narrow the equivalence).
pub(crate) fn parse_source_equivalences(raw: &str) -> Result<Vec<Vec<String>>, String> {
    let mut groups: Vec<Vec<String>> = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let mut group: Vec<String> = Vec::new();
        for entry in line
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            let host = entry.to_ascii_lowercase();
            if !is_valid_source_host_pattern(&host) {
                return Err(format!(
                    "line {} contains an invalid host pattern {entry:?} (expected `host` or `*.host`).",
                    index + 1
                ));
            }
            if group.contains(&host) {
                return Err(format!(
                    "line {} lists {entry:?} more than once.",
                    index + 1
                ));
            }
            group.push(host);
        }
        if group.is_empty() {
            continue;
        }
        if group.len() < 2 {
            return Err(format!(
                "line {} needs at least two host patterns to describe an equivalence.",
                index + 1
            ));
        }
        groups.push(group);
    }
    Ok(groups)
}

fn is_valid_source_host_pattern(host: &str) -> bool {
    let host = host.strip_prefix("*.").unwrap_or(host);
    if host.is_empty() || host.len() > 253 || !host.contains('.') {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

/// Reads the configured `source_equivalences` groups for a search request, falling back to the
/// default pair when the field is unset *or* malformed — a bad stored value must not make every
/// `source:` search match nothing.
pub(crate) async fn read_source_equivalences(state: &AppState) -> Vec<Vec<String>> {
    let raw = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "source_equivalences")
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    raw.as_deref()
        .and_then(|raw| parse_source_equivalences(raw).ok())
        .unwrap_or_else(lanrurugi_search::engine::default_source_equivalences)
}

pub(crate) async fn read_new_badge_mode(state: &AppState) -> String {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "newbadgemode")
            .await
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "until_opened".to_string()),
        Err(_) => "until_opened".to_string(),
    }
}

/// Whether the native "Subfolders to Tankoubons" maintenance feature is enabled.
/// Defaults to `true`; when disabled, `scripts::subfolders_to_tankoubons` returns an empty,
/// non-destructive no-op.
pub(crate) async fn read_subfolders_to_tankoubons_enabled(state: &AppState) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "subfolders_to_tankoubons")
            .await
            .ok()
            .flatten()
            .map(|v| v != "0")
            .unwrap_or(true),
        Err(_) => true,
    }
}

/// Whether the archive-split-suggestion feature is enabled. Defaults to `true`; the UI disables
/// the switch when no LLM key is configured.
pub(crate) async fn read_archive_split_suggestions_enabled(state: &AppState) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "archive_split_suggestions_enabled")
            .await
            .ok()
            .flatten()
            .map(|v| v != "0")
            .unwrap_or(true),
        Err(_) => true,
    }
}

/// Whether a successful manual split should delete the original archive/record. Defaults to `false`.
pub(crate) async fn read_archive_split_delete_original_enabled(state: &AppState) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "archive_split_delete_original_enabled")
            .await
            .ok()
            .flatten()
            .map(|v| v != "0")
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// 027 FR-014: strict read-back verification when copying into the library. Defaults to `false`.
pub(crate) async fn read_ingest_strict_verify(state: &AppState) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "ingest_strict_verify")
            .await
            .ok()
            .flatten()
            .is_some_and(|v| v != "0"),
        Err(_) => false,
    }
}

/// #332: whether image work is held to the low-memory tier whatever the memory budget says (see
/// `memory_mode`).
pub(crate) async fn read_force_low_memory(state: &AppState) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "force_low_memory")
            .await
            .ok()
            .flatten()
            .is_some_and(|v| v != "0"),
        Err(_) => false,
    }
}

/// issue #97: whether placing a stamp on a not-yet-bookmarked page should also bookmark it —
/// read by `stamps.rs::add_stamp`. Same shape as [`read_new_badge_mode`] above.
pub(crate) async fn read_stamp_autobookmark(state: &AppState) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "stampautobookmark")
            .await
            .ok()
            .flatten()
            .map(|v| v != "0")
            .unwrap_or(true),
        Err(_) => true,
    }
}

/// issue #97: whether removing the last stamp on a page should also remove that page's bookmark
/// — read by `stamps.rs::delete_stamp`. Only meaningful when [`read_stamp_autobookmark`] is also
/// true, but kept as an independent field/read rather than nested inside it, matching how the
/// frontend also treats them as two independently-toggleable settings (the sub-option is just
/// disabled, not hidden, when the parent is off).
pub(crate) async fn read_stamp_autounbookmark(state: &AppState) -> bool {
    match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "stampautounbookmark")
            .await
            .ok()
            .flatten()
            .map(|v| v != "0")
            .unwrap_or(true),
        Err(_) => true,
    }
}

/// `(field, default)` pairs for every `LRR_CONFIG` value the Settings page's Global/Security/
/// Files/Tags sections read or write, verified against `Model/Config.pm`'s `get_redis_conf`
/// calls. Excludes `password` (see module docs) and `theme` (already had its own default before
/// this table existed, kept as a named constant below for that reason).
const STRING_FIELDS: &[(&str, &str)] = &[
    // Where browser downloads (archive zips, tankoubon zips) should be fetched from when the
    // site itself sits behind a proxy: a host name that does not go through it. Empty keeps them
    // on the site's own origin. See `direct_download`.
    ("direct_download_url", ""),
    ("theme", "modern.css"),
    // 007-guest-restricted-access follow-up: the theme an unauthenticated `guest_visitor` sees,
    // independent of whatever theme the admin has picked for their own session — `get_theme`
    // resolves which of the two to serve based on whether the current request is actually guest-
    // eligible (`crate::auth::session_is_valid` + `guestmode` + `guest_has_any_visible_archive`),
    // not on the client's own say-so. Defaults to Sad Panda (`ex.css`), not the admin default —
    // deliberately a different visual identity so a guest browsing session is never confusable
    // with an admin one at a glance.
    ("guest_theme", "ex.css"),
    // Cross-origin login handoff (single-backend mini-SSO). `trusted_origins` is the symmetric
    // equivalence group: any listed origin can be the login source for any other; loopback
    // aliases are recognized automatically. Auth cookies are always host-only; the former
    // `cookie_domain` field is only read to expire cookies it once widened (`auth::load`).
    ("trusted_origins", ""),
    // Which network interface plugin traffic leaves through: empty means the kernel's own routing,
    // a name (`tun0`) means the VPN. Covers every plugin request — metadata lookups, logins and the
    // file download itself — because a site that refuses the host's address refuses all three.
    ("plugin_bind_interface", ""),
    // An ordered preference list, comma-separated (`"zh,ja,en"`), not a single choice: the interface
    // takes the first language it has translations for, and a work's title takes the first its source
    // supplied. `"auto"` keeps deferring to the browser. Stored in the existing field rather than a
    // new one so a value written before this was a list still reads correctly — one language is just
    // a list of length one.
    ("language", "auto"),
    ("htmltitle", "LANrurugi"),
    // Which release line the update check follows: `stable` (the default) or `beta`. A string in the
    // existing config hash rather than a new key, same reasoning as `language` above — one place
    // (`STRING_FIELDS`) declares a field, and an older deployment simply reads the default.
    ("release_track", "stable"),
    ("excludednamespaces", "source, date_added"),
    // Hosts that `source:` searches treat as the same site, so the same gallery is findable by
    // whichever front-end domain a user has at hand. Blank-line-separated groups, comma-separated
    // members; a member is a literal host or `*.domain` (any subdomain of it, not the apex). The
    // default pairs e-hentai's two front ends, which index the same galleries under different
    // hostnames. See `lanrurugi_search::engine::tag_index_variants`.
    ("source_equivalences", DEFAULT_SOURCE_EQUIVALENCES),
    // IANA timezone identifier (e.g. `"Asia/Tokyo"`, `"UTC"` — anything `chrono_tz` accepts),
    // used by date display/search-range math (see `lanrurugi_search::engine`'s `date_added`
    // date-range handling) so that "the day an archive was added" is unambiguous regardless of
    // where the server happens to be deployed or which timezone the *viewer's* browser is in.
    // Defaults to UTC (timezone-independent) — a single admin-configured value shared across all
    // viewers, not per-user: two users looking at the same tag see the same `yyyy-mm-dd` string,
    // matching the same date-range a search by that string would resolve to.
    ("timezone", "UTC"),
    ("tagrules", "-already uploaded;-forbidden content;-incomplete;-ongoing;-complete;-various;-digital;-translated;-russian;-chinese;-portuguese;-french;-spanish;-italian;-vietnamese;-german;-indonesian"),
    // When an archive's "new" badge disappears: `until_opened` (cleared the moment the reader
    // loads — legacy's own behavior), `until_finished` (cleared only once the archive is read to
    // its last page), or a time window `3d`/`7d`/`10d` (cleared N days after `date_added`,
    // regardless of whether it was ever opened). Consumed by `archives::effective_isnew` (badge
    // display) and `lanrurugi_search::engine`'s `newonly` filter so both stay consistent.
    ("newbadgemode", "until_opened"),
    // Reader recommendation-cache precision (`low`/`medium`/`high` — see
    // `recommend_precompute::RecommendPrecision`) — how many candidates
    // `recommend_precompute.rs`'s background rebuild keeps per archive's cached Top-N similar-
    // archive list. Changing this bumps `LANRURUGI_RECOMMEND_META`'s `rebuild_generation` and
    // queues a full rebuild job (see the side-effect branch in `put_settings` below) since a
    // tier change can't be applied retroactively by the incremental one-way backfill alone.
    ("recommendprecision", "medium"),
    // specs/028 follow-up: the scheduled snapshots — a JSON array of
    // `{id, label, enabled, preset, cron}`, each cron a crontab expression
    // (`秒 分 时 日 月 星期 [年]`) evaluated in the app's `timezone` setting. Validated on write, so
    // a bad expression is a 400 naming the offending segment rather than a schedule that silently
    // never fires. The pre-multi-schedule `snapshot_cron` / `snapshot_cron_preset` /
    // `snapshot_schedule_enabled` fields are still *read* as the fallback when this is empty.
    ("snapshot_schedules", DEFAULT_SNAPSHOT_SCHEDULES),
];

/// `STRING_FIELDS`' own `tagrules` default, exposed for `plugins.rs::get_computed_tagrules` to
/// fall back to when the field has never been written to Redis at all — kept as a lookup over the
/// single source of truth above rather than a second copy of the literal string.
pub fn default_tagrules() -> &'static str {
    STRING_FIELDS
        .iter()
        .find(|(key, _)| *key == "tagrules")
        .map(|(_, default)| *default)
        .expect("\"tagrules\" is a real STRING_FIELDS entry")
}

/// `BOOL_FIELDS`' declared default for one key.
fn default_bool(key: &str) -> bool {
    BOOL_FIELDS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, default)| *default)
        .expect("key is a real BOOL_FIELDS entry")
}

/// A boolean read straight from `LRR_CONFIG`, for call sites that skip the settings surface
/// (`serve_page`'s resize switch, `/api/info`'s `server_resizes_images`).
///
/// A field that was never written means "never saved", not "off": it takes the declared default,
/// which is the same value the Settings page renders. Reading it as `false` made a fresh install
/// serve every page unoptimized while its Settings page said resizing was on.
pub fn stored_bool(key: &str, raw: Option<&str>) -> bool {
    raw.map_or_else(|| default_bool(key), |value| value != "0")
}

const NUMBER_FIELDS: &[(&str, i64)] = &[
    ("pagesize", DEFAULT_PAGE_SIZE),
    ("tempmaxsize", 500),
    ("sizethreshold", DEFAULT_SIZE_THRESHOLD),
    ("readerquality", DEFAULT_READER_QUALITY),
    ("webpquality", DEFAULT_WEBP_QUALITY),
    // Issue #44 — the SPA login's JWT access-token / refresh-token lifetimes
    // (`lanrurugi_core::session`, `lanrurugi_api::auth::LiveAuthConfig::load`). The one true
    // default for each lives on `lanrurugi_core::session` itself (not duplicated here as a
    // literal) since that's also where the fallback used when the field is entirely absent from
    // `LRR_CONFIG` lives.
    (
        "access_token_lifetime_secs",
        lanrurugi_core::session::DEFAULT_ACCESS_TOKEN_LIFETIME_SECS as i64,
    ),
    // Optional hard cap on a session's total age; `0` (the default) means none, so a session lives
    // as long as it is used at least once per `refresh_token_idle_lifetime_secs`.
    (
        "refresh_token_lifetime_secs",
        lanrurugi_core::session::DEFAULT_REFRESH_TOKEN_LIFETIME_SECS as i64,
    ),
    (
        "refresh_token_idle_lifetime_secs",
        lanrurugi_core::session::DEFAULT_REFRESH_TOKEN_IDLE_LIFETIME_SECS as i64,
    ),
    (
        "max_login_devices",
        lanrurugi_core::session::DEFAULT_MAX_LOGIN_DEVICES as i64,
    ),
    // Finished download-queue entries older than this are swept away by the subscription scheduler.
    // A queue that never forgets anything grows for as long as the server runs, and its rows are a
    // record of what happened rather than anything the library needs — the archive itself is either
    // in the library or it is not. `0` means "keep them all" for anyone who wants the full log.
    (
        "download_queue_retention_days",
        DEFAULT_QUEUE_RETENTION_DAYS,
    ),
    // Skip records (the "skipped" label in the subscription history) older than this are swept by
    // the same scheduler. `0` keeps them all.
    ("skipped_retention_days", DEFAULT_SKIPPED_RETENTION_DAYS),
    // specs/019 — the recycle bin's two bounds, enforced by `recycle::sweep`.
    ("recycle_retention_days", DEFAULT_RECYCLE_RETENTION_DAYS),
    ("recycle_max_size_gb", DEFAULT_RECYCLE_MAX_SIZE_GB),
    // specs/028 — deletion safety net. The journal's own retention, the batch-delete guard
    // (`> N records` and `>= P% of the library`), and automatic snapshot retention. All read live
    // on every use, so a saved change applies without a restart.
    ("deletion_journal_days", DEFAULT_DELETION_JOURNAL_DAYS),
    ("deletion_guard_percent", DEFAULT_DELETION_GUARD_PERCENT),
    ("deletion_guard_min", DEFAULT_DELETION_GUARD_MIN),
    ("snapshot_daily_keep", DEFAULT_SNAPSHOT_DAILY_KEEP),
    ("snapshot_week_keep", DEFAULT_SNAPSHOT_WEEK_KEEP),
    ("snapshot_full_keep", DEFAULT_SNAPSHOT_FULL_KEEP),
    // Log rotation (`lanrurugi_server::telemetry`): a category file rolls when it passes this many
    // megabytes, and only this many files are kept per category (the active one included). Read
    // once at startup and on every rollover decision, so a saved change applies without a restart.
    ("logmaxfilemb", 16),
    ("logmaxfiles", 3),
];

/// Settings that no longer exist. A save that still carries one (a page loaded before the upgrade)
/// skips it rather than failing whole, and startup removes its stored value
/// ([`drop_retired_fields`]). `usedateadded`: every archive carries a `date_added:`.
const RETIRED_FIELDS: &[&str] = &["usedateadded"];

/// Removes the stored values of [`RETIRED_FIELDS`] from `LRR_CONFIG`.
pub async fn drop_retired_fields(state: &AppState) {
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn.hdel(CONFIG_KEY, RETIRED_FIELDS).await;
    }
}

const BOOL_FIELDS: &[(&str, bool)] = &[
    // 007-guest-restricted-access: the site-wide guest-mode master switch. On its own it grants
    // nothing — `procedure::require_api_key`'s guest-eligibility branch also requires at least one
    // `Category.visible_to_guest` before treating an unauthenticated request as
    // `AuthMethod::GuestVisitor` (spec FR-005/FR-006). Replaces the removed `enablepass`/
    // `nofunmode` (password login is now unconditional, with no setting able to disable it) and
    // `devmode` (had zero server-side behavior of its own — see `main.rs`'s
    // `--disable-update-check` flag, which replaces the one real thing it controlled).
    ("guestmode", false),
    // Background scanning yields to interactive traffic (see `lanrurugi_core::activity` and
    // `full_scan`'s idle gate). On by default: an instance nobody configured should stay usable
    // while its first full scan runs. Off means "scan as fast as it can, whatever the UI feels like".
    ("idlescan", true),
    // Auto-start the cross-origin handoff when a trusted peer origin has no local session.
    ("sso_auto_redirect", true),
    ("enablecors", false),
    ("localprogress", false),
    ("authprogress", false),
    // Deliberate deviation from legacy, which stored "0": a fresh install converts pages for the
    // reader (`readerquality`, the client's preferred codec) instead of serving multi-megabyte
    // originals. An upgraded library therefore starts converting on demand — cached and capped by
    // `conversion_slots`, so it shows up as the first page turn being slower, not as a load spike.
    ("enableresize", true),
    ("enablewebp", true),
    // #332: hold image work to the low-memory tier on any machine. Off means the tier follows the
    // memory budget (`memory_mode`); applied on save, no restart.
    ("force_low_memory", false),
    // Use JPEG XL as the generated thumbnail format. JXL > WebP > JPEG for clients that advertise
    // JXL, with on-demand fallback generation for clients that do not; animated sources still use
    // animated WebP when re-encoding. Defaults on to match the intended format priority.
    ("jxlthumbpages", true),
    ("replacedupe", false),
    ("tagruleson", true),
    // `Model/Config.pm::use_lastmodified`: where a new archive's `date_added:` comes from (file time
    // or now), in `lanrurugi_scanner::pipeline::catalogue_new_archive` and
    // `plugins/metadata/dateadded.ts`. Legacy's `enable_dateadded` switch is gone: every archive
    // carries one.
    ("usedatemodified", false),
    // issue #97: placing a stamp on a page auto-bookmarks it; removing a page's last remaining
    // stamp auto-removes that page's bookmark (only when both this and `stampautounbookmark` are
    // on — see `stamps.rs::add_stamp`/`delete_stamp`). Both default to `true`.
    ("stampautobookmark", true),
    ("stampautounbookmark", true),
    // `Model/Config.pm::can_replacetitles` — gates whether a metadata plugin's returned `title`
    // is actually applied to an archive (vs. only its tags/summary). Rendered on the Plugins page
    // itself (`~/LANraragi/templates/plugins.html.tt2:84-91`), not the Settings page, even though
    // it's stored in the same `LRR_CONFIG` hash — `Controller/Plugins.pm:31,101-102` reads/writes
    // it directly rather than going through `Config.pm`'s settings-page field list.
    ("replacetitles", true),
    // "Subfolders to Tankoubons" master switch. Defaults to on so users get the new maintenance
    // capability immediately; turning it off disables the endpoint/button while leaving the actual
    // grouping action non-destructive. Having a DeepSeek key configured further enables the
    // best-effort LLM naming/author-tag enrichment.
    ("subfolders_to_tankoubons", true),
    // Archive split suggestions. Defaults to on; the UI disables the parent switch when no
    // DeepSeek/LLM key is configured because the feature cannot generate suggestions without it.
    ("archive_split_suggestions_enabled", true),
    // Whether a successful manual split deletes the original archive/record. Defaults to false:
    // by default keep the original and also create the split ZIPs.
    ("archive_split_delete_original_enabled", false),
    // 027 FR-014: read every block copied into the library back past the cache and compare. Only
    // useful when the library is a network mount; on local ZFS it cannot reach the disk at all.
    ("ingest_strict_verify", false),
    // 035: record guests' reading statistics. Off by default: a guest's reading is theirs.
    ("guest_read_stats", false),
    // First-run wizard's own "handled, don't auto-open again" marker. Written by the wizard page
    // (`/welcome`) when the user finishes or skips it, never by the Settings page — the same
    // "stored in `LRR_CONFIG` but driven from a page other than Settings" precedent as
    // `replacetitles` above. Read by `login::status` to compute `first_run_wizard_pending`.
    ("first_run_wizard_done", false),
    // (The per-schedule `enabled` flag lives inside `snapshot_schedules`, above: each schedule
    // switches on and off on its own.)
];

/// Normalizes a configured/request origin to a `scheme://host:port` string with a known default
/// port, lowercased. Used by settings validation and the SSO bridge so `https://a.com` and
/// `https://a.com:443/` compare equal without accepting paths/query/fragments.
pub(crate) fn normalize_origin(value: &str) -> Option<String> {
    let parsed = url::Url::parse(value.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if parsed.path() != "/" && !parsed.path().is_empty() {
        return None;
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return None;
    }
    match parsed.port() {
        Some(port) => Some(format!("{}://{}:{}", parsed.scheme(), host, port)),
        None => Some(format!("{}://{}", parsed.scheme(), host)),
    }
}

/// Checks a single `PUT /settings` field against the `STRING_FIELDS`/`NUMBER_FIELDS`/
/// `BOOL_FIELDS` allowlist plus the `theme` field's own extra value check, returning the string
/// form to `HSET` into `LRR_CONFIG` on success or a caller-facing error message on failure. Pulled
/// out of `put_settings`'s write loop as a plain, `Redis`-free function so the field/value matrix
/// (unknown key, wrong JSON type, invalid `theme` value) can be unit-tested directly rather than
/// only reachable through a real HTTP request against a live Redis (issue #65).
/// One scheduled snapshot, as the settings JSON array carries it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SnapshotScheduleSetting {
    /// Filename-safe slug: it ends up in the snapshot's own name (`…-scheduled-<id>.rdb`).
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub preset: String,
    pub cron: String,
}

fn default_true() -> bool {
    true
}

/// Checks the whole array and rejects the first bad schedule by index, so the settings UI can point
/// at the row instead of failing the save with "invalid JSON somewhere".
fn validate_snapshot_schedules(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let items: Vec<SnapshotScheduleSetting> = serde_json::from_str(text).map_err(|e| {
        format!("Field \"snapshot_schedules\" is not a JSON array of schedules: {e}")
    })?;
    if items.len() > MAX_SNAPSHOT_SCHEDULES {
        return Err(format!(
            "Field \"snapshot_schedules\" holds {} schedules; at most {MAX_SNAPSHOT_SCHEDULES} are allowed.",
            items.len()
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let position = index + 1;
        let id = item.id.trim();
        if id.is_empty()
            || id.len() > 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!(
                "Schedule {position}: id must be 1-32 characters of a-z, 0-9 or '-', got \"{}\".",
                item.id
            ));
        }
        if !seen.insert(id.to_string()) {
            return Err(format!("Schedule {position}: id \"{id}\" is used twice."));
        }
        if item.label.chars().count() > 64 {
            return Err(format!(
                "Schedule {position}: the label is longer than 64 characters."
            ));
        }
        // The preset is only the UI's echo of which button produced this expression, so it is a
        // short slug rather than an enum — an enum here would reject every preset the UI adds.
        if item.preset.is_empty()
            || item.preset.len() > 32
            || !item
                .preset
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!(
                "Schedule {position}: preset must be 1-32 characters of a-z, 0-9 or '-', got \"{}\".",
                item.preset
            ));
        }
        if let Err(e) = item.cron.parse::<crate::snapshots::cron::CronSchedule>() {
            return Err(format!(
                "Schedule {position}: \"{}\" is not a valid crontab: {e}",
                item.cron
            ));
        }
    }
    Ok(())
}

fn validate_setting_field(key: &str, value: &Value) -> Result<String, String> {
    // `llm_api_key` is deliberately absent from `STRING_FIELDS` — that list doubles as
    // `get_settings`'s own read-loop allowlist, and the real key must never be echoed back to the
    // frontend (only the `llm_api_key_set` boolean is, computed separately above). It still needs
    // its own write-side allowlist entry here, though — omitting it entirely meant every `PUT
    // /settings` call carrying a real key was rejected outright with "Unknown settings field"
    // (issue #65's allowlist rejected anything not in `STRING_FIELDS`/`NUMBER_FIELDS`/
    // `BOOL_FIELDS`, and this field was never added to any of them) — the Settings page's own "保存
    // Key" action has never actually persisted a key since that allowlist was introduced, confirmed
    // live via a direct `PUT /settings` call, 2026-08-26.
    let is_known_field = key == "llm_api_key"
        || STRING_FIELDS.iter().any(|(k, _)| *k == key)
        || NUMBER_FIELDS.iter().any(|(k, _)| *k == key)
        || BOOL_FIELDS.iter().any(|(k, _)| *k == key);
    if !is_known_field {
        return Err(format!("Unknown settings field: \"{key}\"."));
    }
    if key == "release_track" && !matches!(value.as_str(), Some("stable") | Some("beta")) {
        return Err(format!(
            "Field \"release_track\" must be \"stable\" or \"beta\", got {value}."
        ));
    }
    if key == "theme" || key == "guest_theme" {
        let is_valid_theme = value
            .as_str()
            .is_some_and(|s| KNOWN_THEME_FILES.contains(&s));
        if !is_valid_theme {
            return Err(format!(
                "Invalid theme: {value}. Must be one of {KNOWN_THEME_FILES:?}."
            ));
        }
    }
    if key == "direct_download_url" {
        let text = value.as_str().unwrap_or("");
        if !text.is_empty() && !(text.starts_with("http://") || text.starts_with("https://")) {
            return Err(format!(
                "Field \"direct_download_url\" must be an http(s) URL: {text}."
            ));
        }
    }
    if matches!(
        key,
        "access_token_lifetime_secs"
            | "refresh_token_lifetime_secs"
            | "refresh_token_idle_lifetime_secs"
    ) {
        // `refresh_token_lifetime_secs` additionally accepts exactly `0`, meaning "no absolute
        // cap": the session then lives as long as it keeps being used, bounded only by the idle
        // window. Any other value still has to be a real duration.
        let acceptable = |secs: i64| match key {
            "refresh_token_lifetime_secs" => secs == 0 || secs >= 60,
            _ => secs >= 60,
        };
        if !value.as_i64().is_some_and(acceptable) {
            return Err(if key == "refresh_token_lifetime_secs" {
                format!("Field \"{key}\" must be 0 (no absolute cap) or a number of seconds >= 60.")
            } else {
                format!("Field \"{key}\" must be a number of seconds >= 60.")
            });
        }
    }
    if key == "recycle_retention_days" || key == "recycle_max_size_gb" {
        let Some(value) = value.as_i64() else {
            return Err(format!("Field \"{key}\" must be a number."));
        };
        let max = if key == "recycle_retention_days" {
            36_500
        } else {
            1_048_576
        };
        if value < 0 || value > max {
            return Err(format!("Field \"{key}\" must be between 0 and {max}."));
        }
    }
    if key == "max_login_devices" {
        let Some(count) = value.as_i64() else {
            return Err("Field \"max_login_devices\" must be a number.".to_string());
        };
        if count < 0 {
            return Err("Field \"max_login_devices\" must be >= 0 (0 = unlimited).".to_string());
        }
    }
    if matches!(
        key,
        "deletion_journal_days"
            | "deletion_guard_percent"
            | "deletion_guard_min"
            | "snapshot_daily_keep"
            | "snapshot_week_keep"
            | "snapshot_full_keep"
    ) {
        // data-model.md §4's ranges: a guard of 0% or a keep-count of 0 would disable the safety
        // net by accident, so both are rejected rather than silently meaningless.
        let (min, max) = match key {
            "deletion_journal_days" => (0, 3_650),
            "deletion_guard_percent" => (1, 100),
            "deletion_guard_min" => (1, 1_000_000),
            _ => (1, 365),
        };
        let Some(value) = value.as_i64() else {
            return Err(format!("Field \"{key}\" must be a number."));
        };
        if value < min || value > max {
            return Err(format!("Field \"{key}\" must be between {min} and {max}."));
        }
    }
    if key == "snapshot_schedules" {
        // Stored as a JSON *string* (every setting in `CONFIG_KEY` is a Redis hash field), but a
        // client may just as well send the array itself.
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Array(_) => serde_json::to_string(value)
                .map_err(|e| format!("Field \"snapshot_schedules\" could not be stored: {e}"))?,
            _ => {
                return Err(
                    "Field \"snapshot_schedules\" must be a JSON array (or its serialized form)."
                        .to_string(),
                )
            }
        };
        validate_snapshot_schedules(&text)?;
        return Ok(text);
    }
    if key == "plugin_bind_interface" {
        let name = value.as_str().unwrap_or("").trim();
        // On macOS only the requests this process makes itself are pinned (reqwest's
        // `IP_BOUND_IF`); the Deno subprocess still takes the system route, and on FreeBSD
        // nothing is pinned at all. Accepting the first case is deliberate (it does bind the
        // downloads), but the settings UI says so instead of promising a full tunnel.
        if !name.is_empty()
            && lanrurugi_core::http_client::plugin_binding_scope()
                == lanrurugi_core::http_client::BindingScope::None
        {
            return Err(
                "Field \"plugin_bind_interface\": only Linux can bind plugin traffic to a named \
                 interface (the egress shim); this platform cannot, so the setting is not \
                 available here."
                    .to_string(),
            );
        }
        if !name.is_empty() && !crate::share_net::interfaces::exists(name) {
            return Err(format!(
                "Field \"plugin_bind_interface\" names no existing network interface: {name}."
            ));
        }
    }
    if key == "source_equivalences" {
        parse_source_equivalences(value.as_str().unwrap_or(""))
            .map_err(|message| format!("Field \"source_equivalences\": {message}"))?;
    }
    if key == "trusted_origins" {
        let raw = value.as_str().unwrap_or("");
        for entry in raw
            .split([',', '\n'])
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            if normalize_origin(entry).is_none() {
                return Err(format!(
                    "Field \"trusted_origins\" contains an invalid origin: {entry:?}."
                ));
            }
        }
    }
    match value {
        Value::String(s) => Ok(s.clone()),
        Value::Bool(b) => Ok(if *b { "1" } else { "0" }.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(format!(
            "Field \"{key}\" must be a string, bool, or number."
        )),
    }
}

/// Expands the public one-field `thumbnail_format` contract into the two legacy booleans actually
/// stored in Redis. Split out of `put_settings` so the mapping can be unit-tested without Redis.
fn expand_thumbnail_format(fields: &mut serde_json::Map<String, Value>) -> Result<(), String> {
    let Some(format) = fields.remove("thumbnail_format") else {
        return Ok(());
    };
    let Some(format) = format.as_str() else {
        return Err("Field \"thumbnail_format\" must be a string.".to_string());
    };
    match format {
        "jxl" => {
            fields.insert("jxlthumbpages".to_string(), json!(true));
            fields.insert("enablewebp".to_string(), json!(true));
        }
        "webp" => {
            fields.insert("jxlthumbpages".to_string(), json!(false));
            fields.insert("enablewebp".to_string(), json!(true));
        }
        "jpeg" => {
            fields.insert("jxlthumbpages".to_string(), json!(false));
            fields.insert("enablewebp".to_string(), json!(false));
        }
        _ => {
            return Err(format!(
                "Invalid thumbnail_format: {format}. Must be one of jxl, webp, jpeg."
            ))
        }
    }
    Ok(())
}

/// The only `STRING_FIELDS` entries a `guest_visitor` may see — everything else in the full
/// payload (`pagesize`, `access_token_lifetime_secs`, `tagrules`, `llm_api_key_set`, etc.) is
/// admin-session configuration a guest has no business reading, even though `route_policy.csv`
/// allows the *route* itself (guest needs *some* fields off it — `htmltitle`/`timezone` for the
/// Library page it's allowed into — just not the full admin payload). `theme` is deliberately
/// absent here: a guest's `theme` value is `guest_theme`'s, substituted in below, not the literal
/// `STRING_FIELDS` `theme` entry (that's the admin's own pick).
const GUEST_VISIBLE_STRING_FIELDS: &[&str] = &["language", "htmltitle", "timezone"];

/// `GET /settings/library-status` — the three numbers the settings page's background-program
/// section shows next to the scan controls: how many files the scan has on record, how many of
/// them became archives, and how many archives carry a page patch. `total_archives` already lives
/// on `/api/info`, but that endpoint is public and hit on every page load — counting patches means
/// one pipelined read per archive, which belongs on a page that asks for it once.
async fn library_status(State(state): State<AppState>) -> Response {
    let files_known: i64 = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hlen(lanrurugi_storage::keys::FILEMAP_KEY)
            .await
            .unwrap_or(0),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "library_status",
                e.to_string(),
            )
        }
    };
    let archives = state
        .repos
        .archives
        .list_ids()
        .await
        .unwrap_or_default()
        .len();
    let patches = state.repos.archives.count_patched().await.unwrap_or(0);
    axum::Json(json!({
        "files_known": files_known,
        "archives": archives,
        "patches": patches,
    }))
    .into_response()
}

async fn get_settings(State(state): State<AppState>, headers: axum::http::HeaderMap) -> Response {
    let mut conn = match state.redis.config.get().await {
        Ok(c) => c,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "get_settings",
                e.to_string(),
            )
        }
    };
    let fields: HashMap<String, String> = match conn.hgetall(CONFIG_KEY).await {
        Ok(f) => f,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "get_settings",
                e.to_string(),
            )
        }
    };

    // A `guest_visitor` reaches this route too (`route_policy.csv` allows it — the Library page
    // it's allowed into needs a handful of these fields), but must never see the full admin
    // payload: that's real admin-session configuration (page size, token lifetimes, tag rules,
    // whether an LLM key is set, ...), and — the concrete bug this branch fixes — the admin's own
    // `theme` pick, which a guest seeing even momentarily is a real, live-reproduced state leak
    // (flashes the correct guest theme, then snaps to the admin's, because the guest's `useSettings`
    // query and the admin's share one `["settings"]` cache key once this response answers it).
    if is_guest_eligible_request(&state, &headers).await {
        let mut body = serde_json::Map::new();
        for key in GUEST_VISIBLE_STRING_FIELDS {
            let default = STRING_FIELDS
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, default)| *default)
                .expect("every GUEST_VISIBLE_STRING_FIELDS entry is a real STRING_FIELDS key");
            body.insert(
                (*key).to_string(),
                json!(fields
                    .get(*key)
                    .cloned()
                    .unwrap_or_else(|| default.to_string())),
            );
        }
        let guest_theme = fields
            .get("guest_theme")
            .cloned()
            .unwrap_or_else(|| "ex.css".to_string());
        body.insert("theme".to_string(), json!(guest_theme));
        return axum::Json(Value::Object(body)).into_response();
    }

    let mut body = serde_json::Map::new();
    for (key, default) in STRING_FIELDS {
        body.insert(
            (*key).to_string(),
            json!(fields
                .get(*key)
                .cloned()
                .unwrap_or_else(|| default.to_string())),
        );
    }
    for (key, default) in NUMBER_FIELDS {
        let value = fields
            .get(*key)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(*default);
        body.insert((*key).to_string(), json!(value));
    }
    for (key, default) in BOOL_FIELDS {
        let value = fields.get(*key).map(|v| v != "0").unwrap_or(*default);
        body.insert((*key).to_string(), json!(value));
    }
    // Public settings API exposes the thumbnail format as one enum instead of the two legacy
    // booleans (`enablewebp`/`jxlthumbpages`). The booleans remain in the response for
    // compatibility, but the UI and new API clients should send/read this field.
    let thumbnail_jxl = fields
        .get("jxlthumbpages")
        .map(|v| v != "0")
        .unwrap_or(true);
    let thumbnail_webp = fields.get("enablewebp").map(|v| v != "0").unwrap_or(true);
    body.insert(
        "thumbnail_format".to_string(),
        json!(if thumbnail_jxl {
            "jxl"
        } else if thumbnail_webp {
            "webp"
        } else {
            "jpeg"
        }),
    );
    // The real API key is NEVER sent to the frontend (security: even a password field's
    // `$0.value` is readable by any browser extension / console). The frontend only gets
    // a boolean so it can show "已设置" vs. the empty input.
    let key_set = fields
        .get("llm_api_key")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        || std::env::var("DEEPSEEK_API_KEY")
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
    body.insert("llm_api_key_set".to_string(), json!(key_set));
    // The names the download client can be bound to, so the Settings page need not guess, plus
    // which one the kernel actually routes internet traffic through right now — the picker shows
    // it next to "system default" and next to that interface's own entry.
    body.insert(
        "interfaces".to_string(),
        json!(crate::share_net::interfaces::list()
            .into_iter()
            .map(|iface| iface.name)
            .collect::<Vec<_>>()),
    );
    body.insert(
        "default_interface".to_string(),
        json!(crate::share_net::interfaces::default_route()),
    );
    // 022 US4: whether plugin egress is actually pinned, in the same vocabulary the sharing
    // endpoint reports. `failed` means a name is set but the shim is missing on this platform, so
    // plugins fall back to the relay — worth showing instead of letting the setting look applied.
    let egress_interface = lanrurugi_core::http_client::outbound_interface();
    let egress_binding = match egress_interface.as_deref() {
        None => "unpinned",
        Some(name) if crate::share_net::interfaces::exists(name) => "bound",
        Some(_) => "failed",
    };
    body.insert(
        "egress_binding".to_string(),
        json!({ "state": egress_binding, "interface": egress_interface }),
    );
    body.insert(
        "memory_mode".to_string(),
        crate::memory_mode::current_json(),
    );

    axum::Json(Value::Object(body)).into_response()
}

/// Fields `PUT /settings` refuses to accept from an API-token-authenticated request (any role) —
/// "账号安全类" danger: widening the login-session lifetimes, or (007-guest-restricted-access)
/// turning on site-wide guest mode, are things that let whoever holds a token entrench its own
/// access or expose content to unauthenticated visitors — exactly what a stolen-but-scoped token
/// must not be able to do. A narrower, per-field check rather than a whole-route `require_session`
/// (unlike `/settings/password` or `/database/drop`) because this one endpoint also carries many
/// harmless fields (`theme`/`htmltitle`/`pagesize`/...) an otherwise-trusted admin-role token should
/// still be able to update. `enablepass`/`nofunmode` are gone from this list along with the
/// settings themselves — password login can no longer be disabled by anyone, token or not.
const TOKEN_AUTH_FORBIDDEN_SETTINGS_FIELDS: &[&str] = &[
    "guestmode",
    "access_token_lifetime_secs",
    "refresh_token_lifetime_secs",
    "refresh_token_idle_lifetime_secs",
    "max_login_devices",
    "trusted_origins",
    "sso_auto_redirect",
];

/// Applies the stored download-interface choice at startup, so a restart keeps downloads on the
/// interface the operator picked instead of silently reverting to the kernel's own route.
pub async fn apply_outbound_interface(state: &crate::AppState) {
    let mut conn = match state.redis.config.get().await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "could not read the download interface setting");
            return;
        }
    };
    let name: Option<String> = conn
        .hget(CONFIG_KEY, "plugin_bind_interface")
        .await
        .ok()
        .flatten();
    crate::download_manager::outbound::set_outbound_interface(name);
}

async fn put_settings(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let Value::Object(mut fields) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "put_settings",
            "Expected a JSON object.",
        );
    };
    // Accept the public one-field `thumbnail_format` contract and expand it into the two legacy
    // booleans actually stored in `LRR_CONFIG`; this keeps old Redis state/legacy instances and
    // the scanner's `read_settings` working while giving API/UI a single radio-style value.
    if let Err(message) = expand_thumbnail_format(&mut fields) {
        return error(StatusCode::BAD_REQUEST, "put_settings", message);
    }

    if auth
        .as_ref()
        .is_some_and(|axum::extract::Extension(a)| a.is_token())
        && let Some(field) = TOKEN_AUTH_FORBIDDEN_SETTINGS_FIELDS
            .iter()
            .find(|f| fields.contains_key(**f))
    {
        return error(
            StatusCode::FORBIDDEN,
            "put_settings",
            format!("API tokens cannot change \"{field}\" — this requires a real login session."),
        );
    }

    let mut conn = match state.redis.config.get().await {
        Ok(c) => c,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "put_settings",
                e.to_string(),
            )
        }
    };

    // Captured before `fields` is consumed by the write loop below — used afterwards to decide
    // whether this request actually flips the thumbnail format (`enablewebp` or
    // `jxlthumbpages`), which needs a full regen so the library stays in one uniform format rather
    // than a mixed bag. A quality-only change (`webpquality`) intentionally does *not* trigger
    // this — it only affects thumbnails generated from here on.
    // specs/019 — tightening either bin bound must take effect now, not on the next hourly sweep.
    let recycle_bounds_changed =
        fields.contains_key("recycle_retention_days") || fields.contains_key("recycle_max_size_gb");
    let memory_mode_changed = fields.contains_key("force_low_memory");
    let new_enablewebp = fields.get("enablewebp").and_then(Value::as_bool);
    let previous_enablewebp = conn
        .hget::<_, _, Option<String>>(CONFIG_KEY, "enablewebp")
        .await
        .ok()
        .flatten()
        .map(|v| v != "0")
        .unwrap_or(true);
    let new_jxlthumbpages = fields.get("jxlthumbpages").and_then(Value::as_bool);
    let previous_jxlthumbpages = conn
        .hget::<_, _, Option<String>>(CONFIG_KEY, "jxlthumbpages")
        .await
        .ok()
        .flatten()
        .map(|v| v != "0")
        .unwrap_or(true);

    // Same "captured before the write loop" pattern as `enablewebp` above — a tier change can't
    // be applied retroactively by `precompute_one`'s incremental one-way backfill (it only ever
    // widens/narrows the *one* archive it's called for), so it needs its own full rebuild,
    // exactly like flipping `enablewebp` needs a full thumbnail regen rather than only affecting
    // thumbnails generated from here on.
    let new_recommend_precision = fields
        .get("recommendprecision")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let previous_recommend_precision: Option<String> = conn
        .hget(CONFIG_KEY, "recommendprecision")
        .await
        .ok()
        .flatten();

    // Same "captured before the write loop" pattern again — `artist_backfill.rs`'s per-archive
    // ingest hook only ever reaches archives ingested *after* an LLM key exists; a key added days
    // into using the app leaves every already-ingested archive permanently unbackfilled unless
    // this transition itself triggers a retroactive full-library sweep (see
    // `artist_backfill::spawn_full_backfill_job`'s own docs for why this can't just piggyback on
    // the recommend-cache's own startup-only backfill). Only the unset→set transition matters —
    // a set→different-set key change (rotating keys) or set→unset (removing the key) has no
    // reason to re-sweep the whole library.
    let new_llm_api_key = fields
        .get("llm_api_key")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let new_max_login_devices = fields.get("max_login_devices").and_then(Value::as_i64);
    let had_llm_api_key_before = conn
        .hget::<_, _, Option<String>>(CONFIG_KEY, "llm_api_key")
        .await
        .ok()
        .flatten()
        .is_some_and(|s| !s.trim().is_empty());

    // Only the *names* of changed fields are recorded, not their values — settings cover
    // everything from a site-title string to API token lifetimes, and logging arbitrary field values
    // here would risk incidentally recording something sensitive a future field addition didn't
    // anticipate. Populated inside the write loop below (not snapshotted from `fields` up front)
    // now that unknown/invalid keys are rejected before ever reaching Redis — see the allowlist
    // check immediately below.
    let mut changed_fields: Vec<String> = Vec::new();

    // The page's own scheme decides whether an `http://` download host is usable at all. A request
    // that changes `share_public_url` in the same call must be judged by the *new* value, not the
    // stored one, so that "switch the site to https and fix the download host in one save" works.
    // When no public address has ever been configured, the request that carries the save is the
    // only evidence of how this instance is reached — otherwise `http://` would be accepted
    // unconditionally, which is the case the check exists to reject. A proxy's
    // `X-Forwarded-Proto` is honoured because TLS often ends there.
    let requested_page_origin = match fields.get("share_public_url").and_then(Value::as_str) {
        Some(value) => {
            Some(value.trim().trim_end_matches('/').to_string()).filter(|v| !v.is_empty())
        }
        None => crate::share_settings::load(&state)
            .await
            .public_url()
            .or_else(|| request_page_origin(&headers)),
    };

    for (key, value) in fields {
        if key == "password" || key == "session_secret" {
            // `password` has its own endpoint (needs hashing); `session_secret` is internal-only.
            continue;
        }
        if RETIRED_FIELDS.contains(&key.as_str()) {
            continue;
        }
        // Issue #65: `put_settings` used to write *any* key whose value happened to be a
        // string/bool/number straight into `LRR_CONFIG`, with no check against the known
        // `STRING_FIELDS`/`NUMBER_FIELDS`/`BOOL_FIELDS` sets this same file already declares (and
        // already uses to build `get_settings`'s own response) — an unrecognized key is now
        // rejected outright rather than silently accepted, so the allowlist this file already
        // maintains actually gates writes, not just reads. See `validate_setting_field`'s own
        // tests for the field-type/theme-value matrix this checks.
        let stored = match validate_setting_field(&key, &value) {
            Ok(s) => s,
            Err(msg) => return error(StatusCode::BAD_REQUEST, "put_settings", msg),
        };
        // FR-001/FR-003 of specs/021: the shape gate above only checks "starts with http(s)"; the
        // page scheme and the credential/query rules are checked here, where the page origin is
        // known.
        if key == crate::download_url::FIELD
            && let Err(e) = crate::download_url::validate(
                value.as_str().unwrap_or(""),
                requested_page_origin.as_deref(),
            )
        {
            return error(
                StatusCode::BAD_REQUEST,
                "put_settings",
                format!("Field \"{key}\": {}.", e.message()),
            );
        }
        changed_fields.push(key.clone());
        let _: () = match conn.hset(CONFIG_KEY, &key, stored).await {
            Ok(v) => v,
            Err(e) => {
                // Validation already passed for `key` — this is a real attempted write that
                // failed at the Redis `HSET` itself, unlike the unknown-field/bad-type rejections
                // above which never got this far.
                crate::activity::record_manual(
                    &state,
                    auth.as_ref().map(|axum::extract::Extension(a)| a),
                    lanrurugi_storage::activity::action_types::SETTINGS_UPDATE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: None,
                        label: Some(key.clone()),
                        kind: Some("settings".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Failure {
                        reason: e.to_string(),
                    },
                    None,
                    None,
                )
                .await;
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "put_settings",
                    e.to_string(),
                );
            }
        };
    }

    if changed_fields.iter().any(|f| f == "plugin_bind_interface") {
        let name = conn
            .hget::<_, _, Option<String>>(CONFIG_KEY, "plugin_bind_interface")
            .await
            .ok()
            .flatten();
        crate::download_manager::outbound::set_outbound_interface(name);
        // The interface reaches the plugin dispatcher through its environment, so running ones
        // must go: the next plugin call spawns with the new binding.
        state.plugins.restart_workers().await;
    }

    if !changed_fields.is_empty() {
        crate::activity::record_manual(
            &state,
            auth.as_ref().map(|axum::extract::Extension(a)| a),
            lanrurugi_storage::activity::action_types::SETTINGS_UPDATE,
            lanrurugi_storage::activity::ActivityTarget {
                id: None,
                label: None,
                kind: Some("settings".to_string()),
            },
            lanrurugi_storage::activity::Outcome::Success,
            None,
            Some(json!({ "changed_fields": changed_fields })),
        )
        .await;
    }

    let enablewebp_changed = new_enablewebp.is_some_and(|v| v != previous_enablewebp);
    let jxlthumbpages_changed = new_jxlthumbpages.is_some_and(|v| v != previous_jxlthumbpages);
    if enablewebp_changed || jxlthumbpages_changed {
        crate::archives::spawn_regen_thumbnails_job(&state, true).await;
    }

    if new_recommend_precision.is_some_and(|v| Some(&v) != previous_recommend_precision.as_ref()) {
        // Avoid double-queueing if a rebuild (from this same tier change, or a still-running
        // first-time backfill) is already in flight — matches the "check `by_name` before
        // spawning" guard `duplicates.rs`'s own job-creation callers use elsewhere.
        let already_running = state
            .jobs
            .by_name("recommend_precompute")
            .await
            .iter()
            .any(|j| {
                matches!(
                    j.state,
                    lanrurugi_core::jobs::JobState::Queued | lanrurugi_core::jobs::JobState::Active
                )
            });
        if !already_running {
            if let Err(e) = state.recommend_cache.bump_rebuild_generation().await {
                tracing::warn!(error = %e, "failed to bump recommend-cache rebuild generation");
            }
            crate::recommend_precompute::spawn_full_precompute_job(
                &state,
                "precision tier changed",
            )
            .await;
        }
    }

    if !had_llm_api_key_before && new_llm_api_key.is_some_and(|k| !k.trim().is_empty()) {
        // Same "check `by_name` before spawning" double-queue guard as the recommend-precision
        // branch above.
        let already_running = state.jobs.by_name("artist_backfill").await.iter().any(|j| {
            matches!(
                j.state,
                lanrurugi_core::jobs::JobState::Queued | lanrurugi_core::jobs::JobState::Active
            )
        });
        if !already_running {
            crate::artist_backfill::spawn_full_backfill_job(&state, "LLM key configured").await;
        }
    }

    // Lowering `max_login_devices` must take effect immediately, not only on the next login: keep
    // the newest configured number of active families and evict the oldest rest. `0` means
    // unlimited and the repository's own `enforce_device_limit` is a no-op for it.
    if let Some(max_login_devices) = new_max_login_devices {
        // Eviction has to prune families against the same (just-written) cap the rest of the
        // server uses, so read the config back rather than re-deriving the clamp here.
        let absolute_lifetime_secs = crate::auth::load(&state)
            .await
            .map(|cfg| cfg.refresh_token_lifetime_secs as i64)
            .unwrap_or(0);
        match state
            .refresh_tokens
            .enforce_device_limit(now_secs(), max_login_devices, absolute_lifetime_secs)
            .await
        {
            Ok(evicted) if !evicted.is_empty() => {
                tracing::info!(
                    count = evicted.len(),
                    max = max_login_devices,
                    "evicted oldest login device(s) after max_login_devices change"
                );
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "failed to enforce max_login_devices after settings change")
            }
        }
    }

    // #332: the new tier applies to the running pools at once.
    if memory_mode_changed {
        crate::memory_mode::apply(&state).await;
    }

    if recycle_bounds_changed {
        let state = state.clone();
        tokio::spawn(async move {
            crate::recycle::sweep(&state).await;
        });
    }

    // FR-004 of specs/021: a page-origin change can strand a stored download address that used to
    // be acceptable (the usual case is a site moved from http to https while `direct_download_url`
    // stayed http://). The save itself must succeed — the administrator may be mid-migration — but
    // the response says which field is now wrong instead of leaving it for a broken download button.
    let mut warnings: Vec<String> = Vec::new();
    if let Some(stored_download) = direct_download_url(&state).await {
        let stored_page_origin = crate::share_settings::load(&state).await.public_url();
        if let Err(e) =
            crate::download_url::validate(&stored_download, stored_page_origin.as_deref())
        {
            warnings.push(format!(
                "Field \"{}\": {}.",
                crate::download_url::FIELD,
                e.message()
            ));
        }
    }

    // Log rotation and other Redis-less readers follow the timezone as soon as it changes.
    read_timezone(&state).await;
    let mut body = json!({ "operation": "put_settings", "success": 1 });
    if !warnings.is_empty() {
        body["warnings"] = json!(warnings);
    }
    axum::Json(body).into_response()
}

#[derive(Deserialize)]
struct ChangePasswordForm {
    password: String,
}

/// Sets a new admin password, hashed the same way legacy stores one (`{CRYPT}$2a$...` — see
/// `lanrurugi_core::password`) so a legacy instance sharing this Redis keeps accepting it too. An
/// empty string clears password protection's practical effect the same way legacy's own
/// config-page "leave blank to keep current password" convention does *not* work here — this
/// endpoint always sets whatever was submitted, so the frontend must not submit an empty field
/// unless the user explicitly means to set an empty password.
async fn change_password(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    axum::Form(form): axum::Form<ChangePasswordForm>,
) -> Response {
    let hashed = match password::hash_password(&form.password) {
        Ok(h) => h,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "change_password",
                e.to_string(),
            )
        }
    };

    let mut conn = match state.redis.config.get().await {
        Ok(c) => c,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "change_password",
                e.to_string(),
            )
        }
    };
    let result: Result<(), _> = conn.hset(CONFIG_KEY, "password", hashed).await;
    match result {
        Ok(()) => {
            // Never records the password itself, before or after — only that a change happened.
            crate::activity::record_manual(
                &state,
                auth.as_ref().map(|axum::extract::Extension(a)| a),
                lanrurugi_storage::activity::action_types::SETTINGS_PASSWORD_CHANGE,
                lanrurugi_storage::activity::ActivityTarget {
                    id: None,
                    label: None,
                    kind: Some("settings".to_string()),
                },
                lanrurugi_storage::activity::Outcome::Success,
                None,
                None,
            )
            .await;
            axum::Json(json!({ "operation": "change_password", "success": 1 })).into_response()
        }
        Err(e) => {
            // A password change was genuinely attempted (hashing already succeeded) but the
            // Redis write itself failed — worth recording, especially since this is a
            // security-sensitive action.
            crate::activity::record_manual(
                &state,
                auth.as_ref().map(|axum::extract::Extension(a)| a),
                lanrurugi_storage::activity::action_types::SETTINGS_PASSWORD_CHANGE,
                lanrurugi_storage::activity::ActivityTarget {
                    id: None,
                    label: None,
                    kind: Some("settings".to_string()),
                },
                lanrurugi_storage::activity::Outcome::Failure {
                    reason: e.to_string(),
                },
                None,
                None,
            )
            .await;
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "change_password",
                e.to_string(),
            )
        }
    }
}

/// The origin this save request arrived on, used only when no public address is configured.
fn request_page_origin(headers: &axum::http::HeaderMap) -> Option<String> {
    if let Some(origin) = headers.get(axum::http::header::ORIGIN) {
        let origin = origin
            .to_str()
            .ok()?
            .trim()
            .trim_end_matches('/')
            .to_string();
        if origin.starts_with("http://") || origin.starts_with("https://") {
            return Some(origin);
        }
    }
    let forwarded = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|scheme| *scheme == "http" || *scheme == "https");
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|host| !host.is_empty())?;
    Some(format!("{}://{host}", forwarded.unwrap_or("http")))
}

#[cfg(test)]
mod validate_setting_field_tests {
    use super::*;

    #[test]
    fn the_request_origin_answers_when_no_public_address_is_configured() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::ORIGIN,
            "https://lrr.example.org".parse().unwrap(),
        );
        assert_eq!(
            request_page_origin(&headers).as_deref(),
            Some("https://lrr.example.org")
        );

        // A proxy that terminates TLS tells us the scheme; the Host header supplies the name.
        let mut proxied = axum::http::HeaderMap::new();
        proxied.insert(axum::http::header::HOST, "lrr.example.org".parse().unwrap());
        proxied.insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(
            request_page_origin(&proxied).as_deref(),
            Some("https://lrr.example.org")
        );

        // Nothing to go on is `None`, not a guess: the caller then skips the scheme check.
        assert_eq!(request_page_origin(&axum::http::HeaderMap::new()), None);
    }

    #[test]
    fn rejects_an_unknown_key() {
        let err = validate_setting_field("not_a_real_field", &json!("value")).unwrap_err();
        assert!(err.contains("Unknown settings field"));
    }

    #[test]
    fn source_equivalences_accepts_literal_and_wildcard_groups() {
        assert_eq!(
            parse_source_equivalences("e-hentai.org, exhentai.org").unwrap(),
            vec![vec!["e-hentai.org".to_string(), "exhentai.org".to_string()]]
        );
        // Blank lines are separators, not errors; case is folded for matching.
        assert_eq!(
            parse_source_equivalences("\nE-Hentai.org, exhentai.org\n\n*.a.com, *.b.com\n")
                .unwrap(),
            vec![
                vec!["e-hentai.org".to_string(), "exhentai.org".to_string()],
                vec!["*.a.com".to_string(), "*.b.com".to_string()],
            ]
        );
        assert_eq!(
            validate_setting_field("source_equivalences", &json!("e-hentai.org, exhentai.org"))
                .unwrap(),
            "e-hentai.org, exhentai.org"
        );
        // The declared default must itself be a valid value.
        assert!(parse_source_equivalences(DEFAULT_SOURCE_EQUIVALENCES).is_ok());
    }

    #[test]
    fn source_equivalences_rejects_malformed_groups() {
        for bad in [
            // One member is not an equivalence.
            "e-hentai.org",
            // A URL is not a host pattern.
            "e-hentai.org, https://exhentai.org",
            "*.a.com, e-hentai.org/path",
            // `*` must be the whole leading label.
            "a.com, *b.com",
            // A group member may not repeat.
            "a.com, a.com",
        ] {
            assert!(
                parse_source_equivalences(bad).is_err(),
                "{bad:?} should be rejected"
            );
            assert!(
                validate_setting_field("source_equivalences", &json!(bad)).is_err(),
                "{bad:?} should be rejected by the write-side check"
            );
        }
    }

    #[test]
    fn accepts_a_known_string_field() {
        let stored = validate_setting_field("htmltitle", &json!("Hello")).unwrap();
        assert_eq!(stored, "Hello");
    }

    /// Regression test for a real bug: `llm_api_key` was never added to `STRING_FIELDS` (kept out
    /// deliberately, since that list doubles as `get_settings`'s own read-loop allowlist and the
    /// real key must never be echoed back to the frontend), but it also needs its own write-side
    /// allowlist entry — omitting it entirely meant every `PUT /settings` call that tried to save a
    /// real key was rejected outright with "Unknown settings field", so the Settings page's own
    /// save-key action never actually persisted anything since issue #65's allowlist was introduced
    /// (confirmed live via a direct `PUT /settings` call, 2026-08-26).
    #[test]
    fn accepts_llm_api_key_despite_it_not_being_in_string_fields() {
        assert!(!STRING_FIELDS.iter().any(|(k, _)| *k == "llm_api_key"));
        let stored = validate_setting_field("llm_api_key", &json!("sk-real-key")).unwrap();
        assert_eq!(stored, "sk-real-key");
    }

    /// A field nobody ever saved must resolve to the default the Settings page shows, not to
    /// `false` — a fresh install served every page unoptimized while its Settings page reported
    /// resizing as on.
    #[test]
    fn an_unwritten_bool_takes_its_declared_default() {
        assert!(stored_bool("enableresize", None));
        assert!(stored_bool("enableresize", Some("1")));
        assert!(!stored_bool("enableresize", Some("0")));
        // Declared `false`, and still `false` when absent.
        assert!(!stored_bool("guestmode", None));
        assert!(stored_bool("guestmode", Some("1")));
    }

    #[test]
    fn the_download_interface_must_name_a_real_interface() {
        // Empty is the unbound default and stays writable; a bogus name is rejected instead of
        // producing a client that silently ignores the choice.
        assert_eq!(
            validate_setting_field("plugin_bind_interface", &json!("")).unwrap(),
            ""
        );
        let err = validate_setting_field("plugin_bind_interface", &json!("no-such-if0"))
            .expect_err("a name that does not exist must be refused");
        assert!(err.contains("no-such-if0"), "got {err}");
    }

    #[test]
    fn accepts_a_known_number_field() {
        let stored = validate_setting_field("pagesize", &json!(50)).unwrap();
        assert_eq!(stored, "50");
    }

    #[test]
    fn accepts_a_known_bool_field_and_normalizes_to_1_or_0() {
        assert_eq!(
            validate_setting_field("enablecors", &json!(true)).unwrap(),
            "1"
        );
        assert_eq!(
            validate_setting_field("enablecors", &json!(false)).unwrap(),
            "0"
        );
    }

    #[test]
    fn accepts_the_subfolders_to_tankoubons_switch() {
        assert!(BOOL_FIELDS
            .iter()
            .any(|(k, default)| *k == "subfolders_to_tankoubons" && *default));
        assert_eq!(
            validate_setting_field("subfolders_to_tankoubons", &json!(true)).unwrap(),
            "1"
        );
        assert_eq!(
            validate_setting_field("subfolders_to_tankoubons", &json!(false)).unwrap(),
            "0"
        );
    }

    /// The first-run wizard writes this field directly (it has no Settings-page control), so the
    /// write-side allowlist must accept it or the wizard could never stop auto-opening.
    #[test]
    fn accepts_the_first_run_wizard_done_marker() {
        assert!(BOOL_FIELDS
            .iter()
            .any(|(k, default)| *k == "first_run_wizard_done" && !*default));
        assert_eq!(
            validate_setting_field("first_run_wizard_done", &json!(true)).unwrap(),
            "1"
        );
    }

    /// A keep-count of 0 would turn the snapshot safety net off by accident, so it is refused
    /// rather than silently meaningless; the shipped default and the upper bound are accepted.
    #[test]
    fn snapshot_full_keep_rejects_zero() {
        assert!(NUMBER_FIELDS
            .iter()
            .any(|(k, v)| *k == "snapshot_full_keep" && *v == 3));
        assert!(validate_setting_field("snapshot_full_keep", &json!(3)).is_ok());
        assert!(validate_setting_field("snapshot_full_keep", &json!(1)).is_ok());
        assert!(validate_setting_field("snapshot_full_keep", &json!(365)).is_ok());
        let zero =
            validate_setting_field("snapshot_full_keep", &json!(0)).expect_err("0 must be refused");
        assert!(zero.contains("between 1 and 365"), "{zero}");
        assert!(validate_setting_field("snapshot_full_keep", &json!(366)).is_err());
    }

    /// specs/028 follow-up: the scheduled-snapshot array. Each entry is validated by position so
    /// the Settings page can point at the offending row, an id stays filename-safe (it ends up in
    /// the snapshot's own name), and the legacy single-schedule keys are still accepted on write
    /// even though they no longer appear in the field lists.
    #[test]
    fn snapshot_schedules_validate() {
        // A fresh install ships one Sunday 03:00 plan, and that default must itself validate.
        assert!(STRING_FIELDS
            .iter()
            .any(|(k, _)| *k == "snapshot_schedules"));
        assert!(validate_snapshot_schedules(DEFAULT_SNAPSHOT_SCHEDULES).is_ok());
        assert!(DEFAULT_SNAPSHOT_SCHEDULES.contains(crate::snapshots::cron::DEFAULT_CRON));
        assert!(!BOOL_FIELDS
            .iter()
            .any(|(k, _)| *k == "snapshot_schedule_enabled"));

        // Never configured, and one well-formed schedule.
        assert_eq!(
            validate_setting_field("snapshot_schedules", &json!("")).unwrap(),
            ""
        );
        let one = json!([{
            "id": "plan-1",
            "label": "每周",
            "enabled": true,
            "preset": "weekly",
            "cron": "0 0 3 * * 1"
        }]);
        assert!(validate_setting_field("snapshot_schedules", &one).is_ok());
        // A cron carrying the optional year still passes.
        let with_year = json!([{"id":"p","label":"","enabled":true,"preset":"custom","cron":"0 0 0 1 1 * 2030"}]);
        assert!(validate_setting_field("snapshot_schedules", &with_year).is_ok());
        // The "first Sunday of the month" preset is a real preset value, not an unknown string.
        let first_sunday = json!([{
            "id": "plan-2",
            "label": "",
            "enabled": true,
            "preset": "monthly-first-weekday",
            "cron": "0 0 3 * * 0#1 *"
        }]);
        assert!(validate_setting_field("snapshot_schedules", &first_sunday).is_ok());

        // The second entry's bad expression is reported against that entry.
        let bad_cron = json!([
            {"id":"a","label":"","enabled":true,"preset":"daily","cron":"0 0 3 * * *"},
            {"id":"b","label":"","enabled":true,"preset":"daily","cron":"0 0 99 * * *"}
        ]);
        let err = validate_setting_field("snapshot_schedules", &bad_cron).unwrap_err();
        assert!(err.contains("Schedule 2"), "{err}");
        assert!(err.contains("hours"), "{err}");

        // Ids and presets must be filename-safe slugs; ids must also be unique.
        for bad in [
            json!([{"id":"Plan 1","label":"","enabled":true,"preset":"daily","cron":"0 0 3 * * *"}]),
            json!([{"id":"","label":"","enabled":true,"preset":"daily","cron":"0 0 3 * * *"}]),
            json!([{"id":"a","label":"","enabled":true,"preset":"Sometimes!","cron":"0 0 3 * * *"}]),
            json!([{"id":"a","label":"","enabled":true,"preset":"","cron":"0 0 3 * * *"}]),
            json!([{"id":"a","label":"","enabled":true,"preset":"daily","cron":"0 0 3 * * *"},
                   {"id":"a","label":"","enabled":true,"preset":"daily","cron":"0 0 4 * * *"}]),
        ] {
            assert!(
                validate_setting_field("snapshot_schedules", &bad).is_err(),
                "{bad}"
            );
        }
        assert!(validate_setting_field("snapshot_schedules", &json!("not json")).is_err());
        assert!(validate_setting_field("snapshot_schedules", &json!(300)).is_err());

        // The pre-multi-schedule keys are still *read* as the fallback (`SnapshotSchedule::
        // load_all`), but no longer writable: `snapshot_schedules` replaced them.
        for legacy in ["snapshot_cron", "snapshot_cron_preset"] {
            let err = validate_setting_field(legacy, &json!("0 0 3 * * 1")).unwrap_err();
            assert!(err.contains("Unknown settings field"), "{err}");
        }
    }

    #[test]
    fn rejects_a_known_field_with_the_wrong_json_type() {
        let err = validate_setting_field("pagesize", &json!({"nested": "object"})).unwrap_err();
        assert!(err.contains("must be a string, bool, or number"));
    }

    #[test]
    fn accepts_every_real_theme_filename() {
        for theme in KNOWN_THEME_FILES {
            assert!(validate_setting_field("theme", &json!(theme)).is_ok());
        }
    }

    #[test]
    fn rejects_a_bogus_theme_value() {
        let err = validate_setting_field("theme", &json!("../../etc/passwd")).unwrap_err();
        assert!(err.contains("Invalid theme"));
    }

    #[test]
    fn absolute_session_cap_accepts_zero_and_rejects_tiny_values() {
        // `0` = no absolute cap at all, so an actively-used session never expires.
        assert_eq!(
            validate_setting_field("refresh_token_lifetime_secs", &json!(0)).unwrap(),
            "0"
        );
        // Anything else must still be a real duration; a 30-second cap would log everyone out
        // almost immediately, so the same >= 60 floor applies.
        assert!(validate_setting_field("refresh_token_lifetime_secs", &json!(30)).is_err());
        assert!(validate_setting_field("refresh_token_lifetime_secs", &json!(604_800)).is_ok());
        // The idle window and access token lifetime have no "unlimited" meaning.
        assert!(validate_setting_field("refresh_token_idle_lifetime_secs", &json!(0)).is_err());
        assert!(validate_setting_field("access_token_lifetime_secs", &json!(0)).is_err());
    }

    #[test]
    fn rejects_a_non_string_theme_value() {
        let err = validate_setting_field("theme", &json!(42)).unwrap_err();
        assert!(err.contains("Invalid theme"));
    }
    #[test]
    fn expands_thumbnail_format_to_legacy_booleans() {
        for (format, jxl, webp) in [
            ("jxl", true, true),
            ("webp", false, true),
            ("jpeg", false, false),
        ] {
            let mut fields = serde_json::Map::new();
            fields.insert("thumbnail_format".to_string(), json!(format));
            expand_thumbnail_format(&mut fields).unwrap();
            assert_eq!(fields.get("jxlthumbpages"), Some(&json!(jxl)));
            assert_eq!(fields.get("enablewebp"), Some(&json!(webp)));
            assert!(!fields.contains_key("thumbnail_format"));
        }
    }

    #[test]
    fn rejects_unknown_thumbnail_format() {
        let mut fields = serde_json::Map::new();
        fields.insert("thumbnail_format".to_string(), json!("avif"));
        assert!(expand_thumbnail_format(&mut fields).is_err());
    }
}
