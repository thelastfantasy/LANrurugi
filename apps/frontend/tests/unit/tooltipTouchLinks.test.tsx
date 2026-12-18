import { fireEvent, render, screen } from "@testing-library/react"
import { describe, expect, it } from "vitest"

import { Tooltip } from "@/components/common-ui/Display/Tooltip"

function touch(type: "pointerDown" | "pointerUp", el: Element) {
  fireEvent[type](el, { pointerType: "touch", clientX: 10, clientY: 10 })
}

describe("Tooltip opened by touch", () => {
  it("lets a link inside the bubble be followed instead of closing it", () => {
    render(
      <Tooltip label={<a href="https://example.com/g/1">source</a>}>
        <span>row</span>
      </Tooltip>,
    )
    const trigger = screen.getByText("row")
    touch("pointerDown", trigger)
    touch("pointerUp", trigger)
    fireEvent.click(trigger)

    const link = screen.getByText("source")
    touch("pointerDown", link)
    touch("pointerUp", link)
    const followed = fireEvent.click(link)

    // `fireEvent` returns false when a handler called preventDefault.
    expect(followed).toBe(true)
    expect(screen.queryByRole("tooltip")).not.toBeNull()
  })

  it("still closes when the trigger is tapped again", () => {
    render(
      <Tooltip label="details">
        <span>row</span>
      </Tooltip>,
    )
    const trigger = screen.getByText("row")
    touch("pointerDown", trigger)
    touch("pointerUp", trigger)
    fireEvent.click(trigger)
    expect(screen.queryByRole("tooltip")).not.toBeNull()

    touch("pointerDown", trigger)
    touch("pointerUp", trigger)
    expect(screen.queryByRole("tooltip")).toBeNull()
  })
})
