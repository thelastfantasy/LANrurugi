import { useTranslation } from "react-i18next"

/** A text box narrowing a list of groups to those with a member whose title contains the text, with
 *  a clear button and a "matched / total" count. Used by the AI tankoubon drawer and the duplicates
 *  page; the caller does the filtering. */
export function MemberTitleFilter({
  value,
  onChange,
  matched,
  total,
}: {
  value: string
  onChange: (value: string) => void
  matched: number
  total: number
}) {
  const { t } = useTranslation()
  return (
    <div className="ai-grouping-filter">
      <i className="fa fa-magnifying-glass" aria-hidden="true" />
      <input
        className="stdinput"
        value={value}
        placeholder={t("library.aiGroupingSearchPlaceholder") ?? undefined}
        aria-label={t("library.aiGroupingSearchPlaceholder") ?? undefined}
        onChange={(e) => onChange(e.target.value)}
      />
      {value !== "" && (
        <button
          type="button"
          className="stdbtn"
          title={t("library.aiGroupingSearchClear") ?? undefined}
          aria-label={t("library.aiGroupingSearchClear") ?? undefined}
          onClick={() => onChange("")}
        >
          <i className="fa fa-xmark" aria-hidden="true"></i>
        </button>
      )}
      <span className="ai-grouping-filter-count">
        {t("library.aiGroupingSearchMatched", { matched, total })}
      </span>
    </div>
  )
}
