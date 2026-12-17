import { Select as BaseSelect } from "@base-ui/react/select"
import { type ComponentProps, type ReactNode,useLayoutEffect, useRef, useState } from "react"
import { FaCaretDown, FaCheck } from "react-icons/fa6"

import { useMenuPalette } from "@/hooks/useMenuPalette"
import { FLOATING_POPUP_SHADOW, FLOATING_POPUP_TRANSITION_CLASSES, FONT_SIZE_MD, FONT_SIZE_SM, Z_OVERLAY_ABOVE_LEGACY_MODAL, Z_OVERLAY_CONTENT } from "@/theme"

/** Chakra-UI-style size presets; fixed `height` avoids reflow based on font size alone. */
const SELECT_SIZES = {
  sm: { fontSize: FONT_SIZE_SM, height: 21 },
  md: { fontSize: FONT_SIZE_MD, height: 25 },
  lg: { fontSize: "1.25rem", height: 30 },
  /** A bottom sheet's controls: 48px tall and 16px text, like its buttons and fields. */
  sheet: { fontSize: 16, height: 48 },
} as const

/** Site-wide `.favtag-btn`-styled select, built on Base UI's `Select`. Popup styled via
 * `useMenuPalette()` to match legacy's context-menu classes. */
export function Select<Value extends string>({
  value,
  onValueChange,
  items,
  ariaLabel,
  placeholder,
  variant = "favtag-btn",
  showItemIndicator = true,
  style,
  size,
  align,
  popupZIndex,
  popupMatchesTrigger = false,
  wrapItems = false,
  ...rootProps
}: {
  value: Value
  onValueChange: (value: Value) => void
  /** `itemClassName`/`itemStyle` (per-item, optional) merge onto that popup item's own
   * `className`/`style` — prefer `itemClassName` over `itemStyle.backgroundColor` for colors. */
  /** `description` is popup-only: a second, dimmer line under the label. The trigger still shows
   *  `label` alone, so a two-line option never makes the control itself two lines tall. */
  items: {
    value: Value
    label: ReactNode
    description?: ReactNode
    itemClassName?: string
    itemStyle?: React.CSSProperties
  }[]
  ariaLabel?: string
  /** Trigger text for the "nothing selected" state: a controlled `value` no item matches renders
   *  this instead of an empty trigger. */
  placeholder?: ReactNode
  /** Pick `"stdbtn"` to match a neighboring `.stdbtn`'s height exactly. */
  variant?: "stdbtn" | "favtag-btn"
  /** Whether each popup item reserves a leading column for a checkmark on the selected item. */
  showItemIndicator?: boolean
  style?: React.CSSProperties
  /** Size preset for the trigger *and* popup item text — the popup is a portal-mounted sibling
   * that doesn't inherit the trigger's own `style`. Omit for the default inherited size. */
  size?: keyof typeof SELECT_SIZES
  /** Which edge of the trigger the popup lines up with. Base UI centres it by default, which
   * pushes a wide menu out past both sides of a narrow trigger; `"start"` lines the left edges
   * up, the usual look for a labelled form dropdown. */
  align?: "start" | "center" | "end"
  /** The popup is portalled to `body`, so a Select inside a dialog needs a z-index above that
   * dialog's own (`Z_OVERLAY_ABOVE_LEGACY_MODAL`) or its menu opens behind it. */
  popupZIndex?: number
  /** The popup is at least as wide as the trigger, as a full-width form field's should be. */
  popupMatchesTrigger?: boolean
  /** Let a long label wrap onto several lines instead of truncating with an ellipsis, and give the
   *  popup a fixed width so it actually has room to wrap. For lists whose entries are real content
   *  (chapter titles) rather than short setting names. Only the popup changes: the closed trigger
   *  keeps its own height and shows what it always showed. */
  wrapItems?: boolean
} & Omit<ComponentProps<typeof BaseSelect.Root>, "value" | "onValueChange" | "items" | "children">) {
  const palette = useMenuPalette()
  const sizeStyle = size ? SELECT_SIZES[size] : undefined
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const [autoZIndex, setAutoZIndex] = useState<number | undefined>(undefined)

  // A dropdown portalled from inside a dialog renders *behind* the dialog unless its z-index clears
  // the dialog's own — one caller at a time remembering to pass `popupZIndex` was a bug that kept
  // recurring (sharing, then diagnostics). Detect the overlay here instead: any ancestor marked
  // `data-overlay` (see `Modal`) lifts the popup above it. An explicit `popupZIndex` still wins.
  useLayoutEffect(() => {
    if (popupZIndex !== undefined) return
    const overlay = triggerRef.current?.closest<HTMLElement>("[data-overlay]")
    setAutoZIndex(overlay ? Z_OVERLAY_ABOVE_LEGACY_MODAL : undefined)
  }, [popupZIndex])

  return (
    <BaseSelect.Root items={items} value={value} onValueChange={(v) => onValueChange(v as Value)} {...rootProps}>
      <BaseSelect.Trigger
        ref={triggerRef}
        className={`common-select-trigger ${variant}`}
        aria-label={ariaLabel}
        // The trigger borrows a badge class (`.favtag-btn` / `.stdbtn`), whose own `margin: 4px …`
        // is spacing for a standalone badge; inside a flex/grid row it shifts this control off its
        // neighbours' baseline (a Select beside a plain `.stdbtn` sat 2px low, twice). The row's
        // own gap owns spacing, so a control starts with none — `margin` lives in the stylesheet
        // (`.common-select-trigger`) rather than inline, so a chip row that spaces itself *by*
        // those margins (`#category-container`) can put this control back on its line.
        style={{ display: "inline-flex", alignItems: "center", justifyContent: "space-between", gap: 4, flexShrink: 0, ...sizeStyle, ...style }}
      >
        {/* Render the selected item's own label, not just its value text: a caller that puts a glyph
            in `label` (the diagnostics state filter) otherwise loses it as soon as the popup closes. */}
        <BaseSelect.Value className="common-select-value">
          {(value: Value | null) => {
            const selected = items.find((item) => item.value === value)
            return selected ? selected.label : (placeholder ?? String(value ?? ""))
          }}
        </BaseSelect.Value>
        <BaseSelect.Icon style={{ display: "flex", alignItems: "center" }}>
          <FaCaretDown aria-hidden="true" />
        </BaseSelect.Icon>
      </BaseSelect.Trigger>
      <BaseSelect.Portal>
        <BaseSelect.Positioner
          sideOffset={4}
          align={align}
          alignItemWithTrigger={false}
          className="outline-none"
          style={{ zIndex: popupZIndex ?? autoZIndex ?? Z_OVERLAY_CONTENT }}
        >
          <BaseSelect.Popup
            // text-left resets legacy's body { text-align: center }, which inherits into the portal.
            className={`thin-scrollbar rounded-[.2em] py-[.25em] text-left ${FLOATING_POPUP_TRANSITION_CLASSES}`}
            style={{
              background: palette.bg,
              border: `1px solid ${palette.border}`,
              boxShadow: FLOATING_POPUP_SHADOW,
              color: palette.text,
              transformOrigin: "var(--transform-origin)",
              fontSize: sizeStyle?.fontSize,
              maxHeight: "var(--available-height)",
              // A caller's item label can be arbitrarily long; without a cap the popup grows past
              // the viewport, and on mobile that makes the page itself scroll sideways.
              maxWidth: "min(28rem, calc(100vw - 2rem))",
              // Wrapped items shrink to their longest entry and only wrap once they reach the
              // max width above — a fixed width left short chapter names with a wide empty gutter
              // on the right.
              ...(wrapItems ? { width: "fit-content" } : {}),
              // Base UI sets `--anchor-width` to the trigger's width on the positioner.
              ...(popupMatchesTrigger ? { minWidth: "var(--anchor-width)" } : {}),
              overflowY: "auto",
              overflowX: "hidden",
            }}
          >
            <BaseSelect.List>
              {items.map((item) => (
                <SelectItem
                  key={item.value}
                  value={item.value}
                  showIndicator={showItemIndicator}
                  wrap={wrapItems}
                  className={item.itemClassName}
                  style={item.itemStyle}
                >
                  {item.description ? (
                    <>
                      <span className="block">{item.label}</span>
                      <span className="block text-[0.85em] opacity-70">
                        {item.description}
                      </span>
                    </>
                  ) : (
                    item.label
                  )}
                </SelectItem>
              ))}
            </BaseSelect.List>
          </BaseSelect.Popup>
        </BaseSelect.Positioner>
      </BaseSelect.Portal>
    </BaseSelect.Root>
  )
}

/** `backgroundColor` is routed through the `--select-item-bg` CSS var, not a plain inline style,
 * so it doesn't permanently outrank the `[data-highlighted]` hover-color class rule. */
function SelectItem({
  value,
  showIndicator,
  wrap,
  className,
  style,
  children,
}: {
  value: string
  showIndicator: boolean
  wrap?: boolean
  className?: string
  style?: React.CSSProperties
  children: ReactNode
}) {
  const { backgroundColor, ...restStyle } = style ?? {}
  return (
    <BaseSelect.Item
      value={value}
      style={{ ...restStyle, ...(backgroundColor ? { "--select-item-bg": backgroundColor } : {}) } as React.CSSProperties}
      className={`select-item-highlighted relative box-border w-full cursor-pointer gap-2 select-none bg-[var(--select-item-bg,transparent)] py-[.3em] pe-4 outline-none ${
        wrap ? "items-start whitespace-normal break-words" : "items-center truncate whitespace-nowrap"
      } ${showIndicator ? "grid grid-cols-[1em_1fr] ps-2" : "flex ps-4"} ${className ?? ""}`}
    >
      {showIndicator && (
        <BaseSelect.ItemIndicator className="col-start-1 flex text-xs">
          <FaCheck aria-hidden="true" />
        </BaseSelect.ItemIndicator>
      )}
      <BaseSelect.ItemText
        className={showIndicator ? "col-start-2" : undefined}
        style={wrap ? { whiteSpace: "normal" } : undefined}
      >
        {children}
      </BaseSelect.ItemText>
    </BaseSelect.Item>
  )
}
