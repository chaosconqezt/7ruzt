//! Общий запуск 7z с прогрессом и отменой — для распаковки и для создания архива.
//!
//! Чтение stdout крутится в отдельном потоке: `7z` пишет прогресс через `\r` и
//! блокируется на выводе. Если читать в том же потоке, который опрашивает флаг
//! отмены, отмена будет ждать следующей строки.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// События по ходу операции.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Percent(u8),
    Item(String),
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    /// Код возврата 7z: 0 — успех, 1 — успех с предупреждениями.
    pub code: i32,
    pub stderr: String,
    /// Строки ошибок и предупреждений, найденные в stdout. 7-Zip раскидывает
    /// их по обоим потокам: при битом заголовке stderr пуст, а объяснение
    /// («Open ERROR: Cannot open the file as [7z] archive») уходит в stdout.
    pub diagnostics: Vec<String>,
    /// Полный stdout — заполняется только [`run_7z_captured`], иначе пуст.
    pub stdout: String,
    pub cancelled: bool,
    /// 7z не нашёл ни одной записи под запрошенный фильтр и вернул 0.
    /// Для пустого запроса это нормально, но для проверки/распаковки
    /// выбранных записей — повод сказать, что проверять было нечего.
    pub no_files: bool,
}

impl RunOutcome {
    // При -bse1 предупреждения приходят в stdout, а не только в stderr.
    pub fn warning_text(&self) -> String {
        let mut seen = HashSet::new();
        let mut lines: Vec<&str> = Vec::new();
        for line in self.stderr.lines().map(str::trim) {
            if !line.is_empty() && seen.insert(line) {
                lines.push(line);
            }
        }
        for line in self.diagnostics.iter().map(|line| line.trim()) {
            if !line.is_empty() && seen.insert(line) {
                lines.push(line);
            }
        }
        if lines.is_empty() {
            "7z завершился с предупреждениями (код 1), но не сообщил подробности.".to_string()
        } else {
            lines.join("\n")
        }
    }
}

#[derive(Debug)]
pub enum RunError {
    Spawn(std::io::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "не удалось запустить 7z: {err}"),
            Self::Io(err) => write!(f, "ошибка ввода-вывода: {err}"),
        }
    }
}

impl std::error::Error for RunError {}

/// Запускает `7z` с готовым набором аргументов.
pub fn run_7z(
    exe: &Path,
    args: &[OsString],
    cancelled: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> Result<RunOutcome, RunError> {
    run_7z_inner(exe, args, cancelled, on_progress, false)
}

/// Как [`run_7z`], но сохраняет полный stdout в [`RunOutcome::stdout`].
/// Нужно командам с отчётом (`7z h`); для распаковки/создания вывод слишком
/// велик, чтобы тащить его в память целиком.
pub fn run_7z_captured(
    exe: &Path,
    args: &[OsString],
    cancelled: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> Result<RunOutcome, RunError> {
    run_7z_inner(exe, args, cancelled, on_progress, true)
}

fn run_7z_inner(
    exe: &Path,
    args: &[OsString],
    cancelled: &AtomicBool,
    mut on_progress: impl FnMut(Progress),
    capture: bool,
) -> Result<RunOutcome, RunError> {
    // Отмену могли нажать ещё до запуска: например, пока считали объём
    // каталога в фоне. Не плодим процесс, который сразу придётся убивать.
    if cancelled.load(Ordering::Relaxed) {
        return Ok(cancelled_outcome());
    }

    let mut command = Command::new(exe);
    command.args(args);

    command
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
    let reader = std::thread::spawn(move || match stdout {
        Some(stdout) => read_progress(stdout, sender, capture),
        None => (Vec::new(), String::new(), false),
    });

    let error_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            // Ошибки короткие, поэтому читаем целиком и не заботимся о памяти.
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });

    let mut was_cancelled = false;

    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(progress) => on_progress(progress),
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
    let (diagnostics, stdout_text, no_files) = reader.join().unwrap_or_default();
    let stderr_text = error_reader.join().unwrap_or_default();

    Ok(RunOutcome {
        code: status.code().unwrap_or(-1),
        stderr: stderr_text,
        diagnostics,
        stdout: stdout_text,
        cancelled: was_cancelled,
        no_files,
    })
}

fn cancelled_outcome() -> RunOutcome {
    RunOutcome {
        code: 0,
        stderr: String::new(),
        diagnostics: Vec::new(),
        stdout: String::new(),
        cancelled: true,
        no_files: false,
    }
}

/// Сколько строк с ошибками имеет смысл помнить: в отчёте 7z их бывает
/// столько же, сколько битых файлов, а показать мы всё равно сможем одну.
const MAX_DIAGNOSTICS: usize = 20;

/// Читает stdout 7z и возвращает найденные там строки ошибок.
/// При `capture` заодно собирает полный текст stdout — для отчётов.
fn read_progress(
    mut stdout: impl Read,
    sender: std::sync::mpsc::Sender<Progress>,
    capture: bool,
) -> (Vec<String>, String, bool) {
    let mut chunk = [0u8; 4096];
    let mut token: Vec<u8> = Vec::new();
    let mut last_percent: Option<u8> = None;
    let mut diagnostics: Vec<String> = Vec::new();
    let mut output = String::new();
    let mut no_files = false;

    loop {
        let read = match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };

        for &byte in &chunk[..read] {
            // 7-Zip обновляет строку не через `\r`, а через `\b` (ClearPrev):
            // серия backspace, пробелы, снова backspace, затем новый текст.
            // Без `\b` весь прогресс копился бы до EOF и шкала стояла на нуле.
            if byte == b'\r' || byte == b'\n' || byte == b'\x08' {
                flush_token(
                    &token,
                    &sender,
                    &mut last_percent,
                    &mut diagnostics,
                    &mut no_files,
                );
                if capture && !token.is_empty() {
                    output.push_str(&String::from_utf8_lossy(&token));
                    output.push('\n');
                }
                token.clear();
            } else {
                token.push(byte);
            }
        }
    }

    // Последний токен мог остаться без перевода строки.
    flush_token(
        &token,
        &sender,
        &mut last_percent,
        &mut diagnostics,
        &mut no_files,
    );
    if capture && !token.is_empty() {
        output.push_str(&String::from_utf8_lossy(&token));
        output.push('\n');
    }
    (diagnostics, output, no_files)
}

fn flush_token(
    token: &[u8],
    sender: &std::sync::mpsc::Sender<Progress>,
    last: &mut Option<u8>,
    diagnostics: &mut Vec<String>,
    no_files: &mut bool,
) {
    if token.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(token);
    let update = parse_progress(&text);

    if text.to_ascii_lowercase().contains("no files to process") {
        *no_files = true;
    }

    // Прогресс и имена файлов — не ошибки. Проверяем диагностику только на
    // строках, где не нашлось ни процента, ни имени.
    if update.percent.is_none()
        && update.item.is_none()
        && let Some(line) = diagnostic_line(&text)
        && diagnostics.len() < MAX_DIAGNOSTICS
        && diagnostics.last().map(String::as_str) != Some(line)
    {
        diagnostics.push(line.to_string());
    }

    // Одинаковые проценты подряд не шлём: 7z повторяет их между файлами.
    if let Some(value) = update.percent
        && *last != Some(value)
    {
        *last = Some(value);
        let _ = sender.send(Progress::Percent(value));
    }
    if let Some(item) = update.item {
        let _ = sender.send(Progress::Item(item));
    }
}

/// Разобранная строка прогресса 7-Zip.
#[derive(Debug, Default, PartialEq, Eq)]
struct ProgressUpdate {
    percent: Option<u8>,
    item: Option<String>,
}

/// Разбирает токен 7-Zip: ` 36% 4 + src/file.dat` → процент.
///
/// Имя файла из этой же строки **не** отдаём: 7-Zip с `-bb1` печатает его
/// ещё и отдельной строкой `+ файл`, и если брать оба источника, счётчик
/// файлов удвоится. Имена разбирает [`item_name`].
fn parse_progress(token: &str) -> ProgressUpdate {
    let text = token.trim();
    if text.is_empty() {
        return ProgressUpdate::default();
    }

    // Строка списка файлов (`+ path`), а не прогресс: процент внутри имени
    // файла (`50%.txt`) прогрессом не считается.
    if let Some(item) = item_name(text.trim_start()) {
        return ProgressUpdate {
            percent: None,
            item: Some(item.to_string()),
        };
    }

    let bytes = text.as_bytes();
    let mut search_from = 0;
    while let Some(relative) = text[search_from..].find('%') {
        let percent_at = search_from + relative;
        let mut digits_at = percent_at;
        while digits_at > 0 && bytes[digits_at - 1].is_ascii_digit() {
            digits_at -= 1;
        }
        let digits = &text[digits_at..percent_at];
        let before_ok = digits_at == 0 || bytes[digits_at - 1].is_ascii_whitespace();
        if before_ok
            && !digits.is_empty()
            && digits.len() <= 3
            && let Ok(value) = digits.parse::<u32>()
        {
            return ProgressUpdate {
                percent: Some(value.min(100) as u8),
                item: None,
            };
        }
        search_from = percent_at + 1;
    }

    ProgressUpdate::default()
}

/// Строка вывода 7z, которая объясняет проблему. Имена файлов (`- name`, `T name`)
/// отбрасываем: файл с именем `error.log` — не сообщение об ошибке.
pub fn diagnostic_line(token: &str) -> Option<&str> {
    let line = token.trim();
    if line.is_empty() || item_name(line).is_some() {
        return None;
    }

    let lower = line.to_lowercase();
    const NEEDLES: [&str; 6] = [
        "error",
        "warning",
        "cannot open",
        "can't open",
        "wrong password",
        // 7z спрашивает пароль сам, если его не дали: stdin у нас пуст,
        // и это единственное объяснение кода 255 «Break signaled».
        "enter password",
    ];

    (NEEDLES.iter().any(|needle| lower.contains(needle)) && explains_something(line))
        .then_some(line)
}

/// Несёт ли строка объяснение, а не только имя объекта.
///
/// Перед падением 7-Zip печатает `ERROR: <путь>` — эхо архива, по которому
/// ничего не понять; настоящая причина идёт следующей строкой
/// (`Open ERROR: Cannot open the file as [7z] archive`).
fn explains_something(line: &str) -> bool {
    let rest = ["Open ERROR:", "ERROR:", "ERRORS:", "WARNING:"]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .unwrap_or(line)
        .trim();
    rest.split_whitespace().count() > 1
}

/// Имя файла из строки `+ path` (добавление), `- path` (извлечение) или
/// `T path` (проверка).
///
/// 7z сыплет в stdout служебными строками («Scanning the drive», «Extracting
/// archive»), настоящие имена идут с префиксом. Всё остальное в статус-бар
/// тащить незачем. `+` обязательно: при упаковке 7-Zip пишет именно так.
pub fn item_name(token: &str) -> Option<&str> {
    let rest = token.trim_start();
    let rest = rest
        .strip_prefix("+ ")
        .or_else(|| rest.strip_prefix("- "))
        .or_else(|| rest.strip_prefix("U "))
        // При проверке 7-Zip метит имена буквой `T`: `T a.txt`.
        .or_else(|| rest.strip_prefix("T "))?;
    let name = rest.trim();
    if name.is_empty() { None } else { Some(name) }
}

/// Первая непустая строка — для короткого сообщения об ошибке.
fn first_line(text: &str) -> &str {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
}

/// Почему 7z упал. stderr информативнее, но часть ошибок 7-Zip пишет только
/// в stdout — без этого падение выглядело бы как голый код возврата.
pub fn failure_reason(stderr: &str, diagnostics: &[String]) -> String {
    let line = first_line(stderr);
    if !line.is_empty() {
        return line.to_string();
    }
    diagnostics.first().cloned().unwrap_or_default()
}

/// Разбирает строку вывода: ` 34%` → [`Progress::Percent`], всё прочее — имя файла.
/// Аргументы в виде строк — для проверок; байты путей проверяются отдельно
/// в `tests_hash`.
#[cfg(test)]
fn arg_text(args: Vec<OsString>) -> Vec<String> {
    args.into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_lines_are_recognised() {
        assert_eq!(parse_progress(" 34%").percent, Some(34));
        assert_eq!(parse_progress("  0%").percent, Some(0));
        assert_eq!(parse_progress("100%").percent, Some(100));
        assert_eq!(parse_progress("150%").percent, Some(100));
        // 7-Zip печатает счётчик файлов после процента.
        assert_eq!(parse_progress(" 36% 4").percent, Some(36));
    }

    #[test]
    fn progress_line_does_not_duplicate_the_file_name() {
        // Имя файла уже придёт отдельной строкой `+ file`; брать его ещё и из
        // строки прогресса — значит удвоить счётчик «Файлов» в окне.
        assert_eq!(
            parse_progress(" 36% 4 + src/file_4.dat"),
            ProgressUpdate {
                percent: Some(36),
                item: None,
            }
        );
        assert_eq!(parse_progress(" 72% 7 - src/file_07.dat").percent, Some(72));
        assert_eq!(parse_progress(" 50% 5 T src/file_05.dat").percent, Some(50));
    }

    #[test]
    fn clear_prev_tokens_do_not_confuse_the_parser() {
        // ClearPrev: backspace, пробелы, backspace — всё это пустые токены.
        assert_eq!(parse_progress("        ").percent, None);
        assert_eq!(parse_progress(" 16% 2 + a.bin").percent, Some(16));
        // Процент внутри имени файла не считается прогрессом.
        assert_eq!(
            parse_progress("+ file 50%.txt"),
            ProgressUpdate {
                percent: None,
                item: Some("file 50%.txt".to_string()),
            }
        );
    }

    #[test]
    fn empty_lines_produce_nothing() {
        assert_eq!(parse_progress(""), ProgressUpdate::default());
        assert_eq!(parse_progress("   "), ProgressUpdate::default());
        assert_eq!(parse_progress("abc%"), ProgressUpdate::default());
    }

    #[test]
    fn prefixed_lines_are_file_names() {
        // Упаковка: `+`; извлечение: `-`; проверка: `T`; обновление: `U`.
        assert_eq!(item_name("+ docs/readme.txt"), Some("docs/readme.txt"));
        assert_eq!(item_name("- docs/readme.txt"), Some("docs/readme.txt"));
        assert_eq!(item_name("  - a.bin"), Some("a.bin"));
        assert_eq!(item_name("U a.bin"), Some("a.bin"));
        assert_eq!(item_name("T a.bin"), Some("a.bin"));
        assert_eq!(item_name("T T space.txt"), Some("T space.txt"));
        // Служебные строки 7z отбрасываем.
        assert_eq!(item_name("Scanning the drive for archives:"), None);
        assert_eq!(item_name("Extracting archive: sample.7z"), None);
        assert_eq!(item_name("0M Scan C:\\work\\"), None);
        assert_eq!(item_name("- "), None);
        assert_eq!(item_name("+ "), None);
        assert_eq!(item_name("T "), None);
    }

    #[test]
    fn error_lines_are_picked_out_of_stdout() {
        // При битом заголовке stderr пуст, и без этого сообщение было бы пустым.
        assert_eq!(
            diagnostic_line("Open ERROR: Cannot open the file as [7z] archive"),
            Some("Open ERROR: Cannot open the file as [7z] archive")
        );
        assert_eq!(
            diagnostic_line("ERROR: Data Error in encrypted file. Wrong password? : a.txt"),
            Some("ERROR: Data Error in encrypted file. Wrong password? : a.txt")
        );
        assert_eq!(
            diagnostic_line("WARNING: Some files were skipped"),
            Some("WARNING: Some files were skipped")
        );
        assert_eq!(
            diagnostic_line("Enter password (will not be echoed):"),
            Some("Enter password (will not be echoed):")
        );
    }

    #[test]
    fn bare_object_echo_is_not_an_explanation() {
        // 7z печатает путь архива после `ERROR:` — это не причина падения.
        assert_eq!(diagnostic_line("ERROR: C:\\work\\bad.7z"), None);
        assert_eq!(diagnostic_line("ERRORS:"), None);
    }

    #[test]
    fn file_names_and_progress_are_not_errors() {
        // Файл с «error» в имени — не сообщение об ошибке.
        assert_eq!(diagnostic_line("T error.log"), None);
        assert_eq!(diagnostic_line("- docs/error.txt"), None);
        assert_eq!(diagnostic_line(" 34%"), None);
        assert_eq!(diagnostic_line("Everything is Ok"), None);
        assert_eq!(diagnostic_line(""), None);
    }

    #[test]
    fn clear_prev_backspaces_flush_percent_and_file_while_running() {
        // Так выглядит сырой поток 7z: ClearPrev (`\b`, пробелы, `\b`) перед
        // каждой порцией. Без разбора `\x08` всё это пришло бы одним куском в EOF.
        let raw = b"\x08\x08  0%\x08\x08        \x08\x08 16% 2 + a.bin\n+ a.bin\n\x08\x08        \x08\x08 32% 5 + b.bin\n+ b.bin\n";
        let (sender, receiver) = channel();
        let (diagnostics, _, _) = read_progress(&raw[..], sender, false);
        assert!(diagnostics.is_empty());
        assert_eq!(
            receiver.try_iter().collect::<Vec<_>>(),
            vec![
                Progress::Percent(0),
                Progress::Percent(16),
                Progress::Item("a.bin".to_string()),
                Progress::Percent(32),
                Progress::Item("b.bin".to_string()),
            ]
        );
    }

    #[test]
    fn no_files_to_process_is_not_lost() {
        let (sender, _receiver) = channel();
        let (_, _, no_files) = read_progress(b"No files to process\n".as_slice(), sender, false);
        assert!(no_files);
    }

    #[test]
    fn cancelled_before_spawn_does_not_start_the_process() {
        let cancelled = AtomicBool::new(true);
        let outcome = run_7z(
            Path::new("definitely-not-a-real-7z"),
            &[],
            &cancelled,
            |_| {},
        )
        .expect("отмена — не ошибка запуска");
        assert!(outcome.cancelled);
    }

    #[test]
    fn warning_text_preserves_all_stderr_lines() {
        let outcome = RunOutcome {
            code: 1,
            stderr: "WARNING: Cannot open file\nAccess is denied.\nlocked.txt\n".to_string(),
            diagnostics: Vec::new(),
            stdout: String::new(),
            cancelled: false,
            no_files: false,
        };
        assert_eq!(
            outcome.warning_text(),
            "WARNING: Cannot open file\nAccess is denied.\nlocked.txt"
        );
    }

    #[test]
    fn warning_text_preserves_stdout_diagnostics_without_progress_or_file_names() {
        let stdout =
            " 34%\rT warning.log\n- error.txt\nWARNING: Some files were skipped\nWarnings: 1\n";
        for capture in [false, true] {
            let (sender, _receiver) = channel();
            let (diagnostics, stdout, _) = read_progress(stdout.as_bytes(), sender, capture);
            let outcome = RunOutcome {
                code: 1,
                stderr: String::new(),
                diagnostics,
                stdout,
                cancelled: false,
                no_files: false,
            };
            assert_eq!(
                outcome.warning_text(),
                "WARNING: Some files were skipped\nWarnings: 1"
            );
        }
    }

    #[test]
    fn warning_text_combines_both_streams_without_repeating_diagnostics() {
        let outcome = RunOutcome {
            code: 1,
            stderr: "WARNING: Cannot open file\nAccess is denied.\n".to_string(),
            diagnostics: vec![
                " WARNING: Cannot open file ".to_string(),
                "".to_string(),
                "WARNING: Some files were skipped".to_string(),
                "WARNING: Some files were skipped".to_string(),
            ],
            stdout: String::new(),
            cancelled: false,
            no_files: false,
        };
        assert_eq!(
            outcome.warning_text(),
            "WARNING: Cannot open file\nAccess is denied.\nWARNING: Some files were skipped"
        );
    }

    #[test]
    fn warning_text_is_nonempty_even_without_an_explanation() {
        for (stderr, diagnostics) in [("", vec![]), (" \n\t", vec!["  ".to_string()])] {
            let outcome = RunOutcome {
                code: 1,
                stderr: stderr.to_string(),
                diagnostics,
                stdout: "Scanning the drive\n 100%\n".to_string(),
                cancelled: false,
                no_files: false,
            };
            assert_eq!(
                outcome.warning_text(),
                "7z завершился с предупреждениями (код 1), но не сообщил подробности."
            );
        }
    }

    #[test]
    fn failure_reason_prefers_stderr_then_stdout() {
        assert_eq!(
            failure_reason("ERROR: Wrong password?\nmore", &["ignored".to_string()]),
            "ERROR: Wrong password?"
        );
        assert_eq!(
            failure_reason("", &["ERRORS: Headers Error".to_string()]),
            "ERRORS: Headers Error"
        );
        assert_eq!(failure_reason("  \n", &[]), "");
    }
}

// ── hash ──
// Контрольные суммы и хеширование через `7z h`.
//
// Считает сам 7-Zip; отсюда уходит набор аргументов, обратно приходит отчёт:
// таблица по файлам и строки «ALGO for data: …» по всем данным вместе.
// Прогресс-индикатор (`-bsp1`) намеренно выключен (`-bd`): его `\r`-перерисовки
// склеиваются со строками таблицы и ломают разбор.

/// Алгоритм из подменю «CRC» 7-Zip FM. `All` — пункт «*»: все сразу.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlgorithm {
    Crc32,
    Crc64,
    Xxh64,
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    Sha3_256,
    Blake2sp,
    All,
}

impl HashAlgorithm {
    /// Имя алгоритма, как его понимает 7z (`-scrc…`) и подписывает в отчёте.
    pub fn name(self) -> &'static str {
        match self {
            Self::Crc32 => "CRC32",
            Self::Crc64 => "CRC64",
            Self::Xxh64 => "XXH64",
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
            Self::Sha384 => "SHA384",
            Self::Sha512 => "SHA512",
            Self::Sha3_256 => "SHA3-256",
            Self::Blake2sp => "BLAKE2sp",
            Self::All => "*",
        }
    }

    pub fn flag(self) -> String {
        format!("-scrc{}", self.name())
    }
}

#[derive(Debug, Clone)]
pub struct HashRequest {
    /// Файлы или каталоги; каталог 7z обходит рекурсивно.
    pub paths: Vec<PathBuf>,
    pub algorithm: HashAlgorithm,
}

impl HashRequest {
    pub fn new(algorithm: HashAlgorithm, paths: Vec<PathBuf>) -> Self {
        Self { paths, algorithm }
    }
}

/// Суммы одного файла: колонки в том же порядке, что в заголовке таблицы 7z.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashedFile {
    pub name: String,
    pub size: u64,
    /// Пары (алгоритм, сумма).
    pub hashes: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HashReport {
    pub files: Vec<HashedFile>,
    /// Суммы по всем данным вместе («for data:»). Для одного файла совпадают
    /// с его собственными; для нескольких — CRC конкатенации и т. п.
    pub totals: Vec<(String, String)>,
}

impl HashReport {
    /// Текст для буфера обмена: имя файла и его суммы, затем итог по всем данным.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for file in &self.files {
            out.push_str(&file.name);
            out.push('\n');
            for (algo, hash) in &file.hashes {
                out.push_str(&format!("  {algo}: {hash}\n"));
            }
        }
        if self.files.len() > 1 && !self.totals.is_empty() {
            out.push_str("Все данные\n");
            for (algo, hash) in &self.totals {
                out.push_str(&format!("  {algo}: {hash}\n"));
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct HashSummary {
    pub report: HashReport,
    pub warnings: String,
    pub cancelled: bool,
}

#[derive(Debug)]
pub enum HashError {
    Spawn(std::io::Error),
    Io(std::io::Error),
    Failed {
        code: i32,
        stderr: String,
        diagnostics: Vec<String>,
    },
}

impl std::fmt::Display for HashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "не удалось запустить 7z: {err}"),
            Self::Io(err) => write!(f, "ошибка ввода-вывода: {err}"),
            Self::Failed {
                code,
                stderr,
                diagnostics,
            } => {
                let reason = failure_reason(stderr, diagnostics);
                if reason.is_empty() {
                    write!(f, "7z завершился с кодом {code}")
                } else {
                    write!(f, "7z завершился с кодом {code}: {reason}")
                }
            }
        }
    }
}

impl std::error::Error for HashError {}

/// Аргументы `7z h`. Переключатели до `--`, пути после — иначе имя на дефис
/// 7z примет за ключ. `utf8_console` — есть ли у 7z `-sccUTF-8` (с 21.07):
/// без него имена в отчёте приходят в системной кодировке и ломаются.
pub fn build_args(request: &HashRequest, utf8_console: bool) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("h"),
        OsString::from(request.algorithm.flag()),
        // -bd: без прогресса — его \r-перерисовки ломают таблицу отчёта.
        OsString::from("-bd"),
        OsString::from("-bse1"),
    ];
    if utf8_console {
        args.push("-sccUTF-8".into());
    }
    args.push("--".into());
    args.extend(
        request
            .paths
            .iter()
            .map(|path| path.clone().into_os_string()),
    );
    args
}

/// Считает суммы. Блокирующая: вызывающий запускает её в фоновом потоке.
pub fn hash_files(
    exe: &Path,
    request: &HashRequest,
    utf8_console: bool,
    cancelled: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> Result<HashSummary, HashError> {
    let args = build_args(request, utf8_console);
    let outcome = run_7z_captured(exe, &args, cancelled, on_progress).map_err(|err| match err {
        RunError::Spawn(err) => HashError::Spawn(err),
        RunError::Io(err) => HashError::Io(err),
    })?;

    if outcome.cancelled {
        return Ok(HashSummary {
            report: HashReport::default(),
            warnings: outcome.stderr,
            cancelled: true,
        });
    }

    match outcome.code {
        // 1 — часть файлов не прочиталась; отчёт о прочитанных всё равно есть.
        0 | 1 => Ok(HashSummary {
            report: parse_report(&outcome.stdout),
            warnings: if outcome.code == 1 {
                outcome.warning_text()
            } else {
                String::new()
            },
            cancelled: false,
        }),
        code => Err(HashError::Failed {
            code,
            stderr: outcome.stderr,
            diagnostics: outcome.diagnostics,
        }),
    }
}

/// Разбирает отчёт `7z h`: заголовок таблицы даёт порядок алгоритмов, строки
/// под ним — суммы файлов, строки «for data:» — итог по всем данным.
pub fn parse_report(stdout: &str) -> HashReport {
    let mut report = HashReport::default();
    let mut columns: Vec<String> = Vec::new();
    let mut in_table = false;

    for line in stdout.lines() {
        let trimmed = line.trim();
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();

        // Заголовок: имена алгоритмов, затем «Size  Name». Проверяем имена по
        // списку известных: файл с именем «Name» не должен стать заголовком.
        if tokens.len() > 2
            && tokens[tokens.len() - 2] == "Size"
            && tokens[tokens.len() - 1] == "Name"
            && tokens[..tokens.len() - 2].iter().all(|t| is_algorithm(t))
        {
            columns = tokens[..tokens.len() - 2]
                .iter()
                .map(|t| t.to_string())
                .collect();
            in_table = true;
            continue;
        }

        if in_table {
            if trimmed.is_empty() {
                in_table = false;
                continue;
            }
            if trimmed.starts_with('-') || tokens.len() < columns.len() + 1 {
                continue;
            }
            let Ok(size) = tokens[columns.len()].parse::<u64>() else {
                continue;
            };
            // Итоговая строка таблицы (сумма по всем данным) идёт без имени.
            let name = remainder_after(trimmed, columns.len() + 1);
            if name.is_empty() {
                continue;
            }
            report.files.push(HashedFile {
                name: name.to_string(),
                size,
                hashes: columns
                    .iter()
                    .zip(&tokens)
                    .map(|(algo, value)| (algo.clone(), value.to_string()))
                    .collect(),
            });
            continue;
        }

        // «CRC32  for data:  …» — итог. «for data and names:» не берём:
        // это сумма вместе с именами, в подменю её нет.
        if let Some((algo, value)) = trimmed.split_once("for data:") {
            report
                .totals
                .push((algo.trim().to_string(), value.trim().to_string()));
        }
    }

    report
}

fn is_algorithm(token: &str) -> bool {
    matches!(
        token,
        "CRC32"
            | "CRC64"
            | "XXH64"
            | "MD5"
            | "SHA1"
            | "SHA256"
            | "SHA384"
            | "SHA512"
            | "SHA3-256"
            | "BLAKE2sp"
    )
}

/// Остаток строки после `count` первых токенов — имя файла с пробелами внутри.
fn remainder_after(line: &str, count: usize) -> &str {
    let mut rest = line;
    for _ in 0..count {
        rest = rest.trim_start();
        match rest.find(char::is_whitespace) {
            Some(pos) => rest = &rest[pos..],
            None => return "",
        }
    }
    rest.trim_start()
}

#[cfg(test)]
mod tests_hash {
    use super::*;

    #[test]
    fn args_have_command_flag_and_paths_after_separator() {
        let request = HashRequest::new(
            HashAlgorithm::Sha256,
            vec![PathBuf::from("-dash.bin"), PathBuf::from("dir")],
        );
        let args = arg_text(build_args(&request, true));

        assert_eq!(args[0], "h");
        assert!(args.contains(&"-scrcSHA256".to_string()));
        assert!(args.contains(&"-bd".to_string()));
        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        assert_eq!(args[separator + 1], "-dash.bin");
        assert_eq!(args[separator + 2], "dir");
        for arg in &args[..separator] {
            assert!(arg.starts_with('-') || arg == "h");
        }
    }

    #[test]
    fn all_flag_is_star() {
        assert_eq!(HashAlgorithm::All.flag(), "-scrc*");
    }

    #[test]
    fn utf8_console_flag_follows_version_gate() {
        let request = HashRequest::new(HashAlgorithm::Crc32, vec![PathBuf::from("a.txt")]);
        let fresh = arg_text(build_args(&request, true));
        assert!(fresh.contains(&"-sccUTF-8".to_string()));
        let old = arg_text(build_args(&request, false));
        assert!(!old.contains(&"-sccUTF-8".to_string()));
        // Флаг — переключатель: строго до `--`.
        let separator = fresh.iter().position(|arg| arg == "--").unwrap();
        assert!(fresh[..separator].contains(&"-sccUTF-8".to_string()));
    }

    const SINGLE: &str = "\
7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06

Scanning
1 file, 10 bytes (1 KiB)

SHA256                                                                    Size  Name
---------------------------------------------------------------- -------------  ------------
fd639c4f698a01e97e017cf701b32785c779872121290dd61836b302b2eb618b            10  target\\hashtest.txt
---------------------------------------------------------------- -------------  ------------
fd639c4f698a01e97e017cf701b32785c779872121290dd61836b302b2eb618b            10

Size: 10

SHA256 for data:              fd639c4f698a01e97e017cf701b32785c779872121290dd61836b302b2eb618b

Everything is Ok
";

    #[test]
    fn parses_single_algorithm_report() {
        let report = parse_report(SINGLE);
        assert_eq!(report.files.len(), 1);
        let file = &report.files[0];
        assert_eq!(file.name, "target\\hashtest.txt");
        assert_eq!(file.size, 10);
        assert_eq!(
            file.hashes,
            vec![(
                "SHA256".to_string(),
                "fd639c4f698a01e97e017cf701b32785c779872121290dd61836b302b2eb618b".to_string()
            )]
        );
        assert_eq!(report.totals.len(), 1);
        assert_eq!(report.totals[0].0, "SHA256");
    }

    const MULTI: &str = "\
CRC32    CRC64            SHA256                                                           Size  Name
-------- ---------------- ---------------------------------------------------------------- -------------  ------------
0A13EA09 04AA1BC2658EBB6F fd639c4f698a01e97e017cf701b32785c779872121290dd61836b302b2eb618b            10  my file.txt
F007732D 0000000000000000 0000000000000000000000000000000000000000000000000000000000000000             3  dir\\a.txt
-------- ---------------- ---------------------------------------------------------------- -------------  ------------
3A812C43 0000000000000000 0000000000000000000000000000000000000000000000000000000000000000            13

Size: 13

CRC32  for data:              3A812C43-00000001
CRC32  for data and names:    41BECA72-00000002
CRC64  for data:              04AA1BC2658EBB6F

Everything is Ok
";

    #[test]
    fn parses_columns_names_with_spaces_and_totals() {
        let report = parse_report(MULTI);
        assert_eq!(report.files.len(), 2);
        assert_eq!(report.files[0].name, "my file.txt");
        assert_eq!(report.files[0].hashes.len(), 3);
        assert_eq!(
            report.files[0].hashes[0],
            ("CRC32".to_string(), "0A13EA09".to_string())
        );
        assert_eq!(report.files[0].hashes[1].0, "CRC64");
        assert_eq!(report.files[1].name, "dir\\a.txt");
        assert_eq!(report.files[1].size, 3);
        // «for data and names» не попадает в итог.
        assert_eq!(report.totals.len(), 2);
        assert_eq!(
            report.totals[0],
            ("CRC32".to_string(), "3A812C43-00000001".to_string())
        );
        assert_eq!(report.totals[1].0, "CRC64");
    }

    #[test]
    fn file_named_size_name_is_not_a_header() {
        // Строка файла «Size Name» заканчивается как заголовок, но имена
        // алгоритмов в ней не настоящие — это данные, а не новый заголовок.
        let report = parse_report(
            "CRC32    Size  Name\n-------- -------------  ------------\n0A13EA09            10  Size Name\n",
        );
        assert_eq!(report.files.len(), 1);
        assert_eq!(report.files[0].name, "Size Name");
    }

    #[test]
    fn empty_output_gives_empty_report() {
        let report = parse_report("");
        assert!(report.files.is_empty());
        assert!(report.totals.is_empty());
    }

    #[test]
    fn to_text_lists_files_then_totals() {
        let report = parse_report(MULTI);
        let text = report.to_text();
        assert!(text.starts_with("my file.txt\n  CRC32: 0A13EA09\n"));
        assert!(text.contains("Все данные\n  CRC32: 3A812C43-00000001\n"));
    }
}
