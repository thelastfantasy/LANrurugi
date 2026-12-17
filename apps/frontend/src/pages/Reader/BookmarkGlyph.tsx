/** The quick kind's glyph. Font Awesome's free set has no hollow bolt, so the two states are the
 * same bolt in different colours: the theme accent while the page actually holds the quick
 * bookmark, the surrounding text colour when a press would merely write one. The bookmark shape is
 * kept for the ordinary kind, which does have a real hollow variant. */
export function QuickBookmarkBolt({
  set,
  className,
}: {
  set: boolean
  className?: string
}) {
  return (
    <i
      className={`fas fa-bolt reader-bookmark-bolt${set ? " reader-bookmark-bolt--set" : ""}${
        className ? ` ${className}` : ""
      }`}
    />
  )
}
