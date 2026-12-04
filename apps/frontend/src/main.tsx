import "./index.css"
import { i18nReady } from "./i18n"

import { QueryClientProvider } from "@tanstack/react-query"
import { StrictMode } from "react"
import { createRoot } from "react-dom/client"

import { queryClient } from "./api/queryClient"
import { App } from "./App"
import { ErrorBoundary } from "./components/common-ui/Display/ErrorBoundary"
import { startDiagnostics } from "./diagnostics/sdk"
import { syncLibraryCookie } from "./lib/librarySearch"
import {
  hasImageFormatSupportCookie,
  installImageFormatSupportCookie,
} from "./lib/utils/imageFormatSupport"
import { SessionProvider } from "./session/SessionProvider"

async function bootstrap() {
  // For the next page load: the server reads these to answer the Library's first search inline.
  try {
    syncLibraryCookie()
  } catch {
    // Storage can be unavailable (private mode); the page then searches the usual way.
  }
  // Feature-detect JXL/WebP before the first image request is rendered. The result is persisted in
  // a cookie so plain `<img>` thumbnail/page requests carry the same capability signal as the
  // reader's own `fetch()` calls. Only a first visit waits for it: with a cookie from an earlier
  // visit the probe reruns in the background, since it costs a noticeable slice of startup on a
  // phone. A detection failure must never keep the app from mounting; the backend's own default
  // remains the existing WebP pipeline.
  const firstVisit = !hasImageFormatSupportCookie()
  const probe = installImageFormatSupportCookie().catch(() => undefined)
  // The interface language arrives as its own chunk; a failed load still mounts the app, which
  // then shows keys rather than nothing.
  await Promise.all([i18nReady.catch(() => undefined), firstVisit ? probe : undefined])
  void startDiagnostics()
  const root = document.getElementById("root")
  if (!root) throw new Error("missing #root element")
  // #287: `import.meta.env.DEV` is a build-time constant, so a production bundle drops this branch
  // and never emits the overlay's chunk.
  let rootOptions: Parameters<typeof createRoot>[1]
  if (import.meta.env.DEV) {
    const overlay = await import("./devtools/devOverlay")
    overlay.installDevOverlay()
    rootOptions = overlay.devRootOptions
  }
  createRoot(root, rootOptions).render(
    <StrictMode>
      <ErrorBoundary>
        <QueryClientProvider client={queryClient}>
          <SessionProvider>
            <App />
          </SessionProvider>
        </QueryClientProvider>
      </ErrorBoundary>
    </StrictMode>,
  )
}

void bootstrap()
