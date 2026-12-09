//! Headless-вход в ядро. Нужен, чтобы проверять окружение и гонять тесты
//! там, где GUI не запустить (CI на macOS/Linux, ssh-сессия, чужой комп).

use std::path::PathBuf;
use std::process::ExitCode;

use archiver_core::{LocateError, Locator, binary_name, list_dir};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);

    match args.next().as_deref() {
        Some("tool-info") => {
            let rest: Vec<String> = args.collect();
            match tool_info(&rest) {
                Ok(code) => code,
                Err(message) => {
                    eprintln!("ошибка: {message}");
                    ExitCode::from(2)
                }
            }
        }
        Some("list") => {
            let rest: Vec<String> = args.collect();
            match list_path(&rest) {
                Ok(code) => code,
                Err(message) => {
                    eprintln!("ошибка: {message}");
                    ExitCode::from(2)
                }
            }
        }
        Some("extract") => {
            let rest: Vec<String> = args.collect();
            match extract_archive(&rest) {
                Ok(code) => code,
                Err(message) => {
                    eprintln!("ошибка: {message}");
                    ExitCode::from(2)
                }
            }
        }
        Some("create") => {
            let rest: Vec<String> = args.collect();
            match create_archive(&rest) {
                Ok(code) => code,
                Err(message) => {
                    eprintln!("ошибка: {message}");
                    ExitCode::from(2)
                }
            }
        }
        Some("test") => {
            let rest: Vec<String> = args.collect();
            match test_archive(&rest) {
                Ok(code) => code,
                Err(message) => {
                    eprintln!("ошибка: {message}");
                    ExitCode::from(2)
                }
            }
        }
        Some("hash") => {
            let rest: Vec<String> = args.collect();
            match hash_paths(&rest) {
                Ok(code) => code,
                Err(message) => {
                    eprintln!("ошибка: {message}");
                    ExitCode::from(2)
                }
            }
        }
        Some("--help" | "-h") | None => {
            usage();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("неизвестная команда: {other}\n");
            usage();
            ExitCode::from(2)
        }
    }
}

#[derive(Debug, Default)]
struct ToolInfoArgs {
    exe_dir: Option<PathBuf>,
}

/// `tool-info [--exe-dir <папка>]`
fn parse_tool_info_args(args: &[String]) -> Result<ToolInfoArgs, String> {
    let mut parsed = ToolInfoArgs::default();
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "--exe-dir" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "флаг --exe-dir требует путь".to_string())?;
                parsed.exe_dir = Some(PathBuf::from(value));
            }
            other => return Err(format!("неизвестный флаг: {other}")),
        }
        index += 1;
    }

    Ok(parsed)
}

fn tool_info(args: &[String]) -> Result<ExitCode, String> {
    let parsed = parse_tool_info_args(args)?;
    let locator = match parsed.exe_dir {
        Some(dir) => Locator::with_exe_dir(dir),
        None => Locator::for_current_exe().map_err(|err| err.to_string())?,
    };

    match locator.resolve() {
        Ok(tool) => {
            println!("бинарь   : {}", tool.info.exe.display());
            println!("версия   : {} ({})", tool.info.version, tool.info.arch);

            if tool.info.has_codec_dll() {
                for lib in &tool.info.loaded_libs {
                    println!("кодеки   : {}", lib.display());
                }
            } else if cfg!(windows) {
                println!("кодеки   : 7z.dll не загружен — доступен только формат 7z");
            } else {
                // На unix 7zz — самодостаточный бинарь, отдельных библиотек нет.
                println!("кодеки   : встроены в {}", binary_name());
            }

            if tool.warnings.is_empty() {
                println!("статус   : ok");
            } else {
                for warning in &tool.warnings {
                    println!("внимание : {}", warning.message());
                }
            }

            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            eprintln!("{err}");
            if let LocateError::NotFound { tried } = &err {
                const SHOW: usize = 6;
                eprintln!("искал:");
                for path in tried.iter().take(SHOW) {
                    eprintln!("  {}", path.display());
                }
                if tried.len() > SHOW {
                    eprintln!("  ... и ещё {}", tried.len() - SHOW);
                }
                eprintln!("\nисточник 7-Zip: https://www.7-zip.org/download.html");
            }
            Ok(ExitCode::from(1))
        }
    }
}

#[derive(Debug)]
struct ListArgs {
    target: PathBuf,
    sort_key: archiver_core::SortKey,
    descending: bool,
}

/// `list <путь> [--sort name|type|size|modified|created] [--desc]`
fn parse_list_args(args: &[String]) -> Result<ListArgs, String> {
    let mut target: Option<PathBuf> = None;
    let mut sort_key = archiver_core::SortKey::Name;
    let mut descending = false;

    for arg in args {
        match arg.as_str() {
            "--desc" => descending = true,
            other => {
                if let Some(value) = other.strip_prefix("--sort=") {
                    sort_key = parse_sort_key(value)?;
                } else if other.starts_with("--") {
                    return Err(format!("неизвестный флаг: {other}"));
                } else {
                    if target.is_some() {
                        return Err("для list укажи только один путь".to_string());
                    }
                    target = Some(PathBuf::from(other));
                }
            }
        }
    }

    let target = target.ok_or_else(|| "укажи путь: файл архива или каталог".to_string())?;
    Ok(ListArgs {
        target,
        sort_key,
        descending,
    })
}

/// `list <путь> [--sort name|type|size|modified|created] [--desc]` — каталог или архив, без GUI.
fn list_path(args: &[String]) -> Result<ExitCode, String> {
    let ListArgs {
        target: path,
        sort_key,
        descending,
    } = parse_list_args(args)?;
    if !path.is_dir() && sort_key == archiver_core::SortKey::Created {
        return Err("сортировка по Created недоступна для архивов".to_string());
    }

    let mut incomplete = false;
    let mut entries = if path.is_dir() {
        list_dir(&path).map_err(|err| format!("не удалось прочитать {}: {err}", path.display()))?
    } else {
        let locator = Locator::for_current_exe().map_err(|err| err.to_string())?;
        let tool = locator.resolve().map_err(|err| {
            format!(
                "{err}\nподсказка: положи `{}` рядом с программой",
                binary_name()
            )
        })?;
        let listing =
            archiver_core::list_archive(&tool.info.exe, &path).map_err(|err| err.to_string())?;
        println!(
            "архив: {} ({}), записей: {}",
            listing.archive.display(),
            listing.kind.as_deref().unwrap_or("?"),
            listing.entries.len()
        );
        incomplete = listing.incomplete;
        if !listing.warnings.trim().is_empty() {
            eprintln!("предупреждения: {}", listing.warnings.trim());
        }
        archiver_core::view_at(&listing.entries, "")
    };

    // Тот же `sort_entries`, что и в GUI: каталоги сверху, дальше по выбранной колонке.
    archiver_core::sort_entries(&mut entries, sort_key, !descending);

    for entry in &entries {
        println!(
            "{:>12}  {:<16}  {}{}",
            entry.size_text(),
            entry.modified.as_deref().unwrap_or(""),
            entry.name,
            if entry.is_dir { "/" } else { "" }
        );
    }
    println!("всего: {}", entries.len());
    Ok(if incomplete {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn parse_sort_key(raw: &str) -> Result<archiver_core::SortKey, String> {
    match raw {
        "name" => Ok(archiver_core::SortKey::Name),
        "type" => Ok(archiver_core::SortKey::Type),
        "size" => Ok(archiver_core::SortKey::Size),
        "modified" => Ok(archiver_core::SortKey::Modified),
        "created" => Ok(archiver_core::SortKey::Created),
        other => Err(format!(
            "неизвестная колонка: {other} (name|type|size|modified|created)"
        )),
    }
}

#[derive(Debug)]
struct ExtractArgs {
    archive: PathBuf,
    destination: PathBuf,
    password: Option<String>,
    overwrite: archiver_core::Overwrite,
    verbose: bool,
    cancel_after_ms: Option<u64>,
}

/// Разбирает аргументы `extract`, не трогая диск и 7-Zip.
fn parse_extract_args(args: &[String]) -> Result<ExtractArgs, String> {
    let mut archive: Option<PathBuf> = None;
    let mut destination: Option<PathBuf> = None;
    let mut password: Option<String> = None;
    let mut overwrite = archiver_core::Overwrite::Skip;
    let mut verbose = false;
    let mut cancel_after_ms: Option<u64> = None;

    for arg in args {
        if let Some(value) = arg.strip_prefix("--password=") {
            password = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--cancel-after-ms=") {
            cancel_after_ms = Some(value.parse().map_err(|_| "плохое число мс")?);
        } else if arg == "--skip-existing" {
            overwrite = archiver_core::Overwrite::Skip;
        } else if arg == "--overwrite" {
            overwrite = archiver_core::Overwrite::All;
        } else if arg == "--verbose" {
            verbose = true;
        } else if arg.starts_with("--") {
            return Err(format!("неизвестный флаг: {arg}"));
        } else if archive.is_none() {
            archive = Some(PathBuf::from(arg));
        } else if destination.is_none() {
            destination = Some(PathBuf::from(arg));
        } else {
            return Err(format!("лишний аргумент: {arg}"));
        }
    }

    Ok(ExtractArgs {
        archive: archive.ok_or_else(|| "укажи архив".to_string())?,
        destination: destination.ok_or_else(|| "укажи, куда распаковывать".to_string())?,
        password,
        overwrite,
        verbose,
        cancel_after_ms,
    })
}

/// `extract <архив> <куда> [--password=…] [--skip-existing|--overwrite] [--verbose] [--cancel-after-ms=N]`
///
/// Печатает прогресс в stdout: проценты и, с `--verbose`, имена файлов.
/// `--cancel-after-ms` — для проверки отмены: через N мс операция убивается.
fn extract_archive(args: &[String]) -> Result<ExitCode, String> {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let ExtractArgs {
        archive,
        destination,
        password,
        overwrite,
        verbose,
        cancel_after_ms,
    } = parse_extract_args(args)?;

    let locator = Locator::for_current_exe().map_err(|err| err.to_string())?;
    let tool = locator.resolve().map_err(|err| {
        format!(
            "{err}\nподсказка: положи `{}` рядом с программой",
            binary_name()
        )
    })?;

    let mut request = archiver_core::ExtractRequest::new(&archive, &destination);
    request.password = password;
    request.overwrite = overwrite;

    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(ms) = cancel_after_ms {
        let flag = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }

    println!(
        "распаковка: {} → {}",
        archive.display(),
        destination.display()
    );
    let mut shown = 0u8;
    let started = std::time::Instant::now();

    let result = archiver_core::extract(
        &tool.info.exe,
        &request,
        tool.info.version.supports_utf8_console(),
        &cancelled,
        |progress| match progress {
            archiver_core::Progress::Percent(value) => {
                if verbose || value >= shown + 10 || value == 100 {
                    println!("  {value}%");
                    shown = value;
                }
            }
            archiver_core::Progress::Item(name) => {
                if verbose {
                    println!("  {name}");
                }
            }
        },
    );

    match result {
        Ok(summary) if summary.cancelled => {
            println!("отменено через {} мс", started.elapsed().as_millis());
            Ok(ExitCode::from(1))
        }
        Ok(summary) => {
            println!(
                "готово: код {}, {} мс",
                summary.code,
                started.elapsed().as_millis()
            );
            if !summary.warnings.trim().is_empty() {
                println!("предупреждения: {}", summary.warnings.trim());
            }
            Ok(if summary.code == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Err(err) => {
            eprintln!("не удалось: {err}");
            Ok(ExitCode::from(2))
        }
    }
}

#[derive(Debug)]
struct CreateArgs {
    destination: PathBuf,
    sources: Vec<PathBuf>,
    level: archiver_core::Level,
    block_size: archiver_core::BlockSize,
    password: Option<String>,
    encrypt_names: bool,
    volume: Option<String>,
    update_existing: bool,
    verbose: bool,
}

/// Разбирает аргументы `create`, не трогая диск и 7-Zip.
fn parse_create_args(args: &[String]) -> Result<CreateArgs, String> {
    let mut destination: Option<PathBuf> = None;
    let mut sources: Vec<PathBuf> = Vec::new();
    let mut level = archiver_core::Level::NORMAL;
    let mut block_size = archiver_core::BlockSize::Auto;
    let mut password: Option<String> = None;
    let mut encrypt_names = false;
    let mut volume: Option<String> = None;
    let mut update_existing = false;
    let mut verbose = false;

    for arg in args {
        if let Some(value) = arg.strip_prefix("--password=") {
            password = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--volume=") {
            volume = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--level=") {
            let value = value
                .parse::<u8>()
                .map_err(|_| format!("уровень бывает 0…9, а не {value}"))?;
            if value > 9 {
                return Err(format!("уровень бывает 0…9, а не {value}"));
            }
            level = archiver_core::Level::new(value);
        } else if arg == "--no-solid" {
            block_size = archiver_core::BlockSize::Off;
        } else if arg == "--encrypt-names" {
            encrypt_names = true;
        } else if arg == "--update-existing" {
            update_existing = true;
        } else if arg == "--verbose" {
            verbose = true;
        } else if arg.starts_with("--") {
            return Err(format!("неизвестный флаг: {arg}"));
        } else if destination.is_none() {
            destination = Some(PathBuf::from(arg));
        } else {
            sources.push(PathBuf::from(arg));
        }
    }

    let destination = destination.ok_or_else(|| "укажи, куда создавать архив".to_string())?;
    if sources.is_empty() {
        return Err("укажи хотя бы один файл или каталог".to_string());
    }
    Ok(CreateArgs {
        destination,
        sources,
        level,
        block_size,
        password,
        encrypt_names,
        volume,
        update_existing,
        verbose,
    })
}

/// `create <куда.7z> <что…> [--level=N] [--no-solid] [--password=…] [--encrypt-names] [--volume=…]`
fn create_archive(args: &[String]) -> Result<ExitCode, String> {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let CreateArgs {
        destination,
        sources,
        level,
        block_size,
        password,
        encrypt_names,
        volume,
        update_existing,
        verbose,
    } = parse_create_args(args)?;

    if destination.exists() && !update_existing {
        return Err(format!(
            "архив уже существует: {}; для намеренного обновления добавь --update-existing",
            destination.display()
        ));
    }

    let locator = Locator::for_current_exe().map_err(|err| err.to_string())?;
    let tool = locator.resolve().map_err(|err| {
        format!(
            "{err}\nподсказка: положи `{}` рядом с программой",
            binary_name()
        )
    })?;

    let mut request = archiver_core::CreateRequest::new(&destination, sources);
    request.level = level;
    request.block_size = block_size;
    request.password = password;
    request.encrypt_names = encrypt_names;
    request.volume = volume;

    let cancelled = Arc::new(AtomicBool::new(false));
    println!(
        "создание: {} (уровень {} — {})",
        destination.display(),
        level.value(),
        level.label_ru().unwrap_or("")
    );

    let mut shown = 0u8;
    let started = std::time::Instant::now();

    let result = archiver_core::create(
        &tool.info.exe,
        &request,
        tool.info.version.supports_utf8_console(),
        &cancelled,
        |progress| match progress {
            archiver_core::Progress::Percent(value) => {
                if verbose || value >= shown + 10 || value == 100 {
                    println!("  {value}%");
                    shown = value;
                }
            }
            archiver_core::Progress::Item(name) => {
                if verbose {
                    println!("  {name}");
                }
            }
        },
    );

    match result {
        Ok(summary) if summary.cancelled => {
            println!("отменено через {} мс", started.elapsed().as_millis());
            Ok(ExitCode::from(1))
        }
        Ok(summary) => {
            println!(
                "готово: код {}, {} мс",
                summary.code,
                started.elapsed().as_millis()
            );
            if !summary.warnings.trim().is_empty() {
                println!("предупреждения: {}", summary.warnings.trim());
            }
            Ok(if summary.code == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Err(err) => {
            eprintln!("не удалось: {err}");
            Ok(ExitCode::from(2))
        }
    }
}
#[derive(Debug)]
struct TestArgs {
    archive: PathBuf,
    password: Option<String>,
    verbose: bool,
    cancel_after_ms: Option<u64>,
}

/// Разбирает аргументы `test`, не трогая диск и 7-Zip.
fn parse_test_args(args: &[String]) -> Result<TestArgs, String> {
    let mut archive: Option<PathBuf> = None;
    let mut password: Option<String> = None;
    let mut verbose = false;
    let mut cancel_after_ms: Option<u64> = None;

    for arg in args {
        if let Some(value) = arg.strip_prefix("--password=") {
            password = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--cancel-after-ms=") {
            cancel_after_ms = Some(value.parse().map_err(|_| "плохое число мс")?);
        } else if arg == "--verbose" {
            verbose = true;
        } else if arg.starts_with("--") {
            return Err(format!("неизвестный флаг: {arg}"));
        } else if archive.is_none() {
            archive = Some(PathBuf::from(arg));
        } else {
            return Err(format!("лишний аргумент: {arg}"));
        }
    }

    Ok(TestArgs {
        archive: archive.ok_or_else(|| "укажи архив".to_string())?,
        password,
        verbose,
        cancel_after_ms,
    })
}

/// `test <архив> [--password=…] [--verbose] [--cancel-after-ms=N]`
///
/// `--cancel-after-ms` — для проверки отмены: через N мс операция убивается.
fn test_archive(args: &[String]) -> Result<ExitCode, String> {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let TestArgs {
        archive,
        password,
        verbose,
        cancel_after_ms,
    } = parse_test_args(args)?;

    let locator = Locator::for_current_exe().map_err(|err| err.to_string())?;
    let tool = locator.resolve().map_err(|err| {
        format!(
            "{err}\nподсказка: положи `{}` рядом с программой",
            binary_name()
        )
    })?;

    let mut request = archiver_core::TestRequest::new(&archive);
    request.password = password;

    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(ms) = cancel_after_ms {
        let flag = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }

    println!("проверка: {}", archive.display());

    let mut shown = 0u8;
    let started = std::time::Instant::now();

    let result = archiver_core::test_archive(
        &tool.info.exe,
        &request,
        tool.info.version.supports_utf8_console(),
        &cancelled,
        |progress| match progress {
            archiver_core::Progress::Percent(value) => {
                if verbose || value >= shown + 10 || value == 100 {
                    println!("  {value}%");
                    shown = value;
                }
            }
            archiver_core::Progress::Item(name) => {
                if verbose {
                    println!("  {name}");
                }
            }
        },
    );

    match result {
        Ok(summary) if summary.cancelled => {
            println!("отменено через {} мс", started.elapsed().as_millis());
            Ok(ExitCode::from(1))
        }
        Ok(summary) if summary.code == 0 => {
            println!(
                "архив цел: код {}, {} мс",
                summary.code,
                started.elapsed().as_millis()
            );
            Ok(ExitCode::SUCCESS)
        }
        Ok(summary) => {
            // Код 1 — «проверено, но не всё»: в скриптах это не успех.
            println!(
                "архив проверен с предупреждениями: код {}, {} мс",
                summary.code,
                started.elapsed().as_millis()
            );
            if !summary.warnings.trim().is_empty() {
                println!("предупреждения: {}", summary.warnings.trim());
            }
            Ok(ExitCode::from(1))
        }
        Err(err) => {
            eprintln!("проверка не пройдена: {err}");
            Ok(ExitCode::from(2))
        }
    }
}

#[derive(Debug)]
struct HashArgs {
    paths: Vec<PathBuf>,
    algorithm: archiver_core::HashAlgorithm,
}

/// Разбирает аргументы `hash`, не трогая диск и 7-Zip.
fn parse_hash_args(args: &[String]) -> Result<HashArgs, String> {
    use archiver_core::HashAlgorithm;

    let mut paths: Vec<PathBuf> = Vec::new();
    let mut algorithm = HashAlgorithm::Sha256;

    for arg in args {
        if let Some(value) = arg.strip_prefix("--algo=") {
            algorithm = match value.to_ascii_lowercase().as_str() {
                "crc32" => HashAlgorithm::Crc32,
                "crc64" => HashAlgorithm::Crc64,
                "xxh64" => HashAlgorithm::Xxh64,
                "md5" => HashAlgorithm::Md5,
                "sha1" => HashAlgorithm::Sha1,
                "sha256" => HashAlgorithm::Sha256,
                "sha384" => HashAlgorithm::Sha384,
                "sha512" => HashAlgorithm::Sha512,
                "sha3-256" => HashAlgorithm::Sha3_256,
                "blake2sp" => HashAlgorithm::Blake2sp,
                "*" => HashAlgorithm::All,
                _ => return Err(format!("неизвестный алгоритм: {value}")),
            };
        } else if arg.starts_with("--") {
            return Err(format!("неизвестный флаг: {arg}"));
        } else {
            paths.push(PathBuf::from(arg));
        }
    }

    if paths.is_empty() {
        return Err("укажи файлы или каталоги".to_string());
    }
    Ok(HashArgs { paths, algorithm })
}

/// `hash <что…> [--algo=sha256]` — контрольные суммы через `7z h`.
/// Алгоритмы: crc32, crc64, xxh64, md5, sha1, sha256, sha384, sha512, sha3-256,
/// blake2sp, `*` (все сразу). По умолчанию sha256.
fn hash_paths(args: &[String]) -> Result<ExitCode, String> {
    let HashArgs { paths, algorithm } = parse_hash_args(args)?;

    let locator = Locator::for_current_exe().map_err(|err| err.to_string())?;
    let tool = locator.resolve().map_err(|err| {
        format!(
            "{err}\nподсказка: положи `{}` рядом с программой",
            binary_name()
        )
    })?;

    let request = archiver_core::HashRequest::new(algorithm, paths);
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let summary = archiver_core::hash_files(
        &tool.info.exe,
        &request,
        tool.info.version.supports_utf8_console(),
        &cancelled,
        |_| {},
    )
    .map_err(|err| err.to_string())?;

    print!("{}", summary.report.to_text());
    let incomplete = !summary.warnings.trim().is_empty();
    if incomplete {
        println!("предупреждения: {}", summary.warnings.trim());
    }
    Ok(if incomplete {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn usage() {
    println!(
        "archiver-cli — служебная обвязка ядра\n\
         \n\
         Использование:\n\
         \x20 archiver-cli tool-info [--exe-dir <папка>]\n\
         \x20 archiver-cli list <каталог|архив> [--sort=…] [--desc]\n\
         \x20 archiver-cli extract <архив> <куда> [--password=…] [--skip-existing|--overwrite] [--verbose]\n\
         \x20 archiver-cli create <куда.7z> <что…> [--update-existing] [--level=5] [--no-solid] [--password=…]\n\
         \x20            [--encrypt-names] [--volume=100m] [--verbose]\n\
         \x20 archiver-cli test <архив> [--password=…] [--verbose]\n\
         \x20 archiver-cli hash <что…> [--algo=sha256|crc32|*|…]\n\
         \n\
         tool-info  находит 7-Zip и печатает версию, источник и предупреждения\n\
         list       печатает содержимое каталога или архива (через 7z l -slt)\n\
         extract    распаковывает архив и печатает прогресс (через 7z x -bsp1)\n\
         create     создаёт архив 7z (через 7z a -t7z)\n\
         test       проверяет целостность архива (через 7z t)\n\
         hash       считает контрольные суммы файлов (через 7z h)\n\
         \n\
         7-Zip берётся только из поставки — бинарник лежит рядом с программой.\n\
         `PATH` не опрашивается."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(raw: &str) -> Vec<String> {
        raw.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn tool_info_reads_exe_dir() {
        let parsed = parse_tool_info_args(&args("--exe-dir C:\\bin")).unwrap();
        assert_eq!(
            parsed.exe_dir.as_deref(),
            Some(std::path::Path::new("C:\\bin"))
        );
    }

    #[test]
    fn tool_info_rejects_missing_exe_dir_value() {
        let error = parse_tool_info_args(&args("--exe-dir")).unwrap_err();
        assert!(error.contains("требует путь"), "{error}");
    }

    #[test]
    fn tool_info_rejects_unknown_flag() {
        let error = parse_tool_info_args(&args("--nope")).unwrap_err();
        assert!(error.contains("неизвестный флаг"), "{error}");
    }

    #[test]
    fn list_defaults_to_name_ascending() {
        let parsed = parse_list_args(&args("dir")).unwrap();
        assert_eq!(parsed.target, PathBuf::from("dir"));
        assert_eq!(parsed.sort_key, archiver_core::SortKey::Name);
        assert!(!parsed.descending);
    }

    #[test]
    fn list_parses_sort_and_desc() {
        let parsed = parse_list_args(&args("dir --sort=size --desc")).unwrap();
        assert_eq!(parsed.sort_key, archiver_core::SortKey::Size);
        assert!(parsed.descending);
    }

    #[test]
    fn list_rejects_a_second_path() {
        let error = parse_list_args(&args("a b")).unwrap_err();
        assert!(error.contains("только один путь"), "{error}");
    }

    #[test]
    fn list_rejects_unknown_flag() {
        let error = parse_list_args(&args("a --nope")).unwrap_err();
        assert!(error.contains("неизвестный флаг"), "{error}");
    }

    #[test]
    fn sort_key_accepts_every_column() {
        for (raw, expected) in [
            ("name", archiver_core::SortKey::Name),
            ("type", archiver_core::SortKey::Type),
            ("size", archiver_core::SortKey::Size),
            ("modified", archiver_core::SortKey::Modified),
            ("created", archiver_core::SortKey::Created),
        ] {
            assert_eq!(parse_sort_key(raw).unwrap(), expected);
        }
        let error = parse_sort_key("nope").unwrap_err();
        assert!(error.contains("неизвестная колонка"), "{error}");
    }

    #[test]
    fn extract_defaults_to_skip() {
        let parsed = parse_extract_args(&args("a.7z out")).unwrap();
        assert_eq!(parsed.archive, PathBuf::from("a.7z"));
        assert_eq!(parsed.destination, PathBuf::from("out"));
        assert_eq!(parsed.overwrite, archiver_core::Overwrite::Skip);
        assert!(!parsed.verbose);
        assert!(parsed.password.is_none());
        assert!(parsed.cancel_after_ms.is_none());
    }

    #[test]
    fn extract_reads_flags() {
        let parsed = parse_extract_args(&args(
            "a.7z out --overwrite --verbose --password=pw --cancel-after-ms=250",
        ))
        .unwrap();
        assert_eq!(parsed.overwrite, archiver_core::Overwrite::All);
        assert!(parsed.verbose);
        assert_eq!(parsed.password.as_deref(), Some("pw"));
        assert_eq!(parsed.cancel_after_ms, Some(250));
    }

    #[test]
    fn extract_password_keeps_equals_signs() {
        let parsed = parse_extract_args(&args("a.7z out --password=a=b")).unwrap();
        assert_eq!(parsed.password.as_deref(), Some("a=b"));
    }

    #[test]
    fn extract_rejects_bad_cancel_delay() {
        let error = parse_extract_args(&args("a.7z out --cancel-after-ms=soon")).unwrap_err();
        assert!(error.contains("плохое число мс"), "{error}");
    }

    #[test]
    fn extract_requires_a_destination() {
        let error = parse_extract_args(&args("a.7z")).unwrap_err();
        assert!(error.contains("куда распаковывать"), "{error}");
    }

    #[test]
    fn extract_rejects_extra_argument() {
        let error = parse_extract_args(&args("a.7z out another")).unwrap_err();
        assert!(error.contains("лишний аргумент"), "{error}");
    }

    #[test]
    fn extract_rejects_unknown_flag() {
        let error = parse_extract_args(&args("a.7z out --nope")).unwrap_err();
        assert!(error.contains("неизвестный флаг"), "{error}");
    }

    #[test]
    fn create_reads_sources_and_flags() {
        let parsed = parse_create_args(&args(
            "out.7z src1 src2 --level=9 --no-solid --encrypt-names --update-existing \
             --volume=100m --password=pw --verbose",
        ))
        .unwrap();
        assert_eq!(parsed.destination, PathBuf::from("out.7z"));
        assert_eq!(
            parsed.sources,
            [PathBuf::from("src1"), PathBuf::from("src2")]
        );
        assert_eq!(parsed.level.value(), 9);
        assert_eq!(parsed.block_size, archiver_core::BlockSize::Off);
        assert!(parsed.encrypt_names);
        assert!(parsed.update_existing);
        assert!(parsed.verbose);
        assert_eq!(parsed.volume.as_deref(), Some("100m"));
        assert_eq!(parsed.password.as_deref(), Some("pw"));
    }

    #[test]
    fn create_limits_level_to_zero_through_nine() {
        assert_eq!(
            parse_create_args(&args("o.7z src --level=0"))
                .unwrap()
                .level
                .value(),
            0
        );
        let error = parse_create_args(&args("o.7z src --level=10")).unwrap_err();
        assert!(error.contains("0…9"), "{error}");
    }

    #[test]
    fn create_rejects_non_numeric_level() {
        let error = parse_create_args(&args("o.7z src --level=fast")).unwrap_err();
        assert!(error.contains("0…9"), "{error}");
    }

    #[test]
    fn create_requires_a_source() {
        let error = parse_create_args(&args("out.7z")).unwrap_err();
        assert!(error.contains("хотя бы один"), "{error}");
    }

    #[test]
    fn create_rejects_unknown_flag() {
        let error = parse_create_args(&args("out.7z src --nope")).unwrap_err();
        assert!(error.contains("неизвестный флаг"), "{error}");
    }

    #[test]
    fn test_command_requires_exactly_one_archive() {
        assert_eq!(
            parse_test_args(&args("a.7z")).unwrap().archive,
            PathBuf::from("a.7z")
        );
        let error = parse_test_args(&args("a.7z b.7z")).unwrap_err();
        assert!(error.contains("лишний аргумент"), "{error}");
        let error = parse_test_args(&[]).unwrap_err();
        assert!(error.contains("укажи архив"), "{error}");
    }

    #[test]
    fn hash_defaults_to_sha256() {
        let parsed = parse_hash_args(&args("one two")).unwrap();
        assert_eq!(parsed.algorithm, archiver_core::HashAlgorithm::Sha256);
        assert_eq!(parsed.paths, [PathBuf::from("one"), PathBuf::from("two")]);
    }

    #[test]
    fn hash_is_case_insensitive_and_knows_all() {
        assert_eq!(
            parse_hash_args(&args("file --algo=SHA256"))
                .unwrap()
                .algorithm,
            archiver_core::HashAlgorithm::Sha256
        );
        assert_eq!(
            parse_hash_args(&args("file --algo=*")).unwrap().algorithm,
            archiver_core::HashAlgorithm::All
        );
    }

    #[test]
    fn hash_rejects_unknown_algorithm_and_empty_list() {
        let error = parse_hash_args(&args("file --algo=nope")).unwrap_err();
        assert!(error.contains("неизвестный алгоритм"), "{error}");
        let error = parse_hash_args(&[]).unwrap_err();
        assert!(error.contains("укажи файлы"), "{error}");
    }
}
