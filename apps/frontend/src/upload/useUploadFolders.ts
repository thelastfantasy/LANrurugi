import { useQuery } from "@tanstack/react-query"

import { fetchJson } from "@/api/client"

/** A dropped folder as the server keeps it (`GET /upload-folders`). */
export interface UploadFolderInfo {
  id: string
  name: string
  total: number
  done: number
  make_tankoubon: boolean
  /** `uploading`, then `creating` → `created` / `skipped` / `failed`. */
  state: "uploading" | "creating" | "created" | "skipped" | "failed"
  tankoubon_id?: string
  tankoubon_name?: string
  /** `too_few` when fewer than two archives came of it, else the error. */
  reason?: string  /** `local` for a dropped folder, `handoff` for a 039 hand-off group. */
  kind?: "local" | "handoff"
  source_url?: string
  plugin?: string
}

/** The given folders, re-read every two seconds while any is still going up or being made into a
 *  tankoubon. */
export function useUploadFolders(ids: string[]) {
  const sorted = [...new Set(ids)].sort()
  return useQuery({
    queryKey: ["upload-folders", sorted.join(",")],
    queryFn: () =>
      fetchJson<{ folders: UploadFolderInfo[] }>(`/upload-folders?ids=${encodeURIComponent(sorted.join(","))}`).then(
        (r) => r.folders,
      ),
    enabled: sorted.length > 0,
    refetchInterval: (query) =>
      (query.state.data ?? []).some((f) => f.state === "uploading" || f.state === "creating") ? 2000 : false,
  })
}
