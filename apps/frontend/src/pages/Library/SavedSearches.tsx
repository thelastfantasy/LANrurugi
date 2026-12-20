import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import { sendJson } from "@/api/client";
import {
  useCategories,
  usePreferences,
  useSharedSavedSearches,
  useUpdatePreferences,
} from "@/api/hooks";
import type {
  CategoryMetadata,
  SavedSearch,
  SavedSearchColour,
  SavedSearchView,
  UserPreferences,
} from "@/api/types";
import { Modal, Popover } from "@/components/common-ui/Display";
import {
  type DragHandleProps,
  SortableList,
} from "@/components/common-ui/Display/SortableList";
import {
  Button,
  CheckboxField,
  Input,
  RadioGroup,
  RadioItem,
  Select,
} from "@/components/common-ui/Form";
import { confirmDialog } from "@/dialog";
import { PHONE_QUERY, useIsNarrowViewport } from "@/hooks/useIsNarrowViewport";
import { UNCATEGORIZED_ONLY } from "@/lib/constants";
import { RELEVANCE_SORT } from "@/lib/sortOrder";
import { Z_OVERLAY_ABOVE_LEGACY_MODAL } from "@/theme";
import { toast } from "@/toast";

import { badgeLook, ColourPicker, StyleEditor } from "./SavedSearchStyle";

/** The same filter however it is spaced, so a badge lights up for the search it stands for. */
function normalized(filter: string): string {
  return filter.trim().split(/\s+/).join(" ");
}

// A plain counter-and-clock id: `crypto.randomUUID` exists only on secure origins, and the library
// is often opened over plain HTTP on a LAN address.
function newId(): string {
  return `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
}

/** Drops the unset parts, so a badge stores only what it actually pins. */
function pruneView(view: SavedSearchView): SavedSearchView | undefined {
  const next: SavedSearchView = {};
  for (const [key, value] of Object.entries(view)) {
    if (value !== undefined && value !== "") {
      (next as Record<string, unknown>)[key] = value;
    }
  }
  return Object.keys(next).length > 0 ? next : undefined;
}

const FOLLOW = "__follow";

/** Drops the bindings that the current mode or sort makes meaningless, so a stale column count or
 *  direction cannot quietly come back into effect after the mode/sort they belonged to is gone. */
function trimView(
  next: SavedSearchView,
  mode: string,
  sortby: string | undefined,
): SavedSearchView {
  const out: SavedSearchView = { ...next };
  if (mode !== "compact") delete out.columns;
  if (mode !== "thumbnail") delete out.crop;
  if (sortby === RELEVANCE_SORT) delete out.sortdir;
  return pruneView(out) ?? {};
}

/**
 * What a badge pins about how its results are laid out. Every control offers "follow the current
 * library" first: absent means the click leaves that setting alone, not that it resets it.
 *
 * The settings are not independent, so a control the other settings have made meaningless is
 * disabled instead of silently saved: columns exist only in the compact table, cropping only in the
 * thumbnail grid, and relevance has no direction of its own. `current` is the library's live view,
 * which is what "follow the current library" resolves to while editing.
 */
function ViewBindingFields({
  value,
  current,
  onChange,
}: {
  value: SavedSearchView;
  current?: SavedSearchView;
  onChange: (next: SavedSearchView) => void;
}) {
  const { t } = useTranslation();
  const mode = value.mode ?? current?.mode ?? "thumbnail";
  const sortby = value.sortby ?? current?.sortby;
  const hasColumns = mode === "compact";
  const hasCrop = mode === "thumbnail";
  const hasOrder = sortby !== RELEVANCE_SORT;
  // Editing only edits. A control the current mode/sort has made meaningless is dropped when the
  // badge is saved (`trimView`), never mid-edit: clearing a neighbour's pin while ticking an
  // unrelated box would look like the form deciding things on its own.
  const set = (patch: SavedSearchView) => onChange({ ...value, ...patch });
  const follow = t("savedSearch.viewFollow");

  return (
    <div className="saved-search-view">
      <label>
        <span>{t("savedSearch.viewSort")}</span>
        <Select<string>
          value={value.sortby ?? FOLLOW}
          items={[
            { value: FOLLOW, label: follow },
            { value: "date_added", label: t("library.date") },
            { value: "lastread_all", label: t("library.lastRead") },
            { value: RELEVANCE_SORT, label: t("library.relevance") },
            { value: "title", label: t("common.title") },
          ]}
          onValueChange={(next: string) =>
            set({ sortby: next === FOLLOW ? undefined : next })
          }
        />
      </label>
      <label>
        <span
          title={
            hasOrder ? undefined : (t("savedSearch.viewOrderNote") ?? undefined)
          }
        >
          {t("savedSearch.viewOrder")}
        </span>
        <Select<string>
          value={value.sortdir ?? FOLLOW}
          disabled={!hasOrder}
          items={[
            { value: FOLLOW, label: follow },
            { value: "asc", label: t("savedSearch.viewOrderAsc") },
            { value: "desc", label: t("savedSearch.viewOrderDesc") },
          ]}
          onValueChange={(next: string) =>
            set({
              sortdir: next === FOLLOW ? undefined : (next as "asc" | "desc"),
            })
          }
        />
      </label>
      <label>
        <span>{t("savedSearch.viewMode")}</span>
        <Select<string>
          value={value.mode ?? FOLLOW}
          items={[
            { value: FOLLOW, label: follow },
            { value: "thumbnail", label: t("savedSearch.viewModeThumbnail") },
            { value: "compact", label: t("savedSearch.viewModeCompact") },
          ]}
          onValueChange={(next: string) =>
            set({
              mode:
                next === FOLLOW ? undefined : (next as "thumbnail" | "compact"),
            })
          }
        />
      </label>
      <label>
        <span
          title={
            hasColumns
              ? undefined
              : (t("savedSearch.viewColumnsNote") ?? undefined)
          }
        >
          {t("savedSearch.viewColumns")}
        </span>
        <Select<string>
          value={value.columns === undefined ? FOLLOW : String(value.columns)}
          disabled={!hasColumns}
          items={[
            { value: FOLLOW, label: follow },
            ...Array.from({ length: 8 }, (_, i) => ({
              value: String(i + 1),
              label: String(i + 1),
            })),
          ]}
          onValueChange={(next: string) =>
            set({
              columns: next === FOLLOW ? undefined : Number.parseInt(next, 10),
            })
          }
        />
      </label>
      {/* On/off settings are checkboxes, like the same three in the index settings menu. Only the
          badge's own value is drawn: pinned shows it, unpinned shows a dash ("unbound", following
          the library) instead of mirroring a library setting that is none of this dialog's
          business. Ticking pins; the small arrow (only while pinned) lets go again. `CheckboxField`
          rather than a bare `Checkbox` in a hand-made label, for its measured baseline offset. */}
      {(
        [
          [
            "crop",
            t("savedSearch.viewCrop"),
            hasCrop,
            t("savedSearch.viewCropNote"),
          ],
          ["hide_read", t("savedSearch.viewHideRead"), true, undefined],
          ["group_tanks", t("savedSearch.viewGroupTanks"), true, undefined],
        ] as const
      ).map(([key, label, enabled, note]) => {
        const pinned = value[key];
        const unbound = pinned === undefined;
        const hint = [
          enabled ? undefined : note,
          unbound ? t("savedSearch.viewUnbound") : undefined,
        ]
          .filter(Boolean)
          .join(" · ");
        return (
          <div key={key} className="saved-search-view-toggle">
            <CheckboxField
              checked={pinned ?? false}
              indeterminate={unbound}
              disabled={!enabled}
              size="inherit"
              onCheckedChange={(next) =>
                set({ [key]: next } as SavedSearchView)
              }
            >
              <span title={hint === "" ? undefined : hint}>{label}</span>
            </CheckboxField>
            {!unbound && (
              <button
                type="button"
                className="saved-search-view-follow"
                title={follow}
                aria-label={follow}
                onClick={() => set({ [key]: undefined } as SavedSearchView)}
              >
                <i className="fa fa-rotate-left" aria-hidden="true" />
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
}

function useSavedSearches(enabled: boolean) {
  return usePreferences({ enabled }).data?.saved_searches ?? [];
}

/** Display order: pinned first as arranged, then the rest as arranged or most used first (ties keep
 *  the arranged order). */
export function orderedSearches(
  prefs: Pick<
    UserPreferences,
    "saved_searches" | "saved_search_order" | "saved_search_uses"
  >,
): SavedSearch[] {
  const saved = prefs.saved_searches ?? [];
  const uses = prefs.saved_search_uses ?? {};
  const pinned = saved.filter((s) => s.pinned);
  const rest = saved.filter((s) => !s.pinned);
  if (prefs.saved_search_order === "frequency") {
    rest.sort((a, b) => (uses[b.id] ?? 0) - (uses[a.id] ?? 0));
  }
  return [...pinned, ...rest];
}

/** Saves the list, reporting a refusal. */
function useSaveList() {
  const { t } = useTranslation();
  const update = useUpdatePreferences();
  return {
    pending: update.isPending,
    save: async (
      saved_searches: SavedSearch[],
      saved_search_order?: "manual" | "frequency",
    ) => {
      try {
        await update.mutateAsync({ saved_searches, saved_search_order });
        return true;
      } catch (err) {
        toast({
          heading: t("savedSearch.saveFailed"),
          text: err instanceof Error ? err.message : String(err),
          icon: "error",
        });
        return false;
      }
    },
  };
}

/** The account's saved searches as badges under the search bar: a click runs one (or, when it is
 *  the search already on, clears it). Nothing renders without an account or without any saved. */
export function SavedSearchBar({
  filter,
  selectedCategory,
  view,
  loggedIn,
  onPick,
}: {
  /** The search in the bar now. */
  filter: string;
  /** The category the library is browsing, so a badge locked to another one does not read as on. */
  selectedCategory?: string;
  /** The library's live layout, which is what an unbound field follows. */
  view?: SavedSearchView;
  loggedIn: boolean;
  onPick: (filter: string, category?: string, view?: SavedSearchView) => void;
}) {
  const { t } = useTranslation();
  const prefs = usePreferences({ enabled: loggedIn }).data;
  const shared = useSharedSavedSearches({ enabled: !loggedIn }).data;
  const source = loggedIn ? prefs : shared;
  const categories = useCategories().data ?? [];
  const saved = source ? orderedSearches(source) : [];
  const [managing, setManaging] = useState(false);
  // With nothing saved yet an account still gets the manage button: its presets are how the
  // reading-state badges are added.
  if (saved.length === 0 && !loggedIn) return null;
  const current = normalized(filter);
  return (
    <div className="saved-search-bar">
      {saved.map((s) => {
        // A category that has since been deleted reads as no binding at all, rather than sending the
        // click to a shelf that no longer exists. One builtin selector is a binding of its own: the
        // "no category" shelf has no id in the category list to look up.
        const boundCategory =
          s.category === UNCATEGORIZED_ONLY ||
          (s.category && categories.some((c) => c.id === s.category))
            ? s.category
            : undefined;
        const categoryName = !boundCategory
          ? ""
          : boundCategory === UNCATEGORIZED_ONLY
            ? (t("savedSearch.categoryUncategorized") ?? boundCategory)
            : (categories.find((c) => c.id === boundCategory)?.name ??
              boundCategory);
        // `UNCATEGORIZED_ONLY` is the "no category open" state, the same state as a cleared `c`,
        // so a badge bound to either reads as on in both forms.
        const selected =
          selectedCategory === UNCATEGORIZED_ONLY
            ? ""
            : (selectedCategory ?? "");
        const locked =
          boundCategory === UNCATEGORIZED_ONLY ? "" : (boundCategory ?? "");
        const on = normalized(s.search) === current && locked === selected;
        const look = badgeLook(s, on, source?.badge_styles);
        return (
          <button
            key={s.id}
            type="button"
            className={`favtag-btn saved-search-badge${look.className}`}
            style={look.style}
            aria-pressed={on}
            title={categoryName ? `${s.search} · ${categoryName}` : s.search}
            onClick={() => {
              if (!on && loggedIn) {
                // Counted for the "most used first" order; it takes effect the next time the list
                // is read, so a badge does not jump away from under the pointer that just used it.
                void sendJson(
                  "POST",
                  `/preferences/saved-searches/${encodeURIComponent(s.id)}/use`,
                  {},
                ).catch(() => undefined);
              }
              // A locked badge lands on its category as well; one that pins none clears whatever
              // category is on screen, since the badge stands for its own query.
              onPick(
                on ? "" : s.search,
                on ? undefined : boundCategory,
                on ? undefined : s.view,
              );
            }}
          >
            {s.pinned ? "📌 " : ""}
            {s.name}
          </button>
        );
      })}
      {loggedIn && (
        <button
          type="button"
          className="favtag-btn saved-search-manage"
          title={t("savedSearch.manage") ?? undefined}
          aria-label={t("savedSearch.manage") ?? undefined}
          onClick={() => setManaging(true)}
        >
          <i className="fa fa-sliders" aria-hidden="true" />
        </button>
      )}
      {loggedIn && managing && prefs && (
        <ManageSavedSearches
          prefs={prefs}
          currentView={view}
          onClose={() => setManaging(false)}
        />
      )}
    </div>
  );
}

/** The search bar's "save this search" button: names the current filter and picks a colour. */
export function SaveSearchButton({
  filter,
  view,
  category,
}: {
  filter: string;
  view?: SavedSearchView;
  category?: string;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const search = normalized(filter);
  return (
    <>
      <Button
        id="save-search"
        style={{ width: 32, minWidth: 32, padding: 0, marginTop: 4 }}
        title={t("savedSearch.saveCurrent") ?? undefined}
        aria-label={t("savedSearch.saveCurrent") ?? undefined}
        onClick={() => setOpen(true)}
      >
        <i className="fa fa-bookmark" aria-hidden="true" />
      </Button>
      {open && (
        <SaveSearchModal
          search={search}
          view={view}
          category={category}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

function SaveSearchModal({
  search,
  view,
  category,
  onClose,
}: {
  search: string;
  view?: SavedSearchView;
  /** The category on screen, which the badge locks to by default. */
  category?: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const saved = useSavedSearches(true);
  const list = useSaveList();
  const categories = useCategories().data ?? [];
  // Same idea as the layout above: the shelf the search was found on is what it pins.
  // Defaults to the "no category" shelf: a saved search is usually meant over the whole library,
  // and pinning it there keeps it that way once archives start getting filed into categories.
  const [lockedCategory, setLockedCategory] = useState(
    category || UNCATEGORIZED_ONLY,
  );
  const [name, setName] = useState(() => search.slice(0, 40));
  const [visibleToGuest, setVisibleToGuest] = useState(false);
  const [look, setLook] = useState<Pick<SavedSearch, "colour" | "style">>({
    colour: "",
  });
  // Starts pinned to the layout on screen: saving a search is also saving the shape it was found in.
  // Frozen at open, like the manager's list, so "follow the current library" cannot drift under an
  // editor that is already open.
  const [openedView] = useState(view);
  const [binding, setBinding] = useState<SavedSearchView>(() =>
    trimView(
      openedView ?? {},
      openedView?.mode ?? "thumbnail",
      openedView?.sortby,
    ),
  );
  const existing = saved.find((s) => normalized(s.search) === search);

  async function submit() {
    const entry: SavedSearch = {
      id: newId(),
      name: name.trim(),
      search,
      ...look,
      category: lockedCategory === "" ? undefined : lockedCategory,
      view: pruneView(
        trimView(
          binding,
          binding.mode ?? view?.mode ?? "thumbnail",
          binding.sortby ?? view?.sortby,
        ),
      ),
      visible_to_guest: visibleToGuest,
    };
    if (await list.save([...saved, entry])) onClose();
  }

  return (
    <Modal onClose={onClose} width={420} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("savedSearch.saveCurrent")}
      </h2>
      <p className="saved-search-filter">{search}</p>
      {existing && (
        <p className="saved-search-note">
          {t("savedSearch.alreadySaved", { name: existing.name })}
        </p>
      )}
      <label className="saved-search-field">
        <span>{t("savedSearch.name")}</span>
        <Input
          value={name}
          maxLength={40}
          onChange={(e) => setName(e.target.value)}
          autoFocus
        />
      </label>
      <div className="saved-search-field">
        <span>{t("savedSearch.colour")}</span>
        <ColourPicker search={look} onChange={setLook} />
      </div>
      <div className="saved-search-field">
        <span>{t("savedSearch.category")}</span>
        <Select<string>
          value={
            lockedCategory === UNCATEGORIZED_ONLY ||
            categories.some((c) => c.id === lockedCategory)
              ? lockedCategory
              : ""
          }
          items={[
            {
              value: UNCATEGORIZED_ONLY,
              label: t("savedSearch.categoryUncategorized"),
            },
            { value: "", label: t("savedSearch.categoryNone") },
            ...categories.map((c) => ({ value: c.id, label: c.name })),
          ]}
          ariaLabel={t("savedSearch.category") ?? undefined}
          onValueChange={(next: string) => setLockedCategory(next)}
        />
      </div>
      <div className="saved-search-guest">
        <CheckboxField
          checked={visibleToGuest}
          size="inherit"
          onCheckedChange={setVisibleToGuest}
        >
          <span>{t("savedSearch.visibleToGuest")}</span>
        </CheckboxField>
        <p className="saved-search-note">
          {t("savedSearch.visibleToGuestHint")}
        </p>
      </div>
      <p className="saved-search-note">{t("savedSearch.viewExplain")}</p>
      <ViewBindingFields
        value={binding}
        current={openedView}
        onChange={setBinding}
      />
      <div className="saved-search-actions">
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button
          onClick={() => void submit()}
          disabled={list.pending || name.trim() === ""}
        >
          {t("Save")}
        </Button>
      </div>
    </Modal>
  );
}

/** The list in the order the badges show: pinned first (as arranged), then the rest as arranged or,
 *  in frequency order, most used first. A pinned row dragged among the others, or the other way
 *  round, falls back to its own side. */
/** Ready-made reading-state badges offered in the manage dialog. Added as ordinary saved searches,
 *  named in the language in use at the time, so they can be renamed, recoloured or deleted. */
const PRESETS: {
  key: string;
  search: string;
  colour: SavedSearchColour;
  view?: SavedSearchView;
}[] = [
  {
    key: "inprogress",
    search: "is:inprogress",
    colour: "",
    view: { sortby: "lastread_all", sortdir: "desc" },
  },
  {
    key: "completed",
    search: "is:completed",
    colour: "",
    view: { sortby: "lastread_all", sortdir: "desc" },
  },
  {
    key: "recent",
    search: "is:read",
    colour: "",
    view: { sortby: "lastread_all", sortdir: "desc" },
  },
  { key: "unread", search: "is:unread", colour: "" },
];

function arrange(
  rows: SavedSearch[],
  order: "manual" | "frequency",
  uses: Record<string, number>,
): SavedSearch[] {
  return orderedSearches({
    saved_searches: rows,
    saved_search_order: order,
    saved_search_uses: uses,
  });
}

/** Every saved search, to reorder by dragging and to rename, recolour, edit or delete. */
function ManageSavedSearches({
  prefs,
  currentView,
  onClose,
}: {
  prefs: UserPreferences;
  currentView?: SavedSearchView;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const list = useSaveList();
  const categoriesQuery = useCategories();
  const categories = useMemo(
    () => categoriesQuery.data ?? [],
    [categoriesQuery.data],
  );
  const uses = prefs.saved_search_uses ?? {};
  // The layout the modal opened on. "Follow the current library" is a snapshot, not a live feed:
  // the index settings popover can sit above this modal, and a checkbox flipping because a setting
  // behind the dialog moved reads as the dialog changing itself.
  const [openedView] = useState(currentView);
  const [order, setOrderState] = useState(prefs.saved_search_order ?? "manual");
  // Kept in display order, so what is saved as the arranged order is what the bar shows.
  const [rows, setRows] = useState(() =>
    arrange(prefs.saved_searches ?? [], order, uses),
  );
  // A drop across the pinned/unpinned boundary is put back; the list has to be remounted for that,
  // since its own drag order would otherwise stay on screen.
  const [resetKey, setResetKey] = useState(0);
  const setOrder = (next: "manual" | "frequency") => {
    setOrderState(next);
    setRows((current) => arrange(current, next, uses));
  };
  const patch = (id: string, change: Partial<SavedSearch>) =>
    setRows((current) => {
      const updated = current.map((r) =>
        r.id === id ? { ...r, ...change } : r,
      );
      if (change.pinned === undefined) return updated;
      // Pinning puts it first; unpinning puts it first among the rest (then the order applies).
      const row = updated.find((r) => r.id === id);
      if (!row) return updated;
      const others = updated.filter((r) => r.id !== id);
      const firstUnpinned = others.findIndex((r) => !r.pinned);
      const at = change.pinned
        ? 0
        : firstUnpinned === -1
          ? others.length
          : firstUnpinned;
      return arrange(
        [...others.slice(0, at), row, ...others.slice(at)],
        order,
        uses,
      );
    });
  // An empty filter is valid — it is the whole library, saved as a "home" badge.
  const invalid = rows.some((r) => r.name.trim() === "");
  // A preset already on the list (by its query) is not offered again.
  const presetsLeft = PRESETS.filter(
    (preset) => !rows.some((r) => normalized(r.search) === preset.search),
  );

  /** A category the account has since deleted is no longer a binding: the row shows "no category"
   *  and the save stores that, without a render-time rewrite of the list being edited. */
  function boundRows(): SavedSearch[] {
    return rows.map((r) => {
      const view = r.view
        ? pruneView(
            trimView(
              r.view,
              r.view.mode ?? currentView?.mode ?? "thumbnail",
              r.view.sortby ?? currentView?.sortby,
            ),
          )
        : undefined;
      const staleCategory =
        r.category &&
        r.category !== UNCATEGORIZED_ONLY &&
        !categories.some((c) => c.id === r.category);
      return { ...r, category: staleCategory ? undefined : r.category, view };
    });
  }

  async function submit() {
    if (await list.save(boundRows(), order)) onClose();
  }

  return (
    <Modal onClose={onClose} width={560} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("savedSearch.manage")}
      </h2>
      <p className="saved-search-note">{t("savedSearch.manageHint")}</p>
      <div className="saved-search-field">
        <span>{t("savedSearch.order")}</span>
        <RadioGroup
          value={order}
          onValueChange={setOrder}
          className="flex flex-wrap gap-x-4 gap-y-1"
        >
          <RadioItem value="manual">{t("savedSearch.orderManual")}</RadioItem>
          <RadioItem value="frequency">
            {t("savedSearch.orderFrequency")}
          </RadioItem>
        </RadioGroup>
      </div>
      <p className="saved-search-note">
        {t(
          order === "frequency"
            ? "savedSearch.orderFrequencyHint"
            : "savedSearch.orderManualHint",
        )}
      </p>
      {rows.length === 0 ? (
        <p className="saved-search-note">{t("savedSearch.none")}</p>
      ) : (
        <SortableList
          key={resetKey}
          items={rows}
          getId={(r) => r.id}
          onReorder={(ids) => {
            const next = arrange(
              ids
                .map((id) => rows.find((r) => r.id === id))
                .filter((r): r is SavedSearch => !!r),
              order,
              uses,
            );
            setRows(next);
            if (next.map((r) => r.id).join("\u0000") !== ids.join("\u0000"))
              setResetKey((k) => k + 1);
          }}
          renderItem={(row, handle) => (
            <ManageRow
              row={row}
              categories={categories}
              currentView={openedView}
              uses={uses[row.id] ?? 0}
              handle={handle}
              // By frequency, the count places an unpinned row; there is nothing to drag.
              draggable={row.pinned || order === "manual"}
              onChange={(change) => patch(row.id, change)}
              onDelete={() =>
                setRows((current) => current.filter((r) => r.id !== row.id))
              }
            />
          )}
        />
      )}
      {presetsLeft.length > 0 && (
        <div className="saved-search-field saved-search-presets">
          <span>{t("savedSearch.presets")}</span>
          <div className="saved-search-bar">
            {presetsLeft.map((preset) => {
              // Drawn exactly as the badge it adds will look on the bar.
              const look = badgeLook(
                { colour: preset.colour },
                false,
                prefs.badge_styles,
              );
              return (
                <button
                  key={preset.key}
                  type="button"
                  className={`favtag-btn saved-search-badge${look.className}`}
                  style={look.style}
                  title={t(`savedSearch.presetHint.${preset.key}`) ?? undefined}
                  onClick={() =>
                    setRows((current) =>
                      arrange(
                        [
                          ...current,
                          {
                            id: newId(),
                            name: t(`savedSearch.preset.${preset.key}`),
                            search: preset.search,
                            colour: preset.colour,
                            view: preset.view,
                          },
                        ],
                        order,
                        uses,
                      ),
                    )
                  }
                >
                  <i className="fa fa-plus" aria-hidden="true" />{" "}
                  {t(`savedSearch.preset.${preset.key}`)}
                </button>
              );
            })}
          </div>
        </div>
      )}
      <div className="saved-search-actions">
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button
          onClick={() => void submit()}
          disabled={list.pending || invalid}
        >
          {t("Save")}
        </Button>
      </div>
    </Modal>
  );
}

function ManageRow({
  row,
  categories,
  currentView,
  uses,
  handle,
  draggable,
  onChange,
  onDelete,
}: {
  row: SavedSearch;
  categories: CategoryMetadata[];
  currentView?: SavedSearchView;
  uses: number;
  handle: DragHandleProps;
  draggable: boolean;
  onChange: (change: Partial<SavedSearch>) => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation();
  const [editing, setEditing] = useState(false);
  // A phone cannot hold five controls plus a delete on one line: the last one wrapped onto a line
  // of its own. There the row keeps the colour and the pin, and everything else moves behind one
  // menu — the same controls, just not all competing for the same 330px.
  const phone = useIsNarrowViewport(PHONE_QUERY);
  const [menuOpen, setMenuOpen] = useState(false);

  async function requestDelete() {
    const sure = await confirmDialog(
      t("savedSearch.confirmDelete", { name: row.name }) ?? "",
      true,
    );
    if (!sure) return;
    setMenuOpen(false);
    onDelete();
  }

  const categorySelect = (
    <Select<string>
      // A deleted category shows as no binding (and is saved that way), never as a raw id.
      value={
        row.category === UNCATEGORIZED_ONLY ||
        (row.category && categories.some((c) => c.id === row.category))
          ? row.category
          : ""
      }
      items={[
        {
          value: UNCATEGORIZED_ONLY,
          label: t("savedSearch.categoryUncategorized"),
        },
        { value: "", label: t("savedSearch.categoryNone") },
        ...categories.map((c) => ({ value: c.id, label: c.name })),
      ]}
      ariaLabel={t("savedSearch.category") ?? undefined}
      style={{ maxWidth: 200 }}
      onValueChange={(next: string) =>
        onChange({ category: next === "" ? undefined : next })
      }
    />
  );

  const guestButton = (
    <button
      type="button"
      className={`stdbtn saved-search-row-btn${row.visible_to_guest ? " toggled" : ""}`}
      aria-pressed={!!row.visible_to_guest}
      title={t("savedSearch.visibleToGuest") ?? undefined}
      aria-label={t("savedSearch.visibleToGuest") ?? undefined}
      onClick={() => onChange({ visible_to_guest: !row.visible_to_guest })}
    >
      <i className="fa fa-eye" aria-hidden="true" />
    </button>
  );

  const pinButton = (
    <button
      type="button"
      className={`stdbtn saved-search-row-btn${row.pinned ? " toggled" : ""}`}
      aria-pressed={!!row.pinned}
      title={
        t(row.pinned ? "savedSearch.unpin" : "savedSearch.pin") ?? undefined
      }
      aria-label={
        t(row.pinned ? "savedSearch.unpin" : "savedSearch.pin") ?? undefined
      }
      onClick={() => onChange({ pinned: !row.pinned })}
    >
      <i className="fa fa-thumbtack" aria-hidden="true" />
    </button>
  );

  return (
    <div
      className="saved-search-row"
      style={{ opacity: handle.isDragging ? 0.6 : 1 }}
    >
      {editing && (
        <StyleEditor
          search={row}
          name={row.name}
          onDone={onChange}
          onClose={() => setEditing(false)}
        />
      )}
      <span
        ref={draggable ? handle.handleRef : undefined}
        role="button"
        tabIndex={draggable ? 0 : -1}
        aria-disabled={!draggable}
        aria-label={t("library.dragToReorder") ?? undefined}
        title={
          draggable ? undefined : (t("savedSearch.orderedByUse") ?? undefined)
        }
        className={`saved-search-grip${draggable ? "" : " saved-search-grip-off"}`}
        style={{
          cursor: draggable
            ? handle.isDragging
              ? "grabbing"
              : "grab"
            : "not-allowed",
        }}
      >
        <i className="fa fa-grip-vertical" aria-hidden="true" />
      </span>
      {/* Name, filter, then the controls on a line of their own: side by side, a phone's width cut
          the colour's label short and the name field down to a few characters. */}
      <div className="saved-search-row-fields">
        {/* Emptying a field leaves nothing but the border to say what it was; the placeholder
            keeps the row readable when the name or the filter is cleared. */}
        <Input
          value={row.name}
          maxLength={40}
          placeholder={t("savedSearch.name") ?? undefined}
          aria-label={t("savedSearch.name") ?? undefined}
          onChange={(e) => onChange({ name: e.target.value })}
        />
        <Input
          value={row.search}
          placeholder={t("savedSearch.filter") ?? undefined}
          aria-label={t("savedSearch.filter") ?? undefined}
          className="saved-search-row-filter"
          onChange={(e) => onChange({ search: e.target.value })}
        />
        <div className="saved-search-row-line">
          <ColourPicker search={row} onChange={onChange} />
          {phone ? (
            <>
              {pinButton}
              <Popover
                open={menuOpen}
                onOpenChange={setMenuOpen}
                zIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
                trigger={
                  <button
                    type="button"
                    className={`stdbtn saved-search-row-btn${row.view || row.visible_to_guest ? " toggled" : ""}`}
                    title={t("savedSearch.more") ?? undefined}
                    aria-label={t("savedSearch.more") ?? undefined}
                  >
                    <i className="fa fa-ellipsis-vertical" aria-hidden="true" />
                  </button>
                }
              >
                <div className="saved-search-more" data-overlay="popover">
                  <label className="saved-search-more-field">
                    <span>{t("savedSearch.category")}</span>
                    {categorySelect}
                  </label>
                  <label className="saved-search-more-field">
                    <CheckboxField
                      checked={!!row.visible_to_guest}
                      size="inherit"
                      onCheckedChange={(next) =>
                        onChange({ visible_to_guest: next })
                      }
                    >
                      <span>{t("savedSearch.visibleToGuest")}</span>
                    </CheckboxField>
                  </label>
                  <p className="saved-search-note">
                    {t("savedSearch.viewExplain")}
                  </p>
                  <ViewBindingFields
                    value={row.view ?? {}}
                    current={currentView}
                    onChange={(next) => onChange({ view: next })}
                  />
                  <div className="saved-search-more-actions">
                    <Button
                      onClick={() => {
                        setMenuOpen(false);
                        setEditing(true);
                      }}
                    >
                      <i className="fa fa-palette" aria-hidden="true" />{" "}
                      {t("savedSearch.styleTitle")}
                    </Button>
                    <Button onClick={() => void requestDelete()}>
                      <i className="fa fa-xmark" aria-hidden="true" />{" "}
                      {t("common.delete")}
                    </Button>
                  </div>
                </div>
              </Popover>
            </>
          ) : (
            <>
              {categorySelect}
              <Popover
                zIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
                trigger={
                  <button
                    type="button"
                    className={`stdbtn saved-search-row-btn${row.view ? " toggled" : ""}`}
                    title={t("savedSearch.viewTitle") ?? undefined}
                    aria-label={t("savedSearch.viewTitle") ?? undefined}
                  >
                    <i className="fa fa-list" aria-hidden="true" />
                  </button>
                }
              >
                {/* `data-overlay` so the dropdowns inside lift above the manage modal, exactly as
                    they would if they sat in the modal itself (see `Select`'s z-index detection). */}
                <div
                  className="saved-search-view-popover"
                  data-overlay="popover"
                >
                  <p className="saved-search-note">
                    {t("savedSearch.viewExplain")}
                  </p>
                  <ViewBindingFields
                    value={row.view ?? {}}
                    current={currentView}
                    onChange={(next) => onChange({ view: next })}
                  />
                </div>
              </Popover>
              <button
                type="button"
                className="stdbtn saved-search-row-btn"
                title={t("savedSearch.styleTitle") ?? undefined}
                aria-label={t("savedSearch.styleTitle") ?? undefined}
                onClick={() => setEditing(true)}
              >
                <i className="fa fa-palette" aria-hidden="true" />
              </button>
              {guestButton}
              {pinButton}
              <button
                type="button"
                className="stdbtn saved-search-row-btn"
                title={t("common.delete") ?? undefined}
                aria-label={t("common.delete") ?? undefined}
                onClick={() => void requestDelete()}
              >
                <i className="fa fa-xmark" aria-hidden="true" />
              </button>
            </>
          )}
          <span className="saved-search-uses">
            {t("savedSearch.uses", { count: uses })}
          </span>
        </div>
      </div>
    </div>
  );
}
