import { expect, test, type Page } from '@playwright/test'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { initSync, Session } from '../pkg/note_client.js'

const jobId = '01946770-c000-7000-8000-000000000012'
const userId = '01946770-c000-7000-8000-000000000011'
const open = (page: Page) => page.getByRole('button', { name: '云端导出' }).click()
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })

test.beforeAll(() => initSync({ module: readFileSync('pkg/note_client_bg.wasm') }))

// Serve a real note snapshot and accept the client's binary edits into that replica.
async function connect(page: Page, format: string, course = false) {
  const pdf = readFileSync('../docs/assets/pdf_reference.pdf')
  const original = createHash('sha256').update(pdf).digest('hex')
  const pages = course ? [{ bounds: [10, 20, 610, 820], rotation: 90, unit: 1 }] : []
  const note = Session.new_note(
    JSON.stringify({ title: '课堂', pages }),
    1,
    course ? original : null,
  )
  const docId = JSON.parse(note.header()).id
  const row = note.add_to_directory(new Uint8Array(), false)
  const workspace = row.slice(row.indexOf(10) + 1)
  const data = Buffer.from(format === 'pdf' ? '%PDF-sample' : 'PK-archive')
  const hash = createHash('sha256').update(data).digest('hex')
  const product = {
    mediaType: format === 'pdf' ? 'application/pdf' : 'application/zip',
    size: data.length,
    hash,
    expiresAt: Date.now() + 86400000,
  }
  const state = {
    timeOffset: 0,
    submitted: [] as { version: object; format: string; requestId: string }[],
    original,
    uploads: 0,
    uploaded: false,
    missing: false,
    status: 'queued',
    signatures: 0,
    ranges: [] as (string | undefined)[],
    reject: '',
    corrupt: false,
    unavailable: false,
    interrupt: false,
    product,
    data,
    note,
  }
  await page.context().routeWebSocket('**/ws/v1', () => {})
  await page.context().route('**/api/v1/**', async (route) => {
    const request = route.request()
    const path = request.url().split('/api/v1/')[1]
    if (path.startsWith('auth/'))
      return route.fulfill({
        json: {
          userId,
          accessToken: 'mine',
          expiresAt: Date.now() + state.timeOffset + 3600000,
        },
      })
    expect(request.headers().authorization).toBe('Bearer mine')
    if (path === 'workspace/snapshot' || path === `docs/${docId}/snapshot`) {
      const body = Buffer.from(path.startsWith('workspace') ? workspace : note.export_snapshot())
      return route.fulfill({
        body,
        headers: {
          'Content-Digest': `sha-256=:${createHash('sha256').update(body).digest('base64')}:`,
        },
      })
    }
    if (path === 'assets/missing')
      return route.fulfill({
        json: { missing: state.missing ? [original] : [] },
      })
    if (path === `assets/${original}`)
      return route.fulfill({
        json: {
          hash: original,
          mediaType: 'application/pdf',
          size: pdf.length,
          expiresAt: Date.now() + 60000,
          url: `${new URL(request.url()).origin}/original`,
        },
      })
    const uploadId = '01946770-c000-7000-8000-000000000015'
    if (path === 'uploads') {
      const asset = request.postDataJSON()
      expect(asset).toEqual({
        hash: original,
        mediaType: 'application/pdf',
        size: pdf.length,
      })
      state.uploads++
      return route.fulfill({
        json: {
          uploadId,
          status: 'uploading',
          partSize: 8388608,
          partCount: 1,
          completedParts: [],
        },
      })
    }
    if (path === `uploads/${uploadId}/parts/1`) {
      expect(request.method()).toBe('PUT')
      expect(request.postDataBuffer()).toEqual(pdf)
      expect(request.headers()['content-digest']).toBe(
        `sha-256=:${createHash('sha256').update(pdf).digest('base64')}:`,
      )
      state.uploaded = true
      return route.fulfill({ status: 204 })
    }
    if (path === `uploads/${uploadId}/complete`) {
      expect(state.uploaded).toBe(true)
      setTimeout(() => {
        state.missing = false
      }, 300)
      return route.fulfill({ status: 202, json: { uploadId, status: 'completing' } })
    }
    if (path === 'workspace/pull') return route.fulfill({ status: 204 })
    if (path === `docs/${docId}/push`) note.merge_remote(request.postDataBuffer()!, Date.now())
    if (path === `docs/${docId}/version` || path === `docs/${docId}/push`)
      return route.fulfill({
        json: { version: JSON.parse(note.version_json()) },
      })
    if (path === `docs/${docId}/exports`) {
      const body = request.postDataJSON()
      state.submitted.push(body)
      if (state.reject === 'drop') return route.abort()
      if (state.reject === 'unauthorized') {
        state.reject = ''
        return route.fulfill({ status: 401 })
      }
      if (state.reject === 'DOC_PURGED')
        return route.fulfill({
          status: 410,
          json: { code: state.reject, finalVersion: JSON.parse(note.version_json()) },
        })
      if (state.reject)
        return route.fulfill({
          status: 409,
          json: { code: state.reject, missing: [original] },
        })
      return route.fulfill({ status: 202, json: { jobId } })
    }
    if (path === `exports/${jobId}`) {
      return route.fulfill({
        json: {
          jobId,
          format,
          status: state.status,
          errorCode: 'EXPORT_TIMEOUT',
          ...product,
        },
      })
    }
    if (path === `exports/${jobId}/file`) {
      state.signatures++
      if (state.unavailable)
        return route.fulfill({
          status: 410,
          json: { code: 'EXPORT_UNAVAILABLE' },
        })
      return route.fulfill({
        json: {
          ...product,
          url: `${new URL(request.url()).origin}/signed/${state.signatures}`,
        },
      })
    }
    return route.fulfill({ status: 404 })
  })
  await page.route('**/original', (route) => route.fulfill({ body: pdf }))
  await page.route('**/signed/*', async (route) => {
    const headers = route.request().headers()
    expect(headers.authorization).toBeUndefined()
    state.ranges.push(headers.range)
    if (state.interrupt) {
      if (state.signatures === 1) return route.fulfill({ body: data.subarray(0, 4) })
      if (state.signatures === 2) return route.fulfill({ status: 403 })
      return route.fulfill({
        status: 206,
        headers: {
          'Content-Range': `bytes 4-${data.length - 1}/${data.length}`,
        },
        body: data.subarray(4),
      })
    }
    return route.fulfill({
      body: state.corrupt ? Buffer.alloc(data.length) : data,
    })
  })
  await page.goto('/')
  await page.getByTitle('账号与工作区').click()
  await page.getByLabel('邮箱').fill('owner@example.org')
  await page.locator('input[type=password]').fill('example password')
  await button(page, '登录').click()
  await page.locator('nav .entry').filter({ hasText: '课堂' }).click()
  await expect(page.locator('.pager')).toContainText('/ 1')
  return state
}

test('PDF uses the edited body, recovers a lost response by consent, and resumes through an expired URL', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  const first = state.note.version_json()
  await page.getByTitle('添加页面').click()
  await button(page, '纯手写页').click()
  await expect(page.locator('.pager')).toContainText('/ 2')
  state.reject = 'drop'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '继续原请求')).toBeVisible()
  expect(state.note.version_json()).not.toBe(first)
  expect(state.submitted[0]).toMatchObject({
    version: JSON.parse(state.note.version_json()),
    format: 'pdf',
  })
  state.reject = ''
  await page.reload()
  await open(page)
  await expect(button(page, '继续原请求')).toBeEnabled()
  expect(state.submitted).toHaveLength(1)
  await button(page, '继续原请求').click()
  await expect(page.getByText('排队中', { exact: true })).toBeVisible()
  expect(state.submitted).toEqual([state.submitted[0], state.submitted[0]])
  state.status = 'running'
  await expect(page.getByText('生成中…')).toBeVisible()
  state.status = 'completed'
  state.interrupt = true
  await page.reload()
  await open(page)
  await button(page, '下载文件').click()
  await expect(page.getByText(/下载未完成/)).toBeVisible()
  await page.reload()
  await open(page)
  const done = page.waitForEvent('download')
  await button(page, '下载文件').click()
  const result = await done
  expect(result.suggestedFilename()).toBe('课堂.pdf')
  expect(readFileSync(await result.path())).toEqual(state.data)
  expect(state.ranges).toEqual([undefined, 'bytes=4-', 'bytes=4-'])
  expect(state.submitted).toHaveLength(2)
})

test('Markdown ZIP explains conflicts and missing originals and rejects damaged or unavailable products', async ({
  page,
}) => {
  const state = await connect(page, 'markdown_zip', true)
  await expect(page.getByText('云端已同步')).toBeVisible()
  await open(page)
  state.reject = 'VERSION_CHANGED'
  await button(page, '导出 Markdown ZIP').click()
  await expect(page.getByText(/正文版本已变化/)).toBeVisible()
  state.reject = 'MISSING_ASSETS'
  await button(page, '确认导出最新版本').click()
  await expect(
    page.getByRole('dialog', { name: '云端导出' }).getByText(new RegExp(state.original)),
  ).toBeVisible()
  state.missing = true
  state.reject = 'drop'
  state.status = 'completed'
  await button(page, '补传并重试').click()
  await expect(button(page, '继续原请求')).toBeEnabled()
  expect(state.uploads).toBe(1)
  expect(state.uploaded).toBe(true)
  expect(state.missing).toBe(false)
  await expect(button(page, '补传并重试')).toHaveCount(0)
  state.reject = ''
  await button(page, '继续原请求').click()
  await expect(button(page, '下载文件')).toBeEnabled()
  expect(state.submitted[2]).toMatchObject({
    format: 'markdown_zip',
    version: JSON.parse(state.note.version_json()),
  })
  state.corrupt = true
  const downloads: string[] = []
  page.on('download', (d) => downloads.push(d.suggestedFilename()))
  await button(page, '下载文件').click()
  await expect(page.getByText(/下载校验失败/)).toBeVisible()
  expect(downloads).toEqual([])
  state.corrupt = false
  const done = page.waitForEvent('download')
  await button(page, '下载文件').click()
  expect(readFileSync(await (await done).path())).toEqual(state.data)
  state.unavailable = true
  await button(page, '下载文件').click()
  await expect(button(page, '下载文件')).toHaveCount(0)
  expect(downloads).toEqual(['课堂.zip'])
})

test('after 30 days a new request requires confirmation and expired or cancelled jobs cannot download', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  state.reject = 'drop'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '继续原请求')).toBeEnabled()
  state.timeOffset = 31 * 86400000
  await page.clock.setFixedTime(Date.now() + state.timeOffset)
  await page.reload()
  await open(page)
  await expect(button(page, '确认重新导出')).toBeEnabled()
  expect(state.submitted).toHaveLength(1)
  state.reject = ''
  state.status = 'failed'
  await button(page, '确认重新导出').click()
  await expect(page.getByText(/处理超时/)).toBeVisible()
  expect(state.submitted[1].requestId).not.toEqual(state.submitted[0].requestId)
  for (const [status, message] of [
    ['completed', '成品已过期'],
    ['cancelled', '已取消，笔记已彻底删除'],
  ]) {
    state.status = status
    await button(page, '刷新进度').click()
    await expect(page.getByText(message)).toBeVisible()
    await expect(button(page, '下载文件')).toHaveCount(0)
  }
  expect(state.signatures).toBe(0)
})

test('a failed body push blocks export, and a purge during download blocks delivery', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  const push = '**/api/v1/docs/*/push'
  await page.route(push, (route) => route.fulfill({ status: 503 }))
  await page.getByTitle('添加页面').click()
  await button(page, '纯手写页').click()
  await expect(page.locator('.pager')).toContainText('/ 2')
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(page.getByRole('dialog').getByRole('status')).toContainText('同步请求失败')
  expect(state.submitted).toHaveLength(0)
  await page.unroute(push)
  state.status = 'completed'
  await button(page, '导出 PDF').click()
  await expect(button(page, '下载文件')).toBeEnabled()
  const downloads: string[] = []
  page.on('download', (item) => downloads.push(item.suggestedFilename()))
  await page.route('**/signed/*', (route) => {
    state.status = 'cancelled'
    return route.fulfill({ body: state.data })
  })
  await button(page, '下载文件').click()
  await expect(page.getByText('导出文件已过期或不可用')).toBeVisible()
  await expect(button(page, '下载文件')).toHaveCount(0)
  expect(downloads).toEqual([])
})

test('switching accounts hides pending requests and jobs and never requests the previous file', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  state.status = 'completed'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '下载文件')).toBeVisible()
  state.reject = 'drop'
  await button(page, '导出 Markdown ZIP').click()
  await expect(button(page, '继续原请求')).toBeVisible()
  await button(page, '关闭').click()
  const requests: string[] = []
  await page.route('**/api/v1/**', (route) => {
    const path = route.request().url().split('/api/v1/')[1]
    if (path.startsWith('auth/'))
      return route.fulfill({
        json: {
          userId: '01946770-c000-7000-8000-000000000099',
          accessToken: 'another',
          expiresAt: Date.now() + 3600000,
        },
      })
    if (path.includes('exports')) requests.push(path)
    return route.fulfill({ status: 503 })
  })
  await page.getByTitle('账号与工作区').click()
  await page.getByLabel('邮箱').fill('another@example.org')
  await page.locator('input[type=password]').fill('example password')
  await button(page, '登录').click()
  await expect(page.getByTitle('账号与工作区')).toContainText('another@example.org')
  await open(page)
  await expect(page.getByText('还没有导出记录')).toBeVisible()
  await expect(button(page, '继续原请求')).toHaveCount(0)
  await expect(button(page, '下载文件')).toHaveCount(0)
  expect(requests).toEqual([])
})

test('abandoning an ambiguous submission is explicit and unblocks a new request', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  state.reject = 'drop'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '放弃请求')).toBeEnabled()
  page.once('dialog', (dialog) => dialog.dismiss())
  await button(page, '放弃请求').click()
  await expect(button(page, '导出 PDF')).toBeDisabled()
  page.once('dialog', (dialog) => dialog.accept())
  await button(page, '放弃请求').click()
  await expect(button(page, '导出 PDF')).toBeEnabled()
  expect(state.submitted).toHaveLength(1)
  state.reject = ''
  await button(page, '导出 PDF').click()
  await expect(page.getByText('排队中', { exact: true })).toBeVisible()
  expect(state.submitted[1].requestId).not.toBe(state.submitted[0].requestId)
  page.once('dialog', (dialog) => dialog.accept())
  await button(page, '移除记录').click()
  await expect(page.getByText('还没有导出记录')).toBeVisible()
  await page.reload()
  await open(page)
  await expect(page.getByText('还没有导出记录')).toBeVisible()
})

test('a purge while confirming a changed version clears the old prompt', async ({ page }) => {
  const state = await connect(page, 'pdf')
  state.reject = 'VERSION_CHANGED'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '确认导出最新版本')).toBeEnabled()
  state.reject = 'DOC_PURGED'
  await button(page, '确认导出最新版本').click()
  await expect(page.getByText('笔记已彻底删除或不可用')).toBeVisible()
  await expect(button(page, '确认导出最新版本')).toHaveCount(0)
  await expect(button(page, '继续原请求')).toHaveCount(0)
  await expect(button(page, '导出 PDF')).toBeEnabled()
})

test('a trashed note blocks a replacement request but the expired record can still be abandoned', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  state.reject = 'drop'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '继续原请求')).toBeEnabled()
  await button(page, '关闭').click()
  await page.getByTitle('移入回收站', { exact: true }).click()
  await expect(page.locator('nav .entry')).toHaveCount(0)
  state.timeOffset = 31 * 86400000
  await page.clock.setFixedTime(Date.now() + state.timeOffset)
  await page.reload()
  await open(page)
  await button(page, '确认重新导出').click()
  await expect(page.getByText('笔记已删除或不可用')).toBeVisible()
  page.once('dialog', (dialog) => dialog.accept())
  await button(page, '放弃请求').click()
  await expect(page.getByText('还没有导出记录')).toBeVisible()
  expect(state.submitted).toHaveLength(1)
})

test('only visible history is queried when reopening or changing pages', async ({ page }) => {
  await connect(page, 'pdf')
  const jobs: string[] = []
  const queries: string[] = []
  await page.route('**/api/v1/docs/*/exports', (route) => {
    const id = jobId.slice(0, -2) + String(jobs.length).padStart(2, '0')
    jobs.push(id)
    return route.fulfill({ status: 202, json: { jobId: id } })
  })
  await page.route('**/api/v1/exports/*', (route) => {
    const id = route.request().url().split('/').pop()!
    queries.push(id)
    return route.fulfill({
      json: { jobId: id, format: 'pdf', status: 'failed', errorCode: 'ATTEMPTS_EXHAUSTED' },
    })
  })
  await open(page)
  for (let i = 0; i < 11; i++) {
    await button(page, '导出 PDF').click()
    await expect(button(page, '导出 PDF')).toBeEnabled()
  }
  const next = page
    .getByRole('dialog', { name: '云端导出' })
    .getByRole('button', { name: '下一页' })
  await expect(next).toBeEnabled()
  await page.reload()
  queries.length = 0
  await open(page)
  const failure = page.getByText('导出失败 · 已达到重试次数上限')
  await expect(failure).toHaveCount(10)
  expect(queries.sort()).toEqual(jobs.slice(1))
  queries.length = 0
  await next.click()
  await expect(failure).toHaveCount(1)
  expect(queries).toEqual([jobs[0]])
})

test('a stale tab cannot replay an export abandoned in another tab', async ({ page, context }) => {
  const state = await connect(page, 'pdf')
  state.reject = 'drop'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '继续原请求')).toBeEnabled()
  const other = await context.newPage()
  await other.goto('/')
  await open(other)
  other.once('dialog', (dialog) => dialog.accept())
  await button(other, '放弃请求').click()
  await expect(other.getByText('还没有导出记录')).toBeVisible()
  state.reject = ''
  await button(page, '继续原请求').click()
  await expect(page.getByText('还没有导出记录')).toBeVisible()
  expect(state.submitted).toHaveLength(1)
})

test('abandoning in another tab cannot orphan an in-flight export', async ({ page, context }) => {
  await connect(page, 'pdf')
  const received = Promise.withResolvers<void>()
  const finish = Promise.withResolvers<void>()
  await page.route('**/api/v1/docs/*/exports', async (route) => {
    received.resolve()
    await finish.promise
    await route.fallback()
  })
  await open(page)
  await button(page, '导出 PDF').click()
  await received.promise
  const other = await context.newPage()
  await other.goto('/')
  await open(other)
  other.once('dialog', (dialog) => dialog.accept())
  try {
    await button(other, '放弃请求').click()
    await expect(other.getByRole('dialog').getByRole('status')).toContainText('正在移除')
  } finally {
    finish.resolve()
  }
  for (const tab of [page, other]) {
    await expect(tab.getByText('排队中', { exact: true })).toBeVisible()
    await expect(button(tab, '继续原请求')).toHaveCount(0)
  }
})

test('a 401 renewal crossing the 30-day boundary cannot resend the old export', async ({
  page,
}) => {
  const sentAt = Date.now()
  await page.clock.setFixedTime(sentAt)
  const state = await connect(page, 'pdf')
  state.reject = 'drop'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '继续原请求')).toBeEnabled()
  const replayWindow = 30 * 86400000
  state.timeOffset = replayWindow - 2000
  await page.clock.setFixedTime(sentAt + state.timeOffset)
  const signedIn = page.waitForResponse('**/api/v1/auth/refresh')
  await page.reload()
  await signedIn
  await open(page)
  await expect(button(page, '继续原请求')).toBeEnabled()
  state.reject = 'unauthorized'
  await page.route('**/api/v1/auth/refresh', async (route) => {
    await page.clock.setFixedTime(sentAt + replayWindow)
    await route.fallback()
  })
  await button(page, '继续原请求').click()
  await expect(button(page, '关闭')).toBeEnabled()
  expect(state.submitted).toEqual([state.submitted[0], state.submitted[0]])
  await expect(button(page, '确认重新导出')).toBeEnabled()
  await button(page, '确认重新导出').click()
  await expect(page.getByText('排队中', { exact: true })).toBeVisible()
  expect(state.submitted[2].requestId).not.toBe(state.submitted[0].requestId)
})

test('a 401 renewal inside the replay window resends the original export parameters', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  state.reject = 'unauthorized'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(page.getByText('排队中', { exact: true })).toBeVisible()
  expect(state.submitted).toEqual([state.submitted[0], state.submitted[0]])
})

test('refreshing export progress clears only the offline prompt after a successful query', async ({
  page,
}) => {
  const state = await connect(page, 'pdf')
  state.status = 'completed'
  await open(page)
  await button(page, '导出 PDF').click()
  await expect(button(page, '下载文件')).toBeEnabled()

  await page.route('**/api/v1/auth/refresh', (route) => route.abort('internetdisconnected'), {
    times: 1,
  })
  await page.reload()
  const account = page.getByTitle('账号与工作区')
  await expect(account).toContainText('离线')
  await open(page)
  await button(page, '导出 PDF').click()
  const message = page.getByRole('dialog').getByRole('status')
  await expect(message).toHaveText('请联网并登录后重试')
  await button(page, '刷新进度').click()
  await expect(message).toHaveText('请联网并登录后重试')

  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(account).toContainText('已登录')
  const finish = Promise.withResolvers<void>()
  await page.route('**/api/v1/exports/*', async (route) => {
    await finish.promise
    await route.fallback()
  })
  const query = page.waitForRequest('**/api/v1/exports/*')
  try {
    await button(page, '刷新进度').click()
    await query
    await expect(message).toHaveText('请联网并登录后重试')
  } finally {
    finish.resolve()
  }
  await expect(button(page, '下载文件')).toBeEnabled()
  await expect(message).toBeEmpty()
  expect(state.submitted).toHaveLength(1)

  // A successful lookup for the older job must not hide a new sync failure.
  state.status = 'failed'
  await page.route('**/api/v1/workspace/pull', (route) => route.fulfill({ status: 503 }))
  await button(page, '导出 PDF').click()
  await expect(page.getByText(/处理超时/)).toBeVisible()
  await expect(message).toContainText('同步请求失败')
})
