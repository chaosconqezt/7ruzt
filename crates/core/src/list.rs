//! Разбор `7z l -slt` — единственный способ узнать содержимое архива без своего парсера 7z.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use crate::entry::{Entry, trim_seconds};
use crate::format::first_7z_volume;
use crate::run::RunError;

/// Результат листинга архива.
#[derive(Debug, Clone)]
pub struct Listing {
    pub archive: PathBuf,
    /// `7z`, `zip`, … — то, что 7-Zip написал в `Type`.
    pub kind: Option<String>,
    /// Уже «вид из корня архива»: вложенные пути свёрнуты в каталоги.
    pub entries: Vec<Entry>,
    /// Есть хоть один зашифрованный элемент. Проверка такого архива без пароля
    /// не пройдёт, поэтому UI спрашивает пароль заранее.
    pub encrypted: bool,
    /// 7z вернул код 1: часть записей могла не прочитаться. Показывать список
    /// можно, но нельзя выдавать его за полный.
    pub incomplete: bool,
    /// Подробности неполного листинга (текст 7z).
    pub warnings: String,
}

#[derive(Debug)]
pub enum ListError {
    Spawn {
        exe: PathBuf,
        source: std::io::Error,
    },
    Failed {
        code: i32,
        stderr: String,
    },
    Io(std::io::Error),
    Cancelled,
    Empty,
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn { exe, source } => {
                write!(f, "не удалось запустить `{}`: {source}", exe.display())
            }
            Self::Failed { code, stderr } => {
                let text = stderr.trim();
                if text.is_empty() {
                    write!(f, "7z завершился с кодом {code}")
                } else {
                    write!(f, "7z завершился с кодом {code}: {text}")
                }
            }
            Self::Io(err) => write!(f, "ошибка чтения вывода 7z: {err}"),
            Self::Cancelled => write!(f, "листинг отменён"),
            Self::Empty => write!(f, "7z не вернул ни одной записи"),
        }
    }
}

impl std::error::Error for ListError {}

/// Запрашивает список файлов архива.
///
/// Минимальная версия 7z (21.07, есть `-sccUTF-8`) гарантируется [`Locator`],
/// поэтому флаг передаётся всегда, без запасного пути в системной кодировке.
pub fn list_archive(exe: &Path, archive: &Path) -> Result<Listing, ListError> {
    list_archive_cancellable(exe, archive, &AtomicBool::new(false))
}

/// Как [`list_archive`], но листинг можно прервать: 7z убивается, вывод не
/// дочитывается. Для огромного архива это единственный способ не оставить
/// висеть фоновый процесс после смены адреса.
pub fn list_archive_cancellable(
    exe: &Path,
    archive: &Path,
    cancelled: &AtomicBool,
) -> Result<Listing, ListError> {
    let output = run(exe, archive, cancelled)?;
    if !output.status.success() {
        // Код 1 — предупреждения, а не отказ: частично разобранный листинг
        // можно показать, но явно пометить как неполный.
        if output.status.code() == Some(1)
            && let Ok(mut listing) = listing_from_parts(archive, output.props, output.entries)
        {
            listing.incomplete = true;
            listing.warnings = combined_warnings(&output.stdout, &output.stderr);
            return Ok(listing);
        }
        let details = combined_output(&output.stdout, &output.stderr);
        return Err(ListError::Failed {
            code: output.status.code().unwrap_or(-1),
            stderr: details,
        });
    }

    listing_from_parts(archive, output.props, output.entries)
}

/// stdout и stderr без повторов: при фатальной ошибке объяснение бывает
/// в любом из них, а иногда и в обоих.
fn combined_output(stdout: &[u8], stderr: &[u8]) -> String {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let mut seen = HashSet::new();
    let mut lines: Vec<&str> = Vec::new();
    for line in stdout.lines().chain(stderr.lines()) {
        let line = line.trim();
        if !line.is_empty() && seen.insert(line) {
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// Только строки предупреждений/ошибок: полный stdout листинга в статус-бар
/// не поместится и не нужен.
fn combined_warnings(stdout: &[u8], stderr: &[u8]) -> String {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let mut seen = HashSet::new();
    let mut lines: Vec<&str> = Vec::new();
    for line in stdout.lines().chain(stderr.lines()) {
        let line = line.trim();
        let is_warning = ["WARNING", "ERROR", "Warnings:", "Errors:"]
            .iter()
            .any(|prefix| line.starts_with(prefix));
        if is_warning && seen.insert(line) {
            lines.push(line);
        }
    }
    lines.join("\n")
}

struct ListOutput {
    status: std::process::ExitStatus,
    props: Vec<(String, String)>,
    entries: Vec<Entry>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

struct TempListOutput(PathBuf);

impl TempListOutput {
    fn new() -> std::io::Result<(Self, std::fs::File)> {
        use std::sync::atomic::AtomicU64;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("7ruzt-list-{}-{sequence}.tmp", std::process::id()));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for TempListOutput {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run(exe: &Path, archive: &Path, cancelled: &AtomicBool) -> Result<ListOutput, ListError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(ListError::Cancelled);
    }

    let mut command = Command::new(exe);
    command.arg("l").arg("-slt").arg("-bd").arg("-sccUTF-8");
    // `--` обязателен: путь может начинаться с дефиса и быть принят за ключ.
    command.arg("--").arg(first_7z_volume(archive));

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    // Пароль не передаём: на шифрованном архиве 7z должен упасть, а не ждать ввод.
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let temp = TempListOutput::new().map_err(ListError::Io)?;
    let (temp_guard, output_file) = temp;
    let mut child = command.spawn().map_err(|source| ListError::Spawn {
        exe: exe.to_path_buf(),
        source,
    })?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || -> std::io::Result<()> {
        if let Some(mut stdout) = stdout {
            let mut output_file = output_file;
            std::io::copy(&mut stdout, &mut output_file)?;
        }
        Ok(())
    });
    let error_reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        match stderr {
            Some(stderr) => read_limited(stderr, 128 * 1024),
            None => Ok(Vec::new()),
        }
    });

    let mut was_cancelled = false;
    let mut wait_error = None;
    let mut wait_status = None;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            let _ = child.kill();
            was_cancelled = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => {
                let _ = child.kill();
                wait_status = Some(child.wait());
                wait_error = Some(error);
                break;
            }
        }
    }

    let status = wait_status.unwrap_or_else(|| child.wait());
    reader
        .join()
        .map_err(|_| {
            ListError::Io(std::io::Error::other(
                "поток чтения stdout завершился паникой",
            ))
        })?
        .map_err(ListError::Io)?;
    let stderr = error_reader
        .join()
        .map_err(|_| {
            ListError::Io(std::io::Error::other(
                "поток чтения stderr завершился паникой",
            ))
        })?
        .map_err(ListError::Io)?;
    if was_cancelled {
        return Err(ListError::Cancelled);
    }
    if let Some(error) = wait_error {
        return Err(ListError::Io(error));
    }
    let status = status.map_err(ListError::Io)?;

    let file = std::fs::File::open(&temp_guard.0).map_err(ListError::Io)?;
    let (props, entries) =
        parse_slt_reader(std::io::BufReader::new(file)).map_err(ListError::Io)?;
    let stdout = read_output_excerpt(&temp_guard.0).map_err(ListError::Io)?;
    Ok(ListOutput {
        status,
        props,
        entries,
        stdout,
        stderr,
    })
}

fn read_limited(mut reader: impl Read, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut output = Vec::with_capacity(limit.min(8192));
    let mut chunk = [0u8; 4096];
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        let remaining = limit.saturating_sub(output.len());
        output.extend_from_slice(&chunk[..read.min(remaining)]);
    }
    Ok(output)
}

fn read_output_excerpt(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Seek as _, SeekFrom};
    const LIMIT: u64 = 32 * 1024;
    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    let prefix_len = length.min(LIMIT) as usize;
    let mut excerpt = vec![0; prefix_len];
    file.read_exact(&mut excerpt)?;
    if length > LIMIT {
        file.seek(SeekFrom::End(-(LIMIT as i64)))?;
        excerpt.extend_from_slice(b"\n... output truncated ...\n");
        excerpt.extend(read_limited(&mut file, LIMIT as usize)?);
    }
    Ok(excerpt)
}

/// Полнотекстовый разбор — только для тестов: боевой путь идёт через
/// [`parse_slt_reader`], который не держит весь вывод `7z` в памяти.
#[cfg(test)]
fn parse_archive_output(archive: &Path, raw: &[u8]) -> Result<Listing, ListError> {
    let text = String::from_utf8_lossy(raw);
    let (props, entries) = parse_slt(&text);
    listing_from_parts(archive, props, entries)
}

fn listing_from_parts(
    archive: &Path,
    props: Vec<(String, String)>,
    entries: Vec<Entry>,
) -> Result<Listing, ListError> {
    if entries.is_empty() && props.is_empty() {
        return Err(ListError::Empty);
    }
    Ok(Listing {
        archive: archive.to_path_buf(),
        kind: props
            .iter()
            .find(|(key, _)| key == "Type")
            .map(|(_, value)| value.clone()),
        encrypted: entries.iter().any(|entry| entry.encrypted),
        // Отдаём плоский перечень как есть: какой уровень показать, решает вызывающий
        // через `archive::view_at`.
        entries,
        incomplete: false,
        warnings: String::new(),
    })
}

/// Инкрементальный разбор `-slt`: в памяти остаются записи, но не весь текст
/// вывода `7z` целиком.
#[derive(Default)]
struct SltParser {
    props: Option<Vec<(String, String)>>,
    entries: Vec<Entry>,
    current: Vec<(String, String)>,
    in_entries: bool,
}

impl SltParser {
    fn push_line(&mut self, line: &str) {
        // Только \r от CRLF: пробелы по краям могут быть частью имени файла.
        let line = line.trim_end_matches('\r');
        if !self.in_entries && line.trim_end().starts_with("----------") {
            self.flush();
            self.in_entries = true;
            return;
        }
        if line.is_empty() {
            self.flush();
            return;
        }
        match split_key(line) {
            Some((key, value)) => self.current.push((key.to_string(), value.to_string())),
            None => {
                if let Some((_, value)) = self.current.last_mut() {
                    value.push('\n');
                    value.push_str(line);
                }
            }
        }
    }

    fn flush(&mut self) {
        if self.current.is_empty() {
            return;
        }
        let block = std::mem::take(&mut self.current);
        if self.in_entries {
            if let Some(entry) = entry_from_block(&block) {
                self.entries.push(entry);
            }
        } else if self.props.is_none() {
            self.props = Some(block);
        }
    }

    fn finish(mut self) -> (Vec<(String, String)>, Vec<Entry>) {
        if !self.in_entries {
            return (Vec::new(), Vec::new());
        }
        self.flush();
        (self.props.unwrap_or_default(), self.entries)
    }
}

/// Результат разбора `-slt`: свойства архива и записи.
type SltParts = (Vec<(String, String)>, Vec<Entry>);

/// Разбирает `-slt` на свойства архива и записи.
///
/// Формат: блоки `Ключ = Значение` через пустую строку, секция записей отделена.
pub fn parse_slt(text: &str) -> SltParts {
    let mut parser = SltParser::default();
    for line in text.lines() {
        parser.push_line(line);
    }
    parser.finish()
}

fn parse_slt_reader(mut reader: impl std::io::BufRead) -> std::io::Result<SltParts> {
    let mut parser = SltParser::default();
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        let line = String::from_utf8_lossy(&bytes);
        parser.push_line(&line);
    }
    Ok(parser.finish())
}

/// Делит строку на пару «Ключ = Значение» по разделителю `" = "`.
///
/// Значение берётся **как есть**, без `trim`: краевые пробелы могут быть частью
/// имени файла, и обрезав их мы получим путь, которого в архиве нет.
/// Ключ обязан выглядеть как ключ 7-Zip: буквы, цифры, пробелы, подчёркивания.
fn split_key(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(" = ")?;
    let looks_like_key = !key.is_empty()
        && key.len() <= 40
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == ' ' || ch == '_');
    looks_like_key.then_some((key.trim(), value))
}

fn entry_from_block(block: &[(String, String)]) -> Option<Entry> {
    let raw_name = block
        .iter()
        .find(|(key, _)| key == "Path")
        .map(|(_, value)| value.clone())?;

    // Windows-сборка 7-Zip пишет разделители как `docs\img\`. Для свёртки в корень
    // и для единообразия с unix-сборками нормализуем к прямому слэшу.
    let name = raw_name.replace('\\', "/");

    let is_dir = block
        .iter()
        .find(|(key, _)| key == "Folder")
        .map(|(_, value)| value == "+")
        .unwrap_or_else(|| {
            block
                .iter()
                .find(|(key, _)| key == "Attributes")
                // Unix-архивы пишут POSIX-строку (`drwxr-xr-x`), где 'd' строчная.
                .map(|(_, value)| value.trim_start().to_ascii_uppercase().starts_with('D'))
                .unwrap_or(false)
        });

    if is_dir {
        let mut entry = Entry::dir(name);
        entry.attributes = find(block, "Attributes");
        entry.modified = find(block, "Modified").map(|value| trim_seconds(&value));
        entry.created = find(block, "Created").map(|value| trim_seconds(&value));
        entry.encrypted = is_encrypted(block);
        return Some(entry);
    }

    let mut entry = Entry::file(name);
    entry.size = find(block, "Size")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    entry.packed = find(block, "Packed Size").and_then(|value| value.parse().ok());
    entry.modified = find(block, "Modified").map(|value| trim_seconds(&value));
    entry.created = find(block, "Created").map(|value| trim_seconds(&value));
    entry.attributes = find(block, "Attributes");
    entry.crc = find(block, "CRC");
    entry.encrypted = is_encrypted(block);
    Some(entry)
}

/// `Encrypted = +` — 7-Zip зашифровал содержимое элемента.
fn is_encrypted(block: &[(String, String)]) -> bool {
    find(block, "Encrypted").as_deref() == Some("+")
}

fn find(block: &[(String, String)], key: &str) -> Option<String> {
    block
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_before_spawn_returns_cancelled() {
        let cancelled = AtomicBool::new(true);
        let err = list_archive_cancellable(
            Path::new("definitely-not-a-real-7z"),
            Path::new("a.7z"),
            &cancelled,
        )
        .unwrap_err();
        assert!(matches!(err, ListError::Cancelled));
    }

    const SAMPLE: &str = "\
7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06

Scanning the drive for archives:
1 file, 1337 bytes (2 KiB)

Listing archive: sample.7z

--
Path = sample.7z
Type = 7z
Physical Size = 1337
Headers Size = 200
Method = LZMA2:24
Solid = -
Blocks = 1

----------
Path = docs
Size = 0
Packed Size = 0
Modified = 2026-11-06 14:00:00
Attributes = D_ drwxr-xr-x
Folder = +

Path = docs/readme.txt
Size = 1711
Packed Size = 700
Modified = 2026-11-06 14:01:22
Created = 2026-11-06 13:00:00
Attributes = A
CRC = 1234ABCD
Folder = -

Path = a.bin
Size = 585
Packed Size = 400
Modified = 2026-11-06 14:02:00
Attributes = A_ -rw-r--r--
CRC = DEADBEEF
Folder = -
";

    #[test]
    fn streaming_parser_matches_string_parser() {
        let from_text = parse_slt(SAMPLE);
        let from_reader = parse_slt_reader(std::io::Cursor::new(SAMPLE.as_bytes())).unwrap();
        assert_eq!(from_reader, from_text);
    }

    #[test]
    fn parses_props_and_entries() {
        let (props, entries) = parse_slt(SAMPLE);
        assert!(props.iter().any(|(k, v)| k == "Type" && v == "7z"));
        assert_eq!(entries.len(), 3);

        let dir = &entries[0];
        assert_eq!(dir.name, "docs");
        assert!(dir.is_dir);
        assert_eq!(dir.modified.as_deref(), Some("2026-11-06 14:00"));

        let readme = &entries[1];
        assert_eq!(readme.name, "docs/readme.txt");
        assert!(!readme.is_dir);
        assert_eq!(readme.size, 1711);
        assert_eq!(readme.packed, Some(700));
        assert_eq!(readme.size_text(), "1 711");
        assert_eq!(readme.crc.as_deref(), Some("1234ABCD"));
        // Секунды обрезаны под колонку.
        assert_eq!(readme.modified.as_deref(), Some("2026-11-06 14:01"));
        assert_eq!(readme.created.as_deref(), Some("2026-11-06 13:00"));
    }

    #[test]
    fn ignores_banner_and_scan_lines() {
        let (props, _) = parse_slt(SAMPLE);
        assert!(!props.iter().any(|(k, _)| k.contains("Scanning")));
        assert_eq!(props[0].0, "Path");
    }

    #[test]
    fn windows_backslash_paths_are_normalised() {
        let text = "\
--
Path = x.7z
Type = 7z

----------
Path = docs\\img\\
Size = 0
Folder = +
";
        let (_, entries) = parse_slt(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "docs/img/");
        assert!(entries[0].is_dir);
    }

    #[test]
    fn keeps_leading_and_trailing_spaces_in_names() {
        let text = "\
--
Path = x.7z
Type = 7z

----------
Path =  leading.txt
Size = 1

Path = trailing.txt 
Size = 2
";
        let (_, entries) = parse_slt(text);
        assert_eq!(entries[0].name, " leading.txt");
        assert_eq!(entries[1].name, "trailing.txt ");
    }

    #[test]
    fn multiline_names_are_glued_back() {
        let text = "\
--
Path = x.7z
Type = 7z

----------
Path = dir/multi
line name.txt
Size = 10
";
        let (_, entries) = parse_slt(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "dir/multi\nline name.txt");
        assert_eq!(entries[0].size, 10);
    }

    #[test]
    fn dashes_inside_entries_are_not_a_section_marker() {
        let text = "\
--
Path = x.7z
Type = 7z

----------
Path = ----------
Size = 5
";
        let (_, entries) = parse_slt(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "----------");
    }

    #[test]
    fn lowercase_posix_dir_attribute_counts_as_dir() {
        let text = "\
--
Path = x.7z
Type = 7z

----------
Path = d
Size = 0
Attributes = drwxr-xr-x
";
        let (_, entries) = parse_slt(text);
        assert!(entries[0].is_dir);
    }

    #[test]
    fn empty_output_gives_nothing() {
        let (props, entries) = parse_slt("");
        assert!(props.is_empty());
        assert!(entries.is_empty());
    }

    #[test]
    fn missing_folder_key_falls_back_to_attributes() {
        let text = "\
--
Path = x.7z
Type = 7z

----------
Path = only
Size = 10
Attributes = D_ drwxr-xr-x
";
        let (_, entries) = parse_slt(text);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_dir);
    }

    #[test]
    fn encrypted_entries_are_flagged() {
        // Так выглядит архив, созданный с паролем: имена видны, содержимое — нет.
        let text = "\
--
Path = x.7z
Type = 7z
Method = LZMA2:12 7zAES

----------
Path = a.txt
Size = 13
Encrypted = +
Method = LZMA2:12 7zAES:19

Path = b.bin
Size = 8
";
        let listing = parse_archive_output(Path::new("x.7z"), text.as_bytes()).unwrap();
        assert!(listing.encrypted, "хотя бы один элемент зашифрован");
        assert!(listing.entries[0].encrypted);
        assert!(!listing.entries[1].encrypted);
    }

    #[test]
    fn plain_archive_is_not_encrypted() {
        let listing = parse_archive_output(Path::new("sample.7z"), SAMPLE.as_bytes()).unwrap();
        assert!(!listing.encrypted);
        assert!(listing.entries.iter().all(|entry| !entry.encrypted));
    }

    #[test]
    fn partial_listing_with_warnings_is_parseable() {
        // Код 1 от 7z: часть записей прочитана, дальше предупреждение.
        // Такой stdout должен разбираться, а не выбрасываться.
        let text = format!("{SAMPLE}\nWARNING: Cannot open the file as [7z] archive\n");
        let listing = parse_archive_output(Path::new("sample.7z"), text.as_bytes()).unwrap();
        assert_eq!(listing.entries.len(), 3);
    }
}

// ── archive ──
// Сворачивание плоского списка путей внутри архива в «вид из корня».
//
// `7z l -slt` отдаёт плоский перечень: `docs/readme.txt`. 7-Zip File Manager показывает
// в корне один каталог `docs`, а внутрь пускает по двойному клику. Без сворачивания
// список выглядит как дерево, из которого выдрали ветки.
//
// В архиве может быть и явная запись каталога (`Path = docs`, `Folder = +`), и
// одновременно дочерние пути. Обе приходят одной пачкой, поэтому одинаковые имена
// сливаются, иначе в корне появляются два «docs».

/// Оставляет только верхний уровень, недостающие каталоги создаёт сам.
pub fn root_view(entries: Vec<Entry>) -> Vec<Entry> {
    view_at(&entries, "")
}

/// Показывает один уровень архива под префиксом `prefix` (`""`, `"docs/"`, `"docs/img/"`).
///
/// Внутри префикса всё, что глубже, сворачивается в каталоги — как в 7-Zip FM.
pub fn view_at(entries: &[Entry], prefix: &str) -> Vec<Entry> {
    let trimmed = prefix.trim_end_matches('/');
    let prefix_with_slash = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    };

    let mut view: Vec<Entry> = Vec::new();
    // Индекс «имя → позиция в view»: линейный поиск на каждую запись давал
    // квадратичную свёртку на плоских архивах с десятками тысяч файлов.
    let mut index: HashMap<String, usize> = HashMap::new();

    for entry in entries {
        let rest = if prefix_with_slash.is_empty() {
            entry.name.as_str()
        } else {
            match entry.name.strip_prefix(&prefix_with_slash) {
                Some(rest) => rest,
                None => continue,
            }
        };

        // Сам каталог префикса (`docs` при prefix = `docs/`) в этом уровне не показываем.
        if rest.is_empty() {
            continue;
        }

        match rest.split_once('/') {
            None => {
                let mut item = entry.clone();
                item.name = rest.to_string();
                merge_into(&mut view, &mut index, item);
            }
            Some((head, _rest)) => {
                // Дату каталога из даты вложенного файла НЕ выводим: это было бы враньём.
                if !index.contains_key(head) {
                    index.insert(head.to_string(), view.len());
                    view.push(Entry::dir(head));
                }
            }
        }
    }

    crate::entry::sort_entries(&mut view, crate::entry::SortKey::Name, true);
    view
}

/// Префикс каталога внутри архива → префикс родителя.
/// `None` означает «выше некуда», то есть мы в корне архива.
pub fn parent_prefix(prefix: &str) -> Option<String> {
    let trimmed = prefix.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    Some(match trimmed.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/"),
        None => String::new(),
    })
}

/// Префикс каталога при входе в `name` из `prefix`.
pub fn child_prefix(prefix: &str, name: &str) -> String {
    let base = prefix.trim_end_matches('/');
    if base.is_empty() {
        format!("{name}/")
    } else {
        format!("{base}/{name}/")
    }
}

/// Кладёт запись верхнего уровня, заменяя одноимённую, но не теряя даты,
/// если у новой записи их нет (а у прежней — есть).
fn merge_into(top: &mut Vec<Entry>, index: &mut HashMap<String, usize>, entry: Entry) {
    let Some(&position) = index.get(&entry.name) else {
        index.insert(entry.name.clone(), top.len());
        top.push(entry);
        return;
    };

    let known = &top[position];
    let modified = entry.modified.clone().or_else(|| known.modified.clone());
    let created = entry.created.clone().or_else(|| known.created.clone());
    let is_dir = entry.is_dir || known.is_dir;

    let mut merged = entry;
    merged.modified = modified;
    merged.created = created;
    merged.is_dir = is_dir;
    top[position] = merged;
}

#[cfg(test)]
mod tests_archive {
    use super::*;

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn collapses_nested_paths_into_one_dir() {
        let entries = vec![
            Entry::file("docs/readme.txt"),
            Entry::file("docs/img/logo.png"),
            Entry::file("a.bin"),
        ];
        let root = root_view(entries);
        assert_eq!(names(&root), ["docs", "a.bin"]);
        assert!(root[0].is_dir);
        assert!(!root[1].is_dir);
    }

    #[test]
    fn keeps_flat_names_untouched() {
        let entries = vec![Entry::file("a.bin"), Entry::dir("docs")];
        let root = root_view(entries);
        assert_eq!(names(&root), ["docs", "a.bin"]);
    }

    #[test]
    fn explicit_dir_merges_with_synthesised_one() {
        let entries = vec![Entry::file("docs/readme.txt"), {
            let mut dir = Entry::dir("docs");
            dir.modified = Some("2026-01-01 00:00".to_string());
            dir
        }];
        let root = root_view(entries);
        let dirs: Vec<&Entry> = root.iter().filter(|entry| entry.is_dir).collect();
        assert_eq!(dirs.len(), 1, "каталог не должен задвоиться");
        assert_eq!(dirs[0].modified.as_deref(), Some("2026-01-01 00:00"));
    }

    #[test]
    fn explicit_dir_first_is_not_duplicated_by_children() {
        let entries = vec![
            Entry::dir("docs"),
            Entry::file("docs/readme.txt"),
            Entry::file("docs/img/logo.png"),
        ];
        let root = root_view(entries);
        assert_eq!(names(&root), ["docs"]);
    }

    #[test]
    fn synthesised_dir_has_no_dates() {
        let entries = vec![{
            let mut child = Entry::file("docs/readme.txt");
            child.modified = Some("2026-11-06 14:01".to_string());
            child
        }];
        let root = root_view(entries);
        assert!(root[0].is_dir);
        assert!(root[0].modified.is_none());
    }

    #[test]
    fn view_inside_prefix_shows_next_level() {
        let entries = vec![
            Entry::dir("docs"),
            Entry::file("docs/readme.txt"),
            Entry::file("docs/img/logo.png"),
            Entry::file("a.bin"),
        ];

        let docs = view_at(&entries, "docs/");
        assert_eq!(names(&docs), ["img", "readme.txt"]);
        assert!(docs[0].is_dir);

        let img = view_at(&entries, "docs/img/");
        assert_eq!(names(&img), ["logo.png"]);
        assert!(!img[0].is_dir);
    }

    #[test]
    fn unknown_prefix_gives_empty_view() {
        let entries = vec![Entry::file("a.bin")];
        assert!(view_at(&entries, "nope/").is_empty());
    }

    #[test]
    fn large_flat_archive_stays_linear_and_unique() {
        // Плоский архив: каждый файл — запись верхнего уровня, плюс повтор
        // явным каталогом. Индекс по имени не должен задваивать записи.
        let mut entries: Vec<Entry> = (0..20_000)
            .map(|index| Entry::file(format!("file{index:05}.txt")))
            .collect();
        entries.push(Entry::dir("file00000.txt"));
        let root = root_view(entries);
        assert_eq!(root.len(), 20_000);
        assert!(
            root.iter()
                .find(|e| e.name == "file00000.txt")
                .unwrap()
                .is_dir
        );
    }

    #[test]
    fn prefix_without_trailing_slash_works_too() {
        let entries = vec![Entry::file("docs/readme.txt")];
        assert_eq!(names(&view_at(&entries, "docs")), ["readme.txt"]);
    }

    #[test]
    fn parent_prefix_walks_up() {
        assert_eq!(parent_prefix("docs/img/").as_deref(), Some("docs/"));
        assert_eq!(parent_prefix("docs/").as_deref(), Some(""));
        assert_eq!(parent_prefix(""), None);
        assert_eq!(parent_prefix("docs"), Some(String::new()));
    }

    #[test]
    fn child_prefix_joins_both_ways() {
        assert_eq!(child_prefix("", "docs"), "docs/");
        assert_eq!(child_prefix("docs/", "img"), "docs/img/");
        assert_eq!(child_prefix("docs", "img"), "docs/img/");
    }

    #[test]
    fn navigation_round_trip_returns_to_start() {
        let mut prefix = child_prefix("", "docs");
        prefix = child_prefix(&prefix, "img");
        assert_eq!(prefix, "docs/img/");

        prefix = parent_prefix(&prefix).unwrap();
        assert_eq!(prefix, "docs/");

        prefix = parent_prefix(&prefix).unwrap();
        assert_eq!(prefix, "");
        assert_eq!(parent_prefix(&prefix), None);
    }
}

// ── bench ──
// Бенчмарк производительности через `7z b`.
//
// В отличие от распаковки/проверки, здесь нет процентов и имён файлов: 7z
// печатает в stdout шапку (CPU, частоты, RAM) и таблицу словарей, строка за
// строкой по мере прохождения. Мы не разбираем её в модель, а отдаём вызывающему
// сырые строки — окно показывает ровно то, что печатает консоль.
//
// Чтение stdout — в отдельном потоке (как в [`crate::run`]): 7z блокируется на
// выводе, а поток, опрашивающий флаг отмены, должен убить процесс сразу, не
// дожидаясь следующей строки.

/// Итог прогона `7z b`.
#[derive(Debug, Clone)]
pub struct BenchOutcome {
    /// Код возврата 7z: 0 — успех.
    pub code: i32,
    pub stderr: String,
    pub cancelled: bool,
}

/// Одна измеренная величина: скорость, загрузка и два рейтинга.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BenchValue {
    /// Скорость в КиБ/с (в строке `Tot` её нет — там 0).
    pub speed: f64,
    /// Нагрузка в процентах (уже с учётом потоков).
    pub usage: f64,
    /// Рейтинг на единицу нагрузки, MIPS.
    pub per_usage: f64,
    /// Итоговый рейтинг, MIPS.
    pub rating: f64,
}

/// Пара «сжатие | распаковка» из строк `Avr` и `Tot`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BenchPair {
    pub compressing: BenchValue,
    pub decompressing: BenchValue,
}

/// Строка таблицы: один размер словаря (степень двойки) и обе величины.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BenchRow {
    /// `Dict` из вывода: степень двойки, т.е. 2^n байт.
    pub dict_log2: u32,
    pub compressing: BenchValue,
    pub decompressing: BenchValue,
}

/// Частоты CPU для заданного числа потоков: `1T CPU Freq (MHz): …`.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchFreq {
    pub threads: u32,
    /// Значения как их напечатал 7z: для 1T — просто МГц, для NT — пары
    /// «загрузка% частота» по проходам.
    pub values: String,
}

/// Разобранный текстовый вывод `7z b` (одного прогона).
///
/// Всё, что 7z печатает, но чего нет в окне 7-Zip FM (например, размер
/// обработанных данных), здесь отсутствует осознанно: цифру не выдумываем.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BenchReport {
    pub version: Option<String>,
    pub os: Option<String>,
    pub cpu: Option<String>,
    pub cpu_details: Option<String>,
    /// Строка параметров, например `mt=32 d=16m`.
    pub params: Option<String>,
    pub ram_size_mb: Option<u64>,
    pub ram_usage_mb: Option<u64>,
    pub hardware_threads: Option<u32>,
    pub bench_threads: Option<u32>,
    pub freqs: Vec<BenchFreq>,
    pub rows: Vec<BenchRow>,
    pub average: Option<BenchPair>,
    pub total: Option<BenchPair>,
}

impl BenchReport {
    /// Максимальный словарь прогона в мебибайтах (последняя строка таблицы).
    pub fn dict_mb(&self) -> Option<u64> {
        let log2 = self.rows.iter().map(|row| row.dict_log2).max()?;
        (log2 < 63).then(|| (1u64 << log2) / (1024 * 1024))
    }

    /// Средние значения из `Avr` — это собственно упаковка и распаковка.
    /// `Tot` у 7-Zip общий: одно число на обе операции, его нельзя выдавать
    /// за рейтинг сжатия. Общий рейтинг — [`Self::overall`].
    pub fn total_compressing(&self) -> Option<BenchValue> {
        self.average.map(|pair| pair.compressing)
    }

    /// Итог распаковки — тоже `Avr`.
    pub fn total_decompressing(&self) -> Option<BenchValue> {
        self.average.map(|pair| pair.decompressing)
    }

    /// Общий рейтинг из `Tot` (среднее упаковки и распаковки).
    pub fn overall(&self) -> Option<BenchValue> {
        self.total.map(|pair| pair.compressing)
    }

    /// Последняя измеренная строка — она же «Текущий» после завершения.
    pub fn current(&self) -> Option<BenchRow> {
        self.rows.last().copied()
    }
}

/// Разбирает строки stdout `7z b`. Неизвестные строки пропускаются: вывод 7z
/// меняется от версии к версии, и падать из-за новой строки нельзя.
pub fn parse_output<I, S>(lines: I) -> BenchReport
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    #[derive(Clone, Copy, PartialEq)]
    enum Header {
        None,
        Cpu,
        Details,
    }

    let mut report = BenchReport::default();
    let mut header = Header::None;

    for line in lines {
        let line = line.as_ref();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("7-Zip ") {
            let name = rest.split(" : Copyright").next().unwrap_or(rest).trim();
            report.version = Some(format!("7-Zip {name}"));
            continue;
        }
        if trimmed.starts_with("Windows ") {
            report.os = Some(trimmed.to_string());
            continue;
        }
        if trimmed.starts_with("Compiler:") {
            continue;
        }
        if trimmed.starts_with("x64 ") || trimmed.starts_with("32-bit ") {
            report.hardware_threads = after_marker(trimmed, "threads:");
            header = Header::Cpu;
            continue;
        }
        match header {
            Header::Cpu if !trimmed.starts_with('(') => {
                report.cpu = Some(trimmed.to_string());
                header = Header::Details;
                continue;
            }
            Header::Cpu | Header::Details if trimmed.starts_with('(') => {
                report.cpu_details = Some(trimmed.to_string());
                header = Header::None;
                continue;
            }
            _ => {}
        }
        if trimmed.starts_with("mt=") {
            report.params = Some(trimmed.to_string());
            continue;
        }
        if let Some(index) = trimmed.find(" CPU Freq (MHz):") {
            let threads = trimmed[..index].trim_end_matches('T').parse().unwrap_or(0);
            report.freqs.push(BenchFreq {
                threads,
                values: trimmed[index + " CPU Freq (MHz):".len()..]
                    .trim()
                    .to_string(),
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("RAM size:") {
            report.ram_size_mb = first_number(rest);
            report.hardware_threads =
                after_marker(rest, "hardware threads:").or(report.hardware_threads);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("RAM usage:") {
            report.ram_usage_mb = first_number(rest);
            report.bench_threads = after_marker(rest, "Benchmark threads:");
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Avr:") {
            report.average = parse_pair(rest);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Tot:") {
            report.total = Some(parse_total(rest));
            continue;
        }
        if let Some((head, rest)) = trimmed.split_once(':')
            && !head.is_empty()
            && head.bytes().all(|byte| byte.is_ascii_digit())
            && let Some((compressing, decompressing)) = rest.split_once('|')
            && let Some(row) = parse_row(head, compressing, decompressing)
        {
            report.rows.push(row);
        }
    }

    report
}

/// Четыре числа после двоеточия — [скорость, нагрузка, рейтинг/нагр., рейтинг].
fn parse_values(part: &str) -> Vec<f64> {
    part.split_whitespace()
        .filter_map(|token| token.parse().ok())
        .collect()
}

fn value_from(values: &[f64]) -> Option<BenchValue> {
    (values.len() >= 4).then(|| BenchValue {
        speed: values[0],
        usage: values[1],
        per_usage: values[2],
        rating: values[3],
    })
}

fn parse_pair(rest: &str) -> Option<BenchPair> {
    let (compressing, decompressing) = rest.split_once('|')?;
    Some(BenchPair {
        compressing: value_from(&parse_values(compressing))?,
        decompressing: value_from(&parse_values(decompressing))?,
    })
}

fn parse_row(dict: &str, compressing: &str, decompressing: &str) -> Option<BenchRow> {
    Some(BenchRow {
        dict_log2: dict.parse().ok()?,
        compressing: value_from(&parse_values(compressing))?,
        decompressing: value_from(&parse_values(decompressing))?,
    })
}

/// В `Tot:` 7z печатает только три числа на сторону (без скорости), а
/// распаковку в этой версии не печатает вовсе — отсутствие остаётся нулями.
fn parse_total(rest: &str) -> BenchPair {
    let (compressing, decompressing) = match rest.split_once('|') {
        Some((compressing, decompressing)) => (compressing, Some(decompressing)),
        None => (rest, None),
    };
    let value = |part: &str| {
        let values = parse_values(part);
        if values.len() >= 3 {
            BenchValue {
                speed: 0.0,
                usage: values[0],
                per_usage: values[1],
                rating: values[2],
            }
        } else {
            BenchValue::default()
        }
    };
    BenchPair {
        compressing: value(compressing),
        decompressing: decompressing.map(value).unwrap_or_default(),
    }
}

fn first_number(rest: &str) -> Option<u64> {
    rest.split_whitespace().next()?.parse().ok()
}

fn after_marker(rest: &str, marker: &str) -> Option<u32> {
    rest.split(marker)
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Аргументы `7z b`. Пока без ключей: словарь и потоки 7z выбирает сам, как в
/// консольном тесте. `-bd` не ставим — он глушит индикатор, а нам нужен вывод.
pub fn build_args() -> Vec<String> {
    vec!["b".to_string()]
}

/// Запускает `7z b` и отдаёт сырые строки stdout по мере появления.
///
/// Блокирующая: вызывающий запускает её в фоновом потоке. Отмена — общий
/// `AtomicBool`: процесс убивается на ближайшей проверке (раз в 100 мс).
pub fn run_benchmark(
    exe: &Path,
    cancelled: &AtomicBool,
    mut on_line: impl FnMut(String),
) -> Result<BenchOutcome, RunError> {
    let args = build_args();
    let mut command = Command::new(exe);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().map_err(RunError::Spawn)?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (sender, receiver) = channel();
    let reader = std::thread::spawn(move || {
        if let Some(stdout) = stdout {
            read_lines(stdout, sender);
        }
    });
    let error_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });

    let mut was_cancelled = false;
    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => on_line(line),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if cancelled.load(Ordering::Relaxed) {
            // 7z — один процесс без детей, поэтому kill достаточно.
            let _ = child.kill();
            was_cancelled = true;
            break;
        }
    }

    let status = child.wait().map_err(RunError::Io)?;
    let _ = reader.join();
    let stderr_text = error_reader.join().unwrap_or_default();

    Ok(BenchOutcome {
        code: status.code().unwrap_or(-1),
        stderr: stderr_text,
        cancelled: was_cancelled,
    })
}

/// Читает stdout и шлёт строки в канал. Пустые строки сохраняем: в выводе 7z
/// ими разделены шапка, таблица и итоги.
fn read_lines(mut stdout: impl Read, sender: Sender<String>) {
    let mut chunk = [0u8; 4096];
    let mut splitter = LineSplitter::new();
    loop {
        let read = match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        for &byte in &chunk[..read] {
            if let Some(line) = splitter.push(byte)
                && sender.send(line).is_err()
            {
                return;
            }
        }
    }
    if let Some(line) = splitter.finish() {
        let _ = sender.send(line);
    }
}

/// Режет поток байтов на строки. `\r`, `\n` и `\r\n` — один перевод строки;
/// `\r` в одиночку (индикатор прогресса) тоже граница. Пустые строки отдаются.
///
/// Вынесено из [`read_lines`] ради тестов: разбор границ не требует запуска 7z.
#[derive(Default)]
pub struct LineSplitter {
    token: Vec<u8>,
    /// Прошлый байт был `\r`: следующий `\n` (пара `\r\n`) не даёт второй строки.
    after_cr: bool,
}

impl LineSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Скормить байт; вернуть строку, если он замкнул перевод строки.
    pub fn push(&mut self, byte: u8) -> Option<String> {
        match byte {
            b'\n' => {
                let after_cr = std::mem::take(&mut self.after_cr);
                // `\r\n`: строку уже отдал `\r`, а `\n` только доводит пару.
                if after_cr { None } else { Some(self.take()) }
            }
            b'\r' => {
                self.after_cr = true;
                Some(self.take())
            }
            _ => {
                self.after_cr = false;
                self.token.push(byte);
                None
            }
        }
    }

    /// Хвост без перевода строки в конце потока.
    pub fn finish(&mut self) -> Option<String> {
        if self.token.is_empty() {
            None
        } else {
            Some(self.take())
        }
    }

    fn take(&mut self) -> String {
        let line = String::from_utf8_lossy(&self.token).into_owned();
        self.token.clear();
        line
    }
}

#[cfg(test)]
mod tests_bench {
    use super::*;

    #[test]
    fn args_are_plain_benchmark() {
        assert_eq!(build_args(), vec!["b".to_string()]);
    }

    /// Прогоняет строку через сплиттер по байтам, собирает выданные строки.
    fn split(input: &str) -> Vec<String> {
        let mut splitter = LineSplitter::new();
        let mut lines = Vec::new();
        for &byte in input.as_bytes() {
            if let Some(line) = splitter.push(byte) {
                lines.push(line);
            }
        }
        if let Some(line) = splitter.finish() {
            lines.push(line);
        }
        lines
    }

    #[test]
    fn splits_on_lf() {
        assert_eq!(split("a\nb\nc"), vec!["a", "b", "c"]);
    }

    #[test]
    fn crlf_is_one_break() {
        assert_eq!(split("a\r\nb\r\n"), vec!["a", "b"]);
    }

    #[test]
    fn lone_cr_is_a_break() {
        // Индикатор прогресса 7z перезаписывает строку через `\r`.
        assert_eq!(split("a\rb\rc"), vec!["a", "b", "c"]);
    }

    #[test]
    fn blank_lines_are_preserved() {
        assert_eq!(split("a\n\nb\n"), vec!["a", "", "b"]);
        assert_eq!(split("a\r\n\r\nb"), vec!["a", "", "b"]);
    }

    #[test]
    fn trailing_token_without_newline_is_flushed() {
        assert_eq!(split("Tot: 123"), vec!["Tot: 123"]);
    }

    #[test]
    fn empty_input_yields_nothing() {
        assert!(split("").is_empty());
    }

    #[test]
    fn multibyte_text_survives() {
        assert_eq!(split("Потоки: 32\n"), vec!["Потоки: 32"]);
    }

    /// Реальный вывод `7z b -mmt=32 -md=16m` из vendor-сборки.
    const OUTPUT_32T: &str = "7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06\n\
        \n\
         mt=32 d=16m\n\
        Compiler:  MSC 1400.140040310\n\
        Windows 10.0 26100 : Microsoft Hv : Hv#1 : 10.0.26100.3.0.3775\n\
        x64 6.B701 threads:32 128TB f:100005F310C2774C\n\
        Intel(R) Core(TM) i9-14900KF\n\
        (B0671 : Intel64 Family 6 Model 183 Stepping 1) (->) 3187 MHz\n\
        \n\
        1T CPU Freq (MHz):  5712  5152  5411  5460  5463  5432  5343\n\
        16T CPU Freq (MHz): 1344% 4114   1484% 4599  \n\
        32T CPU Freq (MHz): 2752% 3972   2804% 4087  \n\
        \n\
        RAM size:   65371 MB,  # CPU hardware threads:  32\n\
        RAM usage:   3647 MB,  # Benchmark threads:     32\n\
        \n\
                               Compressing  |                  Decompressing\n\
        Dict     Speed Usage    R/U Rating  |      Speed Usage    R/U Rating\n\
                 KiB/s     %   MIPS   MIPS  |      KiB/s     %   MIPS   MIPS\n\
        \n\
        22:     128056  2841   4385 124573  |    2593557  2919   7575 221125\n\
        23:     112711  2792   4114 114840  |    2508470  2954   7348 217017\n\
        24:      98007  2802   3761 105378  |    2390047  2959   7088 209719\n\
        ----------------------------------  | ------------------------------\n\
        Avr:    112925  2811   4087 114930  |    2497358  2944   7337 215954\n\
        Tot:            2878   5712 165442\n";

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(ToString::to_string).collect()
    }

    #[test]
    fn parses_header_and_cpu_block() {
        let report = parse_output(lines(OUTPUT_32T));
        assert_eq!(report.version.as_deref(), Some("7-Zip 26.06 (x64)"));
        assert_eq!(report.cpu.as_deref(), Some("Intel(R) Core(TM) i9-14900KF"));
        assert!(
            report
                .cpu_details
                .as_deref()
                .is_some_and(|d| d.starts_with("(B0671"))
        );
        assert!(
            report
                .os
                .as_deref()
                .is_some_and(|os| os.starts_with("Windows 10.0 26100"))
        );
        assert_eq!(report.params.as_deref(), Some("mt=32 d=16m"));
        assert_eq!(report.ram_size_mb, Some(65371));
        assert_eq!(report.ram_usage_mb, Some(3647));
        assert_eq!(report.hardware_threads, Some(32));
        assert_eq!(report.bench_threads, Some(32));
    }

    #[test]
    fn parses_frequencies_per_thread_count() {
        let report = parse_output(lines(OUTPUT_32T));
        let threads: Vec<u32> = report.freqs.iter().map(|freq| freq.threads).collect();
        assert_eq!(threads, [1, 16, 32]);
        assert_eq!(
            report.freqs[0].values,
            "5712  5152  5411  5460  5463  5432  5343"
        );
        assert_eq!(report.freqs[1].values, "1344% 4114   1484% 4599");
    }

    #[test]
    fn parses_dictionary_rows_and_averages() {
        let report = parse_output(lines(OUTPUT_32T));
        assert_eq!(report.rows.len(), 3);
        let first = report.rows[0];
        assert_eq!(first.dict_log2, 22);
        assert_eq!(first.compressing.speed, 128056.0);
        assert_eq!(first.compressing.usage, 2841.0);
        assert_eq!(first.compressing.per_usage, 4385.0);
        assert_eq!(first.compressing.rating, 124573.0);
        assert_eq!(first.decompressing.speed, 2593557.0);
        assert_eq!(first.decompressing.rating, 221125.0);

        let average = report.average.unwrap();
        assert_eq!(average.compressing.speed, 112925.0);
        assert_eq!(average.compressing.rating, 114930.0);
        assert_eq!(average.decompressing.rating, 215954.0);
        assert_eq!(report.dict_mb(), Some(16));
    }

    #[test]
    fn totals_distinguish_operations_from_overall_rating() {
        let report = parse_output(lines(OUTPUT_32T));
        let total = report.total_compressing().unwrap();
        assert_eq!(total.speed, 112925.0, "скорость — из Avr");
        assert_eq!(total.usage, 2811.0);
        assert_eq!(total.per_usage, 4087.0);
        assert_eq!(total.rating, 114930.0, "сжатие — Avr, не общий Tot");

        let unpacking = report.total_decompressing().unwrap();
        assert_eq!(unpacking.speed, 2497358.0);
        assert_eq!(unpacking.rating, 215954.0);

        let overall = report.overall().unwrap();
        assert_eq!(overall.usage, 2878.0);
        assert_eq!(overall.per_usage, 5712.0);
        assert_eq!(
            overall.rating, 165442.0,
            "Tot — общий рейтинг обеих операций"
        );

        let current = report.current().unwrap();
        assert_eq!(current.dict_log2, 24);
        assert_eq!(current.compressing.rating, 105378.0);
    }

    #[test]
    fn parses_crlf_lines_and_ignores_unknown_output() {
        // Режем по `\n`, оставляя `\r` в строках: разбор обязан их снять.
        let text = OUTPUT_32T.replace('\n', "\r\n");
        let report = parse_output(text.split('\n').map(ToString::to_string));
        assert_eq!(report.rows.len(), 3);
        assert_eq!(report.bench_threads, Some(32));
        assert_eq!(report.version.as_deref(), Some("7-Zip 26.06 (x64)"));

        let empty = parse_output(Vec::<String>::new());
        assert!(empty.rows.is_empty());
        assert!(empty.average.is_none());
        assert_eq!(empty.dict_mb(), None);
    }
}
