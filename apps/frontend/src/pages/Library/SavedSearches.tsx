import { useState } from "react"
import { useTranslation } from "react-i18next"

import { sendJson } from "@/api/client"
import { usePreferences, useUpdatePreferences } from "@/api/hooks"
import { SAVED_SEARCH_COLOURS, type SavedSearch, type UserPreferences } from "@/api/types"
import { Modal } from "@/components/common-ui/Display"
import { type DragHandleProps, SortableList } from "@/components/common-ui/Display/SortableList"
import { Button, Input, RadioGroup, RadioItem } from "@/components/common-ui/Form"
import { Select } from "@/components/common-ui/Form/Select"
import { toast } from "@/toast"

/** The same filter however it is spaced, so a badge lights up for the search it stands for. */
function normalized(filter: string): string {
  return filter.trim().split(/\s+/).join(" ")
}

// A plain counter-and-clock id: `crypto.randomUUID` exists only on secure origins, and the library
// is often opened over plain HTTP on a LAN address.
function newId(): string {
  return `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`
}

function useSavedSearches(enabled: boolean) {
  return usePreferences({ enabled }).data?.saved_searches ?? []
}

const isPicked = (colour: string) => colour.startsWith("#")

/** Black or white, whichever reads better on `hex` (WCAG relative luminance). */
function inkFor(hex: string): string {
  const channel = (i: number) => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
  }
  const luminance = 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
  return luminance > 0.4 ? "#111111" : "#ffffff"
}

/** A badge's colour: a preset is a class with a value per theme; a picked colour is the user's own
 *  choice, so it is set inline with whichever ink reads on it. */
function badgeLook(colour: string): { className: string; style?: React.CSSProperties } {
  if (isPicked(colour)) {
    return { className: "", style: { background: colour, color: inkFor(colour), borderColor: colour } }
  }
  return { className: colour ? ` saved-search-c-${colour}` : "" }
}

/** Display order: pinned first as arranged, then the rest as arranged or most used first (ties keep
 *  the arranged order). */
export function orderedSearches(prefs: Pick<UserPreferences, "saved_searches" | "saved_search_order" | "saved_search_uses">): SavedSearch[] {
  const saved = prefs.saved_searches ?? []
  const uses = prefs.saved_search_uses ?? {}
  const pinned = saved.filter((s) => s.pinned)
  const rest = saved.filter((s) => !s.pinned)
  if (prefs.saved_search_order === "frequency") {
    rest.sort((a, b) => (uses[b.id] ?? 0) - (uses[a.id] ?? 0))
  }
  return [...pinned, ...rest]
}

/** Saves the list, reporting a refusal. */
function useSaveList() {
  const { t } = useTranslation()
  const update = useUpdatePreferences()
  return {
    pending: update.isPending,
    save: async (saved_searches: SavedSearch[], saved_search_order?: "manual" | "frequency") => {
      try {
        await update.mutateAsync({ saved_searches, saved_search_order })
        return true
      } catch (err) {
        toast({ heading: t("savedSearch.saveFailed"), text: err instanceof Error ? err.message : String(err), icon: "error" })
        return false
      }
    },
  }
}

/** The account's saved searches as badges under the search bar: a click runs one (or, when it is
 *  the search already on, clears it). Nothing renders without an account or without any saved. */
export function SavedSearchBar({
  filter,
  loggedIn,
  onPick,
}: {
  /** The search in the bar now. */
  filter: string
  loggedIn: boolean
  onPick: (filter: string) => void
}) {
  const { t } = useTranslation()
  const prefs = usePreferences({ enabled: loggedIn }).data
  const saved = prefs ? orderedSearches(prefs) : []
  const [managing, setManaging] = useState(false)
  if (!loggedIn || saved.length === 0) return null
  const current = normalized(filter)
  return (
    <div className="saved-search-bar">
      {saved.map((s) => {
        const on = normalized(s.search) === current
        const look = badgeLook(s.colour)
        return (
          <button
            key={s.id}
            type="button"
            // The themes' `.toggled` paints over any colour (`!important`), so a coloured badge marks
            // itself as on with a ring of its own instead.
            className={`favtag-btn saved-search-badge${look.className}${on ? (s.colour ? " saved-search-on" : " toggled") : ""}`}
            style={look.style}
            aria-pressed={on}
            title={s.search}
            onClick={() => {
              if (!on) {
                // Counted for the "most used first" order; it takes effect the next time the list
                // is read, so a badge does not jump away from under the pointer that just used it.
                void sendJson("POST", `/preferences/saved-searches/${encodeURIComponent(s.id)}/use`, {}).catch(() => undefined)
              }
              onPick(on ? "" : s.search)
            }}
          >
            {s.pinned ? "📌 " : ""}
            {s.name}
          </button>
        )
      })}
      <button
        type="button"
        className="favtag-btn saved-search-manage"
        title={t("savedSearch.manage") ?? undefined}
        aria-label={t("savedSearch.manage") ?? undefined}
        onClick={() => setManaging(true)}
      >
        <i className="fa fa-sliders" aria-hidden="true" />
      </button>
      {managing && prefs && <ManageSavedSearches prefs={prefs} onClose={() => setManaging(false)} />}
    </div>
  )
}

/** The search bar's "save this search" button: names the current filter and picks a colour. */
export function SaveSearchButton({ filter }: { filter: string }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const search = normalized(filter)
  return (
    <>
      <Button
        id="save-search"
        style={{ width: 32, minWidth: 32, padding: 0, marginTop: 4 }}
        disabled={search === ""}
        title={t("savedSearch.saveCurrent") ?? undefined}
        aria-label={t("savedSearch.saveCurrent") ?? undefined}
        onClick={() => setOpen(true)}
      >
        <i className="fa fa-bookmark" aria-hidden="true" />
      </Button>
      {open && <SaveSearchModal search={search} onClose={() => setOpen(false)} />}
    </>
  )
}

function SaveSearchModal({ search, onClose }: { search: string; onClose: () => void }) {
  const { t } = useTranslation()
  const saved = useSavedSearches(true)
  const list = useSaveList()
  const [name, setName] = useState(() => search.slice(0, 40))
  const [colour, setColour] = useState("")
  const existing = saved.find((s) => normalized(s.search) === search)

  async function submit() {
    const entry: SavedSearch = { id: newId(), name: name.trim(), search, colour }
    if (await list.save([...saved, entry])) onClose()
  }

  return (
    <Modal onClose={onClose} width={420} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("savedSearch.saveCurrent")}
      </h2>
      <p className="saved-search-filter">{search}</p>
      {existing && <p className="saved-search-note">{t("savedSearch.alreadySaved", { name: existing.name })}</p>}
      <label className="saved-search-field">
        <span>{t("savedSearch.name")}</span>
        <Input value={name} maxLength={40} onChange={(e) => setName(e.target.value)} autoFocus />
      </label>
      <div className="saved-search-field">
        <span>{t("savedSearch.colour")}</span>
        <ColourPicker value={colour} onChange={setColour} />
      </div>
      <div className="saved-search-actions">
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button onClick={() => void submit()} disabled={list.pending || name.trim() === ""}>
          {t("Save")}
        </Button>
      </div>
    </Modal>
  )
}

/** Every saved search, to reorder by dragging and to rename, recolour, edit or delete. */
function ManageSavedSearches({ prefs, onClose }: { prefs: UserPreferences; onClose: () => void }) {
  const { t } = useTranslation()
  const list = useSaveList()
  const [rows, setRows] = useState(prefs.saved_searches ?? [])
  const [order, setOrder] = useState(prefs.saved_search_order ?? "manual")
  const uses = prefs.saved_search_uses ?? {}
  const patch = (id: string, change: Partial<SavedSearch>) =>
    setRows((current) => current.map((r) => (r.id === id ? { ...r, ...change } : r)))
  const invalid = rows.some((r) => r.name.trim() === "" || r.search.trim() === "")

  async function submit() {
    if (await list.save(rows, order)) onClose()
  }

  return (
    <Modal onClose={onClose} width={560} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("savedSearch.manage")}
      </h2>
      <p className="saved-search-note">{t("savedSearch.manageHint")}</p>
      <div className="saved-search-field">
        <span>{t("savedSearch.order")}</span>
        <RadioGroup value={order} onValueChange={setOrder} className="flex flex-wrap gap-x-4 gap-y-1">
          <RadioItem value="manual">{t("savedSearch.orderManual")}</RadioItem>
          <RadioItem value="frequency">{t("savedSearch.orderFrequency")}</RadioItem>
        </RadioGroup>
      </div>
      <p className="saved-search-note">{t(order === "frequency" ? "savedSearch.orderFrequencyHint" : "savedSearch.orderManualHint")}</p>
      {rows.length === 0 ? (
        <p className="saved-search-note">{t("savedSearch.none")}</p>
      ) : (
        <SortableList
          items={rows}
          getId={(r) => r.id}
          onReorder={(ids) => setRows((current) => ids.map((id) => current.find((r) => r.id === id)).filter((r): r is SavedSearch => !!r))}
          renderItem={(row, handle) => (
            <ManageRow
              row={row}
              uses={uses[row.id] ?? 0}
              handle={handle}
              onChange={(change) => patch(row.id, change)}
              onDelete={() => setRows((current) => current.filter((r) => r.id !== row.id))}
            />
          )}
        />
      )}
      <div className="saved-search-actions">
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button onClick={() => void submit()} disabled={list.pending || invalid}>
          {t("Save")}
        </Button>
      </div>
    </Modal>
  )
}

function ManageRow({
  row,
  uses,
  handle,
  onChange,
  onDelete,
}: {
  row: SavedSearch
  uses: number
  handle: DragHandleProps
  onChange: (change: Partial<SavedSearch>) => void
  onDelete: () => void
}) {
  const { t } = useTranslation()
  return (
    <div className="saved-search-row" style={{ opacity: handle.isDragging ? 0.6 : 1 }}>
      <span
        ref={handle.handleRef}
        role="button"
        tabIndex={0}
        aria-label={t("library.dragToReorder") ?? undefined}
        className="saved-search-grip"
        style={{ cursor: handle.isDragging ? "grabbing" : "grab" }}
      >
        <i className="fa fa-grip-vertical" aria-hidden="true" />
      </span>
      <div className="saved-search-row-fields">
        <div className="saved-search-row-line">
          <Input
            value={row.name}
            maxLength={40}
            aria-label={t("savedSearch.name") ?? undefined}
            onChange={(e) => onChange({ name: e.target.value })}
          />
          <ColourPicker value={row.colour} onChange={(colour) => onChange({ colour })} />
        </div>
        <Input
          value={row.search}
          aria-label={t("savedSearch.filter") ?? undefined}
          className="saved-search-row-filter"
          onChange={(e) => onChange({ search: e.target.value })}
        />
        <span className="saved-search-uses">{t("savedSearch.uses", { count: uses })}</span>
      </div>
      <button
        type="button"
        className={`stdbtn saved-search-pin${row.pinned ? " toggled" : ""}`}
        aria-pressed={!!row.pinned}
        title={t(row.pinned ? "savedSearch.unpin" : "savedSearch.pin") ?? undefined}
        aria-label={t(row.pinned ? "savedSearch.unpin" : "savedSearch.pin") ?? undefined}
        onClick={() => onChange({ pinned: !row.pinned })}
      >
        <i className="fa fa-thumbtack" aria-hidden="true" />
      </button>
      <button
        type="button"
        className="stdbtn saved-search-delete"
        title={t("common.delete") ?? undefined}
        aria-label={t("common.delete") ?? undefined}
        onClick={onDelete}
      >
        <i className="fa fa-xmark" aria-hidden="true" />
      </button>
    </div>
  )
}

/** A picked colour to start from when "custom" is first chosen. */
const DEFAULT_PICK = "#4a90d9"

/** The preset badge colours as a dropdown (each shown as a small badge in that colour), plus
 *  "custom", which brings up the browser's own colour picker. */
function ColourPicker({ value, onChange }: { value: string; onChange: (colour: string) => void }) {
  const { t } = useTranslation()
  const picked = isPicked(value)
  return (
    <span className="saved-search-colour">
      <Select<string>
        value={picked ? "custom" : value}
        onValueChange={(next) => onChange(next === "custom" ? (picked ? value : DEFAULT_PICK) : next)}
        ariaLabel={t("savedSearch.colour") ?? undefined}
        items={[
          ...SAVED_SEARCH_COLOURS.map((colour) => ({
            value: colour as string,
            label: (
              <span className={`favtag-btn saved-search-swatch${colour ? ` saved-search-c-${colour}` : ""}`}>
                {t(`savedSearch.colours.${colour || "default"}`)}
              </span>
            ),
          })),
          {
            value: "custom",
            label: (
              <span className="favtag-btn saved-search-swatch" style={picked ? badgeLook(value).style : undefined}>
                {t("savedSearch.colours.custom")}
              </span>
            ),
          },
        ]}
      />
      {picked && (
        <input
          type="color"
          className="saved-search-colour-input"
          value={value}
          aria-label={t("savedSearch.colours.custom") ?? undefined}
          onChange={(e) => onChange(e.target.value)}
        />
      )}
    </span>
  )
}
