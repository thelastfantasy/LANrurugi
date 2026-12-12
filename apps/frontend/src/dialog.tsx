import type { ReactNode } from "react"
import { useEffect, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useTranslation } from "react-i18next"

import { BottomSheet, ChoiceSheet, ConfirmSheet, PopupMenu } from "@/components/common-ui/Display"
import { Tooltip } from "@/components/common-ui/Display"
import { Checkbox, CheckboxField, Input } from "@/components/common-ui/Form"
import { SearchSyntaxHelp } from "@/components/Display"

import { useStats } from "./api/hooks"
import { PHONE_QUERY, useIsNarrowViewport } from "./hooks/useIsNarrowViewport"
import { useMenuPalette } from "./hooks/useMenuPalette"
import { type FilterSuggestion, tagSuggestions } from "./lib/searchSuggestions"
import { Z_DIALOG } from "./theme"

// Themed prompt/confirm replacements driven by module-level state, rendered by <DialogHost />.

export type NewCategoryResult = { name: string; isDynamic: boolean; search: string; visibleToGuest: boolean }

/** One of 8 rect-border points the icon can be anchored to (wire-format short codes). */
export type StampAnchor = "tl" | "t" | "tr" | "r" | "br" | "b" | "bl" | "l"

const STAMP_ANCHORS: StampAnchor[] = ["tl", "t", "tr", "r", "br", "b", "bl", "l"]

/** How the rect's interior is rendered — mosaic/blur obscure via backdrop-filter (no real CSS
 * pixelation exists, so mosaic is a strong blur). */
export type StampFill = "solid" | "stripes" | "mosaic" | "blur"

/** Sharp (right-angle) vs rounded corners on the rect's outline. */
export type StampCorner = "sharp" | "round"

/** Resting-state outline visibility; selecting a stamp always shows the outline. */
export type StampDisplay = "hover" | "always"

export interface StampRect {
  x: number
  y: number
  width: number
  height: number
  anchor: StampAnchor
  color: string
  fill: StampFill
  corner: StampCorner
  display: StampDisplay
  // Stacking order among overlapping rects on a page; higher paints on top. Defaults to 0.
  layer: number
}

// Last-picked rect style across dialog opens this session.
let lastPickedAnchor: StampAnchor = "tl"
let lastPickedFill: StampFill = "solid"
let lastPickedCorner: StampCorner = "sharp"
let lastPickedDisplay: StampDisplay = "hover"

/** Wire string → `StampRect`, or null; segments past `color` are optional for older stored rects. */
export function parseStampRect(rect: string): StampRect | null {
  if (!rect) return null
  const [xStr, yStr, wStr, hStr, anchorStr, color, fillStr, cornerStr, displayStr, layerStr] = rect.split(",")
  const x = Number(xStr)
  const y = Number(yStr)
  const width = Number(wStr)
  const height = Number(hStr)
  if ([x, y, width, height].some((n) => Number.isNaN(n))) return null
  const anchor = STAMP_ANCHORS.includes(anchorStr as StampAnchor) ? (anchorStr as StampAnchor) : "tl"
  const fill: StampFill =
    fillStr === "stripes" || fillStr === "mosaic" || fillStr === "blur" ? fillStr : "solid"
  const corner: StampCorner = cornerStr === "round" ? "round" : "sharp"
  const display: StampDisplay = displayStr === "always" ? "always" : "hover"
  const layer = Number(layerStr)
  return {
    x,
    y,
    width,
    height,
    anchor,
    color: color && /^#[0-9a-fA-F]{6}$/.test(color) ? color : "#ff0000",
    fill,
    corner,
    display,
    layer: Number.isFinite(layer) ? layer : 0,
  }
}

/** `StampRect` → wire string, the inverse of `parseStampRect`. */
export function formatStampRect(rect: StampRect): string {
  return `${rect.x.toFixed(2)},${rect.y.toFixed(2)},${rect.width.toFixed(2)},${rect.height.toFixed(2)},${rect.anchor},${rect.color},${rect.fill},${rect.corner},${rect.display},${rect.layer}`
}

/** Where an anchor code sits on the rect's border, as a rect-relative 0-100 percent pair. */
export function anchorPercent(anchor: StampAnchor): { x: number; y: number } {
  switch (anchor) {
    case "tl":
      return { x: 0, y: 0 }
    case "t":
      return { x: 50, y: 0 }
    case "tr":
      return { x: 100, y: 0 }
    case "r":
      return { x: 100, y: 50 }
    case "br":
      return { x: 100, y: 100 }
    case "b":
      return { x: 50, y: 100 }
    case "bl":
      return { x: 0, y: 100 }
    case "l":
      return { x: 0, y: 50 }
  }
}

export type StampEditorResult = { content: string; icon: string; rect: StampRect | null }

type DialogRequest =
  | {
      kind: "prompt"
      message: string
      defaultValue: string
      placeholder: string
      multiline: boolean
      presets: PromptPreset[]
      rememberKey?: string
      /** OK on an empty field says so instead of answering `""`. */
      required: boolean
      resolve: (value: string | null) => void
    }
  | {
      kind: "confirm"
      message: ReactNode
      danger: boolean
      // The confirm button stays disabled until typed text matches the localized "delete" word
      // (`typedWord` overrides that word for actions whose verb is not "delete").
      requireTypedConfirmation: boolean
      typedWord?: string
      resolve: (value: boolean) => void
    }
  | {
      kind: "newCategory"
      resolve: (value: NewCategoryResult | null) => void
    }
  | {
      kind: "renameArchive"
      currentStem: string
      extension: string
      resolve: (value: string | null) => void
    }
  | {
      kind: "stampEditor"
      defaultContent: string
      defaultIcon: string
      defaultRect: StampRect | null
      resolve: (value: StampEditorResult | null) => void
    }
  | {
      kind: "info"
      message: ReactNode
      resolve: () => void
    }
  | {
      kind: "choice"
      message: ReactNode
      choices: readonly DialogChoice[]
      resolve: (value: string | null) => void
    }

let currentRequest: DialogRequest | null = null
const requestKeys = new WeakMap<DialogRequest, number>()
let nextRequestKey = 0
function requestKey(request: DialogRequest): number {
  let key = requestKeys.get(request)
  if (key === undefined) {
    key = nextRequestKey++
    requestKeys.set(request, key)
  }
  return key
}
let listeners: (() => void)[] = []

function setRequest(request: DialogRequest | null) {
  currentRequest = request
  listeners.forEach((l) => l())
}

/** Drop-in replacement for `window.prompt` — resolves the entered string, or null if cancelled.
 * The field's placeholder is `placeholder`, else the default value. `presets` are buttons under the
 * field that fill it in (see [`PromptPreset`]); with `rememberKey` a checkbox under them makes the
 * preset in use the default, which then pre-fills the field next time (kept in this browser under
 * that key). `multiline` swaps the one-line
 * input (Enter submits) for a growing textarea (Enter is a newline). */
export function promptDialog(
  message: string,
  defaultValue = "",
  {
    placeholder,
    multiline = false,
    presets = [],
    rememberKey,
    required = false,
  }: {
    placeholder?: string
    multiline?: boolean
    presets?: PromptPreset[]
    rememberKey?: string
    /** For a value that cannot be empty: OK on an empty field shows a hint instead of closing. */
    required?: boolean
  } = {},
): Promise<string | null> {
  return new Promise((resolve) => {
    setRequest({
      kind: "prompt",
      message,
      defaultValue,
      placeholder: placeholder || defaultValue,
      multiline,
      presets,
      rememberKey,
      required,
      resolve,
    })
  })
}

/** A prompt button that fills the field with `value` and selects its `select` part (a "..." the
 *  user is meant to type over), or puts the caret at the end when there is none. */
export interface PromptPreset {
  /** Stable name, stored when the preset is made the default. */
  id: string
  label: string
  value: string
  select?: string
}

/** The preset `value` still follows: its text around `select` kept, whatever replaced the part
 *  meant to be typed over ("第3章" for "第...章"). */
function presetInUse(value: string, presets: PromptPreset[]): PromptPreset | null {
  for (const preset of presets) {
    const at = preset.select ? preset.value.indexOf(preset.select) : -1
    if (at < 0) {
      if (value === preset.value) return preset
      continue
    }
    const before = preset.value.slice(0, at)
    const after = preset.value.slice(at + (preset.select ?? "").length)
    if (value.length >= before.length + after.length && value.startsWith(before) && value.endsWith(after)) {
      return preset
    }
  }
  return null
}

/** The preset whose part to type over is still there untouched ("第...章" as filled in): such a
 *  value is a forgotten blank, not a title, and is not submitted. */
function unfilledPreset(value: string, presets: PromptPreset[]): PromptPreset | null {
  const preset = presetInUse(value, presets)
  if (!preset?.select) return null
  const at = preset.value.indexOf(preset.select)
  return value.slice(at, at + preset.select.length) === preset.select &&
    value.length === preset.value.length
    ? preset
    : null
}

function readRemembered(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

function writeRemembered(key: string, id: string | null) {
  try {
    if (id) localStorage.setItem(key, id)
    else localStorage.removeItem(key)
  } catch {
    // Private mode or blocked storage: the default simply is not kept.
  }
}

const PROMPT_FIELD_ID = "dialog-prompt-field"

function applyPreset(preset: PromptPreset, setValue: (value: string) => void) {
  setValue(preset.value)
  selectPresetPart(preset)
}

/** Focuses the field and selects the preset's part to type over, once React has written it. */
function selectPresetPart(preset: PromptPreset) {
  const start = preset.select ? preset.value.indexOf(preset.select) : -1
  const [from, to] =
    start >= 0 ? [start, start + (preset.select ?? "").length] : [preset.value.length, preset.value.length]
  // After React has written the value into the field.
  requestAnimationFrame(() => {
    const field = document.getElementById(PROMPT_FIELD_ID) as HTMLInputElement | HTMLTextAreaElement | null
    field?.focus()
    field?.setSelectionRange(from, to)
  })
}

/** The prompt's preset buttons under a "预设" label, drawn like the backup page's cron presets. */
function PromptPresets({
  presets,
  onPick,
  remember,
  unfilled,
}: {
  presets: PromptPreset[]
  onPick: (preset: PromptPreset) => void
  /** OK was pressed with this preset's blank still in the field. */
  unfilled?: PromptPreset | null
  /** The "make it the default" checkbox, when the prompt remembers one; usable only while the field
   *  still follows a preset. */
  remember?: { checked: boolean; enabled: boolean; onChange: (checked: boolean) => void }
}) {
  const { t } = useTranslation()
  if (presets.length === 0) return null
  return (
    <div style={{ textAlign: "left", margin: "-4px 0 12px" }}>
      {unfilled && (
        <div role="alert" style={{ color: "#d33", fontSize: "0.9em", marginBottom: 8 }}>
          {t("common.presetUnfilled", { part: unfilled.select })}
        </div>
      )}
      <span className="backup-preset-label">{t("common.presets")}</span>
      <div className="backup-preset-row">
        {presets.map((preset) => (
          <button key={preset.id} type="button" className="stdbtn backup-preset prompt-preset" onClick={() => onPick(preset)}>
            {preset.label}
          </button>
        ))}
      </div>
      {remember && (
        <div style={{ marginTop: 8 }}>
          <CheckboxField checked={remember.checked && remember.enabled} disabled={!remember.enabled} onCheckedChange={remember.onChange}>
            {t("common.makePresetDefault")}
          </CheckboxField>
        </div>
      )}
    </div>
  )
}

/** Drop-in replacement for `window.confirm`. `danger` styles the button red for destructive
 * actions; `requireTypedConfirmation` additionally requires typing the localized "delete" word. */
export function confirmDialog(
  message: ReactNode,
  danger = false,
  requireTypedConfirmation = false,
): Promise<boolean> {
  return new Promise((resolve) => {
    setRequest({ kind: "confirm", message, danger, requireTypedConfirmation, resolve })
  })
}

/** `confirmDialog` with a caller-chosen word to type, for actions too large to approve with one
 *  click (a full database restore reads "type 还原", not "type 删除"). */
export function typedConfirmDialog(message: ReactNode, word: string): Promise<boolean> {
  return new Promise((resolve) => {
    setRequest({ kind: "confirm", message, danger: true, requireTypedConfirmation: true, typedWord: word, resolve })
  })
}

/** Single-button acknowledgement dialog for content that can't be recovered if dismissed unread. */
export function infoDialog(message: ReactNode): Promise<void> {
  return new Promise((resolve) => {
    setRequest({ kind: "info", message, resolve: () => resolve() })
  })
}

/** One named option in a `choiceDialog`. */
export interface DialogChoice {
  value: string
  label: string
  danger?: boolean
}

/** Confirm dialog with named outcomes instead of yes/no — e.g. "delete these snapshots too" vs
 *  "keep them". Resolves the picked `value`, or null when cancelled. */
export function choiceDialog(
  message: ReactNode,
  choices: readonly DialogChoice[],
): Promise<string | null> {
  return new Promise((resolve) => {
    setRequest({ kind: "choice", message, choices, resolve })
  })
}

/** Combined "New Category" dialog (name + static/dynamic tabs). Resolves null if cancelled. */
export function newCategoryDialog(): Promise<NewCategoryResult | null> {
  return new Promise((resolve) => {
    setRequest({ kind: "newCategory", resolve })
  })
}

/** Filename-rename dialog — the extension is a fixed non-editable suffix. Resolves the new stem
 * only, or null if cancelled. */

/** Stamp name field + emoji/icon grid, plus anchor/color pickers for a rect placement. */
export function stampEditorDialog(
  defaultContent = "",
  defaultIcon = "",
  defaultRect: StampRect | null = null,
): Promise<StampEditorResult | null> {
  return new Promise((resolve) => {
    setRequest({ kind: "stampEditor", defaultContent, defaultIcon, defaultRect, resolve })
  })
}

/** A literal emoji as-is; a Font Awesome icon `fa:`-prefixed to tell the two apart. */
export function renderStampIcon(icon: string): React.ReactNode {
  if (!icon) return null
  if (icon.startsWith("fa:")) {
    const { cls, color } = parseFaIcon(icon)
    return <i className={`fas ${cls}`} style={color ? { color } : undefined} aria-hidden="true"></i>
  }
  return icon
}

/** `fa:<class>` or `fa:<class>:<#rrggbb>` — the color segment only applies to a FA icon. */
function parseFaIcon(icon: string): { cls: string; color: string | null } {
  const [, cls, color] = icon.split(":")
  return { cls: cls ?? "", color: color && /^#[0-9a-fA-F]{6}$/.test(color) ? color : null }
}

interface EmojiEntry {
  emoji: string
  name: string
  slug: string
}
interface EmojiGroup {
  name: string
  slug: string
  emojis: EmojiEntry[]
}
// Full CLDR emoji set (9 groups), loaded lazily in `useEmojiGroups` below.
const EMOJI_GROUP_TAB_ICON: Record<string, string> = {
  smileys_emotion: "😀",
  people_body: "👋",
  animals_nature: "🐻",
  food_drink: "🍔",
  travel_places: "🚗",
  activities: "⚽",
  objects: "💡",
  symbols: "❤️",
  flags: "🏳️",
}

// Excluded from the Flags category specifically (not a general moderation list).
const EXCLUDED_EMOJI_SLUGS = new Set(["flag_taiwan"])

// Last icon color picked this session; separate from the rect outline color below.
let lastPickedColor = "#000000"

/** Last-picked rect style, applied as the starting point for a newly-drawn rectangle. */
export function lastPickedRectStyle(): {
  anchor: StampAnchor
  color: string
  fill: StampFill
  corner: StampCorner
  display: StampDisplay
} {
  return {
    anchor: lastPickedAnchor,
    color: lastPickedRectColor,
    fill: lastPickedFill,
    corner: lastPickedCorner,
    display: lastPickedDisplay,
  }
}
let lastPickedRectColor = "#ff0000"

/** Max recently-submitted colors remembered per picker (3-column x 2-row swatch grid). */
const COLOR_HISTORY_LIMIT = 6

/** Separate history lists per picker — appended to only on submission, not on every onChange. */
let iconColorHistory: string[] = []
let rectColorHistory: string[] = []

/** Records `color` as the most-recent entry, capped at COLOR_HISTORY_LIMIT; returns a new array. */
function recordColorHistory(history: string[], color: string): string[] {
  return [color, ...history.filter((c) => c !== color)].slice(0, COLOR_HISTORY_LIMIT)
}

interface EmojiZhNames {
  groups: Record<string, string>
  emojis: Record<string, string>
}

// Swaps in generated Chinese names for `zh`; other languages keep the package's English names.
function useEmojiGroups(): EmojiGroup[] | null {
  const { i18n } = useTranslation()
  const language = i18n.resolvedLanguage ?? i18n.language
  const [groups, setGroups] = useState<EmojiGroup[] | null>(null)
  useEffect(() => {
    let cancelled = false
    void Promise.all([
      import("unicode-emoji-json/data-by-group.json"),
      language === "zh" ? import("./i18n/emoji-names-zh.json") : Promise.resolve(null),
    ]).then(([mod, zhMod]) => {
      if (cancelled) return
      // TS reads the JSON's sequential numeric keys as an array — exactly the shape we need.
      const raw = mod.default as unknown as EmojiGroup[]
      const zhNames = zhMod?.default as unknown as EmojiZhNames | undefined
      setGroups(
        raw.map((g) => ({
          ...g,
          name: zhNames?.groups[g.slug] ?? g.name,
          emojis: g.emojis
            .filter((e) => !EXCLUDED_EMOJI_SLUGS.has(e.slug))
            .map((e) => ({ ...e, name: zhNames?.emojis[e.emoji] ?? e.name })),
        })),
      )
    })
    return () => {
      cancelled = true
    }
  }, [language])
  return groups
}

const STAMP_FA_ICONS = [
  "fa-star", "fa-heart", "fa-fire", "fa-check", "fa-xmark", "fa-question", "fa-exclamation",
  "fa-thumbtack", "fa-bookmark", "fa-flag", "fa-eye", "fa-comment", "fa-bell", "fa-bolt",
  "fa-crown", "fa-gem", "fa-skull", "fa-paw", "fa-leaf", "fa-music", "fa-circle", "fa-triangle-exclamation",
]

// Declared at module scope — components re-declared in render get new identities and remount
// on every keystroke.
function OptionButton({
  selected,
  title,
  onClick,
  palette,
  children,
}: {
  selected: boolean
  title?: string
  onClick: () => void
  palette: ReturnType<typeof useMenuPalette>
  children: React.ReactNode
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      title={title}
      style={{
        width: 32,
        height: 32,
        fontSize: 16,
        flexShrink: 0,
        boxSizing: "border-box",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        // 2px currentColor border — palette.hoverBg reads too close to the unselected background.
        border: `2px solid ${selected ? "currentColor" : "transparent"}`,
        borderRadius: 4,
        background: selected ? palette.hoverBg : "transparent",
        color: selected ? palette.hoverText : "inherit",
        cursor: "pointer",
      }}
    >
      {children}
    </button>
  )
}

function TabButton({
  selected,
  title,
  onClick,
  palette,
  children,
}: {
  selected: boolean
  title?: string
  onClick: () => void
  palette: ReturnType<typeof useMenuPalette>
  children: React.ReactNode
}) {
  return (
    <button
      type="button"
      role="tab"
      aria-selected={selected}
      title={title}
      onClick={onClick}
      style={{
        width: 24,
        height: 24,
        flexShrink: 0,
        fontSize: 14,
        lineHeight: 1,
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        boxSizing: "border-box",
        padding: 0,
        margin: 0,
        border: `1px solid ${selected ? palette.border : "transparent"}`,
        borderRadius: 3,
        background: selected ? palette.hoverBg : "transparent",
        color: selected ? palette.hoverText : "inherit",
        cursor: "pointer",
      }}
    >
      {children}
    </button>
  )
}

function IconPicker({ icon, onChange }: { icon: string; onChange: (icon: string) => void }) {
  const { t } = useTranslation()
  const emojiGroups = useEmojiGroups()
  const [tab, setTab] = useState<string>("icons")
  const palette = useMenuPalette()
  const activeGroup = emojiGroups?.find((g) => g.slug === tab)

  return (
    <div style={{ textAlign: "left", marginBottom: 12 }}>
      {/* Icon-only tabs (title carries the name) — text labels can't fit; nowrap + overflow
          guarantees a single row. */}
      <div role="tablist" style={{ display: "flex", flexWrap: "nowrap", overflowX: "auto", justifyContent: "space-between", gap: 2, marginBottom: 6 }}>
        <TabButton selected={tab === "icons"} title={t("app.icons") ?? undefined} onClick={() => setTab("icons")} palette={palette}>
          <i className="fas fa-icons" aria-hidden="true"></i>
        </TabButton>
        <div aria-hidden="true" style={{ flexShrink: 0, width: 1, alignSelf: "stretch", background: palette.border, margin: "0 2px" }} />
        {emojiGroups?.map((g) => (
          <TabButton key={g.slug} selected={tab === g.slug} title={g.name} onClick={() => setTab(g.slug)} palette={palette}>
            {EMOJI_GROUP_TAB_ICON[g.slug] ?? g.emojis[0]?.emoji}
          </TabButton>
        ))}
      </div>
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: 4,
          height: 148,
          overflowY: "auto",
          padding: 4,
          border: `1px solid ${palette.border}`,
          borderRadius: 4,
        }}
      >
        {tab === "icons"
          ? STAMP_FA_ICONS.map((cls) => {
              const value = `fa:${cls}`
              return (
                <OptionButton
                  key={cls}
                  selected={icon === value}
                  title={cls}
                  palette={palette}
                  onClick={() => onChange(icon === value ? "" : value)}
                >
                  <i className={`fas ${cls}`} aria-hidden="true"></i>
                </OptionButton>
              )
            })
          : activeGroup
            ? activeGroup.emojis.map((e) => (
                <OptionButton
                  key={e.emoji}
                  selected={icon === e.emoji}
                  title={e.name}
                  palette={palette}
                  onClick={() => onChange(icon === e.emoji ? "" : e.emoji)}
                >
                  {e.emoji}
                </OptionButton>
              ))
            : (
                <span style={{ opacity: 0.6, padding: 4 }}>{t("common.loading") ?? undefined}</span>
              )}
      </div>
    </div>
  )
}

const FILL_STYLES: StampFill[] = ["solid", "stripes", "mosaic", "blur"]
const FILL_LABEL: Record<StampFill, string> = {
  solid: "Solid",
  stripes: "Stripes",
  mosaic: "Mosaic",
  blur: "Blur",
}

/** Preview swatch for one fill option — mosaic/blur show a frosted placeholder (nothing behind
 * a small swatch to blur). */
function FillSwatch({ fill, color }: { fill: StampFill; color: string }) {
  const SIZE = 18
  if (fill === "solid" || fill === "stripes") {
    return (
      <div
        style={{
          width: SIZE,
          height: SIZE,
          border: `1px solid ${color}`,
          background:
            fill === "solid"
              ? `${color}66`
              : `repeating-linear-gradient(45deg, ${color}66 0, ${color}66 2px, transparent 2px, transparent 5px)`,
        }}
      />
    )
  }
  return (
    <div
      style={{
        width: SIZE,
        height: SIZE,
        border: `1px solid ${color}`,
        background: "repeating-conic-gradient(#8888 0% 25%, #ccc8 0% 50%) 0 0 / 6px 6px",
        opacity: fill === "mosaic" ? 0.9 : 0.6,
      }}
    />
  )
}

const ANCHOR_LABEL: Record<StampAnchor, string> = {
  tl: "Top Left",
  t: "Top",
  tr: "Top Right",
  r: "Right",
  br: "Bottom Right",
  b: "Bottom",
  bl: "Bottom Left",
  l: "Left",
}

/** Native color input with a hover tooltip of recently-submitted colors (3x2 swatch grid). */
function ColorPickerWithHistory({
  value,
  onChange,
  history,
  disabled,
  title,
  id,
}: {
  value: string
  onChange: (color: string) => void
  history: string[]
  disabled?: boolean
  title?: string
  id?: string
}) {
  const input = (
    <input
      id={id}
      type="color"
      value={value}
      disabled={disabled}
      title={title}
      onChange={(e) => onChange(e.target.value)}
      style={{
        width: 25,
        height: 25,
        flexShrink: 0,
        padding: 0,
        border: "none",
        cursor: disabled ? "default" : "pointer",
        opacity: disabled ? 0.4 : 1,
      }}
    />
  )
  if (history.length === 0) return input
  return (
    // Above the stamp editor dialog it sits in: the default tooltip layer is below `Z_DIALOG`.
    <Tooltip
      zIndex={Z_DIALOG + 2}
      maxWidth={100}
      label={
        <div style={{ display: "grid", gridTemplateColumns: "repeat(3, 1fr)", gap: 4, padding: 2 }}>
          {history.map((c) => (
            <button
              key={c}
              type="button"
              title={c}
              onClick={() => onChange(c)}
              style={{
                width: 22,
                height: 22,
                padding: 0,
                border: `1px solid ${c === value ? "white" : "rgba(255,255,255,0.4)"}`,
                borderRadius: 3,
                background: c,
                cursor: "pointer",
              }}
            />
          ))}
        </div>
      }
    >
      {input}
    </Tooltip>
  )
}

/** 8-dot grid picking which border point the icon sits on; dots use the rect's own outline color. */
function RectAnchorPicker({
  anchor,
  onChange,
  color,
}: {
  anchor: StampAnchor
  onChange: (anchor: StampAnchor) => void
  color: string
}) {
  const { t } = useTranslation()
  const palette = useMenuPalette()
  const SIZE = 56
  const DOT = 14

  return (
    <div
      style={{
        position: "relative",
        width: SIZE,
        height: SIZE,
        flexShrink: 0,
        border: `1px dashed ${palette.border}`,
        borderRadius: 4,
      }}
    >
      {STAMP_ANCHORS.map((a) => {
        const pos = anchorPercent(a)
        const selected = a === anchor
        return (
          <button
            key={a}
            type="button"
            title={t(ANCHOR_LABEL[a]) ?? undefined}
            onClick={() => onChange(a)}
            style={{
              position: "absolute",
              left: `${pos.x}%`,
              top: `${pos.y}%`,
              // A selected dot grows + gets a colored ring — a thin theme-colored ring reads as
              // barely different from unselected at this scale.
              transform: `translate(-50%, -50%) scale(${selected ? 1.35 : 1})`,
              width: DOT,
              height: DOT,
              padding: 0,
              boxSizing: "border-box",
              borderRadius: "50%",
              border: `2px solid ${selected ? color : palette.border}`,
              background: selected ? `${color}33` : "transparent",
              cursor: "pointer",
              transition: "transform 0.1s ease",
            }}
          />
        )
      })}
    </div>
  )
}

function StampEditorForm({
  defaultContent,
  defaultIcon,
  defaultRect,
  onSubmit,
  onCancel,
}: {
  defaultContent: string
  defaultIcon: string
  defaultRect: StampRect | null
  onSubmit: (value: StampEditorResult) => void
  onCancel: () => void
}) {
  const { t } = useTranslation()
  const palette = useMenuPalette()
  /** OK was pressed with an empty name; any edit clears it. */
  const [contentMissing, setContentMissing] = useState(false)
  const [content, setContent] = useState(
    defaultContent || (defaultRect ? t("app.selection") : t("app.marker")) || "Marker",
  )
  // `icon` is always the base value; the color is recombined only for preview and submission.
  const initialParsed = useMemo(() => parseFaIcon(defaultIcon), [defaultIcon])
  const [icon, setIcon] = useState(defaultIcon.startsWith("fa:") ? `fa:${initialParsed.cls}` : defaultIcon)
  const [color, setColor] = useState(initialParsed.color ?? lastPickedColor)
  const [anchor, setAnchor] = useState<StampAnchor>(defaultRect?.anchor ?? lastPickedAnchor)
  const [rectColor, setRectColor] = useState(defaultRect?.color ?? lastPickedRectColor)
  const [fill, setFill] = useState<StampFill>(defaultRect?.fill ?? lastPickedFill)
  const [corner, setCorner] = useState<StampCorner>(defaultRect?.corner ?? lastPickedCorner)
  const [display, setDisplay] = useState<StampDisplay>(defaultRect?.display ?? lastPickedDisplay)
  const nameRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    nameRef.current?.select()
  }, [])

  const isFaIcon = icon.startsWith("fa:")
  const combinedIcon = isFaIcon ? `${icon}:${color}` : icon

  function submit() {
    const trimmed = content.trim()
    if (!trimmed) {
      setContentMissing(true)
      nameRef.current?.focus()
      return
    }
    const rect = defaultRect ? { ...defaultRect, anchor, color: rectColor, fill, corner, display } : null
    if (isFaIcon) iconColorHistory = recordColorHistory(iconColorHistory, color)
    if (rect) rectColorHistory = recordColorHistory(rectColorHistory, rectColor)
    onSubmit({ content: trimmed, icon: combinedIcon, rect })
  }

  return (
    <div onKeyDown={(e) => e.key === "Escape" && onCancel()}>
      <p style={{ fontWeight: "bold", margin: "0 0 12px" }}>{t("app.enterStampName")}</p>
      <div style={{ display: "flex", gap: 8, alignItems: "center", marginBottom: 12 }}>
        <div
          style={{
            width: 25,
            height: 25,
            flexShrink: 0,
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            fontSize: 16,
            border: "1px solid currentColor",
            borderRadius: 4,
            opacity: icon ? 1 : 0.5,
          }}
        >
          {icon ? renderStampIcon(combinedIcon) : <i className="fas fa-thumbtack" aria-hidden="true"></i>}
        </div>
        <input
          ref={nameRef}
          type="text"
          className="stdinput"
          style={{ flex: 1, height: 25, boxSizing: "border-box" }}
          value={content}
          placeholder={t("app.marker") ?? undefined}
          autoFocus
          aria-invalid={contentMissing || undefined}
          onChange={(e) => {
            setContent(e.target.value)
            setContentMissing(false)
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") submit()
          }}
        />
        <ColorPickerWithHistory
          value={color}
          disabled={!isFaIcon}
          title={t("app.iconColor") ?? undefined}
          history={iconColorHistory}
          onChange={(next) => {
            setColor(next)
            lastPickedColor = next
          }}
        />
      </div>
      {contentMissing && (
        <div className="diag-field-error" role="alert" style={{ fontSize: 12, margin: "-8px 0 12px", textAlign: "left" }}>
          {t("app.stampNameRequired")}
        </div>
      )}
      <IconPicker icon={icon} onChange={setIcon} />
      {defaultRect && (
        <div style={{ textAlign: "left", marginBottom: 12, paddingTop: 12, borderTop: "1px solid currentColor" }}>
          <p style={{ fontWeight: "bold", margin: "0 0 10px" }}>{t("app.selectionRectangle")}</p>
          <div style={{ marginBottom: 12 }}>
            <span style={{ display: "block", fontSize: 13, marginBottom: 4 }}>{t("app.iconPosition")}</span>
            <RectAnchorPicker
              anchor={anchor}
              onChange={(a) => {
                setAnchor(a)
                lastPickedAnchor = a
              }}
              color={rectColor}
            />
          </div>
          <div style={{ display: "flex", justifyContent: "space-between" }}>
            <div>
              <label htmlFor="stamp-rect-color" style={{ display: "block", fontSize: 13, marginBottom: 4 }}>
                {t("app.rectangleColor")}
              </label>
              <ColorPickerWithHistory
                id="stamp-rect-color"
                value={rectColor}
                history={rectColorHistory}
                onChange={(next) => {
                  setRectColor(next)
                  lastPickedRectColor = next
                }}
              />
            </div>
            <div>
              <span style={{ display: "block", fontSize: 13, marginBottom: 4 }}>{t("app.fillStyle")}</span>
              <div role="tablist" style={{ display: "flex", gap: 2 }}>
                {FILL_STYLES.map((f) => (
                  <OptionButton
                    key={f}
                    selected={fill === f}
                    title={t(FILL_LABEL[f]) ?? undefined}
                    palette={palette}
                    onClick={() => {
                      setFill(f)
                      lastPickedFill = f
                    }}
                  >
                    <FillSwatch fill={f} color={rectColor} />
                  </OptionButton>
                ))}
              </div>
            </div>
            <div>
              <span style={{ display: "block", fontSize: 13, marginBottom: 4 }}>{t("app.cornerStyle")}</span>
              <div role="tablist" style={{ display: "flex", gap: 2 }}>
                {(["sharp", "round"] as StampCorner[]).map((c) => (
                  <OptionButton
                    key={c}
                    selected={corner === c}
                    title={t(c === "sharp" ? "Sharp" : "Round") ?? undefined}
                    palette={palette}
                    onClick={() => {
                      setCorner(c)
                      lastPickedCorner = c
                    }}
                  >
                    <div
                      style={{
                        width: 18,
                        height: 18,
                        border: `1px solid ${rectColor}`,
                        borderRadius: c === "round" ? 6 : 0,
                      }}
                    />
                  </OptionButton>
                ))}
              </div>
            </div>
          </div>
          <div style={{ marginTop: 12 }}>
            <span style={{ display: "block", fontSize: 13, marginBottom: 4 }}>{t("app.rectangleDisplay")}</span>
            <div role="tablist" style={{ display: "flex", gap: 2 }}>
              {(["hover", "always"] as StampDisplay[]).map((d) => (
                <OptionButton
                  key={d}
                  selected={display === d}
                  title={t(d === "hover" ? "On Hover" : "Always Visible") ?? undefined}
                  palette={palette}
                  onClick={() => {
                    setDisplay(d)
                    lastPickedDisplay = d
                  }}
                >
                  <i className={`fas ${d === "hover" ? "fa-hand-pointer" : "fa-eye"}`} aria-hidden="true"></i>
                </OptionButton>
              ))}
            </div>
          </div>
        </div>
      )}
      <div className="swal2-actions" style={{ display: "flex", justifyContent: "center", gap: 8 }}>
        <input type="button" className="stdbtn" value={t("common.cancel") ?? "Cancel"} onClick={onCancel} />
        <input type="button" className="stdbtn" value={t("common.ok") ?? "OK"} onClick={submit} />
      </div>
    </div>
  )
}

// The library search box's own tag completion (`tagSuggestions`): relevance to the term being typed
// and the words before it, then usage.
function TagSearchField({
  id,
  value,
  onChange,
  autoFocus,
  onEnter,
  placeholder,
  inputStyle,
}: {
  id: string
  value: string
  onChange: (next: string) => void
  autoFocus: boolean
  onEnter: () => void
  placeholder?: string
  inputStyle?: React.CSSProperties
}) {
  const { t } = useTranslation()
  const stats = useStats()
  const palette = useMenuPalette()
  const [open, setOpen] = useState(false)
  /** The suggestion the arrow keys are on; -1 = none, so Enter still submits. */
  const [active, setActive] = useState(-1)
  const inputRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLSpanElement>(null)

  const suggestions = useMemo(() => tagSuggestions(value, stats.data ?? [], 15), [stats.data, value])

  const showing = open && suggestions.length > 0

  function pick(suggestion: FilterSuggestion) {
    const { start, end } = suggestion.replaceRange
    onChange(`${value.slice(0, start)}${suggestion.insertValue}${value.slice(end)}`)
    setOpen(false)
    setActive(-1)
    inputRef.current?.focus()
  }

  function move(step: number) {
    const count = suggestions.length
    const next = active < 0 ? (step > 0 ? 0 : count - 1) : (active + step + count) % count
    setActive(next)
    listRef.current?.querySelectorAll("li")[next]?.scrollIntoView({ block: "nearest" })
  }

  return (
    <span ref={listRef} style={{ position: "relative", display: "block" }}>
      <input
        ref={inputRef}
        id={id}
        type="text"
        className="stdinput"
        style={{ width: "100%", height: 25, boxSizing: "border-box", ...inputStyle }}
        value={value}
        placeholder={placeholder}
        autoComplete="off"
        autoFocus={autoFocus}
        role="combobox"
        aria-expanded={showing}
        aria-autocomplete="list"
        onChange={(e) => {
          onChange(e.target.value)
          setOpen(true)
          setActive(-1)
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setTimeout(() => setOpen(false), 150)}
        onKeyDown={(e) => {
          if (showing && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
            e.preventDefault()
            move(e.key === "ArrowDown" ? 1 : -1)
            return
          }
          if (e.key === "Enter") {
            if (showing && active >= 0 && suggestions[active]) {
              e.preventDefault()
              pick(suggestions[active])
              return
            }
            onEnter()
          }
          if (e.key === "Escape" && showing) {
            // Only the list closes; the dialog stays.
            e.stopPropagation()
            setOpen(false)
            setActive(-1)
          }
        }}
      />
      {showing && (
        <PopupMenu portal={false} style={{ position: "absolute", top: "100%", left: 0, zIndex: Z_DIALOG + 2, minWidth: "100%", maxHeight: 180, overflowY: "auto" }}>
          {suggestions.map((s, index) => (
            // A plain row rather than `PopupMenuItem`, whose hover writes an inline background that
            // would hide the theme's highlight class.
            <li
              key={s.label}
              role="option"
              aria-selected={index === active}
              data-highlighted={index === active ? "" : undefined}
              className="tag-search-field-item relative box-content whitespace-nowrap select-none px-4 py-[.3em]"
              style={{ cursor: "pointer", color: palette.text }}
              onMouseEnter={() => setActive(index)}
              onMouseDown={(e) => {
                e.preventDefault()
                pick(s)
              }}
            >
              {s.label}
              {s.hint && <span style={{ opacity: 0.7, marginLeft: 8 }}>{t(s.hint)}</span>}
            </li>
          ))}
        </PopupMenu>
      )}
    </span>
  )
}

/** Phone-sheet sizing for a text field: as tall as the sheet's confirm button, and 16px so iOS does
 * not zoom the page on focus. */
const SHEET_INPUT_STYLE: React.CSSProperties = { height: 48, padding: "0 12px", fontSize: 16, borderRadius: 6 }

/** `sheet` is the phone layout inside a bottom sheet: larger controls, one full-width confirm
 * button, and no cancel button — the sheet's own bar is cancel. */
function NewCategoryForm({
  onSubmit,
  onCancel,
  layout = "dialog",
}: {
  onSubmit: (value: NewCategoryResult) => void
  onCancel: () => void
  layout?: "dialog" | "sheet"
}) {
  const sheet = layout === "sheet"
  const { t } = useTranslation()
  const [name, setName] = useState("")
  const [isDynamic, setIsDynamic] = useState(false)
  const [search, setSearch] = useState("")
  const [visibleToGuest, setVisibleToGuest] = useState(false)
  /** Which required field OK was pressed without — shown under that field until it is edited. */
  const [missing, setMissing] = useState<"name" | "search" | null>(null)
  const nameRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    nameRef.current?.select()
  }, [])

  function submit() {
    if (!name.trim()) {
      setMissing("name")
      nameRef.current?.focus()
      return
    }
    if (isDynamic && !search.trim()) {
      setMissing("search")
      return
    }
    onSubmit({ name: name.trim(), isDynamic, search: isDynamic ? search : "", visibleToGuest })
  }

  return (
    <div onKeyDown={(e) => e.key === "Escape" && onCancel()} style={sheet ? { padding: "8px 4px 0" } : undefined}>
      <p style={{ fontWeight: "bold", margin: sheet ? "0 0 8px" : "0 0 12px", fontSize: sheet ? 15 : undefined }}>
        {t("common.newCategory")}
      </p>
      <div role="tablist" style={{ display: "flex", gap: 4, marginBottom: 12 }}>
        <button
          type="button"
          role="tab"
          aria-selected={!isDynamic}
          className={`favtag-btn${!isDynamic ? " toggled" : ""}`}
          style={{ flex: 1, ...(sheet ? { height: 36, fontSize: 15 } : {}) }}
          onClick={() => setIsDynamic(false)}
        >
          {t("app.staticCategory")}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={isDynamic}
          className={`favtag-btn${isDynamic ? " toggled" : ""}`}
          style={{ flex: 1, ...(sheet ? { height: 36, fontSize: 15 } : {}) }}
          onClick={() => setIsDynamic(true)}
        >
          {t("app.dynamicCategory")}
        </button>
      </div>
      <div style={{ textAlign: "left", marginBottom: 12 }}>
        <label htmlFor="new-category-name" style={{ display: "block", fontSize: 13, marginBottom: 4 }}>
          {t("app.enterANameForThe")}
        </label>
        {/* height 25 matches the other controls here; legacy .stdinput defaults much shorter. */}
        <input
          ref={nameRef}
          id="new-category-name"
          type="text"
          className="stdinput"
          style={{ width: "100%", height: 25, boxSizing: "border-box", ...(sheet ? SHEET_INPUT_STYLE : {}) }}
          value={name}
          placeholder={t("app.myCategory") ?? undefined}
          enterKeyHint={sheet && !isDynamic ? "done" : undefined}
          aria-invalid={missing === "name" || undefined}
          aria-describedby={missing === "name" ? "new-category-name-error" : undefined}
          onChange={(e) => {
            setName(e.target.value)
            if (missing === "name") setMissing(null)
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !isDynamic) submit()
          }}
        />
        {missing === "name" && (
          <div id="new-category-name-error" className="diag-field-error" role="alert" style={{ fontSize: 12, marginTop: 4 }}>
            {t("categories.nameRequired")}
          </div>
        )}
      </div>
      <div style={{ textAlign: "left", marginBottom: 12 }}>
        <Checkbox
          id="new-category-visible-to-guest"
          name="visible_to_guest"
          checked={visibleToGuest}
          onCheckedChange={setVisibleToGuest}
        />{" "}
        <label htmlFor="new-category-visible-to-guest">{t("categories.visibleToGuest")}</label>
      </div>
      {isDynamic && (
        <div style={{ textAlign: "left", marginBottom: 12 }}>
          <label htmlFor="new-category-search" style={{ display: "flex", alignItems: "center", gap: 4, fontSize: 13, marginBottom: 4 }}>
            {t("app.searchPredicate")}
            {/* Above the dialog: the default tooltip layer sits below `Z_DIALOG`. */}
            <Tooltip label={<SearchSyntaxHelp />} zIndex={Z_DIALOG + 2}>
              <i className="fas fa-question-circle" style={{ fontSize: 14, cursor: "help" }} aria-hidden="true"></i>
            </Tooltip>
          </label>
          <TagSearchField
            id="new-category-search"
            value={search}
            onChange={(value) => {
              setSearch(value)
              if (missing === "search") setMissing(null)
            }}
            autoFocus={false}
            onEnter={submit}
            placeholder="language:chinese"
            inputStyle={sheet ? SHEET_INPUT_STYLE : undefined}
          />
          {missing === "search" && (
            <div className="diag-field-error" role="alert" style={{ fontSize: 12, marginTop: 4 }}>
              {t("categories.searchRequired")}
            </div>
          )}
        </div>
      )}
      {sheet ? (
        // The confirm button sits in the sheet's footer and submits this form through `form=`.
        <form
          id={NEW_CATEGORY_SHEET_FORM}
          onSubmit={(e) => {
            e.preventDefault()
            submit()
          }}
        />
      ) : (
        <div className="swal2-actions" style={{ display: "flex", justifyContent: "center", gap: 8 }}>
          <input type="button" className="stdbtn" value={t("common.cancel") ?? "Cancel"} onClick={onCancel} />
          <input type="button" className="stdbtn" value={t("common.ok") ?? "OK"} onClick={submit} />
        </div>
      )}
    </div>
  )
}

const NEW_CATEGORY_SHEET_FORM = "new-category-sheet-form"

/** The phone form of the new-category dialog. The answer is reported once the sheet has slid
 * away, like `ConfirmSheet`, so the host can unmount it in that callback. */
function NewCategorySheet({
  onSubmit,
  onCancel,
}: {
  onSubmit: (value: NewCategoryResult) => void
  onCancel: () => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  useEffect(() => {
    const frame = requestAnimationFrame(() => setOpen(true))
    return () => cancelAnimationFrame(frame)
  }, [])
  const result = useRef<NewCategoryResult | null>(null)
  return (
    <BottomSheet
      open={open}
      onClose={() => setOpen(false)}
      onExited={() => (result.current ? onSubmit(result.current) : onCancel())}
      cancelLabel={t("common.cancel")}
      // Opened from a category sheet or a drawer, so it covers them.
      zIndex={Z_DIALOG}
      aboveKeyboard
      // Kept in view: with the keyboard up the form can be taller than the room left.
      footer={
        <button
          type="submit"
          form={NEW_CATEGORY_SHEET_FORM}
          className="stdbtn"
          // Same shape as `ConfirmSheet`'s confirm button.
          style={{ display: "block", width: "100%", height: 48, fontSize: 16, borderRadius: 6 }}
        >
          {t("common.ok")}
        </button>
      }
    >
      <NewCategoryForm
        layout="sheet"
        onSubmit={(value) => {
          result.current = value
          setOpen(false)
        }}
        onCancel={() => setOpen(false)}
      />
    </BottomSheet>
  )
}

function RenameArchiveForm({
  currentStem,
  extension,
  onSubmit,
  onCancel,
}: {
  currentStem: string
  extension: string
  onSubmit: (stem: string) => void
  onCancel: () => void
}) {
  const { t } = useTranslation()
  const [stem, setStem] = useState(currentStem)
  /** OK was pressed with an empty name; any edit clears it. */
  const [stemMissing, setStemMissing] = useState(false)
  const stemRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    stemRef.current?.select()
  }, [])

  function submit() {
    if (!stem.trim()) {
      setStemMissing(true)
      stemRef.current?.focus()
      return
    }
    onSubmit(stem.trim())
  }

  return (
    <div onKeyDown={(e) => e.key === "Escape" && onCancel()}>
      <p style={{ fontWeight: "bold", margin: "0 0 12px" }}>{t("app.enterTheNewFileName")}</p>
      {/* Both halves are .stdinput so theming matches; the read-only suffix shrinks to its text. */}
      <div style={{ display: "flex", alignItems: "center", marginBottom: 12 }}>
        <input
          ref={stemRef}
          type="text"
          className="stdinput"
          style={{ flex: 1, height: 25, boxSizing: "border-box" }}
          value={stem}
          aria-invalid={stemMissing || undefined}
          onChange={(e) => {
            setStem(e.target.value)
            setStemMissing(false)
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") submit()
          }}
        />
        {extension && (
          <input
            type="text"
            className="stdinput"
            readOnly
            tabIndex={-1}
            aria-label={t("app.fileExtensionNotEditable") ?? undefined}
            size={extension.length + 1}
            style={{ flex: "0 0 auto", width: "auto", height: 25, boxSizing: "border-box", marginLeft: 4, textAlign: "center" }}
            value={`.${extension}`}
          />
        )}
      </div>
      {stemMissing && (
        <div className="diag-field-error" role="alert" style={{ fontSize: 12, margin: "-8px 0 12px", textAlign: "left" }}>
          {t("app.fileNameRequired")}
        </div>
      )}
      <div className="swal2-actions" style={{ display: "flex", justifyContent: "center", gap: 8 }}>
        <input type="button" className="stdbtn" value={t("common.cancel") ?? "Cancel"} onClick={onCancel} />
        <input type="button" className="stdbtn" value={t("common.ok") ?? "OK"} onClick={submit} />
      </div>
    </div>
  )
}

/** Mounted once app-wide — renders whatever dialog the module-level API pushed. */
const PROMPT_FIELD_STYLE: React.CSSProperties = { width: "100%", boxSizing: "border-box", marginBottom: 12, textAlign: "left" }
const SHEET_FIELD_STYLE: React.CSSProperties = { ...PROMPT_FIELD_STYLE, fontSize: 16, borderRadius: 6 }

export function DialogHost() {
  const { t, i18n } = useTranslation()
  const [, forceUpdate] = useState(0)
  const [typedConfirmation, setTypedConfirmation] = useState("")
  const [promptValue, setPromptValue] = useState("")
  const [rememberPreset, setRememberPreset] = useState(false)
  // Set when OK was pressed on an unfilled preset; any edit clears it.
  const [unfilled, setUnfilled] = useState<PromptPreset | null>(null)
  // Set when OK was pressed on an empty required field; any edit clears it.
  const [promptMissing, setPromptMissing] = useState(false)
  const phone = useIsNarrowViewport(PHONE_QUERY)

  useEffect(() => {
    const listener = () => forceUpdate((n) => n + 1)
    listeners.push(listener)
    return () => {
      listeners = listeners.filter((l) => l !== listener)
    }
  }, [])

  const request = currentRequest

  // In-render reset on a new request (React's adjusting-state pattern), not an effect.
  const previousRequestRef = useRef<DialogRequest | null>(null)
  if (previousRequestRef.current !== request) {
    previousRequestRef.current = request
    if (typedConfirmation !== "") setTypedConfirmation("")
    if (request?.kind === "prompt") {
      const remembered = request.rememberKey ? readRemembered(request.rememberKey) : null
      const preset = request.defaultValue === "" ? request.presets.find((p) => p.id === remembered) : undefined
      setPromptValue(preset ? preset.value : request.defaultValue)
      setRememberPreset(!!preset)
      setUnfilled(null)
      setPromptMissing(false)
      if (preset) selectPresetPart(preset)
    }
  }

  if (!request) return null

  const requiredConfirmationWord =
    request.kind === "confirm" && request.requireTypedConfirmation
      ? (request.typedWord ??
        (i18n.resolvedLanguage === "en"
          ? (t("common.delete") ?? "DELETE").toUpperCase()
          : (t("common.delete") ?? "DELETE")))
      : null

  function close() {
    setRequest(null)
  }

  function submitPrompt() {
    if (request?.kind !== "prompt") return
    if (request.required && !promptValue.trim()) {
      setPromptMissing(true)
      document.getElementById(PROMPT_FIELD_ID)?.focus()
      return
    }
    const blank = unfilledPreset(promptValue, request.presets)
    if (blank) {
      setUnfilled(blank)
      selectPresetPart(blank)
      return
    }
    // Only a field that still follows a preset says anything about the default; any other title
    // leaves it as it was.
    const inUse = presetInUse(promptValue, request.presets)
    if (request.rememberKey && inUse) writeRemembered(request.rememberKey, rememberPreset ? inUse.id : null)
    request.resolve(promptValue)
    close()
  }

  function cancelPrompt() {
    if (request?.kind !== "prompt") return
    request.resolve(null)
    close()
  }

  function confirmYes() {
    if (request?.kind !== "confirm") return
    request.resolve(true)
    close()
  }

  function confirmNo() {
    if (request?.kind !== "confirm") return
    request.resolve(false)
    close()
  }

  function cancelNewCategory() {
    if (request?.kind !== "newCategory") return
    request.resolve(null)
    close()
  }

  function submitNewCategory(value: NewCategoryResult) {
    if (request?.kind !== "newCategory") return
    request.resolve(value)
    close()
  }

  function cancelRenameArchive() {
    if (request?.kind !== "renameArchive") return
    request.resolve(null)
    close()
  }

  function submitRenameArchive(stem: string) {
    if (request?.kind !== "renameArchive") return
    request.resolve(stem)
    close()
  }

  function cancelStampEditor() {
    if (request?.kind !== "stampEditor") return
    request.resolve(null)
    close()
  }

  function submitStampEditor(value: StampEditorResult) {
    if (request?.kind !== "stampEditor") return
    request.resolve(value)
    close()
  }

  function acknowledgeInfo() {
    if (request?.kind !== "info") return
    request.resolve()
    close()
  }

  if (request.kind === "newCategory" && phone) {
    return <NewCategorySheet key={requestKey(request)} onSubmit={submitNewCategory} onCancel={cancelNewCategory} />
  }
  if (request.kind === "newCategory") {
    return createPortal(
      <>
        <div style={{ position: "fixed", inset: 0, zIndex: Z_DIALOG, background: "rgba(0,0,0,0.4)" }} onClick={cancelNewCategory} />
        <div
          role="dialog"
          aria-modal="true"
          className="swal2-popup"
          style={{
            position: "fixed",
            top: "50%",
            left: "50%",
            transform: "translate(-50%, -50%)",
            zIndex: Z_DIALOG + 1,
            display: "block",
            width: 360,
            padding: 20,
            textAlign: "center",
            borderRadius: ".2em",
            boxShadow: "0 2px 10px rgba(0,0,0,.4)",
          }}
        >
          <NewCategoryForm onSubmit={submitNewCategory} onCancel={cancelNewCategory} />
        </div>
      </>,
      document.body,
    )
  }

  if (request.kind === "renameArchive") {
    return createPortal(
      <>
        <div style={{ position: "fixed", inset: 0, zIndex: Z_DIALOG, background: "rgba(0,0,0,0.4)" }} onClick={cancelRenameArchive} />
        <div
          role="dialog"
          aria-modal="true"
          className="swal2-popup"
          style={{
            position: "fixed",
            top: "50%",
            left: "50%",
            transform: "translate(-50%, -50%)",
            zIndex: Z_DIALOG + 1,
            display: "block",
            width: 400,
            padding: 20,
            textAlign: "center",
            borderRadius: ".2em",
            boxShadow: "0 2px 10px rgba(0,0,0,.4)",
          }}
        >
          <RenameArchiveForm
            currentStem={request.currentStem}
            extension={request.extension}
            onSubmit={submitRenameArchive}
            onCancel={cancelRenameArchive}
          />
        </div>
      </>,
      document.body,
    )
  }

  if (request.kind === "info") {
    return createPortal(
      <>
        <div style={{ position: "fixed", inset: 0, zIndex: Z_DIALOG, background: "rgba(0,0,0,0.4)" }} onClick={acknowledgeInfo} />
        <div
          role="dialog"
          aria-modal="true"
          className="swal2-popup"
          style={{
            position: "fixed",
            top: "50%",
            left: "50%",
            transform: "translate(-50%, -50%)",
            zIndex: Z_DIALOG + 1,
            display: "block",
            width: 420,
            padding: 20,
            textAlign: "center",
            borderRadius: ".2em",
            boxShadow: "0 2px 10px rgba(0,0,0,.4)",
          }}
          onKeyDown={(e) => {
            if (e.key === "Escape" || e.key === "Enter") acknowledgeInfo()
          }}
        >
          <div style={{ margin: "0 0 12px" }}>{request.message}</div>
          <div className="swal2-actions" style={{ display: "flex", justifyContent: "center", gap: 8 }}>
            <input type="button" className="stdbtn" value={t("common.ok") ?? "OK"} onClick={acknowledgeInfo} autoFocus />
          </div>
        </div>
      </>,
      document.body,
    )
  }

  if (request.kind === "stampEditor") {
    return createPortal(
      <>
        <div style={{ position: "fixed", inset: 0, zIndex: Z_DIALOG, background: "rgba(0,0,0,0.4)" }} onClick={cancelStampEditor} />
        <div
          role="dialog"
          aria-modal="true"
          className="swal2-popup"
          style={{
            position: "fixed",
            top: "50%",
            left: "50%",
            transform: "translate(-50%, -50%)",
            zIndex: Z_DIALOG + 1,
            display: "block",
            width: 320,
            padding: 20,
            textAlign: "center",
            borderRadius: ".2em",
            boxShadow: "0 2px 10px rgba(0,0,0,.4)",
          }}
        >
          <StampEditorForm
            defaultContent={request.defaultContent}
            defaultIcon={request.defaultIcon}
            defaultRect={request.defaultRect}
            onSubmit={submitStampEditor}
            onCancel={cancelStampEditor}
          />
        </div>
      </>,
      document.body,
    )
  }

  if (request.kind === "choice") {
    const choose = (value: string) => {
      request.resolve(value)
      close()
    }
    const cancelChoice = () => {
      request.resolve(null)
      close()
    }
    if (phone) {
      return (
        <ChoiceSheet
          key={requestKey(request)}
          message={request.message}
          choices={request.choices}
          cancelLabel={t("common.cancel") ?? "Cancel"}
          onChoose={(value) => (value === null ? cancelChoice() : choose(value))}
        />
      )
    }
    return createPortal(
      <>
        <div style={{ position: "fixed", inset: 0, zIndex: Z_DIALOG, background: "rgba(0,0,0,0.4)" }} onClick={cancelChoice} />
        <div
          role="dialog"
          aria-modal="true"
          className="swal2-popup"
          style={{
            position: "fixed",
            top: "50%",
            left: "50%",
            transform: "translate(-50%, -50%)",
            zIndex: Z_DIALOG + 1,
            display: "block",
            width: 380,
            maxWidth: "calc(100vw - 32px)",
            boxSizing: "border-box",
            padding: 20,
            textAlign: "center",
            borderRadius: ".2em",
            boxShadow: "0 2px 10px rgba(0,0,0,.4)",
            animation: "confirm-pop-in 0.3s cubic-bezier(0.2, 0.9, 0.3, 1.2)",
          }}
          onKeyDown={(e) => {
            if (e.key === "Escape") cancelChoice()
          }}
        >
          <div style={{ fontWeight: "bold", margin: "0 0 16px" }}>{request.message}</div>
          <div className="swal2-actions" style={{ display: "flex", flexWrap: "wrap", justifyContent: "center", gap: 8 }}>
            {request.choices.map((choice) => (
              <input
                key={choice.value}
                type="button"
                className={choice.danger ? "stdbtn stdbtn-danger" : "stdbtn"}
                value={choice.label}
                onClick={() => choose(choice.value)}
              />
            ))}
            {/* Focused by default so Enter never lands on a destructive choice. */}
            <input type="button" className="stdbtn" value={t("common.cancel") ?? "Cancel"} onClick={cancelChoice} autoFocus />
          </div>
        </div>
      </>,
      document.body,
    )
  }

  const onCancel = request.kind === "prompt" ? cancelPrompt : confirmNo
  const onConfirm = request.kind === "prompt" ? submitPrompt : confirmYes
  const confirmationBlocked = requiredConfirmationWord !== null && typedConfirmation !== requiredConfirmationWord

  if (phone && request.kind === "prompt") {
    return (
      <ConfirmSheet
        key={requestKey(request)}
        message={request.message}
        icon={null}
        aboveKeyboard
        confirmLabel={t("common.ok") ?? "OK"}
        cancelLabel={t("common.cancel") ?? "Cancel"}
        onConfirm={submitPrompt}
        onCancel={cancelPrompt}
      >
        {/* Sized like the sheet's confirm button; a one-line field's Enter submits the sheet's form. */}
        {request.multiline ? (
          <Input
            rows={3}
            value={promptValue}
            onValueChange={(value) => {
              setPromptValue(value)
              setUnfilled(null)
              setPromptMissing(false)
            }}
            placeholder={request.placeholder || undefined}
            autoFocus
            style={{ ...SHEET_FIELD_STYLE, minHeight: 48, padding: "12px" }}
          />
        ) : (
          <Input
            id={PROMPT_FIELD_ID}
            value={promptValue}
            onValueChange={(value) => {
              setPromptValue(value)
              setUnfilled(null)
              setPromptMissing(false)
            }}
            placeholder={request.placeholder || undefined}
            autoFocus
            enterKeyHint="done"
            style={{ ...SHEET_FIELD_STYLE, height: 48, padding: "0 12px" }}
          />
        )}
        {promptMissing && (
          <div className="diag-field-error" role="alert" style={{ fontSize: 12, marginTop: 4, textAlign: "left" }}>
            {t("common.fieldRequired")}
          </div>
        )}
        <div style={{ marginTop: 16 }}>
          <PromptPresets
            presets={request.presets}
            onPick={(preset) => {
              setUnfilled(null)
              applyPreset(preset, setPromptValue)
            }}
            unfilled={unfilled}
            remember={
              request.rememberKey
                ? {
                    checked: rememberPreset,
                    enabled: presetInUse(promptValue, request.presets) !== null,
                    onChange: setRememberPreset,
                  }
                : undefined
            }
          />
        </div>
      </ConfirmSheet>
    )
  }

  if (phone && request.kind === "confirm") {
    return (
      <ConfirmSheet
        // A fresh sheet per request, so each one slides in on its own.
        key={requestKey(request)}
        message={request.message}
        danger={request.danger}
        confirmLabel={t("common.ok") ?? "OK"}
        cancelLabel={t("common.cancel") ?? "Cancel"}
        confirmDisabled={confirmationBlocked}
        aboveKeyboard={requiredConfirmationWord !== null}
        onConfirm={confirmYes}
        onCancel={confirmNo}
      >
        {requiredConfirmationWord !== null && (
          <div style={{ textAlign: "left", marginBottom: 12 }}>
            <label htmlFor="dialog-typed-confirmation" style={{ display: "block", fontSize: 13, marginBottom: 4 }}>
              {t("common.typeToConfirm", { word: requiredConfirmationWord }) ?? undefined}
            </label>
            <input
              id="dialog-typed-confirmation"
              type="text"
              className="stdinput"
              style={{ width: "100%", height: 32, boxSizing: "border-box" }}
              value={typedConfirmation}
              autoComplete="off"
              onChange={(e) => setTypedConfirmation(e.target.value)}
            />
          </div>
        )}
      </ConfirmSheet>
    )
  }

  return createPortal(
    <>
      <div style={{ position: "fixed", inset: 0, zIndex: Z_DIALOG, background: "rgba(0,0,0,0.4)" }} onClick={onCancel} />
      <div
        role="dialog"
        aria-modal="true"
        className="swal2-popup"
        style={{
          position: "fixed",
          top: "50%",
          left: "50%",
          transform: "translate(-50%, -50%)",
          zIndex: Z_DIALOG + 1,
          display: "block",
          width: 360,
          padding: 20,
          textAlign: "center",
          borderRadius: ".2em",
          boxShadow: "0 2px 10px rgba(0,0,0,.4)",
          animation: "confirm-pop-in 0.3s cubic-bezier(0.2, 0.9, 0.3, 1.2)",
        }}
        onKeyDown={(e) => {
          if (e.key === "Escape") onCancel()
          if (e.key === "Enter" && request.kind === "confirm" && !confirmationBlocked) onConfirm()
        }}
      >
        {request.kind === "confirm" && (
          <i className="fa fa-exclamation-triangle fa-2x" style={{ color: "#d33" }} aria-hidden="true"></i>
        )}
        <div style={{ fontWeight: "bold", margin: request.kind === "confirm" ? "12px 0" : "0 0 12px" }}>{request.message}</div>
        {request.kind === "prompt" &&
          (request.multiline ? (
            <Input
              rows={3}
              value={promptValue}
              onValueChange={(value) => {
              setPromptValue(value)
              setUnfilled(null)
              setPromptMissing(false)
            }}
              placeholder={request.placeholder || undefined}
              autoFocus
              style={PROMPT_FIELD_STYLE}
            />
          ) : (
            <Input
              id={PROMPT_FIELD_ID}
              value={promptValue}
              onValueChange={(value) => {
              setPromptValue(value)
              setUnfilled(null)
              setPromptMissing(false)
            }}
              placeholder={request.placeholder || undefined}
              autoFocus
              style={PROMPT_FIELD_STYLE}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault()
                  onConfirm()
                }
              }}
            />
          ))}
        {request.kind === "prompt" && promptMissing && (
          <div className="diag-field-error" role="alert" style={{ fontSize: 12, marginTop: 4, textAlign: "left" }}>
            {t("common.fieldRequired")}
          </div>
        )}
        {request.kind === "prompt" && (
          <PromptPresets
            presets={request.presets}
            onPick={(preset) => {
              setUnfilled(null)
              applyPreset(preset, setPromptValue)
            }}
            unfilled={unfilled}
            remember={
              request.rememberKey
                ? {
                    checked: rememberPreset,
                    enabled: presetInUse(promptValue, request.presets) !== null,
                    onChange: setRememberPreset,
                  }
                : undefined
            }
          />
        )}
        {requiredConfirmationWord !== null && (
          <div style={{ textAlign: "left", marginBottom: 12 }}>
            <label htmlFor="dialog-typed-confirmation" style={{ display: "block", fontSize: 13, marginBottom: 4 }}>
              {t("common.typeToConfirm", { word: requiredConfirmationWord }) ?? undefined}
            </label>
            <input
              id="dialog-typed-confirmation"
              type="text"
              className="stdinput"
              style={{ width: "100%", height: 25, boxSizing: "border-box" }}
              value={typedConfirmation}
              autoFocus
              autoComplete="off"
              onChange={(e) => setTypedConfirmation(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !confirmationBlocked) onConfirm()
              }}
            />
          </div>
        )}
        <div className="swal2-actions" style={{ display: "flex", justifyContent: "center", gap: 8 }}>
          <input type="button" className="stdbtn" value={t("common.cancel") ?? "Cancel"} onClick={onCancel} />
          <input
            type="button"
            disabled={confirmationBlocked}
            className={request.kind === "confirm" && request.danger ? "stdbtn stdbtn-danger" : "stdbtn"}
            style={confirmationBlocked ? { opacity: 0.5, cursor: "not-allowed" } : undefined}
            value={t("common.ok") ?? "OK"}
            onClick={onConfirm}
          />
        </div>
      </div>
    </>,
    document.body,
  )
}
