import { useEffect } from "react"
import { useTranslation } from "react-i18next"
import { Link, useLocation, useNavigate } from "react-router-dom"

import { ApiError } from "@/api/apiError"
import { routes } from "@/lib/routes"
import { toast } from "@/toast"

import { NotFoundPage } from "./NotFoundPage"

/** Where a missing archive went, as its metadata 404 reports it (`api::successors`). */
export type ArchiveSuccessor =
  | { kind: "replaced"; id: string; title: string }
  | { kind: "split"; volumes: { id: string; title: string }[] }
  | { kind: "gone" }

/** The successor a metadata 404 carries, if any. */
export function archiveSuccessor(error: unknown): ArchiveSuccessor | null {
  if (!(error instanceof ApiError) || error.status !== 404) return null
  const body = error.body
  if (!body || typeof body !== "object" || !("successor" in body)) return null
  const successor = (body as { successor: unknown }).successor
  if (!successor || typeof successor !== "object" || !("kind" in successor)) return null
  return successor as ArchiveSuccessor
}

/** The 404 of an archive that was replaced: one newer archive is opened in its place (the URL is
 *  replaced, so Back does not return to the dead link); a split lists its volumes. `to` builds the
 *  same page for another archive. */
export function ArchiveSuccessorPage({
  successor,
  to,
}: {
  successor: ArchiveSuccessor
  to: (archiveId: string) => string
}) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const { search } = useLocation()
  const target = successor.kind === "replaced" ? successor.id : null

  useEffect(() => {
    if (target === null) return
    // The old page number is dropped: the replacement already carries the reading position over.
    const params = new URLSearchParams(search)
    params.delete("p")
    const query = params.toString()
    navigate(`${to(target)}${query ? `?${query}` : ""}`, { replace: true })
    toast({ text: t("archive.successorFollowed") ?? undefined, icon: "info", hideAfter: 4000 })
  }, [target, search, to, navigate, t])

  if (successor.kind === "replaced") return null
  if (successor.kind === "gone") {
    return (
      <>
        <p style={{ textAlign: "center", marginTop: 24 }}>{t("archive.successorGone")}</p>
        <NotFoundPage />
      </>
    )
  }
  return (
    <div className="ido" style={{ textAlign: "center", padding: 40 }}>
      <i className="fas fa-4x fa-compass" aria-hidden="true"></i>
      <h2 style={{ marginTop: 16 }}>{t("archive.successorSplitTitle")}</h2>
      <p>{t("archive.successorSplitMessage", { count: successor.volumes.length })}</p>
      <ul style={{ listStyle: "none", padding: 0, display: "inline-flex", flexDirection: "column", gap: 6, textAlign: "left" }}>
        {successor.volumes.map((volume) => (
          <li key={volume.id}>
            <Link to={to(volume.id)}>{volume.title}</Link>
          </li>
        ))}
      </ul>
      <div>
        <input
          type="button"
          className="stdbtn"
          style={{ marginTop: 16 }}
          value={t("common.returnToLibrary") ?? undefined}
          onClick={() => navigate(routes.library())}
        />
      </div>
    </div>
  )
}
