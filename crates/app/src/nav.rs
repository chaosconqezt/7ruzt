use crate::biz::dialogs::Modal;
use crate::biz::dialogs::RenameEdit;
use crate::biz::dialogs::{PendingNav, PromptAction, PromptDialog};
use crate::biz::ops::{
    ShellVerb, fs_error, name_of, open_failure, path_inside_root, read_archive, read_panel,
};
use crate::input::panel_grid_columns;
use crate::theme;
use crate::theme::load_system_icon;
use crate::window::MainWindow;
use crate::{
    AppContext, Context, Focusable, InputEvent, InputState, Instant, Path, PathBuf, ScrollStrategy,
    Window, WindowExt, check_name, child_prefix, create_empty_file, create_folder, delete_paths,
    is_archive_name, parent_prefix, rename_in,
};

impl MainWindow {
    /// Эффект «список с первой строки» — исполняет shell (ручка в shell).
    pub(crate) fn scroll_panel_to_top(&self, index: usize) {
        self.shell.list_scrolls[index].scroll_to_item(0, ScrollStrategy::Nearest);
    }

    /// Эффект «прокрутить к объекту» — исполняет shell; строку считает biz.
    pub(crate) fn scroll_panel_to_entry(&self, index: usize, entry: usize) {
        let row = self.scroll_row_of(index, entry);
        self.shell.list_scrolls[index].scroll_to_item(row, ScrollStrategy::Nearest);
    }

    /// Строка прокрутки к объекту панели (чистая геометрия — в biz).
    pub(crate) fn scroll_row_of(&self, index: usize, entry: usize) -> usize {
        let panel = &self.state.panels[index];
        let width = f32::from(
            self.shell.list_scrolls[index]
                .0
                .borrow()
                .base_handle
                .bounds()
                .size
                .width,
        );
        panel.scroll_row(entry, width, theme::tile_width(panel.view_mode))
    }

    /// Колонок сетки панели по замеру shell.
    pub(crate) fn panel_columns(&self, index: usize) -> usize {
        let panel = &self.state.panels[index];
        panel_grid_columns(panel, &self.shell.list_scrolls[index])
    }

    /// Асинхронная перезагрузка панели: чтение каталога/архива идёт в фоновом
    /// потоке, результат применяется только если он ещё актуален (поколение).
    /// `then` выполняется на UI-потоке после успешного чтения.
    pub(crate) fn reload_panel(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + Send + 'static,
    ) {
        let panel = &mut self.state.panels[index];
        let (generation, cancel) = panel.prepare_load();
        let path = panel.path.clone();
        cx.spawn(async move |this, cx| {
            let (result, elapsed) = cx
                .background_executor()
                .spawn(async move {
                    let started = Instant::now();
                    let result = read_panel(&path, &cancel);
                    (result, started.elapsed())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.panels[index].reload_gen != generation {
                    return;
                }
                let (ok, warning) = {
                    let panel = &mut this.state.panels[index];
                    panel.apply_read(result, elapsed.as_millis())
                };
                if let Some(warning) = warning {
                    this.state.notice = Some(warning);
                }
                if ok {
                    then(this, cx);
                    this.prefetch_icons(index, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Догружает системные значки текущего уровня в фоне.
    ///
    /// Вызывается после каждого чтения панели, а не в `render`: оболочка
    /// Windows отвечает синхронно, и запрос из кадра подвесил бы окно.
    /// Запросы идемпотентны — готовые и уже заказанные значки пропускаются.
    pub(crate) fn prefetch_icons(&mut self, index: usize, cx: &mut Context<Self>) {
        let panel = &self.state.panels[index];
        let requests =
            self.shell
                .icons
                .requests(panel.entries.as_slice(), &panel.path, panel.is_archive);
        if requests.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    requests
                        .into_iter()
                        .map(|request| {
                            let image = load_system_icon(&request);
                            (request, image)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.shell.icons.complete(results);
                cx.notify();
            });
        })
        .detach();
    }

    /// Действие с окном из контекста без Window (завершение фоновой задачи):
    /// откладываем до конца текущего обновления, иначе окно занято повторно.
    /// Корень окна — обёртка Root кита, поэтому обновляем сущность напрямую,
    /// а не через downcast корневого view.
    pub(crate) fn with_window(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let entity = cx.entity();
        cx.defer(move |cx| {
            if let Some(handle) = cx.active_window() {
                let _ = handle.update(cx, |_root, window, cx| {
                    entity.update(cx, |this, cx| f(this, window, cx));
                });
            }
        });
    }

    /// На уровень вверх. Из корня архива — в каталог, где лежит сам архив,
    /// с выделением на нём. Чтение нового каталога — в фоне.
    pub(crate) fn go_up(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.go_up_target(index)
            && self.workspace_escape(&target)
        {
            self.confirm_workspace_escape(window, cx, PendingNav::GoUp { index }, target);
            return;
        }
        self.go_up_now(index, cx);
    }

    /// Куда приведёт «на уровень вверх»; `None` — уже внутри архива.
    fn go_up_target(&self, index: usize) -> Option<PathBuf> {
        let panel = self.panel(index);
        if panel.is_archive && parent_prefix(&panel.prefix).is_some() {
            return None;
        }
        panel.path.parent().map(Path::to_path_buf)
    }

    pub(crate) fn go_up_now(&mut self, index: usize, cx: &mut Context<Self>) {
        // Что выделить в каталоге, куда возвращаемся (имя папки или архива).
        let mut landed: Option<String> = None;
        let mut needs_reload = false;

        let panel = &mut self.state.panels[index];
        if panel.is_archive {
            match parent_prefix(&panel.prefix) {
                Some(parent) => {
                    let child_part = panel
                        .prefix
                        .strip_prefix(&parent)
                        .unwrap_or(&panel.prefix)
                        .trim_end_matches('/');
                    if !child_part.is_empty() {
                        landed = Some(child_part.to_string());
                    }
                    panel.prefix = parent;
                    panel.clear_selection();
                    panel.rebuild_view();
                }
                None => {
                    if let Some(parent) = panel.path.parent() {
                        landed = panel
                            .path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned());
                        panel.path = parent.to_path_buf();
                        panel.prefix.clear();
                        needs_reload = true;
                    }
                }
            }
        } else if let Some(parent) = panel.path.parent() {
            landed = panel
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            panel.path = parent.to_path_buf();
            needs_reload = true;
        }

        if needs_reload {
            self.reload_panel(index, cx, move |this, cx| {
                match landed {
                    Some(name) => {
                        if let Some(found) = this.state.panels[index].select_by_name(&name) {
                            this.scroll_panel_to_entry(index, found);
                        }
                    }
                    None => this.scroll_panel_to_top(index),
                }
                this.with_window(cx, |this, window, _| this.sync_title(window));
            });
        } else {
            match landed {
                Some(name) => {
                    if let Some(found) = self.state.panels[index].select_by_name(&name) {
                        self.scroll_panel_to_entry(index, found);
                    }
                }
                None => self.scroll_panel_to_top(index),
            }
            self.prefetch_icons(index, cx);
        }
    }

    /// Выход за рабочую папку проекта: небольшое подтверждение, а не запрет.
    pub(crate) fn workspace_escape(&self, target: &Path) -> bool {
        self.state
            .workspace_root
            .as_deref()
            .is_some_and(|root| !path_inside_root(root, target))
    }

    pub(crate) fn confirm_workspace_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        pending: PendingNav,
        target: PathBuf,
    ) {
        let weak = cx.entity().downgrade();
        let target_name = target.display().to_string();
        window.open_alert_dialog(cx, move |alert, _window, _cx| {
            let weak = weak.clone();
            let pending = pending.clone();
            alert
                .title("Вне рабочей папки")
                .description(format!(
                    "«{target_name}» находится за пределами рабочей папки проекта.\n\
                     Это может быть опасно."
                ))
                .ok_text("OK")
                .cancel_text("Остаться")
                .show_cancel(true)
                .on_ok(move |_, _window, cx| {
                    let weak = weak.clone();
                    let pending = pending.clone();
                    let _ = weak.update(cx, |this, cx| {
                        this.state.pending_nav = Some(pending);
                        this.run_pending_nav(cx);
                    });
                    true
                })
        });
    }

    fn run_pending_nav(&mut self, cx: &mut Context<Self>) {
        match self.state.pending_nav.take() {
            Some(PendingNav::GoUp { index }) => self.go_up_now(index, cx),
            Some(PendingNav::GoRoot { index }) => self.go_root_now(index, cx),
            Some(PendingNav::Address { index, raw }) => self.submit_address_now(index, raw, cx),
            None => {}
        }
    }

    /// Переход в корень диска. Для открытого архива — на корень архива.
    pub(crate) fn go_root(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.go_root_target(index)
            && self.workspace_escape(&target)
        {
            self.confirm_workspace_escape(window, cx, PendingNav::GoRoot { index }, target);
            return;
        }
        self.go_root_now(index, cx);
    }

    fn go_root_target(&self, index: usize) -> Option<PathBuf> {
        let panel = self.panel(index);
        if panel.is_archive {
            return None;
        }
        panel.path.ancestors().last().map(Path::to_path_buf)
    }

    pub(crate) fn go_root_now(&mut self, index: usize, cx: &mut Context<Self>) {
        let is_archive = self.panel(index).is_archive;
        if is_archive {
            let panel = &mut self.state.panels[index];
            panel.prefix.clear();
            panel.clear_selection();
            panel.rebuild_view();
            self.prefetch_icons(index, cx);
            return;
        }
        let target = self
            .panel(index)
            .path
            .ancestors()
            .last()
            .map(Path::to_path_buf);
        if let Some(target) = target {
            self.state.panels[index].path = target;
            self.reload_panel(index, cx, |_, _| {});
        }
    }

    /// Вход по Enter / двойному щелчку: каталог — внутрь, файл — открытие.
    ///
    /// Как в 7-Zip FM: Enter на файле архива открывает его так же, как на папке;
    /// обычный файл открывается внешней программой, а внутри архива — сначала
    /// извлекается во временную папку. Что считать архивом, решает ядро
    /// (`is_archive_name`) — по расширению, без чтения заголовка.
    pub(crate) fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel_index = self.state.active_panel;
        let panel = self.active();
        let Some(entry) = panel
            .active
            .or_else(|| panel.selection.iter().next().copied())
            .and_then(|index| panel.entries.get(index).cloned())
        else {
            return;
        };

        if panel.is_archive {
            if entry.is_dir {
                let panel = self.active_mut();
                panel.prefix = child_prefix(&panel.prefix, &entry.name);
                panel.clear_selection();
                panel.rebuild_view();
                self.scroll_panel_to_top(panel_index);
                self.prefetch_icons(panel_index, cx);
            } else {
                let name = format!("{}{}", panel.prefix, entry.name);
                self.open_from_archive(name, window, cx);
            }
            return;
        }

        let next = entry.path_in(&panel.path);
        if entry.is_dir {
            if next.is_dir() {
                self.state.panels[panel_index].path = next;
                self.reload_panel(panel_index, cx, move |this, cx| {
                    this.scroll_panel_to_top(panel_index);
                    this.with_window(cx, |this, window, _| this.sync_title(window));
                });
            }
            return;
        }

        if !next.is_file() {
            return;
        }
        if is_archive_name(&entry.name) {
            self.enter_archive(next, cx);
        } else {
            self.open_entry_with(ShellVerb::Open, window, cx);
        }
    }

    /// Вход в архив в активной панели; листинг читается в фоне. Переезжаем
    /// только после успеха: если 7z файл не принял, панель остаётся в каталоге
    /// и объясняет причину в статус-баре.
    pub(crate) fn enter_archive(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let index = self.state.active_panel;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let panel = &mut self.state.panels[index];
        let (generation, cancel) = panel.begin_load();
        panel.loading = true;
        panel.clear_selection();

        cx.spawn(async move |this, cx| {
            let read_path = path.clone();
            let (result, elapsed) = cx
                .background_executor()
                .spawn(async move {
                    let started = Instant::now();
                    let result = read_archive(&read_path, &cancel);
                    (result, started.elapsed())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.panels[index].reload_gen != generation {
                    return;
                }
                let panel = &mut this.state.panels[index];
                panel.loading = false;
                match result {
                    Ok(listing) => {
                        panel.error = None;
                        panel.path = path;
                        panel.is_archive = true;
                        panel.incomplete = listing.incomplete;
                        panel.prefix.clear();
                        panel.kind = listing.kind;
                        panel.encrypted = listing.encrypted;
                        panel.all_entries = listing.entries;
                        panel.clear_selection();
                        panel.rebuild_view();
                        panel.load_ms = elapsed.as_millis();
                        panel.loaded = true;
                        this.scroll_panel_to_top(index);
                        this.state.notice = listing.incomplete.then(|| {
                            if listing.warnings.trim().is_empty() {
                                "Список архива может быть неполным".to_string()
                            } else {
                                format!("Список архива может быть неполным: {}", listing.warnings)
                            }
                        });
                        this.with_window(cx, |this, window, _| this.sync_title(window));
                        this.prefetch_icons(index, cx);
                    }
                    Err(err) => {
                        this.state.notice = Some(open_failure(&name, &err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Держит заголовок окна в согласии с адресом активной панели: 7-Zip FM показывает путь.
    ///
    /// Вызывать только там, где путь меняется. `SetWindowText` на каждое нажатие
    /// клавиши — это лишний синхронный заход в систему на каждый символ.
    pub(crate) fn sync_title(&mut self, window: &mut Window) {
        let address = self.active().address();
        if self.state.title_cache != address {
            window.set_window_title(&address);
            self.state.title_cache = address;
        }
    }
}

// ── files ──
impl MainWindow {
    /// «Создать папку» / «Создать файл» — диалог с одним полем.
    pub(crate) fn open_prompt(
        &mut self,
        action: PromptAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if self.active().is_archive {
            self.state.notice =
                Some("Внутри архива операции с файлами недоступны: сначала извлеките".to_string());
            return;
        }

        let input = cx.new(|cx| InputState::new(window, cx));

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

    /// F2: переименование прямо в строке списка.
    ///
    /// Как в проводнике: поле появляется на месте подписи, Enter сохраняет,
    /// Escape отменяет, клик в другое место сохраняет. Отдельного окна нет —
    /// человек видит, что именно правит.
    pub(crate) fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if self.active().is_archive {
            self.state.notice =
                Some("Внутри архива операции с файлами недоступны: сначала извлеките".to_string());
            return;
        }

        let panel = self.state.active_panel;
        let cursor = {
            let panel = self.active();
            panel
                .active
                .or_else(|| panel.selection.iter().next().copied())
                .and_then(|index| {
                    panel
                        .entries
                        .get(index)
                        .map(|entry| (index, entry.is_dir, entry.name.clone(), entry.path.clone()))
                })
        };
        let Some((index, is_dir, name, source)) = cursor else {
            self.state.notice = Some("Переименовывать нечего: ничего не выделено".to_string());
            return;
        };

        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));

        // Как в проводнике: у файла выделяем имя без расширения (чтобы сразу
        // можно было печатать новое), у папки — всё имя. Если точки нет или она
        // в начале (`.gitignore`), выделяем целиком.
        let select = if is_dir {
            name.len()
        } else {
            match name.rfind('.') {
                Some(dot) if dot > 0 => dot,
                _ => name.len(),
            }
        };
        input.update(cx, |state, cx| state.set_selected_range(0..select, cx));

        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.submit_rename(cx, false),
            InputEvent::Blur => this.submit_rename(cx, true),
            InputEvent::Change => {
                // Ошибка относилась к прежнему тексту — снимаем, как только
                // человек начал исправлять имя.
                if let Some(edit) = this.state.rename.as_mut()
                    && edit.error.take().is_some()
                {
                    cx.notify();
                }
            }
            _ => {}
        })
        .detach();

        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.state.notice = None;
        self.shell.rename_input = Some(input);
        self.state.rename = Some(RenameEdit {
            panel,
            index,
            original: name,
            source,
            error: None,
        });
    }

    pub(crate) fn submit_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Prompt(mut dialog)) = self.state.modal.take() else {
            return;
        };

        let name = self
            .shell
            .prompt_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        // Маска — не имя файла: check_name к ней не применяется.
        if matches!(
            dialog.action,
            PromptAction::SelectMask | PromptAction::DeselectMask
        ) {
            self.submit_select_mask(dialog, &name);
            return;
        }
        if let Err(err) = check_name(&name) {
            dialog.error = Some(err.to_string());
            self.state.modal = Some(Modal::Prompt(dialog));
            return;
        }

        let path = self.active().path.clone();
        let result = match dialog.action {
            PromptAction::CreateFolder => create_folder(&path, &name).map(|_| "Папка создана"),
            PromptAction::CreateFile => create_empty_file(&path, &name).map(|_| "Файл создан"),
            PromptAction::SelectMask | PromptAction::DeselectMask => {
                unreachable!("маска разобрана выше")
            }
        };

        match result {
            Ok(text) => {
                self.state.notice = Some(format!("{text}: {name}"));
                let index = self.state.active_panel;
                self.reload_panel(index, cx, move |this, _| {
                    if let Some(found) = this.state.panels[index].select_by_name(&name) {
                        this.scroll_panel_to_entry(index, found);
                    }
                });
            }
            Err(err) => {
                // Ошибку показываем в самом диалоге: в статус-баре её не видно.
                dialog.error = Some(fs_error(&err));
                self.state.modal = Some(Modal::Prompt(dialog));
            }
        }
    }

    /// Повторный F2 при переименовании: выделение переключается между именем
    /// без расширения и самим расширением — как в некоторых файловых менеджерах.
    /// У папок и файлов без расширения (включая `.gitignore`) переключать нечего.
    pub(crate) fn toggle_rename_extension(&mut self, cx: &mut Context<Self>) {
        let Some(_edit) = self.state.rename.as_ref() else {
            return;
        };
        let Some(input) = self.shell.rename_input.clone() else {
            return;
        };
        let name = input.read(cx).value().to_string();
        let Some(dot) = name
            .rfind('.')
            .filter(|dot| *dot > 0 && *dot + 1 < name.len())
        else {
            return;
        };
        let stem = 0..dot;
        let extension = dot + 1..name.len();
        let current = input.read(cx).selected_range();
        let next = if current == stem { extension } else { stem };
        input.update(cx, |state, cx| state.set_selected_range(next, cx));
    }

    /// Завершает переименование в строке. Ошибку храним в самом `RenameEdit`
    /// и показываем строкой над списком: поле остаётся редактируемым, а
    /// сообщение не затирается следующим уведомлением статус-бара.
    ///
    /// `via_blur` — сохранение кликом мимо поля: только такой клик должен
    /// проглотить следующее нажатие (индекс строки относится к прежнему списку).
    /// После Enter глотать нечего, а фокус возвращаем списку.
    pub(crate) fn submit_rename(&mut self, cx: &mut Context<Self>, via_blur: bool) {
        let Some(mut edit) = self.state.rename.take() else {
            return;
        };
        edit.error = None;

        let name = self
            .shell
            .rename_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if name == edit.original {
            if !via_blur {
                self.focus_list(cx);
            }
            return;
        }
        if let Err(err) = check_name(&name) {
            edit.error = Some(format!("{err}: {name}"));
            // Поле не бросаем: набранное имя должно остаться editable.
            self.state.rename = Some(edit);
            return;
        }

        let panel = edit.panel;
        let base = self.state.panels[panel].path.clone();
        // У записи каталога есть точный путь; строка `original` — lossy-копия
        // для показа и не годится для не-UTF-8 имён.
        let source = edit
            .source
            .clone()
            .unwrap_or_else(|| base.join(&edit.original));
        match rename_in(&base, &source, &name) {
            Ok(_) => {
                if via_blur {
                    self.state.rename_finished = Some(panel);
                }
                self.state.notice = Some(format!("Переименовано: {name}"));
                self.reload_panel(panel, cx, move |this, cx| {
                    if let Some(found) = this.state.panels[panel].select_by_name(&name) {
                        this.scroll_panel_to_entry(panel, found);
                    }
                    if !via_blur {
                        this.with_window(cx, |this, window, cx| {
                            window.focus(&this.shell.focus, cx)
                        });
                    }
                });
            }
            Err(err) => {
                edit.error = Some(format!("Не получилось: {}", fs_error(&err)));
                self.state.rename = Some(edit);
            }
        }
    }

    /// Фокус списку из контекста без Window (подписка на поле).
    fn focus_list(&self, cx: &mut Context<Self>) {
        self.with_window(cx, |this, window, cx| window.focus(&this.shell.focus, cx));
    }

    /// Del: удаление выделенного — с подтверждением и без корзины.
    ///
    /// Подтверждение — штатный `AlertDialog` кита, а не свой оверлей: так
    /// Escape/Enter и фокус ведёт кит, а модальное состояние окна не нужно.
    pub(crate) fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if self.active().is_archive {
            self.state.notice =
                Some("Внутри архива операции с файлами недоступны: сначала извлеките".to_string());
            return;
        }

        let paths: Vec<PathBuf> = {
            let panel = self.active();
            panel
                .selection
                .iter()
                .filter_map(|index| panel.entries.get(*index))
                .map(|entry| entry.path_in(&panel.path))
                .collect()
        };
        if paths.is_empty() {
            self.state.notice = Some("Ничего не выделено".to_string());
            return;
        }

        let message = if paths.len() == 1 {
            format!(
                "Удалить «{}»?\nОбъект будет удалён безвозвратно: корзина не используется.",
                name_of(&paths[0])
            )
        } else {
            format!(
                "Удалить выделенные объекты ({})?\nБезвозвратно: корзина не используется.",
                paths.len()
            )
        };

        self.state.notice = None;
        let weak = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _window, _cx| {
            let weak = weak.clone();
            let paths = paths.clone();
            alert
                .title("Удаление")
                .description(message.clone())
                .ok_text("Удалить")
                .cancel_text("Отмена")
                .show_cancel(true)
                .on_ok(move |_, _window, cx| {
                    let weak = weak.clone();
                    let paths = paths.clone();
                    let _ = weak.update(cx, |this, cx| this.delete_now(paths, cx));
                    true
                })
        });
    }

    /// Удаляет то, что подтвердили в диалоге (в фоне, чтобы не морозить окно).
    pub(crate) fn delete_now(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // Пока идёт удаление, пользователь может переключить панель — reload
        // должен попасть в ту, откуда удаляли, а не в текущую активную.
        let origin = self.state.active_panel;
        self.state.notice = Some("Удаление…".to_string());
        cx.spawn(async move |this, cx| {
            let summary = cx
                .background_executor()
                .spawn(async move { delete_paths(&paths) })
                .await;

            let _ = this.update(cx, |this, cx| {
                this.state.notice = Some(match (summary.deleted, summary.errors.first()) {
                    (0, Some((path, err))) => {
                        format!("Не удалось удалить «{}»: {}", name_of(path), fs_error(err))
                    }
                    (deleted, Some((path, err))) => format!(
                        "Удалено: {deleted}; ошибка на «{}»: {}",
                        name_of(path),
                        fs_error(err)
                    ),
                    (deleted, None) => format!("Удалено: {deleted}"),
                });
                this.reload_panel(origin, cx, |_, _| {});
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests_nav {
    // Не `super::*`: он тянет макрос `test` из prelude кита, и `#[test]`
    // раскручивается сам в себя до предела рекурсии.
    use crate::biz::panel::Panel;
    use crate::{Arc, BTreeSet, Entry, PathBuf, SortKey};

    fn sample_panel() -> Panel {
        let mut panel = Panel::new(PathBuf::from("."));
        panel.all_entries = [("a.txt", 30), ("b.txt", 10), ("c.txt", 40), ("d.txt", 20)]
            .into_iter()
            .map(|(name, size)| {
                let mut entry = Entry::file(name);
                entry.size = size;
                entry
            })
            .collect();
        panel.rebuild_view();
        panel
    }

    fn names(panel: &Panel) -> Vec<&str> {
        panel
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect()
    }

    #[test]
    fn total_size_is_cached_from_visible_entries() {
        let panel = sample_panel();
        assert_eq!(panel.total_size(), 100);
    }

    #[test]
    fn set_sort_keeps_multiple_selection_and_unselected_cursor() {
        let mut panel = sample_panel();
        panel.selection = Arc::new(BTreeSet::from([0, 2])); // a, c
        panel.active = Some(1); // b, не выделен
        panel.anchor = Some(0); // a

        panel.set_sort(SortKey::Size, true);

        assert_eq!(names(&panel), ["b.txt", "d.txt", "a.txt", "c.txt"]);
        assert_eq!(panel.sort_key, SortKey::Size);
        assert!(panel.sort_asc);
        assert_eq!(*panel.selection, BTreeSet::from([2, 3])); // a, c
        assert_eq!(panel.active, Some(0)); // b
        assert!(!panel.selection.contains(&0));
        assert_eq!(panel.anchor, Some(2)); // a
    }

    #[test]
    fn toggle_sort_keeps_objects_in_both_directions() {
        let mut panel = sample_panel();
        panel.selection = Arc::new(BTreeSet::from([0, 2])); // a, c
        panel.active = Some(1); // b
        panel.anchor = Some(0); // a

        panel.toggle_sort(SortKey::Name);

        assert_eq!(names(&panel), ["d.txt", "c.txt", "b.txt", "a.txt"]);
        assert!(!panel.sort_asc);
        assert_eq!(*panel.selection, BTreeSet::from([1, 3]));
        assert_eq!(panel.active, Some(2));
        assert_eq!(panel.anchor, Some(3));

        panel.toggle_sort(SortKey::Name);

        assert_eq!(names(&panel), ["a.txt", "b.txt", "c.txt", "d.txt"]);
        assert!(panel.sort_asc);
        assert_eq!(*panel.selection, BTreeSet::from([0, 2]));
        assert_eq!(panel.active, Some(1));
        assert_eq!(panel.anchor, Some(0));
    }

    #[test]
    fn toggle_sort_new_key_keeps_unselected_anchor_for_shift_selection() {
        let mut panel = sample_panel();
        panel.toggle_sort(SortKey::Name); // d, c, b, a
        panel.selection = Arc::new(BTreeSet::from([0, 1])); // d, c
        panel.active = Some(2); // b
        panel.anchor = Some(3); // a, не выделен и не совпадает с курсором

        panel.toggle_sort(SortKey::Size);

        assert_eq!(names(&panel), ["b.txt", "d.txt", "a.txt", "c.txt"]);
        assert!(panel.sort_asc);
        assert_eq!(*panel.selection, BTreeSet::from([1, 3])); // d, c
        assert_eq!(panel.active, Some(0)); // b
        assert_eq!(panel.anchor, Some(2)); // a
        panel.extend_selection(0);
        assert_eq!(*panel.selection, BTreeSet::from([0, 1, 2])); // b..a
        assert_eq!(panel.anchor, Some(2));
    }

    #[test]
    fn set_sort_ascending_restores_menu_order_without_selecting_cursor() {
        let mut panel = sample_panel();
        panel.toggle_sort(SortKey::Name); // d, c, b, a
        panel.active = Some(3); // a, пустое выделение и нет якоря

        panel.set_sort(SortKey::Name, true);

        assert_eq!(names(&panel), ["a.txt", "b.txt", "c.txt", "d.txt"]);
        assert!(panel.sort_asc);
        assert!(panel.selection.is_empty());
        assert_eq!(panel.active, Some(0));
        assert_eq!(panel.anchor, None);
    }

    #[test]
    fn sorting_without_cursor_does_not_create_selection() {
        for mut panel in [Panel::new(PathBuf::from(".")), sample_panel()] {
            panel.toggle_sort(SortKey::Name);
            panel.set_sort(SortKey::Size, true);

            assert!(panel.selection.is_empty());
            assert_eq!(panel.active, None);
            assert_eq!(panel.anchor, None);
        }
    }

    #[test]
    fn sorting_archive_uses_visible_names_and_keeps_current_level() {
        let mut panel = Panel::new(PathBuf::from("archive.7z"));
        panel.is_archive = true;
        panel.prefix = "docs/".to_string();
        panel.all_entries = vec![
            Entry::file("docs/b.txt"),
            Entry::file("docs/a.txt"),
            Entry::file("other/a.txt"),
        ];
        panel.rebuild_view();
        panel.selection = Arc::new(BTreeSet::from([0])); // a
        panel.active = Some(1); // b
        panel.anchor = Some(1);

        panel.toggle_sort(SortKey::Name);

        assert_eq!(names(&panel), ["b.txt", "a.txt"]);
        assert_eq!(*panel.selection, BTreeSet::from([1]));
        assert_eq!(panel.active, Some(0));
        assert_eq!(panel.anchor, Some(0));
        assert_eq!(panel.path, PathBuf::from("archive.7z"));
        assert_eq!(panel.prefix, "docs/");
    }

    #[test]
    fn selected_archive_paths_use_current_prefix() {
        let mut panel = Panel::new(PathBuf::from("archive.7z"));
        panel.is_archive = true;
        panel.prefix = "docs/".to_string();
        panel.all_entries = vec![
            Entry::file("docs/a.txt"),
            Entry::file("docs/b.txt"),
            Entry::file("other/c.txt"),
        ];
        panel.rebuild_view();
        panel.selection = Arc::new(BTreeSet::from([1]));

        assert_eq!(panel.selected_paths(), ["docs/b.txt"]);
    }

    #[test]
    fn select_all_inside_archive_folder_does_not_mean_whole_archive() {
        let mut panel = Panel::new(PathBuf::from("archive.7z"));
        panel.is_archive = true;
        panel.prefix = "docs/".to_string();
        panel.all_entries = vec![
            Entry::file("docs/a.txt"),
            Entry::file("docs/b.txt"),
            Entry::file("other/c.txt"),
        ];
        panel.rebuild_view();
        panel.selection = Arc::new(BTreeSet::from([0, 1]));

        assert_eq!(panel.selected_paths(), ["docs/*"]);
    }

    #[test]
    fn select_all_at_archive_root_means_whole_archive() {
        let mut panel = Panel::new(PathBuf::from("archive.7z"));
        panel.is_archive = true;
        panel.all_entries = vec![Entry::file("a.txt"), Entry::file("b.txt")];
        panel.rebuild_view();
        panel.selection = Arc::new(BTreeSet::from([0, 1]));

        assert!(panel.selected_paths().is_empty());
    }
}
