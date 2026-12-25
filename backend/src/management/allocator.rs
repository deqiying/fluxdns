//! 进程级分配器与 SQLite 内存探针，以及 Linux jemalloc / glibc 双堆回收辅助。
//!
//! Linux（非 MSVC）目标使用带 `_rjem_` 前缀的 `tikv-jemallocator` 管理 Rust 全局堆（保证
//! OpenWrt `musl` 全静态链接无符号冲突）；在 Linux `gnu`（glibc）目标下，静态链接的
//! `libsqlite3` 与 `libc` 仍走 glibc `ptmalloc2`，因此同步采集 `mallinfo2` 并在归还时调用
//! `malloc_trim(0)`，避免双分配器出现观测盲区和 arena 滞留。

use std::sync::atomic::{AtomicU64, Ordering};

static TRIM_COUNT: AtomicU64 = AtomicU64::new(0);

/// 周期自动触发分配器空闲页归还的保留阈值（4 MiB）。
pub(crate) const AUTO_TRIM_RETAINED_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

/// Linux glibc 侧实测堆统计（用于观测 `libsqlite3` 等 C 分配器占用）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GlibcAllocatorStats {
    /// glibc 当前已分配堆字节（`uordblks`）。
    pub(crate) allocated_bytes: u64,
    /// glibc 已释放但仍保留在 arena 中的空闲字节（`fordblks`）。
    pub(crate) free_retained_bytes: u64,
    /// glibc 通过 `mmap` 分配的大块字节（`hblkhd`）。
    pub(crate) mmap_bytes: u64,
    /// glibc 向系统申请的非 mmap arena 总字节（`arena`）。
    pub(crate) arena_bytes: u64,
}

/// 分配器实测字节快照（仅在支持的平台可用）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AllocatorStats {
    /// 应用已分配且在用的堆字节（jemalloc `stats.allocated`）。
    pub(crate) allocated_bytes: u64,
    /// 已释放且可归还内核的空闲堆字节（jemalloc `stats.resident - stats.active - stats.metadata`）。
    pub(crate) free_retained_bytes: u64,
    /// 虚拟地址保留区字节（jemalloc `stats.retained`，不代表物理 RSS）。
    pub(crate) mmap_bytes: u64,
    /// 分配器当前映射的总区段字节（jemalloc `stats.mapped`）。
    pub(crate) arena_bytes: u64,
    /// Linux glibc 目标下的 C 分配器统计（`libsqlite3` 等）；非 glibc 目标为 `None`。
    pub(crate) glibc: Option<GlibcAllocatorStats>,
}

/// 进程内 SQLite 全局堆内存实测统计。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SqliteMemoryStats {
    /// 当前 SQLite 引擎正在使用的总字节数（`sqlite3_memory_used`）。
    pub(crate) used_bytes: u64,
    /// 进程启动以来 SQLite 堆内存峰值（`sqlite3_memory_highwater(0)`）。
    pub(crate) highwater_bytes: u64,
}

/// 返回当前平台分配器探针版本标识。
pub(crate) const fn allocator_estimate_version() -> &'static str {
    "jemalloc-stats-v1"
}

/// 读取进程累计主动归还空闲页的次数。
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

/// 读取 Linux glibc 分配器统计；仅在 `linux + gnu` 下可用，避免影响 OpenWrt `musl` 静态链接。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn read_glibc_allocator_stats() -> Option<GlibcAllocatorStats> {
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

    // SAFETY: `mallinfo2` 为 glibc >= 2.33 标准线程安全只读接口（镜像 debian:trixie-slim 为 glibc 2.41）。
    let info = unsafe { mallinfo2() };
    Some(GlibcAllocatorStats {
        allocated_bytes: info.uordblks as u64,
        free_retained_bytes: info.fordblks as u64,
        mmap_bytes: info.hblkhd as u64,
        arena_bytes: info.arena as u64,
    })
}

#[cfg(all(target_os = "linux", not(target_env = "gnu"), not(target_env = "msvc")))]
fn read_glibc_allocator_stats() -> Option<GlibcAllocatorStats> {
    None
}

/// 在 Linux glibc 下调用 `malloc_trim(0)` 归还 `libsqlite3` 等 C 堆滞留页。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_glibc_allocator() -> bool {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> core::ffi::c_int;
    }

    // SAFETY: `malloc_trim(0)` 仅归还 glibc arena 顶部及可释放空闲页，不破坏存活对象。
    unsafe { malloc_trim(0) != 0 }
}

#[cfg(all(target_os = "linux", not(target_env = "gnu"), not(target_env = "msvc")))]
fn trim_glibc_allocator() -> bool {
    false
}

/// 读取 Linux jemalloc 分配器统计；非 Linux 目标返回 `None`。
#[cfg(all(target_os = "linux", not(target_env = "msvc")))]
pub(crate) fn read_allocator_stats() -> Option<AllocatorStats> {
    tikv_jemalloc_ctl::epoch::advance().ok()?;
    let allocated = tikv_jemalloc_ctl::stats::allocated::read().ok()? as u64;
    let active = tikv_jemalloc_ctl::stats::active::read().ok()? as u64;
    let metadata = tikv_jemalloc_ctl::stats::metadata::read().ok()? as u64;
    let resident = tikv_jemalloc_ctl::stats::resident::read().ok()? as u64;
    let mapped = tikv_jemalloc_ctl::stats::mapped::read().ok()? as u64;
    let retained = tikv_jemalloc_ctl::stats::retained::read().ok()? as u64;
    // 剔除 active（含尺寸类向上取整）与 metadata，仅计真正可归还内核的空闲脏页。
    let free_retained_bytes = resident.saturating_sub(active).saturating_sub(metadata);
    Some(AllocatorStats {
        allocated_bytes: allocated,
        free_retained_bytes,
        mmap_bytes: retained,
        arena_bytes: mapped,
        glibc: read_glibc_allocator_stats(),
    })
}

#[cfg(not(all(target_os = "linux", not(target_env = "msvc"))))]
pub(crate) fn read_allocator_stats() -> Option<AllocatorStats> {
    None
}

/// 在 Linux 下主动归还空闲页：对 jemalloc 执行全 arena `purge` + `decay`，并在 glibc 目标下同步 `malloc_trim(0)`。
#[cfg(all(target_os = "linux", not(target_env = "msvc")))]
pub(crate) fn trim_allocator() -> bool {
    unsafe extern "C" {
        fn _rjem_mallctl(
            name: *const core::ffi::c_char,
            oldp: *mut core::ffi::c_void,
            oldlenp: *mut usize,
            newp: *mut core::ffi::c_void,
            newlen: usize,
        ) -> core::ffi::c_int;
    }

    // SAFETY: `arena.4096.purge` 与 `arena.4096.decay` 对应 jemalloc `MALLCTL_ARENAS_ALL` 无参控制命令，
    // 要求 oldp/oldlenp/newp 均为 NULL 且 newlen 为 0，仅归还可回收空闲页，不破坏存活对象。
    let purge_ok = unsafe {
        _rjem_mallctl(
            c"arena.4096.purge".as_ptr(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0,
        ) == 0
    };
    let decay_ok = unsafe {
        _rjem_mallctl(
            c"arena.4096.decay".as_ptr(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0,
        ) == 0
    };
    let glibc_trimmed = trim_glibc_allocator();
    if purge_ok || decay_ok || glibc_trimmed {
        TRIM_COUNT.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        false
    }
}

#[cfg(not(all(target_os = "linux", not(target_env = "msvc"))))]
pub(crate) fn trim_allocator() -> bool {
    false
}

/// 当 jemalloc 或 glibc 任一侧未归还空闲堆超过阈值时触发一次主动归还，避免无意义的频繁系统调用。
pub(crate) fn trim_allocator_if_retained_exceeds(threshold_bytes: u64) -> bool {
    if read_allocator_stats().is_some_and(|stats| {
        stats.free_retained_bytes >= threshold_bytes
            || stats
                .glibc
                .is_some_and(|glibc| glibc.free_retained_bytes >= threshold_bytes)
    }) {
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
