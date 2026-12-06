import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { fireEvent, render, screen } from "@testing-library/react"
import i18n from "i18next"
import { initReactI18next } from "react-i18next"
import { beforeAll, describe, expect, it, vi } from "vitest"

import { TagInput } from "@/components/Form/TagInput"
import en from "@/i18n/locales/en.json"
import { TagsTable } from "@/pages/Reader/ArchiveOverviewOverlay/TagsTable"

beforeAll(async () => {
  await i18n.use(initReactI18next).init({ lng: "en", resources: { en: { translation: en } } })
})

const suggestions = ["female:big breasts", "female:big ass", "male:shotacon"]

describe("TagInput suggestion keys", () => {
  function setup() {
    const onChange = vi.fn()
    render(
      <QueryClientProvider client={new QueryClient()}>
        <TagInput value="" onChange={onChange} suggestions={suggestions} />
      </QueryClientProvider>,
    )
    return { onChange, input: screen.getByRole("combobox") }
  }

  it("commits the arrow-key selection instead of the typed fragment", () => {
    const { onChange, input } = setup()
    fireEvent.change(input, { target: { value: "female:big" } })
    fireEvent.keyDown(input, { key: "ArrowDown" })
    fireEvent.keyDown(input, { key: "Enter" })
    expect(onChange).toHaveBeenCalledWith("female:big breasts")
  })

  it("walks down and back up, wrapping at both ends", () => {
    const { onChange, input } = setup()
    fireEvent.change(input, { target: { value: "female:big" } })
    fireEvent.keyDown(input, { key: "ArrowUp" })
    fireEvent.keyDown(input, { key: "Enter" })
    expect(onChange).toHaveBeenCalledWith("female:big ass")
  })

  it("still commits what was typed when nothing is highlighted", () => {
    const { onChange, input } = setup()
    fireEvent.change(input, { target: { value: "female:new thing" } })
    fireEvent.keyDown(input, { key: "Enter" })
    expect(onChange).toHaveBeenCalledWith("female:new thing")
  })

  it("closes the list on Escape without adding anything", () => {
    const { onChange, input } = setup()
    fireEvent.change(input, { target: { value: "female:big" } })
    fireEvent.keyDown(input, { key: "Escape" })
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument()
    expect(onChange).not.toHaveBeenCalled()
  })
})

describe("TagsTable quick add", () => {
  function setup() {
    const onAddTag = vi.fn()
    render(
      <QueryClientProvider client={new QueryClient()}>
        <TagsTable tags="female:big breasts, artist:kaze no koe" canEdit suggestions={suggestions} onAddTag={onAddTag} />
      </QueryClientProvider>,
    )
    fireEvent.click(screen.getByRole("button", { name: "Add Female tag" }))
    return { onAddTag, input: screen.getByRole("combobox", { name: "Add Female tag" }) }
  }

  it("shows no list until something is typed", () => {
    setup()
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument()
  })

  it("offers only this row's namespace, minus what it already has", () => {
    const { input } = setup()
    fireEvent.change(input, { target: { value: "big" } })
    const options = screen.getAllByRole("option").map((o) => o.textContent)
    expect(options).toEqual(["big ass"])
  })

  it("adds the highlighted value under this row's namespace", () => {
    const { onAddTag, input } = setup()
    fireEvent.change(input, { target: { value: "big" } })
    fireEvent.keyDown(input, { key: "ArrowDown" })
    fireEvent.keyDown(input, { key: "Enter" })
    expect(onAddTag).toHaveBeenCalledWith("female:big ass")
  })

  it("adds a typed value the library has never seen", () => {
    const { onAddTag, input } = setup()
    fireEvent.change(input, { target: { value: "new thing" } })
    fireEvent.keyDown(input, { key: "Enter" })
    expect(onAddTag).toHaveBeenCalledWith("female:new thing")
  })

  it("gives guests no + at all", () => {
    render(
      <QueryClientProvider client={new QueryClient()}>
        <TagsTable tags="female:big breasts" canEdit={false} suggestions={suggestions} />
      </QueryClientProvider>,
    )
    expect(screen.queryByRole("button", { name: "Add Female tag" })).not.toBeInTheDocument()
  })
})
