<script setup lang="ts">
/**
 * 批量重命名对话框：输入模板 → 预览新旧文件名 → 确认执行。
 * 变量：%artist% / %title% / %album% / %trackNumber% / %discNumber% / %year% / %genre%
 * 虚拟轨（CUE/SACD）与被 CUE 引用的音频在后端预览时标记为不可改名。
 * 所有用户可见文案走 i18n（batchRename.*）。
 */
import { computed, ref, watch } from 'vue'
import Modal from '../common/Modal.vue'
import BaseButton from '../common/BaseButton.vue'
import { t } from '../../i18n'
import { useLibraryStore } from '../../stores/library'
import { useToastStore } from '../../stores/toast'
import type { RenamePreviewItem, Track } from '../../types'

interface Props {
  open: boolean
  tracks: Track[]
}
const props = defineProps<Props>()
const emit = defineEmits<{ (e: 'close'): void; (e: 'done'): void }>()

const libraryStore = useLibraryStore()
const toast = useToastStore()
const template = ref('%artist% - %title%')
const renameLyrics = ref(true)
const previews = ref<RenamePreviewItem[]>([])
const loading = ref(false)
const applying = ref(false)

const okCount = computed(() => previews.value.filter((item) => item.status === 'ok').length)
const problemCount = computed(() => previews.value.length - okCount.value)

watch(
  () => props.open,
  (open) => {
    if (open) void refreshPreview()
  },
)

async function refreshPreview(): Promise<void> {
  loading.value = true
  try {
    previews.value = await libraryStore.previewRename(
      props.tracks.map((track) => track.id),
      template.value,
    )
  } catch (cause) {
    toast.error(t('batchRename.previewFailed'))
    console.error('重命名预览失败', cause)
  } finally {
    loading.value = false
  }
}

async function apply(): Promise<void> {
  if (okCount.value === 0 || applying.value) return
  applying.value = true
  try {
    const items = previews.value
      .filter((item) => item.status === 'ok')
      .map((item) => ({ trackId: item.trackId, newPath: item.newPath }))
    const result = await libraryStore.applyRename(items, renameLyrics.value)
    if (result.failed.length > 0) {
      toast.warning(t('batchRename.partial', { ok: result.renamed, failed: result.failed.length }))
    } else {
      toast.success(t('batchRename.done', { count: result.renamed }))
    }
    emit('done')
    emit('close')
  } catch (cause) {
    toast.error(t('batchRename.applyFailed'))
    console.error('批量重命名失败', cause)
  } finally {
    applying.value = false
  }
}
</script>

<template>
  <Modal :open="open" :title="t('batchRename.title')" size="lg" @close="emit('close')">
    <div class="rename-dialog">
      <p class="rename-dialog__hint">{{ t('batchRename.hint') }}</p>

      <div class="rename-dialog__template">
        <label>
          <span>{{ t('batchRename.template') }}</span>
          <input v-model="template" type="text" />
        </label>
        <label class="rename-dialog__lyrics">
          <input v-model="renameLyrics" type="checkbox" />
          <span>{{ t('batchRename.renameLyrics') }}</span>
        </label>
        <BaseButton variant="ghost" size="sm" :disabled="loading" @click="refreshPreview">
          {{ t('batchRename.refresh') }}
        </BaseButton>
      </div>

      <div class="rename-dialog__summary">
        {{ t('batchRename.summary', { ok: okCount, failed: problemCount }) }}
      </div>

      <div class="rename-dialog__list">
        <div v-for="item in previews" :key="item.trackId" class="rename-dialog__row" :class="`rename-dialog__row--${item.status}`">
          <div class="rename-dialog__paths">
            <span class="rename-dialog__old">{{ item.oldPath }}</span>
            <span class="rename-dialog__arrow">→</span>
            <span class="rename-dialog__new">{{ item.newPath }}</span>
          </div>
          <span v-if="item.status !== 'ok'" class="rename-dialog__status">
            {{ t(`batchRename.status_${item.status}`) }}
          </span>
        </div>
        <p v-if="previews.length === 0 && !loading" class="rename-dialog__empty">
          {{ t('batchRename.empty') }}
        </p>
      </div>

      <div class="rename-dialog__actions">
        <BaseButton variant="ghost" size="sm" @click="emit('close')">{{ t('common.cancel') }}</BaseButton>
        <BaseButton
          variant="primary"
          size="sm"
          :disabled="okCount === 0 || applying"
          @click="apply"
        >
          {{ t('batchRename.apply', { count: okCount }) }}
        </BaseButton>
      </div>
    </div>
  </Modal>
</template>

<style scoped>
.rename-dialog {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}
.rename-dialog__hint,
.rename-dialog__summary,
.rename-dialog__empty {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-muted);
}
.rename-dialog__template {
  display: flex;
  align-items: flex-end;
  gap: var(--space-2);
}
.rename-dialog__template label {
  display: flex;
  flex-direction: column;
  flex: 1 1 240px;
  gap: var(--space-1);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}
.rename-dialog__template input[type='text'] {
  width: 100%;
  padding: var(--space-1) var(--space-2);
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
}
.rename-dialog__lyrics {
  flex-direction: row !important;
  align-items: center;
  flex: 0 0 auto !important;
}
.rename-dialog__list {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  max-height: 46vh;
  overflow-y: auto;
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
  padding: var(--space-2);
}
.rename-dialog__row {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  padding: var(--space-1) 0;
  font-size: var(--font-size-xs);
  border-bottom: 1px solid var(--color-border-subtle);
}
.rename-dialog__row:last-child {
  border-bottom: none;
}
.rename-dialog__row:not(.rename-dialog__row--ok) .rename-dialog__new {
  color: var(--color-text-muted);
  text-decoration: line-through;
}
.rename-dialog__paths {
  display: flex;
  flex-direction: column;
  gap: 2px;
  word-break: break-all;
}
.rename-dialog__old {
  color: var(--color-text-muted);
}
.rename-dialog__arrow {
  color: var(--color-text-tertiary, var(--color-text-muted));
}
.rename-dialog__new {
  color: var(--color-text-primary);
}
.rename-dialog__status {
  color: var(--color-warning, #e0a800);
}
.rename-dialog__actions {
  display: flex;
  justify-content: flex-end;
  gap: var(--space-2);
}
</style>
