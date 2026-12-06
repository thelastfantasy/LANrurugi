import { readFileSync } from "node:fs"
import { resolve } from "node:path"

import { describe, expect, it } from "vitest"

import { COMPLETE_LANGUAGES } from "@/i18n"

const locale = (code: string) =>
  JSON.parse(readFileSync(resolve(__dirname, `../../src/i18n/locales/${code}.json`), "utf8")) as Record<
    string,
    string
  >

// These languages load without the English fallback, so a key they lack would show as the bare key.
describe("complete translations", () => {
  const english = Object.keys(locale("en"))
  it.each(COMPLETE_LANGUAGES)("%s has every English key, none empty", (code) => {
    const translated = locale(code)
    expect(english.filter((key) => !translated[key])).toEqual([])
  })
})
