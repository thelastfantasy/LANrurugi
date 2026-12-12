import { describe, expect, it } from "vitest"

import { filesFromEntries, isUploadable, topLevelFolders } from "@/pages/Upload/dropEntries"

// Just enough of the File and Directory Entries API for the walk.
function file(fullPath: string): FileSystemEntry {
  const name = fullPath.split("/").pop() ?? ""
  return {
    isFile: true,
    isDirectory: false,
    name,
    fullPath,
    file: (resolve: (f: File) => void) => resolve(new File(["x"], name)),
  } as unknown as FileSystemEntry
}

function dir(fullPath: string, children: FileSystemEntry[], batch = 2): FileSystemEntry {
  return {
    isFile: false,
    isDirectory: true,
    name: fullPath.split("/").pop() ?? "",
    fullPath,
    createReader: () => {
      // Handed over in small batches, as browsers do, until an empty one.
      let offset = 0
      return {
        readEntries: (resolve: (entries: FileSystemEntry[]) => void) => {
          resolve(children.slice(offset, offset + batch))
          offset += batch
        },
      }
    },
  } as unknown as FileSystemEntry
}

describe("dropped files", () => {
  it("keeps archives and books, and a .txt only when dropped on its own", () => {
    expect(isUploadable("Vol 1.zip", true)).toBe(true)
    expect(isUploadable("book.EPUB", true)).toBe(true)
    expect(isUploadable("novel.txt", false)).toBe(true)
    expect(isUploadable("set/readme.txt", true)).toBe(false)
    expect(isUploadable("set/cover.jpg", true)).toBe(false)
    expect(isUploadable("set/.DS_Store", true)).toBe(false)
    expect(isUploadable("__MACOSX/set/Vol 1.zip", true)).toBe(false)
  })

  it("walks folders to the bottom, in path order, naming what it left out", async () => {
    const dropped = await filesFromEntries([
      dir("/Series", [
        file("/Series/Vol 10.zip"),
        file("/Series/Vol 2.zip"),
        file("/Series/readme.txt"),
        dir("/Series/Extras", [file("/Series/Extras/Omake.cbz"), file("/Series/Extras/art.png")]),
        dir("/Series/__MACOSX", [file("/Series/__MACOSX/Vol 2.zip")]),
      ]),
      file("/notes.txt"),
    ])
    expect(dropped.files.map((f) => f.name)).toEqual(["notes.txt", "Omake.cbz", "Vol 2.zip", "Vol 10.zip"])
    expect(dropped.skipped.sort()).toEqual(["Series/Extras/art.png", "Series/readme.txt"])
    // A subfolder's file belongs to the top-level folder; a loose file to none.
    expect(dropped.folders).toEqual([null, "Series", "Series", "Series"])
  })

  it("does not group a folder holding a single uploadable file", () => {
    expect(topLevelFolders(["Solo/Only.zip", "Pair/a.zip", "Pair/sub/b.zip", "loose.zip"])).toEqual([
      null,
      "Pair",
      "Pair",
      null,
    ])
  })
})
