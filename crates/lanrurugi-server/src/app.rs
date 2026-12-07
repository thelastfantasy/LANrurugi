//! Axum app skeleton and router assembly. Endpoint handlers themselves live in `lanrurugi-api`
//! (per `plan.md`'s Project Structure); this module wires that router into the process: shared
//! state, the auth middleware (only applied to `/api/*`, matching legacy's OpenAPI-scoped auth —
//! static assets and the SPA shell are not behind the API key), and tracing.
//!
//! `/api/login` and `/api/logout` are merged in *before* the auth layer is applied, so they alone
//! stay reachable without a valid key/session (see `lanrurugi_api::login`'s docs) while every
//! other `/api/*` route stays behind it.

use std::convert::Infallible;
use std::path::PathBuf;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use futures::StreamExt;
use lanrurugi_api::{settings::fetch_theme_for_html_injection, AppState};
use tower::{service_fn, Service};

use crate::initial_search;
use crate::page_title;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use lanrurugi_api::cors::apply_cors;
use lanrurugi_api::procedure::require_api_key;

/// `static_dir`, when present, is the built frontend (`frontend/dist` — the Docker image's
/// `LANRURUGI_STATIC_DIR`) served for every route `/api` doesn't claim, with unmatched paths
/// falling back to `index.html` (standard SPA pattern: a client-side route like `/library`
/// otherwise 404s at the file-server layer since no literal `library` file exists). `None` (the
/// local-dev default, when running the API against Vite's own separate dev server instead) means
/// this binary serves API-only — a design decision, not a missing feature.
///
/// `docs_dir`, when present, is the pre-generated plugin-authoring SDK reference (`deno doc
/// --html` output — the Docker image's `LANRURUGI_DOCS_DIR`, built fresh from
/// `crates/lanrurugi-plugin/dispatcher/{plugin-sdk,dispatcher}.ts` at image-build time by the
/// `Dockerfile`'s own `docs-builder` stage; see `mise run plugin-sdk-docs` for the same generation
/// step run locally) served under `/docs`, `nest`-ed (not the catch-all `static_dir` fallback)
/// so it's matched *before* the SPA fallback ever sees it.
pub fn build_app(
    state: AppState,
    static_dir: Option<PathBuf>,
    docs_dir: Option<PathBuf>,
) -> Router {
    // Cloned before `.with_state` moves the original — `serve_index`'s own closure below (registered
    // well after `state` would otherwise be gone) needs its own copy of the same shared `AppState`.
    let index_state = state.clone();
    // Also cloned before `.with_state` below moves `state` — `opensearch::router()` needs its own
    // copy, mounted at the bare (non-`/api`-nested) top level (see that module's own docs on why
    // it must be reachable without going through `require_api_key` at all).
    let opensearch_state = state.clone();
    // Health is a top-level, unauthenticated endpoint; it needs its own state copy for the same
    // reason as opensearch/index above, and it must be cloned before `state` is moved into the
    // API auth/cors layers.
    let health_state = state.clone();
    // Every `/api/*` route — including the ones previously merged as "public" routers (login,
    // theme, info, version) — now goes through the same `require_api_key` middleware and the same
    // Casbin `route_policy.csv`. Public bootstrap routes are allowed by explicit `anonymous` /
    // `guest_visitor` policy rules; protected routes remain deny-by-default for those subjects.
    let api = lanrurugi_api::login::router()
        .merge(lanrurugi_api::settings::public_router())
        .merge(lanrurugi_api::misc::public_router())
        .merge(lanrurugi_api::version::public_router())
        .merge(lanrurugi_api::router())
        // An unknown `/api/*` path is a JSON 404, not the SPA's `index.html` with a 200 — a client
        // parsing that HTML as JSON reports "data unavailable" for what is really a missing route.
        // Inside the auth layer, so an anonymous caller is refused before it can probe for routes.
        .fallback(|| async {
            lanrurugi_api::common::not_found("api_not_found", "No such API endpoint.")
        })
        // After auth (source order: the layer added first runs last) — an unauthenticated caller
        // gets its usual 401 rather than a 503 that would leak that a restore is running.
        .layer(axum::middleware::from_fn_with_state(
            state.restore_gate.clone(),
            lanrurugi_api::procedure::restore_write_gate,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_api_key,
        ))
        // Outermost-but-one: records a 5xx as a diagnostics event (specs/018). Placed after auth so
        // a refused request is never reported as a server fault.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            lanrurugi_api::diagnostics::capture_5xx,
        ))
        .with_state(state.clone())
        // Outermost `/api/*` layer, before `require_api_key` — a preflight `OPTIONS` request must
        // never reach the auth check (see `cors::apply_cors`'s own docs).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            apply_cors,
        ));

    // The same API under the same prefix, for the search `serve_index` answers inside the page —
    // nested like the real one so route policy sees `/api/search`.
    let index_api = Router::new().nest("/api", api.clone());
    let mut router = Router::new()
        .nest("/api", api)
        .merge(lanrurugi_api::health::router().with_state(health_state))
        .merge(lanrurugi_api::opensearch::router().with_state(opensearch_state));

    // Outermost: a request that arrived on the download-only host name may only fetch downloads,
    // and cross-origin reads of a share's media are answered with the headers a reader needs.
    router = router
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            lanrurugi_api::download_host::restrict_to_downloads,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state,
            lanrurugi_api::download_host::share_media_cors,
        ));

    // The scanner reads this to decide whether it should be taking new work right now. Applied to
    // the whole router, not just the API: a reader flipping pages only issues GETs, and the scan has
    // to yield to those too (`lanrurugi_core::activity`).
    router = router.layer(axum::middleware::from_fn(note_activity));

    if let Some(dir) = docs_dir {
        router = router.nest_service("/docs", ServeDir::new(dir));
    }

    if let Some(dir) = static_dir {
        // `ServeDir::fallback` (a method on `ServeDir` itself), not `Router::fallback` — the two
        // look interchangeable but aren't: a `Router` only ever has *one* fallback slot, so a
        // second `.fallback()`/`.fallback_service()` call replaces the first rather than chaining
        // after it (confirmed live: an earlier version of this wired `ServeDir` via
        // `Router::fallback_service` and `serve_index` via a later `Router::fallback`, and the
        // second call silently discarded the first — `ServeDir` never got a chance to serve real
        // assets like `/assets/app.js` at all, they all fell straight through to `serve_index`
        // instead, a real regression caught by `static_frontend_is_served_with_spa_fallback`).
        // `ServeDir::fallback` is the one designed for exactly this: it's `ServeDir`'s own inner
        // fallback, invoked only when *that* `ServeDir` finds no matching file, so it composes
        // into one single `Service` to hand to `Router::fallback_service`.
        //
        // `tower::service_fn` wraps `serve_index` as a plain `tower::Service` — `index_state`/`dir`
        // are captured by the inner closure directly, not via axum's own `State<AppState>`
        // extractor, since by this point `router` (built from `api.with_state(state)` above) is
        // already `Router<()>` (axum's own convention: `Router<S>` means "still missing an `S`", so
        // `.with_state` having already run means there's no `AppState` left for a handler
        // registered from here on to extract). `index_state`, cloned from the original `state`
        // before it was moved into `.with_state` above, sidesteps that entirely. `serve_index`
        // replaces `index.html`'s inline anti-flash-of-default-theme script's placeholder with the
        // real, current theme instead of serving the file's static bytes verbatim — see that
        // handler's own docs.
        let index_dir = dir.clone();
        let fallback = service_fn(move |req: Request| {
            let state = index_state.clone();
            let dir = index_dir.clone();
            let api = index_api.clone();
            let headers = req.headers().clone();
            let path = req.uri().path().to_string();
            let query = req.uri().query().map(str::to_string);
            let extensions = req.extensions().clone();
            async move {
                let request = IndexRequest {
                    path,
                    query,
                    headers,
                    extensions,
                };
                Ok::<_, Infallible>(serve_index(state, dir, api, request).await)
            }
        });
        // `append_index_html_on_directories(false)` — without this, `ServeDir`'s own default
        // behavior resolves a directory request (including `/` itself) straight to a literal
        // `index.html` byte-for-byte, *before* ever consulting `.fallback`, so the exact file this
        // whole mechanism exists to template never actually reaches `serve_index` at all — a real
        // regression caught live: a request to `/` was returning the raw `__SERVER_THEME__`
        // placeholder, unsubstituted, while a request to an unmatched SPA route like `/library`
        // (which `ServeDir` has no literal file for) worked correctly. Turning this off makes every
        // directory request 404 out of `ServeDir` the same way a missing file does, so `/` gets the
        // same `serve_index` treatment as any other unmatched route.
        let static_service = ServeDir::new(dir.clone())
            .append_index_html_on_directories(false)
            .fallback(fallback);
        router = router.fallback_service(tower::service_fn(move |req: Request| {
            let path = req.uri().path().to_owned();
            let mut service = static_service.clone();
            async move {
                let if_none_match = req
                    .headers()
                    .get(axum::http::header::IF_NONE_MATCH)
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.trim().to_owned());
                let response = service.call(req).await?;
                // Convert to axum's `Response<Body>` so we can conditionally empty the body for
                // ETag revalidation 304s and still keep one return type.
                let mut response = response.map(axum::body::Body::new);
                // Hashed production assets can be cached almost forever; legacy themes/CSS are
                // versioned by filename in this codebase's own release cycle, so a much shorter
                // cache is still safe and makes mobile page loads noticeably snappier.
                let cache = if path.starts_with("/assets/") {
                    "public, max-age=31536000, immutable"
                } else if path.starts_with("/legacy/") || path == "/favicon.svg" {
                    // These files are not content-hashed, so a browser-facing max-age would show
                    // stale CSS/themes after an upgrade. Let the browser cache only as a
                    // revalidation hint (`Last-Modified` from ServeDir, 304 on unchanged files).
                    "no-cache"
                } else {
                    "no-cache"
                };
                // `serve_index` sets its own: its pages carry the caller's search results.
                if !response
                    .headers()
                    .contains_key(axum::http::header::CACHE_CONTROL)
                {
                    response.headers_mut().insert(
                        axum::http::header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static(cache),
                    );
                }
                // Static files get a weak ETag based on ServeDir's Last-Modified. This lets the
                // browser revalidate with If-None-Match and receive 304 instead of re-downloading
                // unchanged CSS/JS/theme assets.
                if response.status().is_success() {
                    let last_modified = response
                        .headers()
                        .get(axum::http::header::LAST_MODIFIED)
                        .and_then(|v| v.to_str().ok())
                        .map(|v| v.to_owned());
                    if let Some(last_modified) = last_modified {
                        let etag = format!("W/\"{last_modified}\"");
                        response.headers_mut().insert(
                            axum::http::header::ETAG,
                            axum::http::HeaderValue::from_str(&etag)
                                .unwrap_or(axum::http::HeaderValue::from_static("")),
                        );
                        if if_none_match.as_deref() == Some(etag.as_str()) {
                            *response.status_mut() = axum::http::StatusCode::NOT_MODIFIED;
                            *response.body_mut() = axum::body::Body::empty();
                        }
                    }
                }
                Ok::<_, Infallible>(response)
            }
        }));
    }

    // One Sentry transaction per HTTP request, with the request url/method as its own fields —
    // this is what makes the tracker's Performance view cover *every* endpoint rather than only the
    // hand-instrumented ones (`translation.page`). It sits outside `TraceLayer` so the transaction
    // spans the whole request including the tracing span, and outside the auth layer so a refused
    // request still shows up as a 401/403 rather than as a hole in the data.
    //
    // `capture_request_trace` sits *inside* it on purpose: the transaction is installed in the
    // hub's thread-local scope during the Sentry layer's own first poll, so this middleware (first
    // polled immediately afterwards, on the same thread) is the earliest place that can reliably
    // read it and hand it to the rest of the request's task — which is what lets a model call
    // report itself inside this trace instead of as an unrelated transaction. See that module's
    // own docs.
    router
        .layer(axum::middleware::from_fn(
            lanrurugi_api::trace_context::capture_request_trace,
        ))
        .layer(sentry_tower::SentryHttpLayer::new().enable_transaction())
        // A hub per request, outside the HTTP layer as `sentry_tower` requires: that layer adds an
        // event processor holding a copy of the request's headers to the *current* scope on every
        // request and never removes it, so without its own hub each request left one behind on
        // the worker thread's scope (memory grew ~4 MiB/hour on the NAS, and with every request).
        .layer(sentry_tower::NewSentryLayer::<
            axum::http::Request<axum::body::Body>,
        >::new_from_top())
        .layer(TraceLayer::new_for_http())
}

/// Serves `{dir}/index.html` with its inline anti-flash-of-default-theme `<script id="theme-init"
/// data-theme="">`'s empty `data-theme` attribute (see that file's own docs) filled in with the
/// real current theme — read fresh on every request (not cached at startup) so a theme change from
/// the Settings page takes effect on the very next page load, matching every other place this app
/// reads live settings rather than a boot-time snapshot. `/login` always receives the admin's own
/// theme even when guest mode is on; other SPA routes keep the guest-eligible effective theme.
/// Falls back to serving the file byte-for-byte unmodified (the script's own client-side JS then
/// falls back to its `localStorage` cache, then `modern.css` — see `index.html`) whenever either
/// step can't complete: the file is missing/unreadable, or the Redis lookup fails/returns an
/// unrecognized value. A broken index page would be far worse than one that occasionally still has
/// to flash once.
/// Marks the instance as "in use" for the background scanner's idle gate. Cheap on purpose: one
/// relaxed atomic store per request, nothing allocated, no await point added to the request path.
async fn note_activity(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    lanrurugi_core::activity::note_request();
    next.run(request).await
}

/// What `serve_index` needs of the page request.
struct IndexRequest {
    path: String,
    query: Option<String>,
    headers: axum::http::HeaderMap,
    extensions: axum::http::Extensions,
}

/// The archive id of a `/reader/{id}` or `/edit/{id}` page (an archive, not a tankoubon).
fn archive_page_id<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let id = path.strip_prefix(prefix)?.trim_end_matches('/');
    (id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

/// The archive's title as the visitor's own metadata request would answer it, so an archive they
/// may not see (guest scoping, an ingest still hidden) never names itself here.
async fn archive_title(
    api: Router,
    id: &str,
    headers: &axum::http::HeaderMap,
    extensions: axum::http::Extensions,
) -> Option<String> {
    let body = initial_search::run(
        api,
        &format!("/archives/{id}/metadata"),
        headers,
        extensions,
    )
    .await?;
    let value: serde_json::Value = serde_json::from_slice(&body).ok()?;
    value["title"].as_str().map(str::to_string)
}

async fn serve_index(
    state: AppState,
    dir: PathBuf,
    api: Router,
    request: IndexRequest,
) -> Response {
    let IndexRequest {
        path: request_path,
        query,
        headers,
        extensions,
    } = request;
    // The embed card is its own page (`embed.html`), not the library app: a site framing many
    // cards must not start the whole app once per card.
    let page = if request_path.starts_with("/embed/") {
        "embed.html"
    } else {
        "index.html"
    };
    let path = dir.join(page);
    let html = match tokio::fs::read_to_string(&path).await {
        Ok(html) => html,
        Err(_) => return not_found(),
    };
    // Targets the specific, unambiguous `id="theme-init" data-theme=""` attribute value, not a
    // placeholder string anywhere in the file's prose/script body — an earlier version of this
    // used a bare `__SERVER_THEME__` JS-string-literal placeholder instead, and a documentation
    // comment elsewhere in `index.html` happened to also spell out that exact text, which the
    // naive first-match string replace silently rewrote instead of the real assignment (confirmed
    // live via a real curl against a real running server: the script's actual behavior was
    // completely untouched while the response looked correct at a glance). An HTML attribute value
    // has no such ambiguity to begin with — nothing else in a well-formed HTML document could
    // plausibly contain the literal substring `data-theme=""`.
    // `format!` here does no HTML-attribute escaping of its own — the only thing standing between
    // `theme` and a real attribute-breakout injection (a `"` in the value closing the attribute
    // early, e.g. `fetch_theme_for_html_injection`'s own doc comment's `"><script>...` example) is
    // that function's `KNOWN_THEME_FILES` whitelist upstream, which guarantees `theme` is always
    // exactly one of five fixed, quote-free filenames. This function must never be handed an
    // unvalidated theme string — use `fetch_theme_for_html_injection`, never plain `fetch_theme`,
    // for anything that ends up here.
    let placeholder = r#"id="theme-init" data-theme="""#;
    let html = match fetch_theme_for_html_injection(&state, &headers, &request_path).await {
        Some(theme) => html.replacen(
            placeholder,
            &format!(r#"id="theme-init" data-theme="{theme}""#),
            1,
        ),
        None => html,
    };
    let html = match (
        page,
        lanrurugi_api::settings::fetch_html_title_for_injection(&state).await,
    ) {
        ("index.html", Some(title)) => {
            // The Library shows its search text in the title and the reader its archive's; writing
            // it here keeps the tab title from changing a moment after the page opens.
            let page_name = if request_path == "/" {
                initial_search::applied_filter(query.as_deref())
            } else if let Some(id) = archive_page_id(&request_path, "/reader/") {
                archive_title(api.clone(), id, &headers, extensions.clone())
                    .await
                    .unwrap_or_default()
            } else if let Some(id) = archive_page_id(&request_path, "/edit/") {
                match archive_title(api.clone(), id, &headers, extensions.clone()).await {
                    Some(archive) => {
                        let setting = lanrurugi_api::settings::fetch_language(&state).await;
                        let accept = headers
                            .get(header::ACCEPT_LANGUAGE)
                            .and_then(|v| v.to_str().ok());
                        let language = page_title::interface_language(setting.as_deref(), accept);
                        page_title::editing(language, &archive)
                    }
                    None => String::new(),
                }
            } else {
                String::new()
            };
            let title = if page_name.is_empty() {
                title
            } else {
                format!(
                    "{title} - {}",
                    lanrurugi_api::settings::escape_html(&page_name)
                )
            };
            html.replacen(
                "<title>LANrurugi</title>",
                &format!("<title>{title}</title>"),
                1,
            )
        }
        _ => html,
    };
    let initial_search = match (page, request_path.as_str()) {
        ("index.html", "/") => initial_search::prefs_from_headers(&headers)
            .map(|prefs| initial_search::library_search_path(query.as_deref(), &prefs)),
        _ => None,
    };
    let body = match (initial_search, html.rfind("</body>")) {
        (Some(search_path), Some(split)) => {
            let tail = html[split..].to_string();
            let mut head = html;
            head.truncate(split);
            let rest = async move {
                let data = initial_search::run(api, &search_path, &headers, extensions)
                    .await
                    .map(|body| initial_search::data_script(&search_path, &body))
                    .unwrap_or_default();
                Ok::<_, Infallible>(bytes::Bytes::from(format!("{data}{tail}")))
            };
            Body::from_stream(
                futures::stream::once(std::future::ready(Ok::<_, Infallible>(bytes::Bytes::from(
                    head,
                ))))
                .chain(futures::stream::once(rest)),
            )
        }
        _ => Body::from(html),
    };
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response();
    // The theme, title and embedded search depend on who is asking: no shared cache may keep it.
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-cache"),
    );
    // 017 FR-013b: a share page's address carries its code, so it is never sent as a referrer.
    if request_path.starts_with("/s/") || request_path.starts_with("/embed/") {
        response.headers_mut().insert(
            header::REFERRER_POLICY,
            header::HeaderValue::from_static("no-referrer"),
        );
    }
    // FR-030: the embed card is the one page meant to be framed by other sites.
    if request_path.starts_with("/embed/s/") {
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            header::HeaderValue::from_static("frame-ancestors *"),
        );
    }
    response
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "index.html not found").into_response()
}
