import { useState } from "react"
import { useTranslation } from "react-i18next"

import type { ArchiveMetadata } from "@/api/types"
import { Tooltip } from "@/components/common-ui/Display"
import { isPlainLinkClick,Link } from "@/components/common-ui/Link"
import { FormatBadge, StatusIcon, UpdateBadge } from "@/components/Display"
import { useLongPress } from "@/hooks/useLongPress"
import { routes } from "@/lib/routes"
import { manualTagSet } from "@/lib/tagFormat"
import { isBookExtension } from "@/lib/utils/bookFormats"
import { coverUrl } from "@/lib/utils/coverUrl"

import { CustomColumnCell } from "./CustomColumnCell"
import { TagLine } from "./TagLine"
import type { ContextMenuTrigger } from "./types"

export function CompactTableRow({
  archive,
  columns,
  selectedIds,
  multiSelect,
  onToggleSelected,
  onOpen,
  onContextMenu,
  onSearchTag,
}: {
  archive: ArchiveMetadata
  columns: number
  selectedIds: string[]
  multiSelect: boolean
  /** `range`: Shift was held (select or deselect everything since the last toggled row). */
  onToggleSelected: (id: string, range?: boolean) => void
  onOpen: (id: string) => void
  onContextMenu: (e: ContextMenuTrigger, archive: ArchiveMetadata) => void
  onSearchTag: (namespacedTag: string) => void
}) {
  const { t } = useTranslation()
  const [rowEl, setRowEl] = useState<HTMLTableRowElement | null>(null)
  useLongPress(rowEl, (_, e) => onContextMenu(e, archive), { blockContextMenu: () => true })
  return (
    <tr
      ref={setRowEl}
      key={archive.arcid}
      className={selectedIds.includes(archive.arcid) ? "msm-selected" : undefined}
      data-page-peek={archive.arcid}
      onContextMenu={(e) => onContextMenu(e, archive)}
      // Shift-click is a range pick here; without this the browser also selects the text between.
      onMouseDown={multiSelect ? (e) => e.shiftKey && e.preventDefault() : undefined}
    >
      <td className="itd title" style={{ textAlign: "left" }}>
        {multiSelect && (
          <input
            type="checkbox"
            checked={selectedIds.includes(archive.arcid)}
            readOnly
            onClick={(e) => onToggleSelected(archive.arcid, e.shiftKey)}
            style={{ marginRight: 6 }}
          />
        )}
        <Tooltip
          label={
            <img
              src={coverUrl(archive)}
              alt=""
              style={{ height: 300, display: "block" }}
            />
          }
          anchor="cursor"
          wrapperStyle={{ display: "inline" }}
        >
          <Link
            to={routes.reader(archive.arcid)}
            onClick={(e) => {
              if (multiSelect && e.shiftKey && e.button === 0 && !e.ctrlKey && !e.metaKey && !e.altKey) {
                e.preventDefault()
                onToggleSelected(archive.arcid, true)
                return
              }
              // The browser keeps its own link gestures; a click that ended a text selection is
              // not a request to open the archive either.
              if (!isPlainLinkClick(e)) return
              e.preventDefault()
              if (multiSelect) onToggleSelected(archive.arcid)
              else onOpen(archive.arcid)
            }}
          >
            {archive.isnew && (
              <>
                <StatusIcon kind="new" title={t("library.new") ?? undefined} />{" "}
              </>
            )}
            {archive.title}
            <UpdateBadge id={archive.arcid} />
            {isBookExtension(archive.extension) && (
              <>
                {" "}
                <FormatBadge extension={archive.extension} />
              </>
            )}
          </Link>
        </Tooltip>
      </td>
      {Array.from({ length: columns }, (_, i) => i + 1).map((i) => (
        <CustomColumnCell key={i} index={i} tags={archive.tags} onSearchTag={onSearchTag} />
      ))}
      <td className="itd tags" style={{ textAlign: "left" }}>
        <TagLine tags={archive.tags} manualTags={manualTagSet(archive.manual_tags)} onSearchTag={onSearchTag} />
      </td>
    </tr>
  )
}
