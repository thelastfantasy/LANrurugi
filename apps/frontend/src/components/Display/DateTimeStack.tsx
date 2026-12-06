import { formatDate, formatTime, fromSeconds } from "@/lib/dateFormat"

/** Date and time on their own lines — `toLocaleString()`'s combined string overflowed its grid
 * column at this table's font size; splitting avoids needing the column wide enough for one line. */
export function DateTimeStack({ epochSeconds }: { epochSeconds: number }) {
  const at = fromSeconds(epochSeconds)
  return (
    <>
      {formatDate(at)}
      <br />
      {formatTime(at)}
    </>
  )
}
