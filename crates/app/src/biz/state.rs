use crate::ThemePreference;
use crate::biz::dialogs::{AddressEdit, CreateHistory, Modal, PendingNav, RenameEdit};
use crate::biz::job::Job;
use crate::biz::meter::FrameMeter;
use crate::biz::ops::{AddressDropdown, FolderPicker};
use crate::biz::panel::Panel;
use crate::{Instant, PathBuf};

#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum FontScale {
    /// Системный кегль: его задаёт семейная тема из настроек ОС.
    #[default]
    System,
    Small,
    Medium,
    Large,
}

/// Чистое состояние окна: панели, модалка, задание, prefs.
/// Ни одного GUI-хэндла: поля ввода, скролл, фокус и подписки — в Shell.
pub(crate) struct AppState {
    /// Рабочая папка проекта: выход за неё требует подтверждения.
    pub(crate) workspace_root: Option<PathBuf>,
    /// Куда перейти после подтверждения выхода за рабочую папку.
    pub(crate) pending_nav: Option<PendingNav>,
    /// Панели списка. В обычном режиме видна и активна первая; вторая (F9)
    /// создаётся лениво и живёт, даже когда её скрыли, — как в 7-Zip FM.
    pub(crate) panels: [Panel; 2],
    /// Какую панель слушают клавиши и кнопки: 0 — левая, 1 — правая.
    pub(crate) active_panel: usize,
    /// Показана ли вторая панель (F9).
    pub(crate) two_panel: bool,
    /// Идущая фоновая операция (распаковка).
    pub(crate) job: Option<Job>,
    /// Завершённая проверка: окно прогресса остаётся под окном итогов,
    /// как в 7-Zip, пока его не закроют. Идущей операцией не считается.
    pub(crate) done_job: Option<Job>,
    /// Последнее сообщение для статус-бара: «готово», «отменено», ошибка.
    pub(crate) notice: Option<String>,
    /// Открытый модальный диалог: создание, извлечение, проверка и прочее.
    pub(crate) modal: Option<Modal>,
    /// Какая панель сейчас правит адрес: клавиатура принадлежит её полю.
    pub(crate) address_edit: Option<AddressEdit>,
    /// Выпадающее дерево папок у стрелки адресной строки (модель; дерево — в shell).
    pub(crate) address_dropdown: Option<AddressDropdown>,
    /// Открыто дерево выбора папки (модель; дерево — в shell).
    pub(crate) folder_picker: Option<FolderPicker>,
    /// Панель, в которой переименование только что завершилось по потере
    /// фокуса. Клик, который его вызвал, относится к прежнему списку и не
    /// должен менять выделение — но только в этой панели.
    pub(crate) rename_finished: Option<usize>,
    /// Идёт переименование прямо в строке списка (модель; поле ввода — в shell).
    pub(crate) rename: Option<RenameEdit>,
    /// Недавние пути архивов и размеры томов для полей диалога создания.
    pub(crate) create_history: CreateHistory,
    /// Заголовок, который уже стоит в окне, — чтобы не звать установку заголовка зря.
    pub(crate) title_cache: String,
    /// Точка отсчёта для меток времени в диагностическом логе.
    pub(crate) clock: Instant,
    /// Когда логировали прошлое нажатие — чтобы видеть паузы между событиями.
    pub(crate) last_key_log: Option<Instant>,
    /// Счётчики кадра и отклика ввода.
    pub(crate) meter: FrameMeter,
    /// Временные папки просмотра файлов из архива: убираются при закрытии окна.
    pub(crate) temp_dirs: Vec<PathBuf>,
    /// Выбранная тема. `System` означает «следить за оформлением ОС».
    pub(crate) theme_pref: ThemePreference,
    /// «Большие иконки» из меню темы (сессия).
    pub(crate) large_icons: bool,
    /// Выбранный масштаб текста (Малый/Средний/Большой).
    pub(crate) font_scale: FontScale,
    pub(crate) job_retry_dialog: Option<Modal>,
}
