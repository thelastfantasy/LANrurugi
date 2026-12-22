/// <reference types="../../../plugins/legacy-globals.d.ts" />
/**
 * # LANrurugi Plugin SDK
 *
 * A plugin is a single `.ts` file dropped under `plugins/<category>/` (or uploaded through
 * `POST /plugins/upload`, which lands in `plugins/custom/<category>/` instead — see
 * `lanrurugi-api::plugins::upload_plugin`). It runs inside its own Deno subprocess
 * (`crates/lanrurugi-plugin/src/pool.rs`), started with exactly the `--allow-net`/`--allow-read`
 * grant its own {@linkcode PluginInfoResult.declared_permissions} asked for — nothing broader
 * (constitution Principle IV). This module documents that contract as real, type-checked TS
 * (generate a browsable copy with `mise run plugin-sdk-docs`) rather than free-hand prose, so it
 * can't drift from what the host (`lanrurugi-api::plugins`) and the dispatcher
 * (`dispatcher.ts`, doc'd alongside this file) actually do.
 *
 * Every plugin file must export exactly two things:
 *
 * 1. `pluginInfo()`, returning {@linkcode PluginInfoResult} — synchronous, no side effects. Called by
 *    itself in a disposable zero-permission subprocess just to read a plugin's own metadata
 *    (`lanrurugi_plugin::pool::PluginPool::plugin_info`) — must not assume `fetch`/file access
 *    are available even if `declared_permissions` asks for them.
 * 2. One `kind`-dependent entry point, matching {@linkcode PluginInfoResult.type}:
 *    - `"metadata"` → `execMetadata(hostArgs)`, resolving to {@linkcode MetadataResult}
 *    - `"login"` → `execLogin(hostArgs)`, resolving to {@linkcode LoginResult}
 *    - `"download"` → `execDownload(hostArgs)`, resolving to {@linkcode DownloadResult}
 *    - `"script"` → `runScript(hostArgs): Promise<unknown>` — legacy's own three Scripts plugins
 *      (FolderToCat/SourceFinder/nHentaiSourceConverter) are reimplemented as native Rust
 *      endpoints instead (`lanrurugi-api::scripts`) rather than shipped as real `.ts` files under
 *      `plugins/script/`, so this entry point currently has no worked example in this repo — a
 *      third-party script plugin uploaded via `POST /plugins/upload` would still be dispatched
 *      through this same generic path, though.
 *
 * A `"download"`-type plugin MAY additionally export `pluginOptions()`, returning
 * {@linkcode PluginOptionsResult} — synchronous, no side effects, same zero-permission-subprocess call
 * pattern as `pluginInfo()`. Omit it entirely if the plugin has no configurable
 * concurrency/rate-limit/bundling defaults to declare.
 *
 * `lanrurugi-plugin-converter` generates both from a legacy `.pm` file's `plugin_info`/
 * `get_tags`/`do_login`/`provide_url` subs automatically — see
 * `crates/lanrurugi-plugin-converter/src/render.rs`'s own docs, or just run
 * `mise run convert-plugins -- <path-to-legacy-LANraragi-checkout>` (see `scripts/convert-plugins.sh`).
 * Everything below is what that generated code targets; write it by hand only for a genuinely new
 * (non-legacy-derived) plugin.
 *
 * The host-provided globals a plugin body can call (`legacyCompat.*`, `LegacyUserAgent`, ...) are
 * declared in a sibling file, `plugins/legacy-globals.d.ts` — deliberately *not* here, and
 * deliberately *not* an `export`ed symbol from this module (issue #86). `plugins/legacy-globals.d.ts`
 * is a pure global script (no top-level `import`/`export` in it at all), which is what lets
 * `plugins/tsconfig.json` (covering every `.ts` file under `plugins/`) make it ambiently visible
 * to every plugin file with zero boilerplate of its own — no `/// <reference>` line, no import,
 * nothing (this replaced 31 files' worth of copy-pasted `declare global` boilerplate that used to
 * live inline in each one, then briefly a one-line reference directive per file, before landing on
 * this fully zero-touch shape). `dispatcher.ts` (the real runtime home of
 * `globalThis.legacyCompat = {...}`) sits outside `plugins/` and so isn't covered by that
 * project-wide config — it references `plugins/legacy-globals.d.ts` via its own explicit
 * `/// <reference types="..." />` line instead, same as before.
 *
 * The same zero-boilerplate constraint is *also* why {@linkcode MetadataHostArgs},
 * {@linkcode LoginHostArgs}, {@linkcode ScriptHostArgs}, and {@linkcode DownloadHostArgs} —
 * despite being genuinely part of this SDK's protocol contract, not host-implementation
 * plumbing — live in `plugins/legacy-globals.d.ts` too, not here (issue #86's later type-
 * unification pass). `lanrurugi-plugin-converter`'s generated code narrows each entry point's own
 * local info-hash interface with `extends Pick<AuthoritativeInterface, "key1" | "key2" | ...>`
 * against these exact four (`render.rs`'s `authoritative_host_args_interface`) — a real symbol
 * reference a generated plugin file needs to resolve with zero `import`/reference of its own, the
 * same constraint that keeps `Legacy*`/`legacyCompat` out of this `export`-bearing module.
 *
 * {@linkcode DownloadResult} and the types it contains are mirrored there for the same reason
 * (as `DownloadResultShape`/`DownloadRequestResult`/`VersionHistoryEntryResult`/
 * `PluginErrorResult`): a download plugin annotates its own `execDownload` return type with them,
 * which needs a name resolvable without an import. That annotation is what makes a mistyped key a
 * compile error instead of a field the host's deserializer silently drops — `version_history`
 * (issue #107) is exactly the kind of optional field that failure mode would hide. The two copies
 * are kept in sync by hand; this module stays the authoritative source the Rust side is verified
 * against.
 *
 * Every *other* protocol type below (`PluginInfoResult`, permissions, `MetadataResult`, ...) has no
 * such constraint — nothing needs to reference them by name inside a plugin file's own source, only
 * this module's own callers (`dispatcher.ts`, `deno doc`, a future Rust-side `protocol.rs`
 * comparison) do, so they stay right here as ordinary `export`s.
 *
 * `deno doc` this file together with `dispatcher.ts` (exactly what `mise run plugin-sdk-docs`
 * does) to get the protocol-type half in one place — `plugins/legacy-globals.d.ts`'s own host
 * globals aren't currently included in that generated doc output (a plain `deno doc` invocation
 * against a global script produces nothing useful; folding it in would need its own follow-up).
 * `deno doc --json` (same two input files) is also confirmed to work, producing structured
 * per-symbol output (JSDoc text, resolved `tsType`, source `location`) that's a more natural fit
 * for a future documentation site's own Markdown generation (issue #52) than the fixed
 * pre-rendered HTML bundle `--html` produces — the one thing to know before wiring that up:
 * `--json`'s `nodes` keys and every symbol's `location.filename` are absolute `file://` paths on
 * whatever machine generated them, so a conversion step needs to strip/remap those before the
 * output is portable to another machine or CI.
 *
 * ## Versions
 *
 * - **2.9.0** — {@linkcode fetchWithRetry}: `fetch` that asks again after a wait while the site
 *   turns the request away, for sites that refuse reads for a few seconds at a time.
 * - **2.8.0** — {@linkcode DownloadResult.handoff} and {@linkcode DownloadResult.options}: a
 *   download plugin can hand links to whichever download plugin handles them (one level only), or
 *   first offer items and sources to choose from; the host passes the choice back as
 *   `selection`. {@linkcode PluginError.relogin} asks for a fresh login and one retry.
 *   {@linkcode PluginParameter.type} gains `"password"` (never shown back, never logged), and a
 *   login plugin can export {@linkcode TestLogin} (capability `"test_login"`) for a "Test" button.
 *   A metadata plugin declaring `"queue_preview"` is asked for a queued URL's title right away.
 * - **2.7.0** — {@linkcode OpenGallery} and {@linkcode ResolvePage} (capability `"quick_view"`): a
 *   download plugin can let the reader open a gallery without downloading it. The plugin only
 *   describes the gallery; the host fetches every page or the archive by byte range.
 * - **2.5.0** — {@linkcode RevisionCheck.has_other_revisions}: a revision check can say whether the
 *   site knows other revisions of a work at all, so the reader shows its update controls for a work
 *   with earlier revisions even when the library has no record of them. With
 *   {@linkcode CheckRevisionsArgs.with_history} it also returns the whole chain
 *   ({@linkcode RevisionCheck.version_history}), which the library's batch "check version chains"
 *   stores for archives that never recorded one.
 * - **2.4.0** — {@linkcode CheckRevisions} (capability `"check_revisions"`): a download plugin can
 *   say whether its site has a newer revision of works already in the library, which the reader's
 *   overview and the library cards show as "a newer version exists". A metadata plugin's
 *   `settings` no longer carries `usedateadded`: every archive now has a `date_added:` tag from
 *   ingest, so there is nothing left for that setting to decide. Only `usedatemodified` remains.
 * - **2.3.0** — {@linkcode PluginError.settings}: an error can say it is fixed in plugin settings
 *   (this plugin's own, or its login plugin's), and the download queue links the failed row there.
 *   {@linkcode CanonicalizeSource} is now also asked by the tag editor, for metadata plugins too.
 * - **2.2.0** — `declared_permissions.write` is now scoped to `<library>/_byname` (never the
 *   filesystem, never a hash-layout bucket), and `"script"`-type plugins are granted no write access
 *   at all. A plugin that only wrote inside the user's own folders keeps working unchanged.
 * - **2.1.0** — {@linkcode PluginInfoResult.host_arguments}, `.host_results` and `.run_order`: a
 *   plugin now declares which host-computed arguments it needs, which host-side effects apply to
 *   its result, and where it runs in an auto-run chain, instead of the host matching a handful of
 *   namespaces in Rust. Purely additive — a plugin that declares none behaves exactly as before.
 * - **2.0.0** — `ScriptHostArgs.existing_archive_id` and `ScriptResult.total`/`id` are gone with
 *   the Source Finder script plugin: it only answered
 *   "does some archive already carry this URL as its `source:` tag", which the library search
 *   covers (`source:"<url>"` lists every match) without a library-wide tag scan on every call. A
 *   third-party script plugin that read those fields now sees `undefined`.
 * - **1.2.0** — {@linkcode PluginSkipException}: a metadata plugin can say an archive is not from its
 *   site, which the host counts as declined rather than failed (no warning, no diagnostics event).
 * - **1.1.0** — {@linkcode MetadataResult.primary_source}: a metadata plugin can name the one source
 *   the archive is known to be downloadable from.
 * - **1.0.0** — everything before versions were recorded.
 *
 * @module
 */

/** This SDK's version ({@link https://semver.org semver}): a minor step adds optional fields a plugin
 * may use, a major step changes what an existing plugin has to do. See the module docs' changelog. */
export const SDK_VERSION = "2.9.0";

/** The four plugin categories the host recognizes (`lanrurugi-api::plugins::PLUGIN_CATEGORIES`) —
 * also the fixed set of subdirectories under `plugins/` (`metadata/`, `login/`, `download/`,
 * `script/`), and the value `upload_plugin` trusts *only* from a freshly-uploaded plugin's own
 * `pluginInfo()` response (never a client-supplied category) to decide where to file it. */
export type PluginKind = "metadata" | "login" | "download" | "script";

/** One entry in {@linkcode PluginInfoResult.parameters} — a user-configurable setting shown in
 * the plugin's settings UI. The host persists one value per declared parameter (`GET`/
 * `PUT /plugins/settings?namespace=...`, `lanrurugi-api::plugins::plugin_settings_key`, Redis
 * field `customargs`) and passes the whole array back on every call, positionally matching this
 * array (`parameters[0]`'s saved value is `hostArgs.customargs[0]`, etc. — see
 * {@linkcode MetadataHostArgs.customargs}), each element already in its own declared {@linkcode
 * type} — a `bool` parameter's value arrives as a real `boolean`, never a string a plugin has to
 * parse back out itself. Distinct from {@linkcode PluginInfoResult.oneshot_arg}, which is a single
 * value typed fresh into a "run once" dialog each time, not persisted here. */
export interface PluginParameter {
  name: string;
  description: string;
  required?: boolean;
  /** Matches legacy's own `param.type` (`~/LANraragi/templates/plugins.html.tt2`'s `SWITCH
   * param.type` — `'string'` → a text input, `'bool'` → a checkbox/switch, `'int'` → a number
   * input). Missing entirely before this — every converted plugin's parameters rendered as a
   * plain, unstyled text input regardless of their real semantics, including boolean toggles like
   * `plugins/metadata/mems.ts`'s own 3 params (real legacy `MEMS.pm` declares all 3 as `type =>
   * 'bool'`, rendered as ON/OFF switches — a plain blank text box here was a real, visible
   * mismatch). Legacy's own unmatched-`SWITCH` fallback renders a `type="color"` picker (its
   * source literally comments this default "ayy lmao" — an unintentional quirk, not a real 4th
   * parameter kind any real plugin in this corpus uses); this SDK deliberately defaults absent
   * `type` to `'string'` instead, since every one of this corpus's 31 plugins with declared
   * parameters had none of this field before now and were already correctly rendered/used as plain
   * text inputs — matching legacy's silly color-picker default would have turned every one of
   * those already-working parameters into a broken control instead of leaving them unaffected. */
  type?: "string" | "bool" | "int" | "password";
  // `"password"` (2.8.0): reaches this plugin like a string, but the host never sends it back to a
  // browser and writes it as `***` in the activity log.
}

/** What a plugin is allowed to touch — enforced by starting its Deno subprocess with exactly the
 * matching `--allow-net`/`--allow-read`/`--allow-write` flags and nothing wider
 * (`lanrurugi_plugin::pool::Worker::spawn`), constitution Principle IV. Declaring less than a
 * plugin actually needs fails loudly at the call site (a denied `fetch`/file op throws); there is
 * no way to request "read access to one specific file" here beyond {@linkcode
 * PluginInfoResult.sidecar_files}, which the host resolves itself rather than granting real
 * filesystem access for. */
export interface DeclaredPermissions {
  /** Exact hostnames this plugin's `fetch()` calls are allowed to reach — verify every one
   * against a real URL literal in the plugin's own source before shipping it; an empty array
   * means no network access at all. */
  net: string[];
  /** Broad read access to the whole filesystem (`--allow-read`), for a plugin that has to walk
   * files itself — see {@linkcode ScriptHostArgs.library_path}. Without it a plugin can only read
   * its own `.ts` file. */
  read: boolean;
  /** Write access, scoped to the **by-name tree** (`<library>/_byname/…`) — never the whole
   * filesystem, and never a hash-layout bucket (`<library>/<bb>/<id>.zip`, where the id *is* the
   * path: renaming or deleting one there leaves a catalogue record pointing at nothing). A
   * `"script"`-type plugin gets no write grant at all — its job is to return
   * {@linkcode ScriptResult.updates}/{@linkcode ScriptResult.categories_to_create} and let the host
   * write them under its own locks. Declare this only for a plugin that genuinely writes files
   * inside the user's own folders. */
  write: boolean;
}

/** `pluginInfo()`'s return shape — matches `lanrurugi_plugin::protocol::PluginInfo` field for
 * field (that's the Rust-side deserialization target every one of these fields is verified
 * against). Fields below `login_from` are display-only, answering `GET /plugins/{type}` with the
 * shape existing UI/tooling expects; they're not part of `contracts/plugin-protocol.md`'s minimal
 * wire contract. */
export interface PluginInfoResult {
  /** Stable machine identifier — also this plugin's filename without the `.ts` extension once
   * installed (`metadata/ehentai.ts` → namespace `metadata/ehentai`), and the Redis key suffix
   * its one configurable `arg` value is stored under. */
  namespace: string;
  type: PluginKind;
  parameters: PluginParameter[];
  declared_permissions: DeclaredPermissions;
  /** Namespace of another `"login"`-type plugin to run *fresh before every single call* to this
   * one (never a cached session) — mirrors legacy's `exec_login_plugin`
   * (`~/LANraragi/lib/LANraragi/Model/Plugins.pm:107-135`). Omit entirely for a plugin that needs
   * no login, or that is itself a `"login"`-type plugin (which never chases another login). A
   * failed login attempt only logs a warning; this plugin's own call still goes ahead, just
   * without `hostArgs.user_agent_cookies` populated. */
  login_from?: string;
  name: string;
  author: string;
  description: string;
  version: string;
  icon?: string;
  /** Prompt text for the single free-text value a user types into this plugin's "run once"
   * dialog (as opposed to a saved settings-page {@linkcode PluginParameter}) — e.g. a URL or
   * gallery ID for a one-shot "copy tags from this other archive" action. Omit if this plugin has
   * no such one-shot action. */
  oneshot_arg?: string;
  /** A regex (JS `RegExp` source, no delimiters, e.g. `"pixiv\\.net"`) matched case-insensitively
   * against a full candidate URL to decide whether this plugin should handle it — the precise
   * trigger condition for a real download/metadata fetch (the Upload page's own URL-queue
   * grouping, the host's own `find_matching_plugin`). NOT what a domain-ownership lookup should
   * match against — see {@linkcode PluginInfoResult.domain_match} for that. Omit if this plugin
   * has no meaningful URL-based routing (e.g. a script/login plugin, or a metadata/download
   * plugin with no single well-known source domain). */
  url_pattern?: string;
  /** Bare domains (no scheme, no path, e.g. `["e-hentai.org", "exhentai.org"]`) this plugin
   * considers itself the owner of — only for domain-ownership lookups (Upload page's "fetch
   * metadata" button, the AI wizard's coverage check), never for real dispatch (still
   * {@linkcode PluginInfoResult.url_pattern}'s job — keep declaring that too, it should stay a
   * precise trigger condition). Omit only when `url_pattern` is already a bare domain-level
   * pattern; declare this explicitly whenever `url_pattern` is narrower than the domain itself
   * (e.g. requires a specific path segment). */
  domain_match?: string[];
  /** Sidecar metadata filenames this plugin wants read out of the archive it's currently
   * processing (basename suffixes, e.g. `"ComicInfo.xml"`, `"info.json"`) — `lanrurugi-
   * plugin-converter` populates this automatically from every `is_file_in_archive(...)` call it
   * finds in a converted plugin's source. The host resolves each name against the current archive
   * *before* calling `execMetadata` and hands back whatever it found as {@linkcode
   * MetadataHostArgs.sidecar_files}: file *content*, never a path — this plugin itself never gets
   * real filesystem access for this (constitution Principle IV). */
  sidecar_files?: string[];
  /** `true` only for a plugin whose source was produced by the AI plugin creation wizard
   * (`specs/006-ai-plugin-wizard`, FR-026) — a wizard-generated draft always sets this literally
   * in its own `pluginInfo()` return value (the wizard's generation prompt instructs the model to
   * include it), so it survives independently of any wizard session once the file is saved to
   * disk. Omit entirely for a hand-written/manually-uploaded plugin; the host never infers this
   * from anything other than the plugin's own declared value. */
  generated_by_wizard?: boolean;
  /** Discovery plugins: version of what each candidate's fields mean. Bump it when a field's source
   * changes (say, tags from an API instead of the listing row) so the host does not report every
   * work as changed on the first check after the upgrade. `1` when omitted. */
  data_version?: number;
  /** Optional calls this plugin answers, declared rather than detected. `"refresh_sources"`: exports
   * `refreshSources(args)`, which takes the discovery criteria plus `sources: string[]` and returns a
   * {@linkcode DiscoveryResult} for just those works, read without paging a listing.
   * `"check_revisions"` (download plugins): exports {@linkcode CheckRevisions}.
   * `"quick_view"` (download plugins): exports {@linkcode OpenGallery} and {@linkcode ResolvePage}.
   * `"test_login"` (login plugins): exports {@linkcode TestLogin}.
   * `"queue_preview"` (metadata plugins): `execMetadata` can describe a bare URL with one cheap
   * request, so the host asks it as soon as a URL is queued and the row shows the title at once
   * (other metadata plugins are asked only when the row starts). Since 2.8.0. */
  capabilities?: string[];
  /** Host-computed arguments this plugin's calls need, by name. A plugin runs without storage
   * access, so anything it needs from the library has to be handed to it — but naming it here is
   * what makes the host pay for it, since some of these are whole-library reads:
   * `"other_archive_tags"` is another archive's stored tags (resolved from the ID in this call's
   * `arg`), `"archives"` is every archive's `id`/`tags`, `"library_path"` is the library's own
   * archive-directory root (for a plugin that walks the real filesystem itself), and
   * `"archive_id_by_path"` is a `path → id` map. The host adds each under the same key in
   * `hostArgs`, before this call. Omit if this plugin needs none; an unknown name is logged and
   * skipped, never fatal. */
  host_arguments?: string[];
  /** Host-side effects applied to this plugin's own `execute` result, by name — the write half of
   * a read-compute-return-write split, since the plugin itself cannot write storage.
   * `"tag_updates"` writes the `updates: {id, tags}[]` this plugin returns back onto those
   * archives; `"category_changes"` applies returned `categories_to_create` (and
   * `delete_old_categories: true`) as static categories. Omit if this plugin's result is only read,
   * not acted on. */
  host_results?: string[];
  /** Position in an auto-run chain among plugins of the same `type`, highest first, `0` when
   * omitted. Only meaningful where the host runs several plugins on its own: the auto-run metadata
   * chain, which legacy always began with its filename parser because everything downstream reads
   * the title and tags it derives. Not the user-configurable `priority` the Plugins page drags
   * into order (that one is stored server-side, per plugin). The sort is stable, so equal values
   * keep discovery order. */
  run_order?: number;
}

/** A plugin-authored error — `error_code` doubles as an i18n lookup key (the frontend's
 * `apps/frontend/src/i18n/locales/*.json` use literal English sentences as keys, not symbolic
 * codes; a missing translation falls back to rendering `error_code` itself verbatim, i18next's
 * own default behavior). Write `error_code` as a natural, stable English phrase that does NOT
 * embed any dynamic value (a file path, a URL, an HTTP status code, ...) — those go in
 * {@linkcode data} instead, so the same `error_code` can be looked up and translated regardless
 * of which specific file/URL/status triggered it. E.g. for "Could not open foo.json!", use
 * `error_code: "Could not open file"` + `data: {filepath: "foo.json"}`, not the interpolated
 * string itself as the code. */
export interface PluginError {
  error_code: string;
  /** Interpolation params for the translated string — only strings/numbers (filenames, URLs,
   * other messages, page counts, HTTP status codes: everything this SDK's real plugin corpus
   * actually needs to interpolate), never a richer/nested value. */
  data?: Record<string, string | number>;
  /** Set when this error is fixed in plugin settings — a missing API key, a missing or expired
   * cookie, a parameter left empty. `"self"` points at this plugin's own parameters, `"login"` at
   * the login plugin its `login_from` names. The download queue then links the failed row
   * straight to that plugin's settings. Leave it out for anything else (a network failure, a
   * gallery that no longer exists), where a settings link would only mislead. */
  settings?: "self" | "login";
  /** The login behind this call has expired (a token the site no longer accepts): the host logs
   * in again and retries the call once. Since 2.8.0. */
  relogin?: boolean;
}

/** Throw this (instead of a plain `throw new Error(...)`) to report a {@linkcode PluginError}
 * through an exception rather than a `return {error}` — used for the exact same "expected,
 * semantic failure" cases {@linkcode MetadataResult.error} documents, just from a code path
 * that's more naturally a `throw` (deep inside a helper, a caught-and-rethrown parse failure,
 * etc.) than a `return`. The dispatcher (`dispatcher.ts`'s `handleRequest`) special-cases this
 * class specifically — an unexpected `throw` of anything else (a genuine bug, a network library's
 * own exception type) still degrades to today's generic unstructured-fault handling, since an
 * arbitrary caught value has no stable translatable shape to extract `error_code`/`data` from. */
export class PluginErrorException extends Error {
  constructor(
    public error_code: string,
    public data?: Record<string, string | number>,
    /** See {@linkcode PluginError.settings}. */
    public settings?: "self" | "login",
    /** See {@linkcode PluginError.relogin}. */
    public relogin?: boolean,
  ) {
    super(error_code);
  }
}

/** The `error_code` [`PluginSkipException`] carries: "this archive is not mine to describe". */
export const NOT_APPLICABLE = "NOT_APPLICABLE";

/**
 * Thrown when a plugin has nothing to say about an archive because the archive simply is not from
 * that plugin's site — the normal case for every archive outside it. Distinct from
 * [`PluginErrorException`], which means something went wrong and must stay an error: the host
 * counts a skip as "declined" (and only logs it at info) while a real failure stays a failure, a
 * warning, and a diagnostics event.
 */
export class PluginSkipException extends PluginErrorException {
  constructor(reason: string, data?: Record<string, string | number>) {
    super(NOT_APPLICABLE, { reason, ...(data ?? {}) });
    this.name = "PluginSkipException";
    this.message = reason;
  }
}

/** How {@linkcode fetchWithRetry} retries. Since 2.9.0. */
export interface FetchRetryOptions {
  /** Milliseconds to wait before each further try; its length is the number of retries. Default
   * `[2000, 5000, 10000]`. */
  waits_ms?: number[];
  /** Whether an answer is worth asking again. Default: any answer that is not 2xx, except 404. */
  retry_on?: (response: Response) => boolean;
}

/**
 * `fetch`, asked again after a wait while the site turns the request away — for a site that
 * refuses reads for a few seconds at a time. Returns the last answer, retried or not, so the
 * caller still checks `response.ok`. A thrown network error is not retried. A request body must be
 * re-sendable (a string, not a stream). Available to plugins as a global. Since 2.9.0.
 */
export async function fetchWithRetry(
  input: string | URL | Request,
  init?: RequestInit,
  options: FetchRetryOptions = {},
): Promise<Response> {
  const waits = options.waits_ms ?? [2000, 5000, 10000];
  const retryOn = options.retry_on ?? ((r: Response) => !r.ok && r.status !== 404);
  let response = await fetch(input instanceof Request ? input.clone() : input, init);
  for (const wait of waits) {
    if (!retryOn(response)) break;
    await response.body?.cancel();
    await new Promise((resolve) => setTimeout(resolve, wait));
    response = await fetch(input instanceof Request ? input.clone() : input, init);
  }
  return response;
}

/** `execMetadata`'s return shape. This is the real, verified-against-every-converted-plugin
 * contract: every one of this repo's 21 converted `Metadata/*.pm` plugins (and every legacy `.pm`
 * source they came from) returns exactly `(tags => ..., title => ...)` from its own `get_tags`
 * sub, and `lanrurugi-api::plugins::use_plugin_sync`/`use_plugin_async` currently forward a
 * plugin's JSON response to the API's own `data` field completely unchanged — no field renaming
 * happens on the host side today. (Legacy's own `~/LANraragi/lib/LANraragi/Model/Plugins.pm` does
 * rename a plugin's `tags` to `new_tags` before its real HTTP API sees it, matching
 * `~/LANraragi/tools/openapi.yaml`'s documented response shape — this repo deliberately doesn't
 * mirror that rename, since nothing on the host or frontend side depends on the `new_tags` name;
 * `crates/lanrurugi-plugin/samples/sample-metadata-plugin.ts` and every real call site use `tags`
 * to match.) */
export interface MetadataResult {
  tags?: string;
  title?: string;
  /** Since 1.1.0. The source this plugin vouches for — its own site's page for this archive, in a
   * form a download plugin accepts (e.g. `https://panda.chaika.moe/archive/123/`). The host adds
   * the matching `source:` tag if missing and keeps the URL as the archive's primary source, which
   * "download again" (damaged archives) prefers over any other `source:` tag. Only taken while the
   * archive has none: the URL a download actually came from outranks it. Leave it out for sources
   * merely linked from your site (another site's gallery), which may not be downloadable. */
  primary_source?: string;
  /** Present instead of `tags`/`title` on failure (e.g. a filename plugin whose regex didn't
   * match) — a structured {@linkcode PluginError}, not thrown, so the host can report it without
   * the whole `use_plugin` call failing. */
  error?: PluginError;
}

/** `execLogin`'s return shape. Only `cookies`/`headers` are ever read by the host
 * (`lanrurugi-api::plugins::with_login_cookies`), which folds them into the *next*
 * metadata/download call's {@linkcode MetadataHostArgs.user_agent_cookies}/
 * `user_agent_headers` — every other property a real `legacyCompat.userAgent()` instance exposes
 * is a function, which `JSON.stringify` silently drops crossing the dispatcher's
 * newline-delimited-JSON boundary (see `dispatcher.ts`'s own `LegacyUserAgent.cookies` docs), so
 * returning the whole `ua` object works, but only these two plain-data fields survive. */
export interface LoginResult {
  cookies?: LegacyCookie[];
  /** Any header/token-based credential this login plugin wants a downstream metadata/download
   * call to send (e.g. `{ "Authorization": "Key <api_key>" }`, a bearer token, a custom
   * signed-request header — whatever the target site's own auth scheme needs). Independent of
   * `cookies` and of {@linkcode LegacyUserAgent} entirely: a plugin using
   * `legacyCompat.userAgent()` can hand back its own `ua.headers` snapshot here (see that
   * property's own docs), but nothing requires going through `userAgent()` at all — a plugin that
   * authenticates with a plain `fetch()` call and holds the resulting token in a local variable
   * can just `return { headers: { Authorization: `Bearer ${token}` } }` directly. For a site
   * authenticating via a header/token rather than a cookie, this is the *only* way that credential
   * actually reaches a downstream call; `cookies` alone is empty for such a login plugin (issue
   * #78/#93: `nhapiauth`'s `Authorization` header used to have no way to cross this boundary at
   * all before this field existed). */
  headers?: Record<string, string>;
  error?: PluginError;
}

/** `runScript`'s return shape — deliberately a loose bag of fields (mirrors legacy's own
 * `run_script` subs, each of which returns a different ad-hoc hash with no shared shape between
 * them) rather than one rigid interface every script must conform to. */
export interface ScriptResult {
  error?: PluginError;
  /** Count of archives this call changed (`nhsrcconv`). */
  modified?: number;
  /** This call's intended tag rewrites — the host applies each one (same shape as
   * {@linkcode ScriptHostArgs.archives}) after `runScript` returns; a plugin never writes storage
   * directly (`nhsrcconv`). */
  updates?: ScriptArchiveTags[];
  /** One static Category to create per discovered subfolder — the host creates each one after
   * `runScript` returns, same read-compute-return-write-to-host split as {@linkcode updates}. */
  categories_to_create?: { name: string; archive_ids: string[] }[];
  /** Whether to delete every existing static (non-dynamic) category before creating the new ones
   * — echoes back this call's own `customargs[0]`, since the host applies the deletion itself. */
  delete_old_categories?: boolean;
  /** Wall-clock milliseconds `runScript` itself spent on its own work — optional, for a plugin
   * that wants to report where its time went. Not a generic field every script plugin is expected
   * to fill in. */
  elapsed_ms?: number;
}

/** One resource to fetch, as part of {@linkcode DownloadResult.downloads} — see that field's own
 * docs. `specs/005-download-plugin-progress/contracts/plugin-download-protocol.md` is the wire
 * contract this mirrors field-for-field. */
export interface DownloadRequest {
  /** The real, directly-fetchable resource URL. */
  url: string;
  /** Defaults to `"GET"` when absent — every real corpus plugin (and legacy LANraragi's own
   * `Model::Upload.pm::download_url`) only ever uses GET, but other methods remain representable
   * for a future plugin that needs one. */
  method?: string;
  /** Extra request headers for this specific resource (e.g. Pixiv's anti-hotlink `Referer`
   * header) — absent means no extra headers beyond whatever the host's own downloader sends by
   * default. */
  headers?: Record<string, string>;
  /** A plugin-suggested filename, used only as a fallback when the real HTTP response has no
   * (or an unparseable) `Content-Disposition` header. */
  filename_hint?: string;
}

/** `execDownload`'s return shape — verified against every real legacy `Download/*.pm`'s own
 * `provide_url` sub. The host performs the real byte-level HTTP transfer itself now (Rust-side
 * streaming download — see `specs/005-download-plugin-progress/plan.md`'s Summary for why: this
 * is what makes real progress reporting, per-domain concurrency limiting, and rate limiting
 * possible at all), rather than treating a plugin's result as an opaque already-downloaded blob.
 *
 * Exactly one of {@linkcode downloads}, {@linkcode file_path}, or {@linkcode error} is present in
 * a given result; a `downloads` array, if present, has at least one element. */
export interface DownloadResult {
  /** One element = a single-file download (e.g. Chaika/EHentai-style plugins, which resolve one
   * real download URL); more than one element = a multi-resource download (e.g. Pixiv's per-page
   * images), assembled per the plugin's {@linkcode PluginOptionsResult.bundle_as_archive}
   * setting. */
  downloads?: DownloadRequest[];
  /** Pre-existing fallback escape hatch: a plugin that already downloaded/wrote a file itself and
   * hands back a local path. Mutually exclusive with {@linkcode downloads}; does not receive
   * progress/concurrency/rate-limit treatment since the transfer already happened entirely inside
   * the plugin process by the time this returns. */
  file_path?: string;
  /** The full known version-history of this download's series, as this plugin's site exposes it —
   * every source URL the plugin can enumerate, each with the timestamp the site reports for it.
   *
   * "Every node" is a real requirement, not a best effort: the host can only detect a relationship
   * to a revision that appears in this list, so an omitted node means an older download silently
   * passes as unrelated. Mind the traversal when a site only exposes upward links. E-Hentai is the
   * worked example: a gallery names its `parent_gid`, never its children, and `current_gid` jumps
   * straight to the chain tip — so walking outward from the requested gallery (up its parents, then
   * one hop to the tip) skips every revision in between. Jumping to the tip first and then
   * following `parent_gid` down to the root is what actually visits all of them.
   *
   * The plugin performs NO comparison against the library and reaches NO conclusion — it just
   * reports what the site says exists. The host walks this list against its own catalogue to decide
   * whether/what to overwrite (see {@linkcode PluginOptionsResult.relative_newer_policy}/
   * {@linkcode PluginOptionsResult.relative_older_policy}). Keeping the judgment host-side means
   * one tested implementation shared by every plugin, rather than each (especially AI-generated)
   * plugin reinventing a multi-hop reachability walk with its own edge-case bugs.
   *
   * Every `source` MUST already be passed through this plugin's own {@linkcode canonicalizeSource}
   * — the host compares these against stored `source:` tags by plain string equality, so an
   * un-normalized entry silently fails to match with no error surfaced anywhere. Include the
   * just-downloaded item itself as one of the entries; the host locates it by matching this
   * download's own source URL. Order does not matter — the host sorts by `posted_at`.
   *
   * Absent when the plugin's site has no version-history concept, or this particular download has
   * none (e.g. a first-ever upload with no parent and no later revision). */
  version_history?: VersionHistoryEntry[];
  error?: PluginError;
  /** Links this plugin cannot download itself: the host gives each to the download plugin whose
   * `url_pattern` matches it, and each entry becomes its own queue row. One level only — an entry
   * handed to a plugin that hands it off again fails. Since 2.8.0. */
  handoff?: HandoffItem[];
  /** Items and sources to choose from before anything is handed off. The host asks the user (or
   * picks by the user's source order) and calls `execDownload` again with
   * {@linkcode DownloadSelectionArgs.selection}; answer that call with {@linkcode handoff}. Since
   * 2.8.0. */
  options?: HandoffOptions;
}

/** One entry of {@linkcode DownloadResult.handoff}. Since 2.8.0. */
export interface HandoffItem {
  /** Stable within the work (`"v05"`, `"v01-04b"`): the host builds the archive's source from it
   * and a subscription deduplicates by it. */
  key: string;
  /** Shown on the queue row. */
  label: string;
  /** The download source's id, as in {@linkcode HandoffOptions.sources}; shown as "via …". */
  source: string;
  /** One element for a single file; a multi-part archive lists its parts in order. */
  parts: HandoffPart[];
  /** The archive's password, read from the page. */
  password?: string;
}

/** One file of a {@linkcode HandoffItem}. */
export interface HandoffPart {
  url: string;
  /** The same file on the same source, tried in order when `url` fails. */
  mirrors?: string[];
  /** Bytes, when known. */
  size?: number;
}

/** {@linkcode DownloadResult.options}. Since 2.8.0. */
export interface HandoffOptions {
  /** The work's title, shown on the waiting row and the group heading. */
  title: string;
  /** Download sources in this plugin's suggested order. `sample_url` is any one of the source's
   * links: the host tells from it which plugin handles the source and whether its account is set
   * up. */
  sources: { id: string; name: string; sample_url: string }[];
  items: HandoffOptionItem[];
}

/** One choosable item: one file (or one set of parts) on the site, which may be one volume,
 * several, or a re-upload of one already listed. */
export interface HandoffOptionItem {
  key: string;
  label: string;
  /** Volumes it holds, both ends included; omit for an item with no volume number. */
  volumes?: { from: number; to: number };
  /** Another release of volumes already listed (a re-upload, a fixed version): not ticked by
   * default. */
  variant?: boolean;
  /** This item on each source, keyed by source id; a source without it is simply absent. */
  sources: Record<string, { parts: number; size?: number }>;
}

/** Added to `execDownload`'s arguments on the call after a choice was made. Since 2.8.0. */
export interface DownloadSelectionArgs {
  /** The chosen items and their sources. Answer with one {@linkcode HandoffItem} per chosen item
   * still on the page, and no `options`. */
  selection?: { item: string; source: string }[];
}

/** A login plugin's `testLogin` answer. Since 2.8.0. */
export interface TestLoginResult {
  ok: boolean;
  /** Why it failed, or a one-line conclusion; shown as is. */
  message?: string;
  /** e.g. `[{label: "Account", value: "Premium"}, {label: "Traffic left", value: "812 GB"}]`. */
  details?: { label: string; value: string }[];
}

/** Checks the saved credentials for the settings page's "Test" button. Optional; a plugin that
 * exports it lists `"test_login"` in {@linkcode PluginInfoResult.capabilities}. Called with the
 * same arguments as `execLogin`.
 *
 * Declare it as `export async function testLogin(args: { customargs: unknown[] }):
 * Promise<TestLoginResult>`. Since 2.8.0. */
export type TestLogin = (args: { customargs: unknown[] }) => Promise<TestLoginResult>;

/** One node of a {@linkcode DownloadResult.version_history} chain — a single known revision of the
 * series, as the plugin's site reports it. */
export interface VersionHistoryEntry {
  /** This revision's source URL, already normalized through this plugin's own
   * {@linkcode canonicalizeSource} (see {@linkcode DownloadResult.version_history}'s docs — an
   * un-normalized value silently fails to match a stored `source:` tag). */
  source: string;
  /** ISO 8601 timestamp the site reports for this revision. The plugin converts from whatever the
   * site's native format is (e-hentai's `gdata` reports `posted` as a unix-seconds *string*). Sole
   * determiner of revision order: there is deliberately no separate "this one is current" flag,
   * since a second source of truth could contradict the sort and leave the host no way to know
   * which to believe. */
  posted_at: string;
}

/** What {@linkcode CheckRevisions} is asked about. */
export interface CheckRevisionsArgs {
  /** Sources of works the library holds, each as this plugin's own {@linkcode canonicalizeSource}
   * wrote it (a `version_history` entry or a `source:` tag). At most a few hundred per call. */
  sources: string[];
  /** Also return each work's whole revision chain ({@linkcode RevisionCheck.version_history}): the
   * library asks this when an archive's chain was never recorded. Slower, so only when set. Since
   * 2.5.0. */
  with_history?: boolean;
}

/** {@linkcode CheckRevisions}'s answer for one asked source. */
export interface RevisionCheck {
  /** The asked source, exactly as given: the host matches answers to questions by it. */
  source: string;
  /** The site's newest revision of the same work, normalized like every other source; `null` when
   * the asked source already is the newest (or the site has no revisions of it). */
  newest: string | null;
  /** ISO 8601 time the newest revision was posted, when known. */
  newest_posted_at?: string;
  /** The newest revision's title on the site, when known; shown so a reader can tell the versions
   * apart. */
  newest_title?: string;
  /** Set instead of `newest` when the site could not answer for this source (signed out, removed,
   * a challenge page). The host shows nothing then: "could not tell" is never "up to date". */
  error?: string;
  /** Whether the site knows any other revision of this work, older or newer. A work with none is a
   * one-off, and the reader hides its update controls until the site reports a newer revision;
   * omit it when the site cannot tell. Since 2.5.0. */
  has_other_revisions?: boolean;
  /** Every known revision of the work, the asked one included, when
   * {@linkcode CheckRevisionsArgs.with_history} was set and the work has other revisions; the same
   * shape as {@linkcode DownloadResult.version_history}. Since 2.5.0. */
  version_history?: VersionHistoryEntry[];
}

/** Whether the site has a newer revision of works the library already holds. Optional; a plugin
 * that exports it lists `"check_revisions"` in {@linkcode PluginInfoResult.capabilities}.
 *
 * Asked on demand (opening an archive, a page of library results), never on a schedule, so it
 * should be cheap: batch the lookups the site allows and pace them the way the site asks. It only
 * reports what the site says; whether that newer revision is already in the library, and what to
 * show, is decided by the host. Return one {@linkcode RevisionCheck} per asked source.
 *
 * Declare it as `export async function checkRevisions(args: CheckRevisionsArgs): Promise<{ results:
 * RevisionCheck[] }>`. */
export type CheckRevisions = (args: CheckRevisionsArgs) => Promise<{ results: RevisionCheck[] }>;

/** Arguments for {@linkcode OpenGallery} and {@linkcode ResolvePage}: the same URL, settings and
 * login result `execDownload` receives. Since 2.7.0. */
export interface QuickViewArgs {
  /** The gallery URL the user pasted. */
  url: string;
  /** This plugin's saved settings, as for `execDownload`. */
  customargs: unknown[];
  /** Cookies from the plugin's `login_from` login plugin. */
  user_agent_cookies?: { name: string; value: string; domain: string; path: string }[];
  /** Headers from the plugin's `login_from` login plugin. */
  user_agent_headers?: Record<string, string>;
}

/** Where one page's bytes are. The host fetches it, adding `headers` as given. Since 2.7.0. */
export interface QuickViewPageRef {
  url: string;
  headers?: Record<string, string>;
}

/** A gallery described for the reader. Since 2.7.0. */
export interface QuickViewGallery {
  title: string;
  /** Comma-separated, like a metadata result's `tags`. */
  tags?: string;
  /** How the host gets each page:
   * - `list`: every page's address is known now;
   * - `lazy`: only the count is known; the host asks {@linkcode ResolvePage} for each page it needs,
   *   passing `state` back unchanged;
   * - `archive`: a ZIP the host reads by byte range (the server must answer `Range` with 206). */
  pages:
    | { kind: "list"; pages: QuickViewPageRef[] }
    | { kind: "lazy"; count: number; state?: unknown }
    | { kind: "archive"; url: string; headers?: Record<string, string> };
}

/** Opens a gallery for the reader without downloading it. Optional; a plugin that exports it lists
 * `"quick_view"` in {@linkcode PluginInfoResult.capabilities}. Describe the gallery only — never
 * fetch the images, the host does that within this plugin's domain rules. Throw a
 * {@linkcode PluginErrorException} for a gallery the site will not show; its message reaches the
 * user.
 *
 * Declare it as `export async function openGallery(args: QuickViewArgs): Promise<QuickViewGallery>`. */
export type OpenGallery = (args: QuickViewArgs) => Promise<QuickViewGallery>;

/** One page of a `lazy` gallery: `index` counts from 0. Called on demand, one page at a time, as
 * the reader reaches it; caching what a call learned (say, a listing page of page links) in module
 * scope is fine, but the worker can be restarted at any time, so the cache must not be required.
 *
 * Declare it as `export async function resolvePage(args: QuickViewArgs & { index: number; count:
 * number; state?: unknown }): Promise<QuickViewPageRef>`. */
export type ResolvePage = (
  args: QuickViewArgs & { index: number; count: number; state?: unknown },
) => Promise<QuickViewPageRef>;

/** What a subscription is looking for, handed to {@linkcode discover} (issue #55).
 *
 * Exactly one shape drives a given call: an extension that can search its own site is given
 * `creator`/`tags`; one pointed at a feed or index page is given `listing_url`. Both paths return
 * the same thing — candidate works — which is why they share one capability rather than being two.
 */
export interface DiscoveryCriteria {
  /** A creator/uploader to follow. */
  creator?: string;
  /** Tags that scope the subscription. */
  tags?: string[];
  /** A feed or index page the user supplied, for sources whose extension cannot search unaided. */
  listing_url?: string;
  /** How many listing pages to read at most, supplied by the host.
   *
   * An extension that pages MUST respect it rather than walking the whole result set: a tag search can
   * run to tens of thousands of works. Reading only the first page is not enough either — an existing
   * work edited to carry a tag enters the result set *in the middle*, ordered by its original
   * publication date, so it never appears on page one. */
  max_pages?: number;
  /** Where to resume, as returned by the previous call's {@linkcode DiscoveryResult.next_cursor}.
   * Opaque to the host — only the extension knows what its listing pages by (an id, an offset, a
   * token). Present because the host, not the extension, decides when to stop paging: only the host
   * can see which works a subscription has already handled, and a long look-back is broken into
   * calls short enough to stay within one request's timeout. */
  start_after?: string;
  /** Unix seconds. Candidates older than this are outside the scan's time window; an extension may
   * stop reading once a whole page predates it rather than paging to the end of a tag search. */
  posted_after?: number;
  /** Never return more than this many candidates across the call. */
  max_candidates?: number;
}

/** One work a listing offered. */
export interface DiscoveredCandidate {
  /** This work's source URL, already normalised through this plugin's own
   * {@linkcode canonicalizeSource} so the host's duplicate check is a plain comparison. An
   * un-normalised value silently fails to match an identical work already held, with nothing
   * reporting the mismatch. */
  source: string;
  /** Whatever the listing revealed cheaply. Supplying these lets the host apply the user's filters
   * without fetching every candidate individually — omit a field rather than guessing at it, since
   * a wrong value here silently filters out a work the user wanted. */
  /** The work's title, by language. Keys are language tags (`"ja"`, `"en"`, …) plus `"origin"` for
   * the title as the source itself writes it.
   *
   * A map rather than one string because the same work legitimately has several titles, and a reader
   * of Japanese wants a different one from a reader of English. Naming the languages in the contract
   * (`title_jpn` and friends) would mean changing it again for the next source, so the source decides
   * which keys it can fill.
   *
   * A bare string is still accepted and read as `{ origin: "..." }`. */
  title?: string | Record<string, string>;
  /** When the source published it, as the listing states it.
   *
   * May be a date string (`"YYYY-MM-DD HH:MM"`, RFC 3339, ...), a numeric string, Unix seconds, a
   * JavaScript millisecond timestamp, or a `Date`. The dispatcher normalises numeric values and
   * `Date` objects to a Unix-seconds string before the host receives them; date strings are parsed
   * host-side. Declaring it here is what lets the host offer "published more than N hours ago" as a
   * filter on *any* source carrying a date, rather than on the ones it was taught about
   * individually. Omit it rather than guessing: a wrong value silently holds a work back, or
   * releases one early. */
  posted_at?: string | number | Date;
  /** 0–5. Absent means *not yet rated*, which is not the same as rated zero — a work published
   * minutes ago usually has no rating at all, and the host treats the two differently rather than
   * judging it at the moment the answer is least knowable. */
  rating?: number;
  /** Namespaced as the source writes them (`artist:foo`), not stripped — the host's tag rules compare
   * against these verbatim. */
  tags?: string[];
  /** The source's own classification (`"Doujinshi"`, `"Manga"`), for the excluded-category rule. */
  category?: string;
  /** Who posted it — what a creator-scoped subscription matches on. */
  uploader?: string;
  /** Length, so the host can show and filter on download cost before anything is spent. */
  pages?: number;
  /** Whole-gallery size in **bytes** (an archive's total, not one page's), so a rule can turn down
   *  a work that is simply too large before any of it is fetched. Absent when the source does not
   *  report it — a `size` rule then reads as "not yet known" rather than as a rejection. */
  size?: number;
  /** The source has withdrawn the work (E-Hentai's "expunged"): still readable by its address,
   *  gone from searches. A subscription may be set to skip such works; leave it unset when the
   *  source cannot tell. Since SDK 2.6.0. */
  withdrawn?: boolean;
}

/** `discover`'s return shape.
 *
 * Note what this does NOT contain: any judgment about whether a candidate is worth downloading.
 * The extension reports what the site says exists; the host compares that against its own library
 * and the user's rules. Keeping the judgment host-side means one tested implementation shared by
 * every source rather than each extension reinventing it — the same split {@linkcode
 * DownloadResult.version_history} already uses. */
export interface DiscoveryResult {
  candidates?: DiscoveredCandidate[];
  /** **Load-bearing.** `true` when this listing was read without the sign-in it needed.
   *
   * Many sources answer a signed-out search with a *smaller result set* rather than an error — the
   * call succeeds, it simply saw less. Staying silent about that would be indistinguishable from
   * "nothing new", and the host would record works it never had access to as handled, hiding them
   * permanently with no error anywhere to reveal it. Set this whenever the sign-in was missing,
   * expired, or rejected, even though the listing itself parsed fine. */
  degraded?: boolean;
  /** Why the result is degraded, or why nothing could be read at all. */
  error?: PluginError;
  /** Where the next call should resume; omit when the listing ended or this plugin cannot page. */
  next_cursor?: string;
  /** How many listing pages this call actually read. */
  pages_read?: number;
  /** Why reading stopped short, when this plugin can tell. */
  stop_reason?: DiscoveryStop;
}

/** Why a {@linkcode discover} call stopped before exhausting {@linkcode DiscoveryCriteria.max_pages}. */
export type DiscoveryStop = "end" | "age" | "cap";

/** Optional export, parallel to {@linkcode pluginOptions}. Given a subscription's criteria (or a
 * listing URL), returns the candidate works this source currently offers.
 *
 * Absence is normal: a plugin without this export simply cannot back a subscription, and the host
 * excludes it from the sources a user may pick — stating why, rather than accepting the
 * subscription and failing at its first check.
 *
 * This is the only capability that *finds* things. {@linkcode execMetadata} and
 * {@linkcode execDownload} both act on one already-known item, which is why a subscription needs
 * something new rather than a new way of calling them.
 *
 * Declare it as `export function discover(criteria: DiscoveryCriteria): Promise<DiscoveryResult>`.
 */
export type Discover = (criteria: DiscoveryCriteria) => Promise<DiscoveryResult>;

/** One per-domain concurrency/rate-limit rule, as declared by a plugin's own {@linkcode
 * PluginOptionsResult.domain_rules} default, or as a user's persisted override
 * (`GET`/`PUT /api/plugins/{namespace}/options`) — `specs/005-download-plugin-progress/
 * data-model.md`'s `Domain Rule`. */
export interface DomainRule {
  /** An exact hostname (`"example.com"`) or a wildcard covering subdomains (`"*.example.com"`).
   * Case-insensitive; no port/scheme component. Omit entirely (or use `"*"`) for a general,
   * non-domain-specific fallback rule. An exact-hostname match always takes precedence over a
   * wildcard match, which always takes precedence over the general fallback. */
  pattern?: string;
  /** Maximum simultaneous downloads permitted against a domain matching `pattern`. Absent = no
   * concurrency limit from this rule. */
  max_concurrent?: number;
  /** Maximum transfer speed (bytes/sec) permitted against a domain matching `pattern`. Absent =
   * no rate limit from this rule. */
  max_bytes_per_sec?: number;
  /** Human-readable explanation shown in the settings UI. */
  description?: string;
}

/** `pluginOptions()`'s return shape — a plain additional `export function`, parallel to the
 * mandatory `pluginInfo()` (see this module's own top-level docs). Omitting `pluginOptions()`
 * entirely is valid, and is the expected shape for every non-download plugin, and for a download
 * plugin with nothing to configure — the host then shows no settings UI for that plugin at all
 * (spec FR-015). `specs/005-download-plugin-progress/contracts/plugin-download-protocol.md` is the
 * wire contract this mirrors field-for-field. */
export interface PluginOptionsResult {
  /** The plugin's own declared default {@linkcode DomainRule}s for the domain(s) it targets.
   * Absent/empty means the plugin declares no concurrency/rate-limit defaults of its own — that
   * domain is unmanaged (unlimited) unless a user override exists (spec FR-017: the system itself
   * imposes no default). */
  domain_rules?: DomainRule[];
  /** Only meaningful for a plugin whose `execDownload` can return more than one
   * {@linkcode DownloadResult.downloads} element. Absent for a single-resource-only plugin (no
   * such setting shown at all). */
  bundle_as_archive?: {
    /** The plugin's own declared default (e.g. Pixiv: `true` — its multi-page downloads must ship
     * as one manga archive, not one archive per page). */
    default: boolean;
    /** Human-readable explanation shown in the settings UI. */
    description: string;
  };
  /** Whether starting a download for a URL this plugin handles should overwrite an existing
   * archive that collides by content hash or destination filename, rather than the default safe
   * behavior (reject the new file, keep the existing archive untouched). Omit if this plugin has
   * no opinion — the effective value then falls back to the global `replacedupe` setting. */
  overwrite_on_duplicate?: {
    default: boolean;
    /** Human-readable explanation shown in the settings UI. */
    description: string;
  };
  /** How to handle a download the host determines (via {@linkcode DownloadResult.version_history})
   * is a NEWER revision of an already-catalogued archive.
   *
   * Declaring this is entirely optional even for a plugin that does populate `version_history`:
   * the host detects `version_history` support by static analysis of the plugin's own source (a
   * `plugin_introspect` dispatcher call), so the settings UI offers both policies to the user
   * regardless, falling back to {@linkcode DEFAULT_RELATIVE_NEWER_POLICY} when the plugin states no
   * preference. Declare it only to express a *different* default than that. */
  relative_newer_policy?: {
    default: RelativeNewerPolicy;
    /** Human-readable explanation shown in the settings UI. */
    description: string;
  };
  /** How to handle a download the host determines is an OLDER revision of an already-catalogued
   * archive. Optional on exactly the same terms as
   * {@linkcode PluginOptionsResult.relative_newer_policy}; defaults to
   * {@linkcode DEFAULT_RELATIVE_OLDER_POLICY}. */
  relative_older_policy?: {
    default: RelativeOlderPolicy;
    /** Human-readable explanation shown in the settings UI. */
    description: string;
  };
  /** How often a subscription against this source may check (issue #55). Only meaningful for a
   * plugin that also exports {@linkcode Discover}.
   *
   * Two numbers because two parties hold different knowledge: this plugin knows what its site
   * tolerates (rate limits, ban risk), while the user knows how closely they want to follow a given
   * creator. `suggested_secs` is a starting point the user may change; `minimum_secs` is a floor the
   * host enforces and the user cannot go under — being rate-limited or banned is not a consequence
   * the user should have to discover by trial. */
  check_interval?: {
    suggested_secs: number;
    minimum_secs: number;
    /** Human-readable explanation shown in the settings UI. */
    description: string;
  };
  /** For a plugin that returns {@linkcode DownloadResult.options}: the download sources its pages
   * offer, best first (same shape as {@linkcode HandoffOptions.sources}). The settings page then
   * offers source order, automatic selection and which volumes to take; the host does the
   * choosing. Since 2.8.0. */
  handoff?: {
    sources: { id: string; name: string; sample_url: string }[];
  };
}

/** What to do when the incoming download is a newer revision of something already in the library.
 * - `"always_overwrite"`: delete the old archive unconditionally, regardless of filename.
 * - `"overwrite_if_same_name"`: only overwrite when destination filenames actually collide;
 *   otherwise keep both as separate archives. */
export type RelativeNewerPolicy = "always_overwrite" | "overwrite_if_same_name";

/** What to do when the incoming download is an *older* revision than something already in library.
 * - `"block"`: refuse the download outright before any bytes transfer, surfacing which in-library
 *   archive is newer as the failure reason.
 * - `"warn_then_conflict_menu"`: hold the queue item for explicit user confirmation before
 *   starting the transfer; afterwards the existing filename-collision conflict menu still applies
 *   if (and only if) the filename actually collides.
 * - `"silent_then_conflict_menu"`: no upfront prompt, the download just proceeds; same
 *   filename-collision-gated conflict menu afterwards. */
export type RelativeOlderPolicy =
  | "block"
  | "warn_then_conflict_menu"
  | "silent_then_conflict_menu";

/** Applied when neither the user nor the plugin states a preference. A download the site itself
 * marks as a later revision of something already in the library is normally meant to replace it;
 * keeping both would leave a superseded duplicate for the user to find and delete by hand. The old
 * archive is only removed after the new revision is safely catalogued, so this default never risks
 * ending up with neither. */
export const DEFAULT_RELATIVE_NEWER_POLICY: RelativeNewerPolicy = "always_overwrite";

/** Applied when neither the user nor the plugin states a preference. Asking first is the safe
 * default for the genuinely surprising case — the user asked for a URL that turns out to be older
 * than what they already have. */
export const DEFAULT_RELATIVE_OLDER_POLICY: RelativeOlderPolicy = "warn_then_conflict_menu";

/** Optional export, parallel to {@linkcode pluginOptions}. Given a URL this plugin's site might
 * expose (any domain alias, with or without query string/trailing slash/scheme), returns the
 * canonical form the host should use for matching against stored `source:` tags — e.g. e-hentai
 * folding `exhentai.org`/`g.e-hentai.org`/`forums.e-hentai.org` all down to a single
 * `e-hentai.org/g/{gid}/{token}` form. The host calls this before every `source:` tag comparison
 * (for {@linkcode DownloadResult.version_history} matching) instead of maintaining its own per-site
 * domain-alias table, so this plugin's own domain-alias knowledge lives in the one place that
 * actually has it.
 *
 * The archive editor also rewrites a `source:` tag the user types through it: the first plugin whose
 * `url_pattern` matches the URL and that exports this function decides, download plugins before
 * metadata plugins. A metadata plugin whose site has no download plugin can export it too.
 *
 * CONTRACT (required, not just a suggestion): this function MUST be idempotent and MUST produce
 * byte-identical output for every URL form that refers to the same underlying resource — including
 * a URL already stored in an archive's `source:` tag from a PAST version of this plugin (or from
 * the host's own generic `trim_url()`), a freshly-fetched URL this plugin just resolved via
 * `execDownload`, AND every entry this plugin puts in `DownloadResult.version_history[].source`.
 * The host calls this function on both sides of every comparison and does a plain string equality
 * check on the results — if this function ever normalizes the same real-world resource into two
 * different strings depending on which historical form of the URL it was given, the comparison
 * silently fails to match with no error surfaced anywhere, which is far harder to diagnose than an
 * exception. When in doubt, normalize toward the most stable identifier the site guarantees never
 * changes (e.g. e-hentai's numeric `gid`), not toward whatever the most recently observed URL
 * shape happens to look like.
 *
 * Return the input unchanged if this plugin has no additional normalization beyond the host's
 * generic scheme/www/query/trailing-slash trimming. Omitting this export entirely is valid — the
 * host then applies only its own generic `trim_url()`.
 *
 * This declaration exists purely to document the contract; a plugin declares its own
 * `export function canonicalizeSource(url: string): string` rather than importing this type.
 */
export type CanonicalizeSource = (url: string) => string;

