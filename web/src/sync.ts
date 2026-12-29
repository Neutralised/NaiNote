import { ref, watch, onUnmounted, type Ref } from 'vue'
import type { Account } from './account'
import type { Client } from './types'

// Coalesce triggers, including edits committed while a previous push is in flight.
export function useSync(account: Account, ready: Ref<boolean>, client: () => Client) {
  const message = ref('同步目录')
  let running = false,
    again = false
  const { signal } = account.lifetime
  async function sync() {
    if (!account.profile || !ready.value || signal.aborted || !account.online.value) return
    if (running) {
      again = true
      return
    }
    running = true
    message.value = '同步中…'
    try {
      await client().sync()
      message.value = '刷新目录'
    } catch (error) {
      if (!signal.aborted) {
        console.warn('同步失败', error)
        message.value = '同步失败，点击重试'
      }
    } finally {
      running = false
      if (again) {
        again = false
        void sync()
      }
    }
  }
  if (account.profile) {
    watch([ready, account.online], sync)
    document.addEventListener(
      'visibilitychange',
      () => {
        if (document.visibilityState === 'visible') void sync()
      },
      { signal },
    )
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void sync()
    }, 15000)
    onUnmounted(() => clearInterval(timer))
  }
  return { sync, message }
}
