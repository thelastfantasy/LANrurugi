import { useTranslation } from "react-i18next"

import { CheckboxField } from "@/components/common-ui/Form"
import { Link } from "@/components/common-ui/Link"
import { routes } from "@/lib/routes"
import { FONT_SIZE_XS } from "@/theme"
import { dismissFolder, type FolderUpload, setMakeTankoubon } from "@/upload/uploadManager"

/** A dropped folder in the "from your computer" group: its progress, and whether its files become
 *  a tankoubon — changeable until the last of them is done, then fixed. */
export function FolderUploadRow({ folder }: { folder: FolderUpload }) {
  const { t } = useTranslation()
  const open = folder.state === "uploading"
  return (
    <div className="folder-upload-row">
      <div className="folder-upload-head">
        <i className="fa fa-folder" aria-hidden="true" />
        <span className="folder-upload-name">{folder.name}</span>
        <span style={{ fontSize: FONT_SIZE_XS, opacity: 0.75 }}>
          {t("upload.folderProgress", { done: folder.done, total: folder.total })}
        </span>
        {!open && folder.state !== "creating" && (
          <button
            type="button"
            className="stdbtn folder-upload-dismiss"
            aria-label={t("pluginOptions.remove") ?? undefined}
            title={t("pluginOptions.remove") ?? undefined}
            onClick={() => dismissFolder(folder.key)}
          >
            <i className="fa fa-times" aria-hidden="true" />
          </button>
        )}
      </div>
      <CheckboxField
        checked={folder.makeTankoubon}
        disabled={!open}
        onCheckedChange={(value) => setMakeTankoubon(folder.key, value)}
      >
        {t("upload.folderMakeTankoubon")}
      </CheckboxField>
      {folder.state === "creating" && (
        <div style={{ fontSize: FONT_SIZE_XS }}>
          <i className="fa fa-cog fa-spin" aria-hidden="true" /> {t("upload.folderCreating")}
        </div>
      )}
      {folder.state === "created" && folder.tankoubon && (
        <div style={{ fontSize: FONT_SIZE_XS }}>
          {t("upload.folderCreated")}{" "}
          <Link to={routes.tankoubonEdit(folder.tankoubon.id)}>{folder.tankoubon.name}</Link>
        </div>
      )}
      {folder.state === "skipped" && folder.makeTankoubon && (
        <div style={{ fontSize: FONT_SIZE_XS, opacity: 0.75 }}>{t("upload.folderTooFew")}</div>
      )}
    </div>
  )
}
