import { test, expect, type Page } from '@playwright/test'
import { resolve } from 'node:path'
async function blank(page: Page) {
  page.on('pageerror', (e) => console.error(e))
  await page.goto('/')
  await page.getByText('新建空白笔记').click()
  await page.getByPlaceholder('未命名笔记').fill('线性代数')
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
  await page.reload()
  await page.locator('nav button').first().click()
  await page.getByTitle('下一页').click()
  await expect(page.getByLabel('跳转到原件页')).toBeVisible()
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
