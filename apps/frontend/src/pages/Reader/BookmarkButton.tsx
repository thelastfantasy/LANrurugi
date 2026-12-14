import { useState } from "react"
import { useTranslation } from "react-i18next"
import { FaListUl, FaPen, FaTrashCan } from "react-icons/fa6"

import { useRemoveBookmark, useSetBookmarkName } from "@/api/hooks"
import {
  BottomSheet,
  BubbleActionItem,
  BubbleActionMenu,
  Popover,
} from "@/components/common-ui/Display"
import { IconButton, Input } from "@/components/common-ui/Form"
import { useMenuPalette } from "@/hooks/useMenuPalette"
import { BOOKMARK_KIND, type BookmarkKind } from "@/hooks/useReaderSettings"
import { FONT_SIZE_MD, Z_DIALOG } from "@/theme"
import { toast } from "@/toast"

import { QuickBookmarkBolt } from "./BookmarkGlyph"

const MAX_BOOKMARK_NAME_LENGTH = 200

/** The toolbar's bookmark control. Clicking runs the reader's configured default kind; a menu
 * (a caret beside the icon on touch devices) offers both kinds explicitly plus the whole-book
 * management panel, and — on a bookmarked page — rename and delete. */
export function BookmarkButton({
  archiveId,
  page,
  bookmarked,
  name,
  quick,
  normalBookmarked,
  quickBookmarked,
  kind,
  loggedIn,
  onRequireLogin,
  onEditName,
  onToggle,
  onOpenMarks,
}: {
  archiveId: string
  page: number
  bookmarked: boolean
  /** Pre-fills the rename popover's input. */
  name?: string | null
  /** This page holds the book's quick bookmark rather than an ordinary one. */
  quick?: boolean
  /** Whether this page holds an ordinary bookmark — drives the menu's own glyph. */
  normalBookmarked?: boolean
  /** Whether this page holds the quick bookmark — drives the menu's own glyph. */
  quickBookmarked?: boolean
  /** The kind this button writes when clicked — the last kind used, so the icon is also the
   * "what will I get" answer without opening the menu. */
  kind?: BookmarkKind
  loggedIn: boolean
  onRequireLogin: () => void
  /** Hands renaming to the caller (a sheet on touch devices) instead of this button's popover. */
  onEditName?: (page: number, name: string | null) => void
  /** `quick` omitted = the kind chosen in the reader options; true/false = exactly that kind. */
  onToggle: (quick?: boolean) => void
  onOpenMarks?: () => void
}) {
  const { t } = useTranslation()
  const removeBookmark = useRemoveBookmark()
  // The page renaming started on: the reader may scroll to another while the field is open.
  const [renaming, setRenaming] = useState<number | null>(null)
  const [menuOpen, setMenuOpen] = useState(false)

  function handleToggle(quickKind?: boolean) {
    if (!loggedIn) {
      onRequireLogin()
      return
    }
    onToggle(quickKind)
  }

  const quickDefault = kind === BOOKMARK_KIND.QUICK
  // The menu's glyphs answer "is this kind here", which the trigger alone cannot: it only knows
  // the kind it writes. Callers that hand both flags in get an exact answer; the fallback keeps
  // the old behaviour for callers that only know the button's own kind.
  const hasNormal = normalBookmarked ?? (bookmarked && quick !== true)
  const hasQuick = quickBookmarked ?? (bookmarked && quick === true)
  // Which glyph answers "what does a press write"; the colour answers "is it already here".
  const icon =
    bookmarked && quick ? (
      <QuickBookmarkBolt set className="fa-2x" />
    ) : quickDefault ? (
      <QuickBookmarkBolt set={false} className="fa-2x" />
    ) : bookmarked ? (
      <i className="fas fa-bookmark fa-2x" />
    ) : (
      <i className="far fa-bookmark fa-2x" />
    )

  const toggleButton = (
    <IconButton
      variant="ghost-btn"
      icon={icon}
      aria-label={t("reader.toggleBookmark") ?? ""}
      title={
        (quickDefault ? t("reader.quickBookmark") : t("reader.toggleBookmark")) ?? undefined
      }
      className="toggle-bookmark"
      size={32}
      onClick={() => handleToggle()}
    />
  )

  // Whole-book management is offered wherever a menu exists; on desktop it hangs off the
  // bookmarked-state menu, so an unbookmarked page does not grow a second control for it.
  const marksItem = onOpenMarks ? (
    <BubbleActionItem
      icon={<FaListUl />}
      label={t("reader.marksPanelTitle")}
      onClick={() => {
        setMenuOpen(false)
        onOpenMarks()
      }}
    />
  ) : null

  // One shape on every device: the icon toggles the kind the last press used, the caret opens the
  // full menu. Splitting the two is what keeps "what will this press write" readable at a glance
  // without hiding the other kind behind a long-press or a second click.
  const menuItems = (
    <>
      <BubbleActionItem
        icon={<i className={hasNormal ? "fas fa-bookmark" : "far fa-bookmark"} />}
        label={t("reader.normalBookmark")}
        onClick={() => {
          setMenuOpen(false)
          handleToggle(false)
        }}
      />
      <BubbleActionItem
        icon={<QuickBookmarkBolt set={hasQuick} />}
        label={t("reader.quickBookmark")}
        onClick={() => {
          setMenuOpen(false)
          handleToggle(true)
        }}
      />
      {bookmarked ? (
        <>
          <BubbleActionItem
            icon={<FaPen />}
            label={t("bookmarks.editName")}
            onClick={() => {
              setMenuOpen(false)
              if (onEditName) onEditName(page, name ?? null)
              else setRenaming(page)
            }}
          />
          <BubbleActionItem
            icon={<FaTrashCan />}
            label={t("common.delete")}
            onClick={() => {
              setMenuOpen(false)
              removeBookmark.mutate({ archiveId, page, quick: quickDefault })
            }}
          />
        </>
      ) : null}
      {marksItem}
    </>
  )

  return (
    <span className="reader-bookmark-split" style={{ marginRight: 13 }}>
      {toggleButton}
      <BubbleActionMenu
        open={menuOpen}
        onOpenChange={setMenuOpen}
        trigger={
          <IconButton
            variant="ghost-btn"
            icon={<i className="fas fa-caret-down" />}
            aria-label={t("reader.bookmarkKinds") ?? ""}
            title={t("reader.bookmarkKinds") ?? undefined}
            className="toggle-bookmark-caret"
            size={26}
            // Full container height: the caret segment is a real half of the control, not an
            // icon floating inside it (reported 2026-12-14).
            style={{ height: "auto", minWidth: 22 }}
          />
        }
      >
        {menuItems}
      </BubbleActionMenu>
      {onEditName ? null : (
        <RenamePopover
          archiveId={archiveId}
          page={renaming ?? page}
          name={name ?? null}
          quick={quickDefault}
          open={renaming !== null}
          onOpenChange={(open) => setRenaming(open ? page : null)}
        />
      )}
    </span>
  )
}

/** Enter saves, Escape cancels; an empty/whitespace-only save clears the name server-side. */
function RenamePopover({
  archiveId,
  page,
  name,
  quick,
  open,
  onOpenChange,
}: {
  archiveId: string
  page: number
  name: string | null
  quick: boolean
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const palette = useMenuPalette()
  const setName = useSetBookmarkName()
  const [draft, setDraft] = useState(name ?? "")

  function save() {
    const trimmed = draft.trim()
    setName.mutate(
      { archiveId, page, name: trimmed.length > 0 ? trimmed : null, quick },
      { onSuccess: () => onOpenChange(false) },
    )
  }

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next)
        if (!next) setDraft(name ?? "")
      }}
      triggerNativeButton={false}
      // Overlays the visible bookmark icon exactly (its wrapping span is sized to match), so this
      // popover anchors/centers on the same point as `BubbleActionMenu`'s own trigger.
      trigger={<span style={{ position: "absolute", inset: 0, pointerEvents: "none" }} />}
    >
      <Input
        rows={1}
        value={draft}
        onValueChange={(v) => setDraft(v)}
        placeholder={t("bookmarks.namePlaceholder", { max: MAX_BOOKMARK_NAME_LENGTH }) ?? undefined}
        maxLength={MAX_BOOKMARK_NAME_LENGTH}
        autoFocus
        style={{
          display: "block",
          fontSize: FONT_SIZE_MD,
          background: "transparent",
          color: palette.text,
          border: `1px solid ${palette.border}`,
          borderRadius: 4,
          padding: "4px 8px",
          minWidth: 200,
          margin: 8,
        }}
        onKeyDown={(e) => {
          e.stopPropagation()
          if (e.key === "Enter") {
            e.preventDefault()
            save()
          } else if (e.key === "Escape") {
            e.preventDefault()
            onOpenChange(false)
          }
        }}
      />
    </Popover>
  )
}

/** Touch devices: the rename field in a sheet above the keyboard, for the reader's toolbar and the
 * bookmarks page alike. A popover anchored to the toolbar sat where the keyboard opens and went with
 * the toolbar when the reader moved under it. */
export function BookmarkNameSheet({
  archiveId,
  edit,
  onClose,
}: {
  archiveId: string
  /** The page being renamed and its current name; `null` while closed. */
  edit: { page: number; name: string | null } | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const palette = useMenuPalette()
  const setName = useSetBookmarkName()
  const [draft, setDraft] = useState("")
  // Kept through the exit slide, which outlives `edit`.
  const [page, setPage] = useState<number | null>(null)
  const [seenEdit, setSeenEdit] = useState(edit)
  if (edit !== seenEdit) {
    setSeenEdit(edit)
    if (edit) {
      setPage(edit.page)
      setDraft(edit.name ?? "")
    }
  }

  function save() {
    if (page === null) return
    const trimmed = draft.trim()
    setName.mutate(
      { archiveId, page, name: trimmed.length > 0 ? trimmed : null },
      {
        onSuccess: onClose,
        onError: (err) =>
          toast({
            heading: t("bookmarks.errorRenamingBookmark") ?? undefined,
            text: String(err),
            icon: "error",
          }),
      },
    )
  }

  return (
    <BottomSheet
      open={edit !== null}
      onClose={onClose}
      cancelLabel={t("common.cancel")}
      aboveKeyboard
      // Above the bookmarks page's hover grid, which is itself an overlay.
      zIndex={Z_DIALOG}
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 10, paddingTop: 10 }}>
        <Input
          rows={1}
          value={draft}
          onValueChange={(v) => setDraft(v)}
          placeholder={t("bookmarks.namePlaceholder", { max: MAX_BOOKMARK_NAME_LENGTH }) ?? undefined}
          maxLength={MAX_BOOKMARK_NAME_LENGTH}
          autoFocus
          style={{
            display: "block",
            width: "100%",
            boxSizing: "border-box",
            fontSize: 16,
            background: "transparent",
            color: palette.text,
            border: `1px solid ${palette.border}`,
            borderRadius: 4,
            padding: "8px 10px",
          }}
          onKeyDown={(e) => {
            e.stopPropagation()
            if (e.key === "Enter") {
              e.preventDefault()
              save()
            }
          }}
        />
        <button
          type="button"
          className="stdbtn"
          disabled={setName.isPending}
          onClick={save}
          // `.stdbtn` is sized for desktop toolbars; a sheet's own tap target is a full row.
          style={{ width: "100%", height: 44, fontSize: 16, margin: 0 }}
        >
          <i className="fa fa-check" style={{ marginRight: 8 }} />
          {t("Save")}
        </button>
      </div>
    </BottomSheet>
  )
}
