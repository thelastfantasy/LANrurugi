import { useQueryClient } from "@tanstack/react-query";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { FaBookmark, FaFlag, FaListUl } from "react-icons/fa6";
import { Link, useNavigate, useParams } from "react-router-dom";

import { unreadableArchiveCode } from "@/api/apiError";
import { ApiError, fetchJson } from "@/api/client";
import { startDownload } from "@/api/download";
import {
  fetchRandomArchiveId,
  useAddBookmark,
  useArchiveMetadata,
  useArchivePages,
  useArchiveUpdates,
  useBookmarksForArchive,
  useBookmarksForTankoubon,
  useCategories,
  useClearArchiveNew,
  useDeleteTankoubon,
  useGenerateThumbnails,
  useGenerateThumbnailsForArchives,
  usePageDimensions,
  useRemoveBookmark,
  useSettings,
  useTankoubonFull,
  useUpdateProgress,
  useUpdateSettings,
  useUpdateTankoubonProgress,
} from "@/api/hooks";
import type {
  ArchiveFilesResponse,
  ArchiveMetadata,
  TankoubonFullResponse,
  TocEntry,
} from "@/api/types";
import {
  BottomSheet,
  Menu,
  MenuItem,
  MenuSeparator,
  SheetGrid,
  SheetTile,
} from "@/components/common-ui/Display";
import { Badge } from "@/components/common-ui/Display"
import { Keycap as Key } from "@/components/common-ui/Display/Keycap";
import { ModKey } from "@/components/common-ui/Display/ModKey";
import {
  IconButton,
  Slider,
  type SliderMark,
  type SliderTick,
  ToggleButtonMenu,
} from "@/components/common-ui/Form";
import { currentRating,RatingWidget } from "@/components/common-ui/Form/RatingWidget";
import { isPlainLinkClick } from "@/components/common-ui/Link"
import {
  archiveSuccessor,
  ArchiveSuccessorPage,
  ForbiddenPage,
  FormatBadge,
  NotFoundPage,
  StatusIcon,
} from "@/components/Display";
import { Footer } from "@/components/Layout";
import { confirmDialog } from "@/dialog";
import { useDocumentTitle } from "@/hooks/useDocumentTitle";
import { useHasPhysicalKeyboard } from "@/hooks/useHasPhysicalKeyboard";
import { useIsNarrowViewport } from "@/hooks/useIsNarrowViewport";
import { useLongPress } from "@/hooks/useLongPress";
import {
  clamp,
  computeNextPage,
  computeSpread,
} from "@/hooks/useReaderNavigation";
import {
  BOOKMARK_KIND,
  CLICK_ACTION,
  FIT_MODE,
  J_SCROLL_UNIT,
  K_BEHAVIOR,
  KEY_REPEAT,
  useReaderSettings,
} from "@/hooks/useReaderSettings";
import { listenShortcutKeys } from "@/hooks/useShortcutKeys";
import { useStampedPageSet } from "@/hooks/useStampedPageSet";
import { useSupportsHover } from "@/hooks/useSupportsHover";
import { useSwallowMenuDismissClick } from "@/hooks/useSwallowMenuDismissClick";
import { useSwipeToDismiss } from "@/hooks/useSwipeToDismiss";
import { useTankoubonReading } from "@/hooks/useTankoubonReading";
import { mapDuplicatePageAfterRemoval, mapTankPageAfterDuplicateBatch } from "@/lib/duplicatePageMap";
import { archiveThumbUrl, isQuickViewId } from "@/lib/quickView";
import { coalesceSends, postReadEvents, ReadTracker, visitorId } from "@/lib/readEvents";
import { routes } from "@/lib/routes";
import { getTagSearchURL } from "@/lib/tagFormat";
import { isBookExtension } from "@/lib/utils/bookFormats";
import { fileInfoText, pageFileName } from "@/lib/utils/fileInfoText";
import {
  getImageCapabilityHeader,
  IMAGE_FORMAT_SUPPORT_HEADER,
  markJxlUndecodable,
} from "@/lib/utils/imageFormatSupport";
import type { PageMeta } from "@/lib/utils/imageMeta";
import {
  fetchPageFileInfo,
  fetchPageMeta,
  type ResizedPageInfo,
} from "@/lib/utils/imageMeta";
import { isTankoubonId } from "@/lib/utils/isTankoubonId";
import { displayTocName, TOC_IDENTIFIER_TABLE_OF_CONTENTS } from "@/lib/utils/tocValidation";
import { useSession } from "@/session/SessionProvider";
import { useApplyTheme, Z_OVERLAY_ABOVE_LEGACY_MODAL } from "@/theme";
import { toast } from "@/toast";
import { TranslationOverlay } from "@/translation/components/TranslationOverlay";
// Phase 2 on-page translation (`specs/004-ocr-manga-translation`). Rendered as an overlay layer so
// the reader's own image pipeline below is untouched — with translation off, this renders nothing.
import { invalidateCachedPage } from "@/translation/localCache";
import { TRANSLATION_TARGET_LANGUAGES } from "@/translation/settings";
import { useTranslationSettings } from "@/translation/useTranslationSettings";

import {
  ArchiveOverviewOverlay,
  type DuplicatePagesReplacement,
  type PinnedPage,
} from "./ArchiveOverviewOverlay";
import { BookmarkButton, BookmarkNameSheet } from "./BookmarkButton";
import {
  type ArchiveNavState,
  resolveAdjacentArchive,
  setupArchiveNavigation,
} from "./crossArchiveNav";
import {
  type FitAction,
  FitMenuButton,
  readStoredFitAction,
  storeFitAction,
} from "./FitMenuButton";
import { MarkerLayer } from "./MarkerLayer";
import { MarksPanel } from "./MarksPanel";
import { QuickViewBar } from "./QuickViewBar";
import { ReaderMagnifier } from "./ReaderMagnifier";
import { ReaderSkeleton } from "./ReaderSkeleton";
import { SettingsOverlay } from "./SettingsOverlay";
import { TankoubonSplitModal } from "./TankoubonSplitModal";
import { TitleLockIcon } from "./TitleLockIcon";
import { UnreadableArchivePage } from "./UnreadableArchivePage";

// Loaded only when someone shares, keeping the share dialog out of the reader chunk.
const ShareDialog = lazy(() => import("@/share/ShareDialog").then((m) => ({ default: m.ShareDialog })));

// Port of legacy's reader page (`reader.html.tt2` + `reader.js`) — real DOM structure
// (`#i1`-`#i7`) and CSS classnames from `/legacy/lrr.css`, not Tailwind.

/** Uniform icon size (rem, not em) for every paginator nav link. */
const PAGINATOR_ICON_FONT_SIZE = "1.75rem";

/** Device-derived short-edge cap for the full WebP. Uses DPR and viewport width so a phone can ask
 * for a sharper full image now that tiny handles the first paint, while still bounding the server
 * encode size. Values are clamped server-side too. */
function readerFullShortEdge(): number {
  if (typeof window === "undefined") return 960;
  const dpr = window.devicePixelRatio || 1;
  // Use the larger of viewport-derived and screen-reported width. On some Android Firefox
  // configurations `devicePixelRatio` is reported as 1 while `screen.width` still carries the real
  // physical width; max() avoids falling back to the old 960 default in that case.
  const viewportWidth = window.innerWidth || 0;
  const physicalFromViewport = Math.round(viewportWidth * dpr);
  const physicalFromScreen = Math.max(window.screen.width || 0, window.screen.availWidth || 0);
  const physical = Math.max(physicalFromViewport, physicalFromScreen);
  return Math.max(960, Math.min(1440, physical || 960));
}
/** Whole KB the server says it will send for an already-converted page, if it said so. */
function servedInfoKb(info: ResizedPageInfo | null | undefined): number | undefined {
  if (!info?.servedBytes) return undefined;
  return Math.floor(info.servedBytes / 1024);
}

/** `.pagecount`'s font-size, scaled up alongside the paginator icons above. */
const PAGINATOR_PAGECOUNT_FONT_SIZE = "1.25rem";
/** Matches `toast.tsx`'s own `AUTO_CLOSE_TIME.info` default. */
const TOAST_DURATION_MS = 5000;

/** Reader diagnostics. A shortcut that quietly does nothing (a `j` that fails to scroll, a click
 * that turns instead of scrolling) leaves no trace otherwise, and reproducing it on a phone means
 * reading this in the remote console. `console.debug` stays behind devtools' verbose level, and
 * `localStorage.readerDebug = "0"` silences it entirely. */
function readerDebugEnabled(): boolean {
  try {
    return localStorage.getItem("readerDebug") !== "0";
  } catch {
    return false;
  }
}

function readerLog(kind: string, data: Record<string, unknown>): void {
  if (!readerDebugEnabled()) return;
  // eslint-disable-next-line no-console -- these lines are the whole point of the switch above.
  console.debug(`[reader] ${kind}`, data);
}

/** How long a `j`/`k` step counts as the committed scroll position. Covers the smooth animation
 * (a few hundred ms) plus a generous margin for a lagging frame clock. */
const SCROLL_INTENT_MS = 900;

/** The sequential key mode: presses waiting at most, one step's animation, and the pause after a
 * page turn before the next press measures the new page. */
const STEP_QUEUE_LIMIT = 10;
const SEQUENTIAL_STEP_MS = 140;
const TURN_SETTLE_TIMEOUT_MS = 2000;

/**
 * The box an infinite-scroll page of `dim` will occupy once loaded, for its `<img>` before then.
 * A loaded page is `width: auto; max-width: 100%` (legacy's `.reader-image`), i.e. its natural width
 * capped by the column and, in fit-height, by the height cap times its ratio — an image with no
 * bytes yet has no natural width, so that cap is spelled out here. `auto` in the ratio lets the
 * image's own ratio win as soon as it is known, so a wrong estimate never stretches the pixels.
 */
function infinitePlaceholderBox(
  dim: { width: number; height: number },
  imageStyle: React.CSSProperties,
): React.CSSProperties {
  const ratio = dim.width / dim.height;
  const caps = ["100%", `${dim.width}px`];
  if (imageStyle.maxHeight !== undefined) caps.push(`calc(${imageStyle.maxHeight} * ${ratio})`);
  return {
    aspectRatio: `auto ${dim.width} / ${dim.height}`,
    // The skeleton's `min-height` is only for a page of unknown size.
    minHeight: 0,
    ...(imageStyle.width === undefined ? { width: `min(${caps.join(", ")})` } : {}),
  };
}

/** Scrolls the window to `top` over `SEQUENTIAL_STEP_MS` (ease-out), resolving when it gets there —
 * or as soon as `cancelled()` says the reader took over, leaving the scroll where it is. A native
 * smooth scroll cannot be awaited, and its length is the browser's to pick. */
function animateScrollTo(top: number, cancelled: () => boolean): Promise<void> {
  return new Promise((resolve) => {
    const start = window.scrollY;
    const distance = top - start;
    if (Math.abs(distance) < 1) {
      resolve();
      return;
    }
    const startedAt = performance.now();
    const frame = (now: number) => {
      if (cancelled()) {
        resolve();
        return;
      }
      const progress = Math.min(1, (now - startedAt) / SEQUENTIAL_STEP_MS);
      window.scrollTo(0, start + distance * (1 - (1 - progress) ** 3));
      if (progress < 1) requestAnimationFrame(frame);
      else resolve();
    };
    requestAnimationFrame(frame);
  });
}

/** Resolves on the first frame `ready()` holds, or after `timeoutMs` regardless — the timer too,
 * since a background tab stops running animation frames. */
function waitFor(ready: () => boolean, timeoutMs: number): Promise<void> {
  return new Promise((resolve) => {
    let done = false;
    const finish = () => {
      done = true;
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(finish, timeoutMs);
    const frame = () => {
      if (done) return;
      if (ready()) finish();
      else requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);
  });
}

/** `performance.now()` through a helper: the steps below only ever run from input handlers, but a
 * bare call inside the component body reads as render-time impurity to the hooks lint. */
function nowMs(): number {
  return performance.now();
}

/** Infinite scroll: how far to scroll so a page sits where the reader expects it — centred when it
 * fits the viewport, top edge at the top when it is taller. */
function infiniteAlignOffset(rect: DOMRect): number {
  return rect.height > window.innerHeight
    ? rect.top
    : rect.top + rect.height / 2 - window.innerHeight / 2;
}

/** Infinite scroll: the page under the viewport centre, or `null` between pages. */
function infinitePageAtCentre(): number | null {
  const mid = window.innerHeight / 2;
  for (const el of document.querySelectorAll<HTMLElement>("img[data-page]")) {
    const rect = el.getBoundingClientRect();
    if (rect.top <= mid && rect.bottom >= mid) return Number(el.dataset.page);
  }
  return null;
}

/** Where the viewport sits now, for the diagnostics above and for the edge test `j`/`k` share. */
function scrollPosition() {
  return {
    y: Math.round(window.scrollY),
    max: Math.round(document.documentElement.scrollHeight - window.innerHeight),
    viewport: Math.round(window.innerHeight),
  };
}
/** The preview sweep moves at a constant speed; the clamp keeps tiny and poster-sized pages sane. */
const WIPE_SPEED_PX_PER_MS = 1.6;
const WIPE_MIN_MS = 200;
const WIPE_MAX_MS = 760;

function wipeDuration(renderedHeight: number): number {
  if (!Number.isFinite(renderedHeight) || renderedHeight <= 0) return WIPE_MIN_MS;
  return Math.min(WIPE_MAX_MS, Math.max(WIPE_MIN_MS, Math.round(renderedHeight / WIPE_SPEED_PX_PER_MS)));
}

type OverlayKind =
  | "archive"
  | "settings"
  | "help"
  | "chapters"
  | "goto"
  | "marks"
  | null;

interface WakeLockSentinelLike {
  release(): Promise<void>;
  addEventListener(type: "release", listener: () => void): void;
}

/** TanStack Query key for a reader's recommendation shortlist — prefetched ahead of time so the
 * boundary panel opens with data already cached (LLM rerank takes seconds). */
const RECS_QUERY_KEY = (id: string) => ["reader-recommendations", id] as const;

/** Keep a prefetched shortlist for an hour. TanStack's default is 5 minutes of inactivity, which a
 * single long read already exceeds — the prefetch would be collected mid-read and the boundary
 * panel would re-ask the server (a model call when the cache digest has moved on). */
const RECS_GC_MS = 60 * 60 * 1000;

/** Fixed 16x16 square badge chip on recommendation-card thumbnails, neutral dark overlay chrome. */
const badgeChipStyle: React.CSSProperties = {
  width: 16,
  height: 16,
  display: "inline-flex",
  alignItems: "center",
  justifyContent: "center",
  fontSize: 11,
  lineHeight: 1,
  background: "rgba(0,0,0,0.55)",
  color: "#fff",
  borderRadius: 4,
};

/** Whether reading progress for this session belongs in `localStorage` (`${archiveId}-reader`)
 * rather than the server: not logged in at all, or `localprogress` is on but this isn't a real
 * authenticated+`authprogress` session. Shared by both the write side (below) and the read side
 * (`currentPage`'s own initial-value fallback) so they can't drift apart on the condition. */
function usesLocalReaderProgress(
  loggedIn: boolean,
  settings: { localprogress?: boolean; authprogress?: boolean } | undefined,
): boolean {
  return !loggedIn || (!!settings?.localprogress && !(settings?.authprogress && loggedIn));
}

/** Inline key-cap styling for the help panel's keyboard shortcuts. */

/** Looping demo of a two-finger swipe, drawn inline: `up` enters fullscreen, `down` leaves it. */
function TouchSwipeDemo({ direction }: { direction: "up" | "down" }) {
  return (
    <svg
      className={`reader-touch-gesture is-${direction}`}
      viewBox="0 0 64 48"
      role="img"
      aria-hidden="true"
      focusable="false"
    >
      <rect className="reader-touch-gesture-screen" x="14" y="5" width="44" height="42" rx="7" />
      <g className="reader-touch-gesture-corners">
        <path d="M21 16v-5h5" />
        <path d="M51 16v-5h-5" />
        <path d="M21 36v5h5" />
        <path d="M51 36v5h-5" />
      </g>
      <g className="reader-touch-gesture-fingers">
        <circle cx="31" cy="38" r="4.2" />
        <circle cx="41" cy="38" r="4.2" />
      </g>
    </svg>
  );
}

/** Looping demo of the press-and-hold that leaves headless mode on a touch screen. */
function LongPressDemo() {
  return (
    <svg
      className="reader-longpress-demo"
      viewBox="0 0 64 48"
      role="img"
      aria-hidden="true"
      focusable="false"
    >
      <rect className="reader-touch-gesture-screen" x="14" y="5" width="44" height="42" rx="7" />
      <circle className="reader-longpress-ring" cx="36" cy="28" r="8" />
      <circle className="reader-longpress-dot" cx="36" cy="28" r="4.2" />
    </svg>
  );
}

/** Looping demo of tapping the left/right side of the page, drawn inline like the gesture demo. */
function TapSidesDemo() {
  return (
    <svg
      className="reader-tap-demo"
      viewBox="0 0 64 48"
      role="img"
      aria-hidden="true"
      focusable="false"
    >
      <rect className="reader-tap-demo-page" x="24" y="6" width="16" height="36" rx="2.5" />
      <g className="reader-tap-demo-side is-left">
        <path className="reader-tap-demo-chevron" d="M12 18l-6 6 6 6" />
        <circle className="reader-tap-demo-ring" cx="15" cy="24" r="5.5" />
        <circle className="reader-tap-demo-dot" cx="15" cy="24" r="2.2" />
      </g>
      <g className="reader-tap-demo-side is-right">
        <path className="reader-tap-demo-chevron" d="M52 18l6 6-6 6" />
        <circle className="reader-tap-demo-ring" cx="49" cy="24" r="5.5" />
        <circle className="reader-tap-demo-dot" cx="49" cy="24" r="2.2" />
      </g>
    </svg>
  );
}

/** The magnifier's switch, outside the component: moving to the next archive remounts the reader
 * (`App.tsx` keys it by id) and must not turn it off; a page reload still does. */
const magnifierSession = { on: false };

/** Opens the page's raw original in a new tab without stealing focus from the reader. */
function openFullsizeInBackground(url: string | undefined) {
  if (!url) return;
  const tab = window.open(url, "_blank");
  if (tab) {
    tab.opener = null;
    tab.blur();
    window.focus();
  }
}

/** Library-wide caches stale after a duplicate-page rewrite swapped one archive for another.
 *  The replaced archive's own key is dropped rather than refetched: it no longer exists server-side,
 *  and its queries may still be observed for a tick while a Tankoubon's member list settles. */
function invalidateAfterArchiveReplacement(
  queryClient: ReturnType<typeof useQueryClient>,
  previousId: string,
  extraKeys: string[] = [],
): void {
  void queryClient.removeQueries({ queryKey: ["archive", previousId] });
  void queryClient.removeQueries({ queryKey: ["archive-pages", previousId] });
  void queryClient.removeQueries({ queryKey: ["archive-page-dimensions", previousId] });
  void queryClient.removeQueries({ queryKey: ["bookmarks", "archive", previousId] });
  void queryClient.removeQueries({ queryKey: ["stamped-pages", previousId] });
  void queryClient.removeQueries({ queryKey: ["stamps", previousId] });
  const keys = [
    "archives",
    "search",
    "search-pages",
    "search-suggest",
    "filter-counts",
    "stats",
    "stats-timeline",
    "stats-bucket",
    "stats-overview",
    "tankoubons",
    "tankoubon",
    "archive-tankoubons",
    "activity",
    "activity-facets",
    "archive-duplicate-pages",
    "bookmarks",
    "stamps",
    "stamped-pages",
    ...extraKeys,
  ];
  for (const key of keys) {
    void queryClient.invalidateQueries({ queryKey: [key] });
  }
}

/** `id` stands in for the route's `:archiveId` where the address names something else
 *  (`/quickview/<url>`). */
export function Reader({ id }: { id?: string } = {}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const routeParams = useParams<{ archiveId: string }>();
  const archiveId = id ?? routeParams.archiveId ?? null;
  useApplyTheme();

  const isTank = isTankoubonId(archiveId ?? "");
  const singleMetadata = useArchiveMetadata(isTank ? null : archiveId);
  const singlePages = useArchivePages(isTank ? null : archiveId);
  const tankReading = useTankoubonReading(isTank ? archiveId : null);
  const tankFull = useTankoubonFull(isTank ? archiveId : null);
  const metadata = isTank ? tankReading.metadata : singleMetadata;
  const pages = isTank ? tankReading.pages : singlePages;
  // Members whose pages could not be listed are skipped rather than failing the whole book, so say
  // so once: silently losing a chapter would look like the tankoubon is shorter than it is.
  const unreadableChapters = tankReading.unreadableChapters;
  const unreadableNoticeShown = useRef(false);
  useEffect(() => {
    if (unreadableChapters.length === 0 || unreadableNoticeShown.current) return;
    unreadableNoticeShown.current = true;
    toast({
      icon: "warning",
      text:
        t("reader.tankChaptersUnreadable", {
          count: unreadableChapters.length,
          names: unreadableChapters.map((c) => c.title).join("、"),
        }) ?? undefined,
    });
  }, [unreadableChapters, t]);
  // A patch that could not be read: the archive still opens, but the pages the patch contributed
  // are gone, so say so once instead of letting the book silently look shorter. The pages the
  // backend lists are the ones that vanished — markers and bookmark state on them are suppressed
  // below rather than pointing at whichever page inherited the number.
  const patchDamage = isTank ? null : (singlePages.data?.patch_damage ?? null);
  const patchDamageNoticeShown = useRef(false);
  useEffect(() => {
    if (!patchDamage || patchDamageNoticeShown.current) return;
    patchDamageNoticeShown.current = true;
    toast({
      icon: "warning",
      text:
        t(patchDamage.pending ? "reader.patchUnreadablePending" : "reader.patchUnreadable", {
          count: patchDamage.pages.length,
          sources: patchDamage.sources.map((s) => s.title || s.name).join("、"),
        }) ?? undefined,
    });
  }, [patchDamage, t]);
  // Tankoubon members report their own damaged patches; the book still reads, so say which
  // chapters lost pages rather than leaving the reader to wonder where they went.
  const tankDamagedPatches = useMemo(
    () => (isTank ? tankReading.damagedPatches : []),
    [isTank, tankReading.damagedPatches],
  );
  const tankPatchNoticeShown = useRef(false);
  useEffect(() => {
    if (tankDamagedPatches.length === 0 || tankPatchNoticeShown.current) return;
    tankPatchNoticeShown.current = true;
    toast({
      icon: "warning",
      text:
        t("reader.tankPatchUnreadable", {
          count: tankDamagedPatches.length,
          names: tankDamagedPatches.map((p) => p.title).join("、"),
        }) ?? undefined,
    });
  }, [tankDamagedPatches, t]);
  useDocumentTitle(metadata.data?.title);
  const settings = useSettings();
  const updateSettings = useUpdateSettings();
  const { isAuthenticated: sessionLoggedIn, isPending: sessionPending } = useSession();
  // 038: a quick-view gallery is not in the library, so everything that writes to an archive
  // (bookmarks, stamps, edits, sharing, progress) is offered exactly as it is to a guest: not at all.
  const quickView = isQuickViewId(archiveId);
  const loggedIn = sessionLoggedIn && !quickView;
  // Opening a reader page checks the source site (asking for the full revision chain, which fills
  // histories imported without one), so the overview (and the library card) can say which volumes
  // have a newer revision or version history. Cached for an hour, and shared with the overview
  // components.
  const updateCheckIds = isTank
    ? (tankFull.data?.result.full_data.map((m) => m.arcid) ?? [])
    : archiveId
      ? [archiveId]
      : [];
  useArchiveUpdates(updateCheckIds, loggedIn, true);
  const categories = useCategories();
  const singleBookmarks = useBookmarksForArchive(isTank || quickView ? null : archiveId);
  const tankBookmarks = useBookmarksForTankoubon(isTank ? archiveId : null);
  const bookmarks = isTank ? tankBookmarks : singleBookmarks;
  const addBookmark = useAddBookmark();
  const removeBookmark = useRemoveBookmark();
  const updateProgress = useUpdateProgress(isTank ? null : archiveId);
  const updateTankoubonProgress = useUpdateTankoubonProgress(
    isTank ? archiveId : null,
  );
  const deleteTankoubon = useDeleteTankoubon();
  const generateThumbnails = useGenerateThumbnails(
    isTank ? "" : (archiveId ?? ""),
  );
  const generateThumbnailsForArchives = useGenerateThumbnailsForArchives();
  const [storedReaderSettings, updateReaderSettings] = useReaderSettings();
  const isMobileToolbarViewport = useIsNarrowViewport("(max-width: 768px)");
  // Everything below reads the mode actually in effect; the stored preference stays untouched so
  // widening the window brings back whatever was chosen there.
  const infiniteScrollForced =
    storedReaderSettings.autoInfiniteScrollNarrow && isMobileToolbarViewport;
  const readerSettings = useMemo(
    () =>
      infiniteScrollForced
        ? { ...storedReaderSettings, infiniteScroll: true }
        : storedReaderSettings,
    [storedReaderSettings, infiniteScrollForced],
  );
  const totalPages = pages.data?.pages.length ?? 0;
  // `startPage`/`startWithOverview` are also read further down (query-string cleanup effect,
  // overlay initial state) — declared here, ahead of everything below that needs `currentPage`,
  // rather than duplicated, since JS scoping only requires the declaration precede every use, not
  // that every use sit immediately after it.
  const params = new URLSearchParams(window.location.search);
  const startPage = Number(params.get("p")) || null;
  const startWithOverview = params.get("overview") === "1";
  // Captured once: the query string is cleaned up after mount, and a later archive in the same
  // reader saves progress as usual.
  const [keepProgressFor] = useState(() =>
    params.get("keepProgress") === "1" ? archiveId : null,
  );
  const [pageOverride, setPageOverride] = useState<number | null>(startPage);
  const [replacingArchive, setReplacingArchive] = useState(false);
  const [replacementVersion, setReplacementVersion] = useState(0);
  const localReaderProgress =
    archiveId && usesLocalReaderProgress(loggedIn, settings.data)
      ? Number(localStorage.getItem(`${archiveId}-reader`))
      : 0;
  // Moved ahead of `useTranslationSettings` below specifically so the Tankoubon case (next) can
  // resolve the real archive a page belongs to synchronously, during render, rather than needing
  // an effect to sync it a render late (react-hooks' `set-state-in-effect` correctly flags that
  // pattern when the value is actually available synchronously, as it is here).
  // The saved page is read once, after everything it depends on has settled: who is logged in,
  // where progress lives, and a fresh `/metadata` rather than a cached one from an earlier visit.
  // Reading it live made the reader hop from page to page as each answer arrived, saving every
  // stop as progress on the way.
  const progressFetching = isTank ? tankFull.isFetching : singleMetadata.isFetching;
  const startSettled =
    readerSettings.ignoreProgress ||
    (!sessionPending &&
      (!loggedIn || settings.data !== undefined || settings.isError) &&
      !progressFetching &&
      metadata.data !== undefined);
  if (pageOverride === null && startSettled && totalPages > 0) {
    setPageOverride(
      clamp(
        readerSettings.ignoreProgress ? 1 : Math.max(localReaderProgress || metadata.data?.progress || 1, 1),
        1,
        totalPages,
      ),
    );
  }
  const currentPage = clamp(pageOverride ?? 1, 1, totalPages || 1);
  // The archive the currently-displayed left page actually belongs to, for scoping the translation
  // enabled switch. A single-archive read is immediate (`archiveId` already *is* the real archive).
  // Tankoubon reading resolves through `getArchiveForPage` (global page → real member archive) —
  // see `markerTarget`'s own note further down for why the route's `archiveId` itself (a tank id
  // while reading a Tankoubon) can't be used directly for translation.
  const translationArchiveId = isTank
    ? tankReading.getArchiveForPage(currentPage)?.arcId ?? null
    : quickView
      ? null
      : archiveId;
  // The chapter a page belongs to, for headless mode's bottom-left line and the phone toolbar's
  // page row. Chapters have two sources and both count: a Tankoubon's member archives, and a plain
  // archive's own ToC.
  const chapterForPage = useCallback(
    (page: number): {
      title: string;
      startPage: number;
      tocTitle?: string;
      /** Global page the innermost ToC entry itself begins on — its own "this is a chapter start"
       *  marker, which can differ from the volume's start page. */
      tocPage?: number;
    } | null => {
      if (isTank) {
        const chapter = tankReading.chapters.find(
          (c) => page >= c.startPage && page <= c.endPage,
        );
        if (!chapter) return null;
        // A tankoubon's members are its top level, but each member may have ToC entries of its
        // own — the merged ToC (member chapters + their ToC, already globalised) is what the
        // overview's chapter selector lists, so it is also the innermost name for a page. Without
        // this the headless line named only the volume and dropped every real chapter name.
        let inner: TocEntry | undefined;
        for (const candidate of metadata.data?.toc ?? []) {
          if (candidate.page > page || candidate.page < chapter.startPage) continue;
          if (candidate.synthetic) continue;
          if (!inner || candidate.page > inner.page) inner = candidate;
        }
        return {
          title: displayTocName(chapter.title, t),
          startPage: chapter.startPage,
          tocTitle: inner ? displayTocName(inner.name, t) : undefined,
          tocPage: inner?.page,
        };
      }
      // The last ToC entry at or before the page — the same "which chapter am I in" question the
      // overview's chapter selector answers. First entry wins on a shared page.
      let entry: TocEntry | undefined;
      for (const candidate of metadata.data?.toc ?? []) {
        if (candidate.page > page) continue;
        if (!entry || candidate.page > entry.page) entry = candidate;
      }
      return entry ? { title: displayTocName(entry.name, t), startPage: entry.page } : null;
    },
    [isTank, tankReading.chapters, metadata.data?.toc, t],
  );
  const currentChapter = useMemo(() => chapterForPage(currentPage), [chapterForPage, currentPage]);
  // Two different starts, two different markers: the volume (chapter) begins, and the ToC entry
  // inside it begins. They often fall on different pages, and a page can be both.
  const isChapterStart = !!currentChapter && currentPage === currentChapter.startPage;
  const isTocStart = !!currentChapter?.tocPage && currentPage === currentChapter.tocPage;
  const chapterStartFlag = isChapterStart ? (
    <FaFlag className="reader-headless-chapter-start" title={t("reader.chapterStart")} />
  ) : null;
  const tocStartFlag = isTocStart ? (
    <FaListUl className="reader-headless-chapter-toc-start" title={t("reader.tocStart")} />
  ) : null;
  // Chapters for the headless jump OSD (`t`). A Tankoubon's members are the top level and each
  // member's own ToC entries hang under it; a plain archive's ToC is a flat list.
  const chapterGroups = useMemo(() => {
    const entries = metadata.data?.toc ?? [];
    if (!isTank) {
      return entries.map((entry) => ({
        title: displayTocName(entry.name, t),
        page: entry.page,
        children: [] as { title: string; page: number }[],
      }));
    }
    const groups: {
      title: string;
      page: number;
      children: { title: string; page: number }[];
    }[] = [];
    for (const entry of entries) {
      const title = displayTocName(entry.name, t);
      const last = groups[groups.length - 1];
      if (entry.synthetic || !last) groups.push({ title, page: entry.page, children: [] });
      else last.children.push({ title, page: entry.page });
    }
    return groups;
  }, [isTank, metadata.data?.toc, t]);
  // The G scrubber's marks: page numbers at a round interval (about ten labelled) and finer marks
  // between them under the track; chapter starts as notches inside it, a video player's chapter
  // marks (the table-of-contents page reaching a little past the track).
  const scrubberTicks = useMemo((): SliderTick[] => {
    if (totalPages < 2) return [];
    const step = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 5000].find(
      (s) => totalPages / s <= 10,
    ) ?? Math.ceil(totalPages / 10);
    const minor = step >= 10 ? step / (step % 4 === 0 || step === 20 ? 4 : 5) : 0;
    const ticks: SliderTick[] = [];
    if (minor >= 1 && totalPages / minor <= 60) {
      for (let page = minor; page < totalPages; page += minor) {
        if (page % step !== 0) ticks.push({ value: page });
      }
    }
    for (let page = step; page < totalPages; page += step) {
      // Not crowding the end labels the scrubber already shows on either side.
      const nearEnd = (totalPages - page) / totalPages < 0.04;
      ticks.push({ value: page, major: true, label: nearEnd ? undefined : String(page) });
    }
    const tocPages = new Set(
      (metadata.data?.toc ?? [])
        .filter((entry) => entry.name.trim().toLowerCase() === TOC_IDENTIFIER_TABLE_OF_CONTENTS)
        .map((entry) => entry.page),
    );
    for (const group of chapterGroups) {
      for (const entry of [group, ...group.children]) {
        if (entry.page > 1) {
          ticks.push({ value: entry.page, notch: true, tall: tocPages.has(entry.page), title: entry.title });
        }
      }
    }
    return ticks;
  }, [totalPages, chapterGroups, metadata.data?.toc]);
  // Bookmarks above the G scrubber's track and stamps below it, as icons outside the track.
  const stampedPages = useStampedPageSet(quickView ? null : archiveId, isTank ? tankReading.chapters : null);
  const scrubberMarks = useMemo((): SliderMark[] => {
    const marks: SliderMark[] = (bookmarks.data ?? []).map((bookmark) => ({
      value: bookmark.page,
      icon: "fas fa-bookmark",
      title: t("reader.scrubberBookmark", { page: bookmark.page }),
    }));
    for (const page of stampedPages) {
      marks.push({ value: Number(page), icon: "fas fa-stamp", title: t("reader.scrubberStamp", { page }), below: true });
    }
    return marks;
  }, [bookmarks.data, stampedPages, t]);
  // Named bookmarks by page, for the scrubber's page preview.
  const bookmarkNameByPage = useMemo(() => {
    const names = new Map<number, string>();
    for (const bookmark of bookmarks.data ?? []) {
      if (bookmark.name) names.set(bookmark.page, bookmark.name);
    }
    return names;
  }, [bookmarks.data]);
  // The chapter a page belongs to: the last entry starting at or before it.
  const chapterOfPage = useCallback(
    (page: number) => {
      let found: string | null = null;
      let foundPage = 0;
      for (const group of chapterGroups) {
        for (const entry of [group, ...group.children]) {
          if (entry.page <= page && entry.page >= foundPage) {
            found = entry.title;
            foundPage = entry.page;
          }
        }
      }
      return found;
    },
    [chapterGroups],
  );
  // The deepest entry at or before the current page, so the OSD can mark where the reader is.
  const activeChapterPage = useMemo(() => {
    let page = -1;
    for (const group of chapterGroups) {
      if (group.page <= currentPage && group.page > page) page = group.page;
      for (const child of group.children) {
        if (child.page <= currentPage && child.page > page) page = child.page;
      }
    }
    return page;
  }, [chapterGroups, currentPage]);
  // `null` whenever translation is off, unconfigured, or the settings fetch failed — the overlay
  // renders nothing in all three cases (`specs/004-ocr-manga-translation` FR-007).
  const [translationSettings, translationScope, toggleTranslationEnabled, setTranslationTargetLanguage] =
    useTranslationSettings(translationArchiveId);

  // Bumped by `retranslatePage`: the overlay's own effect depends on it, so this re-runs that one
  // page in place instead of reloading the whole reader.
  const [translationRefreshToken, setTranslationRefreshToken] = useState(0);
  // These two `useCallback`s MUST live before any of this component's early `return`s below
  // (Rules of Hooks — every hook must run unconditionally on every render). The URLs they need
  // are only computable once `pages.data` exists, which is exactly what the early-return guards
  // wait for — so the values live in a ref, kept in sync (a plain assignment, not a hook) from
  // wherever they're actually computed further down, rather than being passed as `useCallback`
  // dependencies the way an earlier version of this code did (that version was reachable only
  // sometimes, which is what made React see a different hook count between renders and crash the
  // whole page — see the fix note near `originalLeftUrl`/`originalRightUrl` below).
  const originalPageUrlsRef = useRef<{ left?: string; right: string | null }>({
    left: undefined,
    right: null,
  });
  const loadLeftPageImage = useCallback(async () => {
    const url = originalPageUrlsRef.current.left;
    if (!url) throw new Error("left page image is not available");
    const img = new Image();
    img.decoding = "async";
    img.src = url;
    await img.decode();
    return img;
  }, []);
  const loadRightPageImage = useCallback(async () => {
    const url = originalPageUrlsRef.current.right;
    if (!url) throw new Error("right page image is not available");
    const img = new Image();
    img.decoding = "async";
    img.src = url;
    await img.decode();
    return img;
  }, []);

  const clearArchiveNew = useClearArchiveNew();
  const clearArchiveNewRef = useRef(clearArchiveNew.mutate);
  clearArchiveNewRef.current = clearArchiveNew.mutate;
  const newBadgeMode = settings.data?.newbadgemode;
  useEffect(() => {
    if (!archiveId || isTank || !newBadgeMode) return;
    if (newBadgeMode === "until_opened") clearArchiveNewRef.current(archiveId);
  }, [archiveId, isTank, newBadgeMode]);

  // Whether the next overview open scrolls to the page being read. The auto-open (a reader
  // setting / "start with overview") and Shift+Esc deliberately do not: they are a browse-from-the-
  // top gesture, while the toolbar button and plain Esc mean "show me where I am".
  const overviewAutoScroll = useRef(
    !(readerSettings.showOverlayByDefault || startWithOverview),
  );
  const [showTankSplit, setShowTankSplit] = useState(false)
  // The click that closes the browser's own context menu must not also turn the page.
  useSwallowMenuDismissClick();
  // B peeks pinned with P in the overview: hidden while it is closed, back when it reopens, dropped
  // when another archive is read.
  const [pinnedPages, setPinnedPages] = useState<PinnedPage[]>([]);
  const [pinnedFor, setPinnedFor] = useState(archiveId);
  if (pinnedFor !== archiveId) {
    setPinnedFor(archiveId);
    setPinnedPages([]);
  }
  // The shortcut sheet opened with `?` over the archive overview, which stays open beneath it.
  const [helpOverOverview, setHelpOverOverview] = useState(false);
  const [overlay, setOverlay] = useState<OverlayKind>(
    readerSettings.showOverlayByDefault || startWithOverview ? "archive" : null,
  );
  // The sheet over the overview goes with it, so reopening the overview does not bring it back.
  const [helpOwner, setHelpOwner] = useState(overlay);
  if (helpOwner !== overlay) {
    setHelpOwner(overlay);
    setHelpOverOverview(false);
  }
  // Headless only: the file line (name/size/format) normally lives in the toolbar, which headless
  // hides. Tab brings it back over the artwork's top-left corner, on demand.
  const [showHeadlessFileInfo, setShowHeadlessFileInfo] = useState(false);
  // Tab while the overview is open: every thumbnail shows its file name and chapter. Kept across
  // openings, so the overview comes back the way it was left.
  const [overviewPageLabels, setOverviewPageLabels] = useState(false);
  // The chapter OSD's own scroll container, so opening it can centre the current chapter.
  const chapterOsdRef = useRef<HTMLDivElement | null>(null);
  // The go-to OSD's page field, and the page its scrubber is being dragged to (null when idle):
  // the drag only previews; the jump happens on release.
  const gotoInputRef = useRef<HTMLInputElement | null>(null);
  const [scrubPage, setScrubPage] = useState<number | null>(null);
  // Opening the OSD should land on the chapter being read, not at the top of the list — the same
  // "bring the current item into view" behaviour the archive overview's grid has.
  useEffect(() => {
    if (overlay !== "chapters") return;
    const frame = requestAnimationFrame(() => {
      const panel = chapterOsdRef.current;
      if (!panel) return;
      const target = panel.querySelector<HTMLElement>(
        ".reader-chapter-osd-card.is-active, .reader-chapter-osd-child.is-active",
      );
      if (!target) {
        panel.scrollTop = 0;
        return;
      }
      panel.scrollTop = Math.max(
        0,
        target.offsetTop - (panel.clientHeight - target.offsetHeight) / 2,
      );
    });
    return () => cancelAnimationFrame(frame);
  }, [overlay, activeChapterPage]);

  useEffect(() => {
    if (!startPage && !startWithOverview && !keepProgressFor) return;
    const url = new URL(window.location.href);
    url.searchParams.delete("p");
    url.searchParams.delete("overview");
    url.searchParams.delete("keepProgress");
    window.history.replaceState(null, "", url);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [widespreads, setWidespreads] = useState<Record<number, boolean>>({});
  // 017: what the share dialog was opened for — the archive on screen, or the whole tankoubon.
  const [shareItem, setShareItem] = useState<{ kind: "archive" | "tankoubon"; id: string } | null>(null);
  const [pageDimensions, setPageDimensions] = useState<
    Record<number, { width: number; height: number }>
  >({});
  const [pageSizesKb, setPageSizesKb] = useState<Record<number, number>>({});
  // Bytes actually delivered for the displayed (converted) page, from the browser's own resource
  // timing — the file-info HEAD deliberately reports the original entry's size instead.
  const [servedSizesKb, setServedSizesKb] = useState<Record<number, number>>({});
  useEffect(() => {
    // Resource timing keeps 250 entries by default; a long reading session would fill it and
    // leave later pages without a served size.
    const clear = () => performance.clearResourceTimings();
    performance.addEventListener("resourcetimingbufferfull", clear);
    return () => performance.removeEventListener("resourcetimingbufferfull", clear);
  }, []);
  const [resizedPageInfo, setResizedPageInfo] = useState<
    Record<number, ResizedPageInfo | null>
  >({});


  const [markerPlacementMode, setMarkerPlacementMode] = useState(false);
  const supportsHover = useSupportsHover();
  // Touch infinite scroll: the page a long press brought the floating toolbar up on. The toolbar
  // stays until that page has scrolled completely out of view.
  const [infiniteToolbarPage, setInfiniteToolbarPage] = useState<number | null>(null);
  // Touch devices: the bookmark being renamed in its sheet. While it is open the reader holds still
  // (no toolbar auto-close, no re-pin, no page tracking): the keyboard opening resizes the viewport,
  // and reacting to that scrolled the page, moved "current page" and closed the toolbar with the
  // field in it.
  const [bookmarkNameEdit, setBookmarkNameEdit] = useState<{
    page: number;
    name: string | null;
  } | null>(null);
  const holdViewportRef = useRef(false);
  useEffect(() => {
    holdViewportRef.current = bookmarkNameEdit !== null;
  }, [bookmarkNameEdit]);
  const [moreSheetOpen, setMoreSheetOpen] = useState(false);
  const [infiniteToolbarEl, setInfiniteToolbarEl] = useState<HTMLDivElement | null>(null);
  // Shared by both toolbars, so changing the primary action in one updates the other too.
  const [fitAction, setFitAction] = useState<FitAction>(readStoredFitAction);
  /**
   * Headless reading: only the page and the fit control, everything else hidden. App-only (not one
   * of legacy's reader settings) and persisted like `fitAction`, so reopening a tab keeps the mode —
   * the control that leaves it is always on screen, so that is never a dead end.
   */
  const [headless, setHeadless] = useState(() => localStorage.getItem("readerHeadless") === "true");
  const toggleHeadless = useCallback(() => {
    setHeadless((prev) => {
      const next = !prev;
      localStorage.setItem("readerHeadless", String(next));
      return next;
    });
  }, []);
  // The one control headless leaves on screen would otherwise sit on the artwork all the time, so
  // it stays at 10% and only comes back when the pointer reaches the corner it lives in (or when
  // it is hovered/focused — CSS covers those two).
  const [headlessControlsRevealed, setHeadlessControlsRevealed] = useState(false);
  const [magnifierOn, setMagnifierOnState] = useState(() => magnifierSession.on);
  const setMagnifierOn = (on: boolean) => {
    magnifierSession.on = on;
    setMagnifierOnState(on);
  };
  if (!headless && magnifierOn) setMagnifierOn(false);
  useEffect(() => {
    if (!headless || !supportsHover) return;
    function onMove(e: MouseEvent) {
      setHeadlessControlsRevealed(
        e.clientX > window.innerWidth * 0.8 && e.clientY < window.innerHeight * 0.2,
      );
    }
    window.addEventListener("mousemove", onMove);
    return () => window.removeEventListener("mousemove", onMove);
  }, [headless, supportsHover]);
  // The bottom-left title/line sits over the artwork when the page is wide enough to reach that
  // corner. Rather than always painting it at full strength (or always hiding it), it fades out
  // only while it actually overlaps an image, and the pointer entering the bottom-left corner
  // brings it back — the mirror of the fit control's top-right corner behaviour above.
  const headlessInfoRef = useRef<HTMLDivElement | null>(null);
  const [headlessInfoOverImage, setHeadlessInfoOverImage] = useState(false);
  const [headlessInfoRevealed, setHeadlessInfoRevealed] = useState(false);
  useEffect(() => {
    if (!headless) return;
    function measure() {
      const el = headlessInfoRef.current;
      const root = containerRef.current;
      if (!el || !root) return;
      const r = el.getBoundingClientRect();
      let overlaps = false;
      // Only page artwork: `#i1` also holds the filmstrip and overview thumbnails, and
      // measuring a hundred of those on every scroll event is pointless.
      for (const img of root.querySelectorAll("img.reader-image")) {
        const ir = img.getBoundingClientRect();
        if (ir.width === 0 || ir.height === 0) continue;
        if (ir.left < r.right && ir.right > r.left && ir.top < r.bottom && ir.bottom > r.top) {
          overlaps = true;
          break;
        }
      }
      setHeadlessInfoOverImage(overlaps);
    }
    measure();
    window.addEventListener("resize", measure);
    window.addEventListener("scroll", measure, { passive: true });
    // Pages finish loading after this effect ran for the page change; re-measuring on load is what
    // notices an image that grew into the corner.
    const onLoad = () => measure();
    const root = containerRef.current;
    root?.addEventListener("load", onLoad, true);
    return () => {
      window.removeEventListener("resize", measure);
      window.removeEventListener("scroll", measure);
      root?.removeEventListener("load", onLoad, true);
    };
  }, [headless, currentPage]);
  useEffect(() => {
    if (!headless || !supportsHover) return;
    // The bottom-left 20% corner, widened to the block's own extent: a long title reaches past
    // that corner, and pointing at its far end should reveal it too (#298).
    const margin = 16;
    function onMove(e: MouseEvent) {
      const inCorner =
        e.clientX < window.innerWidth * 0.2 && e.clientY > window.innerHeight * 0.8;
      const r = headlessInfoRef.current?.getBoundingClientRect();
      const onBlock =
        !!r &&
        e.clientX <= r.right + margin &&
        e.clientY >= r.top - margin;
      setHeadlessInfoRevealed(inCorner || onBlock);
    }
    window.addEventListener("mousemove", onMove);
    return () => window.removeEventListener("mousemove", onMove);
  }, [headless, supportsHover]);

  // A touch screen has neither a pointer to reveal that corner nor a fit menu to walk back out
  // from, so headless is left by holding a finger on the page. `useLongPress` swallows the click
  // the release produces, which would otherwise turn the page in the mode that just came back.
  useLongPress(document, toggleHeadless, { enabled: headless && !supportsHover });
  // The browser's own long-press menu (save/open image, select text) would sit on top of headless
  // reading and interrupt the gesture that leaves it, so it stays closed there.
  useEffect(() => {
    if (!headless || supportsHover) return;
    function onContextMenu(e: MouseEvent) {
      e.preventDefault();
    }
    document.addEventListener("contextmenu", onContextMenu);
    return () => document.removeEventListener("contextmenu", onContextMenu);
  }, [headless, supportsHover]);
  // Touch infinite scroll: holding a finger on a page brings up the toolbar (taps scroll). Headless
  // keeps its own long press, which leaves headless, and has no toolbar to show anyway.
  const touchInfiniteToolbar =
    readerSettings.infiniteScroll && !supportsHover && !headless;
  // On the document, narrowed to the page images: the scroll root renders only once the page list
  // has loaded, after this hook first runs.
  useLongPress(
    document,
    (img) => setInfiniteToolbarPage(Number((img as HTMLElement).dataset.page)),
    {
      enabled: touchInfiniteToolbar,
      match: (el) => el.closest(".infinite-scroll img[data-page]"),
      // Android has no `-webkit-touch-callout`; its save-image menu would cover the toolbar.
      blockContextMenu: (el) => el.closest(".infinite-scroll img[data-page]") !== null,
    },
  );
  // Long-pressing the toolbar's overview button opens the grid where the reader is, with no
  // auto-scroll: a tap asks to be taken to the current page, a hold only asks to look around.
  useLongPress(
    document,
    () => {
      overviewAutoScroll.current = false;
      setOverlay((prev) => (prev === "archive" ? null : "archive"));
    },
    {
      enabled: !supportsHover,
      match: (el) => el.closest("[data-overview-longpress]"),
    },
  );
  useSwipeToDismiss(infiniteToolbarEl, () => setInfiniteToolbarPage(null), "down");
  useEffect(() => {
    if (infiniteToolbarPage === null) return;
    const img = infiniteScrollRootRef.current?.querySelector(
      `img[data-page="${infiniteToolbarPage}"]`,
    );
    if (!img) return;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting && !holdViewportRef.current) setInfiniteToolbarPage(null);
    });
    observer.observe(img);
    return () => observer.disconnect();
  }, [infiniteToolbarPage]);
  /**
   * Fit-height used to be a flat `90vh` (98vh with the header hidden), which ignores the reader's
   * own chrome — title, toolbar, the page-info line, the footer — so the page still ended up taller
   * than the viewport and kept the scrollbar that this mode exists to remove. Measure the space that
   * is actually free instead: everything above the image area plus everything below it, subtracted
   * from the viewport. Both of those are independent of the image's own height, so the measurement
   * cannot chase itself.
   */
  const [fitHeightPx, setFitHeightPx] = useState<number | null>(null);
  // Bumped when the real page paints: the image's own height feeds `box.top` for everything below
  // it, so the first measurement (taken while the area was still empty) is not final.
  const [measureTick, setMeasureTick] = useState(0);
  // Keyboard-shortcut help is meaningless on a touch-only phone; `useHasPhysicalKeyboard`
  // explains what "has a keyboard" can actually mean in a browser.
  const hasPhysicalKeyboard = useHasPhysicalKeyboard();
  const [navState, setNavState] = useState<ArchiveNavState>({
    ids: [],
    index: -1,
  });
  const [autoNextActive, setAutoNextActive] = useState(
    () => sessionStorage.getItem("autoNextPage") === "true",
  );
  const [autoNextCountdown, setAutoNextCountdown] = useState(
    () => Math.trunc(readerSettings.autoNextPageInterval) || 10,
  );
  const containerRef = useRef<HTMLDivElement>(null);
  const leftImgRef = useRef<HTMLImageElement>(null);
  const rightImgRef = useRef<HTMLImageElement>(null);
  const wakeLockRef = useRef<WakeLockSentinelLike | null>(null);
  const infiniteScrollRootRef = useRef<HTMLDivElement>(null);
  /**
   * The page the reader is looking at, plus where its centre sits relative to the viewport centre.
   * Pages above finish decoding while the reader scrolls, swapping their placeholder height for the
   * real one; without this, every such swap drags the text the reader is on up or down.
   */
  const infiniteScrollAnchorRef = useRef<{ el: HTMLElement; offset: number } | null>(null);
  /** The resumed page while it is still being held under the viewport, across effect re-runs. */
  const infiniteScrollPinPageRef = useRef<number | null>(null);
  /** When the reader last touched the screen or the wheel — a drag changes the viewport height too. */
  const infiniteScrollGestureRef = useRef(0);
  const infiniteScrollCurrentPageRef = useRef<number | null>(null);
  const infiniteScrollResumedRef = useRef(false);
  const infiniteScrollResumePageRef = useRef<number | null>(null);
  /**
   * The page the infinite column loads around: the page under the viewport centre, but only once
   * the scroll has slowed to reading speed. A `loading="lazy"` image starts its request as soon as
   * it comes near the viewport and nothing cancels it, so a fast fling past thirty 6 MB pages used to
   * queue thirty downloads in front of the page the reader finally stopped on. `first`/`last` are
   * the pages then on screen, which load before any of their neighbours do.
   */
  /** Infinite scroll: pages whose `<img>` currently has a `src`. */
  const infiniteRequestedRef = useRef<Set<number>>(new Set());
  /** Infinite scroll: pages whose image failed, so the load tiers below them do not wait forever. */
  const [infiniteFailedPages, setInfiniteFailedPages] = useState<Record<number, true>>({});
  const [infiniteLoadView, setInfiniteLoadView] = useState<{
    centre: number;
    first: number;
    last: number;
  } | null>(null);
  const [archiveTransition, setArchiveTransition] = useState<{
    direction: "prev" | "next";
    /** Whether the finished work had *no* rating when this sheet opened. Snapshotted on purpose:
     * deciding live would make the rating control vanish the instant the reader used it. */
    unratedAtOpen: boolean;
    /** Fetched from `/api/reader/recommendations/{id}` while the overlay shows. `null` = still
     * loading / model not ready / fetch failed (the panel then shows nothing to pick). */
    recommendations:
      | {
          archive_id: string;
          title: string;
          score: number;
          isnew: boolean;
          is_read: boolean;
          is_tank: boolean;
          extension?: string;
        }[]
      | null;
  } | null>(null);
  const imageAreaRef = useRef<HTMLDivElement>(null);
  /**
   * Fit-height used to be a flat `90vh` (98vh with the header hidden), which ignores the reader's own
   * chrome — title, toolbar, the page-info line, the footer — so the page still ended up taller than
   * the viewport and kept the scrollbar this mode exists to remove. Measure the space that is
   * actually free instead: everything above the image area plus everything below it, subtracted from
   * the viewport. Neither depends on the image's own height, so the measurement cannot chase itself.
   */
  useEffect(() => {
    if (readerSettings.fitMode !== FIT_MODE.FIT_HEIGHT) {
      return;
    }
    let frame = 0;
    /** Height of everything painted below the image area — the page info line, the bottom toolbar,
     *  the footer — measured element by element.
     *
     *  `document.documentElement.scrollHeight - areaBottom` is the obvious formula and it is wrong:
     *  once the content fits, `scrollHeight` is clamped up to the viewport, so the "space below"
     *  degenerates into the image's own height and every re-measure (the ResizeObserver fires on
     *  each size change) shrinks the page by another few pixels — the endless shrink loop readers
     *  saw in fit-height. Summing the siblings that actually sit below the area has no such
     *  feedback: it does not depend on the image's height at all.
     */
    const bottomChrome = (area: HTMLElement): number => {
      let total = 0;
      let node: HTMLElement | null = area;
      // Stops at the fullscreen element: what lies outside it is still laid out but not shown, and
      // counting it kept fit-height at the windowed height after entering fullscreen.
      while (node && node !== document.body && node !== document.fullscreenElement) {
        const parent: HTMLElement | null = node.parentElement;
        if (!parent) break;
        const nodeBottom = node.getBoundingClientRect().bottom;
        for (const sibling of Array.from(parent.children)) {
          if (sibling === node) continue;
          const box = sibling.getBoundingClientRect();
          if (box.height > 0 && box.top >= nodeBottom - 1) {
            const style = getComputedStyle(sibling);
            // Out of flow takes no room: headless's fixed title line got counted once a shorter page
            // left it below the area, and the page then stayed that much short.
            if (style.position === "fixed" || style.position === "absolute") continue;
            // `getBoundingClientRect` excludes margins, and the toolbar/footer margins are exactly
            // what made the sum a few pixels short (page still scrollable by ~7px).
            total +=
              box.height +
              parseFloat(style.marginTop || "0") +
              parseFloat(style.marginBottom || "0");
          }
        }
        node = parent;
      }
      return total;
    };
    const measure = () => {
      const area = imageAreaRef.current;
      if (!area) return;
      // Headless centres the page in a viewport-tall frame, so the area's own top moves with the
      // page's height; the frame's content box is the free space, with no slack to leave.
      const frame = containerRef.current;
      if (headless && frame) {
        const style = getComputedStyle(frame);
        const px = (value: string) => parseFloat(value) || 0;
        const available = Math.floor(
          px(style.minHeight) -
            px(style.borderTopWidth) -
            px(style.borderBottomWidth) -
            px(style.paddingTop) -
            px(style.paddingBottom),
        );
        setFitHeightPx(available > 160 ? available : null);
        return;
      }
      const box = area.getBoundingClientRect();
      // The slack covers what a siblings-only walk cannot see: the ancestors' bottom padding and
      // the footer's own margins (~15px measured, 20 leaves a few pixels of headroom so rounding
      // never reintroduces a scrollbar).
      // In fullscreen there is nothing around the area for the slack to cover, and keeping it left a
      // 20px strip under the page; flooring alone keeps a fraction from adding a scrollbar.
      const slack = document.fullscreenElement ? 0 : 20;
      const available = Math.floor(
        window.innerHeight - box.top - bottomChrome(area) - slack,
      );
      setFitHeightPx(available > 160 ? available : null);
    };
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(measure);
    };
    schedule();
    // A fresh install renders the reader before the theme stylesheet and the fonts have applied,
    // and that first layout is where `box.top` sits much lower than it eventually will — the page
    // then renders at that early, too-small height with a screen of empty space below it until the
    // reader is reopened in another fit mode (reported 2026-11-06; only ever on first use, because
    // the second load has the stylesheet cached). A late pass plus one after the fonts settle
    // covers both.
    const settled = window.setTimeout(schedule, 250);
    const late = window.setTimeout(schedule, 1_200);
    void document.fonts?.ready.then(schedule);
    window.addEventListener("resize", schedule);
    const observer = new ResizeObserver(schedule);
    if (imageAreaRef.current) observer.observe(imageAreaRef.current);
    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(settled);
      window.clearTimeout(late);
      window.removeEventListener("resize", schedule);
      observer.disconnect();
    };
  }, [
    readerSettings.fitMode,
    readerSettings.hideHeader,
    readerSettings.infiniteScroll,
    isFullscreen,
    measureTick,
    // Leaving headless brings most of that chrome back, so the free height must be taken again.
    headless,
  ]);

  const lastSpreadHeightRef = useRef<number | null>(null);
  // Where the last `j`/`k` step committed the viewport to, while its smooth animation is still
  // running. `window.scrollY` lags that by a few frames, which made a `k` pressed right after a `j`
  // see the pre-`j` position, call itself at the top edge, and turn the page backwards instead of
  // scrolling up.
  const scrollIntentRef = useRef<{ position: number; at: number } | null>(null);
  // The same for infinite scroll, as a page: `currentPage` only moves once the smooth scroll reaches
  // the next page, so a second `j` before then computed the same target and the key seemed to stall.
  const infiniteIntentRef = useRef<{ page: number; at: number } | null>(null);
  // The sequential key mode's queue: presses waiting their turn, whether one is running, and (in
  // infinite scroll) the page the last finished step landed on — `currentPage` lags behind it.
  const stepQueueRef = useRef<("next" | "prev")[]>([]);
  const stepRunningRef = useRef(false);
  const stepPageRef = useRef<number | null>(null);
  // Set when the reader touches, clicks or wheels while the queue runs: the queue is dropped and
  // the running step stops where it is instead of pulling the page out from under the input.
  const stepCancelledRef = useRef(false);
  // This render's page, for the queue to see a turn land after its own `await`.
  const currentPageRef = useRef(currentPage);
  useEffect(() => {
    currentPageRef.current = currentPage;
  });
  const lastFileInfoRef = useRef<string | null>(null);
  // Tracks pages whose Content-Length has already been requested, so the UI can show the file-size
  // part of the file-info bar while the actual image is still transferring (it used to wait for
  // `img.onload`, then issue a HEAD request on top of that — on mobile that made the text below a
  // page appear only after the whole large image had finished downloading).
  const prefetchedPageSizesRef = useRef<Set<number>>(new Set());
  const [pageTinyBlobs, setPageTinyBlobs] = useState<Record<number, string>>({});
  // Pages whose preview is currently being erased to reveal the page underneath. Kept separate from
  // `mainReady` because the sweep must start only once the full bitmap is *paintable* (after
  // `decode()` and a paint), not the moment `onLoad` reports its dimensions.
  const [wipeOn, setWipeOn] = useState<Record<number, boolean>>({});
  // The sweep runs at a constant speed, so its duration follows the rendered page height: a fixed
  // 260 ms is a lazy blur on a phone-sized page and a whip-fast snap on a tall one.
  const [wipeMs, setWipeMs] = useState<Record<number, number>>({});
  // Per page: whether the visible `<img>` has decoded pixels yet. Until it has, the streaming
  // element keeps showing the *previous* page (or nothing, if its box is still unknown) — which on
  // a slow link looked like paging had stopped working. The tiny preview is stacked on top until
  // this flips, so the reader always sees the right page, just at preview resolution first.
  const [mainReady, setMainReady] = useState<Record<number, boolean>>({});
  // Mirror of `mainReady` for code that runs outside render (the preview fetch): a blob that lands
  // after the page is already painted must not be shown on top of it.
  const mainReadyRef = useRef<Record<number, boolean>>({});
  const lastDimsRef = useRef<{ width: number; height: number } | null>(null);
  /**
   * Stand-in box for a page whose dimensions are not known yet. Without one, the wrapper shrinks to
   * its 2px content (the `<img>` has neither a bitmap nor width/height attributes) and the reader
   * paints as a dot at the edge of the screen — reported on mobile, on the first pages of a cold
   * archive. A4-ish, portrait, because that is what a scan almost always is.
   */
  const UNKNOWN_PAGE_DIMS = { width: 1414, height: 2000 };
  const [pageTinyDims, setPageTinyDims] = useState<
    Record<number, { width: number; height: number }>
  >({});
  /** False until the first page bitmap has painted: only then is there a previous bitmap the
   *  reader should keep on screen while the next page loads. */
  const displayedAnythingRef = useRef(false);
  /** Detached `<img>` elements warming neighbouring pages in the browser's image/HTTP cache. */
  const warmImagesRef = useRef<Map<string, HTMLImageElement>>(new Map());
  /** Per page: the in-flight/resolved metadata HEAD (box + will-the-server-convert). */
  const pageMetaRef = useRef<Map<number, Promise<PageMeta | null>>>(new Map());
  // Whether this archive hands pages back as-is. Once known, a preview would only cost a
  // conversion the reader never needs — the page paints from its own bytes anyway.
  const servedOriginalRef = useRef<boolean | null>(null);
  /** Pages whose served-size HEAD has already been re-asked after their bitmap painted. */
  const servedInfoReverifiedRef = useRef<Set<number>>(new Set());
  const pageTinyBlobsRef = useRef<Map<number, string>>(new Map());
  const pageTinyDimsRef = useRef<Map<number, { width: number; height: number }>>(new Map());
  const pageTinyFetchesRef = useRef<Map<number, AbortController>>(new Map());
  const currentPageNumbersRef = useRef<number[]>([]);

  if (
    infiniteScrollResumePageRef.current === null &&
    pageOverride !== null &&
    !metadata.isLoading &&
    !pages.isLoading
  ) {
    infiniteScrollResumePageRef.current = currentPage;
  }

  // A Tankoubon is not an archive on disk, so `/archives/{TANK_...}/page-dimensions` answers 500 —
  // and the resume used to wait for that query to finish retrying (four attempts, ~9 s on a fast
  // connection) before it could scroll to the saved page. Skip the request for tanks and let the
  // resume happen straight away; the column's placeholder heights plus the re-pin-on-reflow below
  // cover the pages whose real size is not known yet.
  const infiniteScrollResumeDimensions = usePageDimensions(
    isTank ? null : archiveId,
    // At least one page even when reading from the start: its ratio is the estimate every page
    // below is reserved at until it loads (see the column below).
    infiniteScrollResumePageRef.current === null ? 0 : Math.max(infiniteScrollResumePageRef.current, 1),
    readerSettings.infiniteScroll,
  );

  const spread = readerSettings.infiniteScroll
    ? { left: currentPage, right: null }
    : computeSpread(
        currentPage,
        totalPages,
        readerSettings.doublePageMode,
        readerSettings.mangaMode,
        (page) => widespreads[page],
      );

  // TEMPORARY diagnostics for the reader freeze (open the reader with `?readerDebug=1`). Counts
  // renders per second and logs long tasks, so a hang can be told apart from a JS render loop
  // without a profiler. Remove once the cause is fixed.
  const debugRendersRef = useRef(0);
  const readerDebug = window.location.search.includes("readerDebug");
  if (readerDebug) debugRendersRef.current += 1;
  useEffect(() => {
    if (!readerDebug) return;
    const id = window.setInterval(() => {
      const renders = debugRendersRef.current;
      debugRendersRef.current = 0;
      console.warn(
        `[reader] ${renders} renders/s · page=${spread.left} info=${resizedPageInfo[spread.left] === undefined ? "pending" : "known"} ready=${String(mainReady[spread.left])}`,
      );
    }, 1000);
    return () => window.clearInterval(id);
  }, [readerDebug, spread.left, resizedPageInfo, mainReady]);
  useEffect(() => {
    if (!readerDebug || typeof PerformanceObserver === "undefined") return;
    const observer = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        if (entry.duration > 200) {
          console.warn(`[reader] long task ${entry.duration.toFixed(0)}ms`);
        }
      }
    });
    try {
      observer.observe({ entryTypes: ["longtask"] });
    } catch {
      // Safari has no longtask entry type; the render counter alone still works there.
    }
    return () => observer.disconnect();
  }, [readerDebug]);

  // Readiness is per *element*, not per page number: the `<img>` is remounted on every visit (see
  // its `key`), so a remembered `mainReady[p]` from an earlier visit is stale the moment that page
  // is shown again — it reported "ready" while the new element had no bitmap, which left both the
  // placeholder and the preview underlay hidden (real report, 2026-11-04: rapid prev-paging made
  // the placeholder vanish). Reset the map whenever the spread changes; the next paint is what
  // marks a page ready again. Adjusted during render rather than in an effect on purpose — this is
  // derived state, and an effect would render one frame with the stale value first.
  const spreadKey = `${spread.left}-${spread.right ?? "none"}`;
  const [renderedSpreadKey, setRenderedSpreadKey] = useState(spreadKey);
  if (spreadKey !== renderedSpreadKey) {
    setRenderedSpreadKey(spreadKey);
    mainReadyRef.current = {};
    setMainReady({});
  }

  /** The incoming page's known box (preview/full-size dimensions), used to size the placeholder. */
  const placeholderDims =
    pageTinyDims[spread.left] ?? pageDimensions[spread.left] ?? lastDimsRef.current ?? UNKNOWN_PAGE_DIMS;
  /** Sizing for that placeholder, in the fit mode currently selected. */
  // Paged mode only: infinite scroll never loads the paged image, so the row would stay up for
  // good, spanning the margins and swallowing their clicks.
  const placeholderWidth = `calc(${fitHeightPx !== null ? `${fitHeightPx}px` : "90vh"} * ${placeholderDims.width / placeholderDims.height})`;
  const placeholderStyle: React.CSSProperties | null =
    readerSettings.infiniteScroll || mainReady[spread.left]
    ? null
      : readerSettings.fitMode === FIT_MODE.FIT_HEIGHT
        ? {
            height: fitHeightPx !== null ? `${fitHeightPx}px` : "90vh",
            aspectRatio: `${placeholderDims.width} / ${placeholderDims.height}`,
            // The width spelled out: `fit-content` of an empty box is 0.
            width: placeholderWidth,
            maxWidth: "100%",
            margin: "0 auto",
          }
        : {
            // Fit-width and container modes let the page take the area's width, so the ratio-derived
            // height matches the image's own. `margin: 0 auto` is a no-op at 100% but keeps the box
            // centred if a future cap makes it narrower.
            width: "100%",
            maxWidth: "100%",
            margin: "0 auto",
            aspectRatio: `${placeholderDims.width} / ${placeholderDims.height}`,
          };

  const currentSpreadLoaded =
    (pageDimensions[spread.left] !== undefined &&
      (spread.right === null || pageDimensions[spread.right] !== undefined)) ||
    (spread.right === null
      ? !!pageTinyBlobs[spread.left]
      : !!pageTinyBlobs[spread.left] && !!pageTinyBlobs[spread.right]);

  // A failed dimensions request still resumes (with estimated heights) rather than never: the
  // column stays hidden until the resume happens, so "never" would mean a blank reader. A Tankoubon
  // never asks for dimensions at all (its id is not an archive), so it resumes straight away: the
  // column has placeholder heights from the first paint and the re-pin below absorbs the settling.
  const infiniteScrollResumeReady =
    isTank ||
    infiniteScrollResumePageRef.current === null ||
    infiniteScrollResumePageRef.current <= 1 ||
    infiniteScrollResumeDimensions.isSuccess ||
    infiniteScrollResumeDimensions.isError;
  // Resuming mid-archive: keep the column invisible until it has been scrolled to the saved page,
  // so a refresh does not paint page 1 first and then jump.
  const infiniteScrollResumeHidden =
    readerSettings.infiniteScroll &&
    (infiniteScrollResumePageRef.current ?? 0) > 1 &&
    !infiniteScrollResumedRef.current;

  /** The URL a plain `<img>` should request for a page: the address `/files` generated (it carries
   * `optimize=1` and any patch marker) plus the variant the reader wants and the queue priority.
   * A `<img>` cannot send `X-LRR-Priority`, but the backend reads the same hint from
   * `?priority=` (`PageParams::priority`), and the codec capabilities already travel in the
   * `lrr_img_support` cookie — which is what lets the visible page stream instead of waiting for a
   * full Blob, i.e. paint its first frame before the whole file has arrived. */
  const pageStreamUrl = useCallback(
    (page: number) => {
      const url = pages.data?.pages[page - 1]?.url;
      if (!url) return undefined;
      const parsed = new URL(url, window.location.origin);
      parsed.searchParams.set("max_short_edge", String(readerFullShortEdge()));
      // Pin the codec list into the URL itself: an `<img>` can only carry it in the cookie, while
      // the reader's HEADs used to send it as a header, so a tab whose probe disagreed with the
      // cookie could show a converted page while its own info bar reported the other format.
      parsed.searchParams.set("format", getImageCapabilityHeader());
      // Deliberately no `priority` parameter: the prefetch and the visible `<img>` have to request
      // the *same* URL or the browser cannot reuse the warmed cache entry. Speculative requests are
      // marked with the `X-LRR-Priority` header instead, which the server reads too.
      return parsed.toString();
    },
    [pages.data],
  );

  /** A tiny page image for the chapter OSD rows. Same address as `pageStreamUrl` but capped to a
   * thumbnail-sized short edge, so a long chapter list costs a few KB per row, not a page each. */
  const chapterThumbUrl = useCallback(
    (page: number) => {
      const url = pages.data?.pages[page - 1]?.url;
      if (!url) return undefined;
      const parsed = new URL(url, window.location.origin);
      parsed.searchParams.set("max_short_edge", "160");
      parsed.searchParams.set("format", getImageCapabilityHeader());
      return parsed.toString();
    },
    [pages.data],
  );

  /**
   * Warms a neighbouring page through a detached `new Image()`: the browser's own image loader and
   * HTTP cache, requesting exactly the URL the visible `<img>` will use, so the bytes are reused
   * rather than downloaded twice. Nothing is held in JS (no Blob, no fetched body), and
   * `fetchPriority = "low"` tells the browser to keep speculative work behind the page the reader is
   * actually looking at. Cancelling is `src = ""`.
   */
  const warmPage = useCallback(
    (page: number) => {
      const url = pageStreamUrl(page);
      if (!url || warmImagesRef.current.has(url)) return;
      const image = new Image();
      image.fetchPriority = "low";
      image.decoding = "async";
      image.src = url;
      warmImagesRef.current.set(url, image);
    },
    [pageStreamUrl],
  );

  /**
   * Asks the server what a page will cost before deciding to fetch its preview placeholder: one
   * metadata-only HEAD per page (deduplicated), which reports the page's box and whether the bytes
   * will be the archive's own. A passthrough page renders from its own first frame in a fraction of
   * the time a placeholder needs (measured: ~0.24s for a 20 MB animation on Fast 4G versus ~21s for
   * a cold `variant=tiny` of the same page), so the placeholder is only requested for pages the
   * server has to convert. The HEAD carries the same `max_short_edge` the visible `<img>` uses, so
   * the answer describes the request the reader is actually making.
   */
  const ensurePageMeta = useCallback(
    (page: number): Promise<PageMeta | null> => {
      const existing = pageMetaRef.current.get(page);
      if (existing) return existing;
      const url = pageStreamUrl(page);
      const promise = url
        ? fetchPageMeta(url).then((meta) => {
            if (meta && meta.servedOriginal !== null) {
              servedOriginalRef.current = meta.servedOriginal;
            }
            if (meta && meta.width > 0 && meta.height > 0) {
              // The same box the preview reports, but without decoding the page.
              setPageTinyDims((prev) =>
                prev[page] ? prev : { ...prev, [page]: { width: meta.width, height: meta.height } },
              );
            }
            return meta;
          })
        : Promise.resolve(null);
      pageMetaRef.current.set(page, promise);
      return promise;
    },
    [pageStreamUrl, setPageTinyDims],
  );

  // Fetches a much smaller WebP preview for the current page only. It is what the reader sees until
  // the streaming page has pixels to paint (and it reports that page's box), so it is intentionally
  // excluded from file-info metadata.
  const fetchTinyPreview = useCallback(
    (page: number) => {
      const url = pages.data?.pages[page - 1]?.url;
      if (!url) return;
      if (pageTinyBlobsRef.current.has(page)) return;
      const existing = pageTinyFetchesRef.current.get(page);
      if (existing) return;
      const controller = new AbortController();
      pageTinyFetchesRef.current.set(page, controller);
      const tinyUrl = new URL(url, window.location.origin);
      tinyUrl.searchParams.set("variant", "tiny");
      // The preview response reports the *full-size* page's dimensions (`x-lrr-preview-*`), which
      // the reader turns into the `<img width height>` box. Without this the server has to guess
      // that box from its own 1064/960 default while the full request asks for
      // `readerFullShortEdge()` (up to 1440) — same box only while the source is narrower than
      // both, then the image resizes under the reader when the full one lands. The preview image
      // itself is unaffected: previews are always produced at `MAX_LONG_EDGE_PREVIEW`.
      tinyUrl.searchParams.set("max_short_edge", String(readerFullShortEdge()));
      fetch(tinyUrl.toString(), {
        headers: {
          "X-LRR-Priority": "preview",
          [IMAGE_FORMAT_SUPPORT_HEADER]: getImageCapabilityHeader(),
        },
        signal: controller.signal,
      })
        .then(async (res) => {
          if (!res.ok) throw new Error(`preview fetch failed: ${res.status}`);
          const width = Number(res.headers.get("x-lrr-preview-width"));
          const height = Number(res.headers.get("x-lrr-preview-height"));
          if (width > 0 && height > 0) {
            pageTinyDimsRef.current.set(page, { width, height });
            setPageTinyDims(Object.fromEntries(pageTinyDimsRef.current));
          }
          return res.blob();
        })
        .then((blob) => {
          if (pageTinyFetchesRef.current.get(page) !== controller) return;
          pageTinyFetchesRef.current.delete(page);
          const blobUrl = URL.createObjectURL(blob);
          // The page painted first. Its preview arriving now has nothing to reveal and, stacked
          // above the page, would leave the reader looking at the blurry copy for good — the wipe
          // only ever starts from the page's own load event.
          if (mainReadyRef.current[page]) {
            URL.revokeObjectURL(blobUrl);
            return;
          }
          pageTinyBlobsRef.current.set(page, blobUrl);
          setPageTinyBlobs(Object.fromEntries(pageTinyBlobsRef.current));
        })
        .catch(() => {
          if (pageTinyFetchesRef.current.get(page) !== controller) return;
          pageTinyFetchesRef.current.delete(page);
        });
    },
    [pages.data, setPageTinyBlobs, setPageTinyDims],
  );

  // Releases the preview blob. Called from the wipe's `animationend`, with a timer as the fallback
  // for the paths where no animation runs at all.
  const releaseTiny = useCallback((page: number) => {
    const tinyUrl = pageTinyBlobsRef.current.get(page);
    if (!tinyUrl) return;
    URL.revokeObjectURL(tinyUrl);
    pageTinyBlobsRef.current.delete(page);
    setPageTinyBlobs(Object.fromEntries(pageTinyBlobsRef.current));
  }, [setPageTinyBlobs]);

  useEffect(() => {
    const timers: number[] = [];
    for (const key of Object.keys(pageTinyBlobs)) {
      const page = Number(key);
      if (!wipeOn[page]) continue;
      // Generous margin over the animation itself, so a page whose `animationend` never arrives
      // (a dropped frame, a backgrounded tab) still releases its preview.
      const wait = (wipeMs[page] ?? WIPE_MAX_MS) + 400;
      timers.push(window.setTimeout(() => releaseTiny(page), wait));
    }
    return () => {
      for (const timer of timers) window.clearTimeout(timer);
    };
  }, [pageTinyBlobs, wipeOn, wipeMs, releaseTiny]);

  useEffect(() => {
    document.body.classList.toggle(
      "infinite-scroll",
      readerSettings.infiniteScroll,
    );
    return () => document.body.classList.remove("infinite-scroll");
  }, [readerSettings.infiniteScroll]);

  // Always (re)fetch the currently visible page(s) as high-priority `current` requests. If a
  // prefetch was already in flight for the same page, it is upgraded/cancelled and replaced by the
  // high-priority request, which is what makes rapid multi-page jumps reach the final page first.
  useEffect(() => {
    if (readerSettings.infiniteScroll) return;
    const pageNumbers =
      spread.right === null ? [spread.left] : [spread.left, spread.right];
    currentPageNumbersRef.current = pageNumbers;
    // First page of a fresh archive: there is no previous bitmap to keep visible, so waiting for
    // the 300ms settle would leave a blank img. Start preview+full immediately for the initial page.
    if (!displayedAnythingRef.current && pageNumbers.length > 0) {
      for (const page of pageNumbers) {
        if (page < 1) continue;
        fetchTinyPreview(page);
      }
    }
  }, [spread.left, spread.right, fetchTinyPreview, readerSettings.infiniteScroll]);

  // Tiny previews are only for the page the user actually stops on. Starting one on every
  // intermediate page during a rapid flip would add extra small requests that are almost always
  // wasted. Wait for the current page to settle before creating it.
  // Asks the browser when the visible pages' bitmaps are actually paintable. `decode()` resolves
  // once the image can be drawn, which is the earliest signal a streaming (partially received)
  // image offers — `onLoad` only fires when the whole file is in. Readiness is only ever flipped
  // *to* true: a page whose dimensions are already known never shows the preview in the first
  // place, so there is nothing to reset on a page turn.
  useEffect(() => {
    if (readerSettings.infiniteScroll) return;
    const shown = spread.right === null ? [spread.left] : [spread.left, spread.right];
    let cancelled = false;
    const markReady = (page: number) => {
      mainReadyRef.current[page] = true;
      setMainReady((prev) => (prev[page] ? prev : { ...prev, [page]: true }));
    };
    const elements = [leftImgRef.current, rightImgRef.current].filter(
      (el): el is HTMLImageElement => !!el,
    );
    const timers: number[] = [];
    for (const el of elements) {
      const page = Number(el.dataset.page ?? "0");
      if (!shown.includes(page)) continue;
      if (el.complete) {
        markReady(page);
        continue;
      }
      // `decode()` only resolves once the *whole* file is in for a streaming image (≈40 s for a
      // 20 MB page on Fast 4G), which would leave the preview covering it for that long.
      // `naturalWidth > 0` instead flips as soon as the header arrives and the browser can start
      // painting what it has, which is the moment the preview should get out of the way.
      const timer = window.setInterval(() => {
        if (cancelled || el.naturalWidth === 0) return;
        window.clearInterval(timer);
        // One frame later: give the element a chance to paint the bytes it already decoded.
        window.requestAnimationFrame(() => {
          if (!cancelled) markReady(page);
        });
      }, 120);
      timers.push(timer);
      if (typeof el.decode === "function") {
        void el
          .decode()
          .then(() => {
            if (!cancelled) markReady(page);
          })
          .catch(() => {
            /* rejected for a broken/blocked image; `onError` marks it ready instead */
          });
      }
    }
    return () => {
      cancelled = true;
      for (const timer of timers) window.clearInterval(timer);
    };
  }, [spread.left, spread.right, readerSettings.infiniteScroll]);

  // The preview is what the reader sees while the page itself has no pixels, so it is requested as
  // soon as a page becomes visible — not after a settle delay, which on a throttled connection left
  // a blank frame for as long as it took to notice the user had stopped. It doubles as the source of
  // the page's box (`x-lrr-preview-*`). Requests for pages flipped past are aborted below.
  useEffect(() => {
    if (readerSettings.infiniteScroll) return;
    const pageNumbers = spread.right === null ? [spread.left] : [spread.left, spread.right];
    let cancelled = false;
    for (const page of pageNumbers) {
      if (page < 1) continue;
      // Requested straight away rather than after the HEAD: the preview is the underlay the reveal
      // sweeps over, so it has to be *earlier* than the full page, and waiting for `ensurePageMeta`
      // handed the full request a head start it never needed. Skipped once an earlier page has told
      // us this archive serves pages as-is — then there is no conversion to hide.
      if (!cancelled && servedOriginalRef.current !== true) fetchTinyPreview(page);
    }
    for (const [page, controller] of [...pageTinyFetchesRef.current]) {
      if (!pageNumbers.includes(page)) {
        controller.abort();
        pageTinyFetchesRef.current.delete(page);
      }
    }
    return () => {
      cancelled = true;
    };
  }, [spread.left, spread.right, readerSettings.infiniteScroll, fetchTinyPreview, ensurePageMeta]);

  // Start the file-size HEAD requests as soon as the page URLs are known, instead of only after
  // each `<img>` finishes loading. The file-info bar can then render `name :: size KB` while the
  // image itself is still being downloaded; dimensions fill in later when `onImageLoad` fires.
  useEffect(() => {
    if (!pages.data || !pages.data.pages.length) return
    // Infinite scroll: a fling passes a page every frame, and two HEADs each tied up the connections
    // the page it stops on needs. Ask only about the page under the viewport once it settles.
    if (readerSettings.infiniteScroll && infiniteLoadView?.centre !== spread.left) return
    const pageNumbers =
      spread.right === null ? [spread.left] : [spread.left, spread.right]
    for (const page of pageNumbers) {
      if (page < 1 || page > pages.data.pages.length) continue
      if (prefetchedPageSizesRef.current.has(page)) continue
      const url = pages.data.pages[page - 1]?.url
      if (!url) continue
      prefetchedPageSizesRef.current.add(page)
      // The *visible* URL, `max_short_edge` included: the file-info bar reports the variant actually
      // being displayed, and `x-lrr-served-size` only exists for the cache entry that variant
      // produces. Asking with the bare `pages[].url` queried a cache entry nothing ever wrote, so a
      // converted page fell back to its entry size (real report, 2026-11-04).
      const absoluteUrl = pageStreamUrl(page) ?? new URL(url, window.location.origin).toString()
      void fetchPageFileInfo(absoluteUrl).then(({ sizeKb, resized }) => {
        if (sizeKb !== null) {
          setPageSizesKb((prev) =>
            prev[page] !== undefined ? prev : { ...prev, [page]: sizeKb },
          )
        }
        if (resized !== null) {
          setResizedPageInfo((prev) =>
            prev[page] !== undefined ? prev : { ...prev, [page]: resized },
          )
        }
      })
    }
  }, [spread.left, spread.right, pageStreamUrl, pages.data, readerSettings.infiniteScroll, infiniteLoadView?.centre]);

  useEffect(() => {
    if (!archiveId || totalPages === 0 || pageOverride === null || replacingArchive) return;
    if (quickView || keepProgressFor === archiveId) return;
    if (usesLocalReaderProgress(loggedIn, settings.data)) {
      localStorage.setItem(`${archiveId}-reader`, String(currentPage));
    } else if (isTank) {
      updateTankoubonProgress.mutate(currentPage);
    } else {
      updateProgress.mutate({ page: currentPage, pages: totalPages });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [archiveId, currentPage, totalPages, pageOverride === null, replacingArchive]);

  // 035: reading statistics, reported apart from progress — every reader counts, guests included
  // (the server drops a guest's events unless the setting is on), and it never moves progress.
  const readTracker = useMemo(
    () =>
      sessionPending || quickView
        ? null
        : new ReadTracker(
            coalesceSends(postReadEvents(loggedIn ? undefined : visitorId())),
            undefined,
            document.visibilityState === "visible",
          ),
    [loggedIn, sessionPending, quickView],
  );
  useEffect(() => {
    if (!readTracker) return;
    const onVisibility = () => readTracker.setVisible(document.visibilityState === "visible");
    const onPageHide = () => readTracker.flush(true);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("pagehide", onPageHide);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("pagehide", onPageHide);
      readTracker.flush(true);
    };
  }, [readTracker]);
  useEffect(() => {
    if (!readTracker || !archiveId || totalPages === 0 || pageOverride === null || replacingArchive)
      return;
    // A tankoubon's page belongs to one of its members, which is what gets counted.
    const target = isTank ? tankReading.getArchiveForPage(currentPage) : { arcId: archiveId, localPage: currentPage };
    if (target) readTracker.show(target.arcId, target.localPage);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    readTracker,
    archiveId,
    isTank,
    currentPage,
    totalPages,
    pageOverride === null,
    replacingArchive,
  ]);

  useEffect(() => {
    if (!archiveId || isTank || totalPages === 0 || !newBadgeMode) return;
    if (newBadgeMode === "until_finished" && currentPage >= totalPages) {
      clearArchiveNewRef.current(archiveId);
    }
  }, [archiveId, isTank, totalPages, currentPage, newBadgeMode]);

  // A spread is two pages wide, so one page of lookahead only half-warms the next double-page
  // spread. Treat double-page mode as a floor of two; the stored setting itself is untouched and
  // comes back as-is when the user leaves double-page mode.
  const effectivePreload = readerSettings.doublePageMode
    ? Math.max(readerSettings.preloadCount, 2)
    : readerSettings.preloadCount

  useEffect(() => {
    if (readerSettings.infiniteScroll) return;
    if (!pages.data || effectivePreload <= 0) return;
    // Only once the reader has settled: while pages are being flipped through, warming every
    // intermediate neighbour just competes with the page that is actually on screen.
    const timer = window.setTimeout(() => {
      const wanted = new Set<string>();
      // Forward anchors on the right half (the next spread starts right after it), backward on the
      // left half — anchoring both on the right would make offset 1 the left page already on
      // screen. In single-page mode both halves are the current page.
      const forwardAnchor = spread.right ?? spread.left;
      const backwardAnchor = spread.left;
      for (let offset = 1; offset <= effectivePreload; offset++) {
        for (const page of [forwardAnchor + offset, backwardAnchor - offset]) {
          if (page < 1 || page > totalPages) continue;
          const url = pageStreamUrl(page);
          if (!url) continue;
          wanted.add(url);
          warmPage(page);
        }
      }
      for (const [url, image] of [...warmImagesRef.current]) {
        if (!wanted.has(url) && !image.complete) {
          image.src = "";
          warmImagesRef.current.delete(url);
        }
      }
    }, 300);
    return () => window.clearTimeout(timer);
  }, [pages.data, spread.left, spread.right, totalPages, effectivePreload, readerSettings.infiniteScroll, pageStreamUrl, warmPage]);

  // Revoke preview Blob URLs when the reader unmounts.
  useEffect(() => {
    const tinyUrls = [...pageTinyBlobsRef.current.values()];
    for (const url of tinyUrls) URL.revokeObjectURL(url);
    pageTinyBlobsRef.current.clear();
  }, []);

  useEffect(() => {
    if (!archiveId) return;
    let cancelled = false;
    void setupArchiveNavigation(archiveId).then((nav) => {
      if (!cancelled) setNavState(nav);
    });
    return () => {
      cancelled = true;
    };
  }, [archiveId]);

  function goTo(target: Parameters<typeof computeNextPage>[0]) {
    // The page about to render is a different height, so any step still in flight is meaningless.
    scrollIntentRef.current = null;
    const isSpread = spread.right !== null;
    const next = computeNextPage(
      target,
      currentPage,
      totalPages || 1,
      readerSettings.mangaMode,
      readerSettings.doublePageMode,
      isSpread,
    );
    // At a boundary, step into the adjacent archive instead of clamping (legacy's behavior).
    if (next === currentPage) {
      const goingForward = readerSettings.mangaMode
        ? target === "prev"
        : target === "next";
      if (
        (target === "next" || target === "prev") &&
        (currentPage === 1 || currentPage === totalPages)
      ) {
        startArchiveTransition(goingForward ? "next" : "prev");
        return;
      }
    }
    if (imageAreaRef.current) {
      lastSpreadHeightRef.current =
        imageAreaRef.current.getBoundingClientRect().height;
    }
    setPageOverride(next);
    if (!readerSettings.infiniteScroll) {
      if (
        target === "prev" &&
        readerSettings.kBehavior === K_BEHAVIOR.BACK_BOTTOM
      ) {
        let attempts = 0;
        let lastHeight = -1;
        const scrollWhenSettled = () => {
          attempts += 1;
          const img = leftImgRef.current;
          const height = document.documentElement.scrollHeight;
          const loaded = img && img.complete;
          const settled = loaded && height === lastHeight;
          lastHeight = height;
          if (settled || attempts >= 40) {
            window.scrollTo({ top: height, behavior: "smooth" });
          } else {
            requestAnimationFrame(scrollWhenSettled);
          }
        };
        requestAnimationFrame(scrollWhenSettled);
      } else if (
        target !== "prev" ||
        readerSettings.kBehavior !== K_BEHAVIOR.BACK
      ) {
        window.scrollTo({ top: 0, behavior: "smooth" });
      }
    }
  }

  /** One `j`/`k` step: scroll by the configured distance while the page still has room to move in
   * that direction, and turn only at the edge. Clicks run through here too, so a click on the page
   * behaves like the key the reader options describe by default rather than like a bare page turn;
   * `clickAction` decides which of the three click behaviors that is. */
  function stepOrTurn(
    direction: "next" | "prev",
    origin: "key" | "click" = "key",
    /** The sequential key mode runs each press to completion itself: it wants this step's target
     * (`null` when the step turned the page instead) and scrolls there, not merging with the last. */
    sequential = false,
  ): number | null {
    if (readerSettings.infiniteScroll) {
      goToInfiniteScrollPage(currentPage, direction, { fromKey: origin === "key" });
      return null;
    }
    if (origin === "click" && readerSettings.clickAction === CLICK_ACTION.TURN) {
      readerLog("step", {
        direction,
        turned: true,
        reason: "clickAction turn",
        ...scrollPosition(),
      });
      goTo(direction);
      return null;
    }
    // `BACK` is `k`'s own escape hatch; only the click behaviors that follow the keys inherit it.
    const followKeys =
      origin === "key" || readerSettings.clickAction === CLICK_ACTION.KEYS;
    if (
      direction === "prev" &&
      followKeys &&
      readerSettings.kBehavior === K_BEHAVIOR.BACK
    ) {
      readerLog("step", { direction, turned: true, reason: "kBehavior", ...scrollPosition() });
      goTo("prev");
      return null;
    }
    const intent = scrollIntentRef.current;
    const pending = !sequential && intent !== null && nowMs() - intent.at < SCROLL_INTENT_MS;
    const from = pending ? intent.position : window.scrollY;
    const maxScroll = Math.max(
      0,
      document.documentElement.scrollHeight - window.innerHeight,
    );
    const step =
      readerSettings.jScrollUnit === J_SCROLL_UNIT.PX
        ? readerSettings.jScrollAmount
        : (window.innerHeight * readerSettings.jScrollAmount) / 100;
    const atEdge = direction === "next" ? from >= maxScroll - 1 : from <= 0;
    // A zero step is the one way `j` can look like a dead key: `scrollBy(0)` moves nothing and the
    // page is not at its edge either. Turning is the useful reading of an explicit zero.
    if (atEdge || step <= 0) {
      scrollIntentRef.current = null;
      readerLog("step", {
        direction,
        turned: true,
        atEdge,
        step,
        from: Math.round(from),
        ...scrollPosition(),
      });
      goTo(direction);
      return null;
    }
    const target = Math.min(
      maxScroll,
      Math.max(0, from + (direction === "next" ? step : -step)),
    );
    if (sequential) return target;
    scrollIntentRef.current = { position: target, at: nowMs() };
    readerLog("step", {
      direction,
      turned: false,
      step: Math.round(step),
      from: Math.round(from),
      to: Math.round(target),
      ...scrollPosition(),
    });
    window.scrollTo({ top: target, behavior: "smooth" });
    return null;
  }

  /** Touch infinite scroll reads vertically, so a tap on the lower half scrolls forward by the `j`
   * step and one on the upper half back; the toolbar is a long press instead (see below). */
  /** `tappedPage` is the page image the tap landed on: its own lower half turns forward from it,
   * its upper half back. A tap between pages falls back to the screen's halves and the page at the
   * viewport centre. */
  function onInfiniteScrollTap(clientY: number, tappedPage?: number) {
    // Some browsers (Firefox for Android) still send a click when a pinch lifts; that is no tap.
    if (multiTouchGestureRef.current) return;
    const pageEl = (page: number) =>
      document.querySelector<HTMLElement>(`img[data-page="${page}"]`);
    const tappedRect = tappedPage !== undefined ? pageEl(tappedPage)?.getBoundingClientRect() : undefined;
    const forward = tappedRect
      ? clientY >= tappedRect.top + tappedRect.height / 2
      : clientY >= window.innerHeight / 2;
    // Taps between pages in quick succession continue from the page the last one is still
    // scrolling to.
    const intent = infiniteIntentRef.current;
    const pending = !tappedRect && intent !== null && nowMs() - intent.at < SCROLL_INTENT_MS;
    const fromPage =
      tappedRect && tappedPage !== undefined
        ? tappedPage
        : pending
          ? intent.page
          : (infinitePageAtCentre() ?? currentPage);
    if (!pending) {
      // A page taller than the screen is read through before it turns.
      const rect = pageEl(fromPage)?.getBoundingClientRect();
      if (rect && rect.height > window.innerHeight) {
        const below = rect.bottom - window.innerHeight;
        const above = -rect.top;
        if (forward && below > 1) {
          window.scrollBy({ top: Math.min(window.innerHeight, below), behavior: "smooth" });
          return;
        }
        if (!forward && above > 1) {
          window.scrollBy({ top: -Math.min(window.innerHeight, above), behavior: "smooth" });
          return;
        }
      }
    }
    const nextPage = fromPage + (forward ? 1 : -1);
    if (nextPage > totalPages) {
      infiniteIntentRef.current = null;
      startArchiveTransition("next");
      return;
    }
    const target = nextPage >= 1 ? pageEl(nextPage) : null;
    if (!target) return;
    infiniteIntentRef.current = { page: nextPage, at: nowMs() };
    window.scrollTo({
      top: Math.max(0, Math.round(window.scrollY + infiniteAlignOffset(target.getBoundingClientRect()))),
      behavior: "smooth",
    });
  }

  function goToInfiniteScrollPage(
    fromPage: number,
    target: "prev" | "next",
    {
      fromKey = false,
      sequential = false,
    }: {
      /** A key press continues from the page the previous press is still scrolling to; a click
       * counts from the page it landed on. */
      fromKey?: boolean;
      /** Return the step (its page and scroll position) instead of scrolling there. */
      sequential?: boolean;
    } = {},
  ): { page: number; top: number } | null {
    let offset = target === "next" ? 1 : -1;
    if (readerSettings.mangaMode) offset = -offset;
    const intent = infiniteIntentRef.current;
    const base =
      fromKey && !sequential && intent !== null && nowMs() - intent.at < SCROLL_INTENT_MS
        ? intent.page
        : fromPage;
    const nextPage = base + offset;
    if (nextPage < 1 || nextPage > totalPages) {
      infiniteIntentRef.current = null;
      startArchiveTransition(offset > 0 ? "next" : "prev");
      return null;
    }
    // kBehavior only configures `prev`; next always lands at the top. BACK omits block ("nearest").
    const block: ScrollIntoViewOptions["block"] =
      target === "prev"
        ? readerSettings.kBehavior === K_BEHAVIOR.BACK_BOTTOM
          ? "end"
          : readerSettings.kBehavior === K_BEHAVIOR.BACK_TOP
            ? "start"
            : undefined
        : "start";
    const el = document.querySelector(`[data-page="${nextPage}"]`);
    if (!el) return null;
    if (sequential) {
      const rect = el.getBoundingClientRect();
      const toStart = window.scrollY + rect.top;
      const toEnd = window.scrollY + rect.bottom - window.innerHeight;
      // `scrollIntoView`'s own placement for each `block`; "nearest" moves only as far as needed.
      const top =
        block === "start"
          ? toStart
          : block === "end"
            ? toEnd
            : rect.top < 0
              ? toStart
              : rect.bottom > window.innerHeight
                ? toEnd
                : window.scrollY;
      return { page: nextPage, top };
    }
    infiniteIntentRef.current = { page: nextPage, at: nowMs() };
    el.scrollIntoView({ behavior: "smooth", block });
    return null;
  }

  /** A `j`/`k` press. In the sequential key mode (a reader option) every press runs in full and in
   * order — a `k` among `j`s visibly scrolls back — with a short animation so a burst does not lag
   * far behind the keys; otherwise presses merge into one moving target (`stepOrTurn`). */
  function pressStepKey(direction: "next" | "prev") {
    if (readerSettings.keyRepeat !== KEY_REPEAT.SEQUENTIAL) {
      stepOrTurn(direction);
      return;
    }
    // Bounded, so holding a key down cannot queue a scroll that goes on long after it is released.
    if (stepQueueRef.current.length >= STEP_QUEUE_LIMIT) return;
    stepQueueRef.current.push(direction);
    if (!stepRunningRef.current) void runStepQueue();
  }

  /** Runs one queued press with the reader's state as of this render (hence the ref below). */
  async function runQueuedStep(direction: "next" | "prev") {
    if (readerSettings.infiniteScroll) {
      const from = stepPageRef.current ?? currentPage;
      const step = goToInfiniteScrollPage(from, direction, { sequential: true });
      if (!step) {
        stepPageRef.current = null;
        return;
      }
      stepPageRef.current = step.page;
      await animateScrollTo(step.top, () => stepCancelledRef.current);
      return;
    }
    const pageBefore = currentPageRef.current;
    const target = stepOrTurn(direction, "key", true);
    if (target === null) {
      // The page turned: the next press must measure the new page, so wait until it is the
      // current one, its picture has decoded and the scroll has come to rest (bounded, in case a
      // turn went nowhere — the first page's `k`).
      let lastY = -1;
      let still = 0;
      await waitFor(() => {
        still = Math.abs(window.scrollY - lastY) < 1 ? still + 1 : 0;
        lastY = window.scrollY;
        // Both pictures in a two-page spread: the new page can be either one.
        const decoded = [leftImgRef.current, rightImgRef.current].every(
          (img) => !img || (img.complete && img.naturalHeight > 0),
        );
        return currentPageRef.current !== pageBefore && decoded && still >= 3;
      }, TURN_SETTLE_TIMEOUT_MS);
      return;
    }
    await animateScrollTo(target, () => stepCancelledRef.current);
  }
  const runQueuedStepRef = useRef(runQueuedStep);
  useEffect(() => {
    runQueuedStepRef.current = runQueuedStep;
  });
  useEffect(() => {
    // Presses queued for one archive must not carry over into the next.
    stepQueueRef.current = [];
    stepPageRef.current = null;
  }, [archiveId]);

  async function runStepQueue() {
    stepRunningRef.current = true;
    stepCancelledRef.current = false;
    // The reader's own touch, click or wheel takes over from the queue (keys keep queueing).
    const takeOver = () => {
      stepCancelledRef.current = true;
      stepQueueRef.current = [];
    };
    const INPUT_EVENTS = ["pointerdown", "touchstart", "wheel"] as const;
    INPUT_EVENTS.forEach((type) =>
      window.addEventListener(type, takeOver, { capture: true, passive: true }),
    );
    try {
      for (let next = stepQueueRef.current.shift(); next; next = stepQueueRef.current.shift()) {
        await runQueuedStepRef.current(next);
      }
    } finally {
      INPUT_EVENTS.forEach((type) =>
        window.removeEventListener(type, takeOver, { capture: true }),
      );
      stepRunningRef.current = false;
      stepPageRef.current = null;
    }
  }

  useEffect(() => {
    if (!archiveTransition) return;
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      document.body.style.overflow = prevOverflow;
    };
  }, [archiveTransition]);

  const queryClient = useQueryClient();

  /** Switches the reader to the archive a duplicate-page rewrite produced without a full page
   *  load. A Tankoubon keeps its route id, so its new member pages are written into the cache and
   *  the reader stays mounted; a single archive is prefetched and navigated to inside the SPA with
   *  the overview reopened. */
  async function handleArchiveReplaced(
    input: DuplicatePagesReplacement | DuplicatePagesReplacement[],
  ) {
    if (!archiveId) return;
    const replacements = Array.isArray(input) ? input : [input];
    if (replacements.length === 0) return;
    const oldChapters = tankReading.chapters;
    const tankReplacements = replacements.map((entry) => ({
      oldArchiveId: entry.response.previous_archive_id,
      groups: entry.report.groups,
      removedPages: entry.removedPages,
      newPageCount: entry.response.page_count,
    }));
    setReplacingArchive(true);
    try {
      if (isTank) {
        const mappedPage = mapTankPageAfterDuplicateBatch(currentPage, oldChapters, tankReplacements);
        const [fullData, filesResponses] = await Promise.all([
          fetchJson<TankoubonFullResponse>(
            `/tankoubons/${encodeURIComponent(archiveId)}/full?page=-1`,
          ),
          Promise.all(
            replacements.map((entry) =>
              fetchJson<ArchiveFilesResponse>(
                `/archives/${encodeURIComponent(entry.response.archive_id)}/files`,
              ),
            ),
          ),
        ]);
        replacements.forEach((entry, index) => {
          queryClient.setQueryData(["archive-pages", entry.response.archive_id], filesResponses[index]);
        });
        queryClient.setQueryData(["tankoubon-full", archiveId], fullData);
        setPageOverride(mappedPage);
        setPinnedPages((pins) =>
          pins.map((pin) => ({
            ...pin,
            page: mapTankPageAfterDuplicateBatch(pin.page, oldChapters, tankReplacements),
          })),
        );
        setReplacementVersion((version) => version + 1);
        for (const entry of replacements) {
          invalidateAfterArchiveReplacement(queryClient, entry.response.previous_archive_id);
        }
        return;
      }

      const { response: result, report, removedPages } = replacements[0];
      const mappedPage = mapDuplicatePageAfterRemoval(currentPage, report.groups, removedPages);
      const [metadata, pagesData] = await Promise.all([
        fetchJson<ArchiveMetadata>(`/archives/${encodeURIComponent(result.archive_id)}/metadata`),
        fetchJson<ArchiveFilesResponse>(
          `/archives/${encodeURIComponent(result.archive_id)}/files`,
        ),
      ]);
      queryClient.setQueryData(["archive", result.archive_id], metadata);
      queryClient.setQueryData(["archive-pages", result.archive_id], pagesData);
      invalidateAfterArchiveReplacement(queryClient, result.previous_archive_id, [
        "tankoubon-full",
      ]);
      navigate(`${routes.reader(result.archive_id)}?p=${mappedPage}&overview=1`, {
        replace: true,
      });
    } finally {
      setReplacingArchive(false);
    }
  }

  useEffect(() => {
    // A quick-view gallery is not in the library, so nothing can be recommended against it.
    if (!archiveId || quickView) return;
    void queryClient.prefetchQuery({
      queryKey: RECS_QUERY_KEY(archiveId),
      staleTime: 60_000,
      gcTime: RECS_GC_MS,
      queryFn: () =>
        fetch(
          `/api/reader/recommendations/${encodeURIComponent(archiveId)}?limit=10`,
        ).then((r) => (r.ok ? r.json() : null)),
    });
  }, [archiveId, queryClient, isTank, quickView]);

  function startArchiveTransition(direction: "prev" | "next") {
    // Queued key presses belonged to the archive being left.
    stepQueueRef.current = [];
    // Cached (prefetched) shortlist opens instantly; otherwise show the skeleton while the
    // fetch runs.
    const cached = archiveId
      ? queryClient.getQueryData<{
          recommendations?: {
            archive_id: string;
            title: string;
            score: number;
            isnew: boolean;
            is_read: boolean;
            is_tank: boolean;
            extension?: string;
          }[];
        }>(RECS_QUERY_KEY(archiveId))
      : undefined;
    setArchiveTransition({
      direction,
      unratedAtOpen: currentRating(metadata.data?.tags ?? "") === 0,
      recommendations: cached?.recommendations ?? null,
    });
    if (!archiveId || cached || quickView) return;
    void queryClient
      .fetchQuery({
        queryKey: RECS_QUERY_KEY(archiveId),
        staleTime: 60_000,
        gcTime: RECS_GC_MS,
        queryFn: () =>
          fetch(
            `/api/reader/recommendations/${encodeURIComponent(archiveId)}?limit=10`,
          ).then((r) => (r.ok ? r.json() : null)),
      })
      .then((data) => {
        setArchiveTransition((prev) =>
          prev
            ? {
                ...prev,
                recommendations: data?.recommendations ?? [],
              }
            : prev,
        );
      })
      .catch(() => {
        setArchiveTransition((prev) =>
          prev ? { ...prev, recommendations: [] } : prev,
        );
      });
  }

  // Infinite scroll: scrolling on past the bottom opens the end-of-archive overlay, as a tap there
  // does. A fling that only arrives at the bottom must not: its momentum keeps sending scroll and
  // wheel events, so a gesture counts only once the page has been still at the bottom for a moment.
  const startArchiveTransitionRef = useRef(startArchiveTransition);
  useEffect(() => {
    startArchiveTransitionRef.current = startArchiveTransition;
  });
  useEffect(() => {
    if (!readerSettings.infiniteScroll || archiveTransition || overlay) return;
    /** Still at the bottom for this long before a new gesture counts. */
    const SETTLED_MS = 250;
    /** Finger travel, or summed wheel delta, past the bottom that opens the overlay. */
    const PULL_PX = 48;
    let lastMotion = performance.now();
    let wheelPull = 0;
    let touchStartY: number | null = null;
    const atBottom = () =>
      window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 1;
    const settled = () => atBottom() && performance.now() - lastMotion >= SETTLED_MS;
    // Only on the pages themselves: a sheet, menu or toolbar over them is its own surface.
    // (`.infinite-scroll` is also on `<body>`, so the page column is tested by its ref.)
    const onPages = (target: EventTarget | null) =>
      target instanceof Node && infiniteScrollRootRef.current?.contains(target) === true;
    const open = () => {
      wheelPull = 0;
      touchStartY = null;
      startArchiveTransitionRef.current("next");
    };

    const onScroll = () => {
      lastMotion = performance.now();
      wheelPull = 0;
    };
    const onWheel = (e: WheelEvent) => {
      if (e.deltaY <= 0 || !onPages(e.target)) {
        wheelPull = 0;
        return;
      }
      if (!settled()) {
        // A momentum stream at the bottom moves nothing, so it is its own motion.
        lastMotion = performance.now();
        wheelPull = 0;
        return;
      }
      wheelPull += e.deltaMode === WheelEvent.DOM_DELTA_LINE ? e.deltaY * 16 : e.deltaY;
      if (wheelPull >= PULL_PX) open();
    };
    const onTouchStart = (e: TouchEvent) => {
      touchStartY =
        e.touches.length === 1 && onPages(e.target) && settled() ? e.touches[0].clientY : null;
    };
    const onTouchMove = (e: TouchEvent) => {
      if (touchStartY === null) return;
      if (e.touches.length !== 1) {
        touchStartY = null;
        return;
      }
      if (touchStartY - e.touches[0].clientY >= PULL_PX) open();
    };
    const onTouchEnd = () => {
      touchStartY = null;
    };

    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("wheel", onWheel, { passive: true });
    window.addEventListener("touchstart", onTouchStart, { passive: true });
    window.addEventListener("touchmove", onTouchMove, { passive: true });
    window.addEventListener("touchend", onTouchEnd, { passive: true });
    window.addEventListener("touchcancel", onTouchEnd, { passive: true });
    return () => {
      window.removeEventListener("scroll", onScroll);
      window.removeEventListener("wheel", onWheel);
      window.removeEventListener("touchstart", onTouchStart);
      window.removeEventListener("touchmove", onTouchMove);
      window.removeEventListener("touchend", onTouchEnd);
      window.removeEventListener("touchcancel", onTouchEnd);
    };
  }, [readerSettings.infiniteScroll, archiveTransition, overlay]);

  // Headless hides the chrome, so the page's own click surface no longer covers the screen: the
  // whole viewport becomes the turn target, split down the middle like the page itself. The image
  // link already turns pages and calls `preventDefault`, the loading placeholder does the same, and
  // the floating fit control stays out of the exclusion list, so nothing turns twice or fights the
  // mode menu. A click there does what a click on the page would: scroll by the `j`/`k` step and
  // turn only at the edge, and in infinite scroll the page images' own scroll-then-turn. It closes
  // over this render's page, hence the ref instead of re-subscribing.
  function turnFromOutside(clientX: number, clientY: number) {
    const target = clientX < window.innerWidth / 2 ? "prev" : "next";
    if (!readerSettings.infiniteScroll) {
      stepOrTurn(target, "click");
    } else if (!supportsHover) {
      onInfiniteScrollTap(clientY);
    } else {
      // A vertical strip of pages turns by the screen's lower/upper half, exactly as J/K do;
      // left/right halves beside a column of pages read as two unrelated controls.
      pressStepKey(clientY >= window.innerHeight / 2 ? "next" : "prev");
    }
  }
  const turnFromOutsideRef = useRef(turnFromOutside);
  useEffect(() => {
    turnFromOutsideRef.current = turnFromOutside;
  });
  // Where the gesture started decides whether it may turn a page. A backdrop that dismisses its
  // modal on press deletes it before the click is dispatched, and the browser then delivers that
  // click to whatever is under the pointer by then — the reading surface. So the click's own
  // target cannot answer this question.
  const turnBlockedRef = useRef(false);
  useEffect(() => {
    if (!headless) return;
    /** True when the event came from inside a custom element — dev overlays (Vite's checker badge)
     *  and browser extensions draw in their own shadow DOM, where the event's target is only the
     *  host tag and the fixed layer inside it is invisible to the ancestor walk below. */
    function fromForeignElement(e: Event): boolean {
      return e
        .composedPath()
        .some((node) => node instanceof HTMLElement && node.tagName.includes("-"));
    }
    /** True when the element belongs to a control or to an overlay/menu/dialog layer — the fixed
     * ancestor walk catches the plain-div backdrops no selector can name. */
    function inOtherLayer(target: HTMLElement | null): boolean {
      if (
        target?.closest?.(
          '.reader-headless-controls,a,button,input,select,textarea,label,[role="menu"],[role="menuitem"],[role="menuitemcheckbox"],[role="dialog"]',
        )
      ) {
        return true;
      }
      // Stops before the reader's own container: a fullscreen element is `position: fixed` by the
      // user agent, and counting it would swallow every tap that is not on a link — including the
      // blank margins above and below a headless page.
      for (
        let el: HTMLElement | null = target;
        el && el !== document.body && el !== containerRef.current;
        el = el.parentElement
      ) {
        if (getComputedStyle(el).position === "fixed") return true;
      }
      return false;
    }
    function onPointerDown(e: PointerEvent) {
      turnBlockedRef.current =
        overlay !== null || fromForeignElement(e) || inOtherLayer(e.target as HTMLElement | null);
    }
    function onClick(e: MouseEvent) {
      const blocked = turnBlockedRef.current;
      turnBlockedRef.current = false;
      if (blocked) return;
      if (overlay !== null) return;
      if (e.defaultPrevented) return;
      if (fromForeignElement(e) || inOtherLayer(e.target as HTMLElement | null)) return;
      turnFromOutsideRef.current(e.clientX, e.clientY);
    }
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("click", onClick);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("click", onClick);
    };
  }, [headless, overlay]);

  async function readAdjacentArchive(direction: "prev" | "next") {
    const adjacentId = resolveAdjacentArchive(navState, direction);
    if (!adjacentId) {
      toast({
        text:
          direction === "prev"
            ? (t("reader.thisIsTheFirstArchive") ?? undefined)
            : (t("reader.thisIsTheLastArchive") ?? undefined),
      });
      return;
    }
    if (autoNextActive) sessionStorage.setItem("autoNextPage", "true");
    window.location.assign(`/reader/${adjacentId}`);
  }

  function selectPage(page: number) {
    setPageOverride(clamp(page, 1, totalPages || 1));
    setOverlay(null);
    if (readerSettings.infiniteScroll) {
      document
        .querySelector(`[data-page="${page}"]`)
        ?.scrollIntoView({ block: "start" });
    } else {
      window.scrollTo({ top: 0, behavior: "smooth" });
    }
  }

  function onImageError(e: React.SyntheticEvent<HTMLImageElement>) {
    const img = e.currentTarget;
    // Do not leave the preview covering an image that failed: show the (browser-default) broken
    // state instead of pretending the page is still loading.
    const page = Number(img.dataset.page ?? "0");
    if (page > 0) {
      mainReadyRef.current[page] = true;
      setMainReady((prev) => (prev[page] ? prev : { ...prev, [page]: true }));
      setInfiniteFailedPages((prev) => (prev[page] ? prev : { ...prev, [page]: true }));
    }
    // A failed JXL load means the capability probe lied (Firefox Android decodes some samples but
    // not every page). Downgrade this tab to WebP and retry the same URL once, so the reader never
    // leaves a page blank just because the better codec was chosen for it.
    // Only a page this reader explicitly asked for as JXL can be a codec failure: the archive's
    // own file name is nowhere in the URL, so matching on a name would downgrade the whole tab
    // because some page happened to be called something-jxl.jpg.
    const requestedFormat = (() => {
      if (!img.src.includes("optimize=1")) return null;
      try {
        return new URL(img.src).searchParams.get("format");
      } catch {
        return null;
      }
    })();
    if (requestedFormat === "jxl") {
      markJxlUndecodable();
      const retry = new URL(img.src);
      retry.searchParams.set("format", getImageCapabilityHeader());
      img.src = retry.toString();
      return;
    }
    if (img.src.includes("optimize=1")) return;
    const parsed = new URL(img.src);
    if (!parsed.searchParams.has("path")) return;
    parsed.searchParams.set("optimize", "1");
    img.src = parsed.toString();
  }

  function onImageLoad(
    page: number,
    e: React.SyntheticEvent<HTMLImageElement>,
  ) {
    const img = e.currentTarget;
    const isWide = img.naturalWidth > img.naturalHeight;
    const isPreview = pageTinyBlobsRef.current.get(page) === img.src;
    // Preview/tiny images share the page's aspect ratio, so they may drive the spread layout, but
    // they must never be reported as the final file info (user requirement: no preview dimensions
    // or size in the UI). The full image's own onLoad later fills in dimensions/size.
    setWidespreads((prev) =>
      prev[page] === isWide ? prev : { ...prev, [page]: isWide },
    );
    if (isPreview) return;
    mainReadyRef.current[page] = true;
    setMainReady((prev) => (prev[page] ? prev : { ...prev, [page]: true }));
    if (readerSettings.fitMode === FIT_MODE.FIT_HEIGHT) {
      setMeasureTick((tick) => tick + 1);
    }
    if (img.naturalWidth > 0 && img.naturalHeight > 0) {
      lastDimsRef.current = { width: img.naturalWidth, height: img.naturalHeight };
    }
    // Start the sweep only once the page is genuinely paintable: `onLoad` reports dimensions while
    // the decoder is still producing the bitmap, and erasing the preview over a half-decoded page
    // was exactly the "flash" this animation exists to prevent. `decode()` resolves when the image
    // is ready to paint; the double rAF then waits for the frame that actually contains it.
    if (pageTinyBlobsRef.current.has(page)) {
      const renderedHeight = img.getBoundingClientRect().height || img.naturalHeight;
      const duration = wipeDuration(renderedHeight);
      const beginWipe = () => {
        requestAnimationFrame(() => {
          requestAnimationFrame(() => {
            setWipeMs((prev) => (prev[page] ? prev : { ...prev, [page]: duration }));
            setWipeOn((prev) => (prev[page] ? prev : { ...prev, [page]: true }));
          });
        });
      };
      void Promise.resolve(img.decode()).then(beginWipe, beginWipe);
    }
    setPageDimensions((prev) => ({
      ...prev,
      [page]: { width: img.naturalWidth, height: img.naturalHeight },
    }));
    // There is a bitmap on screen now, so a later page turn has something to keep visible while
    // the next page streams.
    displayedAnythingRef.current = true;
    const timing = performance
      .getEntriesByName(img.currentSrc || img.src)
      .at(-1) as PerformanceResourceTiming | undefined;
    if (timing && timing.encodedBodySize > 0) {
      const kb = Math.floor(timing.encodedBodySize / 1024);
      setServedSizesKb((prev) => (prev[page] === kb ? prev : { ...prev, [page]: kb }));
    }
    // Same URL the `<img>` itself loaded (see the file-info note in the prefetch effect above):
    // the served-size header only exists for the cache entry this exact variant writes.
    const originalUrl = pageStreamUrl(page) ?? pages.data?.pages[page - 1]?.url ?? img.src;
    // One cache-bypassing HEAD per painted page, which also fills in the entry size if the earlier
    // HEAD has not. Deliberately unconditional: this request is what
    // makes the numbers *final*, because the conversion that just produced these bytes is what
    // writes the cache entry (and its size) the first HEAD could not have seen. Gating it on "no
    // info yet" left pages stuck on their entry size whenever a fast page turn raced the earlier
    // request (real report, 2026-11-04: flipping quickly showed the plain line).
    if (!servedInfoReverifiedRef.current.has(page)) {
      servedInfoReverifiedRef.current.add(page);
      void fetchPageFileInfo(originalUrl, { fresh: true }).then(({ sizeKb, resized: info }) => {
        if (sizeKb !== null) {
          setPageSizesKb((prev) => (prev[page] !== undefined ? prev : { ...prev, [page]: sizeKb }));
        }
        // Store the `null` too: a fresh HEAD saying "served as-is" is a *settled* answer, and the
        // bar can then show the plain line without waiting forever. A cached HEAD's `null` is not
        // trusted (it can predate the page's conversion), which is why the prefetch above ignores
        // it.
        setResizedPageInfo((prev) => ({ ...prev, [page]: info }));
      });
    }
  }

  const infiniteScrollOn = readerSettings.infiniteScroll;
  /** In infinite scroll, the page at mid-screen and where its top was before a fullscreen switch:
   * the viewport's height changes with it, and the page is put back in place afterwards. */
  const fullscreenAnchorRef = useRef<{ el: HTMLElement; top: number } | null>(null);
  /** Whether the current or last touch gesture had a second finger down at any point. */
  const multiTouchGestureRef = useRef(false);
  const setFullscreen = useCallback(
    (on: boolean) => {
      if (on === !!document.fullscreenElement) return;
      fullscreenAnchorRef.current = null;
      if (infiniteScrollOn) {
        const mid = window.innerHeight / 2;
        for (const el of document.querySelectorAll<HTMLElement>(".infinite-scroll img[data-page]")) {
          const r = el.getBoundingClientRect();
          if (r.top <= mid && r.bottom >= mid) {
            fullscreenAnchorRef.current = { el, top: r.top };
            break;
          }
        }
      }
      if (on) {
        // Infinite scroll scrolls the document, so the document goes fullscreen. A fullscreen
        // element is pinned to the viewport and does not scroll: with the reader container
        // there, the view jumped to the first page and stopped scrolling.
        const target = infiniteScrollOn ? document.documentElement : containerRef.current;
        target?.requestFullscreen?.().catch(() => undefined);
      } else {
        document.exitFullscreen?.().catch(() => undefined);
      }
    },
    [infiniteScrollOn],
  );

  function toggleFullScreen() {
    setFullscreen(!document.fullscreenElement);
  }

  useEffect(() => {
    let frames = 0;
    let raf = 0;
    // The viewport settles over a few frames (browser chrome sliding away), so the anchored page
    // is re-placed on each of them.
    const restore = () => {
      const anchor = fullscreenAnchorRef.current;
      if (!anchor || !anchor.el.isConnected) return;
      const drift = anchor.el.getBoundingClientRect().top - anchor.top;
      if (Math.abs(drift) >= 1) window.scrollBy(0, drift);
      if (++frames < 20) raf = requestAnimationFrame(restore);
      else fullscreenAnchorRef.current = null;
    };
    function onFullscreenChange() {
      setIsFullscreen(document.fullscreenElement !== null);
      cancelAnimationFrame(raf);
      frames = 0;
      raf = requestAnimationFrame(restore);
    }
    document.addEventListener("fullscreenchange", onFullscreenChange);
    return () => {
      cancelAnimationFrame(raf);
      document.removeEventListener("fullscreenchange", onFullscreenChange);
    };
  }, []);

  // Touch screens have no fullscreen button while headless, and no keyboard for `f`. Two fingers
  // swiping up enter fullscreen, down leave it; the first movement past the threshold decides and
  // nothing repeats until the fingers lift. Both fingers must travel the same way: a pinch moves
  // them apart, and its midpoint drifting (thumb further than finger) used to read as a swipe.
  // The move listener is non-passive so that two fingers can be kept from scrolling at all.
  useEffect(() => {
    if (supportsHover) return;
    const SWIPE_PX = 60;
    let start: [number, number] | null = null;
    let done = false;
    function onTouchStart(e: TouchEvent) {
      // A new gesture starts with one finger down; a second one makes the whole gesture multi-touch.
      multiTouchGestureRef.current = e.touches.length > 1;
      done = false;
      start = e.touches.length === 2 ? [e.touches[0].clientY, e.touches[1].clientY] : null;
    }
    function onTouchMove(e: TouchEvent) {
      // Two fingers never scroll the reader: with pinch-zoom off (`#i3`'s `touch-action`), a pinch
      // in Firefox for Android moved the page dozens of images away (cause in Firefox unknown).
      if (e.touches.length >= 2 && e.cancelable) e.preventDefault();
      if (start === null || done || e.touches.length !== 2) return;
      const d0 = e.touches[0].clientY - start[0];
      const d1 = e.touches[1].clientY - start[1];
      // Fingers parting or closing by more than they travel together: a pinch, ignored to the end.
      if (Math.abs(d0 - d1) > Math.max(30, Math.min(Math.abs(d0), Math.abs(d1)))) {
        done = true;
        return;
      }
      if (Math.sign(d0) !== Math.sign(d1) || Math.min(Math.abs(d0), Math.abs(d1)) < SWIPE_PX) return;
      e.preventDefault();
      done = true;
      setFullscreen(d0 < 0);
    }
    function onTouchEnd() {
      start = null;
      done = false;
    }
    document.addEventListener("touchstart", onTouchStart, { passive: true });
    document.addEventListener("touchmove", onTouchMove, { passive: false });
    document.addEventListener("touchend", onTouchEnd);
    document.addEventListener("touchcancel", onTouchEnd);
    return () => {
      document.removeEventListener("touchstart", onTouchStart);
      document.removeEventListener("touchmove", onTouchMove);
      document.removeEventListener("touchend", onTouchEnd);
      document.removeEventListener("touchcancel", onTouchEnd);
    };
  }, [supportsHover, setFullscreen]);

  async function goRandom() {
    const id = await fetchRandomArchiveId();
    if (id) navigate(routes.reader(id));
  }

  async function handleDeleteEmptyTankoubon() {
    if (
      !archiveId ||
      !(await confirmDialog(t("reader.confirmDeleteTankoubon") ?? ""))
    ) {
      return;
    }
    await deleteTankoubon.mutateAsync(archiveId);
    navigate(routes.library());
  }

  function cleanCache() {
    // Tank mode loops every member archive's thumbnail-regen endpoint.
    if (isTank) {
      generateThumbnailsForArchives.mutate(
        tankReading.chapters.map((c) => c.arcId),
      );
    } else {
      generateThumbnails.mutate();
    }
    window.location.reload();
  }

  function retranslatePage() {
    if (!translationArchiveId) return;
    // Drop this page's detection/text/render caches server-side and the locally composited copy,
    // then let the overlay re-run in place. A full `window.location.reload()` here threw away the
    // scroll position, prefetched images and reader settings for a single-page action.
    void fetch(
      `/api/archives/${encodeURIComponent(translationArchiveId)}/page/${currentPage}/translation`,
      { method: "DELETE" },
    )
      .then(() => invalidateCachedPage(translationArchiveId, currentPage))
      .catch(() => {})
      .finally(() => setTranslationRefreshToken((token) => token + 1));
  }

  async function acquireWakeLock() {
    if (wakeLockRef.current) return;
    const nav = navigator as Navigator & {
      wakeLock?: { request(type: "screen"): Promise<WakeLockSentinelLike> };
    };
    if (!nav.wakeLock) return;
    try {
      const sentinel = await nav.wakeLock.request("screen");
      sentinel.addEventListener("release", () => {
        wakeLockRef.current = null;
      });
      wakeLockRef.current = sentinel;
    } catch {
      // Wake lock is a nice-to-have; a denial (e.g. backgrounded tab) shouldn't break the slideshow.
    }
  }

  function releaseWakeLock() {
    wakeLockRef.current?.release().catch(() => undefined);
    wakeLockRef.current = null;
  }

  function stopAutoNextPage() {
    setAutoNextActive(false);
    releaseWakeLock();
  }

  function startAutoNextPage() {
    if (readerSettings.autoNextPageInterval <= 0) {
      toast({
        heading: t("reader.startingAutoNextPageFailed") ?? undefined,
        text: t("reader.pleaseSetTheAutoNext") ?? undefined,
        icon: "error",
        hideAfter: TOAST_DURATION_MS,
      });
      return;
    }
    setAutoNextCountdown(Math.trunc(readerSettings.autoNextPageInterval));
    setAutoNextActive(true);
    void acquireWakeLock();
  }

  function toggleAutoNextPage() {
    if (autoNextActive) stopAutoNextPage();
    else startAutoNextPage();
  }

  useEffect(() => {
    if (!autoNextActive) return;
    const id = window.setInterval(() => {
      setAutoNextCountdown((prev) => {
        if (prev > 1) return prev - 1;
        const atLastPage = readerSettings.mangaMode
          ? currentPage === 1
          : currentPage === totalPages;
        if (atLastPage) {
          if (navState.ids.length > 0) {
            void readAdjacentArchive(
              readerSettings.mangaMode ? "prev" : "next",
            );
          }
          setAutoNextActive(false);
          releaseWakeLock();
        } else {
          goTo(readerSettings.mangaMode ? "prev" : "next");
        }
        return Math.trunc(readerSettings.autoNextPageInterval);
      });
    }, 1000);
    return () => window.clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    autoNextActive,
    currentPage,
    totalPages,
    readerSettings.mangaMode,
    readerSettings.autoNextPageInterval,
  ]);

  useEffect(() => {
    if (!autoNextActive || totalPages === 0) return;
    sessionStorage.removeItem("autoNextPage");
    void acquireWakeLock();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [archiveId, totalPages]);

  // A real scroll input takes over from a step that is still animating: without this, the next
  // `j`/`k` would measure from the stale committed position and jump.
  useEffect(() => {
    function release() {
      scrollIntentRef.current = null;
    }
    window.addEventListener("wheel", release, { passive: true });
    window.addEventListener("touchmove", release, { passive: true });
    return () => {
      window.removeEventListener("wheel", release);
      window.removeEventListener("touchmove", release);
    };
  }, []);

  useEffect(() => releaseWakeLock, []);

  useEffect(() => {
    if (!readerDebugEnabled()) return;
    let lastY = Math.round(window.scrollY);
    let timer: number | undefined;
    function onScroll() {
      if (timer !== undefined) return;
      timer = window.setTimeout(() => {
        timer = undefined;
        const position = scrollPosition();
        if (position.y === lastY) return;
        lastY = position.y;
        readerLog("scroll", position);
      }, 150);
    }
    window.addEventListener("scroll", onScroll, { passive: true });

    return () => {
      window.removeEventListener("scroll", onScroll);
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, []);

  const pageBookmarks = (bookmarks.data ?? []).filter((b) => b.page === currentPage);
  const quickBookmark = pageBookmarks.find((b) => b.quick);
  const normalBookmark = pageBookmarks.find((b) => !b.quick);
  // The two kinds are separate records: the toolbar mirrors whichever kind a press would write,
  // and each one is toggled on its own without touching the other.
  const currentBookmark = readerSettings.bookmarkKind === BOOKMARK_KIND.QUICK ? quickBookmark : normalBookmark;
  const isPageBookmarked = currentBookmark !== undefined;

  async function toggleBookmark({
    announce = false,
    quick = readerSettings.bookmarkKind === BOOKMARK_KIND.QUICK,
    setDefault = false,
  }: { announce?: boolean; quick?: boolean; setDefault?: boolean } = {}) {
    if (!loggedIn) {
      const template = t("reader.aHrefUrlLogin") ?? "";
      toast({
        text: template.replace("${url}", "/login"),
        html: true,
        icon: "warning",
        hideAfter: TOAST_DURATION_MS,
      });
      return;
    }
    if (!archiveId) return;
    // Each kind is its own record, so a press toggles only its own: ordinary and quick bookmarks
    // can sit on the same page, and removing one leaves the other alone.
    const held = quick ? quickBookmark : normalBookmark;
    try {
      if (held) {
        await removeBookmark.mutateAsync({ archiveId, page: currentPage, quick });
        if (announce) {
          toast({
            heading:
              (quick
                ? t("reader.quickBookmarkRemoved", { page: currentPage })
                : t("reader.bookmarkRemoved", { page: currentPage })) ?? undefined,
            icon: "info",
          })
        }
      } else {
        await addBookmark.mutateAsync({ archiveId, page: currentPage, quick });
        if (announce) {
          toast({
            heading: quick
              ? t("reader.quickBookmarkAdded", { page: currentPage }) ?? undefined
              : t("reader.bookmarkAdded", { page: currentPage }) ?? undefined,
            icon: "success",
          })
        }
      }
      // Picking a kind explicitly from the dropdown makes it the default; the shortcuts never do,
      // or `b` would follow `Alt+B` and the two keys would end up writing the same kind.
      if (setDefault) {
        updateReaderSettings({
          bookmarkKind: quick ? BOOKMARK_KIND.QUICK : BOOKMARK_KIND.NORMAL,
        });
      }
    } catch (err) {
      // A failed write used to reject into nothing (`void toggleBookmark()`): in headless reading
      // there is no toolbar icon to notice it either, so say it out loud when nothing else can.
      if (announce) {
        toast({ text: err instanceof Error ? err.message : String(err), icon: "error" })
      }
    }
  }

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if ((e.target as HTMLElement)?.tagName === "INPUT") return;
      // Logged before any branch handles the key: the question these diagnostics answer is "did
      // the key arrive at all", which a log inside `j`'s own case would answer falsely.
      readerLog("key", {
        key: e.key,
        shift: e.shiftKey,
        modifier: e.ctrlKey || e.metaKey || e.altKey,
        repeat: e.repeat,
        overlay,
        headless,
        page: currentPage,
        ...scrollPosition(),
      });

      // With Ctrl/Cmd/Alt held the key belongs to the browser or the OS (Ctrl+K search, Ctrl+F,
      // Alt+←), not to the reader. Ctrl/Cmd+P is the one combination the reader claims.
      // Firefox opens its menu bar on a bare Alt press and then routes Alt+B to the Bookmarks
      // menu, so the bare-Alt keydown is swallowed here; that keeps Alt+B on the reader.
      if (e.key === "Alt" && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
        e.preventDefault();
        return;
      }
      // Alt+B is the shortcut for the *other* bookmark kind, so it has to be claimed here: the
      // blanket "modifier means browser" rule below would otherwise swallow it.
      const altBookmark =
        e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === "b";
      if (altBookmark) e.preventDefault();
      const claimed =
        ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "p") || altBookmark;
      if ((e.ctrlKey || e.metaKey || e.altKey) && !claimed) return;

      // The chapter OSD owns the keyboard while it is open: arrows/space must not fall through to
      // the page-turning shortcuts on the reader behind it.
      if (overlay === "chapters") {
        e.preventDefault();
        if (e.key === "Escape" || e.key === "t" || e.key === "T") {
          setOverlay(null);
          return;
        }
        if (e.key === "ArrowDown" || e.key === "j" || e.key === "ArrowUp" || e.key === "k") {
          // Scroll the list itself; the page behind must not move while the OSD is open.
          const panel = chapterOsdRef.current;
          if (panel) {
            const direction = e.key === "ArrowDown" || e.key === "j" ? 1 : -1;
            panel.scrollBy({
              top: direction * Math.max(64, Math.round(panel.clientHeight * 0.6)),
              behavior: "smooth",
            });
          }
          return;
        }
        if (/^[0-9]$/.test(e.key)) {
          // 0 is the first chapter, matching the keycaps the OSD shows.
          const target = chapterGroups[Number(e.key)];
          if (target) selectPage(target.page);
        }
        return;
      }

      // While the boundary overlay is open, only Escape (cancel) acts — navigation shortcuts
      // firing on the locked page behind it were a live bug.
      if (archiveTransition) {
        if (e.key === "Escape") {
          setArchiveTransition(null);
        }
        return;
      }

      // Over an open panel the page is not being read: only Escape and the panel's own toggle key
      // act, so Home/End, arrows, M, N and the rest go to the panel instead of the page behind it.
      if (overlay === "archive") {
        if (helpOverOverview) {
          if (e.key === "Escape" || e.key === "?") setHelpOverOverview(false);
          return;
        }
        if (e.key === "?") {
          setHelpOverOverview(true);
          return;
        }
        // Shift+Tab still moves focus backwards; plain Tab is the file-name/chapter view.
        if (
          e.key === "Tab" &&
          !e.shiftKey &&
          !(e.target as HTMLElement)?.closest?.('textarea, [contenteditable="true"]')
        ) {
          e.preventDefault();
          setOverviewPageLabels((prev) => !prev);
          return;
        }
      }
      if (overlay !== null) {
        const toggleKey =
          overlay === "settings"
            ? null
            : {
                archive: "q",
                help: "?",
                goto: "g",
                marks: "B",
              }[overlay];
        const closesSettings =
          overlay === "settings" && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "p";
        if (e.key !== "Escape" && e.key !== toggleKey && !closesSettings) return;
      } else if (document.querySelector('[role="dialog"], [role="alertdialog"]')) {
        // Any other modal (a confirm, the split panel) owns the keyboard, Escape included.
        return;
      }

      if (e.key === ",") {
        void readAdjacentArchive("prev");
        return;
      }
      if (e.key === ".") {
        void readAdjacentArchive("next");
        return;
      }

      switch (e.key) {
        case "Backspace":
          navigate(routes.library());
          return;
        // Headless only: with the chrome visible, Home/End meaning "scroll the document" is what a
        // reader expects, and there the toolbar already offers the first/last-page arrows.
        case "Home":
        case "End":
          if (!headless) return;
          e.preventDefault();
          if (readerSettings.infiniteScroll) {
            selectPage(e.key === "Home" ? 1 : totalPages);
          } else {
            goTo(e.key === "Home" ? "first" : "last");
          }
          return;
        case "Escape":
          if (markerPlacementMode) {
            setMarkerPlacementMode(false);
            return;
          }
          // A menu row owns Escape while it has focus: that keystroke is "close this menu", and
          // letting it through exited headless mode as a side effect of dismissing the fit menu.
          if (
            (e.target as HTMLElement)?.closest?.(
              '[role="menuitem"],[role="menuitemcheckbox"]',
            )
          ) {
            return;
          }
          // An open overlay owns Escape first: it is something the reader just opened and expects
          // one keystroke to dismiss, whereas leaving headless changes the whole page.
          if (overlay !== null) {
            // Firefox opens its own task manager on Shift+Esc; this keystroke is ours whenever the
            // reader acts on it, so it must not also reach the browser.
            e.preventDefault();
            setOverlay(null);
            return;
          }
          // Headless hides the toolbar, and with it the overview button, so Escape takes over that
          // job there — scrolling to the current page like the button does, unless Shift asks for
          // the plain top-of-the-list overview. Leaving headless is the fit menu's row (or a long
          // press on touch).
          if (headless) {
            e.preventDefault();
            overviewAutoScroll.current = !e.shiftKey;
            setOverlay("archive");
            return;
          }
          return;
        case " ":
          // Headless fits the page to the screen, so there is nothing to scroll: Space toggles the
          // magnifier there instead.
          if (headless) {
            e.preventDefault();
            setMagnifierOn(!magnifierOn);
            return;
          }
          window.scrollBy({
            top: window.innerHeight * 0.8,
            behavior: "smooth",
          });
          return;
        case "j":
          pressStepKey("next");
          return;
        case "k":
          pressStepKey("prev");
          return;
        case "ArrowLeft":
        case "a":
          if (readerSettings.infiniteScroll) {
            if (e.shiftKey) selectPage(1);
            else goToInfiniteScrollPage(currentPage, "prev", { fromKey: true });
          } else {
            goTo(e.shiftKey ? "first" : "prev");
          }
          return;
        case "ArrowRight":
        case "d":
          if (readerSettings.infiniteScroll) {
            if (e.shiftKey) selectPage(totalPages);
            else goToInfiniteScrollPage(currentPage, "next", { fromKey: true });
          } else {
            goTo(e.shiftKey ? "last" : "next");
          }
          return;
        case "b":
        case "B":
          // A quick-view gallery is not in the library: nothing to bookmark, no marks to list.
          if (quickView) return;
          // Shift+B is the whole-book view; `b` writes the kind chosen in the reader options and
          // `Alt+B` always writes the other one, so picking a default never costs the other path.
          if (e.shiftKey) {
            e.preventDefault();
            setOverlay((prev) => (prev === "marks" ? null : "marks"));
            return;
          }
          // Headless hides the toolbar, so the bookmark icon's own state change is the only
          // feedback there would be — the toast is what makes the shortcut answer at all.
          void toggleBookmark({
            announce: headless,
            quick: altBookmark
              ? readerSettings.bookmarkKind !== BOOKMARK_KIND.QUICK
              : readerSettings.bookmarkKind === BOOKMARK_KIND.QUICK,
          });
          return;
        case "f":
          toggleFullScreen();
          return;
        case "g":
          // `preventDefault` so the "g" itself is not typed into the field that opens with focus.
          e.preventDefault();
          setScrubPage(null);
          setOverlay("goto");
          return;
        case "h":
          toggleHeadless();
          return;
        case "?":
          setOverlay((prev) => (prev === "help" ? null : "help"));
          return;
        case "m":
        case "M": {
          // Branch on the modifier, not on `e.key`: Caps Lock (and layouts that report the
          // shifted character) can turn a plain `m` into "M" and vice versa, so keying off the
          // character sent Shift+M to the manga toggle whenever it arrived as "m" — the
          // "Shift+M sometimes does nothing" report.
          if (!e.shiftKey) {
            updateReaderSettings({ mangaMode: !readerSettings.mangaMode });
            return;
          }
          // Headless only (deliberate: the fit modes belong to the no-chrome reading view). Endless
          // scroll applies them too, as its fit menu shows.
          if (!headless) return;
          e.preventDefault();
          const cycle = [FIT_MODE.CONTAINER, FIT_MODE.FIT_WIDTH, FIT_MODE.FIT_HEIGHT] as const;
          const next = cycle[(cycle.indexOf(readerSettings.fitMode) + 1) % cycle.length];
          updateReaderSettings({ fitMode: next });
          // The toolbar's split control highlights `fitAction`, which is a separate piece of state:
          // without this the menu keeps ticking whatever was chosen there last.
          setFitAction(next);
          storeFitAction(next);
          return;
        }
        case "n":
          toggleAutoNextPage();
          return;
        case "o":
        case "O":
          // Plain O opens this page's original full-size image in a background tab; the reader
          // options live on Ctrl/Cmd+P (and the toolbar gear).
          openFullsizeInBackground(originalPageUrlsRef.current.left);
          return;
        case "p":
          // Ctrl/Cmd+P is the options panel (the browser's print dialog is not what a reader
          // wants here); plain P keeps its double-page toggle.
          if (e.ctrlKey || e.metaKey) {
            e.preventDefault();
            setOverlay((prev) => (prev === "settings" ? null : "settings"));
            return;
          }
          updateReaderSettings({
            doublePageMode: !readerSettings.doublePageMode,
          });
          return;
        case "q":
          // Same "show me where I am" intent as the toolbar button and Esc.
          overviewAutoScroll.current = true;
          setOverlay((prev) => (prev === "archive" ? null : "archive"));
          return;
        case "r":
          void goRandom();
          return;
        case "s":
          if (!readerSettings.infiniteScroll && loggedIn)
            setMarkerPlacementMode(true);
          return;
        case "Tab":
          // Headless only: the toolbar already carries this line when the chrome is visible.
          if (!headless) return;
          e.preventDefault();
          setShowHeadlessFileInfo((prev) => !prev);
          return;
        case "t":
          // Headless only: with the chrome visible the overview already offers the chapter list.
          // A quick-view gallery has no chapters.
          if (!headless || quickView) return;
          setOverlay((prev) => (prev === "chapters" ? null : "chapters"));
          return;
        default:
      }
    }
    return listenShortcutKeys(window, onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    currentPage,
    totalPages,
    readerSettings.mangaMode,
    readerSettings.doublePageMode,
    readerSettings.fitMode,
    readerSettings.infiniteScroll,
    readerSettings.jScrollUnit,
    readerSettings.jScrollAmount,
    readerSettings.kBehavior,
    navState,
    autoNextActive,
    isPageBookmarked,
    // The bookmark shortcut picks its kind from these; without them the listener kept the kind
    // that was current when it was last bound, so `Alt+B` then `b` wrote the same kind twice and
    // the toolbar icon appeared not to follow the menu.
    readerSettings.bookmarkKind,
    normalBookmark,
    quickBookmark,
    archiveId,
    loggedIn,
    markerPlacementMode,
    archiveTransition,
    headless,
    magnifierOn,
    toggleHeadless,
    overlay,
    helpOverOverview,
    chapterGroups,
      quickView,
  ]);

  const columnMounted = pageOverride !== null;
  useEffect(() => {
    if (!readerSettings.infiniteScroll || totalPages === 0) {
      infiniteScrollResumedRef.current = false;
      infiniteScrollResumePageRef.current = null;
      return;
    }
    const root = infiniteScrollRootRef.current;
    if (!root) return;

    // One explicit resume scrollIntoView, only once every prior page has a real reserved height —
    // the tracker attaches after it fires so its first read doesn't stomp currentPage back to 1.
    const alreadyResumed = infiniteScrollResumedRef.current;
    // Pages above the resumed one settle from their reserved to their real height a few pixels at
    // a time; until the reader touches anything, every such change re-pins the resumed page. The page
    // number lives in a ref because this effect re-runs whenever `pages.data` changes (a member of a
    // Tankoubon finishing its listing, say) — a local would drop the pin mid-settle and leave the
    // reader parked wherever the placeholder heights happened to put it.
    const pinnedPage = () => infiniteScrollPinPageRef.current;
    let holding = false;
    // A page that fits the viewport is centred on it; a page taller than the viewport — which cannot
    // be centred without cutting off both ends — lands with its own top edge on the viewport's top,
    // i.e. the reader starts at the beginning of that page. Computed rather than left to
    // `scrollIntoView`, whose `block:"center"` silently top-aligns the tall case and rounds the rest.
    const alignFor = infiniteAlignOffset;
    const pin = (el: HTMLElement | null) => {
      // A re-render can replace the column's nodes, leaving the element we pinned against detached:
      // its rect is all zeroes, which would silently scroll the reader away instead of re-pinning.
      if (!el || !el.isConnected) return;
      const rect = el.getBoundingClientRect();
      window.scrollTo({ top: Math.max(0, Math.round(window.scrollY + alignFor(rect))) });
    };
    /**
     * Keeps re-applying the resume alignment frame by frame for a few seconds after the reader
     * opens. A resize observer cannot cover everything that moves the target afterwards — the
     * browser restoring its own scroll offset, a font or notification bar changing the toolbar
     * height, a page above finishing its decode between two observations — and each of those is a
     * jump the reader sees. Correcting every frame until the layout stops moving costs a rect read
     * and, only when it is actually off, one scroll call.
     */
    const holdResumePage = (targetOf: () => HTMLElement | null) => {
      if (holding) return;
      holding = true;
      const startedAt = performance.now();
      let steadyFrames = 0;
      // The target's own decode is the moment its box becomes final; the frame loop already notices
      // it, but hooking `load` makes the correction land on that exact frame instead of the next one.
      const target0 = targetOf();
      target0?.addEventListener("load", () => {
        // On a slow link the resumed page can finish long after the reader has scrolled elsewhere;
        // re-pinning then yanked them back to where the reader opened.
        if (pinnedPage() === null) return;
        const el = targetOf();
        if (el) pin(el);
      }, { once: true });
      const pagesAbove = () => {
        const pin = pinnedPage();
        const all = [...root.querySelectorAll<HTMLImageElement>("[data-page] img, img[data-page]")];
        return pin === null
          ? []
          : all.filter((img) => Number((img.closest("[data-page]") ?? img).getAttribute("data-page")) < pin);
      };
      // A page outside the load window has no `src` and nothing left to settle.
      const settled = (img: HTMLImageElement) =>
        !img.getAttribute("src") || (img.complete && img.naturalHeight > 0);
      const tick = () => {
        if (pinnedPage() === null) {
          holding = false;
          return;
        }
        const el = targetOf();
        if (!el) {
          if (performance.now() - startedAt > 6000) {
            holding = false;
            return;
          }
          requestAnimationFrame(tick);
          return;
        }
        const before = window.scrollY;
        pin(el);
        steadyFrames = Math.abs(window.scrollY - before) >= 1 ? 0 : steadyFrames + 1;
        // Keep holding until everything above the target has actually decoded: on a phone that is
        // several seconds, and stopping on a fixed timer just lets the last images drag the page
        // away after the fact. A page still loading keeps `steadyFrames` reset anyway.
        const aboveSettled = pagesAbove().every(settled);
        if (steadyFrames >= 45 && aboveSettled) {
          holding = false;
          return;
        }
        if (performance.now() - startedAt > 30_000) {
          holding = false;
          return;
        }
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    };
    const resumeStartedAt = performance.now();
    if (!alreadyResumed) {
      if (!infiniteScrollResumeReady) return;
      infiniteScrollCurrentPageRef.current = currentPage;
      infiniteScrollPinPageRef.current = currentPage;
      const targetOf = () => root.querySelector<HTMLElement>(`[data-page="${currentPage}"]`);
      // The resumed flag is a ref, so no render follows to drop `infiniteScrollResumeHidden`.
      const reveal = () => {
        infiniteScrollResumedRef.current = true;
        root.style.removeProperty("visibility");
      };
      const resumed = targetOf();
      if (resumed) {
        pin(resumed);
        reveal();
        holdResumePage(targetOf);
      } else if (!holding) {
        // A Tankoubon is a list of archives, so the page the reader stopped on can belong to a
        // member that has not been appended yet. Revealing the column before it exists is exactly
        // how the reader ends up looking at the first page instead of their own: hold the (hidden)
        // column until the target is in the DOM, with a hard stop so a genuinely missing page
        // cannot leave the reader staring at nothing.
        const startedAt = performance.now();
        const settle = () => {
          if (infiniteScrollResumedRef.current) return;
          const el = targetOf();
          if (el) {
            pin(el);
            reveal();
            holdResumePage(targetOf);
            return;
          }
          if (performance.now() - startedAt > 4000) {
            reveal();
            return;
          }
          requestAnimationFrame(settle);
        };
        requestAnimationFrame(settle);
      }
    }
    const PIN_EVENTS = ["pointerdown", "touchstart", "wheel", "keydown"] as const;
    const unpin = () => {
      // Input that arrives while the reader is still opening belongs to the tap that navigated
      // here, not to a decision to take over the scroll: honouring it drops the pin before the
      // resume has even been applied, which is how the reader ends up wherever the column opened.
      if (performance.now() - resumeStartedAt < 400) return;
      infiniteScrollPinPageRef.current = null;
      PIN_EVENTS.forEach((type) => window.removeEventListener(type, unpin, true));
    };
    if (pinnedPage() !== null) {
      PIN_EVENTS.forEach((type) =>
        window.addEventListener(type, unpin, { capture: true, passive: true }),
      );
    }
    // Pages above the resumed one keep swapping their placeholder height for a real one for as long
    // as the reader keeps loading them; re-pinning for a full minute keeps the resumed page under the
    // viewport instead of letting those upstream changes drag it away. Any real interaction unpins
    // immediately, so this never fights the reader.
    const unpinTimer = window.setTimeout(unpin, 60_000);
    const REFLOW_GUARD_MS = 400;
    /** How long after a touch or wheel the reflow must not scroll, only re-baseline. */
    const GESTURE_QUIET_MS = 400;
    let reflowGuardUntil = performance.now() + REFLOW_GUARD_MS;

    let rafId: number | null = null;
    function updateCurrentPageFromScroll() {
      rafId = null;
      if (performance.now() < reflowGuardUntil || holdViewportRef.current) return;
      if (!root) return;
      const viewportMid = window.innerHeight / 2;
      const images = root.querySelectorAll<HTMLElement>("[data-page]");
      for (const img of images) {
        const rect = img.getBoundingClientRect();
        if (rect.top > viewportMid || rect.bottom < viewportMid) continue;
        infiniteScrollAnchorRef.current = {
          el: img,
          offset: alignFor(rect),
        };
        const page = Number(img.dataset.page);
        if (
          !Number.isNaN(page) &&
          infiniteScrollCurrentPageRef.current !== page
        ) {
          infiniteScrollCurrentPageRef.current = page;
          setPageOverride(page);
        }
        break;
      }
    }
    // Moves the load window to the pages on screen. Called directly while the scroll is slow enough
    // to read along, and only after it comes to rest during a fling.
    function settleLoadPage() {
      if (!root) return;
      const viewportMid = window.innerHeight / 2;
      let centre: number | null = null;
      let first: number | null = null;
      let last: number | null = null;
      for (const img of root.querySelectorAll<HTMLElement>("[data-page]")) {
        const rect = img.getBoundingClientRect();
        if (rect.bottom <= 0) continue;
        if (rect.top >= window.innerHeight) break;
        const page = Number(img.dataset.page);
        if (Number.isNaN(page)) continue;
        first ??= page;
        last = page;
        if (rect.top <= viewportMid && rect.bottom >= viewportMid) centre = page;
      }
      if (first === null || last === null) return;
      const view = { centre: centre ?? first, first, last };
      setInfiniteLoadView((prev) =>
        prev?.centre === view.centre && prev.first === view.first && prev.last === view.last
          ? prev
          : view,
      );
    }
    /** Faster than this (viewport heights per second) is skimming, not reading. */
    const SKIM_SPEED = 1.5;
    const LOAD_SETTLE_MS = 150;
    let lastScrollY = window.scrollY;
    let lastScrollAt = performance.now();
    let settleTimer: number | undefined;
    function onScroll() {
      const now = performance.now();
      const speed =
        (Math.abs(window.scrollY - lastScrollY) / Math.max(1, now - lastScrollAt)) * 1000;
      lastScrollY = window.scrollY;
      lastScrollAt = now;
      window.clearTimeout(settleTimer);
      if (speed < window.innerHeight * SKIM_SPEED) settleLoadPage();
      else settleTimer = window.setTimeout(settleLoadPage, LOAD_SETTLE_MS);
      if (rafId !== null) return;
      rafId = requestAnimationFrame(updateCurrentPageFromScroll);
    }
    window.addEventListener("scroll", onScroll, { passive: true });

    const reflow = () => {
      reflowGuardUntil = performance.now() + REFLOW_GUARD_MS;
      // Keyboard up for a bookmark name: hold the page where it is. Closing the keyboard resizes
      // again once the hold is off, which puts the anchored page back.
      if (holdViewportRef.current) return;
      const page = pinnedPage();
      if (page !== null) {
        const el = root.querySelector<HTMLElement>(`[data-page="${page}"]`);
        if (el) pin(el);
        return;
      }
      // Scrolling manually: hold whatever page is under the viewport centre still, so a page above
      // that finishes loading cannot pull the reader away from what they are looking at.
      const anchor = infiniteScrollAnchorRef.current;
      if (!anchor || !anchor.el.isConnected) {
        infiniteScrollAnchorRef.current = null;
        return;
      }
      const delta = alignFor(anchor.el.getBoundingClientRect()) - anchor.offset;
      if (Math.abs(delta) < 1) return;
      // A drag on a phone collapses or reveals the address bar, which shrinks or grows the viewport
      // in the middle of that same drag: scrolling to compensate then would fight the finger. Take
      // the new position as the baseline instead, and let the next idle reflow correct from there.
      if (performance.now() - infiniteScrollGestureRef.current < GESTURE_QUIET_MS) {
        anchor.offset = alignFor(anchor.el.getBoundingClientRect());
        return;
      }
      window.scrollBy(0, delta);
    };

    const markGesture = () => {
      infiniteScrollGestureRef.current = performance.now();
    };
    const GESTURE_EVENTS = ["pointerdown", "touchstart", "touchmove", "wheel"] as const;
    GESTURE_EVENTS.forEach((type) =>
      window.addEventListener(type, markGesture, { capture: true, passive: true }),
    );

    // Delivered after layout and before paint, so a re-pin here never shows the shifted frame.
    const resizeObserver = new ResizeObserver(reflow);
    const observePages = () =>
      root
        .querySelectorAll<HTMLElement>("[data-page]")
        .forEach((img) => resizeObserver.observe(img));
    observePages();
    // A Tankoubon appends each member's pages as its listing arrives; those nodes are not covered by
    // the observer until they are, and a page appearing above the pin shifts it like any late load.
    const columnObserver = new MutationObserver(() => {
      observePages();
      reflow();
    });
    columnObserver.observe(root, { childList: true, subtree: true });

    // A phone's viewport height is not constant: the address bar and toolbars come and go. While
    // the resume pin holds, the same alignment is re-applied so the resumed page stays where it
    // opened. Once the reader scrolls on their own, the browser keeps the content in place as its
    // bars move; scrolling the anchored page back to the new centre on top of that jumped by half
    // the bars' height whenever they reappeared late in a fling (real report). Only the anchor's
    // baseline follows the viewport then — except for the first change after a keyboard hold
    // (bookmark naming), which is the keyboard closing and has to put the page back.
    let heldSinceBaseline = false;
    const onViewportResize = () => {
      if (holdViewportRef.current) {
        heldSinceBaseline = true;
        return;
      }
      if (pinnedPage() !== null || heldSinceBaseline) {
        heldSinceBaseline = false;
        reflow();
        return;
      }
      reflowGuardUntil = performance.now() + REFLOW_GUARD_MS;
      const anchor = infiniteScrollAnchorRef.current;
      if (anchor?.el.isConnected) anchor.offset = alignFor(anchor.el.getBoundingClientRect());
    };
    window.addEventListener("resize", onViewportResize);
    window.visualViewport?.addEventListener("resize", onViewportResize);

    return () => {
      unpin();
      window.clearTimeout(unpinTimer);
      window.removeEventListener("scroll", onScroll);
      window.clearTimeout(settleTimer);
      GESTURE_EVENTS.forEach((type) =>
        window.removeEventListener(type, markGesture, { capture: true }),
      );
      window.removeEventListener("resize", onViewportResize);
      window.visualViewport?.removeEventListener("resize", onViewportResize);
      if (rafId !== null) cancelAnimationFrame(rafId);
      columnObserver.disconnect();
      resizeObserver.disconnect();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    readerSettings.infiniteScroll,
    totalPages,
    pages.data,
    infiniteScrollResumeReady,
    // The column only mounts once the saved page is known. Reopened from cache, nothing else above
    // changes after that, so without this the effect ran once against the loading screen and the
    // column stayed hidden for good.
    columnMounted,
  ]);

  if (metadata.isLoading || pages.isLoading || (pageOverride === null && totalPages > 0 && !metadata.isError && !pages.isError)) {
    return <ReaderSkeleton />;
  }

  if (metadata.isError || pages.isError || !pages.data || !metadata.data) {
    const firstError = [metadata.error, pages.error].find(
      (e) => e instanceof ApiError,
    ) as ApiError | undefined;
    const successor = archiveSuccessor(metadata.error);
    if (successor) return <ArchiveSuccessorPage successor={successor} to={routes.reader} />;
    if (firstError?.status === 404) return <NotFoundPage />;
    if (firstError?.status === 403)
      return <ForbiddenPage reason={firstError.message} />;
    if (firstError?.status === 401) return null;
    const unreadable = unreadableArchiveCode(pages.error);
    if (unreadable && archiveId)
      return (
        <UnreadableArchivePage
          archiveId={archiveId}
          title={metadata.data?.title}
          code={unreadable}
          reason={(pages.error as ApiError).message}
        />
      );

    return (
      <div className="ido">
        <p>
          {t("common.failedToLoadArchivesError", {
            error: String(metadata.error ?? pages.error),
          })}
        </p>
        <input
          type="button"
          className="stdbtn"
          value={t("common.returnToLibrary") ?? undefined}
          onClick={() => navigate(routes.library())}
        />
      </div>
    );
  }

  if (isTank && totalPages === 0) {
    return (
      <div className="ido" style={{ textAlign: "center", padding: 40 }}>
        <i className="fas fa-8x fa-box-open" aria-hidden="true"></i>
        <h2 style={{ marginTop: 16 }}>
          {t("reader.thisTankoubonHasNoArchives")}
        </h2>
        <div
          style={{
            marginTop: 16,
            display: "flex",
            gap: 8,
            justifyContent: "center",
          }}
        >
          <input
            type="button"
            className="stdbtn"
            value={t("common.editTankoubon") ?? undefined}
            onClick={() =>
              archiveId && navigate(routes.tankoubonEdit(archiveId))
            }
          />
          <input
            type="button"
            className="stdbtn"
            value={t("common.deleteTankoubon") ?? undefined}
            onClick={() => void handleDeleteEmptyTankoubon()}
          />
          <input
            type="button"
            className="stdbtn"
            value={t("common.returnToLibrary") ?? undefined}
            onClick={() => navigate(routes.library())}
          />
        </div>
      </div>
    );
  }

  const leftUrl = pages.data.pages[spread.left - 1]?.url;
  const rightUrl =
    spread.right !== null ? pages.data.pages[spread.right - 1]?.url : null;
  // “查看全尺寸图像” should open the raw entry (no optimize=1), not the reader's resized WebP.
  const originalLeftUrl = leftUrl
    ? (() => {
        const u = new URL(leftUrl, window.location.origin);
        u.searchParams.delete("optimize");
        return u.toString();
      })()
    : undefined;
  const originalRightUrl = rightUrl
    ? (() => {
        const u = new URL(rightUrl, window.location.origin);
        u.searchParams.delete("optimize");
        return u.toString();
      })()
    : null;

  // Pages of a PDF are served as images; its original opens in the browser's own PDF viewer, for
  // selectable, searchable text. Raw files are not available to guests.
  const renderOpenPdfButton = (style: React.CSSProperties) =>
    !isTank && loggedIn && metadata.data?.extension === "pdf" ? (
      <IconButton
        variant="ghost-btn"
        icon="fas fa-file-pdf fa-2x"
        title={t("reader.openOriginalPdf") ?? undefined}
        size={32}
        style={style}
        onClick={() => {
          window.open(`/api/archives/${archiveId}/download?inline=true`, "_blank", "noopener");
        }}
      />
    ) : null;

  // In Tankoubon reading, `archiveId` from the route is the tank id (`TANK_xxx`), not a real
  // archive — every displayed page actually belongs to one of the tank's member archives, so
  // marker/translation targets must resolve through `getArchiveForPage` (global page → real
  // member archive + that archive's own local page number), not use the route param directly.
  // Confirmed live: before this, translation silently never worked while reading a Tankoubon,
  // because the server was asked to translate a page of an archive whose id was actually a tank id.
  const markerTarget = isTank
    ? tankReading.getArchiveForPage(spread.left)
    : archiveId
      ? { arcId: archiveId, localPage: spread.left }
      : null;
  const markerTargetRight =
    spread.right === null
      ? null
      : isTank
        ? tankReading.getArchiveForPage(spread.right)
        : archiveId
          ? { arcId: archiveId, localPage: spread.right }
          : null;

  // Local-backend compositing happens in the browser, and OCR coordinates are relative to the
  // original archive page — not the reader's optimize=1 WebP. `loadLeftPageImage`/
  // `loadRightPageImage` (defined near the top of the component, before any early `return`) read
  // these off `originalPageUrlsRef` rather than closing over them directly — this assignment can
  // safely live here, after the early-return guards that make `pages.data` safe to index, without
  // it affecting how many hooks this component calls on any given render.
  originalPageUrlsRef.current = { left: originalLeftUrl, right: originalRightUrl };

  const isSpreadShowing = spread.right !== null;
  const imageStyle: React.CSSProperties = {};
  const outerStyle: React.CSSProperties = {};
  // The tiny placeholder is an absolutely positioned sibling inside the same wrapper (see
  // `tinyUnderlayStyle`). An absolutely positioned box paints *above* a static sibling regardless
  // of DOM order, so without this the reader showed the low-res preview stretched over the
  // full-resolution page. Making the real page a positioned element with a higher stack level puts
  // it back on top; `placementImageStyle` may raise its own z-index further for marker placement.
  imageStyle.position = "relative";
  imageStyle.zIndex = 1;
  if (readerSettings.fitMode === FIT_MODE.FIT_HEIGHT) {
    const heightVh =
      readerSettings.hideHeader || headless || readerSettings.infiniteScroll ? 98 : 90;
    // The measured height is the space around one page in the paged view; in endless scroll the
    // image area is the whole column, scrolled far above the viewport, so it measured as huge.
    imageStyle.maxHeight =
      fitHeightPx !== null && !readerSettings.infiniteScroll ? `${fitHeightPx}px` : `${heightVh}vh`;
    // On desktop the container hugs the page (legacy's shape), but not tighter than the toolbar
    // needs: its two side icon groups are absolutely positioned (198px and 214px) and the paginator
    // between them is ~224px — plus another 120px when the adjacent-archive arrows are shown, which
    // is why 680px was not enough and the right-hand arrow landed on the "reading direction" button
    // (real report). 800px leaves those arrows room. Measuring it instead feeds back into itself
    // (the side groups widen with the container), hence a constant. Phones keep the plain
    // full-width container — their toolbar is a separate floating bar, and `fit-content` there
    // overflowed by a few pixels.
    if (!isMobileToolbarViewport) {
      outerStyle.width = "fit-content";
      // Headless has no toolbar to make room for, but until the page decodes nothing in the frame
      // has a width (the placeholder row is absolutely positioned), so it is held at the incoming
      // page's width; otherwise it collapsed to a sliver while the image loaded.
      if (!headless) outerStyle.minWidth = "min(800px, 100%)";
      else if (placeholderStyle) outerStyle.minWidth = `min(${placeholderWidth}, 100%)`;
    }
  } else if (readerSettings.fitMode === FIT_MODE.FIT_WIDTH) {
    imageStyle.width = "100%";
    outerStyle.maxWidth = "98%";
  } else if (readerSettings.containerWidth) {
    outerStyle.maxWidth = readerSettings.containerWidth;
    imageStyle.width = "100%";
  } else if (isSpreadShowing) {
    outerStyle.maxWidth = "90%";
  } else {
    outerStyle.maxWidth = "1200px";
  }

  // A `width: 100%` page (fit-width, a custom container width) inside the shrink-to-fit page frame
  // resolved against its own natural width, so a page narrower than the column was never scaled up
  // (legacy fills the column). The frame takes the full width in those modes. A spread already
  // fills it, and widening its frame let the left page take the room from the right one.
  const pageFrameFill: React.CSSProperties =
    imageStyle.width === "100%" && !isSpreadShowing ? { width: "100%" } : {};

  // Infinite scroll: the ratio reserved for pages nobody has measured yet, and the pages whose
  // images may request bytes (see `infiniteLoadView`). Loaded pages keep their `src` regardless.
  const resumeDims = infiniteScrollResumeDimensions.data?.dimensions;
  const infiniteFallbackDim =
    lastDimsRef.current ?? resumeDims?.findLast((dim) => dim != null) ?? null;
  const infiniteResumePage = infiniteScrollResumePageRef.current ?? currentPage;
  const loadView = infiniteLoadView ?? {
    centre: infiniteResumePage,
    first: infiniteResumePage - 1,
    last: infiniteResumePage + 1,
  };
  // The page under the viewport centre goes first, then the rest of the screen, then the
  // neighbours — each tier with the whole link to itself. Started together they split the
  // bandwidth, and the page the reader is looking at took as long as all of them.
  const infiniteLoaded = (from: number, to: number) => {
    for (let page = Math.max(1, from); page <= Math.min(totalPages, to); page++) {
      if (pageDimensions[page] === undefined && !infiniteFailedPages[page]) return false;
    }
    return true;
  };
  const infiniteCentreLoaded = infiniteLoaded(loadView.centre, loadView.centre);
  const infiniteViewLoaded = infiniteCentreLoaded && infiniteLoaded(loadView.first, loadView.last);
  const infiniteLoadRadius = Math.max(3, effectivePreload);
  const infiniteInReach = (page: number) =>
    page >= loadView.first - infiniteLoadRadius && page <= loadView.last + infiniteLoadRadius;
  const infiniteMayLoad = (page: number) =>
    // A request already under way is only cancelled once its page drops out of reach: reading
    // slowly past a half-loaded page would otherwise throw away the bytes and start it over.
    (infiniteRequestedRef.current.has(page) && infiniteInReach(page)) ||
    page === loadView.centre ||
    (infiniteCentreLoaded && page >= loadView.first && page <= loadView.last) ||
    (infiniteViewLoaded && infiniteInReach(page));

  /** The tiny preview, pinned under the streaming page in the same box: it costs ~10 KB and paints
   * long before a full page does (the first frame of a 20 MB animation needs ~76 KB, a static scan
   * usually more), so it is what the reader sees while the real image streams in. Absolutely
   * positioned, so it never contributes to layout — the box comes from the page's own
   * `width`/`height` attributes above. */
  const tinyUnderlayStyle: React.CSSProperties = {
    position: "absolute",
    zIndex: 0,
    top: 0,
    left: 0,
    width: "100%",
    height: "100%",
    objectFit: "contain",
    pointerEvents: "none",
  };

  /**
   * The preview fills the page's box, so it can only be absolutely positioned once that box exists.
   * With no known dimensions the absolutely positioned preview contributes nothing to layout, the
   * wrapper collapses to 0x0, and the image paints as a dot at the edge of the reader (reported on
   * mobile, where the first page arrives before any dimensions are known). In that case let the
   * preview take part in layout: it has its own aspect ratio, so it holds the reader's height open
   * until the full page lands and the underlay goes back to absolute.
   */
  const tinyUnderlayFor = (page: number): React.CSSProperties =>
    pageTinyDims[page] || pageDimensions[page]
      ? tinyUnderlayStyle
      : {
          ...tinyUnderlayStyle,
          position: "relative",
          // `width: 100%` would resolve against the wrapper that is itself sized by this image —
          // a circular dependency that collapses to 0 (the "dot at the edge of the screen" report).
          // Fall back to the preview's own size, capped to the viewport.
          width: "auto",
          height: "auto",
          maxWidth: "92vw",
          maxHeight: "90vh",
          margin: "0 auto",
        };

  const placementImageStyle: React.CSSProperties = markerPlacementMode
    ? { ...imageStyle, zIndex: 22, cursor: "cell", touchAction: "none" }
    : imageStyle;

  /** The G panel's jump: clamped to the book, and closing the panel either way. */
  const jumpToTypedPage = (typed: string) => {
    const page = parseInt(typed, 10);
    setOverlay(null);
    if (!Number.isNaN(page)) selectPage(Math.min(totalPages, Math.max(1, page)));
  };

  const helpContent = (
    <div className="reader-help-body">
      <div className="reader-help-sections">
        <div className="reader-help-column">
        <section className="reader-help-section">
          <h5 className="reader-help-section-title">{t("reader.helpSectionPaging")}</h5>
          <p className="reader-help-lead">{t("reader.youCanNavigateBetweenPages")}</p>
          <ul className="reader-help-list">
            <li>
              <span className="reader-help-keys">
                <Key>←</Key>
                <Key>→</Key>
              </span>
              <span>{t("reader.helpKeyArrows")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Space</Key>
              </span>
              <span>{t("reader.helpSpaceScrolls")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>A</Key>
                <Key>D</Key>
              </span>
              <span>{t("reader.helpADKeys")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>J</Key>
              </span>
              <span>{t("reader.jScrollsDownThenAdvancesAtTheBottom")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>K</Key>
              </span>
              <span>{t("reader.kGoesToThePreviousPage")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>,</Key>
                <Key>.</Key>
              </span>
              <span>{t("reader.readingPastTheFirstLast")}</span>
            </li>
          </ul>
        </section>

        <section className="reader-help-section">
          <h5 className="reader-help-section-title">{t("reader.helpSectionDisplay")}</h5>
          <ul className="reader-help-list">
            <li>
              <span className="reader-help-keys">
                <Key>M</Key>
              </span>
              <span>{t("reader.mToggleMangaModeRighttoleft")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Shift</Key>
                <Key>M</Key>
              </span>
              <span>{t("reader.shiftMCyclesFitMode")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>P</Key>
              </span>
              <span>{t("reader.pToggleDoublePageMode")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>O</Key>
              </span>
              <span>{t("reader.oOpenFullsizeImage")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key><ModKey /></Key>
                <Key>P</Key>
              </span>
              <span>{t("reader.ctrlPReaderOptions")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>F</Key>
              </span>
              <span>{t("reader.fToggleFullscreenMode")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Tab</Key>
              </span>
              <span>{t("reader.tabTogglesFileInfo")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Tab</Key>
              </span>
              <span>{t("reader.tabOverviewPageLabels")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>H</Key>
              </span>
              <span>{t("reader.hToggleHeadless")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Space</Key>
              </span>
              <span>{t("reader.helpMagnifierToggle")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>+</Key>
                <Key>-</Key>
              </span>
              <span>{t("reader.helpMagnifierZoom")}</span>
            </li>
            {loggedIn && (
              <li>
                <span className="reader-help-keys">
                  <Key>S</Key>
                </span>
                <span>{t("reader.sSetAStamp")}</span>
              </li>
            )}
          </ul>
        </section>

        </div>
        <div className="reader-help-column">
        <section className="reader-help-section">
          <h5 className="reader-help-section-title">{t("reader.helpSectionTouch")}</h5>
          <ul className="reader-help-gesture-grid">
            <li className="reader-help-gesture-tile">
              <TouchSwipeDemo direction="up" />
              <span>{t("reader.twoFingerSwipeUp")}</span>
            </li>
            <li className="reader-help-gesture-tile">
              <TouchSwipeDemo direction="down" />
              <span>{t("reader.twoFingerSwipeDown")}</span>
            </li>
            <li className="reader-help-gesture-tile">
              <TapSidesDemo />
              <span>{t("reader.helpTapSides")}</span>
            </li>
            <li className="reader-help-gesture-tile">
              <LongPressDemo />
              <span>{t("reader.longPressExitsHeadless")}</span>
            </li>
          </ul>
        </section>

        <section className="reader-help-section">
          <h5 className="reader-help-section-title">{t("reader.helpSectionNavigation")}</h5>
          <ul className="reader-help-list">
            <li>
              <span className="reader-help-keys">
                <Key>G</Key>
              </span>
              <span>{t("reader.gGoToPageNumber")}</span>
            </li>
            {!quickView && (
              <li>
                <span className="reader-help-keys">
                  <Key>T</Key>
                </span>
                <span>{t("reader.tJumpToChapter")}</span>
              </li>
            )}
            <li>
              <span className="reader-help-keys">
                <Key>Home</Key>
                <Key>End</Key>
              </span>
              <span>{t("reader.homeEndInHeadless")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Shift</Key>
                <Key>←/→</Key>
              </span>
              <span>{t("reader.shiftleftRightGoToFirst")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Q</Key>
              </span>
              <span>{t("reader.qBringUpTheThumbnail")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>R</Key>
              </span>
              <span>{t("reader.rOpenARandomArchive")}</span>
            </li>
          </ul>
        </section>

        <section className="reader-help-section">
          <h5 className="reader-help-section-title">{t("reader.helpSectionBookmarks")}</h5>
          <ul className="reader-help-list">
            {loggedIn && (
              <li>
                <span className="reader-help-keys">
                  <Key>B</Key>
                </span>
                <span>{t("reader.bToggleBookmarkThisPage")}</span>
              </li>
            )}
            <li>
              <span className="reader-help-keys">
                <Key>B</Key>
              </span>
              <span>{t("reader.bPeekOverviewPage")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>P</Key>
              </span>
              <span>{t("reader.pPinOverviewPeek")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>N</Key>
              </span>
              <span>{t("reader.nToggleAutoNextPage")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>?</Key>
              </span>
              <span>{t("reader.helpToggleShortcut")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Esc</Key>
              </span>
              <span>{t("reader.escapeInHeadless")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Shift</Key>
                <Key>Esc</Key>
              </span>
              <span>{t("reader.shiftEscapeOverview")}</span>
            </li>
            <li>
              <span className="reader-help-keys">
                <Key>Backspace</Key>
              </span>
              <span>{t("reader.backspaceReturnsToTheLibrary")}</span>
            </li>
          </ul>
        </section>
        </div>
      </div>

      <p className="reader-help-lead" style={{ marginTop: 12 }}>
        {t("reader.toReturnToTheArchive")}
      </p>
    </div>
  );

  const pagesel = (
    <>
      <div className="absolute-options absolute-left">
        <IconButton
          variant="ghost-btn"
          icon="fas fa-cog fa-2x"
          title={t("reader.readerOptions") ?? undefined}
          size={32}
          style={{ marginRight: 13, borderRadius: "50%" }}
          onClick={() => {
            setOverlay((prev) => (prev === "settings" ? null : "settings"));
          }}
        />
        {translationSettings && translationScope && (
          <ToggleButtonMenu
            icon="fas fa-language fa-2x"
            title={t("reader.toggleTranslation") ?? undefined}
            active={translationScope.enabled}
            onClick={toggleTranslationEnabled}
            menuTrigger={t("reader.chooseTranslationLanguage") ?? "Choose translation language"}
            menuTitle={t("reader.chooseTranslationLanguage") ?? undefined}
            menuSide="bottom"
            menuAlign="start"
            size={32}
            style={{ marginRight: 13 }}
            menuChildren={
              <>
                <MenuItem
                  onClick={() => setTranslationTargetLanguage(null)}
                >
                  {translationSettings.targetLanguage === null && <i className="fas fa-check" style={{ marginRight: 8 }} />}
                  {t("reader.translationLanguageBrowserDefault") ?? "Browser default"}
                </MenuItem>
                <MenuSeparator />
                {TRANSLATION_TARGET_LANGUAGES.map(({ code, nativeName }) => (
                  <MenuItem key={code} onClick={() => setTranslationTargetLanguage(code)}>
                    {translationSettings.targetLanguage === code && <i className="fas fa-check" style={{ marginRight: 8 }} />}
                    {nativeName}
                  </MenuItem>
                ))}
              </>
            }
          />
        )}
        {!supportsHover && !readerSettings.infiniteScroll && loggedIn && (
          <IconButton
            variant="ghost-btn"
            icon="fas fa-stamp fa-2x"
            title={t("reader.placeStamp") ?? undefined}
            size={32}
            style={{ marginRight: 13, borderRadius: "50%", opacity: markerPlacementMode ? 1 : 0.55 }}
            onClick={() => setMarkerPlacementMode((prev) => !prev)}
          />
        )}
        {loggedIn && archiveId && (
          <BookmarkButton
            archiveId={archiveId}
            page={currentPage}
            bookmarked={isPageBookmarked}
            name={currentBookmark?.name}
            quick={currentBookmark?.quick === true}
            normalBookmarked={normalBookmark !== undefined}
            quickBookmarked={quickBookmark !== undefined}
            kind={readerSettings.bookmarkKind}
            loggedIn={loggedIn}
            onToggle={(kind) =>
              void toggleBookmark({
                announce: headless,
                quick:
                  kind ?? readerSettings.bookmarkKind === BOOKMARK_KIND.QUICK,
                // `kind` is only passed by the dropdown items; the main icon uses the default.
                setDefault: kind !== undefined,
              })
            }
            onOpenMarks={() => setOverlay("marks")}
            onEditName={
              supportsHover
                ? undefined
                : (page, name) => setBookmarkNameEdit({ page, name })
            }
            onRequireLogin={() => {
              const template = t("reader.aHrefUrlLogin") ?? "";
              toast({
                text: template.replace("${url}", "/login"),
                html: true,
                icon: "warning",
                hideAfter: TOAST_DURATION_MS,
              });
            }}
          />
        )}
        {hasPhysicalKeyboard ? (
          // Opens the same help panel as `?`; a hover popover of the whole list covered the page.
          <IconButton
            variant="ghost-btn"
            icon="fas fa-question-circle fa-2x"
            title={t("reader.help") ?? undefined}
            size={32}
            style={{ marginRight: 13, borderRadius: "50%" }}
            onClick={() => setOverlay(overlay === "help" ? null : "help")}
          />
        ) : null}
      </div>
      <div className="absolute-options absolute-right">
        <IconButton
          variant="ghost-btn"
          className="reading-direction"
          icon={`fas ${readerSettings.mangaMode ? "fa-arrow-left" : "fa-arrow-right"} fa-2x`}
          title={t("reader.readingDirection") ?? undefined}
          size={32}
          style={{ marginRight: 13, borderRadius: "50%" }}
          onClick={() => {
            updateReaderSettings({ mangaMode: !readerSettings.mangaMode });
          }}
        />
        <IconButton
          variant="ghost-btn"
          className="toggle-auto-next-page"
          icon={
            <>
              <i className="fas fa-stopwatch fa-2x" aria-hidden="true" />
              {autoNextActive ? autoNextCountdown : ""}
            </>
          }
          title={t("reader.autoNextPage") ?? undefined}
          size={32}
          style={{ marginRight: 13, borderRadius: "50%" }}
          onClick={() => {
            toggleAutoNextPage();
          }}
        />
        {renderOpenPdfButton({ marginRight: 13, borderRadius: "50%" })}
        <IconButton
          variant="ghost-btn"
          icon="fas fa-th fa-2x"
          title={t("reader.archiveOverview") ?? undefined}
          size={32}
          style={{ marginRight: 13, borderRadius: "50%" }}
          onClick={() => {
            overviewAutoScroll.current = true;
            setOverlay((prev) => (prev === "archive" ? null : "archive"));
          }}
        />
        <FitMenuButton
          isFullscreen={isFullscreen}
          fullscreenHost={isFullscreen ? containerRef.current : null}
          onToggleFullscreen={toggleFullScreen}
          onSelectFitMode={(mode) => updateReaderSettings({ fitMode: mode })}
          primary={fitAction}
          onPrimaryChange={(action) => {
            setFitAction(action);
            storeFitAction(action);
          }}
          compact={isMobileToolbarViewport}
          headless={headless}
          onToggleHeadless={toggleHeadless}
        />
      </div>
    </>
  );

  const arrows = readerSettings.infiniteScroll ? null : (
    <div
      className="sn paginator"
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        gap: 12,
        marginTop: 10,
        marginBottom: 10,
      }}
    >
      <a
        className="fas fa-backward-step page-link archive-nav-link"
        title={t("reader.previousArchive") ?? undefined}
        style={{
          fontSize: PAGINATOR_ICON_FONT_SIZE,
          display: navState.ids.length > 0 ? undefined : "none",
        }}
        onClick={() => void readAdjacentArchive("prev")}
      />
      <a
        className="fas fa-angle-double-left page-link"
        title={t("reader.firstPage") ?? undefined}
        style={{ fontSize: PAGINATOR_ICON_FONT_SIZE }}
        onClick={() => goTo("first")}
      />
      <a
        className="fas fa-angle-left page-link"
        title={t("reader.previousPage") ?? undefined}
        style={{ fontSize: PAGINATOR_ICON_FONT_SIZE }}
        onClick={() => goTo("prev")}
      />
      <div
        className="pagecount"
        style={{
          fontSize: PAGINATOR_PAGECOUNT_FONT_SIZE,
          lineHeight: 1,
          margin: 0,
          padding: 0,
          // `nowrap`: the space around "/" is a legitimate break opportunity, and on a narrow
          // toolbar the counter wrapped into "380 /" + "656" (real report, 2026-11-04).
          whiteSpace: "nowrap",
        }}
      >
        <span className="current-page">{currentPage}</span> /{" "}
        <span className="max-page">{totalPages}</span>
      </div>
      <a
        className="fas fa-angle-right page-link"
        title={t("reader.nextPage") ?? undefined}
        style={{ fontSize: PAGINATOR_ICON_FONT_SIZE }}
        onClick={() => goTo("next")}
      />
      <a
        className="fas fa-angle-double-right page-link"
        title={t("reader.lastPage") ?? undefined}
        style={{ fontSize: PAGINATOR_ICON_FONT_SIZE }}
        onClick={() => goTo("last")}
      />
      <a
        className="fas fa-forward-step page-link archive-nav-link"
        title={t("reader.nextArchive") ?? undefined}
        style={{
          fontSize: PAGINATOR_ICON_FONT_SIZE,
          display: navState.ids.length > 0 ? undefined : "none",
        }}
        onClick={() => void readAdjacentArchive("next")}
      />
    </div>
  );

  // Single fixed bottom bar for narrow viewports, replacing `pagesel` + `arrows` (which mobile CSS
  // used to render as two separate floating icon pills plus an in-document-flow paginator strip —
  // real user report, 2026-09-07: the paginator isn't `position: fixed` like the icon pills are, so
  // it could scroll out of view/end up hidden depending on page height, reading as "the toolbar
  // sometimes disappears"). Everything here lives inside one `position: fixed` container instead, so
  // nothing in it can be scrolled away. Infrequently-used controls (reading direction, auto-advance,
  // reader options) collapse into a `moreMenu` overflow menu per the user's own triage of what
  // deserves to stay one tap away vs. what doesn't.
  // In tankoubon reading the route id is the tank; "this archive" is the member being shown.
  const downloadArchiveId = isTank ? markerTarget?.arcId : archiveId;
  // Phone toolbar only, so a bottom sheet rather than a popup anchored to the button.
  const closeMoreSheetThen = (run: () => void) => () => {
    setMoreSheetOpen(false);
    run();
  };
  const moreMenu = (
    <>
      <IconButton
        variant="ghost-btn"
        icon="fas fa-ellipsis-h fa-2x"
        title={t("reader.moreOptions") ?? undefined}
        size={32}
        style={{ borderRadius: "50%" }}
        onClick={() => setMoreSheetOpen(true)}
      />
      <BottomSheet
        open={moreSheetOpen}
        onClose={() => setMoreSheetOpen(false)}
        cancelLabel={t("common.cancel")}
      >
        <div style={{ paddingTop: 10 }}>
          <SheetGrid>
            <SheetTile
              icon={readerSettings.mangaMode ? "fa-arrow-left" : "fa-arrow-right"}
              onClick={closeMoreSheetThen(() =>
                updateReaderSettings({ mangaMode: !readerSettings.mangaMode }),
              )}
            >
              {t("reader.readingDirection")}
            </SheetTile>
            {/* Stays open, like the menu entry did: the countdown it starts shows on the tile. */}
            <SheetTile icon="fa-stopwatch" onClick={() => toggleAutoNextPage()}>
              {t("reader.autoNextPage")}
              {autoNextActive ? ` (${autoNextCountdown})` : ""}
            </SheetTile>
            {loggedIn && downloadArchiveId && (
              <SheetTile
                icon="fa-download"
                onClick={closeMoreSheetThen(
                  () => void startDownload(`/api/archives/${downloadArchiveId}`),
                )}
              >
                {t("reader.downloadThisArchive")}
              </SheetTile>
            )}
            {loggedIn && isTank && archiveId && (
              <SheetTile
                icon="fa-share-nodes"
                onClick={closeMoreSheetThen(() =>
                  setShareItem({ kind: "tankoubon", id: archiveId }),
                )}
              >
                {t("reader.shareWholeTankoubon")}
              </SheetTile>
            )}
            {loggedIn && isTank && archiveId && (
              <SheetTile
                icon="fa-file-zipper"
                onClick={closeMoreSheetThen(
                  () => void startDownload(`/api/tankoubons/${archiveId}`),
                )}
              >
                {t("reader.downloadWholeTankoubon")}
              </SheetTile>
            )}
            <SheetTile
              icon="fa-cog"
              onClick={closeMoreSheetThen(() =>
                setOverlay((prev) => (prev === "settings" ? null : "settings")),
              )}
            >
              {t("reader.readerOptions")}
            </SheetTile>
          </SheetGrid>
        </div>
      </BottomSheet>
    </>
  );
  // The toolbar's page row can name a page other than `currentPage`: in infinite scroll it is the
  // page the long press summoned the bar on, so the chapter has to follow that page.
  const toolbarPage =
    readerSettings.infiniteScroll && infiniteToolbarPage !== null
      ? infiniteToolbarPage
      : currentPage;
  const toolbarChapter = chapterForPage(toolbarPage);
  // The bookmark button acts on that same page, so it has to show that page's bookmark.
  // The toolbar follows the configured default kind, so "the" bookmark on that page is the one of
  // that kind — the other one may exist alongside it.
  const toolbarQuick = readerSettings.bookmarkKind === BOOKMARK_KIND.QUICK;
  const toolbarPageBookmarks = (bookmarks.data ?? []).filter(
    (b) => b.page === toolbarPage,
  );
  const toolbarBookmark = toolbarPageBookmarks.find((b) => b.quick === toolbarQuick);
  // The phone counterpart to headless reading's bottom-left chapter line: which chapter this page
  // belongs to, plus legacy's flag on the chapter's own first page. A caption, not a control.
  const toolbarChapterLabel = toolbarChapter && (
    <span className="mobile-reader-toolbar-chapter" title={toolbarChapter.title}>
      <i className="fas fa-bookmark" aria-hidden="true" />
      <span className="mobile-reader-toolbar-chapter-title">{toolbarChapter.title}</span>
      {toolbarPage === toolbarChapter.startPage && (
        <i
          className="fas fa-flag mobile-reader-toolbar-chapter-start"
          title={t("reader.chapterStart")}
        />
      )}
    </span>
  );
  const mobileToolbar = (!readerSettings.infiniteScroll ||
    (touchInfiniteToolbar && infiniteToolbarPage !== null)) && (
    <div
      // Summoned by a long press in infinite scroll: a bottom panel, but no backdrop, so the page
      // keeps scrolling under it (it hides once its page leaves the screen, or on a swipe down).
      ref={readerSettings.infiniteScroll ? setInfiniteToolbarEl : undefined}
      className={`mobile-reader-toolbar${
        readerSettings.infiniteScroll ? " mobile-reader-toolbar--sheet" : ""
      }`}
    >
      {arrows && (
        <div className="mobile-reader-toolbar-page-row">
          {arrows}
          {toolbarChapterLabel}
        </div>
      )}
      {readerSettings.infiniteScroll && infiniteToolbarPage !== null && (
        // Infinite scroll has no paginator, so the page the toolbar was summoned on is named here.
        <div
          className="pagecount"
          style={{
            fontSize: PAGINATOR_PAGECOUNT_FONT_SIZE,
            lineHeight: 1.3,
            textAlign: "left",
            alignSelf: "stretch",
          }}
        >
          <div
            className="mobile-reader-toolbar-page-row mobile-reader-toolbar-page-row--spread"
            style={{ whiteSpace: "nowrap" }}
          >
            <span>
              {infiniteToolbarPage} / {totalPages}
            </span>
            {toolbarChapterLabel}
          </div>
          <div style={{ fontSize: "0.75em", overflowWrap: "anywhere" }}>
            {pageInfoBody(infiniteToolbarPage)}
          </div>
        </div>
      )}
      <div className="mobile-reader-toolbar-icons">
        {translationSettings && translationScope && (
          <ToggleButtonMenu
            icon="fas fa-language fa-2x"
            title={t("reader.toggleTranslation") ?? undefined}
            active={translationScope.enabled}
            onClick={toggleTranslationEnabled}
            menuTrigger={t("reader.chooseTranslationLanguage") ?? "Choose translation language"}
            menuTitle={t("reader.chooseTranslationLanguage") ?? undefined}
            menuSide="top"
            menuAlign="end"
            size={32}
            menuChildren={
              <>
                <MenuItem onClick={() => setTranslationTargetLanguage(null)}>
                  {translationSettings.targetLanguage === null && <i className="fas fa-check" style={{ marginRight: 8 }} />}
                  {t("reader.translationLanguageBrowserDefault") ?? "Browser default"}
                </MenuItem>
                <MenuSeparator />
                {TRANSLATION_TARGET_LANGUAGES.map(({ code, nativeName }) => (
                  <MenuItem key={code} onClick={() => setTranslationTargetLanguage(code)}>
                    {translationSettings.targetLanguage === code && <i className="fas fa-check" style={{ marginRight: 8 }} />}
                    {nativeName}
                  </MenuItem>
                ))}
              </>
            }
          />
        )}
        {/* The only way into headless on a phone: the fit menu that carries it on desktop is
            reduced to a bare fullscreen button in the mobile toolbar. */}
        <IconButton
          variant="ghost-btn"
          icon={`fas ${headless ? "fa-eye" : "fa-eye-slash"} fa-2x`}
          title={t("reader.headlessMode") ?? undefined}
          size={32}
          style={{ borderRadius: "50%", opacity: 0.55 }}
          onClick={toggleHeadless}
        />
        {/* Stamps are placed on the paged view only; infinite scroll has no stamp layer. */}
        {!supportsHover && !readerSettings.infiniteScroll && loggedIn && (
          <IconButton
            variant="ghost-btn"
            icon="fas fa-stamp fa-2x"
            title={t("reader.placeStamp") ?? undefined}
            size={32}
            style={{ borderRadius: "50%", opacity: markerPlacementMode ? 1 : 0.55 }}
            onClick={() => setMarkerPlacementMode((prev) => !prev)}
          />
        )}
        {loggedIn && archiveId && (
          <BookmarkButton
            archiveId={archiveId}
            page={toolbarPage}
            bookmarked={toolbarBookmark !== undefined}
            name={toolbarBookmark?.name}
            quick={toolbarBookmark?.quick === true}
            normalBookmarked={toolbarPageBookmarks.some((b) => !b.quick)}
            quickBookmarked={toolbarPageBookmarks.some((b) => b.quick)}
            kind={readerSettings.bookmarkKind}
            loggedIn={loggedIn}
            onToggle={(kind) =>
              void toggleBookmark({
                announce: headless,
                quick:
                  kind ?? readerSettings.bookmarkKind === BOOKMARK_KIND.QUICK,
                // `kind` is only passed by the dropdown items; the main icon uses the default.
                setDefault: kind !== undefined,
              })
            }
            onOpenMarks={() => setOverlay("marks")}
            onEditName={
              supportsHover
                ? undefined
                : (page, name) => setBookmarkNameEdit({ page, name })
            }
            onRequireLogin={() => {
              const template = t("reader.aHrefUrlLogin") ?? "";
              toast({
                text: template.replace("${url}", "/login"),
                html: true,
                icon: "warning",
                hideAfter: TOAST_DURATION_MS,
              });
            }}
          />
        )}
        {hasPhysicalKeyboard ? (
          // Opens the same help panel as `?`; a hover popover of the whole list covered the page.
          <IconButton
            variant="ghost-btn"
            icon="fas fa-question-circle fa-2x"
            title={t("reader.help") ?? undefined}
            size={32}
            style={{ borderRadius: "50%" }}
            onClick={() => setOverlay(overlay === "help" ? null : "help")}
          />
        ) : null}
        {/* Moved out of the overflow menu, not duplicated: this is the same action that entry
            performed (the archive currently being shown — a tank's member when reading one), so the
            menu no longer offers it. The tank-wide share stays in the menu, since that is a
            different action. */}
        {(() => {
          const shareId = downloadArchiveId ?? archiveId;
          return loggedIn && shareId ? (
            <IconButton
              variant="ghost-btn"
              icon="fas fa-share-nodes fa-2x"
              title={t("share.action.share") ?? undefined}
              size={32}
              style={{ borderRadius: "50%" }}
              onClick={() => setShareItem({ kind: "archive", id: shareId })}
            />
          ) : null;
        })()}
        {renderOpenPdfButton({ borderRadius: "50%" })}
        <IconButton
          variant="ghost-btn"
          icon="fas fa-th fa-2x"
          title={t("reader.archiveOverview") ?? undefined}
          size={32}
          style={{ borderRadius: "50%" }}
          // Long-pressable: opens the grid without scrolling to the current page (see the
          // `useLongPress` registration next to the other touch gestures).
          data-overview-longpress=""
          onClick={() => {
            overviewAutoScroll.current = true;
            setOverlay((prev) => (prev === "archive" ? null : "archive"));
          }}
        />
        <FitMenuButton
          isFullscreen={isFullscreen}
          fullscreenHost={isFullscreen ? containerRef.current : null}
          onToggleFullscreen={toggleFullScreen}
          onSelectFitMode={(mode) => updateReaderSettings({ fitMode: mode })}
          primary={fitAction}
          onPrimaryChange={(action) => {
            setFitAction(action);
            storeFitAction(action);
          }}
          compact={isMobileToolbarViewport}
          headless={headless}
          onToggleHeadless={toggleHeadless}
        />
        {moreMenu}
      </div>
    </div>
  );

  const currentFileInfo = pages.data
    ? fileInfoText(
        pages.data.pages,
        spread,
        pageDimensions,
        pageSizesKb,
        window.location.origin,
      )
    : "";
  const isFileInfoReady =
    spread.right === null
      ? pageSizesKb[spread.left] !== undefined
      : pageSizesKb[spread.left] !== undefined &&
        pageSizesKb[spread.right] !== undefined;
  if (isFileInfoReady) lastFileInfoRef.current = currentFileInfo;
  const displayedFileInfo = isFileInfoReady
    ? currentFileInfo
    : (lastFileInfoRef.current ?? currentFileInfo);
  const leftResizeInfo =
    spread.right === null ? resizedPageInfo[spread.left] : undefined;
  const pageEntryName = pageFileName(pages.data?.pages[spread.left - 1]?.url, window.location.origin);
  // The served byte count comes from either the Resource Timing entry for the loaded image (exact,
  // but absent when the image came straight from the HTTP cache: a cached response reports
  // `encodedBodySize: 0`) or the server's own `x-lrr-served-size` on the HEAD. Falling back to the
  // latter is what keeps an already-converted page from rendering the plain "name :: WxH :: size"
  // line — which reads as "not optimized" because that size is the *entry's* (real report,
  // 2026-11-04: a 10 MB page served as 227 KB showed 10 MB).
  const servedKb =
    spread.right === null
      ? (servedSizesKb[spread.left] ?? servedInfoKb(leftResizeInfo))
      : undefined;
  const leftDims =
    spread.right === null ? pageDimensions[spread.left] : undefined;
  let resizedFileInfo: React.ReactNode | null = null;
  const resizedDims =
    leftDims ??
    (leftResizeInfo && leftResizeInfo.origWidth > 0 && leftResizeInfo.origHeight > 0
      ? { width: leftResizeInfo.origWidth, height: leftResizeInfo.origHeight }
      : null);
  if (leftResizeInfo && servedKb !== undefined && resizedDims) {
    const origKb = leftResizeInfo.origSizeBytes / 1024;
    const origSizeText =
      origKb >= 1024
        ? `${(origKb / 1024).toFixed(1)} MB`
        : `${Math.round(origKb)} KB`;
    const savedPct = Math.max(
      0,
      Math.round((1 - (servedKb * 1024) / leftResizeInfo.origSizeBytes) * 100),
    );
    resizedFileInfo = (
      <>
        <span className="file-info-opt">
          {pageEntryName} → {leftResizeInfo.servedFormat.toUpperCase()} :: {resizedDims.width} x {resizedDims.height} ::{" "}
          {servedKb} KB
        </span>
        {" · "}
        <span className="file-info-orig">
          {t("reader.original")}: {pageEntryName.split(".").pop()}{" "}
          {leftResizeInfo.origWidth} x {leftResizeInfo.origHeight} ::{" "}
          {origSizeText}
          {" · "}
          {t("reader.savedPct", { pct: savedPct })}
        </span>
      </>
    );
  }
  // `resizedPageInfo` is `undefined` until that page's HEAD answers (`null` once it says the page
  // is served as-is). While it is pending, the only size available is the entry's, which for a
  // page the server is about to convert is the *wrong* number — rendering it first and then
  // swapping to "→ webp … 省 98%" made every converted page flash 10 MB before settling
  // (real report, 2026-11-04). Show the bare filename until the answer is in.
  const pageResizeInfo = resizedPageInfo[spread.left];
  // Pending until we can state a *correct* size: no answer yet, or an answer that says "converted"
  // but was taken before the conversion existed (no `servedBytes`, and the timing entry is 0 for an
  // image served from cache, so `servedKb` is unavailable too).
  // The bar must settle in *one* step: until the page's HEAD has answered we cannot say whether
  // this page will be converted, so anything drawn now (the bare filename, or name :: size) is a
  // line that will be replaced — the "renders twice, filename first" report (2026-11-04). Keep the
  // previous page's finished line on screen instead; with the height already reserved, the swap is
  // a text change in place, not a jump.
  const resizeInfoPending =
    pageResizeInfo === undefined ||
    (Boolean(pageResizeInfo) && servedKb === undefined);
  const fileinfo = (
    <div className="file-info" title={displayedFileInfo}>
      {resizedFileInfo ??
        (resizeInfoPending ? (lastFileInfoRef.current ?? "") : displayedFileInfo)}
    </div>
  );

  // Double-page mode puts two files behind one spread. The merged "a.jpg - b.jpg :: W x H :: KB"
  // line adds the two pages' dimensions and sizes together, so it describes no real file and hides
  // each page's own conversion savings. The headless readout gets one labelled row per page instead:
  // L/R, then that page's own name, geometry, size and — when the server converted it — its served
  // format and saved percentage, in the same green/red pair the toolbar uses.
  const spreadPageNumbers =
    spread.right === null ? [spread.left] : [spread.left, spread.right];
  /** One page's own file-info line: name, geometry, size and — when the server converted it —
   * served format and saved percentage, as the green/red pair. */
  function pageInfoBody(page: number): React.ReactNode {
    const entry = pages.data?.pages[page - 1];
    const name = pageFileName(entry?.url, window.location.origin);
    const resize = resizedPageInfo[page];
    const dims =
      pageDimensions[page] ??
      (resize && resize.origWidth > 0 && resize.origHeight > 0
        ? { width: resize.origWidth, height: resize.origHeight }
        : undefined);
    const served = servedSizesKb[page] ?? servedInfoKb(resize);
    if (resize && served !== undefined && dims) {
      const origKb = resize.origSizeBytes / 1024;
      const origSizeText =
        origKb >= 1024 ? `${(origKb / 1024).toFixed(1)} MB` : `${Math.round(origKb)} KB`;
      const savedPct = Math.max(
        0,
        Math.round((1 - (served * 1024) / resize.origSizeBytes) * 100),
      );
      return (
        <>
          <span className="file-info-opt">
            {name} → {resize.servedFormat.toUpperCase()} :: {dims.width} x {dims.height} ::{" "}
            {served} KB
          </span>
          {" · "}
          <span className="file-info-orig">
            {t("reader.original")}: {name.split(".").pop()} {resize.origWidth} x{" "}
            {resize.origHeight} :: {origSizeText} ·{" "}
            {t("reader.savedPct", { pct: savedPct })}
          </span>
        </>
      );
    } else if (resize === undefined) {
      // HEAD has not answered yet: the entry size would be the wrong number for a page the server
      // is about to convert, so show just the name until the answer is in (same rule as the bar).
      return <span className="file-info-opt">{name}</span>;
    } else {
      const kb = pageSizesKb[page];
      return (
        <span className="file-info-opt">
          {name}
          {dims ? ` :: ${dims.width} x ${dims.height}` : ""}
          {kb !== undefined ? ` :: ${kb} KB` : ""}
        </span>
      );
    }
  }
  const spreadRows = spreadPageNumbers.map((page, index) => ({
    page,
    label: index === 0 ? "L" : "R",
    body: pageInfoBody(page),
  }));
  const headlessFileInfo =
    spread.right === null ? (
      fileinfo
    ) : (
      <div className="file-info reader-file-info-rows" title={displayedFileInfo}>
        {spreadRows.map((row) => (
          <div className="file-info-row" key={row.page}>
            <span className="file-info-side">
              <Badge>{row.label}</Badge>
            </span>
            <span className="file-info-row-text">{row.body}</span>
          </div>
        ))}
      </div>
    );

  // Every artist, not just the first: an anthology or a joint work lists several, and picking one
  // arbitrarily made the heading look like the others were missing (2026-11-10).
  const artists = Array.from(metadata.data.tags.matchAll(/artist:([^,]+)(?:,|$)/gi))
    .map((match) => match[1].trim())
    .filter(Boolean);
  const primaryArtist = artists[0];
  const formatBadge = isBookExtension(metadata.data.extension) && (
    <>
      {" "}
      <FormatBadge extension={metadata.data.extension} />
    </>
  );
  const archiveHeading = (
    <>
      {metadata.data.title}
      {metadata.data.title_locked && <TitleLockIcon />}
      {primaryArtist && (
        <>
          {" by "}
          <a href={getTagSearchURL("artist", primaryArtist)}>{primaryArtist}</a>
        </>
      )}
      {artists.length > 1 && (
        <Menu
          side="bottom"
          align="start"
          trigger={
            <button
              type="button"
              className="ml-1 cursor-pointer border-0 bg-transparent p-0 align-baseline"
              title={t("reader.allAuthors", { count: artists.length })}
              aria-label={t("reader.allAuthors", { count: artists.length })}
            >
              <i className="fa fa-caret-down" aria-hidden="true" />
            </button>
          }
        >
          {artists.map((artist) => (
            <MenuItem key={artist} closeOnClick>
              <a href={getTagSearchURL("artist", artist)}>{artist}</a>
            </MenuItem>
          ))}
        </Menu>
      )}
      {formatBadge}
    </>
  );

  return (
    <>
      {/* Paused, not switched off, while one of the reader's own layers is open. */}
      <ReaderMagnifier
        active={
          magnifierOn && overlay === null && !showTankSplit && shareItem === null && !moreSheetOpen
        }
      />
      <div
        id="i1"
        className={headless ? "sni reader-headless" : "sni"}
        ref={containerRef}
        style={outerStyle}
      >
        {!headless && !readerSettings.hideHeader && (
          <div id="i2">
            <h1 id="archive-title">{archiveHeading}</h1>
            {metadata.data.quick_view && (
              <QuickViewBar url={metadata.data.quick_view.url} plugin={metadata.data.quick_view.plugin} />
            )}
            {pagesel}
            {arrows}
            {fileinfo}
          </div>
        )}

        {headless && !supportsHover && (
          // Touch headless has no toolbar, and the page never reaches the very top of a phone
          // screen, so those two corners are the one place the jump-to-end buttons can sit
          // without covering artwork.
          <div className="reader-headless-jump">
            <a
              className="fas fa-angle-double-left page-link"
              role="button"
              title={t("reader.firstPage") ?? undefined}
              onClick={() => {
                if (readerSettings.infiniteScroll) selectPage(1);
                else goTo("first");
              }}
            />
            <a
              className="fas fa-angle-double-right page-link"
              role="button"
              title={t("reader.lastPage") ?? undefined}
              onClick={() => {
                if (readerSettings.infiniteScroll) selectPage(totalPages);
                else goTo("last");
              }}
            />
          </div>
        )}

        {headless && (
          // Bottom-left, and deliberately `pointer-events: none`: it captions what is on screen
          // rather than being a control, and in this mode the whole viewport is a turn target.
          <div
            ref={headlessInfoRef}
            className={
              "reader-headless-info" +
              (supportsHover && headlessInfoOverImage ? " is-over-image" : "") +
              (supportsHover && headlessInfoRevealed ? " is-revealed" : "")
            }
          >
            <div className="reader-headless-title">{metadata.data?.title}</div>
            <div
              className={
                "reader-headless-line" + (currentChapter?.tocTitle ? " is-two-line" : "")
              }
            >
              {/* Two lines only when there is a chapter inside the volume to show; otherwise this is
                  the plain one-row caption it has always been. With two lines the counter becomes
                  its own grid cell, vertically centred beside them. */}
              <span className="reader-headless-page-count">
                <span className="reader-headless-page-current">{currentPage}</span>
                <span className="reader-headless-page-total">
                  <span className="reader-headless-page-of">/ </span>
                  {totalPages}
                </span>
              </span>
              {currentChapter && (
                <span className="reader-headless-chapter">
                  <FaBookmark className="reader-headless-chapter-icon" aria-hidden="true" />
                  <span className="reader-headless-chapter-text">
                    {/* Each line truncates on its own: clipping the whole row (the obvious fix) used
                        to push the chapter-start flag off the end, so the marker vanished exactly
                        when a long chapter name needed it. */}
                    <span className="reader-headless-chapter-title-line">
                      <span className="reader-headless-chapter-title">{currentChapter.title}</span>
                      {chapterStartFlag}
                    </span>
                    {currentChapter.tocTitle && (
                      <span className="reader-headless-chapter-toc-line">
                        <span className="reader-headless-chapter-toc">
                          {currentChapter.tocTitle}
                        </span>
                        {tocStartFlag}
                      </span>
                    )}
                  </span>
                </span>
              )}
            </div>
          </div>
        )}

        {headless && showHeadlessFileInfo && (
          <div className="reader-headless-file-info" title={displayedFileInfo}>
            {headlessFileInfo}
          </div>
        )}

        <div
          id="i3"
          ref={imageAreaRef}
          className={
            !readerSettings.infiniteScroll &&
            (!currentSpreadLoaded || !mainReady[spread.left])
              ? "loading"
              : undefined
          }
          style={
            !currentSpreadLoaded && lastSpreadHeightRef.current !== null
              ? { minHeight: lastSpreadHeightRef.current }
              : undefined
          }
        >
          {/* The box the incoming page will occupy. A child rather than the area's own background:
              in fit-height the box is narrower than the area, and a block element with only
              `aspect-ratio`/`max-height` stays pinned to the start edge — `width: fit-content` plus
              `margin: 0 auto` is what centres it in the current fit mode. */}
          {placeholderStyle ? (
            // The visible page is still 0x0 while its bitmap is missing, so the image's own click
            // surface has no area — taps fell on a dead region and paging stalled until the image
            // started painting (real report, 2026-11-04). This row spans the whole area (the box
            // inside it keeps the page's width/ratio), so the usual "left half / right half" turn
            // works during loading too.
            <div
              className="reader-page-placeholder-row"
              onClick={(e) => {
                const isLeftHalf = e.clientX < window.innerWidth / 2;
                e.preventDefault();
                goTo(isLeftHalf ? "prev" : "next");
              }}
            >
              <div className="reader-page-placeholder" style={placeholderStyle} />
            </div>
          ) : null}
          {readerSettings.infiniteScroll ? (
            <div
              id="display"
              className="infinite-scroll"
              ref={infiniteScrollRootRef}
              style={infiniteScrollResumeHidden ? { visibility: "hidden" } : undefined}
            >
              {pages.data.pages.map((url, i) => {
                const hasRealHeight = pageDimensions[i + 1] !== undefined;
                // The box a page will end up in, reserved before it loads: its measured size, or
                // the last page that did load (archives are nearly always uniform). A placeholder
                // of any other height changed size on load, and with the column anchored on the
                // page under the viewport centre, that shrink is what sank the page being read;
                // the bytes already painted were also stretched to the wrong box until then.
                const knownDim =
                  infiniteScrollResumeDimensions.data?.dimensions[i] ?? infiniteFallbackDim;
                const style: React.CSSProperties =
                  !hasRealHeight && knownDim
                    ? {
                        ...imageStyle,
                        ...infinitePlaceholderBox(knownDim, imageStyle),
                      }
                    : imageStyle;
                const src = hasRealHeight || infiniteMayLoad(i + 1) ? url.url : undefined;
                if (src) infiniteRequestedRef.current.add(i + 1);
                else infiniteRequestedRef.current.delete(i + 1);
                return (
                  <img
                    key={url.url}
                    data-page={i + 1}
                    className={
                      hasRealHeight
                        ? "reader-image"
                        : "reader-image loading-placeholder"
                    }
                    src={src}
                    // Without a `src` the browser paints the alt text inside the reserved box.
                    alt={src ? `${t("reader.page")} ${i + 1}` : ""}
                    loading="lazy"
                    draggable={false}
                    style={style}
                    onLoad={(e) => onImageLoad(i + 1, e)}
                    onError={onImageError}
                    onClick={(e) => {
                      // Headless also listens on the document; this click is settled here.
                      e.preventDefault();
                      // With a mouse the whole reading area — page and margin alike — is J (lower half)
                      // or K (upper half), the same as a click beside the page.
                      if (supportsHover) {
                        pressStepKey(e.clientY >= window.innerHeight / 2 ? "next" : "prev");
                        return;
                      }
                      onInfiniteScrollTap(e.clientY, i + 1);
                    }}
                  />
                );
              })}
            </div>
          ) : (
            <div id="display">
              <a
                id="imgLink"
                href={leftUrl}
                // An anchor with an href is a native drag source, and the stamp layer lives inside
                // this one: dragging a stamp started a link drag instead, so Chrome fired
                // `pointercancel` on the marker and the stamp never moved.
                draggable={false}
                onClick={(e) => {
                  if (!isPlainLinkClick(e)) return
                  const x = e.clientX;
                  const isLeftHalf = x < window.innerWidth / 2;
                  e.preventDefault();
                  e.currentTarget.blur();
                  // The stamp layer now lives inside this page link, so its own clicks would
                  // otherwise bubble up here and turn the page.
                  if ((e.target as HTMLElement).closest?.("[data-marker-layer]")) return;
                  stepOrTurn(isLeftHalf ? "prev" : "next", "click");
                }}
                className="reader-page-frame"
                style={{ position: "relative", display: "inline-flex", ...pageFrameFill }}
              >
                <span
                  className="reader-page-frame-inner"
                  style={{ position: "relative", display: "inline-flex", ...pageFrameFill }}
                >
                  {pageTinyBlobs[spread.left] ? (
                    <img
                      className={
                        wipeOn[spread.left]
                          ? "reader-image reader-page-wipe"
                          : "reader-image"
                      }
                      key={`tiny-left-${spread.left}`}
                      src={pageTinyBlobs[spread.left]}
                      alt=""
                      aria-hidden="true"
                      draggable={false}
                      onAnimationEnd={() => releaseTiny(spread.left)}
                      style={{
                        ...tinyUnderlayFor(spread.left),
                        animationDuration: wipeMs[spread.left]
                          ? `${wipeMs[spread.left]}ms`
                          : undefined,
                        // Always above the page: it is the layer being erased, so the page below it
                        // is what the sweep uncovers.
                        zIndex: 2,
                      }}
                    />
                  ) : null}
                  <img
                    id="img"
                    // Remounting on a page turn is what makes the *old* page stop being displayed:
                    // Chrome keeps painting the previous bitmap (and even reports its
                    // `naturalWidth`) until a changed `src` finishes decoding, which on a 20 MB page
                    // over a throttled connection looked exactly like "paging does nothing". A fresh
                    // element has no bitmap and reports 0, so the preview below shows through and
                    // the readiness poll below means what it says.
                    key={`left-${spread.left}`}
                    ref={leftImgRef}
                    data-page={spread.left}
                    className="reader-image"
                    src={
                      pageStreamUrl(spread.left) ??
                      leftUrl
                    }
                    // Fall back to the last box we saw: a page whose dimensions are not known yet
                    // (and whose stream has not produced a header) would otherwise collapse to
                    // zero size, which reads as "paging stopped working".
                    width={
                      pageTinyDims[spread.left]?.width ??
                      pageDimensions[spread.left]?.width ??
                      lastDimsRef.current?.width ??
                      UNKNOWN_PAGE_DIMS.width
                    }
                    height={
                      pageTinyDims[spread.left]?.height ??
                      pageDimensions[spread.left]?.height ??
                      lastDimsRef.current?.height ??
                      UNKNOWN_PAGE_DIMS.height
                    }
                    alt={`${t("reader.page")} ${spread.left}`}
                    fetchPriority="high"
                    // Large pages (a 4900x4300 JPEG is routine here) should decode off the main
                    // thread: a synchronous decode shows up as a ~300ms long task on every page turn,
                    // which is what made fast paging feel like the reader had frozen.
                    decoding="async"
                    onLoad={(e) => onImageLoad(spread.left, e)}
                    onError={onImageError}
                    draggable={false}
                    // No bitmap yet: the element is still 2x2 (its box comes from the width/height
                    // attributes only once the image decodes), and whatever it paints at that size
                    // reads as a stray dot in the middle of the placeholder. The placeholder is the
                    // honest picture of this state, so keep the image invisible until it has pixels.
                    style={{
                      ...placementImageStyle,
                      visibility: mainReady[spread.left] ? undefined : "hidden",
                    }}
                  />
                  {/* Phase 2 on-page translation. Absolutely positioned over the page above (the
                      wrapper is `position: relative`), so the original image's own load/error
                      pipeline is completely unaffected. Renders nothing when translation is off.
                      Also kept per page rather than across the whole spread: an overlay spanning
                      both pages would stretch one page's rendering over a double-page spread. */}
                  {markerTarget && (
                    <TranslationOverlay
                      archiveId={markerTarget.arcId}
                      page={markerTarget.localPage}
                      settings={translationSettings}
                      enabled={translationScope?.enabled ?? false}
                      loadPageImage={loadLeftPageImage}
                      refreshToken={translationRefreshToken}
                    />
                  )}
                  {/* The stamp layer is positioned against this span (`inset: 0`), not against a
                      JS-measured copy of the image's box: a stale measurement of that box used to
                      sit far below the page and stretch the document into a huge blank area. */}
                  {markerTarget && (
                    <MarkerLayer
                      archiveId={markerTarget.arcId}
                      page={markerTarget.localPage}
                      imageRef={leftImgRef}
                      visible={readerSettings.markersVisible}
                      placementMode={markerPlacementMode}
                      onPlaced={() => setMarkerPlacementMode(false)}
                      loggedIn={loggedIn}
                    />
                  )}
                </span>
                {rightUrl && (
                  <span style={{ position: "relative", display: "inline-flex" }}>
                    {spread.right !== null && pageTinyBlobs[spread.right] ? (
                      <img
                        className={
                          wipeOn[spread.right]
                            ? "reader-image reader-page-wipe"
                            : "reader-image"
                        }
                        key={`tiny-right-${spread.right}`}
                        src={pageTinyBlobs[spread.right]}
                        alt=""
                        aria-hidden="true"
                        draggable={false}
                        onAnimationEnd={() => releaseTiny(spread.right as number)}
                        style={{
                          ...tinyUnderlayFor(spread.right),
                          animationDuration: wipeMs[spread.right]
                            ? `${wipeMs[spread.right]}ms`
                            : undefined,
                          zIndex: 2,
                        }}
                      />
                    ) : null}
                    <img
                      id="img_doublepage"
                      key={`right-${spread.right ?? "none"}`}
                      ref={rightImgRef}
                      data-page={spread.right ?? undefined}
                      className="reader-image"
                      src={
                        rightUrl
                          ? (pageStreamUrl(spread.right ?? 0) ?? rightUrl)
                          : undefined
                      }
                      width={
                        pageTinyDims[spread.right ?? 0]?.width ??
                        pageDimensions[spread.right ?? 0]?.width ??
                        lastDimsRef.current?.width
                      }
                      height={
                        pageTinyDims[spread.right ?? 0]?.height ??
                        pageDimensions[spread.right ?? 0]?.height ??
                        lastDimsRef.current?.height
                      }
                      alt={`${t("reader.page")} ${spread.right}`}
                      fetchPriority="high"
                      onLoad={(e) => onImageLoad(spread.right ?? 0, e)}
                      onError={onImageError}
                      draggable={false}
                      style={imageStyle}
                    />
                    {markerTargetRight && (
                      <TranslationOverlay
                        archiveId={markerTargetRight.arcId}
                        page={markerTargetRight.localPage}
                        settings={translationSettings}
                        enabled={translationScope?.enabled ?? false}
                        loadPageImage={loadRightPageImage}
                        refreshToken={translationRefreshToken}
                      />
                    )}
                  </span>
                )}
              </a>
            </div>
          )}
        </div>

        {/* Headless keeps exactly two things on screen: the page above, and this control — the fit
            menu doubles as the way back out, so there is no state with no way to leave it. Touch
            screens get no control at all: they enter from the toolbar and leave by long-pressing,
            and a phone has no fit menu for this to open anyway. */}
        {headless && supportsHover && (
          <div
            className={`reader-headless-controls${headlessControlsRevealed ? " is-revealed" : ""}`}
          >
            <FitMenuButton
              isFullscreen={isFullscreen}
              fullscreenHost={isFullscreen ? containerRef.current : null}
              onToggleFullscreen={toggleFullScreen}
              onSelectFitMode={(mode) => updateReaderSettings({ fitMode: mode })}
              primary={fitAction}
              onPrimaryChange={(action) => {
                setFitAction(action);
                storeFitAction(action);
              }}
              // The split control, even on a phone: this is the only chrome left, so it has to
              // carry the whole fit menu rather than shrink to the bare fullscreen button.
              compact={false}
              headless
              onToggleHeadless={toggleHeadless}
            />
          </div>
        )}

        {!headless && (
          <>
            <div id="i4">
              {fileinfo}
              {isMobileToolbarViewport ? (
                mobileToolbar
              ) : (
                <>
                  {pagesel}
                  {arrows}
                </>
              )}
            </div>

            <div id="i5">
              <div className="sb">
                {/* A real link, not a button: middle-click / ctrl-click must open the library in a new tab. */}
                <Link
                  id="return-to-index"
                  to={routes.library()}
                  title={t("reader.doneReadingGoBackTo") ?? undefined}
                >
                  <i className="fas fa-angle-down fa-3x"></i>
                </Link>
              </div>
            </div>

            <div id="i7" className="if">
              <i className="fas fa-caret-right fa-lg"></i>
              <a href={originalLeftUrl} target="_blank" rel="noreferrer">
                {t("reader.viewFullsizeImage")}
              </a>
              <i className="fas fa-caret-right fa-lg"></i>
              <a style={{ cursor: "pointer" }} onClick={() => void goRandom()}>
                {t("reader.switchToAnotherRandomArchive")}
              </a>
              {loggedIn && (
                <>
                  <i className="fas fa-caret-right fa-lg"></i>
                  <a style={{ cursor: "pointer" }} onClick={cleanCache}>
                    {t("reader.cleanArchiveCache")}
                  </a>
                  {translationScope?.enabled && (
                    <>
                      <i className="fas fa-caret-right fa-lg"></i>
                      <a style={{ cursor: "pointer" }} onClick={retranslatePage}>
                        {t("reader.retranslatePage")}
                      </a>
                    </>
                  )}
                </>
              )}
            </div>
          </>
        )}

        {shareItem && (
          <Suspense fallback={null}>
            <ShareDialog items={[shareItem]} onClose={() => setShareItem(null)} />
          </Suspense>
        )}
        {/* Owned here rather than by the toolbar's bookmark button: the toolbar may close or move
            to another page while the name is being typed. */}
        {archiveId && !supportsHover && (
          <BookmarkNameSheet
            archiveId={archiveId}
            edit={bookmarkNameEdit}
            onClose={() => setBookmarkNameEdit(null)}
          />
        )}
        {showTankSplit && archiveId && isTank && (
          <TankoubonSplitModal
            tankId={archiveId}
            onClose={() => setShowTankSplit(false)}
          />
        )}
        {overlay === "archive" && (
          <ArchiveOverviewOverlay
            archive={metadata.data}
            categories={categories.data}
            loggedIn={loggedIn}
            currentPage={currentPage}
            onClose={() => setOverlay(null)}
            onSelectPage={selectPage}
            autoFocus={overviewAutoScroll.current}
            resolvePage={isTank ? tankReading.getArchiveForPage : undefined}
            tankChapters={isTank ? tankReading.chapters : undefined}
            tankPages={isTank ? pages.data.pages : undefined}
            onOpenTankSplit={() => setShowTankSplit(true)}
            showPageLabels={overviewPageLabels}
            headless={headless}
            pinnedPages={pinnedPages}
            onPinnedPagesChange={setPinnedPages}
            onArchiveReplaced={handleArchiveReplaced}
            replacementVersion={replacementVersion}
            onShare={
              archiveId
                ? () => {
                    // Closed first so the share dialog is not opened underneath the overlay.
                    setOverlay(null);
                    setShareItem({ kind: isTank ? "tankoubon" : "archive", id: archiveId });
                  }
                : undefined
            }
          />
        )}

        {overlay === "settings" && (
          <SettingsOverlay
            settings={readerSettings}
            update={updateReaderSettings}
            infiniteScrollForced={infiniteScrollForced}
            onClose={() => setOverlay(null)}
            stampAutoBookmark={settings.data?.stampautobookmark ?? true}
            stampAutoUnbookmark={settings.data?.stampautounbookmark ?? true}
            onUpdateServerSetting={(partial) =>
              updateSettings.mutateAsync(partial)
            }
            loggedIn={loggedIn}
          />
        )}

        {(overlay === "help" || (overlay === "archive" && helpOverOverview)) && (
          <>
            <div
              id="overlay-shade"
              style={{
                display: "block",
                opacity: 0.6,
                ...(overlay === "archive" ? { zIndex: Z_OVERLAY_ABOVE_LEGACY_MODAL } : null),
              }}
              onClick={() => (overlay === "archive" ? setHelpOverOverview(false) : setOverlay(null))}
            />
            <div
              id="reader-help"
              className="id1 base-overlay small-overlay reader-help-panel"
              style={overlay === "archive" ? { zIndex: Z_OVERLAY_ABOVE_LEGACY_MODAL + 1 } : undefined}
              // Marks the layer so `index.css`'s `html:has([data-overlay="modal"])` lock keeps the
              // reader behind from scrolling; the panel's own scroller stops the chain at its ends.
              data-overlay="modal"
            >
              <div className="navigation-help-toast">{helpContent}</div>
            </div>
          </>
        )}

        {overlay === "marks" && (
          <MarksPanel
            archiveId={archiveId}
            isTank={isTank}
            chapters={tankReading.chapters}
            onJump={selectPage}
            onClose={() => setOverlay(null)}
          />
        )}
        {overlay === "goto" && (
          <>
            <div
              id="overlay-shade"
              style={{ display: "block", opacity: 0.6 }}
              onClick={() => setOverlay(null)}
            />
            <form
              id="reader-goto-osd"
              role="dialog"
              aria-modal="true"
              aria-label={t("reader.goToPageTitle")}
              onSubmit={(e) => {
                e.preventDefault();
                const field = e.currentTarget.elements.namedItem("page") as HTMLInputElement;
                jumpToTypedPage(field.value);
              }}
            >
              <div className="reader-goto-osd-title">{t("reader.goToPageTitle")}</div>
              <div className="reader-goto-osd-row">
                <input
                  ref={gotoInputRef}
                  name="page"
                  type="text"
                  inputMode="numeric"
                  autoComplete="off"
                  maxLength={String(totalPages).length}
                  defaultValue={currentPage}
                  autoFocus
                  onFocus={(e) => e.currentTarget.select()}
                  onKeyDown={(e) => {
                    // The reader's own key handler ignores inputs, so these keys are handled here.
                    if (e.key === "Escape") {
                      e.preventDefault();
                      setOverlay(null);
                      return;
                    }
                    if (e.ctrlKey || e.metaKey || e.altKey) return;
                    // Any other typed character that is not a digit ends the number, like Enter.
                    if (e.key === "Tab" || (e.key.length === 1 && !/[0-9]/.test(e.key))) {
                      e.preventDefault();
                      jumpToTypedPage(e.currentTarget.value);
                    }
                  }}
                  onChange={(e) => {
                    const digits = e.currentTarget.value.replace(/\D/g, "");
                    e.currentTarget.value = digits;
                    // Jump as soon as another digit could only overshoot the last page.
                    const page = Number(digits);
                    if (digits && page > 0 && page * 10 > totalPages) jumpToTypedPage(digits);
                  }}
                  aria-label={t("reader.goToPageTitle")}
                />
                <span className="reader-goto-osd-total">/ {totalPages}</span>
              </div>
              <div className="reader-goto-osd-hint">{t("reader.goToPageHint")}</div>
            </form>
            {/* Desktop only: a page scrubber along the bottom. Dragging previews the page (in the
                field above too); releasing, or a plain click on the track, jumps there. */}
            {supportsHover && totalPages > 1 && (
              <div className="reader-goto-scrubber">
                <Slider
                  min={1}
                  max={totalPages}
                  value={scrubPage ?? currentPage}
                  onValueChange={(page) => {
                    setScrubPage(page);
                    if (gotoInputRef.current) gotoInputRef.current.value = String(page);
                  }}
                  onValueCommitted={(page) => {
                    setScrubPage(null);
                    jumpToTypedPage(String(page));
                  }}
                  thumbLabel={`${scrubPage ?? currentPage} / ${totalPages}`}
                  ticks={scrubberTicks}
                  marks={scrubberMarks}
                  // No "1" (it never changes); an invisible copy of the total keeps the bar centred.
                  start={
                    <span className="reader-goto-scrubber-end invisible" aria-hidden="true">
                      {totalPages}
                    </span>
                  }
                  end={<span className="reader-goto-scrubber-end">{totalPages}</span>}
                  preview={(page) => {
                    const target = isTank
                      ? tankReading.getArchiveForPage(page)
                      : archiveId
                        ? { arcId: archiveId, localPage: page }
                        : null;
                    const chapter = chapterOfPage(page);
                    const bookmarkName = bookmarkNameByPage.get(page);
                    return (
                      <span className="reader-goto-preview">
                        {target && (
                          <img
                            key={`${target.arcId}-${target.localPage}`}
                            src={archiveThumbUrl(target.arcId, target.localPage)}
                            alt=""
                          />
                        )}
                        <span className="reader-goto-preview-page">
                          {page} / {totalPages}
                        </span>
                        {chapter && <span className="reader-goto-preview-chapter">{chapter}</span>}
                        {bookmarkName && (
                          <span className="reader-goto-preview-bookmark">
                            <i className="fas fa-bookmark" aria-hidden="true" /> {bookmarkName}
                          </span>
                        )}
                      </span>
                    );
                  }}
                  aria-label={t("reader.goToPageTitle") ?? undefined}
                />
              </div>
            )}
          </>
        )}

        {overlay === "chapters" && (
          <>
            <div
              id="overlay-shade"
              style={{ display: "block", opacity: 0.6, overscrollBehavior: "contain" }}
              onClick={() => setOverlay(null)}
            />
            <div
              id="reader-chapter-osd"
              ref={chapterOsdRef}
              role="dialog"
              aria-modal="true"
              aria-label={t("reader.chapterJumpTitle")}
              onClick={(e) => e.stopPropagation()}
            >
              <div className="reader-chapter-osd-head">
                <span className="reader-chapter-osd-title">
                  {t("reader.chapterJumpTitle")}
                </span>
                <span className="reader-chapter-osd-hint">
                  {t("reader.chapterJumpHint")}
                </span>
              </div>
              {chapterGroups.length === 0 ? (
                <p className="reader-chapter-osd-empty">{t("reader.chapterJumpEmpty")}</p>
              ) : (
                <div className="reader-chapter-osd-grid">
                  {chapterGroups.map((group, index) => (
                    <div
                      key={`${group.page}-${index}`}
                      className={`reader-chapter-osd-card${
                        group.page === activeChapterPage ? " is-active" : ""
                      }`}
                    >
                      <button
                        type="button"
                        className="reader-chapter-osd-card-main"
                        onClick={() => selectPage(group.page)}
                      >
                        <span className="reader-chapter-osd-thumbwrap">
                          <img
                            className="reader-chapter-osd-thumb"
                            src={chapterThumbUrl(group.page)}
                            alt=""
                            loading="lazy"
                            decoding="async"
                          />
                        </span>
                        <span className="reader-chapter-osd-meta">
                          <span className="reader-chapter-osd-lines">
                            <span className="reader-chapter-osd-name">{group.title}</span>
                            <span className="reader-chapter-osd-page">{group.page}</span>
                          </span>
                          {index < 10 && (
                            <span className="reader-chapter-osd-key">
                              <span className="reader-chapter-osd-keycap">{index}</span>
                            </span>
                          )}
                        </span>
                      </button>
                      {group.children.length > 0 && (
                        <div className="reader-chapter-osd-children">
                          {group.children.map((child, childIndex) => (
                            <button
                              type="button"
                              key={`${child.page}-${childIndex}`}
                              className={`reader-chapter-osd-child${
                                child.page === activeChapterPage ? " is-active" : ""
                              }`}
                              onClick={() => selectPage(child.page)}
                            >
                              <span className="reader-chapter-osd-name">{child.title}</span>
                              <span className="reader-chapter-osd-page">{child.page}</span>
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}

        {archiveTransition && (
          <>
            <div
              id="overlay-shade"
              style={{
                display: "block",
                opacity: 0.85,
                overscrollBehavior: "contain",
              }}
              onClick={() => setArchiveTransition(null)}
            />
            <div
              className="rec-overlay"
              onClick={() => setArchiveTransition(null)}
              style={{
                position: "fixed",
                top: "50%",
                left: 0,
                right: 0,
                transform: "translateY(-50%)",
                textAlign: "center",
                zIndex: 9001,
                background: "transparent",
                maxHeight: "95vh",
                overflowY: "auto",
                overscrollBehavior: "contain",
                paddingBottom: 16,
              }}
            >
              {metadata.data?.title && (
                <p
                  style={{
                    fontSize: 13,
                    color: "rgba(255,255,255,0.8)",
                    marginBottom: 4,
                  }}
                >
                  {t("reader.currentlyReading")}: {metadata.data.title}{" "}
                  <FormatBadge extension={metadata.data.extension} />
                </p>
              )}
              <p style={{ fontSize: 16, fontWeight: "bold", color: "#fff" }}>
                {t("reader.youMightAlsoLike")}
              </p>
              {/* The end of a volume is where someone is most likely to rate it, and the sheet is
                  already up — but only offer it while the work is still unrated, since a rated one
                  can be changed from its own page. `stopPropagation`: the overlay's own click
                  closes it, which would swallow the star click. */}
              {archiveId && archiveTransition.unratedAtOpen && (
                <div
                  onClick={(e) => e.stopPropagation()}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "center",
                    gap: 8,
                    margin: "2px 0 10px",
                  }}
                >
                  <span style={{ fontSize: 13, color: "rgba(255,255,255,0.82)" }}>
                    {t("reader.rateThis")}
                  </span>
                  <RatingWidget archiveId={archiveId} tags={metadata.data.tags} size={26} />
                </div>
              )}
              {archiveTransition.recommendations === null && (
                /* Skeleton while the (un-prefetched) LLM rerank is in flight — grey card shapes
                 matching the real cards' dimensions. */
                <div className="rec-row" aria-busy="true">
                  {Array.from({ length: 10 }).map((_, i) => (
                    <div
                      key={i}
                      className="rec-card rec-skeleton"
                      style={{
                        background: "rgba(255,255,255,0.1)",
                        border: "none",
                      }}
                    >
                      <div
                        style={{
                          width: "100%",
                          aspectRatio: "3 / 4",
                          borderRadius: 4,
                          background: "rgba(255,255,255,0.08)",
                        }}
                      />
                      <div
                        style={{
                          height: 11,
                          marginTop: 6,
                          width: "80%",
                          background: "rgba(255,255,255,0.08)",
                          borderRadius: 2,
                        }}
                      />
                    </div>
                  ))}
                </div>
              )}
              {archiveTransition.recommendations !== null &&
                archiveTransition.recommendations.length > 0 && (
                  /* 10 cards on desktop, 5 per row (two rows) — the fixed card width makes the
                 flex-wrap land at 5 across within this container's max width; narrow viewports
                 wrap to fewer per row naturally. */
                  <div className="rec-row">
                    {archiveTransition.recommendations
                      .slice(0, 10)
                      .map((rec) => (
                        <div key={rec.archive_id} className="rec-card">
                          <a
                            href={`/reader/${rec.archive_id}`}
                            title={rec.title}
                            style={{ display: "block", textDecoration: "none" }}
                            onClick={() => setArchiveTransition(null)}
                          >
                            <div style={{ position: "relative" }}>
                              <img
                                src={
                                  rec.archive_id.startsWith("TANK_")
                                    ? `/api/tankoubons/${rec.archive_id}/thumbnail?no_fallback=true`
                                    : `/api/archives/${rec.archive_id}/thumbnail?no_fallback=true`
                                }
                                alt={rec.title}
                                loading="lazy"
                              />
                              {(rec.isnew || rec.is_read || rec.is_tank) && (
                                <span
                                  style={{
                                    position: "absolute",
                                    top: 4,
                                    left: 4,
                                    fontSize: 10,
                                    lineHeight: 1,
                                    display: "flex",
                                    gap: 3,
                                  }}
                                >
                                  {rec.is_tank && (
                                    <span style={badgeChipStyle}>
                                      <StatusIcon
                                        kind="tankoubon"
                                        title={
                                          t("library.tankoubon") ?? undefined
                                        }
                                      />
                                    </span>
                                  )}
                                  {rec.isnew && (
                                    <span style={badgeChipStyle}>
                                      <StatusIcon
                                        kind="new"
                                        title={t("library.new") ?? undefined}
                                      />
                                    </span>
                                  )}
                                  {rec.is_read && (
                                    <span style={badgeChipStyle}>
                                      <StatusIcon
                                        kind="read"
                                        title={t("common.read") ?? undefined}
                                      />
                                    </span>
                                  )}
                                </span>
                              )}
                            </div>
                            <div className="rec-title">
                              <span>{rec.title}</span>
                              {rec.extension && (
                                <>
                                  {" "}
                                  <FormatBadge extension={rec.extension} />
                                </>
                              )}
                            </div>
                          </a>
                        </div>
                      ))}
                  </div>
                )}
              <div style={{ marginTop: 18 }}>
                <input
                  type="button"
                  className="stdbtn"
                  value={t("common.returnToLibrary") ?? undefined}
                  onClick={() => navigate(routes.library())}
                />
              </div>
            </div>
            <button
              type="button"
              aria-label={t("reader.close") ?? undefined}
              onClick={() => setArchiveTransition(null)}
              style={{
                position: "fixed",
                top: 16,
                right: 16,
                width: 36,
                height: 36,
                borderRadius: "50%",
                border: "none",
                cursor: "pointer",
                padding: 0,
                display: "inline-flex",
                alignItems: "center",
                justifyContent: "center",
                background: "rgba(255,255,255,0.2)",
                color: "#fff",
                zIndex: 9002,
              }}
              onMouseEnter={(e) =>
                (e.currentTarget.style.background = "rgba(255,255,255,0.45)")
              }
              onMouseLeave={(e) =>
                (e.currentTarget.style.background = "rgba(255,255,255,0.2)")
              }
            >
              <i className="fas fa-times" aria-hidden="true"></i>
            </button>
          </>
        )}
      </div>
      {!headless && <Footer />}
    </>
  );
}
