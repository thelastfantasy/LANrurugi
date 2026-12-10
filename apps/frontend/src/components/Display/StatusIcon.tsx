import type { CSSProperties } from "react"
import type { IconType } from "react-icons"
import { FaBandage, FaBook, FaCrown, FaFileCircleExclamation, FaTag } from "react-icons/fa6"
import { MdFiberNew } from "react-icons/md"

export type StatusKind = "new" | "read" | "tankoubon" | "patch" | "untagged" | "damaged"

/** Every mark is drawn inside the same square box (`.archive-mark`), so they line up with each
 *  other and with the update badge. `MdFiberNew` carries its own padding, so it is drawn larger
 *  inside that box. */
const ICONS: Record<StatusKind, { icon: IconType; size: string }> = {
  new: { icon: MdFiberNew, size: "1.25em" },
  read: { icon: FaCrown, size: "1.05em" },
  tankoubon: { icon: FaBook, size: "1.05em" },
  patch: { icon: FaBandage, size: "1.05em" },
  untagged: { icon: FaTag, size: "1.05em" },
  damaged: { icon: FaFileCircleExclamation, size: "1.05em" },
}

/** Archive status marks. Icons rather than emoji (🆕 👑 📚 🩹 🏷️): CJK fonts ship monochrome glyphs
 *  for some of these that win over the colour emoji font. They inherit the text colour, so every
 *  theme fits. */
export function StatusIcon({ kind, title, style }: { kind: StatusKind; title?: string; style?: CSSProperties }) {
  const { icon: Icon, size } = ICONS[kind]
  return (
    <span className="archive-mark" style={style}>
      <Icon title={title} aria-hidden={title ? undefined : true} size={size} />
    </span>
  )
}
