<script setup lang="ts">
/**
 * CD 封面流（Cover Flow）—— 纯呈现组件
 *
 * 中心一盒正对观众、光盘从右侧微微抽出；两侧盒子统一斜放露出书脊（**一列竖排「曲名 ·
 * 艺术家」**）；越远越小越淡越靠后，每侧默认 3 盒，相邻盒的封面随可见窗口变化即时预加载，
 * 形成连续的 CD 陈列流。数据由父级给（队列 id 数组 + 正在播放下标），本组件不碰播放逻辑，
 * 因此可同时挂在驾驶模式与封面播放页。
 *
 * 交互分两层（2026-12-07 专项优化）：
 *  - **滑动 = 浏览**：横向拖动只平移视图中心（封面切换动画），绝不触发播放切换；
 *    拖动后的合成 click 被抑制，纵向手势仍交还页面滚动（touch-action: pan-y）。
 *  - **点击 = 确认**：点击某盒才抛出 `select(下标)`，由父级切换播放源；
 *    选中盒带品牌色光环脉冲反馈，切歌后正在播放的盒自动回到中心。
 *
 * 尺寸基准是 `--cd-size`，由 `--cd-flow-size` 覆写（父级容器注入即可），
 * 未指定时按视口自适应。
 */
import { computed, onBeforeUnmount, reactive, ref, watch } from 'vue'

import { useLibraryStore } from '../../stores/library'
import { loadTrackCover } from '../../composables/useTrackCover'
import { t } from '../../i18n'
import defaultCover from '../../assets/default-cover.svg'

const props = withDefaults(
  defineProps<{
    /** 队列曲目 id（按播放顺序） */
    trackIds: string[]
    /** 中心（正在播放）在 trackIds 中的下标；<0 时退化为仅单体 */
    activeIndex: number
    /** activeIndex 无效时的兜底曲目（保证未播/无队列也有一盒可看） */
    fallbackTrackId?: string | null
    /** 中心两侧各展示几盒（封面随可见窗口即时预加载） */
    neighbors?: number
  }>(),
  { fallbackTrackId: '', neighbors: 3 },
)

const emit = defineEmits<{ select: [index: number] }>()

const libraryStore = useLibraryStore()

interface FlowSlot {
  trackId: string
  index: number
  offset: number
  title: string
  artist: string
}

function makeSlot(trackId: string, index: number, offset: number): FlowSlot {
  const item = libraryStore.getTrack(trackId)
  return {
    trackId,
    index,
    offset,
    title: item?.title ?? '',
    artist: (item?.artists ?? []).join(' / '),
  }
}

/**
 * 滑动浏览偏移：拖动只移动视图中心（封面切换动画），**绝不触发播放**；
 * 点击确认切歌后 activeIndex 变化，由下方 watch 自动复位回「播放居中」。
 */
const viewOffset = ref(0)

/** 视图中心 = 正在播放下标 + 浏览偏移（裁剪到队列范围内）。 */
const centerIndex = computed<number>(() => {
  const ids = props.trackIds
  if (props.activeIndex < 0 || props.activeIndex >= ids.length) return -1
  const raw = props.activeIndex + viewOffset.value
  return Math.min(Math.max(raw, 0), ids.length - 1)
})

/** 播放推进 / 队列变化 → 回到「正在播放居中」，避免浏览态残留错位。 */
watch([() => props.activeIndex, () => props.trackIds], () => {
  viewOffset.value = 0
})

/** 可见窗口：视图中心 ± neighbors 盒（队列边界外自然截断）。 */
const slots = computed<FlowSlot[]>(() => {
  const ids = props.trackIds
  const center = centerIndex.value
  if (center < 0) {
    return props.fallbackTrackId ? [makeSlot(props.fallbackTrackId, -1, 0)] : []
  }
  const result: FlowSlot[] = []
  for (let off = -props.neighbors; off <= props.neighbors; off++) {
    const index = center + off
    const id = ids[index]
    if (id) result.push(makeSlot(id, index, off))
  }
  return result
})

/**
 * 预取窗口：可见窗口再外扩一盒，滑动方向上的下一盒封面提前就绪，
 * 切换动画期间不出现灰底占位。
 */
const windowIds = computed<string[]>(() => {
  const ids = props.trackIds
  const center = centerIndex.value
  if (center < 0) return props.fallbackTrackId ? [props.fallbackTrackId] : []
  const from = Math.max(0, center - props.neighbors - 1)
  const to = Math.min(ids.length - 1, center + props.neighbors + 1)
  return ids.slice(from, to + 1)
})

/**
 * 封面缓存：预取窗口内的曲目按需预取（复用 useTrackCover 的全局 LRU）；
 * 超出上限时清掉窗口外的旧封面，避免长会话里本地映射无限增长。
 */
const covers = reactive(new Map<string, string>())
watch(
  windowIds,
  (next) => {
    for (const id of next) {
      if (covers.has(id)) continue
      void loadTrackCover(id).then((url) => covers.set(id, url ?? ''))
    }
    if (covers.size > 24) {
      const keep = new Set(next)
      for (const key of [...covers.keys()]) if (!keep.has(key)) covers.delete(key)
    }
  },
  { immediate: true },
)

/**
 * 每盒 3D 姿态：中心盒正对放大（rotateY 0、靠前、光盘抽出）；两侧呈「V」形镜像
 * 倾斜（±`--cd-tilt`）——左盒向右倾、右盒向左倾，使各自**外侧棱**转向观众，
 * 书脊才不会被中心盒压住。书脊自身反向转平（见样式），竖排文字保持可读。
 * 越远越小越淡越靠后。
 */
function cdStyle(offset: number): Record<string, string> {
  const abs = Math.abs(offset)
  const rotate = offset === 0 ? '0deg' : offset < 0 ? 'var(--cd-tilt)' : 'calc(var(--cd-tilt) * -1)'
  const translateZ = offset === 0 ? 40 : -abs * 90
  const scale = offset === 0 ? 1 : Math.max(0.62, 1 - abs * 0.16)
  const opacity = offset === 0 ? 1 : Math.max(0.5, 1 - abs * 0.22)
  return {
    transform: `translate(-50%, -50%) translateX(calc(var(--cd-gap) * ${offset})) rotateY(${rotate}) translateZ(${translateZ}px) scale(${scale})`,
    opacity: String(opacity),
    zIndex: String(60 - abs * 10),
  }
}

/* ── 滑动浏览：只平移视图中心，不触发播放 ───────────────────────── */

/** 拖动超过该距离才算「滑动」（区分点击与轻微抖动） */
const DRAG_THRESHOLD_PX = 24
/** 每滑过该距离切换一盒（与盒间距同数量级，手感接近翻 CD 架） */
const STEP_PX = 96

let pointerId: number | null = null
let startClientX = 0
let startClientY = 0
let lastStepX = 0
/** 横向滑动已确认（超过阈值）：随后的 click 需被抑制 */
let horizontalDrag = false
/** 拖动后抑制紧随的合成 click，避免「滑动误切歌」 */
let suppressClick = false

function onPointerDown(event: PointerEvent): void {
  if (event.pointerType === 'mouse' && event.button !== 0) return
  pointerId = event.pointerId
  startClientX = event.clientX
  startClientY = event.clientY
  lastStepX = event.clientX
  horizontalDrag = false
  suppressClick = false
  // 不使用 setPointerCapture：捕获会把兼容 mouse 事件重定向到容器，
  // 导致子按钮收不到 click（点歌失效）。改用 window 监听跟踪拖动。
  window.addEventListener('pointermove', onWindowMove)
  window.addEventListener('pointerup', onWindowUp)
  window.addEventListener('pointercancel', onWindowUp)
}

function onWindowMove(event: PointerEvent): void {
  if (pointerId !== event.pointerId) return
  const dx = event.clientX - startClientX
  const dy = event.clientY - startClientY
  if (!horizontalDrag) {
    // 纵向占优 → 交还原生滚动，不接管
    if (Math.abs(dy) > Math.abs(dx) && Math.abs(dy) > DRAG_THRESHOLD_PX) {
      endDrag()
      return
    }
    if (Math.abs(dx) <= DRAG_THRESHOLD_PX) return
    horizontalDrag = true
    suppressClick = true
    lastStepX = event.clientX
  }
  // 每滑过 STEP_PX 切一盒：只改 viewOffset，触发动画，不碰播放
  let delta = event.clientX - lastStepX
  while (Math.abs(delta) >= STEP_PX) {
    const dir = delta > 0 ? 1 : -1 // 手指移动方向
    // 手指右滑 → 内容右移 → 视图中心左移（看前一盒）；左滑反之
    const next = centerIndex.value - dir
    if (next >= 0 && next < props.trackIds.length) viewOffset.value = next - props.activeIndex
    delta -= dir * STEP_PX
    lastStepX += dir * STEP_PX
  }
}

function onWindowUp(event: PointerEvent): void {
  if (pointerId !== event.pointerId) return
  endDrag()
}

function endDrag(): void {
  pointerId = null
  horizontalDrag = false
  window.removeEventListener('pointermove', onWindowMove)
  window.removeEventListener('pointerup', onWindowUp)
  window.removeEventListener('pointercancel', onWindowUp)
}

onBeforeUnmount(endDrag)

/** 点击确认：仅此处抛 select（滑动绝不触发）；带光环脉冲反馈。 */
const confirmingId = ref<string | null>(null)
let confirmTimer: number | null = null

function onSlotClick(slot: FlowSlot): void {
  if (suppressClick) {
    suppressClick = false
    return
  }
  // 点「正在播放」的那张（含浏览偏移后的侧面）：只回中，不重播
  if (slot.index === props.activeIndex) {
    viewOffset.value = 0
    return
  }
  confirmingId.value = slot.trackId
  if (confirmTimer !== null) window.clearTimeout(confirmTimer)
  confirmTimer = window.setTimeout(() => {
    confirmingId.value = null
    confirmTimer = null
  }, 600)
  emit('select', slot.index)
}

onBeforeUnmount(() => {
  if (confirmTimer !== null) window.clearTimeout(confirmTimer)
})
</script>

<template>
  <div class="cd-flow" @pointerdown="onPointerDown">
    <button
      v-for="slot in slots"
      :key="slot.trackId"
      type="button"
      class="cd"
      :class="{
        'cd--active': slot.offset === 0,
        'cd--left': slot.offset < 0,
        'cd--right': slot.offset > 0,
        'cd--is-playing': slot.index === activeIndex,
        'cd--confirming': confirmingId === slot.trackId,
      }"
      :style="cdStyle(slot.offset)"
      :aria-current="slot.index === activeIndex ? 'true' : undefined"
      :aria-label="slot.title ? `${slot.title} — ${slot.artist}` : t('player.notPlaying')"
      @click="onSlotClick(slot)"
    >
      <div v-if="slot.offset === 0" class="cd__disc" aria-hidden="true"></div>
      <div class="cd__spine" aria-hidden="true">
        <span class="cd__spine-line">
          <span class="cd__spine-title">{{ slot.title || t('player.notPlaying') }}</span>
          <span v-if="slot.artist" class="cd__spine-artist"> · {{ slot.artist }}</span>
        </span>
      </div>
      <div class="cd__front">
        <img
          :src="covers.get(slot.trackId) || defaultCover"
          :alt="slot.title"
          loading="lazy"
          decoding="async"
          draggable="false"
        />
        <!-- 正在播放但被浏览偏移到侧面时的品牌角标：让用户随时知道「它在哪」 -->
        <span v-if="slot.index === activeIndex && slot.offset !== 0" class="cd__playing-mark" aria-hidden="true"></span>
      </div>
      <!-- 选中确认反馈：品牌色光环脉冲（仅点击时出现，滑动不触发）。
           挂在盒体而非正脸上：正脸 overflow:hidden 会裁掉外扩动画，
           且需用 translateZ 浮到正脸之前，否则被正脸遮住。 -->
      <span class="cd__confirm-ring" aria-hidden="true"></span>
    </button>
  </div>
</template>

<style scoped>
.cd-flow {
  position: relative;
  width: 100%;
  min-height: 0;
  perspective: 1400px;
  /* 横向滑动由本组件接管（平移浏览），纵向交还原生滚动/页面手势 */
  touch-action: pan-y;
  /* 拖动浏览时禁止框选文字/图片 */
  user-select: none;
  -webkit-user-select: none;
  /* 单一尺寸基准：盒边长、间距、书脊厚都据此推导，随视口自适应。
     2026-12-07 调大：上限 360→420px、46→50vw、42→44vh，桌面/车机横屏上
     中心盒更醒目；竖屏手机仍以 50vw 封顶，保证两侧书脊有露出。 */
  --cd-size: var(--cd-flow-size, min(44vh, 50vw, 420px));
  /* 间距系数 0.46：7 盒（中心 ±3）整排 ≈ 3.8×盒宽，最外盒允许被视口裁切，
     视觉上像 CD 架向两侧延续；常规窗口内侧 5 盒完整可见。 */
  --cd-gap: calc(var(--cd-size) * 0.46);
  --cd-thick: clamp(40px, calc(var(--cd-size) * 0.26), 92px);
  /* 侧盒倾角：正负号由 cdStyle 按左右镜像使用 */
  --cd-tilt: 58deg;
}

.cd {
  position: absolute;
  top: 50%;
  left: 50%;
  width: var(--cd-size);
  height: var(--cd-size);
  padding: 0;
  appearance: none;
  background: none;
  border: 0;
  font: inherit;
  transform-style: preserve-3d;
  transition:
    transform 0.6s cubic-bezier(0.22, 0.61, 0.36, 1),
    opacity 0.5s ease;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.cd:focus-visible .cd__front {
  outline: 2px solid var(--color-brand, #2f6feb);
  outline-offset: 3px;
}

/* 中心盒且正是「正在播放」：默认光标（点它无操作）；
   浏览偏移后的中心盒不是播放曲目 → 指针光标，点击即确认切换 */
.cd--active.cd--is-playing {
  cursor: default;
}

/* 正脸：专辑封面（所有盒都有，中心盒朝向观众最完整） */
.cd__front {
  position: absolute;
  inset: 0;
  transform: translateZ(calc(var(--cd-thick) / 2));
  overflow: hidden;
  background: var(--color-bg-elevated);
  border: 1px solid rgba(255, 255, 255, 0.12);
  border-radius: 5px;
  box-shadow:
    0 16px 40px rgba(0, 0, 0, 0.5),
    inset 0 0 0 1px rgba(255, 255, 255, 0.05);
}

.cd__front img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
  /* 拖动浏览时禁止原生图片拖影干扰手势 */
  -webkit-user-drag: none;
  user-select: none;
}

/* 正在播放但不在中心：右上角品牌色圆点角标，随时可定位「播放中的那张」 */
.cd__playing-mark {
  position: absolute;
  top: 8%;
  right: 8%;
  width: 14%;
  height: 14%;
  max-width: 22px;
  max-height: 22px;
  border-radius: 50%;
  background: var(--color-brand, #2f6feb);
  box-shadow:
    0 0 0 3px rgba(0, 0, 0, 0.45),
    0 0 12px color-mix(in srgb, var(--color-brand, #2f6feb) 80%, transparent);
}

/* 选中确认反馈：品牌色光环从盒面扩散淡出。
   浮在正脸之前（translateZ = 正脸 + 2px），且盒体不裁剪 → 外扩动画完整可见；
   transform/opacity 动画走合成器，不引发重排。 */
.cd__confirm-ring {
  position: absolute;
  inset: 0;
  border: 3px solid var(--color-brand, #2f6feb);
  border-radius: 5px;
  opacity: 0;
  pointer-events: none;
  transform: translateZ(calc(var(--cd-thick) / 2 + 2px));
}

.cd--confirming .cd__confirm-ring {
  animation: cd-confirm-pulse 0.6s ease-out;
}

@keyframes cd-confirm-pulse {
  0% {
    opacity: 1;
    transform: translateZ(calc(var(--cd-thick) / 2 + 2px)) scale(1);
  }
  70% {
    opacity: 0.55;
    transform: translateZ(calc(var(--cd-thick) / 2 + 2px)) scale(1.06);
  }
  100% {
    opacity: 0;
    transform: translateZ(calc(var(--cd-thick) / 2 + 2px)) scale(1.1);
  }
}

.cd--active .cd__front {
  border-color: color-mix(in srgb, var(--color-brand) 70%, transparent);
  box-shadow:
    0 20px 52px rgba(0, 0, 0, 0.55),
    0 0 0 1px color-mix(in srgb, var(--color-brand) 45%, transparent);
}

/* 书脊：贴在盒子**外侧棱**上、绕棱折进 Z 面的竖排标签；暗底高对比保证任意封面都可读 */
.cd__spine {
  position: absolute;
  top: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--cd-thick);
  height: 100%;
  padding: 10px 0;
  background: linear-gradient(90deg, rgba(0, 0, 0, 0.9), rgba(0, 0, 0, 0.62));
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 3px;
  writing-mode: vertical-rl;
  text-orientation: mixed;
}

/* 书脊挂在**外侧棱**上，并反向转平（与侧盒倾角抵消）：透视下仍是一条正对观众的
   竖排标签，曲名 / 艺术家读得清；若随盒体一起折进 Z 面，投影会压成一条线。 */
.cd--left .cd__spine {
  right: 100%;
  transform-origin: right center;
  transform: rotateY(calc(var(--cd-tilt) * -1));
}

.cd--right .cd__spine {
  left: 100%;
  transform-origin: left center;
  transform: rotateY(var(--cd-tilt));
}

/* 中心盒正对观众，只看正脸与光盘，不需要书脊 */
.cd--active .cd__spine {
  display: none;
}

/* 曲名与艺术家排成**同一列**（inline 流 + 「 · 」分隔），过长时整列截断；
   字号随盒体放大，竖屏手机上仍要保证可读，故下限取到能看清的尺寸。 */
.cd__spine-line {
  max-height: 100%;
  overflow: hidden;
  font-size: clamp(17px, 2.8vh, 34px);
  line-height: 1.15;
  white-space: nowrap;
  text-overflow: ellipsis;
}

.cd__spine-title {
  font-weight: 700;
  color: #fff;
}

.cd__spine-artist {
  font-weight: 500;
  color: color-mix(in srgb, var(--color-brand) 70%, #fff);
}

/* 光盘：仅中心盒，从右侧微微抽出、沉在正脸后面，靠虹彩渐变提示「正在播放」 */
.cd__disc {
  position: absolute;
  top: 50%;
  left: 50%;
  width: calc(var(--cd-size) * 0.94);
  height: calc(var(--cd-size) * 0.94);
  border-radius: 50%;
  transform: translate(-50%, -50%) translateX(calc(var(--cd-size) * 0.32))
    translateZ(calc(var(--cd-thick) / -2 - 2px));
  background:
    radial-gradient(circle at 50% 50%, #0b0b0b 0 13%, rgba(0, 0, 0, 0) 14%),
    radial-gradient(circle at 50% 50%, #cfd2d6 0 6%, rgba(0, 0, 0, 0) 7%),
    conic-gradient(from 210deg, #f6d365, #fda085, #a1c4fd, #c2e9fb, #d4a5ff, #f6d365);
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.5);
}

/* 极窄竖屏：一列放不下「曲名 · 艺术家」时只留曲名，保证字号够大且不溢出 */
@media (max-width: 380px) {
  .cd__spine-artist {
    display: none;
  }
}

/* 矮窗口（车机横屏）：盒体收紧，把纵向空间让给周围信息 */
@media (max-height: 520px) {
  .cd-flow {
    --cd-size: var(--cd-flow-size, min(46vh, 280px));
  }
}
</style>
