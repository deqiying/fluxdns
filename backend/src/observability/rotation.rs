//! 按展示时区自然日滚动的活跃日志文件管理与过期归档清理。

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use jiff::civil::Date;

use super::timezone;

const TAIL_PROBE_BYTES: u64 = 8 * 1024;
const MAX_ARCHIVE_SUFFIX_ATTEMPTS: u32 = 10_000;

/// 固定活跃文件名（如 `fluxdns.log` / `metrics.log`）的按日滚动写入器。
///
/// 写入单行前检查记录日期：仅当 `record_day > active_day` 时先关闭并原子归档旧文件，
/// 再创建新活跃文件写入新记录，避免新日期日志混入旧归档。
pub(crate) struct DailyRotatingFile {
    base_path: PathBuf,
    active_day: Date,
    file: Option<File>,
    retention_days: Option<u32>,
}

impl DailyRotatingFile {
    /// 打开或续写活跃日志文件；若已有非空文件属于更早自然日，先归档再新建当日文件。
    pub(crate) fn open(base_path: PathBuf, retention_days: Option<u32>) -> io::Result<Self> {
        Self::open_at(base_path, retention_days, current_display_date())
    }

    pub(crate) fn open_at(
        base_path: PathBuf,
        retention_days: Option<u32>,
        today: Date,
    ) -> io::Result<Self> {
        let _ = split_log_filename(&base_path)?;
        if let Some(parent) = base_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        if let Ok(meta) = fs::symlink_metadata(&base_path) {
            if !meta.file_type().is_file() {
                return Err(io::Error::other("logging output must be a regular file"));
            }
            if meta.len() > 0 {
                let existing_day = detect_existing_file_day(&base_path, &meta).unwrap_or(today);
                if existing_day < today {
                    let _ = archive_active_file(&base_path, existing_day);
                }
            }
        }
        let file = open_regular_append_file(&base_path)?;
        let _ = cleanup_expired_archives(&base_path, today, retention_days);
        Ok(Self {
            base_path,
            active_day: today,
            file: Some(file),
            retention_days,
        })
    }

    /// 写入完整单行文本；若记录日期晚于当前活跃文件日期，先滚动归档再写入。
    pub(crate) fn write_line_for_day(&mut self, record_day: Date, line: &str) -> io::Result<()> {
        if record_day > self.active_day {
            self.rotate_to(record_day)?;
        }
        let file = self.ensure_open()?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()
    }

    /// 供 bootstrap 文本格式化层复用的字节写入口，按当前展示时区日期检查滚动。
    pub(crate) fn write_raw(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let today = current_display_date();
        if today > self.active_day {
            let _ = self.rotate_to(today);
        }
        self.ensure_open()?.write(bytes)
    }

    pub(crate) fn flush_raw(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }

    /// 更新保留天数并立即执行一次过期归档清理（热更新路径调用）。
    pub(crate) fn set_retention_days(&mut self, retention_days: Option<u32>) {
        self.retention_days = retention_days;
        let _ = cleanup_expired_archives(&self.base_path, self.active_day, retention_days);
    }

    /// 后台周期调用：若跨日无新日志写入，仍可主动清理过期归档。
    pub(crate) fn cleanup_for_today(&mut self) {
        let today = current_display_date();
        let _ = cleanup_expired_archives(&self.base_path, today, self.retention_days);
    }

    fn ensure_open(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            self.file = Some(open_regular_append_file(&self.base_path)?);
        }
        Ok(self.file.as_mut().expect("file was just opened"))
    }

    fn rotate_to(&mut self, next_day: Date) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
            drop(file);
        }
        match archive_active_file(&self.base_path, self.active_day) {
            Ok(()) => {
                self.file = Some(open_regular_append_file(&self.base_path)?);
                self.active_day = next_day;
                let _ = cleanup_expired_archives(&self.base_path, next_day, self.retention_days);
                Ok(())
            }
            Err(_) => {
                // 归档失败（例如外部进程短暂占用）时重开原活跃文件继续写入，不丢日志。
                self.file = Some(open_regular_append_file(&self.base_path)?);
                Ok(())
            }
        }
    }
}

/// 取当前服务器展示时区下的自然日。
pub(crate) fn current_display_date() -> Date {
    display_date_of(SystemTime::now())
}

/// 将 `SystemTime` 转换为服务器展示时区下的自然日。
pub(crate) fn display_date_of(time: SystemTime) -> Date {
    let tz = timezone::display_timezone().zone.clone();
    jiff::Timestamp::try_from(time)
        .unwrap_or_else(|_| jiff::Timestamp::now())
        .to_zoned(tz)
        .date()
}

fn open_regular_append_file(path: &Path) -> io::Result<File> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.file_type().is_file()
    {
        return Err(io::Error::other("logging output must be a regular file"));
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("logging output must be a regular file"));
    }
    Ok(file)
}

fn split_log_filename(base_path: &Path) -> io::Result<(&str, Option<&str>)> {
    let file_name = base_path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| io::Error::other("logging path must have a valid UTF-8 filename"))?;
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => Ok((stem, Some(ext))),
        _ => Ok((file_name, None)),
    }
}

fn format_archive_filename(stem: &str, ext: Option<&str>, day: Date, seq: Option<u32>) -> String {
    let date_str = format!("{:04}-{:02}-{:02}", day.year(), day.month(), day.day());
    match (seq, ext) {
        (None, Some(ext)) => format!("{stem}.{date_str}.{ext}"),
        (None, None) => format!("{stem}.{date_str}"),
        (Some(n), Some(ext)) => format!("{stem}.{date_str}.{n}.{ext}"),
        (Some(n), None) => format!("{stem}.{date_str}.{n}"),
    }
}

fn archive_active_file(base_path: &Path, archive_day: Date) -> io::Result<()> {
    if !base_path.exists() {
        return Ok(());
    }
    let meta = fs::symlink_metadata(base_path)?;
    if !meta.file_type().is_file() || meta.len() == 0 {
        return Ok(());
    }
    let (stem, ext) = split_log_filename(base_path)?;
    let parent = base_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    // 优先使用 `<stem>.YYYY-MM-DD.<ext>`；若目标已存在则追加递增序号，绝不覆盖旧归档。
    let primary = parent.join(format_archive_filename(stem, ext, archive_day, None));
    if !primary.exists() {
        return fs::rename(base_path, primary);
    }
    for seq in 1..=MAX_ARCHIVE_SUFFIX_ATTEMPTS {
        let candidate = parent.join(format_archive_filename(stem, ext, archive_day, Some(seq)));
        if !candidate.exists() {
            return fs::rename(base_path, candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "archive filename collision limit exceeded",
    ))
}

/// 清理严格早于 `today - (retention_days - 1)` 的匹配归档普通文件；不递归、不跟随符号链接。
pub(crate) fn cleanup_expired_archives(
    base_path: &Path,
    today: Date,
    retention_days: Option<u32>,
) -> io::Result<usize> {
    let Some(days) = retention_days.filter(|days| *days > 0) else {
        return Ok(0);
    };
    let (stem, ext) = split_log_filename(base_path)?;
    let parent = base_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let cutoff = today
        .checked_sub(jiff::Span::new().days(i64::from(days - 1)))
        .map_err(|_| io::Error::other("log retention cutoff out of range"))?;

    let mut removed = 0usize;
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    for entry in entries.flatten() {
        let entry_path = entry.path();
        if entry_path == base_path {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let Some(day) = parse_archive_day(&name, stem, ext) else {
            continue;
        };
        if day >= cutoff {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        if fs::remove_file(&entry_path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// 严格校验文件名是否符合 `<stem>.YYYY-MM-DD[.n][.<ext>]` 归档格式。
fn parse_archive_day(file_name: &str, stem: &str, ext: Option<&str>) -> Option<Date> {
    let prefix = format!("{stem}.");
    let rest = file_name.strip_prefix(&prefix)?;
    let middle = match ext {
        Some(ext) => rest.strip_suffix(&format!(".{ext}"))?,
        None => rest,
    };
    let (date_part, seq_part) = match middle.split_once('.') {
        Some((date, seq)) => (date, Some(seq)),
        None => (middle, None),
    };
    if let Some(seq) = seq_part {
        let parsed = seq.parse::<u32>().ok()?;
        if parsed == 0 || parsed.to_string() != seq {
            return None;
        }
    }
    let day = parse_canonical_iso_date(date_part)?;
    let expected =
        format_archive_filename(stem, ext, day, seq_part.and_then(|s| s.parse::<u32>().ok()));
    (expected == file_name).then_some(day)
}

fn parse_canonical_iso_date(input: &str) -> Option<Date> {
    if input.len() != 10 {
        return None;
    }
    let bytes = input.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year = input[0..4].parse::<i16>().ok()?;
    let month = input[5..7].parse::<i8>().ok()?;
    let day = input[8..10].parse::<i8>().ok()?;
    let date = Date::new(year, month, day).ok()?;
    let canonical = format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day());
    (canonical == input).then_some(date)
}

/// 从已有活跃日志末尾探测最后一条 JSON 记录的本地日期，失败时回退到文件 mtime。
fn detect_existing_file_day(path: &Path, meta: &fs::Metadata) -> Option<Date> {
    if let Ok(mut file) = File::open(path) {
        let len = meta.len();
        let start = len.saturating_sub(TAIL_PROBE_BYTES);
        if file.seek(SeekFrom::Start(start)).is_ok() {
            let mut buf = Vec::with_capacity((len - start) as usize);
            if file.read_to_end(&mut buf).is_ok() {
                let text = String::from_utf8_lossy(&buf);
                for line in text.lines().rev() {
                    if let Some(day) = extract_json_time_date(line) {
                        return Some(day);
                    }
                }
            }
        }
    }
    meta.modified().ok().map(display_date_of)
}

fn extract_json_time_date(line: &str) -> Option<Date> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("{\"time\":\"")?;
    if rest.len() < 10 {
        return None;
    }
    parse_canonical_iso_date(&rest[..10])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("_fluxdns/rotation-tests")
            .join(format!(
                "{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rolls_before_writing_new_day_without_mixing_days() {
        let dir = temp_dir("cross-day");
        let base = dir.join("fluxdns.log");
        let d24 = Date::constant(2026, 12, 24);
        let d25 = Date::constant(2026, 12, 25);

        let mut writer = DailyRotatingFile::open_at(base.clone(), Some(7), d24).unwrap();
        writer
            .write_line_for_day(
                d24,
                "{\"time\":\"2026-12-24T23:59:58.000+08:00\",\"msg\":\"old\"}",
            )
            .unwrap();
        // 昨日尾批晚于跨日瞬间才落盘（仍带 d24 日期）不得触发滚动。
        writer
            .write_line_for_day(
                d24,
                "{\"time\":\"2026-12-24T23:59:59.500+08:00\",\"msg\":\"tail\"}",
            )
            .unwrap();
        assert!(!dir.join("fluxdns.2026-12-24.log").exists());

        // 第一条 d25 记录触发先归档旧文件，再新建 fluxdns.log 写入新记录。
        writer
            .write_line_for_day(
                d25,
                "{\"time\":\"2026-12-25T00:00:00.100+08:00\",\"msg\":\"new\"}",
            )
            .unwrap();

        let archived = fs::read_to_string(dir.join("fluxdns.2026-12-24.log")).unwrap();
        let active = fs::read_to_string(&base).unwrap();
        assert!(archived.contains("\"msg\":\"old\"") && archived.contains("\"msg\":\"tail\""));
        assert!(!archived.contains("\"msg\":\"new\""));
        assert!(active.contains("\"msg\":\"new\""));
        assert!(!active.contains("\"msg\":\"old\""));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn archives_stale_active_file_on_startup_and_avoids_overwrite() {
        let dir = temp_dir("startup-archive");
        let base = dir.join("fluxdns.log");
        let existing_archive = dir.join("fluxdns.2026-12-24.log");
        fs::write(&existing_archive, "previous-archive\n").unwrap();
        fs::write(
            &base,
            "{\"time\":\"2026-12-24T12:00:00.000+08:00\",\"msg\":\"stale\"}\n",
        )
        .unwrap();

        let d25 = Date::constant(2026, 12, 25);
        let mut writer = DailyRotatingFile::open_at(base.clone(), None, d25).unwrap();
        writer
            .write_line_for_day(
                d25,
                "{\"time\":\"2026-12-25T08:00:00.000+08:00\",\"msg\":\"today\"}",
            )
            .unwrap();

        assert_eq!(
            fs::read_to_string(&existing_archive).unwrap(),
            "previous-archive\n"
        );
        let seq_archive = dir.join("fluxdns.2026-12-24.1.log");
        assert!(
            fs::read_to_string(&seq_archive)
                .unwrap()
                .contains("\"msg\":\"stale\"")
        );
        assert!(
            fs::read_to_string(&base)
                .unwrap()
                .contains("\"msg\":\"today\"")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cleans_only_expired_matching_archives_and_preserves_unrelated_files() {
        let dir = temp_dir("cleanup");
        let base = dir.join("fluxdns.log");
        let metrics = dir.join("metrics.log");
        let d25 = Date::constant(2026, 12, 25);

        fs::write(dir.join("fluxdns.2026-12-22.log"), "old-3d\n").unwrap();
        fs::write(dir.join("fluxdns.2026-12-22.1.log"), "old-3d-seq\n").unwrap();
        fs::write(dir.join("fluxdns.2026-12-23.log"), "keep-2d\n").unwrap();
        fs::write(dir.join("fluxdns.2026-12-24.log"), "keep-1d\n").unwrap();
        fs::write(dir.join("metrics.2026-12-22.log"), "metrics-old\n").unwrap();
        fs::write(dir.join("notes.2026-12-20.log"), "unrelated\n").unwrap();

        // retention_days = 3 -> 保留 12-23, 12-24, 12-25，删除 <= 12-22
        let removed_main = cleanup_expired_archives(&base, d25, Some(3)).unwrap();
        assert_eq!(removed_main, 2);
        assert!(!dir.join("fluxdns.2026-12-22.log").exists());
        assert!(!dir.join("fluxdns.2026-12-22.1.log").exists());
        assert!(dir.join("fluxdns.2026-12-23.log").exists());
        assert!(dir.join("fluxdns.2026-12-24.log").exists());
        assert!(dir.join("metrics.2026-12-22.log").exists());
        assert!(dir.join("notes.2026-12-20.log").exists());

        let removed_metrics = cleanup_expired_archives(&metrics, d25, Some(3)).unwrap();
        assert_eq!(removed_metrics, 1);
        assert!(!dir.join("metrics.2026-12-22.log").exists());
        assert!(dir.join("notes.2026-12-20.log").exists());

        let _ = fs::remove_dir_all(dir);
    }
}
