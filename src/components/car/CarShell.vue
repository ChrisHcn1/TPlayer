<script setup lang="ts">
/**
 * 车机主题外壳（Car Design System）：驾驶模式 / 停车模式双形态。
 * 仅非桌面平台（Android/车机）通过 lab: car-ui 开启；桌面不显示入口、不挂载。
 * 设计规格来自 design/TPlayer_Car_Penpot导入包.zip（dp×2 口径，热区 ≥76dp）。
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'

import { useTrackCover } from '../../composables/useTrackCover'
import { usePlayerStore } from '../../stores/player'
import { useLibraryStore } from '../../stores/library'
import { useLabStore } from '../../stores/lab'
import { useToastStore } from '../../stores/toast'
import { t } from '../../i18n'
import { BACK_PRIORITY, registerBackHandler } from '../../services/androidBack'
import { acquireAndroidKeepScreenOn, releaseAndroidKeepScreenOn } from '../../services/androidMedia'
import QueuePickOverlay from '../player/QueuePickOverlay.vue'
import Icon from '../common/Icon.vue'
import defaultCover from '../../assets/default-cover.svg'

interface Props {
  backdrop?: boolean
}
withDefaults(defineProps<Props>(), { backdrop: false })

type CarThemeId = 'driveSafe' | 'nightDrive' | 'warmCabin' | 'winterIce' | 'coralDrive' | 'duskViolet' | 'mintAmber' | 'amberNight'

interface CarTheme {
  id: CarThemeId
  labelKey: string
  bg: string
  surface: string
  accent: string
  text: string
}

const THEMES: readonly CarTheme[] = [
  { id: 'driveSafe', labelKey: 'lab.carUi.theme.driveSafe', bg: '#000000', surface: '#0A0A0A', accent: '#7CFC8A', text: '#FFFFFF' },
  { id: 'nightDrive', labelKey: 'lab.carUi.theme.nightDrive', bg: '#161A1F', surface: '#20262E', accent: '#6FD3C7', text: '#E8EAED' },
  { id: 'warmCabin', labelKey: 'lab.carUi.theme.warmCabin', bg: '#1C1714', surface: '#2A221C', accent: '#E8A33D', text: '#F2EBE7' },
  { id: 'winterIce', labelKey: 'lab.carUi.theme.winterIce', bg: '#F5F8FC', surface: '#FFFFFF', accent: '#3B9AE1', text: '#33445A' },
  { id: 'coralDrive', labelKey: 'lab.carUi.theme.coralDrive', bg: '#FBF8F5', surface: '#FFFFFF', accent: '#F27A5E', text: '#403936' },
  { id: 'duskViolet', labelKey: 'lab.carUi.theme.duskViolet', bg: '#F6F5F8', surface: '#FFFFFF', accent: '#8B7FB8', text: '#3E3B47' },
  { id: 'mintAmber', labelKey: 'lab.carUi.theme.mintAmber', bg: '#121417', surface: '#1A1C20', accent: '#D8A23A', text: '#EDEAF2' },
  { id: 'amberNight', labelKey: 'lab.carUi.theme.amberNight', bg: '#12100D', surface: '#1E1A14', accent: '#E8A33D', text: '#F2EBE7' },
]

const STORAGE_KEY = 'tplayer.car-ui.theme'

function loadTheme(): CarThemeId {
  try {
    const v = localStorage.getItem(STORAGE_KEY) as CarThemeId | null
    if (v && THEMES.some((x) => x.id === v)) return v
  } catch { /* ignore */ }
  return 'nightDrive'
}

const themeId = ref<CarThemeId>(loadTheme())
// 驾驶态不落盘（设计文档 A-02）：异常退出 / 强杀进程后重进一律回到停车页，
// 避免 driving=true 残留把用户锁在驾驶界面且退出按钮因布局裁切点不到。
const driving = ref(false)
const theme = computed(() => THEMES.find((x) => x.id === themeId.value) ?? THEMES[1])

const playerStore = usePlayerStore()
const { snapshot, queueTrackIds, currentIndex, currentContext } = storeToRefs(playerStore)
const libraryStore = useLibraryStore()
const track = computed(() => libraryStore.getTrack(snapshot.value.trackId ?? ''))
const { coverUrl } = useTrackCover(() => snapshot.value.trackId)
const isPlaying = computed(() => snapshot.value.status === 'playing')

function setTheme(id: CarThemeId): void {
  themeId.value = id
  try { localStorage.setItem(STORAGE_KEY, id) } catch { /* ignore */ }
}

const toastStore = useToastStore()

/** 切换驾驶 / 停车形态：同步状态提示，避免用户不确定当前处于哪种模式。 */
function setDriving(v: boolean, notify = true): void {
  if (driving.value === v) return
  driving.value = v
  if (notify) {
    toastStore.info(v ? t('lab.carUi.switchedToDriving') : t('lab.carUi.switchedToParking'), {
      duration: 2500,
    })
  }
}

function toggleDriving(): void {
  setDriving(!driving.value)
}

/**
 * 驾驶态强制屏幕常亮：驾驶中不操作屏幕，系统熄屏会直接中断导航与播放。
 * 走持有者机制，退出驾驶态后回落到用户在设置里的常亮开关值（不覆写设置）。
 * 非 Android 平台由 service 内部静默跳过。
 */
const KEEP_AWAKE_OWNER = 'car-ui-driving'
watch(
  driving,
  (on) => {
    if (on) acquireAndroidKeepScreenOn(KEEP_AWAKE_OWNER)
    else releaseAndroidKeepScreenOn(KEEP_AWAKE_OWNER)
  },
  { immediate: true },
)
onBeforeUnmount(() => releaseAndroidKeepScreenOn(KEEP_AWAKE_OWNER))

/** 队列快选浮层（任务 3）：驾驶页也能看 / 换曲目。 */
const queueOpen = ref(false)

function playFromQueue(index: number): void {
  const id = queueTrackIds.value[index]
  if (id) void playerStore.play(id, currentContext.value ?? undefined)
  queueOpen.value = false
}

const labStore = useLabStore()

/**
 * 退出车机壳（任务 2）：复位驾驶标志（不留在 true 卡死）、收起队列，
 * 关闭 lab 开关后 App 依 if/else-if 链卸载本壳、回到原外壳曲库页面。
 */
async function exitCarShell(): Promise<void> {
  queueOpen.value = false
  setDriving(false, false)
  try {
    await labStore.setEnabled('car-ui', false)
  } catch {
    // 关闭开关失败：至少已回到停车页且 driving 复位；提示用户可重试，
    // 绝不把异常吞成"点了没反应"（车机无导航栏，用户无法判断状态）。
    toastStore.warning(t('lab.carUi.exitFailed'), { duration: 5000 })
  }
}

/**
 * 返回键分层（与视觉层级一致）：队列 → 驾驶页退回停车页 → 停车页退出车机回曲库。
 * 车机常隐藏系统导航栏，此链与屏幕退出按钮互为兜底（任务 2：三路均可退出）。
 */
const disposeCarBackHandler = registerBackHandler(() => {
  if (queueOpen.value) {
    queueOpen.value = false
    return true
  }
  if (driving.value) {
    setDriving(false)
    return true
  }
  void exitCarShell()
  return true
}, BACK_PRIORITY.carShell)
onBeforeUnmount(disposeCarBackHandler)

/**
 * 滚动歌词滚动容器（阶段一仅占位）：本轮不做 LRC 解析 / 时间戳对齐 / 滚动，
 * 只把 DOM 锚点先落下来，阶段二接入逐行滚动高亮时可原地复用，避免再改结构。
 */
const lyricScrollRef = ref<HTMLElement | null>(null)
// 模板以字符串 ref 绑定，编译后不产生变量引用；此处显式持有句柄，避免 TS6133 未使用告警
void lyricScrollRef

/** 只读播放进度：驾驶中不做精细拖动，仅供一眼确认播放位置。 */
const progress = computed(() => {
  const duration = snapshot.value.durationMs
  return duration > 0 ? Math.min(1, snapshot.value.positionMs / duration) : 0
})

function formatTime(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0:00'
  const total = Math.floor(ms / 1000)
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, '0')}`
}

/** 相对跳转 ±30s（驾驶时替代拖进度条），结果按总时长裁剪。 */
function nudge(deltaMs: number): void {
  const duration = snapshot.value.durationMs
  const next = snapshot.value.positionMs + deltaMs
  const clamped = Math.max(0, duration > 0 ? Math.min(next, duration) : next)
  void playerStore.seek(clamped)
}

function togglePlay(): void {
  void playerStore.toggle()
}
function prev(): void {
  void playerStore.previous()
}
function next(): void {
  void playerStore.next()
}
</script>

<template>
  <div
    class="car-shell"
    :class="{ 'car-shell--backdrop': backdrop }"
    :style="{
      '--car-bg': theme.bg,
      '--car-surface': theme.surface,
      '--car-accent': theme.accent,
      '--car-text': theme.text,
    }"
  >
    <header class="car-shell__head">
      <span class="car-shell__brand">TPlayer</span>
      <div class="car-shell__actions">
        <!-- 常驻退出按钮（任务 2）：车机隐藏导航栏时的确定性退出路径，热区 ≥48dp -->
        <button
          type="button"
          class="car-shell__exit"
          :aria-label="t('lab.carUi.exit')"
          :title="t('lab.carUi.exit')"
          @click="exitCarShell"
        >×</button>
        <button type="button" class="car-shell__mode" @click="toggleDriving">
          {{ driving ? t('lab.carUi.modeParking') : t('lab.carUi.modeDriving') }}
        </button>
      </div>
    </header>

    <section v-if="driving" class="car-shell__driving">
      <div class="car-shell__now">
        <img class="car-shell__cover" :src="coverUrl || defaultCover" alt="" />
        <span class="car-shell__title">{{ track?.title ?? t('lab.carUi.noTrack') }}</span>
        <span class="car-shell__artist">{{ (track?.artists ?? []).join(' / ') }}</span>
      </div>
      <!-- 只读进度 + 已播 / 总时长：驾驶中不做精细拖动，只用下方 ±30s 粗调 -->
      <div class="car-shell__progress">
        <div
          class="car-shell__bar"
          role="progressbar"
          :aria-valuemin="0"
          :aria-valuemax="100"
          :aria-valuenow="Math.round(progress * 100)"
          :aria-label="t('player.progress')"
        >
          <div class="car-shell__bar-fill" :style="{ width: `${progress * 100}%` }" />
        </div>
        <div class="car-shell__time">
          <span>{{ formatTime(snapshot.positionMs) }}</span>
          <span>{{ formatTime(snapshot.durationMs) }}</span>
        </div>
      </div>
      <!-- 驾驶态主区：纵向上下两个分区（上部滚动歌词占位 / 下部播放控制），区域间距 20px -->
      <div class="car-shell__stage">
        <!-- 待接入：LRC 解析 / 时间戳对齐 / 逐行滚动高亮 -->
        <div ref="lyricScrollRef" class="car-shell__lyric-scroll">
          <div class="car-shell__lyric-line">—</div>
          <div class="car-shell__lyric-line car-shell__lyric-line--near">—</div>
          <div class="car-shell__lyric-line car-shell__lyric-line--current">—</div>
          <div class="car-shell__lyric-line car-shell__lyric-line--near">—</div>
          <div class="car-shell__lyric-line">—</div>
        </div>
        <div class="car-shell__transport">
          <button
            type="button"
            class="car-shell__transport-btn car-shell__transport-btn--side"
            :aria-label="t('player.previous')"
            @click="prev"
          >
            <Icon name="previous" :size="32" />
          </button>
          <button
            type="button"
            class="car-shell__transport-btn car-shell__transport-btn--main"
            :aria-label="isPlaying ? t('player.pause') : t('player.play')"
            @click="togglePlay"
          >
            <Icon :name="isPlaying ? 'pause' : 'play'" :size="44" />
          </button>
          <button
            type="button"
            class="car-shell__transport-btn car-shell__transport-btn--side"
            :aria-label="t('player.next')"
            @click="next"
          >
            <Icon name="next" :size="32" />
          </button>
        </div>
      </div>
      <!-- 副操作行：±30s 粗调 + 队列入口大按钮（任务 3：驾驶页也能看 / 换曲目） -->
      <div class="car-shell__sub">
        <button type="button" class="car-shell__pill" @click="nudge(-30000)">
          {{ t('lab.carUi.back30') }}
        </button>
        <button type="button" class="car-shell__queue" @click="queueOpen = true">
          {{ t('player.queue') }}
        </button>
        <button type="button" class="car-shell__pill" @click="nudge(30000)">
          {{ t('lab.carUi.forward30') }}
        </button>
      </div>
    </section>

    <section v-else class="car-shell__parking">
      <div class="car-shell__themes">
        <button
          v-for="item in THEMES"
          :key="item.id"
          type="button"
          class="car-shell__theme"
          :class="{ 'car-shell__theme--active': item.id === themeId }"
          :style="{ backgroundColor: item.accent }"
          :aria-label="t(item.labelKey)"
          :title="t(item.labelKey)"
          @click="setTheme(item.id)"
        />
      </div>
      <div class="car-shell__info">
        <img class="car-shell__cover" :src="coverUrl || defaultCover" alt="" />
        <span class="car-shell__title">{{ track?.title ?? t('lab.carUi.noTrack') }}</span>
        <span class="car-shell__artist">{{ (track?.artists ?? []).join(' / ') }}</span>
      </div>
      <!-- 进入驾驶模式主入口：停车页给一个整行大热区，避免只能靠顶部小按钮切换 -->
      <button type="button" class="car-shell__enter" @click="toggleDriving">
        <span class="car-shell__enter-icon" aria-hidden="true">▶</span>
        <span>{{ t('lab.carUi.enterDriving') }}</span>
      </button>
      <div class="car-shell__controls">
        <button type="button" class="car-shell__hot" :aria-label="t('player.previous')" @click="prev">‹</button>
        <button type="button" class="car-shell__hot car-shell__hot--play" :aria-label="isPlaying ? t('player.pause') : t('player.play')" @click="togglePlay">
          {{ isPlaying ? '❚❚' : '▶' }}
        </button>
        <button type="button" class="car-shell__hot" :aria-label="t('player.next')" @click="next">›</button>
      </div>
    </section>

    <!-- 队列快选：注入车机主题色（--car-* 经 CSS 继承解析为 --qp-*） -->
    <QueuePickOverlay
      :open="queueOpen"
      :track-ids="queueTrackIds"
      :current-index="currentIndex"
      :style="{
        '--qp-bg': 'var(--car-bg)',
        '--qp-surface': 'var(--car-surface)',
        '--qp-text': 'var(--car-text)',
        '--qp-accent': 'var(--car-accent)',
      }"
      @close="queueOpen = false"
      @select="playFromQueue"
    />
  </div>
</template>

<style scoped>
.car-shell {
  --car-bg: #161a1f;
  --car-surface: #20262e;
  --car-accent: #6fd3c7;
  --car-text: #e8eaed;
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100vh;
  padding: 24px;
  box-sizing: border-box;
  color: var(--car-text);
  background: var(--car-bg);
}
.car-shell--backdrop { background: transparent; }
.car-shell__head { display: flex; align-items: center; justify-content: space-between; }
.car-shell__brand { font-size: 20px; font-weight: 700; letter-spacing: 2px; }
.car-shell__mode {
  min-height: 56px;
  min-width: 120px;
  padding: 0 16px;
  border: 1px solid var(--car-accent);
  border-radius: 28px;
  color: var(--car-accent);
  background: transparent;
  font-size: 16px;
}
.car-shell__actions { display: flex; align-items: center; gap: 12px; }
/* 常驻退出按钮：56px 热区（≥48dp 口径），车机隐藏导航栏时唯一确定性出口之一 */
.car-shell__exit {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 56px;
  height: 56px;
  padding: 0;
  border: 1px solid var(--color-border-subtle, #3a4048);
  border-radius: 50%;
  color: var(--car-text);
  background: var(--car-surface);
  font-size: 28px;
  line-height: 1;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}
/* 队列入口大按钮：与 96px 热区同属驾驶安全热区体系 */
.car-shell__queue {
  align-self: center;
  min-height: 60px;
  padding: 0 32px;
  border: 2px solid var(--car-accent);
  border-radius: 30px;
  color: var(--car-accent);
  background: var(--car-surface);
  font-size: 18px;
  font-weight: 600;
  letter-spacing: 0.06em;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}
.car-shell__driving, .car-shell__parking {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 32px;
  min-height: 0;
}
/* 驾驶态：纵向上下分区（上部歌词 / 下部控制），区域间距 20px（规格 16–24px）；停车态保持原 gap 32px */
.car-shell__driving { gap: 20px; }
/* 上下分区容器：歌词在上、控制按钮沉底；min-height:0 保证链路可压缩、控制区不被挤出可视区 */
.car-shell__stage {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 20px;
  min-height: 0;
}
/* 短屏兜底：曲目信息区可被压缩，避免把下部控制区顶出可视区 */
.car-shell__driving .car-shell__now { flex: 0 1 auto; min-height: 0; overflow: hidden; }
/* 停车页进入驾驶模式主入口：整行大热区（≥76dp），accent 实心，行车前一眼可点 */
.car-shell__enter {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 12px;
  align-self: center;
  width: 100%;
  max-width: 760px;
  min-height: 76px;
  padding: 0 32px;
  border: 0;
  border-radius: 38px;
  color: #0b0f14;
  background: var(--car-accent);
  font-size: 20px;
  font-weight: 700;
  letter-spacing: 0.06em;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}
.car-shell__enter-icon { font-size: 18px; line-height: 1; }
.car-shell__enter:active { transform: scale(0.985); }
.car-shell__now, .car-shell__info { display: flex; flex-direction: column; gap: 8px; align-items: center; }
/* 只读进度：宽扁条 + 两端时间，驾驶中一眼可读，不做拖动手势 */
.car-shell__progress { display: flex; flex-direction: column; gap: 8px; width: 100%; max-width: 760px; margin: 0 auto; }
.car-shell__bar {
  height: 8px;
  border-radius: 4px;
  background: color-mix(in srgb, var(--car-text) 18%, transparent);
  overflow: hidden;
}
.car-shell__bar-fill { height: 100%; border-radius: 4px; background: var(--car-accent); transition: width 0.3s linear; }
.car-shell__time {
  display: flex;
  justify-content: space-between;
  font-size: 18px;
  opacity: 0.75;
  font-variant-numeric: tabular-nums;
}
/* 上部：滚动歌词占位（阶段一只占位，固定 200px 高、5 行可视；无内容不塌缩、不做滚动/动画） */
.car-shell__lyric-scroll {
  flex: 0 0 auto;
  display: flex;
  flex-direction: column;
  justify-content: center;
  height: 200px;
  min-height: 200px;
  overflow: hidden;
}
.car-shell__lyric-line {
  height: 32px;
  line-height: 32px;
  font-size: 20px;
  text-align: center;
  opacity: 0.45;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
/* 相邻行：次级可读性 */
.car-shell__lyric-line--near { opacity: 0.7; }
/* 当前行占位：最强层级（不透明度 1 + 加粗 + 22px） */
.car-shell__lyric-line--current { opacity: 1; font-weight: 600; font-size: 22px; }
/* 下部：三按钮播放控制（上一首 / 播放暂停 / 下一首），主按钮 96px ≥ 88px、副按钮 72px ≥ 64px、间距 24px ≥ 20px */
.car-shell__transport {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 24px;
  min-height: 0;
  padding-bottom: max(16px, env(safe-area-inset-bottom));
}
.car-shell__transport-btn {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 0;
  border-radius: 50%;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}
/* 副按钮：描边 + surface 底，层级低于主按钮 */
.car-shell__transport-btn--side {
  width: 72px;
  height: 72px;
  border: 2px solid color-mix(in srgb, var(--car-text) 30%, transparent);
  color: var(--car-text);
  background: var(--car-surface);
}
/* 主按钮：accent 实心（深色主题变量，非纯白），尺寸与实心填充同时拉开层级 */
.car-shell__transport-btn--main {
  width: 96px;
  height: 96px;
  border: 0;
  color: var(--car-bg);
  background: var(--car-accent);
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.35);
}
.car-shell__transport-btn:active { transform: scale(0.97); }
/* 竖屏（如 720×1280）：歌词占位降到 160px，仍不塌缩 */
@media (orientation: portrait) and (max-width: 900px) {
  .car-shell__lyric-scroll { height: 160px; min-height: 160px; }
}
/* 副操作行：±30s 粗调与队列入口同排，热区 ≥60px（≥76dp 口径的触屏下限） */
.car-shell__sub { display: flex; align-items: center; justify-content: center; gap: 16px; flex-wrap: wrap; }
.car-shell__pill {
  min-height: 60px;
  padding: 0 24px;
  border: 2px solid var(--car-accent);
  border-radius: 30px;
  color: var(--car-accent);
  background: transparent;
  font-size: 18px;
  font-weight: 600;
  letter-spacing: 0.04em;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}
.car-shell__title { font-size: 32px; font-weight: 700; }
.car-shell__artist { font-size: 24px; opacity: 0.7; }
.car-shell__hotzones, .car-shell__controls { display: flex; justify-content: center; gap: 32px; }
.car-shell__hot {
  width: 96px;
  height: 96px;
  border-radius: 50%;
  border: 2px solid var(--car-accent);
  color: var(--car-accent);
  background: var(--car-surface);
  font-size: 40px;
  line-height: 1;
}
.car-shell__hot--play { background: var(--car-accent); color: var(--car-bg); font-size: 32px; }
.car-shell__cover {
  --car-cover: clamp(160px, 28vh, 280px);
  width: var(--car-cover);
  height: var(--car-cover);
  border-radius: 16px;
  object-fit: cover;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.35);
  background: var(--car-surface);
}
.car-shell__themes { display: flex; justify-content: center; gap: 12px; flex-wrap: wrap; }
.car-shell__theme {
  width: 48px;
  height: 48px;
  border-radius: 50%;
  border: 3px solid transparent;
}
.car-shell__theme--active { border-color: var(--car-text); }
@media (max-height: 480px) {
  .car-shell { padding: 12px; }
  .car-shell__hot { width: 76px; height: 76px; }
  .car-shell__cover {
    --car-cover: clamp(100px, 22vh, 180px);
    width: var(--car-cover);
    height: var(--car-cover);
  }
  .car-shell__title { font-size: 24px; }
  .car-shell__artist { font-size: 18px; }
}
</style>
