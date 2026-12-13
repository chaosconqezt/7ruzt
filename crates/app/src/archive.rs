use crate::biz::dialogs::Modal;
use crate::biz::dialogs::{
    BenchDialog, CreateDialog, ExtractDialog, HashDialog, OpenDialog, TestDialog,
    build_create_request, build_extract_request, build_test_request, extract_target,
    retry_modal_after_finish, validate_create,
};
use crate::biz::job::{
    Job, JobKind, JobMessage, JobOutcome, bench_error, job_finish, job_reloads_panels,
    keep_test_progress, spawn_job, totals_for_entries,
};
use crate::biz::ops::{
    display_path, entry_path_is_safe, fs_error, probe_encrypted, resolve_tool, scan_totals,
    temp_open_dir,
};
use crate::ui::{OVERWRITE_MODES, PATH_FLAT, PATH_MODES, overwrite_index};
use crate::ui_dialog_create::{
    apply_create_block, apply_create_dictionary, apply_create_encryption, apply_create_format,
    apply_create_level, apply_create_method, apply_create_order, apply_create_paths,
    apply_create_threads, archive_stem_range, format_by_index, level_by_index, new_create_select,
    refresh_create_selects,
};
use crate::window::MainWindow;
use crate::{
    App, AppContext, Arc, ArchiveFormat, AtomicBool, BenchOutcome, BenchReport, BlockSize, Context,
    CreatePathMode, Duration, EncryptionMethod, Entity, ExtractRequest, Focusable, HashAlgorithm,
    HashRequest, InputEvent, InputState, Instant, Level, Locator, Ordering, Overwrite, Path,
    PathBuf, PathMode, Progress, ScrollStrategy, SearchableVec, SelectEvent, SelectState,
    UniformListScrollHandle, Window, create, extract, hash_files, parse_bench_output,
    run_benchmark, test_archive,
};

impl MainWindow {
    /// Открывает диалог извлечения с разумными значениями по умолчанию.
    pub(crate) fn open_extract_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let Some(archive) = self.action_archive() else {
            self.state.notice = Some("Откройте архив или выделите файл архива".to_string());
            return;
        };

        // Куда по умолчанию: во второй панели — туда (для этого режим и нужен),
        // иначе рядом с архивом. Подпапку с именем архива 7-Zip предлагает
        // галочкой (в скриншоте — «rox\»), а не зашивает в путь.
        let stem = archive
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unpacked".to_string());
        let other = 1 - self.state.active_panel;
        let two_panel_target = self.state.two_panel && !self.state.panels[other].is_archive;
        let base = if two_panel_target {
            self.state.panels[other].path.clone()
        } else {
            archive
                .parent()
                .map(|path| path.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
        };
        // Поле показывает базовую папку, а галочка добавляет к ней подпапку —
        // как в 7-Zip: на скриншоте путь без «rox\», хотя галочка стоит.
        let subfolder = !two_panel_target;

        // Что именно распаковываем — фиксируем сейчас, а не при подтверждении:
        // выделение за время открытого диалога не должно менять содержимое.
        let entries = if self.active().is_archive {
            self.active().selected_paths()
        } else {
            Vec::new()
        };

        let destination =
            cx.new(|cx| InputState::new(window, cx).default_value(base.display().to_string()));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("пароль")
                .masked(true)
        });

        let paths_select = cx.new(|cx| {
            gpui_kit_theme::select::SelectField::new(window, cx, PATH_MODES.to_vec(), Some(0))
        });
        let overwrite_select = cx.new(|cx| {
            gpui_kit_theme::select::SelectField::new(
                window,
                cx,
                OVERWRITE_MODES
                    .iter()
                    .map(|(_, label)| *label)
                    .collect::<Vec<_>>(),
                Some(overwrite_index(Overwrite::Skip)),
            )
        });

        // События подтверждения эмитит вложенный SelectState фреймворка.
        let paths_state = paths_select.read(cx).state().clone();
        let overwrite_state = overwrite_select.read(cx).state().clone();
        cx.subscribe(
            &paths_state,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(Modal::Extract(dialog)) = &mut this.state.modal
                {
                    dialog.path_mode = if *value == PATH_FLAT {
                        PathMode::Flat
                    } else {
                        PathMode::Full
                    };
                }
                cx.notify();
            },
        )
        .detach();
        cx.subscribe(
            &overwrite_state,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(Modal::Extract(dialog)) = &mut this.state.modal
                    && let Some((mode, _)) =
                        OVERWRITE_MODES.iter().find(|(_, label)| label == value)
                {
                    dialog.overwrite = *mode;
                }
                cx.notify();
            },
        )
        .detach();

        for input in [&destination, &password] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_extract(cx);
                    if this.state.modal.is_none() {
                        window.focus(&this.shell.focus, cx);
                    }
                }
            })
            .detach();
        }

        let focus = destination.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.state.notice = None;
        self.shell.extract_bindings = Some(ExtractBindings {
            destination,
            password,
            paths_select,
            overwrite_select,
        });
        self.state.modal = Some(Modal::Extract(ExtractDialog {
            error: None,
            archive,
            entries,
            // Не перезаписывать — безопасный вариант по умолчанию: клик не должен стирать файлы.
            overwrite: Overwrite::Skip,
            path_mode: PathMode::Full,
            subfolder,
            subfolder_name: stem,
            show_password: false,
        }));
    }

    pub(crate) fn submit_extract(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Extract(mut dialog)) = self.state.modal.take() else {
            return;
        };

        let destination = self
            .shell
            .extract_bindings
            .as_ref()
            .map(|bindings| bindings.destination.read(cx).value().to_string())
            .unwrap_or_default();
        let password = self
            .shell
            .extract_bindings
            .as_ref()
            .map(|bindings| bindings.password.read(cx).value().to_string())
            .unwrap_or_default();

        let target = match extract_target(&dialog, &destination) {
            Ok(target) => target,
            Err(error) => {
                dialog.error = Some(error);
                self.state.modal = Some(Modal::Extract(dialog));
                cx.notify();
                return;
            }
        };

        let request = build_extract_request(&dialog, target, password);
        self.start_extract(request, cx);
        if self.state.job.is_some() {
            self.state.job_retry_dialog = Some(Modal::Extract(dialog));
        } else {
            dialog.error = self.state.notice.clone();
            self.state.modal = Some(Modal::Extract(dialog));
        }
        cx.notify();
    }

    /// Запускает распаковку архива в указанное место.
    ///
    /// Работа идёт в отдельном потоке: 7z на гигабайтах живёт минутами, и морозить
    /// окно на это время нельзя. UI только читает канал опросом.
    pub(crate) fn start_extract(&mut self, request: ExtractRequest, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            return;
        }

        // Имена, которые мы передаём 7z явным фильтром, проверяем сами:
        // traversal и запрещённые имена не должны попасть в аргументы.
        // При полной распаковке (`entries` пуст) разбор путей внутри архива
        // остаётся на 7z — свой листинг ради этого не читаем.
        // «prefix*» — наша маска «всё в подпапке»: проверяем её путь без
        // хвостовой звёздочки.
        if let Some(bad) = request.entries.iter().find(|name| {
            let path = name.strip_suffix('*').unwrap_or(name).trim_end_matches('/');
            !path.is_empty() && !entry_path_is_safe(path)
        }) {
            self.state.notice = Some(format!(
                "Небезопасное имя записи «{bad}»: извлечение отменено"
            ));
            return;
        }

        let target = request.destination.clone();

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let (total_bytes, total_files) = self.archive_totals();
        let receiver = spawn_job(move |send| {
            // Поиск 7z (`7z i`) тоже в фоне: первый запуск не морозит окно.
            let tool = resolve_tool()?;
            let exe = tool.info.exe.clone();
            let utf8 = tool.info.version.supports_utf8_console();
            send(JobMessage::Totals {
                bytes: total_bytes,
                files: total_files,
            });
            let mut progress = |event: Progress| send(JobMessage::Progress(event));
            match extract(&exe, &request, utf8, &flag, &mut progress) {
                Ok(summary) => Ok(JobOutcome {
                    cancelled: summary.cancelled,
                    warnings: summary.warnings,
                }),
                Err(err) => Err(err.to_string()),
            }
        });

        self.state.notice = None;
        self.start_job(JobKind::Extract, target, cancel, receiver, cx);
    }

    /// «Проверить архив»: `7z t`. Обычный архив проверяется сразу, шифрованный —
    /// через диалог пароля: без него 7z пытается читать пароль со stdin, а там `nul`.
    pub(crate) fn test_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let Some(archive) = self.action_archive() else {
            self.state.notice = Some("Откройте архив или выделите файл архива".to_string());
            return;
        };

        // Внутри архива шифрование уже известно из листинга; для файла в папке
        // спрашиваем листинг — это чтение заголовка, а не всего архива, и оно
        // уходит в фон: запуск 7z на UI-потоке морозил бы окно.
        //
        // Выделение и объём фиксируем сейчас: пока идёт проверка шифрования,
        // можно переключиться на другой архив, и его записи сюда попасть не
        // должны.
        let (entries, totals) = {
            let panel = self.active();
            if panel.is_archive && archive == panel.path {
                let entries = panel.selected_paths();
                let totals = self.totals_for(&entries);
                (entries, totals)
            } else {
                (Vec::new(), (0, 0))
            }
        };
        let known = {
            let panel = self.active();
            (panel.is_archive && archive == panel.path).then_some(panel.encrypted)
        };
        match known {
            Some(encrypted) => {
                self.test_after_probe(archive, entries, totals, encrypted, window, cx)
            }
            None => {
                let probe_path = archive.clone();
                cx.spawn(async move |this, cx| {
                    let encrypted = cx
                        .background_executor()
                        .spawn(async move { probe_encrypted(&probe_path) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.with_window(cx, move |this, window, cx| {
                            this.test_after_probe(archive, entries, totals, encrypted, window, cx);
                        });
                    });
                })
                .detach();
            }
        }
    }

    /// Продолжение «Проверить» после того, как шифрование стало известно.
    fn test_after_probe(
        &mut self,
        archive: PathBuf,
        entries: Vec<String>,
        totals: (u64, u64),
        encrypted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if encrypted {
            self.open_test_dialog(archive, entries, totals, window, cx);
        } else {
            self.start_test(archive, entries, totals, None, cx);
        }
    }

    pub(crate) fn open_test_dialog(
        &mut self,
        archive: PathBuf,
        entries: Vec<String>,
        totals: (u64, u64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("пароль")
                .masked(true)
        });

        cx.subscribe(&password, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_test(cx);
            }
        })
        .detach();

        let focus = password.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.state.notice = None;
        self.shell.test_password_input = Some(password);
        self.state.modal = Some(Modal::Test(TestDialog {
            archive,
            entries,
            totals,
        }));
    }

    pub(crate) fn submit_test(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Test(dialog)) = self.state.modal.take() else {
            return;
        };

        let password = self
            .shell
            .test_password_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        self.start_test(
            dialog.archive,
            dialog.entries,
            dialog.totals,
            if password.is_empty() {
                None
            } else {
                Some(password)
            },
            cx,
        );
    }

    /// Проверка целостности архива в фоне: `7z t` пересчитывает CRC всех файлов.
    pub(crate) fn start_test(
        &mut self,
        archive: PathBuf,
        entries: Vec<String>,
        totals: (u64, u64),
        password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            return;
        }

        let request = build_test_request(&archive, entries, password);

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let (total_bytes, total_files) = totals;
        let receiver = spawn_job(move |send| {
            let tool = resolve_tool()?;
            let exe = tool.info.exe.clone();
            let utf8 = tool.info.version.supports_utf8_console();
            send(JobMessage::Totals {
                bytes: total_bytes,
                files: total_files,
            });
            let mut progress = |event: Progress| send(JobMessage::Progress(event));
            match test_archive(&exe, &request, utf8, &flag, &mut progress) {
                Ok(summary) => {
                    send(JobMessage::TestStats(summary.stats));
                    Ok(JobOutcome {
                        cancelled: summary.cancelled,
                        warnings: summary.warnings,
                    })
                }
                Err(err) => Err(err.to_string()),
            }
        });

        self.state.notice = None;
        self.start_job(JobKind::Test, archive, cancel, receiver, cx);
    }

    /// Базовое имя нового архива — одно и то же для диалога и для подписей
    /// контекстного меню («Добавить к "…"»).
    pub(crate) fn default_archive_name(&self) -> String {
        let panel = self.active();
        let single = (panel.selection.len() == 1)
            .then(|| {
                panel
                    .selection
                    .iter()
                    .next()
                    .and_then(|index| panel.entries.get(*index))
            })
            .flatten();

        match single {
            Some(entry) if entry.is_dir => entry.name.clone(),
            Some(entry) => Path::new(&entry.name)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .filter(|stem| !stem.is_empty())
                .unwrap_or_else(|| entry.name.clone()),
            None => panel
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "archive".to_string()),
        }
    }

    /// «Распаковать здесь» / «Распаковать в "имя"»: без диалога, рядом с
    /// архивом. Политика совпадений — `Skip`, чтобы клик по меню не стирал
    /// файлы молча; пароль спрашивает только диалог распаковки.
    pub(crate) fn extract_without_dialog(&mut self, subfolder: bool, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let Some(archive) = self.action_archive() else {
            self.state.notice = Some("Откройте архив или выделите файл архива".to_string());
            return;
        };
        let base = archive
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let target = if subfolder {
            let name = archive
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .filter(|stem| !stem.is_empty())
                .unwrap_or_else(|| "unpacked".to_string());
            base.join(name)
        } else {
            base
        };

        // Внутри архива распаковываем выбранные записи, а не весь архив:
        // этого ждут от «Распаковать» в контекстном меню панели архива.
        let entries = if self.active().is_archive {
            self.active().selected_paths()
        } else {
            Vec::new()
        };

        let mut request = ExtractRequest::new(&archive, &target);
        request.entries = entries;
        request.overwrite = Overwrite::Skip;
        request.path_mode = PathMode::Full;
        self.start_extract(request, cx);
        if self.state.job.is_some() {
            self.state.notice = Some(format!("Распаковка в {}", target.display()));
        }
        cx.notify();
    }

    pub(crate) fn open_create_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if self.active().is_archive {
            self.state.notice = Some("Создание архива доступно из каталога".to_string());
            return;
        }
        if self.active().selection.is_empty() {
            self.state.notice = Some("Выберите файлы или папки для архива".to_string());
            return;
        }

        // Имя по умолчанию — как в 7-Zip: один выделенный объект даёт своё имя
        // (папка — целиком, файл — без расширения), несколько — имя каталога.
        // Иначе архив из выделенной папки назывался бы именем родительской.
        let base = self.default_archive_name();
        let sources: Vec<PathBuf> = {
            let panel = self.active();
            panel
                .selection
                .iter()
                .filter_map(|index| panel.entries.get(*index))
                .map(|entry| entry.path_in(&panel.path))
                .collect()
        };

        let directory = self.active().path.clone();
        let initial_archive = format!("{base}.{}", ArchiveFormat::SevenZip.extension());
        let archive =
            cx.new(|cx| InputState::new(window, cx).default_value(initial_archive.clone()));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("пароль")
                .masked(true)
        });
        let repeat = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("повторите пароль")
                .masked(true)
        });
        let volume = cx.new(|cx| InputState::new(window, cx).placeholder("100m"));
        let params = cx.new(|cx| InputState::new(window, cx).placeholder("например, mt=4"));

        let update_select = new_create_select(Vec::new(), None, window, cx);
        let format_select = new_create_select(Vec::new(), None, window, cx);
        let level_select = new_create_select(Vec::new(), None, window, cx);
        let method_select = new_create_select(Vec::new(), None, window, cx);
        let dictionary_select = new_create_select(Vec::new(), None, window, cx);
        let order_select = new_create_select(Vec::new(), None, window, cx);
        let block_select = new_create_select(Vec::new(), None, window, cx);
        let threads_select = new_create_select(Vec::new(), None, window, cx);
        let memory_select = new_create_select(Vec::new(), None, window, cx);
        let paths_select = new_create_select(Vec::new(), None, window, cx);
        let encryption_select = new_create_select(Vec::new(), None, window, cx);

        // Enter в любом поле подтверждает создание — как в диалогах 7-Zip.
        for input in [&archive, &password, &repeat, &volume, &params] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_create(cx);
                    if this.state.modal.is_none() {
                        window.focus(&this.shell.focus, cx);
                    }
                }
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }

        // Как в 7-Zip: фокус в «Архиве», выделено имя без расширения. Так
        // можно сразу набрать другое имя, не стирая каталог.
        let focus = archive.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let stem = archive_stem_range(&initial_archive);
        archive.update(cx, |state, cx| state.set_selected_range(stem, cx));

        self.ui_log(&format!(
            "add-dialog open selection={} sources={}",
            self.active().selection.len(),
            sources.len()
        ));
        self.state.notice = None;
        let bindings = CreateBindings {
            archive,
            password,
            repeat,
            update_select,
            format_select,
            level_select,
            method_select,
            dictionary_select,
            order_select,
            block_select,
            threads_select,
            memory_select,
            paths_select,
            encryption_select,
            volume,
            params,
        };
        let mut dialog = CreateDialog {
            directory,
            error: None,
            show_password: false,
            format: ArchiveFormat::SevenZip,
            level: Level::NORMAL,
            method: None,
            dictionary: None,
            order: None,
            block_size: BlockSize::Auto,
            threads: None,
            path_mode: CreatePathMode::Relative,
            compress_open: false,
            delete_after: false,
            encryption: EncryptionMethod::Aes256,
            encrypt_names: false,
            archive_dropdown: false,
            volume_dropdown: false,
            sources,
        };
        refresh_create_selects(&mut dialog, &bindings, window, cx);
        self.shell.create_bindings = Some(bindings);
        self.state.modal = Some(Modal::Create(dialog));

        // Смена любого списка пересчитывает «Авто»-подписи. Значения берём
        // по индексу выбранного пункта, а не парсим обратно из подписи:
        // переименование пункта не должно менять смысл выбора.
        let on_format = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.format_select)
            else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.format_select, cx)
                    else {
                        return;
                    };
                    let Some(format) = format_by_index(index) else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal
                        && let Some(bindings) = &this.shell.create_bindings
                    {
                        apply_create_format(dialog, bindings, format, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_level = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.level_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.level_select, cx)
                    else {
                        return;
                    };
                    let Some(level) = level_by_index(index) else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal
                        && let Some(bindings) = &this.shell.create_bindings
                    {
                        apply_create_level(dialog, bindings, level, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_method = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.method_select)
            else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.method_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal
                        && let Some(bindings) = &this.shell.create_bindings
                    {
                        apply_create_method(dialog, bindings, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_dictionary = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.dictionary_select)
            else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.dictionary_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal
                        && let Some(bindings) = &this.shell.create_bindings
                    {
                        apply_create_dictionary(dialog, bindings, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_order = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.order_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.order_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal
                        && let Some(bindings) = &this.shell.create_bindings
                    {
                        apply_create_order(dialog, bindings, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_block = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.block_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.block_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal
                        && let Some(bindings) = &this.shell.create_bindings
                    {
                        apply_create_block(dialog, bindings, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_threads = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.threads_select)
            else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.threads_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal
                        && let Some(bindings) = &this.shell.create_bindings
                    {
                        apply_create_threads(dialog, bindings, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_paths = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.paths_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.paths_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal {
                        apply_create_paths(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_encryption = {
            let Some(select) = self.create_select_ref(cx, |bindings| &bindings.encryption_select)
            else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) =
                        this.create_select_index(|bindings| &bindings.encryption_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.state.modal {
                        apply_create_encryption(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        self.shell.create_select_subscriptions = vec![
            on_format,
            on_level,
            on_method,
            on_dictionary,
            on_order,
            on_block,
            on_threads,
            on_paths,
            on_encryption,
        ];
    }

    /// Вложенный `SelectState` селекта текущего диалога создания. Нужен
    /// только чтобы подписаться на события сразу после создания: привязка
    /// уже лежит в shell.
    fn create_select_ref(
        &self,
        cx: &App,
        select: impl FnOnce(&CreateBindings) -> &CreateSelect,
    ) -> Option<Entity<SelectState<SearchableVec<String>>>> {
        let bindings = self.shell.create_bindings.as_ref()?;
        Some(select(bindings).read(cx).state().clone())
    }

    /// Индекс выбранного пункта в селекте создания. `None` — пункт сброшен
    /// или диалог уже закрыт; это не повод паниковать.
    fn create_select_index(
        &self,
        select: impl FnOnce(&CreateBindings) -> &CreateSelect,
        cx: &App,
    ) -> Option<usize> {
        let bindings = self.shell.create_bindings.as_ref()?;
        select(bindings).read(cx).selected_index(cx)
    }

    /// Вернуть диалог создания с ошибкой. Один путь и один `notify` на все
    /// проверки: иначе забытый вызов оставляет красную строку невидимой.
    fn reject_create(
        &mut self,
        mut dialog: CreateDialog,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        dialog.error = Some(message.into());
        self.state.modal = Some(Modal::Create(dialog));
        cx.notify();
    }

    pub(crate) fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Create(dialog)) = self.state.modal.take() else {
            return;
        };

        let bindings = self.shell.create_bindings.as_ref();
        let archive = bindings
            .map(|bindings| bindings.archive.read(cx).value().to_string())
            .unwrap_or_default();
        let password = bindings
            .map(|bindings| bindings.password.read(cx).value().to_string())
            .unwrap_or_default();
        let repeat = bindings
            .map(|bindings| bindings.repeat.read(cx).value().to_string())
            .unwrap_or_default();
        let volume = bindings
            .map(|bindings| bindings.volume.read(cx).value().to_string())
            .unwrap_or_default();
        let params = bindings
            .map(|bindings| bindings.params.read(cx).value().to_string())
            .unwrap_or_default();

        let destination = match validate_create(&dialog, &archive, &password, &repeat) {
            Ok(destination) => destination,
            Err(error) => return self.reject_create(dialog, error, cx),
        };

        self.ui_log(&format!(
            "create archive={} sources=[{}]",
            destination.display(),
            dialog
                .sources
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let request =
            match build_create_request(&dialog, destination.clone(), password, &volume, &params) {
                Ok(request) => request,
                Err(error) => return self.reject_create(dialog, error, cx),
            };

        // История полей — только после успешной проверки: неудачная попытка
        // не должна засорять список.
        self.state
            .create_history
            .remember_archive(&display_path(&destination));
        self.state.create_history.remember_volume(&volume);

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let receiver = spawn_job(move |send| {
            let tool = resolve_tool()?;
            let exe = tool.info.exe.clone();
            let utf8 = tool.info.version.supports_utf8_console();
            // Объём считаем здесь же, в фоне: обход большого дерева на UI-потоке
            // заморозил бы окно, а 7z всё равно пройдёт по тем же каталогам.
            let (bytes, files) = scan_totals(&request.sources, &flag);
            send(JobMessage::Totals { bytes, files });
            let mut progress = |event: Progress| send(JobMessage::Progress(event));
            match create(&exe, &request, utf8, &flag, &mut progress) {
                Ok(summary) => Ok(JobOutcome {
                    cancelled: summary.cancelled,
                    warnings: summary.warnings,
                }),
                Err(err) => Err(err.to_string()),
            }
        });

        self.start_job(JobKind::Create, destination, cancel, receiver, cx);
        if self.state.job.is_some() {
            self.state.job_retry_dialog = Some(Modal::Create(dialog));
        }
        cx.notify();
    }

    /// Enter/F3 на файле внутри архива: извлечение во временную папку и открытие
    /// ассоциированной программой, как в 7-Zip FM. Шифрованный архив сначала
    /// спрашивает пароль — без него 7z полез бы читать его со stdin.
    pub(crate) fn open_from_archive(
        &mut self,
        entry: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        // Имя записи приходит из чужого файла: `../` и ему подобные не должны
        // уводить извлечение за пределы временной папки.
        if !entry_path_is_safe(&entry) {
            self.state.notice = Some(format!("Небезопасное имя в архиве: «{entry}»"));
            return;
        }
        let archive = self.active().path.clone();
        if self.active().encrypted {
            self.open_password_dialog(archive, entry, window, cx);
        } else {
            self.start_open_extract(archive, entry, None, cx);
        }
    }

    pub(crate) fn open_password_dialog(
        &mut self,
        archive: PathBuf,
        entry: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("пароль")
                .masked(true)
        });

        cx.subscribe(&password, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_open_password(cx);
            }
        })
        .detach();

        let focus = password.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.state.notice = None;
        self.shell.open_password_input = Some(password);
        self.state.modal = Some(Modal::Open(OpenDialog { archive, entry }));
    }

    pub(crate) fn submit_open_password(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Open(dialog)) = self.state.modal.take() else {
            return;
        };
        let password = self
            .shell
            .open_password_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        self.start_open_extract(
            dialog.archive,
            dialog.entry,
            (!password.is_empty()).then_some(password),
            cx,
        );
    }

    /// Извлекает одну запись архива во временную папку; по готовности
    /// `finish_job` откроет её оболочкой (`Job::open_after`).
    pub(crate) fn start_open_extract(
        &mut self,
        archive: PathBuf,
        entry: String,
        password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            return;
        }

        let dir = match temp_open_dir() {
            Ok(dir) => dir,
            Err(err) => {
                self.state.notice = Some(format!(
                    "Не удалось создать временную папку: {}",
                    fs_error(&err)
                ));
                return;
            }
        };
        // Папку убираем при закрытии окна даже если извлечение упадёт.
        self.state.temp_dirs.push(dir.clone());
        let open_path = dir.join(&entry);

        let (total_bytes, total_files) =
            if self.active().is_archive && self.active().path == archive {
                self.totals_for(std::slice::from_ref(&entry))
            } else {
                (0, 0)
            };

        let mut request = ExtractRequest::new(&archive, &dir);
        request.entries = vec![entry];
        request.password = password;

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let receiver = spawn_job(move |send| {
            let tool = resolve_tool()?;
            let exe = tool.info.exe.clone();
            let utf8 = tool.info.version.supports_utf8_console();
            send(JobMessage::Totals {
                bytes: total_bytes,
                files: total_files,
            });
            let mut progress = |event: Progress| send(JobMessage::Progress(event));
            match extract(&exe, &request, utf8, &flag, &mut progress) {
                Ok(summary) => Ok(JobOutcome {
                    cancelled: summary.cancelled,
                    warnings: summary.warnings,
                }),
                Err(err) => Err(err.to_string()),
            }
        });

        self.state.notice = None;
        self.start_job(JobKind::Open, archive, cancel, receiver, cx);
        if let Some(job) = &mut self.state.job {
            job.open_after = vec![open_path];
        }
    }

    /// «Файл → CRC»: контрольные суммы выделенных файлов (`7z h`) в фоне.
    ///
    /// Внутри архива не работаем: `7z h` считает файлы на диске, для содержимого
    /// архива пришлось бы сначала извлекать — это отдельное решение.
    pub(crate) fn start_hash(&mut self, algorithm: HashAlgorithm, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let paths: Vec<PathBuf> = {
            let panel = self.active();
            if panel.is_archive {
                self.state.notice =
                    Some("Контрольные суммы доступны для файлов в каталоге".to_string());
                return;
            }
            // Нет выделения — считаем файл под курсором, как 7-Zip FM.
            let indices: Vec<usize> = if panel.selection.is_empty() {
                panel.active.into_iter().collect()
            } else {
                panel.selection.iter().copied().collect()
            };
            indices
                .iter()
                .filter_map(|index| panel.entries.get(*index))
                .map(|entry| entry.path_in(&panel.path))
                .collect()
        };
        if paths.is_empty() {
            self.state.notice = Some("Выделите файлы для подсчёта сумм".to_string());
            return;
        }

        let request = HashRequest::new(algorithm, paths);
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let receiver = spawn_job(move |send| {
            let tool = resolve_tool()?;
            let exe = tool.info.exe.clone();
            let utf8 = tool.info.version.supports_utf8_console();
            let (bytes, files) = scan_totals(&request.paths, &flag);
            send(JobMessage::Totals { bytes, files });
            let mut progress = |event: Progress| send(JobMessage::Progress(event));
            match hash_files(&exe, &request, utf8, &flag, &mut progress) {
                Ok(summary) => {
                    send(JobMessage::Hashes(summary.report));
                    Ok(JobOutcome {
                        cancelled: summary.cancelled,
                        warnings: summary.warnings,
                    })
                }
                Err(err) => Err(err.to_string()),
            }
        });

        self.state.notice = None;
        let target = self.active().path.clone();
        self.start_job(JobKind::Hash, target, cancel, receiver, cx);
    }
}

/// Выпадающий список диалога создания архива. Варианты — строки, потому что
/// числа и размеры с единицами («256 MB») приходят из core.
pub(crate) type CreateSelect = Entity<gpui_kit_theme::select::SelectField<String>>;

/// GUI-привязка диалога создания: поля ввода и селекты живут здесь, а не в
/// модели (`biz::dialogs::CreateDialog`). Submit читает значения из
/// привязки, подписки селектов синхронизируют доменные поля модели.
pub(crate) struct CreateBindings {
    /// Полный путь нового архива — одно поле, как в 7-Zip.
    pub(crate) archive: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
    /// Повтор пароля: 7-Zip не даёт создать архив, если строки расходятся.
    pub(crate) repeat: Entity<InputState>,
    pub(crate) update_select: CreateSelect,
    pub(crate) format_select: CreateSelect,
    pub(crate) level_select: CreateSelect,
    pub(crate) method_select: CreateSelect,
    pub(crate) dictionary_select: CreateSelect,
    pub(crate) order_select: CreateSelect,
    pub(crate) block_select: CreateSelect,
    pub(crate) threads_select: CreateSelect,
    /// Показывается, но выключен: лимит памяти пока оставляем 7z.
    pub(crate) memory_select: CreateSelect,
    pub(crate) paths_select: CreateSelect,
    pub(crate) encryption_select: CreateSelect,
    pub(crate) volume: Entity<InputState>,
    /// Дополнительные параметры метода (`-m…`), как поле «Параметры».
    pub(crate) params: Entity<InputState>,
}

/// Список вариантов в выпадающем списке диалога извлечения.
pub(crate) type ExtractSelect = Entity<gpui_kit_theme::select::SelectField<&'static str>>;

/// GUI-привязка диалога извлечения: поле назначения, пароль и селекты.
pub(crate) struct ExtractBindings {
    pub(crate) destination: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
    /// Варианты «Полные пути / Без путей» и режим перезаписи.
    pub(crate) paths_select: ExtractSelect,
    pub(crate) overwrite_select: ExtractSelect,
}

impl MainWindow {
    pub(crate) fn cancel_job(&mut self) {
        if let Some(job) = &mut self.state.job {
            job.cancel.store(true, Ordering::Relaxed);
            // Окно прогресса закрываем, как 7-Zip: итог придёт в статус-бар.
            job.hidden = true;
            self.state.notice = Some("Отмена…".to_string());
        }
    }

    /// «Фон»: окно прогресса убираем, работа продолжается, статус-бар виден.
    pub(crate) fn job_to_background(&mut self) {
        if let Some(job) = &mut self.state.job {
            job.hidden = true;
        }
    }

    /// Объём работы для окна прогресса при распаковке и проверке.
    ///
    /// Считаем по полному листингу: выделенный каталог тянет за собой детей,
    /// поэтому сравниваем с префиксом, а не только с самим именем. В каталоге
    /// (архив ещё не открыт) объём неизвестен — окно покажет проценты без байтов.
    pub(crate) fn archive_totals(&self) -> (u64, u64) {
        let panel = self.active();
        if !panel.is_archive {
            return (0, 0);
        }
        self.totals_for(&panel.selected_paths())
    }

    /// Объём работы по явным путям внутри архива; пусто — весь архив.
    /// Выделенный каталог тянет за собой детей, поэтому сравниваем и с префиксом.
    pub(crate) fn totals_for(&self, selected: &[String]) -> (u64, u64) {
        totals_for_entries(&self.active().all_entries, selected)
    }

    /// Общая часть запуска фоновой операции: состояние задачи плюс опрос канала.
    pub(crate) fn start_job(
        &mut self,
        kind: JobKind,
        target: PathBuf,
        cancel: Arc<AtomicBool>,
        receiver: std::sync::mpsc::Receiver<JobMessage>,
        cx: &mut Context<Self>,
    ) {
        // Новая операция заменяет оставленное окно прошлой проверки.
        self.state.done_job = None;
        self.state.job = Some(Job {
            kind,
            cancel,
            percent: 0,
            item: String::new(),
            target,
            started: Instant::now(),
            total_bytes: 0,
            total_files: 0,
            seen_files: 0,
            hidden: false,
            open_after: Vec::new(),
            hashes: None,
            test_stats: None,
            done_elapsed: None,
        });

        self.shell.job_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let mut finished = false;
                let mut updated = false;
                // Канал закрылся, а значит фоновый поток упал или завершился, не прислав
                // результат. Без этого флага цикл крутился бы вечно каждые 100 мс.
                let mut disconnected = false;

                loop {
                    match receiver.try_recv() {
                        Ok(JobMessage::Progress(Progress::Percent(value))) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.state.job {
                                    job.percent = value;
                                }
                            });
                        }
                        Ok(JobMessage::Progress(Progress::Item(name))) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.state.job {
                                    job.item = name;
                                    // 7z с `-bb1` называет каждый файл: считаем их,
                                    // иначе «Файлов» в окне показывать нечего.
                                    job.seen_files += 1;
                                }
                            });
                        }
                        Ok(JobMessage::Totals { bytes, files }) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.state.job {
                                    job.total_bytes = bytes;
                                    job.total_files = files;
                                }
                            });
                        }
                        Ok(JobMessage::Hashes(report)) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.state.job {
                                    job.hashes = Some(report);
                                }
                            });
                        }
                        Ok(JobMessage::TestStats(stats)) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.state.job {
                                    job.test_stats = Some(stats);
                                }
                            });
                        }
                        Ok(JobMessage::Done(result)) => {
                            finished = true;
                            updated = true;
                            let _ = this.update(cx, |this, cx| this.finish_job(result, cx));
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }

                if disconnected && !finished {
                    // Поток умер молча — показываем это как ошибку, а не висим.
                    let _ = this.update(cx, |this, cx| {
                        this.finish_job(
                            Err("фоновый поток завершился без результата".to_string()),
                            cx,
                        );
                    });
                    break;
                }

                if updated {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }

                if finished {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
        }));
    }

    pub(crate) fn finish_job(
        &mut self,
        result: Result<JobOutcome, String>,
        cx: &mut Context<Self>,
    ) {
        let mut job = self.state.job.take();
        let retry_dialog = retry_modal_after_finish(
            self.state.job_retry_dialog.take(),
            result.as_ref().err().map(|error| error.as_str()),
        );
        let kind = job.as_ref().map(|job| job.kind).unwrap_or(JobKind::Extract);
        let open_after = job
            .as_mut()
            .map(|job| std::mem::take(&mut job.open_after))
            .unwrap_or_default();
        let hashes = job.as_mut().and_then(|job| job.hashes.take());
        let test_stats = job.as_mut().and_then(|job| job.test_stats.take());

        let keep_progress =
            keep_test_progress(kind, &result, job.as_ref().is_some_and(|job| job.hidden));
        if keep_progress && let Some(mut job) = job {
            job.percent = 100;
            job.done_elapsed = Some(job.started.elapsed());
            self.state.done_job = Some(job);
        }

        let finish = job_finish(
            kind,
            &result,
            self.state.modal.is_some(),
            hashes,
            test_stats,
        );
        self.state.notice = Some(match finish.notice {
            Some(notice) => notice,
            // Успешное открытие файла: текст даёт открытие извлечённого.
            None => match &result {
                Ok(outcome) => self.open_extracted(&open_after, outcome),
                Err(_) => String::new(),
            },
        });
        if let Some(test_result) = finish.test_result
            && self.state.modal.is_none()
        {
            self.state.modal = Some(Modal::TestResult(test_result));
        }
        if let Some(report) = finish.hash {
            self.shell
                .hash_scroll
                .scroll_to_item(0, ScrollStrategy::Nearest);
            self.state.modal = Some(Modal::Hash(HashDialog {
                report,
                selected: 0,
            }));
        }

        if let Some(dialog) = retry_dialog
            && self.state.modal.is_none()
        {
            self.state.modal = Some(dialog);
        }
        if self.state.modal.is_some() {
            self.state.address_edit = None;
        }

        // После создания/обновления архива, распаковки или копирования/перемещения
        // списки обеих панелей перечитываются: файлы могли появиться или удалиться.
        // Чтение — в фоне, окно не морозит даже большой сетевой папкой.
        if job_reloads_panels(kind) {
            let active = self.state.active_panel;
            self.reload_panel(active, cx, |_, _| {});
            if let Some(other) = self.state.two_panel.then_some(1 - active)
                && self.state.panels[other].loaded
            {
                self.reload_panel(other, cx, |_, _| {});
            }
        }
        cx.notify();
    }
}

// ── bench ──
pub(crate) enum BenchEvent {
    /// Очередная строка вывода 7z (шапка, строка таблицы, итог).
    Line(String),
    /// Пргон завершился: результат или ошибка запуска.
    Done(Result<BenchOutcome, String>),
}

impl MainWindow {
    /// «Сервис → Тестирование производительности»: открыть окно и запустить прогон.
    pub(crate) fn open_bench(&mut self, cx: &mut Context<Self>) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        self.start_bench(cx);
    }

    /// «Стоп»: убить текущий 7z. Окно перестанет быть «идущим», когда придёт
    /// `Done` — до этого момента флаг только просит процесс завершиться.
    pub(crate) fn stop_bench(&mut self, cx: &mut Context<Self>) {
        if let Some(Modal::Bench(dialog)) = &mut self.state.modal {
            dialog.cancel.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    /// Запускает `7z b` в фоне и опрашивает канал строк раз в 250 мс.
    ///
    /// Повторный вызов (кнопка «Перезапуск») гасит прошлый прогон прежде, чем
    /// заменить диалог: старая задача опроса дропается вместе с прежним окном.
    fn start_bench(&mut self, cx: &mut Context<Self>) {
        if let Some(Modal::Bench(old)) = &self.state.modal {
            old.cancel.store(true, Ordering::Relaxed);
        }

        let tool = match Locator::for_current_exe()
            .map_err(|err| err.to_string())
            .and_then(|locator| locator.resolve().map_err(|err| err.to_string()))
        {
            Ok(tool) => tool,
            Err(err) => {
                self.state.notice = Some(format!("7-Zip недоступен: {err}"));
                return;
            }
        };

        let exe = tool.info.exe.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let (sender, receiver) = std::sync::mpsc::channel::<BenchEvent>();

        std::thread::spawn(move || {
            let mut emit = |line: String| {
                let _ = sender.send(BenchEvent::Line(line));
            };
            let result = run_benchmark(&exe, &flag, &mut emit).map_err(|err| err.to_string());
            let _ = sender.send(BenchEvent::Done(result));
        });

        self.state.notice = None;
        self.shell.bench_scroll = UniformListScrollHandle::new();
        self.state.modal = Some(Modal::Bench(BenchDialog {
            lines: Vec::new(),
            report: BenchReport::default(),
            cancel,
            running: true,
            cancelled: false,
            error: None,
            started: Instant::now(),
            elapsed: None,
        }));

        let task = cx.spawn(async move |this, cx| {
            loop {
                let mut updated = false;
                let mut finished = false;

                loop {
                    match receiver.try_recv() {
                        Ok(BenchEvent::Line(line)) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(Modal::Bench(dialog)) = &mut this.state.modal {
                                    dialog.lines.push(line);
                                    let last = dialog.lines.len().saturating_sub(1);
                                    // Живой вывод держим внизу: новая строка сразу видна.
                                    this.shell
                                        .bench_scroll
                                        .scroll_to_item(last, ScrollStrategy::Nearest);
                                }
                            });
                        }
                        Ok(BenchEvent::Done(result)) => {
                            finished = true;
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(Modal::Bench(dialog)) = &mut this.state.modal {
                                    dialog.running = false;
                                    dialog.elapsed = Some(dialog.started.elapsed());
                                    // Вывод приходит целиком: разбираем один раз здесь.
                                    dialog.report = parse_bench_output(&dialog.lines);
                                    match result {
                                        // Отмена — не ошибка: что успело прийти, уже разобрано.
                                        Ok(outcome) if outcome.cancelled => {
                                            dialog.cancelled = true;
                                        }
                                        Ok(outcome) if outcome.code != 0 => {
                                            dialog.error = Some(bench_error(&outcome));
                                        }
                                        Ok(_) => {}
                                        Err(err) => dialog.error = Some(err),
                                    }
                                }
                            });
                            // Поток шлёт Done последним и закрывает канал: следующее
                            // чтение даст `Disconnected`, это не обрыв, а штатный конец.
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            // Поток умер, не прислав Done: не оставляем «идёт тест».
                            finished = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(Modal::Bench(dialog)) = &mut this.state.modal {
                                    dialog.running = false;
                                    dialog.elapsed = Some(dialog.started.elapsed());
                                    dialog.report = parse_bench_output(&dialog.lines);
                                    dialog.error =
                                        Some("Поток тестирования завершился неожиданно".into());
                                }
                            });
                            break;
                        }
                    }
                }

                // Пока прогон идёт, перерисовываемся каждый тик: «Прошло» тикает.
                if updated || !finished {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
                if finished {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
            }
        });

        self.shell.bench_task = Some(task);
    }
}
