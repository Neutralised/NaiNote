import { expect, test } from '@playwright/test'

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

test('desktop refreshes a stale purge confirmation and displays the retained local copy', async ({
  page,
}) => {
  await page.addInitScript(() => {
    const profile = { userId: crypto.randomUUID(), email: 'desktop@example.org' }
    const note = {
      id: crypto.randomUUID(),
      title: '草稿',
      parent: null,
      folder: false,
      trashed: true,
    }
    const workspaceVersion = { '18446744073709551614': '9' }
    let stale: string | undefined
    let recovery = false
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        transformCallback: () => 1,
        async invoke(
          command: string,
          args: { op: string; id: string; body: import('../src/types').PurgeRequest },
        ) {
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
              return recovery ? [] : [note.id]
            case 'sync_note':
              return 'synced'
            case 'sync_assets':
              return true
            case 'notes':
              if (args.op === 'list')
                return JSON.stringify([[{ id: note.id, pages: 1 }], [{ ...note, recovery }]])
              if (args.op === 'directory_snapshot')
                return JSON.stringify({ items: [note], version: workspaceVersion })
              break
            case 'note_version':
              if (args.id === note.id) return { '42': stale ? '2' : '1' }
              break
            case 'purge_workspace': {
              const { requestId, targetId, members, workspaceVersion: confirmed } = args.body
              const [member] = members
              if (
                targetId !== note.id ||
                confirmed['18446744073709551614'] !== '9' ||
                members.length !== 1 ||
                member.kind !== 'note' ||
                member.id !== note.id ||
                member.parentId !== null ||
                member.version?.['42'] !== (stale ? '2' : '1') ||
                !requestId ||
                requestId === stale
              )
                throw Error('invalid purge request')
              if (!stale) {
                stale = requestId
                throw 'VERSION_CHANGED'
              }
              recovery = true
              return
            }
          }
          throw Error(command)
        },
      },
    })
  })
  await page.goto('/')
  await page.locator('.bin').click()
  await page.getByTitle('彻底删除「草稿」').click()
  const dialog = page.getByRole('dialog', { name: '彻底删除' })
  await expect(dialog.getByRole('listitem')).toHaveText('草稿')
  await dialog.getByText('确认彻底删除').click()
  await expect(dialog).toContainText('重新确认')
  await dialog.getByRole('button', { name: '刷新删除范围' }).click()
  await dialog.getByText('确认彻底删除').click()
  await expect(dialog).not.toBeVisible()
  await expect(page.locator('nav .entry')).toContainText('本机恢复副本')
  await expect(page.getByTitle('彻底删除「草稿」')).toHaveCount(0)
})
