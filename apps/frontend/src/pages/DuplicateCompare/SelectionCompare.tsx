import { createPortal } from "react-dom"

import { useArchivesMetadata } from "@/api/hooks"
import type { DuplicateGroupView } from "@/api/types"

import { SmartCompareModal } from "./SmartCompareModal"

/** The smart comparison over archives picked by hand (the library's selection drawer): the same
 *  view the duplicates page opens, compare only — no keep/discard decisions, nothing deleted, no
 *  patching, and the duplicate scan's groups are not touched. */
export function SelectionCompare({ ids, onClose }: { ids: string[]; onClose: () => void }) {
  const metadata = useArchivesMetadata(ids)
  const group: DuplicateGroupView = {
    key: "selection",
    chained: false,
    middle: null,
    pairs: [],
    review: null,
    members: ids.map((id, index) => {
      const archive = metadata[index]?.data
      return {
        id,
        title: archive?.title ?? id,
        size: archive?.size ?? 0,
        pages: archive?.pagecount ?? 0,
        cover: "",
        tags: archive?.tags ? archive.tags.split(",").map((tag) => tag.trim()) : [],
        decision: "undecided",
        recommended: false,
      }
    }),
  }
  // Into <body>: opened from the selection drawer, whose transform would otherwise make the
  // drawer, not the viewport, the box its fixed full-screen layout fills.
  return createPortal(<SmartCompareModal group={group} pair={[ids[0], ids[1]]} onClose={onClose} />, document.body)
}
