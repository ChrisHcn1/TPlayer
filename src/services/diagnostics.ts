/**
 * 诊断报告导出：复用 shareCard 的 dialog.save + plugin-fs 写盘范式。
 * Web 预览降级为浏览器下载；Tauri 下由用户选择保存路径。
 */
import { isTauriRuntime } from './ipc'
import { t } from '../i18n'
import type { DiagnosticsReport } from '../features/diagnostics'

export interface ExportResult {
  ok: boolean
  cancelled?: boolean
  path?: string
}

function fileName(): string {
  const now = new Date()
  const stamp = `${now.getFullYear()}${String(now.getMonth() + 1).padStart(2, '0')}${String(
    now.getDate(),
  ).padStart(2, '0')}-${String(now.getHours()).padStart(2, '0')}${String(
    now.getMinutes(),
  ).padStart(2, '0')}`
  return `tplayer-diagnostics-${stamp}.txt`
}

/** 生成人类可读报告（也便于用户直接贴给开发者） */
export function formatDiagnostics(report: DiagnosticsReport): string {
  const { decoded, processing, output, library } = report
  const line = (key: string, value: string | number | boolean | null | undefined): string =>
    `${key}: ${value === null || value === undefined ? 'Unknown' : String(value)}`
  return [
    'TPlayer Next Diagnostics',
    `generatedAt: ${report.generatedAt}`,
    '',
    '[Decoded]',
    line('sampleRate', decoded.sampleRate ? `${decoded.sampleRate} Hz` : null),
    line('channels', decoded.channels),
    line('sampleFormat', decoded.sampleFormat),
    line('resampled', decoded.resampled),
    '',
    '[DSP]',
    line('eqEnabled', processing.eqEnabled),
    line('eqBypass', processing.eqBypass),
    line('limiterEnabled', processing.limiterEnabled),
    line('limiterReductionDb', processing.limiterReductionDb.toFixed(1)),
    line('clipping', processing.clipping),
    line('replaygainEnabled', processing.replaygainEnabled),
    line('crossfadeEnabled', processing.crossfadeEnabled),
    line('crossfadeDurationMs', processing.crossfadeDurationMs),
    line('crossfadeCurve', processing.crossfadeCurve),
    '',
    '[Output]',
    line('backend', output.backend),
    line('deviceName', output.deviceName),
    line('deviceSampleRate', output.deviceSampleRate ? `${output.deviceSampleRate} Hz` : null),
    line('deviceChannels', output.deviceChannels),
    line('deviceSampleFormat', output.deviceSampleFormat),
    line('requestedSampleFormat', output.requestedSampleFormat),
    line('sharedMixer', output.sharedMixer),
    line('bitPerfect', output.bitPerfect),
    '',
    '[Library]',
    line('trackCount', library.trackCount),
    line('sacdCacheVersion', library.sacdCacheVersion),
    '',
    '[Performance]',
    line('tier', report.performance?.tier ?? null),
    line('starvationCount', report.performance?.starvationCount ?? null),
    line('lastStarvationAgoMs', report.performance?.lastStarvationAgoMs ?? null),
    line('maxCallGapUs', report.performance?.maxCallGapUs ?? null),
    line('minRingLevel', report.performance?.minRingLevel ?? null),
  ].join('\n')
}

export async function exportDiagnostics(report: DiagnosticsReport): Promise<ExportResult> {
  const text = formatDiagnostics(report)
  if (!isTauriRuntime()) {
    const url = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }))
    const anchor = document.createElement('a')
    anchor.href = url
    anchor.download = fileName()
    document.body.appendChild(anchor)
    anchor.click()
    anchor.remove()
    URL.revokeObjectURL(url)
    return { ok: true }
  }
  try {
    const { save } = await import('@tauri-apps/plugin-dialog')
    const { writeTextFile } = await import('@tauri-apps/plugin-fs')
    const path = await save({
      defaultPath: fileName(),
      filters: [{ name: t('chain.txtFilter'), extensions: ['txt'] }],
    })
    if (!path) return { ok: false, cancelled: true }
    await writeTextFile(path, text)
    return { ok: true, path }
  } catch (cause) {
    return { ok: false, path: cause instanceof Error ? cause.message : String(cause) }
  }
}
