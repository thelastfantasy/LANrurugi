import { useMemo, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import { useSettings } from "@/api/hooks"
import { PopupMenu } from "@/components/common-ui/Display"
import { StarRatingDisplay } from "@/components/common-ui/Form"
import { useSupportsHover } from "@/hooks/useSupportsHover"
import {
  displayNamespace,
  formatTagValue,
  getTagSearchURL,
  isProtectedTag,
  normalizeTag,
  tagValueTitle,
} from "@/lib/tagFormat"
import { parseRating } from "@/lib/utils/rating"

/** Mirrors legacy's `splitTagsByNamespace` + `buildTagsDiv` — groups a flat comma-separated tag
 * string by its `namespace:value` prefix, rendered as a `caption-namespace` row per namespace. */
export function TagsTable({
  tags,
  canEdit,
  suggestions = [],
  manualTags,
  onAddTag,
  onWantSuggestions,
}: {
  tags: string
  /** Tags a metadata plugin added; every other tag is one a person typed, and renders marked. */
  manualTags?: ReadonlySet<string>
  /** Show each row's own "+" quick-add. Guests never get one — the write would be refused. */
  canEdit?: boolean
  /** Namespace-prefixed tags (`female:big breasts`) offered by the quick-add's completion. */
  suggestions?: string[]
  onAddTag?: (tag: string) => void
  /** A quick-add opened: the completion list is worth loading now (it is large). */
  onWantSuggestions?: () => void
}) {
  const settings = useSettings()
  const timezone = settings.data?.timezone ?? ""
  const withTime = !useSupportsHover()
  if (!tags) return null
  const byNamespace = new Map<string, string[]>()
  for (const raw of tags.split(",")) {
    const tag = raw.trim()
    if (!tag) continue
    const idx = tag.indexOf(":")
    const namespace = idx === -1 ? "other" : tag.slice(0, idx).trim()
    const value = idx === -1 ? tag : tag.slice(idx + 1).trim()
    const list = byNamespace.get(namespace) ?? []
    list.push(value)
    byNamespace.set(namespace, list)
  }

  const namespaces = [...byNamespace.keys()].sort()
  if (namespaces.length === 0) return null

  return (
    <table className="itg" style={{ boxShadow: "none", border: "none", borderRadius: 0 }}>
      <tbody>
        {namespaces.map((namespace) => (
          <tr key={namespace}>
            <td className={`caption-namespace ${namespace.toLowerCase()}-tag`}>
              {displayNamespace(namespace)}:
            </td>
            <td>
              {/* A flex row, not `div.gt`'s own `float: left`: a float that doesn't fit drops to
                  the line below the whole float band, which put the quick-add "+" underneath the
                  last chip (and, before that, made it look 7px too low). Flex keeps the chips
                  together and centres the "+" against them without depending on font metrics. */}
              <span className="tag-flow">
              {namespace.toLowerCase() === "rating" ? (
                <div className="gt">
                  <a
                    href={getTagSearchURL(namespace, (byNamespace.get(namespace) ?? [])[0] ?? "")}
                    onClick={(e) => e.stopPropagation()}
                    style={{ textDecoration: "none" }}
                  >
                    <StarRatingDisplay rating={parseRating((byNamespace.get(namespace) ?? [])[0]) ?? 0} size={16} />
                  </a>
                </div>
              ) : (
                (byNamespace.get(namespace) ?? []).map((value) => {
                  const full = namespace === "other" ? value : `${namespace}:${value}`
                  // The scanner's own namespaces (`source:`, `date_added:`, `timestamp:`) are
                  // neither a plugin's output nor something a person typed, so they stay unmarked.
                  const marksManual =
                    manualTags !== undefined && manualTags.has(full) && !isProtectedTag(full)
                  return (
                  <div
                    className={
                      namespace === "source"
                        ? "gt"
                        : `gt gt-single${marksManual ? " tag-manual" : ""}`
                    }
                    key={value}
                  >
                    {namespace === "source" ? (
                      <a
                        href={getTagSearchURL(namespace, value, timezone)}
                        target="_blank"
                        rel="noreferrer"
                        onClick={(e) => e.stopPropagation()}
                      >
                        {value}
                      </a>
                    ) : (
                      <a
                        href={getTagSearchURL(namespace, value, timezone)}
                        onClick={(e) => e.stopPropagation()}
                        title={tagValueTitle(namespace, value, timezone)}
                      >
                        {formatTagValue(namespace, value, timezone, withTime)}
                      </a>
                    )}
                  </div>
                  )
                })
              )}
              {/* `rating` is derived from the rating widget, not a hand-written tag. */}
              {canEdit && namespace.toLowerCase() !== "rating" && onAddTag && (
                <RowQuickAdd
                  namespace={namespace}
                  existing={byNamespace.get(namespace) ?? []}
                  suggestions={suggestions}
                  onAdd={onAddTag}
                  onOpen={onWantSuggestions}
                />
              )}
              </span>
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  )
}

/** One row's inline "+": a value input whose completions are that namespace's own tags, picked
 * with the arrow keys like the search box's. Commits on Enter (or a click), drops on Escape/blur. */
function RowQuickAdd({
  namespace,
  existing,
  suggestions,
  onAdd,
  onOpen,
}: {
  namespace: string
  existing: string[]
  suggestions: string[]
  onAdd: (tag: string) => void
  onOpen?: () => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [draft, setDraft] = useState("")
  /** The completion the arrow keys are on; -1 = none, so Enter adds what was typed. */
  const [active, setActive] = useState(-1)
  const listRef = useRef<HTMLUListElement>(null)

  // Only this row's own namespace, and never a value the row already shows.
  const prefix = namespace === "other" ? "" : `${namespace}:`
  const options = useMemo(() => {
    const needle = draft.trim().toLowerCase()
    // Nothing typed yet: an empty box shows no list, same as the search field.
    if (!needle) return []
    const seen = new Set(existing.map((v) => v.toLowerCase()))
    // The `other` row holds plain, namespace-less tags, so it completes against those alone —
    // offering `female:…` there would file a namespaced tag under a namespace-less one.
    const pool =
      namespace === "other"
        ? suggestions.filter((s) => !s.includes(":"))
        : suggestions
            .filter((s) => s.toLowerCase().startsWith(prefix.toLowerCase()))
            .map((s) => s.slice(prefix.length))
    return pool
      .filter((v) => v && !seen.has(v.toLowerCase()) && v.toLowerCase().includes(needle))
      .slice(0, 8)
  }, [draft, existing, namespace, prefix, suggestions])

  const showing = open && options.length > 0

  function move(step: number) {
    const count = options.length
    const next = active < 0 ? (step > 0 ? 0 : count - 1) : (active + step + count) % count
    setActive(next)
    listRef.current?.querySelectorAll("li")[next]?.scrollIntoView({ block: "nearest" })
  }

  function commit(value: string) {
    const tag = normalizeTag(namespace === "other" ? value : `${namespace}:${value}`)
    if (tag) onAdd(tag)
    setOpen(false)
    setDraft("")
    setActive(-1)
  }

  if (!open) {
    return (
      <button
        type="button"
        className="tag-quick-add"
        onClick={() => {
          setOpen(true)
          onOpen?.()
        }}
        title={t("reader.addTag", { namespace: displayNamespace(namespace) }) ?? undefined}
        aria-label={t("reader.addTag", { namespace: displayNamespace(namespace) }) ?? undefined}
      >
        <i className="fa fa-plus" aria-hidden="true" />
      </button>
    )
  }

  return (
    <div className="gt gt-single tag-quick-add-open">
      <input
        autoFocus
        value={draft}
        placeholder={t("reader.addTagValue") ?? undefined}
        aria-label={t("reader.addTag", { namespace: displayNamespace(namespace) }) ?? undefined}
        role="combobox"
        aria-expanded={showing}
        aria-autocomplete="list"
        onChange={(e) => {
          setDraft(e.target.value)
          setActive(-1)
        }}
        onKeyDown={(e) => {
          if (showing && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
            e.preventDefault()
            move(e.key === "ArrowDown" ? 1 : -1)
          } else if (e.key === "Enter") {
            e.preventDefault()
            commit(showing && active >= 0 ? options[active] : draft)
          } else if (e.key === "Escape") {
            e.preventDefault()
            e.stopPropagation()
            setOpen(false)
            setDraft("")
            setActive(-1)
          }
        }}
        // Leaving the field drops the half-typed tag rather than saving something unasked-for.
        onBlur={() => {
          setOpen(false)
          setDraft("")
          setActive(-1)
        }}
      />
      {showing && (
        <PopupMenu
          ref={listRef}
          portal={false}
          style={{
            position: "absolute",
            top: "100%",
            left: 0,
            zIndex: 100,
            margin: 0,
            minWidth: "100%",
            maxHeight: 180,
            overflowY: "auto",
          }}
        >
          {options.map((value, index) => (
            <li
              key={value}
              role="option"
              aria-selected={index === active}
              data-highlighted={index === active ? "" : undefined}
              className="tag-search-field-item cursor-pointer whitespace-nowrap px-4 py-[.3em]"
              onMouseEnter={() => setActive(index)}
              onMouseDown={(e) => {
                e.preventDefault()
                commit(value)
              }}
            >
              {value}
            </li>
          ))}
        </PopupMenu>
      )}
    </div>
  )
}
