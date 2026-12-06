import i18n from "i18next"
import LanguageDetector from "i18next-browser-languagedetector"
import { useEffect } from "react"
import { initReactI18next } from "react-i18next"

import { usePublicSettings, useSettings } from "@/api/hooks"
import { loadDateLocale } from "@/lib/dateFormat"
import { useSession } from "@/session/SessionProvider"

/** Each language is its own chunk, fetched when it is first used: bundling all fourteen put about
 *  1.8 MB of text in front of every page load, of which a visitor reads one language. */
const LOCALES = import.meta.glob<{ default: Record<string, string> }>("./locales/*.json")

const localeBackend = {
  type: "backend" as const,
  init() {},
  read(
    language: string,
    _namespace: string,
    callback: (error: unknown, data?: Record<string, string> | boolean) => void,
  ) {
    const load = LOCALES[`./locales/${language}.json`]
    if (!load) {
      callback(null, {})
      return
    }
    // The language's date formats come with its strings, so the switch never shows one without
    // the other.
    Promise.all([load(), loadDateLocale(language)]).then(
      ([module]) => callback(null, module.default),
      (error: unknown) => callback(error, false),
    )
  },
}

// The 14 languages legacy LANraragi shipped translation templates for, each keyed by its
// English source string.
export const SUPPORTED_LANGUAGES = [
  { code: "en", nativeName: "English" },
  { code: "ja", nativeName: "日本語" },
  { code: "zh", nativeName: "简体中文" },
  { code: "zh_Hant", nativeName: "繁體中文" },
  { code: "ko", nativeName: "한국어" },
  { code: "fr", nativeName: "Français" },
  { code: "de", nativeName: "Deutsch" },
  { code: "es", nativeName: "Español" },
  { code: "it", nativeName: "Italiano" },
  { code: "pt", nativeName: "Português" },
  { code: "vi", nativeName: "Tiếng Việt" },
  { code: "id", nativeName: "Bahasa Indonesia" },
  { code: "nb_NO", nativeName: "Norsk Bokmål" },
  { code: "as", nativeName: "অসমীয়া" },
] as const

/** Translations that carry every English key (`tests/unit/localeCompleteness.test.ts` keeps them
 *  so), loaded without the English fallback. */
export const COMPLETE_LANGUAGES = ["zh", "ja"]

/** Settles once the detected language (and the English fallback) has loaded; the app is mounted
 *  after it, so no screen renders untranslated keys. A later `changeLanguage` loads before it
 *  switches. */
export const i18nReady = i18n
  .use(localeBackend)
  .use(LanguageDetector)
  .use(initReactI18next)
  .init({
    // Falls back to English rather than rendering blank — `as` ships with zero translated
    // strings, so this path is exercised for real. A complete translation needs no fallback, which
    // spares its readers a second ~290 KB language file on every page load.
    fallbackLng: {
      ...Object.fromEntries(COMPLETE_LANGUAGES.map((code) => [code, []])),
      default: ["en"],
    },
    supportedLngs: SUPPORTED_LANGUAGES.map((l) => l.code),
    interpolation: { escapeValue: false },
    // Keys are literal English source sentences, not a namespace/key hierarchy — i18next's default
    // separators would break real keys containing a colon or period (e.g. "Lines:", "Category:").
    nsSeparator: false,
    keySeparator: false,
    detection: {
      order: ["localStorage", "navigator"],
      caches: ["localStorage"],
      lookupLocalStorage: "lanrurugi_language",
    },
  })

/** Splits the stored preference into an ordered list of language codes.
 *
 * Stored comma-separated in the one `language` setting, so a value written when this was a single
 * choice still reads correctly — one language is a list of length one. */
export function languageOrder(stored: string | undefined): string[] {
  if (!stored || stored === "auto") return []
  return stored
    .split(",")
    .map((code) => code.trim())
    .filter(Boolean)
}

/** The first preferred language this build actually ships translations for. */
export function preferredInterfaceLanguage(
  stored: string | undefined,
): (typeof SUPPORTED_LANGUAGES)[number]["code"] | undefined {
  const codes = SUPPORTED_LANGUAGES.map((l) => l.code)
  return languageOrder(stored).find((code): code is (typeof codes)[number] =>
    (codes as readonly string[]).includes(code),
  )
}

/** The setting a quick language switch should store: the picked language moved to the front, the rest
 *  of the order kept, and "auto" meaning no explicit preference at all.
 *
 *  Moving rather than replacing is the point — the same list also chooses which spelling of a work's
 *  title is shown, so dropping the other entries to honour one interface pick would silently change
 *  more than the interface language. */
export function languageOrderAfterPick(stored: string | undefined, picked: string): string {
  if (picked === "auto") return "auto"
  const rest = languageOrder(stored).filter((code) => code !== picked)
  return [picked, ...rest].join(",")
}

/** Applies the server-side `language` setting on top of i18next's own detection, which has no
 * idea it exists. Falls back to the public `/theme` endpoint's `language` field while logged out. */
export function useApplySettingsLanguage() {
  const { isAuthenticated } = useSession()
  const settings = useSettings({ enabled: isAuthenticated })
  const publicSettings = usePublicSettings({ enabled: settings.data === undefined })
  const language = settings.data?.language ?? publicSettings.data?.language
  useEffect(() => {
    if (!language) return
    if (language === "auto") {
      // Undoes a previous explicit pick, not just stops re-applying it — otherwise the detector's
      // own localStorage cache would keep preferring it forever over real navigator detection.
      localStorage.removeItem("lanrurugi_language")
      void i18n.changeLanguage()
      return
    }
    // An ordered preference list: the first one actually shipped wins. Falling through rather than
    // taking the head means a preference for a language with no translations yet does not blank the
    // interface — it simply defers to the next choice.
    const chosen = preferredInterfaceLanguage(language)
    if (!chosen || i18n.language === chosen) return
    void i18n.changeLanguage(chosen)
  }, [language])
}

export { i18n as default }
