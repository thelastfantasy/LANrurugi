import { type CSSProperties, Fragment, type ReactNode, useState } from "react"
import { useTranslation } from "react-i18next"

import {
  BottomSheet,
  ContextMenu,
  Menu,
  MenuItem,
  MenuSeparator,
  SheetGrid,
  SheetTile,
  Tooltip,
} from "@/components/common-ui/Display"
import { PHONE_QUERY, useIsNarrowViewport } from "@/hooks/useIsNarrowViewport"
import { useLongPress } from "@/hooks/useLongPress"
import { useMenuPalette } from "@/hooks/useMenuPalette"
import { FONT_SIZE_XS } from "@/theme"

import { ICON_BUTTON_STYLE } from "./shared"

/** One thing a queue row can do. The row shows two of them as buttons and the rest behind a third
 *  ("more") button; its right-click / long-press menu lists them all. */
export interface RowAction {
  key: string
  label: string
  /** A second, smaller line under the label in menus (e.g. which plugin runs); in the button's
   *  tooltip it follows the label in parentheses. */
  detail?: string
  /** Font Awesome classes without the `fa ` prefix, e.g. `fa-pause`. */
  icon: string
  run: () => void
  disabled?: boolean
  danger?: boolean
  /** Actions of one group sit together; menus put a separator between groups. */
  group: "state" | "view" | "metadata" | "selection" | "remove"
  /** Only in the right-click / long-press menu, never behind the "more" button. */
  contextOnly?: boolean
}

const GROUP_ORDER: RowAction["group"][] = ["state", "view", "metadata", "selection", "remove"]

function grouped(actions: RowAction[]): RowAction[][] {
  return GROUP_ORDER.map((group) => actions.filter((a) => a.group === group)).filter((g) => g.length > 0)
}

/** Three slots wide whatever the state, so every row's card ends at the same x. */
export const ROW_ACTIONS_WIDTH = 3 * 26 + 2 * 4

function ActionIcon({ action }: { action: RowAction }) {
  return <i className={`fa ${action.icon}`} aria-hidden="true" style={{ width: 18, textAlign: "center" }}></i>
}

/** The second line of a menu entry: small, dimmed, and cut short rather than widening the menu. */
function ActionDetail({ text, indent = false }: { text: string; indent?: boolean }) {
  return (
    <div
      title={text}
      style={{
        fontSize: FONT_SIZE_XS,
        opacity: 0.7,
        maxWidth: "14em",
        overflow: "hidden",
        textOverflow: "ellipsis",
        whiteSpace: "nowrap",
        // Lines up with the label, past the 18px icon and its space.
        marginLeft: indent ? "calc(18px + 0.3em)" : undefined,
      }}
    >
      {text}
    </div>
  )
}

/** Two buttons (`primary`, in that order) plus a "more" button holding every other action. */
export function RowActionButtons({ actions, primary }: { actions: RowAction[]; primary: string[] }) {
  const { t } = useTranslation()
  const shown = primary
    .map((key) => actions.find((a) => a.key === key))
    .filter((a): a is RowAction => a !== undefined)
    .slice(0, 2)
  const rest = actions.filter((a) => !a.contextOnly && !shown.includes(a))
  const groups = grouped(rest)
  return (
    <div
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "flex-end",
        gap: 4,
        flex: `0 0 ${ROW_ACTIONS_WIDTH}px`,
      }}
    >
      {shown.map((action) => (
        <Tooltip key={action.key} label={action.detail ? `${action.label} (${action.detail})` : action.label}>
          <button
            type="button"
            className="stdbtn"
            style={ICON_BUTTON_STYLE}
            aria-label={action.label}
            disabled={action.disabled}
            onClick={action.run}
          >
            <i className={`fa ${action.icon}`} aria-hidden="true"></i>
          </button>
        </Tooltip>
      ))}
      <Menu
        align="end"
        trigger={
          <button
            type="button"
            className="stdbtn"
            style={ICON_BUTTON_STYLE}
            aria-label={t("upload.moreActions")}
            title={t("upload.moreActions")}
            disabled={groups.length === 0}
          >
            <i className="fa fa-ellipsis-h" aria-hidden="true"></i>
          </button>
        }
      >
        <ActionMenuItems groups={groups} />
      </Menu>
    </div>
  )
}

function ActionMenuItems({ groups }: { groups: RowAction[][] }) {
  return groups.map((group, index) => (
    <Fragment key={group[0].group}>
      {index > 0 && <MenuSeparator />}
      {group.map((action) => (
        <MenuItem key={action.key} disabled={action.disabled} onClick={action.run}>
          <ActionIcon action={action} /> {action.label}
          {action.detail && <ActionDetail text={action.detail} indent />}
        </MenuItem>
      ))}
    </Fragment>
  ))
}

/** The row itself (`className`/`style` are its own), with every action on right click, or on a
 *  long press at phone width, where the actions come up as a bottom sheet titled `title`. */
export function RowContextMenu({
  actions,
  title,
  className,
  style,
  children,
}: {
  actions: RowAction[]
  title: ReactNode
  className?: string
  style?: CSSProperties
  children: ReactNode
}) {
  const narrow = useIsNarrowViewport(PHONE_QUERY)
  const groups = grouped(actions)
  if (!narrow) {
    return (
      <ContextMenu className={className} style={style} menu={<ActionMenuItems groups={groups} />}>
        {children}
      </ContextMenu>
    )
  }
  return (
    <LongPressSheet groups={groups} title={title} className={className} style={style}>
      {children}
    </LongPressSheet>
  )
}

function LongPressSheet({
  groups,
  title,
  className,
  style,
  children,
}: {
  groups: RowAction[][]
  title: ReactNode
  className?: string
  style?: CSSProperties
  children: ReactNode
}) {
  const { t } = useTranslation()
  const palette = useMenuPalette()
  const [rowEl, setRowEl] = useState<HTMLDivElement | null>(null)
  // Mounted until the exit slide ends, so closing after a tap still animates.
  const [sheet, setSheet] = useState<"closed" | "open" | "closing">("closed")
  useLongPress(rowEl, () => setSheet("open"), { blockContextMenu: () => true })
  return (
    <>
      <div ref={setRowEl} className={className} style={style}>
        {children}
      </div>
      {sheet !== "closed" && (
        <BottomSheet
          open={sheet === "open"}
          onClose={() => setSheet("closing")}
          onExited={() => setSheet("closed")}
          cancelLabel={t("common.cancel")}
        >
          <div style={{ padding: "8px 0 12px", textAlign: "left", fontSize: 15, wordBreak: "break-all" }}>{title}</div>
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {groups.map((group, index) => (
              <SheetGrid key={group[0].group} separator={index > 0 ? palette.separator : undefined}>
                {group.map((action) => (
                  <SheetTile
                    key={action.key}
                    icon={action.icon}
                    danger={action.danger}
                    disabled={action.disabled}
                    onClick={() => {
                      action.run()
                      setSheet("closing")
                    }}
                  >
                    {action.label}
                    {action.detail && <ActionDetail text={action.detail} />}
                  </SheetTile>
                ))}
              </SheetGrid>
            ))}
          </div>
        </BottomSheet>
      )}
    </>
  )
}
