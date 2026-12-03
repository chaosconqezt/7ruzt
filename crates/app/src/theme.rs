//! Тема окна в одном месте: кегль, цвета и метрики.
//!
//! Палитра, типографика, радиусы, focus и shadow принадлежат
//! `native-theme-gpui`: он читает оформление ОС (Windows/macOS/Linux) и
//! ставит его в тему кита. Здесь остаются только layout-метрики 7-Zip FM:
//! строка списка, шапка, статус-бар, колонки.
//!
//! **Один кегль на всё окно.** [`font_size`] — единственное число, от которого
//! масштабируется интерфейс: от него считается `rem` (база сетки кита) и все
//! метрики ниже. По умолчанию [`FontScale::System`] повторяет кегль ОС из
//! `native-theme-gpui`; «Малый/Средний/Большой» — явное ручное переопределение.
//! Исключение по договорённости — иконки: буквы в плашках и логотип в
//! «О программе» живут в своём масштабе.
//!
//! Гарнитуру не выбираем: `native-theme-gpui` читает системный UI-шрифт
//! платформы и ставит его в тему кита. Свой шрифт сюда не прибиваем — на
//! другой ОС его просто нет.
//!
//! **Геометрию контролов берём у системы.** `native-theme-gpui` знает высоты,
//! отступы, радиусы и рамки кнопок, полей, списков, меню, тулбара и статус-
//! бара. Наши обёртки (`control_input`, `ui_button`, `dialog_button`) и
//! контейнеры накладывают их через [`NativeStyled`], поэтому ОС с Fluent,
//! Breeze или Adwaita выглядит своей, а не «в среднем никак».
//!
//! Менять кегль надо через [`FontScale`] и [`apply`]: `Root` из gpui-component
//! на каждой отрисовке делает `window.set_rem_size(theme.font_size)`, поэтому
//! кегль живёт в теме, а не в окне. Подробности — в комментарии к [`init`].

pub(crate) use native_theme_gpui::{geometry, variants};

use crate::prelude::*;
use crate::window::ViewMode;
use gpui_kit::component::Size;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::Theme;
use gpui_kit::component::button::{Button, ButtonCustomVariant};
use gpui_kit::*;
use native_theme_gpui::native_theme::{
    ListQuery, PartStated, ResolvedTheme, Scheme, StyleQuery, Theme as SystemTheme,
};
use native_theme_gpui::{ActiveNativeTheme, Mapped};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum FontScale {
    /// Системный кегль: его задаёт `native-theme-gpui` из настроек ОС.
    #[default]
    System,
    Small,
    Medium,
    Large,
}

/// База ручных ступеней: 12 px (9 pt) при 100 %.
const MANUAL_BODY_PX: f32 = 12.0;
/// Шаг ручных ступеней: 1 pt.
const MANUAL_STEP_PX: f32 = 4.0 / 3.0;

/// Доля `rem`, которую занимает единственный кегль интерфейса: `text_sm` кита.
/// Отсюда `rem = кегль / TEXT_REMS`, поэтому все `px_*`/`gap_*` сетки кита
/// масштабируются вместе с текстом.
const TEXT_REMS: f32 = 0.875;

/// Один шаг строки списка (24 px при базовом кегле): 1.75 rem.
const ROW_HEIGHT_REMS: f32 = 1.75;

/// Системный кегль в логических пикселях. Обновляется в [`apply`] из
/// `native-theme-gpui`, чтобы метрики окна считались от того же числа.
static SYSTEM_FONT_PX: AtomicU32 = AtomicU32::new(MANUAL_BODY_PX.to_bits());

/// Метрики списка, шапки и меню из системной темы. Как и кегль, они нужны без
/// `Context` — в попадании мышью и в виртуализации, — поэтому лежат в атомиках,
/// а [`apply`] обновляет их вместе с темой.
static ROW_HEIGHT_PX: AtomicU32 = AtomicU32::new(24.0f32.to_bits());
static HEADER_HEIGHT_PX: AtomicU32 = AtomicU32::new(28.0f32.to_bits());
static MENU_ITEM_HEIGHT_PX: AtomicU32 = AtomicU32::new(19.0f32.to_bits());

fn metric(slot: &AtomicU32) -> f32 {
    f32::from_bits(slot.load(Ordering::Relaxed))
}

fn set_metric(slot: &AtomicU32, value: f32) {
    slot.store(value.to_bits(), Ordering::Relaxed);
}

impl FontScale {
    /// Кегль текста в логических пикселях.
    pub(crate) fn font_px(self) -> f32 {
        match self {
            Self::System => f32::from_bits(SYSTEM_FONT_PX.load(Ordering::Relaxed)),
            Self::Small => MANUAL_BODY_PX - MANUAL_STEP_PX,
            Self::Medium => MANUAL_BODY_PX,
            Self::Large => MANUAL_BODY_PX + MANUAL_STEP_PX,
        }
    }

    /// База сетки кита (`rem`) для масштаба.
    pub(crate) fn rem(self) -> f32 {
        self.font_px() / TEXT_REMS
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::System => "Системный",
            Self::Small => "Малый",
            Self::Medium => "Средний",
            Self::Large => "Большой",
        }
    }

    /// Значение для `--dump-state` и тестов.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Small,
            2 => Self::Medium,
            3 => Self::Large,
            _ => Self::System,
        }
    }
}

/// Выбранный масштаб текста. Он один на процесс: окно у приложения одно, а
/// метрики (высота строки, плитки) нужны и там, где `Context` нет — например,
/// в попадании мышью по списку.
static FONT_SCALE: AtomicU8 = AtomicU8::new(FontScale::System as u8);

pub(crate) fn font_scale() -> FontScale {
    FontScale::from_u8(FONT_SCALE.load(Ordering::Relaxed))
}

pub(crate) fn set_font_scale(scale: FontScale) {
    FONT_SCALE.store(scale as u8, Ordering::Relaxed);
}

fn set_system_font_px(font_px: f32) {
    SYSTEM_FONT_PX.store(font_px.to_bits(), Ordering::Relaxed);
}

/// База сетки кита: от неё считаются `px_*`, `gap_*` и `text_*`.
pub(crate) fn rem() -> f32 {
    font_scale().rem()
}

/// Кегль всего текста в приложении, в логических пикселях.
pub(crate) fn font_size() -> f32 {
    font_scale().font_px()
}

/// Единый размерный класс всех элементов управления из общего крейта.
///
/// Кнопки, поля ввода, выпадающие списки, галочки и радио берут размер отсюда:
/// у всех одна высота и один кегль (`text_sm`). `Medium` — не «крупный»
/// вариант, а тот единственный, чей кегль совпадает с [`font_size`]; размер
/// конкретного контрола всё равно задаёт системная геометрия. Не задавай
/// размер виджета на месте — иначе соседние поля в одном диалоге разъезжаются
/// по высоте, а «мелкое» поле ещё и печатает другим кеглем.
pub const CONTROL_SIZE: Size = Size::Medium;

/// Системная геометрия контрола: высоты, отступы, радиусы, рамки и кегль из
/// `native-theme-gpui`.
///
/// Строители `geometry::*` в 0.8 принимают разрешённую тему (`ResolvedTheme`)
/// и возвращают `Mapped<StyleRefinement>`: `Err` — тема не задала значение,
/// тогда элемент остаётся как был. Без установленной темы — то же самое.
pub(crate) trait NativeStyled: Styled + Sized {
    fn native_style(self, cx: &App, style: fn(&ResolvedTheme) -> Mapped<StyleRefinement>) -> Self {
        match cx
            .native_theme()
            .and_then(|theme| theme.resolved(cx))
            .and_then(|resolved| style(resolved).ok())
        {
            Some(style) => self.refine_style(&style),
            None => self,
        }
    }

    /// То же, но с нашим единственным кеглем поверх системного: системная
    /// геометрия задаёт высоту и отступы, а размер текста остаётся общим.
    fn native_text(self, cx: &App, style: fn(&ResolvedTheme) -> Mapped<StyleRefinement>) -> Self {
        self.native_style(cx, style).text_size(px(font_size()))
    }
}

impl<T: Styled> NativeStyled for T {}

/// Какие системные варианты кнопок различает приложение: плоская кнопка
/// (адресная строка, статус-бар, меню) и кнопка тулбара (7-Zip-плашки).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeButtonKind {
    Ghost,
    Toolbar,
}

/// Системный вариант кнопки вместе с его состоянием покоя.
///
/// В 0.8 вариант и «покой» — два отдельных строителя: без
/// `ghost_button_rest`/`toolbar_button_rest` кнопка рисует рамку наведения
/// даже в покое. `Mapped` может не дать значение — тогда остаётся стоковый
/// вариант кита, а не пустая кнопка.
pub(crate) trait NativeButtonExt: Sized {
    fn native_button(self, cx: &App, kind: NativeButtonKind) -> Self;
}

impl NativeButtonExt for Button {
    fn native_button(self, cx: &App, kind: NativeButtonKind) -> Self {
        let Some(resolved) = cx.native_theme().and_then(|theme| theme.resolved(cx)) else {
            return self;
        };
        let (variant, rest) = match kind {
            NativeButtonKind::Ghost => (
                variants::ghost_button(resolved, cx),
                geometry::ghost_button_rest_own_padding(resolved),
            ),
            NativeButtonKind::Toolbar => (
                variants::toolbar_button(resolved, cx),
                geometry::toolbar_button_rest(resolved),
            ),
        };
        let Ok(variant) = variant else {
            return self;
        };
        let button = self.custom(variant);
        match rest {
            Ok(rest) => button.refine_style(&rest),
            Err(_) => button,
        }
    }
}

/// Системная рамка кнопки диалога (вариант `bordered`): `None` — тема не
/// задала рамку наведения, и кнопка остаётся стоковой.
pub(crate) fn bordered_button(cx: &App) -> Option<ButtonCustomVariant> {
    cx.native_theme()
        .and_then(|theme| theme.resolved(cx))
        .and_then(|resolved| variants::bordered_button(resolved, cx).ok().flatten())
}

/// Текст интерфейса одним кеглем: `text_sm` кита (`0.875 rem`).
///
/// `.text_body()` — единственный способ поправить шаг текста там, где
/// компонент кита выбрал свой.
pub trait TextToken: Styled + Sized {
    fn text_body(self) -> Self {
        self.text_sm()
    }
}

impl<T: Styled> TextToken for T {}

/// Округление до целого пикселя: метрики ниже считаются от [`rem`], но высоты
/// строк и шапки должны быть целыми, иначе текст садится между пикселями.
fn snap(value: f32) -> f32 {
    (value + 0.5).floor()
}

/// Высота строки списка из системной темы (`list.row_height`). Если ОС его не
/// задаёт, остаётся общий компактный ритм 1.75 rem. Виртуализация и попадание
/// мышью считают от этого же числа.
pub(crate) fn row_h() -> f32 {
    snap(metric(&ROW_HEIGHT_PX))
}

/// Вертикальный отступ меню.
pub(crate) fn menu_pad_y() -> f32 {
    rem() * 0.25
}

/// Шаг строки меню из системной темы: строка шрифта плюс отступы пункта.
pub(crate) fn menu_item_h() -> f32 {
    snap(metric(&MENU_ITEM_HEIGHT_PX))
}

/// Шапка таблицы из системной темы (`list.header_height`); без неё — высота
/// строки, как у китовой таблицы.
pub(crate) fn header_h() -> f32 {
    snap(metric(&HEADER_HEIGHT_PX))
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
///
/// Это единственная точка перевода ролей `native-theme-gpui` в цвета окна.
/// `accent` палитры — едва заметная поверхность, поэтому брендовым
/// акцентом (рамка фокуса, активная панель, перетаскивание) служит `primary`.
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub bg: Hsla,
    pub fg: Hsla,
    pub border: Hsla,
    /// Брендовый акцент: фокус, активная панель, цель перетаскивания.
    pub primary: Hsla,
    pub muted: Hsla,
    pub success: Hsla,
    pub info: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    /// Фон шапки таблицы — семантический токен темы (`list.head`): он и задуман
    /// для списков и виден в обеих темах.
    pub list_head: Hsla,
    list_hover: Hsla,
    list_active: Hsla,
    overlay: Hsla,
}

impl Colors {
    pub fn new(theme: &Theme) -> Self {
        Self {
            bg: theme.background,
            fg: theme.foreground,
            border: theme.border,
            primary: theme.primary,
            muted: theme.muted_foreground,
            success: theme.success,
            info: theme.info,
            danger: theme.danger,
            warning: theme.warning,
            list_head: theme.list_head,
            list_hover: theme.list_hover,
            list_active: theme.list_active,
            overlay: theme.overlay,
        }
    }

    /// Фон шапки таблицы.
    pub fn header(&self) -> Hsla {
        self.list_head
    }

    /// Подсветка строки под курсором — токен `list.hover` семейной палитры.
    pub fn hover(&self) -> Hsla {
        self.list_hover
    }

    /// Фон выделенной строки — токен `list.active` семейной палитры.
    pub fn selected(&self) -> Hsla {
        self.list_active
    }

    /// Затемнение под модальным диалогом.
    pub fn overlay(&self) -> Hsla {
        self.overlay
    }

    /// Ошибка в области списка.
    pub fn error(&self) -> Hsla {
        self.danger
    }

    /// Строка-цель перетаскивания: заметнее выделения, но на том же акценте.
    pub fn drop_target(&self) -> Hsla {
        self.primary.opacity(0.35)
    }

    /// Панель, готовая принять файлы: общий фон цели перетаскивания.
    pub fn drop_zone(&self) -> Hsla {
        self.primary.opacity(0.10)
    }
}

/// Какая тема выбрана в «Вид → Тема».
///
/// Палитра одна — системная из `native-theme-gpui`. `System` не отдельный
/// набор цветов, а режим слежения: обе половины ставятся через `apply`, и
/// `gpui-component` переключается вместе с оформлением ОС, а `Light`/`Dark`
/// явно выбирают одну из них.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ThemePreference {
    /// Как в системе (по умолчанию): светлая днём, тёмная ночью.
    #[default]
    System,
    Light,
    /// «Тёмная»: явно выбранная тёмная половина системной темы.
    Dark,
}

impl ThemePreference {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => "Системная",
            Self::Light => "Светлая",
            Self::Dark => "Тёмная",
        }
    }

    /// Значение для `--dump-state` и тестов.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// Явная схема для коннектора темы; `None` — следовать за ОС.
    fn scheme(self) -> Option<Scheme> {
        match self {
            Self::System => None,
            Self::Light => Some(Scheme::Light),
            Self::Dark => Some(Scheme::Dark),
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
/// Кегль ставим **после** общего `apply`: [`FontScale::System`] берёт системный
/// размер шрифта, ручные ступени — своё фиксированное значение. Иначе
/// переключение темы молча вернуло бы системный кегль.
pub fn init(preference: ThemePreference, scale: FontScale, cx: &mut App) {
    set_font_scale(scale);
    apply(preference, None, cx);
}

/// Переключает палитру и заново применяет наш кегль.
///
/// Возвращает предупреждение, если оформление ОС не удалось прочитать:
/// ошибку должно быть видно, а галочка темы не должна врать.
///
/// `System` ставит обе половины системной темы (активную схему ОС — последней),
/// чтобы смена оформления в ОС переключала палитру без нашего участия.
/// `Light` и `Dark` ставят выбранную половину явно.
pub(crate) fn apply(
    preference: ThemePreference,
    _window: Option<&mut Window>,
    cx: &mut App,
) -> Option<String> {
    let system = match SystemTheme::from_system() {
        Ok(system) => system,
        Err(error) => {
            return Some(format!(
                "Не удалось прочитать оформление ОС ({error}); тема не применена"
            ));
        }
    };
    // Обе половины одной темы: тогда `Theme::change` и системная смена
    // оформления переключают палитру без нашего участия. Последняя вызванная
    // `apply` становится текущей.
    let context = system.context().clone();
    let os_scheme = context.scheme;
    let light = system.resolve(&context.clone().with_scheme(Scheme::Light));
    let dark = system.resolve(&context.with_scheme(Scheme::Dark));
    let installed = match preference.scheme() {
        None => {
            let (other, shown) = if os_scheme == Scheme::Dark {
                (&light, &dark)
            } else {
                (&dark, &light)
            };
            native_theme_gpui::apply(other, cx).and_then(|()| native_theme_gpui::apply(shown, cx))
        }
        Some(Scheme::Dark) => native_theme_gpui::apply(&dark, cx),
        Some(_) => native_theme_gpui::apply(&light, cx),
    };
    if let Err(unmapped) = installed {
        return Some(format!(
            "Не удалось применить системную тему ({unmapped}); тема применена не полностью"
        ));
    }
    // Коннектор уже посчитал системный rem. Запоминаем его, чтобы
    // [`FontScale::System`] и метрики окна жили на том же числе.
    let system_rem = f32::from(Theme::global(cx).font_size);
    set_system_font_px(system_rem * TEXT_REMS);
    Theme::update(cx, |theme| theme.font_size = px(rem()));
    apply_native_metrics(cx);
    None
}

/// Раскладывает метрики системной темы по атомикам окна.
///
/// Высоты списка, шапки и меню нужны без `Context`, поэтому их нельзя читать
/// из темы на месте. Высота текста учитывает масштаб доступности: при
/// увеличенном кегле строка не должна обрезать подпись.
fn apply_native_metrics(cx: &App) {
    let Some(resolved) = cx.native_theme().and_then(|theme| theme.resolved(cx)) else {
        return;
    };
    let list = &resolved.list;
    let fallback_row = rem() * ROW_HEIGHT_REMS;
    // `line_height` у `TextStyle` уже в пикселях: тема считает его из
    // множителя и кегля сама, текстскейл тоже уже применён.
    let list_line = list.item_label(ListQuery::default()).line_height;
    let row = list.row(ListQuery::default()).min_size[1]
        .map_or(fallback_row, |h| h.max(list_line.ceil()));
    set_metric(&ROW_HEIGHT_PX, row);
    set_metric(
        &HEADER_HEIGHT_PX,
        list.header(ListQuery::default()).min_size[1].map_or(row, |h| h.max(list_line.ceil())),
    );

    let menu = &resolved.menu;
    let panel = menu.panel(StyleQuery::default());
    let mut menu_pad = 0.0;
    if panel.stated.contains(PartStated::PADDING_TOP) {
        menu_pad += panel.padding.top;
    }
    if panel.stated.contains(PartStated::PADDING_BOTTOM) {
        menu_pad += panel.padding.bottom;
    }
    let menu_line = menu.item_label(StyleQuery::default()).line_height;
    let item = menu.item(StyleQuery::default()).min_size[1];
    set_metric(
        &MENU_ITEM_HEIGHT_PX,
        item.map_or(menu_line + menu_pad, |h| h.max(menu_line.ceil())),
    );
}

#[cfg(test)]
mod tests {
    use super::{Colors, FontScale, ThemePreference, row_h};
    use gpui_kit::component::Theme;
    use native_theme_gpui::native_theme::Scheme;

    #[test]
    fn system_is_the_default_for_theme_and_font() {
        assert_eq!(ThemePreference::default(), ThemePreference::System);
        assert_eq!(FontScale::default(), FontScale::System);
        assert_eq!(FontScale::System.as_str(), "system");
        assert_eq!(FontScale::System.label(), "Системный");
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
        assert_eq!(ThemePreference::Light.label(), "Светлая");
        assert_eq!(ThemePreference::Dark.label(), "Тёмная");
        assert_eq!(ThemePreference::System.as_str(), "system");
        assert_eq!(ThemePreference::Dark.as_str(), "dark");
        assert_eq!(FontScale::Small.label(), "Малый");
        assert_eq!(FontScale::Medium.label(), "Средний");
        assert_eq!(FontScale::Large.label(), "Большой");
        assert_eq!(FontScale::Large.as_str(), "large");
    }

    #[test]
    fn preferences_map_to_native_schemes() {
        assert_eq!(ThemePreference::System.scheme(), None);
        assert_eq!(ThemePreference::Light.scheme(), Some(Scheme::Light));
        assert_eq!(ThemePreference::Dark.scheme(), Some(Scheme::Dark));
    }

    #[test]
    fn medium_row_height_matches_family_rhythm() {
        assert!((row_h() - 24.0).abs() < 0.001, "высота строки: {}", row_h());
    }

    #[test]
    fn colors_read_list_roles_from_the_theme() {
        let theme = Theme::default();
        let c = Colors::new(&theme);
        assert_eq!(c.primary, theme.primary);
        assert_eq!(c.hover(), theme.list_hover);
        assert_eq!(c.selected(), theme.list_active);
        assert_eq!(c.error(), theme.danger);
        assert_eq!(c.overlay(), theme.overlay);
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
