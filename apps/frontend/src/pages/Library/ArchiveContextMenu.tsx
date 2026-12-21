import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";

import { startDownload } from "@/api/download";
import { type ArchiveReadState, useCreateCategory } from "@/api/hooks";
import type { ArchiveMetadata } from "@/api/types";
import {
  BottomSheet,
  PopupMenu,
  PopupMenuItem,
  PopupMenuSeparator,
  SheetGrid,
  SheetTile,
} from "@/components/common-ui/Display";
import { RatingWidget } from "@/components/common-ui/Form";
import { SheetTitle } from "@/components/Display/SheetTitle";
import { newCategoryDialog } from "@/dialog";
import {
  PHONE_QUERY,
  useIsNarrowViewport,
} from "@/hooks/useIsNarrowViewport";
import { useMenuPalette } from "@/hooks/useMenuPalette";
import { useSwipe } from "@/hooks/useSwipe";
import { copyWithToast } from "@/lib/clipboard";
import { routes } from "@/lib/routes";
import { splitTagsByNamespace } from "@/lib/tagFormat";
import { isTankoubonId } from "@/lib/utils/isTankoubonId";
import { FONT_SIZE_XS, Z_OVERLAY_BACKDROP, Z_OVERLAY_CONTENT } from "@/theme";
import { toast } from "@/toast";

import { useDuplicateMark } from "./ArchiveMarks";
import { type ContextMenuState } from "./types";

// The phone sheet's cover, and how far it rises above the sheet's top edge.
const COVER_WIDTH = 74;
const COVER_HEIGHT = 104;
const COVER_RISE = 24;

/** Ports legacy's right-click menu — same action set and login-gating (Edit/Delete/Rating/
 * Category only shown when logged in). Closes on any outside click or right-click. */
export function ArchiveContextMenu({
  state,
  categories,
  loggedIn,
  liveArchives,
  onClose,
  onToggleCategory,
  onDelete,
  onOpen,
  onRatingChange,
  onToggleSelection,
  isSelected,
  onSetReadState,
  onShare,
  onShowStats,
}: {
  state: ContextMenuState;
  categories:
    | { id: string; name: string; search: string | null; archives: string[] }[]
    | undefined;
  loggedIn: boolean;
  /** The live, refetch-synced search results — `state.archive` is a stale right-click-time
   * snapshot; looked up by id so the rating row reflects the just-saved value. */
  liveArchives: ArchiveMetadata[];
  onClose: () => void;
  onToggleCategory: (
    categoryId: string,
    archiveId: string,
    currentlyIn: boolean,
  ) => void;
  onDelete: (archiveId: string, isTank: boolean) => void;
  onOpen: (id: string, fromStart?: boolean) => void;
  onRatingChange: (
    archiveId: string,
    isTank: boolean,
    rating: string | null,
  ) => void;
  onToggleSelection: (id: string) => void;
  isSelected: boolean;
  /** Mutation lives in the parent, not here — `onClose()` unmounts this menu immediately, which
   * would tear down a locally-owned mutation before its callback ever fires. */
  onSetReadState: (archiveId: string, state: ArchiveReadState) => void;
  /** 017: opens the share dialog for this item (the parent widens it to the whole selection). */
  onShare: (archiveId: string) => void;
  /** 035: opens the reading-statistics modal, which the parent owns for the same reason. */
  onShowStats: (archiveId: string) => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { x, y } = state;
  const archive =
    liveArchives.find((a) => a.arcid === state.archive.arcid) ?? state.archive;
  const isTank = isTankoubonId(archive.arcid);
  const staticCategories = (categories ?? []).filter((c) => !c.search);
  const createCategory = useCreateCategory();
  /** Creates a category and, unless it is dynamic (its members come from its search), puts this
   * archive in it — what choosing "new category" from "add to category" means. */
  async function createCategoryWithArchive() {
    const result = await newCategoryDialog();
    if (result === null) return;
    try {
      const data = await createCategory.mutateAsync(result);
      if (!result.isDynamic) onToggleCategory(data.category_id, archive.arcid, false);
    } catch {
      toast({ heading: t("common.errorModifyingCategory") ?? undefined, icon: "error" });
    }
  }
  const [categoryMenuOpen, setCategoryMenuOpen] = useState(false);
  const [categorySheetOpen, setCategorySheetOpen] = useState(false);
  // The phone sheet's cover leaves a strip of unused space under it: an arrow there unfolds the
  // archive's summary, disabled (rather than hidden) when there is nothing to unfold.
  const [summaryOpen, setSummaryOpen] = useState(false);
  // Controlled so a swipe-down can request the drawer's own exit slide: calling `onClose` here
  // would unmount the sheet on the spot, with no animation to speak of. Opened one frame after
  // mount, exactly like `BottomSheet`'s own uncontrolled path, so the entry slide still plays.
  const [sheetOpen, setSheetOpen] = useState(false);
  useEffect(() => {
    const frame = requestAnimationFrame(() => setSheetOpen(true));
    return () => cancelAnimationFrame(frame);
  }, []);
  const summary = archive.summary?.trim() ?? "";
  // An upward swipe anywhere on the sheet unfolds the summary too — except while text is being
  // selected, where the same drag is how the id chip gets copied. Only watched: downward is the
  // sheet's own swipe, which carries the exit animation.
  const [sheetBody, setSheetBody] = useState<HTMLDivElement | null>(null);
  useSwipe(sheetBody, {
    directions: ["up"],
    threshold: 30,
    canStart: () => !window.getSelection()?.toString(),
    onSwipe: () => {
      if (window.getSelection()?.toString()) return;
      if (summary && !summaryOpen) setSummaryOpen(true);
    },
  });
  const palette = useMenuPalette();
  // Phone width gets a bottom action sheet instead of the floating menu.
  const narrow = useIsNarrowViewport(PHONE_QUERY);
  const menuRef = useRef<HTMLUListElement | null>(null);
  const [position, setPosition] = useState<{ left: number; top: number } | null>(null);
  // Geometry decided from the row's rect when the submenu opens: align with the row, then bound
  // the panel to the room actually left on that side. No post-mount measurement, so the panel
  // never renders at an overflowing position first.
  const [submenuPlacement, setSubmenuPlacement] = useState<{
    side: "left" | "right";
    up: boolean;
    maxHeight: number;
    maxWidth: number;
  } | null>(null);

  // `state.x/y` are document coordinates (clientX/Y + scroll), so keep `position: absolute` and
  // clamp against the *visual* viewport: on mobile `window.innerHeight` still counts the strip a
  // collapsed browser toolbar will cover, which is why clamping to it alone still let the menu run
  // off the bottom. `visualViewport` is the area actually visible right now.
  useLayoutEffect(() => {
    function place() {
      const menu = menuRef.current;
      if (!menu) return;
      const rect = menu.getBoundingClientRect();
      const margin = 8;
      const viewport = window.visualViewport;
      const scrollX = window.scrollX;
      const scrollY = window.scrollY;
      const visibleLeft = scrollX + (viewport?.offsetLeft ?? 0);
      const visibleTop = scrollY + (viewport?.offsetTop ?? 0);
      const visibleRight = visibleLeft + (viewport?.width ?? window.innerWidth);
      const visibleBottom = visibleTop + (viewport?.height ?? window.innerHeight);
      let left = x;
      let top = y;
      if (left + rect.width + margin > visibleRight) left = x - rect.width;
      if (top + rect.height + margin > visibleBottom) {
        top = visibleBottom - rect.height - margin;
      }
      left = Math.min(
        Math.max(visibleLeft + margin, left),
        Math.max(visibleLeft + margin, visibleRight - rect.width - margin),
      );
      top = Math.min(
        Math.max(visibleTop + margin, top),
        Math.max(visibleTop + margin, visibleBottom - rect.height - margin),
      );
      setPosition({ left, top });
    }
    // Placed once, in document coordinates: the menu then scrolls with the page and keeps its
    // position relative to the archive card. Only a width change (rotation, desktop window resize)
    // re-measures — a height-only resize is the mobile toolbar showing/hiding, and re-clamping for
    // that would visibly drag the menu away from its card.
    place();
    let lastWidth = window.innerWidth;
    function onResize() {
      if (window.innerWidth === lastWidth) return;
      lastWidth = window.innerWidth;
      place();
    }
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [x, y]);

  // Submenu opens on hover; a short close delay absorbs the mouse crossing the gap into it.
  const closeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** Place the panel beside the parent menu so the two never overlap, then fit it to the room. */
  function placeSubmenu(trigger: HTMLElement) {
    const anchor = menuRef.current?.getBoundingClientRect();
    const row = trigger.getBoundingClientRect();
    const viewport = window.visualViewport;
    const width = viewport?.width ?? window.innerWidth;
    const height = viewport?.height ?? window.innerHeight;
    const margin = 8;
    const side_ = anchor ?? row;
    const roomRight = width - margin - side_.right;
    const roomLeft = side_.left - margin;
    // Prefer the side with room beside the menu; never slide the panel over the menu itself.
    const side = roomRight >= 180 || roomRight >= roomLeft ? "right" : "left";
    const rows = Math.max(1, staticCategories.length);
    const needed = Math.min(220, rows * 30 + 14);
    const below = height - margin - row.bottom;
    const above = row.top - margin;
    // Vertical alignment is not required: open downwards when the list fits there, upwards when
    // only that side does. The panel scrolls instead of running off the screen.
    const up = below < needed && above > below;
    setSubmenuPlacement({
      side,
      up,
      maxWidth: Math.max(120, side === "right" ? roomRight : roomLeft),
      maxHeight: Math.min(220, Math.max(72, up ? above : below)),
    });
  }
  function openSubmenu(which: "category", trigger?: HTMLElement | null) {
    if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
    if (trigger) placeSubmenu(trigger);
    setCategoryMenuOpen(which === "category");
  }
  function scheduleCloseSubmenus() {
    if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
    closeTimerRef.current = setTimeout(() => {
      setCategoryMenuOpen(false);
    }, 200);
  }

  function copyLink() {
    const url = `${window.location.origin}${routes.reader(archive.arcid)}`;
    // `copyWithToast` falls back to a selection-based copy: the async clipboard API needs a secure
    // context, and a home instance is usually reached over plain HTTP, where this used to throw
    // before even the failure toast could appear.
    void copyWithToast(
      url,
      t("library.linkCopiedToClipboard") ?? "",
      t("library.failedToCopyLink") ?? "",
    );
  }

  type Action = { key: string; icon: string; label: ReactNode; run: () => void };
  const act = (key: string, icon: string, label: ReactNode, run: () => void): Action => ({
    key,
    icon,
    label,
    run: () => {
      onClose();
      run();
    },
  });
  const everRead = Math.max(archive.furthest_page ?? 0, archive.progress) > 0
  const primaryActions: Action[] = [
    act("read", "fa-book-open", t("common.read"), () => onOpen(archive.arcid)),
    // A guest's progress lives in this browser, so the card cannot tell whether it is past page 1.
    ...(!loggedIn || archive.progress > 1
      ? [
          act("from-start", "fa-backward-step", t("library.readFromFirstPage"), () =>
            onOpen(archive.arcid, true),
          ),
        ]
      : []),
    ...(loggedIn && !isTank && archive.pagecount > 0
      ? [
          // Read means read at some point (the furthest page), so a re-read work still offers
          // "mark as unread" — which clears that too, along with when it was read.
          act(
            "progress",
            everRead ? "fa-eye-slash" : "fa-eye",
            everRead ? t("library.markAsUnread") : t("library.markAsRead"),
            () => onSetReadState(archive.arcid, everRead ? "unread" : "read"),
          ),
          // Starting over keeps it read and in reading history; only the resume page moves.
          ...(archive.progress > 1
            ? [
                act("restart", "fa-rotate-left", t("library.restartReading"), () =>
                  onSetReadState(archive.arcid, "restart"),
                ),
              ]
            : []),
        ]
      : []),
    ...(loggedIn
      ? [
          act("download", "fa-download", t("library.download"), () => {
            void startDownload(
              isTank ? `/api/tankoubons/${archive.arcid}` : `/api/archives/${archive.arcid}`,
            );
          }),
          act("share", "fa-share-nodes", t("share.action.share"), () => onShare(archive.arcid)),
          act("stats", "fa-chart-column", t("readStats.action"), () => onShowStats(archive.arcid)),
        ]
      : []),
    act("link", "fa-link", t("library.copyLink"), copyLink),
    ...(loggedIn
      ? [
          act(
            "select",
            "fa-check-square",
            isSelected ? t("library.removeFromSelection") : t("library.addToSelection"),
            () => onToggleSelection(archive.arcid),
          ),
        ]
      : []),
  ];
  const editAction = act(
    "edit",
    "fa-pen",
    isTank ? t("common.editTankoubon") : t("library.editMetadata"),
    () => navigate(isTank ? routes.tankoubonEdit(archive.arcid) : routes.edit(archive.arcid)),
  );
  const deleteAction = act("delete", "fa-trash", t("common.delete"), () =>
    onDelete(archive.arcid, isTank),
  );
  // Only when the archive (or one of a Tankoubon's members) is still waiting for a duplicate
  // review: the link is a shortcut to the group, not a general entry.
  const duplicateMark = useDuplicateMark(archive.arcid);
  const duplicatesAction: Action[] = duplicateMark
    ? [
        act("duplicates", "fa-clone", t("duplicates.openGroup"), () =>
          navigate(routes.duplicates({ group: duplicateMark.member, status: "pending" })),
        ),
      ]
    : [];
  const ratingWidget = (size: number) => (
    <RatingWidget
      archiveId={archive.arcid}
      tags={archive.tags}
      size={size}
      onChange={(nextTags) => {
        const tagsByNamespace = splitTagsByNamespace(nextTags);
        const rating = tagsByNamespace.rating?.[0] ?? null;
        onRatingChange(archive.arcid, isTank, rating);
      }}
    />
  );

  if (narrow) {
    // Not through `act`: it opens a second sheet over this one instead of closing the menu.
    const categoryAction: Action = {
      key: "category",
      icon: "fa-search-plus",
      label: t("library.addToCategory"),
      run: () => setCategorySheetOpen(true),
    };
    const sheetActions = loggedIn
      ? [...primaryActions, ...duplicatesAction, editAction, categoryAction, deleteAction]
      : primaryActions;
    return (
      <BottomSheet
        open={sheetOpen}
        onClose={() => {
          setSummaryOpen(false);
          setSheetOpen(false);
        }}
        onExited={onClose}
        cancelLabel={t("common.cancel")}
        overhang={
          // Rises above the sheet's edge, so the cover can be larger than the title block beside it.
          <img
            src={
              isTank
                ? `/api/tankoubons/${archive.arcid}/thumbnail`
                : `/api/archives/${archive.arcid}/thumbnail`
            }
            alt=""
            className="rounded object-cover"
            style={{ width: COVER_WIDTH, height: COVER_HEIGHT, marginTop: -COVER_RISE, boxShadow: "0 2px 8px rgba(0,0,0,0.35)" }}
          />
        }
      >
        <div ref={setSheetBody}>
        <div className="flex items-start gap-3" style={{ padding: "8px 0 12px", textAlign: "left", minHeight: COVER_HEIGHT - COVER_RISE + 6 }}>
          <div className="relative shrink-0" style={{ width: COVER_WIDTH, alignSelf: "stretch" }}>
            {/* Pinned to the column's bottom rather than laid out after a spacer: the strip under
                the cover is exactly the room the row's other column leaves. */}
            <button
              type="button"
              aria-label={t(summaryOpen ? "library.hideSummary" : "library.showSummary")}
              aria-expanded={summaryOpen}
              disabled={!summary}
              onClick={() => summary && setSummaryOpen((open) => !open)}
              style={{
                position: "absolute",
                left: 0,
                right: 0,
                bottom: 0,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                height: 22,
                margin: "auto",
                padding: 0,
                border: 0,
                borderRadius: 4,
                background: "transparent",
                color: "inherit",
                opacity: summary ? 0.75 : 0.28,
                cursor: summary ? "pointer" : "default",
              }}
            >
              <i
                className={`fa ${summaryOpen ? "fa-caret-down" : "fa-caret-up"}`}
                style={{ fontSize: 14 }}
                aria-hidden="true"
              />
            </button>
          </div>
          <div className="min-w-0 flex-1">
            <SheetTitle title={archive.title} />
            {/* The id on one line, small: it is what logs, the API and a bug report name an archive
                by, and a phone has no hover tooltip or address bar to read it from. A tap selects
                all of it for copying; the translucent grey chip reads on every theme. */}
            <div
              className="truncate select-all"
              style={{
                display: "inline-block",
                maxWidth: "100%",
                marginTop: 4,
                padding: "1px 6px",
                borderRadius: 4,
                background: "rgba(128,128,128,0.22)",
                fontSize: FONT_SIZE_XS,
                fontFamily: "monospace",
                fontStyle: "italic",
                cursor: "text",
              }}
              onClick={(e) => window.getSelection()?.selectAllChildren(e.currentTarget)}
            >
              {archive.arcid}
            </div>
            {loggedIn && <div style={{ marginTop: 8 }}>{ratingWidget(28)}</div>}
          </div>
        </div>
        {summaryOpen && summary && (
          <div
            data-sheet-scroll
            className="sheet-summary-scroll"
            style={{
              // Three lines; anything longer scrolls inside this box.
              maxHeight: 59,
              overflowY: "auto",
              padding: "0 0 10px",
              textAlign: "left",
              fontSize: 13,
              lineHeight: 1.5,
              whiteSpace: "pre-wrap",
              opacity: 0.9,
            }}
          >
            {summary}
          </div>
        )}
        <SheetGrid separator={palette.separator}>
          {sheetActions.map((a) => (
            <SheetTile key={a.key} icon={a.icon} onClick={a.run} danger={a.key === "delete"}>
              {a.label}
            </SheetTile>
          ))}
        </SheetGrid>
        </div>
        {loggedIn && (
          <BottomSheet
            open={categorySheetOpen}
            onClose={() => setCategorySheetOpen(false)}
            cancelLabel={t("common.cancel")}
          >
            <div style={{ fontSize: 15, fontWeight: 600, padding: "8px 0 12px", textAlign: "left" }}>
              {t("library.addToCategory")}
            </div>
            {staticCategories.length === 0 ? (
              <div style={{ opacity: 0.6, paddingBottom: 6 }}>{t("library.noCategoriesFound")}</div>
            ) : (
              <SheetGrid>
                {staticCategories.map((c) => {
                  const currentlyIn = c.archives.includes(archive.arcid);
                  return (
                    <SheetTile
                      key={c.id}
                      onClick={() => onToggleCategory(c.id, archive.arcid, currentlyIn)}
                      style={
                        currentlyIn
                          ? { background: palette.hoverBg, color: palette.hoverText }
                          : undefined
                      }
                    >
                      {currentlyIn && <i className="fa fa-check" style={{ marginRight: 6 }}></i>}
                      {c.name}
                    </SheetTile>
                  );
                })}
              </SheetGrid>
            )}
            {/* Its own row under a thin rule: an action, not one more category. */}
            <div style={{ marginTop: 12 }}>
              <SheetGrid separator={palette.separator}>
                <SheetTile
                  icon="fa-plus"
                  onClick={() => void createCategoryWithArchive()}
                  style={{ gridColumn: "1 / -1" }}
                >
                  {t("common.newCategory")}…
                </SheetTile>
              </SheetGrid>
            </div>
          </BottomSheet>
        )}
      </BottomSheet>
    );
  }

  return (
    <>
      <div
        style={{ position: "fixed", inset: 0, zIndex: Z_OVERLAY_BACKDROP }}
        onClick={onClose}
        onContextMenu={(e) => {
          e.preventDefault();
          onClose();
        }}
      />
      <PopupMenu
        ref={menuRef}
        style={{
          position: "absolute",
          top: position?.top ?? y,
          left: position?.left ?? x,
          // Hidden for the one layout pass before the menu has been measured, so it never flashes
          // at the overflowing position first.
          visibility: position ? "visible" : "hidden",
          // Dynamic viewport height so a browser toolbar showing/hiding never re-creates overflow.
          // While the category submenu is open both are dropped: an `overflow` other than visible
          // clips the absolutely-positioned submenu, which is what made it look like the entry
          // simply refused to expand (and the scrollbar the user saw was this same box).
          maxHeight: categoryMenuOpen ? undefined : "calc(100dvh - 24px)",
          overflowY: categoryMenuOpen ? "visible" : "auto",
          zIndex: Z_OVERLAY_CONTENT,
        }}
      >
        {loggedIn && (
          <>
            <li
              className="flex items-center justify-center gap-1 px-2 pt-1"
              style={{
                paddingBottom: ".45em",
                borderBottom: `1px solid ${palette.separator}`,
                marginBottom: ".35em",
              }}
            >
              {ratingWidget(16)}
            </li>
          </>
        )}
        {[...primaryActions, ...duplicatesAction].map((a) => (
          <PopupMenuItem key={a.key} onClick={a.run}>
            <i className={`fa ${a.icon}`} style={{ width: 18 }}></i> {a.label}
          </PopupMenuItem>
        ))}
        {loggedIn && (
          <>
            <PopupMenuSeparator />
            <PopupMenuItem onClick={editAction.run}>
              <i className={`fa ${editAction.icon}`} style={{ width: 18 }}></i> {editAction.label}
            </PopupMenuItem>
            <PopupMenuItem
              style={{ position: "relative" }}
              onMouseEnter={(e) => openSubmenu("category", e.currentTarget)}
              onMouseLeave={scheduleCloseSubmenus}
              // Hover is the only way this opened before, so on a touch screen (no hover) the
              // submenu could never appear at all. A tap toggles it instead.
              onClick={(e) => {
                if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
                if (categoryMenuOpen) {
                  setCategoryMenuOpen(false);
                } else {
                  openSubmenu("category", e.currentTarget);
                }
              }}
            >
              <i className="fa fa-search-plus" style={{ width: 18 }}></i>{" "}
              {t("library.addToCategory")}
              {categoryMenuOpen && (
                <PopupMenu
                  portal={false}
                  style={{
                    position: "absolute",
                    ...(submenuPlacement?.side === "left"
                      ? { right: "100%" }
                      : { left: "100%" }),
                    ...(submenuPlacement?.up ? { bottom: 0 } : { top: 0 }),
                    maxHeight: submenuPlacement?.maxHeight ?? 220,
                    maxWidth: submenuPlacement?.maxWidth ?? "calc(100vw - 16px)",
                    overflowY: "auto",
                    overflowX: "hidden",
                  }}
                  onMouseEnter={() => openSubmenu("category")}
                  onMouseLeave={scheduleCloseSubmenus}
                >
                  {staticCategories.length === 0 && (
                    <PopupMenuItem disabled>
                      {t("library.noCategoriesFound")}
                    </PopupMenuItem>
                  )}
                  {staticCategories.map((c) => {
                    const currentlyIn = c.archives.includes(archive.arcid);
                    return (
                      <PopupMenuItem
                        key={c.id}
                        onClick={() =>
                          onToggleCategory(c.id, archive.arcid, currentlyIn)
                        }
                      >
                        <input
                          type="checkbox"
                          readOnly
                          checked={currentlyIn}
                          style={{ verticalAlign: "middle" }}
                        />{" "}
                        {c.name}
                      </PopupMenuItem>
                    );
                  })}
                  <PopupMenuSeparator />
                  <PopupMenuItem
                    // Closed only afterwards: closing unmounts this menu and the mutation with it.
                    onClick={() => void createCategoryWithArchive().then(onClose)}
                  >
                    <i className="fa fa-plus" style={{ width: 18 }}></i> {t("common.newCategory")}…
                  </PopupMenuItem>
                </PopupMenu>
              )}
            </PopupMenuItem>
            <PopupMenuSeparator />
            <PopupMenuItem onClick={deleteAction.run}>
              <i className={`fa ${deleteAction.icon}`} style={{ width: 18 }}></i> {deleteAction.label}
            </PopupMenuItem>
          </>
        )}
      </PopupMenu>
    </>
  );
}
