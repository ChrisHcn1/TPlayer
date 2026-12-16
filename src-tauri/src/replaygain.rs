//! ReplayGain 响度分析与增益建议
//!
//! 增益来源分两级：
//! 1. 优先读取音频文件内嵌 ReplayGain 标签（见 library/scan.rs，入库时已解析）；
//! 2. 无标签的曲目在首次播放时，测量综合响度（Integrated LUFS）与峰值，按目标
//!    响度换算建议增益（dB），并写回曲库持久化，此后播放直接复用。
//!
//! 测量方式按构建分流：
//! - 启用 `ffmpeg-decode`（生产 / 自编译测试构建）：**进程内**用自编译 ffmpeg
//!   (`FfmpegSource`) 解码，再按 ITU-R BS.1770 / EBU R128 做 K 加权 + 门限统计，
//!   **完全不派生外部 ffmpeg/ffprobe CLI 进程**。
//! - 默认构建：外部 ffmpeg `ebur128` 子进程（沿用原逻辑）。
//!
//! 平台差异（Linux，仅默认构建）：DEB 安装包可把 ffmpeg 内置到 `/usr/lib/tplayer/bin`
//! （或自定义前缀的 lib/tplayer/bin），该目录不一定在 PATH 中——直接
//! `Command::new("ffmpeg")` 会找不到程序，导致无标签曲目的 ReplayGain
//! 分析静默失效（音量归一化能力缺失）。Linux 统一改走引擎的
//! `resolve_ffmpeg()`（祖先目录 / 固定安装路径 / PATH 四级查找，并校验
//! ELF 魔数）；Windows 保持原 PATH 直调，行为零变化。

/// 目标综合响度（LUFS），与设置中的默认一致
pub const TARGET_LUFS: f32 = -14.0;

/// 响度分析详情：综合响度 + 响度范围（动态范围）+ 采样峰值。
///
/// `lra`（Loudness Range, EBU Tech 3342）就是播放器里常说的 "DR"：
/// 95 分位与 10 分位块响度之差，单位为 LU，越大动态越宽。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessDetail {
    /// 综合响度（Integrated LUFS，EBU R128）
    pub lufs: f32,
    /// 响度范围（LU）：P95 - P10，相对门限 -20 LU
    pub lra: f32,
    /// 采样峰值（dBFS）；静音或无法解析时为 None
    pub peak_db: Option<f32>,
}

/// 测量曲目的 LUFS / LRA(DR) / 峰值（用于信号链与曲目详情展示）。
#[cfg(feature = "ffmpeg-decode")]
pub fn analyze_loudness_detail(path: &str) -> Option<LoudnessDetail> {
    analyze_loudness_inprocess_detail(path)
}

/// 测量曲目的 LUFS / LRA(DR) / 峰值（默认构建，外部 ffmpeg CLI）。
#[cfg(not(feature = "ffmpeg-decode"))]
pub fn analyze_loudness_detail(path: &str) -> Option<LoudnessDetail> {
    analyze_loudness_cli_detail(path)
}

/// 无标签曲目在播放时触发的后台响度分析。
/// 返回 `(建议增益 dB, 峰值线性)`；静音/失败返回 None。
#[cfg(feature = "ffmpeg-decode")]
pub fn analyze_loudness(path: &str) -> Option<(f32, f32)> {
    analyze_loudness_inprocess(path)
}

/// 无标签曲目在播放时触发的后台响度分析（默认构建，外部 ffmpeg CLI）。
/// 返回 `(建议增益 dB, 峰值线性)`；静音/失败返回 None。
#[cfg(not(feature = "ffmpeg-decode"))]
pub fn analyze_loudness(path: &str) -> Option<(f32, f32)> {
    analyze_loudness_cli(path)
}

// ---------------------------------------------------------------------------
// 默认构建：外部 ffmpeg ebur128 子进程（原逻辑，完整保留）
// ---------------------------------------------------------------------------

#[cfg(not(feature = "ffmpeg-decode"))]
fn analyze_loudness_cli(path: &str) -> Option<(f32, f32)> {
    let detail = analyze_loudness_cli_detail(path)?;
    gain_and_peak(detail.lufs, detail.peak_db)
}

/// 外部 ffmpeg 一次性解析综合响度 / 响度范围 / 峰值。
#[cfg(not(feature = "ffmpeg-decode"))]
fn analyze_loudness_cli_detail(path: &str) -> Option<LoudnessDetail> {
    // Linux：曲库路径可能是非 UTF-8 文件名的容错编码，先还原真实路径；
    // ffmpeg 程序也走统一解析（含随包内置路径）。
    #[cfg(target_os = "linux")]
    let (program, input) = {
        let program = crate::player::engine::resolve_ffmpeg()?;
        (program, crate::library::scan_linux::resolve_path_str(path))
    };
    #[cfg(not(target_os = "linux"))]
    let (program, input) = (std::path::PathBuf::from("ffmpeg"), std::path::PathBuf::from(path));

    let output = crate::util::hidden_command(program)
        .args([
            "-hide_banner",
            "-nostats",
            "-i",
        ])
        .arg(&input)
        .args([
            "-af",
            "ebur128=framelog=quiet",
            "-f",
            "null",
            "-",
        ])
        .output()
        .ok()?;

    // ebur128 将统计数据写到 stderr
    let stderr = String::from_utf8_lossy(&output.stderr);
    let integrated = parse_lufs(&stderr)?;
    let peak_db = parse_peak_dbfs(&stderr);
    Some(LoudnessDetail {
        lufs: integrated,
        lra: parse_lra(&stderr).unwrap_or(0.0),
        peak_db,
    })
}

/// 从 ebur128 stderr 文本中解析响度范围（"LRA: 6.4 LU"）
#[cfg(not(feature = "ffmpeg-decode"))]
fn parse_lra(stderr: &str) -> Option<f32> {
    for line in stderr.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("LRA:").or_else(|| {
            line.strip_prefix("Loudness range (LRA):")
        }) {
            if let Some(num) = value
                .trim()
                .trim_end_matches("LU")
                .trim()
                .parse::<f32>()
                .ok()
            {
                return Some(num);
            }
        }
    }
    None
}

/// 从 ebur128 stderr 文本中解析综合响度（兼容新旧 ffmpeg 输出格式）
#[cfg(not(feature = "ffmpeg-decode"))]
fn parse_lufs(stderr: &str) -> Option<f32> {
    for line in stderr.lines() {
        let line = line.trim();
        if let Some(value) = line
            .strip_prefix("I:")
            .or_else(|| line.strip_prefix("Integrated loudness (I):"))
        {
            // 形如 "I: -14.2 LUFS" / "Integrated loudness (I): -14.2 LUFS"
            if let Some(num) = value
                .trim()
                .trim_end_matches("LUFS")
                .trim_end_matches("lufs")
                .trim()
                .parse::<f32>()
                .ok()
            {
                return Some(num);
            }
        }
    }
    None
}

/// 从 ebur128 stderr 文本中解析采样峰值（dBFS）
#[cfg(not(feature = "ffmpeg-decode"))]
fn parse_peak_dbfs(stderr: &str) -> Option<f32> {
    for line in stderr.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("Peak:").or_else(|| {
            line.strip_prefix("Peak (sample):")
        }) {
            if let Some(num) = value
                .trim()
                .trim_end_matches("dBFS")
                .trim_end_matches("dbfs")
                .trim()
                .parse::<f32>()
                .ok()
            {
                return Some(num);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 进程内自编译 ffmpeg：FfmpegSource 解码 + EBU R128（ITU-R BS.1770）
// ---------------------------------------------------------------------------

/// 由实测综合响度与峰值换算建议增益；异常（过小/过大）返回 None。
fn gain_and_peak(integrated: f32, peak_db: Option<f32>) -> Option<(f32, f32)> {
    if !integrated.is_finite() || integrated <= -70.0 {
        // 静音/无效分析：不给出建议增益
        return None;
    }
    // 建议增益 = 目标响度 - 实测综合响度。
    // 极端曲目一律 clamp 到安全区间：旧实现直接返回 None → 播放侧 fallback 1.0，
    // 反而让最需要修正的曲目保持原始音量，车机上就是「忽大忽小」的主因之一。
    let gain_db = (TARGET_LUFS - integrated).clamp(-18.0, 12.0);

    let peak = match peak_db {
        Some(db) if db.is_finite() => (10.0_f32).powf(db / 20.0).clamp(0.0001, 1.0),
        // 没有峰值标签时用保守值：-1 dBFS。播放侧已改为峰值不硬压增益，
        // 这里只作为展示/调试信息，不再决定增益大小。
        _ => 0.891_250_9,
    };
    Some((gain_db, peak))
}

/// 由一份分析详情换算「建议增益(dB) + 采样峰值(线性)」。
///
/// 供命令层在把 `LoudnessDetail` 写入 `track_loudness` 的同时，一并写回
/// `tracks.replaygain_db / replaygain_peak`——否则分析结果只存在响度表里，
/// 播放增益读不到，曲目仍会被当作「无数据」而落到兜底值。
pub fn suggestion_from_detail(detail: &LoudnessDetail) -> Option<(f32, f32)> {
    gain_and_peak(detail.lufs, detail.peak_db)
}

/// 曲库已分析曲目增益的中位数（dB）。
///
/// 用途：曲目既没有内嵌 ReplayGain 标签、也还没被分析时，用曲库整体中位数
/// 作为**临时增益**兜底——冷启动期（绝大多数曲目尚无响度数据）也能避免
/// 「部分曲目几乎无声、部分曲目炸响」。中位数比平均值稳健：少数极端曲目
/// （超安静现场录音 / 超响压缩母带）不会把兜底值带偏。
///
/// 空输入返回 None（由调用方回落 0dB）。非有限值（NaN / inf）直接忽略。
pub fn median_gain_db(values: &[f32]) -> Option<f32> {
    let mut finite: Vec<f32> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return None;
    }
    finite.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = finite.len();
    let median = if n % 2 == 1 {
        finite[n / 2]
    } else {
        // 偶数个取中间两值均值：避免中位数在高斯分布上跳变
        (finite[n / 2 - 1] + finite[n / 2]) / 2.0
    };
    Some(median)
}

/// K 加权 + 门限统计（EBU R128 / ITU-R BS.1770），进程内解码，不派生外部进程。
#[cfg(feature = "ffmpeg-decode")]
fn analyze_loudness_inprocess(path: &str) -> Option<(f32, f32)> {
    let detail = analyze_loudness_inprocess_detail(path)?;
    gain_and_peak(detail.lufs, detail.peak_db)
}

/// 进程内测量：综合响度 + 响度范围（LRA）+ 采样峰值。
#[cfg(feature = "ffmpeg-decode")]
fn analyze_loudness_inprocess_detail(path: &str) -> Option<LoudnessDetail> {
    use std::collections::VecDeque;

    use rodio::Source as _;

    use crate::player::ffmpeg_decoder::FfmpegSource;

    // FfmpegSource 固定输出 s16 交织立体声、保持源采样率
    const CH: usize = 2;

    let mut src = FfmpegSource::open(std::path::Path::new(path), 0, None).ok()?;
    let rate = src.sample_rate() as f64;
    if !(rate.is_finite()) || rate < 8000.0 {
        return None;
    }

    // 两段 K 加权滤波器（1：高架；2：高通），系数按采样率计算
    let shelf = k_shelf(rate);
    let hp = k_highpass(rate);
    let mut shelf_st = [BiquadState::default(); CH];
    let mut hp_st = [BiquadState::default(); CH];

    // 100ms 跳步 → 每 4 个跳步组合为 400ms 门限块（75% 重叠）
    let hop_frames = (0.1 * rate).round().max(1.0) as usize;
    let mut cur_hop = [0.0f64; CH];
    let mut hop_count = 0usize;
    let mut hop_queue: VecDeque<[f64; CH]> = VecDeque::with_capacity(4);
    let mut blocks: Vec<f64> = Vec::new();

    // 采样峰值（线性 0..1）
    let mut peak: f32 = 0.0;

    let mut have_left = false;
    let mut left = 0i16;
    for sample in src.by_ref() {
        if !have_left {
            left = sample;
            have_left = true;
            continue;
        }
        let frame = [left, sample];
        for (c, &s) in frame.iter().enumerate() {
            let x = s as f64 / 32768.0;
            let ax = x.abs() as f32;
            if ax > peak {
                peak = ax;
            }
            let y = shelf.process(&mut shelf_st[c], x);
            let z = hp.process(&mut hp_st[c], y);
            cur_hop[c] += z * z;
        }
        hop_count += 1;
        have_left = false;

        if hop_count >= hop_frames {
            hop_queue.push_back(cur_hop);
            if hop_queue.len() > 4 {
                hop_queue.pop_front();
            }
            if hop_queue.len() == 4 {
                let block_frames = hop_frames * 4;
                let mut z = 0.0f64;
                for q in &hop_queue {
                    for &e in q.iter() {
                        z += e / block_frames as f64;
                    }
                }
                blocks.push(z);
            }
            cur_hop = [0.0f64; CH];
            hop_count = 0;
        }
    }

    if blocks.is_empty() {
        // 不足 400ms 或全静音：不做归一化建议
        return None;
    }

    let lufs_of = |z: f64| -0.691 + 10.0 * z.max(1e-15).log10();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;

    // 绝对门限 -70 LUFS
    let abs_passed: Vec<f64> = blocks
        .iter()
        .copied()
        .filter(|&z| lufs_of(z) > -70.0)
        .collect();
    if abs_passed.is_empty() {
        return None;
    }
    // 相对门限 = 绝对门限通过块的平均响度 - 10 LU
    let rel_gate = lufs_of(mean(&abs_passed)) - 10.0;
    let mut gated: Vec<f64> = abs_passed
        .iter()
        .copied()
        .filter(|&z| lufs_of(z) > rel_gate)
        .collect();
    if gated.is_empty() {
        gated = abs_passed.clone();
    }
    let integrated = lufs_of(mean(&gated)) as f32;

    // 响度范围 LRA（EBU Tech 3342）：相对门限 -20 LU，取块响度 P95 - P10。
    // 播放器里常显示的 "DR" 即此值（单位 LU）。
    let lra_gate = lufs_of(mean(&abs_passed)) as f32 - 20.0;
    let mut lra_vals: Vec<f32> = abs_passed
        .iter()
        .map(|&z| lufs_of(z) as f32)
        .filter(|v| *v > lra_gate)
        .collect();
    let lra = if lra_vals.len() >= 2 {
        lra_vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = |q: f32| ((lra_vals.len() - 1) as f32 * q).round() as usize;
        (lra_vals[idx(0.95)] - lra_vals[idx(0.10)]).max(0.0)
    } else {
        0.0
    };

    Some(LoudnessDetail {
        lufs: integrated,
        lra,
        peak_db: if peak > 0.0 {
            Some(20.0 * peak.max(1e-6).log10())
        } else {
            None
        },
    })
}

/// 二阶 IIR（Direct Form I）滤波器
#[cfg(feature = "ffmpeg-decode")]
#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[cfg(feature = "ffmpeg-decode")]
#[derive(Clone, Copy, Default)]
struct BiquadState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

#[cfg(feature = "ffmpeg-decode")]
impl Biquad {
    fn process(&self, st: &mut BiquadState, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * st.x1 + self.b2 * st.x2
            - self.a1 * st.y1
            - self.a2 * st.y2;
        st.x2 = st.x1;
        st.x1 = x;
        st.y2 = st.y1;
        st.y1 = y;
        y
    }
}

/// K 加权第一段：高架滤波器（ITU-R BS.1770 参考参数，按采样率归一化）。
#[cfg(feature = "ffmpeg-decode")]
fn k_shelf(rate: f64) -> Biquad {
    let f0 = 1681.974450955533_f64;
    let gain_db = 3.999843853973347_f64;
    let q = 0.7071752369554196_f64;
    let k = (std::f64::consts::PI * f0 / rate).tan();
    let vh = 10f64.powf(gain_db / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    Biquad {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    }
}

/// K 加权第二段：高通滤波器（去直流 / 低频，按采样率归一化）。
#[cfg(feature = "ffmpeg-decode")]
fn k_highpass(rate: f64) -> Biquad {
    let f0 = 38.13547087602444_f64;
    let q = 0.5003270373238773_f64;
    let k = (std::f64::consts::PI * f0 / rate).tan();
    let a0 = 1.0 + k / q + k * k;
    Biquad {
        b0: 1.0 / a0,
        b1: -2.0 / a0,
        b2: 1.0 / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    }
}

#[cfg(test)]
mod tests {
    use super::median_gain_db;

    #[test]
    fn median_returns_none_for_empty_input() {
        assert_eq!(median_gain_db(&[]), None);
    }

    #[test]
    fn median_ignores_non_finite_values() {
        let values = [f32::NAN, 2.0, f32::INFINITY, 4.0, 6.0];
        assert_eq!(median_gain_db(&values), Some(4.0));
        // 全为非有限值时等同于空输入，调用方回落 0dB
        assert_eq!(median_gain_db(&[f32::NAN, f32::INFINITY]), None);
    }

    #[test]
    fn median_odd_and_even_counts() {
        // 奇数个：取正中间
        assert_eq!(median_gain_db(&[6.0, -2.0, 1.0]), Some(1.0));
        // 偶数个：中间两值均值
        assert_eq!(median_gain_db(&[1.0, 2.0, 3.0, 10.0]), Some(2.5));
        // 输入顺序无关（内部排序）
        assert_eq!(median_gain_db(&[10.0, 1.0, 3.0, 2.0]), Some(2.5));
    }

    #[test]
    fn median_is_robust_against_outliers() {
        // 一首极响（+20dB）与一首极静（-20dB）不应把兜底增益带偏
        let stabilized = [-20.0, 0.5, 1.0, 1.5, 2.0, 2.5, 20.0];
        assert_eq!(median_gain_db(&stabilized), Some(1.5));
    }
}

#[cfg(test)]
mod loudness_tests {
    use super::*;

    #[test]
    fn gain_and_peak_clamps_extreme_loudness() {
        let (gain, peak) = gain_and_peak(-40.0, None).expect("valid analysis");
        assert_eq!(gain, 12.0, "very quiet track is capped at +12 dB");
        assert!((peak - 0.891_250_9).abs() < 1e-6);
        let (gain, _) = gain_and_peak(0.0, None).expect("valid analysis");
        assert_eq!(gain, -14.0);
        assert!(gain_and_peak(-80.0, None).is_none(), "silence has no gain");
    }
}
