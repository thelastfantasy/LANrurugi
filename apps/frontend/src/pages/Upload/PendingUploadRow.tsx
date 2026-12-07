import { useTranslation } from "react-i18next"

import type { JobRecord } from "@/api/types"
import { formatBytes, JobProgressBar } from "@/components/Display"
import { FONT_SIZE_XS } from "@/theme"

/** A file picked or dropped on the upload page, before the server has a queue row for it: that row
 *  only appears once the last chunk is in and ingest starts. */
export interface PendingUpload {
  key: string
  name: string
  size: number
  /** Bytes the server holds so far, `null` while it waits its turn. */
  loaded: number | null
  /** Where a resumed transfer picked up, when it was one. */
  resumedFrom: number | null
}

/** One pending upload in the "from your computer" group, shaped like a queue row so the transfer
 *  reads the same way a download does. */
export function PendingUploadRow({ upload }: { upload: PendingUpload }) {
  const { t } = useTranslation()
  // The bar takes a job record; this transfer has none yet, so it is described as one.
  const job = {
    id: `upload-${upload.key}`,
    state: "active",
    progress: upload.size > 0 && upload.loaded !== null ? upload.loaded / upload.size : 0,
    downloaded_bytes: upload.loaded ?? 0,
    total_bytes: upload.size,
  } as unknown as JobRecord
  return (
    <div
      className="queue-item-row"
      style={{ display: "flex", alignItems: "center", gap: 4, padding: "4px 2px", borderTop: "1px solid rgba(128,128,128,0.2)" }}
    >
      <input type="checkbox" checked={false} disabled readOnly />
      <div
        style={{
          flex: "1 1 110px",
          minWidth: 0,
          boxSizing: "border-box",
          border: "1px solid rgba(128,128,128,0.3)",
          borderRadius: 4,
          padding: "2px 6px",
        }}
      >
        <div style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={upload.name}>
          {upload.name}
        </div>
        {upload.loaded === null ? (
          <div style={{ fontSize: FONT_SIZE_XS, opacity: 0.72 }}>
            {t("upload.waitingToUpload")} · {formatBytes(upload.size)}
          </div>
        ) : (
          <>
            <JobProgressBar job={job} />
            {upload.resumedFrom !== null && (
              <div style={{ fontSize: FONT_SIZE_XS, opacity: 0.72 }}>
                {t("upload.resumingFrom", { size: formatBytes(upload.resumedFrom) })}
              </div>
            )}
          </>
        )}
      </div>
    </div>
  )
}
