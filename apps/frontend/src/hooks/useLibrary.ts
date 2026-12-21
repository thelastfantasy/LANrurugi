import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router-dom";

import { fetchJson, sendJson } from "@/api/client";
import {
  type ArchiveReadState,
  useCategories,
  useFilterCounts,
  useForgetSearch,
  usePreferences,
  useRememberSearch,
  useSearch,
  useSearchHistory,
  useSearchSuggest,
  useServerInfo,
  useSetArchiveReadState,
  useSettings,
  useStats,
  useTankoubons,
  useUpdatePreferences,
} from "@/api/hooks";
import type { ArchiveMetadata, SavedSearchView, SearchResponse, UserPreferences } from "@/api/types";
import { invalidateLibraryData } from "@/CrossTabSync";
import { confirmDialog } from "@/dialog";
import { listenShortcutKeys } from "@/hooks/useShortcutKeys";
import { PAGE_SIZE } from "@/lib/constants";
import { createTankoubonFrom } from "@/lib/createTankoubon";
import { postDataChange } from "@/lib/crossTabData";
import { deleteArchiveToBin, sourceTagFrom } from "@/lib/deleteArchive";
import {
  appliedFilterFrom,
  builtinFilterFor,
  layoutOverrideFrom,
  type LibraryLayoutOverride,
  librarySearchContext,
  librarySearchOptions,
  orderFrom,
  pageFrom,
  sortbyFrom,
  storedGroupbyTanks,
  storedHideCompleted,
  syncLibraryCookie,
  writeLayoutOverride,
} from "@/lib/librarySearch";
import { routes } from "@/lib/routes";
import { asksAboutProgress, cleanSearchQuery } from "@/lib/searchQuery";
import {
  appendToken,
  phraseSuggestions,
  type QuickFilter,
  type SearchSuggestion,
  tagSuggestions,
  toggleQuickFilter,
} from "@/lib/searchSuggestions";
import { effectiveSortDir, nextSortDir } from "@/lib/sortOrder";
import {
  COLUMN_COUNT_KEY,
  CROP_THUMBS_KEY,
  DEFAULT_COLUMN_COUNT,
  DEFAULT_INDEX_ORDER,
  DEFAULT_INDEX_SORT,
  GROUP_TANKS_KEY,
  HIDE_COMPLETED_KEY,
  INDEX_ORDER_KEY,
  INDEX_SORT_KEY,
  INDEX_VIEW_MODE_KEY,
  RECENT_SEARCHES_KEY,
} from "@/lib/storageKeys";
import {
  buildTagList,
  splitTagsByNamespace,
} from "@/lib/tagFormat";
import { isTankoubonId } from "@/lib/utils/isTankoubonId";
import { appendByRank, invertPage, placeByRank, selectRange } from "@/lib/utils/selectionRange";
import { sortCategories } from "@/lib/utils/sortCategories";
import {
  type ContextMenuState,
  type ContextMenuTrigger,
} from "@/pages/Library/types";
import { recordSearchNavigation } from "@/pages/Reader/crossArchiveNav";
import { useSession } from "@/session/SessionProvider";
import { toast } from "@/toast";

import { useDocumentTitle } from "./useDocumentTitle";

let defaultPasswordToastShownThisPageLoad = false;
let storageWarningToastShownThisPageLoad = false;

/** What the URL, the input and the history keep of a query: without the symbols the server ignores
 *  (see `cleanSearchQuery`). */
function cleanFilter(filter: string): string {
  return cleanSearchQuery(filter);
}

export function useLibrary() {
  /** Keep in step with the server's `HISTORY_CAP`: stored is 100, shown is this many. */
const RECENT_SEARCHES_VISIBLE = 7;

const { t } = useTranslation();
  const navigate = useNavigate();
  const location = useLocation();
  const info = useServerInfo();
  const categories = useCategories();
  const tankoubons = useTankoubons();
  const {
    isAuthenticated: loggedIn,
    usingDefaultPassword,
    storageWarnings,
    firstRunWizardPending,
  } = useSession();
  const preferences = usePreferences({ enabled: loggedIn });
  const updatePreferences = useUpdatePreferences();
  const settings = useSettings();
  const stats = useStats(1);
  const queryClient = useQueryClient();

  const urlParams = useMemo(
    () => new URLSearchParams(location.search),
    [location.search],
  );
  // A saved search's pinned layout lives in the address bar only while that saved search is the
  // view on screen — never in `/preferences` or `localStorage` — so the home link dropping the
  // query restores the account's own switch positions.
  const rawLayoutOverride = useMemo(() => layoutOverrideFrom(urlParams), [urlParams]);
  // Guests have no reading progress, so a pinned "hide read" never applies to them (the server
  // ignores it as well); drop it before it can reach the search or the next navigation.
  const layoutOverride = useMemo(() => {
    if (loggedIn || rawLayoutOverride.hide_read === undefined) return rawLayoutOverride;
    const next = { ...rawLayoutOverride };
    delete next.hide_read;
    return next;
  }, [loggedIn, rawLayoutOverride]);

  const [filterInputOverride, setFilterInputOverride] = useState<string | null>(
    null,
  );
  const appliedFilter = appliedFilterFrom(urlParams);
  const filterInput = filterInputOverride ?? appliedFilter;
  // The address bar is the truth once a navigation lands (the home link, back/forward, a tag link):
  // a draft typed for the previous query must not stay in the box after a different query applies.
  const previousAppliedFilter = useRef(appliedFilter);
  useEffect(() => {
    if (previousAppliedFilter.current === appliedFilter) return;
    previousAppliedFilter.current = appliedFilter;
    setFilterInputOverride(null);
  }, [appliedFilter]);
  useDocumentTitle(appliedFilter || undefined);

  function buildSearch(overrides: {
    page?: number;
    sortby?: string;
    order?: "asc" | "desc";
    appliedFilter?: string;
    selectedCategory?: string;
    layoutOverride?: LibraryLayoutOverride | null;
  }): string {
    const nextPage = overrides.page ?? page;
    const nextSortby = overrides.sortby ?? sortby;
    const nextOrder = effectiveSortDir(nextSortby, overrides.order ?? order);
    const nextFilter = overrides.appliedFilter ?? appliedFilter;
    const nextCategory = overrides.selectedCategory ?? selectedCategory;
    const nextLayout =
      overrides.layoutOverride !== undefined ? overrides.layoutOverride : layoutOverride;
    const params = new URLSearchParams();
    if (nextPage !== 0) params.set("p", String(nextPage + 1));
    // A sort that is the browser default is normally left out so the address bar stays tidy. It
    // must still be spelled out when the page already carries one (so paging keeps it) or when a
    // saved search pins it and the account's own sort differs — that pin is not saved anywhere.
    const savedSort = preferences.data?.library_sortby ?? DEFAULT_INDEX_SORT;
    const savedOrder = preferences.data?.library_sortdir ?? DEFAULT_INDEX_ORDER;
    if (
      nextSortby !== DEFAULT_INDEX_SORT ||
      urlParams.has("sort") ||
      nextSortby !== savedSort
    ) {
      params.set("sort", nextSortby);
    }
    if (
      nextOrder !== DEFAULT_INDEX_ORDER ||
      urlParams.has("sortdir") ||
      nextOrder !== savedOrder
    ) {
      params.set("sortdir", nextOrder);
    }
    if (nextFilter) params.set("q", nextFilter);
    if (nextCategory) params.set("c", nextCategory);
    writeLayoutOverride(params, nextLayout);
    return params.toString();
  }

  const selectedCategory = urlParams.get("c") ?? "";
  const [autocompleteOpen, setAutocompleteOpen] = useState(false);

  const requestedSortby = sortbyFrom(urlParams, preferences.data?.library_sortby);
  // The last-read orders describe the account's progress, which a guest does not have.
  const guestReadSort =
    !loggedIn && (requestedSortby === "lastread" || requestedSortby === "lastread_all");
  const sortby = guestReadSort ? DEFAULT_INDEX_SORT : requestedSortby;
  const order = guestReadSort
    ? DEFAULT_INDEX_ORDER
    : orderFrom(urlParams, preferences.data?.library_sortdir);
  // Every field being changed must go through a single call, since `buildSearch()` reads
  // un-overridden fields from stale closure values — two separate calls would clobber each other.
  /** The account's recent searches, from the server so one account has one history rather than one
   *  per browser — and so the server can relate them to the current input with the engine's own
   *  equivalence rules (`くろ` must still offer a stored `クロガネ`). */
  const migratedHistory = useRef(false);
  const rememberSearchMutation = useRememberSearch();
  const forgetSearchMutation = useForgetSearch();

  // One-time lift of the history this browser accumulated while it lived in `localStorage`, oldest
  // first so the newest ends up on top. The key is only cleared once every write succeeded, so a
  // failure (or a re-run) cannot lose the entries.
  useEffect(() => {
    if (!loggedIn || migratedHistory.current) return;
    let stored: string[] = [];
    try {
      const parsed: unknown = JSON.parse(localStorage.getItem(RECENT_SEARCHES_KEY) ?? "[]");
      stored = Array.isArray(parsed) ? parsed.filter((v): v is string => typeof v === "string") : [];
    } catch {
      stored = [];
    }
    if (stored.length === 0) return;
    migratedHistory.current = true;
    void (async () => {
      for (const entry of [...stored].reverse()) {
        try {
          await sendJson("POST", "/search/history", { filter: entry });
        } catch {
          migratedHistory.current = false;
          return;
        }
      }
      localStorage.removeItem(RECENT_SEARCHES_KEY);
    })();
  }, [loggedIn]);

  function rememberSearch(filter: string) {
    if (filter.trim()) rememberSearchMutation.mutate(filter.trim());
  }

  /** Drops one entry — what the panel's `Ctrl+Delete` calls on the highlighted history row. No
   *  confirmation: the row disappears from the server history and the toast names what went, which
   *  is the only feedback the interaction needs. */
  function removeRecentFilter(filter: string) {
    forgetSearchMutation.mutate(filter, {
      onSuccess: () => {
        toast({
          heading: t("library.recentSearchDeleted", { filter }) ?? undefined,
          icon: "success",
        });
      },
    });
  }

  function navigateSearch(overrides: {
    page?: number;
    sortby?: string;
    order?: "asc" | "desc";
    appliedFilter?: string;
    selectedCategory?: string;
    layoutOverride?: LibraryLayoutOverride | null;
    /** `false` for a sort a saved search pins for this view only — it must not overwrite the
     *  account's saved sort or this browser's cache. */
    persistSort?: boolean;
  }) {
    const nextSortby = overrides.sortby ?? sortby;
    // Switching fields resets to that field's own natural direction: relevance has no reverse,
    // dates are newest-first, title/tag namespaces are A→Z.
    const nextOrder = nextSortDir(order, overrides.sortby, overrides.order);
    if (overrides.persistSort !== false) {
      if (overrides.sortby !== undefined) {
        localStorage.setItem(INDEX_SORT_KEY, overrides.sortby);
      }
      if (overrides.order !== undefined || overrides.sortby !== undefined) {
        localStorage.setItem(INDEX_ORDER_KEY, nextOrder);
        syncLibraryCookie();
      }
      if (
        loggedIn &&
        (overrides.sortby !== undefined || overrides.order !== undefined)
      ) {
        updatePreferences.mutate({
          library_sortby: nextSortby,
          library_sortdir: nextOrder,
        });
      }
    }
    // Only a genuinely *applied* filter is history-worthy — paging, sorting and category clicks
    // all route through here without carrying an `appliedFilter`.
    if (overrides.appliedFilter !== undefined) {
      const appliedFilter = cleanFilter(overrides.appliedFilter);
      overrides = { ...overrides, appliedFilter };
      rememberSearch(appliedFilter);
    }
    // `nextOrder` has to be handed to `buildSearch` explicitly: it re-derives the direction from
    // `overrides.order ?? order`, so leaving it out made a field switch fall back to the *previous*
    // field's direction — relevance's forced `asc` turned "Date" into oldest-first.
    navigate({ search: buildSearch({ ...overrides, order: nextOrder }) });
  }
  // The layout switches are account-scoped, like the sort above: `/preferences` is the truth and
  // `localStorage` is only this browser's cache of it, read once for the first paint (a brand-new
  // device paints the defaults for a frame, then adopts the account's answer). Guests have no
  // account to store against, so for them `localStorage` stays the only home.
  const [viewModeState, setViewModeState] = useState<"thumbnail" | "compact">(() =>
    localStorage.getItem(INDEX_VIEW_MODE_KEY) === "0" ? "compact" : "thumbnail",
  );
  const [cropThumbsState, setCropThumbsState] = useState(
    () => localStorage.getItem(CROP_THUMBS_KEY) !== "false",
  );
  const [hideCompletedState, setHideCompletedState] = useState(storedHideCompleted);
  const [groupbyTanksState, setGroupbyTanksState] = useState(storedGroupbyTanks);
  const [columnsState, setColumnsState] = useState(() => {
    const stored = localStorage.getItem(COLUMN_COUNT_KEY);
    const parsed = stored ? Number.parseInt(stored, 10) : NaN;
    return Number.isFinite(parsed) && parsed > 0
      ? parsed
      : DEFAULT_COLUMN_COUNT;
  });
  // The switches the page is showing: an address-bar pin from a saved search wins for this view,
  // otherwise the account/browser state stands.
  const viewMode = layoutOverride.mode ?? viewModeState;
  const cropThumbs = layoutOverride.crop ?? cropThumbsState;
  // Guests have no reading progress; the hidden-read switch is theirs to ignore even if this
  // browser's cache still carries the account's old value.
  const hideCompleted = loggedIn ? (layoutOverride.hide_read ?? hideCompletedState) : false;
  const groupbyTanks = layoutOverride.group_tanks ?? groupbyTanksState;
  const columns = layoutOverride.columns ?? columnsState;

  /** Writes all five switches at once: the DOM-facing state, this browser's cache, and — for an
   *  account — one `/preferences` request rather than one per switch. */
  function applyLayout(
    layout: { mode?: "thumbnail" | "compact"; columns?: number; crop?: boolean; hide_read?: boolean; group_tanks?: boolean },
    persist: boolean,
  ) {
    const fields: Partial<UserPreferences> = {}
    if (layout.mode !== undefined) {
      setViewModeState(layout.mode)
      localStorage.setItem(INDEX_VIEW_MODE_KEY, layout.mode === "compact" ? "0" : "1")
      fields.library_view_mode = layout.mode
    }
    if (layout.columns !== undefined) {
      setColumnsState(layout.columns)
      localStorage.setItem(COLUMN_COUNT_KEY, String(layout.columns))
      fields.library_columns = layout.columns
    }
    if (layout.crop !== undefined) {
      setCropThumbsState(layout.crop)
      localStorage.setItem(CROP_THUMBS_KEY, String(layout.crop))
      fields.library_crop_thumbs = layout.crop
    }
    if (layout.hide_read !== undefined) {
      setHideCompletedState(layout.hide_read)
      localStorage.setItem(HIDE_COMPLETED_KEY, String(layout.hide_read))
      fields.library_hide_completed = layout.hide_read
    }
    if (layout.group_tanks !== undefined) {
      setGroupbyTanksState(layout.group_tanks)
      localStorage.setItem(GROUP_TANKS_KEY, String(layout.group_tanks))
      fields.library_group_tanks = layout.group_tanks
    }
    if (layout.hide_read !== undefined || layout.group_tanks !== undefined) syncLibraryCookie()
    if (persist) {
      // A manual flip is the account's new default: drop the address-bar pin for whichever
      // fields the user just set so the change is visible and not masked by the saved search.
      const remaining: LibraryLayoutOverride = {};
      let changed = false;
      if (layout.mode !== undefined && layoutOverride.mode !== undefined) changed = true;
      else if (layoutOverride.mode !== undefined) remaining.mode = layoutOverride.mode;
      if (layout.columns !== undefined && layoutOverride.columns !== undefined) changed = true;
      else if (layoutOverride.columns !== undefined) remaining.columns = layoutOverride.columns;
      if (layout.crop !== undefined && layoutOverride.crop !== undefined) changed = true;
      else if (layoutOverride.crop !== undefined) remaining.crop = layoutOverride.crop;
      if (layout.hide_read !== undefined && layoutOverride.hide_read !== undefined) changed = true;
      else if (layoutOverride.hide_read !== undefined) remaining.hide_read = layoutOverride.hide_read;
      if (layout.group_tanks !== undefined && layoutOverride.group_tanks !== undefined) changed = true;
      else if (layoutOverride.group_tanks !== undefined) {
        remaining.group_tanks = layoutOverride.group_tanks;
      }
      if (changed) {
        const params = new URLSearchParams(location.search);
        writeLayoutOverride(params, remaining);
        navigate({ search: params.toString() }, { replace: true });
      }
    }
    if (persist && loggedIn && Object.keys(fields).length > 0) updatePreferences.mutate(fields)
  }

  function setViewMode(v: "thumbnail" | "compact") {
    applyLayout({ mode: v }, true)
  }
  function setCropThumbs(v: boolean) {
    applyLayout({ crop: v }, true)
  }
  function setHideCompleted(v: boolean) {
    applyLayout({ hide_read: v }, true)
  }
  function setGroupbyTanks(v: boolean) {
    applyLayout({ group_tanks: v }, true)
  }
  const setColumns = (value: number) => {
    applyLayout({ columns: value }, true)
  }

  // Adopt the account's layout the first time `/preferences` answers. Once only: a later refetch
  // must not undo a switch the user has just flipped (that switch already persisted itself).
  const adoptedLayout = useRef(false)
  const accountLayout = preferences.data
  useEffect(() => {
    if (adoptedLayout.current || !loggedIn || !accountLayout) return
    adoptedLayout.current = true
    applyLayout(
      {
        mode: accountLayout.library_view_mode === "compact" ? "compact" : "thumbnail",
        columns: accountLayout.library_columns,
        crop: accountLayout.library_crop_thumbs,
        hide_read: accountLayout.library_hide_completed,
        group_tanks: accountLayout.library_group_tanks,
      },
      false,
    )
    // Deliberately keyed on the account answer alone: the effect runs once and then stops.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loggedIn, accountLayout])
  const page = pageFrom(urlParams);
  const [multiSelect, setMultiSelect] = useState(false);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  // Set once the reader has arranged the selection by hand (a drawer drag or the drawer's sort
  // buttons): a later pick is then appended rather than spliced in at its result position, which
  // would break the arrangement it lands in the middle of.
  const orderedByHand = useRef(false);
  // A new search or category is a different set of results: picks left over from the old one would
  // be acted on unseen, so they are dropped (selection mode stays on, as with Ctrl+-). Paging and
  // re-sorting keep them. Reset while rendering, React's pattern for state that follows a value.
  const resultsKey = `${appliedFilter}\u0000${selectedCategory}`;
  const [selectionResultsKey, setSelectionResultsKey] = useState(resultsKey);
  if (selectionResultsKey !== resultsKey) {
    setSelectionResultsKey(resultsKey);
    if (multiSelect) {
      orderedByHand.current = false;
      setSelectedIds([]);
    }
  }
  // The archive last toggled, where a Shift-click range starts — only within the results it was
  // toggled in.
  const selectionAnchor = useRef<{ id: string; results: string } | null>(null);
  // Where each archive seen on a page sits in the results, so a new pick joins the selection in
  // result order rather than click order. Pages are learnt as they are picked from; a new search,
  // category or sort starts over.
  const resultRanks = useRef<{ key: string; ranks: Map<string, number> }>({ key: "", ranks: new Map() });
  const arrange = (prev: string[], next: string[], ranks: Map<string, number>) =>
    (orderedByHand.current ? appendByRank : placeByRank)(prev, next, ranks);
  // The "select everything the filter matches" walk can take several requests on a big library.
  const [selectingAllResults, setSelectingAllResults] = useState(false);
  const [sortingSelection, setSortingSelection] = useState(false);
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<{
    id: string;
    isTank: boolean;
  } | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const setArchiveReadState = useSetArchiveReadState();
  function handleSetReadState(archiveId: string, state: ArchiveReadState) {
    setArchiveReadState.mutate({ id: archiveId, state });
  }

  useEffect(() => {
    if (
      usingDefaultPassword &&
      // Suppressed while the first-run wizard is still pending: the wizard's password step says
      // the same thing, at more length, and `FirstRunWizardGate` is about to navigate this page
      // away — the toast would otherwise appear over (and outlive) that navigation.
      !firstRunWizardPending &&
      !defaultPasswordToastShownThisPageLoad
    ) {
      defaultPasswordToastShownThisPageLoad = true;
      toast({
        heading: t("hooks.youReUsingTheDefault") ?? undefined,
        text: t("hooks.loginWithPasswordKamimamitaAnd") ?? undefined,
        icon: "warning",
        hideAfter: 25000,
        closeOnClick: false,
      });
    }
  }, [usingDefaultPassword, firstRunWizardPending, t]);

  useEffect(() => {
    if (storageWarnings.length === 0 || storageWarningToastShownThisPageLoad) return;
    storageWarningToastShownThisPageLoad = true;
    toast({
      heading: t("hooks.storageWarningHeading") ?? undefined,
      text: storageWarnings.map((warning) => t(`hooks.storageWarning.${warning}`)).join(" "),
      icon: "warning",
      hideAfter: 25000,
      closeOnClick: false,
    });
  }, [storageWarnings, t]);

  // The server ignores "hide completed" for a search about reading progress; say so once per such
  // query, so finished archives showing up does not look like the switch is broken.
  const progressNoticeShownFor = useRef<string | null>(null);
  useEffect(() => {
    if (!hideCompleted || !asksAboutProgress(appliedFilter)) return;
    if (progressNoticeShownFor.current === appliedFilter) return;
    progressNoticeShownFor.current = appliedFilter;
    toast({
      text: t("library.hideCompletedIgnoredForProgress") ?? undefined,
      icon: "info",
      hideAfter: 4000,
      toastId: "hide-completed-ignored",
    });
  }, [hideCompleted, appliedFilter, t]);

  useEffect(() => {
    const seenKey = "seenContextMenuTutorial";
    if (localStorage.getItem(seenKey)) return;
    localStorage.setItem(seenKey, "1");
    toast({
      heading: t("hooks.tipRightclickAnArchiveFor") ?? undefined,
      icon: "info",
      hideAfter: 8000,
    });
  }, [t]);

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "/" && (e.target as HTMLElement)?.tagName !== "INPUT") {
        e.preventDefault();
        searchInputRef.current?.focus();
        // Focusing alone leaves the suggestion panel shut: the panel normally opens from a click
        // (openOnInputClick) or a keystroke, and this shortcut is neither.
        setAutocompleteOpen(true);
      }
      if (e.key === "Escape") {
        setContextMenu(null);
      }
    }
    return listenShortcutKeys(document, onKeyDown);
  }, []);

  const builtinFilter = builtinFilterFor(selectedCategory);
  const searchContext = librarySearchContext({
    appliedFilter,
    selectedCategory,
    hideCompleted,
    groupbyTanks,
  });
  const search = useSearch(
    librarySearchOptions({
      appliedFilter,
      selectedCategory,
      hideCompleted,
      groupbyTanks,
      sortby,
      order,
      page,
    }),
  );

  const shown = search.data?.data ?? [];
  const totalFiltered = search.data?.recordsFiltered ?? 0;
  const totalRecords = search.data?.recordsTotal ?? 0;
  const pageCount = Math.max(1, Math.ceil(totalFiltered / PAGE_SIZE));
  const rangeStart = totalFiltered === 0 ? 0 : page * PAGE_SIZE + 1;
  const rangeEnd = Math.min(totalFiltered, page * PAGE_SIZE + PAGE_SIZE);

  const sortedCategories = useMemo(
    () => sortCategories(categories.data ?? []),
    [categories.data],
  );

  // Title and phrase suggestions both need the backend for something (a title lookup, a candidate's
  // hit count), so they read a debounced copy of the input — the same 250ms pattern the tankoubon
  // editor's archive search already uses (`TankoubonEdit.tsx`). Tag completion stays instant: it's
  // computed locally off the already-fetched tag stats.
  const [debouncedFilter, setDebouncedFilter] = useState("");
  useEffect(() => {
    const timeout = setTimeout(() => setDebouncedFilter(filterInput), 250);
    return () => clearTimeout(timeout);
  }, [filterInput]);

  // The *whole* query goes to the title lookup, not just its last bare word run: `/search/suggest`
  // answers with the top matches of whatever filter it is given, so narrowing it first turned these
  // rows into "archives matching a fragment of what you typed" — they could list an archive the
  // full query excludes (`bookmark:"书签" projec` showing an archive that has no such bookmark).
  // Rows are now always genuine matches of the current query, offered as jump targets.
  // Debounced like the title lookup: the server narrows the history to the current input, and a
  // request per keystroke would be one per keystroke for a list that only changes as the reader
  // pauses anyway.
  const searchHistory = useSearchHistory(debouncedFilter, { enabled: loggedIn });
  // The account keeps 100 entries (the server's HISTORY_CAP); the panel only shows the newest few so
  // history does not push the tag/title suggestions off the screen.
  const recentSearches = (searchHistory.data?.history ?? []).slice(0, RECENT_SEARCHES_VISIBLE);

  const titleSuggest = useSearchSuggest(
    { ...searchContext, filter: [debouncedFilter, builtinFilter].filter(Boolean).join(" ") },
    6,
  );
  const phraseRows = useMemo(
    () => phraseSuggestions(debouncedFilter),
    [debouncedFilter],
  );
  const phraseCounts = useFilterCounts(
    phraseRows.map((p) => p.insertValue),
    searchContext,
  );

  /** Merged autocomplete list: existing tag completions first (unchanged, so nothing a user
   *  already relies on moves), then real archive titles, then the quoted-phrase rewrites for the
   *  bare runs in what they typed — see `lib/searchSuggestions.ts` for why those are only ever
   *  offered as rows and never applied on their own. */
  const suggestions: SearchSuggestion[] = useMemo(() => {
    const tags = tagSuggestions(filterInput, stats.data ?? [], 8);
    const titles: SearchSuggestion[] = (titleSuggest.data?.data ?? []).map((entry) => ({
      kind: "title",
      label: entry.title,
      arcid: entry.arcid,
    }));
    const phrases: SearchSuggestion[] = phraseRows.map((row) => ({
      ...row,
      count: phraseCounts.data?.[row.insertValue],
    }));
    return [...tags, ...titles, ...phrases];
  }, [filterInput, stats.data, titleSuggest.data, phraseRows, phraseCounts.data]);

  /** Appends one filter token (a quick-filter chip, or the date range the panel compiled) without
   *  closing the panel: these are meant to be stacked before the user presses Enter. */
  function insertToken(token: string) {
    setFilterInputOverride(appendToken(filterInput, token));
    searchInputRef.current?.focus();
  }

  /** A quick-filter chip's own action: insert the token when it is absent, drop it when it is
   *  already there. Same "stay open, keep composing" behaviour as {@link insertToken}, so several
   *  chips can be turned on and off before the query is run.
   *
   *  A chip whose token is a placeholder (`bookmark:"…"`) also comes back with a caret offset; it is
   *  applied on the next frame because the input's value is React state — the DOM still holds the
   *  old text until this render commits, and a selection set against the old value would land in the
   *  wrong place (or be reset to the end when the new value arrives). */
  function toggleToken(chip: QuickFilter) {
    const { filter, caret } = toggleQuickFilter(filterInput, chip);
    setFilterInputOverride(filter);
    const input = searchInputRef.current;
    input?.focus();
    if (caret !== undefined && input) {
      requestAnimationFrame(() => {
        // The element may have been replaced or the query re-edited in the meantime.
        if (input.value.length >= caret) input.setSelectionRange(caret, caret);
      });
    }
  }

  /** Runs a history row outright. Unlike {@link insertToken} (a fragment the user is still
   *  composing) and unlike a plain text edit, a recent search is a *complete* query the user
   *  already ran once — picking it should show those results immediately, which is also what
   *  clicking a history entry in an address bar does. */
  function applyRecentFilter(filter: string, category?: string, view?: SavedSearchView) {
    setFilterInputOverride(filter);
    setAutocompleteOpen(false);
    // Guests have no reading progress, so the reading-progress parts of a pinned view are dropped
    // even if an older/shared record still carries them.
    let allowedView = view;
    if (!loggedIn && view) {
      allowedView = { ...view };
      delete allowedView.hide_read;
      if (allowedView.sortby === "lastread" || allowedView.sortby === "lastread_all") {
        delete allowedView.sortby;
        delete allowedView.sortdir;
      }
    }
    // A saved search that pins a category switches to it in the same navigation; without one the
    // category the user is browsing is cleared instead — the badge stands for the saved query
    // itself, not for whatever filter happened to be on screen. Pinned layout and sort fields ride
    // in the address bar (from `view`) and are not written to the account or the browser cache, so
    // returning home shows the account's own switches again.
    navigateSearch({
      appliedFilter: filter,
      page: 0,
      selectedCategory: category ?? "",
      sortby: allowedView?.sortby,
      order: allowedView?.sortdir,
      layoutOverride: allowedView ?? null,
      persistSort: false,
    });
  }

  /** Applies one autocomplete row. A title row is an archive the input already matches, so it
   *  opens that archive instead of editing the filter; every other row replaces exactly the span it
   *  was built from, leaving the rest of the query (an already-quoted tag, a negation, another
   *  span's wording) untouched. Never applied automatically — only from a picked row. */
  function applySuggestion(suggestion: SearchSuggestion) {
    if (suggestion.kind === "title") {
      setAutocompleteOpen(false);
      navigate(routes.reader(suggestion.arcid));
      return;
    }
    // A phrase row is built from the *debounced* input (its hit count needs a request), so its
    // range can be a keystroke or two behind what is on screen — recompute it against the live
    // input rather than splicing at a stale offset. Matching on `insertValue` keeps this to the
    // same row the user actually clicked.
    const target =
      suggestion.kind === "phrase"
        ? (phraseSuggestions(filterInput).find(
            (row) => row.insertValue === suggestion.insertValue,
          ) ?? suggestion)
        : suggestion;
    const { start, end } = target.replaceRange;
    setFilterInputOverride(
      `${filterInput.slice(0, start)}${target.insertValue}${filterInput.slice(end)}`,
    );
    setAutocompleteOpen(false);
    searchInputRef.current?.focus();
  }

  function toggleCategory(id: string) {
    navigateSearch({
      selectedCategory: selectedCategory === id ? "" : id,
      page: 0,
    });
  }

  /** The result places known so far, with this page's added. */
  function currentRanks(): Map<string, number> {
    const key = `${resultsKey}\u0000${sortby}\u0000${order}`;
    if (resultRanks.current.key !== key) resultRanks.current = { key, ranks: new Map() };
    const { ranks } = resultRanks.current;
    shown.forEach((a, i) => ranks.set(a.arcid, page * PAGE_SIZE + i));
    return ranks;
  }

  /** `range`: Shift was held — everything between the last toggled archive on this page and `id`
   *  follows `id`'s new state. */
  function toggleSelected(id: string, range = false) {
    const pageOrder = shown.map((a) => a.arcid);
    const last = selectionAnchor.current;
    const anchor = range && last?.results === resultsKey ? last.id : null;
    const ranks = currentRanks();
    setSelectedIds((prev) => arrange(prev, selectRange(prev, pageOrder, anchor, id), ranks));
    selectionAnchor.current = { id, results: resultsKey };
  }

  function invertSelectionOnPage() {
    const ranks = currentRanks();
    setSelectedIds((prev) => arrange(prev, invertPage(prev, shown.map((a) => a.arcid)), ranks));
  }

  function selectAllOnPage() {
    const ranks = currentRanks();
    setSelectedIds((prev) => {
      const additions = shown
        .map((a) => a.arcid)
        .filter((id) => !prev.includes(id));
      return arrange(prev, [...prev, ...additions], ranks);
    });
  }

  /** Selects every archive the current filter matches, not just the 100 on screen. Walks the pages
   * through `fetchFilteredIds`. */
  async function selectAllResults() {
    if (selectingAllResults || (search.data?.recordsFiltered ?? 0) === 0) return;
    setSelectingAllResults(true);
    try {
      const ids = await fetchFilteredIds();
      if (ids.length > 0) {
        orderedByHand.current = false;
        setSelectedIds(ids);
      }
    } finally {
      setSelectingAllResults(false);
    }
  }

  /** A rectangle drag's result (`MarqueeArea`): add what it covered to the selection, or take it
   *  away for Ctrl/⌘. Added archives go in result order unless the user has dragged them by hand. */
  function selectArchives(ids: string[], mode: "add" | "remove" = "add") {
    const ranks = currentRanks();
    selectionAnchor.current = ids.length > 0 ? { id: ids[ids.length - 1], results: resultsKey } : null;
    const append = orderedByHand.current;
    if (mode === "remove") {
      const drop = new Set(ids);
      setSelectedIds((prev) => {
        const kept = prev.filter((id) => !drop.has(id));
        return append ? kept : placeByRank([], kept, ranks);
      });
      return;
    }
    setSelectedIds((prev) => {
      const fresh = ids.filter((id) => !prev.includes(id));
      if (fresh.length === 0) return prev;
      return (append ? appendByRank : placeByRank)(prev, [...prev, ...fresh], ranks);
    });
  }

  function clearSelection() {
    orderedByHand.current = false;
    setSelectedIds([]);
    selectionAnchor.current = null;
  }

  /** The drawer's own drag: keeps the order it produces, and from then on appends new picks. */
  function reorderSelectedIds(ids: string[]) {
    orderedByHand.current = true;
    setSelectedIds(ids);
  }

  async function handleToggleMultiSelect() {
    if (multiSelect && selectedIds.length > 0) {
      if (!(await confirmDialog(t("hooks.youHaveAnActiveSelection") ?? ""))) {
        return;
      }
    }
    setMultiSelect((v) => !v);
    clearSelection();
  }

  /** Every id the current filter matches, in the given order. `/search` pages by a fixed `pagesize`
   *  (100 by default) and returns no id-only projection, so this walks the pages it already knows
   *  the count of rather than adding another endpoint. */
  async function fetchFilteredIds(
    overrides?: { sortby?: string; order?: "asc" | "desc" },
  ): Promise<string[]> {
    const total = search.data?.recordsFiltered ?? 0;
    if (total === 0) return [];
    const options = {
      sortby: overrides?.sortby ?? sortby,
      order: overrides?.order ?? effectiveSortDir(sortby, order),
      ...searchContext,
    };
    const ids: string[] = [];
    let start = 0;
    while (ids.length < total) {
      const params = new URLSearchParams();
      if (options.filter) params.set("filter", options.filter)
      if (options.category) params.set("category", options.category)
      if (options.sortby) params.set("sortby", options.sortby)
      if (options.order) params.set("order", options.order)
      if (searchContext.newonly) params.set("newonly", "true")
      if (searchContext.untaggedonly) params.set("untaggedonly", "true")
      if (searchContext.tankonly) params.set("tankonly", "true")
      if (searchContext.hidecompleted) params.set("hidecompleted", "true")
      if (options.groupbyTanks === false) params.set("groupby_tanks", "false")
      params.set("start", String(start))
      const page = await fetchJson<{ data?: { arcid: string }[] }>(`/search?${params.toString()}`)
        .catch(() => null)
      const rows = page?.data ?? []
      if (rows.length === 0) break
      for (const row of rows) ids.push(row.arcid)
      start += rows.length
    }
    return ids;
  }

  /** Orders the current selection server-side instead of by hand — a selection gathered from every
   *  result can be thousands of entries, which no one drags through. Ids the current filter does not
   *  return (the selection survives searches) keep their relative order at the end. */
  async function sortSelection(mode: "title" | "date_added" | "reverse") {
    if (sortingSelection) return;
    orderedByHand.current = true;
    if (mode === "reverse") {
      setSelectedIds((prev) => [...prev].reverse());
      return;
    }
    setSortingSelection(true);
    try {
      const ordered = await fetchFilteredIds({
        sortby: mode,
        order: mode === "date_added" ? "desc" : "asc",
      });
      const rank = new Map(ordered.map((id, index) => [id, index]));
      setSelectedIds((prev) => {
        const matched = prev
          .filter((id) => rank.has(id))
          .sort((a, b) => (rank.get(a) ?? 0) - (rank.get(b) ?? 0));
        const unmatched = prev.filter((id) => !rank.has(id));
        return [...matched, ...unmatched];
      });
    } finally {
      setSortingSelection(false);
    }
  }

  const selectedTankIds = selectedIds.filter(isTankoubonId);
  // Something has to be merged: at least one archive, joined to a Tankoubon or to another archive.
  const canMerge =
    selectedTankIds.length < 2 &&
    selectedIds.length >= 2 &&
    selectedIds.length > selectedTankIds.length;

  async function mergeSelectionIntoTankoubon() {
    if (!canMerge) return;
    try {
      if (selectedTankIds.length === 1) {
        const targetTank = selectedTankIds[0];
        const archiveIds = selectedIds.filter((id) => id !== targetTank);
        // Read the members fresh: the cached list is one page and may not hold this Tankoubon,
        // and sending only the new archives would replace its members instead of adding to them.
        const current = await fetch(`/api/tankoubons/${targetTank}`);
        if (!current.ok) throw new Error(await current.text());
        const existing = ((await current.json()) as { archives: string[] }).archives;
        const merged = [...existing, ...archiveIds.filter((id) => !existing.includes(id))];
        const response = await fetch(`/api/tankoubons/${targetTank}`, {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ archives: merged }),
        });
        if (!response.ok) throw new Error(await response.text());
        invalidateLibraryData(queryClient);
        postDataChange({ changed: [targetTank, ...archiveIds] });
        clearSelection();
        navigate(routes.tankoubonEdit(targetTank));
        return;
      }
      // No name prompt: a placeholder in the UI language, since the edit page it lands on is
      // where the real name (or the AI rename) goes.
      const result = await createTankoubonFrom(
        selectedIds,
        t("library.mergedTankoubonName", { count: selectedIds.length }) ?? "",
        null,
      );
      invalidateLibraryData(queryClient);
      postDataChange({ changed: [result.id, ...selectedIds] });
      clearSelection();
      navigate(routes.tankoubonEdit(result.id));
    } catch {
      toast({
        heading: t("hooks.errorCreatingTankoubon") ?? undefined,
        icon: "error",
      });
    }
  }

  async function toggleArchiveCategory(
    categoryId: string,
    archiveId: string,
    currentlyIn: boolean,
  ) {
    await fetch(`/api/categories/${categoryId}/${archiveId}`, {
      method: currentlyIn ? "DELETE" : "PUT",
    });
    await categories.refetch();
  }

  async function updateRating(
    archiveId: string,
    isTank: boolean,
    rating: string | null,
  ) {
    const endpoint = isTank
      ? `/api/tankoubons/${archiveId}`
      : `/api/archives/${archiveId}/metadata`;
    const current =
      shown.find((a) => a.arcid === archiveId) ??
      (contextMenu?.archive.arcid === archiveId ? contextMenu.archive : undefined);
    const tagsByNamespace = splitTagsByNamespace(current?.tags ?? "");
    if (rating === null) delete tagsByNamespace.rating;
    else tagsByNamespace.rating = [rating];
    const newTags = buildTagList(tagsByNamespace).join(", ");
    // Shown before the save: every list holding the archive (grid, carousels) and the open menu.
    queryClient.setQueriesData<SearchResponse>(
      { predicate: (query) => query.queryKey[0] === "search" },
      (old) =>
        old?.data?.some((a) => a.arcid === archiveId)
          ? { ...old, data: old.data.map((a) => (a.arcid === archiveId ? { ...a, tags: newTags } : a)) }
          : old,
    );
    setContextMenu((menu) =>
      menu?.archive.arcid === archiveId ? { ...menu, archive: { ...menu.archive, tags: newTags } } : menu,
    );
    try {
      if (isTank) {
        // `PUT /api/tankoubons/{id}` expects `tags` nested under `metadata` — a bare top-level
        // `{ tags }` deserializes as valid with `metadata: None` and silently no-ops instead of erroring.
        await fetch(endpoint, {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ metadata: { tags: newTags } }),
        });
      } else {
        await sendJson(
          "PUT",
          `/archives/${archiveId}/metadata?tags=${encodeURIComponent(newTags)}`,
        );
      }
    } catch (err) {
      const before = current?.tags ?? "";
      setContextMenu((menu) =>
        menu?.archive.arcid === archiveId ? { ...menu, archive: { ...menu.archive, tags: before } } : menu,
      );
      throw err;
    } finally {
      // Also after a failure, which brings the stored rating back.
      queryClient.invalidateQueries({ queryKey: ["archive", archiveId] });
      queryClient.invalidateQueries({ queryKey: ["archives"] });
      queryClient.invalidateQueries({
        predicate: (query) => query.queryKey[0] === "search",
      });
    }
  }

  /** This archive's `source:` tag, from whatever the page already holds. */
  function sourceTagOf(archiveId: string): string | undefined {
    return sourceTagFrom(shown.find((a) => a.arcid === archiveId)?.tags);
  }

  /// `blockResubscribe` defaults to blocking, which is also what doing nothing achieves: a work stays
  /// recorded as seen, so no subscription fetches it again. Only the *opposite* choice needs an
  /// action — telling the subscriptions to reconsider it.
  async function deleteArchive(
    archiveId: string,
    isTank: boolean,
    blockResubscribe = true,
    tankMode: "dissolve" | "recycle" = "dissolve",
    /** The archive's `source:` URL when the caller already has it (one not on the current page). */
    knownSource?: string,
  ): Promise<boolean> {
    // Read before the delete, since the archive's own tags are what name the source.
    const source = !isTank && !blockResubscribe ? (knownSource ?? sourceTagOf(archiveId)) : undefined;

    if (isTank) {
      const query = tankMode === "recycle" ? "?mode=recycle" : "";
      await fetch(`/api/tankoubons/${archiveId}${query}`, { method: "DELETE" });
      await tankoubons.refetch();
      await queryClient.invalidateQueries({ queryKey: ["recycle-bin"] });
      await queryClient.invalidateQueries({ queryKey: ["archives"] });
      if (tankMode === "recycle") {
        toast({ heading: t("recycleBin.movedToBin"), icon: "success" });
      }
    } else if (!(await deleteArchiveToBin({ archiveId, reconsiderSource: source, queryClient, t }))) {
      return false;
    }
    queryClient.invalidateQueries({ queryKey: ["archive", archiveId] });
    queryClient.invalidateQueries({ queryKey: ["archives"] });
    await queryClient.invalidateQueries({
      predicate: (query) => query.queryKey[0] === "search",
    });
    // Gone from the library, so gone from the selection too.
    setSelectedIds((prev) => prev.filter((id) => id !== archiveId));
    return true;
  }

  function handleContextMenu(
    e: ContextMenuTrigger,
    archive: ArchiveMetadata,
    source: "grid" | "carousel" = "grid",
  ) {
    e.preventDefault();
    // Document-relative (clientX/Y + scroll offset), not viewport-relative, so the menu scrolls
    // with the page (paired with `ArchiveContextMenu.tsx`'s `position: "absolute"`).
    setContextMenu({
      archive,
      x: e.clientX + window.scrollX,
      y: e.clientY + window.scrollY,
      source,
    });
  }

  function applyTagSearch(namespacedTag: string) {
    setFilterInputOverride(null);
    navigateSearch({ appliedFilter: namespacedTag, page: 0 });
  }

  function handleOpenArchive(id: string, fromStart = false) {
    recordSearchNavigation(
      shown.map((a) => a.arcid),
      page + 1,
      {
        filter: appliedFilter,
        category: selectedCategory,
        sortby,
        order,
        pageSize: PAGE_SIZE,
        groupbyTanks,
        hidecompleted: hideCompleted,
      },
    );
    navigate(fromStart ? routes.readerFromStart(id) : routes.reader(id));
  }

  return {
    t,
    navigate,
    location,
    info,
    categories,
    tankoubons,
    settings,
    stats,
    loggedIn,
    appliedFilter,
    selectedCategory,
    sortby,
    order,
    page,
    filterInput,
    filterInputOverride,
    setFilterInputOverride,
    autocompleteOpen,
    setAutocompleteOpen,
    navigateSearch,
    buildSearch,
    viewMode,
    applyLayout,
    setViewMode,
    cropThumbs,
    setCropThumbs,
    hideCompleted,
    setHideCompleted,
    groupbyTanks,
    setGroupbyTanks,
    columns,
    setColumns,
    multiSelect,
    search,
    shown,
    totalFiltered,
    totalRecords,
    pageCount,
    rangeStart,
    rangeEnd,
    selectedIds,
    setSelectedIds,
    reorderSelectedIds,
    selectArchives,
    toggleSelected,
    invertSelectionOnPage,
    selectAllOnPage,
    selectAllResults,
    selectingAllResults,
    sortSelection,
    sortingSelection,
    clearSelection,
    handleToggleMultiSelect,
    sortedCategories,
    suggestions,
    recentSearches,
    applySuggestion,
    insertToken,
    toggleToken,
    applyRecentFilter,
    removeRecentFilter,
    contextMenu,
    setContextMenu,
    deleteTarget,
    setDeleteTarget,
    handleSetReadState,
    toggleCategory,
    toggleArchiveCategory,
    updateRating,
    deleteArchive,
    handleContextMenu,
    applyTagSearch,
    handleOpenArchive,
    selectedTankIds,
    canMerge,
    filteredCount: search.data?.recordsFiltered ?? 0,
    mergeSelectionIntoTankoubon,
    searchInputRef,
    setArchiveReadState,
    routes,
  };
}
