<template>
<div class="scada-layout">
  <div class="sidebar sc-scroll">
    <div class="logo">
      <div class="logo-mark">◈</div>
      <div>
        <div class="logo-title">SCADA 网关</div>
        <div class="logo-sub">IEC 60870-5-104</div>
      </div>
    </div>
    <div class="menu">
      <div
        v-for="m in menu"
        :key="m.key"
        class="menu-item"
        :class="{ active: page === m.key }"
        @click="page = m.key"
      >
        <span class="mi-icon">{{ m.icon }}</span>
        <span class="mi-label">{{ m.label }}</span>
      </div>
    </div>
    <div class="sidebar-foot">
      <div class="foot-row">
        <span class="foot-dot ok" />
        运行子站 <b class="foot-num">{{ onlineCount }}</b> / {{ totalCount }}
      </div>
      <div class="foot-row dim2" v-if="lastUpdate">数据刷新 {{ lastUpdate.toLocaleTimeString() }}</div>
      <div class="foot-row dim2" :title="'网关守护进程: ' + daemonUrl">
        <span class="foot-dot" :class="authed ? 'ok' : 'err'" />
        守护进程{{ authed ? '在线' : '离线' }}
      </div>
      <div class="foot-row user-row" v-if="authed">
        <div class="user-btn" :class="{ on: userMenu }" @click="userMenu = !userMenu" title="用户菜单">
          <span class="sc-mono">{{ user }}</span>
          <span class="u-caret">▾</span>
        </div>
      </div>
      <div v-if="userMenu" class="menu-mask" @click="userMenu = false" />
      <div v-if="userMenu" class="user-menu">
        <button class="sc-btn mini ghost" @click="openPwd">修改密码</button>
        <button class="sc-btn mini ghost danger" @click="doLogout">退出登录</button>
      </div>
    </div>
  </div>
  <div v-if="authed && defaultPwd && requirePwdChange" class="pwd-banner">
    当前账号仍为<b>默认密码</b>: 配置修改与遥控操作已被服务端拦截(403)。
    请点击左下角「修改密码」,改后立即生效。
  </div>
  <div v-if="showPwd" class="modal-mask" @click.self="showPwd = false">
    <div class="modal pwd-modal">
      <div class="m-head">修改登录密码</div>
      <div class="m-body">
        <label class="pwd-l">旧密码</label>
        <input v-model="oldPwd" type="password" class="sc-inp w100" placeholder="当前使用的密码" />
        <label class="pwd-l">新密码</label>
        <input v-model="newPwd" type="password" class="sc-inp w100" placeholder="至少 6 位" @keyup.enter="changePwd" />
        <div v-if="pwdMsg" class="small" :style="{ color: pwdErr ? 'var(--sc-err)' : 'var(--sc-ok)', marginTop: '10px' }">{{ pwdMsg }}</div>
      </div>
      <div class="m-foot">
        <button class="sc-btn" :disabled="pwdBusy" @click="changePwd">{{ pwdBusy ? '提交中…' : '确认修改' }}</button>
        <button class="sc-btn ghost" @click="showPwd = false">取消</button>
      </div>
    </div>
  </div>
  <div class="main sc-scroll">
    <AuthScreen v-if="!authed || showAuth" @authed="showAuth = false" />
    <Dashboard v-if="page === '/'" @goto-monitor="openMonitor" @goto-debug="openDebug" @goto-config="page = '/config'" />
    <StationMonitor v-else-if="page === '/monitor'" :initial-station="monitorStationId" />
    <DebugConsole v-else-if="page === '/debug'" :initial-station="debugStationId" />
    <EventLog v-else-if="page === '/soe'" />
    <TrendView v-else-if="page === '/trend'" @goto-storage="page = '/storage'" />
    <ConfigManager v-else-if="page === '/config'" />
    <GlobalStorage v-else-if="page === '/storage'" />
    <ClusterView v-else-if="page === '/cluster'" />
  </div>
</div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { api } from '../../api/scada'
import { useScada } from '../../composables/useScada'
import AuthScreen from './AuthScreen.vue'
import Dashboard from './Dashboard.vue'
import StationMonitor from './StationMonitor.vue'
import DebugConsole from './DebugConsole.vue'
import EventLog from './EventLog.vue'
import TrendView from './TrendView.vue'
import ConfigManager from './ConfigManager.vue'
import GlobalStorage from './GlobalStorage.vue'
import ClusterView from './ClusterView.vue'

const page = ref('/')
const monitorStationId = ref('')
const debugStationId = ref('')
const { statusMap, lastUpdate, authed, daemonUrl, user, defaultPwd, requirePwdChange, logout, clearDefaultPwd } = useScada()
// 修改密码弹窗
const showPwd = ref(false)
const oldPwd = ref('')
const newPwd = ref('')
const pwdMsg = ref('')
const pwdErr = ref(false)
const pwdBusy = ref(false)

function openPwd() {
  userMenu.value = false
  oldPwd.value = ''
  newPwd.value = ''
  pwdMsg.value = ''
  pwdErr.value = false
  showPwd.value = true
}

async function changePwd() {
  pwdMsg.value = ''
  if (newPwd.value.length < 6) {
    pwdMsg.value = '新密码至少 6 位'
    pwdErr.value = true
    return
  }
  pwdBusy.value = true
  try {
    await api.changePassword(oldPwd.value, newPwd.value)
    clearDefaultPwd()
    pwdMsg.value = '密码已修改,立即生效'
    pwdErr.value = false
    setTimeout(() => { showPwd.value = false }, 800)
  } catch (e: any) {
    pwdMsg.value = String(e)
    pwdErr.value = true
  } finally {
    pwdBusy.value = false
  }
}
const showAuth = ref(!authed.value)
const userMenu = ref(false)

// 页面刷新后:会话 cookie/票据仍在,useScada 的 refresh() 成功会把 authed 置 true,
// 但 showAuth 是 setup 时的一次性快照,若不同步就会一直盖着登录页(看似被登出)。
watch(authed, (v) => {
  if (v) showAuth.value = false
})

/** 侧栏点击: 打开认证/切换守护进程界面。 */
function doLogout() {
  userMenu.value = false
  void logout()
}

/** 总览「查看数据」→ 切到实时数据页并定位到该子站。 */
function openMonitor(stationId: string) {
  monitorStationId.value = stationId
  page.value = '/monitor'
}

/** 总览「调试」→ 切到子站调试页并定位到该子站。 */
function openDebug(stationId: string) {
  debugStationId.value = stationId
  page.value = '/debug'
}

const menu = [
  { label: '总览', key: '/', icon: '▤' },
  { label: '实时数据', key: '/monitor', icon: '◉' },
  { label: '子站调试', key: '/debug', icon: '⌁' },
  { label: '事件记录', key: '/soe', icon: '≣' },
  { label: '趋势曲线', key: '/trend', icon: '∿' },
  { label: '子站管理', key: '/config', icon: '⚙' },
  { label: '全局存储', key: '/storage', icon: '◈' },
  { label: '高可用管理', key: '/cluster', icon: '⬡' },
]

const totalCount = computed(() => Object.keys(statusMap).length)
const onlineCount = computed(
  () => Object.values(statusMap).filter((s) => s.activeLink != null).length,
)
</script>

<style scoped>
.menu-mask { position: fixed; inset: 0; z-index: 280; }
.user-btn {
  display: flex; align-items: center; gap: 4px; padding: 2px 6px; border-radius: 4px;
  cursor: pointer; font-size: 12px;
}
.user-btn:hover, .user-btn.on { background: var(--sc-bg-4); }
.u-caret { color: var(--sc-text-4); font-size: 10px; }
.user-menu {
  position: fixed; left: 10px; bottom: 34px; z-index: 290;
  width: 180px; background: var(--sc-bg-2); border: 1px solid var(--sc-border-strong);
  border-radius: var(--sc-radius-sm); box-shadow: var(--sc-shadow); padding: 6px;
  display: flex; flex-direction: column; gap: 4px;
}
.user-menu .sc-btn { width: 100%; text-align: left; }
.modal-mask { position: fixed; inset: 0; background: rgba(4, 7, 13, 0.7); backdrop-filter: blur(2px); display: flex; align-items: center; justify-content: center; z-index: 300; }
.modal { width: 400px; background: var(--sc-bg-2); border: 1px solid var(--sc-border-strong); border-radius: var(--sc-radius); box-shadow: var(--sc-shadow); }
.m-head { padding: 14px 18px; font-size: 14px; font-weight: 700; color: var(--sc-text-1); border-bottom: 1px solid var(--sc-line); }
.m-body { padding: 14px 18px; }
.m-foot { display: flex; gap: 10px; justify-content: flex-end; padding: 12px 18px; border-top: 1px solid var(--sc-line); }
.pwd-l { display: block; font-size: 12px; color: var(--sc-text-2); margin: 10px 0 4px; }
.pwd-banner {
  padding: 8px 16px; font-size: 12px;
  background: #fff4e5; border-bottom: 1px solid #f0c27a; color: #8a5a00;
  position: sticky; top: 0; z-index: 40;
}

.scada-layout { display: flex; flex: 1; min-height: 0; background: var(--sc-bg-0); color: var(--sc-text-1); font-family: var(--sc-font); }

.sidebar {
  width: 172px;
  background: linear-gradient(180deg, var(--sc-bg-1), #0c1019);
  border-right: 1px solid var(--sc-line);
  overflow-y: auto;
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
}

.logo { display: flex; align-items: center; gap: 10px; padding: 16px 14px 14px; border-bottom: 1px solid var(--sc-line); margin-bottom: 8px; }
.logo-mark {
  width: 32px; height: 32px; border-radius: 8px;
  display: flex; align-items: center; justify-content: center;
  background: linear-gradient(135deg, rgba(88, 166, 255, 0.35), rgba(88, 166, 255, 0.08));
  border: 1px solid var(--sc-accent-line);
  color: #7cc0ff; font-size: 15px;
}
.logo-title { font-weight: 700; font-size: 13px; color: var(--sc-text-1); letter-spacing: 0.02em; }
.logo-sub { font-size: 10px; color: var(--sc-text-4); letter-spacing: 0.06em; margin-top: 1px; }

.menu { flex: 1; padding: 4px 8px; }
.menu-item {
  display: flex; align-items: center; gap: 10px;
  padding: 8px 10px; margin: 2px 0;
  border-radius: var(--sc-radius-sm);
  cursor: pointer; font-size: 13px; color: var(--sc-text-2);
  border-left: 2px solid transparent;
  transition: background 0.12s, color 0.12s;
}
.menu-item:hover { background: var(--sc-bg-2); color: var(--sc-text-1); }
.menu-item.active {
  background: var(--sc-accent-soft);
  color: #7cc0ff;
  border-left-color: var(--sc-accent);
  font-weight: 600;
}
.mi-icon { width: 18px; text-align: center; font-size: 13px; opacity: 0.9; }

.sidebar-foot { padding: 12px 14px; font-size: 11px; border-top: 1px solid var(--sc-line); color: var(--sc-text-3); }
.foot-row { display: flex; align-items: center; gap: 6px; padding: 3px 0; }
.foot-row.dim2 { color: var(--sc-text-4); }
.foot-dot { width: 7px; height: 7px; border-radius: 50%; }
.foot-dot.ok { background: var(--sc-ok); box-shadow: 0 0 6px var(--sc-ok); }
.foot-num { color: var(--sc-text-1); font-size: 12px; }
.foot-dot.err { background: var(--sc-err); box-shadow: 0 0 6px var(--sc-err); }

.main { flex: 1; overflow: auto; background: var(--sc-bg-0); min-width: 0; }
</style>
