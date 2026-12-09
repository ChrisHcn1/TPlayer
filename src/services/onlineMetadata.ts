/**
 * 在线元数据补全 / 在线流派目录（MusicBrainz + Cover Art Archive）。
 *
 * 网络请求全部在 Rust 侧完成（与歌词在线模块同一套 reqwest 客户端与限流），
 * 前端只传 trackId，不上传曲库内容；Web 预览没有后端，检索返回空、流派返回 []。
 */
import { callCommand, isTauriRuntime } from './ipc'

/** 一条 MusicBrainz 候选（字段缺失用 null，不编造） */
export interface OnlineCandidate {
  id: string
  title: string
  artists: string[]
  album: string | null
  year: number | null
  genres: string[]
  label: string | null
  durationMs: number | null
  score: number | null
  coverUrl: string | null
}

/** 应用候选时提交的字段（只传用户确认过的） */
export interface OnlineApplyFields {
  title?: string | null
  artists?: string[] | null
  album?: string | null
  year?: number | null
  genre?: string | null
}

export interface OnlineApplyResult {
  target: 'tag' | 'fallback'
  detail: string
  coverSaved: boolean
}

export const onlineMetadataService = {
  /** 按本地曲目的标题 / 艺术家检索 MusicBrainz（1 次/秒限流，由后端保证） */
  async search(trackId: string): Promise<OnlineCandidate[]> {
    if (!isTauriRuntime()) return []
    return callCommand<OnlineCandidate[]>('metadata_search_online', { trackId })
  },

  /** 把确认后的字段写回音频标签（虚拟轨仅写曲库），可选同时嵌入封面 */
  async apply(
    trackId: string,
    fields: OnlineApplyFields,
    coverUrl: string | null,
  ): Promise<OnlineApplyResult> {
    return callCommand<OnlineApplyResult>('metadata_apply_online', { trackId, fields, coverUrl })
  },

  /** MusicBrainz 流派分类目录（24 小时缓存；失败返回空数组，由界面回落本地流派） */
  async genreCatalog(): Promise<string[]> {
    if (!isTauriRuntime()) return []
    try {
      return await callCommand<string[]>('genre_catalog')
    } catch {
      return []
    }
  },
}
