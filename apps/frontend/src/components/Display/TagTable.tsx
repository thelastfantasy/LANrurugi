import { useSettings } from "@/api/hooks"
import { StarRatingDisplay } from "@/components/common-ui/Form"
import { isPlainLinkClick } from "@/components/common-ui/Link"
import { useSupportsHover } from "@/hooks/useSupportsHover"
import {
  BARE_TAG_NAMESPACE,
  displayNamespace,
  formatTagValue,
  getTagSearchURL,
  isProtectedTag,
  splitTagsByNamespace,
  tagValueForSearch,
  tagValueTitle,
} from "@/lib/tagFormat"
import { parseRating } from "@/lib/utils/rating"

/** Per-namespace tag table for a hover tooltip: one row per namespace, each value its own chip.
 * Plain flex layout (not legacy's flexbox-hostile `<table class="itg">`); chip classes still match. */
export function TagTable({
  tags,
  manualTags,
  onSearchTag,
  links = true,
  loadSettings = true,
}: {
  tags: string
  /** Names of the tags a person typed, so they can be marked. Omitted where the payload has no
   *  marks at all (a plugin's metadata preview), which renders every chip plain. */
  manualTags?: ReadonlySet<string>
  onSearchTag?: (namespace: string, value: string) => void
  /** Whether each value links to a search for it. Off in read-only contexts (the subscription
   *  preview's tag tooltip), where a list of searchable namespaces is not what the reader wants —
   *  they are checking what the work's metadata says, not navigating away from a modal. */
  links?: boolean
  /** Off where the viewer may not read instance settings (a share page's anonymous recipient):
   *  timestamps then show in the browser's own zone. */
  loadSettings?: boolean
}) {
  const settings = useSettings({ enabled: loadSettings })
  const timezone = settings.data?.timezone ?? ""
  const withTime = !useSupportsHover()
  const byNamespace = splitTagsByNamespace(tags)
  const namespaces = Object.keys(byNamespace).sort()
  if (namespaces.length === 0) return null

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
      {namespaces.map((namespace) => {
        const displayKey = namespace === BARE_TAG_NAMESPACE ? "other" : namespace
        // A URL has no spaces to break at, so it gets the wrapping chip rather than the single-line
        // one: `gt-single`'s ellipsis is sized from a max-width the flex row cannot resolve for an
        // unbreakable string, which let a long `download:` value push its border out of the popover.
        const isUrlTag = displayKey === "source" || displayKey === "download"
        return (
        <div key={namespace} style={{ display: "flex", gap: 6, alignItems: "flex-start", minWidth: 0 }}>
          <div
            className={`caption-namespace ${displayKey.toLowerCase()}-tag`}
            style={{ fontWeight: "bold", flex: "0 0 auto", whiteSpace: "nowrap", padding: 0 }}
          >
            {displayNamespace(displayKey)}:
          </div>
          {/* `minWidth: 0` overrides the flex item's default intrinsic-width sizing, which let a
              long unbroken URL overflow the tooltip's max-width instead of wrapping. */}
          <div style={{ display: "flex", flexWrap: "wrap", minWidth: 0 }}>
            {displayKey.toLowerCase() === "rating" ? (
              <div className="gt">
                <a
                  href={links ? getTagSearchURL(displayKey, byNamespace[namespace][0] ?? "", timezone) : undefined}
                  onClick={(e) => {
                    if (!isPlainLinkClick(e)) return
                    if (!links || !onSearchTag) return
                    e.preventDefault()
                    e.stopPropagation()
                    onSearchTag(displayKey, byNamespace[namespace][0] ?? "")
                  }}
                  style={{
                    textDecoration: "none",
                    cursor: links && onSearchTag ? "pointer" : undefined,
                    pointerEvents: links ? undefined : "none",
                  }}
                >
                  <StarRatingDisplay rating={parseRating(byNamespace[namespace][0]) ?? 0} size={14} />
                </a>
              </div>
            ) : (
              byNamespace[namespace].map((value, i) => {
                const full = namespace === BARE_TAG_NAMESPACE ? value : `${namespace}:${value}`
                const marksManual =
                  manualTags !== undefined && manualTags.has(full) && !isProtectedTag(full)
                return (
                <div
                  key={i}
                  // `gt-single` (index.css) keeps CJK and Latin chips the same height; URLs are left
                  // out so they can still wrap.
                  className={`${isUrlTag ? "gt" : "gt gt-single"}${marksManual ? " tag-manual" : ""}`}
                  style={{ maxWidth: "100%", whiteSpace: "normal", overflow: "visible", textOverflow: "clip" }}
                >
                  {!links ? (
                    // Same chip, same text, no destination: `.gt` carries the styling, so a plain
                    // span is visually identical to the anchor it replaces.
                    <span
                      style={{ wordBreak: "break-all" }}
                      title={isUrlTag ? value : tagValueTitle(displayKey, value, timezone)}
                    >
                      {isUrlTag ? value : formatTagValue(displayKey, value, timezone, withTime)}
                    </span>
                  ) : isUrlTag ? (
                    <a
                      href={/^https?:\/\//i.test(value) ? value : `https://${value}`}
                      target="_blank"
                      rel="noreferrer"
                      onClick={(e) => e.stopPropagation()}
                      style={{ wordBreak: "break-all" }}
                    >
                      {value}
                    </a>
                  ) : (
                    <a
                      href={getTagSearchURL(displayKey, value, timezone)}
                      onClick={(e) => {
                        if (!isPlainLinkClick(e)) return
                        if (!onSearchTag) return
                        e.preventDefault()
                        e.stopPropagation()
                        onSearchTag(displayKey, tagValueForSearch(displayKey, value, timezone))
                      }}
                      style={{ wordBreak: "break-all", cursor: onSearchTag ? "pointer" : undefined }}
                      title={tagValueTitle(displayKey, value, timezone)}
                    >
                      {formatTagValue(displayKey, value, timezone, withTime)}
                    </a>
                  )}
                </div>
                )
              })
            )}
          </div>
        </div>
        )
      })}
    </div>
  )
}
