//! 逐样本淡入淡出增益（样本级包络）。
//!
//! 背景：rodio 0.19 的 `Sink::set_volume()` 并不逐样本改增益，而是通过
//! `periodic_access(Duration::from_millis(5), |src| amp.set_factor(...))`
//! 每 5ms 才把音量同步到 `Amplify` 节点。因此用 `set_volume()` 做渐变时，
//! 音量是以 5ms 为台阶跳变的；低端设备（车机）上这个台阶表现为
//! 「刺啦刺啦」的调制噪声，tick 越慢越明显。
//!
//! 本模块把增益下移到 `Source` 层：`GainSource` 在 `next()` 里逐样本读取
//! 增益并相乘，由引擎线程每次 tick 更新目标值。由于读取发生在音频回调的
//! 每次取样中，增益变化是逐样本连续的，彻底消除 5ms 台阶。
//!
//! 性能要点（车机弱 CPU 上至关重要）：
//! `get()` 每秒被调用 ~10 万次。绝大多数时间没有淡变，此时走**单次原子读**
//! 零开销路径；只有切歌的那几秒才进入带锁+时钟的斜坡插值路径。
//! 绝不能让常态播放承担锁/时钟开销——否则多开一个应用就会欠载断续。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use rodio::Source;

/// 可被音频线程与引擎线程共享的淡变增益句柄。
///
/// 内部是 f32 位模式的原子值，范围约定 0.0..=1.0（越界由调用方 clamp）。
/// 淡变包络状态：目标值 + 一段正在进行的线性斜坡。
///
/// 引擎 tick 每 10ms 更新一次目标；音频回调每个样本读 [`FadeGain::get()`] 时
/// 按时间在当前斜坡上插值，因此实际增益是**逐样本连续**的，而不是 10ms 台阶。
struct FadeState {
    value: f32,
    ramp: Option<Ramp>,
}

struct Ramp {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
}

#[derive(Clone)]
pub struct FadeGain {
    /// 常态增益（f32 位模式）。无淡变时 `get()` 只读这一个原子量。
    steady: Arc<AtomicU32>,
    /// 是否存在正在进行的淡变斜坡。false 时热路径完全绕开锁与时钟。
    fading: Arc<AtomicBool>,
    /// 斜坡代次。每次 `ramp_to` 递增，防止音频线程的「旧斜坡已结束」判断
    /// 误清掉刚装上的新斜坡标志（详见 `get()` 注释）。
    ramp_seq: Arc<AtomicU64>,
    /// 淡变状态（仅淡变期间访问）。放在 Arc 后便于 Clone 共享。
    state: Arc<RwLock<FadeState>>,
}

impl FadeGain {
    /// 以给定初始增益创建（通常 1.0 = 直通，0.0 = 静默）。
    pub fn new(initial: f32) -> Self {
        let safe = Self::safe(initial);
        Self {
            steady: Arc::new(AtomicU32::new(safe.to_bits())),
            fading: Arc::new(AtomicBool::new(false)),
            ramp_seq: Arc::new(AtomicU64::new(0)),
            state: Arc::new(RwLock::new(FadeState { value: safe, ramp: None })),
        }
    }

    /// 立即设置增益（淡变结束/关闭淡化）。设置后回到零开销常态路径。
    #[inline]
    pub fn set(&self, gain: f32) {
        let safe = Self::safe(gain);
        let bits = safe.to_bits();
        // 值未变且无淡变：完全跳过写锁（tick_fades(0) 每 tick 都调 set(1.0)）。
        if !self.fading.load(Ordering::Acquire)
            && self.steady.load(Ordering::Relaxed) == bits
        {
            return;
        }
        self.steady.store(bits, Ordering::Relaxed);
        // 先关标志再清状态：音频线程看到 false 后不再读 state，避免竞态。
        self.fading.store(false, Ordering::Release);
        self.ramp_seq.fetch_add(1, Ordering::AcqRel);
        let mut g = self.state.write().unwrap_or_else(|e| e.into_inner());
        g.value = safe;
        g.ramp = None;
    }

    /// 在 `duration_ms` 内从当前值平滑走到目标值。只在切歌期间调用。
    #[inline]
    pub fn ramp_to(&self, gain: f32, duration_ms: u64) {
        let safe = Self::safe(gain);
        let now = Instant::now();
        let mut g = self.state.write().unwrap_or_else(|e| e.into_inner());
        // 先用旧状态算起点，再写目标；顺序颠倒会让 from==to，斜坡失效。
        let from = Self::value_at(&g, now);
        g.value = safe;
        g.ramp = Some(Ramp {
            from,
            to: safe,
            started: now,
            duration: Duration::from_millis(duration_ms.max(1)),
        });
        self.steady.store(safe.to_bits(), Ordering::Relaxed);
        // 代次先递增再开标志：音频线程若在递增前读到旧 seq，就不会用旧斜坡的
        // finished 结论清掉本斜坡的 fading 标志。
        self.ramp_seq.fetch_add(1, Ordering::AcqRel);
        // 状态就绪后才开标志，保证音频线程读到标志时斜坡已可见。
        self.fading.store(true, Ordering::Release);
    }

    #[inline]
    fn safe(gain: f32) -> f32 {
        // NaN.clamp() 仍是 NaN，写入状态后音频线程会读到非预期增益；
        // 跨语言配置/IPC 异常时统一回落为静默，避免爆音或持续异常输出。
        if gain.is_finite() { gain.clamp(0.0, 1.0) } else { 0.0 }
    }

    #[inline]
    fn value_at(state: &FadeState, now: Instant) -> f32 {
        match &state.ramp {
            Some(r) => {
                let t = (now.duration_since(r.started).as_secs_f32()
                    / r.duration.as_secs_f32()).clamp(0.0, 1.0);
                r.from + (r.to - r.from) * t
            }
            None => state.value,
        }
    }

    /// 读取当前增益：常态单次原子读；仅淡变期间走锁+时钟插值。
    /// 斜坡走完后自清 `fading`，保证快路径**一定**会恢复（关键：否则一次淡入后永久慢路径）。
    #[inline]
    pub fn get(&self) -> f32 {
        if !self.fading.load(Ordering::Acquire) {
            return f32::from_bits(self.steady.load(Ordering::Relaxed));
        }
        // 先记录代次：引擎线程每 10ms 调一次 ramp_to，音频线程可能正拿着「上一条
        // 斜坡已结束」的结论。若不清代次就 CAS 关 fading，会把刚装上的新斜坡标志
        // 一并清掉，后续样本直接读到 steady（=目标值）→ 回到 10ms 台阶，
        // 在淡入淡出的几秒里表现为周期性「刺啦」噪声。
        let seq = self.ramp_seq.load(Ordering::Acquire);
        let now = Instant::now();
        let (value, finished) = {
            let g = self.state.read().unwrap_or_else(|e| e.into_inner());
            let finished = match &g.ramp {
                Some(r) => now.duration_since(r.started) >= r.duration,
                None => true,
            };
            (Self::value_at(&g, now), finished)
        };
        if finished && self.ramp_seq.load(Ordering::Acquire) == seq {
            // CAS 清标志：只有一个样本会成功，其他样本继续读到 fast path 或旧斜坡值（相同）。
            let _ = self.fading.compare_exchange(
                true,
                false,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
        }
        value
    }
}

/// 逐样本把增益乘到内层的 `Source<Item = i16>` 上。
///
/// 增益来自共享的 [`FadeGain`]，因此可以在播放中由引擎线程平滑驱动，
/// 而不经过 rodio `Sink::set_volume()` 的 5ms 批处理。
pub struct GainSource<S> {
    inner: S,
    gain: FadeGain,
}

impl<S> GainSource<S> {
    pub fn new(inner: S, gain: FadeGain) -> Self {
        Self { inner, gain }
    }
}

impl<S> Iterator for GainSource<S>
where
    S: Iterator<Item = i16>,
{
    type Item = i16;

    #[inline]
    fn next(&mut self) -> Option<i16> {
        let sample = self.inner.next()?;
        let gain = self.gain.get();
        // 常态 gain=1.0：直接透传，省掉浮点乘/取整/clamp。
        if gain >= 1.0 {
            return Some(sample);
        }
        let scaled = (sample as f32 * gain).round() as i32;
        Some(scaled.clamp(i16::MIN as i32, i16::MAX as i32) as i16)
    }
}

impl<S> Source for GainSource<S>
where
    S: Source<Item = i16>,
{
    #[inline]
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }

    #[inline]
    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    #[inline]
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

/// 响度归一化 DSP 增益句柄。
///
/// 与 [`FadeGain`] 分开：淡变增益限定 0..=1，响度增益可放大到 4.0。
/// 播放链中两者逐样本相乘，互不干扰：响度增益是常量（目标 LUFS 变化时平滑更新），
/// 淡变增益负责切歌包络。
/// 响度增益斜坡状态：只在目标 LUFS / 开关变化时短暂存在。
struct LoudnessRamp {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
}

struct LoudnessState {
    value: f32,
    ramp: Option<LoudnessRamp>,
}

#[derive(Clone)]
pub struct LoudnessGain {
    /// 常态增益（f32 位模式）。热路径只读这一个原子量。
    steady: Arc<AtomicU32>,
    /// 是否存在正在进行的响度增益斜坡。
    ramping: Arc<AtomicBool>,
    ramp_seq: Arc<AtomicU64>,
    state: Arc<RwLock<LoudnessState>>,
}

impl LoudnessGain {
    /// 目标 LUFS 变化后的平滑过渡时长：车机上避免跨曲/切模式时音量台阶。
    const RAMP_MS: u64 = 200;

    pub fn new(initial: f32) -> Self {
        let safe = Self::clamp_gain(initial);
        Self {
            steady: Arc::new(AtomicU32::new(safe.to_bits())),
            ramping: Arc::new(AtomicBool::new(false)),
            ramp_seq: Arc::new(AtomicU64::new(0)),
            state: Arc::new(RwLock::new(LoudnessState {
                value: safe,
                ramp: None,
            })),
        }
    }

    #[inline]
    pub fn set(&self, gain: f32) {
        let safe = Self::clamp_gain(gain);
        self.steady.store(safe.to_bits(), Ordering::Relaxed);
        self.ramping.store(false, Ordering::Release);
        self.ramp_seq.fetch_add(1, Ordering::AcqRel);
        let mut g = self.state.write().unwrap_or_else(|e| e.into_inner());
        g.value = safe;
        g.ramp = None;
    }

    /// 在 200ms 内从当前值平滑走到目标值，避免车机切曲时响度跳变。
    #[inline]
    pub fn ramp_to(&self, gain: f32) {
        let safe = Self::clamp_gain(gain);
        let now = Instant::now();
        let mut g = self.state.write().unwrap_or_else(|e| e.into_inner());
        let from = Self::value_at(&g, now);
        if (from - safe).abs() < 0.001 {
            // 目标与当前几乎相同：无需斜坡，直接落到稳态。
            // 必须先释放写锁——RwLock 不可重入，持锁调用 set()（内部再次
            // state.write()）会让音频/引擎同一线程自死锁，切歌卡死在
            // apply_loudness_gain()（归一化关闭时增益恒为 1.0，必现）。
            drop(g);
            self.set(safe);
            return;
        }
        g.value = safe;
        g.ramp = Some(LoudnessRamp {
            from,
            to: safe,
            started: now,
            duration: Duration::from_millis(Self::RAMP_MS),
        });
        self.steady.store(safe.to_bits(), Ordering::Relaxed);
        self.ramp_seq.fetch_add(1, Ordering::AcqRel);
        self.ramping.store(true, Ordering::Release);
    }

    #[inline]
    pub fn get(&self) -> f32 {
        if !self.ramping.load(Ordering::Acquire) {
            return f32::from_bits(self.steady.load(Ordering::Relaxed));
        }
        let seq = self.ramp_seq.load(Ordering::Acquire);
        let now = Instant::now();
        let (value, finished) = {
            let g = self.state.read().unwrap_or_else(|e| e.into_inner());
            let finished = match &g.ramp {
                Some(r) => now.duration_since(r.started) >= r.duration,
                None => true,
            };
            (Self::value_at(&g, now), finished)
        };
        if finished && self.ramp_seq.load(Ordering::Acquire) == seq {
            let _ = self.ramping.compare_exchange(
                true,
                false,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
        }
        value
    }

    #[inline]
    fn value_at(state: &LoudnessState, now: Instant) -> f32 {
        match &state.ramp {
            Some(r) => {
                let t = (now.duration_since(r.started).as_secs_f32()
                    / r.duration.as_secs_f32())
                .clamp(0.0, 1.0);
                r.from + (r.to - r.from) * t
            }
            None => state.value,
        }
    }

    #[inline]
    fn clamp_gain(gain: f32) -> f32 {
        if !gain.is_finite() {
            return 1.0;
        }
        // 与引擎 ±18/+12 dB 增益范围对应，避免极端曲目把听感推到失真/静音两端。
        gain.clamp(0.125, 4.0)
    }
}

/// 峰值限幅门限：-1 dBFS（线性满刻度约 0.89125）。
///
/// 归一化增益不再按峰值 1/peak 硬压（那会把 +6dB 压回 +1dB，等于取消归一化），
/// 因此削波保护下移到逐样本限幅：只有真正越过 -1dBFS 的采样被瞬时压低。
pub const PEAK_LIMIT_LINEAR: f32 = 0.891_250_9;

/// 与 i16 采样域对应的实际门限。
/// 归一化阈值 0.891 只能和 0..=1 的浮点采样比较；本链路是 i16 整数采样，
/// 必须换算到满刻度，否则任意非零采样都会被误判为超限并被压到接近静音。
const PEAK_LIMIT_CEILING: f32 = PEAK_LIMIT_LINEAR * i16::MAX as f32;

/// 限幅后的恢复时间（毫秒）：超限瞬时压低，之后在这段时间内线性回到目标增益。
/// 60ms 足够短（听感上接近瞬时，不会把整段音乐压低）也足够长（避免逐样本抖动
/// 产生失真/调制噪声）。
const PEAK_LIMIT_RECOVERY_MS: f32 = 60.0;

/// 限幅系数下限：极端叠加（增益 4x + 满刻度源）时最多压到 5%，
/// 再低已是静默边缘，无实际意义。
const MIN_LIMIT_FACTOR: f32 = 0.05;

/// 逐样本应用响度归一化增益（`Source<Item = i16>`），并内置峰值限幅。
pub struct LoudnessGainSource<S> {
    inner: S,
    gain: LoudnessGain,
    /// 限幅器当前附加系数（0.05..=1.0）。1.0 表示未限幅，可走零开销旁路。
    limit: f32,
    /// 每个采样允许恢复的系数增量（60ms 线性恢复，已按采样率与声道数换算）。
    recovery_step: f32,
}

impl<S> LoudnessGainSource<S>
where
    S: Source<Item = i16>,
{
    pub fn new(inner: S, gain: LoudnessGain) -> Self {
        // sample_rate() 是每声道帧率，而 next() 每次吐一个交错采样，
        // 故乘上声道数才是每秒被调用的次数。
        let rate = inner.sample_rate().max(1) as f32;
        let channels = inner.channels().max(1) as f32;
        let samples_per_recovery = rate * channels * (PEAK_LIMIT_RECOVERY_MS / 1000.0);
        Self {
            inner,
            gain,
            limit: 1.0,
            recovery_step: 1.0 / samples_per_recovery.max(1.0),
        }
    }
}

impl<S> Iterator for LoudnessGainSource<S>
where
    S: Iterator<Item = i16>,
{
    type Item = i16;

    #[inline]
    fn next(&mut self) -> Option<i16> {
        let sample = self.inner.next()?;
        let gain = self.gain.get();
        // 零开销旁路：未启用归一化（gain==1.0）且限幅器已完全恢复，直接透传。
        // 注意 LoudnessGain 可放大到 >1.0，必须精确等于 1.0 才旁路。
        if gain == 1.0 && self.limit == 1.0 {
            return Some(sample);
        }
        // 恢复：限幅压下去之后按每采样步长线性回升（60ms 内回到 1.0）
        if self.limit < 1.0 {
            self.limit = (self.limit + self.recovery_step).min(1.0);
        }
        let scaled = sample as f32 * gain * self.limit;
        let level = scaled.abs();
        if level > PEAK_LIMIT_CEILING {
            // 瞬时压低：把本采样恰好压到门限，并把限幅系数记下来供后续恢复
            let over = PEAK_LIMIT_CEILING / level;
            self.limit = (self.limit * over).clamp(MIN_LIMIT_FACTOR, 1.0);
            let limited = scaled * over;
            let rounded = limited.round();
            return Some(rounded.clamp(i16::MIN as f32, i16::MAX as f32) as i16);
        }
        Some(scaled.round() as i16)
    }
}

impl<S> Source for LoudnessGainSource<S>
where
    S: Source<Item = i16>,
{
    #[inline]
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }

    #[inline]
    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    #[inline]
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

/// 等功率交叉淡化在进度 t（0..1）处的新旧增益对。
///
/// 旧曲返回 `from * cos(t·π/2)`，新曲返回 `sin(t·π/2)`：
/// t=0 时旧曲保持起点增益、新曲静默；t=1 时旧曲静默、新曲满增益；
/// 中点两者约 0.707，平方和为 1（等功率），避免等幅叠加的 -3dB 响度凹陷。
/// `from` 为切歌瞬间旧曲当前包络值（0..=1），使其从任意淡入进度都能平滑接续。
#[inline]
pub fn crossfade_gains(t: f32, from: f32) -> (f32, f32) {
    crossfade_gains_curve(t, from, 0)
}

/// 按曲线类型取交叉淡化增益对。
/// curve: 0=等功率(cos/sin)，1=等幅(1-t/t)，2=快速切歌(smoothstep 平方)。
#[inline]
pub fn crossfade_gains_curve(t: f32, from: f32, curve: u8) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    let from = from.clamp(0.0, 1.0);
    match curve {
        1 => (from * (1.0 - t), t),
        2 => {
            // 快速：用 t² 让重叠区更短，中点 old=0.25/new=0.25（响度凹陷但切歌干脆）
            let o = 1.0 - t * t;
            let n = t * t;
            (from * o, n)
        }
        _ => {
            let angle = t * std::f32::consts::FRAC_PI_2;
            (from * angle.cos(), angle.sin())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_source_applies_sample_level_gain() {
        let gain = FadeGain::new(0.0);
        let samples = vec![1000i16, -1000, 1000, -1000];
        let src = rodio::buffer::SamplesBuffer::new(1, 44100, samples.clone());
        let mut gated = GainSource::new(src, gain.clone());

        // gain=0 → 全静音
        let out: Vec<i16> = gated.by_ref().collect();
        assert!(out.iter().all(|s| *s == 0), "gain 0 must mute: {out:?}");
        drop(gated);

        // 运行中把 gain 改成 1 → 后续样本直通（证明增益是动态读取、逐样本生效）
        gain.set(1.0);
        let src = rodio::buffer::SamplesBuffer::new(1, 44100, samples.clone());
        let gated = GainSource::new(src, gain.clone());
        let out: Vec<i16> = gated.collect();
        assert_eq!(out, samples, "gain 1 must pass through: {out:?}");
    }

    #[test]
    fn ramp_to_interpolates_per_sample() {
        let gain = FadeGain::new(0.0);
        // 100ms 斜坡到 1.0：中途读取应落在 0 与 1 之间，而不是阶跃到目标。
        gain.ramp_to(1.0, 100);
        let mid = gain.get();
        assert!(mid >= 0.0 && mid < 1.0, "ramp must not snap: {mid}");
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!((gain.get() - 1.0).abs() < 1e-6, "ramp must reach target: {}", gain.get());

        // 斜坡进行中改目标：新起点应是当前值，不是上一个目标（连续性）。
        gain.set(0.0);
        gain.ramp_to(1.0, 100);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let before = gain.get();
        gain.ramp_to(0.0, 100);
        let after = gain.get();
        assert!((after - before).abs() < 0.05, "retarget must be continuous: {before} -> {after}");
    }

    #[test]
    fn fading_flag_resets_after_ramp_completes() {
        let gain = FadeGain::new(0.0);
        gain.ramp_to(1.0, 20);
        assert!(gain.fading.load(Ordering::Relaxed), "fading set during ramp");
        std::thread::sleep(std::time::Duration::from_millis(40));
        // get() 应在斜坡到期后自清标志，恢复零开销常态路径
        assert!((gain.get() - 1.0).abs() < 1e-6);
        assert!(!gain.fading.load(Ordering::Relaxed), "fading must reset after ramp");
    }

    #[test]
    fn fade_gain_rejects_non_finite_values() {
        let gain = FadeGain::new(1.0);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            gain.set(bad);
            assert_eq!(gain.get(), 0.0, "non-finite gain must fall back to silence");
        }
        gain.set(0.5);
        assert_eq!(gain.get(), 0.5);
    }

    #[test]
    fn gain_source_clamps_no_overflow() {
        let gain = FadeGain::new(1.0);
        let src = rodio::buffer::SamplesBuffer::new(1, 44100, vec![i16::MAX, i16::MIN]);
        let out: Vec<i16> = GainSource::new(src, gain).collect();
        assert_eq!(out, vec![i16::MAX, i16::MIN]);
    }

    #[test]
    fn loudness_gain_can_amplify_and_clamp() {
        let gain = LoudnessGain::new(2.0);
        let src = rodio::buffer::SamplesBuffer::new(1, 44100, vec![1000, -1000]);
        let out: Vec<i16> = LoudnessGainSource::new(src, gain.clone()).collect();
        assert_eq!(out, vec![2000, -2000]);

        gain.set(0.0);
        assert_eq!(gain.get(), 0.125, "loudness gain must stay in safe range");
        gain.set(99.0);
        assert_eq!(gain.get(), 4.0, "loudness gain must stay in safe range");
    }

    #[test]
    fn loudness_limiter_never_exceeds_peak_ceiling() {
        // 满刻度源 + 4x 增益（极限放大）：必须被限幅器压在 -1dBFS 门限内，
        // 不允许出现接近 i16::MAX 的削波样本。
        let gain = LoudnessGain::new(4.0);
        let src = rodio::buffer::SamplesBuffer::new(
            1,
            44100,
            vec![i16::MAX, i16::MIN, 32000, -32000, 0],
        );
        let out: Vec<i16> = LoudnessGainSource::new(src, gain).collect();
        let ceiling = (PEAK_LIMIT_LINEAR * i16::MAX as f32).ceil() as i32 + 1;
        for s in &out {
            assert!(
                (*s as i32).abs() <= ceiling,
                "limited sample must stay under -1dBFS ceiling: {out:?}"
            );
        }
        assert_eq!(out[4], 0, "silence must stay silent: {out:?}");
    }

    #[test]
    fn loudness_gain_above_one_does_not_overflow() {
        // gain > 1.0 且源已接近满刻度：不得溢出为反相噪声（wrapping）或贴死 i16 边界
        let gain = LoudnessGain::new(2.0);
        let src = rodio::buffer::SamplesBuffer::new(1, 44100, vec![i16::MAX, i16::MIN]);
        let out: Vec<i16> = LoudnessGainSource::new(src, gain).collect();
        assert!(out[0] > 0, "positive sample must stay positive: {out:?}");
        assert!(out[1] < 0, "negative sample must stay negative: {out:?}");
        assert!(out[0] < i16::MAX, "amplified loud sample must be limited: {out:?}");
    }

    #[test]
    fn loudness_limiter_recovers_within_recovery_window() {
        // 一次超限后，紧邻的后续样本应仍被压低（限幅系数未恢复），
        // 而在恢复窗口结束后应回到正常增益。
        let gain = LoudnessGain::new(2.0);
        // 2000 * 2 = 4000 远低于门限；用 20000*2=40000 触发限幅
        let mut samples = vec![20000i16];
        samples.extend(std::iter::repeat(1000i16).take(20));
        let src = rodio::buffer::SamplesBuffer::new(1, 44100, samples);
        let out: Vec<i16> = LoudnessGainSource::new(src, gain).collect();
        // 触发限幅后的第一个样本（1000 * 2 * limit）必须小于 2000
        assert!(out[1] < 2000, "post-limit sample must be ducked: {out:?}");
        // 恢复窗口很短（60ms @44.1k ≈ 2646 采样），这里样本数远小于窗口，
        // 因此仍应处于恢复中：单调不减但仍小于目标值
        assert!(out[20] > out[1], "limit factor must recover: {out:?}");
    }

    #[test]
    fn loudness_source_bypasses_when_unity_gain() {
        // gain == 1.0 且未限幅：逐样本精确透传（零开销旁路）
        let gain = LoudnessGain::new(1.0);
        let samples = vec![0i16, 1234, -1234, i16::MAX, i16::MIN];
        let src = rodio::buffer::SamplesBuffer::new(1, 44100, samples.clone());
        let out: Vec<i16> = LoudnessGainSource::new(src, gain).collect();
        assert_eq!(out, samples, "unity gain must pass through verbatim");
    }

    #[test]
    fn crossfade_curves_have_distinct_midpoints() {
        let (power_o, power_n) = crossfade_gains_curve(0.5, 1.0, 0);
        assert!((power_o - 0.7071068).abs() < 1e-5, "equal power: {power_o}");
        assert!((power_n - 0.7071068).abs() < 1e-5, "equal power: {power_n}");

        let (gain_o, gain_n) = crossfade_gains_curve(0.5, 1.0, 1);
        assert!((gain_o - 0.5).abs() < 1e-6, "equal gain: {gain_o}");
        assert!((gain_n - 0.5).abs() < 1e-6, "equal gain: {gain_n}");

        let (fast_o, fast_n) = crossfade_gains_curve(0.5, 1.0, 2);
        assert!((fast_o - 0.75).abs() < 1e-6, "fast: {fast_o}");
        assert!((fast_n - 0.25).abs() < 1e-6, "fast: {fast_n}");
    }

    #[test]
    fn crossfade_is_equal_power_and_monotonic() {
        // 端点：t=0 旧满新静，t=1 旧静新满
        let (o0, n0) = crossfade_gains(0.0, 1.0);
        assert!(o0.abs() - 1.0 < 1e-6 && n0.abs() < 1e-6, "start: {o0},{n0}");
        let (o1, n1) = crossfade_gains(1.0, 1.0);
        assert!(o1.abs() < 1e-6 && (n1 - 1.0).abs() < 1e-6, "end: {o1},{n1}");

        // 中点等功率：o² + n² == 1（from=1），且两者相等 ≈0.707
        let (om, nm) = crossfade_gains(0.5, 1.0);
        assert!((om * om + nm * nm - 1.0).abs() < 1e-6, "equal power: {om},{nm}");

        // 全区间等功率、单调（旧曲递减、新曲递增）
        let mut prev_o = 1.0f32;
        let mut prev_n = 0.0f32;
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            let (o, n) = crossfade_gains(t, 1.0);
            assert!((o * o + n * n - 1.0).abs() < 1e-5, "power at {t}: {o},{n}");
            assert!(o <= prev_o + 1e-6, "old must decrease at {t}");
            assert!(n >= prev_n - 1e-6, "new must increase at {t}");
            prev_o = o;
            prev_n = n;
        }

        // from<1（淡入中途被切歌）：旧曲起点被 from 缩放，新曲不受影响
        let (oh, nh) = crossfade_gains(0.0, 0.4);
        assert!((oh - 0.4).abs() < 1e-6 && nh.abs() < 1e-6, "from=0.4: {oh},{nh}");
    }

    #[test]
    fn loudness_gain_ramp_is_smooth_and_clamped() {
        let g = LoudnessGain::new(1.0);
        g.ramp_to(2.0);
        let v = g.get();
        assert!(v >= 1.0 && v <= 2.0, "ramp must stay inside: {v}");
        g.set(f32::NAN);
        assert_eq!(g.get(), 1.0, "non-finite gain falls back to unity");
        g.set(100.0);
        assert_eq!(g.get(), 4.0, "upper gain is clamped");
        g.set(-100.0);
        assert_eq!(g.get(), 0.125, "lower gain is clamped");
    }

    #[test]
    fn loudness_ramp_to_same_value_does_not_deadlock() {
        // 归一化关闭时增益恒为 1.0，切歌调用 ramp_to(1.0) 走「目标≈当前」分支。
        // 旧实现在持有 state 写锁时调用 set()（内部再次写锁）→ 同一线程自死锁。
        // 放到独立线程 + 超时，避免回归时挂死整个测试进程。
        let g = LoudnessGain::new(1.0);
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = g.clone();
        std::thread::spawn(move || {
            worker.ramp_to(1.0);
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "ramp_to(same value) must not deadlock on the state lock"
        );
        assert_eq!(g.get(), 1.0);
    }
}
