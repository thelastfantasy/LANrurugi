import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"

import {
  useAnalyzeArchiveSplit,
  useArchiveSplitSuggestion,
  useArchiveSplitTree,
  useExecuteArchiveSplit,
  useSettings,
  useTankoubonFull,
} from "@/api/hooks"
import { queryClient } from "@/api/queryClient"
import type { ArchiveMetadata } from "@/api/types"
import { Modal, ProgressBar } from "@/components/common-ui/Display"
import { Checkbox, CheckboxField } from "@/components/common-ui/Form"
import { isBookExtension } from "@/lib/utils/bookFormats"
import { EntryTreePopover } from "@/pages/Upload/EntryTreePopover"

/** A member without a suggestion gets an analyze button instead of a checkbox, so a tankoubon
 *  never needs its volumes opened one by one first. */
function TankMemberSplitRow({
  member,
  selected,
  onToggle,
  onAnalyzed,
  onSuggestionKnown,
}: {
  member: ArchiveMetadata
  selected: boolean
  onToggle: () => void
  onAnalyzed: () => void
  onSuggestionKnown: (has: boolean) => void
}) {
  const { t } = useTranslation()
  const suggestion = useArchiveSplitSuggestion(member.arcid)
  const tree = useArchiveSplitTree(member.arcid)
  const analyze = useAnalyzeArchiveSplit()
  const [outcome, setOutcome] = useState<string | null>(null)
  const hasSuggestion = Boolean(suggestion.data?.suggestion)
  // Reading a suggestion may create one, so this row, not the tankoubon list read before it,
  // says whether the member can be selected.
  useEffect(() => {
    if (suggestion.data) onSuggestionKnown(hasSuggestion)
  }, [suggestion.data, hasSuggestion, onSuggestionKnown])

  function runAnalyze() {
    setOutcome(null)
    analyze.mutate(member.arcid, {
      onSuccess: (data) => {
        if (data.suggestion) onAnalyzed()
        else setOutcome(t("reader.archiveSplitNotNeeded") ?? "")
      },
      onError: (e) => setOutcome(String(e)),
    })
  }

  return (
    <div style={{ border: "1px solid rgba(128,128,128,0.4)", borderRadius: 6, padding: 10, marginBottom: 8 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <label style={{ display: "flex", alignItems: "center", gap: 8, cursor: hasSuggestion ? "pointer" : "default" }}>
          {hasSuggestion && <Checkbox checked={selected} onCheckedChange={onToggle} />}
          <strong>{member.title}</strong>
        </label>
        <EntryTreePopover entries={tree.data?.entries ?? []} />
        {!hasSuggestion && (
          <input
            className="stdbtn"
            type="button"
            style={{ marginLeft: "auto", width: "auto" }}
            value={(analyze.isPending ? t("reader.running") : t("reader.analyzeArchiveSplit")) ?? undefined}
            disabled={analyze.isPending || suggestion.isLoading}
            onClick={runAnalyze}
          />
        )}
      </div>
      {suggestion.data?.suggestion ? (
        <table className="itg" style={{ width: "100%", marginTop: 6, tableLayout: "auto" }}>
          <thead>
            <tr>
              <th style={{ padding: "4px 6px", textAlign: "left" }}>{t("reader.splitOutputFile")}</th>
              <th style={{ padding: "4px 6px", textAlign: "left" }}>{t("reader.splitDescription")}</th>
            </tr>
          </thead>
          <tbody>
            {suggestion.data.suggestion.split_groups.map((g) => (
              <tr key={g.zip_name}>
                <td style={{ padding: "4px 6px", textAlign: "left" }}>{g.zip_name}</td>
                <td style={{ padding: "4px 6px", textAlign: "left" }}>{g.description}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : (
        <div style={{ marginTop: 6, opacity: 0.7 }}>
          {outcome ?? t("reader.noArchiveSplitSuggestion")}
        </div>
      )}
    </div>
  )
}

interface SplitProgress {
  progress?: number
  stage?: string
  source_deleted?: boolean
}

/** Follows one archive's split over its progress stream until the server says it finished. The
 *  execute call only starts the job, so without this the batch would report done at once. */
function followSplit(id: string, onFrame: (frame: SplitProgress) => void): Promise<void> {
  return new Promise((resolve) => {
    const source = new EventSource(`/api/archives/${id}/split/stream`)
    source.onmessage = (e) => {
      try {
        const frame = JSON.parse(e.data) as SplitProgress
        onFrame(frame)
        if (frame.stage === "finished") {
          source.close()
          resolve()
        }
      } catch {
        // A non-JSON line carries nothing to show.
      }
    }
    // The server drops the channel when the job ends, which the browser reports as an error even
    // on a clean finish (or when the job ended before this connected).
    source.onerror = () => {
      source.close()
      resolve()
    }
  })
}

export function TankoubonSplitModal({
  tankId,
  onClose,
}: {
  tankId: string
  onClose: () => void
}) {
  const { t } = useTranslation()
  const settings = useSettings()
  const full = useTankoubonFull(tankId)
  const executeSplit = useExecuteArchiveSplit()
  const [selected, setSelected] = useState<Set<string> | null>(null)
  const [deleteOriginal, setDeleteOriginal] = useState(
    settings.data?.archive_split_delete_original_enabled ?? false,
  )
  const [status, setStatus] = useState("")
  const [running, setRunning] = useState(false)
  const [frame, setFrame] = useState<SplitProgress | null>(null)

  // An e-book has no inner files to regroup, so it is not offered at all.
  const members = (full.data?.result.full_data ?? []).filter((m) => !isBookExtension(m.extension))
  const [known, setKnown] = useState<Record<string, boolean>>({})
  const candidates = members.filter((m) => known[m.arcid] ?? m.has_split_suggestion)
  const effectiveSelected = new Set(
    [...(selected ?? new Set(candidates.map((c) => c.arcid)))].filter((id) =>
      candidates.some((c) => c.arcid === id),
    ),
  )

  async function runSelected() {
    const list = candidates.filter((c) => effectiveSelected.has(c.arcid))
    if (list.length === 0) return
    setRunning(true)
    setStatus(t("reader.splitBatchStarting") ?? "")
    try {
      for (const [index, member] of list.entries()) {
        setStatus(`${t("reader.splitBatchRunning")} (${index + 1}/${list.length}) ${member.title}`)
        setFrame(null)
        try {
          await executeSplit.mutateAsync({ id: member.arcid, deleteOriginal })
          // One at a time: each split reads, writes and ingests hundreds of megabytes.
          await followSplit(member.arcid, setFrame)
        } catch (e) {
          setStatus(`${member.title}: ${String(e)}`)
          return
        }
      }
      setStatus(t("reader.splitBatchDone") ?? "")
    } finally {
      setRunning(false)
      setFrame(null)
      void queryClient.invalidateQueries({ queryKey: ["tankoubon-full"] })
      void queryClient.invalidateQueries({ queryKey: ["archives"] })
      void queryClient.invalidateQueries({ queryKey: ["archive-split-suggestion"] })
    }
  }

  return (
    <Modal onClose={onClose} width={760} textAlign="left">
      <h2 style={{ textAlign: "center" }}>{t("reader.archiveSplit")}</h2>
      <div style={{ marginBottom: 8 }}>
        <CheckboxField checked={deleteOriginal} onCheckedChange={setDeleteOriginal}>
          {t("reader.splitDeleteOriginalCheckbox")}
        </CheckboxField>
        {deleteOriginal && (
          <div style={{ marginTop: 4, color: "red", fontWeight: 600 }}>
            {t("reader.splitDeleteWarning")}
          </div>
        )}
      </div>
      <div style={{ marginBottom: 8, fontWeight: 600 }}>
        {t("reader.tankSplitSelectArchives")}
      </div>
      {members.map((m) => (
        <TankMemberSplitRow
          key={m.arcid}
          member={m}
          selected={effectiveSelected.has(m.arcid)}
          onToggle={() => {
            setSelected(() => {
              const next = new Set(effectiveSelected)
              if (next.has(m.arcid)) next.delete(m.arcid)
              else next.add(m.arcid)
              return next
            })
          }}
          // A freshly analyzed volume joins the selection, whether or not it was edited before.
          onAnalyzed={() => setSelected((prev) => (prev ? new Set(prev).add(m.arcid) : prev))}
          onSuggestionKnown={(has) =>
            setKnown((prev) => (prev[m.arcid] === has ? prev : { ...prev, [m.arcid]: has }))
          }
        />
      ))}
      <div style={{ display: "flex", justifyContent: "center", gap: 8, marginTop: 12 }}>
        <input
          className="stdbtn"
          type="button"
          value={(running ? t("reader.running") : t("reader.executeSplit")) ?? undefined}
          disabled={running || effectiveSelected.size === 0}
          onClick={() => void runSelected()}
        />
        <input
          className="stdbtn"
          type="button"
          value={t("common.cancel") ?? undefined}
          onClick={onClose}
        />
      </div>
      {status && <div style={{ marginTop: 8, textAlign: "center" }}>{status}</div>}
      {running && (
        <div style={{ marginTop: 6 }}>
          <ProgressBar
            ratio={frame?.progress ?? null}
            label={
              t(`reader.splitStage.${frame?.stage ?? "started"}`) +
              (frame?.progress != null ? ` · ${Math.round(frame.progress * 100)}%` : "")
            }
            flowing
          />
        </div>
      )}
    </Modal>
  )
}
