use crate::archive::{CreateBindings, CreateSelect};
use crate::biz::dialogs::Modal;
use crate::biz::dialogs::{
    CreateDialog, create_control_state, create_volume_history, dictionary_size_label,
};
use crate::biz::ops::PickerTarget;
use crate::biz::ops::display_path;
use crate::theme::Colors;
use crate::ui::{ControlSized, ModalParts, dialog_button, framed_input};
use crate::window::MainWindow;
use crate::{
    Anchor, AppContext, ArchiveFormat, BlockSize, ButtonVariants, Context, CreatePathMode,
    Disableable, EncryptionMethod, Entity, Focusable, IconName, InputState, IntoElement, Level,
    Method, ParentElement, PathBuf, Styled, WeakEntity, Window, auto_options, div, h_flex, px,
    v_flex,
};
use gpui_kit_theme::TextToken;

/// Пустой селект диалога создания: варианты заполняет `refresh_create_selects`.
pub(crate) fn new_create_select(
    values: Vec<String>,
    selected: Option<usize>,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) -> CreateSelect {
    cx.new(|cx| gpui_kit_theme::select::SelectField::new(window, cx, values, selected))
}

fn set_create_select(
    select: &CreateSelect,
    values: Vec<String>,
    selected: Option<usize>,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    select.update(cx, |field, cx| {
        field.set_items(window, cx, values, selected);
    });
}

fn cpus() -> u32 {
    std::thread::available_parallelism()
        .map(|value| value.get() as u32)
        .unwrap_or(1)
}

/// Порядок форматов в списке — как в 7-Zip: 7z, zip, tar, wim.
const CREATE_FORMATS: [ArchiveFormat; 4] = [
    ArchiveFormat::SevenZip,
    ArchiveFormat::Zip,
    ArchiveFormat::Tar,
    ArchiveFormat::Wim,
];

/// 6 стандартных уровней сжатия 7-Zip FM.
pub(crate) const CREATE_LEVELS: [Level; 6] = [
    Level::STORE,
    Level::FASTEST,
    Level::FAST,
    Level::NORMAL,
    Level::MAXIMUM,
    Level::ULTRA,
];

/// 4 стандартных режима изменения 7-Zip.
pub(crate) const UPDATE_MODES: [&str; 4] = [
    "Добавить и заменить",
    "Обновить и добавить",
    "Освежить существующие",
    "Синхронизировать",
];

/// Варианты лимита памяти для упаковки в 7-Zip.
pub(crate) const MEMORY_OPTIONS: [&str; 11] = [
    "* 80%", "10%", "20%", "30%", "40%", "50%", "60%", "70%", "80%", "90%", "100%",
];

/// Выделение имени без расширения в полном пути — как при открытии диалога
/// в 7-Zip. Отсчёт в байтах UTF-8: так его понимает `InputState`.
pub(crate) fn archive_stem_range(value: &str) -> std::ops::Range<usize> {
    let start = value.rfind(['\\', '/']).map(|index| index + 1).unwrap_or(0);
    let end = value[start..]
        .rfind('.')
        .map(|index| start + index)
        .unwrap_or(value.len());
    if start < end {
        start..end
    } else {
        0..value.len()
    }
}

fn path_mode_index(mode: CreatePathMode) -> usize {
    match mode {
        CreatePathMode::Relative => 0,
        CreatePathMode::Full | CreatePathMode::Absolute => 1,
    }
}

fn path_mode_by_index(index: usize) -> Option<CreatePathMode> {
    match index {
        0 => Some(CreatePathMode::Relative),
        1 => Some(CreatePathMode::Full),
        _ => None,
    }
}

/// Метод шифрования по умолчанию: 7z — AES-256, zip — совместимый ZipCrypto.
pub(crate) fn default_encryption(format: ArchiveFormat) -> EncryptionMethod {
    if format == ArchiveFormat::Zip {
        EncryptionMethod::ZipCrypto
    } else {
        EncryptionMethod::Aes256
    }
}

fn encryption_options(format: ArchiveFormat) -> Vec<String> {
    if format == ArchiveFormat::Zip {
        vec![
            EncryptionMethod::Aes256.label_ru().to_string(),
            EncryptionMethod::ZipCrypto.label_ru().to_string(),
        ]
    } else {
        vec![EncryptionMethod::Aes256.label_ru().to_string()]
    }
}

fn encryption_index(format: ArchiveFormat, encryption: EncryptionMethod) -> usize {
    if format == ArchiveFormat::Zip && encryption == EncryptionMethod::ZipCrypto {
        1
    } else {
        0
    }
}

fn encryption_by_index(index: usize) -> EncryptionMethod {
    if index == 1 {
        EncryptionMethod::ZipCrypto
    } else {
        EncryptionMethod::Aes256
    }
}

/// Строка левой/правой колонки диалога создания. Подпись шире, чем в
/// остальных диалогах: «Разбить на тома размером (в байтах):» в 150 px не влезает.
fn create_row(label: &'static str, field: impl IntoElement, c: &Colors) -> impl IntoElement {
    create_row_w(220., label, true, field, c)
}

fn create_row_w(
    label_w: f32,
    label: &'static str,
    enabled: bool,
    field: impl IntoElement,
    c: &Colors,
) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(label_w))
                .flex_none()
                .whitespace_nowrap()
                .text_body()
                .text_color(if enabled { c.fg } else { c.muted })
                .child(label),
        )
        .child(div().flex_1().min_w(px(0.)).child(field))
}

/// Строка настройки, недоступной для выбранного формата: «✕» и серая подпись.
/// Так же помечается поле, которого у нас ещё нет.
fn option_row_w(
    label_w: f32,
    label: &'static str,
    enabled: bool,
    field: impl IntoElement,
    c: &Colors,
) -> impl IntoElement {
    if enabled {
        create_row_w(label_w, label, true, field, c).into_any_element()
    } else {
        soon_row_w(label_w, label, field, c).into_any_element()
    }
}

/// Строка нереализованной настройки: «✕» перед подписью, как у пунктов меню.
fn soon_row_w(
    label_w: f32,
    label: &'static str,
    field: impl IntoElement,
    c: &Colors,
) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(label_w))
                .flex_none()
                .whitespace_nowrap()
                .text_body()
                .text_color(c.muted)
                .child(format!("✕ {label}")),
        )
        .child(div().flex_1().min_w(px(0.)).child(field))
}

/// Размер сплошного блока: GB, если делится нацело, иначе MB.
pub(crate) fn block_size_label(bytes: u64) -> String {
    if bytes.is_multiple_of(1 << 30) {
        format!("{} GB", bytes >> 30)
    } else {
        format!("{} MB", bytes >> 20)
    }
}

fn auto_label(label: Option<String>) -> String {
    match label {
        Some(label) if !label.is_empty() => format!("* {label}"),
        _ => "*".to_string(),
    }
}

fn method_options(format: ArchiveFormat, level: Level, method: Option<Method>) -> Vec<String> {
    let mut values = Vec::new();
    let auto_method = if format.supports_levels() && level == Level::STORE {
        None
    } else {
        method.or_else(|| format.default_method())
    };
    values.push(auto_label(
        auto_method.map(|method| method.label_ru().to_string()),
    ));
    values.extend(
        format
            .methods()
            .iter()
            .map(|method| method.label_ru().to_string()),
    );
    values
}

fn dictionary_options(
    format: ArchiveFormat,
    level: Level,
    method: Option<Method>,
    dictionary: Option<u64>,
) -> Vec<String> {
    let auto = auto_options(format, level, method, dictionary, cpus());
    let mut values = vec![auto_label(auto.dictionary.map(dictionary_size_label))];
    let Some(method) = method
        .or_else(|| format.default_method())
        .filter(|method| method.has_dictionary())
    else {
        return values;
    };
    values.extend(
        dictionary_options_values(format, method)
            .into_iter()
            .map(dictionary_size_label),
    );
    values
}

fn order_options(
    format: ArchiveFormat,
    level: Level,
    method: Option<Method>,
    dictionary: Option<u64>,
) -> Vec<String> {
    let auto = auto_options(format, level, method, dictionary, cpus());
    let mut values = vec![auto_label(auto.order.map(|order| order.to_string()))];
    let Some(method) = method
        .or_else(|| format.default_method())
        .filter(|method| method.has_order())
    else {
        return values;
    };
    values.extend(
        order_options_values(format, method)
            .into_iter()
            .map(|order| order.to_string()),
    );
    values
}

fn block_options(
    format: ArchiveFormat,
    level: Level,
    method: Option<Method>,
    dictionary: Option<u64>,
) -> Vec<String> {
    let auto = auto_options(format, level, method, dictionary, cpus());
    let mut values = vec![auto_label(auto.block_size.map(block_size_label))];
    if !format.supports_solid() {
        return values;
    }
    values.push("По размеру файла".to_string());
    values.extend(
        block_size_options_values()
            .into_iter()
            .map(block_size_label),
    );
    values.push("Непрерывный".to_string());
    values
}

fn thread_options(
    format: ArchiveFormat,
    level: Level,
    method: Option<Method>,
    dictionary: Option<u64>,
) -> Vec<String> {
    let auto = auto_options(format, level, method, dictionary, cpus());
    let mut values = vec![auto_label(auto.threads.map(|threads| threads.to_string()))];
    if !format.supports_threads() {
        return values;
    }
    values.extend(
        thread_options_values(format, method, cpus())
            .into_iter()
            .map(|threads| threads.to_string()),
    );
    values
}

/// Заполняет все селекты диалога: значения «Авто» пересчитываются от формата,
/// уровня, метода и словаря, явный выбор пользователя сохраняется.
pub(crate) fn refresh_create_selects(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    let format = dialog.format;
    let level = dialog.level;
    let method = dialog.method;
    let dictionary = dialog.dictionary;

    set_create_select(
        &bindings.format_select,
        CREATE_FORMATS
            .iter()
            .map(|format| format.id().to_string())
            .collect(),
        CREATE_FORMATS.iter().position(|item| *item == format),
        window,
        cx,
    );

    set_create_select(
        &bindings.update_select,
        UPDATE_MODES.iter().map(|s| s.to_string()).collect(),
        Some(0),
        window,
        cx,
    );

    let level_idx = CREATE_LEVELS
        .iter()
        .position(|item| *item == level)
        .unwrap_or(3);
    set_create_select(
        &bindings.level_select,
        CREATE_LEVELS
            .iter()
            .map(|value| value.option_label())
            .collect(),
        Some(level_idx),
        window,
        cx,
    );

    let methods = method_options(format, level, method);
    let method_index = method
        .and_then(|method| format.methods().iter().position(|item| *item == method))
        .map(|index| index + 1)
        .unwrap_or(0);
    set_create_select(
        &bindings.method_select,
        methods,
        Some(method_index),
        window,
        cx,
    );

    let dictionaries = dictionary_options(format, level, method, dictionary);
    let dict_index = dialog
        .dictionary
        .and_then(|value| {
            dictionary_options_values(
                format,
                method
                    .or_else(|| format.default_method())
                    .unwrap_or(Method::Store),
            )
            .iter()
            .position(|item| *item == value)
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    if dialog.dictionary.is_some() && dict_index == 0 {
        dialog.dictionary = None;
    }
    set_create_select(
        &bindings.dictionary_select,
        dictionaries,
        Some(if dialog.dictionary.is_some() {
            dict_index
        } else {
            0
        }),
        window,
        cx,
    );

    let orders = order_options(format, level, method, dictionary);
    let order_index = dialog
        .order
        .and_then(|value| {
            order_options_values(
                format,
                method
                    .or_else(|| format.default_method())
                    .unwrap_or(Method::Store),
            )
            .iter()
            .position(|item| *item == value)
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    if dialog.order.is_some() && order_index == 0 {
        dialog.order = None;
    }
    set_create_select(
        &bindings.order_select,
        orders,
        Some(if dialog.order.is_some() {
            order_index
        } else {
            0
        }),
        window,
        cx,
    );

    let blocks = block_options(format, level, method, dictionary);
    let block_index = match dialog.block_size {
        BlockSize::Auto => 0,
        BlockSize::Off => 1,
        BlockSize::Size(bytes) => block_size_options_values()
            .iter()
            .position(|item| *item == bytes)
            .map(|index| index + 2)
            .unwrap_or(0),
        BlockSize::Full => blocks.len().saturating_sub(1),
    };
    if !matches!(dialog.block_size, BlockSize::Auto) && block_index == 0 {
        dialog.block_size = BlockSize::Auto;
    }
    set_create_select(
        &bindings.block_select,
        blocks,
        Some(block_index),
        window,
        cx,
    );

    let threads = thread_options(format, level, method, dictionary);
    let thread_index = dialog
        .threads
        .and_then(|value| {
            thread_options_values(format, method, cpus())
                .iter()
                .position(|item| *item == value)
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    if dialog.threads.is_some() && thread_index == 0 {
        dialog.threads = None;
    }
    set_create_select(
        &bindings.threads_select,
        threads,
        Some(if dialog.threads.is_some() {
            thread_index
        } else {
            0
        }),
        window,
        cx,
    );

    set_create_select(
        &bindings.memory_select,
        MEMORY_OPTIONS.iter().map(|s| s.to_string()).collect(),
        Some(0),
        window,
        cx,
    );

    set_create_select(
        &bindings.paths_select,
        [CreatePathMode::Relative, CreatePathMode::Full]
            .into_iter()
            .map(|mode| mode.label_ru().to_string())
            .collect(),
        Some(path_mode_index(dialog.path_mode)),
        window,
        cx,
    );

    // Метод шифрования зависит от формата: 7z знает только AES-256, zip —
    // ещё и совместимый ZipCrypto.
    let encryption = if format.supports_encryption() {
        dialog.encryption
    } else {
        default_encryption(format)
    };
    dialog.encryption = encryption;
    set_create_select(
        &bindings.encryption_select,
        encryption_options(format),
        Some(encryption_index(format, encryption)),
        window,
        cx,
    );
}

/// Смена формата: имя получает новое расширение, несовместимые настройки
/// сбрасываются в «Авто», как в диалоге 7-Zip.
pub(crate) fn apply_create_format(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    format: ArchiveFormat,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    if dialog.format == format {
        return;
    }
    let previous_format = dialog.format;
    dialog.format = format;
    let current = bindings.archive.read(cx).value().to_string();
    let renamed = archive_name_with_extension(&current, format.extension());
    bindings.archive.update(cx, |state, cx| {
        state.set_value(renamed, window, cx);
    });

    dialog.encryption = default_encryption(format);

    if !format.supports_levels() {
        dialog.level = Level::STORE;
    } else if !previous_format.supports_levels() {
        dialog.level = Level::NORMAL;
    }
    if dialog
        .method
        .is_some_and(|method| !format.methods().contains(&method))
    {
        dialog.method = None;
    }
    if !format.supports_solid() {
        dialog.block_size = BlockSize::Auto;
    }
    if !format.supports_threads() {
        dialog.threads = None;
    }
    if !format.supports_encrypt_names() {
        dialog.encrypt_names = false;
    }
    if !format.supports_encryption() {
        bindings.password.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        bindings.repeat.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        dialog.encrypt_names = false;
        dialog.show_password = false;
    }
    refresh_create_selects(dialog, bindings, window, cx);
}

pub(crate) fn apply_create_level(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    level: Level,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    dialog.level = level;
    if level == Level::STORE {
        dialog.method = None;
        dialog.dictionary = None;
        dialog.order = None;
        dialog.block_size = BlockSize::Auto;
    }
    refresh_create_selects(dialog, bindings, window, cx);
}

pub(crate) fn apply_create_method(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    index: usize,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    dialog.method = method_by_index(dialog.format, index);
    refresh_create_selects(dialog, bindings, window, cx);
}

pub(crate) fn apply_create_dictionary(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    index: usize,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    dialog.dictionary = dictionary_by_index(dialog.format, dialog.method, index);
    refresh_create_selects(dialog, bindings, window, cx);
}

pub(crate) fn apply_create_order(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    index: usize,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    dialog.order = order_by_index(dialog.format, dialog.method, index);
    refresh_create_selects(dialog, bindings, window, cx);
}

pub(crate) fn apply_create_block(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    index: usize,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    dialog.block_size = block_by_index(dialog.format, index);
    refresh_create_selects(dialog, bindings, window, cx);
}

pub(crate) fn apply_create_threads(
    dialog: &mut CreateDialog,
    bindings: &CreateBindings,
    index: usize,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    dialog.threads = threads_by_index(dialog.format, dialog.method, index);
    refresh_create_selects(dialog, bindings, window, cx);
}

pub(crate) fn apply_create_paths(
    dialog: &mut CreateDialog,
    index: usize,
    _window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    if let Some(mode) = path_mode_by_index(index) {
        dialog.path_mode = mode;
    }
    cx.notify();
}

pub(crate) fn apply_create_encryption(
    dialog: &mut CreateDialog,
    index: usize,
    _window: &mut Window,
    cx: &mut Context<MainWindow>,
) {
    dialog.encryption = encryption_by_index(index);
    cx.notify();
}

/// Индекс 0 - 7z, далее — порядок списка [`CREATE_FORMATS`].
pub(crate) fn format_by_index(index: usize) -> Option<ArchiveFormat> {
    CREATE_FORMATS.get(index).copied()
}

pub(crate) fn level_by_index(index: usize) -> Option<Level> {
    CREATE_LEVELS.get(index).copied()
}

fn method_by_index(format: ArchiveFormat, index: usize) -> Option<Method> {
    let index = index.checked_sub(1)?;
    format.methods().get(index).copied()
}

fn dictionary_by_index(format: ArchiveFormat, method: Option<Method>, index: usize) -> Option<u64> {
    let index = index.checked_sub(1)?;
    let method = method
        .or_else(|| format.default_method())
        .filter(|method| method.has_dictionary())?;
    dictionary_options_values(format, method)
        .get(index)
        .copied()
}

fn order_by_index(format: ArchiveFormat, method: Option<Method>, index: usize) -> Option<u32> {
    let index = index.checked_sub(1)?;
    let method = method
        .or_else(|| format.default_method())
        .filter(|method| method.has_order())?;
    order_options_values(format, method).get(index).copied()
}

fn block_by_index(format: ArchiveFormat, index: usize) -> BlockSize {
    if index == 0 || !format.supports_solid() {
        return BlockSize::Auto;
    }
    if index == 1 {
        return BlockSize::Off;
    }
    let sizes = block_size_options_values();
    if index == sizes.len() + 2 {
        return BlockSize::Full;
    }
    sizes
        .get(index.saturating_sub(2))
        .copied()
        .map(BlockSize::Size)
        .unwrap_or(BlockSize::Auto)
}

fn threads_by_index(format: ArchiveFormat, method: Option<Method>, index: usize) -> Option<u32> {
    let index = index.checked_sub(1)?;
    thread_options_values(format, method, cpus())
        .get(index)
        .copied()
        .filter(|threads| *threads > 0)
}

/// Заменяет расширение у пути целиком: каталог может содержать точки, поэтому
/// резать по последней точке строки нельзя.
pub(crate) fn archive_name_with_extension(name: &str, extension: &str) -> String {
    let name = name.trim_end();
    let mut path = PathBuf::from(name);
    if path.set_extension(extension) {
        path.display().to_string()
    } else {
        name.to_string()
    }
}

// Ниже — тонкие обёртки над core: они нужны только чтобы не повторять
// имена `dictionary_options` и т. п. в этом файле с локальными функциями.
fn dictionary_options_values(format: ArchiveFormat, method: Method) -> Vec<u64> {
    archiver_core::dictionary_options(format, method)
}

fn order_options_values(format: ArchiveFormat, method: Method) -> Vec<u32> {
    archiver_core::order_options(format, method)
}

fn block_size_options_values() -> Vec<u64> {
    archiver_core::block_size_options()
}

fn thread_options_values(format: ArchiveFormat, method: Option<Method>, cpus: u32) -> Vec<u32> {
    archiver_core::thread_options(format, method, cpus)
}

/// Какое поле ведёт выпадающий список истории.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryTarget {
    Archive,
    Volume,
}

/// Редактируемое поле с историей — «комбо» в терминах 7-Zip.
///
/// В ките есть `Select` (только выбор из списка) и `Combobox` (тоже без
/// свободного ввода), поэтому здесь Input + стрелка с китовым попапом
/// (`menu::anchored_popup` на каноничной поверхности): текст правится
/// руками, а история только подсказывает недавние значения.
#[allow(clippy::too_many_arguments)]
fn combo_field(
    id: &'static str,
    input: &Entity<InputState>,
    history: Vec<String>,
    open: bool,
    target: HistoryTarget,
    c: &Colors,
    weak: WeakEntity<MainWindow>,
    window: &Window,
    cx: &mut Context<MainWindow>,
) -> impl IntoElement {
    let weak_content = weak.clone();
    let history_c = history.clone();
    let id_c = id;
    let popover = gpui_kit_theme::menu::anchored_popup(
        cx,
        (id, 0u32),
        gpui_kit_theme::button::compact_icon_button((id, 1u32), IconName::ChevronDown)
            .tooltip("Недавние значения")
            .ghost()
            .control_size()
            .tab_stop(false),
        open,
        Anchor::TopRight,
        px(1.),
        move |open, this, _window, cx| {
            this.set_create_dropdown(target, open, cx);
        },
        move |_window, cx| {
            let palette = gpui_kit_theme::active_palette(cx);
            // Без лимита высоты и скролла: выпадашка растёт под список истории.
            let mut list = gpui_kit_theme::menu::popup_surface(&palette)
                .w(px(380.))
                .gap(gpui_kit_theme::GAP_XXS);
            if history_c.is_empty() {
                list = list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_body()
                        .text_color(palette.text_muted)
                        .child("Пока пусто"),
                );
            }
            for (index, value) in history_c.iter().enumerate() {
                let label = value.clone();
                let value = value.clone();
                let weak = weak_content.clone();
                list = list.child(gpui_kit_theme::menu::popup_row_button(
                    (id_c, index as u64),
                    &palette,
                    label,
                    move |_event, window, cx| {
                        let value = value.clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.pick_create_history(target, value, window, cx);
                        });
                        cx.stop_propagation();
                    },
                ));
            }
            list.into_any_element()
        },
    )
    .flex_none();

    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    gpui_kit_theme::field::field_frame(
        &c.palette,
        focused,
        false,
        h_flex()
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(gpui_kit_theme::field::frameless_input(input)),
            )
            .child(popover),
    )
}

impl MainWindow {
    /// Открыть/закрыть список истории у поля диалога создания.
    pub(crate) fn set_create_dropdown(
        &mut self,
        target: HistoryTarget,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(Modal::Create(dialog)) = &mut self.state.modal {
            match target {
                HistoryTarget::Archive => dialog.archive_dropdown = open,
                HistoryTarget::Volume => dialog.volume_dropdown = open,
            }
            cx.notify();
        }
    }

    /// Выбрать значение из истории: подставляем в поле и закрываем список.
    pub(crate) fn pick_create_history(
        &mut self,
        target: HistoryTarget,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Modal::Create(dialog)) = &mut self.state.modal {
            match target {
                HistoryTarget::Archive => {
                    if let Some(bindings) = &self.shell.create_bindings {
                        bindings
                            .archive
                            .update(cx, |state, cx| state.set_value(value, window, cx));
                    }
                    dialog.archive_dropdown = false;
                }
                HistoryTarget::Volume => {
                    if let Some(bindings) = &self.shell.create_bindings {
                        bindings
                            .volume
                            .update(cx, |state, cx| state.set_value(value, window, cx));
                    }
                    dialog.volume_dropdown = false;
                }
            }
            cx.notify();
        }
    }
}

impl MainWindow {
    pub(crate) fn dialog_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(Modal::Create(dialog)) = &self.state.modal else {
            return None;
        };
        let bindings = self
            .shell
            .create_bindings
            .as_ref()
            .expect("open create dialog has its bindings");

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let encrypt_names = dialog.encrypt_names;
        let show_password = dialog.show_password;
        let compress_open = dialog.compress_open;
        let delete_after = dialog.delete_after;
        let password_empty = bindings.password.read(cx).value().is_empty();
        let controls = create_control_state(dialog, password_empty, cpus());
        let dictionary_enabled = controls.dictionary_enabled;
        let order_enabled = controls.order_enabled;
        let block_enabled = controls.block_enabled;
        let threads_enabled = controls.threads_enabled;
        let level_enabled = controls.level_enabled;
        let method_enabled = controls.method_enabled;
        let encryption_enabled = controls.encryption_enabled;
        let encrypt_names_enabled = controls.encrypt_names_enabled;
        let encryption_select_enabled = controls.encryption_select_enabled;
        let decompress_memory = controls.decompress_memory;
        let compress_memory_info = controls.compress_memory_info;
        let hardware_threads = cpus();
        let archive_history = self.state.create_history.archives.clone();
        let volume_history = create_volume_history(&self.state.create_history);

        // Доступность селектов живёт в их entity: ставим до построения
        // элементов, пока `cx` ещё не занят замыканием `input` ниже.
        for (select, disabled) in [
            (&bindings.format_select, false),
            (&bindings.level_select, !level_enabled),
            (&bindings.method_select, !method_enabled),
            (&bindings.dictionary_select, !dictionary_enabled),
            (&bindings.order_select, !order_enabled),
            (&bindings.block_select, !block_enabled),
            (&bindings.threads_select, !threads_enabled),
            (&bindings.memory_select, false),
            (&bindings.update_select, false),
            (&bindings.paths_select, false),
            (&bindings.encryption_select, !encryption_select_enabled),
        ] {
            select.update(cx, |field, cx| field.set_disabled(cx, disabled));
        }

        let weak = cx.entity().downgrade();

        let input = |cx: &mut Context<MainWindow>, state: &Entity<InputState>, disabled| {
            framed_input(cx, window, state, disabled)
        };
        let select = |state: &CreateSelect| state.clone();

        // В 7-Zip: сверху над полем — папка архива, слева подпись «Архив:»,
        // в поле — имя файла архива, справа кнопка «…»
        let dir_prefix = display_path(&dialog.directory);
        let dir_prefix_display = if dir_prefix.ends_with('\\') || dir_prefix.ends_with('/') {
            dir_prefix
        } else {
            format!("{dir_prefix}\\")
        };

        let archive_row = v_flex()
            .gap(gpui_kit_theme::GAP_XXS)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(60.)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .text_body()
                            .text_color(c.muted)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(dir_prefix_display),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(60.)).flex_none().text_body().child("Архив:"))
                    .child(div().flex_1().min_w(px(0.)).child(combo_field(
                        "dlg-create-archive",
                        &bindings.archive,
                        archive_history,
                        dialog.archive_dropdown,
                        HistoryTarget::Archive,
                        &c,
                        weak.clone(),
                        window,
                        cx,
                    )))
                    .child(
                        gpui_kit_theme::button::compact_button("dlg-archive-browse", "…")
                            .tooltip("Выбрать папку")
                            .tab_stop(false)
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.open_picker(PickerTarget::CreateArchive, window, cx);
                                cx.notify();
                            })),
                    ),
            );

        let left = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap_2()
            .child(create_row(
                "Формат архива:",
                select(&bindings.format_select),
                &c,
            ))
            .child(option_row_w(
                220.,
                "Уровень сжатия:",
                level_enabled,
                select(&bindings.level_select),
                &c,
            ))
            .child(option_row_w(
                220.,
                "Метод сжатия:",
                method_enabled,
                select(&bindings.method_select),
                &c,
            ))
            .child(option_row_w(
                220.,
                "Размер словаря:",
                dictionary_enabled,
                select(&bindings.dictionary_select),
                &c,
            ))
            .child(option_row_w(
                220.,
                "Размер слова:",
                order_enabled,
                select(&bindings.order_select),
                &c,
            ))
            .child(option_row_w(
                220.,
                "Размер блока:",
                block_enabled,
                select(&bindings.block_select),
                &c,
            ))
            .child(option_row_w(
                220.,
                "Число потоков:",
                threads_enabled,
                h_flex()
                    .items_center()
                    .gap_1()
                    .child(select(&bindings.threads_select))
                    .child(
                        div()
                            .flex_none()
                            .text_body()
                            .text_color(c.muted)
                            .child(format!("/ {hardware_threads}")),
                    ),
                &c,
            ))
            .child(
                v_flex()
                    .gap(gpui_kit_theme::GAP_XXS)
                    .child(create_row_w(
                        220.,
                        "Объем памяти для упаковки:",
                        true,
                        select(&bindings.memory_select),
                        &c,
                    ))
                    .child(
                        h_flex().child(
                            div()
                                .w(px(220.))
                                .flex_none()
                                .text_body()
                                .text_color(c.muted)
                                .child(compress_memory_info),
                        ),
                    ),
            )
            .child(create_row(
                "Объем памяти для распаковки:",
                div()
                    .h_6()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr_2()
                    .text_body()
                    .child(decompress_memory),
                &c,
            ))
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_body()
                            .child("Разбить на тома размером (в байтах):"),
                    )
                    .child(combo_field(
                        "dlg-create-volume",
                        &bindings.volume,
                        volume_history,
                        dialog.volume_dropdown,
                        HistoryTarget::Volume,
                        &c,
                        weak.clone(),
                        window,
                        cx,
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_body().child("Параметры:"))
                    .child(input(cx, &bindings.params, false)),
            )
            .child(
                h_flex()
                    .pt_1()
                    .child(gpui_kit_theme::button::compact_button(
                        "dlg-create-options-btn",
                        "Настройки",
                    )),
            );

        let right = v_flex()
            .w(px(380.))
            .flex_none()
            .gap_2()
            .child(create_row_w(
                120.,
                "Режим изменения:",
                true,
                select(&bindings.update_select),
                &c,
            ))
            .child(create_row_w(
                120.,
                "Пути к файлам:",
                true,
                select(&bindings.paths_select),
                &c,
            ))
            .child(
                gpui_kit_theme::dialog::section_card(&c.palette)
                    .gap_2()
                    .child(div().text_body().text_color(c.muted).child("Опции"))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "dlg-sfx",
                                    "Создать SFX-архив",
                                    false,
                                )
                                .tooltip("Модуль SFX не поставляется")
                                .disabled(true),
                            )
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "dlg-compress-open",
                                    "Сжимать открытые для записи файлы",
                                    compress_open,
                                )
                                .on_change(cx.listener(
                                    |this, checked: &bool, _window, cx| {
                                        if let Some(Modal::Create(dialog)) = &mut this.state.modal {
                                            dialog.compress_open = *checked;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "dlg-delete-after",
                                    "Удалить файлы после сжатия",
                                    delete_after,
                                )
                                .on_change(cx.listener(
                                    |this, checked: &bool, _window, cx| {
                                        if let Some(Modal::Create(dialog)) = &mut this.state.modal {
                                            dialog.delete_after = *checked;
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                gpui_kit_theme::dialog::section_card(&c.palette)
                    .gap_2()
                    .child(div().text_body().text_color(c.muted).child("Шифрование"))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(option_row_w(
                                120.,
                                "Введите пароль:",
                                encryption_enabled,
                                input(cx, &bindings.password, !encryption_enabled),
                                &c,
                            ))
                            .child(option_row_w(
                                120.,
                                "Повторите пароль:",
                                encryption_enabled,
                                input(cx, &bindings.repeat, !encryption_enabled),
                                &c,
                            ))
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "dlg-show-pass",
                                    "Показать пароль",
                                    show_password,
                                )
                                .disabled(!encryption_enabled)
                                .on_change(cx.listener(
                                    |this, checked: &bool, window, cx| {
                                        if let Some(Modal::Create(dialog)) = &mut this.state.modal {
                                            dialog.show_password = *checked;
                                            // Маску переключаем у обоих полей:
                                            // пароль и повтор должны
                                            // выглядеть одинаково.
                                            let masked = !*checked;
                                            if let Some(bindings) = &this.shell.create_bindings {
                                                bindings.password.update(cx, |state, cx| {
                                                    state.set_masked(masked, window, cx)
                                                });
                                                bindings.repeat.update(cx, |state, cx| {
                                                    state.set_masked(masked, window, cx)
                                                });
                                            }
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(create_row_w(
                                120.,
                                "Метод шифрования:",
                                encryption_select_enabled,
                                select(&bindings.encryption_select),
                                &c,
                            ))
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "dlg-enc",
                                    "Шифровать имена файлов",
                                    encrypt_names,
                                )
                                .disabled(!encrypt_names_enabled)
                                .on_change(cx.listener(
                                    |this, checked: &bool, _window, cx| {
                                        if let Some(Modal::Create(dialog)) = &mut this.state.modal {
                                            dialog.encrypt_names = *checked;
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );

        let body = v_flex()
            .gap_3()
            .child(archive_row)
            .child(h_flex().items_start().gap_6().child(left).child(right))
            // Ошибка — внизу диалога, красной строкой: «имя занято» в статус-баре
            // легко не заметить, а кнопка OK при этом остаётся живой.
            .children(dialog.error.clone().map(|text| {
                div()
                    .text_body()
                    .text_color(c.error())
                    .whitespace_normal()
                    .child(text)
            }));

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(dialog_button("dlg-create", "OK").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.submit_create(cx);
                    if this.state.modal.is_none() {
                        window.focus(&this.shell.focus, cx);
                    }
                    cx.notify();
                },
            )))
            .child(dialog_button("dlg-cancel", "Отмена").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.close_modal();
                    window.focus(&this.shell.focus, cx);
                    cx.notify();
                },
            )))
            .child(Self::soon_button(cx, "Помощь"));

        Some(ModalParts {
            title: "Добавить к архиву".into(),
            width: 860.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        archive_name_with_extension, archive_stem_range, block_by_index, block_size_label,
        block_size_options_values, cpus, dictionary_by_index, dictionary_options_values,
        encryption_by_index, format_by_index, level_by_index, method_by_index, order_by_index,
        order_options_values, path_mode_by_index, path_mode_index, thread_options_values,
        threads_by_index,
    };
    use crate::biz::dialogs::dictionary_size_label;
    use crate::biz::ops::strip_verbatim_path;
    use crate::{ArchiveFormat, BlockSize, CreatePathMode, EncryptionMethod, Level, Method};
    use std::path::{Path, PathBuf};

    #[test]
    fn dictionary_sizes_keep_megabytes_like_7zip() {
        assert_eq!(dictionary_size_label(64 << 10), "64 KB");
        assert_eq!(dictionary_size_label(256 << 10), "256 KB");
        assert_eq!(dictionary_size_label(1024 << 20), "1024 MB");
        assert_eq!(dictionary_size_label(3840 << 20), "3840 MB");
    }

    #[test]
    fn block_sizes_switch_to_gigabytes() {
        assert_eq!(block_size_label(1 << 20), "1 MB");
        assert_eq!(block_size_label(16 << 30), "16 GB");
        assert_eq!(block_size_label((3 << 30) + (512 << 20)), "3584 MB");
    }

    #[test]
    fn create_select_indices_map_to_values() {
        assert_eq!(format_by_index(0), Some(ArchiveFormat::SevenZip));
        assert_eq!(format_by_index(1), Some(ArchiveFormat::Zip));
        assert_eq!(format_by_index(2), Some(ArchiveFormat::Tar));
        assert_eq!(format_by_index(3), Some(ArchiveFormat::Wim));
        assert_eq!(format_by_index(4), None);
        assert_eq!(level_by_index(5), Some(Level::new(9)));
        assert_eq!(level_by_index(6), None);

        assert_eq!(path_mode_by_index(0), Some(CreatePathMode::Relative));
        assert_eq!(path_mode_by_index(1), Some(CreatePathMode::Full));
        assert_eq!(path_mode_by_index(2), None);
        assert_eq!(path_mode_index(CreatePathMode::Absolute), 1);
        assert_eq!(encryption_by_index(0), EncryptionMethod::Aes256);
        assert_eq!(encryption_by_index(1), EncryptionMethod::ZipCrypto);

        assert_eq!(method_by_index(ArchiveFormat::SevenZip, 0), None);
        assert_eq!(
            method_by_index(ArchiveFormat::SevenZip, 1),
            ArchiveFormat::SevenZip.methods().first().copied()
        );

        assert_eq!(
            dictionary_by_index(ArchiveFormat::SevenZip, Some(Method::Lzma), 0),
            None
        );
        let dictionaries = dictionary_options_values(ArchiveFormat::SevenZip, Method::Lzma);
        assert_eq!(
            dictionary_by_index(ArchiveFormat::SevenZip, Some(Method::Lzma), 1),
            dictionaries.first().copied()
        );

        assert_eq!(
            order_by_index(ArchiveFormat::SevenZip, Some(Method::Lzma), 0),
            None
        );
        let orders = order_options_values(ArchiveFormat::SevenZip, Method::Lzma);
        assert_eq!(
            order_by_index(ArchiveFormat::SevenZip, Some(Method::Lzma), 1),
            orders.first().copied()
        );

        assert_eq!(block_by_index(ArchiveFormat::SevenZip, 0), BlockSize::Auto);
        assert_eq!(block_by_index(ArchiveFormat::SevenZip, 1), BlockSize::Off);
        let blocks = block_size_options_values();
        assert_eq!(
            block_by_index(ArchiveFormat::SevenZip, 2),
            BlockSize::Size(blocks[0])
        );
        assert_eq!(
            block_by_index(ArchiveFormat::SevenZip, blocks.len() + 2),
            BlockSize::Full
        );

        assert_eq!(
            threads_by_index(ArchiveFormat::SevenZip, Some(Method::Lzma), 0),
            None
        );
        let threads = thread_options_values(ArchiveFormat::SevenZip, Some(Method::Lzma), cpus());
        assert_eq!(
            threads_by_index(ArchiveFormat::SevenZip, Some(Method::Lzma), 1),
            threads.first().copied()
        );
    }

    #[test]
    fn format_change_replaces_the_archive_extension() {
        assert_eq!(archive_name_with_extension("7ruzt.7z", "zip"), "7ruzt.zip");
        assert_eq!(archive_name_with_extension("7ruzt", "tar"), "7ruzt.tar");
        assert_eq!(
            archive_name_with_extension("my.backup.7z", "wim"),
            "my.backup.wim"
        );
        // Точки в каталоге не должны съедаться: расширение меняется у файла.
        assert_eq!(
            archive_name_with_extension(r"C:\a.b\7ruzt", "zip"),
            r"C:\a.b\7ruzt.zip"
        );
    }

    #[test]
    fn archive_stem_range_covers_the_name_without_extension() {
        let value = r"C:\vibecode\7ruzt\demo.7z";
        let range = archive_stem_range(value);
        assert_eq!(&value[range.clone()], "demo");

        let value = r"C:\a.b\demo";
        let range = archive_stem_range(value);
        assert_eq!(&value[range], "demo");

        let value = r"C:\a.b\my.backup.7z";
        let range = archive_stem_range(value);
        assert_eq!(&value[range], "my.backup");

        let value = ".7z";
        let range = archive_stem_range(value);
        assert_eq!(&value[range], ".7z");
    }

    #[test]
    fn verbatim_prefix_is_hidden_from_the_archive_field() {
        assert_eq!(
            strip_verbatim_path(Path::new(r"\\?\C:\vibecode\a.7z")),
            PathBuf::from(r"C:\vibecode\a.7z")
        );
        assert_eq!(
            strip_verbatim_path(Path::new(r"\\?\UNC\server\share\a.7z")),
            PathBuf::from(r"\\server\share\a.7z")
        );
        assert_eq!(
            strip_verbatim_path(Path::new(r"C:\vibecode\a.7z")),
            PathBuf::from(r"C:\vibecode\a.7z")
        );
    }
}
