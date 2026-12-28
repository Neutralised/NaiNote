<script setup lang="ts">
import { ref } from 'vue'
import { CircleUserRound, HardDrive, LogOut } from 'lucide-vue-next'
import { profiles, switchAccount, type Choice, type Account, type Profile } from './account'

const props = defineProps<{
  account: Account
  disabled: boolean
  prepare: () => Promise<boolean>
}>()
const emit = defineEmits<{ visible: [boolean] }>()
const dialog = ref<HTMLDialogElement>()
const email = ref(''),
  password = ref(''),
  error = ref('')
const register = ref(false),
  busy = ref(false)
const others = ref<Profile[]>([])
const { profile, status } = props.account
async function show() {
  if (!(await props.prepare())) return
  others.value = profiles().filter((p) => p.userId !== profile?.userId)
  register.value = false
  email.value = status.value.includes('重新登录') ? (profile?.email ?? '') : ''
  error.value = ''
  dialog.value?.showModal()
  emit('visible', true)
}
function close() {
  password.value = ''
  emit('visible', false)
}
async function choose(choice: Choice) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await switchAccount(choice)
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
function toggleRegister() {
  register.value = !register.value
  error.value = ''
}
function submit() {
  const address = email.value.trim()
  if (!address) {
    error.value = '请输入邮箱'
    return
  }
  if (
    register.value &&
    ([...password.value].length < 8 || [...password.value].length > 128 || !password.value.trim())
  ) {
    error.value = '密码需为 8–128 个字符，不能全为空白'
    return
  }
  void choose({
    action: register.value ? 'register' : 'login',
    email: address,
    password: password.value,
  })
}
</script>
<template>
  <button class="account" :disabled="disabled" @click="show" title="账号与工作区">
    <component :is="profile ? CircleUserRound : HardDrive" />
    <strong>
      {{ profile?.email ?? '本地工作区' }}
      <small>{{ status || '登录或注册' }}</small>
      <small v-if="profile && account.workspace.warning">{{ account.workspace.warning }}</small>
    </strong>
  </button>
  <dialog
    ref="dialog"
    aria-label="账号与工作区"
    @cancel="busy && $event.preventDefault()"
    @close="close"
  >
    <h2>{{ register ? '注册账号' : profile ? '切换账号' : '登录账号' }}</h2>
    <small>笔记保留在各自的工作区，登录不会上传本地笔记。</small>
    <form @submit.prevent="submit">
      <label>
        邮箱
        <input
          v-model="email"
          inputmode="email"
          autocomplete="username"
          autocapitalize="none"
          spellcheck="false"
          required
          :disabled="busy"
        />
      </label>
      <label>
        密码
        <input
          type="password"
          v-model="password"
          :autocomplete="register ? 'new-password' : 'current-password'"
          required
          :disabled="busy"
        />
        <small v-if="register">8–128 个字符，不能全为空白</small>
      </label>
      <p role="alert" v-if="error">{{ error }}</p>
      <div>
        <button type="button" :disabled="busy" @click="toggleRegister">
          {{ register ? '已有账号' : '注册账号' }}
        </button>
        <button type="button" :disabled="busy" @click="dialog?.close()">取消</button>
        <button class="primary" :disabled="busy">
          {{ busy ? '请稍候…' : register ? '注册并登录' : '登录' }}
        </button>
      </div>
    </form>
    <section v-if="others.length || profile" class="workspaces">
      <small>打开本机工作区</small>
      <button v-if="profile" :disabled="busy" @click="choose({ action: 'open' })">
        <HardDrive />本地工作区
      </button>
      <button
        v-for="p in others"
        :key="p.userId"
        :disabled="busy"
        @click="choose({ action: 'open', profile: p })"
      >
        <CircleUserRound /><strong>{{ p.email }}</strong>
      </button>
      <button v-if="profile" :disabled="busy" @click="choose({ action: 'logout' })">
        <LogOut />退出登录
      </button>
    </section>
  </dialog>
</template>
<style scoped>
.account,
.workspaces button {
  width: 100%;
  justify-content: flex-start;
  text-align: left;
}
.account {
  border-top: 1px solid var(--line);
  padding: 14px 8px;
  gap: 12px;
}
.account small {
  white-space: normal;
}
form div {
  margin-top: 14px;
}
form div button:first-child {
  margin-right: auto;
  color: var(--green);
}
.workspaces {
  border-top: 1px solid var(--line);
  padding-top: 12px;
  margin-top: 18px;
}
</style>
