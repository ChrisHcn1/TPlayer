//! 基于曲目参数的自适应降级规则学习。
//!
//! 目标（用户设计）：不要每次启动都「效果优先 → 欠载 → 降级」白白消耗资源；
//! 也不要一旦降级就永久降级。改为：
//!   1. **学习**：每首曲目按其参数（采样率/声道/格式/解码路径）生成签名。
//!      播放中若发生降级，把「该签名 → 需要的档位」记入规则表（持久化，跨启动）。
//!   2. **预判**：下次遇到相同签名的曲目，直接以学到的档位起播，跳过试错期。
//!   3. **恢复**：规则会陈旧化——距上次降级超过 `PROBE_AFTER` 且该签名连续
//!      `PROBE_STREAK` 首都没有再降级，就试探性升档；升档后若再次降级则重新学习。
//!
//! 全平台一致：仅用 Rust 标准库 + serde，无平台 API。规则表体积有上限
//! （`MAX_RULES`），避免长期运行无限增长；淘汰按最久未使用（LRU-ish）。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::performance::PerformanceTier;

/// 曲目签名：决定 DSP / 解码成本的关键参数。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackSignature {
    /// 源采样率（Hz）；0 = 未知
    pub sample_rate: u32,
    /// 源声道数
    pub channels: u16,
    /// 解码路径："native"（rodio） / "ffmpeg"（含 CUE 分轨）
    pub decode_path: String,
    /// 是否走环形缓冲（重采样 + 下混，成本更高）
    pub bridged: bool,
}

impl TrackSignature {
    pub fn new(sample_rate: u32, channels: u16, decode_path: &str, bridged: bool) -> Self {
        Self {
            sample_rate,
            channels,
            decode_path: decode_path.to_string(),
            bridged,
        }
    }

    /// 稳定字符串 key（用于 JSON 规则表）
    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.sample_rate, self.channels, self.decode_path, self.bridged as u8
        )
    }
}

/// 单条学习规则
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rule {
    /// 该签名稳定需要的最低档位（数值越小 = 越需要降级）
    learned_tier: u8,
    /// 命中次数（置信度）
    hits: u32,
    /// 最近一次观测到降级的 Unix 秒
    last_degraded_at: u64,
    /// 连续多少首同签名曲目未降级（恢复试探计数）
    clean_streak: u32,
    /// 是否处于试探升档中（试探失败会快速回退）
    probing: bool,
}

/// 持久化的规则表
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RuleBook {
    rules: HashMap<String, Rule>,
}

/// 全局规则表（进程内单例；文件持久化在 `save()` 时原子写入）
static RULES: OnceLock<Mutex<RuleBook>> = OnceLock::new();
static RULES_PATH: OnceLock<PathBuf> = OnceLock::new();

/// 规则最多保留多少签名（LRU-ish 淘汰最久未降级的）
const MAX_RULES: usize = 256;
/// 距上次降级超过此秒数后，允许试探升档
const PROBE_AFTER_SECS: u64 = 300;
/// 连续多少首同签名曲目无降级，触发一次试探升档
const PROBE_STREAK: u32 = 5;

fn book() -> &'static Mutex<RuleBook> {
    RULES.get_or_init(|| Mutex::new(RuleBook::default()))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 用配置文件路径推导规则文件路径（同目录，文件名 `adaptive-rules.json`）
pub fn rules_path_for(config_path: &Path) -> PathBuf {
    config_path.with_file_name("adaptive-rules.json")
}

/// 初始化：设置规则文件路径并从磁盘加载。应在 AppState 构建时调用一次。
pub fn init(config_path: &Path) {
    let path = rules_path_for(config_path);
    let _ = RULES_PATH.set(path.clone());
    if let Ok(content) = std::fs::read_to_string(&path) {
        if let Ok(loaded) = serde_json::from_str::<RuleBook>(&content) {
            if let Ok(mut b) = book().lock() {
                b.rules = loaded.rules;
            }
        }
    }
}

/// 持久化规则表（原子写入：同目录临时文件 + rename）
pub fn save() {
    let Some(path) = RULES_PATH.get() else { return };
    let Ok(b) = book().lock() else { return };
    let Ok(json) = serde_json::to_string_pretty(&*b) else { return };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// 预判：该签名应以什么档位起播。
/// - 无规则 → High（效果优先，首次试错）
/// - 有规则且未陈旧 → 学到的档位（直接降级，避免试错）
/// - 规则陈旧且达到试探条件 → 升一档试探（避免永久降级）
pub fn predict_tier(sig: &TrackSignature) -> PerformanceTier {
    let key = sig.key();
    let Ok(mut b) = book().lock() else {
        return PerformanceTier::High;
    };
    let Some(rule) = b.rules.get_mut(&key) else {
        return PerformanceTier::High;
    };

    let now = now_secs();
    let stale = now.saturating_sub(rule.last_degraded_at) >= PROBE_AFTER_SECS;
    if stale && rule.clean_streak >= PROBE_STREAK && !rule.probing {
        // 试探升一档，标记 probing；若本首再次降级，observe_degradation 会快速回退
        rule.probing = true;
        rule.clean_streak = 0;
        return tier_from_u8((rule.learned_tier + 1).min(PerformanceTier::High as u8));
    }
    tier_from_u8(rule.learned_tier)
}

/// 观测到降级：把签名的规则下调到实际档位（只降不升，升档走 predict 的试探）。
pub fn observe_degradation(sig: &TrackSignature, tier: PerformanceTier) {
    let key = sig.key();
    let Ok(mut b) = book().lock() else { return };
    let t = tier as u8;
    let entry = b.rules.entry(key).or_insert_with(|| Rule {
        learned_tier: t,
        hits: 0,
        last_degraded_at: now_secs(),
        clean_streak: 0,
        probing: false,
    });
    // 试探失败：快速回退到降档，并加强置信度
    if entry.probing {
        entry.learned_tier = entry.learned_tier.saturating_sub(1).min(t);
    } else if t < entry.learned_tier {
        entry.learned_tier = t;
    }
    entry.hits = entry.hits.saturating_add(1);
    entry.last_degraded_at = now_secs();
    entry.clean_streak = 0;
    entry.probing = false;
    evict_if_needed(&mut b);
}

/// 观测到一首同签名曲目全程无降级：累计 clean_streak，为恢复试探做准备。
pub fn observe_clean(sig: &TrackSignature) {
    let key = sig.key();
    let Ok(mut b) = book().lock() else { return };
    if let Some(rule) = b.rules.get_mut(&key) {
        rule.clean_streak = rule.clean_streak.saturating_add(1);
    }
}

/// 观测到试探升档成功（该首无降级且 probing）：确认升档，固化规则。
pub fn confirm_probe(sig: &TrackSignature) {
    let key = sig.key();
    let Ok(mut b) = book().lock() else { return };
    if let Some(rule) = b.rules.get_mut(&key) {
        if rule.probing {
            rule.learned_tier = (rule.learned_tier + 1).min(PerformanceTier::High as u8);
            rule.probing = false;
            rule.clean_streak = 0;
            // 升到 High 后规则已无意义，删掉让它回归效果优先
            if rule.learned_tier == PerformanceTier::High as u8 {
                b.rules.remove(&key);
            }
        }
    }
}

fn evict_if_needed(b: &mut RuleBook) {
    if b.rules.len() <= MAX_RULES {
        return;
    }
    // 淘汰最久未降级的一条
    let victim = b
        .rules
        .iter()
        .min_by_key(|(_, r)| r.last_degraded_at)
        .map(|(k, _)| k.clone());
    if let Some(k) = victim {
        b.rules.remove(&k);
    }
}

fn tier_from_u8(v: u8) -> PerformanceTier {
    match v {
        0 => PerformanceTier::Critical,
        1 => PerformanceTier::Low,
        2 => PerformanceTier::Medium,
        _ => PerformanceTier::High,
    }
}

/// 清空规则（供诊断 / 用户手动重置）
pub fn clear() {
    if let Ok(mut b) = book().lock() {
        b.rules.clear();
    }
    save();
}

/// 规则数量（诊断用）
pub fn rule_count() -> usize {
    book().lock().map(|b| b.rules.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 规则表是全局单例，用例里的 clear() 会互相踩踏；串行化避免随机失败。
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn sig() -> TrackSignature {
        TrackSignature::new(48_000, 2, "native", false)
    }

    #[test]
    fn no_rule_predicts_high() {
        let _g = TEST_LOCK.lock().unwrap();
        clear();
        assert_eq!(predict_tier(&sig()), PerformanceTier::High);
    }

    #[test]
    fn learns_degradation_and_predicts_it() {
        let _g = TEST_LOCK.lock().unwrap();
        clear();
        let s = sig();
        observe_degradation(&s, PerformanceTier::Low);
        // 未陈旧：直接以学到的 Low 起播，不再试错
        assert_eq!(predict_tier(&s), PerformanceTier::Low);
        clear();
    }

    #[test]
    fn stale_rule_probes_recovery_after_clean_streak() {
        let _g = TEST_LOCK.lock().unwrap();
        clear();
        let s = sig();
        observe_degradation(&s, PerformanceTier::Low);
        // 人为把 last_degraded_at 调到 10 分钟前
        if let Ok(mut b) = book().lock() {
            if let Some(r) = b.rules.get_mut(&s.key()) {
                r.last_degraded_at = now_secs() - (PROBE_AFTER_SECS + 60);
            }
        }
        // clean_streak 不够：仍降级
        assert_eq!(predict_tier(&s), PerformanceTier::Low);
        for _ in 0..PROBE_STREAK {
            observe_clean(&s);
        }
        // 达到条件：试探升一档 → Medium
        assert_eq!(predict_tier(&s), PerformanceTier::Medium);
        // 试探成功确认 → 固化（Medium）
        confirm_probe(&s);
        assert_eq!(predict_tier(&s), PerformanceTier::Medium);
        clear();
    }

    #[test]
    fn failed_probe_falls_back() {
        let _g = TEST_LOCK.lock().unwrap();
        clear();
        let s = sig();
        observe_degradation(&s, PerformanceTier::Low);
        if let Ok(mut b) = book().lock() {
            if let Some(r) = b.rules.get_mut(&s.key()) {
                r.last_degraded_at = now_secs() - (PROBE_AFTER_SECS + 60);
            }
        }
        for _ in 0..PROBE_STREAK {
            observe_clean(&s);
        }
        let _ = predict_tier(&s); // Medium 试探
        observe_degradation(&s, PerformanceTier::Critical); // 试探中又降级
        // 应快速回退（不超过 Critical）
        assert_eq!(predict_tier(&s), PerformanceTier::Critical);
        clear();
    }
}
