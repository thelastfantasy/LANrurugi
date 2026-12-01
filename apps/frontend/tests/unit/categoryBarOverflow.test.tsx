import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { fireEvent, render, screen } from "@testing-library/react"
import i18n from "i18next"
import { initReactI18next } from "react-i18next"
import { beforeAll, describe, expect, it, vi } from "vitest"

import type { CategoryMetadata } from "@/api/types"
import en from "@/i18n/locales/en.json"
import { CategoryBar } from "@/pages/Library/CategoryBar"

beforeAll(async () => {
  await i18n.use(initReactI18next).init({ lng: "en", resources: { en: { translation: en } } })
})

/** `CATEGORY_BUTTON_CAP` is 10: the 11th and 12th categories land in the overflow menu. */
const categories: CategoryMetadata[] = Array.from({ length: 12 }, (_, i) => ({
  id: `c${i + 1}`,
  name: `Cat${i + 1}`,
  pinned: 0,
  visible_to_guest: 1,
  search: null,
  archives: [],
}))

function renderBar(selectedCategory: string) {
  const onToggleCategory = vi.fn()
  render(
    <QueryClientProvider client={new QueryClient()}>
      <CategoryBar
        selectedCategory={selectedCategory}
        sortedCategories={categories}
        hasTankoubons={false}
        onToggleCategory={onToggleCategory}
      />
    </QueryClientProvider>,
  )
  return onToggleCategory
}

describe("CategoryBar overflow", () => {
  it("shows an overflow category that is filtering, as a toggled chip that clears it", () => {
    const onToggle = renderBar("c11")

    const chip = screen.getByRole("button", { name: /Cat11/ })
    expect(chip).toHaveClass("toggled")
    fireEvent.click(chip)
    expect(onToggle).toHaveBeenCalledWith("c11")
  })

  it("keeps the menu's own trigger neutral while an overflow category filters", () => {
    renderBar("c11")

    expect(screen.getByRole("combobox", { name: "More categories…" })).toBeInTheDocument()
  })

  it("does not add a chip for a category that already has its own button", () => {
    renderBar("c1")

    expect(screen.getByRole("button", { name: "Cat1" })).toHaveClass("toggled")
    expect(screen.queryByRole("button", { name: /Cat1 x/ })).not.toBeInTheDocument()
  })

  it("still filters when picking a category from the menu", async () => {
    const onToggle = renderBar("")

    fireEvent.click(screen.getByRole("combobox", { name: "More categories…" }))
    const option = await screen.findByRole("option", { name: "Cat12" })
    // Base UI's item only commits on a press it saw begin (`pointerdown`); a bare `click` is ignored.
    fireEvent.pointerDown(option, { pointerType: "mouse", button: 0, isPrimary: true })
    fireEvent.click(option)
    expect(onToggle).toHaveBeenCalledWith("c12")
  })
})
