import { expect, test, type Page, type Route } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { randomUUID } from 'node:crypto'

// Uses two independent browser profiles and the actual server's Loro validation.
test.skip(!process.env.NAINOTE_SYNC_TEST, 'Requires the sync server on localhost:3000')
const nav = (page: Page, name: string) => page.locator('nav .entry').filter({ hasText: name })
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
async function pauseNextVersionCheck(page: Page) {
  const blocked = Promise.withResolvers<Route>()
  await page.route('**/docs/*/version', blocked.resolve, { times: 1 })
  return { resume: async () => (await blocked.promise).continue(), started: blocked.promise }
}
test('directory survives offline restart, only the creator retries initialization, and cached bodies remain editable', async ({
  browser,
  page: a,
}) => {
  // Interrupt notifications so a lost response remains unconfirmed until restart.
  await a.routeWebSocket('**/ws/v1', () => {})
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
  expect(pushes).toHaveLength(2)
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
  await expect(page.locator('nav .entry')).toHaveCount(1)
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

test('a rejected download renews once and a revoked session leaves cached notes editable', async ({
  browser,
  page: a,
}) => {
  const email = `${randomUUID()}@example.org`
  // A will need the foreground version check to discover B's offline edit.
  await a.routeWebSocket('**/ws/v1', () => {})
  await login(a, email, true)
  const initial = a.waitForResponse('**/docs/*/push')
  await blank(a, '续期下载')
  expect((await initial).ok()).toBeTruthy()
  const b = await browser.newPage()
  await login(b, email)
  let renewals = 0
  await b.route('**/auth/refresh', (route) => {
    renewals++
    return renewals === 1 ? route.continue() : route.fulfill({ status: 401 })
  })
  // Return the old pull's 401 only after the concurrent download has renewed.
  const pending = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  await b.route(
    '**/workspace/pull',
    async (route) => {
      pending.resolve()
      await release.promise
      await route.fulfill({ status: 401 })
    },
    { times: 1 },
  )
  await b.getByText('刷新目录', { exact: true }).click()
  await pending.promise
  await b.route('**/docs/*/snapshot', (route) => route.fulfill({ status: 401 }), { times: 1 })
  await nav(b, '续期下载').click()
  await expect(b.locator('.pager')).toContainText('1 / 1')
  release.resolve()
  await expect(b.getByText('刷新目录', { exact: true })).toBeVisible()
  expect(renewals).toBe(1)
  await b.route('**/workspace/pull', (route) => route.fulfill({ status: 401 }))
  await b.getByText('刷新目录', { exact: true }).click()
  await expect(b.getByText('会话已失效，请重新登录')).toBeVisible()
  await expect(b.getByText('目录同步已暂停')).toBeVisible()
  await b.evaluate(() => window.dispatchEvent(new Event('online')))
  await addPage(b, 2)
  await expect(b.getByText('目录同步已暂停')).toBeVisible()
  expect(renewals).toBe(2)
  await expect(b.getByText('已保存到本机')).toBeVisible()
  await expect(b.getByText('云端待同步')).toBeVisible()
  await b.reload()
  await expect(b.getByText('会话已失效，请重新登录')).toBeVisible()
  await nav(b, '续期下载').click()
  await expect(b.locator('.pager')).toContainText('/ 2')
  await b.unrouteAll()
  await b.getByTitle('账号与工作区').click()
  await b.locator('input[type=password]').fill('sync-test-password')
  await b.getByRole('button', { name: '登录', exact: true }).click()
  await expect(b.getByText('刷新目录', { exact: true })).toBeVisible()
  await a.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect(a.locator('.pager')).toContainText('/ 2')
  await b.close()
})

test('a second rejection after successful renewal suspends polling', async ({ page }) => {
  await login(page, `${randomUUID()}@example.org`, true)
  let pulls = 0
  await page.route('**/workspace/pull', (route) => {
    pulls++
    return route.fulfill({ status: 401 })
  })
  await page.getByText('刷新目录', { exact: true }).click()
  await expect(page.getByText('会话已失效，请重新登录')).toBeVisible()
  await expect(page.getByText('目录同步已暂停')).toBeVisible()
  expect(pulls).toBe(2)
})

test('trashing an uncached note skips download and remote purge keeps the open editor usable', async ({
  browser,
  page: a,
  request,
}) => {
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  const initial = a.waitForResponse('**/docs/*/push')
  await blank(a, '跨端删除')
  const body = await initial
  const id = body.url().split('/').at(-2)
  const b = await browser.newPage()
  await login(b, email)
  const downloads: string[] = []
  b.on('request', (r) => {
    if (r.url().endsWith(`/docs/${id}/snapshot`)) downloads.push(r.url())
  })
  const trashed = b.waitForResponse('**/workspace/push')
  await b.getByTitle('将「跨端删除」移入回收站').click()
  const workspaceVersion = (await (await trashed).json()).version
  await expect(nav(b, '跨端删除')).toHaveCount(0)
  expect(downloads).toEqual([])
  await b.close()

  // Issue the purge from another device while the writer stays open.
  const session = await request.post('/api/v1/auth/login', {
    data: {
      email,
      password: 'sync-test-password',
      credentialDelivery: 'token',
      deviceName: 'test',
    },
  })
  expect(session.ok()).toBeTruthy()
  const purge = await request.post('/api/v1/workspace/purge', {
    headers: { Authorization: `Bearer ${(await session.json()).accessToken}` },
    data: {
      requestId: randomUUID(),
      targetId: id,
      workspaceVersion,
      members: [{ id, kind: 'note', parentId: null, version: (await body.json()).version }],
    },
  })
  expect(purge.ok()).toBeTruthy()
  await refresh(a)
  await expect(a.locator('header strong')).toContainText('云端已永久删除')
  await addPage(a, 2)
  await expect(nav(a, '跨端删除')).toHaveCount(0)
  await expect(a.locator('header strong')).toContainText('云端已永久删除')
})

test('discarding an open recovery offline keeps the stale directory entry hidden across restart', async ({
  page: a,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  await a.routeWebSocket('**/ws/v1', () => {})
  await login(a, email, true)
  await blank(a, '丢弃后隐藏')
  await expect(a.getByText('云端已同步')).toBeVisible()
  const b = await browser.newPage()
  await login(b, email)
  const check = await pauseNextVersionCheck(a)
  await a.getByText('刷新目录', { exact: true }).click()
  await check.started
  // The body endpoint sees the purge before A can pull its directory tombstone.
  await a.route('**/workspace/pull', (route) => route.abort())
  await b.getByTitle('将「丢弃后隐藏」移入回收站').click()
  await b.locator('.bin').click()
  await b.getByTitle('彻底删除「丢弃后隐藏」').click()
  await b.getByText('确认彻底删除').click()
  await expect(b.getByText('回收站为空')).toBeVisible()
  await b.close()
  await check.resume()
  await expect(a.locator('header strong')).toContainText('修改仅存本机')
  await a.context().setOffline(true)
  await a.getByText('丢弃副本').click()
  await a.getByText('确认丢弃').click()
  await expect(a.locator('header strong')).toHaveText('笔记库')
  await expect(a.locator('.bin')).not.toContainText('份恢复副本')
  await expect(nav(a, '丢弃后隐藏')).toHaveCount(0)
  await a.reload()
  await expect(a.locator('.bin')).toBeEnabled()
  await expect(nav(a, '丢弃后隐藏')).toHaveCount(0)
  await a.locator('.bin').click()
  await expect(a.getByText('回收站为空')).toBeVisible()
  const checks: string[] = []
  a.on('request', (req) => {
    if (req.url().includes('/docs/')) checks.push(req.url())
  })
  await a.unroute('**/workspace/pull')
  await a.context().setOffline(false)
  await expect(a.getByText('刷新目录', { exact: true })).toBeVisible()
  await expect(a.getByText('回收站为空')).toBeVisible()
  expect(checks).toEqual([])
})

test('purge freezes the subtree and versions, rejects edits and retries only the confirmed request', async ({
  page: a,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  const b = await browser.newPage()
  await login(a, email, true)
  await a.getByTitle('新建文件夹').click()
  await a.getByPlaceholder('文件夹名称').fill('课程')
  await a.getByRole('button', { name: '创建', exact: true }).click()
  await nav(a, '课程').click()
  await blank(a, '课后习题')
  await expect(a.getByText('云端已同步')).toBeVisible()
  await login(b, email)
  await nav(b, '课程').click()
  await nav(b, '课后习题').click()
  await expect(b.getByText('云端已同步')).toBeVisible()
  await a.context().setOffline(true)
  await a.getByRole('button', { name: '根目录' }).click()
  await a.getByTitle('将「课程」移入回收站').click()
  await a.locator('.bin').click()
  const remove = a.getByTitle('彻底删除「课程」')
  await expect(remove).toBeDisabled()
  const requests: string[] = []
  await a.route('**/workspace/purge', async (route) => {
    requests.push(route.request().postData()!)
    if (requests.length === 2) {
      expect((await route.fetch()).status()).toBe(200)
      return route.abort()
    }
    await route.continue()
  })
  await addPage(b, 2)
  await expect(b.getByText('云端已同步')).toBeVisible()
  await a.context().setOffline(false)
  await expect(a.getByText('刷新目录')).toBeVisible()
  expect(requests).toHaveLength(0)
  await nav(a, '课程').click()
  await a.locator('.bin').click()
  await nav(a, '课程').click()
  await nav(a, '课后习题').click()
  await expect(a.locator('.pager')).toContainText('/ 2')
  await a.getByRole('button', { name: '根目录' }).click()
  await a.getByTitle('将「课程」移入回收站').click()
  await a.locator('.bin').click()
  await remove.click()
  const dialog = a.getByRole('dialog', { name: '彻底删除' })
  await expect(dialog.getByRole('listitem')).toHaveText(['课程', '课程 / 课后习题'])
  await addPage(b, 3)
  await expect(b.getByText('云端已同步')).toBeVisible()
  await dialog.getByText('确认彻底删除').click()
  await expect(dialog).toContainText('已变化')
  await dialog.getByRole('button', { name: '刷新删除范围' }).click()
  await dialog.getByText('确认彻底删除').click()
  await dialog.getByRole('button', { name: '重试同一请求' }).click()
  await expect(dialog).not.toBeVisible()
  await expect(a.getByText('回收站为空')).toBeVisible()
  expect(requests).toHaveLength(3)
  const [stale, fresh] = requests.map((body) => JSON.parse(body))
  expect(stale.requestId).not.toBe(fresh.requestId)
  expect(stale.members[1].version).not.toEqual(fresh.members[1].version)
  expect(fresh.members[1].parentId).toBe(fresh.targetId)
  expect(requests[1]).toBe(requests[2])
  await b.close()
})

test('a purge during preview invalidates confirmation and refreshes the directory without a socket', async ({
  page: a,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  const b = await browser.newPage()
  await login(b, email, true)
  await blank(b, '已过期')
  await expect(b.getByText('云端已同步')).toBeVisible()
  const trash = b.waitForResponse('**/workspace/push')
  await b.getByTitle('移入回收站').click()
  await trash
  await a.routeWebSocket('**/ws/v1', () => {})
  await login(a, email)
  await a.locator('.bin').click()
  const check = await pauseNextVersionCheck(a)
  await a.getByTitle('彻底删除「已过期」').click()
  await check.started
  await b.locator('.bin').click()
  await b.getByTitle('彻底删除「已过期」').click()
  await b.getByText('确认彻底删除').click()
  await expect(b.getByRole('dialog', { name: '彻底删除' })).not.toBeVisible()
  const pull = a.waitForResponse('**/workspace/pull')
  await check.resume()
  expect((await pull).ok()).toBeTruthy()
  const dialog = a.getByRole('dialog', { name: '彻底删除' })
  await expect(dialog).toContainText('目标或子项已被恢复或永久删除')
  await expect(dialog.getByText('确认彻底删除')).toHaveCount(0)
  await dialog.getByText('取消').click()
  await expect(a.getByText('回收站为空')).toBeVisible()
  await b.close()
})

test('offline ink survives a missing final version and a lost purge response without replay or resurrection', async ({
  page: a,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  const b = await browser.newPage()
  await login(a, email, true)
  const push = a.waitForResponse('**/docs/*/push')
  await blank(a, '离线手稿')
  const original = (await push).url()
  await login(b, email)
  await nav(b, '离线手稿').click()
  await expect(b.getByText('云端已同步')).toBeVisible()
  await b.context().setOffline(true)
  await b.getByLabel('手写画布').click({ position: { x: 240, y: 140 } })
  await expect(b.getByLabel('已保存笔迹')).toBeVisible()
  await b.locator('.brand').click()
  await a.getByTitle('移入回收站').click()
  await a.locator('.bin').click()
  await a.getByTitle('彻底删除「离线手稿」').click()
  let purges = 0
  await a.route('**/workspace/purge', async (route) => {
    purges++
    expect((await route.fetch()).ok()).toBeTruthy()
    await route.abort()
  })
  await a.getByText('确认彻底删除').click()
  await expect(a.getByRole('button', { name: '重试同一请求' })).toBeVisible()
  await a.reload()
  await expect(a.getByText('刷新目录')).toBeVisible()
  await a.locator('.bin').click()
  await expect(a.getByText('回收站为空')).toBeVisible()
  expect(purges).toBe(1)
  const uploads: string[] = []
  b.on('request', (req) => {
    if (req.url().endsWith('/push')) uploads.push(req.url())
  })
  await b.route('**/docs/*/version', (route) =>
    route.fulfill({ status: 410, json: { code: 'DOC_PURGED' } }),
  )
  const check = b.waitForResponse('**/docs/*/version')
  await b.context().setOffline(false)
  await check
  await expect(nav(b, '离线手稿')).toHaveCount(0)
  await b.unroute('**/docs/*/version')
  await b.clock.install()
  await b.reload()
  await expect(b.locator('.bin')).toContainText('1 份恢复副本')
  await expect(b.getByText('刷新目录')).toBeVisible()
  const pulls: string[] = []
  b.on('request', (req) => {
    if (req.url().endsWith('/workspace/pull')) pulls.push(req.url())
  })
  await b.locator('.bin').click()
  await nav(b, '离线手稿').click()
  await expect(b.getByLabel('已保存笔迹')).toBeVisible()
  await expect(b.locator('header strong')).toContainText('修改仅存本机')
  await addPage(b, 2)
  await b.clock.fastForward(1000) // Pass the editor sync debounce without triggering the poll.
  expect(pulls).toEqual([])
  await b.getByText('丢弃副本').click()
  await b.getByRole('dialog').getByText('取消').click()
  await expect(nav(b, '离线手稿')).toHaveCount(1)
  expect(uploads).toEqual([])
  const saved = b.waitForResponse('**/docs/*/push')
  await b.getByText('另存为新笔记').click()
  expect((await saved).url()).not.toBe(original)
  await expect(b.locator('.pager')).toContainText('/ 2')
  await expect(b.getByLabel('已保存笔迹')).toBeVisible()
  await b.locator('.bin').click()
  await nav(b, '离线手稿').click()
  await b.getByText('丢弃副本').click()
  await b.getByText('确认丢弃').click()
  await expect(b.getByText('回收站为空')).toBeVisible()
  await b.reload()
  await nav(b, '离线手稿').click()
  await expect(b.getByLabel('已保存笔迹')).toBeVisible()
  await b.close()
})

test('a pending PDF alone protects a closed recovery copy and its original across accounts', async ({
  page: a,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await a.route('**/api/v1/uploads', (route) => route.abort())
  await a.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await expect(a.getByText('正文已同步，附件待同步')).toBeVisible()
  await a.locator('.brand').click()
  await a.context().setOffline(true)
  const b = await browser.newPage()
  await login(b, email)
  await b.getByTitle('将「pdf_reference」移入回收站').click()
  await b.locator('.bin').click()
  await b.getByTitle('彻底删除「pdf_reference」').click()
  await b.getByText('确认彻底删除').click()
  await expect(b.getByText('回收站为空')).toBeVisible()
  await b.close()
  await a.context().setOffline(false)
  await expect(a.locator('.bin')).toContainText('1 份恢复副本')
  await login(a, `${randomUUID()}@example.org`, true)
  await a.locator('.bin').click()
  await expect(a.getByText('回收站为空')).toBeVisible()
  await login(a, email)
  await a.locator('.bin').click()
  await nav(a, 'pdf_reference').click()
  await expect(a.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
  await a.getByText('另存为新笔记').click()
  await expect(a.getByText('正文已同步，附件待同步')).toBeVisible()
  await expect(a.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
})

test('a recovery without its PDF keeps the page, ink and original repair prompt', async ({
  page: a,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await a.route('**/api/v1/uploads', (route) => route.abort())
  await a.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await expect(a.getByText('正文已同步，附件待同步')).toBeVisible()
  const b = await browser.newPage()
  await login(b, email)
  await nav(b, 'pdf_reference').click()
  const missing = b.getByRole('button', { name: /补回原件/ })
  await expect(missing).toBeVisible()
  await b.context().setOffline(true)
  await b.getByTitle('压感笔').click()
  const sheet = b.locator('.sheet').first()
  await sheet.getByLabel('手写画布').click({ position: { x: 200, y: 120 } })
  await expect(sheet.getByLabel('已保存笔迹')).toBeVisible()
  await b.locator('.brand').click()
  await a.getByTitle('移入回收站').click()
  await a.locator('.bin').click()
  await a.getByTitle('彻底删除「pdf_reference」').click()
  await a.getByText('确认彻底删除').click()
  await expect(a.locator('nav')).toContainText('本机恢复副本')
  await b.context().setOffline(false)
  await expect(b.locator('.bin')).toContainText('1 份恢复副本')
  await b.locator('.bin').click()
  await nav(b, 'pdf_reference').click()
  await expect(missing).toBeVisible()
  await expect(sheet.getByLabel('已保存笔迹')).toBeVisible()
  await b.getByText('另存为新笔记').click()
  await expect(b.locator('.pager')).toContainText('/ 2')
  await expect(missing).toBeVisible()
  await expect(sheet.getByLabel('已保存笔迹')).toBeVisible()
  await b.close()
})

test('batch copy preserves embedded images and chapter backgrounds under the new note ID', async ({
  page,
}) => {
  await page.goto('/')
  await blank(page, '同批复制')
  await blank(page, '图文笔记')
  await page.getByText('＋ 页后批注').click()
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.insertText('附图')
  await page
    .getByLabel('图片原件')
    .setInputFiles(resolve('../tests/fixtures/media/sample_64x48.png'))
  const image = page.locator('.chapters figure img')
  await expect(image).toBeVisible()
  await page.getByText('完成编辑').click()
  const background = page.locator('.fixed-page canvas').first()
  await expect(background).toBeVisible()
  await login(page, `${randomUUID()}@example.org`, true)
  await page.getByRole('button', { name: '复制本地笔记' }).click()
  await page.getByRole('checkbox', { name: /同批复制/ }).check()
  await page.getByRole('checkbox', { name: /图文笔记/ }).check()
  await page.getByText('复制所选 (2)').click()
  await expect(nav(page, '同批复制')).toHaveCount(1)
  await nav(page, '图文笔记').click()
  await page.getByTitle('下一页').click()
  await expect(background).toBeVisible()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(image).toBeVisible()
  await expect.poll(() => image.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(64)
})

test('offline ink survives restart and converges with another stroke and page without polling', async ({
  browser,
  page: a,
}) => {
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await blank(a, '共同书写')
  await expect(a.getByText('云端已同步')).toBeVisible()
  await login(b, email)
  await nav(b, '共同书写').click()
  await expect(b.getByText('云端已同步')).toBeVisible()
  await a.waitForFunction(() => !!navigator.serviceWorker.controller)
  await a.context().setOffline(true)
  await a.getByLabel('手写画布').click({ position: { x: 180, y: 160 } })
  await expect(a.getByLabel('已保存笔迹')).toBeVisible()
  await expect(a.getByText('云端待同步')).toBeVisible()
  await a.reload()
  await nav(a, '共同书写').click()
  await expect(a.getByLabel('已保存笔迹')).toBeVisible()
  await b.getByLabel('手写画布').click({ position: { x: 260, y: 190 } })
  await addPage(b, 2)
  await expect(b.getByText('云端已同步')).toBeVisible()
  await b.getByTitle('页面管理', { exact: true }).click()
  await expect(b.locator('.panel-meta').first()).toContainText('1 笔')
  await a.context().setOffline(false)
  await expect(a.locator('.pager')).toContainText('/ 2')
  await a.getByTitle('页面管理', { exact: true }).click()
  for (const page of [a, b]) await expect(page.locator('.panel-meta').first()).toContainText('2 笔')
  // Remote changes must not replace the current session or enter its history.
  await b.getByTitle('撤销', { exact: true }).click()
  await expect(a.locator('.pager')).toContainText('/ 1')
  await expect(a.locator('.panel-meta').first()).toContainText('2 笔')
  await b.close()
})

test('rejecting the remote transaction leaves the same version available to pull on restart', async ({
  browser,
  page: a,
}) => {
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await blank(a, '事务重试')
  await expect(a.getByText('云端已同步')).toBeVisible()
  await login(b, email)
  await nav(b, '事务重试').click()
  await expect(b.getByText('云端已同步')).toBeVisible()
  await b.evaluate(() => {
    const put = IDBObjectStore.prototype.put
    IDBObjectStore.prototype.put = function (...args) {
      const result = put.apply(this, args)
      if (this.name === 'notes') this.transaction.abort()
      return result
    }
  })
  const received = b.waitForRequest('**/docs/*/pull')
  await addPage(a, 2)
  const original = (await received).postDataJSON()
  await expect(b.getByText('云端同步失败')).toBeVisible()
  await expect(b.locator('.pager')).toContainText('/ 1')
  const retry = b.waitForRequest('**/docs/*/pull')
  await b.reload()
  expect((await retry).postDataJSON()).toEqual(original)
  await expect(b.getByText('刷新目录', { exact: true })).toBeVisible()
  await nav(b, '事务重试').click()
  await expect(b.locator('.pager')).toContainText('/ 2')
  await b.close()
})

test('composition defers a live Markdown merge and the final text reaches both editors', async ({
  browser,
  page: a,
}) => {
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await blank(a, '组词')
  await a.getByText('＋ 页后批注').click()
  const text = (page: Page) => page.getByLabel('即时编辑正文')
  await text(a).focus()
  await a.keyboard.insertText('原稿')
  await a.getByText('完成编辑').click()
  await expect(a.locator('.fixed-page')).toHaveCount(1)
  await expect(a.getByText('云端已同步')).toBeVisible()
  await login(b, email)
  await nav(b, '组词').click()
  for (const page of [a, b]) {
    await page.getByText('编辑 Markdown', { exact: true }).click()
    await expect(text(page)).toContainText('原稿')
  }
  await expect(b.getByText('云端已同步')).toBeVisible()
  await text(b).focus()
  await text(b).dispatchEvent('compositionstart')
  const pulled = b.waitForResponse('**/docs/*/pull')
  await text(a).focus()
  await a.keyboard.press('Control+End')
  await a.keyboard.insertText('远端')
  expect((await pulled).ok()).toBeTruthy()
  await expect(b.getByText('云端待同步')).toBeVisible()
  await expect(text(b)).not.toContainText('远端')
  await b.keyboard.insertText('本地')
  await text(b).dispatchEvent('compositionend')
  for (const page of [a, b]) {
    await expect(text(page)).toContainText('本地')
    await expect(text(page)).toContainText('远端')
    await expect(text(page)).toContainText('原稿')
  }
  await b.close()
})

test('an annotated layout remains writable without its PDF and the image reference retains the source', async ({
  browser,
  page: a,
}) => {
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await a.route('**/api/v1/uploads', (route) => route.abort())
  await blank(a, '保留批注')
  await a.getByText('＋ 页后批注').click()
  await a.getByLabel('即时编辑正文').focus()
  await a.keyboard.insertText('带图的正文')
  await a.getByLabel('图片原件').setInputFiles(resolve('../tests/fixtures/media/sample_64x48.png'))
  await expect(a.locator('.chapters figure img')).toBeVisible()
  await a.getByText('完成编辑').click()
  const sheet = (page: Page) => page.locator('.fixed-page').first()
  await sheet(a).getByLabel('手写画布').click()
  await expect(sheet(a).getByLabel('已保存笔迹')).toBeVisible()
  await expect(a.getByText('正文已同步，附件待同步')).toBeVisible()
  await login(b, email)
  const uploaded: string[] = []
  b.on('request', (r) => {
    if (r.url().endsWith('/push')) uploaded.push(r.url())
  })
  await nav(b, '保留批注').click()
  await sheet(b).scrollIntoViewIfNeeded()
  await expect(b.getByText('底图暂缺，仍可手写')).toBeVisible()
  await expect(sheet(b).getByLabel('已保存笔迹')).toBeVisible()
  b.once('dialog', (dialog) => dialog.dismiss())
  await b.getByText('重新排版').click()
  await expect(b.getByText('底图暂缺，仍可手写')).toBeVisible()
  b.once('dialog', (dialog) => dialog.accept())
  await b.getByText('编辑 Markdown', { exact: true }).click()
  await expect(b.getByLabel('即时编辑正文')).toContainText('带图的正文')
  await expect(b.getByText('图片原件不可用')).toBeVisible()
  await b.getByText('完成编辑').click()
  await expect(sheet(b).getByLabel('已保存笔迹')).toBeVisible()
  await refresh(b)
  expect(uploaded).toEqual([])
  await b.close()
})

test('only the writing tab exchanges the open note and takeover transfers that role', async ({
  page: writer,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  await login(writer, email, true)
  await blank(writer, '多标签同步')
  await expect(writer.getByText('云端已同步')).toBeVisible()
  const reader = await writer.context().newPage()
  const requests: string[] = []
  reader.on('request', (request) => {
    if (request.url().includes('/docs/')) requests.push(request.url())
  })
  await reader.goto('/')
  await nav(reader, '多标签同步').click()
  await expect(reader.getByText('在此页编辑')).toBeVisible()
  await expect(reader.getByText('刷新目录', { exact: true })).toBeVisible()
  const remote = await browser.newPage()
  await login(remote, email)
  await nav(remote, '多标签同步').click()
  await expect(remote.getByText('云端已同步')).toBeVisible()
  const pulled = writer.waitForResponse('**/docs/*/pull')
  await addPage(remote, 2)
  expect((await pulled).ok()).toBeTruthy()
  for (const tab of [writer, reader]) await expect(tab.locator('.pager')).toContainText('/ 2')
  await refresh(reader)
  expect(requests).toEqual([])
  await expect(reader.getByText(/云端.*同步/)).toHaveCount(0)
  await reader.getByText('在此页编辑').click()
  await expect(writer.getByText('在此页编辑')).toBeVisible()
  await expect(reader.getByText('云端已同步')).toBeVisible()
  await addPage(reader, 3)
  for (const tab of [writer, remote]) await expect(tab.locator('.pager')).toContainText('/ 3')
  await remote.close()
})

test('periodic recovery checks the open note and rotates through the background cache', async ({
  page,
}) => {
  await page.clock.install()
  await page.routeWebSocket('**/ws/v1', () => {})
  await login(page, `${randomUUID()}@example.org`, true)
  const ids: string[] = []
  for (const title of ['第一篇', '第二篇', '第三篇', '阅读中']) {
    const pushed = page.waitForRequest('**/docs/*/push')
    await blank(page, title)
    ids.push((await pushed).url().split('/').at(-2)!)
    await expect(page.getByText('云端已同步')).toBeVisible()
  }
  const checked: string[] = []
  page.on('request', (request) => {
    if (request.url().endsWith('/version')) checked.push(request.url().split('/').at(-2)!)
  })
  for (let i = 0; i < 3; i++) {
    const poll = page.waitForResponse('**/workspace/pull')
    await page.clock.fastForward(15000)
    await poll
    await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
    expect(checked.slice(i * 2)).toHaveLength(2)
    expect(checked.slice(i * 2)).toContain(ids.at(-1))
  }
  expect(new Set(checked)).toEqual(new Set(ids))
})

test('opening a note during its background commit reads the new pages and stays writable', async ({
  page,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  await login(page, email, true)
  await blank(page, '提交中打开')
  await expect(page.getByText('云端已同步')).toBeVisible()
  await page.locator('button.brand').click()
  await expect(page.locator('header strong')).toHaveText('笔记库')
  const remote = await browser.newPage()
  await login(remote, email)
  await nav(remote, '提交中打开').click()
  await expect(remote.getByText('云端已同步')).toBeVisible()

  // Keep the real IndexedDB write transaction alive until open has started.
  await page.evaluate(() => {
    const put = IDBObjectStore.prototype.put
    IDBObjectStore.prototype.put = function (...args) {
      const request = put.apply(this, args)
      if (this.name === 'notes' && args[0].pages === 2) {
        IDBObjectStore.prototype.put = put
        const { dataset } = document.documentElement
        dataset.committing = 'true'
        const keepAlive = () => {
          if (dataset.committing) this.get(args[0].id).onsuccess = keepAlive
        }
        keepAlive()
      }
      return request
    }
  })
  await addPage(remote, 2)
  await page.waitForFunction(() => document.documentElement.dataset.committing)
  const item = nav(page, '提交中打开')
  await item.click()
  await expect(item).toBeDisabled()
  await page.evaluate(() => delete document.documentElement.dataset.committing)
  await expect(page.locator('.pager')).toContainText('/ 2')
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await addPage(page, 3)
  await expect(remote.locator('.pager')).toContainText('/ 3')
  await remote.close()
})

test('a newly edited note moves ahead of the background queue without a second check', async ({
  page,
}) => {
  await page.clock.install()
  await page.routeWebSocket('**/ws/v1', () => {})
  await login(page, `${randomUUID()}@example.org`, true)
  const titles = new Map<string, string>()
  for (const title of ['第一篇', '第二篇', '第三篇']) {
    const pushed = page.waitForRequest('**/docs/*/push')
    await blank(page, title)
    titles.set((await pushed).url().split('/').at(-2)!, title)
    await expect(page.getByText('云端已同步')).toBeVisible()
  }
  const checked: string[] = []
  page.on('request', (request) => {
    if (request.url().endsWith('/version')) checked.push(request.url().split('/').at(-2)!)
  })
  await refresh(page)
  const last = checked.at(-1)!
  checked.length = 0
  const check = await pauseNextVersionCheck(page)
  await page.getByText('刷新目录', { exact: true }).click()
  await check.started
  await nav(page, titles.get(last)!).click()
  await expect(page.locator('header strong')).toHaveText(titles.get(last)!)
  await addPage(page, 2)
  await expect(page.getByText('已保存到本机')).toBeVisible()
  await page.clock.fastForward(1000) // Let the edit request sync while the first check is blocked.
  const pushed = page.waitForResponse(`**/docs/${last}/push`)
  await check.resume()
  expect((await pushed).ok()).toBeTruthy()
  await expect(page.getByText('云端已同步')).toBeVisible()
  await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
  expect(checked[1]).toBe(last)
  expect(checked.sort()).toEqual([...titles.keys()].sort())
})

test('an upload during a failed save only sends the last committed edit until retry', async ({
  page: a,
  browser,
}) => {
  const email = `${randomUUID()}@example.org`
  await a.routeWebSocket('**/ws/v1', () => {})
  await login(a, email, true)
  await blank(a, '保存重试')
  await expect(a.getByText('云端已同步')).toBeVisible()
  const b = await browser.newPage()
  await login(b, email)
  await nav(b, '保存重试').click()
  await expect(b.getByText('云端已同步')).toBeVisible()

  const check = await pauseNextVersionCheck(a)
  await addPage(a, 2)
  await check.started
  await a.evaluate(() => {
    const put = IDBObjectStore.prototype.put
    IDBObjectStore.prototype.put = function (...args) {
      const request = put.apply(this, args)
      if (this.name === 'notes') {
        IDBObjectStore.prototype.put = put
        this.transaction.abort()
      }
      return request
    }
  })
  await a.getByTitle('添加页面').click()
  await a.getByRole('button', { name: '纯手写页' }).click()
  const retry = a.getByRole('button', { name: '重试保存' })
  await expect(retry).toBeVisible()
  await check.resume()
  await expect(b.locator('.pager')).toContainText('/ 2')
  await retry.click()
  await expect(b.locator('.pager')).toContainText('/ 3')
  await b.close()
})

test('offline folder move and rename converge, and uncached notes move without fetching a body', async ({ browser, page: a }) => {
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  for (const name of ['课程', '习题']) {
    await a.getByTitle('新建文件夹').click()
    await a.getByPlaceholder('文件夹名称').fill(name)
    await a.getByRole('button', { name: '创建', exact: true }).click()
    await nav(a, name).click()
  }
  const initial = a.waitForResponse('**/docs/*/push')
  await blank(a, '例题')
  const url = (await initial).url().replace('/push', '/snapshot')
  await login(b, email)
  await nav(b, '课程').click()
  await a.locator('aside').getByText('课程', { exact: true }).click()
  for (const page of [a,b]) {
    await page.context().setOffline(true)
    await expect(page.getByText('目录同步已暂停')).toBeVisible()
  }
  await a.getByTitle('移动「习题」').click()
  await a.getByText('移动到这里').click()
  await expect(nav(a, '习题')).toHaveCount(0)
  await b.getByTitle('重命名「习题」').click()
  await b.getByPlaceholder('文件夹名称').fill('作业')
  await b.getByRole('button', { name: '保存', exact: true }).click()
  await expect(nav(b, '作业')).toBeVisible()
  for (const page of [a,b]) {
    await page.context().setOffline(false)
    await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
    await page.locator('aside').getByText('根目录', { exact: true }).click()
  }
  await refresh(a)
  await refresh(b)
  await expect(nav(a, '作业')).toBeVisible()
  await nav(b, '作业').click()
  await expect(nav(b, '例题')).toContainText('正文未下载')
  const gets: string[] = []
  b.on('request', (req) => { if (req.url().endsWith('/snapshot')) gets.push(req.url()) })
  await b.getByTitle('移动「例题」').click()
  await b.getByText('移动到这里').click()
  await expect(nav(b, '例题')).toHaveCount(0)
  await b.locator('aside').getByText('根目录', { exact: true }).click()
  await expect(nav(b, '例题')).toContainText('正文未下载')
  expect(gets).toEqual([])
  await nav(b, '例题').click()
  await expect(b.locator('header strong')).toContainText('例题')
  expect(gets).toEqual([url])
  await b.close()
})

test('moving a folder does not poll cached bodies or lose a queued edit', async ({ page }) => {
  await login(page, `${randomUUID()}@example.org`, true)
  for (const name of ['甲', '乙']) {
    const pushed = page.waitForResponse('**/docs/*/push')
    await blank(page, name)
    await pushed
    await expect(page.getByText('云端已同步', { exact: true })).toBeVisible()
  }
  for (const title of ['来源', '目标']) {
    const pushed = page.waitForResponse('**/workspace/push')
    await page.getByTitle('新建文件夹').click()
    await page.getByPlaceholder('文件夹名称').fill(title)
    await page.getByRole('button', { name: '创建', exact: true }).click()
    await pushed
    await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
  }
  const versions: string[] = []
  page.on('request', (req) => {
    if (req.url().match(/\/docs\/[^/]+\/version$/)) versions.push(req.url())
  })
  const moved = page.waitForResponse('**/workspace/push')
  await page.getByTitle('移动「来源」').click()
  await page.getByRole('dialog').getByText('目标').click()
  await page.getByText('移动到这里').click()
  await moved
  await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
  expect(versions).toEqual([])
  // Hold a directory round open while both the body and directory change.
  const blocked = Promise.withResolvers<Route>()
  await page.route('**/workspace/pull', blocked.resolve, { times: 1 })
  await page.getByTitle('重命名「目标」').click()
  await page.getByPlaceholder('文件夹名称').fill('归档')
  await page.getByRole('button', { name: '保存', exact: true }).click()
  const pull = await blocked.promise
  const saved = page.waitForResponse('**/docs/*/push')
  await addPage(page, 2)
  await page.getByTitle('将「归档」移入回收站').click()
  await expect(nav(page, '归档')).toHaveCount(0)
  await pull.continue()
  await saved
  await expect(page.getByText('云端已同步', { exact: true })).toBeVisible()
  expect(new Set(versions).size).toBe(1)
})

test('a truncated local original cannot reserve an upload before repair', async ({ page, browser }) => {
  const email = `${randomUUID()}@example.org`
  await login(page, email, true)
  const path = resolve('../docs/assets/pdf_reference.pdf')
  await page.route('**/assets/missing', route => route.abort())
  await page.locator('input[type=file]').setInputFiles(path)
  await expect(page.getByText('正文已同步，附件待同步')).toBeVisible()
  await damageCachedCourse(page, 6000)
  await page.reload()
  await nav(page, 'pdf_reference').click()
  await expect(page.getByRole('button', { name: /补回原件/ })).toBeVisible()
  await page.unroute('**/assets/missing')
  const missing = page.waitForResponse('**/assets/missing')
  await refresh(page)
  await missing
  const quota = page.waitForResponse('**/users/me/quota')
  await page.getByRole('button', { name: '附件管理' }).click()
  expect((await (await quota).json()).reservedBytes).toBe(0)
  await page.getByRole('button', { name: '关闭', exact: true }).click()
  await page.getByTitle('PDF 原件').click()
  const chooser = page.waitForEvent('filechooser')
  await page.getByRole('dialog', { name: 'PDF 原件' }).getByText('选择原件').click()
  await (await chooser).setFiles(path)
  await refresh(page)
  await expect(page.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
  const other = await browser.newPage()
  await login(other, email)
  await nav(other, 'pdf_reference').click()
  await expect(other.getByTitle('PDF 原件')).toBeVisible()
  await expect(other.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
  await other.close()
})

test('a migrated chapter resumes confirmed parts and refreshes an open page panel', async ({ page, browser }) => {
  test.setTimeout(60000)
  const email = `${randomUUID()}@example.org`
  await login(page, email, true)
  await blank(page, '排版迁移')
  await page.getByText('＋ 页后批注').first().click()
  await page.getByLabel('即时编辑正文').fill('排版迁移')
  let puts = 0
  page.on('request', r => { if (r.url().includes('/parts/')) puts++ })
  await page.route('**/uploads/*/complete', route => route.abort())
  const confirmed = page.waitForResponse(r => r.url().includes('/parts/') && r.status() === 204)
  await page.getByText('完成编辑').click()
  const session = (await confirmed).url().split('/parts/')[0]
  await expect(page.getByText('正文已同步，附件待同步')).toBeVisible()
  await page.evaluate(async () => {
    const name = (await indexedDB.databases()).find(db => db.name?.startsWith('nainote:user:'))!.name!
    const req = indexedDB.open(name)
    const db = await new Promise<IDBDatabase>(resolve => { req.onsuccess = () => resolve(req.result) })
    const tx = db.transaction(['assets', 'asset_refs'], 'readwrite')
    const refs = tx.objectStore('asset_refs').openCursor()
    refs.onsuccess = () => {
      const row = refs.result!
      const files = tx.objectStore('assets')
      row.delete()
      for (const hash of row.value.all) {
        const original = files.get(hash)
        original.onsuccess = () => {
          files.put(original.result, `layout:${row.key}:${hash}`)
          files.delete(hash)
        }
      }
    }
    await new Promise<void>((resolve, reject) => { tx.oncomplete = () => resolve(); tx.onabort = reject })
    db.close()
  })
  const resumed = page.waitForResponse(session)
  await page.unroute('**/uploads/*/complete')
  await page.reload()
  await nav(page, '排版迁移').click()
  await page.getByTitle('下一页').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  expect((await resumed).ok()).toBeTruthy()
  await expect(page.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
  expect(puts).toBe(1)
  const b = await browser.newPage()
  const download = Promise.withResolvers<Route>()
  await b.route('http://127.0.0.1:9000/**', download.resolve, { times: 1 })
  await login(b, email)
  await nav(b, '排版迁移').click()
  await b.getByTitle('下一页').click()
  await b.getByTitle('页面管理', { exact: true }).click()
  await expect(b.getByText('PDF预览失败')).toBeVisible()
  await (await download.promise).continue()
  await expect(b.locator('.fixed-page canvas').first()).toBeVisible()
  await expect.poll(() => b.locator('.page-panel .thumb-box canvas').first().evaluate(c => (c as HTMLCanvasElement).width)).toBeGreaterThan(0)
  await expect(b.getByText('PDF预览失败')).toHaveCount(0)
  await b.close()
})

test('originals resume after lost acknowledgement and refresh a cached body without reopening', async ({
  page: a,
  browser,
}) => {
  test.setTimeout(60000)
  const b = await browser.newPage()
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await a.route('**/uploads/*/complete', (route) => route.abort())
  let puts = 0
  const part = Promise.withResolvers<Route>()
  a.on('request', (request) => {
    if (request.url().includes('/parts/')) puts++
  })
  await a.route('**/uploads/*/parts/*', part.resolve, { times: 1 })
  await a.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  const upload = await part.promise
  const response = await upload.fetch()
  expect(response.status()).toBe(204)
  await expect(a.getByText('正文已同步，附件待同步')).toBeVisible()
  await upload.abort()
  await login(b, email)
  let requests = 0
  b.on('request', (r) => {
    if (r.url().includes('/api/v1/assets/') && r.method() === 'GET') requests++
  })
  await nav(b, 'pdf_reference').click()
  await expect(b.locator('.pager')).toContainText('1 / 2')
  await expect(b.getByText('正文已同步，附件待同步')).toBeVisible()
  expect(requests).toBe(0)
  const headers: string[] = []
  await b.route('http://127.0.0.1:9000/**', async (route) => {
    const req = route.request()
    expect(req.headers().authorization).toBeUndefined()
    headers.push(req.headers().range ?? '')
    if (headers.length === 1)
      return route.fulfill({ status: 403, headers: { 'Access-Control-Allow-Origin': '*' } })
    if (headers.length === 2) {
      const data = await (await route.fetch()).body()
      return route.fulfill({
        status: 200,
        body: data.subarray(0, 1111),
        headers: { 'Access-Control-Allow-Origin': '*' },
      })
    }
    await route.continue()
  })
  await a.unroute('**/uploads/*/complete')
  await a.reload()
  await expect.poll(() => headers.length, { timeout: 20000 }).toBeGreaterThanOrEqual(2)
  await b.reload()
  await nav(b, 'pdf_reference').click()
  await expect.poll(() => headers, { timeout: 18000 }).toContain('bytes=1111-')
  await expect(b.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
  await expect(b.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
  expect(puts).toBe(1)
  await b.context().setOffline(true)
  await b.reload()
  await nav(b, 'pdf_reference').click()
  await expect(b.locator('.pager')).toContainText('1 / 2')
  await expect(b.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
  await b.close()
})

for (const historical of [{ status: 'ready' }, { status: 'failed', errorCode: 'INVALID_DATA' }]) {
  test(`a missing original can be uploaded after an old ${historical.status} session`, async ({ page, browser }) => {
    const email = `${randomUUID()}@example.org`
    await login(page, email, true)
    const uploadId = randomUUID()
    await page.route('**/api/v1/uploads', route => route.fulfill({ json: { status: 'verifying', uploadId } }), { times: 1 })
    await page.route(`**/uploads/${uploadId}`, route => route.fulfill({ json: historical }))
    await page.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
    await expect.poll(async () => {
      await refresh(page)
      return page.getByText('云端已同步', { exact: true }).isVisible()
    }, { timeout: 18000 }).toBe(true)
    const other = await browser.newPage()
    await login(other, email)
    await nav(other, 'pdf_reference').click()
    await expect(other.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
    await other.context().setOffline(true)
    await other.reload()
    await nav(other, 'pdf_reference').click()
    await expect(other.getByTitle('PDF 原件')).toBeVisible()
    await expect(other.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
    await other.close()
  })
}

test('a malformed PDF stops uploading while another attachment can still sync', async ({ page }) => {
  await login(page, `${randomUUID()}@example.org`, true)
  const pdf = readFileSync(resolve('../docs/assets/pdf_reference.pdf')).toString('latin1')
  const buffer = Buffer.from(pdf.replace('/Rotate 90', '/Rotate 45'), 'latin1')
  let attempts = 0
  page.on('request', request => {
    if (request.url().endsWith('/uploads') && request.postDataJSON().size === buffer.length) attempts++
  })
  await page.locator('input[type=file]').setInputFiles({name:'invalid.pdf', mimeType:'application/pdf', buffer})
  const error = page.getByText('附件格式无效，无法上传', { exact: true })
  await expect.poll(async () => {
    await refresh(page)
    return error.isVisible()
  }, { timeout: 15000 }).toBe(true)
  for (let i = 0; i < 3; i++) await refresh(page)
  const complete = page.waitForResponse('**/uploads/*/complete')
  await page.getByText('＋ 页后批注').first().click()
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.insertText('独立的章节排版')
  await page.getByText('完成编辑').click()
  expect((await complete).ok()).toBeTruthy()
  expect(attempts).toBe(1)
})

async function damageCachedCourse(page: Page, size = 3) {
  await page.evaluate(async size => {
    const name = (await indexedDB.databases()).find(db => db.name?.startsWith('nainote:user:'))!.name!
    const db = await new Promise<IDBDatabase>((resolve) => {
      const req = indexedDB.open(name)
      req.onsuccess = () => resolve(req.result)
    })
    const tx = db.transaction('assets', 'readwrite')
    const cursor = tx.objectStore('assets').openCursor()
    cursor.onsuccess = () => cursor.result!.update(new File([cursor.result!.value.slice(0, size)], 'broken.pdf'))
    await new Promise<void>((resolve, reject) => { tx.oncomplete = () => resolve(); tx.onabort = reject })
    db.close()
  }, size)
}

async function pauseManualDownload(page: Page) {
  const download = Promise.withResolvers<Route>()
  await page.route('http://127.0.0.1:9000/**', download.resolve, { times: 1 })
  await page.getByRole('button', { name: '下载全部附件' }).click()
  return download.promise
}

async function startCourseRepair(a: Page, b: Page) {
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  await a.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await expect(a.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
  // Pull the remote edits together on foreground, without extra asset-ready hints.
  await b.routeWebSocket('**/ws/v1', () => {})
  await login(b, email)
  await nav(b, 'pdf_reference').click()
  await expect(b.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
  await b.getByRole('button', { name: '附件管理' }).click()
  await damageCachedCourse(b)
  return pauseManualDownload(b)
}

test('a failed download only blocks attachments the note still needs', async ({ page: a, browser }) => {
  const b = await browser.newPage()
  const download = await startCourseRepair(a, b)
  await download.abort()
  await expect(b.getByText('部分附件尚未就绪，请稍后重试')).toBeVisible()

  const held = await pauseManualDownload(b)
  await addPage(a, 3)
  await a.getByTitle('页面管理').click()
  // Remove both course pages, leaving the blank page at the end.
  for (let i = 0; i < 2; i++) await a.getByTitle('删除此页').first().click()
  await expect(a.locator('.pager')).toContainText('1 / 1')
  await expect(a.getByText('云端已同步', { exact: true })).toBeVisible()
  await b.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect(b.locator('.pager')).toContainText('1 / 1')
  await held.abort()
  await expect(b.getByText('本篇所需附件已在本机')).toBeVisible()
  await b.close()
})

test('an older manual download cannot confirm a new remote attachment', async ({ page: a, browser }) => {
  const b = await browser.newPage()
  const download = await startCourseRepair(a, b)
  const next = Promise.withResolvers<Route>()
  await b.route('**/assets/missing', next.resolve, { times: 1 })
  await a.getByText('＋ 页后批注').first().click()
  await a.getByLabel('即时编辑正文').focus()
  await a.keyboard.insertText('新排版')
  await a.getByText('完成编辑').click()
  await expect(a.locator('.fixed-page canvas').first()).toBeVisible()
  await expect(a.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
  await b.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect(b.locator('.pager')).toContainText('/ 3', { timeout: 15000 })
  await download.continue()
  const check = await next.promise
  await expect(b.getByText('笔记已更新，请重新下载附件')).toBeVisible()
  await expect(b.getByText('正文已同步，附件待同步')).toBeVisible()
  await check.continue()
  await expect(b.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 15000 })
  await b.context().setOffline(true)
  await b.reload()
  await nav(b, 'pdf_reference').click()
  await b.getByTitle('下一页').click()
  await expect(b.locator('.fixed-page canvas').first()).toBeVisible()
  await expect(b.getByText('底图暂缺，仍可手写')).toHaveCount(0)
  await b.close()
})

test('a quota refusal leaves Markdown and its layout usable, then fills in the missing image', async ({
  page: a,
  browser,
}) => {
  test.setTimeout(60000)
  const email = `${randomUUID()}@example.org`
  await login(a, email, true)
  let refused = false
  await a.route('**/api/v1/uploads', async (route) => {
    if (route.request().postDataJSON().mediaType === 'image/png') {
      // Simulate another device reserving this upload while our client only sees a refusal.
      if (!refused) expect((await route.fetch()).ok()).toBeTruthy()
      refused = true
      return route.fulfill({ status: 413, json: { code: 'QUOTA_EXCEEDED' } })
    }
    return route.continue()
  })
  await blank(a, '图文同步')
  await a.getByText('＋ 页后批注').click()
  await a.getByLabel('即时编辑正文').focus()
  await a.keyboard.insertText('附图')
  await a.getByLabel('图片原件').setInputFiles(resolve('../tests/fixtures/media/sample_64x48.png'))
  await expect(a.locator('.chapters figure img')).toBeVisible()
  const complete = a.waitForResponse('**/uploads/*/complete')
  await a.getByText('完成编辑').click()
  expect((await complete).ok()).toBeTruthy()
  // The layout may finish uploading before the image reservation is rejected.
  await expect(a.getByText(/云端空间不足，附件需要/)).toBeVisible({ timeout: 15000 })
  expect(refused).toBeTruthy()
  await a.getByRole('button', { name: '附件管理' }).click()
  await a.getByRole('button', { name: '下载全部附件' }).click()
  await expect(a.getByText('本篇所需附件已在本机')).toBeVisible()
  await expect(a.getByText(/云端空间不足，附件需要/)).toBeVisible()
  await a.getByRole('button', { name: '关闭', exact: true }).click()
  const b = await browser.newPage()
  await login(b, email)
  await nav(b, '图文同步').click()
  await b.getByTitle('下一页').click()
  await expect(b.locator('.fixed-page canvas').first()).toBeVisible({ timeout: 18000 })
  await expect(b.getByText('底图暂缺，仍可手写')).toHaveCount(0, { timeout: 15000 })
  await b.getByText('编辑 Markdown', { exact: true }).click()
  await expect(b.getByText('图片原件不可用')).toBeVisible()
  await a.route('**/users/me/quota', async route => {
    const q = await (await route.fetch()).json()
    expect(q.reservedBytes).toBeGreaterThan(0)
    await route.fulfill({ json: { ...q, quotaBytes: q.usedBytes + q.reservedBytes } })
  })
  await a.unroute('**/api/v1/uploads')
  await refresh(a)
  await expect(b.locator('.chapters figure img')).toBeVisible({ timeout: 20000 })
  await expect(b.getByText('图片原件不可用')).toHaveCount(0)
  await b.close()
})

test('online release retains the confirmed request only until refresh or restart', async ({
  page,
}) => {
  await login(page, `${randomUUID()}@example.org`, true)
  const ref = { docId: randomUUID(), unitId: randomUUID(), blockId: randomUUID() }
  const asset = { hash: 'ab'.repeat(32), size: 2048, hiddenRefs: [ref] }
  const requests: { requestId: string; assets: unknown[] }[] = []
  await page.route('**/api/v1/assets/unused', (route) =>
    route.fulfill({ json: { assets: [asset] } }),
  )
  await page.route('**/api/v1/assets/release', (route) => {
    requests.push(route.request().postDataJSON())
    if (requests.length === 2) {
      asset.hiddenRefs = [{ ...ref, blockId: randomUUID() }]
      return route.fulfill({ status: 409, json: { code: 'VERSION_CHANGED' } })
    }
    return route.abort()
  })
  const click = (name: string) => page.getByRole('button', { name, exact: true }).click()
  const select = async () => {
    await page.getByRole('checkbox').check()
    await click('释放所选 (1)')
    await click('确认释放')
    await expect(page.getByText(/未确认释放结果/)).toBeVisible()
  }
  await click('附件管理')
  await click('查看未使用附件')
  await expect(page.getByText(new RegExp(ref.blockId))).toBeVisible()
  await select()
  await click('确认释放')
  await expect(page.getByText(/引用已变化/)).toBeVisible()
  await expect(page.getByRole('checkbox')).not.toBeChecked()
  expect(requests[0].assets).toEqual([{ hash: asset.hash, hiddenRefs: [ref] }])
  expect(requests[1]).toEqual(requests[0])
  await select()
  expect(requests[2].requestId).not.toBe(requests[0].requestId)
  await page.reload()
  await expect(page.getByText('刷新目录', { exact: true })).toBeVisible()
  await click('附件管理')
  await click('查看未使用附件')
  await expect(page.getByRole('checkbox')).not.toBeChecked()
  expect(requests).toHaveLength(3)
})

test('manual cache clearing protects a second tab and supports offline reading after download', async ({
  page,
}) => {
  test.setTimeout(60000)
  await login(page, `${randomUUID()}@example.org`, true)
  const ready = page.waitForResponse('**/uploads/*/complete')
  await page.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await ready
  await refresh(page)
  await expect(page.getByText('云端已同步', { exact: true })).toBeVisible({ timeout: 18000 })
  const other = await page.context().newPage()
  await other.goto('/')
  await page.locator('.brand').click()
  const click = (name: string) => page.getByRole('button', { name, exact: true }).click()
  await click('附件管理')
  // Opening a reader while the cloud check is pending must still prevent deletion.
  const check = Promise.withResolvers<Route>()
  await page.route('**/assets/missing', check.resolve, { times: 1 })
  await click('清理本机已同步附件缓存')
  const checking = await check.promise
  await nav(other, 'pdf_reference').click()
  await expect(other.locator('.pager')).toContainText('1 / 2')
  await checking.continue()
  await expect(page.getByText(/请先关闭正在阅读/)).toBeVisible()
  await other.locator('.brand').click()
  await expect(other.locator('header strong')).toHaveText('笔记库')
  await damageCachedCourse(page)
  const repaired = page.waitForResponse('http://127.0.0.1:9000/**')
  await click('下载全部附件')
  expect((await repaired).ok()).toBeTruthy()
  await expect(page.getByText('本篇所需附件已在本机')).toBeVisible()
  await click('清理本机已同步附件缓存')
  await expect(page.getByText('已清理 1 个本机附件')).toBeVisible()
  const held = await pauseManualDownload(page)
  // A fresh tab starts a background check that waits for the active download.
  const background = other.waitForResponse('**/assets/missing')
  await other.reload()
  await background
  await other.getByRole('button', { name: '附件管理' }).click()
  await other.getByRole('button', { name: '清理本机已同步附件缓存' }).click()
  await expect(other.getByText(/等待其他标签页下载完成/)).toBeVisible()
  await held.continue()
  await expect(page.getByText('本篇所需附件已在本机')).toBeVisible()
  await page.context().setOffline(true)
  await page.reload()
  await nav(page, 'pdf_reference').click()
  await expect(page.getByTitle('PDF 原件')).toBeVisible()
  await expect(page.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
})

test('one download restores a course, layout and embedded image for offline use', async ({
  page,
}) => {
  test.setTimeout(60000)
  await login(page, `${randomUUID()}@example.org`, true)
  await page.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await page.getByText('＋ 页后批注').first().click()
  await page.getByLabel('即时编辑正文').focus()
  await page.keyboard.insertText('附图')
  await page
    .getByLabel('图片原件')
    .setInputFiles(resolve('../tests/fixtures/media/sample_64x48.png'))
  const image = page.locator('.chapters figure img')
  await expect(image).toBeVisible()
  const uploaded = new Set<string>()
  page.on('response', async (r) => {
    if (r.url().endsWith('/assets/missing') && r.ok()) {
      const { hashes } = r.request().postDataJSON()
      if (hashes.length === 3 && !(await r.json()).missing.length)
        hashes.forEach((key: string) => uploaded.add(key))
    }
  })
  await page.getByText('完成编辑').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  await expect
    .poll(
      async () => {
        await refresh(page)
        return uploaded.size
      },
      { timeout: 20000 },
    )
    .toBe(3)
  await page.locator('.brand').click()
  const click = (name: string) => page.getByRole('button', { name, exact: true }).click()
  await click('附件管理')
  await click('清理本机已同步附件缓存')
  await expect(page.getByText('已清理 3 个本机附件')).toBeVisible()
  await click('下载全部附件')
  await expect(page.getByText('本篇所需附件已在本机')).toBeVisible({ timeout: 15000 })
  await page.context().setOffline(true)
  await page.reload()
  await nav(page, 'pdf_reference').click()
  await expect(page.getByTitle('PDF 原件')).not.toHaveClass(/missing/)
  await page.getByTitle('下一页').click()
  await expect(page.locator('.fixed-page canvas').first()).toBeVisible()
  await expect(page.getByText('底图暂缺，仍可手写')).toHaveCount(0)
  await click('编辑 Markdown')
  await expect(image).toBeVisible()
  await expect.poll(() => image.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(64)
})
