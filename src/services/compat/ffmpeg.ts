/**
 * L2 极端兜底：FFmpeg.wasm 懒加载转码。
 *
 * 设计约束：
 *  - 仅在远程开关 `ffmpegWasmEnabled=true` 且 L1 无法处理时才调用；
 *  - core 文件位于 `dist/ffmpeg/`（由 public/ffmpeg 原样复制），并由 Tauri
 *    `generate_context!()` 编译期嵌进 native 库，经内嵌资源服务按 URL 提供；
 *  - **URL 必须按 Worker 脚本位置派生**：Worker 打包在 `dist/assets/`，
 *    相对路径 `./ffmpeg/...` 会解析成 `assets/ffmpeg/...`（404），资源实际在
 *    dist 根。用 `new URL('../ffmpeg/...', self.location.href)` 取绝对路径；
 *  - 不用 `@ffmpeg/util` 的 toBlobURL：它不检查 response.ok，404 页面会被
 *    当成 core 加载，表现为「正在后台准备」后永久无结果；
 *  - FFmpeg 内部 worker 经 classWorkerURL 显式传入（?worker&url 打包）；
 *  - CSP 需允许 script-src / worker-src / connect-src 的 blob: 与 'wasm-unsafe-eval'。
 */
import { FFmpeg } from '@ffmpeg/ffmpeg'
// 用 ?worker&url 让 Vite 打包并返回真实 URL，经 classWorkerURL 显式传入
import classWorkerUrl from '@ffmpeg/ffmpeg/worker?worker&url'

let ffmpegInstance: FFmpeg | null = null
let loadingPromise: Promise<FFmpeg> | null = null

function withTimeout<T>(p: Promise<T>, ms: number, tag: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined
  return Promise.race([
    p,
    new Promise<T>((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${tag} 超时（${ms}ms）`)), ms)
    }),
  ]).finally(() => {
    if (timer !== undefined) clearTimeout(timer)
  })
}

/** Worker 脚本在 assets/、资源在 dist 根：按脚本位置求绝对 URL，旧相对路径留作回退 */
function coreUrls(): { core: string[]; wasm: string[] } {
  const here =
    typeof self !== 'undefined' && self.location ? self.location.href : import.meta.url
  const root = new URL('../', here)
  return {
    core: [
      new URL('ffmpeg/ffmpeg-core.js', root).href,
      new URL('ffmpeg/ffmpeg-core.js', here).href,
    ],
    wasm: [
      new URL('ffmpeg/ffmpeg-core.wasm', root).href,
      new URL('ffmpeg/ffmpeg-core.wasm', here).href,
    ],
  }
}

/**
 * 带校验地把资源取成 blob: URL。逐个候选 URL 尝试；必须 HTTP 成功且字节数合理，
 * 否则视为加载失败，绝不把 404 页面伪装成 core。fetch 带独立超时，
 * 避免 30MB 内嵌资源请求挂起时预热永不回执。
 */
async function verifiedBlobUrl(
  urls: string[],
  mime: string,
  minBytes: number,
): Promise<string> {
  let lastError: unknown = null
  for (const url of urls) {
    const controller = new AbortController()
    const timer = setTimeout(() => controller.abort(), 30_000)
    try {
      const res = await fetch(url, { signal: controller.signal })
      if (!res.ok) throw new Error(`HTTP ${res.status}`)
      const buf = await res.arrayBuffer()
      if (buf.byteLength < minBytes) throw new Error(`资源过小 (${buf.byteLength}B)`)
      return URL.createObjectURL(new Blob([buf], { type: mime }))
    } catch (err) {
      lastError = err
    } finally {
      clearTimeout(timer)
    }
  }
  throw lastError ?? new Error('FFmpeg core 资源不可用')
}

/**
 * 预加载 FFmpeg core（仅加载，不解码具体文件）。
 * 返回是否真的就绪：worker 预热回执必须据此回报，否则「稍后自动播放」会永远等不到。
 */
export async function preloadFfmpeg(): Promise<boolean> {
  try {
    await loadFfmpeg()
    return true
  } catch {
    return false
  }
}

/** 初始化 FFmpeg 实例（并发安全：多次调用复用同一加载 Promise） */
function loadFfmpeg(): Promise<FFmpeg> {
  if (ffmpegInstance) return Promise.resolve(ffmpegInstance)
  if (loadingPromise) return loadingPromise

  loadingPromise = (async () => {
    const { core, wasm } = coreUrls()
    const ff = new FFmpeg()
    ff.on('progress', () => {})
    // 整个加载（含两次资源 fetch）统一纳入超时，避免请求挂起时状态机无回执。
    await withTimeout(
      (async () => {
        const coreURL = await verifiedBlobUrl(core, 'text/javascript', 1_000)
        const wasmURL = await verifiedBlobUrl(wasm, 'application/wasm', 1_000_000)
        await ff.load({ coreURL, wasmURL, classWorkerURL: classWorkerUrl })
      })(),
      90_000,
      'ffmpeg core load',
    )
    ffmpegInstance = ff
    return ff
  })()

  loadingPromise.catch(() => {
    // 加载失败允许下次重试
    loadingPromise = null
  })
  return loadingPromise
}

/**
 * 用 FFmpeg.wasm 把任意音频字节转码为 16-bit PCM WAV。失败返回 null。
 *
 * **不指定 `-ar`**：旧实现强制 44100Hz，把 88.2/96/192kHz 的高解析度音源
 * 一律降采样，与「无损格式支持」的诉求直接冲突；不重采样时 FFmpeg 保留源
 * 采样率，`<audio>` 播放 PCM WAV 会按 WAV 头自动适配。位深固定 16-bit 是
 * 兼顾浏览器解码兼容性与产物体积的折中（避免 24/32-bit WAV 在部分 WebView
 * 上被拒）。采样率保持源值，声道统一显式下混为 2（`-ac 2`），避免部分
 * WebView 无法正确播放 5.1/7.1 WAV 而产生杂音或声道错位。
 */
export async function ffmpegDecode(buffer: ArrayBuffer): Promise<ArrayBuffer | null> {
  try {
    const ff = await loadFfmpeg()

    await ff.writeFile('input', new Uint8Array(buffer))
    // FFmpeg 单例会复用虚拟 FS：解码失败（缺解码器/文件损坏）时若不清理，
    // readFile 会读到上一首歌的 output.wav，表现为「串音」甚至噪声。
    try {
      await ff.deleteFile('output.wav')
    } catch {
      /* 首次解码时文件不存在 */
    }
    // -ac 2：多声道无损源显式下混，避免部分 WebView 无法正确播放多声道 WAV；
    // -map 0:a:0 / -vn：只取第一条音频流，防止封面、字幕流干扰输出；
    // -map_metadata -1：去掉额外 chunk，产物为标准 44 字节头的 PCM WAV。
    const code = await withTimeout(
      ff.exec([
        '-y', '-i', 'input',
        '-vn', '-map', '0:a:0',
        '-map_metadata', '-1',
        '-ac', '2',
        '-f', 'wav', '-acodec', 'pcm_s16le',
        'output.wav',
      ]),
      120000,
      'ffmpeg exec',
    )
    // exec 返回退出码；非 0 视为解码失败，绝不把残留/半成品交给 <audio>。
    if (code !== 0) return null
    const data = (await ff.readFile('output.wav')) as Uint8Array
    return data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength) as ArrayBuffer
  } catch (err) {
    return null
  }
}
