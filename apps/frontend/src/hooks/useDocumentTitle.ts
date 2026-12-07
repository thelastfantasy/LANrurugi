import { useEffect } from "react"

import { useSettings } from "@/api/hooks"

/** Matches legacy's own per-page `<title>{htmltitle} - {Page Name}</title>` pattern
 * (`htmltitle` is a site setting); `index.html`'s own `<title>` never varies per route. */
/** The site title from the last time Settings answered, which `index.html` applies before any
 *  script runs: a tab the browser discarded and reloads (or a dev server, which does not write the
 *  title into the page) otherwise showed the bare "LANrurugi" until Settings loaded, or for good
 *  when it could not. */
const SITE_TITLE_KEY = "lrrHtmlTitle"

function cachedSiteTitle(): string | undefined {
  try {
    return localStorage.getItem(SITE_TITLE_KEY) ?? undefined
  } catch {
    return undefined
  }
}

export function useDocumentTitle(pageName?: string) {
  const settings = useSettings()
  const loaded = settings.data?.htmltitle
  const htmltitle = loaded ?? cachedSiteTitle()

  useEffect(() => {
    if (!loaded) return
    try {
      localStorage.setItem(SITE_TITLE_KEY, loaded)
    } catch {
      // Storage can be unavailable (private mode); the title still comes from Settings.
    }
  }, [loaded])

  useEffect(() => {
    if (!htmltitle) return
    document.title = pageName ? `${htmltitle} - ${pageName}` : htmltitle
    return () => {
      document.title = htmltitle
    }
  }, [htmltitle, pageName])
}
