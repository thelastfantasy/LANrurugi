import { useState } from "react"

/**
 * A field that starts from server data and becomes local once edited.
 *
 * A refetch that changes the server value is reflected automatically while the field has not
 * been touched; local edits survive background refetches (batch operations in another tab).
 */
export function useDraftField<T>(server: T) {
  const [draft, setDraft] = useState<{ value: T } | null>(null)
  const value = draft === null ? server : draft.value
  const setValue = (next: T | ((previous: T) => T)) => {
    setDraft((previous) => {
      const current = previous === null ? server : previous.value
      const resolved = typeof next === "function" ? (next as (previous: T) => T)(current) : next
      return { value: resolved }
    })
  }
  const reset = () => setDraft(null)
  return [value, setValue, reset] as const
}
