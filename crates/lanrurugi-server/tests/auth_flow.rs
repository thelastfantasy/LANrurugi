//! Router-level integration test for the JWT-access-token + rotating-refresh-token login flow
//! (issue #44/#54): login issues both cookies, a protected endpoint accepts the access token,
//! `/token/refresh` rotates both, the rotated access token also works, and logout revokes the
//! whole refresh-token family so neither cookie works again afterward.
//!
//! Requires a real Redis instance (`LANRURUGI_TEST_REDIS_URL`), same convention as every other
//! integration test in this workspace — skips gracefully if unset.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use lanrurugi_api::{AppState, AuthConfig, LibraryPaths, Repositories};
use lanrurugi_core::jobs::JobRegistry;
use lanrurugi_plugin::pool::PluginPool;
use lanrurugi_scanner::handle::ScannerHandle;
use lanrurugi_storage::redis::RedisDbs;
use lanrurugi_storage::refresh_tokens::RefreshTokenRepository;
use tower::ServiceExt;

/// Serializes every test in this file against the shared real Redis instance — both suites here
/// call `purge_all_refresh_and_api_tokens`, which wipes *every* refresh/API-token key regardless
/// of which test wrote it, so running two tests concurrently means one's purge can delete the
/// other's still-in-use tokens mid-flight. Same failure mode (and same fix) as
/// `serve_index.rs::theme_field_lock`/`settings_toggles.rs::config_field_lock` — confirmed live
/// here too once this file grew a second test function.
fn redis_state_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Minimal real archive for guest-scope tests — same shape as `settings_toggles.rs::test_archive`
/// (no shared crate home for it, each integration-test binary is its own compilation unit). `file`
/// points at a nonexistent path since this file's own guest tests never read file bytes, only
/// exercise route-gating.
fn test_archive(id: &str, title: &str) -> lanrurugi_core::entities::Archive {
    lanrurugi_core::entities::Archive {
        id: lanrurugi_core::ids::ArchiveId(id.to_string()),
        name: title.to_string(),
        title: title.to_string(),
        file: format!("/nonexistent/{id}.zip"),
        tags: lanrurugi_core::entities::TagList::default(),
        summary: String::new(),
        arcsize: 1,
        pagecount: 1,
        isnew: false,
        lastreadpage: 0,
        lastreadtime: 0,
        thumbhash: None,
        toc: vec![],
        stamp_ids: vec![],
        heal_failed_at: None,
        replaced_at: None,
        corrupted_pages: vec![],
        has_patch: false,
        has_duplicate_pages: false,
        title_locked: false,
        blake3: None,
        primary_source: None,
        progress_pages: None,
        furthest_page: 0,
        origin: None,
    }
}

async fn test_app() -> Option<(axum::Router, RedisDbs)> {
    let redis = lanrurugi_storage::test_support::test_redis_dbs().await?;
    // `auth::load` hard-errors (`AuthConfigError::MissingField`) when `guestmode` is entirely
    // absent from `LRR_CONFIG` (007-guest-restricted-access: a migrated-instance assumption, not
    // a silent default) — every test in this file needs *some* value present even if it isn't
    // specifically exercising guest-mode behavior, matching `settings_toggles.rs::test_app`'s own
    // identical seeding. `HSETNX`, not `HSET` — `test_app()` is called by *every* test in this
    // file (including ones with no `RedisTestLock` of their own, since they never write this field
    // themselves), racing across `cargo test --workspace`'s separate OS processes for
    // `tests/*.rs`. An unconditional `HSET` here would silently stomp a concurrently-running
    // `guest_visitor_reaches_ordinary_routes_but_not_session_only_ones` in *this same file* (or
    // `settings_toggles.rs`'s own guest-mode tests) that's mid-`RedisTestLock` with `guestmode`
    // deliberately set to `"1"` — confirmed live, 2026-08-27, as the actual root cause of a
    // "guest_visitor gets 401 instead of 200" CI failure that survived adding the lock alone:
    // the lock protected the *write*, but not this unconditional default-seed happening
    // concurrently in a completely different, unlocked test run. `HSETNX` only writes when the
    // field doesn't exist yet, so it can never clobber a value some other in-flight test (locked
    // or not) is actively relying on.
    let _: bool = deadpool_redis::redis::AsyncCommands::hset_nx(
        &mut redis.config.get().await.unwrap(),
        lanrurugi_storage::keys::CONFIG_KEY,
        "guestmode",
        "0",
    )
    .await
    .unwrap();
    let repos = Repositories::new(&redis);
    let plugin_options = Arc::new(
        lanrurugi_storage::plugin_options::PluginOptionsRepository::new(redis.config.clone()),
    );
    let download_queue = Arc::new(
        lanrurugi_storage::download_queue::DownloadQueueRepository::new(redis.config.clone()),
    );
    let recommend_cache = Arc::new(
        lanrurugi_storage::recommend_cache::RecommendCacheRepository::new(redis.config.clone()),
    );
    let ignored_group_suggestions = Arc::new(
        lanrurugi_storage::ignored_group_suggestions::IgnoredGroupSuggestionsRepository::new(
            redis.config.clone(),
        ),
    );
    let bookmarks = Arc::new(lanrurugi_storage::bookmarks::BookmarksRepository::new(
        redis.config.clone(),
    ));
    let refresh_tokens = Arc::new(
        lanrurugi_storage::refresh_tokens::RefreshTokenRepository::new(redis.config.clone()),
    );
    let api_tokens = Arc::new(lanrurugi_storage::api_tokens::ApiTokenRepository::new(
        redis.config.clone(),
    ));
    let activity = Arc::new(lanrurugi_storage::activity::ActivityRepository::new(
        redis.config.clone(),
    ));
    let activity_dedup = Arc::new(lanrurugi_storage::activity_dedup::ActivityDedupGate::new(
        redis.config.clone(),
    ));
    let import_snapshots = Arc::new(
        lanrurugi_backup::import_snapshot::ImportSnapshotRepository::new(redis.config.clone()),
    );
    let state = AppState {
        restore_gate: lanrurugi_core::restore_gate::RestoreGate::new(),
        subscriptions: Arc::new(
            lanrurugi_storage::subscriptions::SubscriptionRepository::new(redis.config.clone()),
        ),
        subscriptions_in_flight: Default::default(),
        lifecycle: std::sync::Arc::new(lanrurugi_library::Library::new(
            &redis,
            std::sync::Arc::new(lanrurugi_search::Equivalence::default()),
        )),
        equivalence: std::sync::Arc::new(lanrurugi_search::Equivalence::default()),
        discovery_singleflight: std::sync::Arc::new(
            lanrurugi_core::singleflight::Singleflight::new(8),
        ),
        redis: redis.clone(),
        repos,
        jobs: JobRegistry::new(),
        auth: AuthConfig {
            force_secure_cookies: false,
        },
        disable_update_check: true,
        disable_first_run_wizard: false,
        library: LibraryPaths {
            archive_dir: PathBuf::from("/tmp"),
            thumb_dir: PathBuf::from("/tmp"),
            cache_dir: PathBuf::from("/tmp"),
            temp_dir: PathBuf::from("/tmp"),
            log_dir: None,
        },
        scanner: ScannerHandle::new(),
        plugins: Arc::new(PluginPool::new(
            "deno",
            PathBuf::from("/tmp/dispatcher.ts"),
            PathBuf::from("/tmp/plugins"),
        )),
        plugins_dir: PathBuf::from("/tmp/plugins"),
        download_managers: Default::default(),
        thumbnail_singleflight: Arc::new(lanrurugi_core::singleflight::Singleflight::new(1)),
        page_singleflight: Arc::new(lanrurugi_core::singleflight::Singleflight::new(1)),
        plugin_options,
        plugin_options_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        download_queue,
        recommend_cache,
        ignored_group_suggestions,
        bookmarks,
        recommender: Arc::new(lanrurugi_api::recommend::RecommendService::new(
            std::env::temp_dir().join("lanrurugi-test-models"),
        )),
        new_archive_tx: tokio::sync::mpsc::unbounded_channel().0,
        download_cancellations: Default::default(),
        pending_generate_requests: Default::default(),
        split_progress_tx: Default::default(),
        duplicate_delete_progress_tx: Default::default(),
        translation_runtime: Default::default(),
        translation_scheduler: Default::default(),
        translation_telemetry: Default::default(),
        filename_locks: Default::default(),
        download_queue_tx: None,
        subscription_check_tx: None,
        grouping: Default::default(),
        refresh_tokens,
        api_tokens,
        api_token_last_touch: Default::default(),
        activity,
        activity_dedup,
        import_snapshots,
    };

    // See `contract_api.rs`'s own `test_app()` for why this layer is required: `require_api_key`
    // extracts `ConnectInfo<SocketAddr>` unconditionally, which `.oneshot()` never supplies on its
    // own.
    let app = lanrurugi_server::app::build_app(state, None, None).layer(
        axum::extract::connect_info::MockConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            0,
        ))),
    );
    Some((app, redis))
}

/// Cleans up every key this suite might have written, keyed by nothing narrower than "any
/// refresh/api token" since the suite always starts from a fresh login — safe because, like every
/// other integration test in this workspace, it shares one real Redis instance and must not leak
/// state into unrelated tests.
async fn purge_all_refresh_and_api_tokens(redis: &RedisDbs) {
    let mut conn = redis.config.get().await.unwrap();
    for pattern in [
        "LANRURUGI_REFRESH_TOKEN_*",
        "LANRURUGI_REFRESH_FAMILY_*",
        "LANRURUGI_API_TOKEN_*",
    ] {
        let keys: Vec<String> = deadpool_redis::redis::cmd("KEYS")
            .arg(pattern)
            .query_async(&mut conn)
            .await
            .unwrap_or_default();
        if !keys.is_empty() {
            let _: () = deadpool_redis::redis::cmd("DEL")
                .arg(keys)
                .query_async(&mut conn)
                .await
                .unwrap();
        }
    }
}

/// Returns just the refresh-cookie `value` (`token_id.secret`) from a login/refresh response's
/// truncated cookie list, without any attributes.
fn refresh_cookie_value(cookies: &[String]) -> &str {
    cookies
        .iter()
        .find(|c| c.starts_with(lanrurugi_core::session::REFRESH_COOKIE_NAME))
        .map(|c| c.split_once('=').map(|(_, v)| v).unwrap_or(c.as_str()))
        .expect("login/refresh must always set the refresh cookie")
}

/// Ages a rotated-away refresh token's `used_at` out of the 5-second grace window so this
/// integration test deterministically exercises the reuse-detection / burn-family path. The grace
/// window commit 28c62d2 intentionally forgives immediate same-token replays as benign
/// multi-tab races; this test is proving the out-of-grace reuse path.
async fn age_out_used_refresh_token(redis: &RedisDbs, refresh_cookie: &str) {
    let token_id = refresh_cookie
        .split('.')
        .next()
        .expect("refresh cookie must be token_id.secret");
    let repo = RefreshTokenRepository::new(redis.config.clone());
    let mut record = repo
        .get(token_id)
        .await
        .expect("failed to read rotated refresh token")
        .expect("rotated refresh token should still exist");
    record.used_at = Some(0);
    let raw = serde_json::to_string(&record).expect("RefreshTokenRecord must serialize");
    let key = format!("LANRURUGI_REFRESH_TOKEN_{token_id}");
    // Any TTL that outlives the test will do. Not `expires_at - issued_at`: with no absolute cap
    // (the default) `expires_at` is `NO_ABSOLUTE_EXPIRY` (`i64::MAX`), which Redis refuses.
    let ttl_secs: u64 = 3600;
    let mut conn = redis
        .config
        .get()
        .await
        .expect("failed to get Redis connection");
    let _: () = deadpool_redis::redis::AsyncCommands::set_ex(&mut conn, key, raw, ttl_secs)
        .await
        .expect("failed to age out rotated refresh token");
}

/// The cookies a browser would keep, as `name=value`: an expiring `Max-Age=0` one (e.g. the
/// bare pre-tag auth cookies a login retires) deletes rather than stores.
fn set_cookie_values(response: &axum::http::Response<axum::body::Body>) -> Vec<String> {
    response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter(|v| !v.contains("Max-Age=0"))
        .map(|v| v.split(';').next().unwrap_or(v).to_string())
        .collect()
}

/// The raw `Set-Cookie` strings (full attributes, not just `name=value`) — used to check `Path`
/// scoping specifically, which `set_cookie_values`' own truncation throws away.
fn raw_set_cookie_headers(response: &axum::http::Response<axum::body::Body>) -> Vec<String> {
    response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(|v| v.to_string())
        .collect()
}

fn cookie_header(cookies: &[String]) -> String {
    cookies.join("; ")
}

/// Filters a cookie-value list down to just the access-token cookie — used to simulate what a
/// real browser actually sends to an endpoint the refresh cookie's own narrower `Path` excludes
/// it from (e.g. `/api/logout`), rather than this test's own `cookie_header` helper incidentally
/// forwarding both regardless of Path, which would mask whether `logout`'s fid-from-access-token
/// path (not the refresh cookie) is what's actually doing the work.
fn access_token_cookie_only(cookies: &[String]) -> String {
    cookies
        .iter()
        .find(|c| c.starts_with(lanrurugi_core::session::COOKIE_NAME))
        .cloned()
        .expect("login/refresh must always set the access-token cookie")
}

async fn request(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    form_body: Option<&str>,
) -> axum::http::Response<axum::body::Body> {
    let mut builder = axum::http::Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(axum::http::header::COOKIE, cookie);
    }
    let body = if let Some(form_body) = form_body {
        builder = builder.header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        );
        axum::body::Body::from(form_body.to_string())
    } else {
        // `/token/refresh` intentionally accepts an empty body, but axum's `Form` extractor still
        // requires the form content-type header before it will attempt to decode zero bytes.
        if matches!(uri, "/api/token/refresh" | "/api/logout") {
            builder = builder.header(
                axum::http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            );
        }
        axum::body::Body::empty()
    };
    app.clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

/// Same shape as [`request`], but for issue #91's own Casbin-route-policy tests: a `cookie` for
/// Session auth, an optional `bearer` for API-token auth (never both at once in these tests), and
/// a JSON body instead of form-encoded — `create_token`/`change_password` both expect
/// `application/json`, not the login form's `application/x-www-form-urlencoded`.
async fn request_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    json_body: Option<&str>,
) -> axum::http::Response<axum::body::Body> {
    let mut builder = axum::http::Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(axum::http::header::COOKIE, cookie);
    }
    if let Some(bearer) = bearer {
        builder = builder.header(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {bearer}"),
        );
    }
    let body = if let Some(json_body) = json_body {
        builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
        axum::body::Body::from(json_body.to_string())
    } else {
        axum::body::Body::empty()
    };
    app.clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

/// The full lifecycle in one test (rather than split across several) because each step's Redis
/// state depends on the previous step's cookies — splitting would just mean re-deriving the same
/// login/refresh chain repeatedly.
#[tokio::test]
async fn login_then_protected_request_then_refresh_then_logout_revokes_everything() {
    let _guard = redis_state_lock().lock().await;
    let Some((app, redis)) = test_app().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    purge_all_refresh_and_api_tokens(&redis).await;

    // No credentials at all: the protected endpoint must refuse.
    let resp = request(&app, "GET", "/api/settings", None, None).await;
    assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);

    // Legacy's own default password (`auth.rs::DEFAULT_PASSWORD_HASH` is its bcrypt hash) — no
    // config override needed for a fresh test Redis instance.
    let login_resp = request(
        &app,
        "POST",
        "/api/login",
        None,
        Some("password=kamimamita"),
    )
    .await;
    assert_eq!(login_resp.status(), axum::http::StatusCode::OK);
    let login_cookies = set_cookie_values(&login_resp);
    assert_eq!(
        login_cookies.len(),
        3,
        "login must set access + refresh + stable device-id cookies, got: {login_cookies:?}"
    );
    assert!(login_cookies
        .iter()
        .any(|c| c.starts_with(lanrurugi_core::session::COOKIE_NAME)));
    assert!(login_cookies
        .iter()
        .any(|c| c.starts_with(lanrurugi_core::session::REFRESH_COOKIE_NAME)));

    // The refresh cookie must be scoped to only the one endpoint that reads it — a real browser
    // then never attaches it to any other request (including `/api/logout`, which deliberately
    // reads `fid` from the access token instead precisely so this scoping is possible — see that
    // handler's own docs).
    let refresh_set_cookie = raw_set_cookie_headers(&login_resp)
        .into_iter()
        .find(|c| c.starts_with(lanrurugi_core::session::REFRESH_COOKIE_NAME))
        .expect("refresh cookie must be set");
    assert!(
        refresh_set_cookie.contains("Path=/api/token/refresh"),
        "got: {refresh_set_cookie}"
    );
    let access_set_cookie = raw_set_cookie_headers(&login_resp)
        .into_iter()
        .find(|c| c.starts_with(lanrurugi_core::session::COOKIE_NAME))
        .expect("access cookie must be set");
    // `Path=/;` (with the trailing `;`), not just a `Path=/` prefix match — the refresh cookie's
    // own `Path=/api/token/refresh` would otherwise also satisfy a looser substring check.
    assert!(
        access_set_cookie.contains("Path=/;"),
        "got: {access_set_cookie}"
    );

    // The freshly issued access token authenticates a real protected endpoint.
    let protected_resp = request(
        &app,
        "GET",
        "/api/settings",
        Some(&cookie_header(&login_cookies)),
        None,
    )
    .await;
    assert_eq!(protected_resp.status(), axum::http::StatusCode::OK);

    // Refresh: rotates both cookies to new values.
    let refresh_resp = request(
        &app,
        "POST",
        "/api/token/refresh",
        Some(&cookie_header(&login_cookies)),
        None,
    )
    .await;
    assert_eq!(refresh_resp.status(), axum::http::StatusCode::OK);
    let rotated_cookies = set_cookie_values(&refresh_resp);
    assert_eq!(rotated_cookies.len(), 3);
    assert_ne!(
        rotated_cookies, login_cookies,
        "rotation must issue genuinely new cookie values, not repeat the old ones"
    );

    // Age the rotated-out parent token outside the 5-second grace window before replaying it.
    // The grace window (commit 28c62d2) would otherwise forgive this immediate replay as a
    // benign multi-tab race and return 200; this test is specifically checking the stronger
    // out-of-grace reuse-detection path.
    age_out_used_refresh_token(&redis, refresh_cookie_value(&login_cookies)).await;

    // The rotated access token also authenticates the protected endpoint.
    let protected_resp_2 = request(
        &app,
        "GET",
        "/api/settings",
        Some(&cookie_header(&rotated_cookies)),
        None,
    )
    .await;
    assert_eq!(protected_resp_2.status(), axum::http::StatusCode::OK);

    // Reuse detection: presenting the now-rotated-away original refresh cookie again must burn the
    // whole family, not just fail this one request.
    let reuse_resp = request(
        &app,
        "POST",
        "/api/token/refresh",
        Some(&cookie_header(&login_cookies)),
        None,
    )
    .await;
    assert_eq!(reuse_resp.status(), axum::http::StatusCode::UNAUTHORIZED);

    // The burn from reuse detection must have also invalidated the *rotated* refresh cookie (same
    // family) — the whole chain is dead, not just the token that was actually replayed.
    let refresh_after_burn = request(
        &app,
        "POST",
        "/api/token/refresh",
        Some(&cookie_header(&rotated_cookies)),
        None,
    )
    .await;
    assert_eq!(
        refresh_after_burn.status(),
        axum::http::StatusCode::UNAUTHORIZED,
        "reuse detection must burn the entire refresh-token family, not just the replayed token"
    );

    // A brand new login (independent of the burned family above) to verify logout's own explicit
    // revocation path, separately from reuse-detection's.
    let login_resp_2 = request(
        &app,
        "POST",
        "/api/login",
        None,
        Some("password=kamimamita"),
    )
    .await;
    assert_eq!(login_resp_2.status(), axum::http::StatusCode::OK);
    let cookies_2 = set_cookie_values(&login_resp_2);

    // Only the access-token cookie — matching what a real browser actually sends to `/api/logout`
    // once the refresh cookie is `Path`-scoped away from it (see the `Path=/api/token/refresh`
    // assertion above). If `logout` still depended on reading the refresh cookie itself, this
    // would silently no-op instead of actually revoking anything.
    let logout_resp = request(
        &app,
        "POST",
        "/api/logout",
        Some(&access_token_cookie_only(&cookies_2)),
        None,
    )
    .await;
    assert_eq!(logout_resp.status(), axum::http::StatusCode::OK);

    // The now-logged-out refresh cookie must no longer be redeemable.
    let refresh_after_logout = request(
        &app,
        "POST",
        "/api/token/refresh",
        Some(&cookie_header(&cookies_2)),
        None,
    )
    .await;
    assert_eq!(
        refresh_after_logout.status(),
        axum::http::StatusCode::UNAUTHORIZED,
        "logout must actually revoke the refresh-token family, not just clear the browser's cookies"
    );

    purge_all_refresh_and_api_tokens(&redis).await;
}

/// Issue #91's own consolidation of `require_api_key` + `require_session` into one Casbin-backed
/// check — end-to-end coverage that a real Session can reach a Session-only route
/// (`GET /api/tokens`, chosen since it's Session-only, needs no request body to reach the auth
/// check, *and* has no side effect once reached — `POST /database/drop`, this test's original
/// choice, actually ran a real `FLUSHDB` against every logical DB once the session's request got
/// past the auth check, since the point of this test is proving the request *reaches the
/// handler*, not stopping short of it. Under `cargo test --workspace`, that wiped
/// `settings_toggles.rs`'s own in-flight archive/tag-index fixtures in a separate OS process
/// against the same real Redis, causing its `guest_search_excludes_out_of_scope_archive_sharing_a_tag`
/// to intermittently see an empty search result — confirmed live via CI log inspection,
/// 2026-08-28) while a real Admin-role API token (created through the live `POST /tokens`
/// endpoint, not hand-built) gets `403 Forbidden`, mirroring
/// `authz::tests::admin_token_may_not_call_any_session_only_route`'s own unit-level coverage but
/// through the actual HTTP router this time — the exact case that regressed once already this
/// session (`require_api_key`'s `enable_pass: false` short-circuit briefly stopped routing
/// through `check_route` at all before this test existed).
#[tokio::test]
async fn session_only_route_rejects_a_real_admin_token_but_accepts_a_real_session() {
    let _guard = redis_state_lock().lock().await;
    let Some((app, redis)) = test_app().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    purge_all_refresh_and_api_tokens(&redis).await;

    let login_resp = request(
        &app,
        "POST",
        "/api/login",
        None,
        Some("password=kamimamita"),
    )
    .await;
    assert_eq!(login_resp.status(), axum::http::StatusCode::OK);
    let login_cookies = set_cookie_values(&login_resp);
    let cookie = cookie_header(&login_cookies);

    // A real Admin-role token, issued through the live endpoint (not fabricated) — the whole
    // point is exercising the exact same code path a real client would.
    let create_resp = request_json(
        &app,
        "POST",
        "/api/tokens",
        Some(&cookie),
        None,
        Some(r#"{"name":"authz-test-admin","role":"admin"}"#),
    )
    .await;
    assert_eq!(create_resp.status(), axum::http::StatusCode::OK);
    let create_bytes = axum::body::to_bytes(create_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let create_json: serde_json::Value = serde_json::from_slice(&create_bytes).unwrap();
    let raw_token = create_json["data"]["token"]
        .as_str()
        .expect("create_token must return the raw token value")
        .to_string();

    // The Admin token must be rejected — `GET /api/tokens` is Session-only regardless of role.
    let tokens_via_token =
        request_json(&app, "GET", "/api/tokens", None, Some(&raw_token), None).await;
    assert_eq!(
        tokens_via_token.status(),
        axum::http::StatusCode::FORBIDDEN,
        "an Admin-role API token must never reach a Session-only route"
    );

    // The real Session, by contrast, must be let through to the handler itself — asserting
    // anything other than 403 here (a real `200` from `list_tokens`, or even a `500` from the
    // handler's own logic) is enough to prove `check_route` didn't block it; this test isn't
    // about `list_tokens`'s own behavior once reached.
    let tokens_via_session =
        request_json(&app, "GET", "/api/tokens", Some(&cookie), None, None).await;
    assert_ne!(
        tokens_via_session.status(),
        axum::http::StatusCode::FORBIDDEN,
        "a real Session must not be blocked from a route it's explicitly allowed to reach"
    );

    // `GET /api/theme` — merged in *before* `require_api_key`'s layer (see `app.rs::build_app`'s
    // own docs) — must stay reachable with zero credentials at all, unaffected by anything above.
    let theme_resp = request(&app, "GET", "/api/theme", None, None).await;
    assert_eq!(
        theme_resp.status(),
        axum::http::StatusCode::OK,
        "an unauthenticated request to the public /theme endpoint must never be blocked by the \
         protected router's own Casbin check"
    );
    let theme_bytes = axum::body::to_bytes(theme_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let theme_json: serde_json::Value = serde_json::from_slice(&theme_bytes).unwrap();
    assert!(
        theme_json["admin_theme"].is_string(),
        "the public /theme endpoint must expose the admin's own theme as admin_theme for /login, \
         got: {theme_json}"
    );
    assert!(theme_json["theme"].is_string());
    assert!(theme_json["language"].is_string());

    purge_all_refresh_and_api_tokens(&redis).await;
}

/// 030: the resource snapshot lists every process, Redis internals and the plugin table, so it is
/// Session-only — same bar as 018's diagnostics routes. A real Admin-role API token gets a 403 with
/// no numbers in the body; a real session reaches the handler.
#[tokio::test]
async fn resource_snapshot_is_session_only_and_rejects_an_admin_token() {
    let _guard = redis_state_lock().lock().await;
    let Some((app, redis)) = test_app().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    purge_all_refresh_and_api_tokens(&redis).await;

    let login_resp = request(
        &app,
        "POST",
        "/api/login",
        None,
        Some("password=kamimamita"),
    )
    .await;
    assert_eq!(login_resp.status(), axum::http::StatusCode::OK);
    let cookie = cookie_header(&set_cookie_values(&login_resp));

    let create_resp = request_json(
        &app,
        "POST",
        "/api/tokens",
        Some(&cookie),
        None,
        Some(r#"{"name":"resources-test-admin","role":"admin"}"#),
    )
    .await;
    assert_eq!(create_resp.status(), axum::http::StatusCode::OK);
    let create_bytes = axum::body::to_bytes(create_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let create_json: serde_json::Value = serde_json::from_slice(&create_bytes).unwrap();
    let raw_token = create_json["data"]["token"]
        .as_str()
        .expect("create_token must return the raw token value")
        .to_string();

    for path in ["/api/resources", "/api/resources/stream"] {
        let via_token = request_json(&app, "GET", path, None, Some(&raw_token), None).await;
        assert_eq!(
            via_token.status(),
            axum::http::StatusCode::FORBIDDEN,
            "an Admin-role API token must not reach {path}"
        );
        let body = axum::body::to_bytes(via_token.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains("rss_bytes") && !text.contains("used_memory"),
            "a refused {path} must not leak numbers, got: {text}"
        );

        let via_session = request_json(&app, "GET", path, Some(&cookie), None, None).await;
        assert_ne!(
            via_session.status(),
            axum::http::StatusCode::FORBIDDEN,
            "a real session must not be blocked from {path}"
        );

        let anonymous = request(&app, "GET", path, None, None).await;
        assert_eq!(
            anonymous.status(),
            axum::http::StatusCode::UNAUTHORIZED,
            "an unauthenticated caller must not reach {path}"
        );
    }

    // The one-shot route answers with a real snapshot for the session, which is what proves the
    // policy let the handler run rather than merely not-403'ing it somewhere earlier.
    let snapshot = request_json(&app, "GET", "/api/resources", Some(&cookie), None, None).await;
    assert_eq!(snapshot.status(), axum::http::StatusCode::OK);
    let bytes = axum::body::to_bytes(snapshot.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        json["server"]["pid"].is_number(),
        "snapshot has a server pid"
    );
    assert!(
        json["build"]["profile"] == "debug" || json["build"]["profile"] == "release",
        "snapshot reports the build profile"
    );

    purge_all_refresh_and_api_tokens(&redis).await;
}

/// 007-guest-restricted-access, US1: with guest mode off (the default — no `guestmode` field ever
/// set on this fresh test Redis instance), an unauthenticated caller must still be rejected from
/// both an ordinary protected endpoint and a session-only one — password login has no way to be
/// disabled, and guest mode being off means there's no eligibility branch for this request to fall
/// into either.
#[tokio::test]
async fn unauthenticated_request_is_rejected_when_guest_mode_is_off() {
    let _guard = redis_state_lock().lock().await;
    let Some((app, redis)) = test_app().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    purge_all_refresh_and_api_tokens(&redis).await;

    let settings_resp = request(&app, "GET", "/api/settings", None, None).await;
    assert_eq!(
        settings_resp.status(),
        axum::http::StatusCode::UNAUTHORIZED,
        "an ordinary protected endpoint must reject an unauthenticated caller when guest mode is off"
    );

    let drop_resp = request(&app, "POST", "/api/database/drop", None, None).await;
    assert_eq!(
        drop_resp.status(),
        axum::http::StatusCode::UNAUTHORIZED,
        "a session-only endpoint must also reject an unauthenticated caller when guest mode is off"
    );
}

/// 007-guest-restricted-access, US2: once guest mode is genuinely on (a real `guestmode=1` config
/// field plus a real guest-visible category, not a unit-level `AuthContext` built by hand — see
/// `authz::tests::guest_visitor_is_read_only_and_cannot_download_raw_archives` for that narrower
/// coverage), an eligible unauthenticated caller reaches an ordinary read route but is still
/// rejected — `403`, not `401` — from a Session-only route, the same restriction `token_guest`
/// already has. Exercises the real end-to-end router (`procedure.rs`'s guest-eligibility branch +
/// `route_policy.csv`'s `guest_visitor` deny rules together), not just one half in isolation.
#[tokio::test]
async fn guest_visitor_reaches_ordinary_routes_but_not_session_only_ones() {
    let _guard = redis_state_lock().lock().await;
    let Some((app, redis)) = test_app().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    // Cross-*process* lock, not just this file's own in-process `redis_state_lock` above — see
    // `RedisTestLock`'s own docs. `cargo test --workspace` runs `settings_toggles.rs` (which also
    // writes the shared `guestmode` field) as a genuinely separate OS process against the exact
    // same real Redis instance; an in-process `Mutex` here is invisible to that other process,
    // confirmed live as a real intermittent CI failure, 2026-08-27.
    let guest_lock =
        lanrurugi_storage::test_support::RedisTestLock::acquire(&redis.config, "guestmode").await;
    purge_all_refresh_and_api_tokens(&redis).await;

    let mut conn = redis.config.get().await.unwrap();
    let _: () = deadpool_redis::redis::AsyncCommands::hset(
        &mut conn,
        lanrurugi_storage::keys::CONFIG_KEY,
        "guestmode",
        "1",
    )
    .await
    .unwrap();

    // `guest_has_any_visible_archive` (`lanrurugi-api::search`, c89ec44) requires a guest-visible
    // *static* category to actually contain a real archive, not just carry the flag — an empty
    // `archives: Vec::new()` category (this test's own original shape) makes that check return
    // `false` and 401 an otherwise-eligible guest, confirmed live via real CI failure, 2026-08-28.
    // `"9"` specifically — `settings_toggles.rs` (a separate OS process against the same real
    // Redis under `cargo test --workspace`) already claims `"1"`-`"8"` for its own archive-id
    // fixtures; reusing `"1"` here collided with its `in_scope_id` and caused a real, intermittent
    // CI-only failure (this test's own `archives.delete` racing that other file's still-in-flight
    // assertion against the same id), confirmed live via CI log inspection, 2026-08-28.
    let archive_id = "9".repeat(40);
    let repos = lanrurugi_api::Repositories::new(&redis);
    repos
        .archives
        .create_or_replace(&test_archive(&archive_id, "Guest Visible Archive"))
        .await
        .unwrap();

    let category = lanrurugi_core::entities::Category {
        // `CategoryRepository::list_all()` matches only `SET_??????????` (exactly 10 chars after
        // the prefix, real categories are `SET_<10-digit-unix-timestamp>` — see repository.rs's
        // own doc comment) — a non-conforming id here is silently invisible to `list_all()`,
        // which is exactly what made `require_api_key`'s own `categories.list_all()` guest-
        // eligibility check see zero categories and 401 an otherwise-eligible guest (found via
        // real CI log inspection, 2026-08-28, not a lock/timing issue as previously suspected).
        catid: lanrurugi_core::ids::CategoryId("SET_9992010001".to_string()),
        name: "Guest Visible".to_string(),
        search: None,
        archives: vec![lanrurugi_core::ids::ArchiveId(archive_id.clone())],
        pinned: false,
        visible_to_guest: true,
    };
    repos.categories.create_or_replace(&category).await.unwrap();

    let categories_resp = request(&app, "GET", "/api/categories", None, None).await;
    assert_eq!(
        categories_resp.status(),
        axum::http::StatusCode::OK,
        "an eligible guest_visitor must reach an ordinary read route"
    );

    // `"a"` is outside the id ranges both this file and `settings_toggles.rs` already use, so this
    // fixture cannot collide with a concurrently-running test's archive in the shared Redis.
    let out_of_scope_id = "a".repeat(40);
    repos
        .archives
        .create_or_replace(&test_archive(&out_of_scope_id, "Admin Only Archive"))
        .await
        .unwrap();

    // The aggregate bookmark listing backs the admin-only `/bookmarks` page; it must not be
    // reachable by an unauthenticated guest_visitor even though the Reader's per-archive bookmark
    // GET is whitelisted.
    let bookmarks_resp = request(&app, "GET", "/api/bookmarks", None, None).await;
    assert_eq!(
        bookmarks_resp.status(),
        axum::http::StatusCode::FORBIDDEN,
        "a guest_visitor must not enumerate admin bookmarks via the aggregate /api/bookmarks endpoint"
    );

    // Thumbnail URLs are exposed by that same admin bookmarks page; even if a guest obtains the URL
    // (e.g. from browser history/cache), the resource-level guest scope check must apply just like
    // metadata/files/page.
    let out_of_scope_thumb_resp = request(
        &app,
        "GET",
        &format!("/api/archives/{out_of_scope_id}/thumbnail"),
        None,
        None,
    )
    .await;
    assert_eq!(
        out_of_scope_thumb_resp.status(),
        axum::http::StatusCode::NOT_FOUND,
        "a guest_visitor must receive the same 404 as a nonexistent archive for an out-of-scope thumbnail"
    );

    let drop_resp = request(&app, "POST", "/api/database/drop", None, None).await;
    assert_eq!(
        drop_resp.status(),
        axum::http::StatusCode::FORBIDDEN,
        "a guest_visitor must never reach a Session-only route, even while otherwise eligible"
    );

    repos.categories.delete(&category.catid).await.unwrap();
    repos
        .archives
        .delete(&lanrurugi_core::ids::ArchiveId(out_of_scope_id))
        .await
        .unwrap();
    repos
        .archives
        .delete(&lanrurugi_core::ids::ArchiveId(archive_id))
        .await
        .unwrap();
    // Reset to `"0"`, not `HDEL` — this still runs under `guest_lock` above, but the field
    // becoming entirely absent (even briefly) risks a concurrently-running, *unlocked* test's own
    // `app` (a different `axum::Router` sharing this same real Redis) hitting `auth::load`'s hard
    // `MissingField` error via an unrelated request mid-flight. Restoring the same `"0"` default
    // `test_app()`'s own `HSETNX` would otherwise seed is a strictly safer no-op for every other
    // test than a window where the field doesn't exist at all.
    let _: () = deadpool_redis::redis::AsyncCommands::hset(
        &mut conn,
        lanrurugi_storage::keys::CONFIG_KEY,
        "guestmode",
        "0",
    )
    .await
    .unwrap();
    purge_all_refresh_and_api_tokens(&redis).await;
    guest_lock.release().await;
}

/// Test-only request helper for the cross-origin bridge test: sends a `Host` header so the app
/// sees the same backend through two different origins (`a.test` and `b.test`). `origin` is a bare
/// `scheme://host[:port]`; only the host[:port] part is used as the Host header.
async fn origin_request(
    app: &axum::Router,
    method: &str,
    uri: &str,
    origin: &str,
    cookies: Option<&str>,
    body: Option<&str>,
) -> axum::http::Response<axum::body::Body> {
    let host = origin
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(origin);
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(axum::http::header::HOST, host);
    if let Some(cookies) = cookies {
        builder = builder.header(axum::http::header::COOKIE, cookies);
    }
    let body = if let Some(body) = body {
        builder = builder.header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        );
        axum::body::Body::from(body.to_string())
    } else {
        axum::body::Body::empty()
    };
    app.clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

/// Active-login-device management: the Settings UI's own endpoints must be usable by a real
/// session, expose one row per login family with name/IP metadata, allow renaming, and revoke the
/// family immediately. Casbin's session-only restriction is covered in `authz` unit tests; this is
/// the end-to-end router-level counterpart.
#[tokio::test]
async fn active_login_devices_can_be_listed_renamed_and_revoked_by_a_session() {
    let _guard = redis_state_lock().lock().await;
    let Some((app, redis)) = test_app().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    purge_all_refresh_and_api_tokens(&redis).await;

    let login_resp = request(
        &app,
        "POST",
        "/api/login",
        None,
        Some("password=kamimamita"),
    )
    .await;
    assert_eq!(login_resp.status(), axum::http::StatusCode::OK);
    let cookies = set_cookie_values(&login_resp);
    let cookie = cookie_header(&cookies);

    let list_resp = request(&app, "GET", "/api/sessions", Some(&cookie), None).await;
    assert_eq!(list_resp.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(list_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let sessions: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let sessions = sessions.as_array().expect("GET /sessions returns an array");
    assert_eq!(
        sessions.len(),
        1,
        "one login should produce one active device"
    );
    let family_id = sessions[0]["family_id"]
        .as_str()
        .expect("session row must have a family_id")
        .to_string();
    assert_eq!(sessions[0]["current"], true);
    assert_eq!(sessions[0]["ip"], "127.0.0.1");
    assert!(!sessions[0]["name"].as_str().unwrap_or_default().is_empty());

    let rename_resp = request_json(
        &app,
        "PATCH",
        &format!("/api/sessions/{family_id}"),
        Some(&cookie),
        None,
        Some(r#"{"name":"Test workstation"}"#),
    )
    .await;
    assert_eq!(rename_resp.status(), axum::http::StatusCode::OK);

    let list_after_rename = request(&app, "GET", "/api/sessions", Some(&cookie), None).await;
    let body = axum::body::to_bytes(list_after_rename.into_body(), usize::MAX)
        .await
        .unwrap();
    let sessions: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(sessions[0]["name"], "Test workstation");
    assert_eq!(sessions[0]["custom_name"], "Test workstation");

    let revoke_resp = request_json(
        &app,
        "DELETE",
        &format!("/api/sessions/{family_id}"),
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(revoke_resp.status(), axum::http::StatusCode::OK);

    // Revoking *this* device is a logout, and revocation propagates immediately (see
    // `revoke_session`'s own `is_current` branch: it also clears both cookies, exactly like
    // `POST /logout`). This request deliberately keeps sending the now-dead cookie — what a browser
    // that ignored the clearing `Set-Cookie` would do — so the answer is an authentication failure,
    // not an empty list. Same shape as the logout test's own refresh-after-logout assertion.
    let list_after_revoke = request(&app, "GET", "/api/sessions", Some(&cookie), None).await;
    assert_eq!(
        list_after_revoke.status(),
        axum::http::StatusCode::UNAUTHORIZED,
        "a revoked session's cookie must stop working immediately"
    );

    // The revoked device is gone from the list, not merely unusable: a fresh login sees only
    // itself, under a different family.
    let relogin = request(
        &app,
        "POST",
        "/api/login",
        None,
        Some("password=kamimamita"),
    )
    .await;
    assert_eq!(relogin.status(), axum::http::StatusCode::OK);
    let new_cookie = cookie_header(&set_cookie_values(&relogin));
    let list_after_relogin = request(&app, "GET", "/api/sessions", Some(&new_cookie), None).await;
    assert_eq!(list_after_relogin.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(list_after_relogin.into_body(), usize::MAX)
        .await
        .unwrap();
    let sessions: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let sessions = sessions.as_array().expect("GET /sessions returns an array");
    assert_eq!(
        sessions.len(),
        1,
        "the revoked device must no longer be listed"
    );
    assert_ne!(sessions[0]["family_id"].as_str(), Some(family_id.as_str()));

    purge_all_refresh_and_api_tokens(&redis).await;
}

/// End-to-end cross-origin handoff with a single backend and two Host origins. This is the
/// `a.com`/`b.com` case: login on the auth origin, then visiting the trusted peer must establish a
/// local session on that peer and return the browser to it (not redirect it to the auth origin).
#[tokio::test]
async fn cross_origin_handoff_logs_the_peer_origin_in_and_returns_to_it() {
    let _guard = redis_state_lock().lock().await;
    let Some((app, redis)) = test_app().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    purge_all_refresh_and_api_tokens(&redis).await;
    {
        use deadpool_redis::redis::AsyncCommands;
        let mut conn = redis.config.get().await.unwrap();
        let _: () = conn
            .hset("LRR_CONFIG", "auth_origin", "http://a.test")
            .await
            .unwrap();
        let _: () = conn
            .hset(
                "LRR_CONFIG",
                "trusted_origins",
                "http://a.test\nhttp://b.test",
            )
            .await
            .unwrap();
        let _: () = conn
            .hset("LRR_CONFIG", "sso_auto_redirect", "1")
            .await
            .unwrap();
    }

    // Login on the auth origin.
    let login = origin_request(
        &app,
        "POST",
        "/api/login",
        "http://a.test",
        None,
        Some("password=kamimamita"),
    )
    .await;
    assert_eq!(login.status(), axum::http::StatusCode::OK);
    let auth_cookies = set_cookie_values(&login);
    let auth_cookie_header = cookie_header(&auth_cookies);

    // The peer origin is recognized as a trusted, non-auth origin.
    let config = origin_request(&app, "GET", "/api/auth/config", "http://b.test", None, None).await;
    assert_eq!(config.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(config.into_body(), usize::MAX)
        .await
        .unwrap();
    let config: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(config["sso_enabled"], true);
    assert_eq!(config["auto_redirect"], true);
    assert_eq!(config["current_origin_trusted"], true);
    assert_eq!(config["current_origin_is_auth_origin"], false);

    // Prepare on the peer sets a state cookie and gives us the auth-origin start URL.
    let prepare = origin_request(
        &app,
        "GET",
        "/api/auth/bridge/prepare?return_to=/reader/42",
        "http://b.test",
        None,
        None,
    )
    .await;
    assert_eq!(prepare.status(), axum::http::StatusCode::OK);
    let prepare_cookies = raw_set_cookie_headers(&prepare);
    let state_cookie = prepare_cookies
        .iter()
        .find(|cookie| cookie.starts_with("lanrurugi_sso_state="))
        .expect("prepare must set the SSO state cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let body = axum::body::to_bytes(prepare.into_body(), usize::MAX)
        .await
        .unwrap();
    let prepare: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let start_url = prepare["start_url"].as_str().unwrap();
    let start_uri = start_url
        .split_once("://a.test")
        .map(|(_, path)| path.to_string())
        .expect("start_url must point at the auth origin");

    // Start on the auth origin issues a one-time code and redirects back to the peer's callback.
    let start = origin_request(
        &app,
        "GET",
        &start_uri,
        "http://a.test",
        Some(&auth_cookie_header),
        None,
    )
    .await;
    assert_eq!(start.status(), axum::http::StatusCode::SEE_OTHER);
    let callback_location = start
        .headers()
        .get(axum::http::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .expect("start must redirect to the callback");
    let callback_uri = callback_location
        .split_once("://b.test")
        .map(|(_, path)| path.to_string())
        .expect("callback must point back at the peer origin");

    // Callback on the peer consumes the code, sets local cookies, and returns to the original path.
    let callback = origin_request(
        &app,
        "GET",
        &callback_uri,
        "http://b.test",
        Some(&state_cookie),
        None,
    )
    .await;
    assert_eq!(callback.status(), axum::http::StatusCode::SEE_OTHER);
    assert_eq!(
        callback
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("http://b.test/reader/42")
    );
    let peer_cookies = set_cookie_values(&callback);
    assert!(peer_cookies
        .iter()
        .any(|cookie| cookie.starts_with(lanrurugi_core::session::COOKIE_NAME)));
    assert!(peer_cookies
        .iter()
        .any(|cookie| cookie.starts_with(lanrurugi_core::session::REFRESH_COOKIE_NAME)));
    // The stable device identity must ride along too, so the peer origin shares the auth
    // origin's logical device: a later re-login there still inherits the custom device name
    // instead of showing up as a brand-new device (the exact localhost/127.0.0.1 symptom this
    // handoff exists to prevent).
    assert!(peer_cookies
        .iter()
        .any(|cookie| cookie.starts_with(lanrurugi_core::session::DEVICE_ID_COOKIE_NAME)));

    // The freshly issued peer-origin cookies authenticate a real request on that origin.
    let status = origin_request(
        &app,
        "GET",
        "/api/login/status",
        "http://b.test",
        Some(&cookie_header(&peer_cookies)),
        None,
    )
    .await;
    assert_eq!(status.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(status.into_body(), usize::MAX)
        .await
        .unwrap();
    let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status["logged_in"], true);

    // Cross-origin logout propagation: the handoff gave `b.test` a token in the *same* refresh
    // family, so burning that family on `a.test` must stop authenticating `b.test` on its very
    // next request — the access JWT alone is valid for four more hours and must not be what keeps
    // the peer signed in. This is the logout half of "equivalent origins are fully mirrored".
    let logout = origin_request(
        &app,
        "POST",
        "/api/logout",
        "http://a.test",
        Some(&auth_cookie_header),
        Some(""),
    )
    .await;
    assert_eq!(logout.status(), axum::http::StatusCode::OK);

    let status_after = origin_request(
        &app,
        "GET",
        "/api/login/status",
        "http://b.test",
        Some(&cookie_header(&peer_cookies)),
        None,
    )
    .await;
    assert_eq!(status_after.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(status_after.into_body(), usize::MAX)
        .await
        .unwrap();
    let status_after: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        status_after["logged_in"], false,
        "logging out on one equivalent origin must log the peer origin out too"
    );

    {
        use deadpool_redis::redis::AsyncCommands;
        let mut conn = redis.config.get().await.unwrap();
        let _: () = conn.hdel("LRR_CONFIG", "trusted_origins").await.unwrap();
        let _: () = conn.hdel("LRR_CONFIG", "sso_auto_redirect").await.unwrap();
    }
    purge_all_refresh_and_api_tokens(&redis).await;
}
