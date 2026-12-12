import { create } from "zustand"

import { ApiError, fetchJson } from "@/api/client"
import { queryClient } from "@/api/queryClient"
import { uploadResumable } from "@/api/uploadSession"
import i18n from "@/i18n"
import { createTankoubonFrom } from "@/lib/createTankoubon"
import { toast } from "@/toast"

/** Files transferring at once: enough to keep a fast link busy without every chunk of a large
 *  drop competing for it, and for the server's ingest, at the same moment. */
const MAX_PARALLEL_UPLOADS = 3

/** A file picked or dropped for upload, until the server has its queue row: that row only appears
 *  once the last chunk is in and ingest starts. */
export interface PendingUpload {
  key: string
  name: string
  size: number
  /** Bytes the server holds so far, `null` while it waits its turn. */
  loaded: number | null
  /** Where a resumed transfer picked up, when it was one. */
  resumedFrom: number | null
  /** The {@link FolderUpload} this file belongs to. */
  folder: string | null
}

/** A dropped top-level folder of two or more files, which can become a tankoubon once every file
 *  in it is done. */
export interface FolderUpload {
  key: string
  name: string
  total: number
  /** Files finished, failed ones included. */
  done: number
  /** The archive each finished file became, by its place in the folder (path order). */
  archiveIds: (string | null)[]
  /** Whether to make a tankoubon of it; changeable until every file is done. */
  makeTankoubon: boolean
  state: "uploading" | "creating" | "created" | "skipped" | "failed"
  tankoubon?: { id: string; name: string }
}

interface UploadState {
  pending: PendingUpload[]
  folders: FolderUpload[]
}

/** The uploads of this tab, whichever page is open: they run here, not in the upload page, so the
 *  user can go anywhere in the app while they continue. Only closing or reloading the tab, or
 *  leaving the site, cuts them off. */
export const useUploads = create<UploadState>(() => ({ pending: [], folders: [] }))

const waiting: { file: File; key: string; catid: string | undefined; folder: string | null; index: number }[] = []
let running = 0
// A plain counter for keys: `crypto.randomUUID` exists only on secure origins, and this app is
// often opened over plain HTTP on a LAN address.
let nextKey = 0

function patchPending(key: string, patch: Partial<PendingUpload>) {
  useUploads.setState((s) => ({ pending: s.pending.map((u) => (u.key === key ? { ...u, ...patch } : u)) }))
}

function patchFolder(key: string, patch: (f: FolderUpload) => Partial<FolderUpload>) {
  useUploads.setState((s) => ({ folders: s.folders.map((f) => (f.key === key ? { ...f, ...patch(f) } : f)) }))
}

/**
 * Queues files for upload into `catid`. `folders[i]` names the dropped folder `files[i]` came from
 * (`null` for none); each distinct folder becomes a {@link FolderUpload}, its tankoubon box ticked.
 */
export function enqueueUploads(files: File[], folders: (string | null)[], catid: string | undefined) {
  if (files.length === 0) return
  const folderKeys = new Map<string, string>()
  const newFolders = new Map<string, FolderUpload>()
  const indexInFolder = new Map<string, number>()
  const entries = files.map((file, i) => {
    const name = folders[i] ?? null
    let folderKey: string | null = null
    if (name !== null) {
      folderKey = folderKeys.get(name) ?? null
      if (folderKey === null) {
        folderKey = `folder-${nextKey++}`
        folderKeys.set(name, folderKey)
        newFolders.set(folderKey, {
          key: folderKey,
          name,
          total: 0,
          done: 0,
          archiveIds: [],
          makeTankoubon: true,
          state: "uploading",
        })
      }
      const folder = newFolders.get(folderKey)
      if (folder) folder.total += 1
    }
    const index = folderKey === null ? 0 : (indexInFolder.get(folderKey) ?? 0)
    if (folderKey !== null) indexInFolder.set(folderKey, index + 1)
    const pending: PendingUpload = {
      key: String(nextKey++),
      name: file.name,
      size: file.size,
      loaded: null,
      resumedFrom: null,
      folder: folderKey,
    }
    return { file, pending, index }
  })
  for (const folder of newFolders.values()) folder.archiveIds = Array<string | null>(folder.total).fill(null)
  useUploads.setState((s) => ({
    pending: [...s.pending, ...entries.map((e) => e.pending)],
    folders: [...s.folders, ...newFolders.values()],
  }))
  waiting.push(
    ...entries.map(({ file, pending, index }) => ({ file, key: pending.key, catid, folder: pending.folder, index })),
  )
  startWaiting()
}

/** Ticks or clears a folder's tankoubon box while its files are still going up. */
export function setMakeTankoubon(folderKey: string, value: boolean) {
  patchFolder(folderKey, (f) => (f.state === "uploading" ? { makeTankoubon: value } : {}))
}

/** Drops finished folder rows from the list. */
export function dismissFolder(folderKey: string) {
  useUploads.setState((s) => ({ folders: s.folders.filter((f) => f.key !== folderKey) }))
}

function startWaiting() {
  while (running < MAX_PARALLEL_UPLOADS && waiting.length > 0) {
    const next = waiting.shift()
    if (!next) break
    running += 1
    void uploadOne(next).finally(() => {
      running -= 1
      startWaiting()
    })
  }
}

async function uploadOne(job: (typeof waiting)[number]) {
  const t = i18n.t.bind(i18n)
  patchPending(job.key, { loaded: 0 })
  let archiveId: string | null = null
  try {
    // Chunked and resumable: a dropped connection costs one chunk, and re-picking the same file
    // continues where the server left off rather than starting over.
    const result = await uploadResumable<{ id?: string }>(job.file, {
      catid: job.catid,
      onResume: (offset) => patchPending(job.key, { resumedFrom: offset > 0 ? offset : null }),
      onProgress: (loaded) => patchPending(job.key, { loaded }),
    }).catch((err: unknown) => {
      // A 409 at `complete` is the ingest's duplicate refusal: the queue row already says which kind
      // and offers what can be done, so the toast only points there. Any other failure has no queue
      // row to show, so it is reported here instead of vanishing; the staged bytes stay on the
      // server, so picking the same file again resumes it.
      const duplicate = err instanceof ApiError && err.status === 409
      toast({
        heading: duplicate ? t("upload.duplicateHeading") : t("upload.uploadFailed"),
        text: duplicate
          ? t("upload.duplicateSeeQueue", { name: job.file.name })
          : `${job.file.name}: ${err instanceof Error ? err.message : String(err)}`,
        icon: duplicate ? "warning" : "error",
      })
      return null
    })
    archiveId = result?.id ?? null
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
      queryClient.invalidateQueries({ queryKey: ["archives"] }),
      queryClient.invalidateQueries({ queryKey: ["stats"] }),
    ])
  } finally {
    // Its queue row has been fetched by now, so the placeholder hands over without a gap.
    useUploads.setState((s) => ({ pending: s.pending.filter((u) => u.key !== job.key) }))
    if (job.folder !== null) fileDone(job.folder, job.index, archiveId)
  }
}

/** Records one finished file of a folder; the last one settles the folder's tankoubon. */
function fileDone(folderKey: string, index: number, archiveId: string | null) {
  let settled: FolderUpload | undefined
  patchFolder(folderKey, (f) => {
    const archiveIds = f.archiveIds.map((id, i) => (i === index ? archiveId : id))
    const done = f.done + 1
    const next = { ...f, archiveIds, done }
    if (done === f.total) settled = next
    return { archiveIds, done }
  })
  if (settled) void settleFolder(settled)
}

async function settleFolder(folder: FolderUpload) {
  const t = i18n.t.bind(i18n)
  const ids = folder.archiveIds.filter((id): id is string => id !== null)
  // Two volumes at least: a tankoubon of one is just that archive.
  if (!folder.makeTankoubon || ids.length < 2) {
    patchFolder(folder.key, () => ({ state: "skipped" }))
    return
  }
  patchFolder(folder.key, () => ({ state: "creating" }))
  try {
    const llm = await queryClient
      .fetchQuery({
        queryKey: ["llm-key-status"],
        queryFn: () => fetchJson<{ configured: boolean }>("/llm/key-status"),
        staleTime: 60_000,
      })
      .catch(() => ({ configured: false }))
    // The folder's own name is the user's; only the order and chapter names come from the model.
    const created = await createTankoubonFrom(ids, folder.name, llm.configured ? { rename: false } : null)
    patchFolder(folder.key, () => ({ state: "created", tankoubon: { id: created.id, name: created.name } }))
    toast({ heading: `${t("library.tankoubonCreated")}: ${created.name}`, icon: "success" })
  } catch (err) {
    patchFolder(folder.key, () => ({ state: "failed" }))
    toast({ heading: t("upload.folderTankoubonFailed", { name: folder.name }), text: String(err), icon: "error" })
  }
}
