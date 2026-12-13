use crate::archive::{CreateBindings, ExtractBindings};
use crate::biz::dialogs::{AddressEdit, CreateHistory, Modal, ModalKind, PendingNav};
use crate::biz::meter::FrameMeter;
use crate::biz::ops::{
    completion_ghost, list_address_suggestions, prefix_exists, read_panel, resolve_address,
    split_address_hint,
};
use crate::biz::panel::{Panel, json_str};
use crate::biz::state::AppState;
use crate::input::RubberBand;
use crate::theme;
use crate::theme::{FontScale, IconCache, probe_dir};
use crate::{
    App, AppContext, Cell, Context, DialogId, Entity, FocusHandle, InputEvent, InputState, Instant,
    Ordering, Path, PathBuf, ScrollHandle, Subscription, Task, ThemePreference, TreeState,
    UniformListScrollHandle, Window, actions, log, point, px,
};

actions!(archiver, [SwitchPanel]);
actions!(address, [Complete]);

/// GUI-оболочка: все фреймворковые ручки окна.
/// Рендер и обработчики ввода исполняют эффекты состояния через shell:
/// фокус, скролл панелей и диалогов, hosted-окна, поля ввода диалогов.
pub(crate) struct Shell {
    /// Ширина окна на текущем кадре: от неё зависит, какие колонки влезают.
    pub(crate) window_width: f32,
    /// Фокус на списке: без него клавиатура не доходит до окна.
    pub(crate) focus: FocusHandle,
    /// Задача опроса фонового потока: если её выронить, опрос остановится.
    pub(crate) job_task: Option<Task<()>>,
    /// Hosted-диалоги стека фреймворка и их id: `sync_dialogs` в рендере
    /// открывает/закрывает их по состоянию выше (`None` — не открыт).
    pub(crate) progress_dialog: Option<DialogId>,
    pub(crate) modal_dialog: Option<(ModalKind, DialogId)>,
    pub(crate) picker_dialog: Option<DialogId>,
    /// Independent family dialog scroll positions for nested layers.
    pub(crate) modal_scroll: ScrollHandle,
    pub(crate) picker_scroll: ScrollHandle,
    pub(crate) progress_scroll: ScrollHandle,
    /// Поле адреса каждой панели. Оно смонтировано всегда, как в 7-Zip FM:
    /// подмена «кнопка → поле» при клике сдвигала текст и выделяла весь путь.
    pub(crate) address_inputs: [Option<Entity<InputState>>; 2],
    /// Дерево выпадающего списка папок у адресной строки (модель — в state).
    pub(crate) address_tree: Option<Entity<TreeState>>,
    /// Поле ввода переименования в строке списка (модель — в state).
    pub(crate) rename_input: Option<Entity<InputState>>,
    /// Дерево выбора папки (модель — в state).
    pub(crate) picker_tree: Option<Entity<TreeState>>,
    /// Открытое состояние caption-полосы и её попап (живёт в ките).
    pub(crate) caption: gpui_kit_theme::caption::CaptionState,
    /// Подписки на выпадающие списки диалога создания архива. Живут, пока
    /// открыт диалог; при новом открытии заменяются.
    pub(crate) create_select_subscriptions: Vec<Subscription>,
    /// Системные значки, общие на обе панели. `Rc`, потому что списки
    /// виртуализированы и строят строки в замыкании без доступа к `self`.
    pub(crate) icons: std::rc::Rc<IconCache>,
    /// Подписка на смену системного оформления. Если её выронить, `System`
    /// перестанет замечать переключение светлой/тёмной темы в ОС.
    pub(crate) theme_subscription: Option<Subscription>,
    pub(crate) list_scrolls: [UniformListScrollHandle; 2],
    pub(crate) rubbers: [Option<RubberBand>; 2],
    pub(crate) hash_scroll: UniformListScrollHandle,
    pub(crate) job_archive_cache: Cell<Option<(Instant, Option<u64>)>>,
    pub(crate) bench_scroll: UniformListScrollHandle,
    pub(crate) bench_task: Option<Task<()>>,
    pub(crate) create_bindings: Option<CreateBindings>,
    pub(crate) extract_bindings: Option<ExtractBindings>,
    pub(crate) prompt_input: Option<Entity<InputState>>,
    pub(crate) transfer_input: Option<Entity<InputState>>,
    pub(crate) test_password_input: Option<Entity<InputState>>,
    pub(crate) open_password_input: Option<Entity<InputState>>,
}

pub(crate) struct MainWindow {
    pub(crate) state: AppState,
    pub(crate) shell: Shell,
}

impl MainWindow {
    /// `prefix` — открыть архив сразу на подкаталоге (`docs/img`); для каталога игнорируется.
    pub(crate) fn with_prefix(
        path: PathBuf,
        prefix: Option<String>,
        workspace_root: Option<PathBuf>,
        theme_pref: ThemePreference,
        font_scale: FontScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Вторая панель появится по F9: её стартовый путь зависит от того,
        // что открыто сейчас, и вычисляется в [`Self::toggle_two_panels`].
        let second = Panel::new(path.clone());

        let mut this = Self {
            state: AppState {
                workspace_root,
                pending_nav: None,
                panels: [Panel::open(path, prefix), second],
                active_panel: 0,
                two_panel: false,
                job: None,
                done_job: None,
                notice: None,
                modal: None,
                address_edit: None,
                address_dropdown: None,
                folder_picker: None,
                rename_finished: None,
                rename: None,
                create_history: CreateHistory::default(),
                title_cache: String::new(),
                clock: Instant::now(),
                last_key_log: None,
                meter: FrameMeter::new(),
                // Пробники системных значков чистятся вместе с остальным temp.
                temp_dirs: vec![probe_dir()],
                theme_pref,
                large_icons: false,
                font_scale,
                job_retry_dialog: None,
            },
            shell: Shell {
                window_width: 0.,
                focus: cx.focus_handle(),
                job_task: None,
                progress_dialog: None,
                modal_dialog: None,
                picker_dialog: None,
                modal_scroll: ScrollHandle::new(),
                picker_scroll: ScrollHandle::new(),
                progress_scroll: ScrollHandle::new(),
                address_inputs: [None, None],
                address_tree: None,
                rename_input: None,
                picker_tree: None,
                caption: gpui_kit_theme::caption::CaptionState::default(),
                create_select_subscriptions: Vec::new(),
                icons: std::rc::Rc::new(IconCache::new()),
                theme_subscription: None,
                list_scrolls: [
                    UniformListScrollHandle::new(),
                    UniformListScrollHandle::new(),
                ],
                rubbers: [None, None],
                hash_scroll: UniformListScrollHandle::new(),
                job_archive_cache: Cell::new(None),
                bench_scroll: UniformListScrollHandle::new(),
                bench_task: None,
                create_bindings: None,
                extract_bindings: None,
                prompt_input: None,
                transfer_input: None,
                test_password_input: None,
                open_password_input: None,
            },
        };
        // Уже есть окно — уточняем тему по `window.appearance()`: на Linux
        // оформление платформы до открытия окна может быть ещё неизвестно, и
        // старт получился бы светлым при тёмной ОС. Тот же вызов красит
        // нативный заголовок окна под выбранную тему.
        theme::apply(this.state.theme_pref, Some(&mut *window), cx);
        // «Системная» тема должна замечать переключение оформления в ОС, пока
        // окно открыто. Если человек выбрал явно светлую/тёмную — не трогаем.
        this.shell.theme_subscription =
            Some(cx.observe_window_appearance(window, |this, window, cx| {
                if this.state.theme_pref.follows_system() {
                    theme::apply(this.state.theme_pref, Some(window), cx);
                    cx.notify();
                }
            }));
        // Адресные поля живут всё время, а не создаются на клик. Иначе текст
        // прыгал между кнопкой и полем, а каждый вход в правку выделял весь путь.
        this.ensure_address_input(0, window, cx);
        this.ensure_address_input(1, window, cx);
        // Стартовое чтение — в фоне: запуск 7z на большом архиве не должен
        // морозить окно до первого кадра.
        this.reload_panel(0, cx, |_, _| {});
        this
    }

    /// Активная панель: её слушают клавиши, тулбар и меню.
    pub(crate) fn active(&self) -> &Panel {
        &self.state.panels[self.state.active_panel]
    }

    pub(crate) fn active_mut(&mut self) -> &mut Panel {
        &mut self.state.panels[self.state.active_panel]
    }

    pub(crate) fn panel(&self, index: usize) -> &Panel {
        &self.state.panels[index]
    }

    pub(crate) fn panel_mut(&mut self, index: usize) -> &mut Panel {
        &mut self.state.panels[index]
    }

    /// Сколько панелей видно сейчас.
    pub(crate) fn panel_count(&self) -> usize {
        if self.state.two_panel { 2 } else { 1 }
    }

    /// Сделать панель активной (без перерисовки: это дело вызывающего).
    pub(crate) fn activate_panel(&mut self, index: usize) {
        self.state.active_panel = if self.state.two_panel {
            index.min(1)
        } else {
            0
        };
    }

    /// F9: показать/скрыть вторую панель.
    ///
    /// При включении вторая панель впервые открывается рядом с текущей: если
    /// активна папка — в той же папке, если архив — в папке, где он лежит.
    /// Иначе из архива некуда распаковать, а ради этого режим и включают.
    /// При выключении активной остаётся левая панель, как в 7-Zip FM.
    pub(crate) fn toggle_two_panels(&mut self, cx: &mut Context<Self>) {
        if self.state.two_panel {
            self.state.two_panel = false;
            self.state.active_panel = 0;
        } else {
            self.state.two_panel = true;
            self.state.active_panel = 0;
            if !self.state.panels[1].loaded {
                let start = if self.state.panels[0].is_archive {
                    self.state.panels[0]
                        .path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| self.state.panels[0].path.clone())
                } else {
                    self.state.panels[0].path.clone()
                };
                self.state.panels[1] = Panel::open(start, None);
                self.reload_panel(1, cx, |_, _| {});
            }
        }
        cx.notify();
    }

    /// Открыть вторую панель сразу на заданном пути (тестовый `--right=`).
    pub(crate) fn show_second_panel(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.state.two_panel = true;
        self.state.active_panel = 0;
        self.state.panels[1] = Panel::open(path, None);
        self.reload_panel(1, cx, |_, _| {});
        cx.notify();
    }

    /// Alt+Up: открыть текущую папку в другой панели.
    pub(crate) fn mirror_in_other_panel(&mut self, cx: &mut Context<Self>) {
        if !self.state.two_panel {
            return;
        }
        let other = 1 - self.state.active_panel;
        let (path, prefix, is_archive) = {
            let panel = self.active();
            (panel.path.clone(), panel.prefix.clone(), panel.is_archive)
        };
        self.state.panels[other].path = path;
        self.reload_panel(other, cx, move |this, cx| {
            let panel = &mut this.state.panels[other];
            if is_archive && panel.is_archive {
                panel.prefix = prefix;
                panel.rebuild_view();
            }
            this.scroll_panel_to_top(other);
            this.with_window(cx, |this, window, _| this.sync_title(window));
        });
    }

    /// Диагностический лог — только когда задан ARCHIVER_UI_LOG.
    /// Пишется рядом с exe, чтобы человек мог просто прислать файл.
    pub(crate) fn ui_log(&self, line: &str) {
        log(self.state.clock, line);
    }

    /// Открыт диалог или дерево папок: список не строим, клавиши принадлежат слою.
    pub(crate) fn modal_open(&self) -> bool {
        self.state.modal.is_some() || self.state.folder_picker.is_some()
    }

    /// Закрыть открытый диалог. Дерево папок закрывается своим крестиком
    /// или Escape в [`keys`]: оно лежит поверх диалога и живёт отдельно.
    pub(crate) fn close_modal(&mut self) {
        // Бенчмарк держит фоновый 7z: при закрытии гасим процесс, иначе он
        // дожил бы до конца теста вхолостую. Задача опроса дропается с диалогом.
        if let Some(Modal::Bench(dialog)) = &self.state.modal {
            dialog.cancel.store(true, Ordering::Relaxed);
            self.shell.bench_task = None;
        }
        self.state.modal = None;
        self.shell.modal_scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Enter в диалоге подтверждает то, что в нём открыто.
    pub(crate) fn confirm_modal(&mut self, cx: &mut Context<Self>) {
        match self.state.modal.as_ref() {
            Some(Modal::Create(_)) => self.submit_create(cx),
            Some(Modal::Extract(_)) => self.submit_extract(cx),
            Some(Modal::Test(_)) => self.submit_test(cx),
            Some(Modal::TestResult(_)) => self.close_modal(),
            Some(Modal::Open(_)) => self.submit_open_password(cx),
            Some(Modal::Hash(_)) => self.close_modal(),
            Some(Modal::Prompt(_)) => self.submit_prompt(cx),
            Some(Modal::Transfer(_)) => self.submit_transfer(cx),
            // У бенчмарка Enter ничего не подтверждает: прогон идёт сам.
            Some(Modal::Bench(_)) => {}
            Some(Modal::About | Modal::Notice(_)) => self.close_modal(),
            None => {}
        }
    }

    /// Машиночитаемый дамп состояния окна для автоматизированного тестирования.
    pub(crate) fn dump_state(&self, cx: &App) -> String {
        let modal = match &self.state.modal {
            Some(Modal::Create(_)) => "\"create\"",
            Some(Modal::Extract(_)) => "\"extract\"",
            Some(Modal::Test(_)) => "\"test\"",
            Some(Modal::TestResult(_)) => "\"test-result\"",
            Some(Modal::Open(_)) => "\"open\"",
            Some(Modal::Hash(_)) => "\"hash\"",
            Some(Modal::Prompt(_)) => "\"prompt\"",
            Some(Modal::Transfer(_)) => "\"transfer\"",
            Some(Modal::Bench(_)) => "\"bench\"",
            Some(Modal::About) => "\"about\"",
            Some(Modal::Notice(_)) => "\"notice\"",
            None => "null",
        };
        let notice = match &self.state.notice {
            Some(n) => json_str(n),
            None => "null".to_string(),
        };
        let job = match &self.state.job {
            Some(j) => format!(
                "{{\"kind\":{},\"percent\":{},\"item\":{},\"total_files\":{},\"seen_files\":{}}}",
                json_str(j.verb()),
                j.percent,
                json_str(&j.item),
                j.total_files,
                j.seen_files
            ),
            None => "null".to_string(),
        };
        let panel0 = self.state.panels[0].dump_json();
        let panel1 = self.state.panels[1].dump_json();
        let rename_selection = match (&self.state.rename, &self.shell.rename_input) {
            (Some(_edit), Some(input)) => {
                let range = input.read(cx).selected_range();
                format!("[{},{}]", range.start, range.end)
            }
            _ => "null".to_string(),
        };
        let address_suggestions = self
            .state
            .address_edit
            .as_ref()
            .map(|edit| edit.suggestions.len())
            .unwrap_or(0);
        let edit_value = self
            .edit_input()
            .map(|input| input.read(cx).value().to_string());
        let address_ghost = self
            .state
            .address_edit
            .as_ref()
            .zip(edit_value.as_ref())
            .and_then(|(edit, value)| completion_ghost(value, &edit.suggestions))
            .map(|ghost| json_str(&ghost))
            .unwrap_or_else(|| "null".to_string());
        let address_value = match &edit_value {
            Some(value) => json_str(value),
            None => "null".to_string(),
        };

        format!(
            "{{\"active_panel\":{},\"two_panel\":{},\"theme\":{},\"font\":{},\"modal\":{},\"has_folder_picker\":{},\"has_rename\":{},\"rename_selection\":{},\"address_edit\":{},\"address_suggestions\":{},\"address_ghost\":{},\"address_value\":{},\"notice\":{},\"job\":{},\"done_progress\":{},\"panels\":[{},{}]}}",
            self.state.active_panel,
            self.state.two_panel,
            json_str(self.state.theme_pref.id()),
            json_str(self.state.font_scale.as_str()),
            modal,
            self.state.folder_picker.is_some(),
            self.state.rename.is_some(),
            rename_selection,
            self.state.address_edit.is_some(),
            address_suggestions,
            address_ghost,
            address_value,
            notice,
            job,
            self.state.done_job.is_some(),
            panel0,
            panel1
        )
    }

    pub(crate) fn write_dump_state(&self, target: &Path, cx: &App) {
        let json = self.dump_state(cx);
        let _ = std::fs::write(target, json);
    }
}

impl Drop for MainWindow {
    fn drop(&mut self) {
        // Внешняя программа могла оставить файл открытым — тогда папка
        // переживёт окно; это лучше, чем ломать просмотрщик удалением.
        for dir in &self.state.temp_dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl MainWindow {
    /// Поле ввода текущей правки адреса (живёт в shell по индексу панели).
    pub(crate) fn edit_input(&self) -> Option<&Entity<InputState>> {
        let edit = self.state.address_edit.as_ref()?;
        self.shell.address_inputs[edit.panel].as_ref()
    }

    /// Поле адреса панели: создаётся один раз и дальше живёт вместе с окном.
    /// Подписка на события — одна на поле, поэтому Enter/Blur не размножаются
    /// при каждом Ctrl+L.
    pub(crate) fn ensure_address_input(
        &mut self,
        panel: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = self.shell.address_inputs[panel].clone() {
            return input;
        }
        let address = self.panel(panel).address();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(address));
        cx.subscribe_in(
            &input,
            window,
            move |this,
                  input: &Entity<InputState>,
                  event: &InputEvent,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
                this.address_input_event(panel, input, event, window, cx);
            },
        )
        .detach();
        self.shell.address_inputs[panel] = Some(input.clone());
        input
    }

    /// Ctrl+L: сделать панель активной, выделить путь и дать полю фокус.
    /// Обычный клик в поле сюда не попадает — он только ставит каретку.
    pub(crate) fn edit_address(
        &mut self,
        panel: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_open()
            || self.state.rename.is_some()
            || self.state.job.as_ref().is_some_and(|job| !job.hidden)
        {
            return;
        }
        self.activate_panel(panel);
        self.state.address_dropdown = None;
        let input = self.ensure_address_input(panel, window, cx);
        let address = self.panel(panel).address();
        input.update(cx, |state, cx| {
            if state.value() != address {
                state.set_value(address, window, cx);
            }
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.state.address_edit = Some(AddressEdit {
            panel,
            error: None,
            suggestions: Vec::new(),
            suggestions_gen: 0,
        });
        self.refresh_address_suggestions(cx);
        cx.notify();
    }

    fn address_input_event(
        &mut self,
        panel: usize,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shell.address_inputs[panel].as_ref() != Some(input) {
            return;
        }
        match event {
            InputEvent::Focus => {
                if self
                    .state
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| edit.panel == panel)
                {
                    return;
                }
                self.activate_panel(panel);
                // Поле могло отстать, пока панель меняла путь без фокуса.
                let address = self.panel(panel).address();
                if input.read(cx).value() != address {
                    input.update(cx, |state, cx| state.set_value(address, window, cx));
                }
                self.state.address_edit = Some(AddressEdit {
                    panel,
                    error: None,
                    suggestions: Vec::new(),
                    suggestions_gen: 0,
                });
                self.refresh_address_suggestions(cx);
                self.sync_title(window);
                cx.notify();
            }
            InputEvent::Change => {
                if self
                    .state
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| edit.panel == panel)
                {
                    self.refresh_address_suggestions(cx);
                }
            }
            InputEvent::PressEnter { .. } => {
                if self
                    .state
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| edit.panel == panel)
                {
                    // Enter принимает бледный хвост и сразу переходит:
                    // набранный наполовину адрес без этого даёт ошибку.
                    let has_ghost = self.state.address_edit.as_ref().is_some_and(|edit| {
                        completion_ghost(&input.read(cx).value(), &edit.suggestions).is_some()
                    });
                    if has_ghost {
                        self.complete_address(window, cx);
                    }
                    self.submit_address(window, cx);
                }
            }
            InputEvent::Blur => {
                if self
                    .state
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| edit.panel == panel)
                {
                    self.state.address_edit = None;
                    // Недописанный адрес не остаётся в поле: показываем путь панели.
                    let address = self.panel(panel).address();
                    input.update(cx, |state, cx| state.set_value(address, window, cx));
                    cx.notify();
                }
            }
        }
    }

    /// Пересчитывает подсказки адреса в фоне: read_dir на сетевых путях
    /// не должен морозить окно. Устаревшие результаты отбрасываются.
    pub(crate) fn refresh_address_suggestions(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.state.address_edit.as_mut() else {
            return;
        };
        edit.suggestions_gen = edit.suggestions_gen.wrapping_add(1);
        let generation = edit.suggestions_gen;
        let panel = edit.panel;
        let Some(input) = self.shell.address_inputs[panel].clone() else {
            return;
        };
        let value = input.read(cx).value().to_string();
        let base = {
            let panel = self.panel(panel);
            if panel.is_archive {
                panel.path.parent().unwrap_or(&panel.path).to_path_buf()
            } else {
                panel.path.clone()
            }
        };
        cx.spawn(async move |this, cx| {
            let suggestions = cx
                .background_executor()
                .spawn(async move {
                    let (dir, prefix) = split_address_hint(&base, &value);
                    list_address_suggestions(&dir, &prefix)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(edit) = this.state.address_edit.as_mut() else {
                    return;
                };
                if edit.suggestions_gen != generation
                    || this.shell.address_inputs[edit.panel].as_ref() != Some(&input)
                {
                    return;
                }
                edit.suggestions = suggestions;
                cx.notify();
            });
        })
        .detach();
    }

    /// Tab: дополнить набранный адрес бледным хвостом.
    ///
    /// Если подсказок нет — закрываем поле, как раньше. Если есть общий хвост,
    /// он и подставляется; когда совпадения расходятся, Tab берёт первый
    /// вариант. Поле работает как терминал: Tab — дополнить, Enter — перейти.
    pub(crate) fn complete_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.state.address_edit.as_ref() else {
            return;
        };
        if edit.suggestions.is_empty() {
            self.state.address_edit = None;
            window.focus(&self.shell.focus, cx);
            cx.notify();
            return;
        }
        let input = self.shell.address_inputs[edit.panel]
            .as_ref()
            .expect("address edit has its input binding")
            .clone();
        let value = input.read(cx).value().to_string();
        let Some(ghost) = completion_ghost(&value, &edit.suggestions) else {
            cx.notify();
            return;
        };
        let text = format!("{value}{ghost}");
        input.update(cx, |state, cx| state.set_value(text, window, cx));
        if let Some(edit) = self.state.address_edit.as_mut() {
            edit.error = None;
        }
        // set_value не шлёт Change — пересчитываем подсказки сами.
        self.refresh_address_suggestions(cx);
        cx.notify();
    }

    /// Escape в подсказках: сначала убираем бледный хвост, поле остаётся.
    pub(crate) fn dismiss_address_suggestions(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(edit) = self.state.address_edit.as_mut() else {
            return false;
        };
        if edit.suggestions.is_empty() {
            return false;
        }
        edit.suggestions.clear();
        cx.notify();
        true
    }

    fn submit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.state.address_edit else {
            return;
        };
        let index = edit.panel;
        let raw = self.shell.address_inputs[index]
            .as_ref()
            .expect("address edit has its input binding")
            .read(cx)
            .value()
            .trim()
            .to_string();
        let base = {
            let panel = self.panel(index);
            if panel.is_archive {
                panel.path.parent().unwrap_or(&panel.path).to_path_buf()
            } else {
                panel.path.clone()
            }
        };
        let requested = base.join(&raw);
        if self.workspace_escape(&requested) {
            self.confirm_workspace_escape(
                window,
                cx,
                PendingNav::Address { index, raw },
                requested,
            );
            return;
        }
        self.submit_address_now(index, raw, cx);
    }

    pub(crate) fn submit_address_now(&mut self, index: usize, raw: String, cx: &mut Context<Self>) {
        self.navigate_to_address(index, true, raw, cx);
    }

    /// Перейти по адресу в панели `index`. `from_field` — адрес пришёл из
    /// поля ввода панели (ошибку видно под полем); иначе — из выпадающего
    /// дерева папок (тогда ошибку видно в статус-баре).
    pub(crate) fn navigate_to_address(
        &mut self,
        index: usize,
        from_field: bool,
        raw: String,
        cx: &mut Context<Self>,
    ) {
        let base = {
            let panel = self.panel(index);
            if panel.is_archive {
                panel.path.parent().unwrap_or(&panel.path).to_path_buf()
            } else {
                panel.path.clone()
            }
        };
        let sort_key = self.panel(index).sort_key;
        let sort_asc = self.panel(index).sort_asc;
        let view_mode = self.panel(index).view_mode;
        // Новый адрес отменяет незавершённую загрузку этой панели.
        let (generation, cancel) = self.state.panels[index].begin_load();

        // Разбор адреса, чтение и проверка подкаталога — в фоне: на сетевых
        // дисках и больших архивах это заметные блокировки.
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (path, prefix) = resolve_address(&base, &raw)?;
                    let read = read_panel(&path, &cancel)?;
                    if !prefix.is_empty() && !prefix_exists(&read.entries, &prefix) {
                        return Err("Папка внутри архива не найдена".to_string());
                    }
                    Ok((path, prefix, read))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // Поле могло закрыться или смениться — результат не нужен.
                let still_current = if from_field {
                    this.state
                        .address_edit
                        .as_ref()
                        .is_some_and(|edit| edit.panel == index)
                } else {
                    true
                };
                if !still_current || this.state.panels[index].reload_gen != generation {
                    return;
                }
                match result {
                    Ok((path, prefix, read)) => {
                        let panel = &mut this.state.panels[index];
                        let warning = read.warning;
                        panel.path = path;
                        panel.prefix = if prefix.is_empty() {
                            String::new()
                        } else {
                            format!("{prefix}/")
                        };
                        panel.sort_key = sort_key;
                        panel.sort_asc = sort_asc;
                        panel.view_mode = view_mode;
                        panel.is_archive = read.is_archive;
                        panel.incomplete = read.incomplete;
                        panel.kind = read.kind;
                        panel.encrypted = read.encrypted;
                        panel.all_entries = read.entries;
                        panel.error = None;
                        panel.loading = false;
                        panel.loaded = true;
                        panel.clear_selection();
                        panel.rebuild_view();
                        panel.active = (!panel.entries.is_empty()).then_some(0);
                        this.scroll_panel_to_top(index);
                        this.state.address_edit = None;
                        this.state.address_dropdown = None;
                        this.state.notice = warning;
                        this.with_window(cx, |this, window, cx| {
                            this.sync_title(window);
                            window.focus(&this.shell.focus, cx);
                        });
                        this.prefetch_icons(index, cx);
                    }
                    Err(error) => {
                        if from_field {
                            if let Some(edit) = &mut this.state.address_edit
                                && edit.panel == index
                            {
                                edit.error = Some(error);
                            }
                        } else {
                            this.state.notice = Some(format!("Не удалось открыть: {error}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
