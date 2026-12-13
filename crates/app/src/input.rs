use crate::biz::dialogs::Modal;
use crate::biz::dialogs::{PromptAction, PromptDialog};
use crate::biz::ops::{ShellVerb, TransferKind};
use crate::biz::panel::{Panel, ViewMode, grid_selection_indices};
use crate::theme;
use crate::ui::MenuAction;
use crate::window::MainWindow;
use crate::{
    AppContext, Arc, BTreeSet, Context, Focusable, InputEvent, InputState, Pixels, Point, SortKey,
    UniformListScrollHandle, Window, WindowExt, point, px,
};

const PAGE_ROWS: usize = 20;

impl MainWindow {
    /// Стрелки и PageUp/PageDown двигают курсор; Shift — растягивает выделение.
    /// Enter — войти, Backspace — наверх, Ctrl+A — выделить всё, Escape — снять.
    pub(crate) fn handle_key(
        &mut self,
        key: &str,
        shift: bool,
        control: bool,
        alt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Диалог кита (подтверждение удаления) сам владеет клавишами: иначе
        // Escape снял бы выделение под ним, а Enter открыл бы файл.
        if window.has_active_dialog(cx) {
            return;
        }

        if self.state.address_edit.is_some() {
            if key == "escape" {
                // Сначала закрываем подсказки; повторный Escape — само поле.
                if !self.dismiss_address_suggestions(cx) {
                    self.state.address_edit = None;
                    window.focus(&self.shell.focus, cx);
                }
                cx.notify();
            }
            return;
        }

        // Выпадающее дерево папок само ведёт стрелки и Enter через кит.
        // Нам остаются Escape и защита списка от тех же клавиш.
        if self.state.address_dropdown.is_some() {
            if key == "escape" {
                self.state.address_dropdown = None;
                window.focus(&self.shell.focus, cx);
                cx.notify();
            }
            return;
        }

        // Дерево папок перекрывает диалог: сначала его клавиши.
        if self.state.folder_picker.is_some() {
            match key {
                "escape" => {
                    self.state.folder_picker = None;
                    cx.notify();
                }
                "enter" => {
                    self.picker_ok(window, cx);
                    cx.notify();
                }
                "up" => {
                    self.picker_step(true, cx);
                    cx.notify();
                }
                "down" => {
                    self.picker_step(false, cx);
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        // В диалоге ввод принадлежит `InputState`; мы отвечаем только за Escape/Enter.
        if self.state.modal.is_some() {
            match key {
                "escape" => {
                    self.close_modal();
                    window.focus(&self.shell.focus, cx);
                    cx.notify();
                }
                // Enter подтверждает диалог из любого поля, как в 7-Zip;
                // само поле ввода уже шлёт PressEnter, повторный вызов
                // безопасен — `submit_*` берёт модалку один раз.
                "enter" => {
                    self.confirm_modal(cx);
                    cx.notify();
                }
                _ => {}
            }
            return;
        }

        // Окно прогресса: список клавишам не отдаём, Escape = «Фон».
        if self.state.job.as_ref().is_some_and(|job| !job.hidden) {
            if key == "escape" {
                self.job_to_background();
                window.focus(&self.shell.focus, cx);
                cx.notify();
            }
            return;
        }

        // Оставленное окно завершённой проверки: Escape/Enter = «Закрыть».
        if self.state.done_job.is_some() {
            if matches!(key, "escape" | "enter") {
                self.state.done_job = None;
                cx.notify();
            }
            return;
        }

        // Переименование в строке: ввод принадлежит полю, мы отвечаем только
        // за Escape и повторный F2 — иначе стрелки уводили бы курсор из поля в список.
        if self.state.rename.is_some() {
            match key {
                "escape" => {
                    self.state.rename = None;
                    self.shell.rename_input = None;
                    window.focus(&self.shell.focus, cx);
                    cx.notify();
                }
                "f2" => {
                    self.toggle_rename_extension(cx);
                    cx.notify();
                }
                _ => {}
            }
            return;
        }

        if self.shell.caption.is_open() {
            return;
        }
        if !self.shell.focus.is_focused(window)
            && matches!(
                key,
                "enter"
                    | "space"
                    | "up"
                    | "down"
                    | "left"
                    | "right"
                    | "home"
                    | "end"
                    | "pageup"
                    | "pagedown"
            )
        {
            return;
        }

        match key {
            "l" if control => {
                self.edit_address(self.state.active_panel, window, cx);
                cx.stop_propagation();
                return;
            }
            "\\" => {
                self.run_action(MenuAction::GoRoot, window, cx);
                return;
            }
            // F9 — как в 7-Zip FM: показать/скрыть вторую панель.
            "f9" => {
                self.toggle_two_panels(cx);
                // Tab и F9 не должны заодно переводить фокус по элементам кита.
                cx.stop_propagation();
                cx.notify();
                return;
            }
            // Alt+Up — открыть текущую папку в другой панели.
            "up" if alt => {
                self.mirror_in_other_panel(cx);
                cx.notify();
                return;
            }
            "enter" if alt => {
                self.open_entry_with(ShellVerb::Properties, window, cx);
                cx.notify();
                return;
            }
            "enter" if shift => {
                self.open_entry_with(ShellVerb::Open, window, cx);
                cx.notify();
                return;
            }
            "enter" => {
                self.open_selected(window, cx);
                cx.notify();
                return;
            }
            // Ctrl+F3…F6 — сортировка из меню «Вид». Стоят ДО простых F3…F6,
            // иначе Ctrl+F5 открыл бы «Копировать», а не сортировку по дате.
            "f3" if control => {
                self.sort_by(SortKey::Name);
                cx.notify();
                return;
            }
            "f4" if control => {
                self.sort_by(SortKey::Type);
                cx.notify();
                return;
            }
            "f5" if control => {
                self.sort_by(SortKey::Modified);
                cx.notify();
                return;
            }
            "f6" if control => {
                self.sort_by(SortKey::Size);
                cx.notify();
                return;
            }
            "f3" => {
                self.open_entry_with(ShellVerb::Open, window, cx);
                cx.notify();
                return;
            }
            "f4" => {
                self.open_entry_with(ShellVerb::Edit, window, cx);
                cx.notify();
                return;
            }
            "r" if control => {
                let index = self.state.active_panel;
                self.reload_panel(index, cx, move |this, _| {
                    this.state.notice = Some(format!(
                        "Обновлено за {} мс",
                        this.state.panels[index].load_ms
                    ));
                });
                return;
            }
            "f2" => {
                self.open_rename(window, cx);
                cx.notify();
                return;
            }
            "f5" => {
                self.open_transfer(TransferKind::Copy, window, cx);
                cx.notify();
                return;
            }
            "f6" => {
                self.open_transfer(TransferKind::Move, window, cx);
                cx.notify();
                return;
            }
            "delete" => {
                self.confirm_delete(window, cx);
                cx.notify();
                return;
            }
            "f7" => {
                self.open_prompt(PromptAction::CreateFolder, window, cx);
                cx.notify();
                return;
            }
            "n" if control => {
                self.open_prompt(PromptAction::CreateFile, window, cx);
                cx.notify();
                return;
            }
            "1" if control => {
                let view_cursor = self.active_mut().set_view(ViewMode::LargeIcons);
                if let Some(index) = view_cursor {
                    self.scroll_panel_to_entry(self.state.active_panel, index);
                }
                cx.notify();
                return;
            }
            "2" if control => {
                let view_cursor = self.active_mut().set_view(ViewMode::SmallIcons);
                if let Some(index) = view_cursor {
                    self.scroll_panel_to_entry(self.state.active_panel, index);
                }
                cx.notify();
                return;
            }
            "3" if control => {
                let view_cursor = self.active_mut().set_view(ViewMode::List);
                if let Some(index) = view_cursor {
                    self.scroll_panel_to_entry(self.state.active_panel, index);
                }
                cx.notify();
                return;
            }
            "4" if control => {
                let view_cursor = self.active_mut().set_view(ViewMode::Details);
                if let Some(index) = view_cursor {
                    self.scroll_panel_to_entry(self.state.active_panel, index);
                }
                cx.notify();
                return;
            }
            // Numpad — классика 7-Zip FM: маска, тип, всё/снять/обратить.
            // GPUI на Windows отдаёт нумпад как "+", "-", "*" (без отдельных
            // имён), поэтому основная «+» из верхнего ряда работает так же.
            "+" if alt => {
                self.select_same_type(false);
                cx.notify();
                return;
            }
            "-" if alt => {
                self.select_same_type(true);
                cx.notify();
                return;
            }
            "+" if shift => {
                self.run_action(MenuAction::SelectAll, window, cx);
                return;
            }
            "-" if shift => {
                self.run_action(MenuAction::ClearSelection, window, cx);
                return;
            }
            "+" => {
                self.open_select_mask(false, window, cx);
                cx.notify();
                return;
            }
            "-" => {
                self.open_select_mask(true, window, cx);
                cx.notify();
                return;
            }
            "*" => {
                self.run_action(MenuAction::InvertSelection, window, cx);
                return;
            }
            "backspace" => {
                self.go_up(self.state.active_panel, window, cx);
                cx.notify();
                return;
            }
            "escape" => {
                self.active_mut().clear_selection();
                cx.notify();
                return;
            }
            // Insert — как в 7-Zip: переключить выделение текущей строки.
            "insert" => {
                if let Some(index) = self.active().active {
                    self.active_mut().toggle_selection(index);
                    cx.notify();
                }
                return;
            }
            "a" if control => {
                let panel = self.active_mut();
                panel.selection = Arc::new((0..panel.entries.len()).collect());
                panel.active = panel.entries.len().checked_sub(1);
                panel.anchor = Some(0);
                let active_index = panel.active;
                if let Some(index) = active_index {
                    self.scroll_panel_to_entry(self.state.active_panel, index);
                }
                cx.notify();
                return;
            }
            _ => {}
        }

        // Дальше — движение по активной панели. Заём её заканчиваем до
        // `cx.notify`, иначе одновременно не одолжить `self` и панель.
        let grid_step = self.panel_columns(self.state.active_panel).max(1);
        let mut scroll_to: Option<usize> = None;
        let moved = {
            let panel = self.active_mut();
            let count = panel.entries.len();
            if count == 0 {
                false
            } else {
                let last = count - 1;
                // В сетке стрелки вверх/вниз двигают по строкам значков, а не по одному.
                let step = grid_step;
                let page = PAGE_ROWS * step;

                let next = match key {
                    "up" => Some(panel.active.map_or(0, |index| index.saturating_sub(step))),
                    "down" => Some(panel.active.map_or(0, |index| (index + step).min(last))),
                    "left" => Some(panel.active.map_or(0, |index| index.saturating_sub(1))),
                    "right" => Some(panel.active.map_or(0, |index| (index + 1).min(last))),
                    "home" => Some(0),
                    "end" => Some(last),
                    "pageup" => Some(panel.active.map_or(0, |index| index.saturating_sub(page))),
                    "pagedown" => Some(panel.active.map_or(0, |index| (index + page).min(last))),
                    _ => None,
                };

                if let Some(index) = next {
                    if shift {
                        panel.extend_selection(index);
                    } else if control {
                        // Ctrl+стрелка двигает курсор, не схлопывая выделение — как в проводнике.
                        panel.active = Some(index);
                    } else {
                        panel.select_only(index);
                    }
                    scroll_to = Some(index);
                    true
                } else {
                    false
                }
            }
        };

        if let Some(index) = scroll_to {
            self.scroll_panel_to_entry(self.state.active_panel, index);
        }
        if moved {
            cx.notify();
        }
    }
}
// ── select ──
pub(crate) const DRAG_THRESHOLD: f32 = 4.0;

/// Протяжка мышью по списку — рамка выделения, как в проводнике и 7-Zip FM.
///
/// Выделение меняется только после сдвига на [`DRAG_THRESHOLD`]: до этого это
/// обычный клик, и его обрабатывает строка списка.
pub(crate) struct RubberBand {
    /// Где нажали и где мышь сейчас — в координатах окна.
    pub(crate) start: Point<Pixels>,
    pub(crate) current: Point<Pixels>,
    /// Строка под точкой нажатия. Привязана к содержимому: автопрокрутка
    /// не должна «утаскивать» начало рамки.
    pub(crate) anchor_row: Option<usize>,
    /// Y нажатия в координатах содержимого (без учёта прокрутки) — якорь рамки.
    pub(crate) content_y: f32,
    /// Выделение до протяжки: с Ctrl оно остаётся базой, без Ctrl — пусто.
    pub(crate) base: Arc<BTreeSet<usize>>,
    /// Нажатие было на пустом месте (ниже строк): клик по нему снимает выделение.
    pub(crate) started_on_empty: bool,
}

impl RubberBand {
    pub(crate) fn dragged(&self) -> bool {
        let dx = f32::from(self.current.x - self.start.x);
        let dy = f32::from(self.current.y - self.start.y);
        dx.abs() > DRAG_THRESHOLD || dy.abs() > DRAG_THRESHOLD
    }
}

/// Колонок сетки по ширине списка прошлого кадра (замер — на стороне shell).
pub(crate) fn panel_grid_columns(panel: &Panel, scroll: &UniformListScrollHandle) -> usize {
    let width = f32::from(scroll.0.borrow().base_handle.bounds().size.width);
    panel.grid_columns(width, theme::tile_width(panel.view_mode))
}

/// Нажатие в списке: начало возможной протяжки рамкой.
///
/// Выделение пока не трогаем — его меняет [`Self::rubber_update`] после
/// сдвига. Иначе клик и рамка работали бы одновременно и мигали.
pub(crate) fn panel_rubber_start(
    panel: &mut Panel,
    band: &mut Option<RubberBand>,
    scroll: &UniformListScrollHandle,
    position: Point<Pixels>,
    additive: bool,
) {
    let content_y = {
        let state = scroll.0.borrow();
        let bounds = state.base_handle.bounds();
        let offset = f32::from(state.base_handle.offset().y);
        f32::from(position.y) - f32::from(bounds.top()) - offset
    };
    // В сетке якорь — клетка, а не существующая запись: нажатие на
    // пустом месте за последней строкой/колонкой тоже должно начинать
    // рамку оттуда, а не из последнего файла.
    let anchor_row = if panel.view_mode.is_grid() {
        panel_grid_cell_at(panel, scroll, position)
    } else {
        panel_entry_at(panel, scroll, position)
    };
    // В сетке пустым считается и место в неполном последнем ряду,
    // а не только полоса под сеткой.
    let started_on_empty = panel_below_rows(panel, scroll, position.y)
        || (panel.view_mode.is_grid()
            && anchor_row.map_or(true, |index| index >= panel.entries.len()));
    *band = Some(RubberBand {
        start: position,
        current: position,
        anchor_row,
        content_y,
        base: if additive {
            panel.selection.clone()
        } else {
            Arc::new(BTreeSet::new())
        },
        started_on_empty,
    });
}

/// Движение с зажатой кнопкой: строит выделение по строкам, которые накрыла рамка.
pub(crate) fn panel_rubber_update(
    panel: &mut Panel,
    band: &mut Option<RubberBand>,
    scroll: &UniformListScrollHandle,
    position: Point<Pixels>,
) {
    // Заём `band` закрываем сразу: дальше нужен весь `self`
    // (прокрутка и выделение) — одновременно их не одолжить.
    let Some(dragged) = band.as_mut().map(|band| {
        band.current = position;
        band.dragged()
    }) else {
        return;
    };
    if !dragged {
        return;
    }

    // Тянем за край — прокручиваем список, иначе то, что не влезло в окно,
    // рамкой не выделить.
    panel_rubber_auto_scroll(panel, scroll, position.y);

    let Some((anchor, base)) = band
        .as_ref()
        .map(|band| (band.anchor_row, band.base.clone()))
    else {
        return;
    };
    let anchor: Option<usize> = anchor;
    let is_grid = panel.view_mode.is_grid();
    let last = if is_grid {
        panel_grid_cell_at(panel, scroll, position)
    } else {
        panel_entry_at(panel, scroll, position)
    };
    let Some(last) = last else {
        return;
    };

    panel.selection = base;
    let cols = panel_grid_columns(panel, scroll).max(1);
    let total = panel.entries.len();
    let selection = Arc::make_mut(&mut panel.selection);
    if is_grid {
        let first = anchor.unwrap_or(last);
        for index in grid_selection_indices(first, last, cols, total) {
            selection.insert(index);
        }
    } else {
        let (from, to) = match anchor {
            Some(first) if first <= last => (first, last),
            Some(first) => (last, first),
            None => (last, last),
        };
        for index in from..=to {
            selection.insert(index);
        }
    }
    // `last` — клетка/строка под курсором, она может быть за последним
    // объектом; active всегда должен оставаться реальным индексом.
    panel.active = Some(last.min(total.saturating_sub(1)));
}

/// Прокрутка списка, когда рамку тянут к верхнему или нижнему краю.
fn panel_rubber_auto_scroll(panel: &Panel, scroll: &UniformListScrollHandle, y: Pixels) {
    /// Насколько близко к краю начинается прокрутка.
    const EDGE: f32 = 14.0;

    let state = scroll.0.borrow();
    let handle = &state.base_handle;
    let bounds = handle.bounds();
    let offset = handle.offset();
    let max = handle.max_offset();
    let y = f32::from(y);
    let step = if panel.view_mode.is_grid() {
        px(theme::tile_height(panel.view_mode))
    } else {
        px(theme::row_h())
    };

    let next = if y < f32::from(bounds.top()) + EDGE {
        (offset.y + step).min(px(0.))
    } else if y > f32::from(bounds.bottom()) - EDGE {
        (offset.y - step).max(px(-f32::from(max.y)))
    } else {
        return;
    };
    handle.set_offset(point(offset.x, next));
}

/// Кнопка отпущена (в том числе за пределами списка — `mouse_up_out`).
///
/// Возвращает `true`, если это была протяжка: по этому признаку клик по
/// строке после отпускания не должен схлопывать выделение.
pub(crate) fn panel_rubber_finish(panel: &mut Panel, band: &mut Option<RubberBand>) -> bool {
    let dragged = band.take().is_some_and(|band| band.dragged());
    if dragged {
        // Shift+стрелка после протяжки должен тянуть от последней строки.
        panel.anchor = panel.active;
    }
    dragged
}

/// Точка ниже последней строки — пустое место под списком.
///
/// Клик по нему снимает выделение, как в проводнике и 7-Zip FM.
pub(crate) fn panel_below_rows(panel: &Panel, scroll: &UniformListScrollHandle, y: Pixels) -> bool {
    if panel.entries.is_empty() {
        return true;
    }
    let state = scroll.0.borrow();
    let top = state.base_handle.bounds().top() + state.base_handle.offset().y;
    let height = if panel.view_mode.is_grid() {
        let rows = panel
            .entries
            .len()
            .div_ceil(panel_grid_columns(panel, scroll).max(1));
        theme::tile_height(panel.view_mode) * rows as f32
    } else {
        theme::row_h() * panel.entries.len() as f32
    };
    y >= top + px(height)
}

/// Клетка сетки под точкой, без приведения к существующим записям.
///
/// Строку не ограничиваем числом рядов: рамка может начаться или
/// закончиться на пустом месте под сеткой. Колонку ограничиваем числом
/// колонок, чтобы точка правее сетки не «переехала» в следующий ряд.
fn panel_grid_cell_at(
    panel: &Panel,
    scroll: &UniformListScrollHandle,
    position: Point<Pixels>,
) -> Option<usize> {
    if panel.entries.is_empty() {
        return None;
    }
    let state = scroll.0.borrow();
    let bounds = state.base_handle.bounds();
    let top = f32::from(bounds.top() + state.base_handle.offset().y);
    let columns = panel_grid_columns(panel, scroll).max(1);
    let tile_w = theme::tile_width(panel.view_mode);
    let tile_h = theme::tile_height(panel.view_mode);
    let row = ((f32::from(position.y) - top) / tile_h).floor().max(0.0) as usize;
    let column = ((f32::from(position.x) - f32::from(bounds.left())) / tile_w)
        .floor()
        .max(0.0) as usize;
    Some(row * columns + column.min(columns - 1))
}

/// Объект под точкой окна.
///
/// В таблице и списке — по вертикали, в сетке значков ещё и по колонке.
/// Точка вне данных даёт ближайший объект: так работают меню, drop и клик.
pub(crate) fn panel_entry_at(
    panel: &Panel,
    scroll: &UniformListScrollHandle,
    position: Point<Pixels>,
) -> Option<usize> {
    if panel.entries.is_empty() {
        return None;
    }
    if panel.view_mode.is_grid() {
        return panel_grid_cell_at(panel, scroll, position)
            .map(|index: usize| index.min(panel.entries.len() - 1));
    }
    let state = scroll.0.borrow();
    let bounds = state.base_handle.bounds();
    let top = f32::from(bounds.top() + state.base_handle.offset().y);
    let index = ((f32::from(position.y) - top) / theme::row_h()).floor();
    Some(index.clamp(0.0, (panel.entries.len() - 1) as f32) as usize)
}

/// Прямоугольник рамки протяжки в координатах окна.
///
/// Рисуем его в корне окна: там координаты совпадают с оконными, и не нужно
/// пересчитывать их относительно списка. За границы списка не вылезаем.
pub(crate) fn panel_rubber_rect(
    band: &Option<RubberBand>,
    scroll: &UniformListScrollHandle,
) -> Option<(f32, f32, f32, f32)> {
    let band = band.as_ref().filter(|band| band.dragged())?;
    let state = scroll.0.borrow();
    let bounds = state.base_handle.bounds();
    // Вертикаль считаем от содержимого: при автопрокрутке начало рамки
    // уезжает вместе со строками, а не остаётся на экране.
    let anchor_y =
        f32::from(bounds.top()) + f32::from(state.base_handle.offset().y) + band.content_y;
    let current_y = f32::from(band.current.y);

    let x0 = f32::from(band.start.x).min(f32::from(band.current.x));
    let x1 = f32::from(band.start.x).max(f32::from(band.current.x));
    let y0 = anchor_y.min(current_y);
    let y1 = anchor_y.max(current_y);

    let left = x0.max(f32::from(bounds.left()));
    let top = y0.max(f32::from(bounds.top()));
    let right = x1.min(f32::from(bounds.right()));
    let bottom = y1.min(f32::from(bounds.bottom()));
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

impl MainWindow {
    /// Строка, за которую начали тянуть: если она не выделена, выделяем её.
    ///
    /// Выделенный набор не трогаем — иначе Ctrl-выбор схлопнулся бы в одну
    /// строку в момент начала перетаскивания.
    pub(crate) fn select_for_drag(&mut self, panel_index: usize, index: usize) {
        let panel = self.panel_mut(panel_index);
        if !panel.selection.contains(&index) {
            panel.select_only(index);
            panel.active = Some(index);
        }
    }

    /// Grey +/-: диалог маски. В отличие от «Создать папку», работает и внутри
    /// архива: выделить файлы архива для распаковки — основной сценарий.
    pub(crate) fn open_select_mask(
        &mut self,
        deselect: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = if deselect {
            PromptAction::DeselectMask
        } else {
            PromptAction::SelectMask
        };
        // «*» сразу выделено: маска печатается поверх, Enter на «*» выделяет всё.
        let input = cx.new(|cx| InputState::new(window, cx).default_value("*"));
        input.update(cx, |state, cx| state.set_selected_range(0..1, cx));

        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_prompt(cx);
            }
        })
        .detach();

        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.state.notice = None;
        self.shell.prompt_input = Some(input);
        self.state.modal = Some(Modal::Prompt(PromptDialog {
            action,
            error: None,
        }));
    }

    /// Enter в диалоге маски: применяем к активной панели и закрываем диалог.
    /// Пустая маска — ошибка в самом диалоге, а не молчаливый ноль.
    pub(crate) fn submit_select_mask(&mut self, mut dialog: PromptDialog, mask: &str) {
        if mask.is_empty() {
            dialog.error = Some("Введите маску: например, *.rs".to_string());
            self.state.modal = Some(Modal::Prompt(dialog));
            return;
        }
        let deselect = matches!(dialog.action, PromptAction::DeselectMask);
        let count = self.active_mut().select_by_mask(mask, deselect);
        self.state.notice = Some(match (deselect, count) {
            (false, 0) => format!("По маске «{mask}» ничего не найдено"),
            (true, 0) => format!("По маске «{mask}» нечего снимать"),
            (false, _) => format!("Выделено по маске: {count}"),
            (true, _) => format!("Снято выделение по маске: {count}"),
        });
    }

    /// Alt+Grey+/-: выделение по типу текущей строки.
    pub(crate) fn select_same_type(&mut self, deselect: bool) {
        match self.active_mut().select_by_type(deselect) {
            Some(count) => {
                self.state.notice = Some(if deselect {
                    format!("Снято выделение по типу: {count}")
                } else {
                    format!("Выделено по типу: {count}")
                });
            }
            None => {
                self.state.notice = Some("Курсор ни на чём не стоит: встаньте на файл".to_string());
            }
        }
    }
}
