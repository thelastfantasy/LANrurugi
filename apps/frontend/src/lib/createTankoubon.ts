import { sendForm, sendJson } from "@/api/client"
import type { TankoubonAiRenameResponse } from "@/api/hooks"
import { queryClient } from "@/api/queryClient"

/** What became of a {@link createTankoubonFrom} call: the tankoubon and its final name, plus the
 *  AI step's error when that step failed (the tankoubon itself still exists, in the given order). */
export interface CreatedTankoubon {
  id: string
  name: string
  aiError?: unknown
}

/**
 * Creates a tankoubon holding `archiveIds` in that order. With `ai`, asks the model for the
 * chapter order and names (the library's "AI smart tankoubon" step) and applies them; `ai.rename`
 * also takes its suggested tankoubon name instead of `name`.
 */
export async function createTankoubonFrom(
  archiveIds: string[],
  name: string,
  ai: { rename: boolean } | null,
): Promise<CreatedTankoubon> {
  const { tankoubon_id: id } = await sendForm<{ tankoubon_id: string }>("PUT", "/tankoubons", {
    name,
    archives: JSON.stringify(archiveIds),
  })
  let finalName = name
  let aiError: unknown
  if (ai) {
    try {
      const result = await sendJson<TankoubonAiRenameResponse>("POST", `/tankoubons/${id}/ai/rename-suggestions`)
      // Short chapter labels: the full-title variant is for renaming the archives themselves.
      const suggestion = result.suggestions.find((s) => !s.full_titles) ?? result.suggestions[0]
      if (suggestion) {
        const chapterNames: { id: string; name: string }[] = []
        const reordered: string[] = []
        for (const chapter of [...suggestion.chapters].sort((a, b) => a.sorted_index - b.sorted_index)) {
          const member = result.original_member_names.find((m) => m.index === chapter.original_index)
          if (!member) continue
          if (chapter.name) chapterNames.push({ id: member.id, name: chapter.name })
          reordered.push(member.id)
        }
        if (ai.rename && suggestion.tank_name) finalName = suggestion.tank_name
        // `name`/`chapter_names` must nest under `metadata` — a top-level field is silently dropped
        // by serde (unknown field, not an error).
        await sendJson("PUT", `/tankoubons/${id}`, {
          metadata: { name: finalName, chapter_names: chapterNames },
          archives: reordered.length === archiveIds.length ? reordered : archiveIds,
        })
      }
    } catch (err) {
      aiError = err
    }
  }
  void queryClient.invalidateQueries({ queryKey: ["tankoubons"] })
  void queryClient.invalidateQueries({ queryKey: ["archives"] })
  void queryClient.invalidateQueries({ predicate: (query) => query.queryKey[0] === "search" })
  return { id, name: finalName, aiError }
}
