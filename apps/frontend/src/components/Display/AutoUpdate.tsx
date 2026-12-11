import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"

import { useArchiveAutoUpdate, useDeleteAutoUpdate, useSetAutoUpdate, useSettings } from "@/api/hooks"
import type { AutoUpdate } from "@/api/types"
import { BottomSheet, Modal } from "@/components/common-ui/Display"
import { CheckboxField, Select } from "@/components/common-ui/Form"
import { confirmDialog } from "@/dialog"
import { PHONE_QUERY, useIsNarrowViewport } from "@/hooks/useIsNarrowViewport"
import { formatDate, formatDateTime, formatWeekday, fromSeconds } from "@/lib/dateFormat"
import { Z_OVERLAY_ABOVE_LEGACY_MODAL } from "@/theme"
import { toast } from "@/toast"

/** Allowed by the server: each divides a day or is whole days, so the clock time holds across DST. */
const INTERVALS = [6, 12, 24, 48, 72, 168] as const
const TIMES = Array.from({ length: 48 }, (_, i) => `${String(Math.floor(i / 2)).padStart(2, "0")}:${i % 2 ? "30" : "00"}`)

/** "每天 00:00" — the interval in words, then the local time. A weekly schedule names its weekday
 *  ("每周日 03:00") and a multi-day one its next date, both read off `next_run` in the Settings zone;
 *  without it (an activity record's copy of the schedule) only the interval is shown. */
export function useScheduleLabel() {
  const { t } = useTranslation()
  useSettings()
  return (entry: Pick<AutoUpdate, "at" | "every_hours"> & { next_run?: number | null }) => {
    const next = entry.next_run ? fromSeconds(entry.next_run) : null
    if (next !== null && entry.every_hours === 168) {
      const format = t("autoUpdate.weekdayFormat") === "dddd" ? "dddd" : "ddd"
      return t("autoUpdate.weeklySchedule", { weekday: formatWeekday(next, format), at: entry.at })
    }
    const schedule = t("autoUpdate.schedule", {
      interval: t(`autoUpdate.every${entry.every_hours}h`),
      at: entry.at,
    })
    if (next !== null && entry.every_hours > 24) {
      return t("autoUpdate.scheduleWithNext", { schedule, date: formatDate(next) })
    }
    return schedule
  }
}

/** A unix time as the app's standard date and time. A hook, so the list redraws in the Settings
 *  zone once it has loaded. */
export function useFormatInstant() {
  useSettings()
  return (secs: number | null | undefined) => (secs ? formatDateTime(fromSeconds(secs)) : "—")
}

const SHEET_CONTROL_STYLE: React.CSSProperties = { height: 48, fontSize: 16, borderRadius: 6 }

/** The schedule editor: a local time and an interval, saved for one archive. */
export function AutoUpdateScheduleModal({
  archiveId,
  initial,
  onClose,
}: {
  archiveId: string
  initial?: Pick<AutoUpdate, "at" | "every_hours">
  onClose: () => void
}) {
  const { t } = useTranslation()
  const settings = useSettings()
  const save = useSetAutoUpdate()
  const phone = useIsNarrowViewport(PHONE_QUERY)
  const [at, setAt] = useState(initial?.at ?? "00:00")
  const [every, setEvery] = useState(String(initial?.every_hours ?? 24))
  // The sheet slides in a frame after mounting and reports its close once it has slid away.
  const [sheetOpen, setSheetOpen] = useState(false)
  useEffect(() => {
    if (!phone) return
    const frame = requestAnimationFrame(() => setSheetOpen(true))
    return () => cancelAnimationFrame(frame)
  }, [phone])
  const close = () => (phone ? setSheetOpen(false) : onClose())
  const submit = () =>
    save.mutate(
      { id: archiveId, at, every_hours: Number(every) },
      { onSuccess: close, onError: (e) => toast({ text: String(e), icon: "error" }) },
    )

  // The sheet sizes its controls like every other bottom sheet: 48px tall, 16px text.
  const controlStyle = phone ? SHEET_CONTROL_STYLE : undefined
  // Finger-sized rows in the sheet's dropdowns.
  const itemStyle = phone ? { paddingTop: 10, paddingBottom: 10 } : undefined
  const fields = (
    <>
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "auto 1fr",
          gap: phone ? "12px 14px" : "10px 12px",
          alignItems: "center",
          fontSize: phone ? 16 : undefined,
        }}
      >
        <span>{t("autoUpdate.at")}</span>
        <Select
          value={at}
          onValueChange={setAt}
          ariaLabel={t("autoUpdate.at") ?? undefined}
          variant="stdbtn"
          size={phone ? "sheet" : "sm"}
          style={controlStyle}
          align="start"
          popupMatchesTrigger
          popupZIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
          items={TIMES.map((time) => ({ value: time, label: time, itemStyle: itemStyle }))}
        />
        <span>{t("autoUpdate.interval")}</span>
        <Select
          value={every}
          onValueChange={setEvery}
          ariaLabel={t("autoUpdate.interval") ?? undefined}
          variant="stdbtn"
          size={phone ? "sheet" : "sm"}
          style={controlStyle}
          align="start"
          popupMatchesTrigger
          popupZIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
          items={INTERVALS.map((h) => ({ value: String(h), label: t(`autoUpdate.every${h}h`), itemStyle: itemStyle }))}
        />
      </div>
      <p style={{ fontSize: "0.9em", opacity: 0.8, margin: "12px 0" }}>
        {t("autoUpdate.timezoneNote", { tz: settings.data?.timezone ?? "" })}
        <br />
        {t("autoUpdate.costNote")}
      </p>
    </>
  )

  if (phone) {
    return (
      <BottomSheet
        open={sheetOpen}
        onClose={() => setSheetOpen(false)}
        onExited={onClose}
        cancelLabel={t("common.cancel")}
        footer={
          <button
            type="button"
            className="stdbtn"
            style={{ ...SHEET_CONTROL_STYLE, display: "block", width: "100%", margin: 0 }}
            disabled={save.isPending}
            onClick={submit}
          >
            {t("autoUpdate.save")}
          </button>
        }
      >
        <div style={{ textAlign: "left", padding: "8px 0 0" }}>
          <h3 className="ih" style={{ fontSize: "1.1em", margin: "0 0 12px" }}>
            {t("autoUpdate.scheduleTitle")}
          </h3>
          {fields}
        </div>
      </BottomSheet>
    )
  }
  return (
    <Modal onClose={onClose} width={420} textAlign="left">
      <h3 className="ih" style={{ fontSize: "1.1em", margin: "0 0 12px" }}>
        {t("autoUpdate.scheduleTitle")}
      </h3>
      {fields}
      <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
        <button type="button" className="stdbtn" onClick={onClose}>
          {t("common.cancel")}
        </button>
        <button type="button" className="stdbtn" disabled={save.isPending} onClick={submit}>
          {t("autoUpdate.save")}
        </button>
      </div>
    </Modal>
  )
}

/** The overview's "automatic update" checkbox: ticking it opens the schedule; once on, the schedule
 *  and an edit button sit beside it. */
export function AutoUpdateControl({ archiveId }: { archiveId: string }) {
  const { t } = useTranslation()
  const current = useArchiveAutoUpdate(archiveId)
  const remove = useDeleteAutoUpdate()
  const label = useScheduleLabel()
  const [editing, setEditing] = useState(false)
  const entry = current.data ?? null
  return (
    <span style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
      <CheckboxField
        checked={entry !== null}
        disabled={current.isPending || remove.isPending}
        onCheckedChange={async (on) => {
          if (on) setEditing(true)
          else if (await confirmDialog(t("autoUpdate.confirmRemoveThis"), true)) remove.mutate(archiveId)
        }}
      >
        {t("autoUpdate.toggle")}
      </CheckboxField>
      {entry && (
        // The schedule itself opens the editor: one quiet control instead of a second button.
        <button
          type="button"
          className="auto-update-schedule"
          title={t("autoUpdate.edit")}
          onClick={() => setEditing(true)}
        >
          {label(entry)} <i className="fa fa-pen" aria-hidden="true"></i>
        </button>
      )}
      {editing && (
        <AutoUpdateScheduleModal
          archiveId={archiveId}
          initial={entry ?? undefined}
          onClose={() => setEditing(false)}
        />
      )}
    </span>
  )
}
