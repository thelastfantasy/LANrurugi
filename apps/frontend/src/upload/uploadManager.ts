import { create } from "zustand"

import { ApiError, sendJson } from "@/api/client"
import { queryClient } from "@/api/queryClient"
import { uploadResumable } from "@/api/uploadSession"
import i18n from "@/i18n"
import { uploadFailureMessage } from "@/lib/queueErrorText"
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
  /** The server's id of the dropped folder this file belongs to, once known. */
  folder: string | null
}

/** A file this tab uploaded, after it ended — kept so the progress dock can show how each went. */
export interface FinishedUpload {
  key: string
  name: string
  size: number
  ok: boolean
  /** Why it did not make it, for one that failed. */
  message?: string
  /** The download-queue row the upload became, when the server made one. */
  queueItem?: string
}

/** A folder this tab is uploading. Its tankoubon box and outcome live on the server
 *  (`/upload-folders`); this only maps the local drop to that record. */
export interface LocalFolder {
  key: string
  /** The server's record, once created. */
  id: string | null
  name: string
  total: number
}

interface UploadState {
  pending: PendingUpload[]
  finished: FinishedUpload[]
  folders: LocalFolder[]
}

/** The uploads of this tab, whichever page is open: they run here, not in the upload page, so the
 *  user can go anywhere in the app while they continue. Only closing or reloading the tab, or
 *  leaving the site, cuts them off. */
export const useUploads = create<UploadState>(() => ({ pending: [], finished: [], folders: [] }))

interface Job {
  file: File
  key: string
  catid: string | undefined
  folder: { id: string; index: number } | null
}

const waiting: Job[] = []
let running = 0
// A plain counter for keys: `crypto.randomUUID` exists only on secure origins, and this app is
// often opened over plain HTTP on a LAN address.
let nextKey = 0

function patchPending(key: string, patch: Partial<PendingUpload>) {
  useUploads.setState((s) => ({ pending: s.pending.map((u) => (u.key === key ? { ...u, ...patch } : u)) }))
}

/** Upload progress fires many times a second per file; painting every byte would re-render the
 *  whole upload list dozens of times a second. Coalesce into a short cadence instead. */
const PROGRESS_FLUSH_MS = 100
const pendingProgress = new Map<string, number>()
let progressTimer: ReturnType<typeof setTimeout> | null = null

function flushProgress() {
  progressTimer = null
  if (pendingProgress.size === 0) return
  const updates = new Map(pendingProgress)
  pendingProgress.clear()
  useUploads.setState((s) => {
    let changed = false
    const pending = s.pending.map((u) => {
      const loaded = updates.get(u.key)
      if (loaded === undefined) return u
      changed = true
      return { ...u, loaded }
    })
    return changed ? { pending } : s
  })
}

function patchLoaded(key: string, loaded: number) {
  pendingProgress.set(key, loaded)
  if (progressTimer === null) progressTimer = setTimeout(flushProgress, PROGRESS_FLUSH_MS)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null
}

/**
 * Queues files for upload into `catid`. `folders[i]` names the dropped folder `files[i]` came from
 * (`null` for none); each distinct folder is recorded on the server first, its tankoubon box
 * ticked, and its files go up naming it.
 */
export function enqueueUploads(files: File[], folders: (string | null)[], catid: string | undefined) {
  if (files.length === 0) return
  const entries = files.map((file, i) => ({ file, folderName: folders[i] ?? null, key: String(nextKey++) }))
  const groups = new Map<string, typeof entries>()
  for (const entry of entries) {
    if (entry.folderName === null) continue
    groups.set(entry.folderName, [...(groups.get(entry.folderName) ?? []), entry])
  }
  const localFolders: LocalFolder[] = [...groups].map(([name, members]) => ({
    key: `folder-${nextKey++}`,
    id: null,
    name,
    total: members.length,
  }))
  useUploads.setState((s) => ({
    pending: [
      ...s.pending,
      ...entries.map(({ file, key }) => ({
        key,
        name: file.name,
        size: file.size,
        loaded: null,
        resumedFrom: null,
        folder: null,
      })),
    ],
    folders: [...s.folders, ...localFolders],
  }))
  // Loose files start at once; a folder's files once its record exists, so each can name it.
  waiting.push(
    ...entries.filter((e) => e.folderName === null).map(({ file, key }) => ({ file, key, catid, folder: null })),
  )
  startWaiting()
  for (const local of localFolders) {
    const members = groups.get(local.name) ?? []
    void sendJson<{ id: string }>("POST", "/upload-folders", { name: local.name, total: local.total })
      .then(({ id }): string | null => id)
      .catch((err: unknown) => {
        toast({
          heading: i18n.t("upload.folderRecordFailed", { name: local.name }),
          text: err instanceof Error ? err.message : String(err),
          icon: "warning",
        })
        return null
      })
      .then((id) => {
        const memberKeys = new Set(members.map((m) => m.key))
        useUploads.setState((s) => ({
          folders: s.folders.map((f) => (f.key === local.key ? { ...f, id } : f)),
          pending: s.pending.map((u) => (memberKeys.has(u.key) ? { ...u, folder: id } : u)),
        }))
        waiting.push(
          ...members.map(({ file, key }, index) => ({
            file,
            key,
            catid,
            folder: id === null ? null : { id, index },
          })),
        )
        startWaiting()
      })
  }
}

/** Ticks or clears a folder's tankoubon box; the server refuses once every file is done. */
export async function setMakeTankoubon(folderId: string, value: boolean) {
  await sendJson("PATCH", `/upload-folders/${encodeURIComponent(folderId)}`, { make_tankoubon: value }).catch(
    () => undefined,
  )
  await queryClient.invalidateQueries({ queryKey: ["upload-folders"] })
}

/** Forgets finished files and this tab's folders once nothing of theirs is still going up, and
 *  clears the successful ones' queue rows too, which is what the upload page lists. A failed or
 *  duplicate upload keeps its row: that row is where it can still be dealt with. */
export function clearFinished() {
  const done = useUploads
    .getState()
    .finished.filter((f) => f.ok && f.queueItem)
    .map((f) => f.queueItem as string)
  useUploads.setState((s) => {
    const live = new Set(s.pending.map((u) => u.folder).filter((id): id is string => id !== null))
    return { finished: [], folders: s.folders.filter((f) => f.id === null || live.has(f.id)) }
  })
  if (done.length > 0) {
    void sendJson("POST", "/download_queue/delete_selected", { ids: done })
      .catch(() => undefined)
      .finally(() => void queryClient.invalidateQueries({ queryKey: ["download-queue"] }))
  }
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

async function uploadOne(job: Job) {
  const t = i18n.t.bind(i18n)
  patchLoaded(job.key, 0)
  let ok = true
  let failure: string | undefined
  let queueItem: string | undefined
  try {
    // Chunked and resumable: a dropped connection costs one chunk, and re-picking the same file
    // continues where the server left off rather than starting over.
    await uploadResumable<{ queue_item?: string }>(job.file, {
      catid: job.catid,
      uploadFolder: job.folder ?? undefined,
      onResume: (offset) => patchPending(job.key, { resumedFrom: offset > 0 ? offset : null }),
      onProgress: (loaded) => patchLoaded(job.key, loaded),
    }).then((result) => {
      if (typeof result?.queue_item === "string") queueItem = result.queue_item
    }).catch((err: unknown) => {
      // A 409 at `complete` is the ingest's duplicate refusal: the queue row already says which kind
      // and offers what can be done, so the toast only points there. Any other failure has no queue
      // row to show, so it is reported here instead of vanishing; the staged bytes stay on the
      // server, so picking the same file again resumes it.
      const duplicate = err instanceof ApiError && err.status === 409
      const message = uploadFailureMessage(
        err instanceof ApiError ? err.body : null,
        err instanceof Error ? err.message : String(err),
        t,
      )
      ok = false
      failure = duplicate ? t("upload.duplicateHeading") : message
      toast({
        heading: duplicate ? t("upload.duplicateHeading") : t("upload.uploadFailed"),
        text: duplicate ? t("upload.duplicateSeeQueue", { name: job.file.name }) : `${job.file.name}: ${message}`,
        icon: duplicate ? "warning" : "error",
      })
      // A failure the server already counted names its queue row; one that never reached it is
      // counted here, so the folder still settles.
      const counted = err instanceof ApiError && isRecord(err.body) && typeof err.body.queue_item === "string"
      if (job.folder && !counted) {
        void sendJson("POST", `/upload-folders/${encodeURIComponent(job.folder.id)}/skip`, {
          index: job.folder.index,
        }).catch(() => undefined)
      }
    })
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
      queryClient.invalidateQueries({ queryKey: ["archives"] }),
      queryClient.invalidateQueries({ queryKey: ["stats"] }),
      queryClient.invalidateQueries({ queryKey: ["upload-folders"] }),
    ])
  } finally {
    // Its queue row has been fetched by now, so the placeholder hands over without a gap.
    pendingProgress.delete(job.key)
    useUploads.setState((s) => ({
      pending: s.pending.filter((u) => u.key !== job.key),
      finished: [...s.finished, { key: job.key, name: job.file.name, size: job.file.size, ok, message: failure, queueItem }],
    }))
  }
}
