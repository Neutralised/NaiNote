import { test, expect, type Page } from '@playwright/test'
import { resolve } from 'node:path'
import { readFileSync } from 'node:fs'
import { createHash } from 'node:crypto'

const path = resolve('../docs/assets/pdf_reference.pdf')
const bytes = readFileSync(path)
const digest = createHash('sha256').update(bytes).digest('hex')

// This runs only in Playwright's disposable browser context. Keep the note and the journal intact.
async function originals(page: Page, change?: 'remove' | Buffer) {
  return page.evaluate(
    async ({ key, change }) => {
      const db = await new Promise<IDBDatabase>((resolve, reject) => {
        const req = indexedDB.open('nainote:local')
        req.onsuccess = () => resolve(req.result)
        req.onerror = () => reject(req.error)
      })
      const tx = db.transaction('assets', 'readwrite')
      const store = tx.objectStore('assets')
      if (change === 'remove') store.delete(key)
      else if (change)
        store.put(
          new File([new Uint8Array(change)], 'damaged.pdf', { type: 'application/pdf' }),
          key,
        )
      const keys = store.getAllKeys()
      db.close()
      return await new Promise<IDBValidKey[]>((resolve, reject) => {
        tx.oncomplete = () => resolve(keys.result)
        tx.onabort = () => reject(tx.error)
      })
    },
    { key: digest, change: change instanceof Buffer ? Array.from(change) : change },
  )
}

async function supply(page: Page, buffer: Buffer) {
  await page.getByTitle('PDF 原件').click()
  const details = page.getByRole('dialog', { name: 'PDF 原件' })
  await expect(details).toContainText(digest)
  await expect(details).toContainText('关联页码　1、2')
  const chooser = page.waitForEvent('filechooser')
  await details.getByText('选择原件').click()
  await (await chooser).setFiles({ name: 'renamed.pdf', mimeType: 'application/pdf', buffer })
}

test('missing PDF keeps ink editable, verifies the exact original and preserves history', async ({
  page,
  context,
}) => {
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles(path)
  await expect(page.getByText('已保存到本机')).toBeVisible()
  expect(await originals(page, 'remove')).toEqual([])
  await page.reload()
  await page.locator('nav button').click()
  const missing = page.getByRole('button', { name: /补回原件/ })
  await expect(missing).toBeVisible()
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('nav button').click()
  await expect(other.getByRole('button', { name: /补回原件/ })).toBeVisible()
  await expect(other.getByText('在此页编辑')).toBeVisible()
  await page.bringToFront()
  await page.getByTitle('压感笔').click()
  const sheet = page.locator('.sheet').first()
  const box = (await sheet.getByLabel('手写画布').boundingBox())!
  const x = box.x + box.width / 2
  const y = box.y + box.width / 4
  const alpha = () =>
    sheet
      .getByLabel('已保存笔迹')
      .evaluate(
        (canvas: HTMLCanvasElement) =>
          canvas
            .getContext('2d')!
            .getImageData(Math.floor(canvas.width / 2), Math.floor(canvas.width / 4), 1, 1).data[3],
      )
  await page.mouse.move(x - 80, y)
  await page.mouse.down()
  await page.mouse.move(x + 80, y, { steps: 12 })
  await page.mouse.up()
  await expect.poll(alpha).toBe(255)
  await expect(missing).toBeVisible()
  await page.getByTitle('局部擦除').click()
  await page.mouse.move(x, y - 50)
  await page.mouse.down()
  await page.mouse.move(x, y + 50, { steps: 10 })
  await page.mouse.up()
  await expect.poll(alpha).toBe(0)
  await page.getByTitle('撤销').click()
  await expect.poll(alpha).toBe(255)
  // A valid PDF with the same page count but changed bytes must not be published.
  await supply(page, Buffer.concat([bytes, Buffer.from('\n% changed\n')]))
  await expect(page.getByRole('alert')).toContainText('SHA-256 不一致')
  expect(await originals(page)).toEqual([])
  await expect(missing).toBeVisible()
  await supply(page, bytes)
  await expect(page.getByText('已补回 PDF 原件')).toBeVisible()
  await expect(missing).toHaveCount(0)
  await expect(page.locator('nav button')).toHaveCount(1)
  expect(await originals(page)).toEqual([digest])
  await expect.poll(alpha).toBe(255)
  await page.getByTitle('重做').click()
  await expect.poll(alpha).toBe(0)
  await page.getByTitle('撤销').click()
  await expect.poll(alpha).toBe(255)
  await other.bringToFront()
  await expect(other.getByRole('button', { name: /补回原件/ })).toHaveCount(0)
  await expect(other.getByText('在此页编辑')).toBeVisible()
  await other.close()
  await page.reload()
  await page.locator('nav button').click()
  await expect.poll(alpha).toBe(255)
  await page.getByTitle('下一页').click()
  await expect(page.getByLabel('跳转到原件页')).toBeVisible()
})

test('repair in another tab replaces an already open, damaged PDF', async ({ page, context }) => {
  await page.goto('/')
  await expect(page.getByText('新建空白笔记')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles(path)
  await expect(page.getByText('已保存到本机')).toBeVisible()
  const link = page.getByLabel('跳转到原件页')
  const left = () => link.evaluate((el: HTMLElement) => el.style.left)
  await page.getByTitle('下一页').click()
  const original = await left()
  // Move the reference link without changing any PDF object offsets.
  const damaged = bytes.toString('latin1').replace('/Rect [42 43 250 71]', '/Rect [82 43 250 71]')
  await originals(page, Buffer.from(damaged, 'latin1'))
  await page.reload()
  await page.locator('nav button').click()
  await page.getByTitle('下一页').click()
  expect(await left()).not.toBe(original)
  const other = await context.newPage()
  await other.goto('/')
  await other.locator('nav button').click()
  await supply(other, bytes)
  await expect(other.getByRole('dialog')).toBeHidden()
  await page.bringToFront()
  await expect.poll(left).toBe(original)
  await expect(other.getByText('在此页编辑')).toBeVisible()
})
