use crate::biz::ops::{TransferKind, TransferTarget, display_path};
use crate::{
    ArchiveFormat, AtomicBool, BenchReport, BlockSize, CreatePathMode, CreateRequest, Duration,
    EncryptionMethod, ExtractRequest, HashReport, Instant, Level, Method, Overwrite, Path, PathBuf,
    PathMode, TestRequest, TestStats, auto_options, human_size,
};
use std::sync::Arc;

// ── dialogs ──
#[derive(Debug, Clone, Copy)]
pub(crate) enum PromptAction {
    CreateFolder,
    CreateFile,
    SelectMask,
    DeselectMask,
}

impl PromptAction {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::CreateFolder => "Новая папка",
            Self::CreateFile => "Новый файл",
            Self::SelectMask => "Выделить",
            Self::DeselectMask => "Убрать выделение",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::CreateFolder => "Имя папки:",
            Self::CreateFile => "Имя файла:",
            Self::SelectMask | Self::DeselectMask => "Маска:",
        }
    }

    pub(crate) fn button(self) -> &'static str {
        match self {
            Self::CreateFolder | Self::CreateFile => "Создать",
            Self::SelectMask => "Выделить",
            Self::DeselectMask => "Убрать",
        }
    }
}

/// Однострочный диалог с полем ввода — «Создать папку/файл» и маска выделения.
/// Поле ввода живёт в GUI-привязке (shell); здесь только модель.
pub(crate) struct PromptDialog {
    pub(crate) action: PromptAction,
    /// Ошибка показывается в самом диалоге, а не только в статус-баре:
    /// «имя занято» внизу окна легко не заметить.
    pub(crate) error: Option<String>,
}

/// Диалог «Копировать в…» / «Переместить в…».
pub(crate) struct TransferDialog {
    pub(crate) kind: TransferKind,
    /// Снимок объектов на момент открытия — выделение за диалогом не меняется.
    pub(crate) sources: Vec<PathBuf>,
    /// Текст поля назначения: снимок для повтора после неудачи. Живой текст
    /// пока диалог открыт читается из GUI-привязки (shell).
    pub(crate) destination_text: String,
    pub(crate) overwrite: Overwrite,
    pub(crate) error: Option<String>,
}

/// Недавние значения полей «Архив» и «Разбить на тома».
///
/// 7-Zip держит их в реестре; у нас файл настроек пока не пишется, поэтому
/// история живёт на сессию. Для «Архива» это ещё и быстрый способ вернуться
/// к недавнему пути без обхода дерева.
#[derive(Default)]
pub(crate) struct CreateHistory {
    pub(crate) archives: Vec<String>,
    pub(crate) volumes: Vec<String>,
}

impl CreateHistory {
    const LIMIT: usize = 8;

    pub(crate) fn remember_archive(&mut self, value: &str) {
        remember_history(&mut self.archives, value);
    }

    pub(crate) fn remember_volume(&mut self, value: &str) {
        remember_history(&mut self.volumes, value);
    }
}

fn remember_history(list: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    list.retain(|item| item != value);
    list.insert(0, value.to_string());
    list.truncate(CreateHistory::LIMIT);
}

/// Состояние диалога создания архива (модель): доменные параметры и
/// снимок источников. Поля ввода и выпадающие списки живут в GUI-привязке
/// (`CreateBindings` в shell); submit читает значения оттуда, а доменные
/// поля модели синхронизируются подписками селектов при открытии.
pub(crate) struct CreateDialog {
    pub(crate) directory: PathBuf,
    /// Ошибка в самом диалоге: имя пустое/занято, пароли не совпали и т. п.
    pub(crate) error: Option<String>,
    /// Показывать пароль открытым текстом (переключает маску у обоих полей).
    pub(crate) show_password: bool,
    pub(crate) format: ArchiveFormat,
    pub(crate) level: Level,
    /// `None` — метод «Авто»: `-m0` не передаётся.
    pub(crate) method: Option<Method>,
    /// `None` — словарь «Авто»: `-md` не передаётся.
    pub(crate) dictionary: Option<u64>,
    /// `None` — размер слова «Авто»: `-mfb` не передаётся.
    pub(crate) order: Option<u32>,
    /// `Auto` — размер блока «Авто»: `-ms` не передаётся.
    pub(crate) block_size: BlockSize,
    /// `None` — потоки «Авто»: `-mmt` не передаётся.
    pub(crate) threads: Option<u32>,
    /// Как хранить пути в архиве (относительные/полные/абсолютные).
    pub(crate) path_mode: CreatePathMode,
    /// `-ssw`: сжимать файлы, открытые на запись.
    pub(crate) compress_open: bool,
    /// `-sdel`: удалить исходники после успешного сжатия.
    pub(crate) delete_after: bool,
    /// `-mem=`: метод шифрования. Действует только при непустом пароле.
    pub(crate) encryption: EncryptionMethod,
    pub(crate) encrypt_names: bool,
    /// Открыт список истории у «Архива» / «Разбить на тома».
    pub(crate) archive_dropdown: bool,
    pub(crate) volume_dropdown: bool,
    /// Что именно архивируем — зафиксировано в момент открытия диалога.
    /// Иначе любое изменение выделения (стрелка, клик мимо) тихо меняет содержимое архива.
    pub(crate) sources: Vec<PathBuf>,
}

/// Диалог «Извлечь» (модель): куда распаковываем и снимки на момент открытия.
/// Поле назначения, пароль и селекты живут в GUI-привязке (`ExtractBindings`).
pub(crate) struct ExtractDialog {
    pub(crate) error: Option<String>,
    /// Архив, который распакуем: открытый или выделенный в списке.
    pub(crate) archive: PathBuf,
    /// Пусто — весь архив; иначе только эти элементы внутри него.
    pub(crate) entries: Vec<String>,
    pub(crate) overwrite: Overwrite,
    pub(crate) path_mode: PathMode,
    /// Отдельная подпапка с именем архива, как галочка «rox\» в 7-Zip.
    pub(crate) subfolder: bool,
    pub(crate) subfolder_name: String,
    pub(crate) show_password: bool,
}

/// Переименование прямо в строке списка (F2, как в проводнике): модель.
/// Отдельного окна нет: строка на месте меняет подпись на поле ввода;
/// само поле живёт в GUI-привязке (shell).
pub(crate) struct RenameEdit {
    /// В какой панели правим имя: вторая панель — отдельный список.
    pub(crate) panel: usize,
    /// Индекс строки в списке — привязка к видимому уровню, не к имени.
    pub(crate) index: usize,
    /// Имя до правки: по нему ищем объект на диске.
    pub(crate) original: String,
    /// Настоящий путь записи, если он есть. Нужен для не-UTF-8 имён:
    /// `original` — уже lossy-строка и такому файлу не соответствует.
    pub(crate) source: Option<PathBuf>,
    /// Ошибка последней попытки сохранить имя. Показывается строкой над
    /// списком, а не в общем статус-баре: тот затирается следующим уведомлением
    /// и человек не видит, почему имя не принято.
    pub(crate) error: Option<String>,
}

/// Окно бенчмарка (модель): сводка `7z b` в виде таблиц, как в 7-Zip FM.
///
/// Вывод 7z приходит одним куском (CRT буферизует пайп), поэтому разбираем его
/// в [`BenchReport`] по завершении прогона. Сырые строки храним до тех пор: если
/// формат вывода окажется незнакомым, окно покажет их как есть. Задача опроса
/// и скролл списка живут в GUI (shell): при закрытии диалога задача дропается
/// там же, а `cancel` убивает сам процесс 7z.
pub(crate) struct BenchDialog {
    pub(crate) lines: Vec<String>,
    pub(crate) report: BenchReport,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) running: bool,
    pub(crate) cancelled: bool,
    pub(crate) error: Option<String>,
    /// Отсчёт «Прошло»: тикает, пока идёт прогон.
    pub(crate) started: Instant,
    pub(crate) elapsed: Option<Duration>,
}

/// Диалог проверки архива: только пароль. Обычный архив проверяется сразу,
/// диалог нужен лишь когда содержимое зашифровано (`Listing::encrypted`).
pub(crate) struct TestDialog {
    /// Что проверяем — открытый архив или файл, выделенный в списке.
    pub(crate) archive: PathBuf,
    /// Выделение на момент запуска проверки. За время диалога пароля
    /// пользователь может переключить панель — чужие имена сюда не попадут.
    pub(crate) entries: Vec<String>,
    /// Объём работы для прогресса, снятый тогда же.
    pub(crate) totals: (u64, u64),
}

/// Итог проверки как в 7-Zip: счётчики и «Ошибок не найдено» либо текст ошибки.
pub(crate) struct TestResultDialog {
    pub(crate) stats: TestStats,
    /// Замечания 7z (код 1): проверка прошла, но не для всего.
    pub(crate) warnings: String,
    /// Проверка не пройдена или 7z не запустился.
    pub(crate) error: Option<String>,
}

/// Диалог пароля при открытии файла из шифрованного архива (Enter/F3).
pub(crate) struct OpenDialog {
    pub(crate) archive: PathBuf,
    /// Путь записи внутри архива — что извлечь во временную папку и открыть.
    pub(crate) entry: String,
}

/// Отчёт контрольных сумм: список файлов сверху, суммы выбранного снизу.
pub(crate) struct HashDialog {
    pub(crate) report: HashReport,
    /// Индекс файла в `report.files`; `files.len()` — строка «Все данные».
    pub(crate) selected: usize,
}

#[cfg(test)]
mod history_tests {
    use super::CreateHistory;

    #[test]
    fn recent_values_are_unique_and_newest_first() {
        let mut history = CreateHistory::default();
        history.remember_volume("100m");
        history.remember_volume("1g");
        history.remember_volume(" 100m ");
        history.remember_volume("");

        assert_eq!(history.volumes, ["100m", "1g"]);
        assert!(history.archives.is_empty());
    }

    #[test]
    fn archive_history_keeps_the_last_values_only() {
        let mut history = CreateHistory::default();
        for index in 0..12 {
            history.remember_archive(&format!("out{index}.7z"));
        }

        assert_eq!(history.archives.len(), CreateHistory::LIMIT);
        assert_eq!(history.archives.first().unwrap(), "out11.7z");
        assert_eq!(history.archives.last().unwrap(), "out4.7z");
    }
}

/// Отложенный переход, который ждёт ответа «выйти за рабочую папку?».
#[derive(Clone)]
pub(crate) enum PendingNav {
    /// Backspace / переход на уровень выше.
    GoUp { index: usize },
    /// Переход в корень диска.
    GoRoot { index: usize },
    /// Enter в адресной строке: панель и введённый текст. Поле GUI берёт
    /// из shell по индексу панели.
    Address { index: usize, raw: String },
}

// ── panel ──
// Одна панель списка.
//
// Панелей в окне две, и они равноправны: в двухпанельном режиме (F9) любая
// может стать активной (Tab). Поэтому всё, что относится к «где мы и что
// видим», живёт в модели панели: путь, содержимое, выделение, сортировка,
// вид. Глобальное (меню, тулбар, диалоги, фоновая операция, статус-бар)
// остаётся в окне, а скролл и рамка протяжки — в GUI-оболочке.
pub(crate) struct AddressEdit {
    pub(crate) panel: usize,
    pub(crate) error: Option<String>,
    /// Подсказки автодополнения: пути и признак каталога.
    pub(crate) suggestions: Vec<(PathBuf, bool)>,
    /// Поколение подсказок: устаревший фоновый листинг не применяется.
    pub(crate) suggestions_gen: u64,
}

/// Открытый модальный диалог.
///
/// Диалоги взаимоисключающие, поэтому одно поле, а не семь `Option`: раньше
/// список «какой диалог открыт» приходилось повторять в `render`, `list` и
/// `handle_key`, и новый диалог легко было забыть в одной из копий.
///
/// Дерево выбора папки (`folder_picker`) сюда не входит: оно открывается
/// **поверх** диалога извлечения или переноса и живёт отдельным слоем.
/// Переименование в строке и окно прогресса — тоже не модалки в этом смысле.
pub(crate) enum Modal {
    Create(CreateDialog),
    Extract(ExtractDialog),
    Test(TestDialog),
    /// Итог проверки: маленькое окно поверх закрывшегося прогресса.
    TestResult(TestResultDialog),
    Open(OpenDialog),
    Hash(HashDialog),
    Prompt(PromptDialog),
    Transfer(TransferDialog),
    /// Тестирование производительности (`7z b`): живой вывод консоли.
    Bench(BenchDialog),
    Notice(String),
    About,
}

/// Какой модалкой открыт hosted-диалог: смена вида без закрытия окна
/// переоткрывает диалог на стеке.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModalKind {
    Create,
    Extract,
    Test,
    TestResult,
    Open,
    Hash,
    Prompt,
    Transfer,
    Bench,
    Notice,
    About,
}

impl Modal {
    pub(crate) fn kind(&self) -> ModalKind {
        match self {
            Modal::Create(_) => ModalKind::Create,
            Modal::Extract(_) => ModalKind::Extract,
            Modal::Test(_) => ModalKind::Test,
            Modal::TestResult(_) => ModalKind::TestResult,
            Modal::Open(_) => ModalKind::Open,
            Modal::Hash(_) => ModalKind::Hash,
            Modal::Prompt(_) => ModalKind::Prompt,
            Modal::Transfer(_) => ModalKind::Transfer,
            Modal::Bench(_) => ModalKind::Bench,
            Modal::Notice(_) => ModalKind::Notice,
            Modal::About => ModalKind::About,
        }
    }
}

// ── решения submit'ов: входные данные → запрос или текст ошибки диалога ──

/// Проверка диалога создания и путь назначения архива. Тексты полей приходят
/// из GUI-привязки; порядок проверок — как был в submit'е живьём.
pub(crate) fn validate_create(
    dialog: &CreateDialog,
    archive: &str,
    password: &str,
    repeat: &str,
) -> Result<PathBuf, String> {
    let archive = archive.trim();
    if archive.is_empty() {
        return Err("Имя архива пустое".to_string());
    }
    // В поле может быть и полный путь, и одно имя: относительное
    // достраиваем от каталога панели, как 7-Zip.
    let mut destination = PathBuf::from(archive);
    if destination.is_relative() {
        destination = dialog.directory.join(destination);
    }
    destination.set_extension(dialog.format.extension());
    if destination.exists() {
        return Err(format!("Файл уже существует: {}", destination.display()));
    }

    // 7-Zip требует, чтобы повтор совпадал: опечатка в пароле — это
    // недоступный архив, а не мелкое неудобство.
    if password != repeat {
        return Err("Пароль и повтор не совпадают".to_string());
    }

    if dialog.encrypt_names && password.is_empty() {
        return Err("Для шифрования имён введите пароль".to_string());
    }

    // Берём снимок, сделанный при открытии диалога, а не текущее выделение.
    if dialog.sources.is_empty() {
        return Err("Ничего не выбрано".to_string());
    }
    Ok(destination)
}

/// Сборка запроса создания из модели и текстов полей; финальная проверка —
/// `CreateRequest::validate` из ядра.
pub(crate) fn build_create_request(
    dialog: &CreateDialog,
    destination: PathBuf,
    password: String,
    volume: &str,
    params: &str,
) -> Result<CreateRequest, String> {
    let mut request = CreateRequest::new(&destination, dialog.sources.clone());
    request.format = dialog.format;
    request.level = dialog.level;
    request.method = dialog.method;
    request.dictionary = dialog.dictionary;
    request.order = dialog.order;
    request.block_size = dialog.block_size;
    request.threads = dialog.threads;
    request.path_mode = dialog.path_mode;
    request.compress_open = dialog.compress_open;
    request.delete_after = dialog.delete_after;
    request.encryption = (!password.is_empty()).then_some(dialog.encryption);
    request.encrypt_names = dialog.encrypt_names;
    request.password = if password.is_empty() {
        None
    } else {
        Some(password)
    };
    request.volume = if volume.trim().is_empty() {
        None
    } else {
        Some(volume.trim().to_string())
    };
    request.params = if params.trim().is_empty() {
        None
    } else {
        Some(params.trim().to_string())
    };
    request.validate().map_err(|error| error.to_string())?;
    Ok(request)
}

/// Итоговый путь извлечения: поле назначения плюс подпапка, если галочка стоит.
pub(crate) fn extract_target(dialog: &ExtractDialog, destination: &str) -> Result<PathBuf, String> {
    if destination.trim().is_empty() {
        return Err("Куда распаковывать — пусто".to_string());
    }
    // Поле остаётся базовой папкой — так 7-Zip показывает его в диалоге.
    let base = PathBuf::from(destination.trim());
    Ok(if dialog.subfolder {
        base.join(&dialog.subfolder_name)
    } else {
        base
    })
}

/// Сборка запроса извлечения из модели и пароля из поля.
pub(crate) fn build_extract_request(
    dialog: &ExtractDialog,
    target: PathBuf,
    password: String,
) -> ExtractRequest {
    let mut request = ExtractRequest::new(&dialog.archive, target);
    request.entries = dialog.entries.clone();
    request.password = (!password.is_empty()).then_some(password);
    request.overwrite = dialog.overwrite;
    request.path_mode = dialog.path_mode;
    request
}

/// Запрос проверки архива: архив, пароль (если задан) и записи для выборочной проверки.
pub(crate) fn build_test_request(
    archive: &Path,
    entries: Vec<String>,
    password: Option<String>,
) -> TestRequest {
    let mut request = TestRequest::new(archive);
    request.password = password;
    // Несколько выделенных элементов — проверяем только их, как 7-Zip FM.
    request.entries = entries;
    request
}

/// Решение после фонового планирования переноса: стартовать операцию либо
/// показать ошибку в диалоге переноса или в статус-баре.
pub(crate) enum TransferDecision {
    Start(TransferTarget),
    ErrorInDialog(String),
    ErrorInNotice(String),
}

pub(crate) fn transfer_decision(
    planned: Result<TransferTarget, String>,
    job_busy: bool,
    modal_open: bool,
) -> TransferDecision {
    match planned {
        Ok(target) => {
            if job_busy {
                // Пока планирование шло в фоне, могла стартовать другая
                // операция. Не привязываем к ней чужой диалог повтора и
                // не теряем запрос молча.
                let message = "Дождитесь окончания текущей операции".to_string();
                if modal_open {
                    TransferDecision::ErrorInNotice(message)
                } else {
                    TransferDecision::ErrorInDialog(message)
                }
            } else {
                TransferDecision::Start(target)
            }
        }
        Err(err) => {
            // Ошибку показываем в нашем диалоге, но не поверх чужого,
            // который успели открыть за время планирования.
            if modal_open {
                TransferDecision::ErrorInNotice(err)
            } else {
                TransferDecision::ErrorInDialog(err)
            }
        }
    }
}

/// Диалог повтора после завершения операции: при успехе повтора нет, при
/// ошибке текст ошибки уходит в сам диалог (Create/Extract/Transfer).
pub(crate) fn retry_modal_after_finish(
    mut retry: Option<Modal>,
    error: Option<&str>,
) -> Option<Modal> {
    let Some(error) = error else {
        return None;
    };
    if let Some(dialog) = retry.as_mut() {
        match dialog {
            Modal::Create(dialog) => dialog.error = Some(error.to_string()),
            Modal::Extract(dialog) => dialog.error = Some(error.to_string()),
            Modal::Transfer(dialog) => dialog.error = Some(error.to_string()),
            _ => {}
        }
    }
    retry
}

/// Выбор папки в диалоге переноса: назначение и сброс ошибки в модели.
pub(crate) fn apply_picker_to_transfer(dialog: &mut TransferDialog, dir: &Path) {
    dialog.destination_text = dir.display().to_string();
    dialog.error = None;
}

/// Выбор папки в диалоге создания: только каталог — имя нового архива человек
/// уже набрал, и терять его при выборе папки нельзя. Возвращает новое
/// значение поля «Архив».
pub(crate) fn apply_picker_to_create(
    dialog: &mut CreateDialog,
    dir: &Path,
    current_archive: &str,
) -> String {
    let file_name = Path::new(current_archive)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("archive.{}", dialog.format.extension()));
    dialog.archive_dropdown = false;
    dialog.error = None;
    display_path(&dir.join(file_name))
}

/// Как 7-Zip рисует размеры словаря: только KB и MB, без GB. Поэтому
/// 1024 MB так и остаётся «1024 MB», а не превращается в «1 GB».
pub(crate) fn dictionary_size_label(bytes: u64) -> String {
    if bytes.is_multiple_of(1 << 20) {
        format!("{} MB", bytes >> 20)
    } else if bytes.is_multiple_of(1 << 10) {
        format!("{} KB", bytes >> 10)
    } else {
        format!("{bytes} B")
    }
}

/// Стандартные пресеты разбиения на тома из 7-Zip (SplitUtils.cpp).
pub(crate) const STANDARD_VOLUME_PRESETS: [&str; 9] = [
    "10M",
    "100M",
    "1000M",
    "650M - CD",
    "700M - CD",
    "4092M - FAT",
    "4480M - DVD",
    "8128M - DVD DL",
    "23040M - BD",
];

/// История поля «Разбить на тома»: пресеты 7-Zip, затем недавние значения.
pub(crate) fn create_volume_history(history: &CreateHistory) -> Vec<String> {
    let mut volume_history = Vec::new();
    for preset in STANDARD_VOLUME_PRESETS {
        volume_history.push(preset.to_string());
    }
    for item in &history.volumes {
        if !volume_history.contains(item) {
            volume_history.push(item.clone());
        }
    }
    volume_history
}

/// Доступность контролов диалога создания и строки оценок памяти.
pub(crate) struct CreateControlState {
    pub(crate) dictionary_enabled: bool,
    pub(crate) order_enabled: bool,
    pub(crate) block_enabled: bool,
    pub(crate) threads_enabled: bool,
    pub(crate) level_enabled: bool,
    pub(crate) method_enabled: bool,
    pub(crate) encryption_enabled: bool,
    pub(crate) encrypt_names_enabled: bool,
    pub(crate) encryption_select_enabled: bool,
    pub(crate) decompress_memory: String,
    pub(crate) compress_memory_info: String,
}

pub(crate) fn create_control_state(
    dialog: &CreateDialog,
    password_empty: bool,
    cpus: u32,
) -> CreateControlState {
    let format = dialog.format;
    let level = dialog.level;
    let method = dialog.method.or_else(|| format.default_method());
    let method_for_controls = (level != Level::STORE).then_some(method).flatten();
    let auto = auto_options(format, level, dialog.method, dialog.dictionary, cpus);
    let dictionary_enabled =
        format.supports_dictionary() && method_for_controls.is_some_and(Method::has_dictionary);
    let order_enabled =
        format.supports_dictionary() && method_for_controls.is_some_and(Method::has_order);
    let block_enabled = format.supports_solid() && level != Level::STORE;
    let threads_enabled = format.supports_threads();
    let level_enabled = format.supports_levels();
    let encryption_enabled = format.supports_encryption();
    // tar/wim не умеют ни методы LZMA-семейства, ни потоки — их настройки
    // стоят погашенными, как и в диалоге 7-Zip.
    let method_enabled = level_enabled && level != Level::STORE && !format.methods().is_empty();
    let encrypt_names_enabled = format.supports_encrypt_names() && !password_empty;
    let encryption_select_enabled = encryption_enabled && !password_empty;
    let decompress_memory = dialog
        .dictionary
        .or(auto.dictionary)
        .map(|dictionary| dictionary + (2 << 20))
        .map(dictionary_size_label)
        .unwrap_or_else(|| "258 MB".to_string());

    // Оценка памяти для упаковки: как в 7-Zip (требуемая / лимит / всего RAM)
    let ram_total_bytes = 64 * 1024 * 1024 * 1024u64;
    let ram_limit_bytes = ram_total_bytes * 80 / 100;
    let dict_val = dialog.dictionary.or(auto.dictionary).unwrap_or(16 << 20);
    let threads_val = dialog.threads.or(auto.threads).unwrap_or(1) as u64;
    let compress_bytes = (dict_val * threads_val * 11 / 2).max(100 << 20);
    let compress_memory_info = format!(
        "{} / {} / {}",
        human_size(compress_bytes),
        human_size(ram_limit_bytes),
        human_size(ram_total_bytes)
    );

    CreateControlState {
        dictionary_enabled,
        order_enabled,
        block_enabled,
        threads_enabled,
        level_enabled,
        method_enabled,
        encryption_enabled,
        encrypt_names_enabled,
        encryption_select_enabled,
        decompress_memory,
        compress_memory_info,
    }
}
