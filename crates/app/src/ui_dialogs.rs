use crate::biz::dialogs::Modal;
use crate::biz::job::JobKind;
use crate::biz::ops::{PickerTarget, ShellVerb, shell_open};
use crate::theme;
use crate::theme::{Colors, DIALOG_LABEL_W, format_clock, human};
use crate::ui::{ModalParts, OVERWRITE_MODES, dialog_button, framed_input, overwrite_index};
use crate::window::MainWindow;
use crate::{
    ActiveTheme, AnyElement, BenchReport, BenchValue, ClipboardItem, Context, Disableable,
    Duration, FluentBuilder, Icon, IconName, InteractiveElement, IntoElement, KeyDownEvent,
    ListItem, ParentElement, Path, StatefulInteractiveElement, Styled, WeakEntity, Window, div,
    group_digits, h_flex, human_size, px, tree, uniform_list, v_flex,
};
use gpui_kit_theme::TextToken;

impl MainWindow {
    pub(crate) fn notice_parts(
        &self,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let copy = text.to_string();
        let body = div()
            .id("notice-text")
            .max_h(px(360.))
            .overflow_y_scroll()
            .whitespace_normal()
            .child(text.to_string());
        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(
                dialog_button("notice-copy", "Копировать").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                }),
            )
            .child(
                dialog_button("notice-close", "Закрыть").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.close_modal();
                        window.focus(&this.shell.focus, cx);
                        cx.notify();
                    },
                )),
            );
        Some(ModalParts {
            title: "Результат операции".into(),
            width: 640.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }

    pub(crate) fn extract_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(Modal::Extract(dialog)) = &self.state.modal else {
            return None;
        };
        let bindings = self
            .shell
            .extract_bindings
            .as_ref()
            .expect("open extract dialog has its bindings");

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let subfolder = dialog.subfolder;
        let show_password = dialog.show_password;
        let title = "Распаковать";

        let body = v_flex()
            .gap_2()
            .child(div().text_body().child("Распаковать в:"))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).child(framed_input(
                        cx,
                        window,
                        &bindings.destination,
                        false,
                    )))
                    .child(
                        gpui_kit_theme::button::compact_button("extract-pick", "…").on_click(
                            cx.listener(|this, _event, window, cx| {
                                this.open_picker(PickerTarget::Extract, window, cx);
                                cx.notify();
                            }),
                        ),
                    ),
            )
            // Галочка с именем архива: добавляет подпапку к пути — как «rox\»
            // в 7-Zip. Поле выше остаётся базовой папкой.
            .child(
                gpui_kit_theme::choice::checkbox(
                    "ex-subfolder",
                    format!("{}\\", dialog.subfolder_name),
                    subfolder,
                )
                .on_change(cx.listener(|this, checked: &bool, _window, cx| {
                    if let Some(Modal::Extract(dialog)) = &mut this.state.modal {
                        dialog.subfolder = *checked;
                    }
                    cx.notify();
                })),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_6()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1()
                            .child(div().text_body().child("Пути к файлам:"))
                            .child(bindings.paths_select.clone())
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "ex-elim-dup",
                                    "Исключить дублирование корневой папки",
                                    false,
                                )
                                .disabled(true)
                                .tooltip(
                                    "Опция 7-Zip для распаковки содержимого без создания \
                                         дублирующей папки верхнего уровня",
                                ),
                            )
                            .child(div().mt_1().text_body().child("Режим перезаписи:"))
                            .child(bindings.overwrite_select.clone()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1()
                            .child(div().text_body().child("Пароль"))
                            .child(framed_input(cx, window, &bindings.password, false))
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "ex-show-pass",
                                    "Показать пароль",
                                    show_password,
                                )
                                .on_change(cx.listener(
                                    |this, checked: &bool, window, cx| {
                                        if let Some(Modal::Extract(dialog)) = &mut this.state.modal
                                        {
                                            dialog.show_password = *checked;
                                            let masked = !*checked;
                                            if let Some(bindings) = &this.shell.extract_bindings {
                                                bindings.password.update(cx, |state, cx| {
                                                    state.set_masked(masked, window, cx)
                                                });
                                            }
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            // У CLI 7z нет отдельного переключателя прав: они
                            // восстанавливаются сами, если сохранены в архиве.
                            .child(
                                gpui_kit_theme::choice::checkbox(
                                    "ex-perms",
                                    "Восстанавливать безопасность файлов",
                                    false,
                                )
                                .disabled(true)
                                .tooltip(
                                    "7z восстанавливает безопасность сам, если она сохранена \
                                         в архиве: отдельного переключателя в CLI нет",
                                ),
                            ),
                    ),
            )
            .children(dialog.error.as_ref().map(|error| {
                div()
                    .text_color(c.error())
                    .whitespace_normal()
                    .child(error.clone())
            }));

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(dialog_button("ex-ok", "OK").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.submit_extract(cx);
                    if this.state.modal.is_none() {
                        window.focus(&this.shell.focus, cx);
                    }
                    cx.notify();
                },
            )))
            .child(dialog_button("ex-cancel", "Отмена").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.close_modal();
                    window.focus(&this.shell.focus, cx);
                    cx.notify();
                },
            )))
            .child(Self::soon_button(cx, "Помощь"));

        Some(ModalParts {
            title: title.into(),
            width: 660.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }

    /// Диалог проверки: нужен только для архива с зашифрованным содержимым.
    pub(crate) fn test_parts(&self, window: &Window, cx: &mut Context<Self>) -> Option<ModalParts> {
        let Some(Modal::Test(dialog)) = &self.state.modal else {
            return None;
        };

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();

        let body = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(DIALOG_LABEL_W)).text_body().child("Архив:"))
                    .child(
                        div()
                            .flex_1()
                            .text_body()
                            .text_color(c.muted)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(dialog.archive.display().to_string()),
                    ),
            )
            .child(
                self.dialog_row(
                    "Пароль:",
                    framed_input(
                        cx,
                        window,
                        self.shell
                            .test_password_input
                            .as_ref()
                            .expect("open test dialog has its input binding"),
                        false,
                    ),
                ),
            )
            .child(
                div()
                    .text_body()
                    .text_color(c.muted)
                    .whitespace_normal()
                    .child(
                        "Содержимое архива зашифровано: без пароля контрольные \
                         суммы не проверить.",
                    ),
            )
            // Пауза невозможна: CLI 7z не умеет приостановку, а COM/unsafe
            // запрещены. Помечаем «Y», а не изображаем работающим.
            .child(
                v_flex()
                    .mt_1()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_1()
                    .border_color(c.border)
                    .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                    .child(div().text_body().text_color(c.muted).child("Ограничения:"))
                    .child(Self::impossible_row("Пауза: приостановка процесса", &c)),
            );

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(dialog_button("test-ok", "Проверить").on_click(cx.listener(
                |this, _event, _window, cx| {
                    this.submit_test(cx);
                    cx.notify();
                },
            )))
            .child(dialog_button("test-cancel", "Отмена").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.close_modal();
                    window.focus(&this.shell.focus, cx);
                    cx.notify();
                },
            )));

        Some(ModalParts {
            title: "Проверить архив".into(),
            width: 640.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }

    /// Итог проверки как в 7-Zip: маленькое окно со счётчиками и вердиктом.
    /// Открывается поверх закрывшегося окна прогресса; при отмене итогов нет.
    pub(crate) fn test_result_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(Modal::TestResult(dialog)) = &self.state.modal else {
            return None;
        };

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let row = |label: &'static str, value: String| {
            h_flex()
                .gap_2()
                .child(div().w(px(70.)).flex_none().text_body().child(label))
                .child(div().text_body().whitespace_nowrap().child(value))
        };
        let bytes = |value: u64| format!("{} байтов : {}", value, human_size(value));

        // Порядок строк — как в оригинале; чего 7z не напечатал, того не показываем.
        let mut rows = v_flex().gap_1().child(row("Архивов:", "1".to_string()));
        if let Some(compressed) = dialog.stats.compressed {
            rows = rows.child(row("Сжатый:", bytes(compressed)));
        }
        if let Some(folders) = dialog.stats.folders {
            rows = rows.child(row("Папок:", folders.to_string()));
        }
        if let Some(files) = dialog.stats.files {
            rows = rows.child(row("Файлов:", files.to_string()));
        }
        if let Some(size) = dialog.stats.size {
            rows = rows.child(row("Размер:", bytes(size)));
        }

        let verdict = if let Some(error) = &dialog.error {
            div()
                .text_body()
                .text_color(c.error())
                .whitespace_normal()
                .child(error.clone())
        } else if !dialog.warnings.trim().is_empty() {
            div()
                .text_body()
                .text_color(c.error())
                .whitespace_normal()
                .child(dialog.warnings.trim().to_string())
        } else {
            div().text_body().child("Ошибок не найдено")
        };

        let body = v_flex().gap_3().child(rows).child(verdict);

        let footer = gpui_kit_theme::dialog::footer(&c.palette).child(
            dialog_button("test-result-ok", "OK").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.close_modal();
                    window.focus(&this.shell.focus, cx);
                    cx.notify();
                },
            )),
        );

        Some(ModalParts {
            title: "Тестирование".into(),
            width: 380.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }

    /// Пароль для открытия файла из шифрованного архива (Enter/F3).
    pub(crate) fn open_parts(&self, window: &Window, cx: &mut Context<Self>) -> Option<ModalParts> {
        let Some(Modal::Open(dialog)) = &self.state.modal else {
            return None;
        };

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();

        let body = v_flex()
            .gap_2()
            .child(
                div()
                    .text_body()
                    .text_color(c.muted)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(dialog.archive.display().to_string()),
            )
            .child(
                self.dialog_row(
                    "Пароль:",
                    framed_input(
                        cx,
                        window,
                        self.shell
                            .open_password_input
                            .as_ref()
                            .expect("open open dialog has its input binding"),
                        false,
                    ),
                ),
            )
            .child(
                div()
                    .text_body()
                    .text_color(c.muted)
                    .whitespace_normal()
                    .child("Содержимое архива зашифровано: без пароля файл не извлечь."),
            );

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(dialog_button("open-ok", "Открыть").on_click(cx.listener(
                |this, _event, _window, cx| {
                    this.submit_open_password(cx);
                    cx.notify();
                },
            )))
            .child(dialog_button("open-cancel", "Отмена").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.close_modal();
                    window.focus(&this.shell.focus, cx);
                    cx.notify();
                },
            )));

        Some(ModalParts {
            title: "Открыть из архива".into(),
            width: 480.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }

    /// «Контрольная сумма» как в 7-Zip: список файлов сверху, размер и суммы
    /// выбранного файла снизу. «Копировать» кладёт в буфер весь отчёт.
    pub(crate) fn hash_parts(&self, window: &Window, cx: &mut Context<Self>) -> Option<ModalParts> {
        let Some(Modal::Hash(dialog)) = &self.state.modal else {
            return None;
        };

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let report = &dialog.report;
        let has_totals = report.files.len() > 1 && !report.totals.is_empty();

        // Список виртуализован: на архиве с тысячами файлов строить все строки
        // каждый кадр нельзя — как и в основном списке, только видимый диапазон.
        let files = report.files.clone();
        let selected = dialog.selected;
        let scroll = self.shell.hash_scroll.clone();
        let count = files.len() + usize::from(has_totals);
        let weak = cx.entity().downgrade();
        let list = uniform_list("hash-files", count, move |range, _window, _cx| {
            let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
            for index in range {
                let name = if index < files.len() {
                    files[index].name.clone()
                } else {
                    "Все данные".to_string()
                };
                items.push(
                    Self::hash_file_row(index, name, selected == index, &c, weak.clone())
                        .into_any_element(),
                );
            }
            items
        })
        .h(px(150.))
        .track_scroll(&scroll);

        let detail_row = |label: String, value: String| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(80.))
                        .flex_none()
                        .text_body()
                        .text_color(c.muted)
                        .child(label),
                )
                .child(div().text_body().whitespace_nowrap().child(value))
        };

        let mut details = v_flex().gap_1();
        if let Some(file) = report.files.get(dialog.selected) {
            details = details.child(detail_row(
                "Размер".to_string(),
                format!("{} байтов : {}", file.size, human_size(file.size)),
            ));
            for (algo, hash) in &file.hashes {
                details = details.child(detail_row(algo.clone(), hash.clone()));
            }
        } else {
            for (algo, hash) in &report.totals {
                details = details.child(detail_row(algo.clone(), hash.clone()));
            }
        }

        // SHA-512 длиннее карточки, поэтому у деталей своя прокрутка по обеим
        // осям; список файлов прокручивается отдельно.
        let body = v_flex()
            .gap_2()
            .child(
                v_flex()
                    .border_1()
                    .border_color(c.border)
                    .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_body()
                            .bg(c.header())
                            .border_b_1()
                            .border_color(c.border)
                            .child("Имя"),
                    )
                    .child(list),
            )
            .child(
                div()
                    .id("hash-details")
                    .max_h(px(300.))
                    .overflow_scroll()
                    .child(details),
            );

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .justify_between()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(c.border)
            .child(
                dialog_button("hash-copy", "Копировать").on_click(cx.listener(
                    |this, _event, _window, cx| {
                        if let Some(Modal::Hash(dialog)) = &this.state.modal {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                dialog.report.to_text(),
                            ));
                        }
                        this.state.notice = Some("Суммы скопированы в буфер обмена".to_string());
                        cx.notify();
                    },
                )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(dialog_button("hash-ok", "OK").on_click(cx.listener(
                        |this, _event, _window, cx| {
                            this.close_modal();
                            cx.notify();
                        },
                    )))
                    .child(dialog_button("hash-cancel", "Отмена").on_click(cx.listener(
                        |this, _event, _window, cx| {
                            this.close_modal();
                            cx.notify();
                        },
                    ))),
            );

        Some(ModalParts {
            title: "Контрольная сумма".into(),
            width: 720.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }

    /// Строка списка файлов в отчёте сумм: клик показывает суммы этого файла.
    /// Строка списка файлов CRC. Фиксированная высота — требование
    /// виртуализации; клик через WeakEntity, как в строках основного списка.
    fn hash_file_row(
        index: usize,
        name: String,
        selected: bool,
        c: &Colors,
        weak: WeakEntity<MainWindow>,
    ) -> impl IntoElement {
        let hover = c.hover();
        let selected_bg = c.selected();
        div()
            .id(("hash-file", index))
            .h(px(theme::row_h()))
            .flex()
            .items_center()
            .px_2()
            .text_body()
            .whitespace_nowrap()
            .cursor_pointer()
            .when(selected, |row| row.bg(selected_bg))
            .when(!selected, |row| row.hover(move |style| style.bg(hover)))
            .on_click(move |_event, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(Modal::Hash(dialog)) = &mut this.state.modal {
                        dialog.selected = index;
                    }
                    cx.notify();
                });
            })
            .child(name)
    }

    /// Однострочный диалог: имя папки/файла или новое имя.
    pub(crate) fn prompt_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(Modal::Prompt(dialog)) = &self.state.modal else {
            return None;
        };
        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();

        let body = v_flex()
            .gap_2()
            .child(
                self.dialog_row(
                    dialog.action.label(),
                    framed_input(
                        cx,
                        window,
                        self.shell
                            .prompt_input
                            .as_ref()
                            .expect("open prompt dialog has its input binding"),
                        false,
                    ),
                ),
            )
            .children(dialog.error.clone().map(|text| {
                div()
                    .text_body()
                    .text_color(c.error())
                    .whitespace_normal()
                    .child(text)
            }));

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(
                dialog_button("prompt-ok", dialog.action.button()).on_click(cx.listener(
                    |this, _event, _window, cx| {
                        this.submit_prompt(cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                dialog_button("prompt-cancel", "Отмена").on_click(cx.listener(
                    |this, _event, window, cx| {
                        this.close_modal();
                        window.focus(&this.shell.focus, cx);
                        cx.notify();
                    },
                )),
            );

        Some(ModalParts {
            title: dialog.action.title().into(),
            width: 440.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }

    /// Диалог «Копировать в…» / «Переместить в…».
    pub(crate) fn transfer_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(Modal::Transfer(dialog)) = &self.state.modal else {
            return None;
        };
        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let overwrite = dialog.overwrite;

        let modes = gpui_kit_theme::choice::radio_group_horizontal(
            "transfer-mode",
            OVERWRITE_MODES.into_iter().map(|(_, caption)| caption),
            Some(overwrite_index(overwrite)),
        )
        .on_change(cx.listener(|this, index: &usize, _window, cx| {
            if let Some(Modal::Transfer(dialog)) = &mut this.state.modal {
                dialog.overwrite = OVERWRITE_MODES[(*index).min(OVERWRITE_MODES.len() - 1)].0;
            }
            cx.notify();
        }));

        let first = dialog
            .sources
            .first()
            .map(|path| path.display().to_string())
            .unwrap_or_default();

        let body = v_flex()
            .gap_2()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_body()
                            .text_color(c.muted)
                            .child(format!("Объектов: {}", dialog.sources.len())),
                    )
                    .child(
                        div()
                            .text_body()
                            .text_color(c.muted)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(first),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(DIALOG_LABEL_W)).text_body().child("Куда:"))
                            .child(
                                div().flex_1().min_w(px(0.)).child(framed_input(
                                    cx,
                                    window,
                                    self.shell
                                        .transfer_input
                                        .as_ref()
                                        .expect("open transfer dialog has its input binding"),
                                    false,
                                )),
                            )
                            .child(
                                gpui_kit_theme::button::compact_button("transfer-pick", "…")
                                    .on_click(cx.listener(|this, _event, window, cx| {
                                        this.open_picker(PickerTarget::Transfer, window, cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .children(dialog.error.clone().map(|text| {
                div()
                    .text_body()
                    .text_color(c.error())
                    .whitespace_normal()
                    .child(text)
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(DIALOG_LABEL_W))
                            .text_body()
                            .child("При совпадении:"),
                    )
                    .child(modes),
            );

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(
                dialog_button("transfer-ok", dialog.kind.button()).on_click(cx.listener(
                    |this, _event, window, cx| {
                        this.submit_transfer(cx);
                        if this.state.modal.is_none() {
                            window.focus(&this.shell.focus, cx);
                        }
                        cx.notify();
                    },
                )),
            )
            .child(
                dialog_button("transfer-cancel", "Отмена").on_click(cx.listener(
                    |this, _event, window, cx| {
                        this.close_modal();
                        window.focus(&this.shell.focus, cx);
                        cx.notify();
                    },
                )),
            );

        Some(ModalParts {
            title: dialog.kind.title().into(),
            width: 640.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }
}
// ── ui_dialog_picker ──
impl MainWindow {
    /// Дерево выбора папки — как «Обзор папок» в 7-Zip.
    pub(crate) fn folder_picker_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(_picker) = &self.state.folder_picker else {
            return None;
        };
        let tree_entity = self
            .shell
            .picker_tree
            .as_ref()
            .expect("picker has its tree binding");
        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();

        // Строку рисуем сами (отступ, стрелка, подпись), всё остальное —
        // выделение, раскрытие, прокрутка, клик — делает `Tree` из кита.
        let tree_view = tree(tree_entity, move |_index, entry, _selected, _window, cx| {
            let c = Colors::new(cx);
            let arrow = if entry.is_folder() {
                if entry.is_expanded() { "▾" } else { "▸" }
            } else {
                " "
            };
            ListItem::new(entry.item().id.clone()).child(
                h_flex()
                    .items_center()
                    .gap_1()
                    // Та же ступень, что и в дереве главного окна.
                    .pl(px(theme::rem()
                        * (gpui_kit_theme::GAP_S_REMS
                            + entry.depth() as f32 * gpui_kit_theme::GAP_M_REMS)))
                    .child(div().w_4().flex_none().text_color(c.muted).child(arrow))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(entry.item().label.clone()),
                    ),
            )
        })
        .h(px(320.))
        .w_full();

        let body = v_flex()
            .gap_2()
            .child(
                div()
                    .text_body()
                    .text_color(c.muted)
                    .child("Укажите папку:"),
            )
            .child(
                div()
                    .w_full()
                    .border_1()
                    .border_color(c.border)
                    .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                    .overflow_hidden()
                    .child(tree_view),
            );

        let selected_text = tree_entity
            .read(cx)
            .selected_item()
            .map(|item| item.id.to_string())
            .unwrap_or_default();

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_body()
                    .text_color(c.muted)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(selected_text),
            )
            .child(dialog_button("picker-ok", "ОК").on_click(cx.listener(
                |this, _event, window, cx| {
                    this.picker_ok(window, cx);
                    cx.notify();
                },
            )))
            .child(
                dialog_button("picker-cancel", "Отмена").on_click(cx.listener(
                    |this, _event, _window, cx| {
                        this.state.folder_picker = None;
                        cx.notify();
                    },
                )),
            );

        Some(ModalParts {
            title: "Выбор папки".into(),
            width: 560.,
            body: gpui_kit_theme::dialog::body("app-picker-body", &self.shell.picker_scroll, body)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => this.state.folder_picker = None,
                        "enter" => this.picker_ok(window, cx),
                        "up" => this.picker_step(true, cx),
                        "down" => this.picker_step(false, cx),
                        _ => return,
                    }
                    cx.notify();
                }))
                .into_any_element(),
            footer: footer.into_any_element(),
        })
    }
}
// ── ui_dialog_progress ──
impl MainWindow {
    /// Окно прогресса операции — как в 7-Zip: проценты, время, текущий файл,
    /// полоса и «Фон / Пауза / Отмена». После проверки окно остаётся под
    /// итогами: время заморожено, единственная кнопка — «Закрыть».
    ///
    /// Показываем только то, что реально есть: процент и имя файла приходят от
    /// 7z (`-bsp1`, `-bb1`), объём — из своего обхода, остальное считается из
    /// них. Точных цифр GUI 7-Zip (он берёт их через COM) у нас нет, поэтому
    /// «Осталось» и скорость помечены как оценки, а «Пауза» — «Y».
    pub(crate) fn progress_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(job) = self
            .state
            .job
            .as_ref()
            .filter(|job| !job.hidden)
            .or(self.state.done_job.as_ref())
        else {
            return None;
        };
        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let percent = job.percent;
        let finished = job.done_elapsed.is_some();

        let stat = |label: &'static str, value: String, c: &Colors| {
            h_flex()
                .justify_between()
                .items_center()
                .gap_4()
                .child(div().text_body().text_color(c.muted).child(label))
                .child(div().text_body().child(value))
        };
        let size = |value: Option<u64>| value.map(human).unwrap_or_else(|| "—".to_string());

        let elapsed = format_clock(job.done_elapsed.unwrap_or_else(|| job.started.elapsed()));
        let remaining = if finished {
            format_clock(Duration::ZERO)
        } else {
            job.remaining()
                .map(|left| format!("≈ {}", format_clock(left)))
                .unwrap_or_else(|| "—".to_string())
        };
        let files = if job.total_files > 0 {
            format!("{} / {}", job.seen_files, job.total_files)
        } else {
            job.seen_files.to_string()
        };
        let item = if job.item.is_empty() {
            "—".to_string()
        } else {
            job.item.clone()
        };

        let mut right = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap_1()
            .child(stat(
                "Всего:",
                size((job.total_bytes > 0).then_some(job.total_bytes)),
                &c,
            ))
            .child(stat(
                "Скорость:",
                job.speed()
                    .map(|speed| format!("{}/s", human(speed)))
                    .unwrap_or_else(|| "—".to_string()),
                &c,
            ))
            .child(stat("Размер:", size(job.processed_bytes()), &c));

        if job.kind == JobKind::Create {
            right = right
                .child(stat(
                    "Сжатый:",
                    size(job.archive_size(&self.shell.job_archive_cache)),
                    &c,
                ))
                .child(stat(
                    "Степень сжатия:",
                    job.ratio(&self.shell.job_archive_cache)
                        .map(|ratio| format!("{ratio}%"))
                        .unwrap_or_else(|| "—".to_string()),
                    &c,
                ));
        }

        let body = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .items_start()
                    .gap_8()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1()
                            .child(stat("Прошло:", elapsed, &c))
                            .child(stat("Осталось:", remaining, &c))
                            .child(stat("Файлов:", files, &c))
                            .child(div().mt_2().text_body().child(job.kind.action()))
                            .child(
                                div()
                                    .text_body()
                                    .text_color(c.muted)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(item),
                            ),
                    )
                    .child(right),
            )
            .child(gpui_kit_theme::progress::progress_bar(
                &gpui_kit_theme::active_palette(cx),
                percent as f32 / 100.0,
            ));

        let footer = if finished {
            gpui_kit_theme::dialog::footer(&c.palette).child(
                dialog_button("progress-close", "Закрыть").on_click(cx.listener(
                    |this, _event, _window, cx| {
                        this.state.done_job = None;
                        cx.notify();
                    },
                )),
            )
        } else {
            gpui_kit_theme::dialog::footer(&c.palette)
                .child(dialog_button("progress-bg", "Фоном").on_click(cx.listener(
                    |this, _event, window, cx| {
                        this.job_to_background();
                        window.focus(&this.shell.focus, cx);
                        cx.notify();
                    },
                )))
                .child(Self::impossible_button(cx, "Y Пауза"))
                .child(div().flex_1())
                .child(
                    dialog_button("progress-cancel", "Отмена").on_click(cx.listener(
                        |this, _event, _window, cx| {
                            this.cancel_job();
                            cx.notify();
                        },
                    )),
                )
        };

        let title = format!("{percent}% {} {}", job.kind.title(), job.target.display());

        Some(ModalParts {
            title: title.into(),
            width: 720.,
            body: gpui_kit_theme::dialog::body(
                "app-progress-body",
                &self.shell.progress_scroll,
                body,
            )
            .into_any_element(),
            footer: footer.into_any_element(),
        })
    }
}
// ── ui_dialog_bench ──

/// Ширина окна: три поля настроек сверху, блок частот справа, две таблицы.
const BENCH_WIDTH: f32 = 780.;

/// Ширины колонок таблиц «Упаковка» и «Распаковка».
const COL_LABEL: f32 = 96.;
const COL_SIZE: f32 = 84.;
const COL_SPEED: f32 = 120.;
const COL_USAGE: f32 = 88.;
const COL_PER_USAGE: f32 = 112.;
const COL_RATING: f32 = 112.;

impl MainWindow {
    /// «Тестирование производительности»: разобранный вывод `7z b` как в
    /// 7-Zip FM — настройки, частоты CPU, таблицы сжатия и распаковки, итоги.
    ///
    /// 7z буферизует stdout в пайпе и отдаёт всё разом в конце, поэтому до
    /// `Done` показываем скелетоны: места под цифры уже размечены, и окно не
    /// прыгает, когда данные приходят.
    pub(crate) fn bench_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        let Some(Modal::Bench(dialog)) = &self.state.modal else {
            return None;
        };

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let running = dialog.running;
        let cancelled = dialog.cancelled;
        let error = dialog.error.clone();
        let report = dialog.report.clone();
        let raw = dialog.lines.clone();
        let scroll = self.shell.bench_scroll.clone();
        let elapsed = dialog.elapsed.unwrap_or_else(|| dialog.started.elapsed());

        // Скелетоны только пока прогон идёт и разбирать ещё нечего.
        let loading = running && report.rows.is_empty();
        let current = report.current();
        let compressing_total = report.total_compressing();
        let decompressing_total = report.total_decompressing();

        let dict = report.dict_mb().map(|mb| format!("{mb} МБ"));
        let memory = match (report.ram_usage_mb, report.ram_size_mb) {
            (Some(used), Some(total)) => Some(format!("{used} MB / {total} MB")),
            (None, Some(total)) => Some(format!("{total} MB")),
            _ => None,
        };
        let threads = match (report.bench_threads, report.hardware_threads) {
            (Some(bench), Some(hardware)) => Some(format!("{bench} / {hardware}")),
            (Some(bench), None) => Some(bench.to_string()),
            _ => None,
        };

        let stop = if running {
            dialog_button("bench-stop", "Стоп")
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.stop_bench(cx);
                }))
                .into_any_element()
        } else {
            Self::marked_button(cx, "Стоп").into_any_element()
        };

        let top_buttons = v_flex()
            .flex_none()
            .gap_2()
            .child(
                dialog_button("bench-restart", "Перезапуск").on_click(cx.listener(
                    |this, _event, _window, cx| {
                        this.open_bench(cx);
                        cx.notify();
                    },
                )),
            )
            .child(stop);

        let top = h_flex()
            .items_start()
            .gap_4()
            .child(
                v_flex()
                    .flex_none()
                    .gap_2()
                    .child(bench_control("Размер словаря:", dict, loading, &c))
                    .child(bench_control("Объем памяти:", memory, loading, &c))
                    .child(bench_control("Число потоков:", threads, loading, &c)),
            )
            .child(top_buttons)
            .child(bench_freqs(&report, loading, &c));

        // Если разбор не дал ни одной строки (незнакомый вывод 7z), прежнее
        // поведение остаётся запасным вариантом: сырые строки консоли.
        let fallback = !running && report.rows.is_empty() && !raw.is_empty();
        let results = if fallback {
            let lines = raw.clone();
            let count = lines.len();
            let line_h = (theme::font_size() * 1.4).round();
            let mono_font = cx.theme().mono_font_family.clone();
            let list = uniform_list("bench-raw", count, move |range, _window, _cx| {
                let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
                for index in range {
                    let text = lines.get(index).cloned().unwrap_or_default();
                    items.push(
                        div()
                            .h(px(line_h))
                            .px_2()
                            .text_body()
                            .font_family(mono_font.clone())
                            .whitespace_nowrap()
                            .child(text)
                            .into_any_element(),
                    );
                }
                items
            })
            .h(px(240.))
            .track_scroll(&scroll)
            .into_any_element();

            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_body()
                        .text_color(c.muted)
                        .child("Не удалось разобрать вывод 7z — показываем как есть:"),
                )
                .child(
                    div()
                        .border_1()
                        .border_color(c.border)
                        .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                        .bg(c.bg)
                        .child(list),
                )
                .into_any_element()
        } else {
            v_flex()
                .gap_3()
                .child(bench_table(
                    "Упаковка",
                    current.map(|row| row.compressing),
                    compressing_total,
                    loading,
                    &c,
                ))
                .child(bench_table(
                    "Распаковка",
                    current.map(|row| row.decompressing),
                    decompressing_total,
                    loading,
                    &c,
                ))
                .into_any_element()
        };

        let status: AnyElement = if let Some(error) = &error {
            div()
                .text_body()
                .text_color(c.error())
                .whitespace_normal()
                .child(error.clone())
                .into_any_element()
        } else if running {
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_body()
                        .text_color(c.muted)
                        .child("Идёт тестирование…"),
                )
                .into_any_element()
        } else if cancelled {
            div()
                .text_body()
                .text_color(c.muted)
                .child("Остановлено")
                .into_any_element()
        } else {
            div()
                .text_body()
                .text_color(c.muted)
                .child("Готово")
                .into_any_element()
        };

        let body = v_flex()
            .gap_3()
            .child(top)
            .child(results)
            .child(
                h_flex()
                    .items_start()
                    .gap_8()
                    .child(
                        v_flex()
                            .flex_none()
                            .gap_1()
                            .child(bench_stat(
                                "Прошло:",
                                format!("{} с", elapsed.as_secs()),
                                &c,
                            ))
                            // 7z b без ключей делает один проход.
                            .child(bench_stat("Проходов:", "1".to_string(), &c)),
                    )
                    .child(bench_overall(&report, loading, &c)),
            )
            .child(bench_info(&report, loading, &c))
            .child(status);

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(Self::soon_button(cx, "Помощь"))
            .child(
                dialog_button("bench-cancel", "Отмена").on_click(cx.listener(
                    |this, _event, _window, cx| {
                        this.close_modal();
                        cx.notify();
                    },
                )),
            );

        Some(ModalParts {
            title: "Тестирование производительности".into(),
            width: BENCH_WIDTH,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }
}

/// Строка настройки: подпись и погашенное поле с фактическим значением.
///
/// Полей-выборов, как в 7-Zip FM, у нас нет: 7z сам подбирает словарь и потоки,
/// а мы показываем то, что он напечатал в шапке.
fn bench_control(
    label: &'static str,
    value: Option<String>,
    loading: bool,
    c: &Colors,
) -> AnyElement {
    h_flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(120.))
                .flex_none()
                .text_body()
                .text_color(c.muted)
                .child(label),
        )
        .child(if loading {
            div()
                .text_color(c.muted)
                .child("…")
                .w(px(120.))
                .h(px(theme::font_size() * 1.6))
                .into_any_element()
        } else {
            div()
                .min_w(px(120.))
                .px_2()
                .py(gpui_kit_theme::GAP_XXS)
                .border_1()
                .border_color(c.border)
                .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                .text_body()
                .whitespace_nowrap()
                .child(value.unwrap_or_else(|| "—".to_string()))
                .into_any_element()
        })
        .into_any_element()
}

/// Частоты CPU по числу потоков — правый блок шапки, как в 7-Zip FM.
fn bench_freqs(report: &BenchReport, loading: bool, c: &Colors) -> AnyElement {
    let mut block = v_flex().flex_1().min_w(px(0.)).gap_1();
    if report.freqs.is_empty() {
        block = if loading {
            block
                .child(
                    div()
                        .text_color(c.muted)
                        .child("…")
                        .w(px(280.))
                        .h(px(theme::font_size())),
                )
                .child(
                    div()
                        .text_color(c.muted)
                        .child("…")
                        .w(px(240.))
                        .h(px(theme::font_size())),
                )
                .child(
                    div()
                        .text_color(c.muted)
                        .child("…")
                        .w(px(260.))
                        .h(px(theme::font_size())),
                )
        } else {
            block.child(
                div()
                    .text_body()
                    .text_color(c.muted)
                    .child("Частоты CPU недоступны"),
            )
        };
    } else {
        for freq in &report.freqs {
            block = block.child(
                v_flex()
                    .gap(gpui_kit_theme::GAP_XXS)
                    .child(
                        div()
                            .text_body()
                            .text_color(c.muted)
                            .child(format!("{}T Frequency (MHz):", freq.threads)),
                    )
                    .child(
                        div()
                            .text_body()
                            .whitespace_normal()
                            .child(freq.values.clone()),
                    ),
            );
        }
    }
    block.into_any_element()
}

/// Таблица одной операции: «Текущий» и «Итоговый» с теми же колонками, что в 7-Zip.
fn bench_table(
    title: &'static str,
    current: Option<BenchValue>,
    total: Option<BenchValue>,
    loading: bool,
    c: &Colors,
) -> AnyElement {
    v_flex()
        .gap_1()
        .child(div().text_body().child(title))
        .child(
            v_flex()
                .border_1()
                .border_color(c.border)
                .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                .overflow_hidden()
                .child(bench_head_row(c))
                .child(bench_value_row("Текущий", current, loading, c))
                .child(bench_value_row("Итоговый", total, loading, c)),
        )
        .into_any_element()
}

fn bench_head_row(c: &Colors) -> AnyElement {
    h_flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .bg(c.header())
        .child(div().w(px(COL_LABEL)).flex_none())
        .child(bench_head_cell("Размер", COL_SIZE, c))
        .child(bench_head_cell("Скорость", COL_SPEED, c))
        .child(bench_head_cell("Нагрузка", COL_USAGE, c))
        .child(bench_head_cell("Рейтинг / Нагр.", COL_PER_USAGE, c))
        .child(bench_head_cell("Рейтинг", COL_RATING, c))
        .into_any_element()
}

fn bench_value_row(
    label: &'static str,
    value: Option<BenchValue>,
    loading: bool,
    c: &Colors,
) -> AnyElement {
    let text = value.map(|value| {
        (
            bench_speed(value.speed),
            bench_usage(value.usage),
            bench_gips(value.per_usage),
            bench_gips(value.rating),
        )
    });
    let (speed, usage, per_usage, rating) = match text {
        Some((speed, usage, per_usage, rating)) => {
            (Some(speed), Some(usage), Some(per_usage), Some(rating))
        }
        None => (None, None, None, None),
    };

    h_flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .border_t_1()
        .border_color(c.border)
        .child(div().w(px(COL_LABEL)).flex_none().text_body().child(label))
        // Размер обработанных данных 7z в консольном выводе не печатает —
        // цифру не выдумываем.
        .child(bench_num_cell(COL_SIZE, None, loading, c))
        .child(bench_num_cell(COL_SPEED, speed, loading, c))
        .child(bench_num_cell(COL_USAGE, usage, loading, c))
        .child(bench_num_cell(COL_PER_USAGE, per_usage, loading, c))
        .child(bench_num_cell(COL_RATING, rating, loading, c))
        .into_any_element()
}

fn bench_head_cell(text: &'static str, width: f32, c: &Colors) -> AnyElement {
    div()
        .w(px(width))
        .flex_none()
        .flex()
        .justify_end()
        .text_body()
        .text_color(c.muted)
        .child(text)
        .into_any_element()
}

fn bench_num_cell(width: f32, text: Option<String>, loading: bool, c: &Colors) -> AnyElement {
    let cell = div()
        .w(px(width))
        .flex_none()
        .flex()
        .justify_end()
        .text_body()
        .text_color(c.fg);
    match text {
        Some(text) => cell.child(text).into_any_element(),
        None if loading => cell
            .child(
                div()
                    .text_color(c.muted)
                    .child("…")
                    .w(px((width - 24.).max(24.)))
                    .h(px(theme::font_size())),
            )
            .into_any_element(),
        None => cell.child("—").into_any_element(),
    }
}

/// Итоговые рейтинги: упаковка и распаковка из `Avr`, `Tot` — общий.
fn bench_overall(report: &BenchReport, loading: bool, c: &Colors) -> AnyElement {
    let compressing = report
        .total_compressing()
        .map(|value| bench_gips(value.rating));
    let decompressing = report
        .total_decompressing()
        .map(|value| bench_gips(value.rating));
    let overall = report.overall().map(|value| bench_gips(value.rating));

    let cell = |label: &'static str, value: Option<String>| -> AnyElement {
        h_flex()
            .items_center()
            .gap_2()
            .child(div().text_body().text_color(c.muted).child(label))
            .child(match value {
                Some(text) => div().text_body().child(text).into_any_element(),
                None if loading => div()
                    .text_color(c.muted)
                    .child("…")
                    .w(px(84.))
                    .h(px(theme::font_size()))
                    .into_any_element(),
                None => div()
                    .text_body()
                    .text_color(c.muted)
                    .child("—")
                    .into_any_element(),
            })
            .into_any_element()
    };

    v_flex()
        .gap_1()
        .child(div().text_body().text_color(c.muted).child("Общий рейтинг"))
        .child(
            v_flex()
                .gap_1()
                .px_3()
                .py_2()
                .border_1()
                .border_color(c.border)
                .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
                .child(cell("Упаковка:", compressing))
                .child(cell("Распаковка:", decompressing))
                .child(cell("Общий:", overall)),
        )
        .into_any_element()
}

fn bench_stat(label: &'static str, value: String, c: &Colors) -> AnyElement {
    h_flex()
        .items_center()
        .gap_2()
        .child(div().text_body().text_color(c.muted).child(label))
        .child(div().text_body().child(value))
        .into_any_element()
}

/// Подписи системы по центру, как в подвале окна 7-Zip.
fn bench_info(report: &BenchReport, loading: bool, c: &Colors) -> AnyElement {
    let mut block = v_flex().items_center().gap(gpui_kit_theme::GAP_XXS);
    let mut any = false;
    for text in [
        report.cpu.clone(),
        report.cpu_details.clone(),
        report.os.clone(),
        report.version.clone(),
    ]
    .into_iter()
    .flatten()
    {
        any = true;
        block = block.child(
            div()
                .text_body()
                .text_color(c.muted)
                .whitespace_normal()
                .child(text),
        );
    }
    if !any {
        block = block.child(if loading {
            div()
                .text_color(c.muted)
                .child("…")
                .w(px(320.))
                .h(px(theme::font_size()))
                .into_any_element()
        } else {
            div()
                .text_body()
                .text_color(c.muted)
                .child("Данные о системе недоступны")
                .into_any_element()
        });
    }
    block.into_any_element()
}

fn bench_speed(kib_per_second: f64) -> String {
    format!(
        "{} КБ/с",
        group_digits(kib_per_second.round().max(0.) as u64)
    )
}

fn bench_usage(percent: f64) -> String {
    format!("{percent:.0}%")
}

fn bench_gips(mips: f64) -> String {
    format!("{:.3} GIPS", mips / 1000.)
}
// ── ui_about ──
impl MainWindow {
    /// «О программе» — как в макете: логотип 7-Zip и версии.
    pub(crate) fn about_parts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ModalParts> {
        if !matches!(self.state.modal, Some(Modal::About)) {
            return None;
        }

        let mut c = Colors::new(cx);
        c.window_active = window.is_window_active();
        let body = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::Folder).text_color(c.palette.accent))
                    .child(div().text_body().child("7-Zip")),
            )
            .child(div().text_body().child("7-Zip 26.06 (x64)"))
            .child(div().text_body().text_color(c.muted).child("2026-11-06"))
            .child("Copyright (c) 1999-2026 Igor Pavlov")
            .child(
                div()
                    .text_body()
                    .text_color(c.muted)
                    .child("7-Zip является свободно распространяемой программой."),
            )
            .child(
                v_flex()
                    .mt_2()
                    .gap_1()
                    .text_body()
                    .text_color(c.muted)
                    .child("Оболочка: archiver-app 0.1 · ядро archiver-core")
                    .child("UI: gpui-kit 0.12.0 · тема: gpui-kit-theme"),
            );

        let footer = gpui_kit_theme::dialog::footer(&c.palette)
            .child(
                dialog_button("about-site", "www.7-zip.org").on_click(cx.listener(
                    |_, _, _window, _cx| {
                        let _ = shell_open(Path::new("https://www.7-zip.org"), ShellVerb::Open);
                    },
                )),
            )
            .child(dialog_button("about-ok", "OK").on_click(cx.listener(
                |this, _event, _window, cx| {
                    this.close_modal();
                    cx.notify();
                },
            )));

        Some(ModalParts {
            title: "О программе 7-Zip".into(),
            width: 420.,
            body: body.into_any_element(),
            footer: footer.into_any_element(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{bench_gips, bench_speed, bench_usage};

    #[test]
    fn speed_rounds_and_groups_thousands() {
        assert_eq!(bench_speed(1234.6), "1 235 КБ/с");
        assert_eq!(bench_speed(-3.0), "0 КБ/с");
    }

    #[test]
    fn usage_rounds_to_whole_percent() {
        assert_eq!(bench_usage(42.4), "42%");
        assert_eq!(bench_usage(99.6), "100%");
    }

    #[test]
    fn gips_converts_mips_with_three_digits() {
        assert_eq!(bench_gips(12345.0), "12.345 GIPS");
    }
}
