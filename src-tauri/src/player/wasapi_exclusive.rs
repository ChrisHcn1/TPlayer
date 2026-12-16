//! WASAPI 独占输出后端（Windows）。
//!
//! 通过 `IAudioClient` 的 `AUDCLNT_SHAREMODE_EXCLUSIVE` 让声卡绕过系统混音器、
//! 直接接收本进程推送的 PCM，这是 bit-perfect 播放的前提。
//!
//! 约束：
//! - **任何失败都 `return Err`，绝不 panic**：独占失败由调用方回退共享模式。
//! - 本阶段只做**初始化骨架**（打开默认输出 → 读原生混音格式 → 独占初始化 → 取渲染服务），
//!   不含播放循环（播放循环在 Phase 4 的引擎接入中实现）。
//! - COM 接口（`IAudioClient` 等）不是 `Send`/`Sync`，`AudioClient` 只能在创建它的线程内使用。
//!
//! 相关模块：格式构造见 [`super::wasapi_format`]，设备 / COM 访问见 [`super::wasapi_device`]。

use windows::Win32::Media::Audio::{IAudioClient, IAudioRenderClient, AUDCLNT_SHAREMODE_EXCLUSIVE};

use super::exclusive::SampleFormat;
use super::wasapi_device::{open_default_client, read_mix_format, ComGuard};
use super::wasapi_format::ExclusiveFormat;

/// 独占输出客户端。
///
/// 字段顺序即析构顺序：`_com` 放最后，保证 COM 套间在接口释放之后才 `CoUninitialize`。
pub struct AudioClient {
    client: IAudioClient,
    render: IAudioRenderClient,
    format: SampleFormat,
    buffer_size_frames: u32,
    _com: ComGuard,
}

impl AudioClient {
    /// 实际生效的采样格式。
    pub fn format(&self) -> SampleFormat {
        self.format
    }

    /// 独占缓冲区大小（帧）。
    pub fn buffer_size_frames(&self) -> u32 {
        self.buffer_size_frames
    }

    /// 底层音频客户端（Phase 4 播放循环使用）。
    pub fn client(&self) -> &IAudioClient {
        &self.client
    }

    /// 底层渲染客户端（Phase 4 播放循环使用）。
    pub fn render(&self) -> &IAudioRenderClient {
        &self.render
    }
}

impl Drop for AudioClient {
    fn drop(&mut self) {
        // 停止流、尽早把独占设备交还系统；析构中无法再处理错误，忽略返回值。
        let _ = unsafe { self.client.Stop() };
    }
}

/// 以独占模式初始化 WASAPI 输出。
///
/// 流程：进入 COM 套间 → 打开默认渲染设备 → 读原生混音格式 → 构造独占格式并 `Initialize`
/// → 取 `IAudioRenderClient` 与缓冲区大小。
///
/// `format` 中 `0` 表示"跟随设备原生值"。任何一步失败都返回 `Err`（错误信息含 HRESULT），
/// 由调用方回退共享模式。
pub fn exclusive_init(format: &SampleFormat) -> Result<AudioClient, String> {
    let com = ComGuard::enter()?;
    let client = open_default_client()?;
    let native = read_mix_format(&client)?;

    let sample_rate = if format.sample_rate > 0 {
        format.sample_rate
    } else {
        native.nSamplesPerSec
    };
    let channels = if format.channels > 0 {
        format.channels
    } else {
        native.nChannels
    };
    let bits = if format.bits_per_sample > 0 {
        format.bits_per_sample
    } else {
        native.wBitsPerSample
    };

    // 优先用请求的格式；不被支持时退回设备原生格式（bit-perfect 的首选）。
    let requested = ExclusiveFormat::new(sample_rate, channels, bits);
    let chosen = if unsafe {
        client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, requested.as_ptr(), None)
    }
    .is_ok()
    {
        requested
    } else {
        let fallback = ExclusiveFormat::new(
            native.nSamplesPerSec,
            native.nChannels,
            native.wBitsPerSample,
        );
        if unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, fallback.as_ptr(), None) }
            .is_ok()
        {
            fallback
        } else {
            return Err("设备不接受独占模式格式（IsFormatSupported 未通过）".to_string());
        }
    };

    // 独占模式必须给出非零缓冲时长（100ns 单位）：200ms 在延迟与抗欠载之间折中。
    // 轮询模式（非事件驱动）下 periodicity 必须为 0，否则 Initialize 报
    // AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL。
    const BUFFER_HNS: i64 = 2_000_000;
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            0,
            BUFFER_HNS,
            0,
            chosen.as_ptr(),
            None,
        )
    }
    .map_err(|e| format!("独占模式 Initialize 失败: {:#010X}", e.code().0))?;

    let render: IAudioRenderClient = unsafe {
        client
            .GetService()
            .map_err(|e| format!("获取 IAudioRenderClient 失败: {:#010X}", e.code().0))?
    };
    let buffer_size_frames = unsafe {
        client
            .GetBufferSize()
            .map_err(|e| format!("读取独占缓冲区大小失败: {:#010X}", e.code().0))?
    };

    let effective = SampleFormat {
        sample_rate: chosen.sample_rate(),
        channels: chosen.channels(),
        bits_per_sample: chosen.bits(),
    };

    Ok(AudioClient {
        client,
        render,
        format: effective,
        buffer_size_frames,
        _com: com,
    })
}

/// 查询默认输出设备是否支持指定采样率的独占输出。
///
/// 判定方式：先与设备原生混音格式的采样率比较；不一致时用 `IsFormatSupported` 探测
/// 该采样率的独占格式。任何异常都按"不支持"处理（返回 `false`），绝不 panic。
pub fn is_sample_rate_supported(rate: u32) -> bool {
    if rate == 0 {
        return false;
    }
    let _com = match ComGuard::enter() {
        Ok(com) => com,
        Err(_) => return false,
    };
    let client = match open_default_client() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let native = match read_mix_format(&client) {
        Ok(v) => v,
        Err(_) => return false,
    };

    if native.nSamplesPerSec == rate {
        return true;
    }
    let candidate = ExclusiveFormat::new(rate, native.nChannels, native.wBitsPerSample);
    unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, candidate.as_ptr(), None) }
        .is_ok()
}

/// 查询默认输出设备是否支持 DoP 所需的 24-bit 独占格式。
///
/// DoP 把 DSD 字节装进 24-bit PCM 容器，因此 `IsFormatSupported` 必须按
/// 2ch/24bit 探测；按设备原生位深探测会把 16-bit-only 设备误判为可用。
pub fn is_dop_format_supported(rate: u32) -> bool {
    if rate == 0 {
        return false;
    }
    let _com = match ComGuard::enter() {
        Ok(com) => com,
        Err(_) => return false,
    };
    let client = match open_default_client() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let fmt = ExclusiveFormat::new(rate, 2, 24);
    unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, fmt.as_ptr(), None) }.is_ok()
}

/// 本平台能否交付 DoP 直通（false = 不能，命令层据此把请求换算成 PCM）。
///
/// Windows 主路径是 WASAPI 独占 24-bit 容器；另保留可加载 ASIO 驱动的分支。
/// 探测任一常用 DSD 倍率对应的 PCM 采样率即可让开关可用；实际播放时若当前
/// 设备不接受目标采样率，`ExclusiveSink::start_dop` 会明确失败并回退 PCM。
pub fn dop_supported() -> bool {
    const DOP_RATES: [u32; 4] = [176_400, 352_800, 705_600, 1_411_200];
    DOP_RATES.iter().copied().any(is_dop_format_supported) || super::asio::is_available()
}
