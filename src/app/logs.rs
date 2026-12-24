use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result, anyhow, bail};
use jiff::{Timestamp, tz::TimeZone};
use quick_xml::{
    XmlVersion,
    escape::{resolve_predefined_entity, unescape},
    events::{BytesStart, Event},
    reader::Reader,
};

const LOG_RETENTION: usize = 10;
const FILE_TIME_FORMAT: &str = "%Y-%m-%d_%H-%M-%S-%3f";
const DISPLAY_TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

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

pub fn list_logs(storage_root: &Path, instance_name: &str) -> Result<Vec<LogFile>> {
    let root = log_directory(storage_root, instance_name);
    let mut entries = collect_log_files(&root)?;
    entries.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    Ok(entries
        .into_iter()
        .map(|(path, started_at)| {
            let timestamp =
                Timestamp::try_from(started_at).context("failed to convert launch log time")?;
            let display_time = timestamp
                .to_zoned_datetime(TimeZone::system())
                .strftime(DISPLAY_TIME_FORMAT)
                .to_string();
            Ok(LogFile { path, display_time })
        })
        .collect::<Result<Vec<_>>>()?)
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
        let entry = entry.with_context(|| {
            format!(
                "failed to read instance launch log entry in {}",
                root.display()
            )
        })?;
        let file_type = entry.file_type().with_context(|| {
            format!(
                "failed to inspect instance launch log entry: {}",
                entry.path().display()
            )
        })?;
        if !file_type.is_dir() {
            continue;
        }
        let instance_name = entry.file_name().into_string().map_err(|name| {
            anyhow!(
                "instance launch log directory name is not valid UTF-8: {:?}",
                name
            )
        })?;
        let started_at = collect_log_files(&entry.path())?
            .into_iter()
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
    let root = log_directory(storage_root, instance_name);
    fs::create_dir_all(&root)
        .with_context(|| format!("failed to create log directory: {}", root.display()))?;
    if let Err(error) = prune_logs(&root, LOG_RETENTION.saturating_sub(1)) {
        eprintln!(
            "warning: failed to prune old launch logs in {}: {error:#}",
            root.display()
        );
    }

    let timestamp =
        Timestamp::try_from(started_at).context("failed to convert launch start time")?;
    for offset in 0..=999 {
        let millisecond = timestamp
            .as_millisecond()
            .checked_add(offset)
            .context("launch timestamp is out of range")?;
        let timestamp = Timestamp::from_millisecond(millisecond)
            .context("failed to construct launch timestamp")?;
        let local = timestamp.to_zoned_datetime(TimeZone::system());
        let path = root.join(format!("{}.log", local.strftime(FILE_TIME_FORMAT)));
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

pub fn format_timestamp(time: SystemTime) -> Result<String> {
    let timestamp = Timestamp::try_from(time).context("failed to convert launch start time")?;
    let local = timestamp.to_zoned_datetime(TimeZone::system());
    Ok(local.strftime("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string())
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

impl LogBuffer {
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

    pub fn append(&mut self, path: &Path) -> Result<bool> {
        let mut file = File::open(path)
            .with_context(|| format!("failed to open launch log: {}", path.display()))?;
        let length = file
            .metadata()
            .with_context(|| format!("failed to inspect launch log: {}", path.display()))?
            .len();
        if length < self.offset {
            return Err(anyhow!(
                "launch log shrank while it was open: {}",
                path.display()
            ));
        }
        if length == self.offset {
            return Ok(false);
        }

        let delta = length - self.offset;
        let max_bytes_u64 = u64::try_from(self.max_bytes).unwrap_or(u64::MAX);
        if delta > max_bytes_u64 {
            *self = Self::load(path, self.max_bytes, true)?;
            return Ok(true);
        }

        file.seek(SeekFrom::Start(self.offset))
            .with_context(|| format!("failed to seek launch log: {}", path.display()))?;
        let mut bytes = Vec::with_capacity(usize::try_from(delta).unwrap_or(0));
        (&mut file)
            .take(delta)
            .read_to_end(&mut bytes)
            .with_context(|| format!("failed to read launch log: {}", path.display()))?;
        self.offset = self.offset.saturating_add(bytes.len() as u64);
        self.feed_bytes(&bytes);
        self.trim_to_budget();
        Ok(true)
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
    let source = log_directory(storage_root, current_name);
    let target = log_directory(storage_root, next_name);
    if source == target || !source.exists() {
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create log directory: {}", parent.display()))?;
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
                if let Err(rollback_error) = fs::rename(moved_to, moved_from) {
                    eprintln!(
                        "warning: failed to restore launch log '{}': {rollback_error}",
                        moved_from.display()
                    );
                }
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
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut attributes = EventAttributes::default();
    let mut message = String::new();
    let mut throwable = String::new();
    let mut message_present = false;
    let mut throwable_present = false;
    let mut capture = Capture::None;
    let mut saw_event = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) => match start.name().as_ref() {
                "log4j:Event" => {
                    attributes = EventAttributes::from_start(&start)?;
                    saw_event = true;
                }
                "log4j:Message" => {
                    capture = Capture::Message;
                    message_present = true;
                }
                "log4j:Throwable" => {
                    capture = Capture::Throwable;
                    throwable_present = true;
                }
                _ => {}
            },
            Ok(Event::Empty(start)) => {
                if start.name().as_ref() == "log4j:Event" {
                    attributes = EventAttributes::from_start(&start)?;
                    saw_event = true;
                }
            }
            Ok(Event::End(end)) => match end.name().as_ref() {
                "log4j:Message" | "log4j:Throwable" => capture = Capture::None,
                _ => {}
            },
            Ok(Event::Text(text)) => {
                if let Some(target) = capture_target(capture, &mut message, &mut throwable) {
                    let content = text.xml10_content();
                    let decoded = unescape(content.as_ref())
                        .map(|value| value.into_owned())
                        .unwrap_or_else(|_| content.into_owned());
                    target.push_str(&decoded);
                }
            }
            Ok(Event::CData(data)) => {
                if let Some(target) = capture_target(capture, &mut message, &mut throwable) {
                    target.push_str(&data.xml10_content());
                }
            }
            Ok(Event::GeneralRef(reference)) => {
                if let Some(target) = capture_target(capture, &mut message, &mut throwable) {
                    let resolved = match reference.resolve_char_ref() {
                        Ok(Some(character)) => character.to_string(),
                        Ok(None) => resolve_predefined_entity(reference.as_ref())
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| format!("&{};", reference.as_ref())),
                        Err(_) => format!("&{};", reference.as_ref()),
                    };
                    target.push_str(&resolved);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(error.to_string()),
        }
    }

    if !saw_event {
        return Err("log event is missing its root element".to_owned());
    }

    let level = attributes.level.as_deref().and_then(LogLevel::parse);
    let level_label = attributes.level.as_deref().unwrap_or("?");
    let thread = attributes.thread.as_deref().unwrap_or("?");
    let time = attributes
        .timestamp
        .and_then(|timestamp| Timestamp::from_millisecond(timestamp).ok())
        .map(|timestamp| {
            timestamp
                .to_zoned_datetime(TimeZone::system())
                .strftime("%H:%M:%S")
                .to_string()
        });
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

impl EventAttributes {
    fn from_start(start: &BytesStart<'_>) -> Result<Self, String> {
        let mut attributes = Self::default();
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|error| error.to_string())?;
            let value = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|error| error.to_string())?
                .into_owned();
            match attribute.key.as_ref() {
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
        let modified = fs::metadata(&path)
            .with_context(|| format!("failed to inspect launch log: {}", path.display()))?
            .modified()
            .with_context(|| format!("failed to read launch log time: {}", path.display()))?;
        logs.push((path, modified));
    }
    Ok(logs)
}

fn prune_logs(root: &Path, keep: usize) -> Result<()> {
    let mut logs = collect_log_files(root)?;
    logs.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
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
