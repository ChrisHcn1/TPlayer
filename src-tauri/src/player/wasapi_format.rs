//! WASAPI 独占模式的波形格式构造。
//!
//! 独占模式要求提交给 `IAudioClient::Initialize` 的格式与设备原生格式一致，本模块负责：
//! - 把设备混音格式（`WAVEFORMATEX`）安全复制出来（该结构是 `packed(1)`，需逐字段 `read_unaligned`）；
//! - 按目标采样率 / 声道数 / 位深构造整数 PCM 独占格式；
//! - ≤2 声道用普通 `WAVEFORMATEX`，>2 声道用 `WAVEFORMATEXTENSIBLE`（WASAPI 要求多声道携带声道掩码）。

use windows::core::GUID;
use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0};

/// KSDATAFORMAT_SUBTYPE_PCM = {00000001-0000-0010-8000-00AA00389B71}。
/// 该常量在 `Win32::Media::KernelStreaming`，为避免额外 feature 链（会连带
/// `Win32_Devices_Properties`）在此本地定义。
pub const KSDATAFORMAT_SUBTYPE_PCM: GUID =
    GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);

/// `WAVEFORMATEX::wFormatTag` —— 整数 PCM。
const FORMAT_TAG_PCM: u16 = 0x0001;
/// `WAVEFORMATEX::wFormatTag` —— 扩展格式（多声道必须使用）。
const FORMAT_TAG_EXTENSIBLE: u16 = 0xFFFE;
/// 扩展格式的 `cbSize`（Samples 2 + dwChannelMask 4 + SubFormat 16）。
const FORMAT_EXTENSIBLE_CB_SIZE: u16 = 22;

/// 独占模式使用的波形格式。
///
/// ≤2 声道用普通 `WAVEFORMATEX`；>2 声道必须用 `WAVEFORMATEXTENSIBLE`
/// （WASAPI 要求多声道格式携带声道掩码）。用 `Box` 承载以保证内部指针稳定。
pub struct ExclusiveFormat {
    simple: WAVEFORMATEX,
    extensible: WAVEFORMATEXTENSIBLE,
    ptr: *const WAVEFORMATEX,
}

impl ExclusiveFormat {
    /// 按目标参数构造整数 PCM 独占格式。
    pub fn new(sample_rate: u32, channels: u16, bits_per_sample: u16) -> Box<Self> {
        let block_align = channels.saturating_mul(bits_per_sample / 8);
        let avg_bytes = sample_rate.saturating_mul(block_align as u32);
        let simple = WAVEFORMATEX {
            wFormatTag: FORMAT_TAG_PCM,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes,
            nBlockAlign: block_align,
            wBitsPerSample: bits_per_sample,
            cbSize: 0,
        };
        let mut this = Box::new(Self {
            simple,
            extensible: WAVEFORMATEXTENSIBLE {
                Format: WAVEFORMATEX {
                    wFormatTag: FORMAT_TAG_EXTENSIBLE,
                    nChannels: channels,
                    nSamplesPerSec: sample_rate,
                    nAvgBytesPerSec: avg_bytes,
                    nBlockAlign: block_align,
                    wBitsPerSample: bits_per_sample,
                    cbSize: FORMAT_EXTENSIBLE_CB_SIZE,
                },
                Samples: WAVEFORMATEXTENSIBLE_0 {
                    wValidBitsPerSample: bits_per_sample,
                },
                dwChannelMask: channel_mask(channels),
                SubFormat: KSDATAFORMAT_SUBTYPE_PCM,
            },
            ptr: std::ptr::null(),
        });
        // `addr_of!` 只取地址不取引用，避免 packed 字段的 unaligned 编译错误。
        this.ptr = if channels > 2 {
            std::ptr::addr_of!(this.extensible.Format).cast::<WAVEFORMATEX>()
        } else {
            std::ptr::addr_of!(this.simple).cast::<WAVEFORMATEX>()
        };
        this
    }

    /// 提交给 `Initialize` / `IsFormatSupported` 的格式指针。
    pub fn as_ptr(&self) -> *const WAVEFORMATEX {
        self.ptr
    }

    /// 采样率（Hz）。
    pub fn sample_rate(&self) -> u32 {
        self.simple.nSamplesPerSec
    }

    /// 声道数。
    pub fn channels(&self) -> u16 {
        self.simple.nChannels
    }

    /// 每采样位深（bit）。
    pub fn bits(&self) -> u16 {
        self.simple.wBitsPerSample
    }
}

/// 常见声道数对应的声道掩码（与 Windows 默认扬声器配置一致）。
pub fn channel_mask(channels: u16) -> u32 {
    match channels {
        1 => 0x4,
        2 => 0x3,
        3 => 0x7,
        4 => 0x33,
        5 => 0x37,
        6 => 0x3F,
        7 => 0x13F,
        8 => 0x63F,
        _ => 0,
    }
}

/// 从（packed 的）`WAVEFORMATEX` 指针复制一份可安全读取的副本。
///
/// `WAVEFORMATEX` 在 windows crate 里是 `#[repr(C, packed(1))]`，直接取引用会触发
/// "unaligned reference" 编译错误，因此逐字段 `read_unaligned`。
pub unsafe fn copy_format(src: *const WAVEFORMATEX) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: std::ptr::addr_of!((*src).wFormatTag).read_unaligned(),
        nChannels: std::ptr::addr_of!((*src).nChannels).read_unaligned(),
        nSamplesPerSec: std::ptr::addr_of!((*src).nSamplesPerSec).read_unaligned(),
        nAvgBytesPerSec: std::ptr::addr_of!((*src).nAvgBytesPerSec).read_unaligned(),
        nBlockAlign: std::ptr::addr_of!((*src).nBlockAlign).read_unaligned(),
        wBitsPerSample: std::ptr::addr_of!((*src).wBitsPerSample).read_unaligned(),
        cbSize: std::ptr::addr_of!((*src).cbSize).read_unaligned(),
    }
}
