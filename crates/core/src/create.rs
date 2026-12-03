//! Создание архива через `7z a`.
//!
//! Что умеем: форматы 7z/tar/wim/zip, уровень 0…9, метод, словарь, размер
//! слова, solid-блок, число потоков, пароль (с шифрованием имён и выбором
//! метода), разбиение на тома, режим путей, параметры метода, сжатие открытых
//! на запись файлов и удаление исходников после сжатия.
//!
//! Настройка `None`/`Auto` — это отсутствие флага: 7z берёт родное значение
//! формата. Диалог показывает вычисленное «Авто» отдельно, но передаёт только
//! явный выбор.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::run::{Progress, RunError, failure_reason, run_7z};

/// Уровень сжатия 7-Zip: 0 (без сжатия) … 9 (максимум). Пользователь видит
/// привычную шкалу, в аргументы уходит `-mx=N`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Level(u8);

impl Level {
    pub const STORE: Self = Self(0);
    pub const FASTEST: Self = Self(1);
    pub const FAST: Self = Self(3);
    pub const NORMAL: Self = Self(5);
    pub const MAXIMUM: Self = Self(7);
    pub const ULTRA: Self = Self(9);

    pub const fn new(value: u8) -> Self {
        Self(if value > 9 { 9 } else { value })
    }

    pub const fn value(self) -> u8 {
        self.0
    }

    /// Подпись в выпадающем списке, как в 7-Zip: у чётных уровней подписи нет.
    pub fn label_ru(self) -> Option<&'static str> {
        match self.0 {
            0 => Some("Без сжатия"),
            1 => Some("Скоростной"),
            3 => Some("Быстрый"),
            5 => Some("Нормальный"),
            7 => Some("Максимальный"),
            9 => Some("Ультра"),
            _ => None,
        }
    }

    pub fn option_label(self) -> String {
        match self.label_ru() {
            Some(label) => format!("{} - {label}", self.0),
            None => self.0.to_string(),
        }
    }
}

/// Как хранить пути в архиве — «Пути к файлам» в диалоге 7-Zip.
///
/// Это не режим извлечения: у создания 7z понимает `-spf[2]`, а «без путей»
/// там нет — относительный путь и есть самый короткий вариант.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CreatePathMode {
    /// Без флага: 7z хранит путь относительно рабочего каталога.
    #[default]
    Relative,
    /// `-spf2`: полный путь без буквы диска.
    Full,
    /// Устаревший API-вариант: как `Full`, абсолютные пути не создаём, чтобы
    /// полученный архив оставался безопасно открываемым.
    Absolute,
}

impl CreatePathMode {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Relative => "Относительные пути",
            Self::Full => "Полные пути",
            Self::Absolute => "Полные пути",
        }
    }
}

/// Метод шифрования пароля. 7z всегда AES-256, zip умеет и совместимый
/// ZipCrypto — в диалоге 7-Zip это отдельный список.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionMethod {
    Aes256,
    ZipCrypto,
}

impl EncryptionMethod {
    /// Значение для `-mem=`.
    pub fn id(self) -> &'static str {
        match self {
            Self::Aes256 => "AES256",
            Self::ZipCrypto => "ZipCrypto",
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Aes256 => "AES-256",
            Self::ZipCrypto => "ZipCrypto",
        }
    }
}

/// Формат создаваемого архива.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    SevenZip,
    Zip,
    Tar,
    Wim,
}

impl ArchiveFormat {
    /// Значение для `-t`.
    pub fn id(self) -> &'static str {
        match self {
            Self::SevenZip => "7z",
            Self::Zip => "zip",
            Self::Tar => "tar",
            Self::Wim => "wim",
        }
    }

    pub fn extension(self) -> &'static str {
        self.id()
    }

    /// Формат по расширению имени. Неизвестное расширение — 7z, как в диалоге
    /// «Добавить к архиву» по умолчанию.
    pub fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("zip") => Self::Zip,
            Some("tar") => Self::Tar,
            Some("wim") => Self::Wim,
            _ => Self::SevenZip,
        }
    }

    pub fn methods(self) -> &'static [Method] {
        match self {
            Self::SevenZip => &SEVENZIP_METHODS,
            Self::Zip => &ZIP_METHODS,
            Self::Tar => &TAR_METHODS,
            Self::Wim => &[],
        }
    }

    /// Метод, который 7z выберет сам, если пользователь оставил «Авто».
    pub fn default_method(self) -> Option<Method> {
        match self {
            Self::SevenZip => Some(Method::Lzma2),
            Self::Zip => Some(Method::Deflate),
            Self::Tar => Some(Method::Gnu),
            Self::Wim => None,
        }
    }

    pub fn supports_levels(self) -> bool {
        matches!(self, Self::SevenZip | Self::Zip)
    }

    pub fn supports_solid(self) -> bool {
        matches!(self, Self::SevenZip)
    }

    pub fn supports_threads(self) -> bool {
        matches!(self, Self::SevenZip | Self::Zip)
    }

    pub fn supports_encryption(self) -> bool {
        matches!(self, Self::SevenZip | Self::Zip)
    }

    pub fn supports_encrypt_names(self) -> bool {
        matches!(self, Self::SevenZip)
    }

    pub fn supports_volume(self) -> bool {
        // 7-Zip умеет резать любой создаваемый формат.
        true
    }
}

const SEVENZIP_METHODS: [Method; 7] = [
    Method::Lzma2,
    Method::Lzma,
    Method::Ppmd,
    Method::BZip2,
    Method::Deflate,
    Method::Deflate64,
    Method::Store,
];
const ZIP_METHODS: [Method; 5] = [
    Method::Deflate,
    Method::Deflate64,
    Method::BZip2,
    Method::Lzma,
    Method::Ppmd,
];
const TAR_METHODS: [Method; 2] = [Method::Gnu, Method::Posix];

/// Размер сплошного блока (`-ms`). `Auto` — флаг не передаётся, 7z решает сам.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockSize {
    Auto,
    /// «По размеру файла», `-ms=off`.
    Off,
    /// «Непрерывный», `-ms=on`.
    Full,
    Size(u64),
}

/// Метод сжатия внутри 7z. В аргументы уходит `-m0=<id>`.
///
/// Список — методы самого 7z, а не абстракция: у каждого свои ограничения
/// (словарь есть только у LZMA/LZMA2), и врать интерфейсом про «любой метод»
/// не надо. `Store` — 7-Zip называет его `copy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Lzma2,
    Lzma,
    Ppmd,
    BZip2,
    Deflate,
    Deflate64,
    Store,
    /// Вариант tar: GNU. В CLI это `-mm=GNU`, а не `-m0`.
    Gnu,
    /// Вариант tar: POSIX/pax.
    Posix,
}

impl Method {
    /// Значение для `-m0=` (для tar — для `-mm=`).
    pub fn id(self) -> &'static str {
        match self {
            Self::Lzma2 => "lzma2",
            Self::Lzma => "lzma",
            Self::Ppmd => "ppmd",
            Self::BZip2 => "bzip2",
            Self::Deflate => "deflate",
            Self::Deflate64 => "deflate64",
            Self::Store => "copy",
            Self::Gnu => "GNU",
            Self::Posix => "POSIX",
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Lzma2 => "LZMA2",
            Self::Lzma => "LZMA",
            Self::Ppmd => "PPMd",
            Self::BZip2 => "BZip2",
            Self::Deflate => "Deflate",
            Self::Deflate64 => "Deflate64",
            Self::Store => "Copy",
            Self::Gnu => "GNU",
            Self::Posix => "POSIX",
        }
    }

    /// Понимает ли метод размер словаря (`-md`). У Deflate/Copy/tar его нет;
    /// у BZip2 и PPMd в диалоге 7-Zip словарь есть.
    pub fn has_dictionary(self) -> bool {
        matches!(self, Self::Lzma2 | Self::Lzma | Self::Ppmd | Self::BZip2)
    }

    /// Есть ли у метода настраиваемый размер слова (`-mfb`).
    pub fn has_order(self) -> bool {
        matches!(
            self,
            Self::Lzma2 | Self::Lzma | Self::Ppmd | Self::Deflate | Self::Deflate64
        )
    }
}

#[derive(Debug, Clone)]
pub struct CreateRequest {
    pub destination: PathBuf,
    /// Что кладём в архив: файлы и каталоги как есть.
    pub sources: Vec<PathBuf>,
    pub format: ArchiveFormat,
    pub level: Level,
    /// `None` — «Авто»: `-m0` не передаётся, формат выберет родной метод.
    pub method: Option<Method>,
    /// Размер словаря в байтах (`-md`). `None` — как решит 7z.
    pub dictionary: Option<u64>,
    /// Размер слова (`-mfb` / `-m0=…:o=`). `None` — как решит 7z.
    pub order: Option<u32>,
    /// Сплошной блок (`-ms`). `Auto` — как решит 7z.
    pub block_size: BlockSize,
    /// Число потоков (`-mmt=N`). `None` — все ядра.
    pub threads: Option<u32>,
    /// `-spf` / `-spf2`: как хранить пути в архиве.
    pub path_mode: CreatePathMode,
    /// `-ssw`: сжимать файлы, открытые на запись.
    pub compress_open: bool,
    /// `-sdel`: удалить исходники после успешного сжатия.
    pub delete_after: bool,
    /// Пароль для шифрования содержимого.
    pub password: Option<String>,
    /// Метод шифрования (`-mem=`). `None` — родной для формата (7z — AES-256,
    /// zip — ZipCrypto).
    pub encryption: Option<EncryptionMethod>,
    /// Шифрование имён файлов (`-mhe=on`): только 7z и с непустым паролем.
    pub encrypt_names: bool,
    /// Размер тома: `-v100m`, `-v1g`. Пусто — один файл.
    pub volume: Option<String>,
    /// Дополнительные параметры метода из поля «Параметры»: как в 7-Zip,
    /// каждый токен уходит через `-m` (`mt=4` → `-mmt=4`).
    pub params: Option<String>,
}

fn normalized_path(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut existing = absolute.as_path();
    let mut suffix = Vec::new();
    let canonical = loop {
        match existing.canonicalize() {
            Ok(path) => break path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                suffix.push(existing.file_name()?.to_os_string());
                existing = existing.parent()?;
            }
            Err(_) => return None,
        }
    };
    let mut normalized = canonical;
    for component in suffix.into_iter().rev() {
        normalized.push(component);
    }
    Some(normalized)
}

fn destination_is_inside_source(destination: &Path, sources: &[PathBuf]) -> bool {
    let Some(destination) = normalized_path(destination) else {
        return false;
    };
    sources
        .iter()
        .filter_map(|source| source.canonicalize().ok())
        .any(|source| destination.starts_with(source))
}

impl CreateRequest {
    pub fn new(destination: impl Into<PathBuf>, sources: Vec<PathBuf>) -> Self {
        let destination = destination.into();
        Self {
            format: ArchiveFormat::from_path(&destination),
            destination,
            sources,
            level: Level::NORMAL,
            method: None,
            dictionary: None,
            order: None,
            block_size: BlockSize::Auto,
            threads: None,
            path_mode: CreatePathMode::Relative,
            compress_open: false,
            delete_after: false,
            password: None,
            encryption: None,
            encrypt_names: false,
            volume: None,
            params: None,
        }
    }

    pub fn validate(&self) -> Result<(), CreateError> {
        if destination_is_inside_source(&self.destination, &self.sources) {
            return Err(CreateError::InvalidInput(
                "Архив назначения находится внутри упаковываемого источника; это может вложить архив в самого себя. Выберите другой путь."
                    .to_string(),
            ));
        }
        if self.password.is_some() && !self.format.supports_encryption() {
            return Err(CreateError::InvalidInput(format!(
                "Формат {} не поддерживает шифрование.",
                self.format.id()
            )));
        }
        if !self.encrypt_names {
            return Ok(());
        }
        if self.password.as_deref().is_none_or(str::is_empty) {
            return Err(CreateError::InvalidInput(
                "Для шифрования имён файлов требуется непустой пароль.".to_string(),
            ));
        }
        if !self.format.supports_encrypt_names() {
            return Err(CreateError::InvalidInput(
                "Этот формат не поддерживает шифрование имён файлов. Используйте формат 7z."
                    .to_string(),
            ));
        }
        Ok(())
    }

    pub fn is_zip(&self) -> bool {
        self.format == ArchiveFormat::Zip
    }
}

#[derive(Debug, Clone)]
pub struct CreateSummary {
    pub code: i32,
    pub warnings: String,
    pub cancelled: bool,
}

#[derive(Debug)]
pub enum CreateError {
    InvalidInput(String),
    Spawn(std::io::Error),
    Io(std::io::Error),
    Failed {
        code: i32,
        stderr: String,
        diagnostics: Vec<String>,
    },
}

impl std::fmt::Display for CreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(message) => f.write_str(message),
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

impl std::error::Error for CreateError {}

/// Размер для 7z: 7-Zip не принимает голые байты в `-md`/`:mem=`/`-ms=`.
/// Отдаём самую крупную единицу, которая делит значение нацело.
fn size_arg(bytes: u64) -> String {
    if bytes.is_multiple_of(1 << 30) {
        format!("{}g", bytes >> 30)
    } else if bytes.is_multiple_of(1 << 20) {
        format!("{}m", bytes >> 20)
    } else if bytes.is_multiple_of(1 << 10) {
        format!("{}k", bytes >> 10)
    } else {
        format!("{bytes}b")
    }
}

/// `utf8_console` — есть ли у 7z `-sccUTF-8` (с 21.07): без него имена файлов
/// в прогрессе приходят в системной кодировке и ломаются.
pub fn build_args(request: &CreateRequest, utf8_console: bool) -> Vec<OsString> {
    // Переключатели идут первыми, `--` отделяет их от имён. Без `--` архив
    // с именем на дефис (`-dash.7z`) 7z принимает за переключатель и падает
    // с «Command Line Error» (код 7).
    let mut args = vec![OsString::from("a")];
    let format = request.format;
    args.push(format!("-t{}", format.id()).into());
    let level = if format.supports_levels() {
        request.level.value()
    } else {
        0
    };
    args.push(format!("-mx={level}").into());

    // «Авто» — это отсутствие флага: 7z сам выберет родной метод формата.
    // Явный метод уходит только если он этому формату подходит.
    let method = if format.supports_levels() && request.level == Level::STORE {
        None
    } else {
        request
            .method
            .filter(|method| format.methods().contains(method))
    };
    if let Some(method) = method {
        if format == ArchiveFormat::Tar {
            args.push(format!("-mm={}", method.id()).into());
        } else if format != ArchiveFormat::Wim {
            let dictionary = request.dictionary.filter(|_| method.has_dictionary());
            let order = request.order.filter(|_| method.has_order());
            let mut spec = method.id().to_string();
            if method == Method::Ppmd {
                // У PPMd словарь и порядок — свойства метода, а не отдельные
                // `-md/-mfb`: `-m0=ppmd:mem=16m:o=32`.
                if let Some(dictionary) = dictionary {
                    spec.push_str(&format!(":mem={}", size_arg(dictionary)));
                }
                if let Some(order) = order {
                    spec.push_str(&format!(":o={order}"));
                }
            } else {
                if let Some(dictionary) = dictionary {
                    args.push(format!("-md{}", size_arg(dictionary)).into());
                }
                if let Some(order) = order {
                    args.push(format!("-mfb{order}").into());
                }
            }
            args.push(format!("-m0={spec}").into());
        }
    }

    if format.supports_solid() {
        match request.block_size {
            BlockSize::Auto => {}
            BlockSize::Off => args.push("-ms=off".into()),
            BlockSize::Full => args.push("-ms=on".into()),
            BlockSize::Size(bytes) => args.push(format!("-ms={}", size_arg(bytes)).into()),
        }
    }

    if format.supports_threads()
        && let Some(threads) = request.threads
    {
        args.push(format!("-mmt={threads}").into());
    }

    match request.path_mode {
        CreatePathMode::Relative => {}
        CreatePathMode::Full => args.push("-spf2".into()),
        // `-spf` сохраняет ведущий корень/диск, из-за чего наша защита
        // traversal отвергает созданные записи. Legacy Absolute безопасно
        // сводим к `-spf2`, который оставляет относительный путь.
        CreatePathMode::Absolute => args.push("-spf2".into()),
    }
    if request.compress_open {
        args.push("-ssw".into());
    }
    if request.delete_after {
        args.push("-sdel".into());
    }

    if let Some(password) = &request.password {
        // Пароль в аргументах виден в списке процессов; stdin 7z не читает.
        // Риск принят осознанно — см. doc/gotchas.md.
        args.push(format!("-p{password}").into());
        if let Some(encryption) = request.encryption {
            args.push(format!("-mem={}", encryption.id()).into());
        }
        if request.encrypt_names {
            args.push("-mhe=on".into());
        }
    }

    // «Параметры» — свойства метода, как в 7-Zip GUI: поле принимает
    // `mt=4 qs` или уже готовое `-m0=lzma2`. Пустые токены пропускаем.
    if let Some(params) = &request.params {
        for token in params.split_whitespace() {
            let token = token
                .strip_prefix("-m")
                .or_else(|| token.strip_prefix('-'))
                .unwrap_or(token);
            if !token.is_empty() {
                args.push(format!("-m{token}").into());
            }
        }
    }

    if let Some(volume) = request
        .volume
        .as_deref()
        .map(str::trim)
        .filter(|volume| !volume.is_empty())
    {
        args.push(format!("-v{volume}").into());
    }

    args.extend([
        OsString::from("-y"),
        OsString::from("-bsp1"),
        OsString::from("-bb1"),
        OsString::from("-bse1"),
    ]);
    if utf8_console {
        args.push("-sccUTF-8".into());
    }

    // Конец переключателей: дальше только имена.
    args.push("--".into());
    args.push(request.destination.clone().into_os_string());
    args.extend(
        request
            .sources
            .iter()
            .map(|path| path.clone().into_os_string()),
    );

    args
}

/// Значения, которые диалог показывает со звёздочкой «Авто».
///
/// Это именно показ: в [`CreateRequest`] они остаются `None`, и 7z получает
/// родные настройки формата. Отдельная функция — чтобы UI не повторял формулы
/// и их можно было проверить тестами без окна.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoOptions {
    pub method: Option<Method>,
    pub dictionary: Option<u64>,
    pub order: Option<u32>,
    pub block_size: Option<u64>,
    pub threads: Option<u32>,
    /// Оценка памяти на распаковку: словарь + 2 МиБ, как в 7-Zip.
    pub decompress_memory: Option<u64>,
}

/// Считает «Авто»-значения для формата, уровня и выбранного метода.
///
/// `dictionary` — уже выбранный пользователем размер (если есть), чтобы
/// «Авто»-блок пересчитывался от него, как в оригинальном диалоге.
pub fn auto_options(
    format: ArchiveFormat,
    level: Level,
    method: Option<Method>,
    dictionary: Option<u64>,
    cpus: u32,
) -> AutoOptions {
    let level_is_store = format.supports_levels() && level == Level::STORE;
    let method = if level_is_store {
        None
    } else {
        method
            .filter(|method| format.methods().contains(method))
            .or_else(|| format.default_method())
    };
    let auto_dictionary = method.and_then(|method| auto_dictionary(format, level, method));
    let dictionary = dictionary
        .filter(|_| format.supports_dictionary())
        .or(auto_dictionary);
    let order = method
        .filter(|method| method.has_order())
        .map(|method| auto_order(format, level, method));
    let block_size = format
        .supports_solid()
        .then(|| auto_block_size(level, method, dictionary))
        .flatten();
    let threads = format
        .supports_threads()
        .then(|| auto_threads(format, level, method, cpus));
    AutoOptions {
        method,
        dictionary: auto_dictionary,
        order,
        block_size,
        threads,
        decompress_memory: auto_dictionary.map(|dictionary| dictionary + (2 << 20)),
    }
}

impl ArchiveFormat {
    /// Есть ли у формата настраиваемый словарь хоть для какого-то метода.
    pub fn supports_dictionary(self) -> bool {
        matches!(self, Self::SevenZip | Self::Zip)
    }
}

fn auto_dictionary(format: ArchiveFormat, level: Level, method: Method) -> Option<u64> {
    if level == Level::STORE || !format.supports_dictionary() {
        return None;
    }
    let level = u64::from(level.value());
    match method {
        Method::Lzma2 | Method::Lzma => Some(if level <= 4 {
            1 << (level * 2 + 16)
        } else if level <= 8 {
            1 << (level + 20)
        } else {
            1 << 28
        }),
        Method::Ppmd => Some(1 << (level + 19)),
        Method::BZip2 => Some(match level {
            0..=2 => 100 << 10,
            3..=4 => 500 << 10,
            _ => 900 << 10,
        }),
        Method::Deflate => Some(1 << 15),
        Method::Deflate64 => Some(1 << 16),
        Method::Store | Method::Gnu | Method::Posix => None,
    }
}

fn auto_order(format: ArchiveFormat, level: Level, method: Method) -> u32 {
    let level = level.value();
    match method {
        Method::Lzma2 | Method::Lzma => {
            if level < 7 {
                32
            } else {
                64
            }
        }
        Method::Deflate | Method::Deflate64 => {
            if level >= 9 {
                128
            } else if level >= 7 {
                64
            } else {
                32
            }
        }
        Method::Ppmd if format == ArchiveFormat::Zip => u32::from(level) + 3,
        Method::Ppmd => match level {
            9.. => 32,
            7..=8 => 16,
            5..=6 => 6,
            _ => 4,
        },
        _ => 1,
    }
}

fn auto_block_size(level: Level, method: Option<Method>, dictionary: Option<u64>) -> Option<u64> {
    if level == Level::STORE {
        return None;
    }
    let dictionary = if method == Some(Method::Store) {
        dictionary.unwrap_or(0)
    } else {
        dictionary.unwrap_or(1 << 25)
    };
    let chunk = {
        let chunk = (dictionary << 2).clamp(1 << 20, 1 << 28).max(dictionary);
        chunk.div_ceil(1 << 20) << 20
    };
    let block = if method == Some(Method::Lzma2) {
        (chunk << 6).clamp(1 << 24, 1 << 34)
    } else {
        let dictionary = if method == Some(Method::BZip2) {
            (dictionary / 100_000).max(1) * 100_000
        } else {
            dictionary
        };
        (dictionary << 7).clamp(1 << 24, 1 << 32)
    };
    Some(block)
}

fn auto_threads(format: ArchiveFormat, level: Level, method: Option<Method>, cpus: u32) -> u32 {
    let cpus = cpus.max(1);
    if !format.supports_threads() {
        return 1;
    }
    let max = match (format, method) {
        (ArchiveFormat::Zip, _) => 128,
        (_, Some(Method::Lzma)) => 2,
        (_, Some(Method::Lzma2)) => 512,
        (_, Some(Method::BZip2)) => 64,
        (_, Some(Method::Ppmd | Method::Deflate | Method::Deflate64 | Method::Store)) => 1,
        _ => cpus * 2,
    };
    if level == Level::STORE {
        cpus
    } else {
        cpus.min(max)
    }
}

/// Список размеров словаря для выпадающего списка (без «Авто»).
pub fn dictionary_options(format: ArchiveFormat, method: Method) -> Vec<u64> {
    if !format.supports_dictionary() {
        return Vec::new();
    }
    match method {
        Method::Lzma2 | Method::Lzma | Method::Ppmd => DICTIONARY_SIZES.to_vec(),
        Method::BZip2 => (1..=9).map(|step| (step * 100) << 10).collect(),
        _ => Vec::new(),
    }
}

/// Список размеров слова (`-mfb`) для выпадающего списка.
pub fn order_options(format: ArchiveFormat, method: Method) -> Vec<u32> {
    const LZMA_ORDERS: [u32; 12] = [8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 273];
    const PPMD_ORDERS: [u32; 14] = [2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 20, 24, 28];
    match method {
        Method::Lzma2 | Method::Lzma => LZMA_ORDERS.to_vec(),
        Method::Deflate => {
            let mut orders = LZMA_ORDERS.to_vec();
            orders.pop();
            orders.push(258);
            orders
        }
        Method::Deflate64 => {
            let mut orders = LZMA_ORDERS.to_vec();
            orders.pop();
            orders.push(257);
            orders
        }
        Method::Ppmd if format == ArchiveFormat::Zip => (2..=16).collect(),
        Method::Ppmd => {
            let mut orders = PPMD_ORDERS.to_vec();
            orders.push(32);
            orders
        }
        _ => Vec::new(),
    }
}

/// Величины сплошного блока (`-ms`) без «Авто», «по размеру файла» и
/// «непрерывного»: от 1 МиБ до 64 ГиБ, как в диалоге 7-Zip.
pub fn block_size_options() -> Vec<u64> {
    (20..=36).map(|power| 1u64 << power).collect()
}

/// Число потоков, которое можно выбрать вручную (без «Авто»).
pub fn thread_options(format: ArchiveFormat, method: Option<Method>, cpus: u32) -> Vec<u32> {
    if !format.supports_threads() {
        return Vec::new();
    }
    let max = match (format, method) {
        (ArchiveFormat::Zip, _) => 128,
        (_, Some(Method::Lzma)) => 2,
        (_, Some(Method::Lzma2)) => 512,
        (_, Some(Method::BZip2)) => 64,
        (_, Some(Method::Ppmd | Method::Deflate | Method::Deflate64 | Method::Store)) => 1,
        _ => cpus.max(1) * 2,
    };
    let upper = (cpus.max(1) * 2).min(max);
    (1..=upper).collect()
}

const DICTIONARY_SIZES: [u64; 26] = [
    64 << 10,
    256 << 10,
    1 << 20,
    2 << 20,
    3 << 20,
    4 << 20,
    6 << 20,
    8 << 20,
    12 << 20,
    16 << 20,
    24 << 20,
    32 << 20,
    48 << 20,
    64 << 20,
    96 << 20,
    128 << 20,
    192 << 20,
    256 << 20,
    384 << 20,
    512 << 20,
    768 << 20,
    1024 << 20,
    1536 << 20,
    2048 << 20,
    3072 << 20,
    3840 << 20,
];

/// Создаёт архив. Блокирующая: вызывающий запускает её в фоновом потоке.
pub fn create(
    exe: &Path,
    request: &CreateRequest,
    utf8_console: bool,
    cancelled: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> Result<CreateSummary, CreateError> {
    request.validate()?;
    let args = build_args(request, utf8_console);
    let outcome = run_7z(exe, &args, cancelled, on_progress).map_err(|err| match err {
        RunError::Spawn(err) => CreateError::Spawn(err),
        RunError::Io(err) => CreateError::Io(err),
    })?;

    if outcome.cancelled {
        return Ok(CreateSummary {
            code: outcome.code,
            warnings: outcome.stderr,
            cancelled: true,
        });
    }

    match outcome.code {
        0 => Ok(CreateSummary {
            code: 0,
            warnings: String::new(),
            cancelled: false,
        }),
        1 => Ok(CreateSummary {
            code: 1,
            warnings: outcome.warning_text(),
            cancelled: false,
        }),
        code => Err(CreateError::Failed {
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
    fn create_rejects_destination_inside_source_directory() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);

        let root = std::env::temp_dir().join(format!(
            "archiver-create-self-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let source = root.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let request = CreateRequest::new(source.join("archive.7z"), vec![source.clone()]);
        assert!(matches!(
            request.validate(),
            Err(CreateError::InvalidInput(_))
        ));

        let neighboring = CreateRequest::new(root.join("archive.7z"), vec![source]);
        assert!(neighboring.validate().is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn header_encryption_requires_nonempty_password() {
        for password in [None, Some(String::new())] {
            let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
            request.encrypt_names = true;
            request.password = password;

            let error = request.validate().unwrap_err();
            assert!(matches!(&error, CreateError::InvalidInput(_)));
            assert_eq!(
                error.to_string(),
                "Для шифрования имён файлов требуется непустой пароль."
            );
        }
    }

    #[test]
    fn zip_rejects_header_encryption_case_insensitively() {
        for destination in ["out.zip", "out.ZIP", "out.Zip"] {
            let mut request = CreateRequest::new(destination, vec![PathBuf::from("a.bin")]);
            request.encrypt_names = true;
            request.password = Some("pw".to_string());

            let error = request.validate().unwrap_err();
            assert!(matches!(&error, CreateError::InvalidInput(_)));
            assert_eq!(
                error.to_string(),
                "Этот формат не поддерживает шифрование имён файлов. Используйте формат 7z."
            );
        }
    }

    #[test]
    fn tar_and_wim_reject_encryption() {
        for destination in ["out.tar", "out.wim"] {
            let mut request = CreateRequest::new(destination, vec![PathBuf::from("a.bin")]);
            request.password = Some("pw".to_string());
            let error = request.validate().unwrap_err();
            assert!(matches!(&error, CreateError::InvalidInput(_)));
        }
    }

    #[test]
    fn header_encryption_accepts_nonempty_password_without_trimming() {
        for password in ["pw", " "] {
            let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
            request.encrypt_names = true;
            request.password = Some(password.to_string());

            assert!(request.validate().is_ok());
            assert_eq!(request.password.as_deref(), Some(password));
        }
    }

    #[test]
    fn without_header_encryption_validation_preserves_existing_requests() {
        for destination in ["out.7z", "out.zip"] {
            for password in [None, Some(String::new()), Some("pw".to_string())] {
                let mut request = CreateRequest::new(destination, vec![PathBuf::from("a.bin")]);
                request.password = password;
                assert!(request.validate().is_ok());
            }
        }
    }

    #[test]
    fn args_have_format_sources_and_level() {
        let request = CreateRequest::new(
            "out.7z",
            vec![PathBuf::from("docs"), PathBuf::from("a.bin")],
        );
        let args = arg_text(build_args(&request, true));

        assert_eq!(args[0], "a");
        assert_eq!(args[1], "-t7z");
        assert!(args.contains(&"-mx=5".to_string()));
        // Всё в «Авто»: 7z сам выбирает метод, solid-блок и потоки.
        assert!(!args.iter().any(|arg| arg.starts_with("-m0=")));
        assert!(!args.iter().any(|arg| arg.starts_with("-ms=")));
        assert!(!args.iter().any(|arg| arg.starts_with("-mmt=")));

        // Архив и источники — строго после `--`.
        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        assert_eq!(args[separator + 1], "out.7z");
        assert!(args[separator + 2..].contains(&"docs".to_string()));
        assert!(args[separator + 2..].contains(&"a.bin".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_keep_their_bytes() {
        use std::os::unix::ffi::OsStrExt as _;

        let destination = PathBuf::from(std::ffi::OsStr::from_bytes(b"out-\xff.7z"));
        let source = PathBuf::from(std::ffi::OsStr::from_bytes(b"src-\xff"));
        let request = CreateRequest::new(destination, vec![source]);
        let args = build_args(&request, false);

        assert!(
            args.iter()
                .any(|arg| arg.as_os_str().as_bytes() == b"out-\xff.7z"),
            "{args:?}"
        );
        assert!(
            args.iter()
                .any(|arg| arg.as_os_str().as_bytes() == b"src-\xff"),
            "{args:?}"
        );
    }

    #[test]
    fn dash_named_archive_is_protected_by_double_dash() {
        let request = CreateRequest::new("-dash.7z", vec![PathBuf::from("a.bin")]);
        let args = arg_text(build_args(&request, true));

        let separator = args.iter().position(|arg| arg == "--").expect("нужен --");
        for arg in &args[..separator] {
            assert!(
                arg.starts_with('-') || arg == "a",
                "переключатель до --: {arg}"
            );
        }
        assert_eq!(args[separator + 1], "-dash.7z");
    }

    #[test]
    fn utf8_console_flag_follows_version_gate() {
        let request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        let fresh = arg_text(build_args(&request, true));
        assert!(fresh.contains(&"-sccUTF-8".to_string()));
        let old = arg_text(build_args(&request, false));
        assert!(!old.contains(&"-sccUTF-8".to_string()));
        let separator = fresh.iter().position(|arg| arg == "--").unwrap();
        assert!(fresh[..separator].contains(&"-sccUTF-8".to_string()));
    }

    #[test]
    fn zip_archive_uses_zip_format() {
        let request = CreateRequest::new("bundle.zip", vec![PathBuf::from("a.txt")]);
        let args = arg_text(build_args(&request, true));
        assert_eq!(args[0], "a");
        assert_eq!(args[1], "-tzip");
    }

    #[test]
    fn zip_uses_selected_method_and_has_no_solid_or_block() {
        let mut request = CreateRequest::new("bundle.zip", vec![PathBuf::from("a.txt")]);
        request.method = Some(Method::Lzma);
        request.dictionary = Some(64 << 20);
        request.block_size = BlockSize::Full;

        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-m0=lzma".to_string()));
        assert!(args.contains(&"-md64m".to_string()));
        assert!(!args.iter().any(|arg| arg.starts_with("-ms=")));

        request.method = Some(Method::Store);
        request.level = Level::STORE;
        let store = arg_text(build_args(&request, true));
        assert!(!store.iter().any(|arg| arg.starts_with("-m0=")));
    }

    #[test]
    fn auto_mode_sends_no_method_dictionary_or_thread_flags() {
        let request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        let args = arg_text(build_args(&request, true));
        for prefix in ["-m0=", "-md", "-mfb", "-ms=", "-mmt="] {
            assert!(
                !args.iter().any(|arg| arg.starts_with(prefix)),
                "«Авто» не должно передавать {prefix}: {args:?}"
            );
        }
    }

    #[test]
    fn password_adds_header_encryption_only_when_asked() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.password = Some("pw".to_string());

        let plain = arg_text(build_args(&request, true));
        assert!(plain.contains(&"-ppw".to_string()));
        assert!(!plain.iter().any(|arg| arg == "-mhe=on"));

        request.encrypt_names = true;
        let encrypted = arg_text(build_args(&request, true));
        assert!(encrypted.contains(&"-mhe=on".to_string()));
    }

    #[test]
    fn volume_and_no_solid_are_passed() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.volume = Some("100m".to_string());
        request.block_size = BlockSize::Off;
        request.level = Level::ULTRA;

        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-v100m".to_string()));
        assert!(args.contains(&"-ms=off".to_string()));
        assert!(args.contains(&"-mx=9".to_string()));
    }

    #[test]
    fn level_method_dictionary_and_order_are_passed() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.level = Level::ULTRA;
        request.method = Some(Method::Lzma);
        request.dictionary = Some(64 << 20);
        request.order = Some(64);
        request.threads = Some(4);

        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-mx=9".to_string()));
        assert!(args.contains(&"-m0=lzma".to_string()));
        assert!(args.contains(&"-md64m".to_string()));
        assert!(args.contains(&"-mfb64".to_string()));
        assert!(args.contains(&"-mmt=4".to_string()));
    }

    #[test]
    fn explicit_block_size_uses_7zip_units() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.block_size = BlockSize::Size(16 << 30);
        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-ms=16g".to_string()));

        request.block_size = BlockSize::Size(3840 << 20);
        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-ms=3840m".to_string()));
    }

    #[test]
    fn ppmd_gets_its_own_properties() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.method = Some(Method::Ppmd);
        request.dictionary = Some(16 << 20);
        request.order = Some(32);

        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-m0=ppmd:mem=16m:o=32".to_string()));
        assert!(!args.iter().any(|arg| arg.starts_with("-md")));
        assert!(!args.iter().any(|arg| arg.starts_with("-mfb")));
    }

    #[test]
    fn tar_and_wim_use_their_own_flags() {
        let mut tar = CreateRequest::new("out.tar", vec![PathBuf::from("a.bin")]);
        tar.level = Level::STORE;
        tar.method = Some(Method::Posix);
        let args = arg_text(build_args(&tar, true));
        assert_eq!(args[1], "-ttar");
        assert!(args.contains(&"-mx=0".to_string()));
        assert!(args.contains(&"-mm=POSIX".to_string()));

        let wim = CreateRequest::new("out.wim", vec![PathBuf::from("a.bin")]);
        let args = arg_text(build_args(&wim, true));
        assert_eq!(args[1], "-twim");
        assert!(args.contains(&"-mx=0".to_string()));
        assert!(!args.iter().any(|arg| arg.starts_with("-m0=")));
        assert!(!args.iter().any(|arg| arg.starts_with("-mmt=")));
    }

    #[test]
    fn dictionary_is_not_sent_to_methods_without_one() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.method = Some(Method::Deflate);
        request.dictionary = Some(64 << 20);

        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-m0=deflate".to_string()));
        assert!(
            !args.iter().any(|arg| arg.starts_with("-md")),
            "у Deflate словарь фиксированный: {args:?}"
        );
    }

    #[test]
    fn paths_and_shared_files_flags() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.path_mode = CreatePathMode::Absolute;
        request.compress_open = true;

        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-spf2".to_string()));
        assert!(!args.contains(&"-spf".to_string()));
        assert!(args.contains(&"-ssw".to_string()));

        request.path_mode = CreatePathMode::Full;
        let full = arg_text(build_args(&request, true));
        assert!(full.contains(&"-spf2".to_string()));
        assert!(!full.contains(&"-spf".to_string()));

        request.path_mode = CreatePathMode::Relative;
        request.compress_open = false;
        let plain = arg_text(build_args(&request, true));
        assert!(!plain.iter().any(|arg| arg.starts_with("-spf")));
        assert!(!plain.contains(&"-ssw".to_string()));
    }

    #[test]
    fn delete_after_and_params_go_to_7z() {
        let mut request = CreateRequest::new("out.7z", vec![PathBuf::from("a.bin")]);
        request.delete_after = true;
        request.params = Some("mt=4  -mqs  qs".to_string());

        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-sdel".to_string()));
        assert!(args.contains(&"-mmt=4".to_string()));
        assert!(args.contains(&"-mqs".to_string()));
        assert_eq!(
            args.iter().filter(|arg| *arg == "-mqs").count(),
            2,
            "каждый токен «Параметров» уходит отдельным -m: {args:?}"
        );
    }

    #[test]
    fn encryption_method_is_sent_only_with_password() {
        let mut request = CreateRequest::new("out.zip", vec![PathBuf::from("a.bin")]);
        request.encryption = Some(EncryptionMethod::ZipCrypto);
        let without = arg_text(build_args(&request, true));
        assert!(!without.iter().any(|arg| arg.starts_with("-mem=")));

        request.password = Some("pw".to_string());
        let args = arg_text(build_args(&request, true));
        assert!(args.contains(&"-mem=ZipCrypto".to_string()));
    }

    /// Вендоренный 7z лежит рядом с профилем сборки, а тестовый бинарник —
    /// в `deps`. Поэтому поднимаемся на уровень выше.
    fn test_tool() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let profile = exe.parent()?.parent()?;
        let name = if cfg!(windows) { "7z.exe" } else { "7zz" };
        let path = profile.join(name);
        path.is_file().then_some(path)
    }

    #[test]
    fn zip_is_created_and_readable_with_default_settings() {
        let Some(exe) = test_tool() else {
            eprintln!("7z рядом с профилем не найден — тест создания ZIP пропущен");
            return;
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("archiver-zip-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("a.txt");
        std::fs::write(&source, b"hello zip").unwrap();
        let archive = dir.join("out.zip");
        let request = CreateRequest::new(&archive, vec![source]);
        let cancelled = AtomicBool::new(false);

        let summary = create(&exe, &request, true, &cancelled, |_| {}).unwrap();
        assert_eq!(summary.code, 0, "ZIP должен создаваться без ошибки 7z");
        assert!(archive.is_file());

        let listing = crate::list::list_archive(&exe, &archive).unwrap();
        assert!(
            listing.entries.iter().any(|entry| entry.name == "a.txt"),
            "в ZIP должен быть исходный файл: {:?}",
            listing.entries
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tar_is_created_with_auto_format_flags() {
        let Some(exe) = test_tool() else {
            eprintln!("7z рядом с профилем не найден — тест создания TAR пропущен");
            return;
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("archiver-tar-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("a.txt");
        std::fs::write(&source, b"hello tar").unwrap();
        let archive = dir.join("out.tar");
        let mut request = CreateRequest::new(&archive, vec![source]);
        request.format = ArchiveFormat::Tar;
        let cancelled = AtomicBool::new(false);

        let summary = create(&exe, &request, true, &cancelled, |_| {}).unwrap();
        assert_eq!(summary.code, 0, "TAR должен создаваться без ошибки 7z");
        assert!(archive.is_file());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn levels_map_to_7zip_scale() {
        assert_eq!(Level::STORE.value(), 0);
        assert_eq!(Level::NORMAL.value(), 5);
        assert_eq!(Level::ULTRA.value(), 9);
        assert_eq!(Level::new(12).value(), 9);
    }

    #[test]
    fn auto_values_match_7zip_at_ultra() {
        let auto = auto_options(
            ArchiveFormat::SevenZip,
            Level::ULTRA,
            Some(Method::Lzma2),
            None,
            32,
        );
        assert_eq!(auto.method, Some(Method::Lzma2));
        assert_eq!(auto.dictionary, Some(256 << 20));
        assert_eq!(auto.order, Some(64));
        assert_eq!(auto.block_size, Some(16 << 30));
        assert_eq!(auto.threads, Some(32));
        assert_eq!(auto.decompress_memory, Some((256 << 20) + (2 << 20)));
    }

    #[test]
    fn auto_values_follow_format_and_level() {
        let zip = auto_options(ArchiveFormat::Zip, Level::ULTRA, None, None, 32);
        assert_eq!(zip.method, Some(Method::Deflate));
        assert_eq!(zip.dictionary, Some(32 << 10));
        assert_eq!(zip.order, Some(128));
        assert_eq!(zip.block_size, None);

        let normal = auto_options(ArchiveFormat::SevenZip, Level::NORMAL, None, None, 8);
        assert_eq!(normal.dictionary, Some(32 << 20));
        assert_eq!(normal.order, Some(32));

        let tar = auto_options(ArchiveFormat::Tar, Level::STORE, None, None, 8);
        assert_eq!(tar.method, Some(Method::Gnu));
        assert_eq!(tar.dictionary, None);
        assert_eq!(tar.block_size, None);
        assert_eq!(tar.threads, None);
    }

    #[test]
    fn dictionary_and_block_lists_match_7zip_dialog() {
        let dictionaries = dictionary_options(ArchiveFormat::SevenZip, Method::Lzma2);
        assert_eq!(dictionaries.first(), Some(&(64 << 10)));
        assert_eq!(dictionaries.last(), Some(&(3840 << 20)));
        assert_eq!(dictionaries.len(), 26);

        let orders = order_options(ArchiveFormat::SevenZip, Method::Lzma2);
        assert_eq!(orders.first(), Some(&8));
        assert_eq!(orders.last(), Some(&273));
        assert_eq!(
            orders,
            vec![8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 273]
        );

        let blocks = block_size_options();
        assert_eq!(blocks.first(), Some(&(1 << 20)));
        assert_eq!(blocks.last(), Some(&(1 << 36)));
    }
}
