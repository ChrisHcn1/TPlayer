<script setup lang="ts">
/**
 * 标签编辑对话框：单选/多选曲目，勾选要编辑的字段并填写新值。
 * 仅写曲库数据库（不写音频文件标签），重扫时由 track_overrides 保护编辑值。
 * 虚拟轨（CUE/SACD）由调用方过滤，本组件也会拒绝提交。
 * 所有用户可见文案走 i18n（tagEditor.*）。
 */
import { computed, ref, watch } from 'vue'
import Modal from '../common/Modal.vue'
import BaseButton from '../common/BaseButton.vue'
import { t } from '../../i18n'
import { useLibraryStore } from '../../stores/library'
import { useToastStore } from '../../stores/toast'
import { onlineMetadataService, type OnlineCandidate } from '../../services/onlineMetadata'
import { isFeatureEnabled } from '../../lab/mount'
import type { TagField, TagPatch, Track } from '../../types'

interface Props {
  open: boolean
  tracks: Track[]
}
const props = defineProps<Props>()
const emit = defineEmits<{ (e: 'close'): void; (e: 'saved'): void }>()

const libraryStore = useLibraryStore()
const toast = useToastStore()
const saving = ref(false)

const FIELDS: TagField[] = [
  'title',
  'artists',
  'album',
  'genre',
  'composer',
  'discNumber',
  'trackNumber',
  'year',
]
const selected = ref<TagField[]>([])
const title = ref('')
const artists = ref('')
const album = ref('')
const genre = ref('')
const composer = ref('')
const discNumber = ref('')
const trackNumber = ref('')
const year = ref('')

const editableTracks = computed(() =>
  props.tracks.filter((track) => !track.isCue && !track.isSacd),
)
const virtualCount = computed(() => props.tracks.length - editableTracks.value.length)
const hasSelection = computed(() => selected.value.length > 0)

/** 多选时，字段值只有全部曲目一致才预填，否则留空表示「不保留原值」 */
function commonValue(get: (track: Track) => string): string {
  const tracks = editableTracks.value
  if (tracks.length === 0) return ''
  const first = get(tracks[0])
  return tracks.every((track) => get(track) === first) ? first : ''
}

watch(
  () => props.open,
  (open) => {
    if (!open) return
    selected.value = []
    title.value = commonValue((track) => track.title)
    artists.value = commonValue((track) => track.artists.join(', '))
    album.value = commonValue((track) => track.album)
    genre.value = commonValue((track) => track.genre ?? '')
    composer.value = commonValue((track) => track.composer ?? '')
    discNumber.value = commonValue((track) => track.discNumber?.toString() ?? '')
    trackNumber.value = commonValue((track) => track.trackNumber?.toString() ?? '')
    year.value = commonValue((track) => track.year?.toString() ?? '')
  },
  { immediate: true },
)

/* ---- 在线补全（MusicBrainz + Cover Art Archive，仅单曲可用） ---- */
const onlineCandidates = ref<OnlineCandidate[]>([])
const onlineLoading = ref(false)
const onlineSearched = ref(false)
const onlineError = ref('')
const applyingCandidateId = ref<string | null>(null)
const includeCover = ref(true)

const singleTrack = computed(() =>
  editableTracks.value.length === 1 ? editableTracks.value[0] : null,
)
/** 与扫描期补全、歌词边车回填共用同一个「元数据补全」开关 */
const metadataEnabled = computed(() => isFeatureEnabled('enhanced-metadata'))

async function searchOnline(): Promise<void> {
  const track = singleTrack.value
  if (!track || onlineLoading.value) return
  onlineLoading.value = true
  onlineError.value = ''
  onlineCandidates.value = []
  onlineSearched.value = false
  try {
    onlineCandidates.value = await onlineMetadataService.search(track.id)
  } catch (cause) {
    const msg = cause instanceof Error
      ? cause.message
      : (typeof cause === 'string' ? cause : JSON.stringify(cause))
    onlineError.value = t('onlineMeta.failed') + msg
  } finally {
    onlineLoading.value = false
    onlineSearched.value = true
  }
}

/** 应用候选：字段写回音频标签（虚拟轨只写曲库），可选嵌入封面 */
async function applyCandidate(candidate: OnlineCandidate): Promise<void> {
  const track = singleTrack.value
  if (!track || applyingCandidateId.value) return
  applyingCandidateId.value = candidate.id
  try {
    const result = await onlineMetadataService.apply(
      track.id,
      {
        title: candidate.title || null,
        artists: candidate.artists.length > 0 ? candidate.artists : null,
        album: candidate.album,
        year: candidate.year,
        genre: candidate.genres[0] ?? null,
      },
      includeCover.value ? candidate.coverUrl : null,
    )
    if (result.coverSaved) {
      toast.success(t('onlineMeta.applyDoneWithCover'))
    } else if (includeCover.value && candidate.coverUrl) {
      toast.warning(t('onlineMeta.coverNotSaved'))
    } else {
      toast.success(t('onlineMeta.applyDone'))
    }
    emit('saved')
    emit('close')
  } catch (cause) {
    const msg = cause instanceof Error
      ? cause.message
      : (typeof cause === 'string' ? cause : JSON.stringify(cause))
    toast.error(t('onlineMeta.failed') + msg)
  } finally {
    applyingCandidateId.value = null
  }
}

function toggleField(field: TagField): void {
  const index = selected.value.indexOf(field)
  if (index >= 0) selected.value.splice(index, 1)
  else selected.value.push(field)
}

function parseNumber(raw: string): number | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const value = Number(trimmed)
  return Number.isFinite(value) ? Math.max(0, Math.floor(value)) : null
}

function buildPatch(): TagPatch {
  const patch: TagPatch = {}
  for (const field of selected.value) {
    switch (field) {
      case 'title':
        patch.title = title.value.trim() || null
        break
      case 'artists':
        patch.artists = artists.value
          .split(/[,;]/)
          .map((value) => value.trim())
          .filter(Boolean)
        break
      case 'album':
        patch.album = album.value.trim() || null
        break
      case 'genre':
        patch.genre = genre.value.trim() || null
        break
      case 'composer':
        patch.composer = composer.value.trim() || null
        break
      case 'discNumber':
        patch.discNumber = parseNumber(discNumber.value)
        break
      case 'trackNumber':
        patch.trackNumber = parseNumber(trackNumber.value)
        break
      case 'year':
        patch.year = parseNumber(year.value)
        break
    }
  }
  return patch
}

async function save(): Promise<void> {
  if (!hasSelection.value || editableTracks.value.length === 0 || saving.value) return
  saving.value = true
  try {
    const fields = [...selected.value]
    await libraryStore.updateTags(
      editableTracks.value.map((track) => track.id),
      buildPatch(),
      fields,
    )
    const outcomes = libraryStore.lastTagOutcomes
    const tagCount = outcomes.filter((o) => o.target === 'tag').length
    const fallbackCount = outcomes.length - tagCount
    if (fallbackCount === 0) {
      toast.success(t('tagEditor.savedToFile'))
    } else if (tagCount === 0) {
      toast.success(t('tagEditor.savedToDbOnly'))
    } else {
      toast.success(t('tagEditor.savedMixed', { file: tagCount, db: fallbackCount }))
    }
    emit('saved')
    emit('close')
  } catch (cause) {
    toast.error(t('tagEditor.saveFailed'))
    console.error('标签编辑失败', cause)
  } finally {
    saving.value = false
  }
}

async function restore(): Promise<void> {
  if (!hasSelection.value || editableTracks.value.length === 0 || saving.value) return
  saving.value = true
  try {
    await libraryStore.resetTags(
      editableTracks.value.map((track) => track.id),
      [...selected.value],
    )
    toast.success(t('tagEditor.restored'))
    emit('saved')
    emit('close')
  } catch (cause) {
    toast.error(t('tagEditor.restoreFailed'))
    console.error('恢复文件标签失败', cause)
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Modal :open="open" :title="t('tagEditor.title')" size="md" @close="emit('close')">
    <div class="tag-editor">
      <p class="tag-editor__hint">{{ t('tagEditor.hint') }}</p>
      <p v-if="virtualCount > 0" class="tag-editor__warning">
        {{ t('tagEditor.virtualSkipped', { count: virtualCount }) }}
      </p>

      <!-- 元数据补全的在线部分：与实验室同一个开关，单曲且开启时才显示；点击才联网 -->
      <div v-if="singleTrack && metadataEnabled" class="tag-editor__online">
        <div class="tag-editor__online-head">
          <span class="tag-editor__online-title">{{ t('lab.feature.enhancedMetadata.name') }}</span>
          <BaseButton variant="subtle" size="sm" :disabled="onlineLoading" @click="searchOnline">
            {{ onlineLoading ? t('onlineMeta.searching') : t('onlineMeta.search') }}
          </BaseButton>
        </div>
        <p class="tag-editor__hint">{{ t('onlineMeta.desc') }}</p>
        <label class="tag-editor__cover">
          <input v-model="includeCover" type="checkbox" />
          <span>{{ t('onlineMeta.withCover') }}</span>
        </label>

        <p v-if="onlineError" class="tag-editor__warning">{{ onlineError }}</p>
        <p v-else-if="onlineSearched && onlineCandidates.length === 0" class="tag-editor__hint">
          {{ t('onlineMeta.empty') }}
        </p>

        <ul v-if="onlineCandidates.length" class="tag-editor__candidates">
          <li v-for="candidate in onlineCandidates" :key="candidate.id" class="tag-editor__candidate">
            <div class="tag-editor__candidate-main">
              <span class="tag-editor__candidate-title">{{ candidate.title }}</span>
              <span class="tag-editor__candidate-meta">
                {{ candidate.artists.join(' / ') }}
                <template v-if="candidate.album"> · {{ candidate.album }}</template>
                <template v-if="candidate.year"> · {{ candidate.year }}</template>
                <template v-if="candidate.label"> · {{ candidate.label }}</template>
              </span>
              <span v-if="candidate.genres.length" class="tag-editor__candidate-meta">
                {{ t('onlineMeta.genres') }}：{{ candidate.genres.slice(0, 4).join(' / ') }}
              </span>
            </div>
            <BaseButton
              variant="subtle"
              size="sm"
              :disabled="applyingCandidateId !== null"
              @click="applyCandidate(candidate)"
            >
              {{ applyingCandidateId === candidate.id ? t('onlineMeta.applying') : t('onlineMeta.apply') }}
            </BaseButton>
          </li>
        </ul>
        <p class="tag-editor__hint">{{ t('onlineMeta.sourceNote') }}</p>
      </div>

      <div class="tag-editor__fields">
        <label
          v-for="field in FIELDS"
          :key="field"
          class="tag-editor__field"
          :class="{ 'tag-editor__field--active': selected.includes(field) }"
        >
          <input
            type="checkbox"
            :checked="selected.includes(field)"
            @change="toggleField(field)"
          />
          <span class="tag-editor__label">{{ t(`tagEditor.field_${field}`) }}</span>
          <input
            v-if="field === 'artists'"
            v-model="artists"
            class="tag-editor__value"
            type="text"
            :disabled="!selected.includes(field)"
            :placeholder="t('tagEditor.artistsPlaceholder')"
          />
          <input
            v-else-if="field === 'discNumber'"
            v-model="discNumber"
            class="tag-editor__value tag-editor__value--num"
            type="number"
            min="0"
            :disabled="!selected.includes(field)"
          />
          <input
            v-else-if="field === 'trackNumber'"
            v-model="trackNumber"
            class="tag-editor__value tag-editor__value--num"
            type="number"
            min="0"
            :disabled="!selected.includes(field)"
          />
          <input
            v-else-if="field === 'year'"
            v-model="year"
            class="tag-editor__value tag-editor__value--num"
            type="number"
            min="0"
            :disabled="!selected.includes(field)"
          />
          <input
            v-else-if="field === 'title'"
            v-model="title"
            class="tag-editor__value"
            type="text"
            :disabled="!selected.includes(field)"
          />
          <input
            v-else-if="field === 'album'"
            v-model="album"
            class="tag-editor__value"
            type="text"
            :disabled="!selected.includes(field)"
          />
          <input
            v-else-if="field === 'genre'"
            v-model="genre"
            class="tag-editor__value"
            type="text"
            :disabled="!selected.includes(field)"
          />
          <input
            v-else
            v-model="composer"
            class="tag-editor__value"
            type="text"
            :disabled="!selected.includes(field)"
          />
        </label>
      </div>

      <div class="tag-editor__actions">
        <BaseButton variant="ghost" size="sm" @click="emit('close')">{{ t('common.cancel') }}</BaseButton>
        <BaseButton
          variant="ghost"
          size="sm"
          :disabled="!hasSelection || editableTracks.length === 0 || saving"
          @click="restore"
        >
          {{ t('tagEditor.restore') }}
        </BaseButton>
        <BaseButton
          variant="primary"
          size="sm"
          :disabled="!hasSelection || editableTracks.length === 0 || saving"
          @click="save"
        >
          {{ t('common.save') }}
        </BaseButton>
      </div>
    </div>
  </Modal>
</template>

<style scoped>
.tag-editor {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}
.tag-editor__hint,
.tag-editor__warning {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-muted);
}
.tag-editor__warning {
  color: var(--color-warning, #e0a800);
}
.tag-editor__online {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  padding: var(--space-3);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  background: var(--color-bg-elevated);
}
.tag-editor__online-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
}
.tag-editor__online-title {
  font-size: var(--font-size-sm);
  font-weight: 600;
  color: var(--color-text-primary);
}
.tag-editor__cover {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-secondary);
}
.tag-editor__candidates {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  max-height: 220px;
  margin: 0;
  padding: 0;
  overflow-y: auto;
  list-style: none;
}
.tag-editor__candidate {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
  padding: var(--space-2);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
}
.tag-editor__candidate-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.tag-editor__candidate-title {
  font-size: var(--font-size-sm);
  font-weight: 500;
  color: var(--color-text-primary);
}
.tag-editor__candidate-meta {
  font-size: var(--font-size-xs);
  color: var(--color-text-muted);
  word-break: break-word;
}
.tag-editor__fields {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  max-height: 50vh;
  overflow-y: auto;
}
.tag-editor__field {
  display: grid;
  grid-template-columns: auto 90px 1fr;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
}
.tag-editor__field--active {
  color: var(--color-text-primary);
}
.tag-editor__label {
  white-space: nowrap;
}
.tag-editor__value {
  width: 100%;
  padding: var(--space-1) var(--space-2);
  color: var(--color-text-primary);
  background: var(--color-bg-elevated);
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs);
}
.tag-editor__value:disabled {
  opacity: 0.45;
}
.tag-editor__value--num {
  max-width: 120px;
}
.tag-editor__actions {
  display: flex;
  justify-content: flex-end;
  gap: var(--space-2);
}
</style>
