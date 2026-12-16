//! 标签编辑器（写音频文件标签 + SQLite）与批量重命名。
//!
//! - `library_update_tags`：优先写回音频文件标签；成功则清掉对应字段 override（文件即真相源），
//!   不支持的格式 / 虚拟轨 / 写入失败则保留 override（DB 优先，重扫不回滚）；
//! - `library_reset_tags`：删除 override 并从文件头重读，恢复为文件标签；
//! - `library_preview_rename` / `library_apply_rename`：模板渲染 → 预览 → 确认执行，
//!   重命名后按原 id 直接 rebind file_path，保住收藏 / 评分 / 历史 / 歌单引用，
//!   并对新旧路径登记 self-write 抑制 watcher 误删旧记录。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, AppResult};
use crate::library::models::{TagPatch, Track};
use crate::library::{persist, scan};
use crate::AppState;

use super::compat_fs::ensure_library_path;

const EDITABLE_FIELDS: &[&str] = &[
    "title", "artists", "album", "genre", "composer", "discNumber", "trackNumber", "year",
];

/// 单曲写回结果：tag = 已写入文件；fallback = 仅写 DB（格式不支持 / 失败）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagWriteOutcome {
    pub track_id: String,
    pub target: String,
    pub detail: String,
}

/// 标签编辑提交：优先写回音频文件标签，返回更新曲目与逐轨写回结果。
#[tauri::command]
pub async fn library_update_tags(
    app: AppHandle,
    track_ids: Vec<String>,
    patch: TagPatch,
    fields: Vec<String>,
) -> AppResult<serde_json::Value> {
    let fields: Vec<String> = fields
        .into_iter()
        .filter(|f| EDITABLE_FIELDS.contains(&f.as_str()))
        .collect();
    if fields.is_empty() {
        return Ok(serde_json::json!({ "tracks": [], "outcomes": [] }));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let mut outcomes: Vec<TagWriteOutcome> = Vec::with_capacity(track_ids.len());

        for id in &track_ids {
            // 先取曲目的文件路径与虚拟轨标志（写文件前）
            let track = {
                let library = state
                    .library
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                library.get_track(id)
            };
            let Some(track) = track else { continue };

            let virtual_track = track.is_cue || track.is_sacd || track.iso_placeholder;
            // 写回文件：成功 → target=tag；不支持 / 失败 → target=fallback（保留 DB override）
            let write_result = persist::write_tag_patch(
                &track.file_path,
                virtual_track,
                &patch,
                &fields,
            );
            let (target, detail) = match write_result {
                Ok(("tag", label)) => ("tag", format!("已写入音频标签（{label}）")),
                Ok((_, reason)) => ("fallback", format!("{reason}，编辑仅保存到曲库")),
                Err(err) => ("fallback", format!("写入文件失败（{err}），编辑仅保存到曲库")),
            };

            // 写库（tracks + track_overrides）
            {
                let mut library = state
                    .library
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                library.update_track_tags(id, &patch, &fields)?;
                // 文件写入成功：清掉对应字段 override，文件即唯一真相源
                if target == "tag" {
                    let _ = library.clear_track_overrides(id, &fields);
                }
            }
            outcomes.push(TagWriteOutcome {
                track_id: id.clone(),
                target: target.to_string(),
                detail,
            });
        }

        let updated: Vec<Track> = {
            let library = state
                .library
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            track_ids
                .iter()
                .filter_map(|id| library.get_track(id))
                .collect()
        };
        let _ = state
            .player
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_track_changes(&updated, &[]);
        let _ = app.emit(
            "library://tracks-resolved",
            serde_json::json!({ "tracks": &updated, "removedIds": Vec::<String>::new() }),
        );
        Ok(serde_json::json!({ "tracks": updated, "outcomes": outcomes }))
    })
    .await
    .map_err(|e| AppError::Library(format!("标签编辑任务执行失败: {e}")))?
}

/// 恢复为文件标签：删除字段 override 后从文件头重读并写库。
#[tauri::command]
pub async fn library_reset_tags(
    app: AppHandle,
    track_ids: Vec<String>,
    fields: Vec<String>,
) -> AppResult<Vec<Track>> {
    let fields: Vec<String> = fields
        .into_iter()
        .filter(|f| EDITABLE_FIELDS.contains(&f.as_str()))
        .collect();
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        {
            let mut library = state
                .library
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for id in &track_ids {
                library.clear_track_overrides(id, &fields)?;
            }
        }
        let mut updated = Vec::with_capacity(track_ids.len());
        for id in &track_ids {
            let track = {
                let library = state
                    .library
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                library.get_track(id)
            };
            let Some(track) = track else { continue };
            // 虚拟轨、占位轨没有可重读的普通文件标签，保持原样。
            if track.is_cue || track.is_sacd || track.metadata_pending {
                updated.push(track);
                continue;
            }
            let Some(fresh) = scan::reparse_tags_from_file(&track) else {
                updated.push(track);
                continue;
            };
            {
                let mut library = state
                    .library
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let _ = library.apply_scan(std::slice::from_ref(&fresh), &[]);
            }
            updated.push(fresh);
        }
        let _ = state
            .player
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_track_changes(&updated, &[]);
        let _ = app.emit(
            "library://tracks-resolved",
            serde_json::json!({ "tracks": &updated, "removedIds": Vec::<String>::new() }),
        );
        Ok(updated)
    })
    .await
    .map_err(|e| AppError::Library(format!("恢复文件标签任务执行失败: {e}")))?
}

/// 重命名预览项。status: ok / unchanged / conflict / invalid / virtual / cueReferenced / missing
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenamePreviewItem {
    pub track_id: String,
    pub old_path: String,
    pub new_path: String,
    pub status: String,
}

/// 模板变量：%artist% / %title% / %album% / %trackNumber% / %discNumber% / %year% / %genre%
fn render_template(template: &str, track: &Track) -> String {
    let artist = if track.artists.is_empty() {
        "Unknown Artist".to_string()
    } else {
        track.artists.join(" & ")
    };
    let title = if track.title.trim().is_empty() {
        "Unknown Title".to_string()
    } else {
        track.title.clone()
    };
    let album = if track.album.trim().is_empty() {
        "Unknown Album".to_string()
    } else {
        track.album.clone()
    };
    let pairs = [
        ("%artist%", artist),
        ("%title%", title),
        ("%album%", album),
        (
            "%trackNumber%",
            track.track_number.map(|v| v.to_string()).unwrap_or_default(),
        ),
        (
            "%discNumber%",
            track.disc_number.map(|v| v.to_string()).unwrap_or_default(),
        ),
        ("%year%", track.year.map(|v| v.to_string()).unwrap_or_default()),
        ("%genre%", track.genre.clone().unwrap_or_default()),
    ];
    let mut out = template.to_string();
    for (key, value) in pairs {
        out = out.replace(key, &value);
    }
    sanitize_filename(&out)
}

/// 清洗文件名：非法字符改下划线，合并空白，去首尾空格与点。
fn sanitize_filename(raw: &str) -> String {
    const INVALID: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if INVALID.contains(&ch) {
            out.push('_');
            prev_space = false;
        } else if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim().trim_matches('.').trim().to_string()
}

fn target_path(old: &Path, template: &str, track: &Track) -> AppResult<PathBuf> {
    let stem = render_template(template, track);
    if stem.is_empty() {
        return Err(AppError::Library("重命名模板结果为空".into()));
    }
    let ext = old
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    Ok(old.with_file_name(format!("{stem}{ext}")))
}

fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// 生成重命名预览（不落盘）。
#[tauri::command]
pub async fn library_preview_rename(
    app: AppHandle,
    track_ids: Vec<String>,
    template: String,
) -> AppResult<Vec<RenamePreviewItem>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let (tracks, cue_paths) = {
            let library = state
                .library
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let tracks: Vec<Track> = track_ids
                .iter()
                .filter_map(|id| library.get_track(id))
                .collect();
            let cue_paths: Vec<String> = library
                .cue_tracks()?
                .into_iter()
                .map(|t| t.file_path)
                .collect();
            (tracks, cue_paths)
        };
        let mut out = Vec::with_capacity(tracks.len());
        for track in tracks {
            let old_path = PathBuf::from(&track.file_path);
            let mut status = "ok".to_string();
            let new_path = if track.is_cue || track.is_sacd {
                status = "virtual".into();
                old_path.clone()
            } else if !old_path.exists() {
                status = "missing".into();
                old_path.clone()
            } else if cue_paths
                .iter()
                .any(|p| same_path(Path::new(p), &old_path))
            {
                // 被 CUE 的 FILE 行引用的音频：改名会让虚拟轨失效。
                status = "cueReferenced".into();
                old_path.clone()
            } else {
                match target_path(&old_path, &template, &track) {
                    Ok(p) => p,
                    Err(_) => {
                        status = "invalid".into();
                        old_path.clone()
                    }
                }
            };
            if status == "ok" {
                if same_path(&new_path, &old_path) {
                    status = "unchanged".into();
                } else if new_path.exists() {
                    status = "conflict".into();
                } else if old_path.parent() != new_path.parent() {
                    // 模板不允许跨目录（防止越出受管根目录）。
                    status = "invalid".into();
                } else if ensure_library_path(state, &new_path.to_string_lossy()).is_err() {
                    status = "invalid".into();
                }
            }
            out.push(RenamePreviewItem {
                track_id: track.id,
                old_path: track.file_path,
                new_path: new_path.to_string_lossy().into_owned(),
                status,
            });
        }
        Ok(out)
    })
    .await
    .map_err(|e| AppError::Library(format!("重命名预览任务执行失败: {e}")))?
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameApplyItem {
    pub track_id: String,
    pub new_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameResult {
    pub renamed: usize,
    pub failed: Vec<RenameFailure>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameFailure {
    pub track_id: String,
    pub reason: String,
}

/// 执行重命名：移动文件（含同名 .lrc）→ 按原 id rebind 路径 → emit 增量刷新。
/// 任一步失败则回滚已移动的文件，DB 事务尚未提交所以无需回滚数据。
#[tauri::command]
pub async fn library_apply_rename(
    app: AppHandle,
    items: Vec<RenameApplyItem>,
    rename_lyrics: bool,
) -> AppResult<RenameResult> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let tracks: Vec<Track> = {
            let library = state
                .library
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            items
                .iter()
                .filter_map(|item| library.get_track(&item.track_id))
                .collect()
        };
        let cue_paths: Vec<String> = {
            let library = state
                .library
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            library.cue_tracks()?.into_iter().map(|t| t.file_path).collect()
        };

        let mut moved: Vec<(PathBuf, PathBuf, Option<(PathBuf, PathBuf)>)> = Vec::new();
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut failed: Vec<RenameFailure> = Vec::new();

        for item in &items {
            let Some(track) = tracks.iter().find(|t| t.id == item.track_id) else {
                failed.push(RenameFailure {
                    track_id: item.track_id.clone(),
                    reason: "曲目不存在".into(),
                });
                continue;
            };
            let reason = if track.is_cue || track.is_sacd {
                Some("虚拟轨不可重命名")
            } else if cue_paths
                .iter()
                .any(|p| same_path(Path::new(p), Path::new(&track.file_path)))
            {
                Some("被 CUE 引用")
            } else {
                None
            };
            if let Some(reason) = reason {
                failed.push(RenameFailure {
                    track_id: item.track_id.clone(),
                    reason: reason.into(),
                });
                continue;
            }

            let old_path = PathBuf::from(&track.file_path);
            let new_path = PathBuf::from(&item.new_path);
            if new_path == old_path || new_path.exists() || old_path.parent() != new_path.parent() {
                failed.push(RenameFailure {
                    track_id: item.track_id.clone(),
                    reason: "目标路径无效或已存在".into(),
                });
                continue;
            }
            if let Err(e) = ensure_library_path(state, &item.new_path) {
                failed.push(RenameFailure {
                    track_id: item.track_id.clone(),
                    reason: format!("路径被拒绝: {e}"),
                });
                continue;
            }

            persist::mark_self_write(&old_path);
            persist::mark_self_write(&new_path);

            let lrc_pair = if rename_lyrics {
                let old_lrc = old_path.with_extension("lrc");
                let new_lrc = new_path.with_extension("lrc");
                if old_lrc.exists() {
                    persist::mark_self_write(&old_lrc);
                    persist::mark_self_write(&new_lrc);
                    Some((old_lrc, new_lrc))
                } else {
                    None
                }
            } else {
                None
            };

            if let Err(e) = std::fs::rename(&old_path, &new_path) {
                failed.push(RenameFailure {
                    track_id: item.track_id.clone(),
                    reason: format!("移动失败: {e}"),
                });
                continue;
            }
            if let Some((ref old_lrc, ref new_lrc)) = lrc_pair {
                let _ = std::fs::rename(old_lrc, new_lrc);
            }
            moved.push((old_path, new_path.clone(), lrc_pair));
            pairs.push((item.track_id.clone(), new_path.to_string_lossy().into_owned()));
        }

        if pairs.is_empty() {
            return Ok(RenameResult {
                renamed: 0,
                failed,
            });
        }

        if let Err(e) = {
            let mut library = state
                .library
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            library.rebind_track_paths(&pairs)
        } {
            // DB 更新失败：把已移动的文件全部还原。
            for (old, new, lrc) in moved.iter().rev() {
                let _ = std::fs::rename(new, old);
                if let Some((old_lrc, new_lrc)) = lrc {
                    let _ = std::fs::rename(new_lrc, old_lrc);
                }
            }
            return Err(e);
        }

        let updated: Vec<Track> = {
            let library = state
                .library
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pairs
                .iter()
                .filter_map(|(id, _)| library.get_track(id))
                .collect()
        };
        let _ = state
            .player
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_track_changes(&updated, &[]);
        let _ = app.emit(
            "library://tracks-resolved",
            serde_json::json!({ "tracks": &updated, "removedIds": Vec::<String>::new() }),
        );

        Ok(RenameResult {
            renamed: pairs.len(),
            failed,
        })
    })
    .await
    .map_err(|e| AppError::Library(format!("重命名任务执行失败: {e}")))?
}
