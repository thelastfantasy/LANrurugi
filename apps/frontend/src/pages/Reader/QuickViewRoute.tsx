import { useTranslation } from "react-i18next"
import { useLocation, useNavigate } from "react-router-dom"

import { ApiError } from "@/api/client"
import { useQuickViewSession } from "@/api/hooks"
import { Button } from "@/components/common-ui/Form"
import { galleryUrlFromLocation } from "@/lib/quickView"
import { routes } from "@/lib/routes"

import { Reader } from "./Reader"

/** 038: `/quickview/<url>` — opens (or finds) the session for that gallery and reads it, so the
 *  address survives a reload and can be typed in. A gallery that cannot be quick-viewed is
 *  explained here. */
export function QuickViewRoute() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const location = useLocation()
  const url = galleryUrlFromLocation(location.pathname, location.search)
  const session = useQuickViewSession(url)

  if (session.data) return <Reader key={session.data.id} id={session.data.id} />
  if (url && !session.isError) {
    return (
      <div className="ido" style={{ textAlign: "center", padding: 40 }}>
        <i className="fa fa-spinner fa-spin fa-3x" aria-hidden="true"></i>
        <p style={{ marginTop: 16 }}>{t("quickView.opening")}</p>
        <p style={{ wordBreak: "break-all", opacity: 0.75 }}>{url}</p>
      </div>
    )
  }

  const error = session.error
  const code = error instanceof ApiError ? (error.body as { code?: string } | undefined)?.code : undefined
  const reason = url
    ? t(`quickView.error.${code ?? "other"}`, { defaultValue: t("quickView.error.other") })
    : t("quickView.error.invalid_url")

  return (
    <div className="ido" style={{ textAlign: "center", padding: 40 }}>
      <i className="fas fa-6x fa-eye-slash" aria-hidden="true"></i>
      <h2 style={{ marginTop: 16 }}>{t("quickView.unavailable")}</h2>
      <p>{reason}</p>
      {url && <p style={{ wordBreak: "break-all", opacity: 0.75 }}>{url}</p>}
      {error && !code && <p style={{ opacity: 0.75 }}>{error.message}</p>}
      <div style={{ display: "flex", gap: 8, justifyContent: "center", marginTop: 16, flexWrap: "wrap" }}>
        {url && (
          <Button onClick={() => window.open(url, "_blank", "noopener,noreferrer")}>{t("quickView.openSite")}</Button>
        )}
        <Button onClick={() => navigate(routes.upload())}>{t("quickView.toUpload")}</Button>
      </div>
    </div>
  )
}
