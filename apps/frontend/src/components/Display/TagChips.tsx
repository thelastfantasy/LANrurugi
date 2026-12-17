import { Link } from "react-router-dom"

import { BARE_TAG_NAMESPACE, buildSearchToken, displayNamespace } from "@/lib/tagFormat"

/** Search URL for a stored tag, matching the tag tool's own search-link format. */
export function tagSearchPath(tag: string): string {
  const colon = tag.indexOf(":")
  const token =
    colon > 0
      ? buildSearchToken(tag.slice(0, colon), tag.slice(colon + 1).replace(/^"|"$/g, ""))
      : tag
  return `/?q=${encodeURIComponent(token)}`
}

export function TagChip({
  tag,
  value,
  manual,
  title,
  className,
}: {
  tag: string
  /** Displayed value without its namespace; defaults to the tag value. */
  value?: string
  manual?: boolean
  title?: string
  className?: string
}) {
  const colon = tag.indexOf(":")
  const label = value ?? (colon > 0 ? tag.slice(colon + 1) : tag).replace(/^"|"$/g, "")
  return (
    <div className={`gt gt-single${manual ? " tag-manual" : ""}${className ? ` ${className}` : ""}`}>
      <Link to={tagSearchPath(tag)} title={title ?? tag}>
        {label}
      </Link>
    </div>
  )
}

interface GroupedTag {
  namespace: string
  items: Array<{ tag: string; value: string }>
}

function groupTags(tags: readonly string[]): GroupedTag[] {
  const groups = new Map<string, GroupedTag>()
  for (const raw of tags) {
    const tag = raw.trim()
    if (!tag) continue
    const colon = tag.indexOf(":")
    const rawNamespace = colon > 0 ? tag.slice(0, colon).trim() : ""
    const namespace = rawNamespace ? rawNamespace.toLowerCase() : BARE_TAG_NAMESPACE
    const value = (colon > 0 ? tag.slice(colon + 1) : tag).trim().replace(/^"|"$/g, "")
    if (!value) continue
    const group = groups.get(namespace)
    if (group) group.items.push({ tag, value })
    else groups.set(namespace, { namespace, items: [{ tag, value }] })
  }
  const order = (namespace: string) => (namespace === BARE_TAG_NAMESPACE ? "\uffff" : namespace)
  return [...groups.values()].sort((a, b) => order(a.namespace).localeCompare(order(b.namespace)))
}

/** Namespaced tag chips grouped by namespace, in the tag tool's caption + chip layout. */
export function NamespacedTagGroups({
  tags,
  className,
}: {
  tags: readonly string[]
  className?: string
}) {
  const groups = groupTags(tags)
  if (groups.length === 0) return null
  return (
    <div className={`namespaced-tag-groups${className ? ` ${className}` : ""}`}>
      {groups.map((group) => {
        const captionNamespace = group.namespace === BARE_TAG_NAMESPACE ? "other" : group.namespace
        return (
          <div key={group.namespace} className="tag-tool-row">
            <div className={`tag-tool-caption ${captionNamespace}-tag`}>
              {displayNamespace(captionNamespace)}:
            </div>
            <div className="tag-tool-flow">
              {group.items.map((item) => (
                <div key={item.tag} className="tag-tool-item">
                  <TagChip tag={item.tag} value={item.value} />
                </div>
              ))}
            </div>
          </div>
        )
      })}
    </div>
  )
}
