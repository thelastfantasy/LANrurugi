import { useTranslation } from "react-i18next"

/** Shown after a title the user locked against automatic sources (unlocked on the Edit page). */
export function TitleLockIcon() {
  const { t } = useTranslation()
  return (
    <i
      className="fa fa-lock"
      title={t("edit.titleLockedHint") ?? undefined}
      aria-label={t("edit.titleLockedHint") ?? undefined}
      style={{ marginLeft: 6, fontSize: "0.7em", opacity: 0.6, verticalAlign: "middle" }}
    />
  )
}
