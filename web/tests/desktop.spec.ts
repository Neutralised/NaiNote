import { expect, test, type Page } from '@playwright/test'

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
