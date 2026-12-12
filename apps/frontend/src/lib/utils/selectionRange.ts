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
