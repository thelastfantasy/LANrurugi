import { useState } from "react"
import { useTranslation } from "react-i18next"

import { sendJson } from "@/api/client"
import { Modal } from "@/components/common-ui/Display"
import { Button, CheckboxField } from "@/components/common-ui/Form"
import { useSession } from "@/session/SessionProvider"

/** "Not now" lasts for this browser session; the server keeps the work held either way. */
const SNOOZE_KEY = "lrr.cacheMountPrompt.snoozed"

function snoozed(): boolean {
  try {
    return sessionStorage.getItem(SNOOZE_KEY) === "1"
  } catch {
    return false
  }
}

/**
 * Asks the administrator what to do about an unmounted cache directory (`LANRURUGI_CACHE_DIR`).
 * Until they answer, the server computes no page fingerprints (they would be lost on the next
 * container recreate): leaving the dialog unanswered keeps it that way.
 */
export function CacheMountPrompt() {
  const { t } = useTranslation()
  const { isAuthenticated, firstRunWizardPending, status, refresh } = useSession()
  const [closed, setClosed] = useState(snoozed)
  const [remember, setRemember] = useState(false)
  const [busy, setBusy] = useState(false)
  const held = isAuthenticated && status?.cache_work_held === true
  if (!held || closed || firstRunWizardPending) return null

  function later() {
    try {
      sessionStorage.setItem(SNOOZE_KEY, "1")
    } catch {
      // Without storage it simply asks again on the next page load.
    }
    setClosed(true)
  }

  async function goAhead() {
    setBusy(true)
    try {
      await sendJson("POST", "/storage/cache-unmounted", { remember })
      await refresh()
      setClosed(true)
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal onClose={later} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("cacheMount.title")}
      </h2>
      <p>{t("cacheMount.body")}</p>
      <pre className="m-0 overflow-x-auto rounded bg-black/5 p-2 text-xs">
        {"- /path/to/cache:/home/koyomi/lanrurugi/cache"}
      </pre>
      <p className="text-sm opacity-80">{t("cacheMount.held")}</p>
      <div className="mt-3 flex flex-col gap-2">
        <Button onClick={later}>{t("cacheMount.later")}</Button>
        <Button onClick={() => void goAhead()} disabled={busy}>
          {t("cacheMount.goAhead")}
        </Button>
        <CheckboxField checked={remember} onCheckedChange={setRemember}>
          {t("cacheMount.remember")}
        </CheckboxField>
      </div>
    </Modal>
  )
}
