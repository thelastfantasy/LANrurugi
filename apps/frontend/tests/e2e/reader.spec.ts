import fs from "node:fs"

import { fixturePath } from "./fixturePath"
import { expect, test } from "./fixtures"

async function uploadArchive(page: import("@playwright/test").Page, fixtureName: string) {
  const buffer = fs.readFileSync(fixturePath(fixtureName))
  const res = await page.request.put("/api/archives/upload", {
    multipart: { file: { name: fixtureName, mimeType: "application/zip", buffer } },
  })
  const body = (await res.json()) as { success: number; id: string }
  return body.id
}

test.describe("reader", { tag: "@reader" }, () => {
  test.beforeEach(async ({ page }) => {
    await page.request.post("/api/login", { form: { password: "kamimamita" } })
  })

  // Covers the reader toolbar icon-spacing regression (data-model.md Regression Fixture #4): JSX
  // doesn't preserve the whitespace text nodes between sibling elements that legacy's
  // hand-indented HTML template produces "for free", so each toolbar `<a>` needs an explicit
  // marginRight — without it icons render flush against each other (0px instead of 3px).
  //
  // To verify: temporarily remove the `marginRight: 3` style from Reader.tsx's toolbar `<a>`
  // elements, confirm this test fails, then restore it.
  test("toolbar icons have a visible gap between them", async ({ page }) => {
    const id = await uploadArchive(page, "sample.cbz")
    await page.goto(`/reader/${id}`)

    const icons = page.locator(".absolute-options.absolute-left a")
    const first = await icons.nth(0).boundingBox()
    const second = await icons.nth(1).boundingBox()
    expect(first).not.toBeNull()
    expect(second).not.toBeNull()
    const gap = second!.x - (first!.x + first!.width)
    expect(gap).toBeGreaterThanOrEqual(2)
  })

  // Covers the dead-whitespace-below-a-short-page regression (data-model.md Regression Fixture
  // #5): `.loading`'s `min-height: 75vh` must be removed once the image has actually finished
  // loading, not applied unconditionally — otherwise a page shorter than 75vh leaves a dead gap
  // below the rendered image.
  //
  // To verify: temporarily make `#i3`'s className unconditionally include 'loading' again,
  // confirm this test fails, then restore it.
  test("no dead whitespace below a loaded page image", async ({ page }) => {
    const id = await uploadArchive(page, "sample.cbz")
    await page.goto(`/reader/${id}`)

    const image = page.locator("#i3 img.reader-image").first()
    await image.waitFor({ state: "visible" })
    await expect(page.locator("#i3")).not.toHaveClass(/loading/)
  })

  // Covers fit-mode switching, required by spec FR-003 (new coverage for existing functionality,
  // not a historical regression fixture): the setting must actually change the rendered image's
  // sizing and persist across a reload.
  test("fit-mode switching changes rendered image sizing and persists", async ({ page }) => {
    const id = await uploadArchive(page, "sample.cbz")
    await page.goto(`/reader/${id}`)
    // The reader opens with the Archive Overview overlay shown by default (readerSettings'
    // showOverlayByDefault, matching legacy) — its full-screen #overlay-shade backdrop intercepts
    // clicks on everything behind it, including the toolbar. Dismiss it (same Escape handling the
    // reader itself wires up) before interacting with the toolbar.
    await page.keyboard.press("Escape")

    await page.click('a[title="Reader Options"]')
    await page.click('input[value="Width"]')

    const image = page.locator("#i3 img.reader-image").first()
    await expect(image).toHaveCSS("width", /.+/)
    const widthValue = await image.evaluate((el) => (el as HTMLElement).style.width)
    expect(widthValue).toBe("100%")

    await page.reload()
    await page.keyboard.press("Escape")
    await page.click('a[title="Reader Options"]')
    const widthButton = page.locator('input[value="Width"]')
    await expect(widthButton).toHaveClass(/toggled/)
  })
  // Covers the "stamps cannot be dragged in headless mode" regression: the stamp layer renders
  // inside `#imgLink`, and an anchor with an href is a native drag source, so a drag that started
  // on a stamp began a link drag instead — Chrome fired `pointercancel` on the marker and the
  // stamp stayed put. `#imgLink` now carries `draggable={false}`. Revert that and this test hangs
  // on the unchanged position instead of moving the stamp.
  test("dragging a stamp moves it", async ({ page }) => {
    const id = await uploadArchive(page, "sample.cbz")
    await page.addInitScript(() => localStorage.setItem("readerHeadless", "true"))
    await page.goto(`/reader/${id}`)
    await page.locator("#i3 img.reader-image").first().waitFor({ state: "visible" })
    await page.keyboard.press("Escape")

    const created = await page.request.put(`/api/archives/${id}/stamps/1?content=DragMe&position=30,30`)
    expect(created.ok()).toBeTruthy()
    await page.reload()
    await page.keyboard.press("Escape")

    const marker = page.locator(".marker").first()
    await marker.waitFor({ state: "visible" })
    await marker.scrollIntoViewIfNeeded()
    const box = await marker.boundingBox()
    expect(box).not.toBeNull()

    const startX = box!.x + box!.width / 2
    const startY = box!.y + box!.height / 2
    await page.mouse.move(startX, startY)
    await page.mouse.down()
    for (let step = 1; step <= 5; step += 1) {
      await page.mouse.move(startX + step * 12, startY + step * 9)
    }
    await page.mouse.up()

    await expect
      .poll(async () => {
        const res = await page.request.get(`/api/archives/${id}/stamps/1`)
        const body = (await res.json()) as { result: { content: string; position: string }[] }
        return body.result.find((stamp) => stamp.content === "DragMe")?.position
      })
      .not.toBe("30,30")
  })
})
