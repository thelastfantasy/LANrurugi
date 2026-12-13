import { useEffect, useRef } from "react"

import { THEME_STORAGE_KEY } from "@/lib/storageKeys"
import { useSession } from "@/session/SessionProvider"

import { usePublicSettings, useSettings } from "./api/hooks"

// Matches legacy's own theme file names/display data (`Utils/Generic.pm::css_default_data`);
// `id` is stored verbatim under Redis `LRR_CONFIG`'s `theme` key.
export const THEMES = [
  { id: "modern.css", name: "Hachikuji", color: "#34353B" },
  { id: "modern_red.css", name: "Nadeko", color: "#E9BBC5" },
  { id: "modern_clear.css", name: "Yotsugi", color: "#FCFCFC" },
  { id: "g.css", name: "H-Verse", color: "#E3E0D1" },
  { id: "ex.css", name: "Sad Panda", color: "#34353B" },
] as const

export const DEFAULT_THEME_ID = "modern.css"

/** Popup-menu palette per theme — real colors read off each theme's own context-menu CSS rules,
 * so the from-scratch `PopupMenu` component matches without linking a menu-plugin CSS file. */
export const MENU_PALETTE: Record<
  (typeof THEMES)[number]["id"],
  { bg: string; border: string; text: string; hoverBg: string; hoverText: string; separator: string; shadow: string }
> = {
  "modern.css": {
    bg: "#34353B",
    border: "#363940",
    text: "#FFFFFF",
    hoverBg: "#43464E",
    hoverText: "#3b97ea",
    separator: "#43464E",
    shadow: "0 2px 5px 0 rgba(0,0,0,.16), 0 2px 10px 0 rgba(0,0,0,.12)",
  },
  "modern_red.css": {
    bg: "#DCDDCB",
    border: "transparent",
    text: "#414135",
    hoverBg: "#E9A53A",
    hoverText: "#F1F1F1",
    separator: "#414135",
    shadow: "0 2px 5px 0 rgba(0,0,0,.16), 0 2px 10px 0 rgba(0,0,0,.12)",
  },
  "modern_clear.css": {
    bg: "#E1E7E9",
    border: "transparent",
    text: "#34495E",
    hoverBg: "#34495E",
    hoverText: "#ed2553",
    separator: "#34495E",
    shadow: "0 2px 5px 0 rgba(0,0,0,.16), 0 2px 10px 0 rgba(0,0,0,.12)",
  },
  "g.css": {
    bg: "#EDEADA",
    border: "#5C0D11",
    text: "#5C0D11",
    hoverBg: "#F2EFDF",
    hoverText: "#5C0D11",
    separator: "#5C0D11",
    shadow: "none",
  },
  "ex.css": {
    bg: "#4f535b",
    border: "#000000",
    text: "#DDDDDD",
    hoverBg: "#3b97ea",
    hoverText: "#f1f1f1",
    separator: "#DDDDDD",
    shadow: "none",
  },
}

// `rem` equivalents of legacy's hardcoded `pt` sizes (16px root assumed). Named by relative size
// (XS/SM/MD), not the pt value, since pt-to-rem isn't a monotonic renaming.
export const FONT_SIZE_XS = "0.667rem"

export const FONT_SIZE_MD = "0.833rem"

export const FONT_SIZE_SM = "0.75rem"

// Shared overlay layering: a fixed backdrop behind a floating menu/popup; `CONTENT` sits one level above.
export const Z_OVERLAY_BACKDROP = 1000

export const Z_OVERLAY_CONTENT = 1001

// Must win against any trigger, including one already floating at `Z_OVERLAY_CONTENT`
// (e.g. a `RatingWidget` inside a `PopupMenu` row) — comfortably above, not merely `+1`.
export const Z_OVERLAY_TOOLTIP = 1100

// Fixed, theme-independent shadow for Base UI popups — not `useMenuPalette()`'s `shadow`, since
// two of the five themes set that to `"none"` (zero elevation cue).
export const FLOATING_POPUP_SHADOW = "0 8px 24px rgba(0,0,0,0.35), 0 2px 6px rgba(0,0,0,0.25)"

// Driven by Base UI's `data-starting-style`/`data-ending-style` hooks; pair with an inline
// `transformOrigin: "var(--transform-origin)"` so scale animates from the trigger-facing edge.
export const FLOATING_POPUP_TRANSITION_CLASSES =
  "transition-[transform,opacity] duration-150 ease-out data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0"

// Same Base UI hooks, but a top-down *reveal* rather than a corner scale: the Library search panel
// unfolds downward from the bar it wraps, which is the effect an address bar's own dropdown has.
// `clip-path` (not `scale-y`) because a vertical scale visibly squashes the row text on the way in,
// and this keeps the panel's top edge — the part sitting behind the bar — fixed while the rest
// reveals. The inset reaches 40px past every edge so `FLOATING_POPUP_SHADOW` is not clipped away
// with it; the starting state's bottom inset lands 40px above the top edge, i.e. nothing visible.
// The *settled* state spells its clip-path out rather than leaving it unset: `clip-path` cannot
// interpolate to or from `none`, so without it the browser jumps straight to the final value and
// only the opacity actually animates (verified by sampling mid-transition).
export const FLOATING_POPUP_REVEAL_DOWN_CLASSES =
  "transition-[clip-path,opacity] duration-150 ease-out [clip-path:inset(-40px)] data-[starting-style]:opacity-0 data-[starting-style]:[clip-path:inset(-40px_-40px_calc(100%+40px)_-40px)] data-[ending-style]:opacity-0 data-[ending-style]:[clip-path:inset(-40px_-40px_calc(100%+40px)_-40px)]"

// Legacy's `.base-overlay` (the Archive Overview modal) hardcodes `z-index: 9000` — anything
// rendering on top of that modal itself (not just a popup triggered from inside it) must clear it.
export const Z_OVERLAY_ABOVE_LEGACY_MODAL = 9500

// react-toastify's default container sits at 9999. A confirmation the user must answer (the phone
// bottom sheet) has to be above the transient notices, or a toast covering its buttons swallows
// the tap until it expires.
export const Z_OVERLAY_ABOVE_TOASTS = 10000

// `Drawer` sits at 9000/9001, above everything on the page — a dialog or tooltip opened from
// inside one (the upload page's drawer holds the "new category" control) would otherwise render
// underneath it and look like nothing happened.
export const Z_OVERLAY_ABOVE_DRAWER = 9200

// The imperative dialogs (`confirmDialog`, `infoDialog`, … in `dialog.tsx`): they can be opened from
// inside any modal or drawer, so they sit above all of them (`Modal` 9001, drawer 9200, the legacy
// overview 9500). Below 9700, which tooltips inside a `Modal` use.
export const Z_DIALOG = 9600

// Tooltips on controls inside a `Modal`, a drawer or the legacy overview, including ones beside a
// popover opened at `Z_OVERLAY_ABOVE_LEGACY_MODAL`: the default `Z_OVERLAY_TOOLTIP` is under all of
// them, so such a tooltip never shows.
export const Z_TOOLTIP_ABOVE_OVERLAYS = 9700

const LEGACY_STRUCTURAL_CSS_ID = "legacy-structural-css"
const LEGACY_THEME_CSS_ID = "legacy-theme-css"
const LEGACY_FILEUPLOAD_CSS_ID = "legacy-fileupload-css"
const LEGACY_COLLAPSIBLE_CSS_ID = "legacy-collapsible-css"

export function ensureLink(id: string, href: string) {
  let link = document.getElementById(id) as HTMLLinkElement | null
  if (!link) {
    link = document.createElement("link")
    link.id = id
    link.rel = "stylesheet"
    // Appended (not inserted at a fixed position) so it lands after Tailwind's `@import`s —
    // same-specificity selectors are decided by source order, and legacy's CSS must win that.
    document.head.appendChild(link)
  }
  // Compared as written: `link.href` is the resolved absolute URL, so comparing it to a path
  // reassigned (and re-fetched) the sheet on every call.
  if (link.getAttribute("href") !== href) link.setAttribute("href", href)
  return link
}

function whenLoaded(link: HTMLLinkElement): Promise<void> {
  if (link.sheet) return Promise.resolve()
  return new Promise((resolve) => {
    link.addEventListener("load", () => resolve(), { once: true })
    link.addEventListener("error", () => resolve(), { once: true })
  })
}

/** Links legacy's structural stylesheets and resolves once they, and `index.html`'s theme sheet,
 * have loaded (or failed), at most `timeoutMs` later. Script-added sheets do not block rendering,
 * so mounting before they arrive painted the library unstyled for a moment — `ul` default
 * indentation beside the carousel, among others. */
export function loadLegacyStylesheets(timeoutMs = 3000): Promise<void> {
  const links = [
    ensureLink(LEGACY_STRUCTURAL_CSS_ID, "/legacy/lrr.css"),
    ensureLink(LEGACY_FILEUPLOAD_CSS_ID, "/legacy/fileupload-vendor.css"),
    ensureLink(LEGACY_COLLAPSIBLE_CSS_ID, "/legacy/allcollapsible.css"),
  ]
  const theme = document.getElementById(LEGACY_THEME_CSS_ID)
  if (theme instanceof HTMLLinkElement) links.push(theme)
  return Promise.race([
    Promise.all(links.map(whenLoaded)).then(() => undefined),
    new Promise<void>((resolve) => setTimeout(resolve, timeoutMs)),
  ])
}

// Dev only (see `legacyCssHotReload` in vite.config.ts): re-fetch a legacy stylesheet in place when
// its file changes, since HMR does not reach these hand-added links.
if (import.meta.hot) {
  import.meta.hot.on("legacy-css-changed", ({ path }: { path: string }) => {
    for (const link of document.querySelectorAll<HTMLLinkElement>('link[rel="stylesheet"]')) {
      if (new URL(link.href).pathname === path) link.href = `${path}?t=${Date.now()}`
    }
  })
}

/** Removes a `<link>` added by {@link ensureLink} — needed for page-scoped CSS an SPA route
 * change must undo by hand (legacy discards it via full page load instead). */
export function removeLink(id: string) {
  document.getElementById(id)?.remove()
}

const LEGACY_CONFIG_CSS_ID = "legacy-config-css"

/** `config.css` globally restyles every `input[type=checkbox]` into an ON/OFF toggle — shared by
 * `Settings` and `Plugins`, the two pages that link it. */
export function useLegacyConfigCss() {
  useEffect(() => {
    ensureLink(LEGACY_CONFIG_CSS_ID, "/legacy/config.css")
    return () => removeLink(LEGACY_CONFIG_CSS_ID)
  }, [])
}

/** Links legacy's real stylesheets: `lrr.css` (structural, loaded once), the currently-selected
 * theme file, and the `blueimp-file-upload`/collapsible vendor CSS legacy's templates also load.
 *
 * `opts.preferAdminTheme` makes logged-out rendering use the public `/theme` response's
 * `admin_theme` field instead of the guest-eligible `theme` field. `/login` uses this so the
 * admin-password screen always matches the administrator's own theme even when guest mode is on
 * and the guest theme is a different one. */
export function useApplyTheme(opts?: { preferAdminTheme?: boolean }) {
  const {
    isAuthenticated: isAdminSession,
    isSuccess: isSessionSuccess,
    isError: isSessionError,
    isFetching: isSessionFetching,
  } = useSession()
  const settings = useSettings({ enabled: isAdminSession })
  const publicTheme = usePublicSettings({ enabled: !isAdminSession })

  useEffect(() => {
    void loadLegacyStylesheets()
  }, [])

  // Only fall back to `DEFAULT_THEME_ID` once both queries have genuinely settled — applying it
  // too early overwrites `index.html`'s own synchronous theme application, flashing the default.
  const settingsDisabledAndLoginStatusSettled =
    !isAdminSession && settings.data === undefined && (isSessionSuccess || isSessionError)
  const settingsSettled = isAdminSession
    ? settings.isSuccess || settings.isError
    : settingsDisabledAndLoginStatusSettled
  const publicThemeSettled = publicTheme.isSuccess || publicTheme.isError
  // `settings.data` can be populated by other hooks even while logged out (e.g.
  // `useDocumentTitle` on `/login` still asks for guest-visible settings), and in that guest
  // response `theme` means the guest theme, not the admin's. Only trust it for a real admin
  // session; public/admin-unknown rendering goes through `/theme`'s `admin_theme`/effective
  // `theme` fields instead.
  const settingsTheme = isAdminSession ? settings.data?.theme : undefined
  const resolvedTheme =
    settingsTheme ??
    (opts?.preferAdminTheme ? (publicTheme.data?.admin_theme ?? publicTheme.data?.theme) : publicTheme.data?.theme)
  // What is currently painted, so a revalidation cannot repaint a *different* theme and then
  // repaint it back. A token refresh re-reads `/login/status` (and rotates identity-scoped
  // queries); for that moment `isAuthenticated` can read false, which resolved as the guest theme
  // — the page went dark and then back to the admin theme on its own (reported 2026-11-06 as
  // "背景突然变黑然后变黄", with no user action). First paint is `index.html`'s job, so holding here
  // never leaves the page unstyled.
  const lastAppliedTheme = useRef<string | null>(null)
  useEffect(() => {
    if (isSessionFetching && lastAppliedTheme.current !== null) return
    if (!resolvedTheme && !(settingsSettled && publicThemeSettled)) return
    const theme = resolvedTheme ?? DEFAULT_THEME_ID
    lastAppliedTheme.current = theme
    document.documentElement.dataset.theme = theme
    ensureLink(LEGACY_THEME_CSS_ID, `/legacy/themes/${theme}`)
    // Only a real admin session's own theme belongs in `lrrTheme` — it's `index.html`'s
    // dev-server-only fallback for *that* value specifically (see that file's own docs), read
    // before any session exists. Writing a guest's resolved theme here would leave the *next*
    // guest visit's dev-mode first paint reading a stale admin-or-guest value that has nothing to
    // do with the admin's actual preference.
    if (isAdminSession && settingsTheme) {
      try {
        localStorage.setItem(THEME_STORAGE_KEY, theme)
      } catch {
        /* empty */
      }
    } else if (publicThemeSettled) {
      // A confirmed guest/logged-out resolution — proactively clear any `lrrTheme` left behind by
      // an admin session (or, historically, by the `get_settings` guest-leak bug this same commit
      // fixes server-side) rather than leaving it for `index.html`'s own dev-mode fallback to keep
      // reading on every future guest visit until someone manually clears it.
      try {
        localStorage.removeItem(THEME_STORAGE_KEY)
      } catch {
        /* empty */
      }
    }
  }, [
    resolvedTheme,
    settingsSettled,
    publicThemeSettled,
    settingsTheme,
    isAdminSession,
    isSessionFetching,
  ])
}
