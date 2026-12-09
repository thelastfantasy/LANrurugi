/**
 * The one loading placeholder for every image the app swaps in — cover thumbnails, duplicate
 * covers, page images, filmstrip thumbs.
 *
 * It fills whatever box the caller already sized (`inset: 0`) instead of choosing its own size,
 * so the frame never moves when the real image replaces it. The size comes from the parent, the
 * colour from the active theme (`.image-placeholder` in `public/legacy/themes/*.css`).
 */
export function ImagePlaceholder({ icon, className }: { icon?: string; className?: string }) {
  return (
    <div className={className ? `image-placeholder ${className}` : "image-placeholder"} aria-hidden="true">
      <span className="image-placeholder-sheen" />
      {icon ? <i className={`fa ${icon}`} /> : null}
    </div>
  )
}
