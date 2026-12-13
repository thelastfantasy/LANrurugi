import { useState } from "react"
import { useTranslation } from "react-i18next"

import { sendJson } from "@/api/client"
import { usePreferences, useUpdatePreferences } from "@/api/hooks"
import type { SavedSearch, UserPreferences } from "@/api/types"
import { Modal } from "@/components/common-ui/Display"
import { type DragHandleProps, SortableList } from "@/components/common-ui/Display/SortableList"
import { Button, Input, RadioGroup, RadioItem } from "@/components/common-ui/Form"
import { toast } from "@/toast"

import { badgeLook, ColourPicker, StyleEditor } from "./SavedSearchStyle"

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
        const look = badgeLook(s, on, prefs?.badge_styles)
        return (
          <button
            key={s.id}
            type="button"
            className={`favtag-btn saved-search-badge${look.className}`}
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
  const [look, setLook] = useState<Pick<SavedSearch, "colour" | "style">>({ colour: "" })
  const existing = saved.find((s) => normalized(s.search) === search)

  async function submit() {
    const entry: SavedSearch = { id: newId(), name: name.trim(), search, ...look }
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
        <ColourPicker search={look} onChange={setLook} />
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

/** The list in the order the badges show: pinned first (as arranged), then the rest as arranged or,
 *  in frequency order, most used first. A pinned row dragged among the others, or the other way
 *  round, falls back to its own side. */
function arrange(rows: SavedSearch[], order: "manual" | "frequency", uses: Record<string, number>): SavedSearch[] {
  return orderedSearches({ saved_searches: rows, saved_search_order: order, saved_search_uses: uses })
}

/** Every saved search, to reorder by dragging and to rename, recolour, edit or delete. */
function ManageSavedSearches({ prefs, onClose }: { prefs: UserPreferences; onClose: () => void }) {
  const { t } = useTranslation()
  const list = useSaveList()
  const uses = prefs.saved_search_uses ?? {}
  const [order, setOrderState] = useState(prefs.saved_search_order ?? "manual")
  // Kept in display order, so what is saved as the arranged order is what the bar shows.
  const [rows, setRows] = useState(() => arrange(prefs.saved_searches ?? [], order, uses))
  // A drop across the pinned/unpinned boundary is put back; the list has to be remounted for that,
  // since its own drag order would otherwise stay on screen.
  const [resetKey, setResetKey] = useState(0)
  const setOrder = (next: "manual" | "frequency") => {
    setOrderState(next)
    setRows((current) => arrange(current, next, uses))
  }
  const patch = (id: string, change: Partial<SavedSearch>) =>
    setRows((current) => {
      const updated = current.map((r) => (r.id === id ? { ...r, ...change } : r))
      if (change.pinned === undefined) return updated
      // Pinning puts it first; unpinning puts it first among the rest (then the order applies).
      const row = updated.find((r) => r.id === id)
      if (!row) return updated
      const others = updated.filter((r) => r.id !== id)
      const firstUnpinned = others.findIndex((r) => !r.pinned)
      const at = change.pinned ? 0 : firstUnpinned === -1 ? others.length : firstUnpinned
      return arrange([...others.slice(0, at), row, ...others.slice(at)], order, uses)
    })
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
          key={resetKey}
          items={rows}
          getId={(r) => r.id}
          onReorder={(ids) => {
            const next = arrange(
              ids.map((id) => rows.find((r) => r.id === id)).filter((r): r is SavedSearch => !!r),
              order,
              uses,
            )
            setRows(next)
            if (next.map((r) => r.id).join("\u0000") !== ids.join("\u0000")) setResetKey((k) => k + 1)
          }}
          renderItem={(row, handle) => (
            <ManageRow
              row={row}
              uses={uses[row.id] ?? 0}
              handle={handle}
              // By frequency, the count places an unpinned row; there is nothing to drag.
              draggable={row.pinned || order === "manual"}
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
  draggable,
  onChange,
  onDelete,
}: {
  row: SavedSearch
  uses: number
  handle: DragHandleProps
  draggable: boolean
  onChange: (change: Partial<SavedSearch>) => void
  onDelete: () => void
}) {
  const { t } = useTranslation()
  const [editing, setEditing] = useState(false)
  return (
    <div className="saved-search-row" style={{ opacity: handle.isDragging ? 0.6 : 1 }}>
      {editing && <StyleEditor search={row} name={row.name} onDone={onChange} onClose={() => setEditing(false)} />}
      <span
        ref={draggable ? handle.handleRef : undefined}
        role="button"
        tabIndex={draggable ? 0 : -1}
        aria-disabled={!draggable}
        aria-label={t("library.dragToReorder") ?? undefined}
        title={draggable ? undefined : (t("savedSearch.orderedByUse") ?? undefined)}
        className={`saved-search-grip${draggable ? "" : " saved-search-grip-off"}`}
        style={{ cursor: draggable ? (handle.isDragging ? "grabbing" : "grab") : "not-allowed" }}
      >
        <i className="fa fa-grip-vertical" aria-hidden="true" />
      </span>
      {/* Name, filter, then the controls on a line of their own: side by side, a phone's width cut
          the colour's label short and the name field down to a few characters. */}
      <div className="saved-search-row-fields">
        <Input
          value={row.name}
          maxLength={40}
          aria-label={t("savedSearch.name") ?? undefined}
          onChange={(e) => onChange({ name: e.target.value })}
        />
        <Input
          value={row.search}
          aria-label={t("savedSearch.filter") ?? undefined}
          className="saved-search-row-filter"
          onChange={(e) => onChange({ search: e.target.value })}
        />
        <div className="saved-search-row-line">
          <ColourPicker search={row} onChange={onChange} />
          <button
            type="button"
            className="stdbtn saved-search-row-btn"
            title={t("savedSearch.styleTitle") ?? undefined}
            aria-label={t("savedSearch.styleTitle") ?? undefined}
            onClick={() => setEditing(true)}
          >
            <i className="fa fa-palette" aria-hidden="true" />
          </button>
          <button
            type="button"
            className={`stdbtn saved-search-row-btn${row.pinned ? " toggled" : ""}`}
            aria-pressed={!!row.pinned}
            title={t(row.pinned ? "savedSearch.unpin" : "savedSearch.pin") ?? undefined}
            aria-label={t(row.pinned ? "savedSearch.unpin" : "savedSearch.pin") ?? undefined}
            onClick={() => onChange({ pinned: !row.pinned })}
          >
            <i className="fa fa-thumbtack" aria-hidden="true" />
          </button>
          <button
            type="button"
            className="stdbtn saved-search-row-btn"
            title={t("common.delete") ?? undefined}
            aria-label={t("common.delete") ?? undefined}
            onClick={onDelete}
          >
            <i className="fa fa-xmark" aria-hidden="true" />
          </button>
          <span className="saved-search-uses">{t("savedSearch.uses", { count: uses })}</span>
        </div>
      </div>
    </div>
  )
}
