// 全局 Toast 提示(成功绿 / 失败红 / 信息蓝),写操作统一反馈。
// 轻量实现: 纯 DOM 注入,不依赖组件树;3s 自动消失,可点击关闭。

export type ToastKind = 'ok' | 'err' | 'info'

let container: HTMLDivElement | null = null

function ensureContainer(): HTMLDivElement {
  if (container && document.body.contains(container)) return container
  container = document.createElement('div')
  container.style.cssText = `
    position: fixed; top: 18px; right: 18px; z-index: 9999;
    display: flex; flex-direction: column; gap: 8px; max-width: 380px;
  `
  document.body.appendChild(container)
  return container
}

const KIND_STYLE: Record<ToastKind, { bg: string; border: string; color: string }> = {
  ok: { bg: 'rgba(22, 52, 38, 0.96)', border: '1px solid rgba(46, 160, 67, 0.55)', color: '#3fb950' },
  err: { bg: 'rgba(58, 26, 29, 0.96)', border: '1px solid rgba(248, 81, 73, 0.55)', color: '#f85149' },
  info: { bg: 'rgba(18, 32, 56, 0.96)', border: '1px solid rgba(88, 166, 255, 0.45)', color: '#58a6ff' },
}

export function showToast(msg: string, kind: ToastKind = 'info', ms = 3000) {
  const box = ensureContainer()
  const el = document.createElement('div')
  const s = KIND_STYLE[kind]
  el.style.cssText = `
    background: ${s.bg}; border: ${s.border}; color: #e9eef8; border-radius: 8px;
    padding: 9px 14px; font-size: 12px; line-height: 1.5; box-shadow: 0 6px 24px rgba(0,0,0,0.35);
    display: flex; align-items: flex-start; gap: 8px; cursor: pointer; word-break: break-all;
    animation: sc-toast-in 0.18s ease-out; font-family: var(--sc-font), system-ui, sans-serif;
  `
  const dot = document.createElement('span')
  dot.style.cssText = `width: 8px; height: 8px; border-radius: 50%; background: ${s.color}; margin-top: 4px; flex-shrink: 0;`
  const text = document.createElement('span')
  text.textContent = msg
  text.style.cssText = 'flex: 1;'
  el.appendChild(dot)
  el.appendChild(text)
  const dismiss = () => {
    el.style.transition = 'opacity 0.2s'
    el.style.opacity = '0'
    setTimeout(() => el.remove(), 200)
  }
  el.addEventListener('click', dismiss)
  box.appendChild(el)
  const t = setTimeout(dismiss, ms)
  ;(el as any).__timer = t
  // 上限 6 条,超出移除最早一条。
  while (box.children.length > 6) box.firstElementChild?.remove()
  return dismiss
}

// 注入动画样式(一次性)。
if (typeof document !== 'undefined') {
  const styleId = 'sc-toast-style'
  if (!document.getElementById(styleId)) {
    const st = document.createElement('style')
    st.id = styleId
    st.textContent = `
      @keyframes sc-toast-in { from { opacity: 0; transform: translateX(16px); } to { opacity: 1; transform: translateX(0); } }
    `
    document.head.appendChild(st)
  }
}
