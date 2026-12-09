//! 真峰值限制器（True Peak Limiter）：EQ 之后的最后一级保护。
//!
//! 与旧实现的 `soft_clip` 不同，这里按**峰值包络**预测过载并施加增益衰减，
//! 而不是把超过 0 dBFS 的样本硬压成方波。检测器即时跟随上升，按 `release_ms`
//! 缓慢恢复；增益先压后放，避免多段 EQ 提升后尾部出现连续削波。
//!
//! 状态挂在共享 `EqProcessor` 上：所有播放链路（原生 / ffmpeg / SACD）都经过
//! EQ 节点，因此限制器自动覆盖全平台，无需在每条链上再插一个 Source。

use serde::{Deserialize, Serialize};

/// 限制器配置（前端 camelCase 对齐）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimiterConfig {
    /// 是否启用（默认开启；关闭后完全直通）
    pub enabled: bool,
    /// 阈值 dBFS（-12 ~ 0，默认 -1）
    pub threshold_db: f32,
    /// 增益恢复时间（ms，20 ~ 500，默认 80）
    pub release_ms: f32,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_db: -1.0,
            release_ms: 80.0,
        }
    }
}

/// 限制器运行状态与统计（供前端削波指示）。
#[derive(Debug, Clone, Copy, Default)]
pub struct LimiterStatus {
    /// 当前增益衰减量（dB，0 表示未工作）
    pub reduction_db: f32,
    /// 最近 500ms 内是否发生削波
    pub clipping: bool,
}

/// 逐样本峰值限制器。与采样率无关，系数由 `process` 传入的实时速率计算。
#[derive(Debug, Clone)]
pub struct LimiterProcessor {
    cfg: LimiterConfig,
    /// 峰值包络（线性）
    envelope: f32,
    /// 当前增益衰减（线性，<=1）
    gain: f32,
    /// 统计周期内的最大衰减
    peak_reduction: f32,
    /// 统计周期内是否出现削波
    clipping: bool,
    /// 距上次统计 flush 的样本数
    counter: u32,
    /// 缓存的阈值线性值（避免每样本 powf）
    threshold_lin: f32,
    /// 缓存的释放系数（避免每样本 exp）
    release_coeff: f32,
    /// 缓存对应的采样率（变化时重算 release_coeff）
    coeff_rate: u32,
}

impl LimiterProcessor {
    pub fn new(cfg: &LimiterConfig) -> Self {
        let threshold = Self::threshold_linear(cfg.threshold_db);
        let release_coeff = Self::compute_release_coeff(cfg.release_ms, 44_100);
        Self {
            cfg: cfg.clone(),
            envelope: threshold,
            gain: 1.0,
            peak_reduction: 0.0,
            clipping: false,
            counter: 0,
            threshold_lin: threshold,
            release_coeff,
            coeff_rate: 44_100,
        }
    }

    #[inline]
    fn compute_release_coeff(release_ms: f32, sample_rate: u32) -> f32 {
        let release_s = (release_ms / 1000.0).clamp(0.02, 0.5);
        (-1.0 / (release_s * sample_rate.max(8000) as f32)).exp()
    }

    /// 是否启用（供 EQ 直通路径决定是否跳过限制器）。
    pub fn is_enabled(&self) -> bool {
        self.cfg.enabled
    }

    /// 当前配置（新建播放链专属 EQ 实例时复制用）。
    pub fn config(&self) -> &LimiterConfig {
        &self.cfg
    }

    /// 实时更新配置（阈值变化时包络自然跟随，不重置状态，避免爆音）。
    pub fn set_config(&mut self, cfg: &LimiterConfig) {
        self.cfg = cfg.clone();
        self.threshold_lin = Self::threshold_linear(cfg.threshold_db);
        self.release_coeff = Self::compute_release_coeff(cfg.release_ms, self.coeff_rate);
        self.envelope = self.envelope.max(self.threshold_lin);
    }

    #[inline]
    fn threshold_linear(db: f32) -> f32 {
        10.0f32.powf(db.clamp(-12.0, 0.0) / 20.0).max(0.01)
    }

    /// 处理一个归一化样本（[-1,1]），返回限制后的样本。
    #[inline]
    pub fn process(&mut self, x: f32, sample_rate: u32) -> f32 {
        if !self.cfg.enabled {
            if x.abs() >= 0.999 {
                self.clipping = true;
            }
            self.tick_stats();
            return x;
        }

        // 采样率变化时重算一次；稳态下每样本只剩乘加，无 powf/exp。
        if sample_rate != self.coeff_rate {
            self.coeff_rate = sample_rate;
            self.release_coeff = Self::compute_release_coeff(self.cfg.release_ms, sample_rate);
        }
        let threshold = self.threshold_lin;
        let abs = x.abs();
        // 包络：峰值即时跟上，回落按 release 指数逼近阈值
        if abs > self.envelope {
            self.envelope = abs;
        } else {
            self.envelope = threshold + (self.envelope - threshold) * self.release_coeff;
        }

        let target = if self.envelope > threshold {
            threshold / self.envelope
        } else {
            1.0
        };
        // 攻击瞬时（先保住真峰值），释放缓慢（避免增益 pumping）
        if target < self.gain {
            self.gain = target;
        } else {
            self.gain += (target - self.gain) * self.release_coeff;
        }

        let out = x * self.gain;
        if out.abs() >= 0.999 {
            self.clipping = true;
        }
        let reduction = if self.gain > 0.0 && self.gain < 1.0 {
            -20.0 * self.gain.log10()
        } else {
            0.0
        };
        if reduction > self.peak_reduction {
            self.peak_reduction = reduction;
        }
        self.tick_stats();
        out
    }

    #[inline]
    fn tick_stats(&mut self) {
        self.counter += 1;
    }

    /// 取出统计并清零（引擎线程每 500ms 调一次）。
    pub fn take_status(&mut self) -> LimiterStatus {
        let status = LimiterStatus {
            reduction_db: self.peak_reduction,
            clipping: self.clipping,
        };
        self.counter = 0;
        self.peak_reduction = 0.0;
        self.clipping = false;
        status
    }

    /// 距上次统计的样本数（引擎线程据此节流）。
    pub fn sample_count(&self) -> u32 {
        self.counter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_reduces_loud_peak() {
        let cfg = LimiterConfig {
            enabled: true,
            threshold_db: -6.0,
            release_ms: 80.0,
        };
        let mut limiter = LimiterProcessor::new(&cfg);
        let out = limiter.process(1.0, 44100);
        assert!(out.abs() <= 0.51, "peak must be pulled under -6dBFS: {out}");
        assert!(limiter.take_status().reduction_db > 5.0);
    }

    #[test]
    fn limiter_bypass_is_transparent() {
        let cfg = LimiterConfig {
            enabled: false,
            threshold_db: -1.0,
            release_ms: 80.0,
        };
        let mut limiter = LimiterProcessor::new(&cfg);
        assert_eq!(limiter.process(0.75, 44100), 0.75);
        let status = limiter.take_status();
        assert!(!status.clipping && status.reduction_db == 0.0);
    }

    #[test]
    fn cached_coeffs_match_formula_across_sample_rates() {
        let cfg = LimiterConfig {
            enabled: true,
            threshold_db: -3.0,
            release_ms: 60.0,
        };
        let mut limiter = LimiterProcessor::new(&cfg);
        for rate in [8_000u32, 44_100, 48_000, 96_000] {
            // 缓存重算后释放系数应与原公式一致（1e-6 内）。
            let _ = limiter.process(0.2, rate);
            let expected = (-1.0
                / ((cfg.release_ms / 1000.0).clamp(0.02, 0.5)
                    * rate.max(8000) as f32))
                .exp();
            assert!(
                (limiter.release_coeff - expected).abs() < 1e-6,
                "rate {rate}: cached {} != {expected}",
                limiter.release_coeff
            );
        }
    }

    #[test]
    fn set_config_refreshes_cached_threshold() {
        let cfg = LimiterConfig::default();
        let mut limiter = LimiterProcessor::new(&cfg);
        let changed = LimiterConfig {
            enabled: true,
            threshold_db: -9.0,
            release_ms: 120.0,
        };
        limiter.set_config(&changed);
        assert!((limiter.threshold_lin - LimiterProcessor::threshold_linear(-9.0)).abs() < 1e-6);
        let expected = LimiterProcessor::compute_release_coeff(120.0, limiter.coeff_rate);
        assert!((limiter.release_coeff - expected).abs() < 1e-6);
    }
}
