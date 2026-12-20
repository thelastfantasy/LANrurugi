import { buildSearchToken } from "@/lib/tagFormat"

import { expandNamespace } from "./namespaceAliases"

/**
 * Suggestion construction for the Library search box's autocomplete.
 *
 * The grammar mirrored here is the backend's own (`crates/lanrurugi-search/src/grammar.rs`): a
 * space or comma separates terms, a leading `-` negates a term, and a `"` — either at the start of
 * a term or right after a `:` — opens a quoted segment that runs to the next unescaped `"`.
 *
 * The one rewrite this module offers is *quoting a span*, which the engine reads as "this exact
 * text, contiguous": on a tag that means the literal tag value, on a title it means the phrase
 * appears somewhere in the title. That only makes sense for a *plain* term — one with no quoted
 * segment and no stray `"` — because the enclosed text has to be exactly the text the engine
 * compares against. Nothing here ever rewrites the input on its own; every candidate is offered as
 * a row the user has to pick.
 */

export type SearchSuggestionKind = "tag" | "title" | "phrase" | "value"

/** A row that rewrites part of the filter — tag completion, a quoted phrase, or one of the values
 *  an enumerated operator takes. */
export interface FilterSuggestion {
  kind: "tag" | "phrase" | "value"
  /** i18n key of what the row means, for a `value` row (`origin:scan` needs saying). */
  hint?: string
  /** Text shown in the dropdown. */
  label: string
  /** What replaces `replaceRange` when this row is picked. */
  insertValue: string
  /** Archive count, when it is known without an extra request. */
  count?: number
  /**
   * Range of the current input this row replaces. Always set: a suggestion that appends instead
   * would leave the fragment it was built from in place (`female:big` + `female:big breasts`).
   */
  replaceRange: { start: number; end: number }
}

/** A row that opens an archive the current input already matches, rather than editing the filter. */
export interface TitleSuggestion {
  kind: "title"
  label: string
  arcid: string
}

export type SearchSuggestion = FilterSuggestion | TitleSuggestion

/** One space/comma-delimited term of a filter, with its offsets in the raw input. */
export interface SearchTerm {
  start: number
  end: number
  /** Raw text, e.g. `female:"big breasts"`, `-tari`, or `tari$`. */
  text: string
  /** No quoted segment and no stray `"` — the term is plain text the engine will glob on. */
  plain: boolean
  negated: boolean
}

export interface TagStatLike {
  namespace: string | null
  text: string
  weight: number
}

/** `ns:value` (value optionally already opened with a quote) at the start of a term. */
const NAMESPACE_PREFIX = /^-?([^:\s"*?]+):"?(.*)$/

/**
 * Namespaces whose value is an *enumerated symbol or comparison* rather than free text, and which
 * `engine.rs` therefore answers ahead of its generic tag lookup: the state operators owned by
 * `attribute_filter` (`is:`, `has:`, `in:`, `size:`), the numeric/date forms
 * (`pages:`/`read:`/`rating:`/`date_added:`), and `progress:` (an alias of `read:`).
 *
 * No phrase candidate is offered for these. Joining `is:reading project` into
 * `is:"reading project"` looks helpful and is not: a reserved namespace answers an unrecognized
 * value with the *empty set* (that is what keeps `is:nonsense` from becoming a tag search), so the
 * row would build a query that can never match — and because picking a row consumes Enter, the
 * symptom a reader sees is "Enter does nothing, and my quotes moved".
 *
 * Deliberately *not* here: `bookmark:`, `stamp:`, `category:` and `phrase:`, whose values are
 * names or phrases that legitimately contain spaces, and every other namespace (tags, `title:`,
 * `filename:`), which is what this module's phrase feature exists for.
 */
const OPERATOR_NAMESPACES = new Set([
  "date_added",
  "timestamp",
  "time",
  "pages",
  "read",
  "progress",
  "rating",
  "size",
  "is",
  "has",
  "in",
  "origin",
])

/** The values of an operator that takes a fixed set of them, offered as rows once its `ns:` is
 *  typed: the engine answers any other value with nothing, so there is nothing to guess. */
const OPERATOR_VALUES: Record<string, readonly { value: string; hint: string }[]> = {
  origin: [
    { value: "upload", hint: "origin.kind.upload" },
    { value: "download", hint: "origin.kind.download" },
    { value: "subscription", hint: "origin.kind.subscription" },
    { value: "share", hint: "origin.kind.share_import" },
    { value: "scan", hint: "origin.kind.scan" },
    { value: "split", hint: "origin.kind.split" },
    { value: "deduplicated", hint: "origin.kind.deduplicated" },
  ],
}

/** Splits a filter into its terms, tracking each one's offsets. */
export function parseSearchTerms(input: string): SearchTerm[] {
  const terms: SearchTerm[] = []
  let i = 0
  while (i < input.length) {
    while (i < input.length && input[i] === " ") i++
    if (i >= input.length) break
    const start = i
    let negated = false
    let plain = true
    let quoted = false
    if (input[i] === "-") {
      negated = true
      i++
    }
    if (input[i] === '"') {
      plain = false
      quoted = true
      i++
    }
    while (i < input.length) {
      const c = input[i]
      if (quoted) {
        if (c === "\\") {
          i += 2
          continue
        }
        if (c === '"') {
          quoted = false
          plain = false
          i++
          // A `$` right after the closing quote is the redundant exact-match suffix, part of no
          // value — consume it so it can't look like trailing literal text.
          if (input[i] === "$") i++
          continue
        }
        i++
        continue
      }
      // Only a space separates; a comma is text (an `origin:` list reads it inside its own value).
      if (c === " ") break
      if (c === ":") {
        i++
        if (input[i] === '"') {
          quoted = true
          plain = false
          i++
        }
        continue
      }
      // A `"` outside a quoted segment is literal to the engine, but it makes the term unusable as
      // a phrase source (`breasts"` matches nothing at all), so the term stops being plain.
      if (c === '"') plain = false
      i++
    }
    terms.push({ start, end: i, text: input.slice(start, i), plain, negated })
  }
  return terms
}

/** Its own namespace, or `null` for a bare (non-namespaced) term. */
function namespaceOf(term: SearchTerm): string | null {
  return NAMESPACE_PREFIX.exec(term.text)?.[1] ?? null
}

/** A term that is plain text within a single namespace-less word run — the only kind that can be
 * joined into a quoted phrase without swallowing a `ns:` prefix or a negation. */
function isPhraseWord(term: SearchTerm): boolean {
  return term.plain && !term.negated && namespaceOf(term) === null
}

/**
 * Quoted-phrase candidates, one per quotable span, each replacing exactly that span:
 *
 * - a run of two or more bare words becomes `"the whole run"`;
 * - a `ns:first` term followed by bare words becomes `ns:"first and the rest"` — the same token as
 *   the whole-run spelling (grammar.rs pins the two forms as identical), and the spelling that
 *   makes a multi-word tag value searchable at all.
 *
 * Every span gets its own row rather than one merged rewrite: `a b female:"c d" e f` is genuinely
 * ambiguous about which part is meant to be the phrase, and only the user knows.
 */
export function phraseSuggestions(input: string): FilterSuggestion[] {
  const terms = parseSearchTerms(input)
  const out: FilterSuggestion[] = []
  let i = 0
  while (i < terms.length) {
    const head = terms[i]
    if (!head.plain || head.negated) {
      i++
      continue
    }
    const namespace = namespaceOf(head)
    if (namespace !== null && OPERATOR_NAMESPACES.has(namespace.toLowerCase())) {
      i++
      continue
    }
    if (namespace !== null) {
      const headValue = NAMESPACE_PREFIX.exec(head.text)?.[2] ?? ""
      let j = i + 1
      while (j < terms.length && isPhraseWord(terms[j])) j++
      if (j > i + 1) {
        const value = [headValue, ...terms.slice(i + 1, j).map((t) => t.text)]
          .join(" ")
          .replace(/\$$/, "")
          .trim()
        if (value !== "") {
          out.push({
            kind: "phrase",
            label: buildSearchToken(namespace, value),
            insertValue: buildSearchToken(namespace, value),
            replaceRange: { start: head.start, end: terms[j - 1].end },
          })
        }
        i = j
        continue
      }
      i++
      continue
    }
    let j = i + 1
    while (j < terms.length && isPhraseWord(terms[j])) j++
    if (j - i >= 2) {
      const phrase = terms
        .slice(i, j)
        .map((t) => t.text)
        .join(" ")
        .replace(/\$$/, "")
      out.push({
        kind: "phrase",
        label: buildSearchToken("", phrase),
        insertValue: buildSearchToken("", phrase),
        replaceRange: { start: head.start, end: terms[j - 1].end },
      })
      i = j
      continue
    }
    i++
  }
  return out
}

/**
 * Tag-value completions for the term the input currently ends on. Namespace-aware when that term
 * is `ns:...` (including the already-opened `ns:"...` form, where matching on the whole fragment
 * used to reduce to matching on the text after the last space), and a plain substring match over
 * `namespace:text` otherwise — the behavior this replaced.
 */
export function tagSuggestions(
  input: string,
  stats: readonly TagStatLike[],
  limit: number,
): FilterSuggestion[] {
  if (input === "" || /\s$/.test(input)) return []
  const valueRows = operatorValueRows(input)
  if (valueRows) return valueRows
  // Nothing to complete after a delimiter, matching the fragment-based behavior this replaced.
  if (/,$/.test(input)) return []
  const terms = parseSearchTerms(input)
  const trailing = terms[terms.length - 1]
  if (!trailing) return []

  // A shorthand (`f:big`) completes within the namespace it stands for, and inserts that namespace.
  const typedNamespace = NAMESPACE_PREFIX.exec(trailing.text)?.[1] ?? null
  const namespace = typedNamespace !== null ? expandNamespace(typedNamespace) : null
  const needle = (
    namespace !== null
      ? (NAMESPACE_PREFIX.exec(trailing.text)?.[2] ?? "")
      : trailing.text.replace(/^-/, "")
  )
    .replace(/\$$/, "")
    .replace(/"$/, "")
    .toLowerCase()

  // The bare words typed just before a bare trailing term (`female pie`): what the tag was meant to
  // be about. Nearest first, at most three.
  const context: SearchTerm[] = []
  if (namespace === null && !trailing.negated) {
    for (let i = terms.length - 2; i >= 0 && context.length < 3; i--) {
      if (!isPhraseWord(terms[i])) break
      context.push(terms[i])
    }
  }

  const matched = stats
    .map((s) => ({
      namespace: s.namespace,
      text: s.text,
      weight: s.weight,
      label: s.namespace ? `${s.namespace}:${s.text}` : s.text,
    }))
    .filter((s) =>
      namespace !== null
        ? (s.namespace ?? "").toLowerCase() === namespace.toLowerCase() &&
          s.text.toLowerCase().includes(needle)
        : s.label.toLowerCase().includes(needle),
    )
    .map((s) => ({ ...s, ...relevance(s, needle, context) }))
    // Relevance first, then how often the tag is used: weight alone put a popular tag that merely
    // contains the fragment (`artist:pierre …` for `female pie`) above the one that was meant.
    .sort((a, b) => b.score - a.score || b.weight - a.weight)
    .slice(0, limit)

  return matched.map((s) => ({
    kind: "tag",
    label: s.label,
    insertValue: `${trailing.negated ? "-" : ""}${buildSearchToken(s.namespace ?? "", s.text)}`,
    count: s.weight,
    // A tag the preceding words led to replaces them too: `female pie` → `female:piercing`, not
    // `female female:piercing`.
    replaceRange: { start: s.consumedFrom ?? trailing.start, end: trailing.end },
  }))
}

/** Rows for an enumerated operator being typed at the end of `input` (`origin:`, `-origin:sc`,
 *  `origin:download,`): the values not yet in its comma list, each completing the whole term. `null`
 *  when the input does not end in such an operator. */
function operatorValueRows(input: string): FilterSuggestion[] | null {
  const match = /(^|[\s(|])(-?)([a-z_]+):([a-z_,]*)$/i.exec(input)
  if (!match) return null
  const namespace = match[3].toLowerCase()
  const values = OPERATOR_VALUES[namespace]
  if (!values) return null
  const parts = match[4].toLowerCase().split(",")
  const typed = parts.pop() ?? ""
  const chosen = parts.filter(Boolean)
  const start = match.index + match[1].length
  return values
    .filter((v) => !chosen.includes(v.value) && v.value.startsWith(typed) && v.value !== typed)
    .map((v) => {
      const text = `${namespace}:${[...chosen, v.value].join(",")}`
      return {
        kind: "value" as const,
        label: text,
        insertValue: `${match[2]}${text}`,
        hint: v.hint,
        replaceRange: { start, end: input.length },
      }
    })
}

/** How well a tag answers the fragment being typed and the bare words before it, and the earliest
 *  of those words the tag accounts for (so picking it replaces them too). */
function relevance(
  tag: { namespace: string | null; text: string },
  needle: string,
  context: readonly SearchTerm[],
): { score: number; consumedFrom: number | null } {
  const text = tag.text.toLowerCase()
  const ns = (tag.namespace ?? "").toLowerCase()
  let score = 0
  if (text.startsWith(needle)) score += 4
  else if (text.split(/[\s_-]+/).some((word) => word.startsWith(needle))) score += 3
  else if (text.includes(needle)) score += 1
  let consumedFrom: number | null = null
  // `context` runs nearest-first; only an unbroken run of matching words is consumed.
  let consuming = true
  for (const term of context) {
    const word = term.text.toLowerCase()
    let matched = false
    if (ns !== "" && ns === word) {
      score += 6
      matched = true
    } else if (ns !== "" && ns.startsWith(word)) {
      score += 4
      matched = true
    } else if (text.includes(word)) {
      score += 2
      matched = true
    }
    if (matched && consuming) consumedFrom = term.start
    else consuming = false
  }
  return { score, consumedFrom }
}

/**
 * Quick-filter tokens the panel offers as one-click chips. All of them are operators the engine
 * answers from archive state (`is:`/`has:`/`in:`), so a chip is a genuine filter, not a shortcut
 * that happens to look like one.
 */
/** A quick-filter chip in the search panel.
 *
 *  Most chips stand for one literal token. The ones whose operator takes a value the *user* supplies
 *  (`bookmark:"<name>"`) instead insert a placeholder and put the caret between the quotes, ready to
 *  type — and stand for any value of that operator, so the chip is on however the name is spelled
 *  and switching it off removes whichever name was there. */
export interface QuickFilter {
  /** The canonical token, and what the chip shows unless {@link QuickFilter.label} says otherwise. */
  token: string
  /** Display text, when the literal token is not what a reader should see (`bookmark:""` reads as a
   *  mistake; `bookmark:"…"` reads as "a name goes here"). */
  label?: string
  /** Set when the chip means "any value of this operator" rather than exactly {@link token}. */
  namespace?: string
  /** Text to insert, when it differs from the token (the placeholder form). */
  insert?: string
  /** Caret offset inside the inserted text; defaults to the end of it. */
  caret?: number
  /** i18n key for the tooltip that explains what the chip matches. Optional so ad-hoc chips in
   *  tests still type-check, but every real chip below carries one. */
  hint?: string
}

/** Quick filters that describe the account's reading progress — guests have none, so these are
 *  not offered to them. */
export function isProgressQuickFilter(token: string): boolean {
  return (
    token === "is:reading" ||
    token === "is:rereading" ||
    token === "is:inprogress" ||
    token === "is:read" ||
    token === "is:unread" ||
    token === "is:completed" ||
    token === "is:incomplete" ||
    token.startsWith("read:")
  )
}

export const QUICK_FILTERS: readonly QuickFilter[] = [
  // `is:` — reading state, in the order a reader moves through it. The hints spell out the exact
  // boundary each token uses, because the neighbouring ones differ by a threshold or by whether a
  // never-opened archive counts (`is:read` vs `is:completed`, `is:unread` vs `is:incomplete`).
  { token: "is:new", hint: "library.quickFilterHintIsNew" },
  { token: "is:reading", hint: "library.quickFilterHintIsReading" },
  { token: "is:rereading", hint: "library.quickFilterHintIsRereading" },
  { token: "is:inprogress", hint: "library.quickFilterHintIsInprogress" },
  { token: "is:read", hint: "library.quickFilterHintIsRead" },
  { token: "is:unread", hint: "library.quickFilterHintIsUnread" },
  { token: "is:completed", hint: "library.quickFilterHintIsCompleted" },
  // The exact-finish counterpart. `is:completed` stops at 85%, so this percentage form is the only
  // chip that means "read to the very last page" — the same thing the stats page counts as finished.
  { token: "read:>=100%", hint: "library.quickFilterHintReadAtLeast100" },
  { token: "is:incomplete", hint: "library.quickFilterHintIsIncomplete" },
  { token: "is:untagged", hint: "library.quickFilterHintIsUntagged" },
  { token: "is:damaged", hint: "library.quickFilterHintIsDamaged" },
  { token: "is:updated", hint: "library.quickFilterHintIsUpdated" },
  // Kind and membership. `is:tankoubon` (the tankoubon rows) and `in:tank` (archives a tankoubon
  // holds) read alike, so each hint says which side of that line it is on.
  { token: "is:archive", hint: "library.quickFilterHintIsArchive" },
  { token: "is:tankoubon", hint: "library.quickFilterHintIsTankoubon" },
  { token: "in:tank", hint: "library.quickFilterHintInTank" },
  // `has:` — associated state.
  { token: "has:patch", hint: "library.quickFilterHintHasPatch" },
  { token: "has:bookmark", hint: "library.quickFilterHintHasBookmark" },
  { token: "has:stamp", hint: "library.quickFilterHintHasStamp" },
  { token: "has:category", hint: "library.quickFilterHintHasCategory" },
  { token: "has:duplicate-pages", hint: "library.quickFilterHintHasDuplicatePages" },
  { token: "has:split-suggestion", hint: "library.quickFilterHintHasSplitSuggestion" },
  { token: "has:chapters", hint: "library.quickFilterHintHasChapters" },
  { token: "has:source", hint: "library.quickFilterHintHasSource" },
  // The one negated chip. "Which archives never got a source tag" is a real maintenance query that
  // nothing else answers, and typing the leading minus by hand is exactly the kind of thing a chip
  // exists to avoid. Negation is a whole-term operator, so it toggles independently of `has:source`.
  { token: "-has:source", hint: "library.quickFilterHintNotHasSource" },
  // How it came into the library: one chip for all six kinds — it types `origin:` and the
  // suggestion list offers them (`OPERATOR_VALUES`), several as a comma list.
  {
    token: "origin:",
    label: "origin:…",
    namespace: "origin",
    caret: 7,
    hint: "library.quickFilterHintOrigin",
  },
  // Size and length.
  { token: "size:>=500M", hint: "library.quickFilterHintSizeOver500M" },
  { token: "pages:>200", hint: "library.quickFilterHintPagesOver200" },
  // Values the reader supplies: the caret lands inside the quotes on insert.
  {
    token: 'bookmark:""',
    label: 'bookmark:"…"',
    namespace: "bookmark",
    caret: 10,
    hint: "library.quickFilterHintBookmarkName",
  },
  {
    token: 'stamp:""',
    label: 'stamp:"…"',
    namespace: "stamp",
    caret: 7,
    hint: "library.quickFilterHintStampText",
  },
  // Both marks at once: the reader remembers the note, not which of the two holds it.
  {
    token: 'mark:""',
    label: 'mark:"…"',
    namespace: "mark",
    caret: 6,
    hint: "library.quickFilterHintMark",
  },
  { token: "rating:<3", hint: "library.quickFilterHintRatingBelow3" },
  { token: "rating:>=4", hint: "library.quickFilterHintRatingAtLeast4" },
  // The two text fields that are *not* plain tag search. Both take a reader-supplied value, so they
  // follow the `bookmark:` chip's placeholder shape rather than carrying a fixed token.
  // No quotes in the inserted token: quoting is a *phrase* operator, and a chip that pre-quotes
  // turns the natural `work:生活 12` (two words, ANDed) into "the exact string 生活 12", which no
  // real title contains. Words are separated by spaces; a phrase is something the user types.
  {
    token: "title:",
    label: "title:…",
    namespace: "title",
    caret: 6,
    hint: "library.quickFilterHintTitleField",
  },
  {
    token: "work:",
    label: "work:…",
    namespace: "work",
    caret: 5,
    hint: "library.quickFilterHintWorkField",
  },
]

/** The chips' tokens as plain strings — what the search bar's Enter-action map needs. */
export const QUICK_FILTER_TOKENS: readonly string[] = QUICK_FILTERS.map((chip) => chip.token)

/** Which date field an "add range" applies to — see {@link buildDateRangeToken}. */
export type DateRangeNamespace = "date_added" | "timestamp" | "time"

/**
 * Builds the filter text for an "added between" range — `date_added:>=2026-01-01
 * date_added:<=2026-03-31` — from the two `YYYY-MM-DD` values a native `<input type="date">`
 * produces. Returns `null` when neither bound is usable, and skips an unusable bound rather than
 * emitting a token that would match nothing; an inverted range is swapped rather than silently
 * returning zero results, since that is what a user who typed the two dates backwards meant.
 *
 * `namespace` selects which date the range means: `date_added` (when this library got the file,
 * the default and the only field legacy had), `timestamp` (when the source posted the work) or
 * `time` (either of the two — the engine unions them per archive).
 */
export function buildDateRangeToken(
  from: string,
  to: string,
  namespace: DateRangeNamespace = "date_added",
): string | null {
  const valid = (value: string) => /^\d{4}-\d{2}-\d{2}$/.test(value)
  const hasFrom = valid(from)
  const hasTo = valid(to)
  if (!hasFrom && !hasTo) return null
  if (hasFrom && hasTo) {
    const [start, end] = from <= to ? [from, to] : [to, from]
    return `${namespace}:>=${start} ${namespace}:<=${end}`
  }
  return hasFrom ? `${namespace}:>=${from}` : `${namespace}:<=${to}`
}

/**
 * Stable React key for a suggestion row (a title row is identified by its archive, everything else
 * by the text it would insert).
 */
export function suggestionKey(suggestion: SearchSuggestion): string {
  return suggestion.kind === "title"
    ? `title:${suggestion.arcid}`
    : `${suggestion.kind}:${suggestion.insertValue}`
}

/**
 * The text Base UI's Autocomplete fills the input with when a row is picked — and therefore also
 * the key the search bar uses to tell "the user typed this" from "a row was picked". Titles use
 * their label because that is what a title row *is*; the pick itself navigates rather than editing
 * the query.
 */
export function suggestionSelectionText(suggestion: SearchSuggestion): string {
  return suggestion.label
}

/** Appends a token to a filter string with exactly one separating space, so a chip clicked after a
 *  half-typed word can't silently fuse into it. */
export function appendToken(filter: string, token: string): string {
  const trimmed = filter.trimEnd()
  return trimmed === "" ? token : `${trimmed} ${token}`
}

/** Splits a filter into its whitespace-separated terms, dropping empties. Quoted values are left
 *  alone: a quoted run is one term however many spaces it contains, which is what makes
 *  {@link hasFilterToken} safe to use for toggling a chip off (unlike a substring test, which would
 *  also match inside `artist:"is:new"`). */
export function filterTerms(filter: string): string[] {
  const terms: string[] = []
  let current = ""
  let quoted = false
  for (const char of filter) {
    if (char === '"') quoted = !quoted
    if (!quoted && /\s/.test(char)) {
      if (current !== "") terms.push(current)
      current = ""
      continue
    }
    current += char
  }
  if (current !== "") terms.push(current)
  return terms
}

/** Whether a chip's token is already part of the query — the chip's own on/off state. Exposed so
 *  the panel's chip cannot disagree with what the search will actually run, and separate from a
 *  loose `includes` so `is:new` is not "present" inside `artist:"is:new"`. */
export function hasFilterToken(filter: string, token: string): boolean {
  return filterTerms(filter).some((term) => term.toLocaleLowerCase() === token.toLocaleLowerCase())
}

/** Removes every occurrence of a token as a whole term. Used when a chip is toggled off; removing
 *  only the first match would leave a query the user cannot turn off, and the result is retrimmed
 *  so no double space is left where the token was. */
export function withoutFilterToken(filter: string, token: string): string {
  return filterTerms(filter)
    .filter((term) => term.toLocaleLowerCase() !== token.toLocaleLowerCase())
    .join(" ")
}

/**
 * Whether a value change reported by Base UI's Autocomplete is a *pick* — a row the user actually
 * chose — rather than its own sync of the input text to a matching item.
 *
 * The distinction is load-bearing: Base UI reports both through `onValueChange`, so without it,
 * typing a query that happens to equal one of your recent searches runs that history row from
 * under the cursor (applying the search and closing the panel mid-word).
 *
 * Compared with the hyphen stripped because Base UI's reason *values* are kebab-case
 * (`node_modules/@base-ui/react/internals/reason-parts.mjs`: `itemPress = 'item-press'`) while its
 * own type union is written with camelCase identifiers — reading the type and comparing against
 * `"itemPress"` compiles, type-checks, and never matches, which silently turned every pick into "the
 * reader typed this" (a picked archive row wrote its own title into the search box).
 */
export function isRowPick(reason: string | undefined): boolean {
  return reason?.replace(/-/g, "").toLowerCase() === "itempress"
}

/** Whether a chip is currently on: any value of its operator counts, so a `bookmark:"村上"` the
 *  user typed by hand lights the same chip as the placeholder was inserted with. */
export function quickFilterActive(filter: string, chip: QuickFilter): boolean {
  if (!chip.namespace) return hasFilterToken(filter, chip.token)
  const prefix = `${chip.namespace.toLocaleLowerCase()}:`
  return filterTerms(filter).some((term) => term.toLocaleLowerCase().startsWith(prefix))
}

/** Removes a chip: the exact token, or — for a value-taking operator — whichever value is there. */
export function withoutQuickFilter(filter: string, chip: QuickFilter): string {
  if (!chip.namespace) return withoutFilterToken(filter, chip.token)
  const prefix = `${chip.namespace.toLocaleLowerCase()}:`
  return filterTerms(filter)
    .filter((term) => !term.toLocaleLowerCase().startsWith(prefix))
    .join(" ")
}

/** A chip's own action: insert when it is absent, remove when it is already there.
 *
 *  `caret` is an offset into the *returned* filter, present only when the inserted text is a
 *  placeholder the reader is expected to fill in (see {@link QuickFilter.caret}) — the caller puts
 *  the input's selection there, which is what makes a `bookmark:` chip typeable straight away. */
export function toggleQuickFilter(
  filter: string,
  chip: QuickFilter,
): { filter: string; caret?: number } {
  if (quickFilterActive(filter, chip)) return { filter: withoutQuickFilter(filter, chip) }
  const inserted = chip.insert ?? chip.token
  const next = appendToken(filter, inserted)
  if (chip.caret === undefined) return { filter: next }
  const fromEnd = inserted.length - chip.caret
  return { filter: next, caret: Math.max(0, next.length - fromEnd) }
}
