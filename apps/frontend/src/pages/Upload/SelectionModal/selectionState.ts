import type { HandoffSelection } from "@/api/types"

/** Chosen source per item key; `null` = not ticked. */
export type Choices = Record<string, string | null>

type Item = HandoffSelection["items"][number]

/** The best source this item can go through: the first usable one, in the user's order. */
export function bestSource(selection: HandoffSelection, item: Item): string | null {
  for (const source of selection.sources) {
    if (source.status === "ready" && item.sources[source.id]) return source.id
  }
  return null
}

/** What the dialog starts with: the server's suggestion for every item. */
export function initialChoices(selection: HandoffSelection): Choices {
  return Object.fromEntries(selection.items.map((item) => [item.key, item.suggested]))
}

/** "Only what's missing": every item not in the library or already queued and not a re-upload, best
 *  source each. */
export function chooseMissing(selection: HandoffSelection): Choices {
  return Object.fromEntries(
    selection.items.map((item) => [
      item.key,
      item.owned || item.queued || item.variant ? null : bestSource(selection, item),
    ]),
  )
}

/** "Everything": every item that some usable source has, re-uploads aside. */
export function chooseAll(selection: HandoffSelection): Choices {
  return Object.fromEntries(
    selection.items.map((item) => [item.key, item.variant ? null : bestSource(selection, item)]),
  )
}

/** "Select none": nothing ticked. */
export function chooseNone(selection: HandoffSelection): Choices {
  return Object.fromEntries(selection.items.map((item) => [item.key, null]))
}

/** "Refill by priority": the ticked items keep their tick and get the best source again. */
export function refillByPriority(selection: HandoffSelection, choices: Choices): Choices {
  return Object.fromEntries(
    selection.items.map((item) => [
      item.key,
      choices[item.key] == null ? null : bestSource(selection, item),
    ]),
  )
}

/** How many items are ticked and their size, where every one of them reports it. */
export function summarize(
  selection: HandoffSelection,
  choices: Choices,
): { count: number; bytes: number | null } {
  let count = 0
  let bytes: number | null = 0
  for (const item of selection.items) {
    const source = choices[item.key]
    if (source == null) continue
    count++
    const size = item.sources[source]?.size
    bytes = bytes === null || size == null ? null : bytes + size
  }
  return { count, bytes: count === 0 ? 0 : bytes }
}

/** The request body's `choices`. */
export function toRequest(choices: Choices): { item: string; source: string }[] {
  return Object.entries(choices)
    .filter((entry): entry is [string, string] => entry[1] != null)
    .map(([item, source]) => ({ item, source }))
}
