import { act, fireEvent, render, screen } from "@testing-library/react"
import { afterEach, describe, expect, it, vi } from "vitest"

import { Tooltip } from "@/components/common-ui/Display/Tooltip"

/** A queue row's finished item is a link wrapped in `TooltipIfPresent`. On a phone the tap used to
 * synthesize `mouseover`, open the metadata bubble over the row, and the link never opened. */
function Subject({ onFollow }: { onFollow: () => void }) {
  return (
    <Tooltip label={<span>preview tags</span>} wrapperStyle={{ flex: "1 1 auto" }}>
      <a
        href="#/reader/x"
        onClick={(event) => {
          event.preventDefault()
          onFollow()
        }}
      >
        finished item
      </a>
    </Tooltip>
  )
}

function touchPointer(element: Element, type: "pointerDown" | "pointerUp") {
  fireEvent[type](element, { pointerType: "touch", clientX: 10, clientY: 10 })
}

afterEach(() => {
  vi.useRealTimers()
})

describe("Tooltip on a touch screen", () => {
  it("does not open on a tap and lets the tap follow the link", () => {
    const onFollow = vi.fn()
    render(<Subject onFollow={onFollow} />)
    const link = screen.getByText("finished item")

    touchPointer(link, "pointerDown")
    touchPointer(link, "pointerUp")
    // What the browser fires next, which used to be enough to open the bubble.
    fireEvent.mouseOver(link)
    expect(screen.queryByText("preview tags")).not.toBeInTheDocument()

    fireEvent.click(link)
    expect(onFollow).toHaveBeenCalledTimes(1)
  })

  it("opens after a long press and swallows the click that ends it", () => {
    vi.useFakeTimers()
    const onFollow = vi.fn()
    render(<Subject onFollow={onFollow} />)
    const link = screen.getByText("finished item")

    touchPointer(link, "pointerDown")
    act(() => {
      vi.advanceTimersByTime(600)
    })
    expect(screen.getByText("preview tags")).toBeInTheDocument()

    touchPointer(link, "pointerUp")
    fireEvent.click(link)
    expect(onFollow).not.toHaveBeenCalled()
  })

  it("still opens on hover for a mouse", () => {
    render(<Subject onFollow={vi.fn()} />)
    const link = screen.getByText("finished item")

    fireEvent.pointerDown(link, { pointerType: "mouse" })
    fireEvent.mouseOver(link)
    expect(screen.getByText("preview tags")).toBeInTheDocument()
  })

  it("opens on a plain tap when the trigger has no action of its own", () => {
    render(
      <Tooltip label={<span>help text</span>}>
        <i data-testid="help-icon" style={{ cursor: "help" }} />
      </Tooltip>,
    )
    const icon = screen.getByTestId("help-icon")

    touchPointer(icon, "pointerDown")
    expect(screen.getByText("help text")).toBeInTheDocument()
  })

  it("stays open while the finger that lands on the row scrolls the page", () => {
    vi.useFakeTimers()
    render(<Subject onFollow={vi.fn()} />)
    const link = screen.getByText("finished item")
    touchPointer(link, "pointerDown")
    act(() => {
      vi.advanceTimersByTime(600)
    })
    touchPointer(link, "pointerUp")
    fireEvent.pointerLeave(link, { pointerType: "touch" })

    // A second finger-down on the row that turns into a scroll: the browser cancels the pointer
    // and reports it leaving the trigger.
    fireEvent.pointerDown(link, { pointerType: "touch", clientX: 10, clientY: 10 })
    fireEvent.pointerMove(link, { pointerType: "touch", clientX: 10, clientY: 80 })
    fireEvent.pointerCancel(link, { pointerType: "touch" })
    fireEvent.pointerLeave(link, { pointerType: "touch" })
    act(() => {
      vi.advanceTimersByTime(1000)
    })
    expect(screen.getByText("preview tags")).toBeInTheDocument()

    // A plain tap on the row still closes it.
    touchPointer(link, "pointerDown")
    touchPointer(link, "pointerUp")
    expect(screen.queryByText("preview tags")).not.toBeInTheDocument()
  })

  it("lets a tooltip nested inside another open on a tap without the outer one taking it", () => {
    render(
      <Tooltip label={<span>row tags</span>}>
        <span data-testid="row">
          <Tooltip label={<span>time breakdown</span>}>
            <span data-testid="elapsed">took 0:19</span>
          </Tooltip>
        </span>
      </Tooltip>,
    )
    touchPointer(screen.getByTestId("elapsed"), "pointerDown")
    expect(screen.getByText("time breakdown")).toBeInTheDocument()
    expect(screen.queryByText("row tags")).not.toBeInTheDocument()
  })

  it("keeps the long press for a trigger that only shows a pointer cursor", () => {
    render(
      <Tooltip label={<span>row details</span>}>
        <span data-testid="clickable" style={{ cursor: "pointer" }} onClick={vi.fn()} />
      </Tooltip>,
    )

    touchPointer(screen.getByTestId("clickable"), "pointerDown")
    expect(screen.queryByText("row details")).not.toBeInTheDocument()
  })
})
