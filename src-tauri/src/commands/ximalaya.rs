//! 实验室·喜马拉雅 XM 插件。
//!
//! 喜马拉雅客户端下载的 `.xm` 不是 FastTracker 模块，而是 ID3v2.3 + 加密首块 +
//! 明文尾部的私有容器。本模块只做“朗读并重组”：
//!   1. 解析 ID3 标签，取 `TSIZ` / `TSRC` / `TRCK` / `TSSE` / `TIT2` / `TPE1` / `TALB`；
//!   2. AES-256-CBC 解开开头 `TSIZ` 字节，得到 Base64 文本；
//!   3. AES-192-CBC 解开该 Base64，得到第二段 Base64 文本；
//!   4. 把 `TSSE + 第二段 Base64` 解成原始音频前缀，原样追加剩余明文尾部；
//!   5. 落盘为临时 `.m4a`，以内存曲目交给播放引擎，不写入曲库数据库。
//!
//! 能力由 `config.lab.features["ximalaya-xm"]` 运行时门控；默认关闭。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aes::cipher::consts::U16;
use aes::cipher::{BlockCipherDecrypt, KeyInit};
use aes::{Aes192, Aes256, Block};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use lofty::file::{AudioFile as _, TaggedFileExt as _};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::lab::LabGuard;
use crate::error::{AppError, AppResult};
use crate::library::models::Track;
use crate::paths;
use crate::player::state::{PlayContext, PlayContextSource};
use crate::AppState;

/// 与 `src/lab/registry.ts` 的功能 id 必须一致。
const LAB_ID: &str = "ximalaya-xm";
const CACHE_DIR: &str = "tplayer-lab-ximalaya-v1";
const MAX_XM_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const FIXED_KEY: &[u8; 32] = b"ximalayaximalayaximalayaximalaya";
const STAGE2_PAD: &str = "123456781234567812345678";

/// 起播结果：与网络实验室一致，前端据此回填内存曲目并接管播放状态。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XimalayaPlayResult {
    pub track: Track,
    pub context: PlayContext,
}

/// 选择并播放一个本地喜马拉雅 `.xm` 缓存文件。
#[tauri::command]
pub async fn lab_ximalaya_play(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> AppResult<XimalayaPlayResult> {
    LabGuard::require(&state, LAB_ID)?;

    let app_for_task = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || play_blocking(&app_for_task, &path))
        .await
        .map_err(|e| AppError::Player(format!("XM_PLAY_TASK_FAILED:{e}")))??;

    // 队列已在后端切换，悬浮歌词 / 工作台等第二窗口也要同步。
    let _ = app.emit("playback://queue-refresh", result.context.clone());
    Ok(result)
}

fn play_blocking(app: &AppHandle, raw_path: &str) -> AppResult<XimalayaPlayResult> {
    let src = crate::security::normalize(Path::new(raw_path))?;
    if !src.is_absolute() || !src.is_file() {
        return Err(AppError::Config("XM_PATH_INVALID".into()));
    }
    if src
        .extension()
        .and_then(|e| e.to_str())
        .map_or(true, |e| !e.eq_ignore_ascii_case("xm"))
    {
        return Err(AppError::Config("XM_EXT_INVALID".into()));
    }

    let meta = fs::metadata(&src)?;
    if meta.len() == 0 || meta.len() > MAX_XM_BYTES {
        return Err(AppError::Config("XM_SIZE_INVALID".into()));
    }

    let mut file = File::open(&src)?;
    let mut header = [0u8; 10];
    file.read_exact(&mut header)?;
    if &header[..3] != b"ID3" || header[3] != 3 {
        return Err(AppError::Config("XM_INVALID_HEADER".into()));
    }

    let tag_size = synchsafe_size(&header[6..10]);
    let mut tag = vec![0u8; tag_size];
    file.read_exact(&mut tag)?;
    let frames = parse_id3_frames(&tag);

    let encrypted_len = text_frame(&frames, "TSIZ")
        .parse::<usize>()
        .map_err(|_| AppError::Config("XM_TSIZ_INVALID".into()))?;
    let audio_start = 10usize.saturating_add(tag_size);
    let available = meta.len().saturating_sub(audio_start as u64);
    if encrypted_len == 0 || (encrypted_len as u64) > available {
        return Err(AppError::Config("XM_TSIZ_INVALID".into()));
    }

    let mut encrypted = vec![0u8; encrypted_len];
    file.read_exact(&mut encrypted)?;

    let audio_prefix = decrypt_prefix(&encrypted, &frames)?;
    let cache_path = cache_path_for(&src, &meta)?;
    if !cache_path.is_file() {
        write_cached_m4a(&cache_path, &audio_prefix, &mut file)?;
    }

    let track = build_track(&src, &cache_path, &frames)?;
    let context = PlayContext {
        source: PlayContextSource::Playlist,
        source_id: Some(LAB_ID.to_string()),
        track_ids: vec![track.id.clone()],
            remote_only: Vec::new(),
            played: Vec::new(),
            remote_only: Vec::new(),
            played: Vec::new(),
    };

    let state = app.state::<AppState>().inner();
    let mut player = state
        .player
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    player.play_network_track(&track, context.clone(), app)?;

    Ok(XimalayaPlayResult { track, context })
}

fn synchsafe_size(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .fold(0usize, |acc, b| (acc << 7) | (b & 0x7f) as usize)
}

fn parse_id3_frames(tag: &[u8]) -> HashMap<String, Vec<u8>> {
    let mut frames = HashMap::new();
    let mut pos = 0usize;
    while pos + 10 <= tag.len() {
        let id = &tag[pos..pos + 4];
        if !id.iter().all(|b| b.is_ascii_alphanumeric()) {
            break;
        }
        let size =
            u32::from_be_bytes([tag[pos + 4], tag[pos + 5], tag[pos + 6], tag[pos + 7]]) as usize;
        let end = pos.saturating_add(10).saturating_add(size);
        if end > tag.len() {
            break;
        }
        frames.insert(
            String::from_utf8_lossy(id).into_owned(),
            tag[pos + 10..end].to_vec(),
        );
        pos = end;
    }
    frames
}

fn text_frame(frames: &HashMap<String, Vec<u8>>, id: &str) -> String {
    let Some(data) = frames.get(id) else {
        return String::new();
    };
    if data.is_empty() {
        return String::new();
    }
    match data[0] {
        1 | 2 => {
            let be = data[0] == 2;
            let units: Vec<u16> = data[3..]
                .chunks_exact(2)
                .map(|pair| {
                    if be {
                        u16::from_be_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_le_bytes([pair[0], pair[1]])
                    }
                })
                .collect();
            String::from_utf16_lossy(&units)
                .trim_matches('\0')
                .to_string()
        }
        _ => String::from_utf8_lossy(&data[1..])
            .trim_matches('\0')
            .to_string(),
    }
}

fn decrypt_prefix(encrypted: &[u8], frames: &HashMap<String, Vec<u8>>) -> AppResult<Vec<u8>> {
    let track_number = text_frame(frames, "TRCK");
    let tsse = text_frame(frames, "TSSE");
    let iv_hex = {
        let tsrc = text_frame(frames, "TSRC");
        if tsrc.is_empty() {
            text_frame(frames, "TENC")
        } else {
            tsrc
        }
    };
    let iv = hex_to_bytes(&iv_hex)?;
    if iv.len() != 16 {
        return Err(AppError::Config("XM_IV_INVALID".into()));
    }

    let stage1_padded = aes_cbc_decrypt::<Aes256>(FIXED_KEY, &iv, encrypted)?;
    let stage1 = unpad_pkcs7(&stage1_padded)?;
    let stage1_b64 = ascii_prefix(stage1)?;
    let stage1_bytes = BASE64
        .decode(stage1_b64)
        .map_err(|_| AppError::Config("XM_STAGE1_INVALID".into()))?;

    let key = stage2_key(&track_number)?;
    let stage2_padded = aes_cbc_decrypt::<Aes192>(&key, &key[..16], &stage1_bytes)?;
    let stage2 = unpad_pkcs7(&stage2_padded)?;
    let stage2_b64 = ascii_prefix(stage2)?;

    let mut merged = Vec::with_capacity(tsse.len() + stage2_b64.len());
    merged.extend_from_slice(tsse.as_bytes());
    merged.extend_from_slice(stage2_b64);
    let prefix = BASE64
        .decode(&merged)
        .map_err(|_| AppError::Config("XM_STAGE3_INVALID".into()))?;
    if !looks_like_audio(&prefix) {
        return Err(AppError::Config("XM_AUDIO_INVALID".into()));
    }
    Ok(prefix)
}

fn aes_cbc_decrypt<C>(key: &[u8], iv: &[u8], data: &[u8]) -> AppResult<Vec<u8>>
where
    C: BlockCipherDecrypt<BlockSize = U16> + KeyInit,
{
    let cipher =
        C::new_from_slice(key).map_err(|_| AppError::Config("XM_CIPHER_KEY_INVALID".into()))?;
    if iv.len() != 16 || data.is_empty() || data.len() % 16 != 0 {
        return Err(AppError::Config("XM_CIPHER_INPUT_INVALID".into()));
    }

    let mut previous = [0u8; 16];
    previous.copy_from_slice(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(16) {
        let mut block = Block::try_from(chunk)
            .map_err(|_| AppError::Config("XM_CIPHER_INPUT_INVALID".into()))?;
        cipher.decrypt_block(&mut block);
        for i in 0..16 {
            out.push(block[i] ^ previous[i]);
        }
        previous.copy_from_slice(chunk);
    }
    Ok(out)
}

fn unpad_pkcs7(data: &[u8]) -> AppResult<&[u8]> {
    let pad = *data
        .last()
        .ok_or_else(|| AppError::Config("XM_PADDING_INVALID".into()))? as usize;
    if pad == 0
        || pad > 16
        || data.len() < pad
        || data[data.len() - pad..].iter().any(|b| *b as usize != pad)
    {
        return Err(AppError::Config("XM_PADDING_INVALID".into()));
    }
    Ok(&data[..data.len() - pad])
}

fn ascii_prefix(data: &[u8]) -> AppResult<&[u8]> {
    let end = data
        .iter()
        .position(|b| !b.is_ascii_graphic() && *b != b'\r' && *b != b'\n')
        .unwrap_or(data.len());
    if end == 0 {
        return Err(AppError::Config("XM_BASE64_INVALID".into()));
    }
    Ok(&data[..end])
}

fn hex_to_bytes(input: &str) -> AppResult<Vec<u8>> {
    let input = input.trim();
    if input.len() % 2 != 0 || !input.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::Config("XM_IV_INVALID".into()));
    }
    Ok((0..input.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&input[i..i + 2], 16).unwrap_or(0))
        .collect())
}

fn stage2_key(track_number: &str) -> AppResult<Vec<u8>> {
    if track_number.is_empty() || track_number.len() > 24 || !track_number.is_ascii() {
        return Err(AppError::Config("XM_TRACK_INVALID".into()));
    }
    let mut key = String::with_capacity(24);
    key.push_str(&STAGE2_PAD[..24 - track_number.len()]);
    key.push_str(track_number);
    Ok(key.into_bytes())
}

fn looks_like_audio(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    (data[0] == 0 && data[1] == 0 && data[2] == 0 && &data[4..8] == b"ftyp")
        || data.starts_with(b"ID3")
        || data.starts_with(b"fLaC")
        || data.starts_with(b"RIFF")
        || (data[0] == 0xff && data[1] & 0xe0 == 0xe0)
}

fn cache_path_for(src: &Path, meta: &fs::Metadata) -> AppResult<PathBuf> {
    let mut hasher = Sha256::new();
    hasher.update(src.to_string_lossy().as_bytes());
    hasher.update(meta.len().to_be_bytes());
    if let Ok(modified) = meta.modified() {
        if let Ok(duration) = modified.duration_since(UNIX_EPOCH) {
            hasher.update(duration.as_secs().to_be_bytes());
            hasher.update(duration.subsec_nanos().to_be_bytes());
        }
    }
    let dir = paths::cache_dir().join(CACHE_DIR);
    fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{:x}.m4a", hasher.finalize())))
}

fn write_cached_m4a(cache_path: &Path, prefix: &[u8], src: &mut File) -> AppResult<()> {
    let mut part_name = cache_path.as_os_str().to_os_string();
    part_name.push(".part");
    let part = PathBuf::from(part_name);

    let mut out = File::create(&part)?;
    out.write_all(prefix)?;
    std::io::copy(src, &mut out)?;
    out.flush()?;
    drop(out);

    if fs::rename(&part, cache_path).is_err() {
        if !cache_path.is_file() {
            return Err(AppError::Config("XM_CACHE_WRITE_FAILED".into()));
        }
        let _ = fs::remove_file(&part);
    }
    Ok(())
}

fn build_track(
    src: &Path,
    cache_path: &Path,
    frames: &HashMap<String, Vec<u8>>,
) -> AppResult<Track> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut duration = text_frame(frames, "TLEN").parse::<f64>().unwrap_or(0.0);
    if duration > 10_000.0 {
        duration /= 1000.0;
    }
    let mut bitrate = None;
    let mut sample_rate = None;
    let mut has_cover = false;

    if let Ok(tagged) = lofty::read_from_path(cache_path) {
        let props = tagged.properties();
        let probed = props.duration().as_secs_f64();
        if probed > 0.0 {
            duration = probed;
        }
        bitrate = props.audio_bitrate();
        sample_rate = props.sample_rate();
        has_cover = tagged
            .primary_tag()
            .map(|tag| !tag.pictures().is_empty())
            .unwrap_or(false);
    }
    if duration <= 0.0 {
        duration = crate::player::engine::probe_duration(cache_path).unwrap_or(0.0);
    }

    let title = text_frame(frames, "TIT2");
    let title = if title.is_empty() {
        src.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        title
    };
    let artist = text_frame(frames, "TPE1");
    let album = text_frame(frames, "TALB");
    let cache_meta = fs::metadata(cache_path)?;
    let mut hasher = Sha256::new();
    hasher.update(src.to_string_lossy().as_bytes());
    let id = format!("labxm-{:x}", hasher.finalize());

    Ok(Track {
        id,
        title,
        artists: if artist.is_empty() {
            Vec::new()
        } else {
            vec![artist]
        },
        album,
        album_id: None,
        duration,
        track_number: None,
        year: None,
        file_path: cache_path.to_string_lossy().into_owned(),
        file_size: cache_meta.len(),
        format: "M4A".to_string(),
        bitrate,
        sample_rate,
        codec: Some("aac".to_string()),
        codec_profile: None,
        rating: None,
        genre: None,
        composer: None,
        disc_number: None,
        has_cover,
        replaygain_db: None,
        replaygain_peak: None,
        replaygain_album_db: None,
        replaygain_album_peak: None,
        added_at: now,
        modified_at: now,
        is_cue: false,
        cue_offset: None,
        cue_source: None,
        is_sacd: false,
        sacd_track_index: 0,
        sacd_area: None,
        sacd_dsd_rate: None,
        metadata_pending: false,
        iso_placeholder: false,
    })
}

/// 防止把明显不是音频的字节当成缓存写出去。
#[cfg(test)]
mod tests {
    use super::*;

    fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
        let pad = 16 - data.len() % 16;
        let mut out = data.to_vec();
        out.extend(std::iter::repeat(pad as u8).take(pad));
        out
    }

    fn aes_cbc_encrypt<C>(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8>
    where
        C: aes::cipher::BlockCipherEncrypt<BlockSize = U16> + KeyInit,
    {
        let cipher = C::new_from_slice(key).unwrap();
        let padded = pkcs7_pad(data);
        let mut previous = [0u8; 16];
        previous.copy_from_slice(iv);
        let mut out = Vec::with_capacity(padded.len());
        for chunk in padded.chunks_exact(16) {
            let mut block = Block::try_from(chunk).unwrap();
            for i in 0..16 {
                block[i] ^= previous[i];
            }
            cipher.encrypt_block(&mut block);
            out.extend_from_slice(&block);
            previous.copy_from_slice(&block);
        }
        out
    }

    fn utf16_frame(value: &str) -> Vec<u8> {
        let mut out = vec![1, 0xff, 0xfe];
        for unit in value.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    #[test]
    fn synchsafe_size_decodes_id3v23() {
        assert_eq!(synchsafe_size(&[0x00, 0x00, 0x04, 0x34]), 564);
    }

    #[test]
    fn pkcs7_unpad_rejects_bad_padding() {
        assert_eq!(
            unpad_pkcs7(&[1, 2, 3, 4, 4, 4, 4, 4]).unwrap(),
            &[1, 2, 3, 4]
        );
        assert!(unpad_pkcs7(&[1, 2, 3, 4]).is_err());
    }

    #[test]
    fn stage2_key_matches_reference_shape() {
        let key = stage2_key("123456789").unwrap();
        assert_eq!(key.len(), 24);
        assert_eq!(&key[..15], b"123456781234567");
        assert_eq!(&key[15..], b"123456789");
    }

    #[test]
    fn detects_supported_audio_prefixes() {
        assert!(looks_like_audio(b"\x00\x00\x00\x20ftypM4A \x00"));
        assert!(looks_like_audio(b"ID3\x03\x00\x00\x00\x00\x00\x00\x00\x00"));
        assert!(looks_like_audio(b"fLaC\x00\x00\x00\x22\x00\x00\x00\x00"));
        assert!(!looks_like_audio(b"not audio at all"));
    }

    #[test]
    fn decrypt_prefix_rebuilds_known_m4a_header() {
        let audio = b"\x00\x00\x00\x20ftypM4A \x00\x00\x00\x01isom";
        let track = "123456789";
        // TSSE 是可直接拼接的 Base64 片段：首段长度必须是 3 的倍数，避免中间出现 padding。
        let tsse = BASE64.encode(&audio[..12]);
        let stage2_text = BASE64.encode(&audio[12..]);

        let key = stage2_key(track).unwrap();
        let stage1_cipher = aes_cbc_encrypt::<Aes192>(&key, &key[..16], stage2_text.as_bytes());
        let stage1_text = BASE64.encode(&stage1_cipher);

        let iv = [0x11u8; 16];
        let encrypted = aes_cbc_encrypt::<Aes256>(FIXED_KEY, &iv, stage1_text.as_bytes());

        let frames = HashMap::from([
            ("TSSE".to_string(), utf16_frame(&tsse)),
            ("TRCK".to_string(), utf16_frame(track)),
            ("TSRC".to_string(), utf16_frame(&"11".repeat(16))),
        ]);
        assert_eq!(decrypt_prefix(&encrypted, &frames).unwrap(), audio);
    }
}
