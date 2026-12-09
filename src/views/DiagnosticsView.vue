<script setup lang="ts">
/**
 * 崩溃与性能诊断页（设置 → 高级 → 诊断与基准）。
 *
 * 数据全部来自真实运行时：崩溃状态由曲库 `.run` 标记推断，日志直接枚举
 * `paths::log_dir()`，性能指标来自音频回调线程的原子计数。Web 预览没有
 * 音频引擎与本地日志，只显示说明，不编造任何数字。
 */
import { onMounted, onUnmounted, ref } from 'vue'

import BaseButton from '../components/common/BaseButton.vue'
import Icon from '../components/common/Icon.vue'
import { t } from '../i18n'
import {
  openDiagnosticsLogDir,
  readDiagnosticsLog,
  refreshHealth,
  resetPerformanceStats,
  useDiagnosticsState,
  type HealthReport,
} from '../features/diagnostics'
import { exportDiagnostics } from '../services/diagnostics'
import { isTauriRuntime, normalizeError } from '../services/ipc'
import { useToastStore } from '../stores/toast'
import { PLATFORM_CAPS } from '../utils/platform'

const isTauri = isTauriRuntime()
const toastStore = useToastStore()
const { report, refreshDiagnostics } = useDiagnosticsState()

const health = ref<HealthReport | null>(null)
const healthLoading = ref(false)
const preview = ref('')
const previewName = ref('')
const previewLoading = ref(false)
const errorText = ref('')
let timer: number | undefined

/** u64::MAX 的近似值：后端用它表示「从未发生 / 未记录」 */
const NEVER = 1e15

const TIER_KEYS: Record<string, string> = {
  critical: 'diagnostics.tierCritical',
  low: 'diagnostics.tierLow',
  medium: 'diagnostics.tierMedium',
  high: 'diagnostics.tierHigh',
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

function formatTime(ms: number): string {
  return ms > 0 ? new Date(ms).toLocaleString() : '-'
}

function formatCount(value: number | undefined): string {
  if (value === undefined || value === null) return '-'
  return value >= NEVER ? '—' : String(value)
}

function tierText(): string {
  const tier = report.value?.performance.tier
  return tier ? t(TIER_KEYS[tier] ?? 'diagnostics.tierUnknown') : '-'
}

async function loadHealth(): Promise<void> {
  healthLoading.value = true
  try {
    health.value = await refreshHealth()
    errorText.value = ''
    // 首次进入自动预览最新日志
    if (!previewName.value && health.value?.files.length) {
      await loadLog(health.value.files[0].name)
    }
  } catch (cause) {
    errorText.value = normalizeError(cause).message
  } finally {
    healthLoading.value = false
  }
}

async function loadLog(name: string): Promise<void> {
  previewName.value = name
  previewLoading.value = true
  try {
    preview.value = (await readDiagnosticsLog(name)) ?? ''
  } catch (cause) {
    preview.value = ''
    toastStore.error(t('diagnostics.logLoadFailed') + normalizeError(cause).message)
  } finally {
    previewLoading.value = false
  }
}

async function refreshAll(): Promise<void> {
  await Promise.all([loadHealth(), refreshDiagnostics()])
}

async function resetStats(): Promise<void> {
  try {
    await resetPerformanceStats()
    await refreshDiagnostics()
    toastStore.success(t('diagnostics.resetDone'))
  } catch (cause) {
    toastStore.error(normalizeError(cause).message)
  }
}

async function openLogDir(): Promise<void> {
  try {
    await openDiagnosticsLogDir()
  } catch (cause) {
    toastStore.error(t('diagnostics.openDirFailed') + normalizeError(cause).message)
  }
}

async function exportReport(): Promise<void> {
  if (!report.value) return
  const result = await exportDiagnostics(report.value)
  if (result.ok) toastStore.success(t('diagnostics.exportDone'))
  else if (!result.cancelled) toastStore.error(t('diagnostics.exportFailed') + (result.path ?? ''))
}

onMounted(() => {
  if (!isTauri) return
  void refreshAll()
  // 页签打开期间每 5 s 刷新一次；页面不可见时跳过，避免后台空转
  timer = window.setInterval(() => {
    if (document.visibilityState === 'visible') void refreshAll()
  }, 5000)
})

onUnmounted(() => {
  if (timer !== undefined) window.clearInterval(timer)
})
</script>

<template>
  <div class="diag">
    <section v-if="!isTauri" class="diag-card">
      <h2 class="diag-card__title">{{ t('diagnostics.title') }}</h2>
      <p class="diag-card__desc">{{ t('diagnostics.webEmpty') }}</p>
    </section>

    <template v-else>
      <!-- A. 崩溃与恢复 -->
      <section class="diag-card">
        <h2 class="diag-card__title">{{ t('diagnostics.crashTitle') }}</h2>
        <p class="diag-card__desc">{{ t('diagnostics.crashDesc') }}</p>

        <p
          v-if="health"
          class="diag-status"
          :class="health.crashedLastRun ? 'diag-status--warn' : 'diag-status--ok'"
        >
          <Icon :name="health.crashedLastRun ? 'alert-triangle' : 'check'" :size="16" />
          {{ health.crashedLastRun ? t('diagnostics.crashDetected') : t('diagnostics.crashClean') }}
        </p>
        <p v-else-if="healthLoading" class="diag-muted">{{ t('diagnostics.loading') }}</p>

        <p v-if="health?.libraryRestored" class="diag-note">
          {{ t('diagnostics.libraryRestored') }}
        </p>

        <div class="diag-row">
          <span class="diag-row__label">{{ t('diagnostics.logDir') }}</span>
          <code class="diag-row__path">{{ health?.logDir || '-' }}</code>
        </div>

        <table v-if="health?.files.length" class="diag-table">
          <thead>
            <tr>
              <th>{{ t('diagnostics.file') }}</th>
              <th>{{ t('diagnostics.size') }}</th>
              <th>{{ t('diagnostics.modified') }}</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="file in health.files"
              :key="file.name"
              class="diag-table__row"
              :class="{ 'diag-table__row--active': file.name === previewName }"
              @click="loadLog(file.name)"
            >
              <td class="u-tabular">{{ file.name }}</td>
              <td class="u-tabular">{{ formatBytes(file.sizeBytes) }}</td>
              <td class="u-tabular">{{ formatTime(file.modifiedMs) }}</td>
            </tr>
          </tbody>
        </table>
        <p v-else-if="!healthLoading" class="diag-muted">{{ t('diagnostics.noLogs') }}</p>

        <div class="diag-logbox">
          <p class="diag-logbox__head">
            <span>{{ t('diagnostics.recentLog') }}</span>
            <span v-if="previewName" class="u-tabular">{{ previewName }}</span>
          </p>
          <pre v-if="previewLoading" class="diag-log">{{ t('diagnostics.loading') }}</pre>
          <pre v-else-if="preview" class="diag-log">{{ preview }}</pre>
          <p v-else class="diag-muted diag-muted--inset">{{ t('diagnostics.noPreview') }}</p>
        </div>

        <p v-if="errorText" class="diag-note diag-note--error">{{ errorText }}</p>

        <div class="diag-actions">
          <BaseButton
            v-if="PLATFORM_CAPS.desktopLayout"
            variant="subtle"
            size="sm"
            @click="openLogDir"
          >
            <Icon name="folder-plus" :size="15" />
            {{ t('diagnostics.openDir') }}
          </BaseButton>
          <BaseButton variant="subtle" size="sm" :disabled="healthLoading" @click="refreshAll">
            <Icon name="refresh" :size="15" />
            {{ t('diagnostics.refresh') }}
          </BaseButton>
          <BaseButton variant="subtle" size="sm" :disabled="!report" @click="exportReport">
            <Icon name="download" :size="15" />
            {{ t('diagnostics.export') }}
          </BaseButton>
        </div>
        <p v-if="!PLATFORM_CAPS.desktopLayout" class="diag-muted">
          {{ t('diagnostics.onlyDesktop') }}
        </p>
      </section>

      <!-- B. 实时性能基准 -->
      <section class="diag-card">
        <h2 class="diag-card__title">{{ t('diagnostics.perfTitle') }}</h2>
        <p class="diag-card__desc">{{ t('diagnostics.perfDesc') }}</p>

        <dl v-if="report" class="diag-metrics">
          <div class="diag-metric">
            <dt>{{ t('diagnostics.tier') }}</dt>
            <dd>{{ tierText() }}</dd>
          </div>
          <div class="diag-metric">
            <dt>{{ t('diagnostics.starvation') }}</dt>
            <dd class="u-tabular">{{ formatCount(report.performance.starvationCount) }}</dd>
          </div>
          <div class="diag-metric">
            <dt>{{ t('diagnostics.lastStarvation') }}</dt>
            <dd class="u-tabular">
              {{
                report.performance.lastStarvationAgoMs >= NEVER
                  ? t('diagnostics.never')
                  : `${formatCount(report.performance.lastStarvationAgoMs)} ms`
              }}
            </dd>
          </div>
          <div class="diag-metric">
            <dt>{{ t('diagnostics.maxGap') }}</dt>
            <dd class="u-tabular">{{ formatCount(report.performance.maxCallGapUs) }} µs</dd>
          </div>
          <div class="diag-metric">
            <dt>{{ t('diagnostics.minRing') }}</dt>
            <dd class="u-tabular">{{ formatCount(report.performance.minRingLevel) }}</dd>
          </div>
          <div class="diag-metric">
            <dt>{{ t('diagnostics.learnedRules') }}</dt>
            <dd class="u-tabular">{{ formatCount(report.performance.learnedRules) }}</dd>
          </div>
        </dl>
        <p v-else class="diag-muted">{{ t('diagnostics.loading') }}</p>

        <p class="diag-note diag-note--quiet">{{ t('diagnostics.perfNote') }}</p>

        <div class="diag-actions">
          <BaseButton variant="subtle" size="sm" @click="resetStats">
            <Icon name="refresh" :size="15" />
            {{ t('diagnostics.reset') }}
          </BaseButton>
          <BaseButton variant="subtle" size="sm" @click="refreshAll">
            <Icon name="refresh" :size="15" />
            {{ t('diagnostics.refresh') }}
          </BaseButton>
        </div>
      </section>
    </template>
  </div>
</template>

<style scoped>
.diag {
  display: flex;
  flex-direction: column;
  gap: 16px;
}

.diag-card {
  padding: 18px 20px;
  border: 1px solid var(--border);
  border-radius: var(--radius, 12px);
  background: var(--bg-elev, var(--surface, transparent));
}

.diag-card__title {
  margin: 0 0 6px;
  font-size: 15px;
  font-weight: 600;
}

.diag-card__desc {
  margin: 0 0 12px;
  font-size: 12.5px;
  line-height: 1.6;
  color: var(--text-muted);
}

.diag-status {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 0 0 10px;
  font-size: 13px;
  font-weight: 500;
}

.diag-status--ok {
  color: var(--success, #22c55e);
}

.diag-status--warn {
  color: var(--warning, #f59e0b);
}

.diag-note {
  margin: 0 0 10px;
  padding: 8px 10px;
  border-radius: 8px;
  font-size: 12.5px;
  line-height: 1.6;
  background: color-mix(in srgb, var(--accent, #6366f1) 10%, transparent);
}

.diag-note--error {
  background: color-mix(in srgb, var(--danger, #ef4444) 12%, transparent);
  color: var(--danger, #ef4444);
}

.diag-note--quiet {
  color: var(--text-muted);
  background: color-mix(in srgb, var(--text-muted) 8%, transparent);
}

.diag-muted {
  margin: 0 0 10px;
  font-size: 12.5px;
  color: var(--text-muted);
}

.diag-muted--inset {
  padding: 14px;
}

.diag-row {
  display: flex;
  align-items: baseline;
  gap: 10px;
  margin: 0 0 12px;
  font-size: 12.5px;
}

.diag-row__label {
  flex: none;
  color: var(--text-muted);
}

.diag-row__path {
  min-width: 0;
  word-break: break-all;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}

.diag-table {
  width: 100%;
  margin: 0 0 12px;
  border-collapse: collapse;
  font-size: 12.5px;
}

.diag-table th {
  padding: 6px 8px;
  text-align: left;
  font-weight: 500;
  color: var(--text-muted);
  border-bottom: 1px solid var(--border);
}

.diag-table td {
  padding: 6px 8px;
  border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
}

.diag-table__row {
  cursor: pointer;
}

.diag-table__row:hover,
.diag-table__row--active {
  background: color-mix(in srgb, var(--accent, #6366f1) 8%, transparent);
}

.diag-logbox {
  margin: 0 0 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
}

.diag-logbox__head {
  display: flex;
  justify-content: space-between;
  gap: 10px;
  margin: 0;
  padding: 8px 12px;
  font-size: 12px;
  color: var(--text-muted);
  background: color-mix(in srgb, var(--text-muted) 6%, transparent);
}

.diag-log {
  max-height: 240px;
  margin: 0;
  padding: 12px;
  overflow: auto;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 11.5px;
  line-height: 1.55;
  white-space: pre-wrap;
  word-break: break-all;
}

.diag-metrics {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(180px, 1fr));
  gap: 10px;
  margin: 0 0 12px;
}

.diag-metric {
  padding: 10px 12px;
  border: 1px solid var(--border);
  border-radius: 8px;
}

.diag-metric dt {
  margin: 0 0 4px;
  font-size: 12px;
  color: var(--text-muted);
}

.diag-metric dd {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}

.diag-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
</style>
