<script setup lang="ts">
/**
 * 播放信号链可视化（纯展示，复用现有 store 数据，不触碰播放引擎）
 *
 * 链路：输入 → 解码 → DSP（EQ / 响度归一化 / 交叉淡化）→ 输出。
 * 数据来源均为前端已有状态：settings store、player snapshot、曲库模型、EQ 模块。
 * 响度详情里的增益/峰值来自曲库 replaygain 字段，与后端 gain_scale_for 用同一套换算。
 */
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { listen } from '@tauri-apps/api/event'
import { isTauriRuntime } from '../../services/ipc'
import { getOutputStatus, type OutputStatus } from '../../services/player'
import {
  analyzeTrackLoudness,
  getTrackLoudness,
  type TrackLoudness,
} from '../../services/library'

import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useSettingsStore } from '../../stores/settings'
import { useEqualizer, useEqualizerState } from '../../features/equalizer'
import { useDiagnosticsState } from '../../features/diagnostics'
import { exportDiagnostics } from '../../services/diagnostics'
import { qualityChainDescKey } from '../../services/audio-quality'
import {
  clipping as limiterClipping,
  config as limiterConfig,
  reductionDb as limiterReduction,
  useLimiter,
} from '../../features/limiter'
import { t } from '../../i18n'

/** 后端 replaygain.rs 的 TARGET_LUFS，增益以此换算 */
const TARGET_LUFS = -14

/** 只取需要的字段，Track 与 TrackInfo 均结构兼容 */
interface ChainTrack {
  format?: string | null
  sampleRate?: number | null
  bitDepth?: number | null
  channels?: number | null
  codec?: string | null
  codecProfile?: string | null
  isSacd?: boolean | null
  sacdDsdRate?: number | null
  replaygainDb?: number | null
  replaygainPeak?: number | null
}

const props = withDefaults(
  defineProps<{
    /** 覆盖当前曲目；未传时自动取播放器当前曲目 */
    track?: ChainTrack | null
    /** 是否展示曲目响度详情（曲目详情页用） */
    showLoudness?: boolean
    /** 紧凑模式（设置页内嵌用） */
    compact?: boolean
  }>(),
  { track: null, showLoudness: false, compact: false },
)

const playerStore = usePlayerStore()
const libraryStore = useLibraryStore()
const settingsStore = useSettingsStore()
const { snapshot } = storeToRefs(playerStore)
const { config: eqConfig } = useEqualizerState()

// 触发一次 EQ / 限制器配置加载（模块内有 loaded 守卫，重复调用无副作用）
useEqualizer()
useLimiter()

const { report: diagnostics, loading: diagnosticsLoading, refreshDiagnostics } =
  useDiagnosticsState()

/** 性能档位实时状态（后端每秒推送；Web 预览无引擎时留空） */
const livePerf = ref<{ tierLabel: string; starvations: number; bypassed: string[] }>({
  tierLabel: '',
  starvations: 0,
  bypassed: [],
})
let unlistenPerf: (() => void) | null = null

/** 后端实测输出链路状态（独占是否生效 / Bit-Perfect）。每 2s 刷新一次。 */
const outputStatus = ref<OutputStatus | null>(null)
let outputStatusTimer: ReturnType<typeof setInterval> | null = null

async function refreshOutputStatus(): Promise<void> {
  if (!isTauriRuntime()) return
  try {
    outputStatus.value = await getOutputStatus()
  } catch {
    // 状态展示为尽力而为，失败不打断播放
  }
}

onMounted(() => {
  void refreshDiagnostics()
  void refreshOutputStatus()
  if (isTauriRuntime()) {
    outputStatusTimer = setInterval(() => {
      void refreshOutputStatus()
    }, 2000)
    void listen<{ tier: string; label: string; starvations: number; bypassed: string[] }>(
      'performance-tier',
      (event) => {
        livePerf.value = {
          tierLabel: event.payload.label,
          starvations: event.payload.starvations,
          bypassed: event.payload.bypassed ?? [],
        }
      },
    ).then((stop) => {
      unlistenPerf = stop
    })
  }
})

/** 切歌后输出链路会重建，立即刷新一次，避免沿用上一曲的状态 */
watch(
  () => snapshot.value.trackId,
  () => {
    void refreshOutputStatus()
  },
)

onUnmounted(() => {
  unlistenPerf?.()
  if (outputStatusTimer) {
    clearInterval(outputStatusTimer)
    outputStatusTimer = null
  }
})

/** 性能档位配色：充裕/标准=ok，轻度=warn，严重=error */
const perfLevel = computed(() => {
  const tier = diagnostics.value?.performance?.tier
  if (tier === 'critical') return 'warn'
  if (tier === 'low') return 'warn'
  return 'ok'
})

/** 诊断状态色：与 ffaudio 的分级语义对齐，但我们诚实标注共享混音 */
function diagLevel(value: boolean | null | undefined): 'ok' | 'warn' | 'unknown' {
  if (value === null || value === undefined) return 'unknown'
  return value ? 'ok' : 'warn'
}

function onExportDiagnostics(): void {
  if (diagnostics.value) void exportDiagnostics(diagnostics.value)
}

const currentTrack = computed<ChainTrack | null>(() => {
  if (props.track) return props.track
  return libraryStore.getTrack(snapshot.value.trackId) ?? null
})

/**
 * 当前曲目实际走过的处理链摘要（SACD→DSF→PCM / 原生 DSD→PCM / 通用 PCM）。
 * 由 audio-quality 的同一判定函数产出，避免徽章与信号链对同一曲目说法不一致。
 */
const pathDescKey = computed(() => {
  const t0 = currentTrack.value
  if (!t0) return null
  return qualityChainDescKey({
    format: t0.format ?? '',
    bitrate: null,
    sampleRate: t0.sampleRate ?? null,
    isSacd: t0.isSacd ?? undefined,
    sacdDsdRate: t0.sacdDsdRate,
    codec: t0.codec,
    codecProfile: t0.codecProfile,
  })
})

const inputLabel = computed(() => {
  const track = currentTrack.value
  if (!track) return '—'
  if (track.isSacd) {
    const dsd = track.sacdDsdRate ? ` · DSD${Math.round(track.sacdDsdRate / 44100)}` : ''
    return `SACD ISO${dsd}`
  }
  return (track.codecProfile || track.codec || track.format || '—').toUpperCase()
})

const inputDetail = computed(() => {
  const track = currentTrack.value
  if (!track) return ''
  const parts: string[] = []
  if (track.sampleRate) parts.push(`${(track.sampleRate / 1000).toFixed(1)} kHz`)
  if (track.bitDepth) parts.push(`${track.bitDepth} bit`)
  if (track.channels) parts.push(track.channels === 2 ? '2.0' : `${track.channels}ch`)
  return parts.join(' · ')
})

const decodeLabel = computed(() =>
  currentTrack.value?.isSacd ? t('chain.sacdDecode') : t('chain.pcmDecode'),
)

const eqOn = computed(() => Boolean(eqConfig.value?.enabled))
const rgOn = computed(() => settingsStore.replaygain.enabled)
const fadeOn = computed(() => settingsStore.crossfade.enabled)
const crossfeedOn = computed(() => Boolean(eqConfig.value?.crossfeed?.enabled))
const limiterOn = computed(() => Boolean(limiterConfig.value?.enabled))

/** Bit-Perfect 判定：以后端实测输出链路为准（独占生效 + 全链路无 DSP + 无重采样）。 */
const bitPerfect = computed(() => outputStatus.value?.bitPerfect === true)
const bitPerfectReason = computed(() => {
  const backend = outputStatus.value
  if (backend && backend.reason) return backend.reason
  if (diagnostics.value?.decoded.resampled) return t('chain.bpResampled')
  if (eqOn.value) return t('chain.bpEq')
  if (rgOn.value && appliedGainDb.value !== null) return t('chain.bpRg')
  if (crossfeedOn.value) return t('chain.bpCrossfeed')
  if (limiterOn.value) return t('chain.bpLimiter')
  return t('chain.bpSharedMix')
})

/** 输出端标签：独占生效时显示独占，否则沿用"共享混音"的诚实标注 */
const outputStageLabel = computed(() =>
  outputStatus.value && outputStatus.value.activeMode !== 'shared'
    ? t('chain.exclusive')
    : t('chain.mix'),
)
const outputStageDetail = computed(() => {
  const status = outputStatus.value
  if (!status || status.sampleRate <= 0) return ''
  return `${(status.sampleRate / 1000).toFixed(1)} kHz · ${status.bitsPerSample} bit · ${status.channels} ch`
})

const gainDb = computed(() => currentTrack.value?.replaygainDb ?? null)
const peak = computed(() => currentTrack.value?.replaygainPeak ?? null)

/** 实测响度（LUFS / LRA·DR / 峰值）：首次进入详情视图时自动测量并缓存 */
const loudness = ref<TrackLoudness | null>(null)
const loudnessLoading = ref(false)

async function loadLoudness(trackId: string | null): Promise<void> {
  loudness.value = null
  if (!trackId || !isTauriRuntime()) return
  try {
    loudness.value = await getTrackLoudness(trackId)
  } catch {
    // 缓存读取失败按未分析处理
  }
  if (!loudness.value && props.showLoudness) {
    await measureLoudness(trackId)
  }
}

async function measureLoudness(trackId: string | null): Promise<void> {
  if (!trackId || loudnessLoading.value || !isTauriRuntime()) return
  loudnessLoading.value = true
  try {
    loudness.value = await analyzeTrackLoudness(trackId)
  } catch (cause) {
    console.error('[chain] 响度测量失败:', cause)
  } finally {
    loudnessLoading.value = false
  }
}

watch(
  () => snapshot.value.trackId,
  (id) => {
    void loadLoudness(id)
  },
  { immediate: true },
)

/** 与后端 engine.rs::gain_scale_for 相同的换算，展示实际生效的响度增益 */
const appliedGainDb = computed(() => {
  if (!rgOn.value || gainDb.value === null) return null
  const raw = Math.max(
    -24,
    Math.min(24, gainDb.value + (settingsStore.replaygain.targetLufs - TARGET_LUFS)),
  )
  let scale = Math.pow(10, raw / 20)
  if (peak.value !== null && peak.value > 0) scale = Math.min(scale, 1 / peak.value)
  scale = Math.max(0.05, Math.min(4, scale))
  return 20 * Math.log10(scale)
})

/** 由增益反推的分析响度：后端 gain_db = TARGET_LUFS - integrated */
const estimatedLufs = computed(() => {
  if (gainDb.value === null) return null
  return TARGET_LUFS - gainDb.value
})

const volumeLabel = computed(() => {
  if (snapshot.value.muted) return t('chain.muted')
  return `${Math.round(snapshot.value.volume * 100)}%`
})

function formatDb(value: number | null): string {
  if (value === null || !Number.isFinite(value)) return '—'
  return `${value > 0 ? '+' : ''}${value.toFixed(1)} dB`
}

function formatLufs(value: number | null): string {
  if (value === null || !Number.isFinite(value)) return '—'
  return `${value > 0 ? '+' : ''}${value.toFixed(1)} LUFS`
}
</script>

<template>
  <div class="signal-chain" :class="{ 'signal-chain--compact': compact }">
    <div v-if="pathDescKey && !compact" class="signal-chain__path" :title="t(pathDescKey)">
      <span class="signal-chain__path-badge">{{ t('chain.pathBadge') }}</span>
      <span class="signal-chain__path-text">{{ t(pathDescKey) }}</span>
    </div>

    <div class="signal-chain__bp" :class="bitPerfect ? 'is-ok' : 'is-warn'">
      <span class="signal-chain__bp-label">{{ t('chain.bitPerfect') }}</span>
      <span class="signal-chain__bp-value">
        {{ bitPerfect ? t('chain.yes') : t('chain.no') }}
      </span>
      <span class="signal-chain__bp-reason">{{ bitPerfectReason }}</span>
    </div>

    <div class="signal-chain__flow">
      <!-- 输入 -->
      <div class="signal-chain__stage">
        <span class="signal-chain__stage-name">{{ t('chain.input') }}</span>
        <strong class="signal-chain__stage-value" :title="inputLabel">{{ inputLabel }}</strong>
        <span v-if="inputDetail" class="signal-chain__stage-detail">{{ inputDetail }}</span>
      </div>

      <span class="signal-chain__arrow" aria-hidden="true">›</span>

      <!-- 解码 -->
      <div class="signal-chain__stage">
        <span class="signal-chain__stage-name">{{ t('chain.decode') }}</span>
        <strong class="signal-chain__stage-value">{{ decodeLabel }}</strong>
        <span class="signal-chain__stage-detail">ffmpeg → PCM</span>
      </div>

      <span class="signal-chain__arrow" aria-hidden="true">›</span>

      <!-- DSP -->
      <div class="signal-chain__stage signal-chain__stage--dsp">
        <span class="signal-chain__stage-name">{{ t('chain.dsp') }}</span>
        <div class="signal-chain__nodes">
          <span class="signal-chain__node" :class="eqOn ? 'is-on' : 'is-off'">
            {{ t('chain.eq') }} · {{ eqOn ? t('chain.on') : t('chain.off') }}
          </span>
          <span class="signal-chain__node" :class="rgOn ? 'is-on' : 'is-off'">
            {{ t('chain.loudness') }} · {{ rgOn ? t('chain.on') : t('chain.off') }}
          </span>
          <span class="signal-chain__node" :class="fadeOn ? 'is-on' : 'is-off'">
            {{ t('chain.fade') }} · {{ fadeOn ? t('chain.on') : t('chain.off') }}
          </span>
          <span
            class="signal-chain__node"
            :class="limiterConfig.enabled ? 'is-on' : 'is-off'"
            :title="t('dsp.reduction', { db: limiterReduction.toFixed(1) })"
          >
            {{ t('chain.limiter') }} ·
            {{ limiterConfig.enabled ? t('chain.on') : t('chain.off') }}
            <span v-if="limiterClipping" class="signal-chain__clip">{{ t('dsp.clipping') }}</span>
          </span>
        </div>
      </div>

      <span class="signal-chain__arrow" aria-hidden="true">›</span>

      <!-- 输出：诚实标注共享混音；实测设备名 / 采样格式来自诊断快照 -->
      <div class="signal-chain__stage">
        <span class="signal-chain__stage-name">{{ t('chain.output') }}</span>
        <strong class="signal-chain__stage-value">{{ outputStageLabel }}</strong>
        <span v-if="outputStageDetail" class="signal-chain__stage-detail">{{ outputStageDetail }}</span>
        <span class="signal-chain__stage-detail">{{ t('chain.volume') }} {{ volumeLabel }}</span>
        <span v-if="diagnostics?.output.deviceName" class="signal-chain__stage-detail" :title="diagnostics.output.deviceName">
          {{ diagnostics.output.deviceName }}
        </span>
        <span v-if="diagnostics?.output.deviceSampleRate" class="signal-chain__stage-detail">
          {{ (diagnostics.output.deviceSampleRate / 1000).toFixed(1) }} kHz ·
          {{ diagnostics.output.deviceSampleFormat || '—' }}
        </span>
      </div>
    </div>

    <details class="signal-chain__diag">
      <summary class="signal-chain__diag-summary">
        <span>{{ t('chain.diagnostics') }}</span>
        <span class="signal-chain__diag-actions">
          <button type="button" class="signal-chain__diag-btn" @click="refreshDiagnostics()">
            {{ t('chain.refresh') }}
          </button>
          <button
            type="button"
            class="signal-chain__diag-btn"
            :disabled="!diagnostics"
            @click="onExportDiagnostics"
          >
            {{ t('chain.export') }}
          </button>
        </span>
      </summary>
      <div v-if="diagnosticsLoading" class="signal-chain__diag-empty">{{ t('chain.loading') }}</div>
      <div v-else-if="!diagnostics" class="signal-chain__diag-empty">{{ t('chain.webOnly') }}</div>
      <div v-else class="signal-chain__diag-grid">
        <div class="signal-chain__diag-group">
          <h5>{{ t('chain.decoded') }}</h5>
          <p>
            <span :class="`is-${diagLevel(diagnostics.decoded.sampleRate > 0)}`">
              {{ diagnostics.decoded.sampleRate
                ? `${(diagnostics.decoded.sampleRate / 1000).toFixed(1)} kHz`
                : t('chain.unknown') }}
            </span>
            · {{ diagnostics.decoded.channels || '—' }} ch · {{ diagnostics.decoded.sampleFormat }}
          </p>
          <p :class="`is-${diagLevel(diagnostics.decoded.resampled)}`">
            {{ t('chain.resampled') }}:
            {{ diagnostics.decoded.resampled ? t('chain.yes') : t('chain.no') }}
          </p>
        </div>
        <div class="signal-chain__diag-group">
          <h5>{{ t('chain.processing') }}</h5>
          <p>
            {{ t('chain.eq') }}: {{ diagnostics.processing.eqBypass ? t('chain.bypassed') : t('chain.on') }}
            · {{ t('chain.limiter') }}:
            {{ diagnostics.processing.limiterEnabled ? t('chain.on') : t('chain.off') }}
          </p>
          <p :class="`is-${diagLevel(diagnostics.processing.clipping)}`">
            {{ t('dsp.reduction', { db: diagnostics.processing.limiterReductionDb.toFixed(1) }) }}
            · {{ diagnostics.processing.clipping ? t('dsp.clipping') : t('dsp.noClipping') }}
          </p>
        </div>
        <div class="signal-chain__diag-group">
          <h5>{{ t('chain.output') }}</h5>
          <p>{{ diagnostics.output.deviceName || t('chain.unknown') }}</p>
          <p :class="`is-${diagLevel(diagnostics.output.deviceSampleRate !== null)}`">
            {{ diagnostics.output.deviceSampleRate
              ? `${(diagnostics.output.deviceSampleRate / 1000).toFixed(1)} kHz`
              : t('chain.unknown') }}
            · {{ diagnostics.output.deviceSampleFormat || '—' }}
          </p>
          <p class="is-warn">{{ t('chain.sharedMix') }} · {{ t('chain.notBitPerfect') }}</p>
        </div>
        <div class="signal-chain__diag-group">
          <h5>{{ t('chain.performance') }}</h5>
          <p>
            <span :class="`is-${perfLevel}`">{{ livePerf.tierLabel || diagnostics.performance?.tierLabel || '—' }}</span>
            <span v-if="livePerf.starvations > 0"> · {{ t('chain.starvations') }}: {{ livePerf.starvations }}</span>
          </p>
          <p v-if="livePerf.bypassed.length > 0" class="is-warn">
            {{ t('chain.autoPaused') }}:
            {{
              livePerf.bypassed
                .map((f) => t(f === 'visualizer' ? 'perf.featureVisualizer' : 'perf.featureCrossfeed'))
                .join('、')
            }}
          </p>
          <p v-if="(diagnostics.performance?.maxCallGapUs ?? 0) > 0">
            {{ t('chain.maxGap') }}: {{ (diagnostics.performance!.maxCallGapUs / 1000).toFixed(1) }} ms
          </p>
          <p v-else>{{ t('chain.noStarvation') }}</p>
        </div>
        <div class="signal-chain__diag-group">
          <h5>{{ t('chain.library') }}</h5>
          <p>{{ t('chain.trackCount') }}: {{ diagnostics.library.trackCount }}</p>
          <p>SACD {{ t('chain.cacheVersion') }}: {{ diagnostics.library.sacdCacheVersion }}</p>
        </div>
      </div>
    </details>

    <div v-if="showLoudness" class="signal-chain__loudness">
      <div class="signal-chain__loudness-head">
        <h4 class="signal-chain__loudness-title">{{ t('chain.loudnessDetail') }}</h4>
        <button
          type="button"
          class="signal-chain__diag-btn"
          :disabled="loudnessLoading || !snapshot.trackId"
          @click="measureLoudness(snapshot.trackId)"
        >
          {{ loudnessLoading ? t('chain.analyzing') : t('chain.analyze') }}
        </button>
      </div>
      <dl class="signal-chain__grid">
        <div class="signal-chain__cell">
          <dt>{{ t('chain.measuredLufs') }}</dt>
          <dd class="u-tabular">
            {{ loudness ? formatLufs(loudness.lufs) : '—' }}
          </dd>
        </div>
        <div class="signal-chain__cell">
          <dt>{{ t('chain.dr') }}</dt>
          <dd class="u-tabular">
            {{ loudness ? `${loudness.lra.toFixed(1)} LU` : '—' }}
          </dd>
        </div>
        <div class="signal-chain__cell">
          <dt>{{ t('chain.measuredPeak') }}</dt>
          <dd class="u-tabular">
            {{
              loudness?.peakDb !== null && loudness?.peakDb !== undefined
                ? formatDb(loudness.peakDb)
                : peak !== null
                  ? peak.toFixed(4)
                  : '—'
            }}
          </dd>
        </div>
        <div v-if="gainDb !== null" class="signal-chain__cell">
          <dt>{{ t('chain.estimated') }}</dt>
          <dd class="u-tabular">{{ formatLufs(estimatedLufs) }}</dd>
        </div>
        <div v-if="gainDb !== null" class="signal-chain__cell">
          <dt>{{ t('chain.gain') }}</dt>
          <dd class="u-tabular">{{ formatDb(gainDb) }}</dd>
        </div>
        <div class="signal-chain__cell">
          <dt>{{ t('chain.target') }}</dt>
          <dd class="u-tabular">{{ settingsStore.replaygain.targetLufs }} LUFS</dd>
        </div>
      </dl>
      <p class="signal-chain__hint">{{ t('chain.loudnessHint') }}</p>
    </div>
  </div>
</template>

<style scoped>
.signal-chain {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}

.signal-chain__path {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  padding: var(--space-2);
  border: 1px solid var(--color-border-subtle);
  border-left: 3px solid var(--color-warning, #fbbf24);
  border-radius: var(--radius-sm);
  background-color: var(--color-bg-hover, rgba(255, 255, 255, 0.02));
  font-size: var(--font-size-xs);
}
.signal-chain__path-badge {
  flex: 0 0 auto;
  padding: 1px 6px;
  color: var(--color-warning, #fbbf24);
  border: 1px solid currentColor;
  border-radius: 999px;
  font-size: var(--font-size-2xs, 11px);
  white-space: nowrap;
}
.signal-chain__path-text {
  min-width: 0;
  overflow: hidden;
  color: var(--color-text-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.signal-chain__bp {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 10px;
  margin-bottom: 8px;
  border-radius: 6px;
  font-size: 12px;
  border: 1px solid var(--color-border-subtle);
}
.signal-chain__bp.is-ok {
  background: rgba(34, 197, 94, 0.12);
  border-color: #22c55e;
}
.signal-chain__bp.is-warn {
  background: rgba(234, 179, 8, 0.12);
  border-color: #eab308;
}
.signal-chain__bp-label {
  font-weight: 600;
}
.signal-chain__bp-value {
  font-weight: 700;
}
.signal-chain__bp-reason {
  opacity: 0.75;
  margin-left: auto;
}

.signal-chain__flow {
  display: flex;
  align-items: stretch;
  gap: var(--space-1);
}

.signal-chain__stage {
  flex: 1 1 0;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: var(--space-2);
  border-radius: var(--radius-sm);
  background-color: var(--color-bg-hover, rgba(255, 255, 255, 0.02));
}

.signal-chain__stage--dsp {
  flex: 1.6 1 0;
}

.signal-chain__stage-name {
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.signal-chain__stage-value {
  overflow: hidden;
  font-size: var(--font-size-xs);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.signal-chain__stage-detail {
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
}

.signal-chain__arrow {
  align-self: center;
  flex: 0 0 auto;
  font-size: 18px;
  color: var(--color-text-disabled);
}

.signal-chain__nodes {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
}

.signal-chain__node {
  padding: 2px 6px;
  border-radius: var(--radius-xs, 4px);
  font-size: var(--font-size-2xs, 11px);
  white-space: nowrap;
}

.signal-chain__node.is-on {
  color: var(--color-success, #4ade80);
  background-color: rgba(74, 222, 128, 0.1);
}

.signal-chain__node.is-off {
  color: var(--color-text-disabled);
  background-color: var(--color-bg-active, rgba(255, 255, 255, 0.04));
}

.signal-chain__clip {
  margin-left: 4px;
  padding: 0 4px;
  color: var(--color-danger, #ef4444);
  border: 1px solid currentColor;
  border-radius: 999px;
}

.signal-chain__loudness {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  padding: var(--space-2);
  border-radius: var(--radius-sm);
  background-color: var(--color-bg-hover, rgba(255, 255, 255, 0.02));
}

.signal-chain__loudness-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
}

.signal-chain__loudness-title {
  margin: 0;
  font-size: var(--font-size-2xs, 11px);
  font-weight: var(--font-weight-medium);
  color: var(--color-text-tertiary);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.signal-chain__loudness-empty {
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}

.signal-chain__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(90px, 1fr));
  gap: var(--space-2);
  margin: 0;
}

.signal-chain__cell {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.signal-chain__cell dt {
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-text-tertiary);
  line-height: 1;
}

.signal-chain__cell dd {
  margin: 0;
  font-size: var(--font-size-xs);
  color: var(--color-text-primary);
}

.signal-chain__hint {
  margin: 0;
  font-size: var(--font-size-2xs, 11px);
  line-height: var(--line-height-sm, 1.6);
  color: var(--color-text-disabled);
}

/* 紧凑模式：缩小字号与间距，适配设置页卡片 */
.signal-chain--compact .signal-chain__stage {
  padding: var(--space-1) var(--space-2);
}

.signal-chain--compact .signal-chain__arrow {
  font-size: 14px;
}

@media (max-width: 640px) {
  .signal-chain__flow {
    flex-direction: column;
  }

  .signal-chain__arrow {
    align-self: flex-start;
    transform: rotate(90deg);
  }
}

/* 实测诊断区 */
.signal-chain__diag {
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-sm);
  background-color: var(--color-bg-hover, rgba(255, 255, 255, 0.02));
}
.signal-chain__diag-summary {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
  padding: var(--space-2);
  font-size: var(--font-size-sm);
  color: var(--color-text-secondary);
  cursor: pointer;
}
.signal-chain__diag-actions {
  display: inline-flex;
  gap: var(--space-2);
}
.signal-chain__diag-btn {
  padding: 2px 8px;
  font-size: var(--font-size-2xs, 11px);
  color: var(--color-brand);
  background: transparent;
  border: 1px solid var(--color-border-subtle);
  border-radius: var(--radius-xs, 4px);
  cursor: pointer;
}
.signal-chain__diag-btn:disabled {
  opacity: 0.45;
  cursor: default;
}
.signal-chain__diag-empty {
  padding: var(--space-2);
  font-size: var(--font-size-xs);
  color: var(--color-text-tertiary);
}
.signal-chain__diag-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
  gap: var(--space-2);
  padding: 0 var(--space-2) var(--space-2);
}
.signal-chain__diag-group {
  min-width: 0;
}
.signal-chain__diag-group h5 {
  margin: 0 0 4px;
  font-size: var(--font-size-2xs, 11px);
  font-weight: var(--font-weight-semibold);
  color: var(--color-text-primary);
}
.signal-chain__diag-group p {
  margin: 0;
  font-size: var(--font-size-2xs, 11px);
  line-height: 1.6;
  color: var(--color-text-tertiary);
}
.signal-chain__diag-group p.is-ok {
  color: var(--color-success, #4ade80);
}
.signal-chain__diag-group p.is-warn {
  color: var(--color-warning, #fbbf24);
}
.signal-chain__diag-group p.is-unknown {
  color: var(--color-text-disabled);
}
</style>
