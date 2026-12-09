/**
 * syncPrompt store —— 同步类弹窗的唯一状态源（续播提议 / 配对确认）
 *
 * 为什么不复用 dialogStore.confirm：通用确认框只有「标题 + 一段话」，
 * 而同步弹窗要回答三个问题——谁在播、播的是哪首、播到哪了。把整句话塞进
 * message 里可读性很差（用户看不出设备名和曲名的边界），因此这里只维护
 * 「待决的提议」本身，呈现交给 SyncPromptHost.vue：
 *  - 续播提议：封面 + 曲名 + 艺术家·专辑 + 进度条 + 交接窗口提示；
 *  - 配对请求：6 位配对码分格大字 + 核对提示（防中间人的语义要能被读懂）。
 *
 * 事件侧的三条入口（见 App.vue）：
 *  - `sync://resume-offer`  → showOffer()：启动窗口内的模态询问；
 *  - `sync://resume-quiet`  → notifyQuiet()：窗口外的非阻断轻提示，点「在这台继续」再开模态框；
 *  - `sync://pairing-request` → showPairing()。
 */
import { ref } from 'vue'
import { defineStore } from 'pinia'

import { t } from '../i18n'
import { syncPairConfirm, syncResumeAccept, syncResumeDismiss } from '../services/lab'
import { formatMs } from '../utils/format'
import { useToastStore } from './toast'
import type { SyncPairingRequest, SyncResumeOffer } from '../types'

export const useSyncPromptStore = defineStore('syncPrompt', () => {
  /** 当前待用户决定的续播提议（null = 无弹窗） */
  const offer = ref<SyncResumeOffer | null>(null)
  /** 当前待确认的配对请求 */
  const pairing = ref<SyncPairingRequest | null>(null)
  /** 接管 / 配对进行中的挂起态，按钮据此禁用，避免重复提交 */
  const busy = ref(false)

  function showOffer(next: SyncResumeOffer): void {
    // 同一配对的快照每 2s 刷新一次：直接替换成最新一条，进度才会跟着走。
    offer.value = next
  }

  function showPairing(next: SyncPairingRequest): void {
    pairing.value = next
  }

  /** 弹窗正文里的一句话：谁在播 + 播到哪，供轻提示与详情行复用。 */
  function describeOffer(source: SyncResumeOffer): string {
    return `${source.artists.join(' / ')} · ${source.title} (${formatMs(source.positionMs)})`
  }

  /**
   * 启动窗口之外的到达：只给一条可操作的轻提示，不打断当前操作。
   * 后端此时已把本机静默暂停（同一时刻只有一台设备出声），
   * 提示文案要解释「为什么我的歌停了」，否则用户只会以为播放坏了。
   */
  function notifyQuiet(next: SyncResumeOffer): void {
    const toastStore = useToastStore()
    showOffer(next)
    toastStore.info(t('sync.resume.playingOn', { peerName: next.peerName }), {
      description: describeOffer(next),
      duration: 12_000,
      action: { label: t('sync.quiet.action'), onClick: () => showOffer(next) },
    })
  }

  /** 用户点「在这台设备继续播放」：成功与否都用 toast 收尾，弹窗一律关闭。 */
  async function acceptOffer(): Promise<void> {
    const current = offer.value
    if (!current || busy.value) return
    busy.value = true
    const toastStore = useToastStore()
    try {
      const resumed = await syncResumeAccept(current.offerId)
      offer.value = null
      if (!resumed) {
        toastStore.warning(t('sync.resume.missingTrack'))
      } else if (resumed.resumedCurrent) {
        toastStore.success(t('sync.resume.accepted'))
      } else {
        // 对端当前曲目本机不存在：已按交接窗口接管其后的第一首可用曲目
        toastStore.info(t('sync.resume.continuedFromNext', { title: resumed.title }))
      }
    } catch {
      offer.value = null
      toastStore.error(t('sync.resume.failed'))
    } finally {
      busy.value = false
    }
  }

  /** 用户点「留在当前」：通知后端清掉提议，避免下次快照又弹出来。 */
  async function dismissOffer(): Promise<void> {
    const current = offer.value
    offer.value = null
    if (!current) return
    await syncResumeDismiss(current.offerId).catch(() => {})
  }

  /** 接收端确认配对：配对码已在发起端展示过，这里带回即可，无需手输。 */
  async function confirmPairing(): Promise<void> {
    const current = pairing.value
    if (!current || busy.value) return
    busy.value = true
    const toastStore = useToastStore()
    try {
      await syncPairConfirm(current.pairingId, current.sas)
      pairing.value = null
      toastStore.success(t('sync.pairing.success', { name: current.peerName }))
    } catch {
      pairing.value = null
      toastStore.error(t('sync.pairing.failed'))
    } finally {
      busy.value = false
    }
  }

  function cancelPairing(): void {
    pairing.value = null
  }

  return {
    offer,
    pairing,
    busy,
    showOffer,
    showPairing,
    notifyQuiet,
    acceptOffer,
    dismissOffer,
    confirmPairing,
    cancelPairing,
  }
})
