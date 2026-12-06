import type { TFunction } from "i18next"
import { type CSSProperties, useLayoutEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import { useBlockSubscriptionSources, useForgetSeen } from "@/api/hooks"
import type { CandidateRecord, ScanWindow, SubscriptionPreview as Preview } from "@/api/types"
import { Tooltip } from "@/components/common-ui/Display"
import { StarRatingDisplay } from "@/components/common-ui/Form"
import { DateTimeStack } from "@/components/Display"
import { TagTable } from "@/components/Display/TagTable"
import { useIsNarrowViewport } from "@/hooks"
import { useLanguageOrder } from "@/i18n/useLanguageOrder"
import { formatDateTime, fromSeconds } from "@/lib/dateFormat"
import { ICON_BUTTON_STYLE } from "@/pages/Upload/shared"

import { CandidateTitleLink } from "./CandidateTitleLink"
import { tooSoonText } from "./subscriptionVerdicts"

/** Which band a candidate falls into.
 *
 * "Would be taken" and "ruled out" are the question asked, but two cases are neither: a candidate
 * still inside a waiting period is not excluded (it will be reconsidered), and one published before
 * the subscription's time window was never a candidate at all — it is shown greyed out only so the
 * pane's own count is explicable. */
export function bandOf(
  record: CandidateRecord,
): "match" | "waiting" | "excluded" | "held" | "expired" {
  const v = record.verdict
  switch (v.verdict) {
    case "queued":
    case "awaiting_approval":
      return "match"
    case "too_soon":
      return "waiting"
    // Already in the library — either this very work or a newer revision of it: nothing was turned
    // away, so it does not belong in the rejection band.
    case "already_held":
    case "superseded":
      return "held"
    case "out_of_window":
      return "expired"
    default:
      return "excluded"
  }
}

const ROW_CLASS = {
  match: "preview-row-match",
  waiting: "preview-row-waiting",
  excluded: "preview-row-excluded",
  held: "preview-row-held",
  expired: "preview-row-expired",
} as const

/** The shared preview grid's track list, driven by the fields the source actually reports. Title,
 * index and verdict are always present; source-specific columns (uploader, rating, publication
 * time) are omitted for plugins that never populate them.
 *
 * The title carries a percentage *minimum*, not a bare `1fr`: the other columns take their own
 * maxima first, so on a narrow pane — the form's right-hand split, where this is most often read —
 * they used to consume the whole width and leave the one column that says what a row *is* with
 * nothing, wrapping every title over two or three lines while the columns beside it sat half
 * empty. A minimum share is what keeps that from happening at any pane width.
 *
 * The optional columns are sized in percentages for the same reason: they scale with the pane, so
 * the title's share no longer depends on how wide the dialog happens to be. Each is a little wider
 * than its own content needs (the five-star row is the widest fixed thing here, at a fraction of
 * 12%), which is what makes the remaining slack go to the title. */
export function previewGridColumns(fields?: string[]): string {
  const includes = (field: string) => fields === undefined || fields.includes(field)
  // The title keeps a *share*, not a fixed width, so it cannot starve the columns beside it.
  const columns = ["2.5em", "minmax(40%, 1fr)"]
  if (includes("posted_at")) columns.push("minmax(0, 10%)")
  // A real floor, not `minmax(0, …)`: with only a zero minimum the uploader track was squeezed to
  // nothing whenever the title's own share and the rating's/verdict's fixed floors took the pane
  // (reported live, 2026-10-09: "上传者栏太窄了"). 100px covers an ordinary handle — longer ones
  // still ellipsize into `UploaderCell`'s tooltip, which is the intended behaviour.
  if (includes("uploader")) columns.push("minmax(100px, 18%)")
  // The five-star row is 70px of fixed-width sprites (5 × 14px, `StarRatingDisplay`'s own `size`),
  // and a bare `minmax(0, 12%)` let the track shrink below that on the form's own split pane: the
  // stars then overflowed their cell and landed on top of the verdict's long, right-aligned first
  // line (confirmed live, 2026-10-09). The floor is that 70px plus the cell's own 16px padding —
  // the same "floor at the content's own width" rule the verdict column below records.
  if (includes("rating")) columns.push("minmax(86px, 12%)")
  // The verdict column holds a *short* label (see `Reason`, which moved the full sentence into a
  // tooltip) plus this row's two actions (block + reconsider) on one line. Sizing it for the old
  // full sentence was what forced the long wraps this column used to show; the floor now only has
  // to fit the two icon buttons (≈56px) and the label beside them, and `flex-wrap` on
  // `.preview-row-actions` remains the fallback for anything narrower still.
  columns.push("minmax(80px, 11%)")
  return columns.join(" ")
}

/** The preview's columns for the subscriptions dialog's lists: the same tracks, with a wider last
 *  column, since there it carries the outcome, its reason and when the check ran. */
export const SUBSCRIPTION_LIST_COLUMNS =
  "2.5em minmax(35%, 1fr) minmax(0, 10%) minmax(100px, 14%) minmax(86px, 10%) minmax(130px, 17%)"

/** Why this candidate landed where it did: a short label in the column, the sentence in a tooltip.
 *
 * The full sentences ("先前检查中已见过", "被规则跳过：…") are what made this column wide enough to
 * wrap — or to squeeze the uploader track to nothing, since both are competing for the same pane
 * (reported live, 2026-10-09). The label answers "what happens to this row" at a glance; the reason
 * itself is one hover away, unchanged. */
function Reason({ record }: { record: CandidateRecord }) {
  const { t } = useTranslation()
  const { short, full } = reasonText(t, record)
  return (
    // Above `Modal`'s own 9001 — see this file's other in-dialog tooltips.
    <Tooltip label={full} zIndex={9700} wrapperStyle={{ display: "inline-flex", minWidth: 0 }}>
      <span className="preview-verdict-short">{short}</span>
    </Tooltip>
  )
}

/** The short column label and the full sentence behind it, for one verdict. Exported because the
 *  history list sorts this column by the wording it shows. */
export function reasonText(
  t: TFunction,
  record: CandidateRecord,
): { short: string; full: string } {
  const v = record.verdict
  switch (v.verdict) {
    case "queued":
      return {
        short: t("subscriptions.verdictShort.queued"),
        full: t("subscriptions.previewWouldDownload"),
      }
    case "awaiting_approval":
      return {
        short: t("subscriptions.verdictShort.awaitingApproval"),
        full: t("subscriptions.previewWouldAsk"),
      }
    case "too_soon":
      return {
        short: t("subscriptions.verdictShort.tooSoon"),
        full: tooSoonText(t, v.reason),
      }
    case "rejected":
      return {
        short: t("subscriptions.verdictShort.rejected"),
        full: t("subscriptions.verdictRejected", { rule: v.rule }),
      }
    case "reserved":
      return {
        short: t("subscriptions.verdictShort.reserved"),
        full: t("subscriptions.verdictReserved", { reason: v.reason }),
      }
    case "already_held":
      return {
        short: t("subscriptions.verdictShort.alreadyHeld"),
        full: t("subscriptions.verdictAlreadyHeld"),
      }
    case "superseded":
      return {
        short: t("subscriptions.verdictShort.superseded"),
        full: t("subscriptions.verdictSuperseded", { source: v.newer_source }),
      }
    case "out_of_window":
      return {
        short: t("subscriptions.verdictShort.outOfWindow"),
        full: t("subscriptions.verdictOutOfWindow"),
      }
    default:
      return {
        short: t("subscriptions.verdictShort.alreadySeen"),
        full: t("subscriptions.verdictAlreadySeen"),
      }
  }
}

/** Everything the source listed, split into what the rules would take and what they would not.
 *
 * Shows the whole listing rather than only the matches: a rule that is too strict looks identical to
 * a source with nothing new unless the works it turned away are visible alongside the reason. */
/** Whether `ref`'s content is currently wider than its box — i.e. the ellipsis is showing.
 *
 * Measured rather than guessed from a character count: the column is a percentage of the pane, so
 * the very same name is truncated in the form's split view and not in a maximised dialog, and a
 * tooltip on an untruncated name would just be noise over text already fully visible.
 *
 * Re-measured after every render (cheap: one layout read) and on resize, since the pane's width
 * changes with the dialog, and after the webfont settles, which changes the text's own width. */
export function useIsTruncated<T extends HTMLElement>() {
  const ref = useRef<T | null>(null)
  const [truncated, setTruncated] = useState(false)
  // Runs after every render, not just the first: the element this measures is replaced whenever the
  // tooltip wrapper appears or disappears (see `UploaderCell`), so a once-only effect would end up
  // measuring a node that is no longer in the document. `ResizeObserver` covers the pane-width and
  // webfont cases, where the same node's box changes without a re-render.
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    const measure = () => {
      const next = el.scrollWidth > el.clientWidth + 1
      setTruncated((prev) => (prev === next ? prev : next))
    }
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    void document.fonts?.ready?.then(measure).catch(() => {})
    return () => observer.disconnect()
  })
  return { ref, truncated }
}

/** When a work was published: stacked date and time, one line on a phone. */
export function PostedCell({ postedAt }: { postedAt?: number | null }) {
  const narrow = useIsNarrowViewport("(max-width: 760px)")
  return (
    <span className="preview-posted">
      {postedAt != null ? (
        narrow ? (
          formatDateTime(fromSeconds(postedAt))
        ) : (
          <DateTimeStack epochSeconds={postedAt} />
        )
      ) : (
        "—"
      )}
    </span>
  )
}

/** A source-side rating as stars, the exact value in a tooltip: a 4.5 and a 5 are hard to tell
 *  apart at 14px, and the value is what a rating floor is judged against. */
export function RatingCell({ rating }: { rating?: number | null }) {
  const { t } = useTranslation()
  return (
    <span className="preview-rating">
      {rating != null ? (
        // Above `Modal`'s own 9001 — this grid is read inside dialogs.
        <Tooltip label={t("subscriptions.ratingValue", { rating })} zIndex={9700}>
          <span style={{ display: "inline-flex" }}>
            <StarRatingDisplay rating={rating} size={14} />
          </span>
        </Tooltip>
      ) : (
        "—"
      )}
    </span>
  )
}

/** The uploader name, with its full value in a tooltip whenever the column had to truncate it.
 * A handle is often the only thing telling two rows apart, and "kingdomc…" is neither readable nor
 * copyable — the bubble's text is selectable, so the full name can be taken from it. */
export function UploaderCell({ name }: { name: string }) {
  const { ref, truncated } = useIsTruncated<HTMLSpanElement>()
  const cell = (
    <span ref={ref} className="preview-uploader">
      {name}
    </span>
  )
  if (!name || !truncated) return cell
  return (
    // `zIndex` 9700: this grid is read inside a modal (Modal.tsx's own 9001), where the bubble's
    // default 1100 renders behind it. `wrapperStyle` only turns the trigger into a block that fills
    // its cell — deliberately *not* `width: 100%`, which under `content-box` would make the wrapper
    // 16px wider than the cell (it carries `.preview-row > *`'s padding) and give the name inside a
    // box wide enough not to truncate: the measurement would then flip back, unwrap, and flip
    // again, forever.
    <Tooltip label={name} zIndex={9700} wrapperStyle={{ display: "block", minWidth: 0 }}>
      {cell}
    </Tooltip>
  )
}

export function SubscriptionPreview({
  preview,
  subscriptionId,
  fields,
  scan,
}: {
  preview: Preview
  /** Omitted when previewing unsaved rules — there is no stored seen set to act on yet. */
  subscriptionId?: string
  /** The source's declared candidate fields. Drives which optional columns are rendered. */
  fields?: string[]
  /** The subscription's own scan window, so the pane can say what a check reads beyond this page. */
  scan?: ScanWindow
}) {
  const { t } = useTranslation()
  const forget = useForgetSeen()
  const block = useBlockSubscriptionSources()
  const titleOrder = useLanguageOrder()
  // Publication time, newest first — the only order a reader can predict, and the one the history
  // list also opens in. A candidate the listing carried no date for is not "the oldest", so it goes
  // last; the source URL settles ties, which keeps the table from reordering between renders.
  const rows = [...preview.candidates].sort((a, b) => {
    if (a.posted_at !== b.posted_at) {
      if (a.posted_at == null) return 1
      if (b.posted_at == null) return -1
      return b.posted_at - a.posted_at
    }
    return a.source_url < b.source_url ? -1 : a.source_url > b.source_url ? 1 : 0
  })
  const includeField = (field: string) => fields === undefined || fields.includes(field)
  const columns = previewGridColumns(fields)

  if (rows.length === 0) {
    return <p>{t("subscriptions.previewFoundNothing")}</p>
  }

  const counts: Record<ReturnType<typeof bandOf>, number> = {
    match: 0,
    waiting: 0,
    excluded: 0,
    held: 0,
    expired: 0,
  }
  for (const r of rows) counts[bandOf(r)]++

  return (
    <div>
      <p style={{ margin: "0 0 6px" }}>
        {t("subscriptions.previewSummary", {
          pages: preview.listing_pages ?? 1,
          total: rows.length,
          matched: counts.match,
          excluded: counts.excluded,
        })}
        {counts.held > 0 && ` ${t("subscriptions.previewHeldCount", { count: counts.held })}`}
        {counts.waiting > 0 && ` ${t("subscriptions.previewWaitingCount", { count: counts.waiting })}`}
        {counts.expired > 0 &&
          ` ${t("subscriptions.previewExpiredCount", { count: counts.expired })}`}
      </p>

      {scan && (
        // The preview runs the subscription's own scan window, so this states the range the list
        // was gathered with rather than warning that it is a smaller sample.
        <p className="sub-form-hint" style={{ margin: "0 0 6px" }}>
          {scan.mode === "days"
            ? t("subscriptions.previewWindowDays", { days: scan.days })
            : t("subscriptions.previewWindow", { pages: scan.pages })}
        </p>
      )}

      {preview.outcome !== "completed" && (
        // An incomplete view must not read as "this is everything that exists" — the preview is a
        // smaller answer than the one asked for.
        <p className="preview-row-waiting" style={{ padding: 4, margin: "0 0 6px" }}>
          {t("subscriptions.previewIncomplete")}
        </p>
      )}

      <div
        className="preview-grid"
        style={{ "--preview-grid-columns": columns } as CSSProperties}
      >
        {/* Named columns: "would ask you first" says nothing on its own about what it is answering. */}
        <div className="preview-row preview-head">
          <span className="preview-index">#</span>
          <span className="preview-title">{t("subscriptions.colWork")}</span>
          {includeField("posted_at") && (
            <span className="preview-posted">{t("subscriptions.field.posted_at")}</span>
          )}
          {includeField("uploader") && (
            <span className="preview-uploader">{t("subscriptions.colUploader")}</span>
          )}
          {includeField("rating") && (
            <span className="preview-rating">{t("subscriptions.field.rating")}</span>
          )}
          <span className="preview-verdict">
            {/* Short for the same reason the column's own values are: the full wording is the
                tooltip, so the header cannot be what sets this track's minimum width. */}
            <Tooltip
              label={t("subscriptions.colVerdict")}
              zIndex={9700}
              wrapperStyle={{ display: "inline-flex", minWidth: 0 }}
            >
              <span className="preview-verdict-short">{t("subscriptions.colVerdictShort")}</span>
            </Tooltip>
          </span>
        </div>
        {rows.map((r, i) => (
          <div key={r.source_url} className={`preview-row ${ROW_CLASS[bandOf(r)]}`}>
            {/* Numbered so a position in a long listing can be referred to, and unselectable so
                copying a row does not drag the numbering along with it. */}
            <span className="preview-index">{i + 1}</span>

            <span className="preview-title">
              <CandidateTitleLink record={r} order={titleOrder} />
              {(r.tags?.length ?? 0) > 0 && (
                // The shared tooltip rather than a `title` attribute: it is themed, appears without
                // the browser's delay, and can hold the tag list as real content rather than one
                // unstyled line.
                <Tooltip
                  label={<TagTable tags={(r.tags ?? []).join(",")} links={false} />}
                  wrapperStyle={{ display: "block", minWidth: 0 }}
                  // Above `Modal`'s own 9001: the bubble is portaled to the body, so without this it
                  // renders behind the dialog that contains its trigger — see Tooltip's own note.
                  zIndex={9700}
                >
                  {/* `span.tags` is legacy's own one-line-with-ellipsis rule. */}
                  <span className="tags">{(r.tags ?? []).join(", ")}</span>
                </Tooltip>
              )}
            </span>

            {includeField("posted_at") && <PostedCell postedAt={r.posted_at} />}

            {includeField("uploader") && (
              // Its own column so uploaders line up down the page, the way the verdicts do.
              <UploaderCell name={r.uploader ?? ""} />
            )}

            {includeField("rating") && <RatingCell rating={r.rating} />}

            <span className="preview-verdict">
              <Reason record={r} />
              {/* The two row actions share one inline-flex line so they are centred on each other:
                  as sibling inline elements the icon button and the text button aligned on their own
                  baselines and sat 3px apart at phone widths. */}
              {subscriptionId &&
                r.verdict.verdict !== "queued" &&
                r.verdict.verdict !== "awaiting_approval" && (
                  <span className="preview-row-actions">
                    {/* Blocking is offered on anything the rules did *not* already take, i.e. exactly
                        the rows a user reads this list to triage. A blocked work is settled for good
                        — the one rejection that is an answer rather than this host's guess at a value
                        that can still change — so it is an icon with a tooltip, not a button
                        competing with "reconsider". */}
                    <Tooltip
                          label={t("subscriptions.blockWork") ?? ""}
                          // Above `Modal`'s own 9001: the bubble is portalled to `body`, so with the
                          // default 1100 the dialog painted over all but the overflowing sliver.
                          zIndex={9700}
                        >
                          <button
                            type="button"
                            className="stdbtn"
                            style={ICON_BUTTON_STYLE}
                            aria-label={t("subscriptions.blockWork") ?? "Never download this"}
                            disabled={block.isPending}
                            onClick={() =>
                              void block.mutateAsync({ id: subscriptionId, sources: [r.source_url] })
                            }
                          >
                            <i className="fa fa-ban" aria-hidden="true"></i>
                    </button>
                    </Tooltip>
                    {r.verdict.verdict === "already_seen" && (
                      // The only way back: being seen is permanent otherwise. This covers both a work
                      // whose archive was deleted and a work rejected under a rule that has since
                      // been widened — both were recorded as seen, so both need the same escape
                      // hatch. `rejected` candidates are not shown this: they are being rejected by
                      // the current rules, not blocked by a previous "seen" decision.
                      // An icon beside the block icon, as the match history shows it: a text button
                      // here was wider than the column and got clipped.
                      <Tooltip label={t("subscriptions.reconsider") ?? ""} zIndex={9700}>
                        <button
                          type="button"
                          className="stdbtn"
                          style={ICON_BUTTON_STYLE}
                          aria-label={t("subscriptions.reconsider") ?? "Reconsider"}
                          disabled={forget.isPending}
                          onClick={() => {
                            void forget.mutateAsync({
                              id: subscriptionId,
                              sources: [r.source_url],
                            })
                          }}
                        >
                          <i className="fa fa-rotate-left" aria-hidden="true"></i>
                        </button>
                      </Tooltip>
                    )}
                  </span>
                )}
            </span>
          </div>
        ))}
      </div>
    </div>
  )
}
