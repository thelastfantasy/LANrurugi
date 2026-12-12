import { beforeEach, describe, expect, it, vi } from "vitest"

const uploadResumable = vi.fn()
const sendJson = vi.fn()

vi.mock("@/api/uploadSession", () => ({ uploadResumable: (...args: unknown[]) => uploadResumable(...args) }))
vi.mock("@/api/client", () => ({
  ApiError: class ApiError extends Error {
    status: number
    body?: unknown
    constructor(status: number, message: string, body?: unknown) {
      super(message)
      this.status = status
      this.body = body
    }
  },
  sendJson: (...args: unknown[]) => sendJson(...args),
}))
vi.mock("@/toast", () => ({ toast: vi.fn() }))

const { ApiError } = await import("@/api/client")
const { enqueueUploads, useUploads } = await import("@/upload/uploadManager")

function file(name: string) {
  return new File(["x"], name)
}

async function settled() {
  for (let i = 0; i < 200; i++) {
    const { pending } = useUploads.getState()
    if (pending.length === 0 && uploadResumable.mock.calls.length > 0) return
    await new Promise((r) => setTimeout(r, 5))
  }
  throw new Error("uploads did not settle")
}

beforeEach(() => {
  useUploads.setState({ pending: [], finished: [], folders: [] })
  uploadResumable.mockReset()
  sendJson.mockReset()
  sendJson.mockImplementation((method: string, path: string) =>
    Promise.resolve(method === "POST" && path === "/upload-folders" ? { id: "F1" } : {}),
  )
})

describe("uploadManager", () => {
  it("records a dropped folder first, then names it and each file's place on upload", async () => {
    uploadResumable.mockResolvedValue({ id: "a" })
    enqueueUploads([file("1.zip"), file("loose.zip"), file("2.zip")], ["Vol", null, "Vol"], undefined)
    await settled()
    expect(sendJson).toHaveBeenCalledWith("POST", "/upload-folders", { name: "Vol", total: 2 })
    const folderOf = (name: string) =>
      uploadResumable.mock.calls.find(([f]) => (f as File).name === name)?.[1]?.uploadFolder
    expect(folderOf("1.zip")).toEqual({ id: "F1", index: 0 })
    expect(folderOf("2.zip")).toEqual({ id: "F1", index: 1 })
    expect(folderOf("loose.zip")).toBeUndefined()
    expect(useUploads.getState().folders[0]).toMatchObject({ id: "F1", name: "Vol", total: 2 })
  })

  it("counts a file the server never saw, and not one it already counted", async () => {
    uploadResumable.mockImplementation((f: File) =>
      f.name === "net.zip"
        ? Promise.reject(new Error("network"))
        : Promise.reject(new ApiError(409, "dup", { queue_item: "q1", id: "x" })),
    )
    enqueueUploads([file("net.zip"), file("dup.zip")], ["Vol", "Vol"], undefined)
    await settled()
    const skips = sendJson.mock.calls.filter(([, path]) => String(path).endsWith("/skip"))
    expect(skips).toEqual([["POST", "/upload-folders/F1/skip", { index: 0 }]])
  })

  it("keeps each finished file with how it went", async () => {
    uploadResumable.mockImplementation((f: File) =>
      f.name === "bad.zip" ? Promise.reject(new Error("boom")) : Promise.resolve({ id: "a" }),
    )
    enqueueUploads([file("good.zip"), file("bad.zip")], [null, null], undefined)
    await settled()
    const finished = useUploads.getState().finished
    expect(finished.map((f) => [f.name, f.ok])).toEqual([
      ["good.zip", true],
      ["bad.zip", false],
    ])
    expect(finished[1]?.message).toBe("boom")
  })
})
