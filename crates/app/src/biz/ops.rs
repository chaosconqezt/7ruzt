use crate::biz::job::JobKind;
use crate::{
    AtomicBool, BTreeSet, ConflictPolicy, Entry, Listing, Locator, Ordering, Overwrite, Path,
    PathBuf, can_add_to_archive_name, check_name, is_archive_name, list_archive,
    list_archive_cancellable, list_dir,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferKind {
    Copy,
    Move,
}

impl TransferKind {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Copy => "Копировать в…",
            Self::Move => "Переместить в…",
        }
    }

    pub(crate) fn button(self) -> &'static str {
        match self {
            Self::Copy => "Копировать",
            Self::Move => "Переместить",
        }
    }

    pub(crate) fn job(self) -> JobKind {
        match self {
            Self::Copy => JobKind::Copy,
            Self::Move => JobKind::Move,
        }
    }
}

/// Куда именно уедет выделение.
pub(crate) enum TransferTarget {
    /// Каталог: копируем внутрь (существующий или только что созданный).
    IntoDir(PathBuf),
    /// Точный путь: один объект копируется как новый файл/папка с этим именем.
    AsPath(PathBuf),
}

/// Политика диалога извлечения → политика копирования (одинаковые по смыслу).
pub(crate) fn conflict_policy(overwrite: Overwrite) -> ConflictPolicy {
    match overwrite {
        Overwrite::All => ConflictPolicy::Replace,
        Overwrite::Skip => ConflictPolicy::Skip,
        Overwrite::Rename => ConflictPolicy::Rename,
    }
}

/// Что делать с путём назначения — как `cp` и 7-Zip:
///
/// * существующий каталог → копируем внутрь;
/// * путь со слэшем на конце или несколько объектов → создаём каталог и копируем внутрь;
/// * один объект в несуществующий путь → копируем как новый файл/папку с этим именем.
pub(crate) fn plan_transfer(
    sources: &[PathBuf],
    destination: &str,
) -> Result<TransferTarget, String> {
    let raw = destination.trim();
    if raw.is_empty() {
        return Err("Куда копировать — пусто".to_string());
    }
    let path = PathBuf::from(raw);
    let trailing_separator = raw.ends_with('\\') || raw.ends_with('/');

    if path.is_dir() {
        return Ok(TransferTarget::IntoDir(path));
    }
    if path.exists() {
        return if sources.len() == 1 {
            Ok(TransferTarget::AsPath(path))
        } else {
            Err("Нужен каталог: выделено несколько объектов".to_string())
        };
    }

    if trailing_separator || sources.len() > 1 {
        std::fs::create_dir_all(&path)
            .map_err(|err| format!("Не удалось создать каталог: {}", fs_error(&err)))?;
        return Ok(TransferTarget::IntoDir(path));
    }
    Ok(TransferTarget::AsPath(path))
}

pub(crate) fn validate_archive_move(destination: &Path, sources: &[PathBuf]) -> Result<(), String> {
    let destination = if destination.exists() {
        destination.canonicalize()
    } else {
        destination
            .parent()
            .unwrap_or(Path::new("."))
            .canonicalize()
            .map(|parent| parent.join(destination.file_name().unwrap_or_default()))
    }
    .map_err(|error| format!("Не удалось проверить путь архива: {}", fs_error(&error)))?;
    for source in sources {
        let source = source
            .canonicalize()
            .map_err(|error| format!("Не удалось проверить исходный путь: {}", fs_error(&error)))?;
        if destination.starts_with(&source) {
            return Err(
                "Нельзя добавлять каталог, содержащий целевой архив, или сам архив в самого себя"
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// Какое действие выполнять при перетаскивании.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DropAction {
    /// Копировать в каталог
    CopyInto(PathBuf),
    /// Переместить в каталог
    MoveInto(PathBuf),
    /// Добавить файлы в архив (с `move_files: true` — удалить исходники после добавления)
    AddToArchive {
        archive_path: PathBuf,
        move_files: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DropError {
    AlreadyInTargetFolder,
    CannotArchiveSelf,
    ArchiveEditUnsupported,
}

/// Определение целевого действия при сбросе файлов на панель.
pub(crate) fn resolve_drop(
    is_panel_archive: bool,
    panel_path: &Path,
    target_entry: Option<(&str, bool)>, // (name, is_dir)
    sources: &[PathBuf],
    shift: bool,
) -> Result<DropAction, DropError> {
    if is_panel_archive {
        let archive_path = panel_path.to_path_buf();
        if sources.iter().any(|s| s == &archive_path) {
            return Err(DropError::CannotArchiveSelf);
        }
        if !archive_name_writable(panel_path) {
            return Err(DropError::ArchiveEditUnsupported);
        }
        return Ok(DropAction::AddToArchive {
            archive_path,
            move_files: shift,
        });
    }

    match target_entry {
        Some((name, false)) if is_archive_name(name) => {
            let archive_path = panel_path.join(name);
            if sources.iter().any(|s| s == &archive_path) {
                return Err(DropError::CannotArchiveSelf);
            }
            if !can_add_to_archive_name(name) {
                return Err(DropError::ArchiveEditUnsupported);
            }
            Ok(DropAction::AddToArchive {
                archive_path,
                move_files: shift,
            })
        }
        Some((name, true)) => {
            let target_dir = panel_path.join(name);
            if sources.iter().all(|path| parent_is(path, &target_dir)) {
                return Err(DropError::AlreadyInTargetFolder);
            }
            if shift {
                Ok(DropAction::MoveInto(target_dir))
            } else {
                Ok(DropAction::CopyInto(target_dir))
            }
        }
        _ => {
            let target_dir = panel_path.to_path_buf();
            if sources.iter().all(|path| parent_is(path, &target_dir)) {
                return Err(DropError::AlreadyInTargetFolder);
            }
            if shift {
                Ok(DropAction::MoveInto(target_dir))
            } else {
                Ok(DropAction::CopyInto(target_dir))
            }
        }
    }
}

fn archive_name_writable(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(can_add_to_archive_name)
}

/// Первое совпадение имени в целевой папке архива. `7z a` может молча
/// заменить запись с тем же путём, поэтому проверяем корень и подпапки.
pub(crate) fn archive_collision(
    prefix: &str,
    sources: &[PathBuf],
    existing: &[String],
) -> Option<String> {
    let prefix = prefix.trim_matches('/');
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        let name = name.to_string_lossy();
        let target = if prefix.is_empty() {
            name.into_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if existing
            .iter()
            .any(|entry| entry == &target || entry.starts_with(&format!("{target}/")))
        {
            return Some(target);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{DropAction, DropError, archive_collision, resolve_drop, validate_archive_move};
    use std::path::{Path, PathBuf};

    #[test]
    fn archive_move_rejects_self_and_destination_inside_source() {
        let directory = super::temp_open_dir().unwrap();
        let source = directory.join("source");
        std::fs::create_dir(&source).unwrap();
        let archive = directory.join("out.7z");
        std::fs::write(&archive, b"archive").unwrap();
        assert!(validate_archive_move(&archive, std::slice::from_ref(&archive)).is_err());
        assert!(
            validate_archive_move(&source.join("new.7z"), std::slice::from_ref(&source)).is_err()
        );
        assert!(validate_archive_move(&archive, std::slice::from_ref(&source)).is_ok());
        assert!(
            validate_archive_move(&directory.join("new.7z"), std::slice::from_ref(&source)).is_ok()
        );
        assert_eq!(std::fs::read(&archive).unwrap(), b"archive");
        assert!(source.is_dir());
        std::fs::remove_file(archive).unwrap();
        std::fs::remove_dir(source).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn drop_on_folder_copies_without_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action =
            resolve_drop(false, panel_path, Some(("docs", true)), &sources, false).unwrap();
        assert_eq!(action, DropAction::CopyInto(panel_path.join("docs")));
    }

    #[test]
    fn drop_on_folder_moves_with_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action = resolve_drop(false, panel_path, Some(("docs", true)), &sources, true).unwrap();
        assert_eq!(action, DropAction::MoveInto(panel_path.join("docs")));
    }

    #[test]
    fn drop_on_archive_adds_without_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action = resolve_drop(
            false,
            panel_path,
            Some(("backup.7z", false)),
            &sources,
            false,
        )
        .unwrap();
        assert_eq!(
            action,
            DropAction::AddToArchive {
                archive_path: panel_path.join("backup.7z"),
                move_files: false,
            }
        );
    }

    #[test]
    fn drop_on_archive_moves_with_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action =
            resolve_drop(false, panel_path, Some(("data.zip", false)), &sources, true).unwrap();
        assert_eq!(
            action,
            DropAction::AddToArchive {
                archive_path: panel_path.join("data.zip"),
                move_files: true,
            }
        );
    }

    #[test]
    fn drop_inside_archive_adds_files() {
        let panel_path = Path::new("work").join("archive.7z");
        let sources = vec![Path::new("other").join("file.txt")];
        let action = resolve_drop(true, &panel_path, None, &sources, false).unwrap();
        assert_eq!(
            action,
            DropAction::AddToArchive {
                archive_path: Path::new("work").join("archive.7z"),
                move_files: false,
            }
        );
    }

    #[test]
    fn drop_archive_onto_itself_is_refused() {
        let panel_path = Path::new("work");
        let self_archive = panel_path.join("archive.7z");
        let sources = vec![self_archive];
        let err = resolve_drop(
            false,
            panel_path,
            Some(("archive.7z", false)),
            &sources,
            false,
        )
        .unwrap_err();
        assert_eq!(err, DropError::CannotArchiveSelf);
    }

    #[test]
    fn drop_already_in_folder_is_refused() {
        let panel_path = Path::new("work");
        let sources = vec![panel_path.join("file.txt")];
        let err = resolve_drop(false, panel_path, None, &sources, false).unwrap_err();
        assert_eq!(err, DropError::AlreadyInTargetFolder);
    }

    #[test]
    fn drop_on_read_only_archive_explains_why_add_is_refused() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let err = resolve_drop(
            false,
            panel_path,
            Some(("data.tar", false)),
            &sources,
            false,
        )
        .unwrap_err();
        assert_eq!(err, DropError::ArchiveEditUnsupported);

        let open_tar = panel_path.join("data.tar");
        let err = resolve_drop(true, &open_tar, None, &sources, false).unwrap_err();
        assert_eq!(err, DropError::ArchiveEditUnsupported);
    }

    #[test]
    fn adding_into_archive_subfolder_detects_existing_target() {
        let sources = vec![PathBuf::from("work").join("a.txt")];
        let existing = vec!["docs/a.txt".to_string(), "docs/old.txt".to_string()];
        assert_eq!(
            archive_collision("docs/", &sources, &existing).as_deref(),
            Some("docs/a.txt")
        );
        assert!(archive_collision("docs/img/", &sources, &existing).is_none());
        assert!(archive_collision("", &sources, &existing).is_none());

        let root_sources = vec![PathBuf::from("work").join("root.txt")];
        let root_existing = vec!["root.txt".to_string()];
        assert_eq!(
            archive_collision("", &root_sources, &root_existing).as_deref(),
            Some("root.txt")
        );
    }
}

// ── fsutil ──
pub(crate) fn open_failure(name: &str, error: &str) -> String {
    let reason = error
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("ERROR: "))
        .unwrap_or_else(|| error.trim());
    format!("«{name}» не открывается как архив: {reason}")
}

/// Лежит ли файл в этом каталоге.
///
/// Сравниваем канонические пути: перетащенный путь приходит абсолютным, а
/// открытый каталог мог быть передан относительным (`.\target\smoke`).
pub(crate) fn parent_is(path: &std::path::Path, dir: &std::path::Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    match (std::fs::canonicalize(parent), std::fs::canonicalize(dir)) {
        (Ok(parent), Ok(dir)) => parent == dir,
        _ => parent == dir,
    }
}

/// Лежит ли путь внутри рабочей папки проекта (включая её саму).
///
/// Сравниваем лексически нормализованные абсолютные пути: цель может ещё не
/// существовать (ввод в адресной строке), поэтому `canonicalize` не годится.
/// Симлинки не раскрываются — для предупреждения этого достаточно.
pub(crate) fn path_inside_root(root: &std::path::Path, target: &std::path::Path) -> bool {
    let root = normalize_path(root);
    let target = normalize_path(target);
    let mut root_parts = root.components();
    let mut target_parts = target.components();
    loop {
        match (root_parts.next(), target_parts.next()) {
            (None, _) => return true,
            (Some(_), None) => return false,
            (Some(root), Some(target)) if component_eq(root.as_os_str(), target.as_os_str()) => {}
            _ => return false,
        }
    }
}

fn normalize_path(path: &std::path::Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn component_eq(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// Суммарный размер и число файлов под путями источников.
///
/// Нужно окну прогресса: 7z в CLI сообщает только процент, а «Всего»/«Скорость»
/// без объёма не посчитать. Обход идёт в фоновом потоке — на UI это заморозило бы
/// окно, а 7z всё равно пройдёт по тем же каталогам. Отмена проверяется на
/// каждом шаге: иначе после «Отмены» ещё долго считали бы дерево.
pub(crate) fn scan_totals(
    paths: &[PathBuf],
    cancelled: &std::sync::atomic::AtomicBool,
) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    for path in paths {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        scan_path(path, &mut bytes, &mut files, cancelled);
    }
    (bytes, files)
}

pub(crate) fn scan_path(
    path: &std::path::Path,
    bytes: &mut u64,
    files: &mut u64,
    cancelled: &std::sync::atomic::AtomicBool,
) {
    if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // symlink_metadata, а не metadata: в ссылку не заходим, иначе junction
    // в Windows может увести обход по кругу.
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        *files += 1;
        return;
    }
    if meta.is_file() {
        *bytes += meta.len();
        *files += 1;
        return;
    }
    if meta.is_dir()
        && let Ok(entries) = std::fs::read_dir(path)
    {
        for entry in entries.flatten() {
            scan_path(&entry.path(), bytes, files, cancelled);
        }
    }
}

/// Находит рабочий 7-Zip. Блокирующая (при первом вызове — `7z i`):
/// звать из фонового потока.
pub(crate) fn resolve_tool() -> Result<archiver_core::ResolvedTool, String> {
    Locator::for_current_exe()
        .map_err(|err| err.to_string())
        .and_then(|locator| {
            locator
                .resolve()
                .map_err(|err| format!("7-Zip недоступен: {err}"))
        })
}

/// Листинг архива через найденный 7-Zip.
///
/// Отдельной функцией, а не методом окна: её зовут и обычная загрузка (`reload`),
/// и вход в архив по Enter, которому нужно узнать об ошибке до переезда.
pub(crate) fn read_archive(
    path: &std::path::Path,
    cancelled: &AtomicBool,
) -> Result<Listing, String> {
    let tool = resolve_tool()?;
    list_archive_cancellable(&tool.info.exe, path, cancelled)
        .map_err(|err| format!("не удалось открыть архив: {err}"))
}

/// Содержимое панели, прочитанное с диска/из архива.
pub(crate) struct PanelRead {
    pub entries: Vec<Entry>,
    pub kind: Option<String>,
    pub encrypted: bool,
    pub is_archive: bool,
    /// Неполный листинг: часть записей 7z прочитать не смог.
    pub incomplete: bool,
    pub warning: Option<String>,
}

/// Блокирующее чтение содержимого панели: каталог или архив (`7z i` + `7z l`).
/// Звать ТОЛЬКО из фонового потока — на UI это заморозило бы окно.
pub(crate) fn read_panel(
    path: &std::path::Path,
    cancelled: &AtomicBool,
) -> Result<PanelRead, String> {
    if path.is_dir() {
        let entries =
            list_dir(path).map_err(|err| format!("не удалось прочитать каталог: {err}"))?;
        Ok(PanelRead {
            entries,
            kind: None,
            encrypted: false,
            is_archive: false,
            incomplete: false,
            warning: None,
        })
    } else {
        let listing = read_archive(path, cancelled)?;
        let warning = listing.incomplete.then(|| {
            if listing.warnings.trim().is_empty() {
                "Список архива может быть неполным".to_string()
            } else {
                format!("Список архива может быть неполным: {}", listing.warnings)
            }
        });
        Ok(PanelRead {
            entries: listing.entries,
            kind: listing.kind,
            encrypted: listing.encrypted,
            is_archive: true,
            incomplete: listing.incomplete,
            warning,
        })
    }
}

/// Отображает путь в адресной строке без потери не-UTF-8 байтов на Unix.
/// `%` кодируется как `%25`, чтобы обратное преобразование было однозначным.
pub(crate) fn encode_address_path(path: &std::path::Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        encode_address_bytes(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        path.display().to_string()
    }
}

#[cfg(unix)]
fn encode_address_bytes(bytes: &[u8]) -> String {
    let mut encoded = String::new();
    let mut offset = 0;
    while offset < bytes.len() {
        match std::str::from_utf8(&bytes[offset..]) {
            Ok(valid) => {
                encoded.push_str(&valid.replace('%', "%25"));
                break;
            }
            Err(error) => {
                let valid_len = error.valid_up_to();
                if valid_len > 0 {
                    let valid = std::str::from_utf8(&bytes[offset..offset + valid_len])
                        .expect("valid_up_to guarantees valid UTF-8");
                    encoded.push_str(&valid.replace('%', "%25"));
                    offset += valid_len;
                    continue;
                }
                encoded.push_str(&format!("%{:02X}", bytes[offset]));
                offset += 1;
            }
        }
    }
    encoded
}

fn decode_address_path(address: &str) -> PathBuf {
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        let raw = address.as_bytes();
        let mut bytes = Vec::with_capacity(raw.len());
        let mut offset = 0;
        while offset < raw.len() {
            if raw[offset] == b'%'
                && offset + 2 < raw.len()
                && let (Some(high), Some(low)) =
                    (hex_digit(raw[offset + 1]), hex_digit(raw[offset + 2]))
            {
                bytes.push((high << 4) | low);
                offset += 3;
                continue;
            }
            let character = address[offset..]
                .chars()
                .next()
                .expect("offset is within the UTF-8 string");
            let mut buffer = [0; 4];
            bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            offset += character.len_utf8();
        }
        PathBuf::from(OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(address)
    }
}

#[cfg(unix)]
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Разбирает введённый адрес относительно базы панели: каталог или архив
/// с подкаталогом. Блокирующая (метаданные ФС) — звать из фонового потока.
pub(crate) fn resolve_address(
    base: &std::path::Path,
    address: &str,
) -> Result<(PathBuf, String), String> {
    let address = clean_address_text(address);
    if address.is_empty() {
        return Err("Введите путь к папке или архиву".to_string());
    }
    let requested = base.join(decode_address_path(&address));
    if requested.is_dir() {
        let path = requested.canonicalize().map_err(|err| fs_error(&err))?;
        return Ok((path, String::new()));
    }
    let archive = requested
        .ancestors()
        .find(|path| path.is_file())
        .ok_or_else(|| "Папка или архив не найдены".to_string())?;
    let prefix = requested
        .strip_prefix(archive)
        .map_err(|err| err.to_string())?
        .to_string_lossy()
        .replace('\\', "/");
    Ok((archive.to_path_buf(), prefix.trim_matches('/').to_string()))
}

/// Текст из буфера обмена пригодный для адреса.
///
/// «Копировать как путь» в Проводнике кладёт путь в кавычках, а некоторые
/// программы добавляют перевод строки. Раньше такой путь не открывался:
/// `Path::join` искал папку с кавычкой в имени. Кавычки снимаем только
/// парные, чтобы не испортить имя, которое действительно начинается с `"`.
pub(crate) fn clean_address_text(text: &str) -> String {
    let trimmed = text.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    unquoted
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect::<String>()
        .trim()
        .to_string()
}

/// Есть ли в листинге архива подкаталог `prefix` (для адреса вида `a.7z\docs`).
pub(crate) fn prefix_exists(entries: &[Entry], prefix: &str) -> bool {
    let directory = format!("{prefix}/");
    entries.iter().any(|entry| {
        let name = entry.name.replace('\\', "/");
        name.starts_with(&directory) || (entry.is_dir && name.trim_end_matches('/') == prefix)
    })
}

/// Каталог и префикс для подсказок адреса: введённый путь режем на родитель
/// и хвост. Хвостовой разделитель означает «показать содержимое этого каталога».
/// Абсолютный путь в вводе замещает базу (`Path::join` так умеет).
pub(crate) fn split_address_hint(base: &std::path::Path, value: &str) -> (PathBuf, String) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return (base.to_path_buf(), String::new());
    }
    let requested = base.join(trimmed);
    if trimmed.ends_with('\\') || trimmed.ends_with('/') {
        return (requested, String::new());
    }
    let parent = requested
        .parent()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| base.to_path_buf());
    let prefix = requested
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    (parent, prefix)
}

/// Подсказки адреса: дети каталога с префиксом, каталоги первыми, не больше 12.
/// Блокирующая (read_dir) — звать из фонового потока.
pub(crate) fn list_address_suggestions(
    dir: &std::path::Path,
    prefix: &str,
) -> Vec<(PathBuf, bool)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix_lower = prefix.to_lowercase();
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().starts_with(&prefix_lower) {
            continue;
        }
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            dirs.push((entry.path(), true));
        } else {
            files.push((entry.path(), false));
        }
    }
    dirs.sort();
    files.sort();
    dirs.extend(files);
    dirs.truncate(12);
    dirs
}

/// Хвост адреса после последнего разделителя: то, что человек уже набрал.
fn address_tail(value: &str) -> &str {
    value.rsplit(['\\', '/']).next().unwrap_or(value)
}

/// Остаток имени после набранного хвоста, без учёта регистра.
///
/// `completion_rest("Windows", "wi") == Some("ndows")`. `None` — имя не
/// начинается с хвоста; тогда подсказка не подходит.
pub(crate) fn completion_rest(name: &str, typed: &str) -> Option<String> {
    let mut chars = name.char_indices();
    let mut end = 0;
    for typed_char in typed.chars() {
        let (index, name_char) = chars.next()?;
        // `to_lowercase` у `char` понимает Unicode, поэтому «Док» дополнит
        // «Документы», а не только латиницу.
        if !name_char.to_lowercase().eq(typed_char.to_lowercase()) {
            return None;
        }
        end = index + name_char.len_utf8();
    }
    Some(name[end..].to_string())
}

/// Бледный хвост, который дополняет набранный адрес.
///
/// Если совпадений несколько, показываем их общий префикс (как shell: Tab
/// дополнит до него). Когда общего префикса нет, берём первый вариант, который
/// действительно что-то дополняет, — иначе Tab на точном имени файла молчал бы.
pub(crate) fn completion_ghost(value: &str, suggestions: &[(PathBuf, bool)]) -> Option<String> {
    if suggestions.is_empty() {
        return None;
    }
    let typed = address_tail(value);
    let rests: Vec<(String, bool)> = suggestions
        .iter()
        .filter_map(|(path, is_dir)| {
            let name = path.file_name()?.to_string_lossy();
            completion_rest(&name, typed).map(|rest| (rest, *is_dir))
        })
        .collect();
    if rests.is_empty() {
        return None;
    }
    if rests.len() == 1 {
        let (rest, is_dir) = &rests[0];
        // Точное имя файла дополнять нечем — пустой хвост не рисуем.
        return (*is_dir || !rest.is_empty()).then(|| finish_completion(rest, *is_dir));
    }
    let common = common_prefix(rests.iter().map(|(rest, _)| rest.as_str()));
    if !common.is_empty() {
        return Some(common);
    }
    // Общего продолжения нет: подсказка была бы произвольным первым именем
    // из каталога. Для адресной строки это только мешает — ждём следующего
    // символа или пользуемся выпадающим деревом папок.
    None
}

/// Каталогу добавляем разделитель: Tab сразу открывает следующий уровень.
fn finish_completion(rest: &str, is_dir: bool) -> String {
    if is_dir && !rest.ends_with(std::path::MAIN_SEPARATOR) {
        format!("{rest}{}", std::path::MAIN_SEPARATOR)
    } else {
        rest.to_string()
    }
}

/// Наибольший общий префикс строк (по байтам, с выравниванием по границе UTF-8).
fn common_prefix<'a>(mut items: impl Iterator<Item = &'a str>) -> String {
    let Some(first) = items.next() else {
        return String::new();
    };
    let mut prefix = first.to_string();
    for item in items {
        let mut len = prefix
            .bytes()
            .zip(item.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while len > 0 && !prefix.is_char_boundary(len) {
            len -= 1;
        }
        prefix.truncate(len);
        if prefix.is_empty() {
            break;
        }
    }
    prefix
}

/// Зашифрован ли архив, который мы ещё не открывали. Блокирующая: звать
/// из фонового потока. Ошибку чтения считаем как «неизвестно» — битый архив
/// проверить всё равно надо, а лишний вопрос о пароле только помешает.
pub(crate) fn probe_encrypted(archive: &std::path::Path) -> bool {
    let Ok(tool) = resolve_tool() else {
        return false;
    };
    list_archive(&tool.info.exe, archive)
        .map(|listing| listing.encrypted)
        .unwrap_or(false)
}

/// Временная папка для просмотра файла из архива: `%TEMP%\7zO…`, как в 7-Zip FM.
///
/// Имя уникально (счётчик процесса + наносекунды): два открытых файла не должны
/// затирать друг друга, а повторное открытие — попадать в старое содержимое.
pub(crate) fn temp_open_dir() -> std::io::Result<PathBuf> {
    use std::sync::atomic::AtomicU64;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("7zO{stamp:x}-{seq:x}"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Можно ли безопасно передать путь записи архиву.
///
/// Запрещаем traversal/абсолютные пути на всех ОС и символы wildcard, иначе
/// 7z может раскрыть выбранную запись как маску. Ограничения файловой системы
/// Windows применяем только при извлечении на Windows: POSIX-имена с `:`, `?`
/// или конечной точкой допустимы на Unix.
pub(crate) fn entry_path_is_safe(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') {
        return false;
    }
    let mut components: Vec<&str> = name.split('/').collect();
    if components.last() == Some(&"") {
        components.pop();
    }
    if components.is_empty()
        || components.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || part.chars().any(|ch| matches!(ch, '*' | '?' | '[' | ']'))
        })
    {
        return false;
    }
    if components[0].len() == 2
        && components[0].as_bytes()[0].is_ascii_alphabetic()
        && components[0].as_bytes()[1] == b':'
    {
        return false;
    }
    #[cfg(windows)]
    if !components.iter().all(|part| check_name(part).is_ok()) {
        return false;
    }
    true
}

/// Имя объекта для сообщений: без пути, но с запасным вариантом.
pub(crate) fn name_of(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Ошибка файловой операции по-русски и коротко.
pub(crate) fn fs_error(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::AlreadyExists => "такое имя уже занято".to_string(),
        std::io::ErrorKind::PermissionDenied => "нет прав доступа".to_string(),
        std::io::ErrorKind::NotFound => "объект не найден".to_string(),
        std::io::ErrorKind::InvalidInput => err.to_string(),
        _ => err.to_string(),
    }
}

#[cfg(test)]
mod tests_fsutil {
    use super::{
        clean_address_text, completion_ghost, completion_rest, entry_path_is_safe,
        path_inside_root, split_address_hint, temp_open_dir,
    };

    #[test]
    fn clipboard_path_drops_quotes_and_line_breaks() {
        assert_eq!(clean_address_text("  C:\\Windows  "), "C:\\Windows");
        assert_eq!(
            clean_address_text("\"C:\\Program Files\""),
            "C:\\Program Files"
        );
        assert_eq!(clean_address_text("'D:/data'\r\n"), "D:/data");
        // Парные кавычки снимаем, одиночную внутри имени не трогаем.
        assert_eq!(clean_address_text("\"C:\\a'b\""), "C:\\a'b");
    }

    #[test]
    fn workspace_root_contains_itself_and_children_only() {
        let root = std::env::temp_dir().join("archiver-workspace-root");
        assert!(path_inside_root(&root, &root));
        assert!(path_inside_root(&root, &root.join("docs")));
        assert!(path_inside_root(
            &root,
            &root.join("docs").join("..").join("file.txt")
        ));
        assert!(!path_inside_root(
            &root,
            &root.join("..").join("outside").join("file.txt")
        ));
        assert!(!path_inside_root(
            &root,
            &root.parent().unwrap().join("outside")
        ));
        // Похожее имя — не вложенный путь.
        assert!(!path_inside_root(
            &root,
            &root.with_file_name("archiver-workspace-root2")
        ));
    }

    #[test]
    fn completion_adds_rest_of_the_name_and_separator_for_directories() {
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(completion_rest("Windows", "wi").as_deref(), Some("ndows"));
        assert_eq!(completion_rest("Windows", "Wi").as_deref(), Some("ndows"));
        assert_eq!(completion_rest("Windows", "x"), None);
        assert_eq!(
            completion_rest("Документы", "док").as_deref(),
            Some("ументы")
        );
        let dir = std::path::PathBuf::from("C:/Windows");
        assert_eq!(
            completion_ghost("C:\\Wi", &[(dir.clone(), true)]),
            Some(format!("ndows{sep}"))
        );
        assert_eq!(
            completion_ghost("C:\\Windows", &[(dir, true)]),
            Some(sep.to_string())
        );
    }

    #[test]
    fn completion_uses_common_prefix_when_matches_diverge() {
        let suggestions = vec![
            (std::path::PathBuf::from("C:/Windows"), true),
            (std::path::PathBuf::from("C:/WinRAR"), true),
        ];
        // Общий хвост «n»: Tab дополнит до C:\Win.
        assert_eq!(
            completion_ghost("C:\\Wi", &suggestions).as_deref(),
            Some("n")
        );
        // Общего хвоста нет — не подставляем произвольное первое имя.
        assert_eq!(completion_ghost("C:\\Win", &suggestions), None);
    }

    #[test]
    fn completion_handles_trailing_separator_and_empty_tail() {
        let sep = std::path::MAIN_SEPARATOR;
        let child = vec![(std::path::PathBuf::from("C:/Windows/System32"), true)];
        assert_eq!(
            completion_ghost("C:\\Windows\\", &child),
            Some(format!("System32{sep}"))
        );
        assert_eq!(completion_ghost("", &child), Some(format!("System32{sep}")));
        assert_eq!(completion_ghost("C:\\x", &[]), None);
    }

    #[test]
    fn entry_paths_reject_traversal_and_unsafe_names() {
        assert!(entry_path_is_safe("readme.txt"));
        assert!(entry_path_is_safe("docs/img/photo.png"));
        assert!(!entry_path_is_safe("../evil.txt"));
        assert!(!entry_path_is_safe("docs/../../evil.txt"));
        assert!(!entry_path_is_safe("C:/evil.txt"));
        assert!(!entry_path_is_safe("/evil.txt"));
        assert!(!entry_path_is_safe("docs\\evil.txt"));
        assert!(!entry_path_is_safe("docs/./evil.txt"));
        assert!(!entry_path_is_safe("a?.txt"));
        assert!(!entry_path_is_safe("star*.log"));
        assert!(!entry_path_is_safe("docs/[a-z].txt"));
        assert!(!entry_path_is_safe("docs//empty.txt"));
        assert!(!entry_path_is_safe(""));
        #[cfg(unix)]
        {
            assert!(entry_path_is_safe("colon:name.txt"));
            assert!(entry_path_is_safe("trail."));
            assert!(entry_path_is_safe("CON"));
        }
        #[cfg(windows)]
        {
            assert!(!entry_path_is_safe("colon:name.txt"));
            assert!(!entry_path_is_safe("trail."));
            assert!(!entry_path_is_safe("CON"));
        }
    }

    #[test]
    fn temp_open_dirs_are_unique_and_created() {
        let first = temp_open_dir().expect("временная папка создаётся");
        let second = temp_open_dir().expect("временная папка создаётся");
        assert_ne!(first, second);
        assert!(first.is_dir());
        assert!(second.is_dir());
        assert!(first.starts_with(std::env::temp_dir()));
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn address_hint_splits_parent_and_prefix() {
        let base = std::path::Path::new("C:/base");
        // Пустой ввод — содержимое базы.
        assert_eq!(
            split_address_hint(base, ""),
            (base.to_path_buf(), String::new())
        );
        // Хвост — префикс имени в родителе.
        let (dir, prefix) = split_address_hint(base, "sub/na");
        assert_eq!(dir, base.join("sub"));
        assert_eq!(prefix, "na");
        // Хвостовой разделитель — содержимое введённого каталога.
        let (dir, prefix) = split_address_hint(base, "sub\\");
        assert_eq!(dir, base.join("sub"));
        assert!(prefix.is_empty());
        // Абсолютный путь замещает базу.
        let (dir, prefix) = split_address_hint(base, "D:/other/fo");
        assert_eq!(dir, std::path::Path::new("D:/other"));
        assert_eq!(prefix, "fo");
    }
}

// ── shell ──
#[derive(Clone, Copy)]
pub(crate) enum ShellVerb {
    Open,
    Edit,
    Properties,
}

/// Открывает путь системной оболочкой.
///
/// `windows`-крейт не тянем (`unsafe` запрещён правилами), поэтому через
/// PowerShell: `Start-Process` — это ShellExecute, свойства — через
/// `Shell.Application`. Действие редкое и по нажатию, лишние 200–300 мс на
/// запуск PowerShell не заметны.
pub(crate) fn shell_open(path: &Path, verb: ShellVerb) -> std::io::Result<std::process::Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let quoted = path.display().to_string().replace('\'', "''");
        let script = match verb {
            ShellVerb::Open => format!("Start-Process -FilePath '{quoted}'"),
            // Если у типа файла нет глагола Edit, Windows открывает программу
            // по умолчанию — ровно как проводник (F3 и F4 тогда совпадают).
            ShellVerb::Edit => format!(
                "try {{ Start-Process -FilePath '{quoted}' -Verb Edit -ErrorAction Stop }} \
                 catch {{ Start-Process -FilePath '{quoted}' }}"
            ),
            // Свойства: глагол `properties` через Shell.Application на части
            // сборок Windows не показывает диалог. Рабочий путь — ShellExecuteEx
            // с SEE_MASK_INVOKEIDLIST; собираем вызов в PowerShell (без unsafe).
            ShellVerb::Properties => PROPERTIES_SCRIPT.replace("__PATH__", &quoted),
        };

        let mut command = std::process::Command::new("powershell");
        // `-EncodedCommand` вместо `-Command`: скрипт с кавычками и here-string
        // переживает передачу аргументом без экранирования, которое PowerShell
        // и Windows понимают по-разному.
        let encoded = powershell_encoded(&script);
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded,
        ]);
        command.creation_flags(CREATE_NO_WINDOW);
        command.spawn()
    }
    #[cfg(not(windows))]
    {
        if !matches!(verb, ShellVerb::Open) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "на этой платформе доступно только открытие",
            ));
        }
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(program).arg(path).spawn()
    }
}

/// Кодирует PowerShell-скрипт для `-EncodedCommand`: UTF-16LE и Base64.
#[cfg(windows)]
pub(crate) fn powershell_encoded(script: &str) -> String {
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64(&bytes)
}

#[cfg(windows)]
pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((triple >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((triple >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(triple & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// PowerShell-скрипт для системного диалога свойств.
///
/// `ShellExecuteEx` с `SEE_MASK_INVOKEIDLIST` (0x0C) — способ показать штатные
/// свойства файла без `unsafe` и без `windows`-крейта: `Add-Type` компилирует
/// крошечную обёртку в памяти. Глагол `properties` через `Shell.Application`
/// на части сборок Windows молчит, поэтому здесь P/Invoke.
#[cfg(windows)]
const PROPERTIES_SCRIPT: &str = r#"$src = @"
using System;
using System.Runtime.InteropServices;
public static class ArchiverShell {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct SEI {
        public int cbSize; public uint fMask; public IntPtr hwnd;
        public string lpVerb; public string lpFile; public string lpParameters; public string lpDirectory;
        public int nShow; public IntPtr hInstApp; public IntPtr lpIDList; public string lpClass;
        public IntPtr hkeyClass; public uint dwHotKey; public IntPtr hIcon; public IntPtr hProcess;
    }
    [DllImport("shell32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool ShellExecuteEx(ref SEI info);
    public static bool ShowProperties(string path) {
        var info = new SEI();
        info.cbSize = Marshal.SizeOf(typeof(SEI));
        info.fMask = 0x0000000C;
        info.lpVerb = "properties";
        info.lpFile = path;
        info.nShow = 1;
        return ShellExecuteEx(ref info);
    }
}
"@
Add-Type -TypeDefinition $src
if (-not [ArchiverShell]::ShowProperties('__PATH__')) { exit 1 }
"#;

#[cfg(all(test, windows))]
mod tests_shell {
    use super::{base64, powershell_encoded};

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn powershell_encoding_is_utf16_le() {
        // 'A' в UTF-16LE — 0x41 0x00, в base64 это «QQA=».
        assert_eq!(powershell_encoded("A"), "QQA=");
    }
}

// ── picker ──
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerTarget {
    Transfer,
    Extract,
    /// «…» у поля «Архив»: выбираем папку, имя файла остаётся прежним.
    CreateArchive,
}

/// Дерево каталогов для выбора папки (модель): куда вернуть выбор и что уже
/// прочитано с диска. Состояние дерева кита живёт в GUI (shell).
pub(crate) struct FolderPicker {
    pub(crate) target: PickerTarget,
    /// Какие узлы развёрнуты. Дети читаются только для них — иначе обход
    /// всего диска на каждое открытие.
    pub(crate) expanded: BTreeSet<PathBuf>,
    /// Поколение пересборки: устаревший фоновый результат не применяется.
    pub(crate) generation: u64,
    /// Что выделить после первой загрузки (стартовый каталог, путь строкой).
    pub(crate) pending_select: Option<String>,
}

/// Выпадающее дерево папок у адресной строки (модель): клик по узлу сразу
/// переходит в папку, а не ждёт «ОК». Сканирование и раскрытие общие с picker.
pub(crate) struct AddressDropdown {
    pub(crate) panel: usize,
    pub(crate) expanded: BTreeSet<PathBuf>,
    pub(crate) generation: u64,
    pub(crate) pending_select: Option<String>,
}

/// Корни дерева папок — диски (Windows) или корень файловой системы (Unix).
#[cfg(windows)]
pub(crate) fn drive_roots() -> Vec<PathBuf> {
    (b'C'..=b'Z')
        .map(|letter| format!("{}:\\", letter as char))
        .filter(|path| Path::new(path).is_dir())
        .map(PathBuf::from)
        .collect()
}

#[cfg(not(windows))]
pub(crate) fn drive_roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

pub(crate) fn folder_has_children(path: &Path) -> bool {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        })
        .unwrap_or(false)
}

pub(crate) fn folder_children(path: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort_by_key(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    dirs
}

pub(crate) fn folder_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Узел дерева: у развёрнутого — настоящие дети, у свёрнутого — заглушка.
///
/// Кит считает папкой только узел с детьми (`TreeItem::is_folder`), а читать
/// весь диск на открытии нельзя. Поэтому у свёрнутой папки лежит один погашенный
/// ребёнок «…»: он даёт стрелку и раскрытие, а при `Expanded` заменяется детьми.
///
/// Scan-представление отдельно от `TreeItem`: китовый узел содержит `Rc`
/// и не пересекает потоки, а обход диска должен идти в фоне.
pub(crate) struct FolderNode {
    pub(crate) path: PathBuf,
    pub(crate) expanded: bool,
    pub(crate) children: Vec<FolderNode>,
    pub(crate) has_children: bool,
}

pub(crate) fn scan_folder(path: &Path, expanded: &BTreeSet<PathBuf>) -> FolderNode {
    if expanded.contains(path) {
        FolderNode {
            path: path.to_path_buf(),
            expanded: true,
            children: folder_children(path)
                .into_iter()
                .map(|child| scan_folder(&child, expanded))
                .collect(),
            has_children: false,
        }
    } else {
        FolderNode {
            path: path.to_path_buf(),
            expanded: false,
            children: Vec::new(),
            has_children: folder_has_children(path),
        }
    }
}

/// Корни дерева и всё, что развёрнуто под ними. Блокирующая: звать из фона.
pub(crate) fn scan_tree(expanded: &BTreeSet<PathBuf>) -> Vec<FolderNode> {
    drive_roots()
        .into_iter()
        .map(|root| scan_folder(&root, expanded))
        .collect()
}

/// Путь без verbatim-префикса `\\?\`: в поле «Архив» он не нужен, а 7z
/// прекрасно работает и с обычным путём.
pub(crate) fn strip_verbatim_path(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub(crate) fn display_path(path: &Path) -> String {
    strip_verbatim_path(path).display().to_string()
}
