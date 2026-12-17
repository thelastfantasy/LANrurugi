import { useTranslation } from "react-i18next"

/** First-paint placeholder for the reader: a page-shaped skeleton plus the two toolbar strips,
 *  shown instead of a full-screen spinner while metadata and page lists load. */
export function ReaderSkeleton() {
  const { t } = useTranslation()
  return (
    <div className="reader-skeleton" role="status" aria-busy="true" aria-label={t("common.loading")}>
      <div className="reader-skeleton-bar" aria-hidden="true">
        <span className="skeleton-bar" />
        <span className="skeleton-bar" />
        <span className="skeleton-bar" />
      </div>
      <div className="reader-skeleton-page" aria-hidden="true">
        <span className="skeleton-bar reader-skeleton-page-bar" />
      </div>
      <div className="reader-skeleton-bar" aria-hidden="true">
        <span className="skeleton-bar" />
        <span className="skeleton-bar" />
        <span className="skeleton-bar" />
      </div>
    </div>
  )
}
