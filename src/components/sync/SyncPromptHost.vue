<script setup lang="ts">
/**
 * 同步弹窗宿主（续播提议 / 配对确认）：全局唯一，挂载于 App。
 *
 * 可读性取向（对应用户反馈「同步弹出窗更易读」）：
 *  - 续播提议把「谁在播」与「播的是哪首」拆成两行层级，曲名用正文字号、
 *    设备名用小字前缀，不再挤成一句「X 正在播放《Y》，是否从 3:12 继续？」；
 *  - 封面走 useCover(专辑 key)，本机没有该专辑时自动落确定性渐变首字母图，
 *    弹窗永远有一张可辨认的方形图，比纯文字快一拍读懂；
 *  - 进度用条形 + `已播 / 总时长`，一眼看出「接续」的位置而不是猜秒数；
 *  - 配对码分格大字并带字距，6 位数字逐位可比对，附「两端一致才确认」的说明。
 */
import { computed } from 'vue'

import { storeToRefs } from 'pinia'

import { useSyncPromptStore } from '../../stores/syncPrompt'
import { useCover } from '../../composables/useTrackCover'
import { formatMs, progressRatio } from '../../utils/format'
import { t } from '../../i18n'
import Modal from '../common/Modal.vue'
import BaseButton from '../common/BaseButton.vue'
import Icon from '../common/Icon.vue'

const syncPromptStore = useSyncPromptStore()
const { offer, pairing, busy } = storeToRefs(syncPromptStore)

/** 专辑封面 key 与 Rust `album_id_of` 一致：`album:<专辑名>:<主艺术家>` */
const albumCoverKey = computed(() => {
  const current = offer.value
  if (!current?.album) return null
  return `album:${current.album}:${current.artists[0] ?? ''}`
})
const { coverUrl } = useCover(() => albumCoverKey.value)

const progress = computed(() => {
  const current = offer.value
  if (!current) return 0
  return Math.round(progressRatio(current.positionMs, current.durationMs) * 100)
})

/** 对端播放模式 → 既有的 player.mode.* 文案 + 图标，避免另造一套词条 */
const MODE_KEYS: Record<string, { key: string; icon: string }> = {
  order: { key: 'player.modeOrder', icon: 'list-order' },
  'repeat-all': { key: 'player.modeRepeatAll', icon: 'repeat' },
  'repeat-one': { key: 'player.modeRepeatOne', icon: 'repeat-one' },
  shuffle: { key: 'player.modeShuffle', icon: 'shuffle' },
}
const playMode = computed(() => MODE_KEYS[offer.value?.playMode ?? ''] ?? null)

/** 配对码逐位渲染：字符串可能是 6 位数字，也容忍后端将来变长度 */
const sasDigits = computed(() => Array.from(pairing.value?.sas ?? ''))
</script>

<template>
  <!-- 续播提议 -->
  <Modal
    :open="offer !== null"
    :title="t('sync.resume.title')"
    size="md"
    :close-on-overlay="false"
    @close="syncPromptStore.dismissOffer()"
  >
    <div v-if="offer" class="sync-offer">
      <p class="sync-offer__peer">
        <Icon name="swap" :size="15" />
        <span>{{ t('sync.resume.playingOn', { peerName: offer.peerName }) }}</span>
      </p>

      <div class="sync-offer__track">
        <img
          v-if="coverUrl"
          class="sync-offer__cover"
          :src="coverUrl"
          alt=""
          draggable="false"
        />
        <span v-else class="sync-offer__cover sync-offer__cover--empty">
          <Icon name="disc" :size="28" />
        </span>
        <div class="sync-offer__meta">
          <p class="sync-offer__title">{{ offer.title }}</p>
          <p class="sync-offer__sub">
            <span v-if="offer.artists.length">{{ offer.artists.join(' / ') }}</span>
            <span v-if="offer.artists.length && offer.album"> · </span>
            <span v-if="offer.album">{{ offer.album }}</span>
          </p>
          <div class="sync-offer__progress" role="presentation">
            <span class="sync-offer__progress-fill" :style="{ width: `${progress}%` }" />
          </div>
          <p class="sync-offer__time">
            <span class="sync-offer__position">{{ formatMs(offer.positionMs) }}</span>
            <span class="sync-offer__divider">/</span>
            <span>{{ offer.durationMs > 0 ? formatMs(offer.durationMs) : '—' }}</span>
            <span v-if="playMode" class="sync-offer__mode">
              <Icon :name="playMode.icon" :size="13" />
              {{ t(playMode.key) }}
            </span>
          </p>
        </div>
      </div>

      <p v-if="offer.upcoming.length" class="sync-offer__hint">
        {{ t('sync.resume.upcomingCount', { count: offer.upcoming.length }) }}
      </p>
      <p class="sync-offer__note">{{ t('sync.resume.exclusiveNote') }}</p>
    </div>

    <template #footer>
      <BaseButton size="sm" variant="subtle" :disabled="busy" @click="syncPromptStore.dismissOffer()">
        {{ t('sync.resume.stay') }}
      </BaseButton>
      <BaseButton
        size="sm"
        variant="primary"
        :disabled="busy"
        data-autofocus
        @click="syncPromptStore.acceptOffer()"
      >
        {{ busy ? t('common.loading') : t('sync.resume.continue') }}
      </BaseButton>
    </template>
  </Modal>

  <!-- 配对请求 -->
  <Modal
    :open="pairing !== null"
    :title="t('sync.pairing.title', { name: pairing?.peerName ?? '' })"
    size="sm"
    :close-on-overlay="false"
    @close="syncPromptStore.cancelPairing()"
  >
    <div v-if="pairing" class="sync-pair">
      <p class="sync-pair__desc">
        {{ t('sync.pairing.desc', { name: pairing.peerName }) }}
      </p>
      <ul class="sync-pair__code" :aria-label="t('sync.pairing.codeLabel')">
        <li v-for="(digit, index) in sasDigits" :key="index" class="sync-pair__digit">
          {{ digit }}
        </li>
      </ul>
      <p class="sync-pair__hint">
        <Icon name="alert-triangle" :size="14" />
        <span>{{ t('sync.pairing.verifyHint') }}</span>
      </p>
    </div>

    <template #footer>
      <BaseButton
        size="sm"
        variant="subtle"
        :disabled="busy"
        data-autofocus
        @click="syncPromptStore.cancelPairing()"
      >
        {{ t('sync.pairing.cancel') }}
      </BaseButton>
      <BaseButton
        size="sm"
        variant="primary"
        :disabled="busy"
        @click="syncPromptStore.confirmPairing()"
      >
        {{ busy ? t('common.loading') : t('sync.pairing.confirm') }}
      </BaseButton>
    </template>
  </Modal>
</template>

<style scoped>
.sync-offer__peer,
.sync-offer__hint,
.sync-offer__note,
.sync-offer__sub,
.sync-pair__desc,
.sync-pair__hint {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.sync-offer__peer {
  color: var(--color-brand);
  font-weight: var(--font-weight-medium);
}

.sync-offer__track {
  display: flex;
  align-items: center;
  gap: var(--space-4);
  margin-top: var(--space-3);
}

.sync-offer__cover {
  flex: 0 0 auto;
  width: 84px;
  height: 84px;
  object-fit: cover;
  border-radius: var(--radius-md);
  box-shadow: var(--shadow-elevation-1);
}

.sync-offer__cover--empty {
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--color-text-tertiary);
  background-color: var(--color-cover-placeholder);
}

.sync-offer__meta {
  min-width: 0;
  flex: 1 1 auto;
}

.sync-offer__title {
  margin: 0;
  overflow: hidden;
  font-size: var(--font-size-lg);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.sync-offer__sub {
  margin-top: 2px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.sync-offer__progress {
  position: relative;
  height: 4px;
  margin-top: var(--space-3);
  overflow: hidden;
  background-color: var(--color-bg-hover);
  border-radius: var(--radius-full);
}

.sync-offer__progress-fill {
  position: absolute;
  inset: 0 auto 0 0;
  background-color: var(--color-brand);
  border-radius: inherit;
}

.sync-offer__time {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  margin: var(--space-2) 0 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}

.sync-offer__position {
  color: var(--color-brand);
  font-weight: var(--font-weight-medium);
}

.sync-offer__divider {
  color: var(--color-text-tertiary);
}

.sync-offer__mode {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  margin-left: auto;
  padding: 2px var(--space-2);
  color: var(--color-text-secondary);
  background-color: var(--color-bg-elevated);
  border-radius: var(--radius-full);
}

.sync-offer__hint,
.sync-offer__note {
  margin-top: var(--space-3);
}

.sync-offer__note {
  color: var(--color-text-tertiary);
}

.sync-pair {
  display: grid;
  gap: var(--space-3);
  justify-items: center;
  text-align: center;
}

.sync-pair__code {
  display: flex;
  gap: var(--space-2);
  margin: 0;
  padding: 0;
  list-style: none;
}

.sync-pair__digit {
  display: flex;
  align-items: center;
  justify-content: center;
  min-width: 40px;
  height: 52px;
  font-size: var(--font-size-2xl, 26px);
  font-weight: var(--font-weight-semibold);
  font-variant-numeric: tabular-nums;
  letter-spacing: 0.04em;
  color: var(--color-text-primary);
  background-color: var(--color-bg-elevated);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
}

.sync-pair__hint {
  color: var(--color-warning, var(--color-text-tertiary));
  text-align: left;
}
</style>
