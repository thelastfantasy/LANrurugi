import { type ReactNode, useEffect, useId, useRef, useState } from "react"

/** A table row that opens a details row under it. The first cell is the toggle; `cells` follow it,
 *  and `details` renders only while open, so whatever it loads waits until someone asks for it.
 *  The whole row toggles on click; links and buttons inside it keep their own. Put it in a
 *  container marked `data-accordion-scroll` (the one that scrolls sideways) so the details fit it. */
export function AccordionRow({
  cells,
  details,
  expandLabel,
  defaultOpen = false,
}: {
  cells: ReactNode
  details: () => ReactNode
  /** The toggle's accessible name, e.g. the item's title. */
  expandLabel: string
  defaultOpen?: boolean
}) {
  const [open, setOpen] = useState(defaultOpen)
  const detailsId = useId()
  const detailsRef = useRef<HTMLDivElement>(null)
  // The details take the table's visible width, not the (possibly much wider) table's: inside a
  // sideways-scrolling table they would otherwise run past its edge.
  const [visibleWidth, setVisibleWidth] = useState<number | null>(null)
  useEffect(() => {
    const frame = open ? detailsRef.current?.closest<HTMLElement>("[data-accordion-scroll]") : null
    if (!frame) return
    const measure = () => setVisibleWidth(frame.clientWidth)
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(frame)
    return () => observer.disconnect()
  }, [open])
  return (
    <>
      <tr
        className="accordion-row"
        style={{ cursor: "pointer" }}
        onClick={(e) => {
          // Buttons handle their own click (the toggle included: toggling here too would undo it).
          if ((e.target as HTMLElement).closest("a, button, input")) return
          setOpen((v) => !v)
        }}
      >
        {/* No left padding: the arrow lines up with the heading above the table. */}
        <td style={{ width: 1, padding: "2px 4px 2px 0", verticalAlign: "middle", textAlign: "left" }}>
          <button
            type="button"
            className="accordion-toggle"
            aria-expanded={open}
            aria-controls={detailsId}
            aria-label={expandLabel}
            style={{ display: "inline-flex", alignItems: "center", background: "none", border: 0, padding: 0, margin: 0, cursor: "pointer", color: "inherit", fontSize: "0.85em", lineHeight: 1, verticalAlign: "middle" }}
            onClick={() => setOpen((v) => !v)}
          >
            <i
              className="fa fa-chevron-right"
              aria-hidden="true"
              style={{ transition: "transform 0.15s", transform: open ? "rotate(90deg)" : undefined }}
            />
          </button>
        </td>
        {cells}
      </tr>
      {open && (
        <tr id={detailsId}>
          <td style={{ padding: 0 }} />
          <td colSpan={1000} style={{ padding: "4px 8px 12px", whiteSpace: "normal" }}>
            {/* Pinned to the visible left edge when the table scrolls sideways. */}
            <div
              ref={detailsRef}
              style={{
                position: "sticky",
                left: 0,
                width: visibleWidth === null ? undefined : Math.max(0, visibleWidth - 40),
                maxWidth: 760,
              }}
            >
              {details()}
            </div>
          </td>
        </tr>
      )}
    </>
  )
}
