//! 音频输出设备枚举与切换（桌面端）。
//!
//! cpal 0.15 无跨会话稳定的 device id，因此用设备名作为选择键；
//! 重名设备取第一个匹配。切换走引擎既有 ReopenStream 路径，
//! 从当前位置恢复播放，不中断状态机。

#[cfg(desktop)]
use rodio::cpal::traits::{DeviceTrait, HostTrait};
#[cfg(desktop)]
use serde::Serialize;
#[cfg(desktop)]
use tauri::{AppHandle, Manager, State};

#[cfg(desktop)]
use crate::error::{AppError, AppResult};
#[cfg(desktop)]
use crate::AppState;

/// 输出设备摘要
#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    /// cpal 设备名（作为选择键）
    pub name: String,
    /// 是否为当前系统默认设备
    pub is_default: bool,
    /// 是否与播放引擎当前使用的设备一致
    pub is_active: bool,
}

/// 枚举系统所有音频输出设备。
#[cfg(desktop)]
#[tauri::command]
pub fn audio_output_devices(state: State<'_, AppState>) -> AppResult<Vec<AudioDeviceInfo>> {
    let host = rodio::cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let active_name = {
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config.audio.output_device.clone().or_else(|| default_name.clone())
    };
    let mut devices = Vec::new();
    let iterator = host
        .output_devices()
        .map_err(|e| AppError::Player(format!("枚举输出设备失败: {e}")))?;
    for device in iterator {
        let Ok(name) = device.name() else { continue };
        devices.push(AudioDeviceInfo {
            is_default: default_name.as_deref() == Some(name.as_str()),
            is_active: active_name.as_deref() == Some(name.as_str()),
            name,
        });
    }
    // 默认设备排在最前，便于用户识别
    devices.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(devices)
}

/// 切换输出设备。None = 恢复系统默认设备。
/// 返回实际生效的设备名（指定设备不可用时会回退默认，此时返回默认名）。
#[cfg(desktop)]
#[tauri::command]
pub async fn audio_set_output_device(
    app: AppHandle,
    device: Option<String>,
) -> AppResult<Option<String>> {
    // 不做切换前预枚举校验：用户下拉框里的设备来自刚才的枚举，
    // 二次枚举遇到 USB/蓝牙热插拔抖动会误报「设备不存在」。
    // open_stream_for_device 本身已实现"找不到就回退默认并回报真实名字"。

    // 切设备是重活（halt sink + 重建流 + 重新解码当前曲目）：放到阻塞线程池，
    // 避免占用 Tauri async runtime；引擎句柄内部同步等回执，在阻塞线程上安全。
    let app_for_task = app.clone();
    let effective = tauri::async_runtime::spawn_blocking(move || -> AppResult<Option<String>> {
        let state = app_for_task.state::<AppState>().inner();
        // 有界等待：切设备走引擎重建流（可能等回执），无界 lock 会让 UI 卡死。
        let mut player = crate::commands::player::lock_player(&state.player)?;
        player.set_output_device(device)
    })
    .await
    .map_err(|e| AppError::Player(format!("输出设备切换任务失败: {e}")))??;

    // 持久化实际生效的设备名（不是请求名）；写盘失败不使已成功的切换报错，
    // 仅记录日志——下次启动会用默认设备，用户可重新选择。
    {
        let state = app.state::<AppState>();
        let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config.audio.output_device = effective.clone();
        let path = state.config_path.clone();
        if let Err(e) = config.save(&path) {
            eprintln!("[audio_device] 保存输出设备配置失败（本次切换仍生效）: {e}");
        }
    }

    Ok(effective)
}
