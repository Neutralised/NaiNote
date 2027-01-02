import { test, expect, type Page } from '@playwright/test'
import { resolve } from 'node:path'
import PDFDocument from 'pdfkit'
async function blank(page: Page, title = '线性代数', pages = 1) {
  page.on('pageerror', (e) => console.error(e))
  await page.goto('/')
  await page.getByText('新建空白笔记').click()
  await page.getByPlaceholder('未命名笔记').fill(title)
  if (pages > 1) await page.getByLabel('空白页数').fill(String(pages))
  await page.getByText('创建', { exact: true }).click()
  await expect(page.getByText('已保存到本机')).toBeVisible()
}
async function restoreDeleted(page: Page) {
  await page.getByTitle('页面管理', {exact:true}).click()
  await page.getByTitle('恢复批注').first().click()
  await page.getByTitle('关闭页面管理').click()
}
async function stroke(page: Page, vertical = false) {
  const box = (await page.getByLabel('手写画布').boundingBox())!
  const x = box.x + box.width / 2,
    y = box.y + box.width / 4
  await page.mouse.move(x - (vertical ? 0 : 120), y - (vertical ? 60 : 0))
  await page.mouse.down()
  await page.mouse.move(x + (vertical ? 0 : 120), y + (vertical ? 60 : 0), { steps: 15 })
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()
}
function alpha(page: Page) {
  return page
    .getByLabel('已保存笔迹')
    .evaluate(
      (el: HTMLCanvasElement) =>
        el.getContext('2d')!.getImageData(Math.floor(el.width / 2), Math.floor(el.width / 4), 1, 1)
          .data[3],
    )
}
test('ink, local erase, history, reload and tab handoff', async ({ page, context }) => {
  await blank(page)
  await stroke(page)
  await expect.poll(() => alpha(page)).toBe(255)
  // Every sample along the stroke centerline must be solid (no nonzero-winding holes).
  const minCenterAlpha = await page.getByLabel('已保存笔迹').evaluate((el: HTMLCanvasElement) => {
    const ctx = el.getContext('2d')!
    const y = Math.floor(el.width / 4)
    const start = Math.floor(el.width / 2 - 80)
    const end = Math.floor(el.width / 2 + 80)
    const row = ctx.getImageData(start, y, end - start, 1).data
    let min = 255
    for (let i = 3; i < row.length; i += 4) if (row[i] < min) min = row[i]
    return min
  })
  expect(minCenterAlpha).toBe(255)
  await page.getByTitle('局部擦除').click()
  await stroke(page, true)
  await expect.poll(() => alpha(page)).toBe(0)
  await page.getByTitle('撤销').click()
  await expect.poll(() => alpha(page)).toBe(255)
  await page.getByTitle('重做').click()
  await expect.poll(() => alpha(page)).toBe(0)
  await page.getByTitle('撤销').click()
  await expect.poll(() => alpha(page)).toBe(255)
  await page.reload()
  await page.locator('nav .entry').first().click()
  await expect.poll(() => alpha(page)).toBe(255)
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('nav .entry').first().click()
  await expect(other.getByText('在此页编辑')).toBeVisible()
  await appendBlank(page)
  await expect(other.locator('.pager')).toContainText('1 / 2')
  await other.getByTitle('页面管理', { exact: true }).click()
  await other.locator('.panel-jump').nth(1).click()
  await expect(other.locator('.pager')).toContainText('2 / 2')
  await expect(other.getByTitle('删除此页').first()).toBeDisabled()
  await other.getByText('在此页编辑').click()
  await expect(page.getByText('在此页编辑')).toBeVisible()
  await appendBlank(other)
  await expect(page.locator('.pager')).toContainText('2 / 3')
})
test('PDF reference renders annotations and follows internal link', async ({ page }) => {
  page.on('pageerror', (e) => console.error(e))
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await page.getByTitle('下一页').click()
  await expect(page.getByLabel('跳转到原件页')).toBeVisible()
  await expect(page.locator('.pdf-warning')).toContainText('缺少外观')
  await page.getByLabel('跳转到原件页').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await page.getByTitle('PDF 原件', { exact: true }).click()
  await page.getByText('检查原件').click()
  await expect(page.getByText('PDF 原件校验通过')).toBeVisible()
  // Change just the final newline. The PDF is still renderable and the same size.
  await page.evaluate(async () => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const req = indexedDB.open('nainote:local')
      req.onsuccess = () => resolve(req.result)
      req.onerror = () => reject(req.error)
    })
    const tx = db.transaction('assets', 'readwrite')
    const cursor = tx.objectStore('assets').openCursor()
    cursor.onsuccess = () => {
      const pdf: File = cursor.result!.value
      cursor.result!.update(new File([pdf.slice(0, -1), ' '], pdf.name, { type: pdf.type }))
    }
    await new Promise<void>((resolve, reject) => {
      tx.oncomplete = () => resolve()
      tx.onabort = () => reject(tx.error)
    })
    db.close()
  })
  await page.reload()
  await page.locator('nav .entry').first().click()
  await page.getByTitle('下一页').click()
  await expect(page.getByLabel('跳转到原件页')).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
  await page.getByTitle('PDF 原件', { exact: true }).click()
  await page.getByText('检查原件').click()
  await expect(page.getByRole('alert')).toContainText('校验失败')
})

test('workspace rename, trash and restore survive reload', async ({ page }) => {
  await blank(page)
  await page.getByTitle('重命名').click()
  await page.getByPlaceholder('未命名笔记').fill('矩阵')
  await page.getByText('保存', { exact: true }).click()
  await expect(page.locator('header strong')).toHaveText('矩阵')
  await page.getByTitle('移入回收站').click()
  await expect(page.locator('nav .entry')).toHaveCount(0)
  await page.reload()
  await page.getByText('回收站', { exact: true }).click()
  await page.locator('nav .entry').click()
  await expect(page.locator('nav .entry')).toHaveCount(0)
  await page.getByText('返回笔记列表').click()
  await page.locator('nav .entry').click()
  await expect(page.locator('header strong')).toHaveText('矩阵')
})
test('an aborted transaction blocks more edits until the original update is saved', async ({ page }) => {
  await blank(page)
  await abortNextWrite(page)
  await appendBlank(page)
  await expect(page.getByText('重试保存')).toBeVisible()
  await expect(page.getByTitle('添加页面')).toBeDisabled()
  await page.getByText('重试保存').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await page.reload()
  await page.locator('nav .entry').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
})

test('installed Web client starts without the network', async ({ page, context }) => {
  await blank(page)
  await page.evaluate(async () => {
    await navigator.serviceWorker.ready
  })
  await page.waitForFunction(() => !!navigator.serviceWorker.controller)
  await context.setOffline(true)
  await page.reload()
  await page.locator('nav .entry').click()
  await stroke(page)
  await expect.poll(() => alpha(page)).toBe(255)
})

test('switching between new blank notes never renders a black canvas', async ({ page }) => {
  page.on('pageerror', (e) => console.error(e))
  await page.goto('/')
  for (const name of ['空白甲', '空白乙']) {
    await page.getByRole('button', { name: '新建笔记' }).click()
    await page.getByPlaceholder('未命名笔记').fill(name)
    await page.getByText('创建', { exact: true }).click()
    await expect(page.getByText('已保存到本机')).toBeVisible()
  }
  for (let i = 0; i < 4; i++) {
    await page.locator('nav .entry').nth(i % 2).click()
    await expect(page.getByText('已保存到本机')).toBeVisible()
    const box = (await page.locator('.sheet').boundingBox())!
    const png = await page.screenshot({ clip: { x: box.x + 40, y: box.y + 40, width: 100, height: 100 } })
    const rgb = await page.evaluate(async (bytes) => {
      const image = await createImageBitmap(new Blob([Uint8Array.from(bytes)], { type: 'image/png' }))
      const ctx = document.createElement('canvas').getContext('2d')!
      ctx.drawImage(image, 0, 0, 1, 1)
      return [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3)
    }, [...png])
    expect(Math.min(...rgb)).toBeGreaterThan(240)
  }
})

test('live erase updates ink before pointerup and pointercancel restores it', async ({ page }) => {
  await blank(page)
  await stroke(page)
  await expect.poll(() => alpha(page)).toBe(255)
  await page.getByTitle('局部擦除').click()
  const box = (await page.getByLabel('手写画布').boundingBox())!
  const x = box.x + box.width / 2,
    y = box.y + box.width / 4
  await page.mouse.move(x, y - 60)
  await page.mouse.down()
  await page.mouse.move(x, y + 60, { steps: 10 })
  // Must erase live BEFORE mouse.up()!
  await expect.poll(() => alpha(page)).toBe(0)
  // Cancelling the pointer gesture rolls back the previewed erasure.
  await page.getByLabel('手写画布').evaluate((el) => {
    el.dispatchEvent(new PointerEvent('pointercancel', { pointerId: 1, bubbles: true }))
  })
  await page.mouse.up()
  await expect.poll(() => alpha(page)).toBe(255)
})

test('continuous scroll shows multiple pages and zoom renders high-res detail layer', async ({
  page,
}) => {
  await blank(page)
  await stroke(page)
  await appendBlank(page)
  await expect(page.locator('.pager')).toContainText('2 / 2')
  // Both pages are mounted in the continuous scroll container.
  await expect(page.locator('.sheet')).toHaveCount(2)
  // Zoom in to 300% and verify debounced high-res detail layer activates.
  await page.getByTitle('上一页').click()
  for (let i = 0; i < 8; i++) await page.getByTitle('放大').click()
  await expect(page.locator('.pager')).toContainText('300%')
  await expect(page.locator('.detail-layer').first()).toBeVisible()
  await page.locator('.reader').evaluate((pane) => {
    const sheet = pane.querySelector('.sheet')!.getBoundingClientRect()
    const rect = pane.getBoundingClientRect()
    pane.scrollBy(sheet.x + sheet.width / 2 - rect.x - rect.width / 2,
      sheet.y + sheet.width / 4 - rect.y - rect.height / 2)
  })
  const box = (await page.getByLabel('手写画布').first().boundingBox())!
  const x = box.x + box.width / 2, y = box.y + box.width / 4
  const detail = () => page.locator('.detail-layer canvas').first().evaluate((c: HTMLCanvasElement, {x,y}) => {
    const r = c.getBoundingClientRect()
    const sample = (dx: number) => c.getContext('2d')!.getImageData(
      (x + dx - r.left) * c.width / r.width, (y - r.top) * c.height / r.height, 1, 1).data[3]
    return [sample(0), sample(50)]
  }, {x,y})
  // Start erasing immediately after scrolling. The new crop must catch up during the gesture.
  await page.getByTitle('局部擦除').click()
  await page.mouse.move(x, y - 40)
  await page.mouse.down()
  await page.mouse.move(x, y + 40, { steps: 5 })
  await expect.poll(detail).toEqual([0, 255])
  await page.mouse.up()
  await expect(page.getByTitle('撤销')).toBeEnabled()
  await expect.poll(detail).toEqual([0, 255])
  await page.getByTitle('撤销').click()
  await expect.poll(detail).toEqual([255, 255])
  await expect(page.locator('.sheet')).toHaveCount(2)
  // Zoom back to 100% clears detail layer.
  await page.getByTitle('恢复比例').click()
  await expect(page.locator('.detail-layer')).toHaveCount(0)
})

test('blank note page count, translucent color slot persistence, and eraser diameter', async ({
  page,
}) => {
  page.on('pageerror', (e) => console.error(e))
  await page.goto('/')
  await page.getByText('新建空白笔记').click()
  await page.getByPlaceholder('未命名笔记').fill('五页笔记')
  await page.getByLabel('空白页数').fill('0')
  await expect(page.getByText('创建', { exact: true })).toBeDisabled()
  await page.getByLabel('空白页数').fill('5')
  await expect(page.getByText('创建', { exact: true })).toBeEnabled()
  await page.getByText('创建', { exact: true }).click()
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await expect(page.locator('.pager')).toContainText('1 / 5')

  // Click the already-selected Blue slot (index 1) to open the HSV/Hex/Alpha color picker.
  await page.locator('.swatch-btn').nth(1).click()
  await expect(page.getByRole('dialog', { name: '调色板' })).toBeVisible()
  await page.getByLabel('Hex').fill(' #ff0000 ')
  await page.getByLabel('不透明度百分比').fill('0')
  await expect(page.getByRole('button', { name: '确定' })).toBeDisabled()
  await page.getByLabel('不透明度百分比').fill('50')
  await page.getByRole('button', { name: '确定' }).click()
  await expect(page.getByRole('dialog', { name: '调色板' })).toHaveCount(0)

  // Draw a translucent stroke on page 1 and verify alpha is ~128 (neither 0 nor 255).
  const box = (await page.getByLabel('手写画布').first().boundingBox())!
  const x = box.x + box.width / 2,
    y = box.y + box.width / 4
  await page.mouse.move(x - 100, y)
  await page.mouse.down()
  await page.mouse.move(x + 100, y, { steps: 10 })
  await page.mouse.move(x - 100, y, { steps: 10 })
  const preview = await page.locator('.preview-canvas').first().evaluate((canvas: HTMLCanvasElement) => {
    const rect = canvas.getBoundingClientRect()
    const sheet = canvas.parentElement!.getBoundingClientRect()
    const pixel = canvas.getContext('2d')!.getImageData(
      (sheet.left + sheet.width / 2 - rect.left) * canvas.width / rect.width,
      (sheet.top + sheet.width / 4 - rect.top) * canvas.height / rect.height, 1, 1,
    )
    return pixel.data[3] * Number(getComputedStyle(canvas).opacity)
  })
  expect(preview).toBeCloseTo(128, 0)
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()
  const a = await page
    .getByLabel('已保存笔迹')
    .first()
    .evaluate(
      (el: HTMLCanvasElement) =>
        el.getContext('2d')!.getImageData(Math.floor(el.width / 2), Math.floor(el.width / 4), 1, 1)
          .data[3],
    )
  expect(a).toBeGreaterThan(100)
  expect(a).toBeLessThan(160)

  // Switch to partial eraser and adjust diameter slider.
  await page.getByTitle('局部擦除').click()
  await expect(page.getByLabel('橡皮擦直径')).toBeVisible()
  await page.getByLabel('橡皮擦直径').fill('48')
  await expect(page.locator('.size-chip')).toContainText('48 px')

  // Reload and verify custom color slot persisted in localStorage.
  await page.reload()
  await page.locator('nav .entry').first().click()
  await expect(page.locator('.swatch-btn').nth(1)).toHaveAttribute('title', /#80FF0000/)
})

test('scrolling away during pen capture releases the editor and allows writing on the last page', async ({ page }) => {
  await page.goto('/')
  await page.getByText('新建空白笔记').click()
  await page.getByLabel('空白页数').fill('100')
  await page.getByText('创建', { exact: true }).click()
  const first = page.locator('.sheet').first().getByLabel('手写画布')
  await first.hover({ position: { x: 100, y: 100 } })
  await page.mouse.down()
  await page.locator('.reader').evaluate((el) => el.scrollTop = el.scrollHeight)
  await expect(first).toHaveCount(0)
  await page.mouse.up()
  await expect(page.locator('.pager')).toContainText('100 / 100')
  await expect(page.getByTitle('添加页面')).toBeEnabled()
  await page.locator('.sheet').last().getByLabel('手写画布').click()
  await expect(page.getByTitle('撤销')).toBeEnabled()
})

async function pauseSave(page: Page, fail: boolean) {
  await page.evaluate((fail) => {
    const digest = crypto.subtle.digest.bind(crypto.subtle)
    crypto.subtle.digest = async (...args) => {
      crypto.subtle.digest = digest
      await new Promise<void>((resolve) => window.addEventListener('resume-save', () => resolve(), { once: true }))
      if (fail) throw Error('save interrupted')
      return digest(...args)
    }
  }, fail)
  return async () => {
    await page.evaluate(() => window.dispatchEvent(new Event('resume-save')))
    if (fail) {
      await expect(page.getByText('重试保存')).toBeVisible()
      await expect(page.getByTitle('添加页面')).toBeDisabled()
      await page.getByText('重试保存').click()
    }
    await expect(page.getByText('已保存到本机')).toBeVisible()
  }
}

async function openColorPdf(page: Page, brokenLink = false) {
  const pdf = new PDFDocument({ size: [600, 600] })
  const chunks: Buffer[] = []
  pdf.on('data', (data) => chunks.push(data))
  const ready = new Promise<void>((resolve) => pdf.on('end', resolve))
  pdf.rect(0, 0, 300, 600).fill('#000000').rect(300, 0, 300, 600).fill('#4080c0')
  if (brokenLink) {
    // A real indirect reference, but the destination is not a page.
    const invalid = pdf.ref({ Type: 'Font' })
    invalid.end(null)
    const link = { Subtype: 'Link', A: { S: 'GoTo', D: [invalid, 'Fit'] } }
    pdf.annotate(20, 20, 40, 20, link)
  }
  pdf.end()
  await ready
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles({
    name: 'multiply.pdf', mimeType: 'application/pdf', buffer: Buffer.concat(chunks),
  })
}

test('broken PDF link preserves the backdrop for highlighter on append and redraw', async ({ page }) => {
  await openColorPdf(page, true)
  const warning = page.getByText(/链接或批注解析失败/)
  await expect(warning).toBeVisible()
  await page.getByTitle('荧光笔', { exact: true }).click()
  await stroke(page)
  const pixel = () => page.getByLabel('已保存笔迹').evaluate((c: HTMLCanvasElement) =>
    Array.from(c.getContext('2d')!.getImageData(c.width * 0.55, c.width / 4, 1, 1).data),
  )
  await expect.poll(pixel).toEqual([64, 123, 118, 255])
  await page.reload()
  await page.locator('nav .entry').click()
  await expect(warning).toBeVisible()
  await expect.poll(pixel).toEqual([64, 123, 118, 255])
  await page.getByTitle('压感笔').click()
  await page.getByLabel('笔刷粗细').fill('4')
  await stroke(page)
  await expect.poll(pixel).toEqual([53, 83, 205, 255])
})

// Sample the composited screen, including all CSS layers, before and after saving.
async function screenPixels(page: Page, x: number, y: number) {
  const png = await page.screenshot({ clip: { x: x - 50, y, width: 101, height: 1 } })
  return page.evaluate(async (bytes) => {
    const image = await createImageBitmap(new Blob([new Uint8Array(bytes)]))
    const ctx = new OffscreenCanvas(101, 1).getContext('2d')!
    ctx.drawImage(image, 0, 0)
    return [0, 100].flatMap((i) => Array.from(ctx.getImageData(i, 0, 1, 1).data.slice(0, 3)))
  }, [...png])
}

test('highlighter multiplies the actual PDF once per stroke through preview, queue and reload', async ({ page }) => {
  await openColorPdf(page)
  await page.getByTitle('荧光笔', { exact: true }).click()
  const box = (await page.getByLabel('手写画布').boundingBox())!
  const x = Math.round(box.x + box.width / 2), y = Math.round(box.y + box.width / 4)
  const pixels = () => screenPixels(page, x, y)
  async function check(green: number, blue: number) {
    const expected = [0, 0, 0, 64, green, blue]
    await expect.poll(async () => Math.max(...(await pixels()).map((v, i) => Math.abs(v - expected[i])))).toBeLessThanOrEqual(2)
  }
  await check(128, 192)
  const resume = await pauseSave(page, false)
  await page.mouse.move(x - 100, y)
  await page.mouse.down()
  await page.mouse.move(x + 100, y)
  await page.mouse.move(x - 100, y)
  await check(123, 118)
  await page.mouse.up()
  await check(123, 118)
  await page.mouse.down()
  await page.mouse.move(x + 100, y)
  await page.mouse.up()
  await expect(page.getByLabel('待保存笔迹')).toBeVisible()
  await check(118, 72)
  await resume()
  await check(118, 72)
  await page.getByTitle('撤销').click()
  await check(123, 118)
  await page.reload()
  await page.locator('nav .entry').click()
  await expect(page.getByLabel('已保存笔迹')).toBeVisible()
  await check(123, 118)
  await page.getByTitle('压感笔').click()
  await page.getByLabel('笔刷粗细').fill('4')
  await stroke(page)
  await expect.poll(pixels).toEqual([53, 83, 205, 53, 83, 205])
  await page.getByTitle('撤销').click()
  await check(123, 118)
  await page.getByTitle('页面管理', { exact: true }).click()
  await expect.poll(() => page.locator('.thumb-ink').evaluate((c: HTMLCanvasElement) =>
    c.getContext('2d')!.getImageData(c.width * 0.55, c.width / 4, 1, 1).data[2],
  )).toBeCloseTo(118, -1)
  await page.getByTitle('关闭页面管理').click()
  for (let i = 0; i < 8; i++) await page.getByTitle('放大').click()
  await page.locator('.reader').evaluate((pane) => {
    const sheet = pane.querySelector('.sheet')!.getBoundingClientRect()
    const rect = pane.getBoundingClientRect()
    pane.scrollBy(sheet.x + sheet.width / 2 - rect.x - rect.width / 2,
      sheet.y + sheet.width / 4 - rect.y - rect.height / 2)
  })
  const detail = page.locator('.detail-layer canvas').last()
  await expect(detail).toBeVisible()
  const zoomed = (await page.getByLabel('手写画布').boundingBox())!
  const point = { x: zoomed.x + zoomed.width * 0.55, y: zoomed.y + zoomed.width / 4 }
  const detailBlue = () => detail.evaluate((c: HTMLCanvasElement, p) => {
    const rect = c.getBoundingClientRect()
    return c.getContext('2d')!.getImageData((p.x - rect.x) * c.width / rect.width,
      (p.y - rect.y) * c.height / rect.height, 1, 1).data[2]
  }, point)
  await expect.poll(detailBlue).toBeCloseTo(118, -1)
  await page.getByTitle('局部擦除').click()
  await page.getByRole('radio', { name: '仅正片叠底' }).click()
  await page.mouse.move(point.x, point.y)
  await page.mouse.down()
  await expect.poll(detailBlue).toBe(192)
  await page.getByLabel('手写画布').dispatchEvent('pointercancel', { pointerId: 1 })
  await page.mouse.up()
  await expect.poll(detailBlue).toBeCloseTo(118, -1)
})

test('compact toolbar keeps the palette visible and restores the pen on the same sheet', async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 820 })
  await blank(page)
  await expect(page.getByTitle('局部擦除').getByText('局部', { exact: true })).toBeVisible()
  await expect(page.getByTitle('整笔擦除').getByText('整笔', { exact: true })).toBeVisible()
  const colors = page.locator('.swatch > span')
  await expect(colors).toHaveCount(6)
  const palette = () => colors.evaluateAll((nodes) => nodes.map((node) => {
    const rect = node.getBoundingClientRect()
    return rect.width && rect.height && getComputedStyle(node).backgroundColor
  }))
  const initial = await palette()
  expect(new Set(initial).size).toBe(6)
  expect(initial.every(Boolean)).toBe(true)
  await page.getByTitle('朱红', { exact: true }).click()
  await page.getByLabel('笔刷粗细').fill('3')
  await page.getByTitle('荧光笔', { exact: true }).click()
  await stroke(page)
  await expect.poll(() => alpha(page)).toBe(128)
  await page.getByTitle('局部擦除').click()
  const track = page.getByRole('radiogroup', { name: '擦除筛选' })
  const background = await track.evaluate(el => getComputedStyle(el).backgroundColor)
  await expect(track.getByRole('radio', { name: '全部', checked: true })).not.toHaveCSS('background-color', background)
  await page.getByRole('radio', { name: '仅正片叠底' }).click()
  await page.getByTitle('整笔擦除').click()
  await expect(page.getByRole('radio', { name: '仅正片叠底' })).toBeChecked()
  await stroke(page, true)
  await expect.poll(() => alpha(page)).toBe(0)
  await page.getByTitle('压感笔').click()
  await expect(page.getByLabel('笔刷粗细')).toHaveValue('3')
  await expect(page.getByRole('radio', { name: /朱红/ })).toBeChecked()
  expect(await palette()).toEqual(initial)
  await stroke(page)
  await expect.poll(() => alpha(page)).toBe(255)
})

test('highlighter width stays constant at low and high pen pressure in preview and saved ink', async ({ page }) => {
  await blank(page)
  await page.getByTitle('荧光笔', { exact: true }).click()
  const input = page.getByLabel('手写画布')
  const box = (await input.boundingBox())!
  const x = box.x + box.width / 2, y = box.y + box.width / 4
  await page.mouse.move(x - 160, y)
  await page.mouse.down()
  for (const offset of [-120, -40, 40, 120]) {
    await input.dispatchEvent('pointermove', {
      pointerId: 1, pointerType: 'pen', pressure: offset < 0 ? 0.05 : 1,
      clientX: x + offset, clientY: y, buttons: 1,
    })
  }
  const widths = (selector: string) => page.locator(selector).evaluate((c: HTMLCanvasElement, center) => {
    const rect = c.getBoundingClientRect()
    const ctx = c.getContext('2d')!
    return [-80, 80].map((dx) => {
      const data = ctx.getImageData((center + dx - rect.x) * c.width / rect.width, 0, 1, c.height).data
      return data.filter((v, i) => i % 4 === 3 && v > 0).length
    })
  }, x)
  for (const layer of ['.preview-canvas', '[aria-label="已保存笔迹"]']) {
    for (const size of await widths(layer)) expect(Math.abs(size - box.width * 0.025)).toBeLessThan(3)
    if (layer === '.preview-canvas') {
      await page.mouse.move(x + 160, y)
      await page.mouse.up()
      await expect(page.getByLabel('已保存笔迹')).toBeVisible()
    }
  }
})

for (const mode of ['整笔擦除', '局部擦除']) {
  test(`highlighter-only ${mode} preserves the pen during preview, finish and undo`, async ({ page }) => {
    await blank(page)
    await page.getByLabel('笔刷粗细').fill('4')
    await stroke(page)
    await page.getByTitle('荧光笔', { exact: true }).click()
    await stroke(page)
    const colors = () => page.getByLabel('已保存笔迹').evaluate((c: HTMLCanvasElement) => {
      const ctx = c.getContext('2d')!
      return [0, 60].map((dx) => ctx.getImageData(c.width / 2 + dx, c.width / 4, 1, 1).data[2])
    })
    const marked = await colors()
    expect(marked[0]).toBeCloseTo(126, 0)
    await page.getByTitle(mode).click()
    const filter = page.getByRole('radio', { name: '仅正片叠底' })
    await expect(filter).not.toBeChecked()
    await filter.click()
    const box = (await page.getByLabel('手写画布').boundingBox())!
    await page.mouse.move(box.x + box.width / 2, box.y + box.width / 4)
    await page.mouse.down()
    const erased = [205, mode === '整笔擦除' ? 205 : marked[1]]
    await expect.poll(colors).toEqual(erased)
    await page.mouse.up()
    await expect(page.getByText('已保存到本机')).toBeVisible()
    expect(await colors()).toEqual(erased)
    await page.getByTitle('撤销').click()
    await expect.poll(colors).toEqual(marked)
    await page.getByTitle('重做').click()
    await expect.poll(colors).toEqual(erased)
    await page.getByRole('radio', { name: '全部' }).click()
    await stroke(page, true)
    await expect.poll(() => alpha(page)).toBe(0)
  })
}

test('a stale tab changing one preset preserves another tab’s saved width', async ({ page, context }) => {
  await blank(page)
  const other = await context.newPage()
  await blank(other, '几何')
  await page.getByTitle('圆珠笔', { exact: true }).click()
  await page.getByLabel('笔刷粗细').fill('4')
  await page.close()
  await other.getByTitle('荧光笔', { exact: true }).click()
  await other.getByLabel('笔刷粗细').fill('6')
  await other.reload()
  await other.locator('nav .entry').first().click()
  for (const [name, width] of [['圆珠笔', '4'], ['荧光笔', '6']]) {
    await other.getByTitle(name, { exact: true }).click()
    await expect(other.getByLabel('笔刷粗细')).toHaveValue(width)
  }
})

test('a full preference store warns without disabling the active brush', async ({ page }) => {
  await blank(page)
  const failNextWrite = () => page.evaluate(() => {
    const write = Storage.prototype.setItem
    Storage.prototype.setItem = function (key, value) {
      if (key.startsWith('nainote:brush_presets:')) {
        Storage.prototype.setItem = write
        throw new DOMException('full', 'QuotaExceededError')
      }
      write.call(this, key, value)
    }
  })
  await failNextWrite()
  await page.getByLabel('笔刷粗细').fill('4')
  await expect(page.getByRole('alert')).toContainText('无法保存笔刷设置')
  await expect(page.getByLabel('笔刷粗细')).toHaveValue('4')
  await stroke(page)
  await expect.poll(() => alpha(page)).toBe(255)
  await page.getByTitle('圆珠笔', { exact: true }).click()
  await failNextWrite()
  await page.getByLabel('笔刷粗细').fill('3')
  // Saving the ballpoint again must not clear the pressure pen's warning.
  await page.getByLabel('笔刷粗细').fill('2')
  await expect(page.getByRole('alert')).toContainText('无法保存笔刷设置')
  await page.getByTitle('压感笔', { exact: true }).click()
  await page.getByLabel('笔刷粗细').fill('5')
  await expect(page.getByRole('alert')).toBeHidden()
  await page.reload()
  await page.locator('nav .entry').first().click()
  await expect(page.getByLabel('笔刷粗细')).toHaveValue('5')
  await failNextWrite()
  await page.getByLabel('笔刷粗细').fill('3')
  await page.getByLabel('关闭笔刷提示').click()
  await expect(page.getByRole('alert')).toBeHidden()
})

test('brush presets support independent settings, reset, color slots, and normal-only erasing', async ({ page }) => {
  await blank(page)
  // Draw a normal stroke with ballpoint (uniform width, black by default).
  await page.getByTitle('圆珠笔', { exact: true }).click()
  await page.getByLabel('笔刷粗细').fill('4')
  await stroke(page)
  // Switch to highlighter, pick a color slot without losing highlighter selection, draw multiply stroke.
  await page.getByTitle('荧光笔', { exact: true }).click()
  await page.getByTitle('橙黄', { exact: true }).click()
  await expect(page.getByTitle('荧光笔', { exact: true })).toHaveAttribute('aria-pressed', 'true')
  // Open preset popover by clicking active highlighter again, toggle pressure, then reset to defaults.
  await page.getByTitle('荧光笔', { exact: true }).click()
  const dialog = page.getByRole('dialog', { name: '笔刷设置' })
  await expect(dialog).toBeVisible()
  await expect(dialog).toHaveCSS('background-color', 'rgb(255, 255, 255)')
  await dialog.getByLabel('启用压感').check()
  await expect(dialog.getByLabel('启用压感')).toBeChecked()
  await dialog.getByRole('button', { name: '恢复默认' }).click()
  await expect(dialog.getByLabel('启用压感')).not.toBeChecked()
  await expect(dialog.getByLabel('正片叠底')).toBeChecked()
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  await stroke(page)
  // Erase only normal strokes: ballpoint stroke disappears, multiply highlighter remains.
  await page.getByTitle('整笔擦除').click()
  await page.getByRole('radio', { name: '仅普通' }).click()
  await stroke(page, true)
  await expect.poll(() => alpha(page)).toBe(128)
  // Verify ballpoint custom width persists across reload.
  await page.reload()
  await page.locator('nav .entry').first().click()
  await page.getByTitle('圆珠笔', { exact: true }).click()
  await expect(page.getByLabel('笔刷粗细')).toHaveValue('4')
})

test('lasso selects mixed normal and highlighter strokes, translates, erases at new position, and undoes', async ({ page }) => {
  await blank(page)
  const canvas = page.getByLabel('手写画布')
  const box = (await canvas.boundingBox())!
  const cx = box.x + box.width * 0.35
  const cy = box.y + box.width * 0.25
  // Draw a normal stroke and a multiply highlighter stroke at the same position.
  await page.mouse.move(cx - 35, cy)
  await page.mouse.down()
  await page.mouse.move(cx + 35, cy, { steps: 6 })
  await page.mouse.up()
  await page.getByTitle('荧光笔', { exact: true }).click()
  await page.mouse.move(cx - 35, cy + 8)
  await page.mouse.down()
  await page.mouse.move(cx + 35, cy + 8, { steps: 6 })
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()

  const alphaAt = (fx: number, fy: number) =>
    page.getByLabel('已保存笔迹').evaluate(
      (c: HTMLCanvasElement, [u, v]) =>
        c.getContext('2d')!.getImageData(Math.round(c.width * u), Math.round(c.width * v), 1, 1).data[3],
      [fx, fy] as const,
    )
  await expect.poll(() => alphaAt(0.35, 0.25)).toBe(255)

  // Switch to lasso, encircle both strokes, verify selection box appears.
  await page.getByTitle('套索', { exact: true }).click()
  await page.mouse.move(cx - 55, cy - 30)
  await page.mouse.down()
  await page.mouse.move(cx + 55, cy - 30, { steps: 4 })
  await page.mouse.move(cx + 55, cy + 35, { steps: 4 })
  await page.mouse.move(cx - 55, cy + 35, { steps: 4 })
  await page.mouse.up()
  await expect(page.getByLabel('套索选区')).toBeVisible()

  // Drag inside the selection box right by 0.30 page widths (to u=0.65).
  const shift = box.width * 0.3
  await page.mouse.move(cx, cy)
  await page.mouse.down()
  await page.mouse.move(cx + shift, cy, { steps: 8 })
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()
  // Old position is now empty; new position has ink.
  await expect.poll(() => alphaAt(0.35, 0.25)).toBe(0)
  await expect.poll(() => alphaAt(0.65, 0.25)).toBe(255)

  // Undo restores ink to original position.
  await page.getByTitle('撤销').click()
  await expect.poll(() => alphaAt(0.35, 0.25)).toBe(255)
  await expect.poll(() => alphaAt(0.65, 0.25)).toBe(0)

  // Redo moves it back and survives reload.
  await page.getByTitle('重做').click()
  await expect.poll(() => alphaAt(0.65, 0.25)).toBe(255)
  await page.reload()
  await page.locator('nav .entry').first().click()
  await expect.poll(() => alphaAt(0.65, 0.25)).toBe(255)
  await expect.poll(() => alphaAt(0.35, 0.25)).toBe(0)
})

test('lasso splits a partially erased stroke by component, rebinds selection, and undoes atomically', async ({ page }) => {
  await blank(page)
  const canvas = page.getByLabel('手写画布')
  const box = (await canvas.boundingBox())!
  const y = box.y + box.width * 0.25
  // Draw one long horizontal stroke from u=0.15 to u=0.85 at v=0.25.
  await page.mouse.move(box.x + box.width * 0.15, y)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.85, y, { steps: 14 })
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()

  const alphaAt = (fx: number, fy: number) =>
    page.getByLabel('已保存笔迹').evaluate(
      (c: HTMLCanvasElement, [u, v]) =>
        c.getContext('2d')!.getImageData(Math.round(c.width * u), Math.round(c.width * v), 1, 1).data[3],
      [fx, fy] as const,
    )
  await expect.poll(() => alphaAt(0.25, 0.25)).toBe(255)
  await expect.poll(() => alphaAt(0.50, 0.25)).toBe(255)
  await expect.poll(() => alphaAt(0.75, 0.25)).toBe(255)

  // Partially erase the middle (u=0.50), splitting the stroke into two surviving components.
  await page.getByTitle('局部擦除', { exact: true }).click()
  await page.mouse.move(box.x + box.width * 0.50, y - 20)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.50, y + 20, { steps: 6 })
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await expect.poll(() => alphaAt(0.50, 0.25)).toBe(0)
  await expect.poll(() => alphaAt(0.25, 0.25)).toBe(255)
  await expect.poll(() => alphaAt(0.75, 0.25)).toBe(255)

  // Lasso ONLY the left component (u=0.10..0.42).
  await page.getByTitle('套索', { exact: true }).click()
  await page.mouse.move(box.x + box.width * 0.10, y - 30)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.42, y - 30, { steps: 4 })
  await page.mouse.move(box.x + box.width * 0.42, y + 30, { steps: 4 })
  await page.mouse.move(box.x + box.width * 0.10, y + 30, { steps: 4 })
  await page.mouse.up()
  const selBox = page.getByLabel('套索选区')
  await expect(selBox).toBeVisible()
  const selRect = (await selBox.boundingBox())!
  // Selection box must cover ONLY the left component (right edge well left of u=0.55).
  expect(selRect.x + selRect.width).toBeLessThan(box.x + box.width * 0.55)

  // Drag the left component down by +0.25 page widths (to v=0.50).
  const dy = box.width * 0.25
  await page.mouse.move(box.x + box.width * 0.25, y)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.25, y + dy, { steps: 8 })
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()

  // Left moved to v=0.50, old left is empty, right component stayed put at (0.75, 0.25)!
  await expect.poll(() => alphaAt(0.25, 0.25)).toBe(0)
  await expect.poll(() => alphaAt(0.25, 0.50)).toBe(255)
  await expect.poll(() => alphaAt(0.75, 0.25)).toBe(255)

  // Drag the rebound selection a second time by another +0.20 (to v=0.70) without re-lassoing.
  const dy2 = box.width * 0.20
  await page.mouse.move(box.x + box.width * 0.25, y + dy)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.25, y + dy + dy2, { steps: 6 })
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await expect.poll(() => alphaAt(0.25, 0.50)).toBe(0)
  await expect.poll(() => alphaAt(0.25, 0.70)).toBe(255)
  await expect.poll(() => alphaAt(0.75, 0.25)).toBe(255)

  // Undo drag 2, then undo drag 1 in ONE click each -> restores original left component!
  await page.getByTitle('撤销').click()
  await expect.poll(() => alphaAt(0.25, 0.50)).toBe(255)
  await page.getByTitle('撤销').click()
  await expect.poll(() => alphaAt(0.25, 0.25)).toBe(255)
  await expect.poll(() => alphaAt(0.25, 0.50)).toBe(0)
  await expect.poll(() => alphaAt(0.75, 0.25)).toBe(255)

  // Redo drag 1 and reload to verify persistence.
  await page.getByTitle('重做').click()
  await expect.poll(() => alphaAt(0.25, 0.50)).toBe(255)
  await page.reload()
  await page.locator('nav .entry').first().click()
  await expect.poll(() => alphaAt(0.25, 0.50)).toBe(255)
  await expect.poll(() => alphaAt(0.25, 0.25)).toBe(0)
  await expect.poll(() => alphaAt(0.75, 0.25)).toBe(255)
})

function twoPixels(page: Page, label = '已保存笔迹') {
  return page.getByLabel(label).evaluate((c: HTMLCanvasElement) =>
    [0, 50].map((dy) => c.getContext('2d')!.getImageData(c.width / 2,
      c.width / 4 + dy * c.width / c.getBoundingClientRect().width, 1, 1).data[3] > 0))
}

for (const fail of [false, true]) {
  test(`consecutive strokes survive ${fail ? 'a failed save and retry' : 'a slow save'}`, async ({page}) => {
    await blank(page)
    const resume = await pauseSave(page, fail)
    const box = (await page.getByLabel('手写画布').boundingBox())!
    const x = box.x + box.width / 2, y = box.y + box.width / 4
    for (const dy of [0, 50]) {
      await page.mouse.move(x - 40, y + dy)
      await page.mouse.down()
      await page.mouse.move(x + 40, y + dy)
      await page.mouse.up()
    }
    await expect.poll(() => twoPixels(page, '待保存笔迹')).toEqual([true, true])
    await resume()
    await expect.poll(() => twoPixels(page)).toEqual([true, true])
    await page.reload()
    await page.locator('nav .entry').click()
    await expect.poll(() => twoPixels(page)).toEqual([true, true])
  })
}

for (const [mode, fail] of [['局部擦除', false], ['整笔擦除', true]] as const) {
  test(`${mode} preserves gesture order through ${fail ? 'save retry' : 'slow saving'}`, async ({ page }) => {
    await blank(page)
    const box = (await page.getByLabel('手写画布').boundingBox())!
    const x = box.x + box.width / 2, y = box.y + box.width / 4
    await page.mouse.click(x, y)
    await page.mouse.click(x, y + 50)
    await expect.poll(() => twoPixels(page)).toEqual([true, true])
    await page.getByTitle(mode).click()
    const resume = await pauseSave(page, fail)
    await page.mouse.click(x, y)
    await page.mouse.move(x, y + 30)
    await page.mouse.down()
    await page.mouse.move(x, y + 70, { steps: 5 })
    await page.mouse.up()
    await resume()
    await expect.poll(() => twoPixels(page)).toEqual([false, false])
    await page.getByTitle('撤销').click()
    await expect.poll(() => twoPixels(page)).toEqual([false, true])
    await page.getByTitle('重做').click()
    await expect(page.getByText('已保存到本机')).toBeVisible()
    await page.reload()
    await page.locator('nav .entry').click()
    await expect.poll(() => twoPixels(page)).toEqual([false, false])
  })
}

test('concurrent writing in different tabs preserves every dot after reload', async ({ page, context }) => {
  const other = await context.newPage()
  await blank(page, '甲')
  await blank(other, '乙')
  const offsets = Array.from({ length: 40 }, (_, i) => (i - 20) * 10)
  async function write(tab: Page) {
    const box = (await tab.getByLabel('手写画布').boundingBox())!
    for (const dx of offsets) await tab.mouse.click(box.x + box.width / 2 + dx, box.y + box.width / 4)
    await expect(tab.getByText('已保存到本机')).toBeVisible()
  }
  await Promise.all([write(page), write(other)])
  for (const [tab, name] of [[page, '甲'], [other, '乙']] as const) {
    await tab.reload()
    await tab.locator('nav .entry').filter({ hasText: name }).click()
    const missing = () => tab.getByLabel('已保存笔迹').evaluate((c: HTMLCanvasElement, offsets) => {
      const scale = c.width / c.getBoundingClientRect().width
      const ctx = c.getContext('2d')!
      return offsets.filter((dx) => !ctx.getImageData(c.width / 2 + dx * scale, c.width / 4, 1, 1).data[3])
    }, offsets)
    await expect.poll(missing).toEqual([])
  }
})

test('page navigation aligns with the reader padding at both widths', async ({page}) => {
  await blank(page)
  for (let i = 0; i < 2; i++) await appendBlank(page)
  await page.getByTitle('上一页').click()
  await page.locator('.reader').evaluate((pane) => pane.scrollTo(0, pane.scrollHeight))
  await expect(page.locator('.pager')).toContainText('3 / 3')
  for (const width of [1280, 720]) {
    await page.setViewportSize({width, height: 820})
    await page.getByTitle('上一页').click()
    await expect.poll(() => page.locator('.reader').evaluate((pane) => {
      const top = pane.querySelectorAll('.sheet')[1].getBoundingClientRect().top
      return Math.abs(top - pane.getBoundingClientRect().top - parseFloat(getComputedStyle(pane).paddingTop))
    })).toBeLessThan(1)
    await page.getByTitle('下一页').click()
  }
})

test('scrolling within a page cancels the active pen and rolls back a live erase', async ({ page }) => {
  await blank(page)
  await stroke(page)
  for (const erase of [false, true]) {
    if (erase) await page.getByTitle('局部擦除').click()
    const box = (await page.getByLabel('手写画布').boundingBox())!
    const x = box.x + box.width / 2, y = box.y + box.width / 4
    await page.mouse.move(x, y)
    await page.mouse.down()
    if (erase) await expect.poll(() => alpha(page)).toBe(0)
    await page.locator('.reader').evaluate((el) => el.scrollBy(0, 150))
    await page.mouse.move(x + 90, y)
    await page.mouse.up()
    await expect(page.getByTitle('添加页面')).toBeEnabled()
    await expect.poll(() => alpha(page)).toBe(255)
    await page.locator('.reader').evaluate((el) => el.scrollTo(0, 0))
  }
  await page.getByTitle('撤销').click()
  await expect.poll(() => alpha(page)).toBe(0)
})

test('touch pans in pen mode without leaving ink', async ({page, context}) => {
  await blank(page)
  const cdp = await context.newCDPSession(page)
  await cdp.send('Emulation.setTouchEmulationEnabled', {enabled: true})
  for (let i = 0; i < 10; i++) await cdp.send('Input.dispatchTouchEvent', {
    type: i ? 'touchMove' : 'touchStart', touchPoints: [{ x: 650, y: 600 - i * 35 }],
  })
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  await expect.poll(() => page.locator('.reader').evaluate((el) => el.scrollTop)).toBeGreaterThan(100)
  await expect(page.getByTitle('撤销')).toBeDisabled()
})

test('pointer cancellation consumes deferred directory updates', async ({page, context}) => {
  await blank(page)
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('nav .entry').click()
  await page.getByLabel('手写画布').hover({position: { x: 100, y: 100 }})
  await page.mouse.down()
  await other.getByTitle('重命名').click()
  await other.getByPlaceholder('未命名笔记').fill('新标题')
  await other.getByText('保存', {exact:true}).click()
  await expect(other.locator('header strong')).toHaveText('新标题')
  await expect(page.locator('header strong')).toHaveText('线性代数')
  await page.getByLabel('手写画布').dispatchEvent('pointercancel', {pointerId: 1})
  await page.mouse.up()
  await expect(page.locator('header strong')).toHaveText('新标题')
})

test('zoom, panel resizing and rotation keep the selected sheet in view', async ({ page }) => {
  await blank(page, '阅读定位', 5)
  await page.getByTitle('下一页').click()
  await page.getByTitle('下一页').click()
  const third = page.locator('.sheet').nth(2)
  await expect(third).toBeInViewport()
  await page.locator('.reader').dispatchEvent('wheel', { ctrlKey: true, deltaY: -100 })
  await expect(page.getByTitle('恢复比例')).toHaveText('125%')
  await expect(third).toBeInViewport()
  await page.getByTitle('页面管理').click()
  await expect(third).toBeInViewport()
  await page.getByTitle('关闭页面管理').click()
  await expect(third).toBeInViewport()
  await page.getByTitle('顺时针旋转当前页').click()
  await expect.poll(() => third.evaluate((el) => el.clientWidth > el.clientHeight)).toBe(true)
  await expect(third).toBeInViewport()
  await expect(page.locator('.pager')).toContainText('3 / 5')
  for (const i of [1, 3]) {
    const box = (await page.locator('.sheet').nth(i).boundingBox())!
    expect(box.height).toBeGreaterThan(box.width)
  }
})

test('zoom and rotation use the page scrolled into view in the same frame', async ({ page }) => {
  await blank(page, '阅读定位', 3)
  const reader = page.locator('.reader')
  await reader.evaluate((el) => {
    el.scrollTop = el.scrollHeight
    el.dispatchEvent(new WheelEvent('wheel', { ctrlKey: true, deltaY: -100 }))
  })
  await expect(page.getByTitle('恢复比例')).toHaveText('125%')
  await expect(page.locator('.pager')).toContainText('3 / 3')
  await expect(page.locator('.sheet').last()).toBeInViewport()
  await reader.evaluate((el) => {
    el.scrollTop = 0
    document.querySelector<HTMLButtonElement>('[title="顺时针旋转当前页"]')!.click()
  })
  await expect.poll(() => page.locator('.sheet').first().evaluate((el) => el.clientWidth > el.clientHeight)).toBe(true)
  await expect(page.locator('.pager')).toContainText('1 / 3')
})

test('page management rotates ink accurately, reorders, soft-deletes, and restores pages', async ({
  page,
}) => {
  await blank(page, '页管理测试', 2)
  await expect(page.locator('.pager')).toContainText('1 / 2')

  // This off-centre stroke should move from (25%, 20%) to (80%, 25%) clockwise.
  const sheet = page.locator('.sheet').first()
  const box = (await sheet.boundingBox())!
  await page.mouse.move(box.x + box.width * 0.25, box.y + box.height * 0.12)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.25, box.y + box.height * 0.28, { steps: 10 })
  await page.mouse.up()
  await page.getByTitle('顺时针旋转当前页').click()
  const hasInk = (el: HTMLCanvasElement) => {
    const x = Math.floor(el.width * 0.8), y = Math.floor(el.height * 0.25)
    const data = el.getContext('2d')!.getImageData(x - 2, y - 2, 5, 5).data
    return data.some((value, i) => i % 4 === 3 && value > 0)
  }
  const ink = () => sheet.getByLabel('已保存笔迹').evaluate(hasInk)
  await expect.poll(ink).toBe(true)
  const rotated = (await sheet.boundingBox())!
  expect(rotated.width).toBeGreaterThan(rotated.height)
  await page.getByTitle('局部擦除').click()
  await page.mouse.click(rotated.x + rotated.width * 0.8, rotated.y + rotated.height * 0.25)
  await expect.poll(ink).toBe(false)
  await page.getByTitle('撤销').click()
  await expect.poll(ink).toBe(true)

  await page.getByTitle('页面管理').click()
  const panel = page.getByLabel('页面管理')
  await expect(panel).toBeVisible()
  const thumbBox = (await panel.locator('.thumb-box').first().boundingBox())!
  expect(thumbBox.width).toBeGreaterThan(thumbBox.height)
  await expect.poll(() => panel.locator('.thumb-ink').first().evaluate(hasInk)).toBe(true)
  await panel.locator('.panel-item').first().getByTitle('下移一页').click()
  await expect(panel.locator('.panel-item').nth(1)).toContainText('90°')
  await panel.locator('.panel-item').nth(1).getByTitle('删除此页').click()
  await expect(page.locator('.pager')).toContainText('1 / 1')
  await expect(panel).toContainText('已删除页面（1）')
  const deletedInk = panel.locator('.deleted .thumb-ink')
  await expect.poll(() => deletedInk.evaluate(hasInk)).toBe(true)
  await page.reload()
  await page.locator('nav .entry').first().click()
  await page.getByTitle('页面管理').click()
  await expect.poll(() => deletedInk.evaluate(hasInk)).toBe(true)
  await panel.getByTitle('恢复此页').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await expect(panel.locator('.panel-item').nth(1)).toContainText('90°')
  await page.reload()
  await page.locator('nav .entry').first().click()
  await page.getByTitle('下一页').click()
  const restored = page.locator('.sheet').nth(1)
  await expect.poll(() => restored.getByLabel('已保存笔迹').evaluate(hasInk)).toBe(true)
})

test('page history restores erased strokes without counting hidden ink', async ({ page }) => {
  await blank(page)
  await stroke(page)
  await page.getByTitle('整笔擦除').click()
  await stroke(page, true)
  await expect.poll(() => alpha(page)).toBe(0)
  await page.getByTitle('顺时针旋转当前页').click()
  await page.getByTitle('页面管理').click()
  const meta = page.locator('.panel-meta').first()
  await expect(meta).toContainText('90°')
  await expect(meta).not.toContainText('1 笔')
  await page.getByTitle('删除此页').click()
  await expect(page.locator('.pager')).not.toContainText('0 / 0')
  await expect(page.getByTitle('下一页')).toHaveCount(0)
  await expect(page.getByText('＋ 篇首批注')).toHaveCount(0)
  await page.getByTitle('撤销').click()
  await expect(meta).toContainText('90°')
  await page.getByTitle('撤销').click()
  await expect(meta).not.toContainText('90°')
  await page.getByTitle('撤销').click()
  await expect(meta).toContainText('1 笔')
  await expect.poll(() => alpha(page)).toBe(255)
  await page.getByTitle('重做').click()
  await expect(meta).not.toContainText('1 笔')
  await expect.poll(() => alpha(page)).toBe(0)
})

test('structured chapter survives task, undo, deletion and reopen', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.insertText('## **复习**\n- [ ] 题目')

  await expect(page.locator('.md .bold').filter({hasText:'复习'})).toBeVisible()
  await page.getByLabel('完成任务').click()
  await expect(page.getByLabel('完成任务')).toBeChecked()
  await page.getByLabel('撤销笔记操作').click()
  await expect(page.getByLabel('完成任务')).not.toBeChecked()
  await page.getByLabel('重做笔记操作').click()
  await expect(page.getByLabel('完成任务')).toBeChecked()
  await page.getByRole('button',{name:'批注选项'}).click()
  await page.getByText('删除批注').click()
  await restoreDeleted(page)
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(page.getByLabel('完成任务')).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(page.locator('.md .bold').filter({hasText:'复习'})).toBeVisible()
})

async function abortNextWrite(page: Page) {
  await page.evaluate(() => {
    const add = IDBObjectStore.prototype.add
    IDBObjectStore.prototype.add = function (...args) {
      const request = add.apply(this, args)
      if (this.name === 'records') {
        IDBObjectStore.prototype.add = add
        request.onsuccess = () => this.transaction.abort()
      }
      return request
    }
  })
}
test('retry from the Markdown editor persists the same edit once', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()

  await abortNextWrite(page)
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.insertText('只提交一次')
  await page.getByText('重试保存原稿').click()
  await expect(page.getByText('只提交一次', { exact: true })).toBeVisible()
  await expect(page.getByText('已保存到本机', { exact: true })).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(page.getByText('只提交一次', { exact: true })).toHaveCount(1)
})
test('embedded code, equation, local image and ink survive reopening', async ({page})=>{
 await blank(page)
 await page.getByText('＋ 页后批注').click()
 const details=page.locator('.chapters details')
 await page.getByLabel('即时编辑正文').focus()
 await page.keyboard.insertText('甲乙\n```txt\na < b\n**原样**\n```\n$$E=mc^2$$\n尾段')
 await expect(details.locator('img.equation')).toHaveCount(1)
 await page.getByLabel('图片原件').setInputFiles({name:'sample.png',mimeType:'image/png',buffer:Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64')})
 await expect(details.locator('figure img')).toBeVisible()
 await page.getByLabel('即时编辑正文').focus()
 await page.keyboard.press('Control+Home')
 await details.getByRole('button',{name:'插入',exact:true}).click()
 await details.getByRole('button',{name:'手写块',exact:true}).click()
 const block=page.getByLabel('批注手写块')
 await block.scrollIntoViewIfNeeded()
 await block.click()
 await expect(page.getByText('已保存到本机')).toBeVisible()
 const drawn=()=>block.evaluate((el:HTMLCanvasElement)=>el.getContext('2d')!.getImageData(0,0,el.width,el.height).data.some(x=>x>0))
 await expect.poll(drawn).toBeTruthy()
 await details.getByText('移除块').first().click()
 await expect(block).toHaveCount(0)
 await expect(page.getByRole('button',{name:/批注回收站/})).toHaveCount(0)
 await details.getByLabel('撤销笔记操作').click()
 await expect.poll(drawn).toBeTruthy()
 await page.reload();await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
 await expect(details.locator('.fenced:not(.syntax)')).toContainText('**原样**')
 await expect(details.locator('.equation')).toBeVisible()
 await expect(details.locator('figure img')).toBeVisible()
 await expect.poll(drawn).toBeTruthy()
 await page.getByText('完成编辑').click()
 await expect(details.locator('.fixed-page')).toHaveCount(2)
 await details.getByText('编辑 Markdown').click()
 await expect.poll(drawn).toBeTruthy()
})

test('embedded ink block uses active highlighter preset and survives reload', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  const details = page.locator('.chapters details')
  await page.getByLabel('即时编辑正文').focus()
  await details.getByRole('button', { name: '插入', exact: true }).click()
  await details.getByRole('button', { name: '手写块', exact: true }).click()
  await page.getByTitle('圆珠笔', { exact: true }).click()
  await page.getByLabel('笔刷粗细').fill('6')
  const block = page.getByLabel('批注手写块')
  const center = async () => {
    await block.scrollIntoViewIfNeeded()
    const box = (await block.boundingBox())!
    return { x: Math.round(box.x + box.width / 2), y: Math.round(box.y + box.height / 2) }
  }
  const check = async () => {
    const { x, y } = await center()
    // Multiply dark ink and white paper by the same translucent yellow, once each.
    const expected = [36, 41, 34, 255, 245, 157]
    await expect.poll(async () => Math.max(...(await screenPixels(page, x, y)).map((v, i) => Math.abs(v - expected[i])))).toBeLessThanOrEqual(2)
  }
  const base = await center()
  await page.mouse.click(base.x - 50, base.y)
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await page.getByTitle('荧光笔', { exact: true }).click()
  const { x, y } = await center()
  await page.mouse.move(x - 70, y)
  await page.mouse.down()
  await page.mouse.move(x + 70, y)
  await block.dispatchEvent('pointercancel', { pointerId: 1, pointerType: 'mouse' })
  await page.mouse.up()
  await expect.poll(() => screenPixels(page, x, y)).toEqual([36, 43, 56, 255, 255, 255])
  await page.mouse.move(x - 70, y)
  await page.mouse.down()
  await page.mouse.move(x + 70, y, { steps: 5 })
  await page.mouse.move(x - 70, y, { steps: 5 })
  await check()
  await page.mouse.up()
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await check()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await check()
})

test('offline chapter reflows in place and retains ink through reload and undo', async ({
  page,
  context,
}) => {
  await blank(page)
  await page.evaluate(async () => {
    await navigator.serviceWorker.ready
    if (!navigator.serviceWorker.controller)
      await new Promise((resolve) =>
        navigator.serviceWorker.addEventListener('controllerchange', resolve, { once: true }),
      )
  })
  await context.setOffline(true)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.insertText(
    String.raw`# 复习提纲
价格 $10 到 $20，转义 \$a 与 \$b，` +
      '`$code$`' +
      String.raw`
行内 $ x^2 $ 与 \(y=2\) 中文
$$\frac{1}{2}$$
\[\sqrt{x}\]
` +
      '复习笔记 '.repeat(600),
  )
  await expect(page.locator('img.equation')).toHaveCount(4)
  const chapter = page.locator('.chapters details')
  await chapter.getByText('完成编辑').click()
  const sheets = chapter.locator('.fixed-page')
  await expect(sheets.nth(1)).toBeVisible({ timeout: 15000 })
  await sheets.nth(1).scrollIntoViewIfNeeded()
  await page.getByTitle('荧光笔', { exact: true }).click()
  await sheets.nth(1).getByLabel('手写画布').click()
  await page.getByTitle('压感笔').click()
  const first = sheets.first()
  await first.scrollIntoViewIfNeeded()
  const background = first.locator('canvas').first()
  await expect
    .poll(() => background.evaluate((c: HTMLCanvasElement) => c.width))
    .toBeGreaterThan(500)
  await first.getByLabel('手写画布').click()
  const ink = first.getByLabel('已保存笔迹')
  await expect(ink).toBeVisible()
  await page.getByTitle('撤销', { exact: true }).click()
  await expect(ink).toBeHidden()
  await page.getByTitle('重做', { exact: true }).click()
  await expect(ink).toBeVisible()
  page.once('dialog', dialog => dialog.dismiss())
  await chapter.getByText('编辑 Markdown').click()
  await expect(page.getByLabel('即时编辑正文')).toHaveCount(0)
  await expect(ink).toBeVisible()
  page.once('dialog', dialog => dialog.accept())
  await chapter.getByText('编辑 Markdown').click()
  await expect(page.getByText('复习提纲')).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await first.scrollIntoViewIfNeeded()
  await expect(ink).toBeVisible()
  page.once('dialog', dialog => dialog.accept())
  await chapter.getByText('编辑 Markdown').click()
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.press('Control+a')
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.insertText('缩为一页')

  await chapter.getByText('完成编辑').click()
  const remove = chapter.getByText('删除余页')
  await expect(remove).toBeVisible()
  page.once('dialog', (dialog) => dialog.accept())
  await remove.click()
  await expect(sheets).toHaveCount(1)
  await page.getByTitle('撤销', { exact: true }).click()
  await expect(remove).toBeVisible()
  await page.getByTitle('重做', { exact: true }).click()
  await expect(sheets).toHaveCount(1)
  await expect(ink).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await first.scrollIntoViewIfNeeded()
  await expect(ink).toBeVisible()
  await expect(sheets).toHaveCount(1)
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('button.recent').first().click()
  await other.locator('.fixed-page').scrollIntoViewIfNeeded()
  await expect(other.locator('.fixed-page').getByLabel('已保存笔迹')).toBeVisible()
  await other.getByText('查看 Markdown').click()
  await expect(other.getByText('缩为一页')).toBeVisible()
  await expect(chapter).toHaveCount(1)
})

test('switching modes preserves selection, composition and exact math source',async({page})=>{
 await blank(page)
 await page.getByText('＋ 页后批注').click()
 const editor=page.getByLabel('即时编辑正文')
 await editor.focus()
 const cdp=await page.context().newCDPSession(page)
 await cdp.send('Input.imeSetComposition',{text:'pin',selectionStart:3,selectionEnd:3})
 await cdp.send('Input.insertText',{text:'拼音'})
 await expect(editor).toHaveText('拼音')
 await page.keyboard.insertText(String.raw` 😀 $ x $ \(a\) \$ [链接](https://example.org)
尾段`)
 await expect(editor.locator('.equation')).toHaveCount(2)
 await page.keyboard.press('Control+Home'); await page.keyboard.press('Shift+ArrowRight')
 await page.getByRole('button',{name:'源码',exact:true}).click()
 const cm=page.getByLabel('Markdown 源码')
 await expect(cm).toContainText(String.raw`拼音 😀 $ x $ \(a\) \$ [链接](https://example.org)`)
 await expect(cm).toContainText('尾段')
 await page.keyboard.insertText('注')
 await page.getByRole('button',{name:'即时编辑',exact:true}).click()
 await expect(editor).toContainText('注音')
 await expect(editor.locator('.equation')).toHaveCount(2)
 await page.reload();await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
 await expect(editor).toContainText('注音')
})

test('long chapter keeps 200 paragraphs, 30 formulas and five local images responsive',async({page})=>{
  test.setTimeout(60000)
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  const area=page.getByLabel('即时编辑正文')
  await area.focus()
  await page.keyboard.insertText(Array.from({length:200},(_,i)=>'文字'.repeat(25)+(i<30?` $x_{${i}}$`:'')).join('\n'))
  await expect(area.locator('img.equation')).toHaveCount(30)
  for(let i=0;i<5;i++){
    await area.focus();await page.keyboard.press('Control+End')
    await page.getByLabel('图片原件').setInputFiles({name:'sample.png',mimeType:'image/png',buffer:Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64')})
    await expect(area.locator('figure img')).toHaveCount(i+1)
  }
  await area.focus();await page.keyboard.press('Control+End')
  await page.evaluate(()=>{
    const times:number[]=[]
    Object.assign(window,{times})
    document.addEventListener('beforeinput',()=>{const t=performance.now();requestAnimationFrame(()=>requestAnimationFrame(()=>times.push(performance.now()-t)))},true)
  })
  for(let i=0;i<100;i++)await page.keyboard.insertText('字')
  const samples=()=>page.evaluate(()=>(window as unknown as {times:number[]}).times)
  await expect.poll(async()=>(await samples()).length).toBe(100)
  const p95=(await samples()).sort((a,b)=>a-b)[94]
  await expect(area).toContainText('字'.repeat(100))
  const start=Date.now()
  await page.getByRole('button',{name:'源码',exact:true}).click()
  await expect(page.getByLabel('Markdown 源码')).toBeVisible()
  const source=Date.now()-start,t=Date.now()
  await page.getByRole('button',{name:'即时编辑',exact:true}).click()
  await expect(area.locator('img.equation')).toHaveCount(30)
  const instant=Date.now()-t
  console.log({p95,source,instant})
  expect(p95).toBeLessThanOrEqual(100)
  expect(Math.max(source,instant)).toBeLessThanOrEqual(1000)
})

test('editing a single formula leaves the other one rendered and uses host history',async({page})=>{
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  const editor=page.getByLabel('即时编辑正文')
  await editor.focus();await page.keyboard.insertText(String.raw`甲 $x$ 和 \(y\) 完`)
  await expect(editor.locator('.equation')).toHaveCount(2)
  await editor.locator('.equation').first().click()
  await expect(editor.locator('.equation').last()).toBeVisible()
  await page.keyboard.insertText('z^2')
  await page.keyboard.press('Control+End')
  await expect(editor.locator('img[alt="z^2"]')).toBeVisible()
  await page.keyboard.press('Control+z')
  await expect(editor.locator('img[alt="x"]')).toBeVisible()
  await page.keyboard.press('Control+y')
  await expect(editor.locator('img[alt="z^2"]')).toBeVisible()
})


test('top bar retry resumes autosave and writer transfer makes the old chapter read-only', async ({page,context})=>{
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  await abortNextWrite(page)
  const area=page.getByLabel('即时编辑正文')
  await area.focus()
  await page.keyboard.insertText('测试')
  await page.getByRole('button',{name:'重试保存',exact:true}).click()
  await expect(page.getByText('重试保存原稿')).toHaveCount(0)
  await area.focus()
  await page.keyboard.press('Control+End')
  await page.keyboard.insertText(' **后续**')
  await expect(area.locator('.bold')).toContainText('后续')
  const other=await context.newPage()
  await other.goto('/')
  await other.locator('button.recent').first().click()
  await other.getByText('查看 Markdown').click()
  await expect(other.getByLabel('即时编辑正文')).toContainText('测试 **后续**')
  await other.getByText('在此页编辑').click()
  await expect(area).toHaveAttribute('contenteditable','false')
  await other.getByText('编辑 Markdown',{exact:true}).click()
  await expect(other.getByLabel('即时编辑正文')).toHaveAttribute('contenteditable','true')
})

async function moveBlockToStart(page: Page) {
  const up = page.getByText('上移', { exact: true })
  await up.click()
  // Both buttons are disabled during a write, regardless of the block position.
  await expect(page.getByText('移除块', { exact: true })).toBeEnabled()
  await expect(up).toBeDisabled()
}

test('typing before leading ink and immediately deleting the chapter keeps the draft',async({page})=>{
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area=page.getByLabel('即时编辑正文')
  await page.getByRole('button',{name:'插入',exact:true}).click()
  await page.getByRole('button',{name:'手写块',exact:true}).click()
  await moveBlockToStart(page)
  await area.focus()
  await page.keyboard.press('Control+Home')
  await page.keyboard.insertText('新标题')
  await page.getByRole('button',{name:'批注选项'}).click()
  await page.getByText('删除批注').evaluate((b:HTMLElement)=>b.click())
  await restoreDeleted(page)
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(area).toContainText('新标题')
  await expect(page.getByLabel('批注手写块')).toHaveCount(1)
})

test('display math keeps a single live frame and blank space accepts ordinary text', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area = page.getByLabel('即时编辑正文')
  await area.focus()
  await page.keyboard.insertText('$$')
  await page.keyboard.press('Enter')
  const tex = String.raw`\begin{aligned}
&x^2\\
&\mathb{}
\end{aligned}`
  await page.keyboard.insertText(tex)
  const preview = area.locator('.block-preview img')
  await expect(preview).toBeVisible()
  expect(decodeURIComponent((await preview.getAttribute('src'))!)).toContain('fill="red"')
  await page.keyboard.press('ArrowUp')
  await page.keyboard.press('End')
  await page.keyboard.insertText('\\mathrm{')
  await expect(area.locator('.math-error')).toHaveText(/Missing close brace/)
  await expect(preview).toBeVisible()
  await expect(area.locator('.block-source')).toHaveCount(1)
  await page.keyboard.insertText('x}')
  await expect(area.locator('.math-error')).toHaveCount(0)
  await page.getByRole('button',{name:'完成公式编辑'}).click()
  const rendered = area.locator('img.display')
  await expect(rendered).toBeVisible()
  await rendered.click()
  await expect(preview).toBeVisible()
  await page.keyboard.press('Control+Enter')
  await expect(rendered).toBeVisible()
  const rect = (await area.boundingBox())!
  await area.click({position:{x:rect.width-30,y:rect.height-30}})
  await expect(area.locator('.block-source')).toHaveCount(0)
  await page.keyboard.insertText('正文')
  await expect(area).toContainText('$$\n正文',{useInnerText:false})
  await expect(rendered).toBeVisible()
})

test('brackets and menu use the same display editor, including when fixing an error', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area = page.getByLabel('即时编辑正文')
  await area.focus()
  await page.keyboard.insertText('\\[')
  await page.keyboard.press('Enter')
  await page.keyboard.insertText('\\sqrt{')
  await expect(area.locator('.block-preview .math-error')).toBeVisible()
  await page.keyboard.press('Control+Enter')
  await area.locator('.math-error.display').click()
  await expect(area.locator('.block-source')).toHaveCount(1)
  await page.keyboard.press('Control+Enter')
  await expect(area.locator('.math-error.display')).toBeVisible()
  await page.keyboard.press('ArrowLeft')
  await expect(area.locator('.block-source')).toHaveCount(1)
  await page.keyboard.press('Delete')
  await expect(area.locator('.block-source')).toHaveText('\\[\n\\sqrt{\n\\]')
  await page.keyboard.press('Control+Enter')
  await area.locator('.math-error.display').click()
  await page.keyboard.insertText('x^2')
  await expect(area.locator('.block-preview img')).toBeVisible()
  await page.keyboard.press('Control+Enter')
  await expect(area.locator('img.display')).toBeVisible()
  await page.getByRole('button',{name:'插入',exact:true}).click()
  await page.getByRole('button',{name:'独立公式'}).click()
  await expect(area.locator('.block-source')).toHaveCount(1)
  await expect(area.locator('.block-preview img')).toBeVisible()
  await expect(area.locator('img.display')).toHaveCount(1)
  await page.keyboard.press('ArrowLeft')
  await page.keyboard.press('Backspace')
  await expect(area.locator('.block-source')).toHaveText('$$x^2$$')
  await page.keyboard.press('Control+Enter')
  await page.keyboard.insertText('下一行')
  await expect(area.locator('img.display')).toHaveCount(2)
  await expect(area).toContainText('$$x^2$$\n下一行')
})

for (const formula of ['$n$', String.raw`\(n\)`]) {
  test(`inline ${formula} has a visible caret on both delimiters in both directions`, async ({page}) => {
    await blank(page)
    await page.getByText('＋ 篇首批注').click()
    const area = page.getByLabel('即时编辑正文')
    await area.focus()
    const text = `甲乙${formula}丙丁`
    await page.keyboard.insertText(text)
    await expect(area.locator('img.equation')).toBeVisible()
    await page.keyboard.press('Control+Home')
    for (let i = 0; i <= text.length * 2; i++) {
      const at = Math.min(i, text.length * 2 - i)
      await expect.poll(() => area.evaluate(el => {
        const caret = getSelection()!.getRangeAt(0)
        const prefix = caret.cloneRange()
        prefix.selectNodeContents(el)
        prefix.setEnd(caret.endContainer, caret.endOffset)
        return [prefix.toString().length, caret.getBoundingClientRect().height > 0,
          !!document.querySelector('.inline-preview img')]
      })).toEqual([at, true, at >= 2 && at <= 2 + formula.length])
      if(i < text.length * 2) await page.keyboard.press(i < text.length ? 'ArrowRight' : 'ArrowLeft')
    }
    await expect(area).toHaveText(text)
  })
}

test('display math survives a saved empty pair, typing, Enter and full-row hit testing', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area = page.getByLabel('即时编辑正文')
  await area.focus()
  await page.keyboard.insertText('$$')
  await page.keyboard.press('Enter')
  const preview = area.locator('.block-preview')
  await expect(preview).toBeVisible()
  const saved = () => expect(page.getByText('已保存到本机')).toBeVisible()
  await saved()
  await page.keyboard.insertText(String.raw`\sum_{i=1}^{n}\varphi(i)`)
  await saved()
  await page.keyboard.insertText('1')
  await saved()
  await expect(preview.locator('img')).toBeVisible()
  await expect(area).toBeFocused()
  await page.keyboard.press('Enter')
  const row = area.locator('.display-row')
  await expect(row.locator('img.display')).toBeVisible()
  await page.keyboard.insertText('下方正文')
  await expect(area).toContainText('$$\n下方正文')
  await saved()
  expect(await area.evaluate(el=>getComputedStyle(el,'::before').content)).toBe('none')
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(row).toBeVisible()
  const box = (await row.boundingBox())!
  expect(box.width).toBeCloseTo((await area.boundingBox())!.width,0)
  for (const x of [3,box.width-3]) {
    await row.hover({position:{x,y:box.height/2}})
    await expect(row).toHaveCSS('background-color','rgb(244, 245, 247)')
    await row.click({position:{x,y:box.height/2}})
    await expect(preview).toBeVisible()
    await page.keyboard.press('Control+Enter')
    await expect(row).toBeVisible()
  }
  await expect(area).toContainText('下方正文')
})

test('inline formula stays editable across autosave and reopens with the new value', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area = page.getByLabel('即时编辑正文')
  await area.focus()
  await page.keyboard.insertText('给定一个长为$n$的序列')
  await area.locator('.equation').click()
  await page.keyboard.insertText('n + 1')
  await expect(page.locator('.inline-preview img')).toHaveAttribute('alt', 'n + 1')
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await expect(page.locator('.md [role=alert]')).toHaveCount(0)
  await expect(page.locator('.inline-preview img')).toBeVisible()
  await page.keyboard.press('Control+End')
  await expect(area.locator('img.equation')).toHaveAttribute('alt', 'n + 1')
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(area.locator('img.equation')).toHaveAttribute('alt', 'n + 1')
})

test('empty C++ fence remains editable after folding and reopening', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  const area = page.getByLabel('即时编辑正文')
  const code = area.locator('.fenced')
  await area.focus()
  await page.keyboard.insertText('```cpp')
  await page.keyboard.press('Enter')
  await page.keyboard.type('```')
  await expect(code).toBeVisible()
  await expect(area.getByLabel('代码语言')).toHaveValue('cpp')
  await page.locator('.chapters summary').click()
  await expect(area).toBeHidden()
  await page.locator('.chapters summary').click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await code.click()
  const value = '#include <iostream>\nusing namespace std;\n\nint main() {\n    return 0;\n}'
  await page.keyboard.insertText(value)
  await expect(code).toHaveText(value)
  await expect.poll(() => page.evaluate(() =>
    Array.from(CSS.highlights.get('nn-keyword') ?? [], range => range.toString()),
  )).toContain('return')
  expect((await code.boundingBox())!.width).toBeCloseTo((await area.boundingBox())!.width,0)
  await page.keyboard.press('Control+Enter')
  await page.keyboard.insertText('后续正文')
  await expect(area).toContainText('```\n后续正文')
  await page.getByText('源码', {exact:true}).click()
  await expect(page.getByLabel('Markdown 源码')).toContainText('```cpp')
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(code).toHaveText(value)
  await expect(area).toContainText('后续正文')
  const language = area.getByLabel('代码语言')
  await language.fill('c++')
  await language.press('Enter')
  await expect(code).toHaveAttribute('data-language', 'c++')
  await expect(code).toHaveText(value)
})

test('handwriting retains the editor code background and keyword colors across pages', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area = page.getByLabel('即时编辑正文')
  await area.focus()
  const lines = 'using namespace std;\n\treturn 0; // 中文注释\n'.repeat(23)
  await page.keyboard.insertText('```cpp\n' + lines + 'return 1;\n```')
  const style = await area.locator('.fenced').evaluate(el => {
    const css = getComputedStyle(el)
    return [css.backgroundColor, css.getPropertyValue('--code-keyword')].map(color => {
      const ctx = document.createElement('canvas').getContext('2d')!
      ctx.fillStyle = color
      ctx.fillRect(0,0,1,1)
      return [...ctx.getImageData(0,0,1,1).data].slice(0,3)
    })
  })
  await page.getByText('完成编辑').click()
  const sheets = page.locator('.fixed-page')
  await expect(sheets).toHaveCount(2,{timeout:15000})
  for (const sheet of await sheets.all()) {
    await sheet.scrollIntoViewIfNeeded()
    await expect.poll(() => sheet.locator('canvas').first().evaluate((c: HTMLCanvasElement, colors) => {
      if (!c.width || !c.height) return false
      const pixels = c.getContext('2d')!.getImageData(0,0,c.width,c.height).data
      return colors.every(rgb => {
        let count = 0
        for (let i = 0; i < pixels.length; i += 4) {
          if (Math.abs(pixels[i] - rgb[0]) < 5 && Math.abs(pixels[i+1] - rgb[1]) < 5 &&
            Math.abs(pixels[i+2] - rgb[2]) < 5 && ++count > 10) return true
        }
        return false
      })
    }, style)).toBe(true)
  }
})

test('only one chapter edits across scrolling, switching and returning home', async ({page}) => {
  await blank(page)
  const area = page.getByLabel('即时编辑正文')
  await page.getByText('＋ 篇首批注').click()
  await area.focus()
  await page.keyboard.insertText('开头原稿')
  await page.getByText('＋ 页后批注').scrollIntoViewIfNeeded()
  await expect(area).not.toBeInViewport()
  await area.scrollIntoViewIfNeeded()
  await expect(area).toHaveText('开头原稿')
  await page.getByText('＋ 页后批注').click()
  await expect(page.locator('.fixed-page')).toHaveCount(1)
  await expect(area).toHaveCount(1)
  await area.focus()
  await page.keyboard.insertText('结尾原稿')
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(area).toHaveText('开头原稿')
  await page.keyboard.press('End')
  await page.keyboard.insertText('更新')
  await page.locator('.brand').click()
  await page.locator('button.recent').first().click()
  await expect(page.locator('.fixed-page')).toHaveCount(2)
  await expect(area).toHaveCount(0)
  await page.getByText('编辑 Markdown',{exact:true}).first().click()
  await expect(area).toContainText('开头原稿更新')
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(area).toHaveText('结尾原稿')
})

test('unpublished chapters recover on visibility and layout failure keeps the draft', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  const area = page.getByLabel('即时编辑正文')
  await expect(area).toBeFocused()
  await page.keyboard.insertText('断开后恢复')
  // The service worker may already have cached the font, bypassing network routes.
  await page.evaluate(() => {
    const original = window.fetch
    window.fetch = async (...args) => String(args[0]).includes('NotoSansSC')
      ? new Response(null, { status: 503 }) : original(...args)
  })
  page.once('dialog', dialog => dialog.dismiss())
  await page.getByText('完成编辑').click()
  await expect(page.getByRole('status').filter({hasText:'离线字体不可用'})).toBeVisible()
  await expect(area).toHaveText('断开后恢复')
  await page.addInitScript(() => {
    const original = window.fetch
    const gate = new Promise<void>(resolve => window.addEventListener('resume-layout', () => resolve(), { once: true }))
    window.fetch = async (...args) => {
      if (String(args[0]).includes('NotoSansSC')) await gate
      return original(...args)
    }
  })
  await page.reload()
  await page.locator('button.recent').first().click()
  await expect(page.getByText('尚未排版')).toBeAttached()
  await expect(area).toHaveCount(0)
  await page.locator('.chapters summary').scrollIntoViewIfNeeded()
  await expect(page.getByText('正在生成手写页…')).toBeVisible()
  const canvas = page.getByLabel('手写画布')
  await canvas.evaluate(el => el.scrollIntoView({block:'center'}))
  const box = (await canvas.boundingBox())!
  await page.mouse.move(box.x + 100, box.y + box.height / 2)
  await page.mouse.down()
  await page.evaluate(() => window.dispatchEvent(new Event('resume-layout')))
  await page.mouse.move(box.x + 140, box.y + box.height / 2, {steps:8})
  await page.mouse.up()
  await expect(page.getByLabel('已保存笔迹').first()).toBeVisible()
  await expect(page.locator('.fixed-page')).toHaveCount(1)
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(area).toHaveText('断开后恢复')
})

test('mixed page manager moves whole chapters and expands a folded sheet without renumbering', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').fill('向量空间')
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toHaveCount(1)
  await page.getByTitle('页面管理',{exact:true}).click()
  const panel = page.getByRole('region',{name:'页面管理'})
  await expect(panel.locator('.panel-item')).toHaveCount(3)
  await panel.getByTitle('整章上移').click()
  await expect(panel.locator('.panel-item').first()).toContainText('向量空间')
  await page.locator('.chapters summary').click()
  await expect(page.locator('.fixed-page')).toHaveCount(0)
  await expect(page.locator('.pager')).toContainText('/ 2')
  await panel.getByTitle('上移一页').click()
  await expect(panel.locator('.panel-item').first()).toContainText('空白页')
  await expect(page.locator('.fixed-page')).toHaveCount(0)
  await panel.getByTitle('下移一页').click()
  await expect(panel.locator('.panel-item').first()).toContainText('向量空间')
  await panel.getByText('第 1 页',{exact:true}).click()
  await expect(page.locator('.fixed-page')).toBeInViewport()
  await panel.getByTitle('删除整章').click()
  await expect(page.locator('.pager')).toContainText('/ 1')
  await panel.getByTitle('恢复批注').click()
  await expect(page.locator('.pager')).toContainText('/ 2')
  await expect(panel.locator('.panel-item').first()).toContainText('向量空间')
})

test('Markdown starts without a canvas, reopens as handwriting and accepts an ordinary page', async ({page}) => {
  await page.goto('/')
  await page.getByText('新建空白笔记').click()
  await page.getByLabel('起始内容').selectOption({label:'Markdown'})
  await page.getByPlaceholder('未命名笔记').fill('纯文本')
  await page.getByText('创建',{exact:true}).click()
  await page.getByLabel('即时编辑正文').fill('初始正文')
  await expect(page.locator('.page-slot')).toHaveCount(0)
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toHaveCount(1)
  await page.reload()
  await page.locator('button.recent').first().click()
  await expect(page.locator('.fixed-page')).toHaveCount(1)
  await appendBlank(page)
  await expect(page.locator('.pager')).toContainText('2 / 2')
})

test('UTF-8 Markdown import is atomic and does not fetch external images', async ({page}) => {
  const requests: string[]=[]
  await page.route('https://example.org/**',route=>{requests.push(route.request().url());return route.abort()})
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  const file = page.locator('input[type=file]')
  await file.setInputFiles({name:'bad.md', mimeType:'text/markdown', buffer:Buffer.from([0xff,0x80])})
  await expect(page.getByText(/无法读取文件，请选择 UTF-8/)).toBeVisible()
  await expect(page.locator('button.recent')).toHaveCount(0)
  await file.setInputFiles({name:'积分.md', mimeType:'text/markdown', buffer:Buffer.from('\uFEFF# 数学\r\n$x$\r\n![例图](https://example.org/x.png)')})
  await expect(page.getByLabel('即时编辑正文')).toContainText('数学')
  await expect(page.locator('.page-slot')).toHaveCount(0)
  await expect(page.locator('img.equation')).toHaveCount(1)
  await expect(page.getByLabel('即时编辑正文')).toContainText('https://example.org/x.png')
  expect(requests).toEqual([])
})

test('Markdown opens only explicit external links and preserves them on the fixed PDF', async ({page}) => {
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles({name:'链接.md', mimeType:'text/markdown', buffer:Buffer.from('[讲义](https://example.org/notes) [不允许](javascript:alert)')})
  await page.locator('.md .link').first().click()
  await expect(page.getByRole('button',{name:'打开链接'})).toBeVisible()
  await page.evaluate(()=>{ window.open = url => {document.body.dataset.open=String(url);return null} })
  await page.getByRole('button',{name:'打开链接'}).click()
  await expect(page.locator('body')).toHaveAttribute('data-open','https://example.org/notes')
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  await expect(page.locator('.fixed-page a')).toHaveCount(0)
  await page.getByTitle('阅读与链接',{exact:true}).click()
  await expect(page.locator('.fixed-page a').first()).toHaveAttribute('href','https://example.org/notes')
  await expect(page.locator('.fixed-page a:not([href="https://example.org/notes"])')).toHaveCount(0)
})

test('a portrait JPEG with EXIF orientation remains visible after reopening', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  const data = await page.evaluate(() => {
    const canvas = document.createElement('canvas')
    canvas.width = 320
    canvas.height = 240
    return canvas.toDataURL('image/jpeg').split(',')[1]
  })
  const jpeg = Buffer.from(data, 'base64')
  const exif = Buffer.from('ffe1002245786966000049492a0008000000010012010300010000000600000000000000', 'hex')
  await page.getByLabel('图片原件', {exact:true}).setInputFiles({
    name: 'portrait.jpg', mimeType: 'image/jpeg', buffer: Buffer.concat([jpeg.subarray(0, 2), exif, jpeg.subarray(2)]),
  })
  const image = page.locator('figure img')
  await expect(image).toHaveJSProperty('naturalWidth', 240)
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(image).toHaveJSProperty('naturalHeight', 320)
})

test('missing image repair rejects different bytes and retains the original block',async({page})=>{
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  const original={name:'sample.png',mimeType:'image/png',buffer:Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64')}
  await page.getByLabel('图片原件',{exact:true}).setInputFiles(original)
  await expect(page.locator('figure img')).toBeVisible()
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toBeVisible()
  await page.evaluate(async()=>{
    const db=await new Promise<IDBDatabase>(resolve=>{const r=indexedDB.open('nainote:local');r.onsuccess=()=>resolve(r.result)})
    const tx=db.transaction('assets','readwrite'), cursor=tx.objectStore('assets').openCursor()
    cursor.onsuccess=()=>{const c=cursor.result;if(!c)return;if(c.value.type!=='application/pdf')c.delete();c.continue()}
    await new Promise<void>(resolve=>{tx.oncomplete=()=>resolve()});db.close()
  })
  await page.getByText('编辑 Markdown',{exact:true}).click()
  const picker=page.getByLabel('补回图片原件')
  await picker.setInputFiles(resolve('src-tauri/icons/icon.png'))
  await expect(page.getByText(/所选图片与原件不一致/)).toBeVisible()
  await picker.setInputFiles(original)
  await expect(page.locator('figure img')).toBeVisible()
  await expect(page.locator('figure')).toHaveCount(1)
})

test('a one-page Markdown PDF cannot change the page count of the open courseware', async ({page}) => {
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await page.getByText('＋ 页后批注').first().click()
  await page.getByLabel('即时编辑正文').fill('第一个小节')
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  await page.getByTitle('页面管理',{exact:true}).click()
  await page.getByText('第 3 页',{exact:true}).click()
  await page.getByTitle('关闭页面管理').click()
  await page.setViewportSize({width:1700,height:900})
  for (let i=0;i<6;i++) await page.getByTitle('放大',{exact:true}).click()
  await page.getByTitle('阅读与链接').click()
  await expect(page.getByLabel('跳转到原件页')).toBeVisible()
  await expect(page.locator('.page-slot').last().locator('.detail-layer canvas').first()).toBeVisible()
  await expect(page.getByText(/渲染失败|预览失败/)).toHaveCount(0)
})

test('chapter toolbar scrolls away with the start of a long draft', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').fill('正文\n'.repeat(160))
  const bar = page.locator('.md-bar')
  for (const mode of ['源码', '即时编辑']) {
    await bar.scrollIntoViewIfNeeded()
    await bar.getByRole('button', { name: mode, exact: true }).click()
    await page.locator('.reader').evaluate(el => {
      el.scrollTop += el.querySelector('.md-bar')!.getBoundingClientRect().top - el.getBoundingClientRect().top + 300
    })
    await expect.poll(() => bar.evaluate(el => el.getBoundingClientRect().bottom - el.closest('.reader')!.getBoundingClientRect().top)).toBeLessThanOrEqual(0)
  }
})

test('link actions open beside a link far below the toolbar', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles({name:'长文.md',mimeType:'text/markdown',buffer:Buffer.from('正文\n'.repeat(100)+'[讲义](https://example.org)')})
  await page.locator('.md .link').click()
  await expect(page.getByRole('button',{name:'打开链接'})).toBeInViewport()
  await expect(page.locator('.md-bar')).not.toBeInViewport()
})

async function appendBlank(page: import('@playwright/test').Page) {
  await page.getByTitle('添加页面').click()
  await page.getByRole('button',{name:'纯手写页'}).click()
}
test('insert whole Markdown pages and handwriting between adjacent drafts', async ({page}) => {
  await blank(page)
  for (const text of ['甲','乙']) {
    await page.getByTitle('添加页面').click()
    await page.getByRole('button',{name:'Markdown 页面'}).click()
    await page.getByLabel('即时编辑正文').fill(text)
  }
  await page.getByTitle('添加页面').click()
  await page.getByLabel('插入位置').selectOption({index:2})
  await page.getByRole('button',{name:'纯手写页'}).click()
  await expect(page.locator('[data-chapter] summary')).toHaveCount(0)
  await expect(page.locator('[data-chapter] .mode-row')).toHaveCount(2)
  await expect(page.locator('.page-slot')).toHaveCount(2)
  expect(await page.locator('.page-slot,[data-chapter]').evaluateAll(nodes=>nodes.map(n=>n.tagName))).toEqual(['DIV','SECTION','DIV','SECTION'])
})

test('handwriting, standalone Markdown and annotation paper share both edges at every zoom', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 900 })
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').fill('注释')
  await page.getByTitle('添加页面').click()
  await page.getByRole('button', { name: 'Markdown 页面' }).click()
  await page.getByLabel('即时编辑正文').fill('正文')
  await page.getByText('完成编辑').click()
  const sheets = page.locator('.reading-slot .sheet')
  await expect(sheets).toHaveCount(3)
  const checkEdges = async () => {
    const edges = await sheets.evaluateAll(nodes => nodes.map(node => {
      const { left, right } = node.getBoundingClientRect()
      return [left, right]
    }))
    expect(edges.slice(1)).toEqual([edges[0], edges[0]])
    return edges[0][1] - edges[0][0]
  }
  const width = await checkEdges()
  await page.getByTitle('放大', { exact: true }).click()
  expect(await checkEdges()).toBeGreaterThan(width)
  await page.getByTitle('页面管理', { exact: true }).click()
  await checkEdges()
  await page.setViewportSize({ width: 760, height: 820 })
  await checkEdges()
})

test('moving an annotation past a standalone page does not duplicate its insertion action', async ({page}) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').fill('注释')
  await page.getByTitle('添加页面').click()
  await page.getByRole('button',{name:'Markdown 页面'}).click()
  await page.getByLabel('即时编辑正文').fill('正文')
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toHaveCount(2)
  await page.getByTitle('页面管理',{exact:true}).click()
  await page.getByTitle('整章下移').first().click()
  await expect(page.locator('summary').last()).toContainText('页间批注')
  await expect(page.getByText('＋ 页后批注')).toHaveCount(1)
})

test('indented Kotlin fences, inline code and thematic rules stay structured after reopening',async({page})=>{
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  const source='- 列表\n    中文`foo()`与`` x ` y ``\n    ````kotlin\n    val a = "***"\n    ````\n***\n\n---\n标题\n---'
  await page.locator('input[type=file]').setInputFiles({name:'列表.md', mimeType:'text/markdown',buffer:Buffer.from(source)})
  async function check() {
    await expect(page.locator('.md .fenced')).toHaveText('    val a = "***"')
    await expect(page.locator('.md .code')).toHaveCount(2)
    await expect(page.locator('.md-rule')).toHaveCount(2)
    await expect(page.locator('.md .heading')).toHaveText('标题')
    await expect(page.getByLabel('代码语言')).toHaveValue('kotlin')
  }
  await check()
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await check()
  await page.getByText('源码',{exact:true}).click()
  expect(await page.locator('.cm-line').allTextContents()).toEqual(source.split('\n'))
})

test('offline fixed Markdown embeds emoji glyphs in prose and code', async ({page,context}) => {
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.evaluate(() => navigator.serviceWorker.ready.then(() => true))
  await context.setOffline(true)
  const sample='✅ ❌ ⚠️ ① → ★ 👍🏽 🧑🏽‍🔧 🇨🇳 1️⃣'
  await page.locator('input[type=file]').setInputFiles({name:'符号.md',mimeType:'text/markdown',buffer:Buffer.from(`- 中文 ${sample}\n\n`+'`✅`\n```kotlin\nval key = 1️⃣\n// '+sample+'\n```')})
  await expect(page.getByLabel('即时编辑正文')).toBeFocused()
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  const embedded = await page.evaluate(async () => {
    const db = await new Promise<IDBDatabase>(resolve => {
      const request = indexedDB.open('nainote:local')
      request.onsuccess = () => resolve(request.result)
    })
    const files = await new Promise<File[]>(resolve => {
      const request = db.transaction('assets').objectStore('assets').getAll()
      request.onsuccess = () => resolve(request.result)
    })
    db.close()
    return new TextDecoder().decode(await files[0].arrayBuffer()).includes('NotoEmoji')
  })
  expect(embedded).toBe(true)
  await page.reload()
  await page.locator('button.recent').first().click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
})

test('Markdown table cells keep source, links, formatting and edits across PDF publication', async ({page})=>{
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  const source=['# 资料索引','','| 用途 | 文件 | 阅读提示 |','|:---|:---:|---:|',
    '| Android | [开发计划](./android/plan.md) | 从**本地**起步 |',
    '| 🚀 | `x|y` | a\\|b<br>下一行 |','| 公式 | $x^2$ | [资料][site] |','',
    'H~2~O X^2^ <u>下划线</u> [^fn]','[^fn]: 正文 还有文字','[^fn] 参见 [注]: 内容','[site]: https://example.org'].join('\n')
  await page.locator('input[type=file]').setInputFiles({name:'资料.md',mimeType:'text/markdown',buffer:Buffer.from(source)})
  const rows=page.locator('.table-row')
  await expect(rows).toHaveCount(4)
  await expect(rows.first().locator(':scope>span')).toHaveText(['用途','文件','阅读提示'])
  await expect(rows.nth(1).locator('.relative')).toHaveAttribute('title','./android/plan.md')
  await expect(rows.nth(1).locator('.bold')).toHaveText('本地')
  await expect(rows.nth(2).locator('.code')).toHaveText('x|y')
  await expect(rows.nth(2).locator('br')).toHaveCount(1)
  await expect(rows.nth(3).locator('img')).toHaveAttribute('alt','x^2')
  await expect(rows.nth(3).locator('.link')).toHaveAttribute('title','https://example.org')
  await expect(page.locator('.md .sub')).toHaveText('2')
  await expect(page.locator('.md .sup')).toHaveText(['2','fn','fn','fn'])
  await expect(page.locator('.md .sup + .syntax')).toHaveText(['^', ']', ']:', ']'])
  await expect(page.locator('.md .underline')).toHaveText('下划线')
  await rows.nth(1).locator(':scope>span').last().click()
  await expect(page.locator('.table-source')).toContainText('从**本地**')
  await page.keyboard.insertText('先')
  await expect(rows.nth(1)).toContainText('先从本地')
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(rows.nth(1)).toContainText('先从本地')
  await page.getByText('源码',{exact:true}).click()
  expect(await page.locator('.cm-line').allTextContents()).toEqual(source.replace('从**','先从**').split('\n'))
})

test('Markdown table wraps a long cell across fixed sheets',async ({page})=>{
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  const source='编号 | 内容\n---|---\n1 | '+ '多行内容'.repeat(300)+'结束\n2 | 最后一行'
  await page.locator('input[type=file]').setInputFiles({name:'跨页.md',mimeType:'text/markdown',buffer:Buffer.from(source)})
  await expect(page.locator('.table-row')).toHaveCount(3)
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toHaveCount(2)
})

test('nested table markup hides adjacent delimiters and keeps email and compact URLs actionable', async ({page})=>{
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  const source='格式|地址\n---|---\n|<u>~a~</u>|<user@example.org>|\n|<u>[文档](./a.md)</u>|https://example.org|'
  await page.locator('input[type=file]').setInputFiles({name:'嵌套.md',mimeType:'text/markdown',buffer:Buffer.from(source)})
  const rows=page.locator('.table-row')
  await expect(rows).toHaveCount(3)
  expect(await rows.nth(1).locator(':scope>span').allTextContents()).toEqual(['a','user@example.org'])
  expect(await rows.nth(2).locator(':scope>span').allTextContents()).toEqual(['文档','https://example.org'])
  await expect(rows.nth(1).locator('.link')).toHaveAttribute('title','mailto:user@example.org')
  await expect(rows.nth(2).locator('.link')).toHaveAttribute('title','https://example.org')
})

async function openDraft(page: Page, text: string) {
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles({name:'正文.md',mimeType:'text/markdown',buffer:Buffer.from(text)})
  const editor=page.getByLabel('即时编辑正文')
  await editor.focus()
  await page.keyboard.press('Control+End')
  return editor
}

test('standalone header stays reachable, sheet jumps and insertion ranges use reading pages',async({page,context})=>{
  await openDraft(page,'# 标题\n'+'正文\n'.repeat(66))
  await expect(page.locator('.pager')).not.toContainText('0 / 0')
  await expect(page.locator('summary')).toHaveCount(0)
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toHaveCount(3)
  await page.getByTitle('页面管理',{exact:true}).click()
  const panel=page.locator('.page-panel')
  await panel.getByText('第 2 页',{exact:true}).click()
  await expect(page.locator('.pager')).toContainText('2 / 3')
  await panel.getByText('标题',{exact:true}).click()
  await page.getByTitle('关闭页面管理').click()
  await expect.poll(()=>page.getByText('编辑 Markdown',{exact:true}).evaluate(el=>el.getBoundingClientRect().top>=el.closest('.reader')!.getBoundingClientRect().top)).toBeTruthy()
  await page.getByTitle('添加页面').click()
  await expect(page.getByLabel('插入位置').locator('option').last()).toContainText('第 1–3 页')
  const other=await context.newPage()
  await other.goto('/')
  await other.locator('.recent').first().click()
  await expect(other.getByTitle('阅读与链接')).toHaveClass(/on/)
  await expect(other.getByRole('radiogroup',{name:'笔刷色位'})).toHaveCount(0)
  await other.close()
})

test('deleting the active draft flushes text without publishing a PDF and restores in place',async({page})=>{
  await openDraft(page,'初稿')
  await page.keyboard.insertText('修改')
  await page.getByTitle('页面管理',{exact:true}).click()
  await page.getByTitle('删除 Markdown 页面',{exact:true}).click()
  await expect(page.locator('.panel-item.deleted')).toContainText('初稿修改')
  await expect(page.getByText('＋ 篇首批注')).toHaveCount(0)
  expect(await page.evaluate(async()=>{
    const db=await new Promise<IDBDatabase>(resolve=>{const req=indexedDB.open('nainote:local');req.onsuccess=()=>resolve(req.result)})
    const count=await new Promise<number>(resolve=>{const req=db.transaction('assets').objectStore('assets').count();req.onsuccess=()=>resolve(req.result)})
    db.close();return count
  })).toBe(0)
  await page.getByTitle('恢复 Markdown 页面').click()
  await expect(page.locator('.fixed-page')).toHaveCount(1)
  await page.getByText('编辑 Markdown',{exact:true}).click()
  await expect(page.getByLabel('即时编辑正文')).toHaveText('初稿修改')
})

test('failed draft save blocks deletion until the original edit is retried',async({page})=>{
  const area=await openDraft(page,'原稿')
  await page.getByTitle('页面管理',{exact:true}).click()
  await abortNextWrite(page)
  await page.keyboard.insertText('修改')
  await page.getByTitle('删除 Markdown 页面',{exact:true}).evaluate((b:HTMLButtonElement)=>b.click())
  await expect(area).toHaveText('原稿修改')
  await expect(page.locator('.panel-item.deleted')).toHaveCount(0)
  await page.getByText('重试保存原稿').click()
  await page.getByTitle('删除 Markdown 页面',{exact:true}).click()
  await expect(page.locator('.panel-item.deleted')).toContainText('原稿修改')
})

test('mixed trash follows document order and previews deleted chapter ink',async({page})=>{
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').fill('章节乙')
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page')).toHaveCount(1)
  const sheet=page.locator('.fixed-page')
  await sheet.scrollIntoViewIfNeeded()
  await sheet.getByLabel('手写画布').click()
  await expect(sheet.getByLabel('已保存笔迹')).toBeVisible()
  await page.getByTitle('页面管理',{exact:true}).click()
  await page.getByTitle('删除整章').click()
  await page.getByTitle('删除此页').click()
  await expect(page.locator('.panel-item.deleted')).toHaveText([/空白页/,/章节乙/])
  // Startup collection must keep the PDF even when only a deleted chapter uses it.
  await page.reload()
  await page.locator('nav .entry').first().click()
  await page.getByTitle('页面管理', { exact: true }).click()
  const background = page.locator('.panel-item.deleted').last().locator('.thumb-box canvas:not(.thumb-ink)')
  await expect.poll(() => background.evaluate((c: HTMLCanvasElement) => c.width)).toBeGreaterThan(0)
  const cover=page.locator('.panel-item.deleted').last().locator('.thumb-ink')
  await expect.poll(()=>cover.evaluate((c:HTMLCanvasElement)=>
    c.getContext('2d')!.getImageData(0,0,c.width,c.height).data.some((v,i)=>i%4===3 && v>0)
  )).toBeTruthy()
  await page.getByTitle('恢复批注').click()
  await expect(page.locator('.panel-item.deleted')).toHaveCount(1)
  await expect(page.locator('.fixed-page')).toHaveCount(1)
})

for (const [label,initial,keys,expected] of [
  ['ordered','  9. 题目',['Enter','x','Enter','y'],'  9. 题目\n  10. x\n  11. y'],
  ['task','- [x] 完成',['Enter','x'],'- [x] 完成\n- [ ] x'],
  ['empty','- A',['Enter','Enter','x'],'- A\nx'],
  ['outdent','  - A',['ArrowLeft','Backspace'],'- A'],
  ['rapid outdent','    - A',['ArrowLeft','Backspace','Backspace','Backspace'],'A'],
  ['split','- Ab',['ArrowLeft','Enter'],'- A\n- b'],
  ['unlist','- A',['ArrowLeft','Backspace'],'A'],
  ['heading','# A',['ArrowLeft','Backspace'],'A'],
  ['quote','> A',['ArrowLeft','Backspace'],'A'],
  ['soft break','- A',['Shift+Enter','x'],'- A\nx'],
  ['code','```\n- A\n```',['End','Enter','x'],'```\n- A\nx\n```'],
] as const) test(`instant paragraph actions ${label}`,async({page})=>{
  await openDraft(page,initial)
  if(label==='code') await page.locator('.fenced').click()
  for(const key of keys)await page.keyboard.press(key)
  await page.getByText('源码',{exact:true}).click()
  expect(await page.locator('.cm-line').allTextContents()).toEqual(expected.split('\n'))
})

test('IME beforeinput continues one item and non-save errors can be dismissed',async({page})=>{
  const area=await openDraft(page,'- A')
  await area.evaluate(el=>el.dispatchEvent(new InputEvent('beforeinput',{bubbles:true,cancelable:true,inputType:'insertParagraph'})))
  await page.keyboard.insertText('中文')
  await page.getByText('源码',{exact:true}).click()
  await expect.poll(() => page.locator('.cm-line').allTextContents()).toEqual(['- A','- 中文'])
  await page.getByRole('button',{name:'插入',exact:true}).click()
  await page.getByText('链接',{exact:true}).click()
  await page.getByPlaceholder('https://、mailto: 或内部目标').fill('mailto:a"b@example.org')
  await page.getByText('确定',{exact:true}).click()
  await expect(page.getByText('重试保存原稿')).toHaveCount(0)
  await page.getByText('关闭提示').click()
  await expect(page.locator('.md [role=alert]')).toHaveCount(0)
})

test('backspace before text selects the preceding embedded object without removing it', async ({ page }) => {
  const area = await openDraft(page, 'A')
  await page.getByRole('button', { name: '插入', exact: true }).click()
  await page.getByRole('button', { name: '手写块', exact: true }).click()
  await moveBlockToStart(page)
  await area.focus()
  await page.keyboard.press('Control+End')
  await page.keyboard.press('ArrowLeft') // trailing empty paragraph
  await page.keyboard.press('ArrowLeft')
  await page.keyboard.press('Backspace')
  await expect(area.locator('.selected-object + .embedded')).toHaveCSS('outline-style', 'solid')
  await page.keyboard.press('Backspace')
  await expect(page.getByLabel('批注手写块')).toHaveCount(1)
  await expect(area).toContainText('A')
})

test('IME backspace demotes a list, pasted lines remain literal',async({page})=>{
  const area=await openDraft(page,'- A')
  await page.keyboard.press('ArrowLeft')
  await area.evaluate(el=>el.dispatchEvent(new InputEvent('beforeinput',{bubbles:true,cancelable:true,inputType:'deleteContentBackward'})))
  await page.keyboard.press('Control+End')
  await area.evaluate(el=>{
    const clipboardData=new DataTransfer()
    clipboardData.setData('text/plain','\n- B\nC')
    el.dispatchEvent(new ClipboardEvent('paste',{bubbles:true,cancelable:true,clipboardData}))
  })
  await page.getByText('源码',{exact:true}).click()
  await expect.poll(() => page.locator('.cm-line').allTextContents()).toEqual(['A','- B','C'])
})

test('caption follows an image after a move and closes when the image is removed', async ({ page }) => {
  const area = await openDraft(page, '保留正文')
  await page.getByLabel('图片原件').setInputFiles({
    name: 'sample.png', mimeType: 'image/png',
    buffer: Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=', 'base64'),
  })
  await page.getByText('编辑内容').click()
  await page.getByLabel('图片说明').fill('图一')
  await moveBlockToStart(page)
  await page.getByText('确定', { exact: true }).click()
  await expect(area.locator('figcaption')).toHaveText('图一')
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(area).toContainText('保留正文')
  await expect(area.locator('img')).toHaveAttribute('alt', '图一')
  await page.getByText('编辑内容').click()
  await page.getByText('移除块').click()
  await expect(page.getByLabel('图片说明')).toHaveCount(0)
})

test('changing the language twice during a save preserves each code fence', async ({ page }) => {
  const area = await openDraft(page, '```cpp\nabc\n```\n~~~js\nxyz\n~~~')
  const language = area.getByLabel('代码语言')
  await expect(language).toHaveCount(2)
  const resume = await pauseSave(page, false)
  await language.first().fill('py')
  await language.first().press('Enter')
  await expect(page.getByText('保存中…', { exact: true })).toBeVisible()
  await language.first().fill('~js')
  await language.first().press('Enter')
  await language.last().fill('~js')
  await language.last().press('Enter')
  await expect(language.last()).toHaveValue('js')
  await resume()
  await expect(area.locator('.fenced').first()).toHaveAttribute('data-language', '~js')
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(area.locator('.fenced')).toHaveText(['abc', 'xyz'])
  await expect(language.first()).toHaveValue('~js')
})

test('typing inside an empty fence during autosave keeps the code block', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area = page.getByLabel('即时编辑正文')
  await area.focus()
  const resume = await pauseSave(page, false)
  await page.keyboard.insertText('```cpp\n```')
  await expect(page.getByText('保存中…', { exact: true })).toBeVisible()
  for (let i = 0; i < 3; i++) await page.keyboard.press('ArrowLeft')
  await page.keyboard.type('x')
  await resume()
  await expect(area.locator('.fenced')).toHaveText('x')
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(area.locator('.fenced')).toHaveText('x')
  const language = area.getByLabel('代码语言')
  await language.fill('`cpp')
  await language.press('Enter')
  await expect(language).toHaveValue('cpp')
})

test('autosave normalizes prose above ink without starving edits below it', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  await page.getByRole('button', { name: '插入', exact: true }).click()
  await page.getByRole('button', { name: '手写块', exact: true }).click()
  await expect(page.getByLabel('批注手写块')).toBeVisible()
  const area = page.getByLabel('即时编辑正文')
  await area.focus()
  const resume = await pauseSave(page, false)
  await page.keyboard.press('Control+Home')
  await page.keyboard.insertText('_标题_')
  await page.keyboard.press('Control+End')
  await expect(page.getByText('保存中…', { exact: true })).toBeVisible()
  await page.keyboard.insertText('下方')
  await resume()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(area.locator('.italic')).toHaveText('标题')
  await expect(page.getByLabel('批注手写块')).toHaveCount(1)
  await expect(area).toContainText('下方')
})

test('typing then drawing on another page saves both changes after pen up', async ({ page }) => {
  await page.setViewportSize({ width: 1350, height: 1180 })
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  const area = page.getByLabel('即时编辑正文')
  await expect(area).toBeFocused()
  const paper = page.locator('.page-slot').getByLabel('手写画布')
  await expect(paper).toBeInViewport()
  await paper.hover({ position: { x: 100, y: 55 } })
  await page.keyboard.insertText('文字')
  await page.mouse.down()
  await expect(page.getByText('原稿待保存')).toBeVisible()
  await page.waitForTimeout(300) // Hold past the draft debounce.
  await expect(page.getByText('已保存到本机')).toHaveCount(0)
  await page.mouse.up()
  await expect(page.getByLabel('已保存笔迹')).toBeVisible()
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(area).toContainText('文字')
  await expect(page.getByLabel('已保存笔迹')).toBeVisible()
})

test('redo during editing requires consent before reflow and cancellation preserves the old sheet', async ({ page }) => {
  const area = await openDraft(page, '旧版')
  await page.getByText('完成编辑').click()
  await page.getByLabel('手写画布').click()
  const ink = page.getByLabel('已保存笔迹')
  await expect(ink).toBeVisible()
  await page.getByTitle('撤销', { exact: true }).click()
  await expect(ink).toBeHidden()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await page.getByLabel('重做笔记操作').click()
  await expect(page.getByLabel('重做笔记操作')).toBeDisabled()
  await area.focus()
  await page.keyboard.insertText('追加')
  page.once('dialog', dialog => dialog.dismiss())
  await page.getByText('完成编辑').click()
  await expect(page.getByText('当前手写页为上次排版')).toBeVisible()
  await expect(ink).toBeVisible()
  page.once('dialog', dialog => dialog.accept())
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(area).toContainText('追加')
})

test('catalog updates do not promote an open read-only chapter to writer', async ({ page, context }) => {
  await openDraft(page, '原稿')
  await page.getByText('完成编辑').click()
  await page.getByLabel('手写画布').click()
  await expect(page.getByLabel('已保存笔迹')).toBeVisible()
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('button.recent').first().click()
  await other.getByText('查看 Markdown').click()
  const area = other.getByLabel('即时编辑正文')
  await expect(area).toHaveAttribute('contenteditable', 'false')
  await page.locator('.brand').click()
  await blank(page, '第二本')
  await expect(other.getByText('第二本')).toBeVisible()
  await expect(other.getByText('在此页编辑')).toBeEnabled()
  await expect(area).toHaveAttribute('contenteditable', 'false')
  await other.getByText('在此页编辑').click()
  other.once('dialog', dialog => dialog.dismiss())
  await other.getByText('编辑 Markdown', { exact: true }).click()
  await expect(area).toHaveCount(0)
})

test('Chinese text in a formula renders in the editor and on the published page', async ({ page }) => {
  const area = await openDraft(page, String.raw`频率 $f_{\text{采样}}$。`)
  await expect(area.locator('img.equation')).toBeVisible()
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  await expect(page.getByText(/公式无法排版/)).toHaveCount(0)
})

test('nested folders preserve ink, prevent cycles and restore inherited trash individually', async ({ page }) => {
  await blank(page, '笔记甲')
  await stroke(page)
  const row = (title: string) => page.locator('nav .entry').filter({ hasText: title })
  for (const title of ['课程', '习题']) {
    await page.getByTitle('新建文件夹').click()
    await page.getByPlaceholder('文件夹名称').fill(title)
    await page.getByRole('button', { name: '创建', exact: true }).click()
    await row(title).click()
  }
  await page.locator('aside').getByText('根目录', { exact: true }).click()
  await page.getByTitle('移动「课程」').click()
  const move = page.getByRole('dialog', { name: '移动到' })
  await expect(move.getByRole('button', { name: '课程' })).toHaveCount(0)
  await move.getByText('取消').click()
  await page.getByTitle('移动「笔记甲」').click()
  await move.getByText('课程').click()
  await move.getByText('习题').click()
  await move.getByText('移动到这里').click()
  await expect(row('笔记甲')).toHaveCount(0)
  await page.reload()
  await row('课程').click()
  await row('习题').click()
  await row('笔记甲').click()
  await expect.poll(() => alpha(page)).toBe(255)
  await page.locator('aside').getByText('根目录', { exact: true }).click()
  await page.getByTitle('将「课程」移入回收站').click()
  await page.getByRole('button', { name: '回收站', exact: true }).click()
  await expect(page.locator('nav .entry')).toHaveCount(3)
  await row('笔记甲').click()
  await expect(page.locator('nav .entry')).toHaveCount(2)
  await page.getByText('返回笔记列表').click()
  await row('笔记甲').click()
  await expect.poll(() => alpha(page)).toBe(255)
})

test('move dialog follows renames and moves from another tab', async ({ page, context }) => {
  await page.goto('/')
  for (const title of ['课程', '归档']) {
    await page.getByTitle('新建文件夹').click()
    await page.getByPlaceholder('文件夹名称').fill(title)
    await page.getByRole('button', { name: '创建', exact: true }).click()
    await expect(page.getByTitle(`移动「${title}」`)).toBeVisible()
  }
  const other = await context.newPage()
  await other.goto('/')
  await page.getByTitle('移动「课程」').click()
  const dialog = page.getByRole('dialog', { name: '移动到' })
  const confirm = dialog.getByText('移动到这里')
  await expect(confirm).toBeDisabled()
  await other.getByTitle('重命名「课程」').click()
  await other.getByPlaceholder('文件夹名称').fill('高数')
  await other.getByRole('button', { name: '保存', exact: true }).click()
  await expect(dialog).toContainText('高数')
  await other.getByTitle('移动「高数」').click()
  await other.getByRole('dialog').getByText('归档').click()
  await other.getByText('移动到这里').click()
  await expect(confirm).toBeEnabled()
  await dialog.getByText('归档').click()
  await expect(confirm).toBeDisabled()
})

async function createFolder(page: Page, title: string) {
  await page.getByTitle('新建文件夹').click()
  await page.getByPlaceholder('文件夹名称').fill(title)
  await page.getByRole('button', { name: '创建', exact: true }).click()
  await expect(page.getByTitle(`移动「${title}」`)).toBeVisible()
}
for (const kind of ['笔记', '文件夹', '导入']) {
  test(`creation reports when another tab trashes the original folder (${kind})`, async ({ page, context }) => {
    await page.goto('/')
    await createFolder(page, '课程')
    await page.locator('nav .entry').click()
    const other = await context.newPage()
    await other.goto('/')
    const picker = kind === '导入' ? page.waitForEvent('filechooser') : undefined
    if (picker) await page.getByTitle('导入 PDF 或 Markdown', { exact: true }).click()
    else {
      if (kind === '文件夹') await page.getByTitle('新建文件夹').click()
      else await page.getByRole('button', { name: '新建笔记', exact: true }).click()
      await page.getByPlaceholder(kind === '文件夹' ? '文件夹名称' : '未命名笔记').fill('失效目标')
    }
    await other.getByTitle('将「课程」移入回收站').click()
    await expect(page.locator('aside')).toContainText('我的笔记')
    if (picker) {
      await (await picker).setFiles({ name: '失效目标.md', mimeType: 'text/markdown', buffer: Buffer.from('text') })
      await expect(page.getByText(/目标文件夹不可用/)).toBeVisible()
      await expect(page.locator('nav .entry')).toHaveCount(0)
    } else {
      await expect(page.getByRole('dialog')).toContainText('原文件夹已不可用')
      await expect(page.getByRole('dialog').getByRole('textbox')).toHaveValue('失效目标')
      await expect(page.locator('nav .entry')).toHaveCount(0)
      await page.getByRole('button', { name: '在根目录创建' }).click()
      await expect(page.locator('nav .entry')).toContainText('失效目标')
    }
  })
}

test('failed creation retries at root without reverting a remote deletion', async ({ page, context }) => {
  await page.goto('/')
  await createFolder(page, '课程')
  await page.locator('nav .entry').click()
  const other = await context.newPage()
  await other.goto('/')
  await page.getByRole('button', { name: '新建笔记', exact: true }).click()
  await page.getByPlaceholder('未命名笔记').fill('保留正文')
  await page.getByLabel('空白页数').fill('3')
  await abortNextWrite(page)
  await page.getByRole('button', { name: '创建', exact: true }).click()
  await expect(page.getByText('重试保存')).toBeVisible()
  await other.getByTitle('将「课程」移入回收站').click()
  await expect(other.locator('nav .entry')).toHaveCount(0)
  await page.getByText('重试保存').click()
  await expect(page.locator('.pager')).toContainText('1 / 3')
  await page.reload()
  await expect(page.locator('nav .entry')).toHaveCount(1)
  await expect(page.locator('nav .entry')).toContainText('保留正文')
  await page.locator('nav .entry').click()
  await expect(page.locator('.pager')).toContainText('1 / 3')
})

test('trashing an unrelated folder keeps the editor and undo for a remotely trashed note', async ({ page, context }) => {
  await page.goto('/')
  await createFolder(page, '无关')
  await createFolder(page, '课程')
  await page.locator('nav .entry').filter({ hasText: '课程' }).click()
  await page.getByRole('button', { name: '新建笔记', exact: true }).click()
  await page.getByRole('button', { name: '创建', exact: true }).click()
  await appendBlank(page)
  await expect(page.locator('.pager')).toContainText('2 / 2')
  const other = await context.newPage()
  await other.goto('/')
  await other.getByTitle('将「课程」移入回收站').click()
  await page.getByTitle('将「无关」移入回收站').click()
  await expect(page.getByTitle('将「无关」移入回收站')).toHaveCount(0)
  await expect(page.getByTitle('撤销')).toBeEnabled()
  await page.getByTitle('恢复笔记').click()
  await expect(page.getByTitle('移入回收站', { exact: true })).toBeVisible()
  await page.getByTitle('撤销').click()
  await expect(page.locator('.pager')).toContainText('1 / 1')
})
