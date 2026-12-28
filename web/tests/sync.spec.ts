import { expect, test, type Page } from '@playwright/test'
import { resolve } from 'node:path'
import { randomUUID } from 'node:crypto'

// Uses two independent browser profiles and the actual server's Loro validation.
test.skip(!process.env.NAINOTE_SYNC_TEST, 'Requires the sync server on localhost:3000')
const nav = (page: Page, name: string) => page.locator('nav button').filter({ hasText: name })
async function login(page: Page, email: string, register = false) {
  await page.goto('/')
  await page.getByTitle('账号与工作区').click()
  if (register) await page.getByText('注册账号', { exact: true }).click()
  await page.getByLabel('邮箱').fill(email)
  await page.locator('input[type=password]').fill('sync-test-password')
  await page
    .getByRole('button', {
      name: register ? '注册并登录' : '登录',
      exact: true,
    })
    .click()
  await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
}
async function blank(page: Page, name: string) {
  await page.getByRole('button', { name: '新建笔记', exact: true }).click()
  await page.getByPlaceholder('未命名笔记').fill(name)
  await page.getByRole('button', { name: '创建', exact: true }).click()
  await expect(page.getByText('已保存到本机')).toBeVisible()
}
async function addPage(page: Page, count: number) {
  await page.getByTitle('添加页面').click()
  await page.getByRole('button', { name: '纯手写页' }).click()
  await expect(page.locator('.pager')).toContainText(`/ ${count}`)
}
async function refresh(page: Page) {
  const done = page.waitForResponse('**/workspace/pull')
  await page.getByText('刷新目录', { exact: true }).click()
  await done
  await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
}
test('directory survives offline restart, only the creator retries initialization, and cached bodies remain editable', async ({
  browser,
  page: a,
}) => {
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  const initial = a.waitForResponse('**/docs/*/push')
  await blank(a, '已缓存')
  expect((await initial).ok()).toBeTruthy()
  let drop = true
  const pushes: string[] = []
  await a.route('**/docs/*/push', async (route) => {
    pushes.push(route.request().url())
    if (drop) return route.abort()
    if (pushes.length === 2) {
      expect((await route.fetch()).ok()).toBeTruthy()
      return route.abort()
    }
    return route.continue()
  })
  await blank(a, '待上传')
  await expect(a.getByText('同步失败，点击重试')).toBeVisible()
  await login(b, email)
  await expect(nav(b, '待上传')).toContainText('正文未下载')
  await b.evaluate(async () => {
    await navigator.serviceWorker.ready
  })
  await b.waitForFunction(() => !!navigator.serviceWorker.controller)
  await b.context().setOffline(true)
  await b.reload()
  await expect(nav(b, '待上传')).toBeVisible()
  await nav(b, '待上传').click()
  await expect(b.getByRole('alert')).toContainText('尚未下载')
  await b.context().setOffline(false)
  await expect(b.getByText('刷新目录', { exact: true })).toBeVisible()
  await nav(b, '待上传').click()
  await expect(b.getByRole('alert')).toContainText('等待创建端')
  await nav(b, '已缓存').click()
  await expect(b.locator('.pager')).toContainText('1 / 1')
  drop = false
  await a.getByText('同步失败，点击重试').click()
  await expect(a.getByText('同步失败，点击重试')).toBeVisible()
  await a.reload()
  await expect(a.getByText('刷新目录', { exact: true })).toBeVisible()
  expect(pushes.length).toBeGreaterThanOrEqual(3)
  expect(new Set(pushes).size).toBe(1)
  await refresh(b)
  await expect(nav(b, '待上传')).toHaveCount(1)
  await b.route('**/docs/*/snapshot', (route) => route.fulfill({ status: 503 }), { times: 1 })
  await nav(b, '待上传').click()
  await expect(b.getByRole('alert')).toContainText('正文尚未下载')
  await expect(nav(b, '待上传')).toContainText('正文未下载')
  await nav(b, '已缓存').click()
  await expect(b.locator('.pager')).toContainText('1 / 1')
  const get = b.waitForResponse('**/docs/*/snapshot')
  await nav(b, '待上传').click()
  expect((await get).url()).toBe(pushes[0].replace('/push', '/snapshot'))
  await expect(b.locator('header strong')).toContainText('待上传')
  await b.context().setOffline(true)
  await nav(b, '已缓存').click()
  await expect(b.locator('header strong')).toContainText('已缓存')
  await addPage(b, 2)
  await b.getByTitle('重命名').click()
  await b.getByPlaceholder('未命名笔记').fill('离线改名')
  await b.getByRole('button', { name: '保存', exact: true }).click()
  await expect(nav(b, '离线改名')).toHaveCount(1)
  await b.context().setOffline(false)
  await expect(b.getByText('刷新目录', { exact: true })).toBeVisible()
  await refresh(a)
  await expect(nav(a, '离线改名')).toHaveCount(1)
  await b.close()
})

test('selective copy retains the local PDF and its original title', async ({ page }) => {
  await page.goto('/')
  await blank(page, '留在本地')
  await page.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await login(page, `${randomUUID()}@example.org`, true)
  await page.getByRole('button', { name: '复制本地笔记' }).click()
  await page.getByRole('checkbox', { name: /pdf_reference/ }).check()
  await page.getByText('复制所选 (1)').click()
  await expect(page.locator('nav button')).toHaveCount(1)
  await nav(page, 'pdf_reference').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await addPage(page, 3)
  await page.getByTitle('重命名').click()
  await page.getByPlaceholder('未命名笔记').fill('副本')
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(nav(page, '副本')).toHaveCount(1)
  await page.getByTitle('账号与工作区').click()
  await page.getByText('本地工作区', { exact: true }).click()
  await expect(nav(page, '留在本地')).toHaveCount(1)
  await nav(page, 'pdf_reference').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
})

test('concurrent offline renames converge without downloading the body', async ({
  browser,
  page: a,
}) => {
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  const initial = a.waitForResponse('**/docs/*/push')
  await blank(a, '原名')
  expect((await initial).ok()).toBeTruthy()
  await login(b, email)
  await expect(nav(b, '原名')).toContainText('正文未下载')
  for (const [page, name, button] of [
    [a, '离线 A', '重命名'],
    [b, '离线 B', '重命名「原名」'],
  ] as const) {
    await page.context().setOffline(true)
    await expect(page.getByText('目录同步已暂停')).toBeVisible()
    await page.getByTitle(button, { exact: true }).click()
    await page.getByPlaceholder('未命名笔记').fill(name)
    await page.getByRole('button', { name: '保存', exact: true }).click()
    await expect(nav(page, name)).toHaveCount(1)
  }
  for (const page of [a, b]) {
    await page.context().setOffline(false)
    await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
  }
  await refresh(a)
  const title = await a.locator('header strong').innerText()
  expect(['离线 A', '离线 B']).toContain(title)
  await expect(nav(b, title)).toContainText('正文未下载')
  await b.close()
})
