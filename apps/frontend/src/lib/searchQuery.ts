/** Brackets that travel with a pasted title (`[circle] Title【DL版】`). At the edge of a term they
 *  only get in the way; inside a term or inside quotes they are text. Kept in step with the
 *  server's `grammar.rs::normalize`. */
const EDGE_BRACKETS = new Set([..."[]<>【】（）「」『』〈〉《》"])
const DOUBLE_QUOTES = new Set(['"', "“", "”", "„", "‟", "＂"])
/** Single quotes delimit a value only after these namespaces, as on the server: an apostrophe in a
 *  tag (`girl's`) is text. */
const SINGLE_QUOTED_FIELDS = ["stamp", "bookmark", "mark", "title", "filename", "work"]
const SINGLE_QUOTE_CLOSE: Record<string, string[]> = {
  "'": ["'"],
  "‘": ["’", "'"],
  "＇": ["＇"],
}
const OPEN = new Set(["(", "{"])
const CLOSE = new Set([")", "}"])

/** Decorative symbols (`★`, `♡`, `♪`, emoji — Unicode's "other symbol" class) search for nothing,
 *  so like the server this treats them as a space: `恋★愛` is `恋 愛`, which still finds the title
 *  written with the star. */
const DECORATIVE = /\p{So}/u

function isSeparator(c: string): boolean {
  return /\s/.test(c) || DECORATIVE.test(c)
}

/** Which characters sit inside quotes (the quote characters themselves included), where nothing is
 *  structure and nothing is cleaned. */
function quotedMask(chars: string[]): boolean[] {
  const mask = chars.map(() => false)
  let term = ""
  for (let i = 0; i < chars.length; i++) {
    const c = chars[i]
    const singleClose = SINGLE_QUOTE_CLOSE[c]
    const field = term.replace(/^-/, "").toLowerCase()
    const close = DOUBLE_QUOTES.has(c)
      ? [...DOUBLE_QUOTES]
      : singleClose && SINGLE_QUOTED_FIELDS.some((f) => field === `${f}:`)
        ? singleClose
        : null
    if (close) {
      mask[i] = true
      for (i++; i < chars.length; i++) {
        mask[i] = true
        if (chars[i] === "\\" && i + 1 < chars.length) mask[++i] = true
        else if (close.includes(chars[i])) break
      }
      term += "\0"
      continue
    }
    term = isSeparator(c) || c === "|" || OPEN.has(c) || CLOSE.has(c) ? "" : term + c
  }
  return mask
}

/** Indexes of the `(`/`{`/`)`/`}` outside quotes that have no partner. The server reads them as
 *  grouping, and a lone one is what a pasted slice of a title brings along (`フエタキシ)]`). */
function unmatchedGroupChars(chars: string[], quoted: boolean[]): Set<number> {
  const unmatched = new Set<number>()
  const open: number[] = []
  chars.forEach((c, i) => {
    if (quoted[i]) return
    if (OPEN.has(c)) open.push(i)
    else if (CLOSE.has(c)) {
      if (open.length > 0) open.pop()
      else unmatched.add(i)
    }
  })
  for (const i of open) unmatched.add(i)
  return unmatched
}

/** Strips edge brackets from one term, leaving a leading `-` and every quoted character alone. */
function cleanTerm(chars: string[], quoted: boolean[]): string {
  let start = chars[0] === "-" ? 1 : 0
  const negated = start === 1
  let end = chars.length
  while (start < end && !quoted[start] && EDGE_BRACKETS.has(chars[start])) start++
  while (end > start && !quoted[end - 1] && EDGE_BRACKETS.has(chars[end - 1])) end--
  const body = chars.slice(start, end).join("")
  return body ? (negated ? "-" : "") + body : ""
}

/**
 * What the search box keeps of a query: the text the server acts on, so the box, the URL and the
 * history never show symbols that do nothing. Drops brackets at the edges of terms and grouping
 * characters without a partner, turns decorative symbols into spaces, collapses runs of spaces
 * and trims. Quoted text, paired
 * parentheses, `|`, commas and a leading `-` stay as they are.
 */
export function cleanSearchQuery(query: string): string {
  // A trailing `\` escapes nothing (usually a slip next to Enter); the server ignores it too.
  const chars = [...query.replace(/[\s\\]+$/, "")]
  const quoted = quotedMask(chars)
  const unmatched = unmatchedGroupChars(chars, quoted)
  let out = ""
  let term: string[] = []
  let termQuoted: boolean[] = []
  const flush = () => {
    out += cleanTerm(term, termQuoted)
    term = []
    termQuoted = []
  }
  chars.forEach((c, i) => {
    if (quoted[i]) {
      term.push(c)
      termQuoted.push(true)
      return
    }
    if (unmatched.has(i)) return
    if (isSeparator(c)) {
      flush()
      out += " "
    } else if (c === "|" || OPEN.has(c) || CLOSE.has(c)) {
      flush()
      out += c
    } else {
      term.push(c)
      termQuoted.push(false)
    }
  })
  flush()
  return out.replace(/ {2,}/g, " ").trim()
}

/**
 * Whether a query asks about reading progress (`is:completed`, `is:reading`, `read:…`,
 * `progress:…`). The server ignores "hide completed" for such a search; keep this in step with
 * `asks_about_progress` in `crates/lanrurugi-search/src/engine.rs`.
 */
export function asksAboutProgress(query: string): boolean {
  return query
    .split(/\s+/)
    .filter((term) => !term.startsWith('"'))
    .map((term) => term.replace(/^[()-]+|[()-]+$/g, ""))
    .some((term) => {
      const colon = term.indexOf(":")
      if (colon < 0) return false
      const namespace = term.slice(0, colon).toLowerCase()
      const value = term.slice(colon + 1).toLowerCase()
      return (
        namespace === "read" ||
        namespace === "progress" ||
        (namespace === "is" && ["completed", "incomplete", "reading", "rereading", "inprogress", "read", "unread"].includes(value))
      )
    })
}
