import { expect, test, type Page } from '@playwright/test'

test('desktop renders projected mixed ink and sends the selected brush and erase filter', async ({ page }) => {
  const commands: Record<string, unknown>[] = []
  await page.exposeFunction('recordInk', (command: Record<string, unknown>) => commands.push(command))
  await page.addInitScript(() => {
    const entry = {
      id: crypto.randomUUID(), title: '混合笔迹', parent: null, folder: false, trashed: false,
      modified: 1, pages: 1, version: [1], position: 0, asset: null,
    }
    const paths = [[[0.2, 0.25, 0.02], [0.8, 0.25, 0.02]]]
    const ink = [
      { id: 'base', color: 0xff4080c0, multiply: false, paths },
      { id: 'mark', color: 0x80ffeb3b, multiply: true, paths: [...paths, ...paths] },
      { id: 'red', color: 0x80ff0000, multiply: false, paths: [[[0.5, 0.25, 0.01]]] },
    ]
    const history = { entry, undo: false, redo: false }
    const sheet = { id: 'sheet', pdf: null, rotation: 0, height: 1.4, ink }
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        async invoke(command: string, { op, arg }: { op: string; arg: string }) {
          if (command === 'enter') return { instance: 'test' }
          if (command !== 'notes') throw Error(command)
          if (op === 'list') return JSON.stringify([[entry], [entry]])
          if (op === 'open') return JSON.stringify({
            ...history, pages: [sheet], sections: [], deleted: [],
            order: [{ id: sheet.id, deleted: false, sheets: null }],
          })
          if (op === 'edit' || op === 'erase_preview') {
            await (window as Window & typeof globalThis & {
              recordInk: (action: object) => Promise<void>
            }).recordInk({ op, ...JSON.parse(arg) })
            return op === 'edit' ? JSON.stringify({ ...history, changed: [] }) : '[]'
          }
          throw Error(op)
        },
      },
    })
  })
  await page.goto('/')
  await page.locator('nav .entry').click()
  const canvas = page.getByLabel('已保存笔迹')
  await expect(canvas).toBeVisible()
  const pixels = await canvas.evaluate((c: HTMLCanvasElement) => [0.3, 0.5].map((x) =>
    Array.from(c.getContext('2d')!.getImageData(c.width * x, c.width / 4, 1, 1).data),
  ))
  expect(pixels).toEqual([[64, 123, 118, 255], [160, 61, 59, 255]])
  const input = page.getByLabel('手写画布')
  await input.click()
  await page.getByTitle('荧光笔', { exact: true }).click()
  await input.click()
  await page.getByTitle('圆珠笔', { exact: true }).click()
  await input.click()
  await page.getByTitle('整笔擦除').click()
  await page.getByRole('radio', { name: '仅正片叠底' }).click()
  await input.hover()
  await page.mouse.down()
  await expect.poll(() => commands).toContainEqual(expect.objectContaining({
    op: 'erase_preview', filter: 'multiply', partial: false,
  }))
  await page.mouse.up()
  await expect.poll(() => commands.at(-1)).toMatchObject({ type: 'erase', filter: 'multiply', partial: false })
  expect(commands[0]).toMatchObject({ type: 'pen', multiply: false, thinning: 5 / 9, width: 0.0045 })
  expect(commands[1]).toMatchObject({ type: 'pen', multiply: true, thinning: 0, width: 0.025, color: 0x80ffeb3b })
  expect(commands[2]).toMatchObject({ type: 'pen', multiply: false, thinning: 0, width: 0.0045, color: 0xff242b38 })
})

// Exercise the desktop bundle and its Tauri IPC contract. The SQLite tests
// exercise the native side of the same distinction between open and closed notes.
test('desktop applies a closed note while the live Markdown editor is composing', async ({
  page,
}) => {
  await page.addInitScript(() => {
    const profile = { userId: crypto.randomUUID(), email: 'desktop@example.org' }
    const notes = ['当前笔记', '后台笔记'].map((title, i) => ({
      id: crypto.randomUUID(),
      title,
      trashed: false,
      parent: null,
      folder: false,
      modified: i,
      pages: 1,
      version: [1],
      position: 0,
      asset: null,
    }))
    const [active, background] = notes
    const sheet = (id: string) => ({ id, pdf: null, rotation: 0, height: 1.4, ink: [] })
    const chapter = {
      id: crypto.randomUUID(),
      standalone: true,
      deleted: false,
      sourceHash: 'original',
      layout: { sourceHash: 'original', hash: 'missing', count: 1 },
      sheets: [{ ...sheet('fixed'), pdf: 0 }],
      blocks: Array.from({ length: 65 }, (_, i) => ({
        id: crypto.randomUUID(),
        kind: 'paragraph',
        style: { type: 'paragraph' },
        text: `原稿第${i}段`,
        spans: [],
      })),
    }
    function view() {
      const pages = Array.from({ length: active.pages }, (_, i) => sheet(`paper-${i}`))
      return JSON.stringify({
        entry: active,
        sections: [chapter],
        pages,
        deleted: [],
        undo: false,
        redo: false,
        order: [pages[0], chapter, ...pages.slice(1)].map(({ id }) => ({ id, deleted: false })),
      })
    }
    const revisions = new Set<string>()
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        transformCallback: () => 1,
        async invoke(
          command: string,
          args: { action?: string; id: string; op: string; changed: { onmessage: (id: string) => void } },
        ) {
          switch (command) {
            case 'enter':
              return {
                instance: 'test',
                profile,
                grant: { ...profile, expiresAt: Date.now() + 600000 },
              }
            case 'notes':
              if (args.op === 'list') return JSON.stringify([notes, notes])
              break
            case 'listen_changes':
              window.addEventListener('remote', () => {
                for (const { id } of notes) {
                  revisions.add(id)
                  args.changed.onmessage(id)
                }
              })
              return new Promise(() => {})
            case 'sync_workspace':
              return notes.map(({ id }) => id)
            case 'open_note':
              return view()
            case 'asset_management':
              if (args.action === 'quota') return { usedBytes: 2048, quotaBytes: 4096, reservedBytes: 1024 }
              if (args.action === 'unused') return { assets: [] }
              break
            case 'sync_assets':
              return true
            case 'sync_note':
              if (!revisions.has(args.id)) return 'synced'
              if (args.id === active.id) return 'merge'
              background.pages = 2
              revisions.delete(args.id)
              return 'updated'
            case 'merge_note':
              if (args.id !== active.id) throw Error('unexpected writer')
              revisions.delete(active.id)
              active.pages = 2
              return view()
          }
          throw Error(command)
        },
      },
    })
  })
  await page.goto('/')
  await page.getByRole('button', { name: '附件管理' }).click()
  await expect(page.getByText(/上传预留 1.0 KiB/)).toBeVisible()
  await page.getByText('查看未使用附件').click()
  await expect(page.getByText('没有可释放的云端附件')).toBeVisible()
  await page.getByRole('button', { name: '关闭', exact: true }).click()
  await page.locator('nav button').filter({ hasText: '当前笔记' }).click()
  await page.getByText('编辑 Markdown', { exact: true }).click()
  const area = page.getByLabel('即时编辑正文')
  await expect(area).toContainText('原稿第64段')
  await expect(page.getByText('云端已同步')).toBeVisible()
  await area.dispatchEvent('compositionstart')
  const pane = page.locator('.reader')
  const top = await pane.evaluate((el) => (el.scrollTop = el.scrollHeight - el.clientHeight - 200))
  expect(top).toBeGreaterThan(1400)
  await page.evaluate(() => window.dispatchEvent(new Event('remote')))
  await expect(page.locator('nav button').filter({ hasText: '后台笔记' })).toContainText('2 页')
  await expect(page.getByText('云端待同步')).toBeVisible()
  await expect(page.locator('.pager')).toContainText('/ 2')
  await area.dispatchEvent('compositionend')
  await expect(page.locator('.pager')).toContainText('/ 3')
  await expect(page.getByText('云端已同步')).toBeVisible()
  expect(await pane.evaluate((el) => el.scrollTop)).toBeCloseTo(top, 0)
})

for (const format of ['pdf', 'markdown_zip']) {
  test(`desktop submits the synchronized ${format} version and reopens the accepted job`, async ({
    page,
  }) => {
    await page.addInitScript((format) => {
      const profile = {
        userId: '01946770-c000-7000-8000-000000000001',
        email: 'export@example.org',
      }
      const note = {
        id: '01946770-c000-7000-8000-000000000002',
        title: '课堂',
        pages: 1,
        trashed: false,
        folder: false,
      }
      const jobId = '01946770-c000-7000-8000-000000000003'
      const version = { '9876543210123456789': '51' }
      let pending = true
      const records = () => JSON.parse(sessionStorage.getItem('history') ?? '[]')
      Object.assign(window, {
        __TAURI_INTERNALS__: {
          transformCallback: () => 1,
          async invoke(
            command: string,
            args: {
              op: string
              arg: string
              action: string
              id: string
              body: { version: object; format: string; requestId: string; size: number }
            },
            options: { headers: Record<string, string> },
          ) {
            if (command === 'enter')
              return {
                profile,
                instance: 'owner',
                grant: { ...profile, expiresAt: Date.now() + 3600000 },
              }
            if (options.headers['x-nainote-instance'] !== 'owner') throw Error('wrong owner')
            if (command === 'listen_changes') return new Promise(() => {})
            if (command === 'sync_workspace') return [note.id]
            if (command === 'sync_assets') return true
            if (command === 'sync_note') {
              pending = false
              return 'synced'
            }
            if (command === 'notes') {
              if (args.op === 'list') return JSON.stringify([[note], [note]])
              if (args.op === 'export_head') return JSON.stringify({ version, pending, title: note.title })
              if (args.op === 'export_list') return JSON.stringify(records())
              if (args.op === 'export_replace') {
                const { previous, next } = JSON.parse(args.arg)
                if (previous && previous !== records()[0].requestId)
                  throw Error('wrong replacement')
                sessionStorage.setItem('history', JSON.stringify([next]))
                return 'null'
              }
            }
            if (command === 'cloud_export') {
              if (args.action === 'submit') {
                if (
                  args.id !== note.id ||
                  pending ||
                  args.body.format !== format ||
                  JSON.stringify(args.body.version) !== JSON.stringify(version)
                )
                  throw Error('wrong parameters')
                if (args.body.requestId !== records()[0]?.requestId) throw Error('not saved')
                if (!sessionStorage.getItem('lost')) {
                  sessionStorage.setItem('lost', JSON.stringify(args.body))
                  throw Error('lost response')
                }
                if (sessionStorage.getItem('lost') !== JSON.stringify(args.body))
                  throw Error('changed parameters')
                return { jobId }
              }
              if (args.id !== jobId || records()[0].requestId || records()[0].version)
                throw Error('wrong job')
              if (args.action === 'query')
                return {
                  jobId,
                  format,
                  status: 'completed',
                  hash: 'a'.repeat(64),
                  size: 42,
                  mediaType: format === 'pdf' ? 'application/pdf' : 'application/zip',
                  expiresAt: Date.now() + 86400000,
                }
              if (args.action === 'download' && args.body.size === 42) return '已保存至 Downloads'
            }
            throw Error(command)
          },
        },
      })
    }, format)
    const open = () => page.getByRole('button', { name: '云端导出' }).click()
    await page.goto('/')
    await open()
    await page
      .getByRole('button', { name: format === 'pdf' ? '导出 PDF' : '导出 Markdown ZIP' })
      .click()
    await expect(page.getByRole('button', { name: '继续原请求' })).toBeVisible()
    await page.reload()
    await open()
    await page.getByRole('button', { name: '继续原请求' }).click()
    await expect(page.getByText('下载文件')).toBeVisible()
    await page.reload()
    await open()
    await page.getByText('下载文件').click()
    await expect(page.getByText('已保存至 Downloads')).toBeVisible()
  })
}

test('desktop refuses a second export IPC when renewal reaches the replay deadline', async ({
  page,
}) => {
  const sentAt = Date.now() - 30 * 86400000 + 2000
  const cutoff = sentAt + 30 * 86400000
  await page.clock.setFixedTime(cutoff - 2000)
  await page.exposeFunction('advanceToDeadline', () => page.clock.setFixedTime(cutoff))
  await page.addInitScript((sentAt) => {
    const profile = { userId: crypto.randomUUID(), email: 'export@example.org' }
    const saved = {
      docId: crypto.randomUUID(),
      title: '课堂',
      format: 'pdf',
      version: { '42': '5' },
      requestId: crypto.randomUUID(),
      sentAt,
    }
    const grant = () => ({ ...profile, expiresAt: Date.now() + 3600000 })
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        transformCallback: () => 1,
        async invoke(command: string, args: { op: string; action: string }) {
          if (command === 'enter') return { profile, instance: 'owner', grant: grant() }
          if (command === 'listen_changes') return new Promise(() => {})
          if (command === 'sync_workspace') return []
          if (command === 'notes' && args.op === 'list') return '[[],[]]'
          if (command === 'notes' && args.op === 'export_list') return JSON.stringify([saved])
          if (command === 'cloud_export' && args.action === 'submit') {
            sessionStorage.setItem('sent', String(Number(sessionStorage.getItem('sent')) + 1))
            throw 'REPLICA_UNAUTHORIZED'
          }
          if (command === 'renew') {
            await (
              window as typeof window & { advanceToDeadline: () => Promise<void> }
            ).advanceToDeadline()
            return { status: 'granted', grant: grant() }
          }
          throw Error(command)
        },
      },
    })
  }, sentAt)
  await page.goto('/')
  await page.getByRole('button', { name: '云端导出' }).click()
  await page.getByRole('button', { name: '继续原请求' }).click()
  await expect(page.getByRole('button', { name: '确认重新导出' })).toBeEnabled()
  expect(await page.evaluate(() => sessionStorage.getItem('sent'))).toBe('1')
})

test('desktop clears the offline prompt when export progress recovers in the same dialog', async ({
  page,
}) => {
  await page.addInitScript(() => {
    const profile = { userId: crypto.randomUUID(), email: 'export@example.org' }
    const note = { id: crypto.randomUUID(), title: '课堂', pages: 1, trashed: false, folder: false }
    const job = {
      jobId: crypto.randomUUID(),
      docId: note.id,
      title: note.title,
      format: 'pdf',
      sentAt: Date.now(),
    }
    let renewals = 0
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        transformCallback: () => 1,
        async invoke(command: string, args: { op: string; action: string }) {
          if (command === 'enter') return { profile, instance: 'owner' }
          if (command === 'renew') {
            if (++renewals === 1) return { status: 'offline' }
            return { status: 'granted', grant: { ...profile, expiresAt: Date.now() + 3600000 } }
          }
          if (command === 'notes' && args.op === 'list') return JSON.stringify([[note], [note]])
          if (command === 'notes' && args.op === 'export_list') return JSON.stringify([job])
          if (command === 'notes' && args.op === 'export_head')
            return JSON.stringify({ title: note.title, version: {}, pending: false })
          if (command === 'listen_changes') return new Promise(() => {})
          if (command === 'sync_workspace' || command === 'cloud_export') {
            if (renewals < 2) throw '同步请求失败，请稍后重试'
            if (command === 'sync_workspace') return []
            if (args.action === 'query') return { ...job, status: 'queued' }
          }
          throw Error(command)
        },
      },
    })
  })
  await page.goto('/')
  await expect(page.getByTitle('账号与工作区')).toContainText('离线')
  await page.getByRole('button', { name: '云端导出' }).click()
  await page.getByRole('button', { name: '导出 PDF' }).click()
  const message = page.getByRole('dialog').getByRole('status')
  await expect(message).toHaveText('请联网并登录后重试')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByTitle('账号与工作区')).toContainText('已登录')
  await page.getByRole('button', { name: '刷新进度' }).click()
  await expect(page.getByText('排队中', { exact: true })).toBeVisible()
  await expect(message).toBeEmpty()
})

async function openPurgedNote(page: Page, disconnectOnOpen = false) {
  await page.addInitScript((disconnectOnOpen) => {
    const profile = { userId: crypto.randomUUID(), email: 'desktop@example.org' }
    const notes = ['未下载', '草稿'].map((title, i) => ({
      id: crypto.randomUUID(), title, parent: null, folder: false, trashed: i === 1,
    }))
    let removed: string | undefined
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        transformCallback: () => 1,
        async invoke(command: string, args: { op: string; id: string }) {
          switch (command) {
            case 'enter':
              return {
                instance: 'test',
                profile,
                grant: { ...profile, expiresAt: Date.now() + 600000 },
              }
            case 'listen_changes':
              return new Promise(() => {})
            case 'sync_workspace':
              if (removed) notes.splice(notes.findIndex((n) => n.id === removed), 1)
              removed = undefined
              return []
            case 'notes':
              if (args.op === 'list') return JSON.stringify([[], notes])
              if (args.op === 'close') return 'null'
              break
            case 'open_note':
            case 'prepare_purge': {
              const index = notes.findIndex(
                (n) => n.id === args.id && n.trashed === (command === 'prepare_purge'),
              )
              if (index < 0) throw Error('unexpected target')
              if (disconnectOnOpen && command === 'open_note') {
                // SQLite already hides the entry when the IPC error reaches the UI.
                notes.splice(index, 1)
                window.dispatchEvent(new Event('offline'))
              } else removed = args.id
              throw 'DOC_PURGED'
            }
          }
          throw Error(command)
        },
      },
    })
  }, disconnectOnOpen)
  await page.goto('/')
  await expect(page.getByText('刷新目录')).toBeVisible()
  const uncached = page.locator('nav .entry').filter({ hasText: '未下载' })
  await uncached.click()
  await expect(page.getByRole('alert')).toContainText('云端已永久删除')
  return uncached
}

test('desktop hides a purged note even if it goes offline during open', async ({ page }) => {
  const uncached = await openPurgedNote(page, true)
  await expect(page.getByText('目录同步已暂停')).toBeVisible()
  await expect(uncached).toHaveCount(0)
})

test('desktop refreshes after DOC_PURGED on open and preview without a notification', async ({
  page,
}) => {
  const uncached = await openPurgedNote(page)
  await expect(uncached).toHaveCount(0)
  await page.locator('.bin').click()
  await page.getByTitle('彻底删除「草稿」').click()
  const dialog = page.getByRole('dialog', { name: '彻底删除' })
  await expect(dialog).toContainText('目标或子项已被恢复或永久删除')
  await expect(dialog.getByText('确认彻底删除')).toHaveCount(0)
  await dialog.getByText('取消').click()
  await expect(page.getByText('回收站为空')).toBeVisible()
})
