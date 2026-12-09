//! 设置命令：加载/保存 config.json

use tauri::{AppHandle, Manager};

use crate::config::AppConfig;
use crate::error::AppResult;
use crate::AppState;

/// 加载完整配置
#[tauri::command]
pub fn settings_load(state: tauri::State<'_, AppState>) -> AppResult<AppConfig> {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    crate::player::handle::set_replaygain_album_mode(cfg.replaygain.mode == "album");
    Ok(cfg)
}

/// 保存完整配置（整体替换）
#[tauri::command]
pub async fn settings_save(app: AppHandle, config: AppConfig) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        // 整体替换配置时逐项校验曲库白名单：否则空串 / 根盘 / `..` 会被一次写入，
        // 让 compat_fs 的前缀比较退化为全盘放行。
        let validated: Vec<String> = config
            .library_dirs
            .iter()
            .map(|p| crate::security::validate_library_path(p))
            .collect::<AppResult<Vec<_>>>()?;
        let mut next = config.clone();
        next.library_dirs = validated;

        let mut current = state.config.lock().unwrap_or_else(|e| e.into_inner());
        // 先落盘再替换内存，保存失败时不留下「内存已改、磁盘未改」的不一致
        next.save(&state.config_path)?;
        *current = next;

        // 配置落盘后按新配置重启目录监控（目录白名单 / 开关变化即时生效）
        let watch_dirs = current.library_dirs.clone();
        let watch_enabled = current.watch.enabled;
        let album_mode = current.replaygain.mode == "album";
        drop(current);
        crate::player::handle::set_replaygain_album_mode(album_mode);
        state
            .watch
            .reconfigure(state.app.clone(), &watch_dirs, watch_enabled);
        Ok(())
    })
    .await
    .map_err(|e| crate::error::AppError::Library(format!("保存设置任务执行失败: {e}")))?
}
