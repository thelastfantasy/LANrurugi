//! The Library's first `/search`, answered inside the page that will ask for it. The page is sent
//! at once; the search runs meanwhile and its result follows at the end of the same response, so
//! the browser loads the app and the server searches at the same time instead of one after the
//! other. The request is built from the address bar plus the `lrr_library` cookie (the browser's
//! saved sort and filters, mirrored there by the frontend) exactly as `initialLibrarySearchPath`
//! builds it; the frontend only uses the result when its own path is identical.

use std::time::Duration;

use axum::body::Body;
use axum::extract::{OriginalUri, Request};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::Router;
use lanrurugi_search::clean_query::clean_query;
use serde::Deserialize;
use tower::ServiceExt;

const PAGE_SIZE: u64 = 100;
const COOKIE: &str = "lrr_library";
/// A slow search must not hold the page's last bytes back for long: past this the page is closed
/// without the data and the app asks for it the usual way.
const SEARCH_BUDGET: Duration = Duration::from_secs(3);

/// The browser's saved Library settings, as `syncLibraryCookie` writes them: `null` where nothing
/// is saved, so the defaults apply on both sides.
#[derive(Debug, Deserialize)]
pub(crate) struct LibraryPrefs {
    sort: Option<String>,
    dir: Option<String>,
    hc: bool,
    gt: bool,
}

/// `None` without the cookie: the browser's saved sort is unknown, so no request would match.
pub(crate) fn prefs_from_headers(headers: &HeaderMap) -> Option<LibraryPrefs> {
    let value = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='))?;
    let json = percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .ok()?;
    serde_json::from_str(&json).ok()
}

fn url_param<'a>(query: &'a [(String, String)], name: &str) -> Option<&'a str> {
    query
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn parse_query(query: Option<&str>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// The search text the page applies, for the title as well as the request.
pub(crate) fn applied_filter(query: Option<&str>) -> String {
    clean_query(url_param(&parse_query(query), "q").unwrap_or(""))
}

/// `initialLibrarySearchPath` (`apps/frontend/src/lib/librarySearch.ts`), step for step.
pub(crate) fn library_search_path(query: Option<&str>, prefs: &LibraryPrefs) -> String {
    let params = parse_query(query);
    let applied = clean_query(url_param(&params, "q").unwrap_or(""));
    let selected = url_param(&params, "c").unwrap_or("");
    let sortby = url_param(&params, "sort")
        .or(prefs.sort.as_deref())
        .unwrap_or("date_added");
    let order = match url_param(&params, "sortdir") {
        Some(dir @ ("asc" | "desc")) => dir,
        _ => prefs.dir.as_deref().unwrap_or("desc"),
    };
    let order = if sortby == "relevance" { "asc" } else { order };
    // `Number(p)`: blank is 0, surrounding spaces are ignored, only a positive integer counts.
    let page = url_param(&params, "p")
        .and_then(|p| p.trim().parse::<f64>().ok())
        .filter(|p| p.fract() == 0.0 && *p > 0.0)
        .map_or(0, |p| p as u64 - 1);
    let builtin = match selected {
        "SOURCE_ONLY" => "has:source",
        "NO_SOURCE_ONLY" => "-has:source",
        "DUPLICATE_ONLY" => "has:duplicate-pages",
        _ => "",
    };
    let is_builtin = matches!(
        selected,
        "NEW_ONLY"
            | "UNTAGGED_ONLY"
            | "UNCATEGORIZED_ONLY"
            | "TANKOUBON_ONLY"
            | "SOURCE_ONLY"
            | "NO_SOURCE_ONLY"
            | "DUPLICATE_ONLY"
    );
    let filter = [applied.as_str(), builtin]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // A saved search's pinned layout travels in the address bar (`hide_read`/`group_tanks`), so the
    // first search the page requests already uses it, without that layout being stored on the account.
    let url_flag = |key: &str| match url_param(&params, key) {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    };
    let hide_completed = url_flag("hide_read").unwrap_or(prefs.hc);
    let group_tanks = url_flag("group_tanks").unwrap_or(prefs.gt);

    let mut out = url::form_urlencoded::Serializer::new(String::new());
    if !filter.is_empty() {
        out.append_pair("filter", &filter);
    }
    if !is_builtin && !selected.is_empty() {
        out.append_pair("category", selected);
    }
    if !sortby.is_empty() {
        out.append_pair("sortby", sortby);
    }
    if !order.is_empty() {
        out.append_pair("order", order);
    }
    out.append_pair("start", &(page * PAGE_SIZE).to_string());
    for (flag, name) in [
        (selected == "NEW_ONLY", "newonly"),
        (selected == "UNTAGGED_ONLY", "untaggedonly"),
        (selected == "TANKOUBON_ONLY", "tankonly"),
        (hide_completed, "hidecompleted"),
    ] {
        if flag {
            out.append_pair(name, "true");
        }
    }
    if !group_tanks {
        out.append_pair("groupby_tanks", "false");
    }
    format!("/search?{}", out.finish())
}

/// Runs `path` through the API exactly as the browser's own request would go: same cookies, same
/// client address, same authentication and guest scoping. Only a 200 body is kept.
pub(crate) async fn run(
    api: Router,
    path: &str,
    headers: &HeaderMap,
    mut extensions: axum::http::Extensions,
) -> Option<bytes::Bytes> {
    let uri: axum::http::Uri = format!("/api{path}").parse().ok()?;
    extensions.remove::<OriginalUri>();
    let mut request = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .ok()?;
    *request.extensions_mut() = extensions;
    let inner = request.headers_mut();
    for (name, value) in headers {
        if name != header::ACCEPT
            && name != header::ACCEPT_ENCODING
            && name != header::IF_NONE_MATCH
            && name != header::IF_MODIFIED_SINCE
        {
            inner.append(name, value.clone());
        }
    }
    inner.insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/json"),
    );
    let response = tokio::time::timeout(SEARCH_BUDGET, api.oneshot(request))
        .await
        .ok()?
        .ok()?;
    if response.status() != StatusCode::OK {
        return None;
    }
    axum::body::to_bytes(response.into_body(), 32 * 1024 * 1024)
        .await
        .ok()
}

/// The `<script>` the frontend reads (`takeInitialSearch`). `<` inside the JSON is escaped so no
/// value can close the element early.
pub(crate) fn data_script(path: &str, body: &[u8]) -> String {
    let json = String::from_utf8_lossy(body).replace('<', "\\u003c");
    let path = path.replace('&', "&amp;").replace('"', "&quot;");
    format!(
        r#"<script type="application/json" id="lrr-initial-search" data-path="{path}">{json}</script>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs(sort: Option<&str>, dir: Option<&str>, hc: bool, gt: bool) -> LibraryPrefs {
        LibraryPrefs {
            sort: sort.map(str::to_string),
            dir: dir.map(str::to_string),
            hc,
            gt,
        }
    }

    #[test]
    fn builds_the_same_path_as_the_frontend() {
        let defaults = prefs(None, None, false, true);
        assert_eq!(
            library_search_path(None, &defaults),
            "/search?sortby=date_added&order=desc&start=0"
        );
        assert_eq!(
            library_search_path(
                Some("q=%E3%83%95%E3%82%A8%E3%82%BF%E3%82%AD%E3%82%B7)%5D%20%E3%83%8F%E3%82%A4"),
                &defaults
            ),
            "/search?filter=%E3%83%95%E3%82%A8%E3%82%BF%E3%82%AD%E3%82%B7+%E3%83%8F%E3%82%A4&sortby=date_added&order=desc&start=0"
        );
        assert_eq!(
            library_search_path(
                Some("q=a&sort=relevance&sortdir=desc&p=3&c=SOURCE_ONLY"),
                &prefs(Some("title"), Some("asc"), true, false)
            ),
            "/search?filter=a+has%3Asource&sortby=relevance&order=asc&start=200&hidecompleted=true&groupby_tanks=false"
        );
        assert_eq!(
            library_search_path(
                Some("c=SET_1&p=0"),
                &prefs(Some("artist"), Some("asc"), false, true)
            ),
            "/search?category=SET_1&sortby=artist&order=asc&start=0"
        );
        assert_eq!(
            library_search_path(Some("c=TANKOUBON_ONLY"), &defaults),
            "/search?sortby=date_added&order=desc&start=0&tankonly=true"
        );
        assert_eq!(
            library_search_path(Some("c=DUPLICATE_ONLY"), &defaults),
            "/search?filter=has%3Aduplicate-pages&sortby=date_added&order=desc&start=0"
        );
        // A saved search's pinned layout rides in the address bar; it overrides the cookie for
        // this request without the account's preferences being touched.
        assert_eq!(
            library_search_path(Some("hide_read=1&group_tanks=0"), &defaults),
            "/search?sortby=date_added&order=desc&start=0&hidecompleted=true&groupby_tanks=false"
        );
    }

    #[test]
    fn reads_the_cookie_the_frontend_writes() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "a=1; lrr_library=%7B%22sort%22%3A%22title%22%2C%22dir%22%3Anull%2C%22hc%22%3Atrue%2C%22gt%22%3Afalse%7D"
                .parse()
                .unwrap(),
        );
        let prefs = prefs_from_headers(&headers).unwrap();
        assert_eq!(prefs.sort.as_deref(), Some("title"));
        assert_eq!(prefs.dir, None);
        assert!(prefs.hc && !prefs.gt);
        assert!(prefs_from_headers(&HeaderMap::new()).is_none());
    }

    #[test]
    fn data_script_cannot_be_closed_by_a_value() {
        let script = data_script("/search?a=1&b=2", br#"{"t":"</script><b>"}"#);
        assert_eq!(
            script,
            r#"<script type="application/json" id="lrr-initial-search" data-path="/search?a=1&amp;b=2">{"t":"\u003c/script>\u003cb>"}</script>"#
        );
    }
}
