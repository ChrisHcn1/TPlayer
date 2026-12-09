//! Tauri 构建脚本（M0 骨架）
//!
//! 职责：生成 Tauri 运行时所需的上下文与权限 schema（输出到 src-tauri/gen/，该目录不入库）。
//! 注意：不要在此处加入业务构建逻辑；FFmpeg 等二进制资源的注入策略见 ARCHITECTURE.md §11。

fn main() {
    // Android：rodio/cpal 的 Oboe 后端由 C++ 实现，其静态库会引用
    // __cxa_pure_virtual / __cxa_throw / __gxx_personality_v0 等 C++ ABI 符号。
    // NDK 链接 -shared 时默认允许未定义符号，若不显式链接 C++ 运行时，
    // 产物能编译通过，但安装后 dlopen 会报
    // "cannot locate symbol __cxa_pure_virtual" 并在 Application.onCreate 阶段闪退。
    // 静态链入 NDK 的 libc++_static + libc++abi，不引入额外 .so，也无需改生成目录。
    // 注意：build.rs 运行在宿主平台，必须用 CARGO_CFG_TARGET_OS 判断目标平台。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-lib=c++_static");
        println!("cargo:rustc-link-lib=c++abi");

        // Android 15+ 的 16KB page size 设备要求 native 库的 ELF LOAD 段
        // p_align >= 16384。NDK 25 默认按 4KB(0x1000) 对齐，这类设备 dlopen
        // libtplayer_next_lib.so 会直接失败，表现为「安装成功但启动即闪退」，
        // 而 4KB 页的模拟器/旧机完全正常。指定 max-page-size 让链接器产出
        // 16KB 对齐段；该产物在 4KB 页设备上同样可加载。
        println!("cargo:rustc-link-arg=-Wl,-z,max-page-size=16384");
    }
    // Windows 桌面：将 ffmpeg 共享库 DLL 复制到可执行文件同级目录，
    // 供 ffmpeg-the-third 运行时经 OS 搜索（exe 所在目录）加载。
    #[cfg(all(windows, not(target_os = "android")))]
    {
        if let (Ok(ffmpeg_dir), Ok(out_dir)) = (std::env::var("FFMPEG_DIR"), std::env::var("OUT_DIR")) {
            let bin_dir = std::path::Path::new(&ffmpeg_dir).join("bin");
            if let Ok(entries) = std::fs::read_dir(&bin_dir) {
                // OUT_DIR = target/<profile>/build/<pkg>-<hash>/out，上溯 3 级即 profile 目录
                // （target/<profile>/，可执行文件所在目录），把 DLL 放其旁以便运行时加载。
                if let Some(profile_dir) = std::path::Path::new(&out_dir).ancestors().nth(3) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.extension().and_then(|e| e.to_str()) == Some("dll") {
                            let _ = std::fs::copy(&path, &profile_dir.join(path.file_name().unwrap()));
                        }
                    }
                    println!("cargo:rerun-if-changed={}", bin_dir.join("avcodec-62.dll").display());
                }
            }
        }
    }
    tauri_build::build()
}
