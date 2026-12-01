/** E-Hentai's own namespace shorthands, plus `s:` for `source:`. The same fixed table the search
 *  parser expands (`lanrurugi-search` `grammar::NAMESPACE_ALIASES`); the search help lists it. */
export const NAMESPACE_ALIASES: readonly (readonly [string, string])[] = [
  ["f", "female"],
  ["m", "male"],
  ["x", "mixed"],
  ["o", "other"],
  ["a", "artist"],
  ["g", "group"],
  ["c", "character"],
  ["p", "parody"],
  ["l", "language"],
  ["cos", "cosplayer"],
  ["s", "source"],
]

const BY_ALIAS = new Map(NAMESPACE_ALIASES)

/** The full namespace for a shorthand (`f` → `female`), or the namespace itself. */
export function expandNamespace(namespace: string): string {
  return BY_ALIAS.get(namespace.toLowerCase()) ?? namespace
}

/** `f:big breasts` → `female:big breasts`; anything without a shorthand namespace is unchanged. */
export function expandNamespaceAlias(tag: string): string {
  const colon = tag.indexOf(":")
  if (colon <= 0) return tag
  const full = BY_ALIAS.get(tag.slice(0, colon).toLowerCase())
  return full ? `${full}${tag.slice(colon)}` : tag
}
