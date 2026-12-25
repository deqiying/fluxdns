use std::process::ExitCode;

#[cfg(all(target_os = "linux", not(target_env = "msvc")))]
#[global_allocator]
static GLOBAL_ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(all(target_os = "linux", not(target_env = "msvc")))]
#[repr(transparent)]
struct JemallocConfPtr(*const core::ffi::c_char);

#[cfg(all(target_os = "linux", not(target_env = "msvc")))]
// SAFETY: 仅指向进程整个生命周期内只读的静态 NUL 结尾 C 字符串字面量。
unsafe impl Sync for JemallocConfPtr {}

/// Linux（glibc）下 jemalloc 默认回收策略：开启后台回收线程、限制 arena、禁用透明大页并快速归还空闲页。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[unsafe(export_name = "_rjem_malloc_conf")]
static JEMALLOC_CONF: JemallocConfPtr = JemallocConfPtr(
    c"background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:0,narenas:2,tcache_max:4096,thp:never,metadata_thp:disabled"
        .as_ptr(),
);

/// Linux（musl/OpenWrt 等非 glibc）下 jemalloc 默认回收策略：保持 `_rjem_` 前缀与静态链接兼容，
/// 禁用 muzzy 延迟页与透明大页，避免额外后台线程对精简静态环境的潜在兼容性影响。
#[cfg(all(target_os = "linux", not(target_env = "gnu"), not(target_env = "msvc")))]
#[unsafe(export_name = "_rjem_malloc_conf")]
static JEMALLOC_CONF: JemallocConfPtr = JemallocConfPtr(
    c"dirty_decay_ms:1000,muzzy_decay_ms:0,narenas:2,tcache_max:4096,thp:never,metadata_thp:disabled"
        .as_ptr(),
);

pub mod app;
pub mod cache;
pub mod config;
pub mod diagnostics;
pub mod dns;
pub mod management;
pub mod observability;
mod panic_safety;
pub mod policy;
pub mod ports;
pub mod resolution;
pub mod resource;
pub mod runtime;
pub mod service;
pub mod storage;
#[cfg(test)]
mod test_support;
pub mod transport;
pub mod upstream;

/// 确保依赖默认 builder 的 rustls 客户端已安装进程级 crypto provider。
///
/// 并行或重复调用会保留最先安装的 provider，避免测试和运行时初始化顺序影响 TLS。
pub(crate) fn ensure_rustls_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// 在 Linux 下关闭当前进程及后续派生线程的透明大页（THP）合并，
/// 避免宿主机 `THP=always` 把 jemalloc/glibc 空洞页折叠进 2 MiB 大页导致 RSS 无法回落。
#[cfg(target_os = "linux")]
fn disable_transparent_hugepages() {
    const PR_SET_THP_DISABLE: core::ffi::c_int = 41;
    unsafe extern "C" {
        fn prctl(
            option: core::ffi::c_int,
            arg2: core::ffi::c_ulong,
            arg3: core::ffi::c_ulong,
            arg4: core::ffi::c_ulong,
            arg5: core::ffi::c_ulong,
        ) -> core::ffi::c_int;
    }
    // SAFETY: `PR_SET_THP_DISABLE` (41) 仅作用于当前进程且无需特权能力，失败时安全忽略。
    let _ = unsafe { prctl(PR_SET_THP_DISABLE, 1, 0, 0, 0) };
}

#[cfg(not(target_os = "linux"))]
fn disable_transparent_hugepages() {}

fn main() -> ExitCode {
    disable_transparent_hugepages();
    panic_safety::install();
    if observability::init_bootstrap().is_err() {
        return report_error(&app::AppError::new(
            app::AppErrorKind::RuntimeFatal,
            "bootstrap 日志初始化失败",
        ));
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            return report_error(&app::AppError::new(
                app::AppErrorKind::RuntimeFatal,
                "异步运行时初始化失败",
            ));
        }
    };

    match runtime.block_on(app::run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report_error(&error),
    }
}

fn report_error(error: &app::AppError) -> ExitCode {
    eprintln!(
        "FluxDNS 退出：kind={} message={}",
        error.kind(),
        error.safe_message()
    );
    ExitCode::from(error.exit_code().value())
}
