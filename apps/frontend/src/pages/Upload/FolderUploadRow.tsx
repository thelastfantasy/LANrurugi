import { memo } from "react"
import { useTranslation } from "react-i18next"

import { CheckboxField } from "@/components/common-ui/Form"
import { Link } from "@/components/common-ui/Link"
import { routes } from "@/lib/routes"
import { FONT_SIZE_XS } from "@/theme"
import { setMakeTankoubon } from "@/upload/uploadManager"
import type { UploadFolderInfo } from "@/upload/useUploadFolders"

/** A dropped folder heading its own rows in the "from your computer" group: its progress, and
 *  whether the server makes its files a tankoubon — changeable until the last of them is done. */
export const FolderUploadRow = memo(function FolderUploadRow({ folder }: { folder: UploadFolderInfo }) {
  const { t } = useTranslation()
  const open = folder.state === "uploading"
  return (
    <div className="folder-upload-row">
      <div className="folder-upload-head">
        <i className={folder.kind === "handoff" ? "fa fa-share-nodes" : "fa fa-folder"} aria-hidden="true" />
        <span className="folder-upload-name">{folder.name}</span>
        <span style={{ fontSize: FONT_SIZE_XS, opacity: 0.75 }}>
          {folder.kind === "handoff"
            ? t("handoff.groupProgress", { done: folder.done, total: folder.total })
            : t("upload.folderProgress", { done: folder.done, total: folder.total })}
        </span>
      </div>
      <CheckboxField
        checked={folder.make_tankoubon}
        disabled={!open}
        onCheckedChange={(value) => void setMakeTankoubon(folder.id, value)}
      >
        {folder.kind === "handoff" ? t("handoff.makeTankoubon") : t("upload.folderMakeTankoubon")}
      </CheckboxField>
      {folder.state === "creating" && (
        <div style={{ fontSize: FONT_SIZE_XS }}>
          <i className="fa fa-cog fa-spin" aria-hidden="true" /> {t("upload.folderCreating")}
        </div>
      )}
      {folder.state === "created" && folder.tankoubon_id && (
        <div style={{ fontSize: FONT_SIZE_XS }}>
          {t("upload.folderCreated")}{" "}
          <Link to={routes.tankoubonEdit(folder.tankoubon_id)}>{folder.tankoubon_name ?? folder.name}</Link>
        </div>
      )}
      {folder.state === "skipped" && folder.reason === "too_few" && (
        <div style={{ fontSize: FONT_SIZE_XS, opacity: 0.75 }}>{t("upload.folderTooFew")}</div>
      )}
      {folder.state === "failed" && (
        <div style={{ fontSize: FONT_SIZE_XS }} className="folder-upload-failed">
          {t("upload.folderTankoubonFailed", { name: folder.name })}
        </div>
      )}
    </div>
  )
})
