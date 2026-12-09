//! ASIO 输出后端（Windows）。
//!
//! 设计取舍（重要，见 spec）：
//!  - ASIO 没有 Rust 侧可直接依赖的「开箱可构建」绑定：`asio-sys` 需要 ASIO SDK
//!    （`CPAL_ASIO_DIR`），会让发布构建依赖构建期网络下载与 SDK 许可。因此这里直接按
//!    ASIO 2.3 公开接口声明 `IASIO` 虚表，用 `CoCreateInstance(CLSID, riid = CLSID)`
//!    加载已注册的 64 位驱动，不引入任何新依赖。
//!  - 驱动来自注册表 `HKLM\SOFTWARE\ASIO`（每个子键一个驱动，`CLSID` 值为 GUID）。
//!  - 所有驱动调用集中在该 sink 的**控制线程**（init/createBuffers/start/stop/dispose/release），
//!    音频回调只读共享状态；回调内任何失败都按静音处理，绝不 panic、绝不阻塞。
//!  - 没有可用驱动 / 初始化失败时返回 `Err`，由引擎逐级回退（WASAPI 独占 → 共享）。
//!
//! 诚实声明：本后端按公开接口实现，但本机无 ASIO 驱动 / 硬件，实际出声需真机验证。

use std::ffi::c_void;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::core::{w, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
use windows::Win32::System::Com::{
    CLSIDFromString, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE,
};

use super::decode_ring::{ring_capacity_for, DecodedRing, StereoResampler};
use super::dsd::{DopPacker, DopRing, DsdInfo, DsdReader, DOP_FRAME_BYTES};
use super::exclusive::SampleFormat;
use super::AsioDriverInfo;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 读取注册表字符串值（失败返回 None，不 panic）。
fn read_reg_string(key: HKEY, name: PCWSTR) -> Option<String> {
    let mut ty = REG_VALUE_TYPE(0);
    let mut size: u32 = 0;
    let rc = unsafe { RegQueryValueExW(key, name, None, Some(&mut ty), None, Some(&mut size)) };
    if !rc.is_ok() || size == 0 || ty != REG_SZ {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let mut got = size;
    let rc = unsafe {
        RegQueryValueExW(
            key,
            name,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut got),
        )
    };
    if !rc.is_ok() {
        return None;
    }
    let u16s: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|c| *c != 0)
        .collect();
    String::from_utf16(&u16s).ok()
}

/// 枚举一个注册表视图（64 / 32 位）。
fn enumerate_view(view: REG_SAM_FLAGS, bits: u32, loadable: bool) -> Vec<AsioDriverInfo> {
    let mut out = Vec::new();
    let mut root = HKEY::default();
    let flags = REG_SAM_FLAGS(KEY_READ.0 | view.0);
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\ASIO"),
            0,
            flags,
            &mut root,
        )
    };
    if !rc.is_ok() {
        return out;
    }
    let mut index = 0u32;
    loop {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                root,
                index,
                PWSTR(name.as_mut_ptr()),
                &mut len,
                None,
                PWSTR::null(),
                None,
                None,
            )
        };
        if rc == ERROR_NO_MORE_ITEMS || !rc.is_ok() {
            break;
        }
        let driver_name = String::from_utf16_lossy(&name[..len as usize]);
        let wide = to_wide(&driver_name);
        let mut sub = HKEY::default();
        let rc = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(wide.as_ptr()),
                0,
                REG_SAM_FLAGS(KEY_READ.0 | view.0),
                &mut sub,
            )
        };
        if rc.is_ok() {
            if let Some(clsid) = read_reg_string(sub, w!("CLSID")) {
                out.push(AsioDriverInfo {
                    name: driver_name,
                    clsid,
                    bits,
                    loadable,
                });
            }
            let _ = unsafe { RegCloseKey(sub) };
        }
        index += 1;
    }
    let _ = unsafe { RegCloseKey(root) };
    out
}

/// 列出所有已注册 ASIO 驱动（64 位在前）。注册表异常返回空 Vec。
pub fn list_drivers() -> Vec<AsioDriverInfo> {
    let mut drivers = enumerate_view(KEY_WOW64_64KEY, 64, true);
    drivers.extend(enumerate_view(KEY_WOW64_32KEY, 32, false));
    drivers
}

/// 是否存在可尝试加载的 64 位驱动。
pub fn is_available() -> bool {
    list_drivers().iter().any(|d| d.loadable)
}

// ===================== IASIO 原始接口 =====================

const ASE_OK: i32 = 0;
const ASIO_TRUE: i32 = 1;

/// ASIO 采样类型（仅列 LSB；Windows 驱动几乎只用 LSB）。
const ASIOST_INT16_LSB: i32 = 16;
const ASIOST_INT24_LSB: i32 = 17;
const ASIOST_INT32_LSB: i32 = 18;
const ASIOST_FLOAT32_LSB: i32 = 19;
const ASIOST_FLOAT64_LSB: i32 = 20;

#[repr(C)]
struct AsioBufferInfo {
    is_input: i32,
    channel_num: i32,
    buffers: [*mut c_void; 2],
}

#[repr(C)]
struct AsioChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    channel_group: i32,
    sample_type: i32,
    name: [i8; 32],
}

#[repr(C)]
struct AsioCallbacks {
    buffer_switch: Option<unsafe extern "system" fn(i32, i32)>,
    sample_rate_did_change: Option<unsafe extern "system" fn(f64)>,
    asio_message: Option<unsafe extern "system" fn(i32, i32, *mut c_void, *mut f64) -> i32>,
    buffer_switch_time_info:
        Option<unsafe extern "system" fn(*mut c_void, i32, i32) -> *mut c_void>,
}

/// ASIO 2.3 `IASIO` 虚表：顺序固定，不得调整。
#[repr(C)]
struct AsioVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    init: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    get_driver_name: unsafe extern "system" fn(*mut c_void, *mut i8),
    get_driver_version: unsafe extern "system" fn(*mut c_void) -> i32,
    get_error_message: unsafe extern "system" fn(*mut c_void, *mut i8),
    start: unsafe extern "system" fn(*mut c_void) -> i32,
    stop: unsafe extern "system" fn(*mut c_void) -> i32,
    get_channels: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_latencies: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_buffer_size:
        unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_sample_rate: unsafe extern "system" fn(*mut c_void, *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_clock_sources: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32) -> i32,
    set_clock_source: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    get_sample_position:
        unsafe extern "system" fn(*mut c_void, *mut [i32; 2], *mut [i64; 2]) -> i32,
    get_channel_info: unsafe extern "system" fn(*mut c_void, *mut AsioChannelInfo) -> i32,
    create_buffers: unsafe extern "system" fn(
        *mut c_void,
        *mut AsioBufferInfo,
        i32,
        i32,
        *mut AsioCallbacks,
    ) -> i32,
    dispose_buffers: unsafe extern "system" fn(*mut c_void) -> i32,
    control_panel: unsafe extern "system" fn(*mut c_void) -> i32,
    future: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
    output_ready: unsafe extern "system" fn(*mut c_void) -> i32,
}

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        rclsid: *const GUID,
        punkouter: *mut c_void,
        dwclscontext: u32,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
}

struct ComGuard {
    owned: bool,
}

impl ComGuard {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // S_OK / S_FALSE 都需要配对 CoUninitialize；RPC_E_CHANGED_MODE 表示线程已用
        // 其它套间模型初始化，可以使用但不负责收尾。
        Self { owned: hr.0 >= 0 }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owned {
            unsafe { CoUninitialize() };
        }
    }
}

/// 已加载的 ASIO 实例（Drop 时 Release）。
struct AsioInstance {
    ptr: *mut c_void,
}

impl AsioInstance {
    fn vtbl(&self) -> &AsioVtbl {
        unsafe { &*(*(self.ptr as *const *const AsioVtbl)) }
    }
}

impl Drop for AsioInstance {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            let _ = unsafe { (self.vtbl().release)(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

unsafe fn load_driver(clsid_str: &str) -> Result<AsioInstance, String> {
    let wide = to_wide(clsid_str);
    let clsid = CLSIDFromString(PCWSTR(wide.as_ptr()))
        .map_err(|e| format!("ASIO CLSID 无效（{clsid_str}）: {e}"))?;
    let mut ptr: *mut c_void = std::ptr::null_mut();
    // ASIO 驱动以 CLSID 同时作为 IID 注册（PortAudio 等实现同此做法）。
    let hr = unsafe {
        CoCreateInstance(
            &clsid,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER.0,
            &clsid,
            &mut ptr,
        )
    };
    if hr < 0 || ptr.is_null() {
        return Err(format!(
            "无法创建 ASIO 驱动实例（CLSID {clsid_str}，HRESULT {hr:#010X}；32 位驱动无法在 64 位进程加载）"
        ));
    }
    Ok(AsioInstance { ptr })
}

unsafe fn driver_name_of(inst: &AsioInstance) -> String {
    let mut buf = [0i8; 64];
    (inst.vtbl().get_driver_name)(inst.ptr, buf.as_mut_ptr());
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

// ===================== 共享状态与回调 =====================

struct AsioShared {
    volume: AtomicU32,
    paused: AtomicBool,
    stop: AtomicBool,
    finished: AtomicBool,
    seamless: AtomicBool,
    sample_type: AtomicI32,
    channels: AtomicUsize,
    buffer_frames: AtomicUsize,
    ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>>,
    dop_slot: Arc<Mutex<Option<Arc<DopRing>>>>,
    out_ptrs: [[AtomicPtr<u8>; 2]; 2],
    frames_written: AtomicU64,
    /// DoP 打包暂存：仅 ASIO 回调线程访问（见 `fill_buffer` 的安全注释）。
    dop_scratch: std::cell::UnsafeCell<Vec<u8>>,
}

unsafe impl Send for AsioShared {}
unsafe impl Sync for AsioShared {}

impl AsioShared {
    fn new(
        ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>>,
        dop_slot: Arc<Mutex<Option<Arc<DopRing>>>>,
    ) -> Self {
        Self {
            volume: AtomicU32::new(1.0f32.to_bits()),
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            seamless: AtomicBool::new(false),
            sample_type: AtomicI32::new(ASIOST_INT16_LSB),
            channels: AtomicUsize::new(2),
            buffer_frames: AtomicUsize::new(512),
            ring_slot,
            dop_slot,
            out_ptrs: [
                [
                    AtomicPtr::new(std::ptr::null_mut()),
                    AtomicPtr::new(std::ptr::null_mut()),
                ],
                [
                    AtomicPtr::new(std::ptr::null_mut()),
                    AtomicPtr::new(std::ptr::null_mut()),
                ],
            ],
            frames_written: AtomicU64::new(0),
            dop_scratch: std::cell::UnsafeCell::new(Vec::new()),
        }
    }
}

static ACTIVE: AtomicPtr<AsioShared> = AtomicPtr::new(std::ptr::null_mut());
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

fn record_error(msg: String) {
    eprintln!("[asio] {msg}");
    if let Ok(mut g) = LAST_ERROR.lock() {
        if g.is_none() {
            *g = Some(msg);
        }
    }
}

/// 最近一次 ASIO 渲染错误（供设置页展示）。
pub fn last_error() -> Option<String> {
    LAST_ERROR.lock().ok().and_then(|g| g.clone())
}

/// 已写入设备的总帧数（诊断用）。
pub fn frames_written() -> u64 {
    let ptr = ACTIVE.load(Ordering::Relaxed);
    if ptr.is_null() {
        0
    } else {
        unsafe { (*ptr).frames_written.load(Ordering::Relaxed) }
    }
}

fn sample_bytes(sample_type: i32) -> usize {
    match sample_type {
        ASIOST_INT16_LSB => 2,
        ASIOST_INT24_LSB => 3,
        ASIOST_FLOAT64_LSB => 8,
        _ => 4,
    }
}

fn sample_bits(sample_type: i32) -> u16 {
    match sample_type {
        ASIOST_INT16_LSB => 16,
        ASIOST_INT24_LSB => 24,
        ASIOST_FLOAT32_LSB => 32,
        ASIOST_FLOAT64_LSB => 64,
        _ => 32,
    }
}

#[inline]
unsafe fn write_pcm(dst: *mut u8, sample: i16, sample_type: i32) {
    match sample_type {
        ASIOST_INT16_LSB => std::ptr::write_unaligned(dst as *mut i16, sample),
        ASIOST_INT24_LSB => {
            let v = ((sample as i32) << 8).to_le_bytes();
            std::ptr::copy_nonoverlapping(v.as_ptr(), dst, 3);
        }
        ASIOST_FLOAT32_LSB => {
            std::ptr::write_unaligned(dst as *mut f32, sample as f32 / 32768.0);
        }
        ASIOST_FLOAT64_LSB => {
            std::ptr::write_unaligned(dst as *mut f64, sample as f64 / 32768.0);
        }
        _ => {
            let v = ((sample as i32) << 16).to_le_bytes();
            std::ptr::copy_nonoverlapping(v.as_ptr(), dst, 4);
        }
    }
}

/// 写一帧 DoP（24-bit 规范帧 6 字节）：24 位容器直写；32 位容器左对齐扩展。
#[inline]
unsafe fn write_dop(ch0: *mut u8, ch1: *mut u8, frame: usize, src: &[u8], sample_type: i32) {
    match sample_type {
        ASIOST_INT24_LSB => {
            std::ptr::copy_nonoverlapping(src.as_ptr(), ch0.add(frame * 3), 3);
            std::ptr::copy_nonoverlapping(src.as_ptr().add(3), ch1.add(frame * 3), 3);
        }
        ASIOST_INT32_LSB => {
            // 24-bit 字左对齐到 32 位：小端字节为 [0, b1, b0, marker]。
            let l = [0u8, src[0], src[1], src[2]];
            let r = [0u8, src[3], src[4], src[5]];
            std::ptr::copy_nonoverlapping(l.as_ptr(), ch0.add(frame * 4), 4);
            std::ptr::copy_nonoverlapping(r.as_ptr(), ch1.add(frame * 4), 4);
        }
        _ => {}
    }
}

unsafe fn fill_buffer(shared: &AsioShared, index: usize) {
    let frames = shared.buffer_frames.load(Ordering::Relaxed);
    let sample_type = shared.sample_type.load(Ordering::Relaxed);
    let ch0 = shared.out_ptrs[0][index].load(Ordering::Relaxed);
    let ch1 = shared.out_ptrs[1][index].load(Ordering::Relaxed);
    if ch0.is_null() || ch1.is_null() || frames == 0 {
        return;
    }
    let paused = shared.paused.load(Ordering::Relaxed);
    let bytes = sample_bytes(sample_type);

    // DoP 优先：非暂停且 DopRing 存在。
    let dop = if paused {
        None
    } else {
        shared.dop_slot.try_lock().ok().and_then(|g| g.clone())
    };
    if let Some(ring) = dop {
        // SAFETY: dop_scratch 只在 ASIO 回调线程内读写（创建后仅回调访问），
        // 不存在与其它线程并发访问。
        let scratch = unsafe { &mut *shared.dop_scratch.get() };
        scratch.clear();
        scratch.resize(frames * DOP_FRAME_BYTES, 0);
        let got = ring.try_pop_bytes(scratch);
        let complete = got / DOP_FRAME_BYTES;
        for f in 0..frames {
            if f < complete {
                let src = &scratch[f * DOP_FRAME_BYTES..(f + 1) * DOP_FRAME_BYTES];
                unsafe { write_dop(ch0, ch1, f, src, sample_type) };
            } else {
                unsafe {
                    std::ptr::write_bytes(ch0.add(f * bytes), 0, bytes);
                    std::ptr::write_bytes(ch1.add(f * bytes), 0, bytes);
                }
                if got == 0 && ring.is_finished() {
                    shared.finished.store(true, Ordering::Relaxed);
                }
            }
        }
        shared
            .frames_written
            .fetch_add(frames as u64, Ordering::Relaxed);
        return;
    }

    let pcm = if paused {
        None
    } else {
        shared.ring_slot.try_lock().ok().and_then(|g| g.clone())
    };
    let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed)).clamp(0.0, 1.0);
    for f in 0..frames {
        let (mut l, mut r) = (0i16, 0i16);
        if let Some(ring) = pcm.as_ref() {
            l = ring.pop_realtime().unwrap_or(0);
            r = ring.pop_realtime().unwrap_or(0);
        }
        // 音量在 ASIO 回调（写设备前）应用：调整在下一个缓冲即可听见，
        // 不再受解码环形预填深度影响。
        if volume < 1.0 {
            l = ((l as f32) * volume).clamp(-32768.0, 32767.0) as i16;
            r = ((r as f32) * volume).clamp(-32768.0, 32767.0) as i16;
        }
        unsafe {
            write_pcm(ch0.add(f * bytes), l, sample_type);
            write_pcm(ch1.add(f * bytes), r, sample_type);
        }
    }
    if pcm.as_ref().is_some_and(|r| r.is_finished()) {
        shared.finished.store(true, Ordering::Relaxed);
    }
    shared
        .frames_written
        .fetch_add(frames as u64, Ordering::Relaxed);
}

unsafe extern "system" fn buffer_switch(index: i32, _direct: i32) {
    let ptr = ACTIVE.load(Ordering::Acquire);
    if ptr.is_null() {
        return;
    }
    fill_buffer(&*ptr, index.max(0) as usize);
}

unsafe extern "system" fn buffer_switch_time_info(
    _params: *mut c_void,
    index: i32,
    _direct: i32,
) -> *mut c_void {
    buffer_switch(index, 0);
    std::ptr::null_mut()
}

unsafe extern "system" fn sample_rate_did_change(_rate: f64) {
    record_error("ASIO 驱动报告采样率变化，建议重新播放以协商新格式".into());
}

unsafe extern "system" fn asio_message(
    selector: i32,
    value: i32,
    _message: *mut c_void,
    _opt: *mut f64,
) -> i32 {
    match selector {
        // kAsioSelectorSupported
        1 => match value {
            2..=7 => 1,
            _ => 0,
        },
        // kAsioEngineVersion
        2 => 2,
        // kAsioSupportsTimeInfo
        7 => 1,
        _ => 0,
    }
}

// ===================== AsioSink =====================

struct SharedAtomics {
    volume: AtomicU32,
    paused: AtomicBool,
    stop: AtomicBool,
    seamless: AtomicBool,
}

impl SharedAtomics {
    fn new() -> Self {
        Self {
            volume: AtomicU32::new(1.0f32.to_bits()),
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            seamless: AtomicBool::new(false),
        }
    }
}

/// ASIO 播放端：与 `ExclusiveSink` 同形（泵线程 + 环形 + 驱动回调）。
pub struct AsioSink {
    shared: Arc<SharedAtomics>,
    asio_shared: Arc<AsioShared>,
    format: SampleFormat,
    buffer_frames: u32,
    sample_type: i32,
    driver_name: String,
    ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>>,
    dop_slot: Arc<Mutex<Option<Arc<DopRing>>>>,
    pump: Mutex<Option<JoinHandle<()>>>,
    control: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for AsioSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "AsioSink {{ driver: {}, rate: {}, bits: {}, buffer: {} }}",
            self.driver_name,
            self.format.sample_rate,
            self.format.bits_per_sample,
            self.buffer_frames
        )
    }
}

fn retire_thread(handle: Option<JoinHandle<()>>) {
    let Some(h) = handle else { return };
    let deadline = std::time::Instant::now() + Duration::from_millis(500);
    while !h.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    if h.is_finished() {
        let _ = h.join();
    }
}

impl AsioSink {
    /// 打开第一个可加载的 ASIO 驱动并启动回调。失败返回可读原因。
    pub fn open(requested_rate: u32) -> Result<Self, String> {
        if let Ok(mut g) = LAST_ERROR.lock() {
            *g = None;
        }
        let driver = list_drivers()
            .into_iter()
            .find(|d| d.loadable)
            .ok_or_else(|| "未检测到可用的 64 位 ASIO 驱动".to_string())?;

        let shared = Arc::new(SharedAtomics::new());
        let ring_slot: Arc<Mutex<Option<Arc<DecodedRing>>>> = Arc::new(Mutex::new(None));
        let dop_slot: Arc<Mutex<Option<Arc<DopRing>>>> = Arc::new(Mutex::new(None));
        let asio_shared = Arc::new(AsioShared::new(ring_slot.clone(), dop_slot.clone()));
        let (tx, rx) = mpsc::channel::<Result<(SampleFormat, u32, i32, String), String>>();

        let ctl_shared = shared.clone();
        let ctl_asio = asio_shared.clone();
        let clsid = driver.clsid.clone();
        let name = driver.name.clone();
        let control = std::thread::Builder::new()
            .name("asio-control".into())
            .spawn(move || control_loop(&clsid, &name, requested_rate, ctl_shared, ctl_asio, tx))
            .map_err(|e| format!("创建 ASIO 控制线程失败: {e}"))?;

        let (format, buffer_frames, sample_type, driver_name) = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "ASIO 初始化超时".to_string())??;

        Ok(Self {
            shared,
            asio_shared,
            format,
            buffer_frames,
            sample_type,
            driver_name,
            ring_slot,
            dop_slot,
            pump: Mutex::new(None),
            control: Mutex::new(Some(control)),
        })
    }

    pub fn driver_name(&self) -> &str {
        &self.driver_name
    }

    pub fn format(&self) -> SampleFormat {
        self.format
    }

    pub fn is_alive(&self) -> bool {
        if self.shared.stop.load(Ordering::Relaxed) {
            return false;
        }
        self.control
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|h| !h.is_finished()))
            .unwrap_or(false)
    }

    pub fn dop_capable(&self) -> bool {
        matches!(self.sample_type, ASIOST_INT24_LSB | ASIOST_INT32_LSB)
    }

    pub fn set_volume(&self, volume: f32) {
        let v = volume.clamp(0.0, 1.0);
        self.shared.volume.store(v.to_bits(), Ordering::Relaxed);
        self.asio_shared
            .volume
            .store(v.to_bits(), Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
        self.asio_shared.paused.store(paused, Ordering::Relaxed);
    }

    pub fn request_seamless_swap(&self) {
        self.shared.seamless.store(true, Ordering::Relaxed);
        self.asio_shared.seamless.store(true, Ordering::Relaxed);
    }

    pub fn append<S>(&self, source: S)
    where
        S: rodio::Source<Item = i16> + Send + 'static,
    {
        if self.shared.seamless.swap(false, Ordering::Relaxed) {
            self.append_seamless(source);
            return;
        }
        // DoP 与 PCM 互斥：新 PCM 源进来先中止 DoP。
        self.clear();
        let ring = DecodedRing::new(ring_capacity_for(self.format.sample_rate));
        if let Ok(mut slot) = self.ring_slot.lock() {
            *slot = Some(ring.clone());
        }
        self.asio_shared.finished.store(false, Ordering::Relaxed);
        let handle = self.spawn_pump(source, ring);
        if let Ok(mut guard) = self.pump.lock() {
            retire_thread(guard.take());
            *guard = handle;
        }
    }

    fn append_seamless<S>(&self, source: S)
    where
        S: rodio::Source<Item = i16> + Send + 'static,
    {
        let ring = DecodedRing::new(ring_capacity_for(self.format.sample_rate));
        self.asio_shared.finished.store(false, Ordering::Relaxed);
        let dst_rate = self.format.sample_rate;
        let pump_ring = ring.clone();
        let shared = self.shared.clone();
        let handle = std::thread::Builder::new()
            .name("asio-pump-swap".into())
            .spawn(move || pump_source(source, pump_ring, dst_rate, shared))
            .ok();
        // 等新环攒到约 200ms（最多 1.5s），旧环继续出声，随后原子换环。
        let threshold = ((self.buffer_frames / 2) as usize * 2)
            .max(self.format.sample_rate as usize / 4)
            .max(4096);
        let deadline = std::time::Instant::now() + Duration::from_millis(1500);
        while !ring.is_finished()
            && !self.shared.stop.load(Ordering::Relaxed)
            && !self.shared.paused.load(Ordering::Relaxed)
        {
            if ring.pre_decode_ready(threshold) || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Ok(mut slot) = self.ring_slot.lock() {
            if let Some(old) = slot.replace(ring) {
                old.set_done();
            }
        }
        if let Ok(mut guard) = self.pump.lock() {
            retire_thread(guard.take());
            *guard = handle;
        }
    }

    fn spawn_pump<S>(&self, source: S, ring: Arc<DecodedRing>) -> Option<JoinHandle<()>>
    where
        S: rodio::Source<Item = i16> + Send + 'static,
    {
        if let Ok(mut slot) = self.dop_slot.lock() {
            if let Some(old) = slot.take() {
                old.abort();
            }
        }
        let shared = self.shared.clone();
        let dst_rate = self.format.sample_rate;
        std::thread::Builder::new()
            .name("asio-pump".into())
            .spawn(move || pump_source(source, ring, dst_rate, shared))
            .ok()
    }

    /// 启动 DoP：设备格式必须与 `info.pcm_rate()` 一致，否则拒绝（避免变调）。
    pub fn start_dop(
        &self,
        path: &std::path::Path,
        info: &DsdInfo,
        start_ms: u64,
    ) -> Result<(), String> {
        if !self.dop_capable() {
            return Err("ASIO 驱动的采样类型不支持 24-bit DoP".to_string());
        }
        if self.format.sample_rate != info.pcm_rate() {
            return Err(format!(
                "ASIO 设备采样率 {} Hz 与 DoP 目标 {} Hz 不一致（驱动不支持该采样率）",
                self.format.sample_rate,
                info.pcm_rate()
            ));
        }
        self.stop_dop_ring();
        let ring = Arc::new(DopRing::new(super::dsd::dop_ring_frames(info.pcm_rate())));
        if let Ok(mut slot) = self.dop_slot.lock() {
            *slot = Some(ring.clone());
        }
        if let Ok(mut slot) = self.ring_slot.lock() {
            if let Some(old) = slot.take() {
                old.abort();
            }
        }
        self.asio_shared.finished.store(false, Ordering::Relaxed);
        let shared = self.shared.clone();
        let path = path.to_path_buf();
        let info = *info;
        let handle = std::thread::Builder::new()
            .name("asio-dop".into())
            .spawn(move || {
                super::decode_ring::elevate_producer_priority();
                let Ok((mut reader, _)) = DsdReader::open(&path) else {
                    ring.set_done();
                    return;
                };
                if start_ms > 0 {
                    let _ = reader.seek_ms(start_ms);
                }
                let mut packer = DopPacker::new(&info);
                let mut group = Vec::new();
                let mut frames = Vec::new();
                loop {
                    if ring.is_finished() || shared.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match reader.next_group(&mut group) {
                        Ok(true) => {
                            frames.clear();
                            if packer.pack(&group, &mut frames) == 0 {
                                continue;
                            }
                            if !ring.push(&frames) {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
                ring.set_done();
            })
            .ok();
        if let Ok(mut guard) = self.pump.lock() {
            retire_thread(guard.take());
            *guard = handle;
        }
        Ok(())
    }

    fn stop_dop_ring(&self) {
        if let Ok(mut slot) = self.dop_slot.lock() {
            if let Some(old) = slot.take() {
                old.abort();
            }
        }
    }

    pub fn clear(&self) {
        self.stop_dop_ring();
        if let Ok(mut slot) = self.ring_slot.lock() {
            if let Some(ring) = slot.take() {
                ring.abort();
            }
        }
        self.asio_shared.finished.store(false, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.asio_shared.stop.store(true, Ordering::Relaxed);
        self.shared.paused.store(false, Ordering::Relaxed);
        self.asio_shared.paused.store(false, Ordering::Relaxed);
        self.clear();
        if let Ok(mut guard) = self.pump.lock() {
            retire_thread(guard.take());
        }
        if let Ok(mut guard) = self.control.lock() {
            retire_thread(guard.take());
        }
        super::decode_ring::set_output_rate_override(None);
    }

    pub fn empty(&self) -> bool {
        self.asio_shared.finished.load(Ordering::Relaxed)
    }
}

impl Drop for AsioSink {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 泵线程：把 Source 链重采样到设备采样率并写入 DecodedRing。
fn pump_source<S>(mut source: S, ring: Arc<DecodedRing>, dst_rate: u32, shared: Arc<SharedAtomics>)
where
    S: rodio::Source<Item = i16>,
{
    super::decode_ring::elevate_producer_priority();
    let src_rate = source.sample_rate();
    let src_channels = source.channels();
    let mut resampler = StereoResampler::new(src_rate, dst_rate);
    let mut batch: Vec<i16> = Vec::with_capacity(4096);
    loop {
        if ring.is_finished() || shared.stop.load(Ordering::Relaxed) {
            break;
        }
        if shared.paused.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        batch.clear();
        for _ in 0..4096 {
            match source.next() {
                Some(s) => batch.push(s),
                None => break,
            }
        }
        if batch.is_empty() {
            break;
        }
        let out = if src_rate == dst_rate && src_channels == 2 {
            batch.clone()
        } else {
            resampler.process(&batch, src_channels)
        };
        // 音量不在此处应用（泵线程预填环形缓冲，乘在环里会延迟数秒）；
        // 统一由 ASIO 回调在写设备前实时应用。
        ring.push_slice(&out);
    }
    ring.set_done();
}

type OpenResult = (SampleFormat, u32, i32, String);

/// 控制线程：COM → 加载驱动 → 协商格式 → createBuffers → start → 等待停止 → 收尾。
fn control_loop(
    clsid: &str,
    name: &str,
    requested_rate: u32,
    shared: Arc<SharedAtomics>,
    asio_shared: Arc<AsioShared>,
    tx: mpsc::Sender<Result<OpenResult, String>>,
) {
    let _com = ComGuard::enter();

    let fail = |msg: String| {
        record_error(msg.clone());
        let _ = tx.send(Err(msg));
    };

    let inst = match unsafe { load_driver(clsid) } {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let vtbl = inst.vtbl();

    unsafe {
        if (vtbl.init)(inst.ptr, std::ptr::null_mut()) != ASIO_TRUE {
            return fail(format!("ASIO 驱动 init 失败: {name}"));
        }
    }
    let driver_name = {
        let n = unsafe { driver_name_of(&inst) };
        if n.is_empty() {
            name.to_string()
        } else {
            n
        }
    };

    let (mut out_ch, mut in_ch) = (0i32, 0i32);
    if unsafe { (vtbl.get_channels)(inst.ptr, &mut out_ch, &mut in_ch) } != ASE_OK || out_ch < 2 {
        return fail(format!(
            "ASIO 驱动输出声道不足 2（{out_ch} 输出 / {in_ch} 输入）"
        ));
    }

    // 采样率：优先用户曲目采样率，不被支持时沿用驱动当前值（泵负责重采样）。
    let mut actual_rate = 0f64;
    unsafe {
        if (vtbl.get_sample_rate)(inst.ptr, &mut actual_rate) != ASE_OK || actual_rate <= 0.0 {
            return fail("ASIO 驱动无法报告当前采样率".to_string());
        }
        if requested_rate > 0
            && (actual_rate as u32) != requested_rate
            && (vtbl.can_sample_rate)(inst.ptr, requested_rate as f64) == ASE_OK
            && (vtbl.set_sample_rate)(inst.ptr, requested_rate as f64) == ASE_OK
        {
            actual_rate = requested_rate as f64;
        }
        let mut reread = 0f64;
        if (vtbl.get_sample_rate)(inst.ptr, &mut reread) == ASE_OK && reread > 0.0 {
            actual_rate = reread;
        }
    }

    let (mut min_size, mut max_size, mut preferred, mut granularity) = (0i32, 0i32, 0i32, 0i32);
    unsafe {
        (vtbl.get_buffer_size)(
            inst.ptr,
            &mut min_size,
            &mut max_size,
            &mut preferred,
            &mut granularity,
        );
    }
    let _ = granularity;
    let mut buffer_frames = if preferred > 0 {
        preferred
    } else if max_size > 0 {
        max_size.min(1024)
    } else {
        512
    };
    if min_size > 0 {
        buffer_frames = buffer_frames.max(min_size);
    }
    buffer_frames = buffer_frames.clamp(32, 4096);

    // 输出通道 0 的采样类型决定写入方式。
    let mut info = AsioChannelInfo {
        channel: 0,
        is_input: 0,
        is_active: 0,
        channel_group: 0,
        sample_type: ASIOST_INT16_LSB,
        name: [0; 32],
    };
    if unsafe { (vtbl.get_channel_info)(inst.ptr, &mut info) } != ASE_OK {
        return fail("ASIO 驱动无法报告输出通道格式".to_string());
    }
    if !matches!(
        info.sample_type,
        ASIOST_INT16_LSB
            | ASIOST_INT24_LSB
            | ASIOST_INT32_LSB
            | ASIOST_FLOAT32_LSB
            | ASIOST_FLOAT64_LSB
    ) {
        return fail(format!(
            "ASIO 输出采样类型不受支持（type={}，仅支持 LSB 16/24/32/float）",
            info.sample_type
        ));
    }

    asio_shared
        .sample_type
        .store(info.sample_type, Ordering::Relaxed);
    asio_shared
        .buffer_frames
        .store(buffer_frames as usize, Ordering::Relaxed);
    asio_shared.channels.store(2, Ordering::Relaxed);

    let mut buffers = [
        AsioBufferInfo {
            is_input: 0,
            channel_num: 0,
            buffers: [std::ptr::null_mut(); 2],
        },
        AsioBufferInfo {
            is_input: 0,
            channel_num: 1,
            buffers: [std::ptr::null_mut(); 2],
        },
    ];
    let mut callbacks = AsioCallbacks {
        buffer_switch: Some(buffer_switch),
        sample_rate_did_change: Some(sample_rate_did_change),
        asio_message: Some(asio_message),
        buffer_switch_time_info: Some(buffer_switch_time_info),
    };
    let rc = unsafe {
        (vtbl.create_buffers)(
            inst.ptr,
            buffers.as_mut_ptr(),
            2,
            buffer_frames,
            &mut callbacks,
        )
    };
    if rc != ASE_OK {
        return fail(format!("ASIO createBuffers 失败（{rc}）"));
    }

    for (ch, ch_buffers) in buffers.iter().enumerate() {
        for (idx, buffer) in ch_buffers.buffers.iter().enumerate() {
            asio_shared.out_ptrs[ch][idx].store(*buffer as *mut u8, Ordering::Relaxed);
        }
    }

    // 让引擎侧环形按实际独占采样率工作。
    let actual_u32 = actual_rate.round().max(1.0) as u32;
    super::decode_ring::set_output_rate_override(Some(actual_u32));
    ACTIVE.store(
        Arc::as_ptr(&asio_shared) as *mut AsioShared,
        Ordering::SeqCst,
    );

    if unsafe { (vtbl.start)(inst.ptr) } != ASE_OK {
        ACTIVE.store(std::ptr::null_mut(), Ordering::SeqCst);
        unsafe {
            (vtbl.dispose_buffers)(inst.ptr);
        }
        // 启动失败：清掉采样率覆盖，避免回退共享输出时仍按 ASIO 采样率重采样。
        super::decode_ring::set_output_rate_override(None);
        return fail("ASIO 驱动 start 失败（设备可能被其它程序占用）".to_string());
    }

    let format = SampleFormat {
        sample_rate: actual_u32,
        channels: 2,
        bits_per_sample: sample_bits(info.sample_type),
    };
    if tx
        .send(Ok((
            format,
            buffer_frames as u32,
            info.sample_type,
            driver_name,
        )))
        .is_err()
    {
        unsafe {
            (vtbl.stop)(inst.ptr);
        }
        ACTIVE.store(std::ptr::null_mut(), Ordering::SeqCst);
        unsafe {
            (vtbl.dispose_buffers)(inst.ptr);
        }
        super::decode_ring::set_output_rate_override(None);
        return;
    }

    // 等待停止（引擎线程通过 shared.stop 通知）。
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(20));
    }
    unsafe {
        (vtbl.stop)(inst.ptr);
    }
    ACTIVE.store(std::ptr::null_mut(), Ordering::SeqCst);
    unsafe {
        (vtbl.dispose_buffers)(inst.ptr);
    }
    // inst Drop → Release；_com Drop → CoUninitialize。
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clsid_roundtrip() {
        // CLSIDFromString 只做解析，不需要初始化 COM。
        let s = "{00000000-0000-0000-0000-000000000000}";
        let wide = to_wide(s);
        let g = unsafe { CLSIDFromString(PCWSTR(wide.as_ptr())) }.expect("合法 CLSID");
        assert_eq!(g, GUID::from_u128(0));
    }

    #[test]
    fn list_drivers_never_panics() {
        // 本机可能没有任何 ASIO 驱动：只要求不 panic。
        let _ = list_drivers();
    }
}
