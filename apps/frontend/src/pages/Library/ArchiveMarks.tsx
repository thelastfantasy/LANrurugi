import type { TFunction } from "i18next"
import type { ReactNode } from "react"
import { Fragment } from "react"
import { useTranslation } from "react-i18next"
import { FaCircleInfo, FaCircleUp } from "react-icons/fa6"

import { usePendingDuplicates } from "@/api/hooks"
import type { ArchiveMetadata } from "@/api/types"
import { Tooltip } from "@/components/common-ui/Display"
import { FormatBadge, StatusIcon, useArchiveUpdate } from "@/components/Display"
import { isBookExtension } from "@/lib/utils/bookFormats"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"

import { type MatchReasonMember, matchReasonText, memberParts } from "./matchReason"

/** One thing worth showing under a title. `label` is the plain-text form: tooltips and the
 * overflow list are built from it, so a mark reads the same however it is reached. */
interface Mark {
  key: string
  label: string
  node: ReactNode
  /** Rich tooltip body when the plain label is not enough (e.g. one member per line). */
  tooltip?: ReactNode
}

/** The member-match explanation: a heading, then one matched volume per line. */
function MatchReasonTooltip({ members, t }: { members: MatchReasonMember[]; t: TFunction }) {
  return (
    <div style={{ textAlign: "start" }}>
      <div>{t("library.tankMatchedThroughMembersHeading")}</div>
      <ul style={{ margin: "4px 0 0", paddingInlineStart: "1.2em" }}>
        {members.map((member, index) => {
          const { lead, rest } = memberParts(member)
          return (
            <li key={member.arcid ?? `${member.name}-${index}`} style={{ listStyle: "disc" }}>
              <strong>{lead}</strong>
              {rest ? ` — ${rest}` : null}
            </li>
          )
        })}
      </ul>
    </div>
  )
}

/** Reasons as tooltip content: grouped plain bullets plus any rich blocks, in their original order. */
function reasonsTooltip(reasons: Mark[]): ReactNode {
  const blocks: ReactNode[] = []
  let plain: Mark[] = []
  const flushPlain = () => {
    if (!plain.length) return
    blocks.push(
      <ul key={`plain-${plain[0].key}`} style={{ margin: 0, paddingInlineStart: 16, textAlign: "start" }}>
        {plain.map((reason) => (
          <li key={reason.key}>{reason.label}</li>
        ))}
      </ul>,
    )
    plain = []
  }
  for (const reason of reasons) {
    if (reason.tooltip) {
      flushPlain()
      blocks.push(<Fragment key={reason.key}>{reason.tooltip}</Fragment>)
    } else {
      plain.push(reason)
    }
  }
  flushPlain()
  return blocks.length === 1 ? blocks[0] : <div style={{ display: "grid", gap: 4, textAlign: "start" }}>{blocks}</div>
}

/** The row's own height. It is always rendered, even with no marks: `div.id1` is an inline-block,
 * so a card that only grew when it had a mark would start its cover lower than its neighbours'. */
const MARKS_ROW_HEIGHT = 18

/** Direct marks shown before folding the rest into "＋N" (the reasons entry takes one of them). */
const MAX_MARKS = 4

/**
 * What one archive shows, split by meaning rather than by source: facts about the file itself stay
 * visible, while "why is this here / what changed" collapses into a single entry.
 */
export function archiveMarks(
  archive: ArchiveMetadata,
  t: TFunction,
  update: boolean,
  pending: { members: number; tank: boolean } | null,
): { direct: Mark[]; reasons: Mark[] } {
  const direct: Mark[] = []
  const reasons: Mark[] = []
  const isTank = isTankoubonId(archive.arcid)
  const furthest = Math.max(archive.furthest_page ?? 0, archive.progress)
  const isRead = archive.pagecount > 0 && furthest / archive.pagecount > 0.85
  const showNew = archive.isnew
  const isBook = isBookExtension(archive.extension)

  // A damaged file cannot be read at all: nothing else about it matters as much (#291).
  if (archive.damaged === true) {
    direct.push({
      key: "damaged",
      label: t("library.damaged"),
      node: <StatusIcon kind="damaged" title={t("library.damaged") ?? undefined} />,
    })
  }
  if (showNew) {
    direct.push({
      key: "new",
      label: t("library.new"),
      node: <StatusIcon kind="new" title={t("library.new") ?? undefined} />,
    })
  }
  if (isRead && (isTank || !showNew)) {
    direct.push({
      key: "read",
      label: t("common.read"),
      node: <StatusIcon kind="read" title={t("common.read") ?? undefined} />,
    })
  }
  if (isTank) {
    direct.push({
      key: "tankoubon",
      label: t("library.tankoubon"),
      node: <StatusIcon kind="tankoubon" title={t("library.tankoubon") ?? undefined} />,
    })
  }
  if (isBook) {
    direct.push({
      key: "format",
      label: (archive.extension ?? "").toUpperCase(),
      node: <FormatBadge extension={archive.extension} />,
    })
  }
  if (archive.has_patch === true) {
    direct.push({
      key: "patch",
      label: t("library.marksPatch"),
      node: (
        <span className="archive-mark-text" aria-hidden="true">
          {t("library.marksPatch")}
        </span>
      ),
    })
  }
  if (archive.has_duplicate_pages === true) {
    direct.push({
      key: "duplicate-pages",
      label: t("library.marksDuplicatePages"),
      node: (
        <span className="archive-mark-text" aria-hidden="true">
          {t("library.marksDuplicatePages")}
        </span>
      ),
    })
  }
  if (update) {
    reasons.push({
      key: "update",
      label: t("library.marksUpdateAvailable"),
      node: <FaCircleUp size="1em" aria-hidden="true" />,
    })
  }
  if (archive.match_reason?.kind === "members") {
    reasons.push({
      key: "match",
      label: matchReasonText(archive.match_reason.members, t),
      tooltip: <MatchReasonTooltip members={archive.match_reason.members} t={t} />,
      node: <FaCircleInfo size="1em" aria-hidden="true" />,
    })
  }
  if (pending) {
    reasons.push({
      key: "duplicates",
      label: pending.tank
        ? t("duplicates.tankoubonBadgeTooltip", { count: pending.members })
        : t("duplicates.badgeTooltip"),
      node: <FaCircleInfo size="1em" aria-hidden="true" />,
    })
  }
  return { direct, reasons }
}

/** Whether this archive (or Tankoubon) sits in a duplicate group that still awaits a decision. */
export function useDuplicateMark(archiveId: string) {
  const pending = usePendingDuplicates()
  const tank = pending.data?.by_tankoubon[archiveId]
  if (tank?.length) {
    const member = tank[0]
    return {
      members: tank.length,
      tank: true,
      group: pending.data?.by_archive[member] ?? "",
      /** A Tankoubon has no group of its own: the first marked member is where the group is. */
      member,
    }
  }
  const key = pending.data?.by_archive[archiveId]
  if (!key) return null
  return { members: pending.data?.groups[key]?.members.length ?? 0, tank: false, group: key, member: archiveId }
}

/** The marks under a card's title. */
export function ArchiveMarks({ archive }: { archive: ArchiveMetadata }) {
  const { t } = useTranslation()
  const update = useArchiveUpdate(archive.arcid)
  const pending = useDuplicateMark(archive.arcid)
  const outdated = update?.state === "outdated" || (update?.outdated_count ?? 0) > 0
  const { direct, reasons } = archiveMarks(archive, t, outdated, pending)

  const reasonsEntry: Mark | null = reasons.length
    ? {
        key: "reasons",
        label: reasons.map((reason) => reason.label).join(" · "),
        node: (
          <Tooltip
            openOnTap
            label={reasonsTooltip(reasons)}
            wrapperStyle={{ display: "inline-flex", alignItems: "center", whiteSpace: "nowrap", lineHeight: 1 }}
          >
            <span
              className="archive-mark archive-mark-info"
              tabIndex={0}
              role="img"
              aria-label={reasons.map((reason) => reason.label).join("; ")}
            >
              {reasons[0].node}
            </span>
          </Tooltip>
        ),
      }
    : null

  const visibleDirect = direct.slice(0, reasonsEntry ? MAX_MARKS - 1 : MAX_MARKS)
  const shown = [...visibleDirect, ...(reasonsEntry ? [reasonsEntry] : [])]
  const hidden = [...direct.slice(visibleDirect.length), ...(reasonsEntry ? reasons.slice(1) : reasons)]

  return (
    <div
      className="archive-marks"
      style={{ height: MARKS_ROW_HEIGHT }}
      role="group"
      aria-label={[...shown, ...hidden].map((mark) => mark.label).join("; ")}
    >
      {shown.map((mark) => (
        <span key={mark.key} className="archive-mark">
          {mark.node}
        </span>
      ))}
      {hidden.length > 0 && (
        <Tooltip
          openOnTap
          label={
            <ul style={{ margin: 0, paddingInlineStart: 16, textAlign: "start" }}>
              {hidden.map((mark) => (
                <li key={mark.key}>{mark.label}</li>
              ))}
            </ul>
          }
          wrapperStyle={{ display: "inline-flex", alignItems: "center", lineHeight: 1 }}
        >
          <span
            className="archive-mark-text archive-mark-more"
            tabIndex={0}
            aria-label={t("library.marksMore", { count: hidden.length })}
          >
            {t("library.marksMore", { count: hidden.length })}
          </span>
        </Tooltip>
      )}
    </div>
  )
}

/** The same marks inline: a table row has the width, so nothing is folded there. */
export function ArchiveMarksInline({ archive }: { archive: ArchiveMetadata }) {
  const { t } = useTranslation()
  const update = useArchiveUpdate(archive.arcid)
  const pending = useDuplicateMark(archive.arcid)
  const outdated = update?.state === "outdated" || (update?.outdated_count ?? 0) > 0
  const { direct, reasons } = archiveMarks(archive, t, outdated, pending)
  if (!direct.length && !reasons.length) return null
  return (
    <span className="archive-marks archive-marks-inline" role="group" aria-label={[...direct, ...reasons].map((m) => m.label).join("; ")}>
      {direct.map((mark) => (
        <span key={mark.key} className="archive-mark">
          {mark.node}
        </span>
      ))}
      {reasons.map((mark) => (
        <Tooltip
          key={mark.key}
          openOnTap
          label={mark.tooltip ?? mark.label}
          wrapperStyle={{ display: "inline-flex", alignItems: "center", lineHeight: 1 }}
        >
          <span className="archive-mark archive-mark-info" tabIndex={0} role="img" aria-label={mark.label}>
            {mark.node}
          </span>
        </Tooltip>
      ))}
    </span>
  )
}
