<script setup lang="ts">
/**
 * 智能歌单创建/编辑对话框：选择字段、匹配方式、输入比较值，
 * 生成 SmartPlaylistRule 交给 store 创建/更新并立即求值。
 * 所有用户可见文案走 i18n（smartPlaylist.*）。
 */
import { ref, watch } from 'vue'
import Modal from '../common/Modal.vue'
import BaseButton from '../common/BaseButton.vue'
import { t } from '../../i18n'
import type { SmartPlaylistRule } from '../../types'

interface Props {
  open: boolean
  /** 编辑模式：传入已有规则与名称；不传则为新建 */
  initialName?: string
  initialRule?: SmartPlaylistRule | null
}
const props = withDefaults(defineProps<Props>(), { initialName: '', initialRule: null })

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'submit', payload: { name: string; rule: SmartPlaylistRule }): void
}>()

const FIELDS = ['genre', 'artist', 'album', 'title', 'rating', 'year', 'format'] as const
const OPS = ['eq', 'neq', 'contains', 'gte', 'lte'] as const

const name = ref('')
const field = ref<SmartPlaylistRule['field']>('genre')
const op = ref<SmartPlaylistRule['op']>('eq')
const value = ref('')

watch(
  () => props.open,
  (open) => {
    if (!open) return
    name.value = props.initialName
    if (props.initialRule) {
      field.value = props.initialRule.field
      op.value = props.initialRule.op
      value.value = props.initialRule.value
    } else {
      field.value = 'genre'
      op.value = 'eq'
      value.value = ''
    }
  },
  { immediate: true },
)

function submit(): void {
  if (!name.value.trim() || !value.value.trim()) return
  emit('submit', {
    name: name.value.trim(),
    rule: { field: field.value, op: op.value, value: value.value.trim() },
  })
}
</script>

<template>
  <Modal :open="open" :title="t('smartPlaylist.title')" size="md" @close="emit('close')">
    <div class="smart-dialog">
      <label class="smart-dialog__row">
        <span>{{ t('smartPlaylist.name') }}</span>
        <input v-model="name" type="text" :placeholder="t('smartPlaylist.namePlaceholder')" />
      </label>
      <div class="smart-dialog__row smart-dialog__row--triple">
        <label>
          <span>{{ t('smartPlaylist.field') }}</span>
          <select v-model="field">
            <option v-for="f in FIELDS" :key="f" :value="f">{{ t(`smartPlaylist.field_${f}`) }}</option>
          </select>
        </label>
        <label>
          <span>{{ t('smartPlaylist.op') }}</span>
          <select v-model="op">
            <option v-for="o in OPS" :key="o" :value="o">{{ t(`smartPlaylist.op_${o}`) }}</option>
          </select>
        </label>
        <label>
          <span>{{ t('smartPlaylist.value') }}</span>
          <input v-model="value" type="text" :placeholder="t('smartPlaylist.valuePlaceholder')" />
        </label>
      </div>
      <p class="smart-dialog__hint">{{ t('smartPlaylist.hint') }}</p>
      <div class="smart-dialog__actions">
        <BaseButton variant="ghost" size="sm" @click="emit('close')">{{ t('common.cancel') }}</BaseButton>
        <BaseButton variant="primary" size="sm" :disabled="!name.trim() || !value.trim()" @click="submit">
          {{ t('common.confirm') }}
        </BaseButton>
      </div>
    </div>
  </Modal>
</template>

<style scoped>
.smart-dialog {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}
.smart-dialog__row {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}
.smart-dialog__row--triple {
  flex-direction: row;
  flex-wrap: wrap;
}
.smart-dialog__row--triple label {
  display: flex;
  flex-direction: column;
  flex: 1 1 120px;
  gap: var(--space-1);
}
.smart-dialog input,
.smart-dialog select {
  padding: var(--space-1) var(--space-2);
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
}
.smart-dialog__hint {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-muted);
}
.smart-dialog__actions {
  display: flex;
  justify-content: flex-end;
  gap: var(--space-2);
}
</style>
