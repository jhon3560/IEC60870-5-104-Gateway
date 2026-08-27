<template>
<div class="sc-select" :class="{ open: isOpen }" ref="rootRef">
  <button type="button" class="trigger" @click="isOpen = !isOpen">
    <span class="label">{{ currentLabel }}</span>
    <span class="arrow">▾</span>
  </button>
  <transition name="sc-pop">
    <div v-if="isOpen" class="pop">
      <div
        v-for="o in options"
        :key="String(o.value)"
        class="opt"
        :class="{ active: o.value === modelValue, disabled: o.disabled }"
        @click="pick(o)"
      >{{ o.label }}</div>
    </div>
  </transition>
</div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'

const props = defineProps<{
  modelValue: any
  options: { value: any; label: string; disabled?: boolean }[]
}>()
const emit = defineEmits<{ (e: 'update:modelValue', v: any): void }>()

const isOpen = ref(false)
const rootRef = ref<HTMLElement | null>(null)

const currentLabel = computed(
  () => props.options.find((o) => o.value === props.modelValue)?.label ?? String(props.modelValue ?? ''),
)

function pick(o: { value: any; disabled?: boolean }) {
  if (o.disabled) return
  emit('update:modelValue', o.value)
  isOpen.value = false
}

function onDocClick(e: MouseEvent) {
  if (rootRef.value && !rootRef.value.contains(e.target as Node)) isOpen.value = false
}
function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape') isOpen.value = false
}
onMounted(() => {
  document.addEventListener('click', onDocClick)
  document.addEventListener('keydown', onKey)
})
onUnmounted(() => {
  document.removeEventListener('click', onDocClick)
  document.removeEventListener('keydown', onKey)
})
</script>

<style scoped>
/* 自绘下拉: 绕开 WebKitGTK 原生弹层(不跟随页面深色主题的问题)。
   配色用固定深色值,SCADA 与 104 调试两种模式通用。 */
.sc-select { position: relative; display: inline-block; }
.trigger {
  display: flex; align-items: center; justify-content: space-between; gap: 12px;
  width: 100%;
  background: #1a2130; color: #e9eef8;
  border: 1px solid #2b3550; border-radius: 5px;
  padding: 6px 10px; font-size: 12px; font-family: inherit; cursor: pointer;
  transition: border-color 0.15s, box-shadow 0.15s;
  text-align: left;
}
.trigger:hover { border-color: #35436a; }
.sc-select.open .trigger { border-color: #58a6ff; box-shadow: 0 0 0 2px rgba(88, 166, 255, 0.13); }
.arrow { font-size: 9px; color: #9aa7c0; transition: transform 0.15s; flex-shrink: 0; }
.sc-select.open .arrow { transform: rotate(180deg); }
.label { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.pop {
  position: absolute; top: calc(100% + 4px); left: 0; min-width: 100%;
  max-height: 264px; overflow-y: auto;
  background: #1a2130; border: 1px solid #2b3550; border-radius: 6px;
  box-shadow: 0 10px 28px rgba(0, 0, 0, 0.55);
  z-index: 300; padding: 3px;
}
.pop::-webkit-scrollbar { width: 8px; }
.pop::-webkit-scrollbar-thumb { background: #2b3550; border-radius: 4px; }
.opt { padding: 6px 10px; font-size: 12px; color: #cdd6f4; border-radius: 4px; cursor: pointer; white-space: nowrap; }
.opt:hover { background: #232c44; color: #e9eef8; }
.opt.active { color: #7cc0ff; background: rgba(88, 166, 255, 0.13); }
.opt.disabled { color: #5a6478; cursor: not-allowed; }
.opt.disabled:hover { background: transparent; color: #5a6478; }
.sc-pop-enter-active, .sc-pop-leave-active { transition: opacity 0.12s, transform 0.12s; }
.sc-pop-enter-from, .sc-pop-leave-to { opacity: 0; transform: translateY(-4px); }
</style>
