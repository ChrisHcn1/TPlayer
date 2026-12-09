/**
 * useTrackCover —— 封面加载（曲目 / 专辑 / 艺术家）
 *
 * 与后端两级缓存配合：
 *  - 模块级 urlCache 缓存已取到的 data URL（null = 已确认无封面，做负缓存）；
 *  - inflight 合并并发请求（播放条封面 / 放大层同时挂载时只发一次 IPC）。
 *
 * 缓存 key 约定（与 Rust 命令层一致）：
 *  - `track:<id>`   单曲封面（内嵌 → 同名边车 → 目录图 → 在线，data URL）
 *  - `album:<专辑名>:<主艺术家>`  专辑聚合封面（album.id 原文即此值，asset URL）
 *  - `artist:<名>`  艺术家聚合封面（asset URL）
 *
 * 无封面时统一回落 `utils/placeholderCover` 的确定性渐变首字母图（与 web 预览同款），
 * 调用方因此几乎不会再拿到 null；占位图不进缓存，真实封面稍后出现仍会替换它。
 *
 * 组件用法：
 *   const { coverUrl } = useTrackCover(() => playerStore.snapshot.trackId)
 *   const { coverUrl } = useGroupCover(() => album.id)          // 专辑
 *   const { coverUrl } = useGroupCover(() => `artist:${name}`)  // 艺术家
 */
import { shallowRef, watch, type Ref } from 'vue'

import { libraryService } from '../services/library'
import { useLibraryStore } from '../stores/library'
import { syntheticCover } from '../utils/placeholderCover'
import { PLATFORM_CAPS } from '../utils/platform'

/**
 * 封面 URL 缓存上限（超出淘汰最久未用，防止网格滚过几千张封面后内存膨胀）。
 * Android WebView 的渲染进程内存更紧张（超限会直接不绘制内容、表现为黑屏），
 * 因此移动端只保留较少的常驻封面；桌面端维持较大上限以减少 IPC 往返。
 */
const CACHE_LIMIT = PLATFORM_CAPS.desktopLayout ? 240 : 60

/** LRU Map：get/set 时 delete + set 把条目提到最新位，超限时淘汰队首（最旧） */
const urlCache = new Map<string, string | null>()
const inflight = new Map<string, Promise<string | null>>()

/**
 * 失败负缓存有效期：车机首次进入播放页时封面文件可能还没落盘 / IPC 偶发失败，
 * 永久负缓存会让右侧封面栏一直空着。5 秒后允许重试一次，正常无封面曲目只多一次轻量查询。
 */
const NEGATIVE_TTL_MS = 5_000
const negativeExpires = new Map<string, number>()

function cacheRemove(key: string): void {
  urlCache.delete(key)
  negativeExpires.delete(key)
}

function cacheGet(key: string): string | null | undefined {
  const value = urlCache.get(key)
  if (value === null) {
    const expiresAt = negativeExpires.get(key) ?? 0
    if (Date.now() >= expiresAt) {
      cacheRemove(key)
      return undefined
    }
  }
  if (value !== undefined) {
    urlCache.delete(key)
    urlCache.set(key, value)
  }
  return value
}

function cacheSet(key: string, value: string | null): void {
  cacheRemove(key)
  urlCache.set(key, value)
  if (value === null) negativeExpires.set(key, Date.now() + NEGATIVE_TTL_MS)
  while (urlCache.size > CACHE_LIMIT) {
    const oldest = urlCache.keys().next().value
    if (oldest === undefined) break
    cacheRemove(oldest)
  }
}

function fetchCover(key: string): Promise<string | null> {
  // 专辑 key 即完整 album_id（自带 album: 前缀），原样传后端
  if (key.startsWith('album:')) return libraryService.albumCover(key)
  if (key.startsWith('artist:')) return libraryService.artistCover(key.slice(7))
  // 兼容裸曲目 id 与 `track:` 前缀两种写法
  const trackId = key.startsWith('track:') ? key.slice(6) : key
  return libraryService.cover(trackId)
}

/**
 * 无真实封面时的占位图（与 web 预览同款渐变 + 首字母）。
 *
 * 从曲库元数据取 seed，保证同一专辑的单曲与专辑卡片配色一致；
 * 曲库尚未加载完（首次进入、扫描中）时退化为按 key 取 seed，仍稳定可复现。
 */
function placeholderCover(key: string): string | null {
  const library = useLibraryStore()
  if (key.startsWith('album:')) {
    const name = library.albumById(key)?.name ?? albumNameOfKey(key)
    return name ? syntheticCover(name, name) : null
  }
  if (key.startsWith('artist:')) {
    const name = key.slice(7)
    return name ? syntheticCover(name, name) : null
  }
  const track = library.getTrack(key.startsWith('track:') ? key.slice(6) : key)
  if (!track) return null
  return syntheticCover(track.album || track.title, track.title || track.artists[0] || '')
}

/** `album:<专辑名>:<主艺术家>` 的兜底拆分（元数据未就绪时用；专辑名本身含冒号时不精确，可接受） */
function albumNameOfKey(key: string): string {
  const rest = key.slice(6)
  const split = rest.lastIndexOf(':')
  return split > 0 ? rest.slice(0, split) : rest
}

/**
 * 按 key 加载封面（带 LRU 缓存与并发去重）；后端确认无封面时返回确定性占位图，不抛错。
 *
 * 缓存里存的仍是**真实的 null**：占位图不入缓存，
 * 这样负缓存 5 秒 TTL 到点后封面文件落盘/在线抓取成功，UI 会自动换成真封面。
 */
export async function loadCover(key: string): Promise<string | null> {
  const url = await requestCover(key)
  return url ?? placeholderCover(key)
}

async function requestCover(key: string): Promise<string | null> {
  const cached = cacheGet(key)
  if (cached !== undefined) return cached

  const pending = inflight.get(key)
  if (pending) return pending

  const task = fetchCover(key)
    .then((url) => {
      cacheSet(key, url)
      inflight.delete(key)
      return url
    })
    .catch(() => {
      // 失败按"无封面"短暂负缓存，避免同一轮渲染反复弹错；TTL 过后自动重试
      cacheSet(key, null)
      inflight.delete(key)
      return null
    })
  inflight.set(key, task)
  return task
}

/** 加载单曲封面（track:<id> 语义的语义化封装） */
export function loadTrackCover(trackId: string): Promise<string | null> {
  return loadCover(`track:${trackId}`)
}

/**
 * 加载全尺寸原图（放大查看用）。不走 LRU：原图 data URL 可能数 MB，常驻会挤掉缩略图缓存；
 * 调用方（放大层）自行持有，关闭即释放。失败回落到缩略图 URL。
 */
export async function loadFullCover(
  trackId: string,
  fallback: string | null = null,
): Promise<string | null> {
  try {
    return (await libraryService.coverFull(trackId)) ?? fallback
  } catch {
    return fallback
  }
}

/**
 * 跟随 key 自动加载封面；key 变化时先清空（避免短暂显示上一封面）。
 * 入参为 getter，便于直接传 () => `album:${albumId}`。
 */
export function useCover(keyGetter: () => string | null | undefined): {
  coverUrl: Ref<string | null>
} {
  const coverUrl = shallowRef<string | null>(null)

  watch(
    keyGetter,
    (key) => {
      coverUrl.value = null
      if (!key) return
      void loadCover(key).then((url) => {
        // 加载期间 key 又变化：丢弃过期响应
        if (keyGetter() === key) coverUrl.value = url
      })
    },
    { immediate: true },
  )

  return { coverUrl }
}

/** 跟随单曲 id 自动加载封面（播放条/放大层用） */
export function useTrackCover(trackIdGetter: () => string | null | undefined): {
  coverUrl: Ref<string | null>
} {
  return useCover(() => {
    const id = trackIdGetter()
    return id ? `track:${id}` : null
  })
}

/** 跟随专辑/艺术家分组 key 自动加载封面（网格卡片/详情头部用） */
export function useGroupCover(keyGetter: () => string | null | undefined): {
  coverUrl: Ref<string | null>
} {
  return useCover(keyGetter)
}
