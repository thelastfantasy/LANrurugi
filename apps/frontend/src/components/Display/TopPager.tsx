/** "‹ 3 / 12 ›" above a set of cards (the AI tankoubon drawer, 039's selection dialog); it stays
 * put while the cards change beneath it. One row, always: with a few hundred pages
 * `space-between` wrapped the counter onto a second line. */
export function TopPager({
  page,
  total,
  onPrev,
  onNext,
}: {
  page: number
  total: number
  onPrev: () => void
  onNext: () => void
}) {
  return (
    <div
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        gap: 8,
        flexWrap: "nowrap",
      }}
    >
      <button
        type="button"
        className="stdbtn"
        disabled={page === 0}
        onClick={onPrev}
        style={{ minWidth: 28, flexShrink: 0, visibility: page === 0 ? "hidden" : undefined }}
      >
        <i className="fa fa-chevron-left" aria-hidden="true"></i>
      </button>
      <span
        style={{
          fontSize: 12,
          opacity: 0.6,
          whiteSpace: "nowrap",
          fontVariantNumeric: "tabular-nums",
        }}
      >
        {page + 1} / {total}
      </span>
      <button
        type="button"
        className="stdbtn"
        disabled={page === total - 1}
        onClick={onNext}
        style={{ minWidth: 28, flexShrink: 0, visibility: page === total - 1 ? "hidden" : undefined }}
      >
        <i className="fa fa-chevron-right" aria-hidden="true"></i>
      </button>
    </div>
  )
}
