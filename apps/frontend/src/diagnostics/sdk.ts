/**
 * The client half of the diagnostics capture (specs/018, research.md §1).
 *
 * The SDK's DSN points at *this* instance: its own transport posts the standard envelope to
 * `/api/diagnostics/envelope` on the same origin, so capture works with no outbound network and
 * without a custom transport. Nothing is initialised at all when the instance disabled capture.
 */

import type * as SentryModule from "@sentry/react"

import type { ForwardWindow } from "./api"
import { diagnosticsDeviceId } from "./device"

interface DiagnosticsConfig {
  enabled: boolean
  sources: { web: boolean; server: boolean; plugins: boolean }
  breadcrumbs: boolean
  release: string
  version: string
  window: ForwardWindow
}

/** Where envelopes are posted. */
export const INGEST_PATH = "/api/diagnostics/envelope"

/** `fetch` as it was before the SDK (and {@link listenForRequests}) wrapped it. Envelopes go through
 * this one, so posting a span never records another span to post (#282). */
const nativeFetch: typeof fetch =
  typeof window.fetch === "function" ? window.fetch.bind(window) : (...args) => fetch(...args)

/** Whether a request is the SDK's own envelope post, which must not be traced or recorded. */
/** Firefox refusing an event handler a look at a node the page does not own (one injected by a
 * browser extension, or a native control's inner element): React's dispatch reading its fiber, or
 * Sentry's DOM breadcrumbs reading `_sentryId`. That one mouse event goes unhandled and nothing else
 * happens; React's random property suffix made each page load a new issue. */
export const FOREIGN_NODE_ERROR = /Permission denied to access property "(__react(Fiber|Props)\$|_sentryId")/

export function isIngestRequest(url: string): boolean {
  return url.replace(/^https?:\/\/[^/]+/, "").startsWith(INGEST_PATH)
}

/** The SDK, loaded only once the instance turns capture on: it is a large share of the first page
 *  load otherwise, and until `init` runs every call below is a no-op anyway. */
let Sentry: typeof SentryModule | null = null

/** The SDK is initialised; later calls only refresh the scope. */
let started = false
/** An init is in flight, so concurrent callers share it. */
let starting: Promise<void> | null = null

/** An envelope as the protocol writes it: a header line, then one header + payload line per item. */
/** What the SDK hands a transport; derived from the SDK's own option type so it stays in sync. */
type BrowserTransportFactory = NonNullable<NonNullable<Parameters<typeof SentryModule.init>[0]>["transport"]>
type BrowserTransport = ReturnType<BrowserTransportFactory>
type TransportRequest = Parameters<BrowserTransport["send"]>[0]

function serializeEnvelope(request: TransportRequest): string {
  // Newer SDKs hand the transport a prepared body (`{ body }`); older ones hand the tuple itself.
  const prepared = request as unknown as { body?: string | Uint8Array }
  if (prepared.body !== undefined) {
    return typeof prepared.body === "string"
      ? prepared.body
      : new TextDecoder().decode(prepared.body)
  }
  const [header, items] = request as unknown as [
    Record<string, unknown>,
    [Record<string, unknown>, unknown][],
  ]
  let out = `${JSON.stringify(header)}\n`
  for (const [itemHeader, payload] of items ?? []) {
    out += `${JSON.stringify(itemHeader)}\n`
    if (typeof payload === "string") out += `${payload}\n`
    else if (payload instanceof Uint8Array) out += `${new TextDecoder().decode(payload)}\n`
    // An event item's payload arrives as a plain object, not pre-serialised text.
    else out += `${JSON.stringify(payload)}\n`
  }
  return out
}

/**
 * Posts to this instance's own ingest. A custom transport is required rather than the SDK's default:
 * the default derives `<dsn>/api/<project>/envelope/` and Sentry's DSN parser only accepts a
 * *numeric* project id, so pointing it at a path like `/diagnostics` silently disables the client.
 */
export function localTransport(): BrowserTransport {
  return {
    send: async (envelope) => {
      try {
        const response = await nativeFetch(INGEST_PATH, {
          method: "POST",
          headers: { "Content-Type": "application/x-sentry-envelope" },
          body: serializeEnvelope(envelope),
        })
        return { statusCode: response.status }
      } catch {
        // Offline or the instance is restarting: the SDK retries, and nothing is lost for long.
        return { statusCode: 503 }
      }
    },
    flush: async () => true,
  }
}

/** One breadcrumb source for the actions that explain "it broke after I clicked X". */
function listenForClicks() {
  document.addEventListener(
    "click",
    (event) => {
      const target = event.target
      if (!(target instanceof Element)) return
      const element = target.closest("button, a, [role='button']")
      if (!element) return
      const label =
        element.getAttribute("aria-label") ??
        element.textContent?.trim().slice(0, 80) ??
        element.tagName.toLowerCase()
      // No form values, no file names: the label is the whole breadcrumb.
      Sentry?.addBreadcrumb({
        category: "interaction",
        level: "info",
        message: `click ${label}`,
      })
    },
    { capture: true, passive: true },
  )
}

function listenForNavigation() {
  let last = window.location.pathname + window.location.search
  const report = () => {
    const next = window.location.pathname + window.location.search
    if (next === last) return
    Sentry?.addBreadcrumb({ category: "navigation", level: "info", message: `to ${next}` })
    last = next
  }
  window.addEventListener("popstate", report)
  // The SPA pushes state rather than loading pages; polling catches it without patching history.
  window.setInterval(report, 1_000)
}

function listenForRequests() {
  const original = window.fetch
  window.fetch = async (...args: Parameters<typeof fetch>) => {
    const started = performance.now()
    const response = await original(...args)
    const request = args[0]
    const path =
      typeof request === "string"
        ? request
        : request instanceof URL
          ? request.pathname
          : request.url
    // Paths only: a query string can carry a share code.
    const clean = path.replace(/^https?:\/\/[^/]+/, "").split("?")[0]
    if (isIngestRequest(clean)) return response
    const duration = Math.round(performance.now() - started)
    if (!response.ok && response.status >= 400) {
      Sentry?.addBreadcrumb({
        category: "request",
        level: response.status >= 500 ? "error" : "warning",
        message: `${args[1]?.method ?? "GET"} ${clean} → ${response.status} (${duration} ms)`,
        data: { status: response.status, duration },
      })
    } else if (duration > 1_000) {
      Sentry?.addBreadcrumb({
        category: "request",
        level: "info",
        message: `slow ${clean} (${duration} ms)`,
        data: { duration },
      })
    }
    return response
  }
}

/**
 * Initialises capture if the instance allows it. Callable more than once: the first successful call
 * starts the SDK, and later calls only refresh the scope. That matters for the login page — a
 * browser that loads it has no session yet, so the first call finds capture disabled; after the
 * admin logs in, a second call is what actually starts capture (and assigns the device id) without
 * requiring a full reload.
 */
export function startDiagnostics(): Promise<void> {
  if (started) {
    applyScope()
    return Promise.resolve()
  }
  if (!starting) {
    starting = init().finally(() => {
      // A logged-out boot (or capture disabled) must stay retryable: the next login tries again.
      if (!started) starting = null
    })
  }
  return starting
}

async function init(): Promise<void> {
  let config: DiagnosticsConfig
  try {
    const response = await fetch("/api/diagnostics/config")
    if (!response.ok) return
    config = (await response.json()) as DiagnosticsConfig
  } catch {
    // An unreachable config endpoint (logged out, server restarting) simply means no capture.
    return
  }
  if (!config.enabled) return
  let sdk: typeof SentryModule
  try {
    sdk = await import("@sentry/react")
  } catch {
    // The chunk failed to load (an upgrade replaced it, the network dropped): no capture this time.
    return
  }
  Sentry = sdk

  // The DSN exists only to satisfy the SDK (it needs one to enable a client); every envelope goes
  // through `localTransport`, so the numeric project id here is never used to build a URL.
  const dsn = `http://lanrurugi@${window.location.host}/1`
  sdk.init({
    dsn,
    transport: () => localTransport(),
    release: config.release,
    environment: "production",
    maxBreadcrumbs: 50,
    // Browser transactions (pageload + navigation). Matches the server's own rate, read from the
    // same build-time config so a dev instance that forwards everything also *samples* everything
    // — at the old hardcoded 1% a Performance page looks empty even when the plumbing works.
    // 100% while the forwarding window is open (a dev instance, or a user who just pressed
    // "start forwarding" and expects to see the data), 1% otherwise — the same posture the server
    // takes, and the reason a Performance page looked empty at a hardcoded 1% even when the
    // plumbing worked.
    tracesSampleRate: config.window.open ? 1.0 : 0.01,
    integrations: (defaults) => [
      ...defaults,
      sdk.browserTracingIntegration({
        instrumentNavigation: true,
        shouldCreateSpanForRequest: (url) => !isIngestRequest(url),
      }),
    ],
    ignoreErrors: [FOREIGN_NODE_ERROR],
    beforeSend(event) {
      // The server caps a stored event at 64 KB; drop anything absurd before it gets there.
      if (JSON.stringify(event).length > 60_000) return null
      return event
    },
  })
  started = true
  applyScope()
  listenForClicks()
  listenForNavigation()
  listenForRequests()
}

/**
 * The scope data every captured event carries. Re-applied on each login so a session after a
 * logout gets the new device id (the logout hook clears the stored one) instead of the previous
 * session's tag.
 */
function applyScope() {
  if (!Sentry) return
  Sentry.getCurrentScope().setTag("app", "lanrurugi")
  // Which browser this is. The forwarding window is instance-wide, so without an id every admin
  // device's events look alike in the tracker; `display` covers the size differences an id can't
  // show at a glance.
  const device = diagnosticsDeviceId()
  if (device) Sentry.getCurrentScope().setTag("device", device)
  Sentry.getCurrentScope().setContext("display", {
    width: window.screen.width,
    height: window.screen.height,
    viewport_width: window.innerWidth,
    viewport_height: window.innerHeight,
    dpr: window.devicePixelRatio,
  })
}

/** Reports a render failure caught by the React error boundary. */
export function captureRenderError(error: unknown): void {
  Sentry?.captureException(error)
}

/** The ingest URL the SDK derives from {@link diagnosticsDsn}, exported for tests. */
export function ingestUrl(host: string): string {
  return `http://${host}${INGEST_PATH}/`
}

/** Reports a handled failure — one the UI recovered from but still wants to know about. */
export function reportError(error: unknown, context?: Record<string, string>): void {
  const sdk = Sentry
  sdk?.withScope((scope) => {
    for (const [key, value] of Object.entries(context ?? {})) scope.setTag(key, value)
    sdk.captureException(error)
  })
}

/** A handled, non-fatal condition worth seeing in the report window on its own (not just as a
 * breadcrumb attached to some later error). */
export function reportWarning(message: string, data?: Record<string, unknown>): void {
  Sentry?.captureMessage(message, { level: "warning", extra: data })
}

/** The resource sample the panel is currently showing, so an error reported while it is open carries
 * the machine's state at that moment (specs/030 FR-016). `null` clears it again on unmount. */
export function setResourceContext(sample: Record<string, unknown> | null): void {
  Sentry?.getCurrentScope().setContext("resources", sample ?? {})
}

/** A breadcrumb for something worth knowing before an error, without an error of its own. */
export function note(message: string, data?: Record<string, unknown>): void {
  Sentry?.addBreadcrumb({ category: "app", level: "info", message, data })
}

/** Wraps a user action so a failure inside it is reported with the action's name. */
export async function traced<T>(name: string, run: () => Promise<T>): Promise<T> {
  note(`start ${name}`)
  try {
    const result = await run()
    note(`done ${name}`)
    return result
  } catch (error) {
    reportError(error, { action: name })
    throw error
  }
}
