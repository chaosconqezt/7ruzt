//! Тема окна в одном месте: кегль, гарнитура, цвета и метрики.
//!
//! Цвета не хардкодим, а берём из темы gpui-kit через [`Theme`] — тогда правка
//! темы кита меняет и наше окно. Здесь же собраны размеры: список, шапка,
//! статус-бар, колонки.
//!
//! **Один кегль на всё окно.** [`font_size`] — единственное число, от которого
//! масштабируется интерфейс: от него считается `rem` (база сетки кита) и все
//! метрики ниже. Исключение по договорённости — иконки: буквы в плашках и
//! логотип в «О программе» живут в своём масштабе.
//!
//! Гарнитуру не выбираем: кит держит системную (`Theme::font_family`,
//! `.SystemUIFont`) и сам подставляет установленную замену, если системная
//! недоступна. Свой шрифт сюда не прибиваем — на другой ОС его просто нет.
//!
//! Менять кегль надо через [`FontScale`] и [`apply`]: `Root` из gpui-component
//! на каждой отрисовке делает `window.set_rem_size(theme.font_size)`, поэтому
//! кегль живёт в теме, а не в окне. Подробности — в комментарии к [`init`].

use crate::prelude::*;
use crate::window::ViewMode;
use gpui_kit::component::{Size, Theme, ThemeConfig, ThemeMode, ThemeRegistry, ThemeSet};
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum FontScale {
    Small,
    #[default]
    Medium,
    Large,
}

impl FontScale {
    /// Кегль текста в логических пикселях.
    pub(crate) const fn font_px(self) -> f32 {
        match self {
            Self::Small => 12.0 - 4.0 / 3.0,
            Self::Medium => 12.0,
            Self::Large => 12.0 + 4.0 / 3.0,
        }
    }

    /// База сетки кита (`rem`) для масштаба.
    pub(crate) const fn rem(self) -> f32 {
        self.font_px() / 0.875
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Small => "Малый",
            Self::Medium => "Средний",
            Self::Large => "Большой",
        }
    }

    /// Значение для `--dump-state` и тестов.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Small,
            2 => Self::Large,
            _ => Self::Medium,
        }
    }
}

/// Выбранный масштаб текста. Он один на процесс: окно у приложения одно, а
/// метрики (высота строки, плитки) нужны и там, где `Context` нет — например,
/// в попадании мышью по списку.
static FONT_SCALE: AtomicU8 = AtomicU8::new(FontScale::Medium as u8);

pub(crate) fn font_scale() -> FontScale {
    FontScale::from_u8(FONT_SCALE.load(Ordering::Relaxed))
}

pub(crate) fn set_font_scale(scale: FontScale) {
    FONT_SCALE.store(scale as u8, Ordering::Relaxed);
}

/// База сетки кита: от неё считаются `px_*`, `gap_*` и `text_*`.
pub(crate) fn rem() -> f32 {
    font_scale().rem()
}

/// Кегль всего текста в приложении, в логических пикселях.
pub(crate) fn font_size() -> f32 {
    font_scale().font_px()
}

/// Единый размерный класс всех элементов управления.
///
/// Кнопки, поля ввода, выпадающие списки, галочки и радио берут размер отсюда:
/// у всех одна высота (Small = `h_6`) и один кегль (`text_sm`). Не задавай
/// размер виджета на месте — иначе соседние поля в одном диалоге разъезжаются
/// по высоте, а «мелкое» поле ещё и печатает другим кеглем.
pub const CONTROL_SIZE: Size = Size::Small;

/// Округление до целого пикселя: метрики ниже считаются от [`rem`], но высоты
/// строк и шапки должны быть целыми, иначе текст садится между пикселями.
fn snap(value: f32) -> f32 {
    (value + 0.5).floor()
}

/// Высота строки списка: в Windows 11 Explorer компактный вид строки
/// имеет шаг ровно 21 px (16 px значок + отступы).
pub(crate) fn row_h() -> f32 {
    snap(rem() * 1.53125)
}

/// Вертикальный отступ меню.
pub(crate) fn menu_pad_y() -> f32 {
    rem() * 0.25
}

/// Шаг строки меню (18–19 px при базовом масштабе, как в 7-Zip FM).
pub(crate) fn menu_item_h() -> f32 {
    snap(rem() * 1.35)
}

/// Шапка таблицы в стиле Windows 11 (28 px).
pub(crate) fn header_h() -> f32 {
    snap(rem() * 2.0)
}

/// Статус-бар в стиле Windows 11 (24 px).
pub(crate) fn status_h() -> f32 {
    snap(rem() * 1.75)
}

/// Ширина полосы прокрутки.
pub(crate) fn scrollbar_w() -> f32 {
    snap(rem() * 1.1)
}

/// Размеры значков Windows 11:
/// - Таблица и обычный список: 16×16 px
/// - Мелкие значки: 16×16 px
/// - Крупные значки: 32×32 px
pub const ICON_DETAILS: f32 = 16.0;
pub const ICON_SMALL: f32 = 16.0;
pub const ICON_LARGE: f32 = 32.0;

/// Клетка значка в режимах «крупные/мелкие значки».
///
/// Размеры выводим из того же [`rem`]: масштаб текста остаётся одним рычагом.
pub(crate) fn tile_width(mode: ViewMode) -> f32 {
    match mode {
        ViewMode::LargeIcons => snap(rem() * 6.5),
        ViewMode::SmallIcons => snap(rem() * 5.5),
        _ => 0.,
    }
}

pub(crate) fn tile_height(mode: ViewMode) -> f32 {
    match mode {
        ViewMode::LargeIcons => snap(rem() * 5.5),
        ViewMode::SmallIcons => snap(rem() * 2.5),
        _ => row_h(),
    }
}

/// Ширины колонок. «Имя» тянется на всё оставшееся место.
/// Это фиксированные ширины, как в 7-Zip FM: их задаёт содержимое колонки,
/// а не кегль, поэтому они не пересчитываются от [`font_size`].
pub const COL_SIZE: f32 = 90.;
pub const COL_MODIFIED: f32 = 150.;
pub const COL_CREATED: f32 = 150.;
pub const COL_COMMENT: f32 = 140.;
pub const COL_DIRS: f32 = 70.;
pub const COL_FILES: f32 = 70.;

/// Ширина подписи в строке диалога.
pub const DIALOG_LABEL_W: f32 = 150.;

/// Палитра окна: имена по смыслу, значения — из темы кита.
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub bg: Hsla,
    pub fg: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub muted: Hsla,
    pub green: Hsla,
    pub blue: Hsla,
    pub cyan: Hsla,
    pub red: Hsla,
    pub yellow: Hsla,
    pub white: Hsla,
    pub black: Hsla,
    /// Фон шапки таблицы — семантический токен темы (`list.head`): он и задуман
    /// для списков и виден в обеих темах.
    pub list_head: Hsla,
}

impl Colors {
    pub fn new(theme: &Theme) -> Self {
        Self {
            bg: theme.background,
            fg: theme.foreground,
            border: theme.border,
            accent: theme.accent,
            muted: theme.muted_foreground,
            green: theme.green,
            blue: theme.blue,
            cyan: theme.cyan,
            red: theme.red,
            yellow: theme.yellow,
            white: hsla(0., 0., 1., 1.),
            black: hsla(0., 0., 0., 1.),
            list_head: theme.list_head,
        }
    }

    /// Фон шапки таблицы.
    pub fn header(&self) -> Hsla {
        self.list_head
    }

    /// Подсветка строки под курсором в стиле Windows 11 Fluent: деликатная
    /// полупрозрачность (6%), не перекрывающая текст и значки.
    pub fn hover(&self) -> Hsla {
        self.fg.opacity(0.06)
    }

    /// Фон выделенной строки: мягкий синий оттенок (12%), текст остаётся
    /// контрастным, а строка читается как выбранная плашка в стиле Windows 11.
    pub fn selected(&self) -> Hsla {
        self.blue.opacity(0.12)
    }

    /// Затемнение под модальным диалогом.
    pub fn overlay(&self) -> Hsla {
        self.black.opacity(0.25)
    }

    /// Ошибка в области списка.
    pub fn error(&self) -> Hsla {
        self.red
    }
}

/// Какая тема выбрана в «Вид → Тема».
///
/// `System` — не отдельная палитра, а режим слежения: при старте и при смене
/// системного оформления берём штатную светлую или «Тёмную» (Carbon).
/// Поэтому значение хранится у окна, а палитра приходит из кита или JSON.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ThemePreference {
    /// Как в системе (по умолчанию): светлая днём, «Тёмная» ночью.
    #[default]
    System,
    Light,
    /// Совсем чёрная палитра.
    Blackout,
    /// Тёмная серая.
    Graphite,
    /// Светлая серая.
    Silver,
    Barbie,
    Pony,
    /// Почти чёрная с янтарным акцентом — она же «Тёмная» и системная ночь.
    Carbon,
    /// Бело-кобальтовая.
    Gzhel,
    /// Тёмный неон: магента и циан.
    Guro,
}

impl ThemePreference {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => "Системная",
            Self::Light => "Светлая",
            Self::Carbon => "Тёмная",
            Self::Blackout => "Блэкаут",
            Self::Graphite => "Графит",
            Self::Silver => "Серебро",
            Self::Barbie => "Barbie",
            Self::Pony => "My Little Pony",
            Self::Gzhel => "Гжель",
            Self::Guro => "Гуро",
        }
    }

    /// Значение для `--dump-state` и тестов.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Blackout => "blackout",
            Self::Graphite => "graphite",
            Self::Silver => "silver",
            Self::Barbie => "barbie",
            Self::Pony => "pony",
            Self::Carbon => "carbon",
            Self::Gzhel => "gzhel",
            Self::Guro => "guro",
        }
    }
}

/// Ставит тему и кегль. Вызывать один раз после `gpui_kit::init`.
///
/// Почему через тему, а не через `window.set_rem_size`: `Root` из gpui-component
/// на каждой отрисовке (`RootPlugin::prepare`) делает
/// `window.set_rem_size(cx.theme().font_size)`. То есть `rem` окна — это всегда
/// `font_size` темы, и наш собственный `set_rem_size` затирается: сборка
/// проходит, а шрифт не меняется. Поэтому кегль живёт в теме.
///
/// Кегль ставим **после** смены режима: `Theme::change` загружает конфиг темы,
/// а он вправе нести свои размеры шрифта. Иначе переключение тёмной темы молча
/// вернуло бы системный кегль.
pub fn init(preference: ThemePreference, scale: FontScale, cx: &mut App) {
    set_font_scale(scale);
    apply(preference, None, cx);
}

/// Переключает палитру и заново применяет наш кегль. Возвращает предупреждение,
/// если внешний `themes.json` битый и применена встроенная копия: ошибку должно
/// быть видно, а галочка темы не должна врать.
///
/// `System` спрашивает оформление у платформы (`window.appearance()`, а без
/// окна — `cx.window_appearance()`): это работает и на Windows, и на macOS, и
/// на Linux через портал оформления. Остальные варианты задают режим явно.
pub(crate) fn apply(
    preference: ThemePreference,
    window: Option<&mut Window>,
    cx: &mut App,
) -> Option<String> {
    let mut warning = None;
    match preference {
        ThemePreference::System => {
            // «Системная» — штатная светлая днём и наша «Тёмная» (Carbon)
            // ночью; чужие светлые/тёмные палитры в реестре кита не оставляем.
            warning = register_system_themes(cx);
            Theme::sync_system_appearance(window, cx);
        }
        ThemePreference::Light => {
            // Своя светлая палитра могла остаться в реестре кита: возвращаем
            // штатную, иначе «Светлая» показала бы, например, «Серебро».
            let stock = ThemeRegistry::global(cx).default_light_theme().clone();
            Theme::update(cx, |theme| theme.light_theme = stock);
            Theme::change(ThemeMode::Light, window, cx);
        }
        // Свои палитры лежат в `themes.json` (рядом с exe или в исходниках),
        // а не в коде: цвет можно поправить, не пересобирая приложение.
        ThemePreference::Blackout
        | ThemePreference::Graphite
        | ThemePreference::Silver
        | ThemePreference::Barbie
        | ThemePreference::Pony
        | ThemePreference::Carbon
        | ThemePreference::Gzhel
        | ThemePreference::Guro => {
            apply_custom(preference, &mut warning, cx);
        }
    }
    Theme::update(cx, |theme| {
        theme.font_size = px(rem());
        #[cfg(target_os = "windows")]
        {
            theme.font_family = "Segoe UI Variable Text".into();
        }
    });
    warning
}

/// Читает набор тем: сначала файл рядом с exe/в каталоге, при ошибке —
/// встроенная копия. Второй элемент — предупреждение о битом внешнем файле.
fn load_theme_set() -> (ThemeSet, Option<String>) {
    let (text, external) = theme_json();
    match serde_json::from_str::<ThemeSet>(&text) {
        Ok(set) => (set, None),
        Err(err) => {
            let warning = external
                .then(|| format!("themes.json повреждён ({err}); применена встроенная тема"));
            let set = serde_json::from_str(include_str!("../themes.json"))
                .expect("встроенный themes.json корректен");
            (set, warning)
        }
    }
}

/// Регистрирует штатную светлую и «Тёмную» (Carbon) как пару для `System`.
///
/// Цвета не применяем: это сделает `Theme::sync_system_appearance`, выбрав
/// светлую или тёмную половину по оформлению ОС.
fn register_system_themes(cx: &mut App) -> Option<String> {
    let (carbon, warning) = load_theme(ThemePreference::Carbon);
    let (stock_light, stock_dark) = {
        let registry = ThemeRegistry::global(cx);
        (
            registry.default_light_theme().clone(),
            registry.default_dark_theme().clone(),
        )
    };
    let carbon = carbon.unwrap_or(stock_dark);
    Theme::update(cx, |theme| {
        theme.light_theme = stock_light;
        theme.dark_theme = carbon;
    });
    warning
}

/// Ищет тему в внешнем наборе, а если её там нет — во встроенном.
///
/// Внешний `themes.json` может быть старее приложения и не знать новых
/// палитр; тогда берём встроенную копию и предупреждаем.
fn load_theme(preference: ThemePreference) -> (Option<std::rc::Rc<ThemeConfig>>, Option<String>) {
    let (set, parse_warning) = load_theme_set();
    if let Some(config) = find_theme(&set, preference) {
        return (Some(config), parse_warning);
    }
    let embedded = serde_json::from_str::<ThemeSet>(include_str!("../themes.json"))
        .expect("встроенный themes.json корректен");
    if let Some(config) = find_theme(&embedded, preference) {
        let warning = parse_warning.or_else(|| {
            Some(format!(
                "В themes.json нет темы «{}»; применена встроенная",
                preference.label()
            ))
        });
        return (Some(config), warning);
    }
    let warning =
        parse_warning.or_else(|| Some(format!("В themes.json нет темы «{}»", preference.label())));
    (None, warning)
}

/// Применяет свою палитру из внешнего файла. Если файл битый или в нём нет
/// нужной темы — берём встроенную копию, а про внешний файл предупреждаем:
/// иначе галочка в меню показывала бы тему, которой на экране нет.
fn apply_custom(preference: ThemePreference, warning: &mut Option<String>, cx: &mut App) {
    let (config, theme_warning) = load_theme(preference);
    if let Some(text) = theme_warning {
        *warning = Some(text);
    }
    if let Some(config) = config {
        Theme::update(cx, |theme| theme.apply_config(&config));
    }
}

fn find_theme(set: &ThemeSet, preference: ThemePreference) -> Option<std::rc::Rc<ThemeConfig>> {
    set.themes
        .iter()
        .find(|theme| theme.name == preference.as_str())
        .cloned()
        .map(std::rc::Rc::new)
}

/// Файл рядом с exe главнее встроенного: так цвет правится без пересборки.
/// Второй элемент — внешний ли файл прочитан (битый внешний тоже возвращаем:
/// разбор и fallback делает [`apply_custom`], чтобы показать ошибку).
fn theme_json() -> (String, bool) {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && let Ok(text) = std::fs::read_to_string(dir.join("themes.json"))
    {
        return (text, true);
    }
    if let Ok(text) = std::fs::read_to_string("themes.json") {
        return (text, true);
    }
    (include_str!("../themes.json").to_string(), false)
}

#[cfg(test)]
mod tests {
    use super::{FontScale, ThemePreference};
    use gpui_kit::component::{Theme, ThemeMode, ThemeSet};
    use std::rc::Rc;

    #[test]
    fn system_and_medium_are_the_defaults() {
        assert_eq!(ThemePreference::default(), ThemePreference::System);
        assert_eq!(FontScale::default(), FontScale::Medium);
    }

    #[test]
    fn medium_is_twelve_pixels_and_neighbours_step_one_point() {
        let small = FontScale::Small.font_px();
        let medium = FontScale::Medium.font_px();
        let large = FontScale::Large.font_px();
        assert!((medium - 12.).abs() < 0.001, "база 12 px: {medium}");
        assert!((medium - small - 4. / 3.).abs() < 0.05, "малый −1 pt");
        assert!((large - medium - 4. / 3.).abs() < 0.05, "большой +1 pt");
    }

    #[test]
    fn menu_labels_and_dump_names_are_stable() {
        assert_eq!(ThemePreference::System.label(), "Системная");
        assert_eq!(ThemePreference::Carbon.label(), "Тёмная");
        assert_eq!(ThemePreference::Blackout.label(), "Блэкаут");
        assert_eq!(ThemePreference::Blackout.as_str(), "blackout");
        assert_eq!(ThemePreference::Graphite.label(), "Графит");
        assert_eq!(ThemePreference::Silver.label(), "Серебро");
        assert_eq!(ThemePreference::Guro.as_str(), "guro");
        assert_eq!(ThemePreference::Pony.as_str(), "pony");
        assert_eq!(FontScale::Small.label(), "Малый");
        assert_eq!(FontScale::Large.as_str(), "large");
    }

    #[test]
    fn human_readable_theme_file_has_all_custom_themes() {
        let set: ThemeSet = serde_json::from_str(include_str!("../themes.json"))
            .expect("app/themes.json должен быть корректным JSON");
        for name in [
            "carbon", "blackout", "graphite", "silver", "barbie", "pony", "gzhel", "guro",
        ] {
            let theme = set
                .themes
                .iter()
                .find(|theme| theme.name == name)
                .unwrap_or_else(|| panic!("в themes.json нет темы {name}"));
            assert!(
                theme.colors.background.is_some(),
                "у темы {name} не задан background"
            );
        }
    }

    #[test]
    fn theme_file_colors_reach_the_kit_theme() {
        let set: ThemeSet =
            serde_json::from_str(include_str!("../themes.json")).expect("themes.json");
        let config = set
            .themes
            .iter()
            .find(|theme| theme.name == "graphite")
            .cloned()
            .expect("graphite");
        let mut theme = Theme::default();
        theme.apply_config(&Rc::new(config));
        assert_eq!(theme.mode, ThemeMode::Dark);
        assert_eq!(theme.background, gpui_kit::rgb(0x2b2d30).into());
    }
}
// ── icons ──
// Системные значки файлов и папок.
//
// Windows-оболочка отдаёт готовую иконку нужного размера: файлу — по типу,
// папке — стандартную жёлтую. Внешний `file_icon_provider` прячет `unsafe`
// Win32/COM, поэтому наш линт `unsafe_code = "forbid"` остаётся в силе.
//
// Почему кеш: одна и та же иконка у всех `.txt` (а в каталоге их сотни).
// Запрашиваем у оболочки один раз на ключ, а не на каждую строку кадра.
// `.exe`/`.lnk` кешируются по полному пути: у программ своя иконка.
//
// Записям внутри архива на диске соответствия нет. Оболочке нужен
// существующий путь, поэтому для них держим пустой файл-пробник с тем же
// расширением во временной папке `%TEMP%\7zO-icons`.
//
// На Linux/macOS пока возвращаем `None` и рисуем встроенные SVG: их сборка
// ещё впереди (`doc/vendor.md`, порядок платформ). Интерфейс кеша уже общий,
// реализацию платформы добавим туда же.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IconSize {
    Small,
    Large,
}

impl IconSize {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    fn shell_px(self) -> u16 {
        match self {
            Self::Small => 32,
            Self::Large => 48,
        }
    }
}

/// Общая часть ключа: у каталогов иконка одна, у файлов — по расширению,
/// кроме программ и ярлыков, где важна конкретная цель.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum IconKey {
    Dir,
    Ext(String),
    File(PathBuf),
}

/// Источник значка строки.
///
/// Windows/macOS отдают готовый растр, Linux — путь к PNG/SVG из темы
/// freedesktop: gpui сам загрузит и закеширует его как image-asset.
#[derive(Clone)]
#[allow(dead_code)] // каждый вариант собирает только своя платформа
pub(crate) enum EntryIcon {
    Image(Arc<RenderImage>),
    File(PathBuf),
}

/// Один запрос к оболочке, уже отмеченный в `pending`.
#[derive(Clone, Debug)]
pub(crate) struct IconRequest {
    key: IconKey,
    size: IconSize,
    /// Поля ниже читают только Windows/macOS-загрузчики; Linux обходится
    /// расширением из ключа, но структуру ради этого не раздваиваем.
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    probe: PathBuf,
    /// Пробник во временной папке можно создать; настоящий файл — нельзя
    /// (иначе после удаления файла мы воскресили бы пустышку).
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    create_probe: bool,
}

type IconSlot = (IconKey, IconSize);

/// Кеш значков на всё окно.
#[derive(Default)]
pub(crate) struct IconCache {
    images: RefCell<HashMap<IconSlot, Option<EntryIcon>>>,
    pending: RefCell<HashSet<IconSlot>>,
}

impl IconCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Готовый значок для строки списка. `None` — ещё не загружен (или
    /// система его не дала): тогда показываем встроенный SVG.
    pub(crate) fn lookup(
        &self,
        name: &str,
        is_dir: bool,
        in_archive: bool,
        base: &Path,
        size: IconSize,
    ) -> Option<EntryIcon> {
        let key = key_for(name, is_dir, in_archive, base);
        self.images.borrow().get(&(key, size)).cloned().flatten()
    }

    /// Какие значки нужно догрузить для этого уровня. Возвращает только новые:
    /// готовые и уже запрошенные пропускаются, поэтому повторный вызов с тем же
    /// списком ничего не делает.
    pub(crate) fn requests(
        &self,
        entries: &[Entry],
        base: &Path,
        in_archive: bool,
    ) -> Vec<IconRequest> {
        // Сначала схлопываем по ключу: папок и `.txt` в каталоге много,
        // а иконка у них одна.
        let mut unique: HashMap<IconKey, (PathBuf, bool)> = HashMap::new();
        for entry in entries {
            let key = key_for(&entry.name, entry.is_dir, in_archive, base);
            unique
                .entry(key)
                .or_insert_with(|| probe_for(&entry.name, entry.is_dir, in_archive, base));
        }

        let images = self.images.borrow();
        let mut pending = self.pending.borrow_mut();
        let mut requests = Vec::new();
        for (key, (probe, create_probe)) in unique {
            for size in [IconSize::Small, IconSize::Large] {
                let slot = (key.clone(), size);
                if images.contains_key(&slot) || !pending.insert(slot.clone()) {
                    continue;
                }
                requests.push(IconRequest {
                    key: key.clone(),
                    size,
                    probe: probe.clone(),
                    create_probe,
                });
            }
        }
        requests
    }

    /// Результаты фоновой загрузки. `None` тоже запоминаем: незачем снова
    /// спрашивать оболочку при каждом открытии каталога.
    pub(crate) fn complete(&self, results: Vec<(IconRequest, Option<EntryIcon>)>) {
        let mut images = self.images.borrow_mut();
        let mut pending = self.pending.borrow_mut();
        for (request, image) in results {
            let slot = (request.key, request.size);
            pending.remove(&slot);
            images.insert(slot, image);
        }
    }
}

/// Ключ кеша. Его считают и отрисовка, и предзагрузка, поэтому правило одно.
fn key_for(name: &str, is_dir: bool, in_archive: bool, base: &Path) -> IconKey {
    if is_dir {
        IconKey::Dir
    } else if !in_archive && per_file_icon(name) {
        IconKey::File(base.join(name))
    } else {
        IconKey::Ext(file_extension(name).to_ascii_lowercase())
    }
}

fn probe_for(name: &str, is_dir: bool, in_archive: bool, base: &Path) -> (PathBuf, bool) {
    if is_dir {
        // Для папки годится любой существующий каталог: оболочка вернёт
        // стандартную папку. Внутри архива каталога на диске нет — берём temp.
        let probe = if in_archive {
            std::env::temp_dir()
        } else {
            base.to_path_buf()
        };
        return (probe, false);
    }

    // Настоящий файл — самый точный источник (иконка программы, ассоциации).
    // `exists()` здесь не зовём: на сетевом каталоге это лишний синхронный
    // заход в ФС на каждую строку. Если файла уже нет, фоновая загрузка просто
    // ничего не вернёт.
    if !in_archive {
        return (base.join(name), false);
    }

    // Внутри архива: берём пробник с тем же расширением.
    (probe_path(file_extension(name)), true)
}

fn per_file_icon(name: &str) -> bool {
    matches!(
        file_extension(name).to_ascii_lowercase().as_str(),
        "exe" | "lnk"
    )
}

/// Временная папка пробников. Её же регистрирует окно для очистки при закрытии.
pub(crate) fn probe_dir() -> PathBuf {
    std::env::temp_dir().join("7zO-icons")
}

fn probe_path(ext: &str) -> PathBuf {
    let ext = ext.to_ascii_lowercase();
    let name = if ext.is_empty() {
        "probe".to_string()
    } else {
        format!("probe.{ext}")
    };
    probe_dir().join(name)
}

/// Загружает системный значок Windows/macOS. Вызывается только из фонового
/// потока: запрос к оболочке синхронный и не должен попадать в кадр.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn load_system_icon(request: &IconRequest) -> Option<EntryIcon> {
    if !ensure_probe(&request.probe, request.create_probe) {
        return None;
    }

    let icon = file_icon_provider::get_file_icon(&request.probe, request.size.shell_px()).ok()?;
    if icon.width == 0 || icon.height == 0 {
        return None;
    }
    let expected = usize::try_from(icon.width).ok()? * usize::try_from(icon.height).ok()? * 4;
    if icon.pixels.len() != expected {
        return None;
    }

    // `file_icon_provider` отдаёт RGBA, а gpui хранит BGRA (его PNG-декодер
    // тоже меняет каналы местами).
    let mut pixels = icon.pixels;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(icon.width, icon.height, pixels)?;
    Some(EntryIcon::Image(Arc::new(RenderImage::new(vec![
        image::Frame::new(buffer),
    ]))))
}

#[cfg(any(windows, target_os = "macos"))]
fn ensure_probe(path: &Path, create: bool) -> bool {
    if path.exists() {
        return true;
    }
    if !create {
        return false;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .is_ok()
}

/// Linux: ищем PNG/SVG в текущей теме freedesktop (KDE/GNOME/…).
///
/// GTK не подключаем: `freedesktop-icons` читает темы напрямую, поэтому
/// сборке не нужны `libgtk-3-dev` и прочие системные библиотеки.
#[cfg(target_os = "linux")]
pub(crate) fn load_system_icon(request: &IconRequest) -> Option<EntryIcon> {
    let candidates = linux_theme()
        .as_deref()
        .map(theme_candidates)
        .unwrap_or_default();
    for name in icon_names(&request.key) {
        for theme in &candidates {
            let lookup = freedesktop_icons::lookup(&name)
                .with_size(request.size.shell_px())
                .with_theme(theme);
            if let Some(path) = lookup.find()
                && loadable_icon(&path)
            {
                return Some(EntryIcon::File(path));
            }
        }
        if candidates.is_empty()
            && let Some(path) = freedesktop_icons::lookup(&name)
                .with_size(request.size.shell_px())
                .find()
            && loadable_icon(&path)
        {
            return Some(EntryIcon::File(path));
        }
    }
    None
}

/// `kdeglobals` пишет `Theme=Breeze Dark`, а каталог темы — `breeze-dark`;
/// пробуем оба написания и регистр, прежде чем откатиться на hicolor.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn theme_candidates(theme: &str) -> Vec<String> {
    let mut out = Vec::new();
    for candidate in [
        theme.to_string(),
        theme.to_ascii_lowercase(),
        theme.to_ascii_lowercase().replace(' ', "-"),
        theme.replace(' ', "-"),
    ] {
        if !candidate.is_empty() && !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn linux_theme() -> Option<String> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    if let Some(config) = config {
        // KDE: ~/.config/kdeglobals, секция [Icons], ключ Theme.
        if let Ok(text) = std::fs::read_to_string(config.join("kdeglobals"))
            && let Some(theme) = ini_value(&text, "Icons", "Theme")
        {
            return Some(theme);
        }
        // GNOME/GTK: настройка темы значков в settings.ini.
        for file in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
            if let Ok(text) = std::fs::read_to_string(config.join(file))
                && let Some(theme) = ini_value(&text, "Settings", "gtk-icon-theme-name")
            {
                return Some(theme);
            }
        }
    }
    // Последний шанс: gsettings. Без него останется hicolor внутри look-up.
    freedesktop_icons::default_theme_gtk()
}

#[cfg(target_os = "linux")]
fn loadable_icon(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "svg" | "jpg" | "jpeg" | "webp" | "bmp" | "ico"
            )
        })
}

/// Имена значков в теме freedesktop: сначала конкретный MIME, затем общий
/// для типа. У KDE/GNOME имена совпадают с MIME через дефис.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn icon_names(key: &IconKey) -> Vec<String> {
    match key {
        IconKey::Dir => vec!["folder".to_string(), "inode-directory".to_string()],
        IconKey::Ext(ext) => icon_names_for_ext(ext),
        IconKey::File(path) => icon_names_for_ext(
            path.extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default(),
        ),
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn icon_names_for_ext(ext: &str) -> Vec<String> {
    let ext = ext.to_ascii_lowercase();
    if ext.is_empty() {
        return vec![
            "text-x-generic".to_string(),
            "application-x-generic".to_string(),
            "unknown".to_string(),
        ];
    }
    if matches!(ext.as_str(), "exe" | "msi") {
        return vec![
            "application-x-executable".to_string(),
            "application-x-generic".to_string(),
        ];
    }

    let mime = mime_guess::from_ext(&ext)
        .first_or_octet_stream()
        .to_string();
    let mut names = vec![mime.replace('/', "-")];
    let top = mime.split_once('/').map(|(top, _)| top).unwrap_or_default();
    names.push(
        match top {
            "text" => "text-x-generic",
            "image" => "image-x-generic",
            "audio" => "audio-x-generic",
            "video" => "video-x-generic",
            "font" => "font-x-generic",
            "model" => "model-x-generic",
            _ => "application-x-generic",
        }
        .to_string(),
    );
    names.push("unknown".to_string());
    names.dedup();
    names
}

/// Значение ключа из простого INI. Нужен для `kdeglobals` и `settings.ini`,
/// поэтому без отдельной зависимости.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = "";
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            current = &line[1..line.len() - 1];
            continue;
        }
        if current != section {
            continue;
        }
        if let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim().to_string());
        }
    }
    None
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) fn load_system_icon(_request: &IconRequest) -> Option<EntryIcon> {
    None
}

#[cfg(test)]
mod tests_icons {
    // Не `super::*`: он тянет макрос `test` из prelude кита, и `#[test]`
    // раскручивается сам в себя до предела рекурсии.
    use super::{IconKey, icon_names, ini_value, key_for, theme_candidates};
    use crate::prelude::PathBuf;

    #[test]
    fn extension_key_folds_case_and_ignores_leading_dot() {
        let dir = PathBuf::from("C:/tmp");
        assert_eq!(
            key_for("PHOTO.JPG", false, false, &dir),
            IconKey::Ext("jpg".to_string())
        );
        assert_eq!(
            key_for(".gitignore", false, false, &dir),
            IconKey::Ext(String::new())
        );
    }

    #[test]
    fn folders_share_one_key_and_programs_keep_their_path() {
        let dir = PathBuf::from("C:/tmp");
        assert_eq!(key_for("docs", true, false, &dir), IconKey::Dir);
        assert_eq!(
            key_for("notepad.exe", false, false, &dir),
            IconKey::File(dir.join("notepad.exe"))
        );
        // В архиве настоящего exe нет — остаётся иконка типа.
        assert_eq!(
            key_for("tool.exe", false, true, &dir),
            IconKey::Ext("exe".to_string())
        );
    }

    #[test]
    fn linux_icon_names_prefer_mime_then_generic() {
        assert_eq!(
            icon_names(&IconKey::Ext("pdf".to_string()))[0],
            "application-pdf"
        );
        assert_eq!(
            icon_names(&IconKey::Ext("zip".to_string()))[0],
            "application-zip"
        );
        assert!(
            icon_names(&IconKey::Ext("png".to_string())).contains(&"image-x-generic".to_string())
        );
        assert_eq!(
            icon_names(&IconKey::Ext(String::new()))[0],
            "text-x-generic"
        );
        assert_eq!(icon_names(&IconKey::Dir)[0], "folder");
    }

    #[test]
    fn kde_theme_is_read_from_kdeglobals() {
        let text = "[General]\nColorScheme=BreezeDark\n\n[Icons]\nTheme=Breeze\n";
        assert_eq!(ini_value(text, "Icons", "Theme").as_deref(), Some("Breeze"));
        assert_eq!(ini_value(text, "Icons", "Missing"), None);
    }

    #[test]
    fn kde_theme_name_tries_directory_spelling() {
        let candidates = theme_candidates("Breeze Dark");
        assert_eq!(candidates[0], "Breeze Dark");
        assert!(candidates.contains(&"breeze-dark".to_string()));
    }
}
// ── text ──
pub(crate) fn plural_objects(count: usize) -> &'static str {
    let tail = count % 100;
    if (11..=14).contains(&tail) {
        return "объектов";
    }
    match count % 10 {
        1 => "объект",
        2..=4 => "объекта",
        _ => "объектов",
    }
}

/// Байты в человеческий вид: `1.9 MB`.
pub(crate) fn human(bytes: u64) -> String {
    const KB: f64 = 1024.;
    const MB: f64 = KB * 1024.;
    const GB: f64 = MB * 1024.;

    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Время как в 7-Zip: `00:07` до часа, дальше `1:02:03`.
pub(crate) fn format_clock(duration: Duration) -> String {
    let total = duration.as_secs();
    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}
