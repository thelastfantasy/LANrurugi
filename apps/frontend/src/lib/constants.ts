export const PAGE_SIZE = 100

export const NEW_ONLY = "NEW_ONLY"

export const UNTAGGED_ONLY = "UNTAGGED_ONLY"

export const TANKOUBON_ONLY = "TANKOUBON_ONLY"

/** The "no category open" state of the library — the category selection a clean home page has.
 *  It is not an archive filter: `c=UNCATEGORIZED_ONLY` returns the same result set as no `c` at
 *  all. Saved searches can pin it to land on that state explicitly. */
export const UNCATEGORIZED_ONLY = "UNCATEGORIZED_ONLY"

/** Quick filters that are really search-syntax atoms — `has:source` has no boolean Redis parameter
 *  of its own the way `untaggedonly` does, so these two only shape the filter text. */
export const SOURCE_ONLY = "SOURCE_ONLY"

export const NO_SOURCE_ONLY = "NO_SOURCE_ONLY"

/** Archives whose duplicate-page check found groups that have not been removed yet. */
export const DUPLICATE_ONLY = "DUPLICATE_ONLY"

export const CATEGORY_BUTTON_CAP = 10
