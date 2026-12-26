import { createApp } from 'vue'
import LayoutPreview from './LayoutPreview.vue'

async function open() {
  const blocks = await (await fetch('/chapter')).json()
  createApp(LayoutPreview, {
    embedded: true,
    blocks,
    async image(key: string) {
      const response = await fetch('/images/' + key)
      if (!response.ok) throw Error('图片原件不可用')
      return response.arrayBuffer()
    },
  }).mount('#app')
}
void open().catch(() => {
  document.body.textContent = '无法打开章节，请返回原稿后重试'
})
