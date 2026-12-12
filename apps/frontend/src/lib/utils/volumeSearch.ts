/** Search words for volume `n` of a series, written the way the owned volumes' titles write their
 *  number (`第01巻` → `第04巻`, `Vol.3` → `Vol.4`); just the number when no owned title has one. */
export function volumeQuery(series: string, labels: readonly (string | undefined)[], n: number): string {
  const pattern = labels.find((label) => label !== undefined && /\d+/.test(label))
  if (!pattern) return `${series} ${n}`
  const digits = /\d+/.exec(pattern)?.[0] ?? ""
  return `${series} ${pattern.replace(/\d+/, String(n).padStart(digits.length, "0"))}`
}

/** A search site's address with `{q}` replaced by the encoded words. */
export function searchUrl(template: string, query: string): string {
  return template.split("{q}").join(encodeURIComponent(query))
}

/** Every volume number in the ranges, in order. */
export function volumesIn(ranges: readonly { from: number; to: number }[]): number[] {
  return ranges.flatMap((r) => Array.from({ length: r.to - r.from + 1 }, (_, i) => r.from + i))
}
