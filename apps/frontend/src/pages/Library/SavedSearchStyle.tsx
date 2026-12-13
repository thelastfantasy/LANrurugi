import { useMemo, useState } from "react"
import { useTranslation } from "react-i18next"

import { usePreferences, useUpdatePreferences } from "@/api/hooks"
import { type BadgeStyle, type NamedBadgeStyle, SAVED_SEARCH_COLOURS, type SavedSearch } from "@/api/types"
import { Modal } from "@/components/common-ui/Display"
import { Button, IconButton, Input, Slider } from "@/components/common-ui/Form"
import { Select } from "@/components/common-ui/Form/Select"
import { confirmDialog } from "@/dialog"
import { toast } from "@/toast"

const isHex = (colour: string | undefined): colour is string => !!colour && /^#[0-9a-f]{6}$/i.test(colour)

/** A theme variable's `#rrggbb` for the theme on screen, so a `var(--badge-accent)` background can be
 *  read (and darkened or inverted) exactly like a picked colour. `undefined` for anything else. */
function resolvedHex(colour: string | undefined): string | undefined {
  if (!colour) return undefined
  if (/^#[0-9a-f]{6}$/i.test(colour)) return colour
  if (!colour.startsWith("var(") || typeof document === "undefined") return undefined
  const value = getComputedStyle(document.documentElement).getPropertyValue(colour.slice(4, -1).trim()).trim()
  return isHex(value) ? value : undefined
}

/** Black or white, whichever reads better on `hex` (WCAG relative luminance). */
export function inkFor(hex: string): string {
  const channel = (i: number) => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
  }
  const luminance = 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
  return luminance > 0.4 ? "#111111" : "#ffffff"
}

/** `inkFor` for a colour that may not be one (an unresolved theme variable, say). */
const inkForMaybe = (hex: string | undefined) => (hex ? inkFor(hex) : undefined)

/** The preset part of a saved search and the colours drawn over it: its own style, or the kept
 *  style it names (`my:<id>`, followed wherever it is used; a deleted one falls back to the theme).
 *  An older entry kept a picked `#rrggbb` as its colour, read as its background. */
export function lookOf(
  search: Pick<SavedSearch, "colour" | "style">,
  kept: NamedBadgeStyle[] = [],
): { preset: string; style: BadgeStyle } {
  const ref = keptRef(search.colour)
  if (ref !== null) return { preset: "", style: kept.find((k) => k.id === ref)?.style ?? {} }
  if (isHex(search.colour)) return { preset: "", style: { background: search.colour, ...search.style } }
  return { preset: search.colour, style: search.style ?? {} }
}

/** The kept style a colour names (`my:<id>`), or `null`. */
export const keptRef = (colour: string | null | undefined) => (colour?.startsWith("my:") ? colour.slice(3) : null)

export const hasStyle = (style: BadgeStyle) => Object.values(style).some((v) => v !== undefined && v !== "")



/**
 * How a badge looks, off or on. The preset is a class with a value per theme (on: background and
 * text swapped, in each theme file); the user's own colours go inline over it. When on with no
 * colour of its own for that state, the off colours are swapped the same way the presets do.
 */
export function badgeLook(
  search: Pick<SavedSearch, "colour" | "style">,
  on: boolean,
  kept: NamedBadgeStyle[] = [],
): { className: string; style: React.CSSProperties } {
  const { preset, style } = lookOf(search, kept)
  const styled = hasStyle(style)
  // A plain badge that is on reads as a selected category; any colour of its own needs our class,
  // since the themes' `.toggled` paints over everything (`!important`).
  const state = on ? (preset || styled ? " saved-search-on" : " toggled") : ""
  const className = `${preset ? ` saved-search-c-${preset}` : ""}${state}`
  const css: React.CSSProperties = {}
  if (style.radius !== undefined) css.borderRadius = style.radius
  const offText = style.text ?? inkForMaybe(resolvedHex(style.background))
  if (!on) {
    if (style.background) css.background = style.background
    if (offText) css.color = offText
    const border = style.border ?? style.background
    if (border) css.borderColor = border
    return { className, style: css }
  }
  // Each on-state field falls back on its own: setting just the on border must not drop the swapped
  // background and text the badge shows when nothing on-state is set.
  const background = style.active_background ?? offText
  const text =
    style.active_text ??
    (style.active_background ? inkForMaybe(resolvedHex(style.active_background)) : style.background)
  if (background) css.background = background
  if (text) css.color = text
  const border = style.active_border ?? background
  if (border) css.borderColor = border
  return { className, style: css }
}

function hexOf(rgb: string): string | undefined {
  const m = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(rgb)
  if (!m) return undefined
  return `#${[m[1], m[2], m[3]].map((n) => Number(n).toString(16).padStart(2, "0")).join("")}`
}

/** A preset's colours in the theme on now, read off a hidden badge in each state, so "copy from a
 *  preset" starts from exactly what the badge shows. */
function readPreset(preset: string): BadgeStyle {
  const probe = (on: boolean) => {
    const el = document.createElement("button")
    el.className = `favtag-btn${preset ? ` saved-search-c-${preset}` : ""}${on ? (preset ? " saved-search-on" : " toggled") : ""}`
    el.style.position = "fixed"
    el.style.visibility = "hidden"
    el.textContent = "x"
    document.body.appendChild(el)
    const cs = getComputedStyle(el)
    const read = {
      background: hexOf(cs.backgroundColor),
      text: hexOf(cs.color),
      border: hexOf(cs.borderTopColor),
      radius: Math.round(parseFloat(cs.borderTopLeftRadius) || 0),
    }
    el.remove()
    return read
  }
  const off = probe(false)
  const on = probe(true)
  return {
    background: off.background,
    text: off.text,
    border: off.border,
    active_background: on.background,
    active_text: on.text,
    active_border: on.border,
    radius: Math.min(24, off.radius),
  }
}

// A plain counter-and-clock id: `crypto.randomUUID` exists only on secure origins.
const newId = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`

/** The colour dropdown of a saved search: a preset or one of the user's kept styles (which it then
 *  follows, edits and renames included), each dropping the search's own style; "custom" stands
 *  for a style of its own. */
export function ColourPicker({
  search,
  onChange,
}: {
  search: Pick<SavedSearch, "colour" | "style">
  onChange: (change: Pick<SavedSearch, "colour" | "style">) => void
}) {
  const { t } = useTranslation()
  const kept = usePreferences().data?.badge_styles ?? []
  const ref = keptRef(search.colour)
  // A kept style that has since been deleted reads as the theme's own look, "default".
  const value =
    ref !== null
      ? kept.some((k) => k.id === ref)
        ? search.colour
        : ""
      : hasStyle(lookOf(search).style)
        ? "custom"
        : search.colour
  return (
    <Select<string>
      value={value}
      onValueChange={(next: string | null) => {
        // Base UI reports `null` when the chosen item is picked again; nothing changes then.
        if (next === null || next === value) return
        if (next === "custom") {
          // Keep the colours it shows now as its own, detaching it from a preset or a kept style.
          const look = lookOf(search, kept)
          const own = look.preset ? { ...readPreset(look.preset), ...look.style } : look.style
          onChange({ colour: "", style: own })
          return
        }
        onChange({ colour: next, style: undefined })
      }}
      ariaLabel={t("savedSearch.colour") ?? undefined}
      items={[
        ...SAVED_SEARCH_COLOURS.map((colour) => ({
          value: colour as string,
          label: <Swatch search={{ colour }}>{t(`savedSearch.colours.${colour || "default"}`)}</Swatch>,
        })),
        ...kept.map((k) => ({
          value: `my:${k.id}`,
          label: <Swatch search={{ colour: "", style: k.style }}>{k.name}</Swatch>,
        })),
        { value: "custom", label: <Swatch search={search}>{t("savedSearch.colours.custom")}</Swatch> },
      ]}
    />
  )
}

function Swatch({ search, on = false, children }: { search: Pick<SavedSearch, "colour" | "style">; on?: boolean; children: React.ReactNode }) {
  const look = badgeLook(search, on)
  return (
    <span className={`favtag-btn saved-search-swatch${look.className}`} style={look.style}>
      {children}
    </span>
  )
}

/** Mixed scripts for the preview: Han, Latin, kana, Hangul and digits. */
const PREVIEW_SAMPLE = "汉字 English かなカナ 한글 123"

type ColourKey = "background" | "text" | "border" | "active_background" | "active_text" | "active_border"

/** Edits one saved search's own colours, off and on, and its corner radius, starting from what it
 *  shows now; can start over from a preset or a kept style, and keep the result as a style. */
export function StyleEditor({
  search,
  name,
  onDone,
  onClose,
}: {
  search: Pick<SavedSearch, "colour" | "style">
  name: string
  onDone: (change: Pick<SavedSearch, "colour" | "style">) => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const prefs = usePreferences().data
  const update = useUpdatePreferences()
  const kept = useMemo(() => prefs?.badge_styles ?? [], [prefs?.badge_styles])
  // A search that follows a kept style starts from that style's colours; finishing here gives it a
  // style of its own, so it stops following.
  const initial = lookOf(search, kept)
  const [preset, setPreset] = useState(initial.preset)
  const [style, setStyle] = useState<BadgeStyle>(initial.style)
  const [keepName, setKeepName] = useState("")
  // The kept style loaded for editing, when there is one: "keep" then updates it in place.
  const [editingKept, setEditingKept] = useState<string | null>(null)
  const current = { colour: preset, style }

  const set = (key: ColourKey | "radius", value: string | number | undefined) =>
    setStyle((s) => ({ ...s, [key]: value }))

  function copyFrom(source: string) {
    const mine = kept.find((k) => `my:${k.id}` === source)
    if (mine) {
      setPreset("")
      setStyle({ ...mine.style })
    } else if (source.startsWith("preset:")) {
      // Read with the preset applied, then keep only the colours, so the copy no longer depends on it.
      setPreset("")
      setStyle(readPreset(source.slice("preset:".length)))
    }
  }

  async function saveKept(styles: typeof kept) {
    try {
      await update.mutateAsync({ badge_styles: styles })
      return true
    } catch (err) {
      toast({ heading: t("savedSearch.saveFailed"), text: err instanceof Error ? err.message : String(err), icon: "error" })
      return false
    }
  }

  async function keep(asNew: boolean) {
    const name = keepName.trim()
    if (!name) return
    // Kept as the colours it shows, so it looks the same wherever it is copied to.
    const snapshot = preset ? { ...readPreset(preset), ...style } : style
    const next =
      editingKept && !asNew
        ? kept.map((k) => (k.id === editingKept ? { ...k, name, style: snapshot } : k))
        : [...kept, { id: newId(), name, style: snapshot }]
    if (await saveKept(next)) {
      setKeepName("")
      setEditingKept(null)
    }
  }

  function editKept(id: string) {
    const k = kept.find((x) => x.id === id)
    if (!k) return
    setPreset("")
    setStyle({ ...k.style })
    setKeepName(k.name)
    setEditingKept(k.id)
  }

  const rows: [string, ColourKey, ColourKey][] = [
    [t("savedSearch.styleBackground"), "background", "active_background"],
    [t("savedSearch.styleText"), "text", "active_text"],
    [t("savedSearch.styleBorder"), "border", "active_border"],
  ]

  return (
    <Modal onClose={onClose} width={480} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("savedSearch.styleTitle")}
      </h2>
      <div className="badge-style-preview">
        {([false, true] as const).map((on) => (
          <div key={String(on)}>
            <span className="saved-search-note">{t(on ? "savedSearch.styleOn" : "savedSearch.styleOff")}</span>
            <Swatch search={current} on={on}>
              {name || "…"}
            </Swatch>
            {/* Scripts side by side, since a colour or weight that reads in one can blur in another. */}
            <Swatch search={current} on={on}>
              {PREVIEW_SAMPLE}
            </Swatch>
          </div>
        ))}
      </div>

      <div className="saved-search-field">
        <span>{t("savedSearch.copyFrom")}</span>
        <Select<string>
          value=""
          placeholder={t("savedSearch.copyFromPlaceholder")}
          onValueChange={(next) => next && copyFrom(next)}
          items={[
            ...SAVED_SEARCH_COLOURS.map((colour) => ({
              value: `preset:${colour}`,
              label: <Swatch search={{ colour }}>{t(`savedSearch.colours.${colour || "default"}`)}</Swatch>,
            })),
            ...kept.map((k) => ({
              value: `my:${k.id}`,
              label: <Swatch search={{ colour: "", style: k.style }}>{k.name}</Swatch>,
            })),
          ]}
        />
      </div>

      <table className="badge-style-table">
        <thead>
          <tr>
            <th />
            <th>{t("savedSearch.styleOff")}</th>
            <th>{t("savedSearch.styleOn")}</th>
          </tr>
        </thead>
        <tbody>
          {rows.map(([label, off, on]) => (
            <tr key={off}>
              <td>{label}</td>
              {/* `data-label` is what the stacked phone layout prints as each cell's own heading. */}
              <td data-label={t("savedSearch.styleOff")}>
                <ColourField value={style[off]} onChange={(v) => set(off, v)} />
              </td>
              <td data-label={t("savedSearch.styleOn")}>
                <ColourField value={style[on]} onChange={(v) => set(on, v)} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="saved-search-note">{t("savedSearch.styleUnsetHint")}</p>
      <p className="saved-search-note">{t("savedSearch.styleVariableHint")}</p>

      <div className="saved-search-field">
        <span>{t("savedSearch.styleRadius")}</span>
        <Slider
          value={style.radius ?? 3}
          min={0}
          max={24}
          onValueChange={(v) => set("radius", v)}
          aria-label={t("savedSearch.styleRadius") ?? undefined}
          className="badge-style-radius"
        />
        <span className="badge-style-radius-value">{style.radius === undefined ? t("savedSearch.styleUnset") : `${style.radius}px`}</span>
        {style.radius !== undefined && (
          <button type="button" className="stdbtn badge-style-clear" title={t("savedSearch.styleClear") ?? undefined} onClick={() => set("radius", undefined)}>
            <i className="fa fa-xmark" aria-hidden="true" />
          </button>
        )}
      </div>

      <div className="saved-search-field">
        <span>{editingKept ? t("savedSearch.editingKept") : t("savedSearch.keepAs")}</span>
        <Input value={keepName} maxLength={30} placeholder={t("savedSearch.keepAsPlaceholder") ?? undefined} onChange={(e) => setKeepName(e.target.value)} />
        <IconButton
          icon={`fa ${editingKept ? "fa-check" : "fa-floppy-disk"}`}
          title={editingKept ? t("savedSearch.updateKept") : t("savedSearch.keep")}
          onClick={() => void keep(false)}
          disabled={!keepName.trim() || update.isPending}
        />
        {editingKept && (
          <>
            <Button onClick={() => void keep(true)} disabled={!keepName.trim() || update.isPending}>
              {t("savedSearch.keepAsNew")}
            </Button>
            <Button
              onClick={() => {
                setEditingKept(null)
                setKeepName("")
              }}
            >
              {t("savedSearch.stopEditingKept")}
            </Button>
          </>
        )}
      </div>
      {kept.length > 0 && (
        <div className="badge-style-kept">
          <span className="saved-search-note">{t("savedSearch.keptStyles")}</span>
          {kept.map((k) => (
            <span key={k.id} className={`badge-style-kept-item${editingKept === k.id ? " badge-style-kept-editing" : ""}`}>
              <button
                type="button"
                className="badge-style-kept-edit"
                title={t("savedSearch.editKept") ?? undefined}
                aria-label={`${t("savedSearch.editKept")}: ${k.name}`}
                onClick={() => editKept(k.id)}
              >
                <Swatch search={{ colour: "", style: k.style }}>{k.name}</Swatch>
              </button>
              <button
                type="button"
                className="stdbtn badge-style-clear"
                title={t("common.delete") ?? undefined}
                aria-label={t("common.delete") ?? undefined}
                onClick={() => {
                  void (async () => {
                    // Deleting a style is not undoable and one click away from the edit button.
                    const sure = await confirmDialog(
                      t("savedSearch.confirmDeleteStyle", { name: k.name }) ?? "",
                      true,
                    )
                    if (!sure) return
                    if (editingKept === k.id) {
                      setEditingKept(null)
                      setKeepName("")
                    }
                    await saveKept(kept.filter((x) => x.id !== k.id))
                  })()
                }}
              >
                <i className="fa fa-xmark" aria-hidden="true" />
              </button>
            </span>
          ))}
        </div>
      )}

      <div className="saved-search-actions">
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button
          onClick={() => {
            onDone({ colour: preset, style: hasStyle(style) ? style : undefined })
            onClose()
          }}
        >
          {t("common.ok")}
        </Button>
      </div>
    </Modal>
  )
}

/** One colour: a picker, and a clear button once set (unset falls back to the preset). */
/** Theme variables a badge colour may name instead of a hex; each theme supplies its own values
 *  (see the `:root` block of every `public/legacy/themes/*.css`), so one style follows the theme. */
const THEME_COLOUR_VARS = [
  "--badge-accent",
  "--badge-accent-ink",
  "--badge-accent-soft",
  "--badge-accent-deep",
  "--badge-ink",
  "--badge-border",
].map((name) => ({ value: `var(${name})`, label: name }))

function ColourField({ value, onChange }: { value: string | undefined; onChange: (value: string | undefined) => void }) {
  const { t } = useTranslation()
  const variable = value?.startsWith("var(") ? value : undefined
  return (
    <span className="badge-style-colour">
      {variable === undefined && (
        <input
          type="color"
          className={`saved-search-colour-input${value ? "" : " badge-style-unset"}`}
          value={value ?? "#888888"}
          onChange={(e) => onChange(e.target.value)}
        />
      )}
      <Select<string>
        value={variable ?? ""}
        onValueChange={(next) => onChange(next)}
        items={THEME_COLOUR_VARS}
        placeholder={variable === undefined ? t("savedSearch.styleThemeColour") ?? undefined : undefined}
        ariaLabel={t("savedSearch.styleThemeColour") ?? undefined}
        variant="stdbtn"
        showItemIndicator={false}
      />
      {value ? (
        <button type="button" className="stdbtn badge-style-clear" title={t("savedSearch.styleClear") ?? undefined} onClick={() => onChange(undefined)}>
          <i className="fa fa-xmark" aria-hidden="true" />
        </button>
      ) : (
        <span className="saved-search-note">{t("savedSearch.styleUnset")}</span>
      )}
    </span>
  )
}
