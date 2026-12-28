import { createApp, h } from 'vue'
import { currentAccount, restoreAccount } from './account'
import App from './App.vue'
import './style.css'
restoreAccount()
  .then(() => {
    createApp({
      render() {
        const account = currentAccount.value!
        return h(App, { account, key: account.instance })
      },
    }).mount('#app')
  })
  .catch((error) => {
    document.getElementById('app')!.textContent = `无法打开工作区，${error}`
  })
if (import.meta.env.PROD && import.meta.env.MODE !== 'desktop' && 'serviceWorker' in navigator) {
  navigator.serviceWorker.register('/sw.js').catch((error) => console.warn('离线启动不可用', error))
}
