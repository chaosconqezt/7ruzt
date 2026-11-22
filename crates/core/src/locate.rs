//! Поиск рабочего бинарника 7-Zip.
//!
//! 7-Zip лежит **рядом с исполняемым файлом программы** — туда его кладёт
//! `build.rs` при сборке. `PATH` и переменные окружения не опрашиваются:
//! иначе на машине разработчика легко подхватить чужой или старый 7-Zip.

use std::{
    collections::HashMap,
    env, fmt, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

/// Не блочные замечания к найденному 7-Zip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// Версия ниже рекомендуемой. Работать можно, но возможны глюки.
    Outdated {
        found: Version,
        recommended: Version,
        /// Есть ли `-sccUTF-8`. Если нет — имена файлов читаем в системной кодировке.
        utf8_console: bool,
    },
}

impl Warning {
    pub fn message(&self) -> String {
        match self {
            Self::Outdated {
                found,
                recommended,
                utf8_console,
            } => {
                let mut text = format!(
                    "7-Zip {found} устарела: рекомендуется {recommended} или новее, возможны глюки."
                );
                if !utf8_console {
                    text.push_str(
                        " В этой версии нет `-sccUTF-8` — имена файлов будут читаться в системной кодировке.",
                    );
                }
                text
            }
        }
    }
}

/// Найденный и проверенный 7-Zip.
#[derive(Debug, Clone)]
pub struct ResolvedTool {
    pub info: ToolInfo,
    pub warnings: Vec<Warning>,
}

#[derive(Debug)]
pub enum LocateError {
    NotFound { tried: Vec<PathBuf> },
    NotUsable(Vec<String>),
}

impl std::fmt::Display for LocateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { .. } => write!(
                f,
                "7-Zip не найден: положи `{}` рядом с программой",
                binary_name()
            ),
            Self::NotUsable(failures) => {
                write!(f, "7-Zip найден, но не запускается:")?;
                for failure in failures {
                    write!(f, "\n  {failure}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for LocateError {}

/// Ищет `7z.exe`/`7zz` рядом с программой.
#[derive(Debug, Clone)]
pub struct Locator {
    exe_dir: PathBuf,
}

impl Locator {
    /// Ищет относительно папки текущего процесса — рабочий вариант для приложения.
    pub fn for_current_exe() -> std::io::Result<Self> {
        let exe = env::current_exe()?;
        let exe_dir = exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(Self::with_exe_dir(exe_dir))
    }

    /// Фиксированная папка (тесты, headless-режимы, `--exe-dir`).
    pub fn with_exe_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            exe_dir: dir.into(),
        }
    }

    /// Все кандидаты: имена бинарника для текущей платформы, по порядку.
    pub fn candidate_paths(&self) -> Vec<PathBuf> {
        binary_names()
            .iter()
            .map(|name| self.exe_dir.join(name))
            .collect()
    }

    /// Первый кандидат, который реально работает. Ошибки неудачных кандидатов
    /// копим, а не глотаем — иначе «не найден» без объяснений.
    ///
    /// Успешный результат кешируется по папке exe: версия и поддержка `-sccUTF-8`
    /// в рантайме не меняются, а `7z i` на каждую операцию — лишний процесс.
    /// Неудачи не кешируем: появившийся рядом с exe 7z должен подхватываться
    /// без перезапуска.
    pub fn resolve(&self) -> Result<ResolvedTool, LocateError> {
        if let Some(tool) = cached_tool(&self.exe_dir) {
            return Ok(tool);
        }
        let candidates = self.candidate_paths();
        let mut failures: Vec<String> = Vec::new();

        for path in &candidates {
            if !path.is_file() {
                continue;
            }
            match probe(path) {
                Ok(info) => {
                    // Ниже 21.07 нет `-sccUTF-8`: имена файлов приходили бы
                    // в системной кодировке и ломались. Отказываем, а не предупреждаем.
                    if let Some(rejection) = version_rejection(info.version) {
                        failures.push(format!("{}: {rejection}", path.display()));
                        continue;
                    }
                    let warnings = outdated_warnings(info.version);
                    let resolved = ResolvedTool { info, warnings };
                    store_cached_tool(&self.exe_dir, resolved.clone());
                    return Ok(resolved);
                }
                Err(ProbeError::Spawn { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    // Гонка или битый симлинк — просто пробуем дальше.
                }
                Err(err) => failures.push(format!("{}: {err}", path.display())),
            }
        }

        if failures.is_empty() {
            Err(LocateError::NotFound { tried: candidates })
        } else {
            Err(LocateError::NotUsable(failures))
        }
    }
}

/// Почему версия не годится. `None` — версия поддерживается.
fn version_rejection(version: Version) -> Option<String> {
    if version.supports_utf8_console() {
        None
    } else {
        Some(format!(
            "версия {version} ниже минимальной {}: нет -sccUTF-8, имена файлов были бы в системной кодировке",
            Version::UTF8_CONSOLE_SINCE
        ))
    }
}

/// Кеш успешных resolve по папке exe. Мьютекс держится только на get/insert.
fn tool_cache() -> &'static Mutex<HashMap<PathBuf, ResolvedTool>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ResolvedTool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_tool(exe_dir: &Path) -> Option<ResolvedTool> {
    tool_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(exe_dir)
        .cloned()
}

fn store_cached_tool(exe_dir: &Path, tool: ResolvedTool) {
    tool_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(exe_dir.to_path_buf(), tool);
}

/// Предупреждения для найденной версии. Пусто, если версия свежая.
pub fn outdated_warnings(version: Version) -> Vec<Warning> {
    if version.is_outdated() {
        vec![Warning::Outdated {
            found: version,
            recommended: Version::RECOMMENDED,
            utf8_console: version.supports_utf8_console(),
        }]
    } else {
        Vec::new()
    }
}

/// Основное имя бинарника на текущей платформе (для сообщений и раскладки).
pub const fn binary_name() -> &'static str {
    if cfg!(windows) { "7z.exe" } else { "7zz" }
}

/// Как называться бинарнику на текущей платформе. На unix официальный 7-Zip
/// зовётся `7zz`, но дистрибутивный p7zip кладёт `7z` — принимаем оба.
pub const fn binary_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["7z.exe"]
    } else {
        &["7zz", "7z"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_live_next_to_exe() {
        let exe_dir = PathBuf::from("C:/Apps/MyApp");
        let locator = Locator::with_exe_dir(exe_dir.clone());
        let candidates = locator.candidate_paths();
        let names = binary_names();

        assert_eq!(candidates.len(), names.len());
        for (path, name) in candidates.iter().zip(names) {
            assert_eq!(path.parent(), Some(exe_dir.as_path()));
            assert_eq!(path.file_name().unwrap().to_string_lossy(), *name);
        }
    }

    #[test]
    fn binary_names_match_platform() {
        if cfg!(windows) {
            assert_eq!(binary_names(), ["7z.exe"]);
        } else {
            assert!(binary_names().contains(&"7zz"));
            assert!(binary_names().contains(&"7z"));
        }
    }

    #[test]
    fn no_warning_for_fresh_version() {
        assert!(outdated_warnings(Version::new(26, 6, 0)).is_empty());
        assert!(outdated_warnings(Version::new(23, 1, 0)).is_empty());
    }

    #[test]
    fn warns_about_old_but_supported_version() {
        let warnings = outdated_warnings(Version::new(22, 0, 0));
        assert_eq!(warnings.len(), 1);
        let text = warnings[0].message();
        assert!(text.contains("22.00"));
        assert!(text.contains("устарела"));
    }

    #[test]
    fn versions_below_utf8_console_are_rejected() {
        assert!(version_rejection(Version::new(16, 4, 0)).is_some());
        assert!(version_rejection(Version::new(21, 6, 0)).is_some());
        assert!(version_rejection(Version::new(21, 7, 0)).is_none());
        assert!(version_rejection(Version::new(26, 6, 0)).is_none());
        let text = version_rejection(Version::new(16, 4, 0)).unwrap();
        assert!(text.contains("21.07"));
        assert!(text.contains("-sccUTF-8"));
    }

    #[test]
    fn not_found_lists_candidates() {
        let locator = Locator::with_exe_dir(PathBuf::from("C:/nowhere"));
        match locator.resolve() {
            Err(LocateError::NotFound { tried }) => {
                assert_eq!(tried.len(), binary_names().len())
            }
            other => panic!("ожидали NotFound, получили {other:?}"),
        }
    }

    #[test]
    fn not_found_message_names_platform_binary() {
        let err = LocateError::NotFound { tried: Vec::new() };
        assert!(err.to_string().contains(binary_name()));
    }

    #[test]
    fn resolve_returns_cached_tool_without_probing() {
        // Папки не существует: без кеша resolve обязан вернуть NotFound.
        let dir = PathBuf::from("C:/archiver-cache-test/nonexistent");
        let info = ToolInfo {
            exe: dir.join(binary_name()),
            version: Version::new(26, 6, 0),
            arch: Arch::X64,
            loaded_libs: Vec::new(),
        };
        store_cached_tool(
            &dir,
            ResolvedTool {
                info: info.clone(),
                warnings: Vec::new(),
            },
        );

        let resolved = Locator::with_exe_dir(dir.clone()).resolve().unwrap();
        assert_eq!(resolved.info.exe, info.exe);
        assert_eq!(resolved.info.version, info.version);

        tool_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&dir);
    }
}

// ── tool ──
// Запуск `7z i` и разбор его вывода.

/// Что удалось узнать про конкретный бинарник 7-Zip.
#[derive(Debug, Clone)]
pub struct ToolInfo {
    pub exe: PathBuf,
    pub version: Version,
    pub arch: Arch,
    /// Пути из секции `Libs:` — какие кодечные библиотеки реально подхватились.
    /// Пусто не значит «доступен только 7z»: у Unix-сборок (`7zz`) секции
    /// может не быть вовсе, а ZIP/TAR всё равно работают.
    pub loaded_libs: Vec<PathBuf>,
}

impl ToolInfo {
    /// Загрузилась ли внешняя кодек-библиотека. Это не признак доступности
    /// форматов: встроенные ZIP/TAR работают и без неё.
    pub fn has_codec_dll(&self) -> bool {
        !self.loaded_libs.is_empty()
    }
}

#[derive(Debug)]
pub enum ProbeError {
    Spawn {
        exe: PathBuf,
        source: io::Error,
    },
    NoBanner {
        exe: PathBuf,
    },
    Failed {
        exe: PathBuf,
        code: i32,
        stderr: String,
    },
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn { exe, source } => {
                write!(f, "не удалось запустить `{}`: {source}", exe.display())
            }
            Self::NoBanner { exe } => {
                write!(f, "`{} i` не вернул строку с версией", exe.display())
            }
            Self::Failed { exe, code, stderr } => {
                let stderr = stderr.trim();
                if stderr.is_empty() {
                    write!(f, "`{} i` завершился с кодом {code}", exe.display())
                } else {
                    write!(
                        f,
                        "`{} i` завершился с кодом {code}: {stderr}",
                        exe.display()
                    )
                }
            }
        }
    }
}

impl std::error::Error for ProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. } => Some(source),
            Self::NoBanner { .. } | Self::Failed { .. } => None,
        }
    }
}

/// Опрашивает бинарник: `7z i` и разбор баннера/секции `Libs:`.
pub fn probe(exe: &Path) -> Result<ToolInfo, ProbeError> {
    let output = command(exe)
        .arg("i")
        .output()
        .map_err(|source| ProbeError::Spawn {
            exe: exe.to_path_buf(),
            source,
        })?;

    if !output.status.success() {
        return Err(ProbeError::Failed {
            exe: exe.to_path_buf(),
            code: output.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    // Баннер и имена DLL — ASCII/UTF-8, lossy-декодирование безопасно.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let banner = stdout
        .lines()
        .find_map(parse_banner)
        .ok_or_else(|| ProbeError::NoBanner {
            exe: exe.to_path_buf(),
        })?;

    Ok(ToolInfo {
        exe: exe.to_path_buf(),
        version: banner.version,
        arch: banner.arch,
        loaded_libs: parse_libs(&stdout),
    })
}

/// Достаёт пути из блока
///
/// ```text
/// Libs:
///  0 : 26.06 : C:\...\7z.dll
/// ```
pub fn parse_libs(output: &str) -> Vec<PathBuf> {
    let mut libs = Vec::new();
    let mut inside = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed == "Libs:" {
            inside = true;
            continue;
        }
        if !inside || trimmed.is_empty() {
            continue;
        }

        let parts: Vec<&str> = line.split(" : ").collect();
        match parts.as_slice() {
            [_, _, path] => libs.push(PathBuf::from(path.trim())),
            // Любая другая строка — блок закончился (дальше идут Formats: и Codecs:).
            _ => inside = false,
        }
    }

    libs
}

fn command(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(exe);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: из GUI-процесса не должно мигать консольное окно.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd
}

#[cfg(test)]
mod tests_tool {
    use super::*;

    #[test]
    fn parses_libs_block() {
        let output = "\n7-Zip 26.06 (x64) : Copyright\n\n\nLibs:\n 0 : 26.06 : C:\\app\\7z.dll\n\nFormats:\n";
        assert_eq!(parse_libs(output), vec![PathBuf::from("C:\\app\\7z.dll")]);
    }

    #[test]
    fn no_libs_block_means_no_dll() {
        let output = "\n7-Zip 26.06 (x64) : Copyright\n\nFormats:\n 0 C 7z\n";
        assert!(parse_libs(output).is_empty());
    }

    #[test]
    fn stops_at_next_section() {
        let output = "Libs:\n 0 : 26.06 : /usr/lib/7z.so\nFormats:\n 0 C 7z\n 1 C zip\n";
        assert_eq!(parse_libs(output), vec![PathBuf::from("/usr/lib/7z.so")]);
    }
}

// ── version ──
// Версия и архитектура 7-Zip, разобранные из вывода `7z i`.

/// Версия 7-Zip в виде `major.minor.build` (build почти всегда 0).
///
/// Историческая странность: minor всегда двузначный — `9.20`, `16.02`, `21.07`,
/// `26.06`. Поэтому `Display` печатает его с лидирующим нулём.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, build: u32) -> Self {
        Self {
            major,
            minor,
            build,
        }
    }

    /// Первая версия с `-sccUTF-8` (UTF-8 вывод в консоль). Всё, что ниже,
    /// отдаёт имена файлов в системной кодировке — для них нужен отдельный путь декодирования.
    pub const UTF8_CONSOLE_SINCE: Self = Self::new(21, 7, 0);

    /// Ниже этой версии показываем предупреждение «устарела, возможны глюки».
    /// Не отказ: работаем, но честно предупреждаем.
    pub const OUTDATED_BELOW: Self = Self::new(23, 1, 0);

    /// Версия, с которой мы тестируем и которую рекомендуем.
    pub const RECOMMENDED: Self = Self::new(26, 6, 0);

    /// Умеет ли этот 7-Zip отдавать UTF-8 в консоль.
    pub fn supports_utf8_console(self) -> bool {
        self >= Self::UTF8_CONSOLE_SINCE
    }

    /// Стоит ли предупреждать пользователя, что версия старая.
    pub fn is_outdated(self) -> bool {
        self < Self::OUTDATED_BELOW
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.build == 0 {
            write!(f, "{}.{:02}", self.major, self.minor)
        } else {
            write!(f, "{}.{:02}.{}", self.major, self.minor, self.build)
        }
    }
}

/// Архитектура бинарника 7-Zip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86,
    X64,
    Arm64,
    Other,
}

impl Arch {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "x86" | "i386" | "i686" | "386" => Self::X86,
            "x64" | "amd64" => Self::X64,
            "arm64" | "aarch64" => Self::Arm64,
            _ => Self::Other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::X86 => "x86",
            Self::X64 => "x64",
            Self::Arm64 => "arm64",
            Self::Other => "unknown",
        }
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Первая строка вывода `7z i`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Banner {
    pub version: Version,
    pub arch: Arch,
}

/// Разбирает строку вида:
///
/// * `7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06`
/// * `7-Zip (a) 24.09 (x64) : ...` — standalone-редакция (`7za`, `7zr`)
/// * `7-Zip (z) 23.01 (x64) : ...` — unix-редакция (`7zz`)
///
/// Возвращает `None`, если строка не баннер (в `7z i` есть ещё списки форматов и кодеков).
pub fn parse_banner(line: &str) -> Option<Banner> {
    let rest = line.trim().strip_prefix("7-Zip")?;
    let rest = rest.trim_start();

    // Метка редакции — ровно "(x)" из одной буквы.
    let rest = match rest.strip_prefix('(') {
        Some(after) if after.as_bytes().get(1) == Some(&b')') => after[2..].trim_start(),
        _ => rest,
    };

    let version_end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let version = parse_version(&rest[..version_end])?;

    let tail = &rest[version_end..];
    let arch = tail
        .find('(')
        .and_then(|open| {
            let inner = &tail[open + 1..];
            inner.find(')').map(|close| Arch::parse(&inner[..close]))
        })
        .unwrap_or(Arch::Other);

    Some(Banner { version, arch })
}

fn parse_version(raw: &str) -> Option<Version> {
    let mut parts = raw.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    let build: u32 = match parts.next() {
        Some(part) => part.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(Version::new(major, minor, build))
}

#[cfg(test)]
mod tests_version {
    use super::*;

    #[test]
    fn parses_windows_banner() {
        let banner =
            parse_banner("7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06")
                .expect("баннер должен разобраться");
        assert_eq!(banner.version, Version::new(26, 6, 0));
        assert_eq!(banner.arch, Arch::X64);
        assert_eq!(banner.version.to_string(), "26.06");
    }

    #[test]
    fn parses_standalone_edition_marker() {
        let banner =
            parse_banner("7-Zip (a) 24.09 (x64) : Copyright (c) 1999-2024 Igor Pavlov").unwrap();
        assert_eq!(banner.version, Version::new(24, 9, 0));
        assert_eq!(banner.arch, Arch::X64);
    }

    #[test]
    fn parses_unix_7zz_banner() {
        let banner =
            parse_banner("7-Zip (z) 23.01 (x64) : Copyright (c) 1999-2023 Igor Pavlov").unwrap();
        assert_eq!(banner.version, Version::new(23, 1, 0));
    }

    #[test]
    fn parses_old_two_digit_minor() {
        let banner =
            parse_banner("7-Zip 9.20 (x86) : Copyright (c) 1999-2010 Igor Pavlov : 2010-11-18")
                .unwrap();
        assert_eq!(banner.version, Version::new(9, 20, 0));
        assert_eq!(banner.version.to_string(), "9.20");
        assert_eq!(banner.arch, Arch::X86);
    }

    #[test]
    fn banner_without_arch() {
        let banner = parse_banner("7-Zip 26.06 : Copyright (c) 1999-2026 Igor Pavlov").unwrap();
        assert_eq!(banner.arch, Arch::Other);
    }

    #[test]
    fn rejects_non_banner_lines() {
        assert!(parse_banner("Formats:").is_none());
        assert!(parse_banner("7-Zip").is_none());
        assert!(parse_banner("").is_none());
        assert!(parse_banner("7-Zip (a)").is_none());
    }

    #[test]
    fn thresholds_and_ordering() {
        assert!(Version::new(16, 4, 0).is_outdated());
        assert!(!Version::new(23, 1, 0).is_outdated());
        assert!(Version::new(21, 7, 0).supports_utf8_console());
        assert!(!Version::new(21, 6, 0).supports_utf8_console());
        assert!(Version::new(26, 6, 0) > Version::new(9, 20, 0));
    }
}
