use crate::biz::panel::ViewMode;
use crate::input::{
    DRAG_THRESHOLD, panel_below_rows, panel_entry_at, panel_rubber_finish, panel_rubber_start,
    panel_rubber_update,
};
use crate::theme;
use crate::theme::{Colors, EntryIcon, IconSize};
use crate::ui::{entry_icon, menu_items};
use crate::window::MainWindow;
use crate::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, ExternalDragPayload, ExternalPaths,
    FileDragPaths, FluentBuilder, InputState, InteractiveElement, IntoElement, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuf, Render,
    SortKey, StatefulInteractiveElement, Styled, WeakEntity, Window, div, h_flex, is_archive_name,
    px, uniform_list,
};
use gpui_kit_theme::TextToken;

/// Какие колонки влезают в ширину панели.
///
/// Ширины колонок фиксированные, а в двухпанельном режиме на панель приходится
/// половина окна. Если рисовать все семь, «Имя» сжимается в ноль — ровно это и
/// случилось на первом кадре двух панелей. Поэтому лишние колонки убираем по
/// мере сужения, а имя оставляем читаемым: это главная колонка.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Columns {
    pub(crate) created: bool,
    pub(crate) comment: bool,
    pub(crate) dirs: bool,
    pub(crate) files: bool,
}

impl Columns {
    pub(crate) fn for_width(width: f32) -> Self {
        // Имя не должно стать уже ~160 px; прокрутка тоже занимает место.
        let base = theme::COL_SIZE + theme::COL_MODIFIED + 160. + theme::scrollbar_w();
        let created = width >= base + theme::COL_CREATED;
        let comment = created && width >= base + theme::COL_CREATED + theme::COL_COMMENT;
        let dirs =
            comment && width >= base + theme::COL_CREATED + theme::COL_COMMENT + theme::COL_DIRS;
        let files = dirs
            && width
                >= base
                    + theme::COL_CREATED
                    + theme::COL_COMMENT
                    + theme::COL_DIRS
                    + theme::COL_FILES;
        Self {
            created,
            comment,
            dirs,
            files,
        }
    }
}

/// Данные строки списка — без элементов и без заимствований: их строит `uniform_list`.
pub(crate) struct RowData {
    pub(crate) name: String,
    pub(crate) size: String,
    pub(crate) modified: String,
    pub(crate) created: String,
    pub(crate) is_dir: bool,
    pub(crate) is_archive: bool,
    /// Открыт ли сам архив, а не каталог. Внутри архива строки не могут быть
    /// отдельной целью дропа: добавление всё равно идёт в корень архива.
    pub(crate) in_archive_panel: bool,
    /// Системный значок из кеша; `None` — рисуем встроенный SVG.
    pub(crate) icon: Option<EntryIcon>,
    /// Что тащим, если потянуть за эту строку. `None` внутри архива: файлов
    /// на диске там нет, отдавать системе нечего.
    pub(crate) drag: Option<std::rc::Rc<Vec<(PathBuf, bool)>>>,
    /// Записи архива, которые тащим из открытого архива. В отличие от `drag`,
    /// это не пути на диске: при сбросе на папку их надо сначала распаковать.
    pub(crate) archive_drag: Option<ArchiveDragData>,
}

/// Записи архива для перетаскивания (имена внутри архива, уже с префиксом).
#[derive(Clone)]
pub(crate) struct ArchiveDragData {
    pub(crate) archive: PathBuf,
    pub(crate) entries: std::rc::Rc<Vec<String>>,
    pub(crate) encrypted: bool,
}

/// Перетаскиваемые записи архива.
///
/// Внешней системе их отдать нельзя — файлов на диске ещё нет, — поэтому
/// такой призрак принимают только наши панели: сброс на папку запускает
/// распаковку выбранных записей.
#[derive(Clone)]
pub(crate) struct DragArchive {
    pub(crate) label: String,
    pub(crate) archive: PathBuf,
    pub(crate) entries: std::rc::Rc<Vec<String>>,
    pub(crate) encrypted: bool,
}

/// Перетаскиваемый из списка набор файлов.
///
/// Показывается «призраком» под курсором, а при выходе за окно уходит системе:
/// платформа сама решает, примет ли её проводник.
#[derive(Clone)]
pub(crate) struct DragFiles {
    pub(crate) label: String,
    pub(crate) files: std::rc::Rc<Vec<(PathBuf, bool)>>,
}

impl Render for DragFiles {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_ghost(self.label.clone(), cx)
    }
}

impl Render for DragArchive {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_ghost(self.label.clone(), cx)
    }
}

fn drag_ghost(label: String, cx: &mut App) -> impl IntoElement {
    let c = Colors::new(cx);
    div()
        .px_2()
        .py_1()
        .rounded(px(gpui_kit_theme::RADIUS_CONTROL))
        .border_1()
        .border_color(c.primary)
        .bg(c.bg)
        .text_body()
        .text_color(c.fg)
        .child(label)
}

impl MainWindow {
    /// Набор колонок панели: в двухпанельном режиме на неё приходится половина окна.
    pub(crate) fn columns(&self, _panel_index: usize) -> Columns {
        let divider = if self.state.two_panel { 1. } else { 0. };
        let width = (self.shell.window_width - divider) / self.panel_count() as f32;
        Columns::for_width(width)
    }

    pub(crate) fn header_row(
        &self,
        panel_index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let c = Colors::new(cx);
        let columns = self.columns(panel_index);
        let panel = self.panel(panel_index);
        let (sort_key, sort_asc) = (panel.sort_key, panel.sort_asc);
        // Ячейки и полоса шапки — китовые (`list::header_*`): клик сортирует
        // по колонке, активная показывает направление, `None` без данных —
        // только вид, иначе живая кнопка сортировала бы «в никуда».
        let mut cell = |label: &'static str,
                        width: Option<f32>,
                        key: Option<SortKey>|
         -> AnyElement {
            // id по метке, а не по SortKey: «Размер», «Папок» и «Файлов»
            // сортируют по одному ключу, но id элементов должны быть разными.
            let id = format!("head-{label}-{panel_index}");
            match key {
                Some(key) => {
                    let direction = (sort_key == key).then(|| {
                        if sort_asc {
                            gpui_kit_theme::list::SortDirection::Ascending
                        } else {
                            gpui_kit_theme::list::SortDirection::Descending
                        }
                    });
                    gpui_kit_theme::list::header_cell_sortable(
                        &mut *cx,
                        &c.palette,
                        id,
                        label,
                        width.map(px),
                        direction,
                        move |this, window, cx| {
                            this.activate_panel(panel_index);
                            let sort_cursor = this.panel_mut(panel_index).toggle_sort(key);
                            if let Some(index) = sort_cursor {
                                this.scroll_panel_to_entry(panel_index, index);
                            }
                            this.sync_title(window);
                            cx.notify();
                        },
                    )
                    .into_any_element()
                }
                None => {
                    gpui_kit_theme::list::header_cell(&c.palette, id, label, width.map(px), None)
                        .into_any_element()
                }
            }
        };
        let mut cells: Vec<AnyElement> = vec![
            cell("Имя", None, Some(SortKey::Name)),
            cell("Размер", Some(theme::COL_SIZE), Some(SortKey::Size)),
            cell(
                "Изменён",
                Some(theme::COL_MODIFIED),
                Some(SortKey::Modified),
            ),
        ];
        if columns.created {
            cells.push(cell(
                "Создан",
                Some(theme::COL_CREATED),
                (!self.panel(panel_index).is_archive).then_some(SortKey::Created),
            ));
        }
        if columns.comment {
            // Данных для этих колонок пока нет: только вид (см. выше).
            cells.push(cell("Комментарий", Some(theme::COL_COMMENT), None));
        }
        if columns.dirs {
            cells.push(cell("Папок", Some(theme::COL_DIRS), None));
        }
        if columns.files {
            cells.push(cell("Файлов", Some(theme::COL_FILES), None));
        }
        // Заглушка под полосу прокрутки: без неё шапка шире строк и колонки
        // разъезжаются.
        cells.push(gpui_kit_theme::list::scrollbar_spacer(&c.palette).into_any_element());
        gpui_kit_theme::list::header_row(&c.palette, cells)
    }

    /// Один обработчик клика на строку: он живёт в замыкании элемента и не имеет
    /// доступа к `self`, поэтому состояние достаём через `WeakEntity`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn row_clicked(
        &mut self,
        panel_index: usize,
        index: usize,
        modifiers: Modifiers,
        click_count: usize,
        dragged: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_panel(panel_index);
        window.focus(&self.shell.focus, cx);

        // Переименование только что сохранилось по потере фокуса (этот же клик):
        // индекс строки относится к прежнему списку, выделение уже поставлено.
        // Клик в другой панели этим не гасим — там своё выделение.
        if self.state.rename_finished.take() == Some(panel_index) {
            cx.notify();
            return;
        }

        // Кнопку могли отпустить над той же строкой, где начали протяжку:
        // это конец рамки, а не клик — выделение уже построено.
        if dragged {
            cx.notify();
            return;
        }

        {
            let panel = self.panel_mut(panel_index);
            if modifiers.shift {
                panel.extend_selection(index);
            } else if modifiers.control {
                panel.toggle_selection(index);
            } else {
                panel.select_only(index);
            }
        }
        self.scroll_panel_to_entry(panel_index, index);

        if click_count == 2 {
            self.open_selected(window, cx);
            self.sync_title(window);
        }

        self.ui_log(&format!(
            "click panel={panel_index} row={index} count={click_count} ctrl={} shift={} -> selection={}",
            modifiers.control,
            modifiers.shift,
            self.panel(panel_index).selection.len()
        ));
        cx.notify();
    }

    /// Элемент строки. Живёт без `self`: всё нужное приходит аргументами.
    ///
    /// `rename_input` — если эта строка сейчас правится (F2), вместо подписи
    /// ставим поле ввода прямо в строку, как в проводнике.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn row_element(
        panel_index: usize,
        data: &RowData,
        index: usize,
        selected: bool,
        current: bool,
        active: bool,
        columns: Columns,
        rename_input: Option<Entity<InputState>>,
        c: &Colors,
        weak: WeakEntity<MainWindow>,
        _cx: &App,
    ) -> impl IntoElement {
        let renaming = rename_input.is_some();
        let full_name = data.name.clone();
        let look = gpui_kit_theme::roles::RowLook {
            cursor: current,
            marked: selected,
            hover: false,
            active,
        };
        let selection_bg = gpui_kit_theme::list::row_background(look, &c.palette);
        let foreground = gpui_kit_theme::list::row_foreground(look, &c.palette);
        let name_color = gpui_kit_theme::list::row_name_foreground(look, &c.palette);
        let hover = gpui_kit_theme::list::row_background(
            gpui_kit_theme::roles::RowLook {
                hover: true,
                ..look
            },
            &c.palette,
        );

        let cell = |width: f32, right: bool, value: String| {
            let mut cell = div()
                .w(px(width))
                .px_2()
                .whitespace_nowrap()
                .overflow_hidden();
            if right {
                cell = cell.text_right();
            }
            cell.child(value)
        };

        // Для нажатия на сам объект (значок и имя): там начинается
        // перетаскивание файла, а не рамка выделения.
        let weak_name = weak.clone();
        let weak_archive = weak.clone();

        let mut row = h_flex()
            .id(("row", index * 2 + panel_index))
            .tooltip(move |window, cx| {
                gpui_kit_theme::tooltip::tooltip(full_name.clone()).build(window, cx)
            })
            .items_center()
            .w_full()
            .h(px(theme::row_h()))
            .text_body()
            .line_height(px(theme::row_h()))
            .px_2()
            // Справа резерв под полосу прокрутки — как в шапке: иначе колонки
            // шапки и строк разъезжаются на её ширину (скроллбар — overlay).
            .pr(px(theme::scrollbar_w()))
            .bg(selection_bg)
            .text_color(foreground)
            .when(!current, |this| this.hover(move |style| style.bg(hover)));

        if !data.in_archive_panel && (data.is_dir || data.is_archive) {
            row = row
                .drag_over::<DragFiles>(|style, _files, _window, cx| {
                    style.bg(Colors::new(cx).drop_target())
                })
                .drag_over::<ExternalPaths>(|style, _paths, _window, cx| {
                    style.bg(Colors::new(cx).drop_target())
                });
        }
        if !data.in_archive_panel && data.is_dir {
            row = row.drag_over::<DragArchive>(|style, _archive, _window, cx| {
                style.bg(Colors::new(cx).drop_target())
            });
        }

        let row = row.on_click(move |event, window, cx| {
            // Пока правится имя, клики по этой строке не трогаем: иначе
            // клик по самому полю ввода уводил бы фокус в список, а потеря
            // фокуса завершала бы правку — каретку поставить было нельзя.
            if renaming {
                return;
            }
            let count = event.click_count();
            let modifiers = event.modifiers();
            // Смещение между нажатием и отпусканием: так отличается клик
            // от конца протяжки рамкой (та идёт через `row_clicked`).
            let dragged = match &event {
                ClickEvent::Mouse(mouse) => {
                    let dx = f32::from(mouse.up.position.x - mouse.down.position.x);
                    let dy = f32::from(mouse.up.position.y - mouse.down.position.y);
                    dx.abs() > DRAG_THRESHOLD || dy.abs() > DRAG_THRESHOLD
                }
                _ => false,
            };
            let _ = weak.update(cx, |this, cx| {
                this.row_clicked(panel_index, index, modifiers, count, dragged, window, cx);
            });
        });

        // Поле правки имени вместо подписи. Ширина тянется, чтобы длинное имя
        // не обрезалось сразу.
        let name_part = match rename_input {
            Some(input) => div()
                .flex_1()
                .min_w(px(0.))
                .child(gpui_kit_theme::field::frameless_input(&input))
                .into_any_element(),
            None => div()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_color(name_color)
                .child(data.name.clone())
                .into_any_element(),
        };

        // Сам объект — значок и имя. Только за него тянется файл; остальное
        // место строки (пустой хвост колонки имени, размер, даты) заводит
        // рамку выделения, как в 7-Zip FM.
        let mut object = h_flex()
            .id(("row-object", index * 2 + panel_index))
            .items_center()
            .gap_2()
            // Поле правки должно занять всю колонку имени: без `flex_1` контейнер
            // сжимается до содержимого, и поле ввода вырождается в узкую плашку.
            .when(renaming, |this| this.flex_1().min_w(px(0.)))
            .child(entry_icon(
                data.icon.clone(),
                data.is_dir,
                data.is_archive,
                theme::ICON_DETAILS,
                c,
            ))
            .child(name_part);

        if let Some(files) = &data.drag
            && !renaming
        {
            let label = if files.len() > 1 {
                format!("{} объекта", files.len())
            } else {
                data.name.clone()
            };
            let payload = DragFiles {
                label,
                files: files.clone(),
            };
            object = object
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    // Нажатие на объект — это перетаскивание файла, а не рамка.
                    // Но клик по имени обязан выделять строку. Раньше здесь
                    // останавливалось всплытие, и `on_click` строки не получал
                    // нажатие — выделялось только пустое место справа от имени.
                    // Уже выделенную строку не схлопываем: иначе Ctrl-набор
                    // потерялся бы в момент начала перетаскивания.
                    if !selected
                        || event.modifiers.control
                        || event.modifiers.shift
                        || event.click_count == 2
                    {
                        let _ = weak_name.update(cx, |this, cx| {
                            this.row_clicked(
                                panel_index,
                                index,
                                event.modifiers,
                                event.click_count,
                                false,
                                window,
                                cx,
                            );
                        });
                    } else {
                        let _ = weak_name.update(cx, |this, cx| {
                            this.activate_panel(panel_index);
                            window.focus(&this.shell.focus, cx);
                        });
                    }
                    cx.stop_propagation();
                })
                .on_drag(payload, |payload, _offset, _window, cx| {
                    cx.new(|_| payload.clone())
                })
                .external_drag_payload::<DragFiles>(|payload, _window, _cx| {
                    Some(ExternalDragPayload::Files(FileDragPaths::new(
                        payload.files.iter().cloned(),
                    )))
                });
        } else if let Some(archive) = &data.archive_drag
            && !renaming
        {
            let label = if archive.entries.len() > 1 {
                format!("{} объекта", archive.entries.len())
            } else {
                data.name.clone()
            };
            let payload = DragArchive {
                label,
                archive: archive.archive.clone(),
                entries: archive.entries.clone(),
                encrypted: archive.encrypted,
            };
            object = object
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    // Внутри архива тот же порядок: нажатие выделяет запись,
                    // а протяжка начинает перетаскивание. Выделенный набор
                    // не схлопываем — иначе Ctrl-выбор потерялся бы.
                    if !selected
                        || event.modifiers.control
                        || event.modifiers.shift
                        || event.click_count == 2
                    {
                        let _ = weak_archive.update(cx, |this, cx| {
                            this.row_clicked(
                                panel_index,
                                index,
                                event.modifiers,
                                event.click_count,
                                false,
                                window,
                                cx,
                            );
                        });
                    } else {
                        let _ = weak_archive.update(cx, |this, cx| {
                            this.activate_panel(panel_index);
                            window.focus(&this.shell.focus, cx);
                        });
                    }
                    cx.stop_propagation();
                })
                .on_drag(payload, |payload, _offset, _window, cx| {
                    cx.new(|_| payload.clone())
                });
        }

        row.child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .overflow_hidden()
                .child(object),
        )
        .child(cell(theme::COL_SIZE, true, data.size.clone()))
        .child(cell(theme::COL_MODIFIED, false, data.modified.clone()))
        .when(columns.created, |this| {
            this.child(cell(theme::COL_CREATED, false, data.created.clone()))
        })
        .when(columns.comment, |this| {
            this.child(cell(theme::COL_COMMENT, false, String::new()))
        })
        .when(columns.dirs, |this| {
            this.child(cell(theme::COL_DIRS, true, String::new()))
        })
        .when(columns.files, |this| {
            this.child(cell(theme::COL_FILES, true, String::new()))
        })
    }

    pub(crate) fn list(&self, panel_index: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = Colors::new(cx);
        // Пока открыт диалог, всё перекрыто оверлеем: строить строки незачем,
        // именно это и давало лаги при вводе в поле имени.
        let modal_open = self.modal_open();
        let panel = self.panel(panel_index);

        if let Some(error) = &panel.error {
            return div()
                .flex_1()
                .bg(c.bg)
                .px_2()
                .py_2()
                .text_color(c.error())
                .whitespace_normal()
                .child(error.clone())
                .into_any_element();
        }

        if panel.loading {
            return div()
                .flex_1()
                .bg(c.bg)
                .px_2()
                .py_2()
                .text_color(c.muted)
                .child("Загрузка…")
                .into_any_element();
        }

        if modal_open {
            return div().flex_1().bg(c.bg).into_any_element();
        }

        if panel.entries.is_empty() {
            return self.list_container(
                panel_index,
                cx,
                div()
                    .flex_1()
                    .bg(c.bg)
                    .px_2()
                    .py_2()
                    .text_color(c.muted)
                    .child("Папка пуста"),
            );
        }

        match panel.view_mode {
            ViewMode::Details => self.details_list(panel_index, cx),
            ViewMode::List => self.plain_list(panel_index, cx),
            ViewMode::LargeIcons | ViewMode::SmallIcons => self.grid_list(panel_index, cx),
        }
    }

    /// Таблица с колонками — вид по умолчанию.
    pub(crate) fn details_list(&self, panel_index: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = Colors::new(cx);
        let panel = self.panel(panel_index);
        let entries = panel.entries.clone();
        let total = entries.len();
        let selection = panel.selection.clone();
        let current = panel.active;
        let is_archive = panel.is_archive;
        let base_path = panel.path.clone();

        let selected_drag: Option<std::rc::Rc<Vec<(PathBuf, bool)>>> =
            if !is_archive && panel.selection.len() > 1 {
                Some(std::rc::Rc::new(
                    panel
                        .selection
                        .iter()
                        .filter_map(|index| entries.get(*index))
                        .map(|entry| (entry.path_in(&base_path), entry.is_dir))
                        .collect(),
                ))
            } else {
                None
            };

        let archive_prefix = panel.prefix.clone();
        let encrypted = panel.encrypted;
        // Выделено несколько записей архива — тянем их все, как и файлы.
        let selected_entries: Option<std::rc::Rc<Vec<String>>> =
            if is_archive && panel.selection.len() > 1 {
                Some(std::rc::Rc::new(
                    panel
                        .selection
                        .iter()
                        .filter_map(|index| entries.get(*index))
                        .map(|entry| format!("{archive_prefix}{}", entry.name))
                        .collect(),
                ))
            } else {
                None
            };

        let weak = cx.entity().downgrade();
        let icons = self.shell.icons.clone();
        let columns = self.columns(panel_index);
        let active = !self.state.two_panel || self.state.active_panel == panel_index;
        // Строка, которая сейчас правится: её отрисуем с полем ввода.
        let rename = self
            .state
            .rename
            .as_ref()
            .filter(|edit| edit.panel == panel_index)
            .map(|edit| {
                (
                    edit.index,
                    self.shell
                        .rename_input
                        .clone()
                        .expect("rename has its input binding"),
                )
            });

        let list = uniform_list(
            ("file-list", panel_index),
            total,
            move |range, _window, cx| {
                let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
                for index in range {
                    let Some(entry) = entries.get(index) else {
                        continue;
                    };
                    let selected = selection.contains(&index);
                    let rename_input = rename
                        .as_ref()
                        .and_then(|(target, input)| (*target == index).then(|| input.clone()));

                    let drag = if is_archive {
                        None
                    } else if selected && selected_drag.is_some() {
                        selected_drag.clone()
                    } else {
                        Some(std::rc::Rc::new(vec![(
                            entry.path_in(&base_path),
                            entry.is_dir,
                        )]))
                    };

                    let archive_drag = is_archive.then(|| ArchiveDragData {
                        archive: base_path.clone(),
                        entries: if selected && selected_entries.is_some() {
                            selected_entries.clone().unwrap_or_default()
                        } else {
                            std::rc::Rc::new(vec![format!("{archive_prefix}{}", entry.name)])
                        },
                        encrypted,
                    });

                    let data = RowData {
                        name: entry.name.clone(),
                        size: if entry.is_dir {
                            String::new()
                        } else {
                            entry.size_text()
                        },
                        modified: entry.modified.clone().unwrap_or_default(),
                        created: entry.created.clone().unwrap_or_default(),
                        is_dir: entry.is_dir,
                        is_archive: !entry.is_dir && is_archive_name(&entry.name),
                        in_archive_panel: is_archive,
                        icon: icons.lookup(
                            &entry.name,
                            entry.is_dir,
                            is_archive,
                            &base_path,
                            IconSize::Small,
                        ),
                        drag,
                        archive_drag,
                    };

                    items.push(
                        MainWindow::row_element(
                            panel_index,
                            &data,
                            index,
                            selected,
                            current == Some(index),
                            active,
                            columns,
                            rename_input,
                            &c,
                            weak.clone(),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                items
            },
        )
        .flex_1()
        .min_w(px(0.))
        .bg(c.bg)
        .track_scroll(&self.shell.list_scrolls[panel_index])
        .drag_over::<ExternalPaths>(|style, _paths, _window, cx| {
            style.bg(Colors::new(cx).drop_zone())
        })
        .drag_over::<DragFiles>(|style, _files, _window, cx| style.bg(Colors::new(cx).drop_zone()))
        .drag_over::<DragArchive>(|style, _archive, _window, cx| {
            style.bg(Colors::new(cx).drop_zone())
        });

        self.list_container(panel_index, cx, list)
    }

    /// «Список» (Ctrl+3): одна колонка, плашка и имя.
    pub(crate) fn plain_list(&self, panel_index: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = Colors::new(cx);
        let panel = self.panel(panel_index);
        let entries = panel.entries.clone();
        let total = entries.len();
        let selection = panel.selection.clone();
        let current = panel.active;
        let is_archive = panel.is_archive;
        let base_path = panel.path.clone();

        let selected_drag: Option<std::rc::Rc<Vec<(PathBuf, bool)>>> =
            if !is_archive && panel.selection.len() > 1 {
                Some(std::rc::Rc::new(
                    panel
                        .selection
                        .iter()
                        .filter_map(|index| entries.get(*index))
                        .map(|entry| (entry.path_in(&base_path), entry.is_dir))
                        .collect(),
                ))
            } else {
                None
            };

        let archive_prefix = panel.prefix.clone();
        let encrypted = panel.encrypted;
        let selected_entries: Option<std::rc::Rc<Vec<String>>> =
            if is_archive && panel.selection.len() > 1 {
                Some(std::rc::Rc::new(
                    panel
                        .selection
                        .iter()
                        .filter_map(|index| entries.get(*index))
                        .map(|entry| format!("{archive_prefix}{}", entry.name))
                        .collect(),
                ))
            } else {
                None
            };

        let weak = cx.entity().downgrade();
        let icons = self.shell.icons.clone();
        let active = !self.state.two_panel || self.state.active_panel == panel_index;
        // Строка, которая сейчас правится: её отрисуем с полем ввода.
        let rename = self
            .state
            .rename
            .as_ref()
            .filter(|edit| edit.panel == panel_index)
            .map(|edit| {
                (
                    edit.index,
                    self.shell
                        .rename_input
                        .clone()
                        .expect("rename has its input binding"),
                )
            });

        let list = uniform_list(
            ("file-list", panel_index),
            total,
            move |range, _window, cx| {
                let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
                for index in range {
                    let Some(entry) = entries.get(index) else {
                        continue;
                    };
                    let selected = selection.contains(&index);
                    let rename_input = rename
                        .as_ref()
                        .and_then(|(target, input)| (*target == index).then(|| input.clone()));

                    let drag = if is_archive {
                        None
                    } else if selected && selected_drag.is_some() {
                        selected_drag.clone()
                    } else {
                        Some(std::rc::Rc::new(vec![(
                            entry.path_in(&base_path),
                            entry.is_dir,
                        )]))
                    };

                    let archive_drag = is_archive.then(|| ArchiveDragData {
                        archive: base_path.clone(),
                        entries: if selected && selected_entries.is_some() {
                            selected_entries.clone().unwrap_or_default()
                        } else {
                            std::rc::Rc::new(vec![format!("{archive_prefix}{}", entry.name)])
                        },
                        encrypted,
                    });

                    let data = RowData {
                        name: entry.name.clone(),
                        size: if entry.is_dir {
                            String::new()
                        } else {
                            entry.size_text()
                        },
                        modified: entry.modified.clone().unwrap_or_default(),
                        created: entry.created.clone().unwrap_or_default(),
                        is_dir: entry.is_dir,
                        is_archive: !entry.is_dir && is_archive_name(&entry.name),
                        in_archive_panel: is_archive,
                        icon: icons.lookup(
                            &entry.name,
                            entry.is_dir,
                            is_archive,
                            &base_path,
                            IconSize::Small,
                        ),
                        drag,
                        archive_drag,
                    };

                    items.push(
                        MainWindow::plain_row(
                            panel_index,
                            &data,
                            index,
                            selected,
                            current == Some(index),
                            active,
                            rename_input,
                            &c,
                            weak.clone(),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                items
            },
        )
        .flex_1()
        .min_w(px(0.))
        .bg(c.bg)
        .track_scroll(&self.shell.list_scrolls[panel_index])
        .drag_over::<ExternalPaths>(|style, _paths, _window, cx| {
            style.bg(Colors::new(cx).drop_zone())
        })
        .drag_over::<DragFiles>(|style, _files, _window, cx| style.bg(Colors::new(cx).drop_zone()))
        .drag_over::<DragArchive>(|style, _archive, _window, cx| {
            style.bg(Colors::new(cx).drop_zone())
        });

        self.list_container(panel_index, cx, list)
    }

    /// Сетка значков (Ctrl+1 — крупные, Ctrl+2 — мелкие).
    ///
    /// Виртуализация по строкам: одна строка `uniform_list` — ряд клеток,
    /// поэтому 2000 объектов рисуются так же быстро, как и таблица.
    pub(crate) fn grid_list(&self, panel_index: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = Colors::new(cx);
        let panel = self.panel(panel_index);
        let mode = panel.view_mode;
        let columns = self.panel_columns(panel_index).max(1);
        let tile_h = theme::tile_height(mode);
        let entries = panel.entries.clone();
        let total = entries.len();
        let rows = total.div_ceil(columns);
        let selection = panel.selection.clone();
        let current = panel.active;
        let is_archive = panel.is_archive;
        let base_path = panel.path.clone();

        let selected_drag: Option<std::rc::Rc<Vec<(PathBuf, bool)>>> =
            if !is_archive && panel.selection.len() > 1 {
                Some(std::rc::Rc::new(
                    panel
                        .selection
                        .iter()
                        .filter_map(|index| entries.get(*index))
                        .map(|entry| (entry.path_in(&base_path), entry.is_dir))
                        .collect(),
                ))
            } else {
                None
            };

        let archive_prefix = panel.prefix.clone();
        let encrypted = panel.encrypted;
        let selected_entries: Option<std::rc::Rc<Vec<String>>> =
            if is_archive && panel.selection.len() > 1 {
                Some(std::rc::Rc::new(
                    panel
                        .selection
                        .iter()
                        .filter_map(|index| entries.get(*index))
                        .map(|entry| format!("{archive_prefix}{}", entry.name))
                        .collect(),
                ))
            } else {
                None
            };

        let weak = cx.entity().downgrade();
        let icons = self.shell.icons.clone();
        let active = !self.state.two_panel || self.state.active_panel == panel_index;
        // Клетка, которая правится, получает поле ввода вместо подписи.
        let rename = self
            .state
            .rename
            .as_ref()
            .filter(|edit| edit.panel == panel_index)
            .map(|edit| {
                (
                    edit.index,
                    self.shell
                        .rename_input
                        .clone()
                        .expect("rename has its input binding"),
                )
            });

        let list = uniform_list(
            ("file-list", panel_index),
            rows,
            move |range, _window, cx| {
                let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
                for row in range {
                    let mut line = h_flex().items_start().w_full().h(px(tile_h));
                    for column in 0..columns {
                        let index = row * columns + column;
                        let Some(entry) = entries.get(index) else {
                            break;
                        };
                        let selected = selection.contains(&index);
                        let rename_input = rename
                            .as_ref()
                            .and_then(|(target, input)| (*target == index).then(|| input.clone()));

                        let drag = if is_archive {
                            None
                        } else if selected && selected_drag.is_some() {
                            selected_drag.clone()
                        } else {
                            Some(std::rc::Rc::new(vec![(
                                entry.path_in(&base_path),
                                entry.is_dir,
                            )]))
                        };

                        let archive_drag = is_archive.then(|| ArchiveDragData {
                            archive: base_path.clone(),
                            entries: if selected && selected_entries.is_some() {
                                selected_entries.clone().unwrap_or_default()
                            } else {
                                std::rc::Rc::new(vec![format!("{archive_prefix}{}", entry.name)])
                            },
                            encrypted,
                        });

                        let data = RowData {
                            name: entry.name.clone(),
                            size: if entry.is_dir {
                                String::new()
                            } else {
                                entry.size_text()
                            },
                            modified: entry.modified.clone().unwrap_or_default(),
                            created: entry.created.clone().unwrap_or_default(),
                            is_dir: entry.is_dir,
                            is_archive: !entry.is_dir && is_archive_name(&entry.name),
                            in_archive_panel: is_archive,
                            icon: icons.lookup(
                                &entry.name,
                                entry.is_dir,
                                is_archive,
                                &base_path,
                                if mode == ViewMode::LargeIcons {
                                    IconSize::Large
                                } else {
                                    IconSize::Small
                                },
                            ),
                            drag,
                            archive_drag,
                        };

                        line = line.child(MainWindow::tile_element(
                            panel_index,
                            &data,
                            index,
                            selected,
                            current == Some(index),
                            active,
                            mode,
                            rename_input,
                            &c,
                            weak.clone(),
                            cx,
                        ));
                    }
                    items.push(line.into_any_element());
                }
                items
            },
        )
        .flex_1()
        .min_w(px(0.))
        .bg(c.bg)
        .track_scroll(&self.shell.list_scrolls[panel_index])
        .drag_over::<ExternalPaths>(|style, _paths, _window, cx| {
            style.bg(Colors::new(cx).drop_zone())
        })
        .drag_over::<DragFiles>(|style, _files, _window, cx| style.bg(Colors::new(cx).drop_zone()))
        .drag_over::<DragArchive>(|style, _archive, _window, cx| {
            style.bg(Colors::new(cx).drop_zone())
        });

        self.list_container(panel_index, cx, list)
    }

    /// Общая обвязка любого вида: мышь, рамка, приём файлов из проводника
    /// и полоса прокрутки. Вид передаёт только сам список.
    pub(crate) fn list_container(
        &self,
        panel_index: usize,
        cx: &mut Context<Self>,
        list: impl IntoElement,
    ) -> AnyElement {
        let c = Colors::new(cx);
        let scroll = self.shell.list_scrolls[panel_index].clone();
        // Снимок состояния для пунктов контекстного меню (кит строит их на
        // рендере; ПКМ ставит выделение и уведомляет до открытия меню).
        let menu_state = self.menu_state();
        let renaming = self.state.rename.is_some();
        let container = div()
            .id(("list-container", panel_index))
            .drag_over::<DragFiles>(|style, _, _, cx| style.bg(Colors::new(cx).drop_zone()))
            .drag_over::<DragArchive>(|style, _, _, cx| style.bg(Colors::new(cx).drop_zone()))
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(Colors::new(cx).drop_zone()))
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let panel = this.panel(panel_index);
                    let scroll = &this.shell.list_scrolls[panel_index];
                    // Клик по полю правки не должен уводить фокус из него:
                    // иначе постановка курсора сразу сохраняла бы имя. В сетке
                    // объект под курсором ищется по двум осям.
                    let on_rename_row = !panel_below_rows(panel, scroll, event.position.y)
                        && this.state.rename.as_ref().is_some_and(|edit| {
                            edit.panel == panel_index
                                && panel_entry_at(panel, scroll, event.position) == Some(edit.index)
                        });
                    if !on_rename_row {
                        this.activate_panel(panel_index);
                        this.sync_title(window);
                        window.focus(&this.shell.focus, cx);
                        // Рамку заводим с любого места списка. Нажатие прямо
                        // на файл/папку (значок и имя) сюда не доходит: там
                        // начинается перетаскивание объекта.
                        let scroll_handle = this.shell.list_scrolls[panel_index].clone();
                        let mut band = this.shell.rubbers[panel_index].take();
                        panel_rubber_start(
                            this.panel_mut(panel_index),
                            &mut band,
                            &scroll_handle,
                            event.position,
                            event.modifiers.control,
                        );
                        this.shell.rubbers[panel_index] = band;
                    }
                    cx.notify();
                }),
            )
            // ПКМ по строке: невыбранную выделяем, у выбранной сохраняем
            // множественное выделение — как в 7-Zip. Само меню открывает
            // `ContextMenu` кита на следующем кадре.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if this.state.rename.is_some() {
                        return;
                    }
                    this.activate_panel(panel_index);
                    // Ниже последней строки записи нет: entry_at clamp'ит
                    // индекс, и без проверки меню открылось бы на «последнем файле».
                    let index = {
                        let panel = this.panel(panel_index);
                        let scroll = &this.shell.list_scrolls[panel_index];
                        (!panel_below_rows(panel, scroll, event.position.y))
                            .then(|| panel_entry_at(panel, scroll, event.position))
                            .flatten()
                    };
                    {
                        let panel = this.panel_mut(panel_index);
                        match index {
                            Some(index) => {
                                if !panel.selection.contains(&index) {
                                    panel.select_only(index);
                                }
                                panel.active = Some(index);
                            }
                            None if !event.modifiers.control && !event.modifiers.shift => {
                                panel.clear_selection();
                            }
                            None => {}
                        }
                    }
                    this.sync_title(window);
                    window.focus(&this.shell.focus, cx);
                    cx.notify();
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                    let scroll_handle = this.shell.list_scrolls[panel_index].clone();
                    let mut band = this.shell.rubbers[panel_index].take();
                    let dragging_band = band.is_some() && event.dragging();
                    if dragging_band {
                        panel_rubber_update(
                            this.panel_mut(panel_index),
                            &mut band,
                            &scroll_handle,
                            event.position,
                        );
                    }
                    this.shell.rubbers[panel_index] = band;
                    if dragging_band {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseUpEvent, _window, cx| {
                    // Нажатие было на пустом месте — щелчок без протяжки
                    // снимает выделение. Если начали на строке, клик обработает
                    // сама строка, и выделение трогать нельзя.
                    let mut band = this.shell.rubbers[panel_index].take();
                    let on_empty = band.as_ref().is_some_and(|band| band.started_on_empty);
                    let panel = this.panel_mut(panel_index);
                    let dragged = panel_rubber_finish(panel, &mut band);
                    if on_empty && !dragged {
                        panel.clear_selection();
                    }
                    cx.notify();
                }),
            )
            // Отпустили за пределами списка — иначе рамка залипла бы.
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _event, _window, cx| {
                    let mut band = this.shell.rubbers[panel_index].take();
                    let _ = panel_rubber_finish(this.panel_mut(panel_index), &mut band);
                    cx.notify();
                }),
            )
            // Файлы из проводника: подсветка при наведении и приём дропа.
            // События даёт платформа (OLE RegisterDragDrop на Windows): Entered
            // создаёт активный drag, Pending двигает его, Submit превращается
            // в mouse-up — без Entered дропа не будет вовсе.
            .on_drop::<ExternalPaths>(cx.listener(
                move |this, paths: &ExternalPaths, window, cx| {
                    this.activate_panel(panel_index);
                    this.sync_title(window);
                    // Перетаскивание из проводника/Finder/Nautilus — это
                    // копирование в папку (Shift — перемещение), а не открытие
                    // пути: одиночную папку тоже копируем. Признак каталога
                    // входящему дропу не нужен — не дёргаем диск ради него.
                    let files: Vec<(PathBuf, bool)> = paths
                        .paths()
                        .iter()
                        .map(|path| (path.clone(), false))
                        .collect();
                    this.drop_files_on_panel(
                        &files,
                        panel_index,
                        window.mouse_position(),
                        window.modifiers().shift,
                        window,
                        cx,
                    );
                    cx.notify();
                },
            ))
            // Внутреннее перетаскивание: файлы из другой панели копируются
            // сюда (Shift — перемещение). Это отдельный тип payload, поэтому
            // не конфликтует с приёмом файлов из проводника.
            .on_drop::<DragFiles>(cx.listener(move |this, payload: &DragFiles, window, cx| {
                this.activate_panel(panel_index);
                this.sync_title(window);
                this.drop_files_on_panel(
                    payload.files.as_slice(),
                    panel_index,
                    window.mouse_position(),
                    window.modifiers().shift,
                    window,
                    cx,
                );
                cx.notify();
            }))
            // Записи, вытащенные из архива: сброс на папку распаковывает
            // именно их, а не весь архив.
            .on_drop::<DragArchive>(cx.listener(move |this, payload: &DragArchive, window, cx| {
                this.activate_panel(panel_index);
                this.sync_title(window);
                this.drop_archive_entries(
                    &payload.archive,
                    payload.entries.as_slice(),
                    payload.encrypted,
                    panel_index,
                    window.mouse_position(),
                    cx,
                );
                cx.notify();
            }))
            .child(
                // Полоса прокрутки лежит поверх списка, а не отдельной колонкой:
                // иначе её фон добавляет к разделителю панелей лишние 13 px и
                // стык выглядит толстым. Тянется она так же — кит синхронизирует
                // её с `UniformListScrollHandle`.
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .child(list)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .w(px(theme::scrollbar_w()))
                            .child(gpui_kit_theme::scrollbar::vertical_scrollbar(
                                &c.palette, &scroll,
                            )),
                    ),
            );

        // Во время правки имени ПКМ не открываем: меню увело бы фокус из поля.
        // Пункты кита строятся на рендере: обработчик ПКМ выше ставит
        // выделение и уведомляет, поэтому к следующему кадру снимок свежий.
        if renaming {
            container.into_any_element()
        } else {
            let entries = self.context_menu(&menu_state);
            let items = menu_items(entries, menu_state);
            gpui_kit_theme::menu::context_menu(cx, container, items).into_any_element()
        }
    }

    /// Строка вида «Список»: плашка типа и имя во всю ширину.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plain_row(
        panel_index: usize,
        data: &RowData,
        index: usize,
        selected: bool,
        current: bool,
        active: bool,
        rename_input: Option<Entity<InputState>>,
        c: &Colors,
        weak: WeakEntity<MainWindow>,
        _cx: &App,
    ) -> impl IntoElement {
        let renaming = rename_input.is_some();
        let full_name = data.name.clone();
        let look = gpui_kit_theme::roles::RowLook {
            cursor: current,
            marked: selected,
            hover: false,
            active,
        };
        let selection_bg = gpui_kit_theme::list::row_background(look, &c.palette);
        let foreground = gpui_kit_theme::list::row_foreground(look, &c.palette);
        let name_color = gpui_kit_theme::list::row_name_foreground(look, &c.palette);
        let hover = gpui_kit_theme::list::row_background(
            gpui_kit_theme::roles::RowLook {
                hover: true,
                ..look
            },
            &c.palette,
        );

        let name_part = match rename_input {
            Some(input) => div()
                .flex_1()
                .min_w(px(0.))
                .child(gpui_kit_theme::field::frameless_input(&input))
                .into_any_element(),
            None => div()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_color(name_color)
                .child(data.name.clone())
                .into_any_element(),
        };

        let mut row = h_flex()
            .id(("plain-row", index * 2 + panel_index))
            .tooltip(move |window, cx| {
                gpui_kit_theme::tooltip::tooltip(full_name.clone()).build(window, cx)
            })
            .items_center()
            .w_full()
            .h(px(theme::row_h()))
            .text_body()
            .line_height(px(theme::row_h()))
            .px_2()
            .gap_2()
            .bg(selection_bg)
            .text_color(foreground)
            .when(!current, |this| this.hover(move |style| style.bg(hover)));

        if !data.in_archive_panel && (data.is_dir || data.is_archive) {
            row = row
                .drag_over::<DragFiles>(|style, _files, _window, cx| {
                    style.bg(Colors::new(cx).drop_target())
                })
                .drag_over::<ExternalPaths>(|style, _paths, _window, cx| {
                    style.bg(Colors::new(cx).drop_target())
                });
        }
        if !data.in_archive_panel && data.is_dir {
            row = row.drag_over::<DragArchive>(|style, _archive, _window, cx| {
                style.bg(Colors::new(cx).drop_target())
            });
        }

        let weak_drag = weak.clone();
        let row = row
            .on_click(move |event, window, cx| {
                // Пока правится имя, клики по строке не трогаем: иначе клик по
                // полю ввода уводил бы фокус и завершал правку.
                if renaming {
                    return;
                }
                let count = event.click_count();
                let modifiers = event.modifiers();
                let dragged = match &event {
                    ClickEvent::Mouse(mouse) => {
                        let dx = f32::from(mouse.up.position.x - mouse.down.position.x);
                        let dy = f32::from(mouse.up.position.y - mouse.down.position.y);
                        dx.abs() > DRAG_THRESHOLD || dy.abs() > DRAG_THRESHOLD
                    }
                    _ => false,
                };
                let _ = weak.update(cx, |this, cx| {
                    this.row_clicked(panel_index, index, modifiers, count, dragged, window, cx);
                });
            })
            .child(entry_icon(
                data.icon.clone(),
                data.is_dir,
                data.is_archive,
                theme::ICON_DETAILS,
                c,
            ))
            .child(name_part);

        // Протяжка за строку: файлы на диске уходят системе, записи архива
        // принимают только наши панели (их сначала надо распаковать).
        if let Some(files) = &data.drag
            && !renaming
        {
            let label = if files.len() > 1 {
                format!("{} объекта", files.len())
            } else {
                data.name.clone()
            };
            let payload = DragFiles {
                label,
                files: files.clone(),
            };
            row.on_drag(payload, move |payload, _offset, _window, cx| {
                let _ = weak_drag.update(cx, |this, cx| {
                    this.activate_panel(panel_index);
                    this.select_for_drag(panel_index, index);
                    cx.notify();
                });
                cx.new(|_| payload.clone())
            })
            .external_drag_payload::<DragFiles>(|payload, _window, _cx| {
                Some(ExternalDragPayload::Files(FileDragPaths::new(
                    payload.files.iter().cloned(),
                )))
            })
        } else if let Some(archive) = &data.archive_drag
            && !renaming
        {
            let label = if archive.entries.len() > 1 {
                format!("{} объекта", archive.entries.len())
            } else {
                data.name.clone()
            };
            let payload = DragArchive {
                label,
                archive: archive.archive.clone(),
                entries: archive.entries.clone(),
                encrypted: archive.encrypted,
            };
            row.on_drag(payload, move |payload, _offset, _window, cx| {
                let _ = weak_drag.update(cx, |this, cx| {
                    this.activate_panel(panel_index);
                    this.select_for_drag(panel_index, index);
                    cx.notify();
                });
                cx.new(|_| payload.clone())
            })
        } else {
            row
        }
    }

    /// Клетка сетки значков: плашка-иконка и имя под ней.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tile_element(
        panel_index: usize,
        data: &RowData,
        index: usize,
        selected: bool,
        current: bool,
        active: bool,
        mode: ViewMode,
        rename_input: Option<Entity<InputState>>,
        c: &Colors,
        weak: WeakEntity<MainWindow>,
        _cx: &App,
    ) -> AnyElement {
        let renaming = rename_input.is_some();
        let full_name = data.name.clone();
        let icon = match mode {
            ViewMode::LargeIcons => theme::ICON_LARGE,
            _ => theme::ICON_SMALL,
        };
        let width = theme::tile_width(mode);
        let look = gpui_kit_theme::roles::RowLook {
            cursor: current,
            marked: selected,
            hover: false,
            active,
        };
        let selection_bg = gpui_kit_theme::list::row_background(look, &c.palette);
        let foreground = gpui_kit_theme::list::row_foreground(look, &c.palette);
        let name_color = gpui_kit_theme::list::row_name_foreground(look, &c.palette);
        let hover = gpui_kit_theme::list::row_background(
            gpui_kit_theme::roles::RowLook {
                hover: true,
                ..look
            },
            &c.palette,
        );

        // Поле ввода в клетке: у мелких значков иконку убираем — поле выше клетки.
        let name_part = match rename_input {
            Some(input) => div()
                .w(px(width - 8.))
                .child(gpui_kit_theme::field::frameless_input(&input))
                .into_any_element(),
            None => div()
                .max_w(px(width - 8.))
                .text_body()
                .text_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_color(name_color)
                .child(data.name.clone())
                .into_any_element(),
        };

        let mut tile = div()
            .id(("tile", index * 2 + panel_index))
            .tooltip(move |window, cx| {
                gpui_kit_theme::tooltip::tooltip(full_name.clone()).build(window, cx)
            })
            .w(px(width))
            .h(px(theme::tile_height(mode)))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(selection_bg)
            .text_color(foreground)
            .when(!current, |this| this.hover(move |style| style.bg(hover)));

        if !data.in_archive_panel && (data.is_dir || data.is_archive) {
            tile = tile
                .drag_over::<DragFiles>(|style, _files, _window, cx| {
                    style.bg(Colors::new(cx).drop_target())
                })
                .drag_over::<ExternalPaths>(|style, _paths, _window, cx| {
                    style.bg(Colors::new(cx).drop_target())
                });
        }
        if !data.in_archive_panel && data.is_dir {
            tile = tile.drag_over::<DragArchive>(|style, _archive, _window, cx| {
                style.bg(Colors::new(cx).drop_target())
            });
        }

        let weak_drag = weak.clone();
        let weak_press = weak.clone();
        let tile = tile.on_click(move |event, window, cx| {
            if renaming {
                return;
            }
            let count = event.click_count();
            let modifiers = event.modifiers();
            let dragged = match &event {
                ClickEvent::Mouse(mouse) => {
                    let dx = f32::from(mouse.up.position.x - mouse.down.position.x);
                    let dy = f32::from(mouse.up.position.y - mouse.down.position.y);
                    dx.abs() > DRAG_THRESHOLD || dy.abs() > DRAG_THRESHOLD
                }
                _ => false,
            };
            let _ = weak.update(cx, |this, cx| {
                this.row_clicked(panel_index, index, modifiers, count, dragged, window, cx);
            });
        });

        // Перетаскивание — только за значок и имя, как в таблице. Пустые поля
        // клетки принадлежат списку: протяжка оттуда строит рамку выделения,
        // а не тащит файл. В крупных значках этих полей больше всего.
        let object = div()
            .id(("tile-object", index * 2 + panel_index))
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .when(!renaming || mode == ViewMode::LargeIcons, |this| {
                this.child(entry_icon(
                    data.icon.clone(),
                    data.is_dir,
                    data.is_archive,
                    icon,
                    c,
                ))
            })
            .child(name_part);

        let object = if let Some(files) = &data.drag
            && !renaming
        {
            let label = if files.len() > 1 {
                format!("{} объекта", files.len())
            } else {
                data.name.clone()
            };
            let payload = DragFiles {
                label,
                files: files.clone(),
            };
            object
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    // Нажатие на объект — клик/перетаскивание, а не рамка.
                    // Останавливаем всплытие, как в таблице: иначе рамка
                    // запускалась бы даже при протяжке файла.
                    if !selected
                        || event.modifiers.control
                        || event.modifiers.shift
                        || event.click_count == 2
                    {
                        let _ = weak_press.update(cx, |this, cx| {
                            this.row_clicked(
                                panel_index,
                                index,
                                event.modifiers,
                                event.click_count,
                                false,
                                window,
                                cx,
                            );
                        });
                    } else {
                        let _ = weak_press.update(cx, |this, cx| {
                            this.activate_panel(panel_index);
                            window.focus(&this.shell.focus, cx);
                        });
                    }
                    cx.stop_propagation();
                })
                .on_drag(payload, move |payload, _offset, _window, cx| {
                    let _ = weak_drag.update(cx, |this, cx| {
                        this.activate_panel(panel_index);
                        this.select_for_drag(panel_index, index);
                        cx.notify();
                    });
                    cx.new(|_| payload.clone())
                })
                .external_drag_payload::<DragFiles>(|payload, _window, _cx| {
                    Some(ExternalDragPayload::Files(FileDragPaths::new(
                        payload.files.iter().cloned(),
                    )))
                })
                .into_any_element()
        } else if let Some(archive) = &data.archive_drag
            && !renaming
        {
            let label = if archive.entries.len() > 1 {
                format!("{} объекта", archive.entries.len())
            } else {
                data.name.clone()
            };
            let payload = DragArchive {
                label,
                archive: archive.archive.clone(),
                entries: archive.entries.clone(),
                encrypted: archive.encrypted,
            };
            object
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    // В архивной панели то же правило: нажатие на объект
                    // выделяет его, протяжка тащит, рамка здесь не заводится.
                    if !selected
                        || event.modifiers.control
                        || event.modifiers.shift
                        || event.click_count == 2
                    {
                        let _ = weak_press.update(cx, |this, cx| {
                            this.row_clicked(
                                panel_index,
                                index,
                                event.modifiers,
                                event.click_count,
                                false,
                                window,
                                cx,
                            );
                        });
                    } else {
                        let _ = weak_press.update(cx, |this, cx| {
                            this.activate_panel(panel_index);
                            window.focus(&this.shell.focus, cx);
                        });
                    }
                    cx.stop_propagation();
                })
                .on_drag(payload, move |payload, _offset, _window, cx| {
                    let _ = weak_drag.update(cx, |this, cx| {
                        this.activate_panel(panel_index);
                        this.select_for_drag(panel_index, index);
                        cx.notify();
                    });
                    cx.new(|_| payload.clone())
                })
                .into_any_element()
        } else {
            object.into_any_element()
        };

        tile.child(object).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::Columns;

    #[test]
    fn narrow_panel_keeps_name_visible() {
        // Половина окна 1000 px: влезают только имя, размер и «Изменён».
        let columns = Columns::for_width(500.);
        assert!(!columns.created);
        assert!(!columns.comment);
        assert!(!columns.dirs);
        assert!(!columns.files);
    }

    #[test]
    fn wide_panel_shows_all_columns() {
        let columns = Columns::for_width(1000.);
        assert!(columns.created);
        assert!(columns.comment);
        assert!(columns.dirs);
        assert!(columns.files);
    }
}
