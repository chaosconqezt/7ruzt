use crate::prelude::*;
use gpui_kit::StatefulInteractiveElement as _;
use gpui_kit::base::Selectable as _;
use gpui_kit::component::menu::DropdownMenu as _;

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(cx);
        // Ширину окна запоминаем на кадр: от неё зависит набор колонок в панели.
        self.window_width = f32::from(window.bounds().size.width);
        // Время сборки дерева: именно оно показывает, дорого ли нам даётся кадр.
        let (render_started, spin) = self.meter.begin();
        let kit_dialog = window.has_active_dialog(cx);
        let modal_open = self.modal_open() || kit_dialog;
        if modal_open {
            self.ui_log("render begin");
        }
        if spin {
            window.request_animation_frame();
        }

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(c.bg)
            .text_color(c.fg)
            // Один кегль и одна гарнитура на всё окно: дальше никто не меняет
            // размер текста (кроме плашек-иконок и логотипа в «О программе»).
            .text_body()
            // Клавиатуру слушаем на корне: под модалкой список не рисуется,
            // и вместе с ним пропал бы весь ввод в диалог.
            .track_focus(&self.focus)
            // Tab в gpui-base занят переходом по фокусу (`focus_next`), поэтому
            // обычный `on_key_down` её не видит. Свой контекст и биндинг в
            // `main` перекрывают встроенный, а в диалогах мы сами зовём
            // `focus_next`, чтобы Tab продолжал ходить по полям.
            .key_context("Archiver")
            .on_action(cx.listener(|this, _: &window::Complete, window, cx| {
                // Tab в адресе: дополнить бледный хвост; без хвоста — закрыть
                // редактор, как раньше (Tab по панелям остаётся в контексте окна).
                this.complete_address(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchPanel, window, cx| {
                if this.modal_open() || window.has_active_dialog(cx) {
                    if window.modifiers().shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    return;
                }
                // Tab в открытом дереве папок не должен уводить фокус в список
                // или переключать панель: сначала закрываем дерево.
                if this.address_dropdown.is_some() {
                    this.address_dropdown = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                    return;
                }
                if this.address_edit.is_some() {
                    this.address_edit = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                    return;
                }
                if this.rename.is_some() {
                    return;
                }
                if this.job.as_ref().is_some_and(|job| !job.hidden) || !this.two_panel {
                    if window.modifiers().shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    return;
                }
                if this.two_panel {
                    this.active_panel = 1 - this.active_panel;
                    this.sync_title(window);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let now = Instant::now();
                let gap = this
                    .last_key_log
                    .map(|previous| now.duration_since(previous).as_millis())
                    .unwrap_or(0);
                this.last_key_log = Some(now);
                this.meter.key_at = Some(now);
                this.ui_log(&format!(
                    "key=\"{}\" char={:?} gap={gap}ms",
                    event.keystroke.key, event.keystroke.key_char
                ));
                this.handle_key(
                    &event.keystroke.key,
                    event.keystroke.modifiers.shift,
                    event.keystroke.modifiers.control,
                    event.keystroke.modifiers.alt,
                    window,
                    cx,
                );
                // Заголовок окна — тот же путь, что в адресной строке. Вызов
                // кешированный: SetWindowText трогаем только когда путь сменился
                // (Enter в каталог или архив, Backspace, переход по «\»).
                this.sync_title(window);
            }));

        let palette = gpui_kit_theme::active_palette(cx);
        let title = "7ruzt";
        let menu = self.menu_row(window, cx).into_any_element();
        root = root.child(gpui_kit_theme::title_bar::title_bar_with_action(
            &palette,
            window,
            gpui_kit::component::IconName::Folder,
            title,
            Some(menu),
            Some(self.title_theme_menu(cx)),
        ));

        root = root.child(self.toolbar(window, cx)).child(if kit_dialog {
            // Под диалогом кита списки не строим: иначе смена фокуса в
            // диалоге перерисовывает тысячи строк.
            div().flex_1().bg(c.bg).into_any_element()
        } else {
            self.panels_view(window, cx)
        });

        // Рамки протяжки рисуются в корне окна: здесь координаты совпадают
        // с оконными, и они не участвуют в прокрутке списка. Панелей может
        // быть две — у каждой своя рамка.
        let mut rubbers = Vec::new();
        for index in 0..self.panel_count() {
            if let Some((x, y, w, h)) = self.panel(index).rubber_rect() {
                rubbers.push(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(w))
                        .h(px(h))
                        .border_1()
                        .border_color(c.primary)
                        // Резиновая рамка выделения — тинт выбора, а не цвет.
                        .bg(gpui_kit_theme::tint(
                            c.primary,
                            gpui_kit_theme::TINT_SELECTED,
                        ))
                        .into_any_element(),
                );
            }
        }
        root = root.children(rubbers);

        // Прогресс операции — под модалками: окно итогов проверки ложится
        // поверх оставленного окна прогресса, как в 7-Zip. Статус-бар выше
        // всех: счётчик кадра и итог операции остаются видны.
        if self.job.as_ref().is_some_and(|job| !job.hidden) || self.done_job.is_some() {
            root = root.child(self.progress_overlay(window, cx));
        }
        if let Some(modal) = &self.modal {
            root = root.child(match modal {
                Modal::Create(_) => self.dialog_overlay(window, cx),
                Modal::Extract(_) => self.extract_overlay(window, cx),
                Modal::Test(_) => self.test_overlay(window, cx),
                Modal::TestResult(_) => self.test_result_overlay(window, cx),
                Modal::Open(_) => self.open_overlay(window, cx),
                Modal::Hash(_) => self.hash_overlay(window, cx),
                Modal::Prompt(_) => self.prompt_overlay(window, cx),
                Modal::Transfer(_) => self.transfer_overlay(window, cx),
                Modal::Bench(_) => self.bench_overlay(window, cx),
                Modal::About => self.about_overlay(window, cx),
                Modal::Notice(text) => self.notice_overlay(text, window, cx),
            });
        }
        // Дерево папок — поверх диалога извлечения/переноса, но под статус-баром.
        if self.folder_picker.is_some() {
            root = root.child(self.folder_picker_overlay(window, cx));
        }
        root = root.child(self.status_bar(cx));
        if modal_open {
            let spent = render_started.elapsed().as_millis();
            self.ui_log(&format!("render end ({spent}ms)"));
        }

        self.meter.finish(render_started);

        root
    }
}
// ── ui_chrome ──
pub(crate) struct ToolButton {
    pub(crate) letter: &'static str,
    pub(crate) color: ToolColor,
    pub(crate) label: &'static str,
    pub(crate) action: ToolAction,
    /// Горячая клавиша для подсказки; пусто — клавиши у действия нет.
    pub(crate) hint: &'static str,
}

#[derive(Clone, Copy)]
pub(crate) enum ToolColor {
    Green,
    Blue,
    Cyan,
    Red,
    Yellow,
}

impl ToolColor {
    fn pick(self, palette: &gpui_kit_theme::Palette) -> Hsla {
        match self {
            Self::Green => palette.success,
            Self::Blue => palette.accent,
            Self::Cyan => palette.info,
            Self::Red => palette.danger,
            Self::Yellow => palette.warning,
        }
    }
}

const TOOLBAR: [ToolButton; 7] = [
    ToolButton {
        letter: "A",
        color: ToolColor::Green,
        label: "Добавить",
        action: ToolAction::Add,
        hint: "",
    },
    ToolButton {
        letter: "E",
        color: ToolColor::Blue,
        label: "Извлечь",
        action: ToolAction::Extract,
        hint: "",
    },
    ToolButton {
        letter: "T",
        color: ToolColor::Cyan,
        label: "Тестировать",
        action: ToolAction::Test,
        hint: "",
    },
    ToolButton {
        letter: "C",
        color: ToolColor::Blue,
        label: "Копировать",
        action: ToolAction::Copy,
        hint: "F5",
    },
    ToolButton {
        letter: "M",
        color: ToolColor::Blue,
        label: "Переместить",
        action: ToolAction::Move,
        hint: "F6",
    },
    ToolButton {
        letter: "D",
        color: ToolColor::Red,
        label: "Удалить",
        action: ToolAction::Delete,
        hint: "Del",
    },
    ToolButton {
        letter: "I",
        color: ToolColor::Yellow,
        label: "Информация",
        action: ToolAction::Info,
        hint: "Alt+Enter",
    },
];

impl MainWindow {
    pub(crate) fn toolbar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = gpui_kit_theme::active_palette(cx);
        let running = self.job.as_ref().map(|job| job.kind.tool_action());
        // Высота тулбара — семейный ритм полосы действий. Внутри живут
        // компактные кнопки 7-Zip, поэтому вертикальные отступы нулевые:
        // высоту задаёт сама полоса, а не padding компонента.
        let mut bar = div()
            .flex()
            .items_center()
            .w_full()
            .flex_none()
            .h(gpui_kit_theme::BAND_HEIGHT)
            .px_2()
            .gap_1()
            .bg(palette.chrome)
            .border_b_1()
            .border_color(palette.border);
        for (index, button) in TOOLBAR.into_iter().enumerate() {
            let action = button.action;
            let cancel_slot = Some(action) == running;
            let enabled = !self.modal_open()
                && !window.has_active_dialog(cx)
                && if running.is_some() {
                    cancel_slot
                } else {
                    self.tool_enabled(action)
                };
            let (letter, color, label, hint) = if cancel_slot {
                ("X", palette.danger, "Отмена", "")
            } else {
                (
                    button.letter,
                    button.color.pick(&palette),
                    button.label,
                    button.hint,
                )
            };
            let tooltip = if hint.is_empty() {
                label.to_string()
            } else {
                format!("{label} ({hint})")
            };
            // Специальные буквенные пиктограммы 7ruzt: геометрия и цвета
            // всё равно берутся из семейной темы.
            let item = gpui_kit_theme::controls::custom_button(
                ("tool", index),
                v_flex()
                    .items_center()
                    .gap(gpui_kit_theme::GAP_XXS)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .min_w(px(theme::font_size() * 1.5))
                            .items_center()
                            .justify_center()
                            .text_size(px(theme::font_size() * 1.35))
                            .font_weight(FontWeight::LIGHT)
                            .text_color(color)
                            .child(letter),
                    )
                    .child(div().text_body().whitespace_nowrap().child(label)),
            )
            .ghost()
            .h_auto()
            .px_1()
            .py_0()
            .disabled(!enabled)
            .accessibility_label(label)
            .tooltip(tooltip)
            .on_click(cx.listener(move |this, _event, window, cx| {
                this.address_edit = None;
                window.focus(&this.focus, cx);
                if cancel_slot {
                    this.cancel_job();
                } else {
                    this.run_tool_action(action, window, cx);
                }
                cx.notify();
            }));
            bar = bar.child(item);
        }
        bar
    }

    pub(crate) fn panel_view(
        &mut self,
        panel_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = (self.panel(panel_index).view_mode == ViewMode::Details)
            .then(|| self.header_row(panel_index, cx));
        // Ошибка правки имени — своей строкой над списком, а не в общем
        // статус-баре: тот затирается следующим уведомлением.
        let rename_error = self
            .rename
            .as_ref()
            .filter(|edit| edit.panel == panel_index)
            .and_then(|edit| edit.error.clone());
        let c = Colors::new(cx);
        let rename_error = rename_error.map(|error| {
            div()
                .mx_2()
                .mb_1()
                .px_2()
                .py_1()
                .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                .bg(gpui_kit_theme::tint(c.error(), gpui_kit_theme::TINT_HOVER))
                .text_color(c.error())
                .whitespace_normal()
                .child(error)
        });
        v_flex()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(self.panel_address_bar(panel_index, window, cx))
            .children(header)
            .children(rename_error)
            .child(self.list(panel_index, cx))
            .into_any_element()
    }

    pub(crate) fn panels_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.two_panel {
            return self.panel_view(0, window, cx);
        }
        let c = Colors::new(cx);
        h_flex()
            .flex_1()
            .min_h(px(0.))
            .items_stretch()
            .child(self.panel_view(0, window, cx))
            .child(div().w(px(1.)).h_full().flex_none().bg(c.border))
            .child(self.panel_view(1, window, cx))
            .into_any_element()
    }

    pub(crate) fn panel_address_bar(
        &mut self,
        panel_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let c = Colors::new(cx);
        let active = !self.two_panel || self.active_panel == panel_index;
        let blocked = self.modal_open() || self.job.as_ref().is_some_and(|job| !job.hidden);
        let input = self.ensure_address_input(panel_index, window, cx);
        let address = self.panel(panel_index).address();
        let editing = self
            .address_edit
            .as_ref()
            .is_some_and(|edit| edit.panel == panel_index && edit.input == input);
        input.update(cx, |state, cx| state.set_disabled(blocked, cx));
        // Поле живёт всё время. Когда панель меняет путь без фокуса (Enter,
        // Backspace, дерево папок), подтягиваем его текст здесь же, чтобы
        // адрес и список не расходились.
        if !editing && input.read(cx).value() != address {
            input.update(cx, |state, cx| state.set_value(address.clone(), window, cx));
        }
        let edit = self
            .address_edit
            .as_ref()
            .filter(|edit| edit.panel == panel_index && edit.input == input);
        let error = edit.and_then(|edit| edit.error.clone());
        let paste_input = input.clone();
        let field = gpui_kit_theme::controls::frameless_input(&input)
            // Вставку пути делаем сами: «Копировать как путь» в Проводнике
            // добавляет кавычки, а иногда и перевод строки. Заодно это
            // гарантирует Ctrl+V даже когда стандартная вставка поля молчит.
            .on_paste(move |item, window, cx| {
                let Some(text) = item.text() else {
                    return false;
                };
                let clean = clean_address_text(&text);
                if !clean.is_empty() {
                    paste_input.update(cx, |state, cx| state.replace(clean, window, cx));
                }
                true
            })
            .into_any_element();
        // Автодополнение — бледный хвост прямо в поле, как в терминале.
        // Невидимая копия набранного текста занимает ровно его ширину, поэтому
        // хвост начинается сразу после курсора без измерения глифов. Если текст
        // длиннее поля, Input прокручен — хвост не рисуем, иначе он встал бы
        // в начало строки.
        let ghost = edit.and_then(|edit| {
            let state = edit.input.read(cx);
            let value = state.value();
            let at_end = state.selected_range().is_empty()
                && state.cursor_position().character as usize == value.encode_utf16().count()
                && f32::from(state.scroll_offset().x).abs() < 0.5;
            at_end
                .then(|| completion_ghost(&value, &edit.suggestions))
                .flatten()
                .map(|suffix| (value, suffix))
        });
        let ghost = ghost.map(|(value, suffix)| {
            h_flex()
                .absolute()
                // input_px(Size::Small) у кита — 8 px; отступ берём оттуда,
                // чтобы хвост начинался ровно там же, где текст Input.
                .left(px(8.))
                // Справа стоит стрелка дерева папок: хвост не заезжает под неё.
                .right(px(24.))
                .top_0()
                .h_full()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_body()
                .font_family(cx.theme().font_family.clone())
                .child(div().flex_none().opacity(0.).child(value))
                .child(
                    div()
                        .flex_none()
                        // Хвост автодополнения — вторичная строка: один
                        // семейный шаг приглушения, а не своё число.
                        .text_color(c.muted)
                        .opacity(gpui_kit_theme::OPACITY_DIM)
                        .child(suffix),
                )
        });
        // Выпадающее дерево папок у правого края адресной строки, как вилка
        // в 7-Zip FM. Открывается только по стрелке, поэтому при наборе пути
        // не перекрывает список.
        let dropdown_open = self
            .address_dropdown
            .as_ref()
            .is_some_and(|dropdown| dropdown.panel == panel_index);
        let dropdown_tree = self
            .address_dropdown
            .as_ref()
            .filter(|dropdown| dropdown.panel == panel_index)
            .map(|dropdown| dropdown.tree.clone());
        let weak = cx.entity().downgrade();
        let panel_width = if self.two_panel {
            self.window_width / 2.
        } else {
            self.window_width
        };
        let dropdown_width = (panel_width - 24.).max(320.);
        let folders = Popover::new(("address-folders", panel_index))
            .anchor(Anchor::TopRight)
            .offset(px(1.))
            .open(dropdown_open)
            .flex_none()
            .trigger(
                gpui_kit_theme::controls::compact_icon_button(
                    ("address-folders-btn", panel_index),
                    IconName::ChevronDown,
                )
                .tooltip("Папки")
                .ghost()
                .control_size()
                .disabled(blocked),
            )
            .on_open_change({
                let weak = weak.clone();
                move |open, _window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if *open {
                            this.open_address_dropdown(panel_index, cx);
                        } else {
                            this.close_address_dropdown(panel_index, cx);
                        }
                    });
                }
            })
            .content({
                let weak = weak.clone();
                move |_state, window, cx| {
                    let Some(tree) = dropdown_tree.clone() else {
                        return div().into_any_element();
                    };
                    address_dropdown_view(tree, dropdown_width, weak.clone(), window, &mut *cx)
                }
            });
        v_flex()
            .border_b(gpui_kit_theme::PANE_UNDERLINE)
            .border_color(if active {
                c.palette.accent
            } else {
                c.palette.border
            })
            .bg(c.palette.chrome)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(gpui_kit_theme::GAP_XXS)
                    .child(
                        gpui_kit_theme::controls::compact_icon_button(
                            ("go-up", panel_index),
                            IconName::ArrowUp,
                        )
                        .tooltip("На уровень вверх (Backspace)")
                        .ghost()
                        .control_size()
                        .text_body()
                        .disabled(blocked)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.activate_panel(panel_index);
                                this.address_edit = None;
                                this.address_dropdown = None;
                                this.go_up(panel_index, window, cx);
                                window.focus(&this.focus, cx);
                                this.sync_title(window);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        gpui_kit_theme::controls::text_button(("go-root", panel_index), "\\")
                            .tooltip("В корень (\\)")
                            .ghost()
                            .control_size()
                            .text_body()
                            .disabled(blocked)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_panel(panel_index);
                                this.address_edit = None;
                                this.address_dropdown = None;
                                this.run_action(MenuAction::GoRoot, window, cx);
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        gpui_kit_theme::controls::field_frame(
                            &c.palette,
                            input.read(cx).focus_handle(cx).is_focused(window),
                            error.is_some(),
                            h_flex()
                                .w_full()
                                .child(div().flex_1().min_w(px(0.)).child(field))
                                .child(folders),
                        )
                        .relative()
                        .flex_1()
                        .when(edit.is_some(), |this| {
                            this.key_context("AddressSuggestions")
                        })
                        .children(ghost),
                    ),
            )
            .children(error.map(|error| div().px_2().pb_1().text_color(c.error()).child(error)))
    }

    pub(crate) fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(cx);
        let panel = self.active();
        let total = panel.entries.len();
        let selected = panel.selection.len();
        let size = human(panel.total_size());
        let ms = if panel.load_ms < 1 {
            "<1".to_string()
        } else {
            panel.load_ms.to_string()
        };
        let what = plural_objects(total);
        let middle = if let Some(job) = &self.job {
            if job.hidden {
                format!("{} · Подробнее…", job.text())
            } else {
                job.text()
            }
        } else if let Some(notice) = &self.notice {
            notice.clone()
        } else {
            match (&panel.error, panel.is_archive) {
                (Some(_), _) => "Ошибка".to_string(),
                (None, true) => format!(
                    "{} · {total} {what} · {size} · {ms} мс",
                    panel.kind.as_deref().unwrap_or("архив")
                ),
                (None, false) => format!("{total} {what} · {size} · {ms} мс"),
            }
        };
        let left = if self.two_panel {
            format!(
                "Панель {} · выделено объектов: {selected} / {total}",
                self.active_panel + 1
            )
        } else {
            format!("Выделено объектов: {selected} / {total}")
        };
        let actionable = !self.modal_open() && (self.job.is_some() || self.notice.is_some());
        let detail = if actionable {
            gpui_kit_theme::controls::text_button(
                "operation-details",
                middle.lines().next().unwrap_or_default().to_string(),
            )
            .ghost()
            .min_w(px(0.))
            .tooltip(middle)
            .on_click(cx.listener(|this, _, window, cx| {
                this.address_edit = None;
                window.focus(&this.focus, cx);
                if let Some(job) = &mut this.job {
                    job.hidden = false;
                } else if let Some(notice) = &this.notice {
                    this.modal = Some(Modal::Notice(notice.clone()));
                }
                cx.notify();
            }))
            .into_any_element()
        } else {
            div()
                .min_w(px(0.))
                .overflow_hidden()
                .text_color(c.muted)
                .child(middle)
                .into_any_element()
        };
        // Diagnostic timings are not application status. Keep the existing
        // opt-in switches for people measuring performance.
        let debug = std::env::var_os("ARCHIVER_FPS").is_some()
            || std::env::var_os("ARCHIVER_UI_LOG").is_some();
        div()
            .flex()
            .items_center()
            .w_full()
            .flex_none()
            .h(gpui_kit_theme::ROW_HEIGHT)
            .px_2()
            .gap_2()
            .bg(c.palette.chrome)
            .border_t_1()
            .border_color(c.border)
            .text_body()
            .text_color(c.muted)
            .child(div().flex_none().child(left))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(detail))
            .when(debug, |bar| {
                bar.child(
                    div()
                        .text_color(c.muted)
                        .whitespace_nowrap()
                        .child(self.meter.status_text()),
                )
            })
    }
}

/// Содержимое выпадающего дерева папок у адресной строки.
///
/// Строку рисуем сами (отступ, стрелка, папка, подпись), а раскрытие,
/// выделение и прокрутку ведёт `Tree` из кита. Клик по папке сразу переходит
/// в неё — это не выбор «Куда», как в диалоге извлечения.
fn address_dropdown_view(
    tree_state: Entity<TreeState>,
    width: f32,
    weak: WeakEntity<MainWindow>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let rows = {
        let state = tree_state.read(cx);
        let mut rows = 0;
        while state.entry(rows).is_some() {
            rows += 1;
        }
        rows
    };
    // Клавиатура должна ходить по дереву, а не по списку под попапом.
    tree_state.update(cx, |state, cx| state.focus(window, cx));
    // Строка `ListItem` выше строки таблицы на вертикальные отступы `py_1`.
    let row_h = theme::row_h() + 4.;
    let height = ((rows.max(1) as f32) * row_h + 6.)
        .max(row_h * 6.)
        .min(400.);
    let c = Colors::new(cx);
    let list = tree(&tree_state, move |index, entry, _selected, _window, cx| {
        let c = Colors::new(cx);
        let arrow = if entry.is_folder() {
            if entry.is_expanded() { "▾" } else { "▸" }
        } else {
            " "
        };
        let disabled = entry.is_disabled();
        let path = PathBuf::from(entry.item().id.to_string());
        let weak = weak.clone();
        // Клик по имени папки переходит в неё, а клик по стрелке/отступу
        // раскрывает узел: дерево нужно и для выбора, и для обзора.
        let label = h_flex()
            .id(("address-folder", index))
            .items_center()
            .gap_1()
            .child(
                Icon::new(IconName::Folder)
                    .size(px(theme::ICON_DETAILS))
                    .text_color(c.warning),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(entry.item().label.clone()),
            )
            .when(!disabled, |this| {
                this.cursor_pointer().on_click(move |_event, _window, cx| {
                    let _ =
                        weak.update(cx, |this, cx| this.address_dropdown_pick(path.clone(), cx));
                    cx.stop_propagation();
                })
            });
        ListItem::new(entry.item().id.clone()).child(
            h_flex()
                .items_center()
                .gap_1()
                // Отступ дерева — ступень семейной сетки на уровень (`GAP_S`
                // плюс `GAP_M` на глубину), в rem окна, а не своё число.
                .pl(px(theme::rem()
                    * (gpui_kit_theme::GAP_S_REMS
                        + entry.depth() as f32 * gpui_kit_theme::GAP_M_REMS)))
                .child(div().w_4().flex_none().text_color(c.muted).child(arrow))
                .child(label),
        )
    })
    .h(px(height))
    .w_full();
    div()
        .w(px(width))
        .h(px(height))
        .bg(c.palette.panel)
        .border_1()
        .border_color(c.border)
        .rounded(px(gpui_kit_theme::RADIUS_SURFACE))
        .overflow_hidden()
        .child(list)
        .into_any_element()
}
// ── ui_menu ──
pub(crate) fn menu_row(label: SharedString, shortcut: &'static str, c: Colors) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w(px(230.))
        .h(px(theme::menu_item_h()))
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_1()
                .text_body()
                .line_height(relative(1.0))
                .child(label),
        )
        .child(
            div()
                .text_body()
                .text_color(c.muted)
                .line_height(relative(1.0))
                .child(shortcut),
        )
}

/// Пункты верхнего меню для `dropdown_menu`. Обработчики идут через `WeakEntity`:
/// попап живёт в слое кита и прямого доступа к нашему состоянию не имеет.
pub(crate) fn build_popup(
    menu: TopMenu,
    popup: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    weak: WeakEntity<MainWindow>,
    state: MenuState,
) -> PopupMenu {
    push_entries(popup, menu_entries(menu), window, cx, &weak, state)
}

/// Наполняет попап пунктами. Подменю — тот же список пунктов в своём попапе,
/// поэтому функция рекурсивная.
/// Подпись пункта меню.
///
/// Отдельная функция, потому что подпись может зависеть от состояния окна
/// (например, от выбранного режима вида). Галочки и «✕» рисует сам попап,
/// поэтому текст сюда не подмешивается.
pub(crate) fn menu_label(label: &'static str, _state: &MenuState) -> SharedString {
    label.into()
}

pub(crate) fn push_entries(
    mut popup: PopupMenu,
    entries: &'static [MenuEntry],
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    weak: &WeakEntity<MainWindow>,
    state: MenuState,
) -> PopupMenu {
    let c = Colors::new(cx);
    for entry in entries {
        if entry.separator {
            popup = popup.separator();
            continue;
        }

        if !entry.children.is_empty() {
            // Подменю целиком из неготовых пунктов получает «✕» в колонке
            // иконки: подпись остаётся как в 7-Zip, а неготовность видна сразу.
            let all_pending = entry
                .children
                .iter()
                .all(|child| child.action.is_none() && child.children.is_empty());
            let label = menu_label(entry.label, &state).to_string();
            let icon = all_pending.then(|| Icon::new(IconName::X).text_color(c.muted));
            let children = entry.children;
            let weak = weak.clone();
            popup = popup.submenu_with_icon(icon, label, window, cx, move |sub, window, cx| {
                push_entries(sub, children, window, cx, &weak, state)
            });
            continue;
        }

        let (ready, checked) = match entry.action {
            None => (false, false),
            Some(action) if !menu_action_enabled(action, state) => (false, false),
            Some(action) => (true, menu_action_checked(action, state)),
        };

        let label = menu_label(entry.label, &state);
        let shortcut = entry.shortcut;
        let mut item = PopupMenuItem::element(move |_window, cx| {
            menu_row(label.clone(), shortcut, Colors::new(cx))
        });

        if !ready {
            if entry.action.is_none() {
                // «✕» из набора кита: он стоит в общей колонке иконки, поэтому
                // подпись не съезжает относительно рабочих пунктов.
                item = item.icon(Icon::new(IconName::X).text_color(c.muted));
            }
            item = item.disabled(true);
        } else {
            if checked {
                item = item.checked(true);
            }
            if let Some(action) = entry.action {
                let weak = weak.clone();
                item = item.on_click(move |_event, window, cx| {
                    let _ = weak.update(cx, |this, cx| this.run_action(action, window, cx));
                });
            }
        }

        popup = popup.item(item);
    }
    popup
}

impl MainWindow {
    /// Создать попап меню заново: в нём зафиксированы галочки и доступность.
    fn build_menu_popup(&mut self, menu: TopMenu, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let state = self.menu_state();
        let popup = PopupMenu::build(window, cx, move |popup, window, cx| {
            build_popup(menu, popup, window, cx, weak, state)
        });
        popup.focus_handle(cx).focus(window, cx);
        self.menu_subscription = Some(cx.subscribe_in(
            &popup,
            window,
            |this, _, _: &DismissEvent, window, cx| this.close_menu(window, cx),
        ));
        self.menu_popup = Some(popup);
    }

    /// Закрыть меню. Фокус возвращаем списку, только если он остался в попапе:
    /// при выборе пункта фокус уже мог уйти в открывшийся диалог.
    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let popup_focused = self
            .menu_popup
            .as_ref()
            .is_some_and(|popup| popup.read(cx).focus_handle(cx).contains_focused(window, cx));
        self.open_menu = None;
        self.menu_popup = None;
        self.menu_subscription = None;
        if popup_focused {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn toggle_menu(&mut self, menu: TopMenu, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_menu == Some(menu) {
            self.close_menu(window, cx);
            return;
        }
        self.open_menu = Some(menu);
        // Старый попап и его подписка больше не нужны.
        self.menu_popup = None;
        self.menu_subscription = None;
        self.build_menu_popup(menu, window, cx);
        cx.notify();
    }

    /// Наведение на соседний пункт при уже открытом меню переключает попап —
    /// как в Windows, без повторного клика.
    fn menu_hovered(&mut self, menu: TopMenu, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_menu.is_some() && self.open_menu != Some(menu) {
            self.toggle_menu(menu, window, cx);
        }
    }

    /// Семейная полоса заголовка с PopupMenu: вложенные меню и фокус
    /// остаются под управлением компонента.
    fn menu_row(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // `--menu-view` (и любой внешний код) может выставить `open_menu`
        // до первого кадра. Попап тогда создаём здесь же.
        if let Some(menu) = self.open_menu
            && self.menu_popup.is_none()
        {
            self.build_menu_popup(menu, window, cx);
        }
        let open = self.open_menu;
        let popup = self.menu_popup.clone();

        let mut items = Vec::new();

        for menu in [
            TopMenu::File,
            TopMenu::Edit,
            TopMenu::View,
            TopMenu::Favorites,
            TopMenu::Service,
            TopMenu::Help,
        ] {
            let is_open = open == Some(menu);
            let trigger =
                gpui_kit_theme::menu::popup_menu_trigger(("menu", menu.index()), menu.title())
                    .control_size()
                    .text_body()
                    .disabled(
                        self.modal_open()
                            || window.has_active_dialog(cx)
                            || self.job.as_ref().is_some_and(|job| !job.hidden),
                    )
                    .open(is_open)
                    // Открытие/закрытие — на нажатие, как в китовом `AppMenuBar`.
                    // На `on_click` клик по уже открытому заголовку сначала уходил
                    // в «клик вне попапа» (попап закрывался), а затем снова
                    // открывал его: меню не пряталось.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _event, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            this.toggle_menu(menu, window, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        // Нажатие уже обработано выше; клавиатурный клик
                        // (женевский аналог нажатия) — тоже.
                        if matches!(event, ClickEvent::Mouse(_)) {
                            return;
                        }
                        this.toggle_menu(menu, window, cx);
                    }));

            let mut item = div()
                .id(("menu-item", menu.index()))
                .relative()
                .child(trigger)
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    if *hovered {
                        this.menu_hovered(menu, window, cx);
                    }
                }));

            if is_open && let Some(popup) = popup.clone() {
                let popup = popup.into_any_element();
                item = item.child(deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(div().size_full().occlude().top_1().child(popup)),
                ));
            }

            items.push(item.into_any_element());
        }
        gpui_kit_theme::menu::popup_menu_bar(items)
    }
}
impl MainWindow {
    fn title_theme_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.theme_pref.normalize();
        let view = cx.entity();
        let button =
            gpui_kit_theme::controls::caption_icon_button("title-theme", selected.icon_name())
                .tooltip(format!("Тема: {}", selected.label()))
                .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, window, _cx| {
                    for &(preference, title) in ThemePreference::options() {
                        let view = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(title)
                                .checked(selected == preference)
                                .on_click(window.listener_for(
                                    &view,
                                    move |this, _, window, cx| {
                                        this.theme_pref = preference;
                                        this.notice = theme::apply(preference, Some(window), cx)
                                            .or_else(|| {
                                                Some(format!("Тема: {}", preference.label()))
                                            });
                                        cx.notify();
                                    },
                                )),
                        );
                    }
                    menu
                });
        button.into_any_element()
    }
}

// ── ui_widgets ──

/// Единый размер для всех интерактивных элементов.
///
/// Трейт намеренно висит на `Sizable`, а не на конкретных типах: кнопка, поле,
/// галочка, радио, число и выпадающий список получают один класс размера
/// (`theme::CONTROL_SIZE`) и, значит, одну высоту и один кегль. Не зови
/// `xsmall()/medium()` на месте — это и есть рассинхрон, который мы убираем.
pub(crate) trait ControlSized: Sizable + Sized {
    fn control_size(self) -> Self {
        self.with_size(theme::CONTROL_SIZE)
    }
}

impl<T: Sizable> ControlSized for T {}

/// Поле ввода в едином размере. Высота, отступы и рамка — из семейной шкалы;
/// кегль остаётся нашим единственным.
/// `focus_bordered(false)` оставляем по умолчанию: в диалогах рамку рисует
/// контейнер, иначе кит кладёт поверх вторую.
pub(crate) fn control_input(_cx: &App, state: &Entity<InputState>) -> Input {
    Input::new(state)
        .control_size()
        .text_body()
        .focus_bordered(false)
}

/// Form input with the family's surface, border and focus ring.
pub(crate) fn framed_input(
    cx: &App,
    window: &Window,
    state: &Entity<InputState>,
    disabled: bool,
) -> Div {
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    gpui_kit_theme::controls::field_frame(
        &gpui_kit_theme::active_palette(cx),
        focused,
        false,
        gpui_kit_theme::controls::frameless_input(state).disabled(disabled),
    )
}

/// Единственная кнопка диалогов: один вариант, один размер, один кегль.
///
/// Через неё идут подтверждение, отмена, «…», крестик и погашенные «✕/Y».
/// Не добавляй отдельной кнопке диалога `.primary()`, `.ghost()` или свои
/// `px_*`/`py_*`: рядом это сразу видно. Панель меню и тулбар — отдельное
/// исключение: они остаются плоскими, как в 7-Zip FM.
pub(crate) fn ui_button(_cx: &App, id: impl Into<ElementId> + 'static) -> Button {
    // Семейная кнопка диалога: компактный размер, один кегль и тонкая рамка
    // вместо платформенного варианта.
    gpui_kit_theme::controls::text_button(id, "")
}

/// Значки файловой панели — те же семейные роли, что в Total Navigator.
pub(crate) fn entry_icon(
    system_icon: Option<EntryIcon>,
    is_dir: bool,
    _is_archive: bool,
    size: f32,
    c: &Colors,
) -> AnyElement {
    // Folder glyphs share the family's shape and palette; file-type icons
    // supplied by the OS remain useful and are not a second UI palette.
    if !is_dir && let Some(icon) = system_icon {
        let image = match icon {
            EntryIcon::Image(image) => img(image),
            EntryIcon::File(path) => img(path),
        };
        return image.w(px(size)).h(px(size)).flex_none().into_any_element();
    }
    let (icon, color) = if is_dir {
        (
            IconName::Folder,
            gpui_kit_theme::roles::folder_icon(&c.palette),
        )
    } else {
        (IconName::File, gpui_kit_theme::roles::file_icon(&c.palette))
    };
    Icon::new(icon)
        .size(px(size))
        .text_color(color)
        .into_any_element()
}

pub(crate) fn dialog_button(
    cx: &App,
    id: impl Into<ElementId> + 'static,
    label: impl Into<SharedString> + 'static,
) -> Button {
    let _ = cx;
    gpui_kit_theme::controls::dialog_button(id, label)
}

/// Крестик закрытия: одна кнопка на все диалоги и дерево папок.
pub(crate) fn close_button(cx: &App, id: &'static str) -> Button {
    let _ = cx;
    gpui_kit_theme::controls::compact_icon_button(id, IconName::Close)
        .ghost()
        .accessibility_label("Закрыть")
        .tooltip("Закрыть (Esc)")
}

/// Семейный модальный слой с отдельным идентификатором для каждого вызова.
#[track_caller]
pub(crate) fn dialog_layer(c: &Colors, card: impl IntoElement) -> impl IntoElement {
    let location = std::panic::Location::caller();
    gpui_kit_theme::dialog::shell_layer(
        SharedString::from(format!("dialog-{}-{}", location.file(), location.line())),
        c.overlay(),
        true,
        false,
        card,
    )
}

/// Общий семейный каркас, состояние и действия остаются в приложении.
#[track_caller]
pub(crate) fn dialog_card(
    width: f32,
    title: impl Into<SharedString>,
    close: impl IntoElement,
    body: impl IntoElement,
    footer: impl IntoElement,
    c: &Colors,
    scroll: &ScrollHandle,
) -> impl IntoElement {
    let location = std::panic::Location::caller();
    let body_id = SharedString::from(format!(
        "dialog-body-{}-{}",
        location.file(),
        location.line()
    ));
    let header = gpui_kit_theme::dialog::header(
        &c.palette,
        c.window_active,
        title,
        Some(close.into_any_element()),
    );
    gpui_kit_theme::dialog::card(&c.palette, px(width), header)
        .child(gpui_kit_theme::dialog::body(body_id, scroll, body))
        .child(footer)
}

impl MainWindow {
    /// Строка диалога: подпись слева, элемент справа.
    pub(crate) fn dialog_row(
        &self,
        label: &'static str,
        field: impl IntoElement,
    ) -> impl IntoElement {
        h_flex()
            .items_center()
            .gap_2()
            .child(div().w(px(DIALOG_LABEL_W)).text_body().child(label))
            .child(div().flex_1().child(field))
    }

    /// Пункт, который на этой платформе сделать нельзя: «Y» вместо «✕».
    ///
    /// Разница важна: «✕» — сделаем, «Y» — не сделаем в принципе (нужен COM,
    /// `unsafe` или файл, которого мы не поставляем).
    pub(crate) fn impossible_row(label: &'static str, c: &Colors) -> impl IntoElement {
        Self::marked_row("Y", label, c)
    }

    pub(crate) fn marked_row(
        marker: &'static str,
        label: &'static str,
        c: &Colors,
    ) -> impl IntoElement {
        h_flex()
            .items_center()
            .gap_2()
            // Вторичная строка: один семейный шаг приглушения.
            .opacity(gpui_kit_theme::OPACITY_DIM)
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .text_body()
                    .text_color(c.muted)
                    .child(marker),
            )
            .child(div().text_body().child(label))
    }

    /// Погашенная кнопка нереализованного действия.
    pub(crate) fn soon_button(cx: &App, label: &'static str) -> impl IntoElement {
        Self::marked_button(cx, label)
    }

    /// Погашенная кнопка невозможного действия («Y» в подписи).
    pub(crate) fn impossible_button(cx: &App, label: &'static str) -> impl IntoElement {
        Self::marked_button(cx, label)
    }

    pub(crate) fn marked_button(cx: &App, label: &'static str) -> impl IntoElement {
        // Та же кнопка, что и живая, только disabled: высота, отступы, кегль и
        // вариант те же. Раньше это был свой div с другими метриками.
        ui_button(cx, label).label(label).disabled(true)
    }

    /// Крестик в заголовке диалога.
    pub(crate) fn dialog_close(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        close_button(cx, id).on_click(cx.listener(|this, _event, window, cx| {
            this.close_modal();
            this.folder_picker = None;
            window.focus(&this.focus, cx);
            cx.notify();
        }))
    }
}

/// Политика совпадений — одна таблица для извлечения и переноса.
///
/// Раньше одинаковый цикл с «Заменить/Пропустить/Переименовать» был скопирован
/// в два диалога; теперь подписи и порядок задаются здесь.
pub(crate) const OVERWRITE_MODES: [(Overwrite, &str); 3] = [
    (Overwrite::All, "Заменить"),
    (Overwrite::Skip, "Пропустить"),
    (Overwrite::Rename, "Переименовать"),
];

/// «Пути к файлам» в диалоге извлечения: `7z x` или `7z e`.
pub(crate) const PATH_MODES: [&str; 2] = ["Полные пути", "Без путей"];
pub(crate) const PATH_FLAT: &str = "Без путей";

pub(crate) fn overwrite_index(value: Overwrite) -> usize {
    OVERWRITE_MODES
        .iter()
        .position(|(mode, _)| *mode == value)
        .unwrap_or(0)
}

// ?? menu ??
// ?????? ???????? ????: ??????, ???????, ??????? ??????? ? ????????.
/// Верхние меню — как в 7-Zip FM и в макете.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopMenu {
    File,
    Edit,
    View,
    Favorites,
    Service,
    Help,
}

impl TopMenu {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::File => "Файл",
            Self::Edit => "Правка",
            Self::View => "Вид",
            Self::Favorites => "Избранное",
            Self::Service => "Сервис",
            Self::Help => "Справка",
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::File => 0,
            Self::Edit => 1,
            Self::View => 2,
            Self::Favorites => 3,
            Self::Service => 4,
            Self::Help => 5,
        }
    }
}

/// Что делает пункт меню. `None` в описании пункта означает «пока не работает».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuAction {
    Quit,
    Open,
    ExtractArchive,
    /// «Распаковать здесь»: без диалога, рядом с архивом.
    ExtractHere,
    /// «Распаковать в "имя"»: подпапка с именем архива, без диалога.
    ExtractTo,
    CreateArchive,
    SelectAll,
    ClearSelection,
    InvertSelection,
    SelectMask,
    DeselectMask,
    SelectByType,
    DeselectByType,
    Refresh,
    GoUp,
    GoRoot,
    SortName,
    SortType,
    SortSize,
    SortModified,
    ViewLargeIcons,
    ViewSmallIcons,
    ViewList,
    ViewDetails,
    TwoPanels,
    OpenExternal,
    ViewFile,
    EditFile,
    Properties,
    Rename,
    Delete,
    CopyTo,
    MoveTo,
    CreateFolder,
    CreateFile,
    TestArchive,
    Benchmark,
    Theme(ThemePreference),
    Font(FontScale),
    Hash(HashAlgorithm),
    About,
}

/// Пункт меню: подпись, горячая клавиша (справа, как в 7-Zip), действие и,
/// если это подменю, его содержимое.
///
/// Пункт без действия — ещё не реализованный: в меню он стоит с «✕» в колонке
/// маркера и погашен, чтобы было видно, что это не поломка, а неготовое.
pub(crate) struct MenuEntry {
    pub(crate) label: &'static str,
    pub(crate) shortcut: &'static str,
    pub(crate) action: Option<MenuAction>,
    pub(crate) children: &'static [MenuEntry],
    pub(crate) separator: bool,
}

pub(crate) const fn item(
    label: &'static str,
    shortcut: &'static str,
    action: MenuAction,
) -> MenuEntry {
    MenuEntry {
        label,
        shortcut,
        action: Some(action),
        children: &[],
        separator: false,
    }
}

pub(crate) const fn soon(label: &'static str, shortcut: &'static str) -> MenuEntry {
    MenuEntry {
        label,
        shortcut,
        action: None,
        children: &[],
        separator: false,
    }
}

/// Подменю: пункт раскрывается в свой попап (например, «Файл → CRC»).
pub(crate) const fn submenu(label: &'static str, children: &'static [MenuEntry]) -> MenuEntry {
    MenuEntry {
        label,
        shortcut: "",
        action: None,
        children,
        separator: false,
    }
}

const SEPARATOR: MenuEntry = MenuEntry {
    label: "",
    shortcut: "",
    action: None,
    children: &[],
    separator: true,
};

// Массивы держим константами: `&[item(..)]` — временный массив, его нельзя вернуть
// как `&'static`.
//
// Состав меню взят из макета (полный набор 7-Zip FM). Работает пока немного,
// но список не выкидываем: видно, что впереди, и не надо переделывать раскладку.

/// CRC — подменю «Файл → CRC», состав как в 7-Zip FM.
const CRC_SUBMENU: [MenuEntry; 11] = [
    item("CRC-32", "", MenuAction::Hash(HashAlgorithm::Crc32)),
    item("CRC-64", "", MenuAction::Hash(HashAlgorithm::Crc64)),
    item("XXH64", "", MenuAction::Hash(HashAlgorithm::Xxh64)),
    item("MD5", "", MenuAction::Hash(HashAlgorithm::Md5)),
    item("SHA-1", "", MenuAction::Hash(HashAlgorithm::Sha1)),
    item("SHA-256", "", MenuAction::Hash(HashAlgorithm::Sha256)),
    item("SHA-384", "", MenuAction::Hash(HashAlgorithm::Sha384)),
    item("SHA-512", "", MenuAction::Hash(HashAlgorithm::Sha512)),
    item("SHA3-256", "", MenuAction::Hash(HashAlgorithm::Sha3_256)),
    item("BLAKE2sp", "", MenuAction::Hash(HashAlgorithm::Blake2sp)),
    item("*", "", MenuAction::Hash(HashAlgorithm::All)),
];

const FILE_MENU: [MenuEntry; 27] = [
    item("Открыть", "Enter", MenuAction::Open),
    soon("Открыть внутри", "Ctrl+PgDn"),
    soon("Открыть внутри *", ""),
    soon("Открыть внутри #", ""),
    item("Открыть снаружи", "Shift+Enter", MenuAction::OpenExternal),
    item("Просмотр", "F3", MenuAction::ViewFile),
    item("Редактировать", "F4", MenuAction::EditFile),
    SEPARATOR,
    item("Переименовать", "F2", MenuAction::Rename),
    item("Копировать в...", "F5", MenuAction::CopyTo),
    item("Переместить в...", "F6", MenuAction::MoveTo),
    item("Удалить", "Del", MenuAction::Delete),
    SEPARATOR,
    soon("Разбить файл...", ""),
    soon("Объединить файлы...", ""),
    SEPARATOR,
    item("Свойства", "Alt+Enter", MenuAction::Properties),
    soon("Комментарий...", "Ctrl+Z"),
    submenu("CRC", &CRC_SUBMENU),
    SEPARATOR,
    item("Создать Папку", "F7", MenuAction::CreateFolder),
    item("Создать Файл", "Ctrl+N", MenuAction::CreateFile),
    SEPARATOR,
    soon("Ссылка", ""),
    soon("Альтернативные Потоки", ""),
    SEPARATOR,
    item("Выход", "Alt+F4", MenuAction::Quit),
];

/// Подменю «7-Zip» в контекстном меню: открытие, распаковка, проверка,
/// добавление к архиву и CRC — как в 7-Zip File Manager.
pub(crate) const ZIP_SUBMENU: [MenuEntry; 8] = [
    item("Открыть", "Enter", MenuAction::Open),
    item("Распаковать...", "", MenuAction::ExtractArchive),
    item("Распаковать здесь", "", MenuAction::ExtractHere),
    item("Распаковать в ...", "", MenuAction::ExtractTo),
    item("Тестировать", "", MenuAction::TestArchive),
    item("Добавить к архиву...", "", MenuAction::CreateArchive),
    SEPARATOR,
    submenu("CRC SHA", &CRC_SUBMENU),
];

/// Контекстное меню списка (ПКМ). Сверху — подменю «7-Zip», ниже — пункты
/// меню «Файл», как в 7-Zip FM.
pub(crate) const CONTEXT_FILE_MENU: [MenuEntry; 19] = [
    submenu("7-Zip", &ZIP_SUBMENU),
    SEPARATOR,
    item("Открыть снаружи", "Shift+Enter", MenuAction::OpenExternal),
    item("Просмотр", "F3", MenuAction::ViewFile),
    item("Редактировать", "F4", MenuAction::EditFile),
    SEPARATOR,
    item("Переименовать", "F2", MenuAction::Rename),
    item("Копировать в...", "F5", MenuAction::CopyTo),
    item("Переместить в...", "F6", MenuAction::MoveTo),
    item("Удалить", "Del", MenuAction::Delete),
    SEPARATOR,
    item("Свойства", "Alt+Enter", MenuAction::Properties),
    soon("Комментарий...", "Ctrl+Z"),
    SEPARATOR,
    item("Создать Папку", "F7", MenuAction::CreateFolder),
    item("Создать Файл", "Ctrl+N", MenuAction::CreateFile),
    SEPARATOR,
    soon("Ссылка", ""),
    soon("Альтернативные Потоки", ""),
];

const EDIT_MENU: [MenuEntry; 8] = [
    item("Выделить все", "Shift+[Grey +]", MenuAction::SelectAll),
    item(
        "Убрать выделение",
        "Shift+[Grey -]",
        MenuAction::ClearSelection,
    ),
    item("Обратить выделение", "Grey *", MenuAction::InvertSelection),
    item("Выделить...", "Grey +", MenuAction::SelectMask),
    item("Убрать выделение...", "Grey -", MenuAction::DeselectMask),
    SEPARATOR,
    item("Выделить по типу", "Alt+[Grey+]", MenuAction::SelectByType),
    item(
        "Убрать выделение по типу",
        "Alt+[Grey -]",
        MenuAction::DeselectByType,
    ),
];

/// «Панели инструментов»: состав как в 7-Zip FM.
const TOOLBAR_SUBMENU: [MenuEntry; 5] = [
    soon("Панель архива", ""),
    soon("Стандартная панель", ""),
    SEPARATOR,
    soon("Большие кнопки", ""),
    soon("Показывать подписи кнопок", ""),
];

/// Подменю берётся из реестра семейных тем и строится один раз.
fn theme_submenu() -> &'static [MenuEntry] {
    static THEMES: std::sync::OnceLock<Vec<MenuEntry>> = std::sync::OnceLock::new();
    THEMES
        .get_or_init(|| {
            ThemePreference::options()
                .iter()
                .map(|&(preference, title)| item(title, "", MenuAction::Theme(preference)))
                .collect()
        })
        .as_slice()
}

/// «Вид → Шрифт»: один кегль на всё окно. «Системный» стоит первым и по
/// умолчанию — его задаёт ОС через общий `gpui-kit-theme`; малый/средний/
/// большой остаются явным ручным переопределением.
const FONT_SUBMENU: [MenuEntry; 4] = [
    item("Системный", "", MenuAction::Font(FontScale::System)),
    item("Малый", "", MenuAction::Font(FontScale::Small)),
    item("Средний", "", MenuAction::Font(FontScale::Medium)),
    item("Большой", "", MenuAction::Font(FontScale::Large)),
];

fn view_menu() -> &'static [MenuEntry] {
    static VIEW_MENU: std::sync::OnceLock<Vec<MenuEntry>> = std::sync::OnceLock::new();
    VIEW_MENU
        .get_or_init(|| {
            vec![
                item("Крупные значки", "Ctrl+1", MenuAction::ViewLargeIcons),
                item("Мелкие значки", "Ctrl+2", MenuAction::ViewSmallIcons),
                item("Список", "Ctrl+3", MenuAction::ViewList),
                item("Таблица", "Ctrl+4", MenuAction::ViewDetails),
                SEPARATOR,
                item("Имя", "Ctrl+F3", MenuAction::SortName),
                item("Тип", "Ctrl+F4", MenuAction::SortType),
                item("Изменён", "Ctrl+F5", MenuAction::SortModified),
                item("Размер", "Ctrl+F6", MenuAction::SortSize),
                soon("Без сортировки", "Ctrl+F7"),
                SEPARATOR,
                soon("Плоский режим", ""),
                item("2 Панели", "F9", MenuAction::TwoPanels),
                submenu("Панели инструментов", &TOOLBAR_SUBMENU),
                item("Открыть корневую папку", "\\", MenuAction::GoRoot),
                item(
                    "Переход на один уровень вверх",
                    "Backspace",
                    MenuAction::GoUp,
                ),
                soon("История папок...", "Alt+F12"),
                item("Обновить", "Ctrl+R", MenuAction::Refresh),
                SEPARATOR,
                soon("Автообновление", ""),
                SEPARATOR,
                submenu("Тема", theme_submenu()),
                submenu("Шрифт", &FONT_SUBMENU),
            ]
        })
        .as_slice()
}

/// «Избранное → Добавить папку в избранное как»: ячейки 0..9.
const FAVORITES_ADD_SUBMENU: [MenuEntry; 10] = [
    soon("&0", ""),
    soon("&1", ""),
    soon("&2", ""),
    soon("&3", ""),
    soon("&4", ""),
    soon("&5", ""),
    soon("&6", ""),
    soon("&7", ""),
    soon("&8", ""),
    soon("&9", ""),
];

/// Избранное целиком как в 7-Zip FM: добавление в подменю, сохранённые пути — в корне.
const FAVORITES_MENU: [MenuEntry; 12] = [
    submenu("Добавить папку в избранное как", &FAVORITES_ADD_SUBMENU),
    SEPARATOR,
    soon("-", "Alt+0"),
    soon("-", "Alt+1"),
    soon("-", "Alt+2"),
    soon("-", "Alt+3"),
    soon("-", "Alt+4"),
    soon("-", "Alt+5"),
    soon("-", "Alt+6"),
    soon("-", "Alt+7"),
    soon("-", "Alt+8"),
    soon("-", "Alt+9"),
];

const SERVICE_MENU: [MenuEntry; 5] = [
    soon("Настройки...", ""),
    SEPARATOR,
    item("Тестирование производительности", "", MenuAction::Benchmark),
    SEPARATOR,
    soon("Удалить временные файлы...", ""),
];

const HELP_MENU: [MenuEntry; 3] = [
    soon("Оглавление...", "F1"),
    SEPARATOR,
    item("О программе...", "", MenuAction::About),
];

/// Снимок состояния окна на момент построения попапа.
///
/// Попап живёт в слое кита и нашего состояния не видит, поэтому всё, что ему
/// нужно знать, передаётся значением.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MenuState {
    pub(crate) can_work_with_archive: bool,
    pub(crate) sort_key: SortKey,
    pub(crate) view: ViewMode,
    /// Показана ли вторая панель — галочка у пункта «2 Панели».
    pub(crate) two_panel: bool,
    /// Выбранная тема — галочка в «Вид → Тема».
    pub(crate) theme: ThemePreference,
    /// Выбранный кегль — галочка в «Вид → Шрифт».
    pub(crate) font: FontScale,
    /// Есть выделение — от него зависят «Переименовать» и «Удалить».
    pub(crate) has_selection: bool,
    /// Мы внутри архива: операции с файлами диска недоступны.
    pub(crate) in_archive: bool,
    /// Идёт фоновая операция: файлы не трогаем.
    pub(crate) busy: bool,
}

pub(crate) fn menu_action_enabled(action: MenuAction, state: MenuState) -> bool {
    let file_action = !state.in_archive && !state.busy;
    match action {
        MenuAction::TestArchive
        | MenuAction::ExtractArchive
        | MenuAction::ExtractHere
        | MenuAction::ExtractTo => state.can_work_with_archive,
        // Бенчмарк не зависит от архива, но не мешаем идущей файловой операции.
        MenuAction::Benchmark => !state.busy,
        MenuAction::Rename | MenuAction::Delete => file_action && state.has_selection,
        MenuAction::CopyTo | MenuAction::MoveTo => file_action && state.has_selection,
        // Просмотр и открытие снаружи работают и внутри архива (извлечение
        // во временную папку) — прятать готовое нельзя.
        MenuAction::OpenExternal | MenuAction::ViewFile => state.has_selection,
        MenuAction::EditFile | MenuAction::Properties => !state.in_archive && state.has_selection,
        MenuAction::CreateFolder | MenuAction::CreateFile | MenuAction::CreateArchive => {
            file_action
        }
        // Курсор на файле тоже считается: без выделения 7-Zip берёт текущий.
        MenuAction::Hash(_) => file_action,
        _ => true,
    }
}

/// Галочка в меню: какая сортировка или вид сейчас выбраны.
pub(crate) fn menu_action_checked(action: MenuAction, state: MenuState) -> bool {
    match action {
        MenuAction::SortName => state.sort_key == SortKey::Name,
        MenuAction::SortType => state.sort_key == SortKey::Type,
        MenuAction::SortSize => state.sort_key == SortKey::Size,
        MenuAction::SortModified => state.sort_key == SortKey::Modified,
        MenuAction::ViewLargeIcons => state.view == ViewMode::LargeIcons,
        MenuAction::ViewSmallIcons => state.view == ViewMode::SmallIcons,
        MenuAction::ViewList => state.view == ViewMode::List,
        MenuAction::ViewDetails => state.view == ViewMode::Details,
        MenuAction::TwoPanels => state.two_panel,
        MenuAction::Theme(preference) => state.theme == preference,
        MenuAction::Font(scale) => state.font == scale,
        _ => false,
    }
}

pub(crate) fn menu_entries(menu: TopMenu) -> &'static [MenuEntry] {
    match menu {
        TopMenu::File => &FILE_MENU,
        TopMenu::Edit => &EDIT_MENU,
        TopMenu::View => view_menu(),
        TopMenu::Favorites => &FAVORITES_MENU,
        TopMenu::Service => &SERVICE_MENU,
        TopMenu::Help => &HELP_MENU,
    }
}

impl MainWindow {
    /// Доступна ли кнопка в текущем состоянии окна.
    ///
    /// Погашенная кнопка честнее молчащего клика: пока открыт каталог, извлекать
    /// и проверять нечего, а пока открыт архив — нечего архивировать.
    pub(crate) fn tool_enabled(&self, action: ToolAction) -> bool {
        let panel = self.active();
        match action {
            ToolAction::Add => !panel.is_archive,
            ToolAction::Extract | ToolAction::Test => self.action_archive().is_some(),
            ToolAction::Delete => !panel.is_archive && !panel.selection.is_empty(),
            ToolAction::Copy | ToolAction::Move => !panel.is_archive && !panel.selection.is_empty(),
            // У операции без своей кнопки (хеширование) отмена — в окне прогресса.
            ToolAction::None => false,
            // Свойства рисует оболочка Windows: до файлов внутри архива она
            // не достаёт, поэтому там кнопка гаснет.
            ToolAction::Info => !panel.is_archive && !panel.selection.is_empty(),
        }
    }

    /// Архив, с которым работают «Извлечь» и «Проверить».
    ///
    /// Внутри архива это он сам. В каталоге — выделенный файл, если он похож
    /// на архив: открывать его двойным щелчком ради проверки не нужно.
    /// Несколько архивов сразу пока не поддерживаем: это отдельный сценарий
    /// с пачкой результатов, и угадывать, какой из них главный, нельзя.
    pub(crate) fn action_archive(&self) -> Option<PathBuf> {
        let panel = self.active();
        if panel.is_archive {
            return Some(panel.path.clone());
        }

        let mut archives = panel
            .selection
            .iter()
            .filter_map(|index| panel.entries.get(*index))
            .filter(|entry| !entry.is_dir && is_archive_name(&entry.name))
            .map(|entry| entry.path_in(&panel.path));

        let archive = archives.next()?;
        archives.next().is_none().then_some(archive)
    }

    /// Что доступно из верхнего меню прямо сейчас.
    pub(crate) fn menu_state(&self) -> MenuState {
        let panel = self.active();
        MenuState {
            can_work_with_archive: self.job.is_none() && self.action_archive().is_some(),
            sort_key: panel.sort_key,
            view: panel.view_mode,
            two_panel: self.two_panel,
            theme: self.theme_pref,
            font: self.font_scale,
            has_selection: !panel.selection.is_empty(),
            in_archive: panel.is_archive,
            busy: self.job.is_some(),
        }
    }

    /// Контекстное меню для строки списка.
    ///
    /// Внутри архива набор другой: «Добавить к архиву» и правка файла там
    /// неприменимы. Пока это одно меню на все случаи — как в HEAD-версии
    /// `menu.rs`; различия по состоянию добавляются, когда появится нужный
    /// набор пунктов.
    pub(crate) fn context_menu(&self, _state: &MenuState) -> &'static [MenuEntry] {
        &CONTEXT_FILE_MENU
    }

    /// Нажатие кнопки тулбара. Кнопка идущей операции работает как «Отмена».
    pub(crate) fn run_tool_action(
        &mut self,
        action: ToolAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .job
            .as_ref()
            .is_some_and(|job| job.kind.tool_action() == action)
        {
            self.cancel_job();
            return;
        }

        match action {
            ToolAction::Add => self.open_create_dialog(window, cx),
            ToolAction::Extract => self.open_extract_dialog(window, cx),
            ToolAction::Test => self.test_current(window, cx),
            ToolAction::Delete => self.confirm_delete(window, cx),
            ToolAction::Copy => self.open_transfer(TransferKind::Copy, window, cx),
            ToolAction::Move => self.open_transfer(TransferKind::Move, window, cx),
            ToolAction::Info => self.open_entry_with(ShellVerb::Properties, window, cx),
            ToolAction::None => {}
        }
    }

    pub(crate) fn run_action(
        &mut self,
        action: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            MenuAction::Quit => {
                cx.quit();
                return;
            }
            MenuAction::Open => {
                self.open_selected(window, cx);
                self.sync_title(window);
            }
            MenuAction::ExtractArchive => self.open_extract_dialog(window, cx),
            MenuAction::ExtractHere => {
                self.extract_without_dialog(false, cx);
                self.sync_title(window);
            }
            MenuAction::ExtractTo => {
                self.extract_without_dialog(true, cx);
                self.sync_title(window);
            }
            MenuAction::CreateArchive => self.open_create_dialog(window, cx),
            MenuAction::SelectAll => {
                let panel = self.active_mut();
                panel.selection = Arc::new((0..panel.entries.len()).collect());
                panel.active = panel.entries.len().checked_sub(1);
                panel.anchor = Some(0);
            }
            MenuAction::ClearSelection => self.active_mut().clear_selection(),
            MenuAction::InvertSelection => {
                let panel = self.active_mut();
                let count = panel.entries.len();
                panel.selection = Arc::new(
                    (0..count)
                        .filter(|index| !panel.selection.contains(index))
                        .collect(),
                );
            }
            MenuAction::SelectMask => self.open_select_mask(false, window, cx),
            MenuAction::DeselectMask => self.open_select_mask(true, window, cx),
            MenuAction::SelectByType => self.select_same_type(false),
            MenuAction::DeselectByType => self.select_same_type(true),
            MenuAction::Refresh => {
                let index = self.active_panel;
                self.reload_panel(index, cx, move |this, _| {
                    this.notice = Some(format!("Обновлено за {} мс", this.panels[index].load_ms));
                });
            }
            MenuAction::GoUp => {
                self.go_up(self.active_panel, window, cx);
                self.sync_title(window);
            }
            MenuAction::GoRoot => {
                let index = self.active_panel;
                self.go_root(index, window, cx);
                self.sync_title(window);
            }
            MenuAction::SortName => self.sort_by(SortKey::Name),
            MenuAction::SortType => self.sort_by(SortKey::Type),
            MenuAction::SortSize => self.sort_by(SortKey::Size),
            MenuAction::SortModified => self.sort_by(SortKey::Modified),
            MenuAction::ViewLargeIcons => self.active_mut().set_view(ViewMode::LargeIcons),
            MenuAction::ViewSmallIcons => self.active_mut().set_view(ViewMode::SmallIcons),
            MenuAction::ViewList => self.active_mut().set_view(ViewMode::List),
            MenuAction::ViewDetails => self.active_mut().set_view(ViewMode::Details),
            MenuAction::TwoPanels => {
                self.toggle_two_panels(cx);
                self.sync_title(window);
            }
            MenuAction::OpenExternal => self.open_entry_with(ShellVerb::Open, window, cx),
            MenuAction::ViewFile => self.open_entry_with(ShellVerb::Open, window, cx),
            MenuAction::EditFile => self.open_entry_with(ShellVerb::Edit, window, cx),
            MenuAction::Properties => self.open_entry_with(ShellVerb::Properties, window, cx),
            MenuAction::Hash(algorithm) => self.start_hash(algorithm, cx),
            MenuAction::Rename => self.open_rename(window, cx),
            MenuAction::Delete => self.confirm_delete(window, cx),
            MenuAction::CopyTo => self.open_transfer(TransferKind::Copy, window, cx),
            MenuAction::MoveTo => self.open_transfer(TransferKind::Move, window, cx),
            MenuAction::CreateFolder => self.open_prompt(PromptAction::CreateFolder, window, cx),
            MenuAction::CreateFile => self.open_prompt(PromptAction::CreateFile, window, cx),
            MenuAction::TestArchive => self.test_current(window, cx),
            MenuAction::Benchmark => self.open_bench(cx),
            MenuAction::Theme(preference) => {
                self.theme_pref = preference;
                // Если тему не удалось применить, причина важнее подписи:
                // иначе человек видит «Тема: …», а на экране старая палитра.
                self.notice = theme::apply(preference, Some(window), cx)
                    .or_else(|| Some(format!("Тема: {}", preference.label())));
            }
            MenuAction::Font(scale) => {
                self.font_scale = scale;
                theme::set_font_scale(scale);
                // Кегль живёт в теме, поэтому после смены масштаба её надо
                // применить заново — иначе Root оставит старый rem.
                self.notice = theme::apply(self.theme_pref, Some(window), cx)
                    .or_else(|| Some(format!("Шрифт: {}", scale.label())));
            }
            MenuAction::About => self.modal = Some(Modal::About),
        }
        cx.notify();
    }

    /// Сортировка из меню: выбранная колонка, всегда по возрастанию.
    pub(crate) fn sort_by(&mut self, key: SortKey) {
        self.active_mut().set_sort(key, true);
    }
}

#[cfg(test)]
mod tests_menu {
    // Не `super::*`: он тянет макрос `test` из prelude кита, и `#[test]`
    // уходит в рекурсию. Импортируем только нужные имена.
    use super::{MenuAction, MenuState, menu_action_checked, view_menu};
    use crate::prelude::{FontScale, SortKey, ThemePreference, ViewMode};

    fn state() -> MenuState {
        MenuState {
            can_work_with_archive: false,
            sort_key: SortKey::Name,
            view: ViewMode::Details,
            two_panel: false,
            theme: ThemePreference::System,
            font: FontScale::System,
            has_selection: false,
            in_archive: false,
            busy: false,
        }
    }

    #[test]
    fn view_menu_has_all_theme_choices() {
        let theme = view_menu()
            .iter()
            .find(|entry| entry.label == "Тема")
            .expect("Вид → Тема");
        let options = ThemePreference::options();
        assert_eq!(theme.children.len(), options.len());
        for (entry, &(preference, title)) in theme.children.iter().zip(options) {
            assert_eq!(entry.label, title);
            assert_eq!(entry.action, Some(MenuAction::Theme(preference)));
        }
    }

    #[test]
    fn view_menu_has_font_sizes() {
        let font = view_menu()
            .iter()
            .find(|entry| entry.label == "Шрифт")
            .expect("Вид → Шрифт");
        assert_eq!(font.children.len(), 4);
        assert_eq!(
            font.children[0].action,
            Some(MenuAction::Font(FontScale::System))
        );
        assert_eq!(
            font.children[1].action,
            Some(MenuAction::Font(FontScale::Small))
        );
        assert!(menu_action_checked(
            MenuAction::Font(FontScale::System),
            state()
        ));
        assert!(!menu_action_checked(
            MenuAction::Font(FontScale::Large),
            state()
        ));
    }

    #[test]
    fn theme_choice_is_marked_on_the_chosen_item_only() {
        let state = state();
        assert!(menu_action_checked(
            MenuAction::Theme(ThemePreference::System),
            state
        ));
        assert!(!menu_action_checked(
            MenuAction::Theme(ThemePreference::Dark),
            state
        ));
    }
}
