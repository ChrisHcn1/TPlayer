<script setup lang="ts">
/**
 * 曲库尚未配置目录时的引导卡片。
 *
 * 触发条件：settings.libraryDirs 为空（首次使用 / 用户尚未添加任何音乐目录）。
 * 此时各曲库视图原本只会显示“空的”，但没有下一步动作，用户容易卡在空白页。
 * 这里给出明确的入口：
 *  - 全平台：跳转「设置 → 媒体库」手动添加目录；
 *  - Android（已一次性全局授权）：额外提供「使用系统 Music 目录」一键引导，
 *    直接用系统公共音乐目录建库，用户仍可在设置里改成任意目录。
 */
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'

import { useLibraryStore } from '../../stores/library'
import { useSettingsStore } from '../../stores/settings'
import { PLATFORM_CAPS, isAndroid } from '../../utils/platform'
import { importLocalDirs, listStorageRoots, syncLibraryTrees } from '../../services/androidLibrary'
import { libraryService } from '../../services/library'
import BaseButton from '../common/BaseButton.vue'
import Icon from '../common/Icon.vue'
import { t } from '../../i18n'

const router = useRouter()
const settingsStore = useSettingsStore()
const libraryStore = useLibraryStore()

const hasLibraryDirs = computed(() => settingsStore.libraryDirs.length > 0)
// 仅有「目录为空且曲库也为空」时才引导：升级 / 迁移后 config 丢失但 library.db
// 仍有曲目时，不应把已有曲库盖成「还没有添加曲库目录」的空态。
const showGuide = computed(() => !hasLibraryDirs.value && libraryStore.tracks.length === 0)
const showDefaultMusic = computed(
  () => PLATFORM_CAPS.safLibrary && isAndroid() && showGuide.value,
)

const working = ref(false)
const error = ref<string | null>(null)

function goToSettings(): void {
  void router.push('/settings/library')
}

/**
 * Android 一键建库：取主存储卷（非可移除）拼接 /Music 作为默认音乐目录。
 * 若设备音乐目录命名不同（如 Songs / 音乐），用户可改走「去设置」手动选择。
 */
async function useDefaultMusic(): Promise<void> {
  working.value = true
  error.value = null
  try {
    const roots = await listStorageRoots()
    const primary = roots.find((r) => !r.removable) ?? roots[0]
    if (!primary) throw new Error('no storage root')
    const musicDir = `${primary.path.replace(/[/\\]$/, '')}/Music`
    const imported = await importLocalDirs([musicDir])
    for (const root of imported) {
      if (!settingsStore.libraryDirs.includes(root.rootPath)) {
        await settingsStore.addLibraryDir(root.rootPath)
      }
    }
    // 校正原生已授权目录清单后再扫描，保证新加入的 Music 立即生效
    try {
      await syncLibraryTrees()
    } catch {
      // importLocalDirs 已入库，sync 失败不阻断扫描
    }
    await libraryService.scan(true)
  } catch {
    error.value = t('library.setup.defaultMusicFailed')
    // 默认目录不可用 / 用户拒绝：回退到设置页的目录选择流程，让用户自选
    goToSettings()
  } finally {
    working.value = false
  }
}
</script>

<template>
  <div v-if="showGuide" class="setup-guide">
    <Icon class="setup-guide__icon" name="folder-plus" :size="40" />
    <h2 class="setup-guide__title">{{ t('library.setup.title') }}</h2>
    <p class="setup-guide__desc">{{ t('library.setup.desc') }}</p>
    <div class="setup-guide__actions">
      <BaseButton variant="primary" size="md" @click="goToSettings">
        <Icon name="settings" :size="16" />
        {{ t('library.setup.goToSettings') }}
      </BaseButton>
      <BaseButton
        v-if="showDefaultMusic"
        variant="subtle"
        size="md"
        :disabled="working"
        @click="useDefaultMusic"
      >
        <Icon name="music-note" :size="16" spin v-if="working" />
        <Icon name="music-note" :size="16" v-else />
        {{ t('library.setup.useDefaultMusic') }}
      </BaseButton>
    </div>
    <p v-if="error" class="setup-guide__error" role="alert">{{ error }}</p>
  </div>
</template>

<style scoped>
.setup-guide {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  min-height: 320px;
  padding: var(--space-8) var(--space-4);
  color: var(--color-text-secondary);
  text-align: center;
}
.setup-guide__icon {
  color: var(--color-text-tertiary);
}
.setup-guide__title {
  margin: 0;
  font-size: var(--font-size-lg);
  color: var(--color-text-primary);
}
.setup-guide__desc {
  margin: 0;
  max-width: 420px;
  font-size: var(--font-size-sm);
  color: var(--color-text-tertiary);
  line-height: 1.6;
}
.setup-guide__actions {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-3);
  justify-content: center;
  margin-top: var(--space-3);
}
.setup-guide__error {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-danger, #ff7a7a);
}
</style>
