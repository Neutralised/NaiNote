import { test, expect, type Page } from '@playwright/test'
import { resolve } from 'node:path'
async function blank(page: Page, title = '线性代数', pages = 1) {
  page.on('pageerror', (e) => console.error(e))
  await page.goto('/')
  await page.getByText('新建空白笔记').click()
  await page.getByPlaceholder('未命名笔记').fill(title)
  if (pages > 1) await page.getByLabel('空白页数').fill(String(pages))
  await page.getByText('创建', { exact: true }).click()
  await expect(page.getByText('已保存到本机')).toBeVisible()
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
  await page.locator('nav button').first().click()
  await expect.poll(() => alpha(page)).toBe(255)
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('nav button').first().click()
  await expect(other.getByText('在此页编辑')).toBeVisible()
  await page.getByTitle('追加空白页').click()
  await expect(other.locator('.pager')).toContainText('1 / 2')
  await other.getByTitle('页面管理', { exact: true }).click()
  await other.locator('.panel-jump').nth(1).click()
  await expect(other.locator('.pager')).toContainText('2 / 2')
  await expect(other.getByTitle('删除此页').first()).toBeDisabled()
  await other.getByText('在此页编辑').click()
  await expect(page.getByText('在此页编辑')).toBeVisible()
  await other.getByTitle('追加空白页').click()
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
  await page.locator('nav button').first().click()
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
  await expect(page.locator('nav button')).toHaveCount(0)
  await page.reload()
  await page.getByText('回收站', { exact: true }).click()
  await page.locator('nav button').click()
  await expect(page.locator('nav button')).toHaveCount(0)
  await page.getByText('返回笔记列表').click()
  await page.locator('nav button').click()
  await expect(page.locator('header strong')).toHaveText('矩阵')
})
test('an aborted transaction blocks more edits until the original update is saved', async ({ page }) => {
  await blank(page)
  await abortNextWrite(page)
  await page.getByTitle('追加空白页').click()
  await expect(page.getByText('重试保存')).toBeVisible()
  await expect(page.getByTitle('追加空白页')).toBeDisabled()
  await page.getByText('重试保存').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await page.reload()
  await page.locator('nav button').click()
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
  await page.locator('nav button').click()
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
    await page.locator('nav button').nth(i % 2).click()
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
  await page.getByTitle('追加空白页').click()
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
  await page.locator('nav button').first().click()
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
  await expect(page.getByTitle('追加空白页')).toBeEnabled()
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
      await expect(page.getByTitle('追加空白页')).toBeDisabled()
      await page.getByText('重试保存').click()
    }
    await expect(page.getByText('已保存到本机')).toBeVisible()
  }
}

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
    await page.locator('nav button').click()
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
    await page.locator('nav button').click()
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
    await tab.locator('nav button').filter({ hasText: name }).click()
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
  for (let i = 0; i < 2; i++) await page.getByTitle('追加空白页').click()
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
    await expect(page.getByTitle('追加空白页')).toBeEnabled()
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
  await other.locator('nav button').click()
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
  await page.locator('nav button').first().click()
  await page.getByTitle('页面管理').click()
  await expect.poll(() => deletedInk.evaluate(hasInk)).toBe(true)
  await panel.getByTitle('恢复此页').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await expect(panel.locator('.panel-item').nth(1)).toContainText('90°')
  await page.reload()
  await page.locator('nav button').first().click()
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
  await expect(page.locator('.pager')).toContainText('0 / 0')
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
  await page.getByLabel('批注正文').filter({ visible: true }).fill('## **复习**\n- [ ] 题目')
  await page.getByText('保存批注', { exact: true }).filter({ visible: true }).click()
  await expect(page.getByText('复习', { exact: true })).toBeVisible()
  await page.getByLabel('完成任务').click()
  await expect(page.getByLabel('完成任务')).toBeChecked()
  await page.getByTitle('撤销', { exact: true }).click()
  await expect(page.getByLabel('完成任务')).not.toBeChecked()
  await page.getByText('删除批注').click()
  await page.getByText(/恢复批注 ·/).click()
  await expect(page.getByText('题目', { exact: true })).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await expect(page.getByText('复习', { exact: true })).toBeVisible()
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
test('retry from the Markdown dialog persists the same edit once', async ({ page }) => {
  await blank(page)
  await page.getByText('＋ 篇首批注').click()
  await page.getByLabel('批注正文').fill('只提交一次')
  await abortNextWrite(page)
  await page.getByText('保存批注', { exact: true }).click()
  await page.getByText('重试保存批注').click()
  await expect(page.getByText('只提交一次', { exact: true })).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await expect(page.getByText('只提交一次', { exact: true })).toHaveCount(1)
})
test('embedded code, equation, local image and ink survive reopening', async ({page})=>{
 await blank(page)
 await page.getByText('＋ 页后批注').click()
 await page.getByLabel('批注正文').fill('甲乙')
 await page.getByText('保存批注',{exact:true}).click()
 const details=page.locator('.chapters details')
 async function insert(kind:string,text?:string){
  await details.getByText('编辑',{exact:true}).first().click()
  await page.getByLabel('批注正文').evaluate((el:HTMLTextAreaElement)=>el.setSelectionRange(1,1))
  await page.getByLabel('插入独立块').selectOption({label:kind})
  if(text)await page.getByLabel('独立块内容').fill(text)
  if(kind==='图片')await page.getByLabel('图片原件').setInputFiles({name:'sample.png',mimeType:'image/png',buffer:Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64')})
  await page.getByText('插入'+kind,{exact:true}).click()
  await expect(page.getByLabel('批注正文')).toHaveCount(0)
 }
 await insert('代码块','a < b\n**原样**')
 await expect(details.getByText('甲',{exact:true})).toBeVisible()
 await expect(details.getByText('乙',{exact:true})).toBeVisible()
 await insert('公式块','E=mc^2')
 await insert('图片','示例')
 await expect(details.locator('img')).toBeVisible()
 await insert('手写块')
 const block=page.getByLabel('批注手写块')
 await block.scrollIntoViewIfNeeded()
 await block.click()
 await expect(page.getByText('已保存到本机')).toBeVisible()
 const drawn=()=>block.evaluate((el:HTMLCanvasElement)=>el.getContext('2d')!.getImageData(0,0,el.width,el.height).data.some(x=>x>0))
 await expect.poll(drawn).toBeTruthy()
 await details.getByText('移除块').first().click()
 await details.getByText('恢复手写块').click()
 await expect.poll(drawn).toBeTruthy()
 await page.reload();await page.locator('button.recent').first().click()
 await expect(details.locator('code')).toContainText('**原样**')
 await expect(details.getByText('E=mc²')).toBeVisible()
 await expect(details.locator('img')).toBeVisible()
 await expect.poll(drawn).toBeTruthy()
 await page.getByText('切换到手写').click()
 await expect(details.locator('.fixed-page')).toHaveCount(2)
 await details.getByText('编辑 Markdown').click()
 await expect.poll(drawn).toBeTruthy()
})

test('offline chapter reflows in place and retains ink through reload and undo', async ({
  page,
  context,
}) => {
  await blank(page)
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('批注正文').fill(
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
  await page.getByText('保存批注', { exact: true }).click()
  await page.evaluate(async () => {
    await navigator.serviceWorker.ready
    if (!navigator.serviceWorker.controller)
      await new Promise((resolve) =>
        navigator.serviceWorker.addEventListener('controllerchange', resolve, { once: true }),
      )
  })
  await context.setOffline(true)
  const chapter = page.locator('.chapters details')
  await chapter.getByText('切换到手写').click()
  const sheets = chapter.locator('.fixed-page')
  await expect(sheets.nth(1)).toBeVisible({ timeout: 15000 })
  await sheets.nth(1).scrollIntoViewIfNeeded()
  await sheets.nth(1).getByLabel('手写画布').click()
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
  await chapter.getByText('编辑 Markdown').click()
  await expect(page.getByText('复习提纲')).toBeVisible()
  await page.reload()
  await page.locator('button.recent').first().click()
  await chapter.getByText('切换到手写').click()
  await expect(ink).toBeVisible()
  await chapter.getByText('编辑 Markdown').click()
  await chapter.getByText('编辑', { exact: true }).last().click()
  await page.getByLabel('批注正文').fill('缩为一页')
  await page.getByText('保存批注', { exact: true }).click()
  page.once('dialog', (dialog) => dialog.accept())
  await chapter.getByText('重新排版并手写').click()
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
  await chapter.getByText('切换到手写').click()
  await expect(ink).toBeVisible()
  await expect(sheets).toHaveCount(1)
  const stored = await page.evaluate(async () => {
    const db = await new Promise<IDBDatabase>((resolve) => {
      const req = indexedDB.open('nainote:local')
      req.onsuccess = () => resolve(req.result)
    })
    const keys = db.transaction('assets').objectStore('assets').getAllKeys()
    db.close()
    return new Promise<number>((resolve) => {
      keys.onsuccess = () => resolve(keys.result.length)
    })
  })
  expect(stored).toBe(1)
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('button.recent').first().click()
  await other.getByText('查看手写页').click()
  await expect(other.locator('.fixed-page').getByLabel('已保存笔迹')).toBeVisible()
  await other.getByText('查看 Markdown').click()
  await expect(other.getByText('缩为一页')).toBeVisible()
  await expect(chapter).toHaveCount(1)
})
