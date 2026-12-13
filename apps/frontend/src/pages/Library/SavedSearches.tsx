import { useState } from "react"
import { useTranslation } from "react-i18next"

import { usePreferences, useUpdatePreferences } from "@/api/hooks"
import { SAVED_SEARCH_COLOURS, type SavedSearch, type SavedSearchColour } from "@/api/types"
import { Modal } from "@/components/common-ui/Display"
import { type DragHandleProps, SortableList } from "@/components/common-ui/Display/SortableList"
import { Button, Input } from "@/components/common-ui/Form"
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

/** Saves the list, reporting a refusal. */
function useSaveList() {
  const { t } = useTranslation()
  const update = useUpdatePreferences()
  return {
    pending: update.isPending,
    save: async (saved_searches: SavedSearch[]) => {
      try {
        await update.mutateAsync({ saved_searches })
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
  const saved = useSavedSearches(loggedIn)
  const [managing, setManaging] = useState(false)
  if (!loggedIn || saved.length === 0) return null
  const current = normalized(filter)
  return (
    <div className="saved-search-bar">
      {saved.map((s) => {
        const on = normalized(s.search) === current
        return (
          <button
            key={s.id}
            type="button"
            // The themes' `.toggled` paints over any colour (`!important`), so a coloured badge marks
            // itself as on with a ring of its own instead.
            className={`favtag-btn saved-search-badge${s.colour ? ` saved-search-c-${s.colour}` : ""}${on ? (s.colour ? " saved-search-on" : " toggled") : ""}`}
            aria-pressed={on}
            title={s.search}
            onClick={() => onPick(on ? "" : s.search)}
          >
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
      {managing && <ManageSavedSearches saved={saved} onClose={() => setManaging(false)} />}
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
  const [colour, setColour] = useState<SavedSearchColour>("")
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
function ManageSavedSearches({ saved, onClose }: { saved: SavedSearch[]; onClose: () => void }) {
  const { t } = useTranslation()
  const list = useSaveList()
  const [rows, setRows] = useState(saved)
  const patch = (id: string, change: Partial<SavedSearch>) =>
    setRows((current) => current.map((r) => (r.id === id ? { ...r, ...change } : r)))
  const invalid = rows.some((r) => r.name.trim() === "" || r.search.trim() === "")

  async function submit() {
    if (await list.save(rows)) onClose()
  }

  return (
    <Modal onClose={onClose} width={560} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("savedSearch.manage")}
      </h2>
      <p className="saved-search-note">{t("savedSearch.manageHint")}</p>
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
  handle,
  onChange,
  onDelete,
}: {
  row: SavedSearch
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
      </div>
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

/** The badge colours as a dropdown, each shown as a small badge in that colour. */
function ColourPicker({ value, onChange }: { value: SavedSearchColour; onChange: (colour: SavedSearchColour) => void }) {
  const { t } = useTranslation()
  return (
    <Select<SavedSearchColour>
      value={value}
      onValueChange={onChange}
      ariaLabel={t("savedSearch.colour") ?? undefined}
      items={SAVED_SEARCH_COLOURS.map((colour) => ({
        value: colour,
        label: (
          <span className={`favtag-btn saved-search-swatch${colour ? ` saved-search-c-${colour}` : ""}`}>
            {t(`savedSearch.colours.${colour || "default"}`)}
          </span>
        ),
      }))}
    />
  )
}
