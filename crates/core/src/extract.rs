//! Распаковка через `7z x` с прогрессом и отменой.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::run::{Progress, RunError, failure_reason, run_7z, run_7z_captured};

/// Что делать с уже существующими файлами. Интерактивный вопрос «перезаписать?»
/// в CLI-движке невозможен, поэтому режим выбирает вызывающий.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    All,
    Skip,
    Rename,
}

impl Overwrite {
    fn flag(self) -> &'static str {
        match self {
            Self::All => "-aoa",
            Self::Skip => "-aos",
            Self::Rename => "-aou",
        }
    }
}

/// Сохранять ли структуру каталогов архива. `7z x` — с путями, `7z e` — без.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMode {
    Full,
    Flat,
}

impl PathMode {
    fn command(self) -> &'static str {
        match self {
            Self::Full => "x",
            Self::Flat => "e",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExtractRequest {
    pub archive: PathBuf,
    pub destination: PathBuf,
    /// Пусто — распаковать всё; иначе маски/имена внутри архива.
    pub entries: Vec<String>,
    pub password: Option<String>,
    pub overwrite: Overwrite,
    pub path_mode: PathMode,
}

impl ExtractRequest {
    pub fn new(archive: impl Into<PathBuf>, destination: impl Into<PathBuf>) -> Self {
        Self {
            archive: archive.into(),
            destination: destination.into(),
            entries: Vec::new(),
            password: None,
            overwrite: Overwrite::All,
            path_mode: PathMode::Full,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExtractSummary {
    /// Код возврата 7z: 0 — успех, 1 — успех с предупреждениями.
    pub code: i32,
    pub warnings: String,
    pub cancelled: bool,
}

#[derive(Debug)]
pub enum ExtractError {
    Spawn(std::io::Error),
    Io(std::io::Error),
    Failed {
        code: i32,
        stderr: String,
        diagnostics: Vec<String>,
    },
}

impl std::fmt::Display for ExtractError {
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

impl std::error::Error for ExtractError {}

/// Аргументы `7z x` для запроса. Вынесено отдельно, чтобы проверять тестами.
///
/// Порядок важен: сначала все переключатели, затем `--`, и только после него пути.
/// Без `--` архив с именем на дефис (`-dash.7z`) воспринимается как переключатель,
/// и 7z падает с «Command Line Error» (код 7).
/// `utf8_console` — есть ли у 7z `-sccUTF-8` (с 21.07).
pub fn build_args(request: &ExtractRequest, utf8_console: bool) -> Vec<OsString> {
    // `-o` и путь — один аргумент. Собираем через OsString, иначе не-UTF-8
    // путь на Unix потерялся бы ещё до `Command::arg`.
    let mut output = OsString::from("-o");
    output.push(&request.destination);

    let mut args = vec![
        OsString::from(request.path_mode.command()),
        output,
        // -y: на все вопросы «да»; -bsp1: прогресс в stdout (7z сам делает
        // fflush); -bb1: имена файлов; -bse1: ошибки в stdout.
        OsString::from("-y"),
        OsString::from("-bsp1"),
        OsString::from("-bb1"),
        OsString::from("-bse1"),
        OsString::from(request.overwrite.flag()),
    ];

    if let Some(password) = &request.password {
        // Пароль в аргументах виден в списке процессов; stdin 7z не читает.
        // Риск принят осознанно — см. doc/gotchas.md.
        args.push(format!("-p{password}").into());
    }
    if utf8_console {
        args.push("-sccUTF-8".into());
    }

    // Конец переключателей: дальше только имена.
    args.push("--".into());
    args.push(request.archive.clone().into_os_string());
    args.extend(request.entries.iter().cloned().map(OsString::from));
    args
}

/// Распаковывает архив. Блокирующая: вызывающий запускает её в фоновом потоке.
pub fn extract(
    exe: &Path,
    request: &ExtractRequest,
    utf8_console: bool,
    cancelled: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> Result<ExtractSummary, ExtractError> {
    let args = build_args(request, utf8_console);
    let outcome = run_7z(exe, &args, cancelled, on_progress).map_err(|err| match err {
        RunError::Spawn(err) => ExtractError::Spawn(err),
        RunError::Io(err) => ExtractError::Io(err),
    })?;

    if outcome.cancelled {
        return Ok(ExtractSummary {
            code: outcome.code,
            warnings: outcome.stderr,
            cancelled: true,
        });
    }

    match outcome.code {
        0 => {
            let warnings = if outcome.no_files && !request.entries.is_empty() {
                "Выбранные записи не найдены: 7z не распаковал ни одного файла.".to_string()
            } else {
                String::new()
            };
            Ok(ExtractSummary {
                code: 0,
                warnings,
                cancelled: false,
            })
        }
        // 1 — «завершено с предупреждениями»: часть файлов не распакована,
        // но это не повод считать операцию проваленной.
        1 => {
            let mut warnings = outcome.warning_text();
            if outcome.no_files && !request.entries.is_empty() {
                warnings
                    .push_str("\nВыбранные записи не найдены: 7z не распаковал ни одного файла.");
            }
            Ok(ExtractSummary {
                code: 1,
                warnings,
                cancelled: false,
            })
        }
        code => Err(ExtractError::Failed {
            code,
            stderr: outcome.stderr,
            diagnostics: outcome.diagnostics,
        }),
    }
}

/// Аргументы в виде строк — для проверок. Сами пути в тестах ASCII, поэтому
/// lossy-преобразование ничего не скрывает; байты отдельно проверяет
/// `non_utf8_paths_keep_their_bytes`.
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
    fn args_contain_destination_and_flags() {
        let mut request = ExtractRequest::new("a.7z", "out dir");
        request.overwrite = Overwrite::Skip;
        let args = arg_text(build_args(&request, true));

        assert_eq!(args[0], "x");
        assert!(args.contains(&"-oout dir".to_string()));
        assert!(args.contains(&"-aos".to_string()));
        assert!(args.contains(&"-bsp1".to_string()));

        // Всё после `--` — имена: сначала архив, потом шаблоны.
        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        assert_eq!(args[separator + 1], "a.7z");
        assert_eq!(args.len(), separator + 2, "без шаблонов после архива пусто");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_keep_their_bytes() {
        use std::os::unix::ffi::OsStrExt as _;

        let archive = PathBuf::from(std::ffi::OsStr::from_bytes(b"a-\xff.7z"));
        let destination = PathBuf::from(std::ffi::OsStr::from_bytes(b"out-\xff"));
        let request = ExtractRequest::new(archive, destination);
        let args = build_args(&request, false);

        assert!(
            args.iter()
                .any(|arg| arg.as_os_str().as_bytes() == b"-oout-\xff"),
            "{args:?}"
        );
        assert!(
            args.iter()
                .any(|arg| arg.as_os_str().as_bytes() == b"a-\xff.7z"),
            "{args:?}"
        );
    }

    #[test]
    fn flat_mode_uses_e_command_and_keeps_switches_before_double_dash() {
        let mut request = ExtractRequest::new("a.7z", "out");
        request.path_mode = PathMode::Flat;
        request.password = Some("pw".to_string());
        request.entries = vec!["docs/readme.txt".to_string()];
        let args = arg_text(build_args(&request, true));

        assert_eq!(args[0], "e");
        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        assert!(args.contains(&"-ppw".to_string()));
        assert_eq!(args[separator + 1], "a.7z");
        assert_eq!(args[separator + 2], "docs/readme.txt");
    }

    #[test]
    fn password_and_entries_are_appended() {
        let mut request = ExtractRequest::new("a.7z", "out");
        request.password = Some("секрет".to_string());
        request.entries = vec!["docs/readme.txt".to_string()];
        let args = arg_text(build_args(&request, true));

        assert!(args.contains(&"-pсекрет".to_string()));
        assert_eq!(args.last().unwrap(), "docs/readme.txt");
    }

    #[test]
    fn utf8_console_flag_follows_version_gate() {
        let request = ExtractRequest::new("a.7z", "out");
        let fresh = arg_text(build_args(&request, true));
        assert!(fresh.contains(&"-sccUTF-8".to_string()));
        let old = arg_text(build_args(&request, false));
        assert!(!old.contains(&"-sccUTF-8".to_string()));
        let separator = fresh.iter().position(|arg| arg == "--").unwrap();
        assert!(fresh[..separator].contains(&"-sccUTF-8".to_string()));
    }

    #[test]
    fn switches_come_before_double_dash() {
        let mut request = ExtractRequest::new("-dash.7z", "out");
        request.password = Some("pw".to_string());
        let args = arg_text(build_args(&request, true));

        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        // Все переключатели — строго до `--`, иначе 7z примет их за имена.
        for arg in &args[..separator] {
            assert!(
                arg.starts_with('-') || arg == "x",
                "переключатель до --: {arg}"
            );
        }
        assert_eq!(args[separator + 1], "-dash.7z");
    }
}

// ── test ──
// Проверка целостности архива через `7z t`.
//
// 7-Zip пересчитывает CRC всех файлов и сам сообщает о повреждённых данных;
// своего разбора формата у нас нет, поэтому проверка целиком на его стороне.
//
// Пароль нужен архиву с зашифрованным содержимым: без `-p` 7z пытается читать
// его со stdin, а у нас там `nul` — получается «Wrong password?» и код 2.
// Поэтому вызывающий узнаёт о шифровании заранее из [`crate::Listing::encrypted`]
// и спрашивает пароль до запуска, как это делает 7-Zip File Manager.

#[derive(Debug, Clone)]
pub struct TestRequest {
    pub archive: PathBuf,
    /// Пусто — проверить весь архив; иначе только перечисленные элементы.
    pub entries: Vec<String>,
    pub password: Option<String>,
}

impl TestRequest {
    pub fn new(archive: impl Into<PathBuf>) -> Self {
        Self {
            archive: archive.into(),
            entries: Vec::new(),
            password: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TestSummary {
    /// Код возврата 7z: 0 — всё цело, 1 — цело, но с замечаниями.
    pub code: i32,
    pub warnings: String,
    pub cancelled: bool,
    /// Итоги из хвоста вывода (`Folders: … Files: … Size: … Compressed: …`).
    pub stats: TestStats,
}

/// Счётчики из хвоста вывода `7z t`. `None` — 7z их не напечатал (формат
/// архива может не отдавать сводку), поэтому в окне такие строки пропускаем.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TestStats {
    pub folders: Option<u64>,
    pub files: Option<u64>,
    /// Несжатый объём данных.
    pub size: Option<u64>,
    /// Сжатый объём (физический размер архива).
    pub compressed: Option<u64>,
}

/// Разбирает сводку из stdout `7z t`.
///
/// Нужны только строки вида `Files: 827`: `Physical Size = …` и
/// `Headers Size = …` идут с `=`, а имена файлов при `-bb1` — с префиксом `T`,
/// поэтому ни те ни другие под счётчики не попадают.
pub fn parse_stats(stdout: &str) -> TestStats {
    let mut stats = TestStats::default();
    for line in stdout.lines() {
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let Ok(value) = value.trim().parse::<u64>() else {
            continue;
        };
        match key.trim() {
            "Folders" => stats.folders = Some(value),
            "Files" => stats.files = Some(value),
            "Size" => stats.size = Some(value),
            "Compressed" => stats.compressed = Some(value),
            _ => {}
        }
    }
    stats
}

#[derive(Debug)]
pub enum TestError {
    Spawn(std::io::Error),
    Io(std::io::Error),
    /// Код 2 — повреждённые данные или заголовок. Это результат проверки,
    /// а не сбой программы, поэтому рядом с кодом едет текст от 7z.
    Failed {
        code: i32,
        stderr: String,
        diagnostics: Vec<String>,
    },
}

impl std::fmt::Display for TestError {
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

impl std::error::Error for TestError {}

/// Аргументы `7z t`.
///
/// Переключатели строго до `--`, пути после: без этого архив с именем на дефис
/// (`-dash.7z`) 7z принимает за переключатель и падает с «Command Line Error».
/// `utf8_console` — есть ли у 7z `-sccUTF-8` (с 21.07).
pub fn build_test_args(request: &TestRequest, utf8_console: bool) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("t"),
        // -y: на все вопросы «да»; -bsp1: прогресс в stdout; -bb1: имена
        // файлов; -bse1: ошибки и предупреждения в stdout.
        OsString::from("-y"),
        OsString::from("-bsp1"),
        OsString::from("-bb1"),
        OsString::from("-bse1"),
    ];

    if let Some(password) = &request.password {
        // Пароль в аргументах виден в списке процессов; stdin 7z не читает.
        // Риск принят осознанно — см. doc/gotchas.md.
        args.push(format!("-p{password}").into());
    }
    if utf8_console {
        args.push("-sccUTF-8".into());
    }

    args.push("--".into());
    args.push(request.archive.clone().into_os_string());
    args.extend(request.entries.iter().cloned().map(OsString::from));
    args
}

/// Проверяет архив. Блокирующая: вызывающий запускает её в фоновом потоке.
pub fn test_archive(
    exe: &Path,
    request: &TestRequest,
    utf8_console: bool,
    cancelled: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> Result<TestSummary, TestError> {
    let args = build_test_args(request, utf8_console);
    let outcome = run_7z_captured(exe, &args, cancelled, on_progress).map_err(|err| match err {
        RunError::Spawn(err) => TestError::Spawn(err),
        RunError::Io(err) => TestError::Io(err),
    })?;

    if outcome.cancelled {
        return Ok(TestSummary {
            code: outcome.code,
            warnings: outcome.stderr,
            cancelled: true,
            stats: TestStats::default(),
        });
    }

    let mut warnings = match outcome.code {
        0 => String::new(),
        // 1 — «завершено с предупреждениями»: проверка прошла, но не для всего.
        1 => outcome.warning_text(),
        code => {
            return Err(TestError::Failed {
                code,
                stderr: outcome.stderr,
                diagnostics: outcome.diagnostics,
            });
        }
    };
    // Код 0 с «No files to process» — это не «архив цел», а «проверять было
    // нечего». При пустом фильтре так выглядит пустой архив, и это нормально.
    if outcome.no_files && !request.entries.is_empty() {
        if !warnings.is_empty() {
            warnings.push('\n');
        }
        warnings.push_str("Ни одна из выбранных записей не проверена: 7z не нашёл их в архиве.");
    }

    Ok(TestSummary {
        code: outcome.code,
        warnings,
        cancelled: false,
        stats: parse_stats(&outcome.stdout),
    })
}

#[cfg(test)]
mod tests_test {
    use super::*;

    #[test]
    fn args_start_with_test_command_and_end_with_archive() {
        let request = TestRequest::new("sample.7z");
        let args = arg_text(build_test_args(&request, true));

        assert_eq!(args[0], "t");
        assert!(args.contains(&"-bsp1".to_string()));
        assert!(args.contains(&"-bb1".to_string()));

        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        assert_eq!(args[separator + 1], "sample.7z");
        assert_eq!(
            args.len(),
            separator + 2,
            "без выделения после архива пусто"
        );
    }

    #[test]
    fn password_and_entries_are_appended() {
        let mut request = TestRequest::new("a.7z");
        request.password = Some("секрет".to_string());
        request.entries = vec!["docs/readme.txt".to_string()];

        let args = arg_text(build_test_args(&request, true));
        assert!(args.contains(&"-pсекрет".to_string()));
        assert_eq!(args.last().unwrap(), "docs/readme.txt");
    }

    #[test]
    fn dash_named_archive_is_protected_by_double_dash() {
        let request = TestRequest::new("-dash.7z");
        let args = arg_text(build_test_args(&request, true));

        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        // Всё до `--` — переключатели (или сама команда), иначе 7z примет
        // имя архива за ключ.
        for arg in &args[..separator] {
            assert!(
                arg.starts_with('-') || arg == "t",
                "переключатель до --: {arg}"
            );
        }
        assert_eq!(args[separator + 1], "-dash.7z");
    }

    #[test]
    fn utf8_console_flag_follows_version_gate() {
        let request = TestRequest::new("a.7z");
        let fresh = arg_text(build_test_args(&request, true));
        assert!(fresh.contains(&"-sccUTF-8".to_string()));
        let old = arg_text(build_test_args(&request, false));
        assert!(!old.contains(&"-sccUTF-8".to_string()));
        let separator = fresh.iter().position(|arg| arg == "--").unwrap();
        assert!(fresh[..separator].contains(&"-sccUTF-8".to_string()));
    }

    #[test]
    fn failure_message_explains_stdout_only_errors() {
        // Битый заголовок: stderr пуст, всё объяснение в stdout.
        let error = TestError::Failed {
            code: 2,
            stderr: String::new(),
            diagnostics: vec!["ERRORS: Headers Error".to_string()],
        };
        assert_eq!(
            error.to_string(),
            "7z завершился с кодом 2: ERRORS: Headers Error"
        );
    }

    /// Настоящий хвост `7z t` (vox.7z, 7-Zip 26.06).
    const REAL_OUTPUT: &str = "Scanning the drive for archives:
1 file, 45186209 bytes (44 MiB)

Testing archive: vox.7z
--
Path = vox.7z
Type = 7z
Physical Size = 45186209
Headers Size = 2254
Method = LZMA2:24
Solid = +
Blocks = 1

Everything is Ok

Folders: 142
Files: 827
Size:       64812481
Compressed: 45186209
";

    #[test]
    fn parses_summary_counters() {
        assert_eq!(
            parse_stats(REAL_OUTPUT),
            TestStats {
                folders: Some(142),
                files: Some(827),
                size: Some(64812481),
                compressed: Some(45186209),
            }
        );
    }

    #[test]
    fn headers_and_file_names_are_not_counters() {
        // `Physical Size = …` — с `=`, `T Files: …` — имя файла, `LZMA2:24` — метод.
        let output = "Physical Size = 123\nHeaders Size = 45\nT Files: 999\nMethod = LZMA2:24\n";
        assert_eq!(parse_stats(output), TestStats::default());
    }

    #[test]
    fn missing_summary_stays_none() {
        assert_eq!(parse_stats("Everything is Ok\n"), TestStats::default());
        assert_eq!(parse_stats(""), TestStats::default());
    }
}

// ── rename ──
// Переименование/перемещение записей внутри архива через `7z rn`.
//
// Нужно для добавления файлов в подпапку открытого архива: `7z a` кладёт
// источник в корень, а `rn` переносит уже добавленную запись в нужный путь.

#[derive(Debug, Clone)]
pub struct RenameSummary {
    pub code: i32,
    pub warnings: String,
    pub cancelled: bool,
}

#[derive(Debug)]
pub enum RenameError {
    Spawn(std::io::Error),
    Io(std::io::Error),
    Failed {
        code: i32,
        stderr: String,
        diagnostics: Vec<String>,
    },
}

impl std::fmt::Display for RenameError {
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

impl std::error::Error for RenameError {}

/// Аргументы `7z rn`: пары «старое имя, новое имя» после `--`.
pub fn build_rename_args(
    archive: &Path,
    pairs: &[(String, String)],
    utf8_console: bool,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("rn"),
        OsString::from("-y"),
        OsString::from("-bse1"),
    ];
    if utf8_console {
        args.push("-sccUTF-8".into());
    }
    args.push("--".into());
    args.push(archive.to_path_buf().into_os_string());
    for (old, new) in pairs {
        args.push(old.clone().into());
        args.push(new.clone().into());
    }
    args
}

/// Переносит записи внутри архива. Блокирующая: вызывающий запускает её в фоне.
pub fn rename_entries(
    exe: &Path,
    archive: &Path,
    pairs: &[(String, String)],
    utf8_console: bool,
    cancelled: &AtomicBool,
) -> Result<RenameSummary, RenameError> {
    if pairs.is_empty() {
        return Ok(RenameSummary {
            code: 0,
            warnings: String::new(),
            cancelled: false,
        });
    }
    let args = build_rename_args(archive, pairs, utf8_console);
    let outcome =
        run_7z_captured(exe, &args, cancelled, |_event: Progress| {}).map_err(|err| match err {
            RunError::Spawn(err) => RenameError::Spawn(err),
            RunError::Io(err) => RenameError::Io(err),
        })?;

    if outcome.cancelled {
        return Ok(RenameSummary {
            code: outcome.code,
            warnings: outcome.stderr,
            cancelled: true,
        });
    }

    match outcome.code {
        0 => Ok(RenameSummary {
            code: 0,
            warnings: String::new(),
            cancelled: false,
        }),
        1 => Ok(RenameSummary {
            code: 1,
            warnings: outcome.warning_text(),
            cancelled: false,
        }),
        code => Err(RenameError::Failed {
            code,
            stderr: outcome.stderr,
            diagnostics: outcome.diagnostics,
        }),
    }
}

/// Имена, под которыми `7z a` положил корневые источники, и куда их сдвинуть.
///
/// 7z сохраняет файл/каталог под его собственным именем; префикс — текущая
/// папка внутри архива (`docs/`). Одинаковые имена отбрасываем: `rn` не умеет
/// различать две записи с одним старым именем.
pub fn move_pairs(sources: &[PathBuf], prefix: &str) -> (Vec<(String, String)>, Vec<String>) {
    let mut pairs = Vec::new();
    let mut problems = Vec::new();
    let prefix = prefix.trim_matches('/');
    let prefix = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };
    for source in sources {
        let Some(name) = source.file_name() else {
            problems.push(format!("у «{}» нет имени", source.display()));
            continue;
        };
        let name = name.to_string_lossy().into_owned();
        if pairs.iter().any(|(old, _)| old == &name) {
            problems.push(format!("несколько источников с именем «{name}»"));
            continue;
        }
        pairs.push((name.clone(), format!("{prefix}{name}")));
    }
    (pairs, problems)
}

#[cfg(test)]
mod tests_rename {
    use super::{arg_text, build_rename_args, move_pairs, rename_entries};
    use crate::create::{CreateRequest, create};
    use crate::list::list_archive;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;

    fn test_tool() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let profile = exe.parent()?.parent()?;
        let name = if cfg!(windows) { "7z.exe" } else { "7zz" };
        let path = profile.join(name);
        path.is_file().then_some(path)
    }

    #[test]
    fn args_put_pairs_after_double_dash() {
        let pairs = vec![("a.txt".to_string(), "docs/a.txt".to_string())];
        let args = arg_text(build_rename_args(Path::new("out.7z"), &pairs, true));
        assert_eq!(args[0], "rn");
        let separator = args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(args[separator + 1], "out.7z");
        assert_eq!(args[separator + 2], "a.txt");
        assert_eq!(args[separator + 3], "docs/a.txt");
    }

    #[test]
    fn move_pairs_prefixes_names_and_reports_duplicates() {
        let sources = vec![
            PathBuf::from("work").join("a.txt"),
            PathBuf::from("work").join("dir"),
            PathBuf::from("other").join("a.txt"),
        ];
        let (pairs, problems) = move_pairs(&sources, "docs/");
        assert_eq!(
            pairs,
            vec![
                ("a.txt".to_string(), "docs/a.txt".to_string()),
                ("dir".to_string(), "docs/dir".to_string()),
            ]
        );
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("a.txt"));
    }

    #[test]
    fn empty_prefix_keeps_root_names() {
        let sources = vec![PathBuf::from("work").join("a.txt")];
        let (pairs, problems) = move_pairs(&sources, "");
        assert_eq!(pairs, vec![("a.txt".to_string(), "a.txt".to_string())]);
        assert!(problems.is_empty());
    }

    #[test]
    fn renames_entry_into_subfolder() {
        let Some(exe) = test_tool() else {
            eprintln!("7z рядом с профилем не найден — тест rn пропущен");
            return;
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("archiver-rn-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("a.txt");
        std::fs::write(&source, b"hello").unwrap();
        let archive = dir.join("out.7z");
        let request = CreateRequest::new(&archive, vec![source]);
        let cancelled = AtomicBool::new(false);
        create(&exe, &request, true, &cancelled, |_| {}).unwrap();

        rename_entries(
            &exe,
            &archive,
            &[("a.txt".to_string(), "docs/a.txt".to_string())],
            true,
            &cancelled,
        )
        .unwrap();

        let listing = list_archive(&exe, &archive).unwrap();
        assert!(
            listing
                .entries
                .iter()
                .any(|entry| entry.name == "docs/a.txt"),
            "запись должна переехать в подпапку: {:?}",
            listing.entries
        );
        assert!(
            !listing.entries.iter().any(|entry| entry.name == "a.txt"),
            "в корне записи остаться не должно: {:?}",
            listing.entries
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
