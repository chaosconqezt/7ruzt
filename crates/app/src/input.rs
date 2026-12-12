use crate::prelude::*;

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

        if self.address_edit.is_some() {
            if key == "escape" {
                // Сначала закрываем подсказки; повторный Escape — само поле.
                if !self.dismiss_address_suggestions(cx) {
                    self.address_edit = None;
                    window.focus(&self.focus, cx);
                }
                cx.notify();
            }
            return;
        }

        // Выпадающее дерево папок само ведёт стрелки и Enter через кит.
        // Нам остаются Escape и защита списка от тех же клавиш.
        if self.address_dropdown.is_some() {
            if key == "escape" {
                self.address_dropdown = None;
                window.focus(&self.focus, cx);
                cx.notify();
            }
            return;
        }

        // Дерево папок перекрывает диалог: сначала его клавиши.
        if self.folder_picker.is_some() {
            match key {
                "escape" => {
                    self.folder_picker = None;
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
        if self.modal.is_some() {
            match key {
                "escape" => {
                    self.close_modal();
                    window.focus(&self.focus, cx);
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
        if self.job.as_ref().is_some_and(|job| !job.hidden) {
            if key == "escape" {
                self.job_to_background();
                window.focus(&self.focus, cx);
                cx.notify();
            }
            return;
        }

        // Оставленное окно завершённой проверки: Escape/Enter = «Закрыть».
        if self.done_job.is_some() {
            if matches!(key, "escape" | "enter") {
                self.done_job = None;
                cx.notify();
            }
            return;
        }

        // Переименование в строке: ввод принадлежит полю, мы отвечаем только
        // за Escape и повторный F2 — иначе стрелки уводили бы курсор из поля в список.
        if self.rename.is_some() {
            match key {
                "escape" => {
                    self.rename = None;
                    window.focus(&self.focus, cx);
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

        if self.open_menu.is_some() {
            return;
        }
        if !self.focus.is_focused(window)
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
                self.edit_address(self.active_panel, window, cx);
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
                let index = self.active_panel;
                self.reload_panel(index, cx, move |this, _| {
                    this.notice = Some(format!("Обновлено за {} мс", this.panels[index].load_ms));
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
                self.active_mut().set_view(ViewMode::LargeIcons);
                cx.notify();
                return;
            }
            "2" if control => {
                self.active_mut().set_view(ViewMode::SmallIcons);
                cx.notify();
                return;
            }
            "3" if control => {
                self.active_mut().set_view(ViewMode::List);
                cx.notify();
                return;
            }
            "4" if control => {
                self.active_mut().set_view(ViewMode::Details);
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
                self.go_up(self.active_panel, window, cx);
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
                if let Some(index) = panel.active {
                    panel.scroll_to_entry(index);
                }
                cx.notify();
                return;
            }
            _ => {}
        }

        // Дальше — движение по активной панели. Заём её заканчиваем до
        // `cx.notify`, иначе одновременно не одолжить `self` и панель.
        let moved = {
            let panel = self.active_mut();
            let count = panel.entries.len();
            if count == 0 {
                false
            } else {
                let last = count - 1;
                // В сетке стрелки вверх/вниз двигают по строкам значков, а не по одному.
                let step = panel.grid_columns().max(1);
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
                    panel.scroll_to_entry(index);
                    true
                } else {
                    false
                }
            }
        };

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

impl Panel {
    pub(crate) fn clear_selection(&mut self) {
        Arc::make_mut(&mut self.selection).clear();
        self.active = None;
        self.anchor = None;
    }

    pub(crate) fn select_only(&mut self, index: usize) {
        let selection = Arc::make_mut(&mut self.selection);
        selection.clear();
        selection.insert(index);
        self.active = Some(index);
        self.anchor = Some(index);
    }

    pub(crate) fn toggle_selection(&mut self, index: usize) {
        let selection = Arc::make_mut(&mut self.selection);
        if !selection.remove(&index) {
            selection.insert(index);
        }
        self.active = Some(index);
        self.anchor = Some(index);
    }

    /// Shift: диапазон от якоря до курсора. Якорь не двигаем — как в проводнике.
    pub(crate) fn extend_selection(&mut self, index: usize) {
        let anchor = self.anchor.unwrap_or(index);
        let (from, to) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        let selection = Arc::make_mut(&mut self.selection);
        selection.clear();
        for position in from..=to {
            selection.insert(position);
        }
        self.active = Some(index);
    }

    /// Grey +/-: добавить к выделению (или снять) всё, что совпало с маской.
    /// Курсор и якорь не двигаются — как в 7-Zip FM. При выделении возвращает
    /// число совпавших, при снятии — число реально снятых.
    pub(crate) fn select_by_mask(&mut self, mask: &str, deselect: bool) -> usize {
        let mut count = 0;
        let selection = Arc::make_mut(&mut self.selection);
        for (index, entry) in self.entries.iter().enumerate() {
            if mask_matches(&entry.name, mask) {
                if deselect {
                    if selection.remove(&index) {
                        count += 1;
                    }
                } else {
                    selection.insert(index);
                    count += 1;
                }
            }
        }
        count
    }

    /// Alt+Grey+/-: выделить/снять объекты того же типа, что и текущая строка.
    /// Тип файла — его расширение; для папки тип — «папка» (выделяются все папки).
    /// `None` — курсор ни на чём не стоит.
    pub(crate) fn select_by_type(&mut self, deselect: bool) -> Option<usize> {
        let (is_dir, extension) = {
            let current = self.active.and_then(|index| self.entries.get(index))?;
            (current.is_dir, file_extension(&current.name).to_lowercase())
        };
        let mut count = 0;
        let selection = Arc::make_mut(&mut self.selection);
        for (index, entry) in self.entries.iter().enumerate() {
            let same = if is_dir {
                entry.is_dir
            } else {
                !entry.is_dir && file_extension(&entry.name).to_lowercase() == extension
            };
            if same {
                count += 1;
                if deselect {
                    selection.remove(&index);
                } else {
                    selection.insert(index);
                }
            }
        }
        Some(count)
    }

    /// Нажатие в списке: начало возможной протяжки рамкой.
    ///
    /// Выделение пока не трогаем — его меняет [`Self::rubber_update`] после
    /// сдвига. Иначе клик и рамка работали бы одновременно и мигали.
    pub(crate) fn rubber_start(&mut self, position: Point<Pixels>, additive: bool) {
        let content_y = {
            let state = self.list_scroll.0.borrow();
            let bounds = state.base_handle.bounds();
            let offset = f32::from(state.base_handle.offset().y);
            f32::from(position.y) - f32::from(bounds.top()) - offset
        };
        // В сетке якорь — клетка, а не существующая запись: нажатие на
        // пустом месте за последней строкой/колонкой тоже должно начинать
        // рамку оттуда, а не из последнего файла.
        let anchor_row = if self.view_mode.is_grid() {
            self.grid_cell_at(position)
        } else {
            self.entry_at(position)
        };
        // В сетке пустым считается и место в неполном последнем ряду,
        // а не только полоса под сеткой.
        let started_on_empty = self.below_rows(position.y)
            || (self.view_mode.is_grid()
                && anchor_row.map_or(true, |index| index >= self.entries.len()));
        self.rubber = Some(RubberBand {
            start: position,
            current: position,
            anchor_row,
            content_y,
            base: if additive {
                self.selection.clone()
            } else {
                Arc::new(BTreeSet::new())
            },
            started_on_empty,
        });
    }

    /// Движение с зажатой кнопкой: строит выделение по строкам, которые накрыла рамка.
    pub(crate) fn rubber_update(&mut self, position: Point<Pixels>) {
        // Заём `self.rubber` закрываем сразу: дальше нужен весь `self`
        // (прокрутка и выделение) — одновременно их не одолжить.
        let Some(dragged) = self.rubber.as_mut().map(|band| {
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
        self.rubber_auto_scroll(position.y);

        let Some((anchor, base)) = self
            .rubber
            .as_ref()
            .map(|band| (band.anchor_row, band.base.clone()))
        else {
            return;
        };
        let anchor: Option<usize> = anchor;
        let is_grid = self.view_mode.is_grid();
        let last = if is_grid {
            self.grid_cell_at(position)
        } else {
            self.entry_at(position)
        };
        let Some(last) = last else {
            return;
        };

        self.selection = base;
        let cols = self.grid_columns().max(1);
        let total = self.entries.len();
        let selection = Arc::make_mut(&mut self.selection);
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
        self.active = Some(last.min(total.saturating_sub(1)));
    }

    /// Прокрутка списка, когда рамку тянут к верхнему или нижнему краю.
    pub(crate) fn rubber_auto_scroll(&mut self, y: Pixels) {
        /// Насколько близко к краю начинается прокрутка.
        const EDGE: f32 = 14.0;

        let state = self.list_scroll.0.borrow();
        let handle = &state.base_handle;
        let bounds = handle.bounds();
        let offset = handle.offset();
        let max = handle.max_offset();
        let y = f32::from(y);
        let step = if self.view_mode.is_grid() {
            px(theme::tile_height(self.view_mode))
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
    pub(crate) fn rubber_finish(&mut self) -> bool {
        let dragged = self.rubber.take().is_some_and(|band| band.dragged());
        if dragged {
            // Shift+стрелка после протяжки должен тянуть от последней строки.
            self.anchor = self.active;
        }
        dragged
    }

    /// Точка ниже последней строки — пустое место под списком.
    ///
    /// Клик по нему снимает выделение, как в проводнике и 7-Zip FM.
    pub(crate) fn below_rows(&self, y: Pixels) -> bool {
        if self.entries.is_empty() {
            return true;
        }
        let state = self.list_scroll.0.borrow();
        let top = state.base_handle.bounds().top() + state.base_handle.offset().y;
        let height = if self.view_mode.is_grid() {
            let rows = self.entries.len().div_ceil(self.grid_columns().max(1));
            theme::tile_height(self.view_mode) * rows as f32
        } else {
            theme::row_h() * self.entries.len() as f32
        };
        y >= top + px(height)
    }

    /// Клетка сетки под точкой, без приведения к существующим записям.
    ///
    /// Строку не ограничиваем числом рядов: рамка может начаться или
    /// закончиться на пустом месте под сеткой. Колонку ограничиваем числом
    /// колонок, чтобы точка правее сетки не «переехала» в следующий ряд.
    fn grid_cell_at(&self, position: Point<Pixels>) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let state = self.list_scroll.0.borrow();
        let bounds = state.base_handle.bounds();
        let top = f32::from(bounds.top() + state.base_handle.offset().y);
        let columns = self.grid_columns().max(1);
        let tile_w = theme::tile_width(self.view_mode);
        let tile_h = theme::tile_height(self.view_mode);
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
    pub(crate) fn entry_at(&self, position: Point<Pixels>) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        if self.view_mode.is_grid() {
            return self
                .grid_cell_at(position)
                .map(|index: usize| index.min(self.entries.len() - 1));
        }
        let state = self.list_scroll.0.borrow();
        let bounds = state.base_handle.bounds();
        let top = f32::from(bounds.top() + state.base_handle.offset().y);
        let index = ((f32::from(position.y) - top) / theme::row_h()).floor();
        Some(index.clamp(0.0, (self.entries.len() - 1) as f32) as usize)
    }

    /// Прямоугольник рамки протяжки в координатах окна.
    ///
    /// Рисуем его в корне окна: там координаты совпадают с оконными, и не нужно
    /// пересчитывать их относительно списка. За границы списка не вылезаем.
    pub(crate) fn rubber_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let band = self.rubber.as_ref().filter(|band| band.dragged())?;
        let state = self.list_scroll.0.borrow();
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

        self.notice = None;
        self.modal = Some(Modal::Prompt(PromptDialog {
            action,
            input,
            error: None,
        }));
    }

    /// Enter в диалоге маски: применяем к активной панели и закрываем диалог.
    /// Пустая маска — ошибка в самом диалоге, а не молчаливый ноль.
    pub(crate) fn submit_select_mask(&mut self, mut dialog: PromptDialog, mask: &str) {
        if mask.is_empty() {
            dialog.error = Some("Введите маску: например, *.rs".to_string());
            self.modal = Some(Modal::Prompt(dialog));
            return;
        }
        let deselect = matches!(dialog.action, PromptAction::DeselectMask);
        let count = self.active_mut().select_by_mask(mask, deselect);
        self.notice = Some(match (deselect, count) {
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
                self.notice = Some(if deselect {
                    format!("Снято выделение по типу: {count}")
                } else {
                    format!("Выделено по типу: {count}")
                });
            }
            None => {
                self.notice = Some("Курсор ни на чём не стоит: встаньте на файл".to_string());
            }
        }
    }
}

/// 2D-прямоугольник индексов в сетке значков от `first` до `last`.
pub(crate) fn grid_selection_indices(
    first: usize,
    last: usize,
    cols: usize,
    total: usize,
) -> Vec<usize> {
    if cols == 0 || total == 0 {
        return Vec::new();
    }
    let (r1, c1) = (first / cols, first % cols);
    let (r2, c2) = (last / cols, last % cols);
    let (min_r, max_r) = (r1.min(r2), r1.max(r2));
    let (min_c, max_c) = (c1.min(c2), c1.max(c2));
    let mut indices = Vec::new();
    for r in min_r..=max_r {
        for c in min_c..=max_c {
            let index = r * cols + c;
            if index < total {
                indices.push(index);
            }
        }
    }
    indices
}

#[cfg(test)]
mod tests_select {
    use super::{Panel, grid_selection_indices};
    use crate::{Arc, Entry, PathBuf};

    fn panel_with(entries: Vec<Entry>) -> Panel {
        let mut panel = Panel::new(PathBuf::from("."));
        panel.set_entries(entries);
        panel
    }

    fn selected(panel: &Panel) -> Vec<usize> {
        panel.selection.iter().copied().collect()
    }

    #[test]
    fn mask_select_adds_to_existing_and_keeps_cursor() {
        let mut panel = panel_with(vec![
            Entry::dir("docs"),
            Entry::file("main.rs"),
            Entry::file("lib.rs"),
            Entry::file("note.txt"),
        ]);
        panel.select_only(3);
        assert_eq!(panel.select_by_mask("*.rs", false), 2);
        assert_eq!(selected(&panel), vec![1, 2, 3]);
        assert_eq!(panel.active, Some(3));
    }

    #[test]
    fn mask_deselect_removes_only_matching() {
        let mut panel = panel_with(vec![
            Entry::dir("docs"),
            Entry::file("main.rs"),
            Entry::file("lib.rs"),
            Entry::file("note.txt"),
        ]);
        panel.selection = Arc::new((0..4).collect());
        assert_eq!(panel.select_by_mask("*.rs", true), 2);
        assert_eq!(selected(&panel), vec![0, 3]);
    }

    #[test]
    fn mask_accepts_several_patterns_and_matches_dirs() {
        let mut panel = panel_with(vec![
            Entry::dir("docs"),
            Entry::file("main.rs"),
            Entry::file("note.txt"),
        ]);
        assert_eq!(panel.select_by_mask("*.rs docs", false), 2);
        assert_eq!(selected(&panel), vec![0, 1]);
    }

    #[test]
    fn type_selects_same_extension_ignoring_case() {
        let mut panel = panel_with(vec![
            Entry::file("a.rs"),
            Entry::file("b.RS"),
            Entry::file("c.txt"),
            Entry::dir("d.rs"),
            Entry::file("README"),
        ]);
        panel.active = Some(0);
        assert_eq!(panel.select_by_type(false), Some(2));
        assert_eq!(selected(&panel), vec![0, 1]);
    }

    #[test]
    fn type_on_dir_selects_all_dirs() {
        let mut panel = panel_with(vec![Entry::dir("a"), Entry::file("b.txt"), Entry::dir("c")]);
        panel.active = Some(0);
        assert_eq!(panel.select_by_type(false), Some(2));
        assert_eq!(selected(&panel), vec![0, 2]);
    }

    #[test]
    fn type_groups_extensionless_files() {
        let mut panel = panel_with(vec![
            Entry::file("README"),
            Entry::file("LICENSE"),
            Entry::file("a.txt"),
        ]);
        panel.active = Some(0);
        assert_eq!(panel.select_by_type(false), Some(2));
        assert_eq!(selected(&panel), vec![0, 1]);
    }

    #[test]
    fn type_deselect_and_missing_cursor() {
        let mut panel = panel_with(vec![Entry::file("a.rs"), Entry::file("b.rs")]);
        assert_eq!(panel.select_by_type(false), None);
        panel.selection = Arc::new((0..2).collect());
        panel.active = Some(1);
        assert_eq!(panel.select_by_type(true), Some(2));
        assert!(panel.selection.is_empty());
    }

    #[test]
    fn grid_selection_selects_2d_rectangle_not_snake() {
        // Сетка 4 колонки:
        // 0  1  2  3
        // 4  5  6  7
        // 8  9 10 11
        // Рамка от 1 (ряд 0, кол 1) до 6 (ряд 1, кол 2).
        // Должны выбраться: 1, 2 и 5, 6 (прямоугольник).
        // 3 и 4 не должны попасть.
        let indices = grid_selection_indices(1, 6, 4, 12);
        assert_eq!(indices, vec![1, 2, 5, 6]);
    }

    #[test]
    fn grid_selection_reverse_drag() {
        // Тянем снизу вверх справа налево: от 6 до 1.
        let indices = grid_selection_indices(6, 1, 4, 12);
        assert_eq!(indices, vec![1, 2, 5, 6]);
    }

    #[test]
    fn grid_selection_from_empty_space_below_keeps_column() {
        // 4 колонки, 10 объектов. Нажали под сеткой в колонке 1 (ряд 5),
        // тянем в ряд 1, колонку 2. Раньше entry_at схлопывал якорь в
        // последний индекс, и рамка строилась от правого нижнего угла.
        let first = 5 * 4 + 1;
        let last = 4 + 2;
        let indices = grid_selection_indices(first, last, 4, 10);
        assert_eq!(indices, vec![5, 6, 9]);
    }
}
