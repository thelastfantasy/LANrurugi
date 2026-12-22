import "./SelectionModal.css"

import { useEffect, useMemo, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import { useHandoffSelection, useSubmitHandoffSelection } from "@/api/hooks"
import type { DownloadQueueItem, HandoffSelection, HandoffSourceState } from "@/api/types"
import { Modal } from "@/components/common-ui/Display"
import { Button, Checkbox, CheckboxField, RadioGroup, RadioItem } from "@/components/common-ui/Form"
import { Link } from "@/components/common-ui/Link"
import { TopPager } from "@/components/Display"
import { QueueErrorText } from "@/components/Layout"
import { formatBytes } from "@/lib/formatBytes"
import { routes } from "@/lib/routes"
import { FONT_SIZE_SM, FONT_SIZE_XS } from "@/theme"

import {
  bestSource,
  type Choices,
  chooseAll,
  chooseMissing,
  chooseNone,
  initialChoices,
  refillByPriority,
  summarize,
  toRequest,
} from "./selectionState"
import { useSelectionDialog } from "./selectionStore"

/** The column heading of one download source, with what the host found out about it. */
function SourceHeading({ source }: { source: HandoffSourceState }) {
  const { t } = useTranslation()
  return (
    <div className="selection-source-head">
      <div>{source.name}</div>
      <div style={{ fontSize: FONT_SIZE_XS, opacity: 0.8 }}>
        {source.status === "ready" && t("handoff.sourceReady")}
        {source.status === "no_plugin" && t("handoff.sourceNoPlugin")}
        {source.status === "needs_account" &&
          (source.login_plugin ? (
            <Link to={routes.pluginSettings(source.login_plugin)}>{t("handoff.sourceNeedsAccount")}</Link>
          ) : (
            t("handoff.sourceNeedsAccount")
          ))}
      </div>
    </div>
  )
}

function SelectionTable({
  selection,
  choices,
  onChange,
}: {
  selection: HandoffSelection
  choices: Choices
  onChange: (key: string, source: string | null) => void
}) {
  const { t } = useTranslation()
  const columns = `auto minmax(10em, 1fr) repeat(${selection.sources.length}, minmax(6em, auto))`
  return (
    <div className="selection-table" style={{ gridTemplateColumns: columns }}>
      <div />
      <div className="selection-head">{t("handoff.itemColumn")}</div>
      {selection.sources.map((source) => (
        <SourceHeading key={source.id} source={source} />
      ))}
      {selection.items.map((item) => {
        const chosen = choices[item.key]
        return (
          <RadioGroup
            key={item.key}
            className="contents"
            value={chosen ?? ""}
            onValueChange={(value) => onChange(item.key, value)}
          >
            <div className="selection-cell">
              <Checkbox
                checked={chosen != null}
                disabled={bestSource(selection, item) === null}
                onCheckedChange={(on) => onChange(item.key, on ? bestSource(selection, item) : null)}
              />
            </div>
            <div className="selection-cell selection-label">
              <span>{item.label}</span>
              {item.owned && <span className="selection-badge">{t("handoff.owned")}</span>}
              {item.queued && <span className="selection-badge">{t("handoff.queued")}</span>}
              {item.variant && <span className="selection-badge">{t("handoff.variant")}</span>}
            </div>
            {selection.sources.map((source) => {
              const cell = item.sources[source.id]
              if (!cell) return <div key={source.id} className="selection-cell" />
              return (
                <div key={source.id} className="selection-cell">
                  <RadioItem value={source.id} disabled={source.status !== "ready"}>
                    {/* Many sites give no size; the radio alone then says "this source has it". */}
                    <span style={{ fontSize: FONT_SIZE_XS }}>
                      {[
                        cell.size != null ? formatBytes(cell.size) : null,
                        cell.parts > 1 ? t("handoff.partCount", { count: cell.parts }) : null,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  </RadioItem>
                </div>
              )
            })}
          </RadioGroup>
        )
      })}
    </div>
  )
}

/** One row's choices while the dialog is open: kept per row, so paging away and back keeps them. */
interface Draft {
  choices: Choices
  makeTankoubon: boolean
}

/** The loaded page of the dialog: one waiting row's items and sources. */
function SelectionBody({
  itemId,
  selection,
  draft,
  onDraft,
  onDone,
  onClose,
  onFailed,
}: {
  itemId: string
  selection: HandoffSelection
  draft: Draft
  onDraft: (draft: Draft) => void
  onDone: () => void
  onClose: () => void
  onFailed: () => void
}) {
  const { t } = useTranslation()
  const submit = useSubmitHandoffSelection()
  const { choices, makeTankoubon } = draft
  const summary = useMemo(() => summarize(selection, choices), [selection, choices])
  const setChoices = (next: Choices) => onDraft({ ...draft, choices: next })
  const setOne = (key: string, source: string | null) => setChoices({ ...choices, [key]: source })
  return (
    <>
      {selection.error && (
        <div className="selection-error" style={{ fontSize: FONT_SIZE_SM }}>
          <QueueErrorText error={selection.error} />
        </div>
      )}
      <div className="selection-actions">
        <Button onClick={() => setChoices(chooseMissing(selection))}>{t("handoff.onlyMissing")}</Button>
        <Button onClick={() => setChoices(chooseAll(selection))}>{t("handoff.selectAll")}</Button>
        <Button onClick={() => setChoices(chooseNone(selection))}>{t("handoff.selectNone")}</Button>
        <Button onClick={() => setChoices(refillByPriority(selection, choices))}>
          {t("handoff.refillByPriority")}
        </Button>
      </div>
      <div className="selection-scroll">
        <SelectionTable selection={selection} choices={choices} onChange={setOne} />
      </div>
      <div className="selection-footer">
        <span>
          {t("handoff.summary", { count: summary.count })}
          {summary.bytes != null && summary.count > 0 && ` · ${formatBytes(summary.bytes)}`}
        </span>
        <CheckboxField
          checked={makeTankoubon}
          onCheckedChange={(value) => onDraft({ ...draft, makeTankoubon: value })}
        >
          {t("handoff.makeTankoubon")}
        </CheckboxField>
        <span style={{ flex: 1 }} />
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button
          disabled={summary.count === 0 || submit.isPending}
          onClick={() =>
            submit.mutate(
              { id: itemId, choices: toRequest(choices), makeTankoubon },
              { onSuccess: onDone, onError: onFailed },
            )
          }
        >
          {t("handoff.startDownload")}
        </Button>
      </div>
    </>
  )
}

/** 039: choose which items of the waiting rows to download, and through which source — one row
 *  per page, paged with the arrows above. Handing one off moves on to the next. */
export function SelectionModal({ waiting }: { waiting: DownloadQueueItem[] }) {
  const { t } = useTranslation()
  const itemId = useSelectionDialog((s) => s.itemId)
  const open = useSelectionDialog((s) => s.open)
  const close = useSelectionDialog((s) => s.close)
  const [drafts, setDrafts] = useState<Record<string, Draft>>({})
  const ids = waiting.map((item) => item.id)
  const index = itemId ? ids.indexOf(itemId) : -1
  const query = useHandoffSelection(index >= 0 ? itemId : null)

  // A row that stops waiting (handed off here or elsewhere, deleted) gives its place to the next.
  const lastIndex = useRef(0)
  const idsKey = ids.join(",")
  useEffect(() => {
    if (!itemId) return
    const at = idsKey ? idsKey.split(",").indexOf(itemId) : -1
    if (at >= 0) {
      lastIndex.current = at
      return
    }
    const rest = idsKey ? idsKey.split(",") : []
    const next = rest[Math.min(lastIndex.current, rest.length - 1)]
    if (next) open(next)
    else close()
  }, [itemId, idsKey, open, close])

  if (!itemId || index < 0) return null
  const selection = query.data
  const draft =
    drafts[itemId] ??
    (selection ? { choices: initialChoices(selection), makeTankoubon: selection.make_tankoubon } : null)
  const go = (step: number) => {
    const target = ids[index + step]
    if (target) open(target)
  }
  // After a hand-off: the row after it, else the one before, else nothing left to choose.
  const afterHandOff = () => {
    const next = ids[index + 1] ?? ids[index - 1]
    if (next) open(next)
    else close()
  }
  return (
    <Modal onClose={close} width={980} textAlign="left">
      <h3 className="ih" style={{ fontSize: "1.1em", margin: "0 0 8px", textAlign: "center" }}>
        {selection ? t("handoff.dialogTitle", { title: selection.title }) : t("handoff.chooseItems")}
      </h3>
      {ids.length > 1 && (
        <div style={{ marginBottom: 8 }}>
          <TopPager page={index} total={ids.length} onPrev={() => go(-1)} onNext={() => go(1)} />
        </div>
      )}
      {query.isLoading && <div>{t("handoff.loading")}</div>}
      {query.isError && <div className="selection-error">{t("handoff.loadFailed")}</div>}
      {selection && draft && (
        <SelectionBody
          key={itemId}
          itemId={itemId}
          selection={selection}
          draft={draft}
          onDraft={(next) => setDrafts((all) => ({ ...all, [itemId]: next }))}
          onDone={afterHandOff}
          onClose={close}
          onFailed={() => void query.refetch()}
        />
      )}
    </Modal>
  )
}
