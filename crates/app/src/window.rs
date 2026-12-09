use crate::prelude::*;

actions!(archiver, [SwitchPanel]);
actions!(address, [Complete]);

/// Что делает кнопка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolAction {
    None,
    Add,
    Extract,
    Test,
    Delete,
    Copy,
    Move,
    /// Свойства выделенного объекта — как Alt+Enter.
    Info,
}

/// Открытый модальный диалог.
///
/// Диалоги взаимоисключающие, поэтому одно поле, а не семь `Option`: раньше
/// список «какой диалог открыт» приходилось повторять в `render`, `list` и
/// `handle_key`, и новый диалог легко было забыть в одной из копий.
///
/// Дерево выбора папки (`folder_picker`) сюда не входит: оно открывается
/// **поверх** диалога извлечения или переноса и живёт отдельным слоем.
/// Переименование в строке и окно прогресса — тоже не модалки в этом смысле.
pub(crate) enum Modal {
    Create(CreateDialog),
    Extract(ExtractDialog),
    Test(TestDialog),
    /// Итог проверки: маленькое окно поверх закрывшегося прогресса.
    TestResult(TestResultDialog),
    Open(OpenDialog),
    Hash(HashDialog),
    Prompt(PromptDialog),
    Transfer(TransferDialog),
    /// Тестирование производительности (`7z b`): живой вывод консоли.
    Bench(BenchDialog),
    Notice(String),
    About,
}

/// Как показан список.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewMode {
    LargeIcons,
    SmallIcons,
    List,
    Details,
}

impl ViewMode {
    /// Сетка (несколько колонок) или одна колонка на объект.
    pub(crate) fn is_grid(self) -> bool {
        matches!(self, Self::LargeIcons | Self::SmallIcons)
    }
}

/// Отложенный переход, который ждёт ответа «выйти за рабочую папку?».
#[derive(Clone)]
pub(crate) enum PendingNav {
    /// Backspace / переход на уровень выше.
    GoUp { index: usize },
    /// Переход в корень диска.
    GoRoot { index: usize },
    /// Enter в адресной строке: поле и введённый текст.
    Address {
        index: usize,
        input: Entity<InputState>,
        raw: String,
    },
}

pub(crate) struct MainWindow {
    /// Рабочая папка проекта: выход за неё требует подтверждения.
    pub(crate) workspace_root: Option<PathBuf>,
    /// Куда перейти после подтверждения выхода за рабочую папку.
    pub(crate) pending_nav: Option<PendingNav>,
    /// Панели списка. В обычном режиме видна и активна первая; вторая (F9)
    /// создаётся лениво и живёт, даже когда её скрыли, — как в 7-Zip FM.
    pub(crate) panels: [Panel; 2],
    /// Какую панель слушают клавиши и кнопки: 0 — левая, 1 — правая.
    pub(crate) active_panel: usize,
    /// Показана ли вторая панель (F9).
    pub(crate) two_panel: bool,
    /// Ширина окна на текущем кадре: от неё зависит, какие колонки влезают.
    pub(crate) window_width: f32,
    /// Фокус на списке: без него клавиатура не доходит до окна.
    pub(crate) focus: FocusHandle,
    /// Идущая фоновая операция (распаковка).
    pub(crate) job: Option<Job>,
    /// Завершённая проверка: окно прогресса остаётся под окном итогов,
    /// как в 7-Zip, пока его не закроют. Идущей операцией не считается.
    pub(crate) done_job: Option<Job>,
    /// Задача опроса фонового потока: если её выронить, опрос остановится.
    pub(crate) job_task: Option<Task<()>>,
    /// Последнее сообщение для статус-бара: «готово», «отменено», ошибка.
    pub(crate) notice: Option<String>,
    /// Открытый модальный диалог: создание, извлечение, проверка и прочее.
    pub(crate) modal: Option<Modal>,
    /// Independent family dialog scroll positions for nested layers.
    pub(crate) modal_scroll: ScrollHandle,
    pub(crate) picker_scroll: ScrollHandle,
    pub(crate) progress_scroll: ScrollHandle,
    /// Поле адреса каждой панели. Оно смонтировано всегда, как в 7-Zip FM:
    /// подмена «кнопка → поле» при клике сдвигала текст и выделяла весь путь.
    pub(crate) address_inputs: [Option<Entity<InputState>>; 2],
    /// Какая панель сейчас правит адрес: клавиатура принадлежит её полю.
    pub(crate) address_edit: Option<AddressEdit>,
    /// Выпадающее дерево папок у стрелки адресной строки.
    pub(crate) address_dropdown: Option<AddressDropdown>,
    /// Идёт переименование прямо в строке списка.
    pub(crate) rename: Option<RenameEdit>,
    /// Панель, в которой переименование только что завершилось по потере
    /// фокуса. Клик, который его вызвал, относится к прежнему списку и не
    /// должен менять выделение — но только в этой панели.
    pub(crate) rename_finished: Option<usize>,
    /// Открыто дерево выбора папки.
    pub(crate) folder_picker: Option<FolderPicker>,
    /// Раскрытое меню и его попап. Попап создаётся заново при каждом открытии:
    /// в нём зафиксировано состояние окна (галочки, доступность пунктов).
    pub(crate) open_menu: Option<TopMenu>,
    pub(crate) menu_popup: Option<Entity<PopupMenu>>,
    /// Подписка на закрытие попапа: без неё `open_menu` остался бы висеть.
    pub(crate) menu_subscription: Option<Subscription>,
    /// Подписки на выпадающие списки диалога создания архива. Живут, пока
    /// открыт диалог; при новом открытии заменяются.
    pub(crate) create_select_subscriptions: Vec<Subscription>,
    /// Недавние пути архивов и размеры томов для полей диалога создания.
    pub(crate) create_history: CreateHistory,
    /// Заголовок, который уже стоит в окне — чтобы не звать SetWindowText зря.
    pub(crate) title_cache: String,
    /// Точка отсчёта для меток времени в диагностическом логе.
    pub(crate) clock: Instant,
    /// Когда логировали прошлое нажатие — чтобы видеть паузы между событиями.
    pub(crate) last_key_log: Option<Instant>,
    /// Счётчики кадра и отклика ввода.
    pub(crate) meter: FrameMeter,
    /// Временные папки просмотра файлов из архива: убираются при закрытии окна.
    pub(crate) temp_dirs: Vec<PathBuf>,
    /// Системные значки, общие на обе панели. `Rc`, потому что списки
    /// виртуализированы и строят строки в замыкании без доступа к `self`.
    pub(crate) icons: std::rc::Rc<IconCache>,
    /// Выбранная тема. `System` означает «следить за оформлением ОС».
    pub(crate) theme_pref: ThemePreference,
    /// Выбранный масштаб текста (Малый/Средний/Большой).
    pub(crate) font_scale: FontScale,
    /// Подписка на смену системного оформления. Если её выронить, `System`
    /// перестанет замечать переключение светлой/тёмной темы в ОС.
    pub(crate) theme_subscription: Option<Subscription>,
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
            workspace_root,
            pending_nav: None,
            panels: [Panel::open(path, prefix), second],
            active_panel: 0,
            two_panel: false,
            window_width: 0.,
            focus: cx.focus_handle(),
            job: None,
            done_job: None,
            job_task: None,
            notice: None,
            modal: None,
            modal_scroll: ScrollHandle::new(),
            picker_scroll: ScrollHandle::new(),
            progress_scroll: ScrollHandle::new(),
            address_inputs: [None, None],
            address_edit: None,
            address_dropdown: None,
            rename: None,
            rename_finished: None,
            folder_picker: None,
            open_menu: None,
            menu_popup: None,
            menu_subscription: None,
            create_select_subscriptions: Vec::new(),
            create_history: CreateHistory::default(),
            title_cache: String::new(),
            clock: Instant::now(),
            last_key_log: None,
            meter: FrameMeter::new(),
            // Пробники системных значков чистятся вместе с остальным temp.
            temp_dirs: vec![probe_dir()],
            icons: std::rc::Rc::new(IconCache::new()),
            theme_pref,
            font_scale,
            theme_subscription: None,
        };
        // Уже есть окно — уточняем тему по `window.appearance()`: на Linux
        // оформление платформы до открытия окна может быть ещё неизвестно, и
        // старт получился бы светлым при тёмной ОС. Тот же вызов красит
        // нативный заголовок окна под выбранную тему.
        theme::apply(this.theme_pref, Some(&mut *window), cx);
        // «Системная» тема должна замечать переключение оформления в ОС, пока
        // окно открыто. Если человек выбрал явно светлую/тёмную — не трогаем.
        this.theme_subscription = Some(cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref.follows_system() {
                theme::apply(this.theme_pref, Some(window), cx);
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
        &self.panels[self.active_panel]
    }

    pub(crate) fn active_mut(&mut self) -> &mut Panel {
        &mut self.panels[self.active_panel]
    }

    pub(crate) fn panel(&self, index: usize) -> &Panel {
        &self.panels[index]
    }

    pub(crate) fn panel_mut(&mut self, index: usize) -> &mut Panel {
        &mut self.panels[index]
    }

    /// Сколько панелей видно сейчас.
    pub(crate) fn panel_count(&self) -> usize {
        if self.two_panel { 2 } else { 1 }
    }

    /// Сделать панель активной (без перерисовки: это дело вызывающего).
    pub(crate) fn activate_panel(&mut self, index: usize) {
        self.active_panel = if self.two_panel { index.min(1) } else { 0 };
    }

    /// F9: показать/скрыть вторую панель.
    ///
    /// При включении вторая панель впервые открывается рядом с текущей: если
    /// активна папка — в той же папке, если архив — в папке, где он лежит.
    /// Иначе из архива некуда распаковать, а ради этого режим и включают.
    /// При выключении активной остаётся левая панель, как в 7-Zip FM.
    pub(crate) fn toggle_two_panels(&mut self, cx: &mut Context<Self>) {
        if self.two_panel {
            self.two_panel = false;
            self.active_panel = 0;
        } else {
            self.two_panel = true;
            self.active_panel = 0;
            if !self.panels[1].loaded {
                let start = if self.panels[0].is_archive {
                    self.panels[0]
                        .path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| self.panels[0].path.clone())
                } else {
                    self.panels[0].path.clone()
                };
                self.panels[1] = Panel::open(start, None);
                self.reload_panel(1, cx, |_, _| {});
            }
        }
        cx.notify();
    }

    /// Открыть вторую панель сразу на заданном пути (тестовый `--right=`).
    pub(crate) fn show_second_panel(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.two_panel = true;
        self.active_panel = 0;
        self.panels[1] = Panel::open(path, None);
        self.reload_panel(1, cx, |_, _| {});
        cx.notify();
    }

    /// Alt+Up: открыть текущую папку в другой панели.
    pub(crate) fn mirror_in_other_panel(&mut self, cx: &mut Context<Self>) {
        if !self.two_panel {
            return;
        }
        let other = 1 - self.active_panel;
        let (path, prefix, is_archive) = {
            let panel = self.active();
            (panel.path.clone(), panel.prefix.clone(), panel.is_archive)
        };
        self.panels[other].path = path;
        self.reload_panel(other, cx, move |this, cx| {
            let panel = &mut this.panels[other];
            if is_archive && panel.is_archive {
                panel.prefix = prefix;
                panel.rebuild_view();
            }
            panel.scroll_to_top();
            this.with_window(cx, |this, window, _| this.sync_title(window));
        });
    }

    /// Диагностический лог — только когда задан ARCHIVER_UI_LOG.
    /// Пишется рядом с exe, чтобы человек мог просто прислать файл.
    pub(crate) fn ui_log(&self, line: &str) {
        log(self.clock, line);
    }

    /// Открыт диалог или дерево папок: список не строим, клавиши принадлежат слою.
    pub(crate) fn modal_open(&self) -> bool {
        self.modal.is_some() || self.folder_picker.is_some()
    }

    /// Закрыть открытый диалог. Дерево папок закрывается своим крестиком
    /// или Escape в [`keys`]: оно лежит поверх диалога и живёт отдельно.
    pub(crate) fn close_modal(&mut self) {
        // Бенчмарк держит фоновый 7z: при закрытии гасим процесс, иначе он
        // дожил бы до конца теста вхолостую. Задача опроса дропается с диалогом.
        if let Some(Modal::Bench(dialog)) = &self.modal {
            dialog.cancel.store(true, Ordering::Relaxed);
        }
        self.modal = None;
        self.modal_scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Enter в диалоге подтверждает то, что в нём открыто.
    pub(crate) fn confirm_modal(&mut self, cx: &mut Context<Self>) {
        match self.modal.as_ref() {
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
        let modal = match &self.modal {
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
        let notice = match &self.notice {
            Some(n) => json_str(n),
            None => "null".to_string(),
        };
        let job = match &self.job {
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
        let panel0 = self.panels[0].dump_json();
        let panel1 = self.panels[1].dump_json();
        let rename_selection = match &self.rename {
            Some(edit) => {
                let range = edit.input.read(cx).selected_range();
                format!("[{},{}]", range.start, range.end)
            }
            None => "null".to_string(),
        };
        let address_suggestions = self
            .address_edit
            .as_ref()
            .map(|edit| edit.suggestions.len())
            .unwrap_or(0);
        let address_ghost = self
            .address_edit
            .as_ref()
            .and_then(|edit| completion_ghost(&edit.input.read(cx).value(), &edit.suggestions))
            .map(|ghost| json_str(&ghost))
            .unwrap_or_else(|| "null".to_string());
        let address_value = match &self.address_edit {
            Some(edit) => json_str(&edit.input.read(cx).value()),
            None => "null".to_string(),
        };

        format!(
            "{{\"active_panel\":{},\"two_panel\":{},\"theme\":{},\"font\":{},\"modal\":{},\"has_folder_picker\":{},\"has_rename\":{},\"rename_selection\":{},\"address_edit\":{},\"address_suggestions\":{},\"address_ghost\":{},\"address_value\":{},\"notice\":{},\"job\":{},\"done_progress\":{},\"panels\":[{},{}]}}",
            self.active_panel,
            self.two_panel,
            json_str(self.theme_pref.id()),
            json_str(self.font_scale.as_str()),
            modal,
            self.folder_picker.is_some(),
            self.rename.is_some(),
            rename_selection,
            self.address_edit.is_some(),
            address_suggestions,
            address_ghost,
            address_value,
            notice,
            job,
            self.done_job.is_some(),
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
        for dir in &self.temp_dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl Panel {
    pub(crate) fn dump_json(&self) -> String {
        let path = json_str(&self.path.display().to_string());
        let prefix = json_str(&self.prefix);
        let kind = match &self.kind {
            Some(k) => json_str(k),
            None => "null".to_string(),
        };
        let error = match &self.error {
            Some(e) => json_str(e),
            None => "null".to_string(),
        };
        let sel: Vec<String> = self.selection.iter().map(|i| i.to_string()).collect();
        let active = match self.active {
            Some(a) => a.to_string(),
            None => "null".to_string(),
        };
        let first_names: Vec<String> = self
            .entries
            .iter()
            .take(10)
            .map(|e| json_str(&e.name))
            .collect();

        format!(
            "{{\"path\":{},\"prefix\":{},\"is_archive\":{},\"kind\":{},\"encrypted\":{},\"entries_count\":{},\"selection\":[{}],\"active\":{},\"first_entries\":[{}],\"error\":{},\"loading\":{}}}",
            path,
            prefix,
            self.is_archive,
            kind,
            self.encrypted,
            self.entries.len(),
            sel.join(","),
            active,
            first_names.join(","),
            error,
            self.loading
        )
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c <= '\u{1f}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
// ── panel ──
// Одна панель списка.
//
// Панелей в окне две, и они равноправны: в двухпанельном режиме (F9) любая
// может стать активной (Tab). Поэтому всё, что относится к «где мы и что
// видим», живёт здесь, а не в [`MainWindow`]: путь, содержимое, выделение,
// сортировка, вид, прокрутка и рамка. Глобальное (меню, тулбар, диалоги,
// фоновая операция, статус-бар) остаётся в окне.
pub(crate) struct AddressEdit {
    pub(crate) panel: usize,
    pub(crate) input: Entity<InputState>,
    pub(crate) error: Option<String>,
    /// Подсказки автодополнения: пути и признак каталога.
    pub(crate) suggestions: Vec<(PathBuf, bool)>,
    /// Поколение подсказок: устаревший фоновый листинг не применяется.
    pub(crate) suggestions_gen: u64,
}

impl MainWindow {
    /// Поле адреса панели: создаётся один раз и дальше живёт вместе с окном.
    /// Подписка на события — одна на поле, поэтому Enter/Blur не размножаются
    /// при каждом Ctrl+L.
    pub(crate) fn ensure_address_input(
        &mut self,
        panel: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = self.address_inputs[panel].clone() {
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
        self.address_inputs[panel] = Some(input.clone());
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
            || self.rename.is_some()
            || self.job.as_ref().is_some_and(|job| !job.hidden)
        {
            return;
        }
        self.activate_panel(panel);
        self.address_dropdown = None;
        let input = self.ensure_address_input(panel, window, cx);
        let address = self.panel(panel).address();
        input.update(cx, |state, cx| {
            if state.value() != address {
                state.set_value(address, window, cx);
            }
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.address_edit = Some(AddressEdit {
            panel,
            input,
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
        if self.address_inputs[panel].as_ref() != Some(input) {
            return;
        }
        match event {
            InputEvent::Focus => {
                if self
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| &edit.input == input)
                {
                    return;
                }
                self.activate_panel(panel);
                // Поле могло отстать, пока панель меняла путь без фокуса.
                let address = self.panel(panel).address();
                if input.read(cx).value() != address {
                    input.update(cx, |state, cx| state.set_value(address, window, cx));
                }
                self.address_edit = Some(AddressEdit {
                    panel,
                    input: input.clone(),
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
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| &edit.input == input)
                {
                    self.refresh_address_suggestions(cx);
                }
            }
            InputEvent::PressEnter { .. } => {
                if self
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| &edit.input == input)
                {
                    // Enter принимает бледный хвост и сразу переходит:
                    // набранный наполовину адрес без этого даёт ошибку.
                    let has_ghost = self.address_edit.as_ref().is_some_and(|edit| {
                        completion_ghost(&edit.input.read(cx).value(), &edit.suggestions).is_some()
                    });
                    if has_ghost {
                        self.complete_address(window, cx);
                    }
                    self.submit_address(window, cx);
                }
            }
            InputEvent::Blur => {
                if self
                    .address_edit
                    .as_ref()
                    .is_some_and(|edit| &edit.input == input)
                {
                    self.address_edit = None;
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
        let Some(edit) = self.address_edit.as_mut() else {
            return;
        };
        edit.suggestions_gen = edit.suggestions_gen.wrapping_add(1);
        let generation = edit.suggestions_gen;
        let input = edit.input.clone();
        let panel = edit.panel;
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
                let Some(edit) = this.address_edit.as_mut() else {
                    return;
                };
                if edit.suggestions_gen != generation || edit.input != input {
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
        let Some(edit) = self.address_edit.as_ref() else {
            return;
        };
        if edit.suggestions.is_empty() {
            self.address_edit = None;
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        let value = edit.input.read(cx).value().to_string();
        let Some(ghost) = completion_ghost(&value, &edit.suggestions) else {
            cx.notify();
            return;
        };
        let text = format!("{value}{ghost}");
        let input = edit.input.clone();
        input.update(cx, |state, cx| state.set_value(text, window, cx));
        if let Some(edit) = self.address_edit.as_mut() {
            edit.error = None;
        }
        // set_value не шлёт Change — пересчитываем подсказки сами.
        self.refresh_address_suggestions(cx);
        cx.notify();
    }

    /// Escape в подсказках: сначала убираем бледный хвост, поле остаётся.
    pub(crate) fn dismiss_address_suggestions(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(edit) = self.address_edit.as_mut() else {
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
        let Some(edit) = &self.address_edit else {
            return;
        };
        let index = edit.panel;
        let input = edit.input.clone();
        let raw = edit.input.read(cx).value().trim().to_string();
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
                PendingNav::Address { index, input, raw },
                requested,
            );
            return;
        }
        self.submit_address_now(index, input, raw, cx);
    }

    pub(crate) fn submit_address_now(
        &mut self,
        index: usize,
        input: Entity<InputState>,
        raw: String,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to_address(index, Some(input), raw, cx);
    }

    /// Перейти по адресу в панели `index`. `input` — поле, из которого пришёл
    /// адрес; `None` — переход из выпадающего дерева папок (тогда ошибку видно
    /// в статус-баре, а не под полем).
    pub(crate) fn navigate_to_address(
        &mut self,
        index: usize,
        input: Option<Entity<InputState>>,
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
        let (generation, cancel) = self.panels[index].begin_load();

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
                let still_current = match &input {
                    Some(input) => this
                        .address_edit
                        .as_ref()
                        .is_some_and(|edit| &edit.input == input),
                    None => true,
                };
                if !still_current || this.panels[index].reload_gen != generation {
                    return;
                }
                match result {
                    Ok((path, prefix, read)) => {
                        let panel = &mut this.panels[index];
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
                        panel.scroll_to_top();
                        this.address_edit = None;
                        this.address_dropdown = None;
                        this.notice = warning;
                        this.with_window(cx, |this, window, cx| {
                            this.sync_title(window);
                            window.focus(&this.focus, cx);
                        });
                        this.prefetch_icons(index, cx);
                    }
                    Err(error) => match &input {
                        Some(input) => {
                            if let Some(edit) = &mut this.address_edit
                                && &edit.input == input
                            {
                                edit.error = Some(error);
                            }
                        }
                        None => this.notice = Some(format!("Не удалось открыть: {error}")),
                    },
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

pub(crate) struct Panel {
    pub(crate) path: PathBuf,
    /// Текущий уровень внутри архива: `""`, `"docs/"`, `"docs/img/"`.
    pub(crate) prefix: String,
    /// Полный плоский перечень архива; `entries` — то, что видно на уровне.
    pub(crate) all_entries: Vec<Entry>,
    pub(crate) entries: Arc<Vec<Entry>>,
    /// Сумма размеров файлов в `entries`. Считается при их замене, чтобы
    /// статус-бар не проходил по всему списку на каждой отрисовке.
    total_bytes: u64,
    /// Что выделено. Множественное выделение — как в проводнике.
    /// Arc, чтобы кадр не клонировал всё выделение: рендер берёт клон Arc,
    /// мутации идут через `Arc::make_mut`.
    pub(crate) selection: Arc<BTreeSet<usize>>,
    /// Курсор клавиатуры: Enter и стрелки ходят по нему.
    pub(crate) active: Option<usize>,
    /// Якорь для Shift+клик и Shift+стрелки.
    pub(crate) anchor: Option<usize>,
    pub(crate) sort_key: SortKey,
    pub(crate) sort_asc: bool,
    /// Как показан список: таблица, значки, список (Ctrl+1…4).
    pub(crate) view_mode: ViewMode,
    pub(crate) is_archive: bool,
    /// `true`, если 7z вернул только частичный листинг; защищает изменения от
    /// коллизий, которые могли остаться за пределами полученных записей.
    pub(crate) incomplete: bool,
    pub(crate) kind: Option<String>,
    /// Содержимое архива зашифровано: проверка спросит пароль до запуска.
    pub(crate) encrypted: bool,
    pub(crate) error: Option<String>,
    pub(crate) load_ms: u128,
    /// Прокрутка списка: нужна, чтобы выделение не уезжало за край.
    pub(crate) list_scroll: UniformListScrollHandle,
    /// Идёт протяжка мышью. `None` — кнопка не нажата.
    pub(crate) rubber: Option<RubberBand>,
    /// Панель уже читала содержимое. Вторая панель создаётся лениво: не хочется
    /// на старте второй раз запускать 7z ради скрытого списка.
    pub(crate) loaded: bool,
    /// Идёт фоновое чтение содержимого: список показывает «Загрузка…».
    pub(crate) loading: bool,
    /// Поколение загрузки: каждый новый reload увеличивает счётчик, устаревший
    /// фоновый результат с другим поколением не применяется (гонка навигации).
    pub(crate) reload_gen: u64,
    /// Флаг отмены текущего чтения. Новый reload взводит старый и выдаёт новый,
    /// чтобы листинг огромного архива не висел после смены адреса.
    pub(crate) load_cancel: Arc<AtomicBool>,
    /// Подкаталог архива, который нужно применить после первой загрузки
    /// (стартовый `a.7z\docs` из аргументов).
    pub(crate) pending_prefix: Option<String>,
}

impl Panel {
    /// Панель без чтения содержимого. `path` — куда она посмотрит при `reload`.
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            prefix: String::new(),
            all_entries: Vec::new(),
            entries: Arc::new(Vec::new()),
            total_bytes: 0,
            selection: Arc::new(BTreeSet::new()),
            active: None,
            anchor: None,
            sort_key: SortKey::Name,
            sort_asc: true,
            view_mode: ViewMode::Details,
            is_archive: false,
            incomplete: false,
            kind: None,
            encrypted: false,
            error: None,
            load_ms: 0,
            list_scroll: UniformListScrollHandle::new(),
            rubber: None,
            loaded: false,
            loading: false,
            reload_gen: 0,
            load_cancel: Arc::new(AtomicBool::new(false)),
            pending_prefix: None,
        }
    }

    /// Начинает новую загрузку: старую просим остановиться, новую получает
    /// отдельный флаг. Возвращает поколение и флаг для фонового чтения.
    pub(crate) fn begin_load(&mut self) -> (u64, Arc<AtomicBool>) {
        self.reload_gen = self.reload_gen.wrapping_add(1);
        self.load_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.load_cancel = cancel.clone();
        (self.reload_gen, cancel)
    }

    /// Открыть путь (каталог или архив) и, если задан, подкаталог архива.
    /// Содержимое читается позже в фоне (`reload_panel`): конструктор не должен
    /// морозить окно запуском 7z.
    pub(crate) fn open(path: PathBuf, prefix: Option<String>) -> Self {
        let mut panel = Self::new(path);
        panel.pending_prefix = prefix;
        panel
    }

    pub(crate) fn address(&self) -> String {
        let mut text = encode_address_path(&self.path);
        if self.is_archive {
            if !self.prefix.is_empty() && !text.ends_with(std::path::MAIN_SEPARATOR) {
                text.push(std::path::MAIN_SEPARATOR);
            }
            text.push_str(
                &self
                    .prefix
                    .replace('/', std::path::MAIN_SEPARATOR_STR)
                    .replace('%', "%25"),
            );
        } else if !text.ends_with(std::path::MAIN_SEPARATOR) {
            text.push(std::path::MAIN_SEPARATOR);
        }
        text
    }

    pub(crate) fn total_size(&self) -> u64 {
        self.total_bytes
    }

    /// Заменить видимый список и пересчитать его итоговый размер.
    /// Все пути, которые меняют `entries`, должны идти через этот метод.
    pub(crate) fn set_entries(&mut self, entries: Vec<Entry>) {
        self.total_bytes = entries
            .iter()
            .filter(|entry| !entry.is_dir)
            .map(|entry| entry.size)
            .sum();
        self.entries = Arc::new(entries);
    }

    pub(crate) fn clear_entries(&mut self) {
        self.set_entries(Vec::new());
    }
}

#[cfg(test)]
mod tests_panel {
    // Не `super::*`: он тянет макрос `test` из prelude кита, и `#[test]`
    // раскручивается сам в себя до предела рекурсии.
    use super::json_str;
    use crate::prelude::{Entry, Panel, prefix_exists, resolve_address, temp_open_dir};

    #[test]
    fn json_string_escapes_all_control_characters() {
        let encoded = json_str("tab\tline\nreturn\rnul\0bell\u{0007}");
        assert_eq!(encoded, "\"tab\\tline\\nreturn\\rnul\\u0000bell\\u0007\"");
    }

    #[test]
    fn archive_root_address_roundtrips_without_trailing_separator() {
        let directory = temp_open_dir().unwrap();
        let archive = directory.join("root.7z");
        std::fs::write(&archive, b"archive").unwrap();
        let mut panel = Panel::open(archive.clone(), None);
        panel.is_archive = true;
        let address = panel.address();
        assert_eq!(address, archive.display().to_string());
        let (path, prefix) = resolve_address(&directory, &address).unwrap();
        assert_eq!(path, archive);
        assert!(prefix.is_empty());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn address_roundtrips_non_utf8_path_bytes() {
        // Импорт здесь, а не в общем списке: тест unix-only, и на Windows
        // импорт был бы неиспользован (unused_imports при -D warnings).
        use crate::prelude::encode_address_path;
        use std::os::unix::ffi::OsStringExt as _;

        let directory = temp_open_dir().unwrap();
        let archive = directory.join(std::ffi::OsString::from_vec(b"broken-\xff.7z".to_vec()));
        std::fs::write(&archive, b"archive").unwrap();
        let address = encode_address_path(&archive);
        assert!(address.contains("%FF"));
        let (path, prefix) = resolve_address(&directory, &address).unwrap();
        assert_eq!(path, archive);
        assert!(prefix.is_empty());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn address_roundtrip_resolves_directory() {
        let directory = temp_open_dir().unwrap();
        let panel = Panel::new(directory.clone());
        let (path, prefix) = resolve_address(&panel.path, &panel.address()).unwrap();
        assert_eq!(path, directory.canonicalize().unwrap());
        assert!(prefix.is_empty());
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn relative_address_opens_child_and_invalid_address_is_error() {
        let directory = temp_open_dir().unwrap();
        let child = directory.join("child");
        std::fs::create_dir(&child).unwrap();
        let (path, prefix) = resolve_address(&directory, "child").unwrap();
        assert_eq!(path, child.canonicalize().unwrap());
        assert!(prefix.is_empty());
        // «Копировать как путь» в Проводнике кладёт путь в кавычках.
        let (quoted, _) = resolve_address(&directory, "\"child\"").unwrap();
        assert_eq!(quoted, path);
        assert!(resolve_address(&directory, "").is_err());
        assert!(resolve_address(&directory, "missing").is_err());
        std::fs::remove_dir(child).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn archive_address_splits_prefix_and_validates_it() {
        let directory = temp_open_dir().unwrap();
        let archive = directory.join("a.7z");
        std::fs::write(&archive, b"x").unwrap();
        let (path, prefix) = resolve_address(&directory, "a.7z/docs/img").unwrap();
        assert_eq!(path, archive);
        assert_eq!(prefix, "docs/img");
        let entries = vec![Entry::file("docs/img/logo.png"), Entry::dir("docs")];
        assert!(prefix_exists(&entries, "docs/img"));
        assert!(prefix_exists(&entries, "docs"));
        assert!(!prefix_exists(&entries, "nope"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
