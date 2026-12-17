import { useTranslation } from "react-i18next"

import { Popover, PopupMenuItem, PopupMenuSeparator } from "@/components/common-ui/Display"
import { CheckboxField, IconButton, RadioGroup, RadioItem } from "@/components/common-ui/Form"

/** Settings gear menu (legacy's `#settings-menu`) — Display Mode, Crop Thumbnails, Hide
 * Completed, Group Tankoubons, each persisted to the same `localStorage` keys legacy uses. */
export function SettingsMenu({
  viewMode,
  setViewMode,
  cropThumbs,
  setCropThumbs,
  hideCompleted,
  setHideCompleted,
  groupbyTanks,
  setGroupbyTanks,
  loggedIn = true,
}: {
  viewMode: "thumbnail" | "compact"
  setViewMode: (v: "thumbnail" | "compact") => void
  cropThumbs: boolean
  setCropThumbs: (v: boolean) => void
  hideCompleted: boolean
  setHideCompleted: (v: boolean) => void
  groupbyTanks: boolean
  setGroupbyTanks: (v: boolean) => void
  /** Guests cannot track reading progress, so hiding read archives is meaningless to them. */
  loggedIn?: boolean
}) {
  const { t } = useTranslation()

  return (
    <Popover
      trigger={
        <IconButton
          icon={<i className="fa fa-cog" style={{ fontSize: 18 }}></i>}
          size={25}
          title={t("library.indexSettings") ?? undefined}
          style={{ border: "none", background: "transparent", marginLeft: 6 }}
        />
      }
    >
      {/* `PopupMenuItem`/`PopupMenuSeparator` render `<li>`s — same wrapping `<ul>` classes
          `PopupMenu` itself uses, since `Popover`'s children land directly inside its own
          `<div>` Popup rather than a list container. */}
      <ul className="m-[.3em] inline-block w-max list-none rounded-[.2em] py-[.25em] ps-0 text-left">
        <PopupMenuItem disabled>
          <i className="fa fa-cog" style={{ width: 18 }}></i> {t("library.indexSettings")}
        </PopupMenuItem>
        <PopupMenuSeparator />
        <PopupMenuItem disabled>
          <i className="fas fa-table" style={{ width: 18 }}></i> {t("library.displayMode")}
        </PopupMenuItem>
        <RadioGroup value={viewMode} onValueChange={setViewMode}>
          <PopupMenuItem onClick={() => setViewMode("thumbnail")}>
            <RadioItem value="thumbnail">
              {t("library.thumbnail")}
            </RadioItem>
          </PopupMenuItem>
          <PopupMenuItem onClick={() => setViewMode("compact")}>
            <RadioItem value="compact">
              {t("library.compact")}
            </RadioItem>
          </PopupMenuItem>
        </RadioGroup>
        <PopupMenuSeparator />
        {/* No `onClick` on the row: `CheckboxField` already renders a `<label>`, so a click
            anywhere in it toggles the box. Having the row toggle as well applied the change
            twice (the label's click reached the input after the row had re-rendered it), which
            made every one of these look like a no-op. `fill` makes the label span the row. */}
        <PopupMenuItem>
          <CheckboxField fill checked={cropThumbs} onCheckedChange={setCropThumbs} size="inherit">
            {t("library.cropThumbnails")}
          </CheckboxField>
        </PopupMenuItem>
        {loggedIn && (
          <PopupMenuItem>
            <CheckboxField fill checked={hideCompleted} onCheckedChange={setHideCompleted} size="inherit">
              {t("library.hideCompletedArchives")}
            </CheckboxField>
          </PopupMenuItem>
        )}
        <PopupMenuItem>
          <CheckboxField fill checked={groupbyTanks} onCheckedChange={setGroupbyTanks} size="inherit">
            {t("library.groupTankoubons")}
          </CheckboxField>
        </PopupMenuItem>
      </ul>
    </Popover>
  )
}
