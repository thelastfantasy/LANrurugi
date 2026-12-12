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
import { SheetTitle } from "@/components/Display/SheetTitle"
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
  group: "state" | "order" | "view" | "metadata" | "selection" | "remove"
  /** Only in the right-click / long-press menu, never behind the "more" button. */
  contextOnly?: boolean
}

const GROUP_ORDER: RowAction["group"][] = ["state", "order", "view", "metadata", "selection", "remove"]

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

/** Two buttons (`primary`, in that order) plus a "more" button holding every other action — a
 *  menu, or at phone width the same bottom sheet as a long press, titled `title`. */
export function RowActionButtons({ actions, primary, title }: { actions: RowAction[]; primary: string[]; title: string }) {
  const narrow = useIsNarrowViewport(PHONE_QUERY)
  const [sheet, setSheet] = useState<SheetState>("closed")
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
      {narrow ? (
        <>
          <MoreButton disabled={groups.length === 0} onClick={() => setSheet("open")} />
          <ActionSheet groups={groups} title={title} state={sheet} setState={setSheet} />
        </>
      ) : (
        <Menu align="end" trigger={<MoreButton disabled={groups.length === 0} />}>
          <ActionMenuItems groups={groups} />
        </Menu>
      )}
    </div>
  )
}

function MoreButton({ disabled, onClick }: { disabled: boolean; onClick?: () => void }) {
  const { t } = useTranslation()
  return (
    <button
      type="button"
      className="stdbtn"
      style={ICON_BUTTON_STYLE}
      aria-label={t("upload.moreActions")}
      title={t("upload.moreActions")}
      disabled={disabled}
      onClick={onClick}
    >
      <i className="fa fa-ellipsis-h" aria-hidden="true"></i>
    </button>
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
  title: string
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
  title: string
  className?: string
  style?: CSSProperties
  children: ReactNode
}) {
  const [rowEl, setRowEl] = useState<HTMLDivElement | null>(null)
  const [sheet, setSheet] = useState<SheetState>("closed")
  useLongPress(rowEl, () => setSheet("open"), { blockContextMenu: () => true })
  return (
    <>
      <div ref={setRowEl} className={className} style={style}>
        {children}
      </div>
      <ActionSheet groups={groups} title={title} state={sheet} setState={setSheet} />
    </>
  )
}

/** Mounted until the exit slide ends, so closing after a tap still animates. */
type SheetState = "closed" | "open" | "closing"

function ActionSheet({
  groups,
  title,
  state,
  setState,
}: {
  groups: RowAction[][]
  title: string
  state: SheetState
  setState: (state: SheetState) => void
}) {
  const { t } = useTranslation()
  const palette = useMenuPalette()
  if (state === "closed") return null
  return (
    <BottomSheet
      open={state === "open"}
      onClose={() => setState("closing")}
      onExited={() => setState("closed")}
      cancelLabel={t("common.cancel")}
    >
      {/* As the library's long-press sheet: two lines, a tap selects it, a long one opens downward. */}
      <div style={{ padding: "8px 0 12px", textAlign: "left" }}>
        <SheetTitle title={title} />
      </div>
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
                  setState("closing")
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
  )
}
