//! 音频标签文本的编码修复。
//!
//! lofty 0.22 对 ID3v1 以及 ID3v2 中标记为 `0x00`（ISO-8859-1）的帧一律按
//! `byte as char` 逐字节映射。国内 MP3（酷我 / 抓轨工具）常把 GBK 中文直接写进这类
//! 帧，于是「许嵩」变成「Ðí¸Ö」，扫描时作为合法标签写进 SQLite。
//!
//! 本模块把这串 Latin-1 字符还原成原始字节，再按 UTF-8 / GB18030 重新解码。
//! 判据刻意保守：只有「全部字符都在 U+0000..=U+00FF」且「高位字符足够多」且
//! 「重解码后出现 CJK」时才采纳，避免误伤 `Café` / `Ångström` 这类合法拉丁文本。

/// 是否为 Latin-1 化后的高位字节字符（含 C1 控制区与 Latin-1 补充区）。
fn is_latin1_high(c: char) -> bool {
    matches!(c as u32, 0x80..=0xFF)
}

/// 是否含中日韩表意文字或全角标点。
fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x2E80..=0x2EFF // CJK 部首补充
                | 0x3000..=0x303F // CJK 符号和标点
                | 0x3400..=0x4DBF // CJK 扩展 A
                | 0x4E00..=0x9FFF // CJK 基本区
                | 0xF900..=0xFAFF // CJK 兼容表意文字
                | 0xFF00..=0xFFEF // 全角 / 半角形式
        )
    })
}

/// 尝试把被 Latin-1 化的标签文本还原为正确文本。
///
/// 返回 `None` 表示不像是 mojibake，调用方应保留原值。
pub fn repair_tag_text(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    // 正常中文（或任何含 CJK 的文本）一律不动
    if has_cjk(s) {
        return None;
    }
    // Latin-1 化要求每个字符都能无损还原成单个字节；出现更高码点说明不是该场景
    if !s.chars().all(|c| (c as u32) <= 0xFF) {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let high: Vec<bool> = chars.iter().map(|&c| is_latin1_high(c)).collect();
    let high_count = high.iter().filter(|&&v| v).count();
    if high_count < 2 {
        return None;
    }
    // GBK / UTF-8 的中文字节总是成对（或更长）连续出现；合法拉丁文本里的重音字母
    // 多为孤立高位字符（如 "Ångström"），据此排除误判。
    let adjacent_pairs = high.windows(2).filter(|w| w[0] && w[1]).count();
    let dense = high_count >= 4 && high_count * 2 >= chars.len();
    if adjacent_pairs < 2 && !dense {
        return None;
    }

    let bytes: Vec<u8> = chars.iter().map(|&c| c as u8).collect();

    // 标签声明 Latin-1 但实际写入 UTF-8 字节的情况：优先按 UTF-8 还原
    if let Ok(text) = std::str::from_utf8(&bytes) {
        if has_cjk(text) {
            return Some(text.to_string());
        }
    }

    // 国内工具常见：GBK / GB18030 字节被当作 Latin-1
    let (cow, _, had_errors) = encoding_rs::GB18030.decode(&bytes);
    if !had_errors && has_cjk(&cow) {
        return Some(cow.into_owned());
    }
    None
}

/// 修复成功则采用修复值，否则原样返回（供标签读取点直接调用）。
pub fn fix_tag_text(s: &str) -> String {
    repair_tag_text(s).unwrap_or_else(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 「许嵩」的 GBK 字节被 lofty 按 Latin-1 读出后应还原
    #[test]
    fn repairs_gbk_chinese() {
        let (bytes, _, _) = encoding_rs::GB18030.encode("许嵩");
        let mojibake: String = bytes.iter().map(|&b| b as char).collect();
        assert_eq!(repair_tag_text(&mojibake).as_deref(), Some("许嵩"));
    }

    /// UTF-8 字节被错标为 Latin-1 时优先按 UTF-8 还原
    #[test]
    fn repairs_utf8_written_as_latin1() {
        let mojibake: String = "天龙八部".as_bytes().iter().map(|&b| b as char).collect();
        assert_eq!(repair_tag_text(&mojibake).as_deref(), Some("天龙八部"));
    }

    /// 合法拉丁文本不得被误改
    #[test]
    fn keeps_legitimate_latin_text() {
        for s in ["Café", "Ångström", "Björk", "It\u{0092}s a song", "Straße"] {
            assert_eq!(repair_tag_text(s), None, "不应修改 {s:?}");
        }
    }

    /// 已经正确的中文保持原样
    #[test]
    fn keeps_correct_chinese() {
        assert_eq!(repair_tag_text("许嵩 - 天龙八部之宿敌"), None);
    }

    #[test]
    fn empty_string_is_noop() {
        assert_eq!(repair_tag_text(""), None);
    }
}
