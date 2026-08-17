<template>
<div class="auth-mask">
  <div class="auth-card">
    <div class="auth-logo">
      <span class="logo-mark">◈</span>
      <div>
        <div class="auth-title">SCADA 数据采集网关</div>
        <div class="auth-sub">连接采集守护进程 (scada-gatewayd)</div>
      </div>
    </div>

    <label>守护进程地址</label>
    <input v-model="url" class="sc-inp w100" placeholder="http://172.30.175.212:9090" @keyup.enter="connect" />

    <label>机器令牌(运维脚本/节点间互信用,可留空)</label>
    <input v-model="token" type="password" class="sc-inp w100" placeholder="SCADA_GATEWAY_TOKEN" @keyup.enter="connect" />

    <label>用户名</label>
    <input v-model="username" class="sc-inp w100" placeholder="admin" @keyup.enter="connect" />

    <label>密码</label>
    <input v-model="password" type="password" class="sc-inp w100" placeholder="登录密码" @keyup.enter="connect" />

    <div v-if="msg" class="auth-msg" :class="{ err }">{{ msg }}</div>
    <div v-else-if="autoTry" class="auth-msg">正在尝试自动连接…</div>

    <div class="auth-actions">
      <button class="sc-btn primary" :disabled="busy" @click="connect">
        {{ busy ? '连接中…' : '连接' }}
      </button>
    </div>
    <div class="auth-hint">
      默认用户 admin(初始密码见部署文档)。登录后会话 7 天有效,登出即失效。
    </div>
  </div>
</div>
</template>

<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { daemonBaseUrl, daemonToken } from '../../api/scada'
import { useScada } from '../../composables/useScada'

const emit = defineEmits<{ (e: 'authed'): void }>()

const { authenticate } = useScada()
const url = ref(daemonBaseUrl())
const token = ref(daemonToken())
const username = ref('admin')
const password = ref('')
const msg = ref('')
const err = ref(false)
const busy = ref(false)
const autoTry = ref(false)

async function connect() {
  busy.value = true
  msg.value = ''
  err.value = false
  const r = await authenticate(url.value, token.value, username.value, password.value)
  busy.value = false
  if (r.ok) {
    emit('authed')
  } else {
    msg.value = r.error ?? '登录失败'
    err.value = true
  }
}

onMounted(() => {
  // URL 快捷方式: http://host:9090/?token=xxx 自动填入并尝试连接。
  const p = new URLSearchParams(window.location.search)
  const urlToken = p.get('token')
  if (urlToken) token.value = urlToken
  // 已有会话 cookie 时不再需要输密码,直接进(认证状态由轮询确认)。
  autoTry.value = false
})
</script>

<style scoped>
.auth-mask {
  position: fixed; inset: 0; z-index: 500;
  display: flex; align-items: center; justify-content: center;
  background:
    radial-gradient(ellipse at 30% 20%, rgba(88, 166, 255, 0.08), transparent 55%),
    radial-gradient(ellipse at 75% 80%, rgba(52, 211, 153, 0.05), transparent 55%),
    var(--sc-bg-0);
}
.auth-card {
  width: 380px;
  background: var(--sc-bg-2);
  border: 1px solid var(--sc-border-strong);
  border-radius: 12px;
  box-shadow: var(--sc-shadow);
  padding: 26px 28px;
}
.auth-logo { display: flex; align-items: center; gap: 12px; margin-bottom: 20px; }
.logo-mark {
  width: 40px; height: 40px; border-radius: 10px;
  display: flex; align-items: center; justify-content: center;
  background: linear-gradient(135deg, rgba(88, 166, 255, 0.35), rgba(88, 166, 255, 0.08));
  border: 1px solid var(--sc-accent-line);
  color: #7cc0ff; font-size: 18px;
}
.auth-title { font-size: 15px; font-weight: 700; color: var(--sc-text-1); }
.auth-sub { font-size: 11px; color: var(--sc-text-3); margin-top: 2px; }
label { display: block; font-size: 12px; color: var(--sc-text-2); margin: 12px 0 4px; }
.auth-msg {
  margin-top: 12px; font-size: 12px; color: var(--sc-text-3);
  background: var(--sc-bg-3); border: 1px solid var(--sc-line);
  border-radius: var(--sc-radius-sm); padding: 8px 10px; word-break: break-all;
}
.auth-msg.err { color: var(--sc-err); border-color: rgba(255, 107, 107, 0.4); background: var(--sc-err-soft); }
.auth-actions { margin-top: 16px; }
.auth-actions .sc-btn { width: 100%; padding: 8px; font-size: 13px; }
.auth-hint { margin-top: 12px; font-size: 11px; color: var(--sc-text-4); line-height: 1.6; }
</style>
