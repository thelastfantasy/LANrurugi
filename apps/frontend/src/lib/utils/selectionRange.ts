/** Shift-click: every id between `anchor` and `target` (inclusive, in `order`) takes the state the
 *  target is about to get — selected if it was not, deselected if it was. Without a usable anchor
 *  (none yet, the same row, or not on this page) it is a plain toggle of `target`. */
export function selectRange(
  selected: readonly string[],
  order: readonly string[],
  anchor: string | null,
  target: string,
): string[] {
  const from = anchor === null ? -1 : order.indexOf(anchor)
  const to = order.indexOf(target)
  if (from < 0 || to < 0 || from === to) {
    return selected.includes(target) ? selected.filter((id) => id !== target) : [...selected, target]
  }
  const range = order.slice(Math.min(from, to), Math.max(from, to) + 1)
  if (selected.includes(target)) {
    const drop = new Set(range)
    return selected.filter((id) => !drop.has(id))
  }
  const have = new Set(selected)
  return [...selected, ...range.filter((id) => !have.has(id))]
}

/** Inverts the selection of the ids in `page`; ids selected on other pages stay selected. */
export function invertPage(selected: readonly string[], page: readonly string[]): string[] {
  const onPage = new Set(page)
  const have = new Set(selected)
  return [...selected.filter((id) => !onPage.has(id)), ...page.filter((id) => !have.has(id))]
}

/**
 * `next` with the ids it adds to `prev` placed by their place in the search results (`rank`, lower
 * first) rather than appended in the order they were ticked; what `prev` already held keeps its
 * order, so a hand-arranged selection stays arranged. An id with no known place goes last.
 */
export function placeByRank(prev: readonly string[], next: readonly string[], rank: ReadonlyMap<string, number>): string[] {
  const had = new Set(prev)
  const placed = next.filter((id) => had.has(id))
  const added = next.filter((id) => !had.has(id))
  const at = (id: string) => rank.get(id) ?? Number.POSITIVE_INFINITY
  for (const id of [...added].sort((a, b) => at(a) - at(b))) {
    const before = placed.findIndex((other) => at(other) > at(id))
    if (before === -1 || at(id) === Number.POSITIVE_INFINITY) placed.push(id)
    else placed.splice(before, 0, id)
  }
  return placed
}

/** `next`'s additions appended after what `prev` already held, in their search order. Used once the
 *  list has been arranged by hand: a later pick must not be spliced into the middle of it. */
export function appendByRank(prev: readonly string[], next: readonly string[], rank: ReadonlyMap<string, number>): string[] {
  const kept = new Set(next)
  const had = new Set(prev)
  const at = (id: string) => rank.get(id) ?? Number.POSITIVE_INFINITY
  const added = next.filter((id) => !had.has(id)).sort((a, b) => at(a) - at(b))
  return [...prev.filter((id) => kept.has(id)), ...added]
}
