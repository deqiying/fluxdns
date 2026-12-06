//! 进程级分配器与 SQLite 内存探针，以及 Linux glibc 堆回收辅助。
//!
//! 不引入额外 allocator crate：Linux glibc 目标直接调用 C 标准库 `mallinfo2` / `malloc_trim`，
//! 全平台复用已链接的 `libsqlite3` 统计当前进程内 SQLite 真实堆内存。

use std::sync::atomic::{AtomicU64, Ordering};

static TRIM_COUNT: AtomicU64 = AtomicU64::new(0);

/// Linux glibc 周期自动 `malloc_trim(0)` 的空闲保留触发阈值（4 MiB）。
pub(crate) const AUTO_TRIM_RETAINED_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

/// 分配器实测字节快照（仅在支持的平台可用）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AllocatorStats {
    /// 应用已分配且在用的堆字节（glibc `uordblks`）。
    pub(crate) allocated_bytes: u64,
    /// 已释放但仍保留在分配器 arena 中的空闲字节（glibc `fordblks`）。
    pub(crate) free_retained_bytes: u64,
    /// 通过 `mmap` 分配的大块字节（glibc `hblkhd`）。
    pub(crate) mmap_bytes: u64,
    /// 非 mmap 堆区向系统申请的总字节（glibc `arena`）。
    pub(crate) arena_bytes: u64,
}

/// 进程内 SQLite 全局堆内存实测统计。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SqliteMemoryStats {
    /// 当前 SQLite 引擎正在使用的总字节数（`sqlite3_memory_used`）。
    pub(crate) used_bytes: u64,
    /// 进程启动以来 SQLite 堆内存峰值（`sqlite3_memory_highwater(0)`）。
    pub(crate) highwater_bytes: u64,
}

/// 读取进程累计调用 `malloc_trim(0)` 归还内存的次数。
pub(crate) fn trim_count() -> u64 {
    TRIM_COUNT.load(Ordering::Relaxed)
}

/// 读取当前进程内 SQLite C 引擎的真实堆占用与历史峰值。
pub(crate) fn read_sqlite_memory_stats() -> Option<SqliteMemoryStats> {
    unsafe extern "C" {
        fn sqlite3_memory_used() -> i64;
        fn sqlite3_memory_highwater(reset_flag: core::ffi::c_int) -> i64;
    }
    // SAFETY: `sqlx` 的 `sqlite` feature 静态链接了 libsqlite3；这两个接口为线程安全只读查询（reset_flag=0）。
    let used = unsafe { sqlite3_memory_used() };
    let highwater = unsafe { sqlite3_memory_highwater(0) };
    let used_bytes = u64::try_from(used).ok()?;
    let highwater_bytes = u64::try_from(highwater).ok()?;
    Some(SqliteMemoryStats {
        used_bytes,
        highwater_bytes,
    })
}

/// 读取 Linux glibc 分配器统计；非 Linux glibc 目标返回 `None`。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn read_allocator_stats() -> Option<AllocatorStats> {
    #[repr(C)]
    struct Mallinfo2 {
        arena: usize,
        ordblks: usize,
        smblks: usize,
        hblks: usize,
        hblkhd: usize,
        usmblks: usize,
        fsmblks: usize,
        uordblks: usize,
        fordblks: usize,
        keepcost: usize,
    }

    unsafe extern "C" {
        fn mallinfo2() -> Mallinfo2;
    }

    // SAFETY: `mallinfo2` 为 glibc >= 2.33 标准线程安全接口（容器镜像 debian:trixie-slim 为 glibc 2.41）。
    let info = unsafe { mallinfo2() };
    Some(AllocatorStats {
        allocated_bytes: info.uordblks as u64,
        free_retained_bytes: info.fordblks as u64,
        mmap_bytes: info.hblkhd as u64,
        arena_bytes: info.arena as u64,
    })
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub(crate) fn read_allocator_stats() -> Option<AllocatorStats> {
    None
}

/// 在 Linux glibc 下主动尝试将 arena 顶部和空闲页归还内核；其他平台为空操作。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn trim_allocator() -> bool {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> core::ffi::c_int;
    }

    // SAFETY: `malloc_trim(0)` 是 glibc 标准接口，不破坏任何存活对象，只归还可释放的空闲页。
    let released = unsafe { malloc_trim(0) } != 0;
    if released {
        TRIM_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    released
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub(crate) fn trim_allocator() -> bool {
    false
}

/// 当分配器保留空闲空间超过阈值时执行一次 `malloc_trim(0)`，避免无意义的频繁系统调用。
pub(crate) fn trim_allocator_if_retained_exceeds(threshold_bytes: u64) -> bool {
    if read_allocator_stats().is_some_and(|stats| stats.free_retained_bytes >= threshold_bytes) {
        trim_allocator()
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_memory_stats_are_readable() {
        let stats = read_sqlite_memory_stats().expect("bundled sqlite3 must report memory stats");
        assert!(stats.highwater_bytes >= stats.used_bytes);
    }

    #[test]
    fn trim_helpers_do_not_panic_on_any_platform() {
        let _ = read_allocator_stats();
        let _ = trim_allocator_if_retained_exceeds(AUTO_TRIM_RETAINED_THRESHOLD_BYTES);
        let _ = trim_count();
    }
}
