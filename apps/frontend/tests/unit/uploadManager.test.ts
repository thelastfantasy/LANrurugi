import { beforeEach, describe, expect, it, vi } from "vitest"

const uploadResumable = vi.fn()
const createTankoubonFrom = vi.fn()

vi.mock("@/api/uploadSession", () => ({ uploadResumable: (...args: unknown[]) => uploadResumable(...args) }))
vi.mock("@/lib/createTankoubon", () => ({ createTankoubonFrom: (...args: unknown[]) => createTankoubonFrom(...args) }))
vi.mock("@/api/client", () => ({
  ApiError: class ApiError extends Error {
    status = 0
  },
  fetchJson: vi.fn(() => Promise.resolve({ configured: false })),
}))
vi.mock("@/toast", () => ({ toast: vi.fn() }))

const { enqueueUploads, setMakeTankoubon, useUploads } = await import("@/upload/uploadManager")

function file(name: string) {
  return new File(["x"], name)
}

/** Waits until every queued upload has run and every folder has settled. */
async function settled() {
  for (let i = 0; i < 100; i++) {
    const { pending, folders } = useUploads.getState()
    if (pending.length === 0 && folders.every((f) => f.state !== "uploading" && f.state !== "creating")) return
    await new Promise((r) => setTimeout(r, 5))
  }
  throw new Error("uploads did not settle")
}

beforeEach(() => {
  useUploads.setState({ pending: [], folders: [] })
  uploadResumable.mockReset()
  createTankoubonFrom.mockReset()
  createTankoubonFrom.mockImplementation((ids: string[], name: string) => Promise.resolve({ id: "TANK_1", name }))
})

describe("uploadManager folders", () => {
  it("makes a tankoubon of a folder's archives in path order, named after the folder", async () => {
    uploadResumable.mockImplementation((f: File) => Promise.resolve({ id: `id-${f.name}` }))
    enqueueUploads([file("1.zip"), file("2.zip"), file("loose.zip"), file("3.zip")], ["Vol", "Vol", null, "Vol"], undefined)
    await settled()
    expect(createTankoubonFrom).toHaveBeenCalledTimes(1)
    expect(createTankoubonFrom.mock.calls[0]?.slice(0, 2)).toEqual([["id-1.zip", "id-2.zip", "id-3.zip"], "Vol"])
    expect(useUploads.getState().folders[0]).toMatchObject({ state: "created", done: 3, total: 3 })
  })

  it("leaves out failed files, and makes nothing from fewer than two archives", async () => {
    uploadResumable.mockImplementation((f: File) =>
      f.name === "2.zip" ? Promise.reject(new Error("boom")) : Promise.resolve({ id: `id-${f.name}` }),
    )
    enqueueUploads([file("1.zip"), file("2.zip"), file("3.zip")], ["A", "A", "A"], undefined)
    enqueueUploads([file("x.zip"), file("2.zip")], ["B", "B"], undefined)
    await settled()
    expect(createTankoubonFrom).toHaveBeenCalledTimes(1)
    expect(createTankoubonFrom.mock.calls[0]?.[0]).toEqual(["id-1.zip", "id-3.zip"])
    expect(useUploads.getState().folders.find((f) => f.name === "B")?.state).toBe("skipped")
  })

  it("follows the box while files are going up, and fixes it once they are done", async () => {
    const releases: (() => void)[] = []
    uploadResumable.mockImplementation(
      (f: File) => new Promise((resolve) => releases.push(() => resolve({ id: `id-${f.name}` }))),
    )
    enqueueUploads([file("1.zip"), file("2.zip")], ["C", "C"], undefined)
    const key = useUploads.getState().folders[0]?.key ?? ""
    setMakeTankoubon(key, false)
    expect(useUploads.getState().folders[0]?.makeTankoubon).toBe(false)
    // Both transfers are in flight at once (the limit is 3); finishing them settles the folder.
    await new Promise((r) => setTimeout(r, 5))
    for (const release of releases) release()
    await settled()
    expect(createTankoubonFrom).not.toHaveBeenCalled()
    setMakeTankoubon(key, true)
    expect(useUploads.getState().folders[0]?.makeTankoubon).toBe(false)
  })
})
