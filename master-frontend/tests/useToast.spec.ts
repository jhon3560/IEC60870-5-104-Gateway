// useToast.spec.ts —— 全局 Toast 冒烟测试
// 覆盖 R2-UI/UX 修复项 3(操作反馈统一): showToast 成功/失败/信息三态,
// DOM 注入、自动消失、上限裁剪。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

async function freshToast() {
  vi.resetModules()
  return await import('../src/composables/useToast')
}

beforeEach(() => {
  document.body.innerHTML = ''
  vi.useFakeTimers()
})
afterEach(() => {
  vi.useRealTimers()
  document.body.innerHTML = ''
  vi.unstubAllGlobals()
})

describe('useToast', () => {
  it('ok/err/info 三态注入 toast,样式按类型区分', async () => {
    const { showToast } = await freshToast()
    showToast('已保存', 'ok')
    showToast('无活跃链路', 'err')
    showToast('总召完成', 'info')
    const toasts = document.querySelectorAll('[style*="sc-toast-in"]')
    expect(toasts.length).toBe(3)
    const text = [...toasts].map((t) => t.textContent)
    expect(text).toEqual(expect.arrayContaining(['已保存', '无活跃链路', '总召完成']))
    // 失败态边框为红系,成功态为绿系(按内置样式色值断言)。
    const styles = [...toasts].map((t) => (t as HTMLElement).style.cssText)
    expect(styles.some((s) => s.indexOf('248, 81, 73') >= 0)).toBe(true)
    expect(styles.some((s) => s.indexOf('46, 160, 67') >= 0)).toBe(true)
  })

  it('超时后自动消失', async () => {
    const { showToast } = await freshToast()
    showToast('短暂提示', 'info', 1500)
    expect(document.querySelectorAll('[style*="sc-toast-in"]').length).toBe(1)
    vi.advanceTimersByTime(1800)
    // 消失动画 200ms 后移除。
    vi.advanceTimersByTime(300)
    expect(document.querySelectorAll('[style*="sc-toast-in"]').length).toBe(0)
  })

  it('超出 6 条时移除最早一条', async () => {
    const { showToast } = await freshToast()
    for (let i = 0; i < 8; i++) showToast(`m${i}`, 'info')
    const toasts = document.querySelectorAll('[style*="sc-toast-in"]')
    expect(toasts.length).toBe(6)
    // 最早一条 m0 / m1 已被移除。
    const text = [...toasts].map((t) => t.textContent ?? '')
    expect(text.some((t) => t.includes('m0'))).toBe(false)
    expect(text.some((t) => t.includes('m7'))).toBe(true)
  })
})
