//! 自适应 EQ：LMS 滤波器核心 + 频段增益跟踪控制器。
//!
//! 设计约束（实时音频）：
//! - `LmsFilter::process` 是逐特征帧调用的小定点数运算，无分配、无锁、无系统调用；
//! - `AdaptiveEq::observe` 由音频线程在 512 样本批上调用，只更新预分配状态；
//! - 配置热更新只允许在引擎控制线程调用 `set_config`，音频线程只读到已提交的状态；
//! - 增益变化最终写回 Biquad 系数时仍走既有的 `retune` 斜坡，不重置 IIR 状态。
//!
//! 注意：本模块不是 `player::adaptive`（那是性能档位学习），两者互不依赖。

use serde::{Deserialize, Serialize};

/// LMS 收敛参数的最小/最大限幅。阶数上限 16 足以覆盖 10 段 EQ 的平滑跟踪，
/// 再高只增加音频线程预算而不改善听感。
pub const LMS_MIN_ORDER: usize = 1;
pub const LMS_MAX_ORDER: usize = 16;
pub const LMS_MIN_STEP: f32 = 0.0005;
pub const LMS_MAX_STEP: f32 = 0.25;

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// LMS 收敛参数。
///
/// - `step_size` μ：越大收敛越快，过大产生权重抖动；默认 0.02 在 10~100ms 量级稳定跟踪；
/// - `filter_order` M：抽头数（参考历史帧数），越大对短时谱波动越平滑；
/// - `leak`：每帧权重泄漏（0=纯 LMS，>0 为泄漏 LMS），抑制长时间漂移；
/// - `max_weight`：单抽头权重上限，防止目标突变时冲出安全增益。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LmsConfig {
    pub step_size: f32,
    pub filter_order: usize,
    pub leak: f32,
    pub max_weight: f32,
}

impl Default for LmsConfig {
    fn default() -> Self {
        Self {
            step_size: 0.02,
            filter_order: 4,
            leak: 0.0005,
            max_weight: 8.0,
        }
    }
}

impl LmsConfig {
    /// 把所有外部输入钳到安全范围；非法值回落默认值（不 panic、不中断音频流）。
    pub fn normalized(self) -> Self {
        Self {
            step_size: finite_or(self.step_size, Self::default().step_size)
                .clamp(LMS_MIN_STEP, LMS_MAX_STEP),
            filter_order: self.filter_order.clamp(LMS_MIN_ORDER, LMS_MAX_ORDER),
            leak: finite_or(self.leak, Self::default().leak).clamp(0.0, 0.05),
            max_weight: finite_or(self.max_weight, Self::default().max_weight).clamp(1.0, 16.0),
        }
    }
}

/// 单通道 LMS 自适应滤波器（FIR 结构与最陡下降权重更新）。
///
/// 输入接口：`process(input, desired)`
/// - `input` x(n)：本帧归一化特征（本实现为某频段能量 / 全带 RMS）；
/// - `desired` d(n)：目标特征（目标曲线换算的该段相对能量，1.0 = 不改变）。
/// 输出接口：`process` 返回滤波器预测 y(n) = w·x；`gain_linear()` 返回
/// 权重的稳态增益估计（用于换算 EQ 频段增益偏移）。
///
/// 更新公式：e(n)=d(n)-y(n)，w(i)←leak·w(i)+μ·e(n)·x(n-i)。
#[derive(Debug, Clone)]
pub struct LmsFilter {
    config: LmsConfig,
    weights: Vec<f32>,
    /// 环形历史：`history[pos]` 为当前帧，`pos-1` 为上一帧。
    history: Vec<f32>,
    pos: usize,
}

impl LmsFilter {
    pub fn new(config: LmsConfig) -> Self {
        let config = config.normalized();
        let order = config.filter_order;
        Self {
            config,
            // 初始权重置 1/order，使 sum(w)=1（等价于 0dB，不改变用户曲线）。
            weights: vec![1.0 / order as f32; order],
            history: vec![0.0; order],
            pos: 0,
        }
    }

    pub fn config(&self) -> LmsConfig {
        self.config
    }

    /// 运行中热更新收敛参数：阶数变化只保留重叠抽头，不清零已学到的增益。
    pub fn set_config(&mut self, config: LmsConfig) {
        let next = config.normalized();
        if next.filter_order != self.weights.len() {
            let old_weights = std::mem::take(&mut self.weights);
            let old_history = std::mem::take(&mut self.history);
            let keep = old_weights.len().min(next.filter_order);
            self.weights = vec![1.0 / next.filter_order as f32; next.filter_order];
            self.history = vec![0.0; next.filter_order];
            self.weights[..keep].copy_from_slice(&old_weights[..keep]);
            self.history[..keep].copy_from_slice(&old_history[..keep]);
            self.pos %= next.filter_order;
        }
        self.config = next;
    }

    /// 处理一帧并返回预测值 y(n)。纯数值运算，热路径无分配。
    #[inline]
    pub fn process(&mut self, input: f32, desired: f32) -> f32 {
        let x = finite_or(input, 0.0).clamp(-8.0, 8.0);
        let d = finite_or(desired, 1.0).clamp(-8.0, 8.0);
        let order = self.config.filter_order;
        self.history[self.pos] = x;

        let mut y = 0.0_f32;
        for i in 0..order {
            let idx = (self.pos + order - i) % order;
            y += self.weights[i] * self.history[idx];
        }
        let error = d - y;
        let mu = self.config.step_size;
        let leak = 1.0 - self.config.leak;
        for i in 0..order {
            let idx = (self.pos + order - i) % order;
            let w = self.weights[i] * leak + mu * error * self.history[idx];
            self.weights[i] = w
                .clamp(-self.config.max_weight, self.config.max_weight)
                .max(0.0);
        }
        self.pos = (self.pos + 1) % order;
        y
    }

    /// 权重和 = 稳态增益估计。钳到 0.25..4.0（-12..+12 dB），
    /// 与 EQ 单段 ±15dB 范围留余量，避免自适应阶段冲到极端增益。
    #[inline]
    pub fn gain_linear(&self) -> f32 {
        let sum: f32 = self.weights.iter().sum();
        if !sum.is_finite() {
            return 1.0;
        }
        sum.clamp(0.25, 4.0)
    }

    pub fn weights(&self) -> &[f32] {
        &self.weights
    }
}

/// 自动 EQ 配置。作为 `EqConfig` 的可选字段随既有 `player_set_eq` 下发，
/// 也可通过 `player_set_auto_eq` 单独热更新。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoEqConfig {
    /// 自动模式总开关；关闭时控制器完全旁通且不占用 DSP 预算。
    pub enabled: bool,
    /// 步长 μ（0.0005~0.25）
    pub step_size: f32,
    /// LMS 抽头数（1~16）
    pub filter_order: usize,
    /// 泄漏系数（0~0.05）
    pub leak: f32,
    /// 目标曲线强度：0=完全跟随用户曲线，1=完全套用目标曲线
    pub strength: f32,
    /// 单段允许的最大增益偏移（dB）
    pub max_gain_db: f32,
    /// 单段允许的最小增益偏移（dB）
    pub min_gain_db: f32,
    /// 自适应更新周期（ms）：20~1000，默认 100ms（约每 4410 样本一次）
    pub adapt_interval_ms: u32,
    /// 目标曲线（dB/频段），长度不足时其余段按 0dB；为空即平直目标。
    pub target_curve_db: Vec<f32>,
}

impl Default for AutoEqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            step_size: LmsConfig::default().step_size,
            filter_order: LmsConfig::default().filter_order,
            leak: LmsConfig::default().leak,
            strength: 0.6,
            max_gain_db: 6.0,
            min_gain_db: -6.0,
            adapt_interval_ms: 100,
            target_curve_db: Vec::new(),
        }
    }
}

impl AutoEqConfig {
    pub fn normalized(mut self) -> Self {
        let lms = LmsConfig {
            step_size: self.step_size,
            filter_order: self.filter_order,
            leak: self.leak,
            max_weight: 8.0,
        }
        .normalized();
        self.step_size = lms.step_size;
        self.filter_order = lms.filter_order;
        self.leak = lms.leak;
        self.strength = finite_or(self.strength, 0.6).clamp(0.0, 1.0);
        self.max_gain_db = finite_or(self.max_gain_db, 6.0).clamp(0.0, 15.0);
        self.min_gain_db = finite_or(self.min_gain_db, -6.0).clamp(-15.0, 0.0);
        self.adapt_interval_ms = self.adapt_interval_ms.clamp(20, 1000);
        for db in &mut self.target_curve_db {
            *db = finite_or(*db, 0.0).clamp(-15.0, 15.0);
        }
        self
    }

    fn lms_config(&self) -> LmsConfig {
        LmsConfig {
            step_size: self.step_size,
            filter_order: self.filter_order,
            leak: self.leak,
            max_weight: 8.0,
        }
    }
}

/// 每频段一阶带通包络检测器：两只一阶低通相减，得到该中心频率附近的能量。
#[derive(Debug, Clone)]
struct BandDetector {
    alpha_low: f32,
    alpha_high: f32,
    low: f32,
    high: f32,
}

impl BandDetector {
    fn new(freq: f32, sample_rate: u32) -> Self {
        let nyquist = (sample_rate as f32 * 0.5).max(1.0);
        let f = freq.clamp(20.0, nyquist * 0.9);
        let low_f = (f / 1.5).max(10.0);
        let high_f = (f * 1.5).min(nyquist * 0.95);
        let alpha = |cutoff: f32| {
            (1.0 - (-2.0 * std::f32::consts::PI * cutoff / sample_rate as f32).exp()).clamp(0.0, 1.0)
        };
        Self {
            alpha_low: alpha(low_f),
            alpha_high: alpha(high_f),
            low: 0.0,
            high: 0.0,
        }
    }

    #[inline]
    fn feed(&mut self, x: f32) -> f32 {
        self.low += self.alpha_low * (x - self.low);
        self.high += self.alpha_high * (x - self.high);
        self.high - self.low
    }

    fn retune(&mut self, freq: f32, sample_rate: u32) {
        let next = Self::new(freq, sample_rate);
        // 保留包络状态，只更新系数：采样率变化时避免幅度台阶。
        self.alpha_low = next.alpha_low;
        self.alpha_high = next.alpha_high;
    }
}

/// 自适应 EQ 控制器：观测频段能量 → LMS 跟踪 → 输出相对增益偏移（dB）。
///
/// 该结构由音频线程持有，但配置更新只在引擎控制线程执行；两者通过
/// `EngineCommand::SetEq` 串行化，不共享可变引用。
#[derive(Debug, Clone)]
pub struct AdaptiveEq {
    config: AutoEqConfig,
    sample_rate: u32,
    filters: Vec<LmsFilter>,
    detectors: Vec<BandDetector>,
    band_rms: Vec<f32>,
    /// 观测批次的能量累加暂存，预分配后复用，避免音频线程分配。
    scratch: Vec<f32>,
    full_rms: f32,
    sample_count: usize,
    interval_samples: usize,
    gains_db: Vec<f32>,
}

impl AdaptiveEq {
    pub fn new(config: &AutoEqConfig, freqs: &[f32], sample_rate: u32) -> Self {
        let config = config.clone().normalized();
        let filters = (0..freqs.len())
            .map(|_| LmsFilter::new(config.lms_config()))
            .collect();
        let detectors = freqs
            .iter()
            .map(|f| BandDetector::new(*f, sample_rate))
            .collect();
        let interval = (sample_rate as f64 * config.adapt_interval_ms as f64 / 1000.0)
            .round()
            .max(1.0) as usize;
        Self {
            gains_db: vec![0.0; freqs.len()],
            config,
            sample_rate,
            filters,
            detectors,
            band_rms: vec![0.0; freqs.len()],
            scratch: vec![0.0; freqs.len()],
            full_rms: 0.0,
            sample_count: 0,
            interval_samples: interval,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn config(&self) -> &AutoEqConfig {
        &self.config
    }

    /// 热更新：目标曲线/步长/阶数/强度可运行中调整；保留已学到的权重与包络状态。
    pub fn set_config(&mut self, config: &AutoEqConfig, freqs: &[f32], sample_rate: u32) {
        let next = config.clone().normalized();
        if next.filter_order != self.config.filter_order
            || next.step_size != self.config.step_size
            || next.leak != self.config.leak
        {
            for f in &mut self.filters {
                f.set_config(next.lms_config());
            }
        }
        if next.target_curve_db.len() != self.config.target_curve_db.len() {
            if self.filters.len() != freqs.len() {
                self.filters = (0..freqs.len())
                    .map(|_| LmsFilter::new(next.lms_config()))
                    .collect();
                self.detectors = freqs
                    .iter()
                    .map(|f| BandDetector::new(*f, sample_rate))
                    .collect();
                self.band_rms = vec![0.0; freqs.len()];
                self.gains_db = vec![0.0; freqs.len()];
            }
        }
        if sample_rate != self.sample_rate {
            for (detector, freq) in self.detectors.iter_mut().zip(freqs.iter()) {
                detector.retune(*freq, sample_rate);
            }
            self.sample_rate = sample_rate;
        }
        self.interval_samples = (sample_rate as f64 * next.adapt_interval_ms as f64 / 1000.0)
            .round()
            .max(1.0) as usize;
        self.config = next;
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32, freqs: &[f32]) {
        if sample_rate == self.sample_rate {
            return;
        }
        for (detector, freq) in self.detectors.iter_mut().zip(freqs.iter()) {
            detector.retune(*freq, sample_rate);
        }
        self.sample_rate = sample_rate;
        self.interval_samples = (sample_rate as f64 * self.config.adapt_interval_ms as f64 / 1000.0)
            .round()
            .max(1.0) as usize;
    }

    /// 观测一批交错 i16 样本（只读输入，不修改样本）。
    /// 只累加能量，不做增益写入；达到周期后由 `adapt_due()` 统一更新。
    #[inline]
    pub fn observe(&mut self, samples: &[i16], channels: usize) {
        if !self.config.enabled || self.filters.is_empty() {
            return;
        }
        let ch = channels.max(1);
        let frames = samples.len() / ch;
        if frames == 0 {
            return;
        }
        let mut full_sum = 0.0_f32;
        for slot in self.scratch.iter_mut() {
            *slot = 0.0;
        }
        for frame in samples.chunks_exact(ch) {
            let x = frame[0] as f32 / 32768.0;
            full_sum += x * x;
            for (b, detector) in self.detectors.iter_mut().enumerate() {
                let band = detector.feed(x);
                self.scratch[b] += band * band;
            }
        }
        let inv = 1.0 / frames as f32;
        self.full_rms = (full_sum * inv).sqrt();
        for (slot, sum) in self.band_rms.iter_mut().zip(self.scratch.iter()) {
            *slot = (sum * inv).sqrt();
        }
        self.sample_count += frames;
    }

    /// 若到达自适应周期则执行一次 LMS 更新。返回本周期是否修改了增益。
    pub fn adapt_due(&mut self) -> bool {
        if !self.config.enabled || self.sample_count < self.interval_samples {
            return false;
        }
        self.sample_count = 0;
        self.adapt_now();
        true
    }

    /// 直接按已观测特征更新一次（单测与手动触发用）。
    pub fn adapt_now(&mut self) {
        if !self.config.enabled || self.filters.is_empty() {
            return;
        }
        let norm = self.full_rms + 1e-6;
        let strength = self.config.strength;
        let clamp_db = |db: f32| db.clamp(self.config.min_gain_db, self.config.max_gain_db);
        for i in 0..self.filters.len() {
            let x = (self.band_rms[i] / norm).clamp(0.0, 4.0);
            let target_db = self
                .config
                .target_curve_db
                .get(i)
                .copied()
                .unwrap_or(0.0)
                * strength;
            // 期望 = 当前特征 × 目标增益；这样权重和直接收敛到目标线性增益，
            // +6dB 目标即 sum(w)≈2，-6dB 目标即 sum(w)≈0.5。
            let desired = x * db_to_linear(target_db);
            self.filters[i].process(x, desired);
            let gain_db = 20.0 * self.filters[i].gain_linear().log10();
            self.gains_db[i] = clamp_db(gain_db).max(self.config.min_gain_db);
        }
    }

    /// 返回叠加到用户曲线上的 dB 偏移（按频段索引）。
    #[inline]
    pub fn gain_offset_db(&self, band: usize) -> f32 {
        if !self.config.enabled {
            return 0.0;
        }
        self.gains_db.get(band).copied().unwrap_or(0.0)
    }

    /// 当前自适应增益偏移快照（调试 / UI 回显用）。
    pub fn gains_db(&self) -> &[f32] {
        &self.gains_db
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lms_converges_to_constant_target() {
        let mut lms = LmsFilter::new(LmsConfig {
            step_size: 0.05,
            filter_order: 2,
            ..LmsConfig::default()
        });
        for _ in 0..600 {
            lms.process(0.5, 1.0);
        }
        assert!(
            (lms.gain_linear() - 2.0).abs() < 0.08,
            "LMS 应收敛到 d/x=2，实际 {}",
            lms.gain_linear()
        );
    }

    #[test]
    fn lms_hot_reload_preserves_learned_weights() {
        let mut lms = LmsFilter::new(LmsConfig::default());
        for _ in 0..200 {
            lms.process(0.5, 1.0);
        }
        let before = lms.gain_linear();
        lms.set_config(LmsConfig {
            filter_order: 8,
            step_size: 0.01,
            ..LmsConfig::default()
        });
        assert_eq!(lms.weights().len(), 8);
        assert!(
            (lms.gain_linear() - before).abs() < 0.6,
            "热更新阶数不应清空已学增益: {before} -> {}",
            lms.gain_linear()
        );
    }

    #[test]
    fn lms_config_is_clamped_and_non_finite_safe() {
        let cfg = LmsConfig {
            step_size: f32::NAN,
            filter_order: 999,
            leak: -1.0,
            max_weight: f32::INFINITY,
        }
        .normalized();
        assert!(cfg.step_size.is_finite() && cfg.step_size > 0.0);
        assert_eq!(cfg.filter_order, LMS_MAX_ORDER);
        assert!(cfg.leak >= 0.0);
        assert!(cfg.max_weight.is_finite());
    }

    #[test]
    fn adaptive_eq_tracks_target_and_follows_change() {
        let cfg = AutoEqConfig {
            enabled: true,
            strength: 1.0,
            target_curve_db: vec![6.0, -6.0],
            max_gain_db: 12.0,
            min_gain_db: -12.0,
            step_size: 0.08,
            ..AutoEqConfig::default()
        };
        let mut eq = AdaptiveEq::new(&cfg, &[100.0, 3000.0], 48000);
        for _ in 0..300 {
            eq.band_rms[0] = 0.1;
            eq.band_rms[1] = 0.1;
            eq.full_rms = 0.2;
            eq.adapt_now();
        }
        assert!(eq.gains_db()[0] > 3.0, "目标 +6dB 应产生正偏移: {:?}", eq.gains_db());
        assert!(eq.gains_db()[1] < -3.0, "目标 -6dB 应产生负偏移: {:?}", eq.gains_db());

        // 热更新目标曲线：运行中改为平直，权重应逐步回到 0dB 附近而不重置滤波器。
        let flat = AutoEqConfig {
            target_curve_db: vec![0.0, 0.0],
            ..cfg
        };
        eq.set_config(&flat, &[100.0, 3000.0], 48000);
        for _ in 0..800 {
            eq.adapt_now();
        }
        assert!(
            eq.gains_db().iter().all(|g| g.abs() < 1.5),
            "目标变化后应平滑收敛回平直: {:?}",
            eq.gains_db()
        );
    }

    #[test]
    fn adaptive_eq_disabled_is_free() {
        let cfg = AutoEqConfig::default();
        let mut eq = AdaptiveEq::new(&cfg, &[1000.0], 44100);
        let samples = vec![1000i16; 64];
        eq.observe(&samples, 1);
        assert!(!eq.adapt_due());
        assert_eq!(eq.gain_offset_db(0), 0.0);
    }
}
