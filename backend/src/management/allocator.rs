//! 进程级分配器与 SQLite 内存探针，以及 Linux jemalloc 堆回收辅助。
//!
//! Linux（非 MSVC）目标使用 `tikv-jemallocator` 作为全局分配器，通过 `tikv-jemalloc-ctl`
//! 采集真实活跃堆、常驻空闲页与虚拟保留区，并按需触发全 arena `purge`；全平台复用已链接的
//! `libsqlite3` 统计当前进程内 SQLite 真实堆内存。

use std::sync::atomic::{AtomicU64, Ordering};

static TRIM_COUNT: AtomicU64 = AtomicU64::new(0);

/// 周期自动触发分配器空闲页归还的保留阈值（4 MiB）。
pub(crate) const AUTO_TRIM_RETAINED_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

/// 分配器实测字节快照（仅在支持的平台可用）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AllocatorStats {
    /// 应用已分配且在用的堆字节（jemalloc `stats.allocated`）。
    pub(crate) allocated_bytes: u64,
    /// 已释放但仍常驻 RSS 的空闲堆字节（jemalloc `stats.resident - stats.allocated`）。
    pub(crate) free_retained_bytes: u64,
    /// 虚拟地址保留区或独立映射字节（jemalloc `stats.retained`）。
    pub(crate) mmap_bytes: u64,
    /// 分配器当前映射的总区段字节（jemalloc `stats.mapped`）。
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

/// 读取 Linux jemalloc 分配器统计；非 Linux 目标返回 `None`。
#[cfg(all(target_os = "linux", not(target_env = "msvc")))]
pub(crate) fn read_allocator_stats() -> Option<AllocatorStats> {
    tikv_jemalloc_ctl::epoch::advance().ok()?;
    let allocated = tikv_jemalloc_ctl::stats::allocated::read().ok()? as u64;
    let resident = tikv_jemalloc_ctl::stats::resident::read().ok()? as u64;
    let mapped = tikv_jemalloc_ctl::stats::mapped::read().ok()? as u64;
    let retained = tikv_jemalloc_ctl::stats::retained::read().ok()? as u64;
    Some(AllocatorStats {
        allocated_bytes: allocated,
        free_retained_bytes: resident.saturating_sub(allocated),
        mmap_bytes: retained,
        arena_bytes: mapped,
    })
}

#[cfg(not(all(target_os = "linux", not(target_env = "msvc"))))]
pub(crate) fn read_allocator_stats() -> Option<AllocatorStats> {
    None
}

/// 在 Linux jemalloc 下主动 purge 所有 arena（`MALLCTL_ARENAS_ALL = 4096`）的脏页与 muzzy 页；其他平台为空操作。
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

    // SAFETY: `arena.4096.purge` 对应 jemalloc `MALLCTL_ARENAS_ALL` 的无参控制命令，
    // 要求 oldp/oldlenp/newp 均为 NULL 且 newlen 为 0，仅归还可回收空闲页，不破坏存活对象。
    let status = unsafe {
        _rjem_mallctl(
            c"arena.4096.purge".as_ptr(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0,
        )
    };
    if status == 0 {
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

/// 当分配器未归还空闲堆超过阈值时触发一次主动归还，避免无意义的频繁系统调用。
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
