<template>
<div class="g-item">
  <div class="g-row" :class="{ hoverable: true }" :style="{ paddingLeft: `${8 + depth * 16}px` }">
    <span class="g-caret" @click.stop="expanded = !expanded">
      {{ node.children.length > 0 ? (expanded ? '▾' : '▸') : '·' }}
    </span>
    <span class="g-folder">▣</span>
    <span class="g-name" :title="node.name" @click="$emit('rename-group', node)">{{ node.name }}</span>
    <span class="g-actions">
      <button class="sc-btn mini" title="添加子单位" @click="$emit('add-group', node)">+组</button>
      <button class="sc-btn mini" title="添加子站" @click="$emit('add-station', node)">+站</button>
      <button class="sc-btn mini danger" title="删除" @click="$emit('del-group', node)">✕</button>
    </span>
  </div>
  <template v-if="expanded">
    <GroupTreeItem
      v-for="c in node.children"
      :key="c.id"
      :node="c"
      :depth="depth + 1"
      :selected-station="selectedStation"
      @select-station="$emit('select-station', $event)"
      @add-group="$emit('add-group', $event)"
      @rename-group="$emit('rename-group', $event)"
      @del-group="$emit('del-group', $event)"
      @add-station="$emit('add-station', $event)"
    />
  </template>
  <div
    v-for="s in node.stations"
    :key="s.id"
    class="s-row"
    :class="{ active: selectedStation === s.stationId }"
    :style="{ paddingLeft: `${24 + depth * 16}px` }"
    @click="$emit('select-station', s.stationId)"
  >
    <span class="s-dot" :style="{ background: s.enabled ? 'var(--sc-ok)' : 'var(--sc-mute)' }" />
    <span class="s-name" :title="s.name || s.stationId">{{ s.name || s.stationId }}</span>
    <span class="s-id sc-mono">{{ s.stationId }}</span>
  </div>
</div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import type { TreeNode } from '../../api/scada'

defineProps<{
  node: TreeNode
  depth: number
  selectedStation: string
}>()

defineEmits<{
  (e: 'select-station', stationId: string): void
  (e: 'add-group', node: TreeNode): void
  (e: 'rename-group', node: TreeNode): void
  (e: 'del-group', node: TreeNode): void
  (e: 'add-station', node: TreeNode): void
}>()

const expanded = ref(true)
</script>

<script lang="ts">
export default { name: 'GroupTreeItem' }
</script>

<style scoped>
.g-row { display: flex; align-items: center; gap: 5px; padding: 5px 4px; font-size: 13px; border-radius: var(--sc-radius-sm); transition: background 0.1s; }
.g-row:hover { background: var(--sc-bg-2); }
.g-caret { width: 14px; text-align: center; color: var(--sc-text-3); cursor: pointer; flex-shrink: 0; }
.g-folder { color: var(--sc-warn); font-size: 11px; opacity: 0.9; }
.g-name { color: var(--sc-text-1); cursor: pointer; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
.g-actions { margin-left: auto; display: none; gap: 2px; flex-shrink: 0; }
.g-row:hover .g-actions { display: flex; }
.s-row {
  display: flex; align-items: center; gap: 8px;
  padding: 4px 8px; margin: 1px 0; cursor: pointer;
  border-radius: var(--sc-radius-sm); font-size: 12px; color: var(--sc-text-2);
  border-left: 2px solid transparent;
  transition: background 0.1s, color 0.1s;
}
.s-row:hover { background: var(--sc-bg-2); color: var(--sc-text-1); }
.s-row.active { background: var(--sc-accent-soft); color: #7cc0ff; border-left-color: var(--sc-accent); }
.s-dot { width: 7px; height: 7px; border-radius: 50%; flex-shrink: 0; }
.s-id { margin-left: auto; font-size: 10px; color: var(--sc-text-4); flex-shrink: 0; }
.s-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
</style>
