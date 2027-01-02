use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail};

const LOG_RETENTION: usize = 10;

struct LocalDateTime {
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
    offset_minutes: i32,
}

impl LocalDateTime {
    fn from_system_time(time: SystemTime) -> Result<Self> {
        Self::from_unix_millis(system_time_to_unix_millis(time)?)
    }

    #[cfg(windows)]
    fn from_unix_millis(unix_millis: i64) -> Result<Self> {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::Time::{
            FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
        };

        const UNIX_EPOCH_IN_100NS: i128 = 116_444_736_000_000_000;
        const TICKS_PER_MILLI: i128 = 10_000;
        const TICKS_PER_MINUTE: i128 = 600_000_000;

        let utc_ticks = i128::from(unix_millis)
            .checked_mul(TICKS_PER_MILLI)
            .and_then(|v| v.checked_add(UNIX_EPOCH_IN_100NS))
            .ok_or_else(|| anyhow!("timestamp is out of range"))?;
        let utc_ticks_u64 =
            u64::try_from(utc_ticks).map_err(|_| anyhow!("timestamp is out of range"))?;
        let utc_ft = FILETIME {
            dwLowDateTime: utc_ticks_u64 as u32,
            dwHighDateTime: (utc_ticks_u64 >> 32) as u32,
        };

        let mut utc_st = SYSTEMTIME::default();
        let mut local_st = SYSTEMTIME::default();
        let mut local_ft = FILETIME::default();
        // SAFETY: All pointers reference valid stack-allocated Win32 structs.
        unsafe {
            FileTimeToSystemTime(&utc_ft, &mut utc_st)
                .context("failed to convert UTC file time")?;
            SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut local_st)
                .context("failed to convert UTC time to local timezone")?;
            SystemTimeToFileTime(&local_st, &mut local_ft)
                .context("failed to compute local timezone offset")?;
        }

        let local_ticks =
            (u64::from(local_ft.dwHighDateTime) << 32) | u64::from(local_ft.dwLowDateTime);
        let offset_minutes = ((i128::from(local_ticks) - utc_ticks) / TICKS_PER_MINUTE) as i32;

        Ok(Self {
            year: local_st.wYear,
            month: local_st.wMonth,
            day: local_st.wDay,
            hour: local_st.wHour,
            minute: local_st.wMinute,
            second: local_st.wSecond,
            millis: local_st.wMilliseconds,
            offset_minutes,
        })
    }

    #[cfg(unix)]
    fn from_unix_millis(unix_millis: i64) -> Result<Self> {
        let secs = unix_millis.div_euclid(1_000);
        let millis = unix_millis.rem_euclid(1_000) as u16;
        let time_t = libc::time_t::try_from(secs).map_err(|_| anyhow!("timestamp out of range"))?;
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        // SAFETY: `time_t` and `tm` are valid stack pointers for `localtime_r`.
        let ptr = unsafe { libc::localtime_r(&time_t, tm.as_mut_ptr()) };
        if ptr.is_null() {
            bail!("failed to convert timestamp to local timezone");
        }
        // SAFETY: `localtime_r` returned non-null, so `tm` is initialized.
        let tm = unsafe { tm.assume_init() };
        Ok(Self {
            year: u16::try_from(tm.tm_year + 1900).unwrap_or(0),
            month: u16::try_from(tm.tm_mon + 1).unwrap_or(1),
            day: u16::try_from(tm.tm_mday).unwrap_or(1),
            hour: u16::try_from(tm.tm_hour).unwrap_or(0),
            minute: u16::try_from(tm.tm_min).unwrap_or(0),
            second: u16::try_from(tm.tm_sec).unwrap_or(0),
            millis,
            offset_minutes: (tm.tm_gmtoff / 60) as i32,
        })
    }

    fn format_display(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    fn format_filename(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}-{:03}",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.millis
        )
    }

    fn format_rfc3339(&self) -> String {
        let sign = if self.offset_minutes < 0 { '-' } else { '+' };
        let abs = self.offset_minutes.unsigned_abs();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{}{:02}:{:02}",
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
            self.millis,
            sign,
            abs / 60,
            abs % 60
        )
    }

    fn format_hms(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }
}

fn system_time_to_unix_millis(time: SystemTime) -> Result<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => {
            i64::try_from(duration.as_millis()).map_err(|_| anyhow!("timestamp is out of range"))
        }
        Err(error) => {
            let duration = error.duration();
            let millis = i64::try_from(duration.as_millis())
                .map_err(|_| anyhow!("timestamp is out of range"))?;
            millis
                .checked_neg()
                .ok_or_else(|| anyhow!("timestamp is out of range"))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub path: PathBuf,
    pub display_time: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl LogLevel {
    fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "TRACE" => Some(Self::Trace),
            "DEBUG" => Some(Self::Debug),
            "INFO" => Some(Self::Info),
            "WARN" | "WARNING" => Some(Self::Warn),
            "ERROR" => Some(Self::Error),
            "FATAL" => Some(Self::Fatal),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub text: String,
    pub level: Option<LogLevel>,
}

impl LogLine {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            level: None,
        }
    }

    fn event(text: impl Into<String>, level: Option<LogLevel>) -> Self {
        Self {
            text: text.into(),
            level,
        }
    }
}

pub fn log_directory(storage_root: &Path, instance_name: &str) -> PathBuf {
    storage_root
        .join("logs")
        .join("particle")
        .join(instance_name)
}

fn validated_log_directory(storage_root: &Path, instance_name: &str) -> Result<PathBuf> {
    crate::app::config::validate_instance_name(instance_name)?;
    Ok(log_directory(storage_root, instance_name))
}

pub fn list_logs(storage_root: &Path, instance_name: &str) -> Result<Vec<LogFile>> {
    let root = validated_log_directory(storage_root, instance_name)?;
    let mut entries = collect_log_files(&root)?;
    entries.sort_unstable_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    entries
        .into_iter()
        .map(|(path, started_at)| {
            let display_time = display_time_from_filename(&path).unwrap_or_else(|| {
                LocalDateTime::from_system_time(started_at)
                    .map(|local| local.format_display())
                    .unwrap_or_else(|_| "?".to_owned())
            });
            Ok(LogFile { path, display_time })
        })
        .collect()
}

pub fn latest_launches(storage_root: &Path) -> Result<HashMap<String, SystemTime>> {
    let root = storage_root.join("logs").join("particle");
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HashMap::new());
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!("failed to list instance launch logs: {}", root.display())
            });
        }
    };
    let mut latest = HashMap::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Ok(instance_name) = entry.file_name().into_string() else {
            continue;
        };
        let started_at = collect_log_files(&entry.path())
            .ok()
            .into_iter()
            .flatten()
            .map(|(_, started_at)| started_at)
            .max();
        if let Some(started_at) = started_at {
            latest.insert(instance_name, started_at);
        }
    }
    Ok(latest)
}

pub fn create_log_file(
    storage_root: &Path,
    instance_name: &str,
    started_at: SystemTime,
) -> Result<(PathBuf, File)> {
    let root = validated_log_directory(storage_root, instance_name)?;
    fs::create_dir_all(&root)
        .with_context(|| format!("failed to create log directory: {}", root.display()))?;
    let _ = prune_logs(&root, LOG_RETENTION.saturating_sub(1));

    let base_millis =
        system_time_to_unix_millis(started_at).context("failed to convert launch start time")?;
    for offset in 0..=999 {
        let millisecond = base_millis
            .checked_add(offset)
            .context("launch timestamp is out of range")?;
        let local = LocalDateTime::from_unix_millis(millisecond)
            .context("failed to construct launch timestamp")?;
        let path = root.join(format!("{}.log", local.format_filename()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to create launch log: {}", path.display()));
            }
        }
    }
    Err(anyhow!(
        "failed to allocate a unique launch log file in {}",
        root.display()
    ))
}

pub fn remove_instance_logs(storage_root: &Path, instance_name: &str) -> Result<()> {
    let root = validated_log_directory(storage_root, instance_name)?;
    match fs::remove_dir_all(&root) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("failed to remove launch logs: {}", root.display()))
        }
    }
}

pub fn format_timestamp(time: SystemTime) -> Result<String> {
    let local =
        LocalDateTime::from_system_time(time).context("failed to convert launch start time")?;
    Ok(local.format_rfc3339())
}

pub struct LogBuffer {
    pub lines: Vec<LogLine>,
    pub truncated: bool,
    offset: u64,
    max_bytes: usize,
    buffered_bytes: usize,
    pending_line: Vec<u8>,
    discard_until_newline: bool,
    parser: LogParser,
}

pub enum LogAppend {
    Unchanged,
    Bytes(Vec<u8>),
    Reloaded(LogBuffer),
}

impl LogBuffer {
    pub fn byte_offset(&self) -> u64 {
        self.offset
    }

    pub fn read_append(
        path: &Path,
        offset: u64,
        max_bytes: usize,
        streaming: bool,
    ) -> Result<LogAppend> {
        let mut file = File::open(path)
            .with_context(|| format!("failed to open launch log: {}", path.display()))?;
        let length = file
            .metadata()
            .with_context(|| format!("failed to inspect launch log: {}", path.display()))?
            .len();
        if length < offset {
            return Err(anyhow!(
                "launch log shrank while it was open: {}",
                path.display()
            ));
        }
        if length == offset {
            return Ok(LogAppend::Unchanged);
        }

        let delta = length - offset;
        let max_bytes_u64 = u64::try_from(max_bytes.max(1)).unwrap_or(u64::MAX);
        if delta > max_bytes_u64 {
            return Ok(LogAppend::Reloaded(Self::load(path, max_bytes, streaming)?));
        }

        file.seek(SeekFrom::Start(offset))
            .with_context(|| format!("failed to seek launch log: {}", path.display()))?;
        let mut bytes = Vec::with_capacity(usize::try_from(delta).unwrap_or(0));
        (&mut file)
            .take(delta)
            .read_to_end(&mut bytes)
            .with_context(|| format!("failed to read launch log: {}", path.display()))?;
        Ok(LogAppend::Bytes(bytes))
    }

    pub fn apply_append(&mut self, append: LogAppend) -> bool {
        match append {
            LogAppend::Unchanged => false,
            LogAppend::Reloaded(buffer) => {
                *self = buffer;
                true
            }
            LogAppend::Bytes(bytes) => {
                self.offset = self.offset.saturating_add(bytes.len() as u64);
                self.feed_bytes(&bytes);
                self.trim_to_budget();
                true
            }
        }
    }

    pub fn load(path: &Path, max_bytes: usize, streaming: bool) -> Result<Self> {
        let mut file = File::open(path)
            .with_context(|| format!("failed to open launch log: {}", path.display()))?;
        let max_bytes = max_bytes.max(1);
        let max_bytes_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
        let length = file
            .metadata()
            .with_context(|| format!("failed to inspect launch log: {}", path.display()))?
            .len();
        let start = length.saturating_sub(max_bytes_u64);
        file.seek(SeekFrom::Start(start))
            .with_context(|| format!("failed to seek launch log: {}", path.display()))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .with_context(|| format!("failed to read launch log: {}", path.display()))?;
        let offset = start.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let truncated = start > 0;
        let mut buffer = Self::new(max_bytes);
        buffer.truncated = truncated;
        let aligned = if truncated {
            align_truncated_tail(&bytes)
        } else {
            0
        };
        if aligned >= bytes.len() && truncated {
            buffer.discard_until_newline = true;
        } else {
            buffer.feed_bytes(&bytes[aligned..]);
        }
        if !streaming {
            buffer.finish();
        }
        buffer.trim_to_budget();
        buffer.offset = offset;
        Ok(buffer)
    }

    pub fn complete(&mut self) {
        self.finish();
    }

    fn new(max_bytes: usize) -> Self {
        Self {
            lines: Vec::new(),
            truncated: false,
            offset: 0,
            max_bytes: max_bytes.max(1),
            buffered_bytes: 0,
            pending_line: Vec::new(),
            discard_until_newline: false,
            parser: LogParser::new(),
        }
    }

    fn feed_bytes(&mut self, mut bytes: &[u8]) {
        if self.discard_until_newline {
            if let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') {
                bytes = &bytes[newline + 1..];
                self.discard_until_newline = false;
            } else {
                self.discard_until_newline = true;
                return;
            }
        }

        let mut start = 0;
        for (index, byte) in bytes.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            self.pending_line.extend_from_slice(&bytes[start..index]);
            let line_bytes = std::mem::take(&mut self.pending_line);
            let line = decode_line(&line_bytes);
            self.process_line(&line);
            start = index + 1;
        }
        self.pending_line.extend_from_slice(&bytes[start..]);
    }

    fn process_line(&mut self, line: &str) {
        let Self {
            parser,
            lines,
            buffered_bytes,
            ..
        } = self;
        parser.push_line(line, &mut |line| {
            push_line(lines, buffered_bytes, line);
        });
    }

    fn finish(&mut self) {
        if !self.pending_line.is_empty() {
            let line_bytes = std::mem::take(&mut self.pending_line);
            let line = decode_line(&line_bytes);
            self.process_line(&line);
        }
        let Self {
            parser,
            lines,
            buffered_bytes,
            ..
        } = self;
        parser.finish(&mut |line| {
            push_line(lines, buffered_bytes, line);
        });
        self.trim_to_budget();
    }

    fn trim_to_budget(&mut self) {
        if self.buffered_bytes <= self.max_bytes {
            return;
        }
        let mut remaining = self.buffered_bytes;
        let mut remove = 0;
        for line in &self.lines {
            if remaining <= self.max_bytes {
                break;
            }
            remaining = remaining.saturating_sub(line.text.len().saturating_add(1));
            remove += 1;
        }
        if remove > 0 {
            self.lines.drain(..remove);
            self.buffered_bytes = remaining;
            self.truncated = true;
        }
    }
}

pub fn export_readable_log(raw_path: &Path) -> Result<PathBuf> {
    let export_path = raw_path.with_extension("txt");
    let input = File::open(raw_path)
        .with_context(|| format!("failed to open launch log: {}", raw_path.display()))?;
    let output = File::create(&export_path)
        .with_context(|| format!("failed to create exported log: {}", export_path.display()))?;
    let mut reader = BufReader::new(input);
    let mut writer = BufWriter::new(output);
    let mut parser = LogParser::new();
    let mut write_error = None;
    let mut emit = |line: LogLine| {
        if write_error.is_some() {
            return;
        }
        if let Err(error) = writeln!(writer, "{}", normalize_text(&line.text)) {
            write_error = Some(error);
        }
    };
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        let read = reader
            .read_until(b'\n', &mut bytes)
            .with_context(|| format!("failed to read launch log: {}", raw_path.display()))?;
        if read == 0 {
            break;
        }
        let line = decode_line(&bytes);
        parser.push_line(&line, &mut emit);
    }
    parser.finish(&mut emit);
    drop(emit);
    if let Some(error) = write_error {
        return Err(error)
            .with_context(|| format!("failed to write exported log: {}", export_path.display()));
    }
    writer
        .flush()
        .with_context(|| format!("failed to flush exported log: {}", export_path.display()))?;
    Ok(export_path)
}

pub fn rename_instance_logs(
    storage_root: &Path,
    current_name: &str,
    next_name: &str,
) -> Result<()> {
    let source = validated_log_directory(storage_root, current_name)?;
    let target = validated_log_directory(storage_root, next_name)?;
    if source == target || !source.exists() {
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create log directory: {}", parent.display()))?;
    }
    if current_name.eq_ignore_ascii_case(next_name) {
        let temp = log_directory(
            storage_root,
            &format!(".rename-{}-{}", std::process::id(), current_name),
        );
        fs::rename(&source, &temp).with_context(|| {
            format!(
                "failed to stage log directory rename '{}' -> '{}'",
                source.display(),
                temp.display()
            )
        })?;
        if let Err(error) = fs::rename(&temp, &target) {
            let _ = fs::rename(&temp, &source);
            return Err(error).with_context(|| {
                format!(
                    "failed to finish log directory rename '{}' -> '{}'",
                    temp.display(),
                    target.display()
                )
            });
        }
        return Ok(());
    }
    if !target.exists() {
        return fs::rename(&source, &target).with_context(|| {
            format!(
                "failed to rename instance log directory '{}' to '{}'",
                source.display(),
                target.display()
            )
        });
    }
    let mut moves = Vec::new();
    for entry in fs::read_dir(&source)
        .with_context(|| format!("failed to list instance logs: {}", source.display()))?
    {
        let entry = entry.with_context(|| {
            format!("failed to read instance log entry in {}", source.display())
        })?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if fs::symlink_metadata(&to).is_ok() {
            bail!(
                "cannot move launch log '{}' because '{}' already exists",
                from.display(),
                to.display()
            );
        }
        moves.push((from, to));
    }
    let mut performed: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (from, to) in moves {
        if let Err(error) = fs::rename(&from, &to) {
            for (moved_from, moved_to) in performed.iter().rev() {
                let _ = fs::rename(moved_to, moved_from);
            }
            return Err(error).with_context(|| {
                format!(
                    "failed to move launch log '{}' to '{}'",
                    from.display(),
                    to.display()
                )
            });
        }
        performed.push((from, to));
    }
    fs::remove_dir(&source)
        .with_context(|| format!("failed to remove old log directory: {}", source.display()))
}

struct LogParser {
    pending_event: Option<PendingEvent>,
    skip_event_fragment: bool,
    fragment_in_cdata: bool,
}

struct PendingEvent {
    xml: String,
    in_cdata: bool,
}

impl LogParser {
    fn new() -> Self {
        Self {
            pending_event: None,
            skip_event_fragment: false,
            fragment_in_cdata: false,
        }
    }

    fn push_line(&mut self, line: &str, emit: &mut impl FnMut(LogLine)) {
        let trimmed = line.trim_start();
        if let Some(event) = self.pending_event.as_mut() {
            event.xml.push('\n');
            event.xml.push_str(line);
            let closes = scan_event_close(line, &mut event.in_cdata);
            if closes {
                let event = self
                    .pending_event
                    .take()
                    .expect("pending log event disappeared");
                emit_event(&event.xml, emit);
            }
            return;
        }

        if self.skip_event_fragment {
            if scan_event_close(line, &mut self.fragment_in_cdata) {
                self.skip_event_fragment = false;
                self.fragment_in_cdata = false;
            }
            return;
        }

        if trimmed.starts_with("<log4j:Event") {
            let mut in_cdata = false;
            let closes = scan_event_close(line, &mut in_cdata);
            if closes || trimmed.trim_end().ends_with("/>") {
                emit_event(line, emit);
            } else {
                self.pending_event = Some(PendingEvent {
                    xml: line.to_owned(),
                    in_cdata,
                });
            }
            return;
        }

        if trimmed.starts_with("<log4j:") || trimmed.starts_with("</log4j:") {
            if trimmed.starts_with("</log4j:") {
                return;
            }
            self.skip_event_fragment = true;
            self.fragment_in_cdata = false;
            if scan_event_close(line, &mut self.fragment_in_cdata) {
                self.skip_event_fragment = false;
                self.fragment_in_cdata = false;
            }
            return;
        }

        emit(LogLine::event(line.to_owned(), detect_plain_level(line)));
    }

    fn finish(&mut self, emit: &mut impl FnMut(LogLine)) {
        if let Some(event) = self.pending_event.take() {
            emit_raw_event(&event.xml, emit);
        }
        self.skip_event_fragment = false;
        self.fragment_in_cdata = false;
    }
}

fn emit_event(xml: &str, emit: &mut impl FnMut(LogLine)) {
    match parse_log_event(xml) {
        Ok(lines) => {
            for line in lines {
                emit(line);
            }
        }
        Err(_) => emit_raw_event(xml, emit),
    }
}

fn emit_raw_event(xml: &str, emit: &mut impl FnMut(LogLine)) {
    for line in xml.lines() {
        emit(LogLine::plain(line.to_owned()));
    }
}

fn parse_log_event(xml: &str) -> Result<Vec<LogLine>, String> {
    let mut attributes = EventAttributes::default();
    let mut message = String::new();
    let mut throwable = String::new();
    let mut message_present = false;
    let mut throwable_present = false;
    let mut capture = Capture::None;
    let mut saw_event = false;

    let mut rest = xml;
    while !rest.is_empty() {
        if let Some(after_cdata) = rest.strip_prefix("<![CDATA[") {
            let Some(end) = after_cdata.find("]]>") else {
                return Err("unterminated CDATA section".to_owned());
            };
            if let Some(target) = capture_target(capture, &mut message, &mut throwable) {
                push_xml10_raw(target, &after_cdata[..end], XmlWhitespace::PreserveNewlines);
            }
            rest = &after_cdata[end + 3..];
            continue;
        }
        if let Some(after_comment) = rest.strip_prefix("<!--") {
            let Some(end) = after_comment.find("-->") else {
                return Err("unterminated XML comment".to_owned());
            };
            rest = &after_comment[end + 3..];
            continue;
        }
        if let Some(after_pi) = rest.strip_prefix("<?") {
            let Some(end) = after_pi.find("?>") else {
                return Err("unterminated XML processing instruction".to_owned());
            };
            rest = &after_pi[end + 2..];
            continue;
        }
        if let Some(after_lt) = rest.strip_prefix('<') {
            let (tag_body, next_rest) = split_xml_tag(after_lt)?;
            rest = next_rest;
            if let Some(end_name) = tag_body.strip_prefix('/') {
                match end_name.trim() {
                    "log4j:Message" | "log4j:Throwable" => capture = Capture::None,
                    _ => {}
                }
                continue;
            }
            let (raw_body, is_empty) = match tag_body.strip_suffix('/') {
                Some(stripped) => (stripped, true),
                None => (tag_body, false),
            };
            let trimmed = raw_body.trim();
            let name_end = trimmed
                .find(|ch: char| ch.is_ascii_whitespace())
                .unwrap_or(trimmed.len());
            let name = &trimmed[..name_end];
            let attr_slice = &trimmed[name_end..];
            match name {
                "log4j:Event" => {
                    attributes = EventAttributes::parse(attr_slice)?;
                    saw_event = true;
                }
                "log4j:Message" if !is_empty => {
                    capture = Capture::Message;
                    message_present = true;
                }
                "log4j:Throwable" if !is_empty => {
                    capture = Capture::Throwable;
                    throwable_present = true;
                }
                _ => {}
            }
            continue;
        }

        let next_tag = rest.find('<').unwrap_or(rest.len());
        if let Some(target) = capture_target(capture, &mut message, &mut throwable) {
            push_xml10_unescaped(target, &rest[..next_tag], XmlWhitespace::PreserveNewlines);
        }
        rest = &rest[next_tag..];
    }

    if !saw_event {
        return Err("log event is missing its root element".to_owned());
    }

    let level = attributes.level.as_deref().and_then(LogLevel::parse);
    let level_label = attributes.level.as_deref().unwrap_or("?");
    let thread = attributes.thread.as_deref().unwrap_or("?");
    let time = attributes
        .timestamp
        .and_then(|timestamp| LocalDateTime::from_unix_millis(timestamp).ok())
        .map(|local| local.format_hms());
    let prefix = match time {
        Some(time) => format!("[{time}] [{thread}/{level_label}]: "),
        None => format!("[{thread}/{level_label}]: "),
    };

    let mut lines = Vec::new();
    let message = message.trim_matches(['\r', '\n']);
    if message_present || !throwable_present {
        let mut message_lines = message.lines();
        if let Some(first) = message_lines.next() {
            lines.push(LogLine::event(format!("{prefix}{first}"), level));
            lines.extend(message_lines.map(|line| LogLine::event(line.to_owned(), level)));
        } else if message_present {
            lines.push(LogLine::event(prefix, level));
        }
    }
    if throwable_present {
        let throwable = throwable.trim_matches(['\r', '\n']);
        if !throwable.is_empty() {
            lines.extend(
                throwable
                    .lines()
                    .map(|line| LogLine::event(line.to_owned(), level)),
            );
        }
    }
    Ok(lines)
}

fn detect_plain_level(line: &str) -> Option<LogLevel> {
    let trimmed = line.trim_start();
    let mut offset = 0usize;
    while let Some(relative_start) = trimmed[offset..].find('[') {
        let start = offset + relative_start;
        if start > 48 {
            break;
        }
        let Some(relative_end) = trimmed[start + 1..].find(']') else {
            break;
        };
        let end = start + 1 + relative_end;
        let content = trimmed[start + 1..end].trim();
        if let Some(level) = LogLevel::parse(content) {
            return Some(level);
        }
        if let Some((_, tail)) = content.rsplit_once('/')
            && let Some(level) = LogLevel::parse(tail.trim())
        {
            return Some(level);
        }
        offset = end + 1;
    }
    let token_end = trimmed
        .find(|character: char| character == ':' || character.is_whitespace())
        .unwrap_or(trimmed.len());
    if token_end > 0
        && let Some(level) = LogLevel::parse(&trimmed[..token_end])
    {
        return Some(level);
    }
    None
}

#[derive(Debug, Clone, Copy)]
enum Capture {
    None,
    Message,
    Throwable,
}

fn capture_target<'a>(
    capture: Capture,
    message: &'a mut String,
    throwable: &'a mut String,
) -> Option<&'a mut String> {
    match capture {
        Capture::None => None,
        Capture::Message => Some(message),
        Capture::Throwable => Some(throwable),
    }
}

#[derive(Default)]
struct EventAttributes {
    timestamp: Option<i64>,
    level: Option<String>,
    thread: Option<String>,
}

#[derive(Clone, Copy)]
enum XmlWhitespace {
    PreserveNewlines,
    CollapseToSpace,
}

fn split_xml_tag(after_lt: &str) -> Result<(&str, &str), String> {
    let mut quote: Option<u8> = None;
    for (index, &byte) in after_lt.as_bytes().iter().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Ok((&after_lt[..index], &after_lt[index + 1..])),
            None => {}
        }
    }
    Err("unterminated XML tag".to_owned())
}

fn push_xml_entity(target: &mut String, entity: &str) -> bool {
    match entity {
        "lt" => target.push('<'),
        "gt" => target.push('>'),
        "amp" => target.push('&'),
        "apos" => target.push('\''),
        "quot" => target.push('"'),
        _ => {
            let Some(digits) = entity.strip_prefix('#') else {
                return false;
            };
            let code = if let Some(hex) = digits.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()
            } else {
                digits.parse::<u32>().ok()
            };
            let Some(ch) = code.and_then(char::from_u32) else {
                return false;
            };
            target.push(ch);
        }
    }
    true
}

fn push_xml10_raw(target: &mut String, text: &str, whitespace: XmlWhitespace) {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                match whitespace {
                    XmlWhitespace::PreserveNewlines => target.push('\n'),
                    XmlWhitespace::CollapseToSpace => target.push(' '),
                }
            }
            '\n' | '\t' if matches!(whitespace, XmlWhitespace::CollapseToSpace) => {
                target.push(' ');
            }
            other => target.push(other),
        }
    }
}

fn push_xml10_unescaped(target: &mut String, mut text: &str, whitespace: XmlWhitespace) {
    while let Some(amp) = text.find('&') {
        push_xml10_raw(target, &text[..amp], whitespace);
        let after_amp = &text[amp + 1..];
        let Some(semi) = after_amp.find(';') else {
            target.push('&');
            text = after_amp;
            continue;
        };
        let entity = &after_amp[..semi];
        if !entity.is_empty()
            && !entity.contains(['&', '<', '>', ' ', '\t', '\r', '\n'])
            && push_xml_entity(target, entity)
        {
            text = &after_amp[semi + 1..];
        } else {
            target.push('&');
            text = after_amp;
        }
    }
    push_xml10_raw(target, text, whitespace);
}

impl EventAttributes {
    fn parse(mut input: &str) -> Result<Self, String> {
        let mut attributes = Self::default();
        loop {
            input = input.trim_start();
            if input.is_empty() {
                break;
            }
            let eq = input
                .find('=')
                .ok_or_else(|| "malformed XML attribute".to_owned())?;
            let key = input[..eq].trim();
            input = input[eq + 1..].trim_start();
            let quote = input
                .as_bytes()
                .first()
                .copied()
                .filter(|b| *b == b'"' || *b == b'\'')
                .ok_or_else(|| "missing XML attribute quote".to_owned())?;
            let after_open = &input[1..];
            let close = after_open
                .find(quote as char)
                .ok_or_else(|| "unterminated XML attribute value".to_owned())?;
            let raw_value = &after_open[..close];
            input = &after_open[close + 1..];

            let mut value = String::with_capacity(raw_value.len());
            push_xml10_unescaped(&mut value, raw_value, XmlWhitespace::CollapseToSpace);
            match key {
                "timestamp" => attributes.timestamp = value.parse::<i64>().ok(),
                "level" => attributes.level = Some(value),
                "thread" => attributes.thread = Some(value),
                _ => {}
            }
        }
        Ok(attributes)
    }
}

fn collect_log_files(root: &Path) -> Result<Vec<(PathBuf, SystemTime)>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to list launch logs: {}", root.display()));
        }
    };
    let mut logs = Vec::new();
    for entry in entries {
        let entry = entry
            .with_context(|| format!("failed to read launch log entry in {}", root.display()))?;
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("log") {
            continue;
        }
        let started_at = read_header_started_at(&path).or_else(|| {
            fs::metadata(&path)
                .ok()
                .and_then(|metadata| metadata.modified().ok())
        });
        if let Some(started_at) = started_at {
            logs.push((path, started_at));
        }
    }
    Ok(logs)
}

fn display_time_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let bytes = stem.as_bytes();
    // Format: YYYY-MM-DD_HH-MM-SS-mmm (23 bytes)
    if bytes.len() != 23
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'_'
        || bytes[13] != b'-'
        || bytes[16] != b'-'
        || bytes[19] != b'-'
    {
        return None;
    }
    if !stem[..4].bytes().all(|b| b.is_ascii_digit())
        || !stem[5..7].bytes().all(|b| b.is_ascii_digit())
        || !stem[8..10].bytes().all(|b| b.is_ascii_digit())
        || !stem[11..13].bytes().all(|b| b.is_ascii_digit())
        || !stem[14..16].bytes().all(|b| b.is_ascii_digit())
        || !stem[17..19].bytes().all(|b| b.is_ascii_digit())
        || !stem[20..23].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!(
        "{}-{}-{} {}:{}:{}",
        &stem[0..4],
        &stem[5..7],
        &stem[8..10],
        &stem[11..13],
        &stem[14..16],
        &stem[17..19]
    ))
}

fn read_header_started_at(path: &Path) -> Option<SystemTime> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    for _ in 0..5 {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        if let Some(raw) = line.trim().strip_prefix("started_at:") {
            return parse_rfc3339_system_time(raw.trim());
        }
    }
    None
}

fn parse_rfc3339_system_time(raw: &str) -> Option<SystemTime> {
    // Expected: YYYY-MM-DDTHH:MM:SS(.mmm)?(Z|±HH:MM)
    let bytes = raw.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let year: i64 = raw[0..4].parse().ok()?;
    let month: u32 = raw[5..7].parse().ok()?;
    let day: u32 = raw[8..10].parse().ok()?;
    let hour: i64 = raw[11..13].parse().ok()?;
    let minute: i64 = raw[14..16].parse().ok()?;
    let second: i64 = raw[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = &raw[19..];
    let millis: i64 = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        let frac = &after_dot[..digits.min(3)];
        let mut value: i64 = frac.parse().ok()?;
        for _ in frac.len()..3 {
            value *= 10;
        }
        rest = &after_dot[digits..];
        value
    } else {
        0
    };

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let oh: i64 = rest[1..3].parse().ok()?;
        let om: i64 = rest[4..6].parse().ok()?;
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let unix_secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?
        .checked_sub(offset_secs)?;
    let unix_millis = unix_secs.checked_mul(1_000)?.checked_add(millis)?;
    if unix_millis >= 0 {
        UNIX_EPOCH.checked_add(std::time::Duration::from_millis(unix_millis as u64))
    } else {
        UNIX_EPOCH.checked_sub(std::time::Duration::from_millis(unix_millis.unsigned_abs()))
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn prune_logs(root: &Path, keep: usize) -> Result<()> {
    let mut logs = collect_log_files(root)?;
    logs.sort_unstable_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    let remove_count = logs.len().saturating_sub(keep);
    for (path, _) in logs.into_iter().take(remove_count) {
        fs::remove_file(&path)
            .with_context(|| format!("failed to remove old launch log: {}", path.display()))?;
    }
    Ok(())
}

fn push_line(lines: &mut Vec<LogLine>, buffered_bytes: &mut usize, mut line: LogLine) {
    line.text = normalize_text(&line.text);
    *buffered_bytes = buffered_bytes.saturating_add(line.text.len().saturating_add(1));
    lines.push(line);
}

fn decode_line(bytes: &[u8]) -> String {
    let mut end = bytes.len();
    if end > 0 && bytes[end - 1] == b'\n' {
        end -= 1;
    }
    if end > 0 && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn normalize_text(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\t' => normalized.push_str("    "),
            '\r' => {}
            _ => normalized.push(character),
        }
    }
    normalized
}

fn scan_event_close(line: &str, in_cdata: &mut bool) -> bool {
    let mut rest = line;
    let mut closed = false;
    loop {
        if *in_cdata {
            let Some(end) = rest.find("]]>") else {
                break;
            };
            *in_cdata = false;
            rest = &rest[end + 3..];
        } else {
            let close = rest.find("</log4j:Event>");
            let cdata = rest.find("<![CDATA[");
            match (close, cdata) {
                (Some(close), Some(cdata)) if cdata < close => {
                    *in_cdata = true;
                    rest = &rest[cdata + 9..];
                }
                (Some(close), _) => {
                    closed = true;
                    rest = &rest[close + "</log4j:Event>".len()..];
                }
                (None, Some(cdata)) => {
                    *in_cdata = true;
                    rest = &rest[cdata + 9..];
                }
                (None, None) => break,
            }
        }
    }
    closed
}

fn align_truncated_tail(bytes: &[u8]) -> usize {
    let Some(first_newline) = bytes.iter().position(|byte| *byte == b'\n') else {
        return bytes.len();
    };
    let start = first_newline + 1;
    let mut cursor = start;
    let mut first_close = None;
    while cursor < bytes.len() {
        let end = bytes[cursor..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |offset| cursor + offset);
        let line = decode_line(&bytes[cursor..end]);
        let trimmed = line.trim_start();
        if trimmed.starts_with("<log4j:Event") {
            return cursor;
        }
        if first_close.is_none() && trimmed.starts_with("</log4j:Event>") {
            first_close = Some(if end < bytes.len() { end + 1 } else { end });
        }
        if end >= bytes.len() {
            break;
        }
        cursor = end + 1;
    }
    first_close.unwrap_or(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_filename_and_rfc3339_timestamps_parse_accurately() {
        let path = PathBuf::from("2026-05-12_14-30-05-123.log");
        assert_eq!(
            display_time_from_filename(&path).as_deref(),
            Some("2026-05-12 14:30:05")
        );

        let epoch = parse_rfc3339_system_time("1970-01-01T00:00:00.000+00:00").unwrap();
        assert_eq!(epoch, UNIX_EPOCH);

        let offset = parse_rfc3339_system_time("1970-01-01T08:00:00.500+08:00").unwrap();
        assert_eq!(
            offset.duration_since(UNIX_EPOCH).unwrap(),
            std::time::Duration::from_millis(500)
        );
    }

    #[test]
    fn log4j_xml_parser_handles_cdata_entities_and_throwables() {
        let xml = r#"<log4j:Event logger="mc" timestamp="0" level="ERROR" thread="Render -> main">
            <log4j:Message><![CDATA[Hello <world>]]>&amp;&#65;&#x42;&unknown;</log4j:Message>
            <log4j:Throwable><![CDATA[java.lang.RuntimeException: boom
    at Main.run(Main.java:1)]]></log4j:Throwable>
        </log4j:Event>"#;
        let lines = parse_log_event(xml).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].level, Some(LogLevel::Error));
        assert!(
            lines[0]
                .text
                .contains("[Render -> main/ERROR]: Hello <world>&AB&unknown;")
        );
        assert_eq!(lines[1].text, "java.lang.RuntimeException: boom");
        assert_eq!(lines[2].text, "    at Main.run(Main.java:1)");
    }
}
