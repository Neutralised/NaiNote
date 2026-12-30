import { expect, test, type BrowserContext, type Page } from '@playwright/test'
import { resolve } from 'node:path'

const users = {
  'a@example.org': '01946770-c000-7000-8000-000000000001',
  'b@example.org': '01946770-c000-7000-8000-000000000002',
  '用户@example.org': '01946770-c000-7000-8000-000000000003',
}
async function service(context: BrowserContext) {
  const state = {
    user: '',
    expired: false,
    offline: false,
    refreshed: 0,
    short: false,
  }
  const registered = new Set<string>()
  await context.route('**/api/v1/workspace/**', (route) => route.fulfill({ status: 503 }))
  await context.route('**/api/v1/auth/**', async (route) => {
    const request = route.request()
    const body = request.postDataJSON()
    const action = request.url().split('/').pop()
    expect(body).not.toHaveProperty('refreshToken')
    if (state.offline) return route.abort('internetdisconnected')
    if (action === 'login' || action === 'register') {
      expect(body.credentialDelivery).toBe('cookie')
      if (action === 'register' && registered.has(body.email))
        return route.fulfill({ status: 409, json: { code: 'EMAIL_TAKEN' } })
      registered.add(body.email)
      state.user = users[body.email as keyof typeof users]
      state.expired = false
    } else if (action === 'logout') {
      if (body.expectedUserId !== state.user) return route.fulfill({ status: 401 })
      state.user = ''
      return route.fulfill({ status: 204 })
    } else {
      expect(action).toBe('refresh')
      state.refreshed++
      if (state.expired || !state.user) return route.fulfill({ status: 401 })
    }
    return route.fulfill({
      json: {
        userId: state.user,
        expiresAt: Date.now() + (state.short ? 900 : 3600000),
        accessToken: 'only-in-memory',
      },
    })
  })
  return state
}
const menu = (page: Page) => page.getByTitle('账号与工作区')
async function signIn(page: Page, email: keyof typeof users, register = true) {
  await menu(page).click()
  if (register) await page.getByRole('button', { name: '注册账号', exact: true }).click()
  await page.getByLabel('邮箱').fill(email)
  await page.locator('input[type=password]').fill('example password')
  await page
    .getByRole('button', {
      name: register ? '注册并登录' : '登录',
      exact: true,
    })
    .click()
}
async function blank(page: Page, name: string) {
  await page.getByText('新建空白笔记').click()
  await page.getByPlaceholder('未命名笔记').fill(name)
  await page.getByText('创建', { exact: true }).click()
  await expect(page.getByText('已保存到本机')).toBeVisible()
}
async function records(page: Page, dbName: string) {
  return page.evaluate(async (name) => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const request = indexedDB.open(name)
      request.onsuccess = () => resolve(request.result)
      request.onerror = () => reject(request.error)
    })
    const tx = db.transaction(['notes', 'assets'])
    const notes = tx.objectStore('notes').getAll()
    const assets = tx.objectStore('assets').count()
    await new Promise<void>((resolve) => (tx.oncomplete = () => resolve()))
    db.close()
    return {
      pending: notes.result.filter((n) => n.pending).length,
      assets: assets.result,
    }
  }, dbName)
}

test('local originals, offline edits and pending records stay with their owner', async ({
  page,
  context,
}) => {
  const auth = await service(context)
  await page.goto('/')
  await expect(menu(page)).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles(resolve('../docs/assets/pdf_reference.pdf'))
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await signIn(page, 'a@example.org')
  await expect(menu(page)).toContainText('已登录')
  await expect(page.locator('nav .entry')).toHaveCount(0)
  auth.offline = true
  await page.reload()
  await expect(menu(page)).toContainText('离线')
  await blank(page, 'A 的离线编辑')
  await page.reload()
  await expect(page.locator('nav')).toContainText('A 的离线编辑')
  auth.offline = false
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(menu(page)).toContainText('已登录')
  await signIn(page, 'a@example.org')
  await expect(page.getByRole('alert')).toContainText('该邮箱已注册')
  await page.getByRole('button', { name: '取消', exact: true }).click()
  await signIn(page, 'b@example.org')
  await expect(menu(page)).toContainText('b@example.org')
  await expect(page.locator('nav .entry')).toHaveCount(0)
  await expect(menu(page)).toBeEnabled()
  expect(await records(page, `nainote:user:${auth.user}`)).toEqual({
    pending: 0,
    assets: 0,
  })
  expect(await records(page, 'nainote:local')).toEqual({
    pending: 1,
    assets: 1,
  })
  await blank(page, 'B 的笔记')
  await menu(page).click()
  await page.getByText('退出登录').click()
  await page.locator('nav .entry').click()
  await expect(page.locator('.pager')).toContainText('1 / 2')
  await signIn(page, 'a@example.org', false)
  await expect(page.locator('nav')).toContainText('A 的离线编辑')
  await expect(page.locator('nav .entry')).toHaveCount(1)
  const metadata = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]))
  expect(metadata).not.toMatch(/only-in-memory|example password/)
})

test('a different cookie owner or expired session stops renewal without closing the editor', async ({
  page,
  context,
}) => {
  const auth = await service(context)
  auth.short = true
  await page.goto('/')
  await signIn(page, 'a@example.org')
  await expect.poll(() => auth.refreshed).toBeGreaterThan(0)
  auth.short = false
  await blank(page, '保持打开')
  const other = await context.newPage()
  await other.goto('/')
  await expect(menu(other)).toContainText('已登录')
  await signIn(other, 'b@example.org')
  await expect(menu(page)).toContainText('账号已变化，请重新登录')
  await expect(menu(other)).toContainText('已登录')
  await expect(page.locator('header')).toContainText('保持打开')
  await page.getByTitle('重命名').click()
  await page.getByPlaceholder('未命名笔记').fill('重新登录前的编辑')
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.locator('nav')).toContainText('重新登录前的编辑')
  await expect(other.locator('nav .entry')).toHaveCount(0)
  await page.reload()
  await expect(menu(page)).toContainText('账号已变化')
  await expect(page.locator('nav')).toContainText('重新登录前的编辑')
  auth.expired = true
  await page.reload()
  await expect(menu(page)).toContainText('会话已失效，请重新登录')
  await expect(page.locator('nav')).toContainText('重新登录前的编辑')
})

test('a late renewal cannot change the newly opened workspace', async ({ page, context }) => {
  await service(context)
  await page.goto('/')
  await signIn(page, 'a@example.org')
  await expect(menu(page)).toContainText('已登录')
  const pending = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  await page.route(
    '**/auth/refresh',
    async (route) => {
      pending.resolve()
      await release.promise
      await route.fulfill({ status: 401 })
    },
    { times: 1 },
  )
  await page.reload()
  await pending.promise
  await signIn(page, 'b@example.org')
  await expect(menu(page)).toContainText('b@example.org')
  release.resolve()
  await blank(page, '属于 B')
  await expect(menu(page)).toContainText('已登录')
})

test('registration and sign-in accept the same Unicode email as the server', async ({
  page,
  context,
}) => {
  await service(context)
  await page.goto('/')
  const email = '用户@example.org'
  await signIn(page, email)
  await expect(menu(page)).toContainText(email)
  await blank(page, '原账号笔记')
  await menu(page).click()
  await page.getByText('退出登录').click()
  await expect(menu(page)).toContainText('本地工作区')
  await signIn(page, email, false)
  await expect(menu(page)).toContainText('已登录')
  await expect(page.locator('nav .entry')).toContainText('原账号笔记')
})

test('an expired sign-in or registration grant leaves the selected workspace intact', async ({
  page,
  context,
}) => {
  const auth = await service(context)
  await page.goto('/')
  await signIn(page, 'a@example.org')
  await expect(menu(page)).toContainText('已登录')
  await blank(page, 'A 的本地笔记')
  const other = await context.newPage()
  await other.goto('/')
  await expect(menu(other)).toContainText('已登录')
  for (const action of ['login', 'register']) {
    await page.route(`**/auth/${action}`, (route) => {
      // The browser has already applied Set-Cookie when the client reads expiresAt.
      auth.user = users['b@example.org']
      return route.fulfill({
        status: action === 'login' ? 200 : 201,
        json: { userId: auth.user, accessToken: 'expired', expiresAt: 1 },
      })
    })
    await signIn(page, 'b@example.org', action === 'register')
    await expect(page.getByRole('alert')).toContainText('访问令牌已过期，请检查系统时间')
    await page.getByRole('button', { name: '取消', exact: true }).click()
    for (const tab of [page, other]) {
      await expect(menu(tab)).toContainText('a@example.org')
      await expect(menu(tab)).toContainText('账号已变化，请重新登录')
      await expect(tab.locator('nav .entry')).toContainText('A 的本地笔记')
    }
  }
  auth.offline = true
  await page.reload()
  await expect(menu(page)).toContainText('离线')
  await expect(page.locator('nav .entry')).toContainText('A 的本地笔记')
  await menu(page).click()
  await expect(page.getByRole('button', { name: 'b@example.org' })).toHaveCount(0)
})

test('sign-in and registration explain temporary failures without switching workspaces', async ({
  page,
}) => {
  await page.goto('/')
  for (const [action, status, message] of [
    ['login', 429, '请求过于频繁，请稍后重试'],
    ['register', 503, '账号服务暂不可用，请稍后重试'],
    ['login', 408, '请求超时，请稍后重试'],
    ['register', 403, '账号服务拒绝了请求'],
  ] as const) {
    await page.route(`**/auth/${action}`, (route) => route.fulfill({ status }), { times: 1 })
    await signIn(page, 'a@example.org', action === 'register')
    await expect(page.getByRole('alert')).toContainText(message)
    await page.getByRole('button', { name: '取消', exact: true }).click()
    await expect(menu(page)).toContainText('本地工作区')
  }
})

test('only temporary renewal failures retry on reconnect', async ({ page, context }) => {
  const auth = await service(context)
  await page.goto('/')
  await signIn(page, 'a@example.org')
  await expect(menu(page)).toContainText('已登录')
  await blank(page, '保留本地修改')
  const reconnect = () => page.evaluate(() => window.dispatchEvent(new Event('online')))
  await page.route('**/auth/refresh', (route) => route.fulfill({ status: 503 }), { times: 1 })
  await reconnect()
  await expect(menu(page)).toContainText('离线')
  await reconnect()
  await expect(menu(page)).toContainText('已登录')
  for (const failure of [{ status: 403 }, { status: 200, body: '{' }]) {
    await page.route('**/auth/refresh', (route) => route.fulfill(failure), { times: 1 })
    await page.reload()
    await expect(menu(page)).toContainText('无法续期，请重新登录')
    const before = auth.refreshed
    await reconnect()
    await expect(page.locator('nav .entry')).toHaveText([/保留本地修改/])
    await expect(menu(page)).toContainText('无法续期，请重新登录')
    expect(auth.refreshed).toBe(before)
  }
})

test('opening a cached account offline releases the previous tab writer and keeps both catalogs', async ({
  page,
  context,
}) => {
  const auth = await service(context)
  await page.goto('/')
  await signIn(page, 'a@example.org')
  await expect(menu(page)).toContainText('a@example.org')
  await blank(page, '本机缓存 A')
  const other = await context.newPage()
  await other.goto('/')
  await expect(menu(other)).toContainText('已登录')
  await signIn(page, 'b@example.org')
  await expect(menu(page)).toContainText('b@example.org')
  await blank(page, '本机缓存 B')
  await other.locator('nav .entry').click()
  await expect(other.getByText('已保存到本机')).toBeVisible()
  auth.offline = true
  await page.getByText('＋ 篇首批注').click()
  await page.getByLabel('即时编辑正文').fill('B 的离线原稿')
  await menu(page).click()
  await page.getByRole('button', { name: 'a@example.org', exact: true }).click()
  await expect(menu(page)).toContainText('离线')
  await expect(page.locator('nav')).toContainText('本机缓存 A')
  await page.locator('nav .entry').click()
  await expect(page.getByText('在此页编辑')).toBeVisible()
  await menu(page).click()
  await page.getByRole('button', { name: 'b@example.org', exact: true }).click()
  await expect(page.locator('nav')).toContainText('本机缓存 B')
  await expect(page.locator('nav .entry')).toHaveCount(1)
  await page.locator('nav .entry').click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  await expect(page.getByLabel('即时编辑正文')).toContainText('B 的离线原稿')
})

test('a full preference store cannot strand the editor in the previous workspace', async ({
  page,
  context,
}) => {
  await service(context)
  await page.goto('/')
  await blank(page, '仍在本地')
  await page.evaluate(() => {
    const setItem = Storage.prototype.setItem
    Storage.prototype.setItem = function (key, value) {
      if (key.startsWith('nainote:')) throw new DOMException('full', 'QuotaExceededError')
      setItem.call(this, key, value)
    }
  })
  await signIn(page, 'a@example.org')
  await expect(menu(page)).toContainText('无法记住工作区')
  await blank(page, '账号工作区')
  await menu(page).click()
  await page.getByText('退出登录').click()
  await expect(menu(page)).toContainText('无法记住工作区')
  await expect(page.locator('nav .entry')).toHaveText([/仍在本地/])
})
