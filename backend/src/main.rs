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

/// Linux 下 jemalloc 的默认归还策略：限制 arena 数量并在 2 秒内将空闲页归还内核。
#[cfg(all(target_os = "linux", not(target_env = "msvc")))]
#[unsafe(export_name = "_rjem_malloc_conf")]
static JEMALLOC_CONF: JemallocConfPtr =
    JemallocConfPtr(c"dirty_decay_ms:2000,muzzy_decay_ms:2000,narenas:2,tcache_max:4096".as_ptr());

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

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    panic_safety::install();
    if observability::init_bootstrap().is_err() {
        return report_error(&app::AppError::new(
            app::AppErrorKind::RuntimeFatal,
            "bootstrap 日志初始化失败",
        ));
    }

    match app::run().await {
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
