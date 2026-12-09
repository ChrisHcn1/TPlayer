//! WASAPI 设备访问与 COM 套间管理。
//!
//! 独占模式必须先拿到"默认渲染端点"并激活 `IAudioClient`，同时处理 COM 套间的
//! 进入 / 退出（`CoInitializeEx` / `CoUninitialize`）。本模块把这些一次性动作集中起来，
//! 供 [`super::wasapi_exclusive`] 复用。
//!
//! 所有函数**只返回 `Err`，绝不 panic**：设备缺失、COM 未初始化等异常都以错误信息上报，
//! 由调用方回退共享模式。

use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

use super::wasapi_format::copy_format;

/// RPC_E_CHANGED_MODE —— COM 已被另一种套间模型初始化（可复用现有套间）。
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

/// COM 套间守卫：`CoInitializeEx` 由本守卫发起时，析构时 `CoUninitialize`。
pub struct ComGuard {
    owned: bool,
}

impl ComGuard {
    /// 进入 COM 套间（多线程公寓）。
    ///
    /// `S_FALSE`（已以相同模型初始化）与 `RPC_E_CHANGED_MODE`（已被其它模型初始化）
    /// 都视为可复用现有套间，因此**不**登记 `CoUninitialize`；其余失败一律报错。
    pub fn enter() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        match hr.0 {
            0 => Ok(Self { owned: true }),
            1 => Ok(Self { owned: false }),
            RPC_E_CHANGED_MODE => Ok(Self { owned: false }),
            _ => Err(format!("CoInitializeEx 失败: {:#010X}", hr.0)),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owned {
            unsafe { CoUninitialize() };
        }
    }
}

/// 打开默认渲染端点并激活 `IAudioClient`。
///
/// 设备枚举、端点获取、接口激活任一步失败都返回 `Err`（错误信息含 HRESULT）。
pub fn open_default_client() -> Result<IAudioClient, String> {
    let enumerator: IMMDeviceEnumerator = unsafe {
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("创建 MMDeviceEnumerator 失败: {:#010X}", e.code().0))?
    };
    let device = unsafe {
        enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| format!("获取默认输出设备失败: {:#010X}", e.code().0))?
    };
    unsafe {
        device
            .Activate::<IAudioClient>(CLSCTX_ALL, None)
            .map_err(|e| format!("激活 IAudioClient 失败: {:#010X}", e.code().0))
    }
}

/// 读取设备的原生混音格式（内部已释放 WASAPI 分配的内存）。
pub fn read_mix_format(client: &IAudioClient) -> Result<WAVEFORMATEX, String> {
    let mix_ptr = unsafe {
        client
            .GetMixFormat()
            .map_err(|e| format!("读取设备混音格式失败: {:#010X}", e.code().0))?
    };
    let native = unsafe { copy_format(mix_ptr) };
    unsafe { CoTaskMemFree(Some(mix_ptr as *const std::ffi::c_void)) };
    Ok(native)
}
