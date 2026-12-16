<script setup lang="ts">
/**
 * 应用内目录浏览 / 多选界面：系统目录选择器（DocumentsUI）的回退入口，
 * 也供需要一次勾选多个目录的用户主动打开（没有系统文件选择器的车机自动走这里）。
 *
 * 授权在安装后首次启动时已一次性全局完成，本组件**不再涉及任何授权动作或提示**，
 * 只负责让用户勾选一个或多个目录（含其子目录）；确认后直接以真实路径建库，
 * 不镜像、不复制。支持逐层进入子目录、返回上级、勾选多个不相邻目录。
 */
import { ref, watch } from 'vue'
import BaseButton from './BaseButton.vue'
import Icon from './Icon.vue'
import { t } from '../../i18n'
import {
  listStorageRoots,
  listChildDirs,
  type StorageRoot,
  type ChildDir,
} from '../../services/androidLibrary'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{
  (e: 'confirm', dirs: string[]): void
  (e: 'cancel'): void
}>()

const roots = ref<StorageRoot[]>([])
const currentPath = ref<string>('')
const history = ref<string[]>([])
const children = ref<ChildDir[]>([])
const selected = ref<string[]>([])
const loading = ref(false)
const error = ref<string | null>(null)

async function loadRoots(): Promise<void> {
  loading.value = true
  error.value = null
  try {
    roots.value = await listStorageRoots()
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

async function loadChildren(path: string): Promise<void> {
  loading.value = true
  error.value = null
  try {
    children.value = await listChildDirs(path)
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function enterRoot(root: StorageRoot): void {
  history.value = []
  currentPath.value = root.path
  void loadChildren(root.path)
}

function enterChild(child: ChildDir): void {
  history.value.push(currentPath.value)
  currentPath.value = child.path
  void loadChildren(child.path)
}

function back(): void {
  const prev = history.value.pop()
  if (prev === undefined) {
    currentPath.value = ''
    children.value = []
  } else {
    currentPath.value = prev
    void loadChildren(prev)
  }
}

function toggleSelect(path: string): void {
  const i = selected.value.indexOf(path)
  if (i >= 0) selected.value.splice(i, 1)
  else selected.value.push(path)
}

function isSelected(path: string): boolean {
  return selected.value.includes(path)
}

function removeSelected(path: string): void {
  const i = selected.value.indexOf(path)
  if (i >= 0) selected.value.splice(i, 1)
}

function confirm(): void {
  if (selected.value.length) emit('confirm', [...selected.value])
}

function close(): void {
  emit('cancel')
}

watch(
  () => props.open,
  (v) => {
    if (v) {
      selected.value = []
      currentPath.value = ''
      history.value = []
      // 全局权限已一次性授予，直接列举存储卷，不再查询/请求授权
      void loadRoots()
    }
  },
)
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="folder-picker" @click.self="close">
      <div class="folder-picker__panel" role="dialog" aria-modal="true">
        <header class="folder-picker__head">
          <h3>{{ t('android.folderPicker.title') }}</h3>
          <button type="button" class="folder-picker__x" :aria-label="t('common.close')" @click="close">
            <Icon name="x" :size="18" />
          </button>
        </header>

        <p class="folder-picker__hint">{{ t('android.folderPicker.hint') }}</p>

        <div class="folder-picker__body">
          <div v-if="error" class="folder-picker__error">{{ error }}</div>
          <div v-else-if="loading" class="folder-picker__loading">
            <Icon name="loader" :size="16" spin /> {{ t('android.folderPicker.loading') }}
          </div>

          <!-- 根目录（存储卷）列表 -->
          <template v-else-if="!currentPath">
            <p v-if="roots.length === 0" class="folder-picker__empty">
              {{ t('android.folderPicker.noRoots') }}
            </p>
            <ul class="folder-picker__list">
              <li v-for="root in roots" :key="root.path" class="folder-picker__row">
                <label class="folder-picker__check">
                  <input type="checkbox" :checked="isSelected(root.path)" @change="toggleSelect(root.path)" />
                </label>
                <button type="button" class="folder-picker__name" @click="enterRoot(root)">
                  <Icon name="disc" :size="16" />
                  <span class="folder-picker__name-text">
                    <strong>{{ root.name }}</strong>
                    <small>{{ root.path }}</small>
                  </span>
                </button>
                <span class="folder-picker__enter" @click="enterRoot(root)">
                  <Icon name="chevron-right" :size="16" />
                </span>
              </li>
            </ul>
          </template>

          <!-- 子目录浏览 -->
          <template v-else>
            <div class="folder-picker__crumb">
              <BaseButton variant="subtle" size="sm" @click="back">
                <Icon name="back" :size="14" /> {{ t('android.folderPicker.back') }}
              </BaseButton>
              <code class="folder-picker__crumb-path">{{ currentPath }}</code>
            </div>
            <ul class="folder-picker__list">
              <li v-for="child in children" :key="child.path" class="folder-picker__row">
                <label class="folder-picker__check">
                  <input type="checkbox" :checked="isSelected(child.path)" @change="toggleSelect(child.path)" />
                </label>
                <button
                  type="button"
                  class="folder-picker__name"
                  :disabled="!child.hasChildren"
                  @click="child.hasChildren && enterChild(child)"
                >
                  <Icon name="folder" :size="16" />
                  <span class="folder-picker__name-text"><strong>{{ child.name }}</strong></span>
                </button>
                <span v-if="child.hasChildren" class="folder-picker__enter" @click="enterChild(child)">
                  <Icon name="chevron-right" :size="16" />
                </span>
              </li>
            </ul>
          </template>
        </div>

        <!-- 已选目录 -->
        <div v-if="selected.length" class="folder-picker__selected">
          <span class="folder-picker__selected-label">
            {{ t('android.folderPicker.selected', { count: selected.length }) }}
          </span>
          <ul class="folder-picker__chips">
            <li v-for="path in selected" :key="path" class="folder-picker__chip">
              <code>{{ path }}</code>
              <button type="button" :aria-label="t('settings.removeDir')" @click="removeSelected(path)">
                <Icon name="x" :size="13" />
              </button>
            </li>
          </ul>
        </div>

        <footer class="folder-picker__foot">
          <span class="folder-picker__spacer" />
          <BaseButton variant="subtle" size="sm" @click="close">
            {{ t('android.folderPicker.cancel') }}
          </BaseButton>
          <BaseButton variant="primary" size="sm" :disabled="!selected.length" @click="confirm">
            {{ t('android.folderPicker.confirm') }}
          </BaseButton>
        </footer>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.folder-picker {
  position: fixed;
  inset: 0;
  /* 模态层：高于全屏接管与菜单，低于 Toast（提示不应被整屏选择器吞掉） */
  z-index: var(--z-modal, 610);
  display: flex;
  align-items: center;
  justify-content: center;
  background: rgba(0, 0, 0, 0.55);
  padding: 16px;
}
.folder-picker__panel {
  width: min(560px, 100%);
  max-height: 80vh;
  display: flex;
  flex-direction: column;
  background: var(--bg-elevated, #1e1e22);
  color: var(--text, #eee);
  border: 1px solid var(--border, #333);
  border-radius: 14px;
  overflow: hidden;
  box-shadow: 0 18px 60px rgba(0, 0, 0, 0.5);
}
.folder-picker__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 14px 16px;
  border-bottom: 1px solid var(--border, #333);
}
.folder-picker__head h3 {
  margin: 0;
  font-size: 15px;
}
.folder-picker__x {
  background: transparent;
  border: 0;
  color: var(--text-muted, #aaa);
  cursor: pointer;
}
.folder-picker__hint {
  margin: 0;
  padding: 10px 16px 0;
  font-size: 12px;
  color: var(--text-muted, #aaa);
  line-height: 1.5;
}
.folder-picker__body {
  flex: 1;
  overflow-y: auto;
  padding: 10px 16px;
}
.folder-picker__list {
  list-style: none;
  margin: 0;
  padding: 0;
}
.folder-picker__row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 6px;
  border-radius: 8px;
}
.folder-picker__row:hover {
  background: var(--bg-hover, #2a2a2f);
}
.folder-picker__check {
  display: flex;
  align-items: center;
}
.folder-picker__check input {
  width: 18px;
  height: 18px;
}
.folder-picker__name {
  flex: 1;
  display: flex;
  align-items: center;
  gap: 10px;
  background: transparent;
  border: 0;
  color: inherit;
  text-align: left;
  cursor: pointer;
  padding: 0;
}
.folder-picker__name:disabled {
  cursor: default;
  opacity: 0.65;
}
.folder-picker__name-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.folder-picker__name-text small {
  color: var(--text-muted, #999);
  font-size: 11px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.folder-picker__enter {
  color: var(--text-muted, #aaa);
  cursor: pointer;
  padding: 4px;
}
.folder-picker__crumb {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-bottom: 8px;
}
.folder-picker__crumb-path {
  font-size: 11px;
  color: var(--text-muted, #999);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.folder-picker__selected {
  border-top: 1px solid var(--border, #333);
  padding: 10px 16px;
}
.folder-picker__selected-label {
  font-size: 12px;
  color: var(--text-muted, #aaa);
}
.folder-picker__chips {
  list-style: none;
  margin: 8px 0 0;
  padding: 0;
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.folder-picker__chip {
  display: flex;
  align-items: center;
  gap: 6px;
  background: var(--bg-hover, #2a2a2f);
  border-radius: 999px;
  padding: 4px 6px 4px 10px;
  font-size: 11px;
}
.folder-picker__chip button {
  background: transparent;
  border: 0;
  color: var(--text-muted, #aaa);
  cursor: pointer;
}
.folder-picker__foot {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 12px 16px;
  border-top: 1px solid var(--border, #333);
}
.folder-picker__spacer {
  flex: 1;
}
.folder-picker__error {
  color: #ff7a7a;
  font-size: 12px;
}
.folder-picker__loading {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 12px;
  color: var(--text-muted, #aaa);
}
.folder-picker__empty {
  font-size: 12px;
  color: var(--text-muted, #aaa);
}
</style>
