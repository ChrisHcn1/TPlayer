//! SACD ISO 虚拟轨导出为 DSF/DFF 文件到用户指定目录。
//!
//! 复用播放链同一个 `pre_export_sacd_dsf`：它已按 DST/未压缩、立体声/多声道
//! 选择 DSF 或 DFF 缓存，因此"导出的文件"与"听到的声音"走同一条已验证路径。
//! 导出只复制缓存文件，不重写解码逻辑。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::error::{AppError, AppResult};
use crate::library::sacd::{pre_export_sacd_dsf, SacdDisc};
use crate::AppState;

/// 导出事件：前端据此显示进度与逐轨结果
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum SacdExportEvent {
    Started { total: usize },
    Progress { done: usize, total: usize, title: String },
    Failed { title: String, message: String },
    Finished { exported: usize, failed: usize },
}

fn emit(app: &AppHandle, event: SacdExportEvent) {
    let _ = app.emit("sacd-export://event", &event);
}

/// 导出结果（命令返回值）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SacdExportResult {
    pub exported: usize,
    pub failed: usize,
    pub output_dir: String,
}

/// 清洗文件名主干：非法字符替换、去首尾空白与句点（Windows 兼容）
fn sanitize_stem(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0') {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    if trimmed.is_empty() {
        "track".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

/// 绝不覆盖已有文件：同名顺延 " (n)"，与 converter 的 unique_output 同语义
fn unique_output(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{stem}.{ext}"));
    let mut n = 1;
    while candidate.exists() {
        candidate = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    candidate
}

/// 校验用户指定输出目录：绝对路径、无 `..`、非文件系统根、长度受限。
/// 只做词法校验——导出目录由用户通过系统对话框选定，不应限制在曲库白名单内。
fn validate_output_dir(input: &str) -> AppResult<PathBuf> {
    let path = PathBuf::from(input);
    if input.is_empty() || input.len() > 4096 || !path.is_absolute() {
        return Err(AppError::Library("导出目录必须是绝对路径".into()));
    }
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(AppError::Library("导出目录不能包含 ..".into()));
    }
    if path.parent().is_none() {
        return Err(AppError::Library("导出目录不能是文件系统根目录".into()));
    }
    Ok(path)
}

/// 批量导出选中的 SACD 虚拟轨到用户目录。
///
/// 每轨从播放链缓存复制为 `01 - Title.dsf`（或 DST 轨的 .dff），自动避开同名文件。
/// 单轨失败不影响其余轨；通过 `sacd-export://event` 推送进度。
#[tauri::command]
pub async fn sacd_export_tracks(
    app: AppHandle,
    state: State<'_, AppState>,
    track_ids: Vec<String>,
    output_dir: String,
) -> AppResult<SacdExportResult> {
    let out_dir = validate_output_dir(&output_dir)?;
    let output_dir_display = out_dir.to_string_lossy().to_string();
    std::fs::create_dir_all(&out_dir).map_err(|e| {
        AppError::Library(format!("创建导出目录失败: {e}"))
    })?;

    let tracks = {
        let store = state.inner().library.lock().unwrap_or_else(|e| e.into_inner());
        store.get_tracks_batch(&track_ids)
    };
    let selected: Vec<_> = track_ids
        .iter()
        .filter_map(|id| tracks.get(id))
        .filter(|t| t.is_sacd)
        .cloned()
        .collect();

    if selected.is_empty() {
        return Err(AppError::Library("没有可导出的 SACD 曲目".into()));
    }
    let total = selected.len();
    emit(&app, SacdExportEvent::Started { total });

    // app 需要在阻塞任务内与任务结束后各用一次
    let app_in_task = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        // 按 ISO 分组：同一张碟只 open 一次
        let mut by_iso: HashMap<String, Vec<crate::library::models::Track>> = HashMap::new();
        for track in selected {
            by_iso.entry(track.file_path.clone()).or_default().push(track);
        }

        let mut exported = 0usize;
        let mut failed = 0usize;
        for (iso, mut tracks) in by_iso {
            let disc = match SacdDisc::open(Path::new(&iso)) {
                Some(d) => d,
                None => {
                    for t in &tracks {
                        failed += 1;
                        emit(
                            &app_in_task,
                            SacdExportEvent::Failed {
                                title: t.title.clone(),
                                message: "无法打开 SACD ISO".into(),
                            },
                        );
                    }
                    continue;
                }
            };
            tracks.sort_by_key(|t| t.sacd_track_index);
            for track in tracks {
                let title = track.title.clone();
                let outcome = (|| -> Result<(), String> {
                    let cached = pre_export_sacd_dsf(Path::new(&iso), &disc, track.sacd_track_index as usize)?;
                    let ext = cached
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("dsf")
                        .to_ascii_lowercase();
                    let artist = track.artists.first().map(String::as_str).unwrap_or("");
                    let number = track
                        .track_number
                        .map(|n| format!("{n:02} - "))
                        .unwrap_or_default();
                    let stem = sanitize_stem(&format!("{number}{artist} - {title}"));
                    let target = unique_output(&out_dir, &stem, &ext);
                    std::fs::copy(&cached, &target)
                        .map_err(|e| format!("复制导出文件失败: {e}"))?;
                    Ok(())
                })();
                match outcome {
                    Ok(()) => exported += 1,
                    Err(message) => {
                        failed += 1;
                        emit(
                            &app_in_task,
                            SacdExportEvent::Failed {
                                title: title.clone(),
                                message,
                            },
                        );
                    }
                }
                emit(
                    &app_in_task,
                    SacdExportEvent::Progress {
                        done: exported + failed,
                        total,
                        title,
                    },
                );
            }
        }
        SacdExportResult {
            exported,
            failed,
            output_dir: output_dir_display,
        }
    })
    .await
    .map_err(|e| AppError::Library(format!("SACD 导出任务执行失败: {e}")))?;

    emit(
        &app,
        SacdExportEvent::Finished {
            exported: result.exported,
            failed: result.failed,
        },
    );
    Ok(result)
}
