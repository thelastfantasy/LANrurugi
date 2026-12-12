import { ARCHIVE_EXTENSIONS, BOOK_EXTENSIONS } from "@/lib/utils/bookFormats"

/** What a drop yielded: the files to upload, in path order, and the paths left out. `folders[i]` is
 *  the dropped top-level folder `files[i]` came from (however deep inside it), `null` for a file
 *  dropped on its own or one alone in its folder — a folder of one is just that file. */
export interface DroppedFiles {
  files: File[]
  folders: (string | null)[]
  skipped: string[]
}

/** Each path's top-level folder, kept only for folders holding at least two of the paths. */
export function topLevelFolders(paths: readonly string[]): (string | null)[] {
  const top = paths.map((path) => (path.includes("/") ? path.slice(0, path.indexOf("/")) : null))
  const counts = new Map<string, number>()
  for (const folder of top) if (folder !== null) counts.set(folder, (counts.get(folder) ?? 0) + 1)
  return top.map((folder) => (folder !== null && (counts.get(folder) ?? 0) >= 2 ? folder : null))
}

const UPLOADABLE = new Set([...ARCHIVE_EXTENSIONS, ...BOOK_EXTENSIONS])

/** Whether a dropped file is one the library catalogues. Inside a folder, a `.txt` is far more
 *  often a readme than a book, and hidden files and macOS's `__MACOSX` copies never are content. */
export function isUploadable(path: string, inFolder: boolean): boolean {
  const parts = path.split("/")
  const name = parts[parts.length - 1] ?? ""
  if (name.startsWith(".") || parts.includes("__MACOSX")) return false
  const extension = name.includes(".") ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : ""
  if (inFolder && extension === "txt") return false
  return UPLOADABLE.has(extension)
}

function fileOf(entry: FileSystemFileEntry): Promise<File> {
  return new Promise((resolve, reject) => entry.file(resolve, reject))
}

/** Every entry of a directory: `readEntries` hands them over in batches until it returns none. */
async function childrenOf(entry: FileSystemDirectoryEntry): Promise<FileSystemEntry[]> {
  const reader = entry.createReader()
  const all: FileSystemEntry[] = []
  for (;;) {
    const batch = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject))
    if (batch.length === 0) return all
    all.push(...batch)
  }
}

/** The files under the dropped entries, folders walked to the bottom, filtered to what can be
 *  uploaded and sorted by path so a folder uploads in the order its files are listed. */
export async function filesFromEntries(entries: FileSystemEntry[]): Promise<DroppedFiles> {
  const found: { path: string; file: File }[] = []
  const skipped: string[] = []
  async function walk(entry: FileSystemEntry, inFolder: boolean) {
    const path = entry.fullPath.replace(/^\//, "")
    if (entry.isDirectory) {
      if (entry.name === "__MACOSX" || entry.name.startsWith(".")) return
      for (const child of await childrenOf(entry as FileSystemDirectoryEntry)) await walk(child, true)
      return
    }
    if (!isUploadable(path, inFolder)) {
      skipped.push(path)
      return
    }
    try {
      found.push({ path, file: await fileOf(entry as FileSystemFileEntry) })
    } catch {
      skipped.push(path)
    }
  }
  for (const entry of entries) await walk(entry, false)
  const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" })
  found.sort((a, b) => collator.compare(a.path, b.path))
  return { files: found.map((f) => f.file), folders: topLevelFolders(found.map((f) => f.path)), skipped }
}
