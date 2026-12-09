use crate::prelude::*;
use std::cell::Cell;

/// Как часто окно прогресса разрешает себе `metadata()` по файлу архива.
/// Сам вызов остаётся в UI-потоке, но на сетевом шаре не повторяется каждый кадр.
const ARCHIVE_SIZE_TTL: Duration = Duration::from_millis(500);

fn cached_archive_size(
    cache: &Cell<Option<(Instant, Option<u64>)>>,
    target: &std::path::Path,
    now: Instant,
) -> Option<u64> {
    if let Some((measured_at, value)) = cache.get()
        && now.duration_since(measured_at) < ARCHIVE_SIZE_TTL
    {
        return value;
    }
    let value = std::fs::metadata(target).ok().map(|meta| meta.len());
    cache.set(Some((now, value)));
    value
}

impl MainWindow {
    /// Открывает диалог извлечения с разумными значениями по умолчанию.
    pub(crate) fn open_extract_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let Some(archive) = self.action_archive() else {
            self.notice = Some("Откройте архив или выделите файл архива".to_string());
            return;
        };

        // Куда по умолчанию: во второй панели — туда (для этого режим и нужен),
        // иначе рядом с архивом. Подпапку с именем архива 7-Zip предлагает
        // галочкой (в скриншоте — «rox\»), а не зашивает в путь.
        let stem = archive
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unpacked".to_string());
        let other = 1 - self.active_panel;
        let two_panel_target = self.two_panel && !self.panels[other].is_archive;
        let base = if two_panel_target {
            self.panels[other].path.clone()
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
            SelectState::new(
                SearchableVec::new(PATH_MODES.to_vec()),
                Some(IndexPath::new(0)),
                window,
                cx,
            )
        });
        let overwrite_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(
                    OVERWRITE_MODES
                        .iter()
                        .map(|(_, label)| *label)
                        .collect::<Vec<_>>(),
                ),
                Some(IndexPath::new(overwrite_index(Overwrite::Skip))),
                window,
                cx,
            )
        });

        cx.subscribe(
            &paths_select,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(Modal::Extract(dialog)) = &mut this.modal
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
            &overwrite_select,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(Modal::Extract(dialog)) = &mut this.modal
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
                    if this.modal.is_none() {
                        window.focus(&this.focus, cx);
                    }
                }
            })
            .detach();
        }

        let focus = destination.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.notice = None;
        self.modal = Some(Modal::Extract(ExtractDialog {
            error: None,
            archive,
            entries,
            destination,
            password,
            // Не перезаписывать — безопасный вариант по умолчанию: клик не должен стирать файлы.
            overwrite: Overwrite::Skip,
            path_mode: PathMode::Full,
            subfolder,
            subfolder_name: stem,
            paths_select,
            overwrite_select,
            show_password: false,
        }));
    }

    pub(crate) fn submit_extract(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Extract(mut dialog)) = self.modal.take() else {
            return;
        };

        let destination = dialog.destination.read(cx).value().to_string();
        let password = dialog.password.read(cx).value().to_string();

        if destination.trim().is_empty() {
            dialog.error = Some("Куда распаковывать — пусто".to_string());
            self.modal = Some(Modal::Extract(dialog));
            cx.notify();
            return;
        }

        // Итоговый путь = поле + подпапка, если галочка стоит. Поле остаётся
        // базовой папкой — так 7-Zip показывает его в диалоге.
        let base = PathBuf::from(destination.trim());
        let target = if dialog.subfolder {
            base.join(&dialog.subfolder_name)
        } else {
            base
        };

        let mut request = ExtractRequest::new(&dialog.archive, target);
        request.entries = dialog.entries.clone();
        request.password = (!password.is_empty()).then_some(password);
        request.overwrite = dialog.overwrite;
        request.path_mode = dialog.path_mode;
        self.start_extract(request, cx);
        if let Some(job) = &mut self.job {
            job.retry_dialog = Some(Modal::Extract(dialog));
        } else {
            dialog.error = self.notice.clone();
            self.modal = Some(Modal::Extract(dialog));
        }
        cx.notify();
    }

    /// Запускает распаковку архива в указанное место.
    ///
    /// Работа идёт в отдельном потоке: 7z на гигабайтах живёт минутами, и морозить
    /// окно на это время нельзя. UI только читает канал опросом.
    pub(crate) fn start_extract(&mut self, request: ExtractRequest, cx: &mut Context<Self>) {
        if self.job.is_some() {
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
            self.notice = Some(format!(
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

        self.notice = None;
        self.start_job(JobKind::Extract, target, cancel, receiver, cx);
    }

    /// «Проверить архив»: `7z t`. Обычный архив проверяется сразу, шифрованный —
    /// через диалог пароля: без него 7z пытается читать пароль со stdin, а там `nul`.
    pub(crate) fn test_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let Some(archive) = self.action_archive() else {
            self.notice = Some("Откройте архив или выделите файл архива".to_string());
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
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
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

        self.notice = None;
        self.modal = Some(Modal::Test(TestDialog {
            archive,
            entries,
            totals,
            password,
        }));
    }

    pub(crate) fn submit_test(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Test(dialog)) = self.modal.take() else {
            return;
        };

        let password = dialog.password.read(cx).value().to_string();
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
        if self.job.is_some() {
            return;
        }

        let mut request = TestRequest::new(&archive);
        request.password = password;
        // Несколько выделенных элементов — проверяем только их, как 7-Zip FM.
        request.entries = entries;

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

        self.notice = None;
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
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let Some(archive) = self.action_archive() else {
            self.notice = Some("Откройте архив или выделите файл архива".to_string());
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
        if self.job.is_some() {
            self.notice = Some(format!("Распаковка в {}", target.display()));
        }
        cx.notify();
    }

    pub(crate) fn open_create_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if self.active().is_archive {
            self.notice = Some("Создание архива доступно из каталога".to_string());
            return;
        }
        if self.active().selection.is_empty() {
            self.notice = Some("Выберите файлы или папки для архива".to_string());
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
                    if this.modal.is_none() {
                        window.focus(&this.focus, cx);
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
        self.notice = None;
        let mut dialog = CreateDialog {
            directory,
            archive,
            password,
            repeat,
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
            archive_dropdown: false,
            volume_dropdown: false,
            sources,
        };
        refresh_create_selects(&mut dialog, window, cx);
        self.modal = Some(Modal::Create(dialog));

        // Смена любого списка пересчитывает «Авто»-подписи. Значения берём
        // по индексу выбранного пункта, а не парсим обратно из подписи:
        // переименование пункта не должно менять смысл выбора.
        let on_format = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.format_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) = this.create_select_index(|dialog| &dialog.format_select, cx)
                    else {
                        return;
                    };
                    let Some(format) = format_by_index(index) else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_format(dialog, format, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_level = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.level_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) = this.create_select_index(|dialog| &dialog.level_select, cx)
                    else {
                        return;
                    };
                    let Some(level) = level_by_index(index) else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_level(dialog, level, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_method = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.method_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) = this.create_select_index(|dialog| &dialog.method_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_method(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_dictionary = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.dictionary_select) else {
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
                        this.create_select_index(|dialog| &dialog.dictionary_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_dictionary(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_order = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.order_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) = this.create_select_index(|dialog| &dialog.order_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_order(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_block = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.block_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) = this.create_select_index(|dialog| &dialog.block_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_block(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_threads = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.threads_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) = this.create_select_index(|dialog| &dialog.threads_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_threads(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_paths = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.paths_select) else {
                return;
            };
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if !matches!(event, SelectEvent::Confirm(Some(_))) {
                        return;
                    }
                    let Some(index) = this.create_select_index(|dialog| &dialog.paths_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_paths(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        let on_encryption = {
            let Some(select) = self.create_select_ref(|dialog| &dialog.encryption_select) else {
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
                        this.create_select_index(|dialog| &dialog.encryption_select, cx)
                    else {
                        return;
                    };
                    if let Some(Modal::Create(dialog)) = &mut this.modal {
                        apply_create_encryption(dialog, index, window, cx);
                    }
                    cx.notify();
                },
            )
        };
        self.create_select_subscriptions = vec![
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

    /// Селект текущего диалога создания. Нужен только чтобы подписаться на
    /// события сразу после создания: сам диалог уже лежит в `self.modal`.
    fn create_select_ref(
        &self,
        select: impl FnOnce(&CreateDialog) -> &CreateSelect,
    ) -> Option<CreateSelect> {
        let Some(Modal::Create(dialog)) = &self.modal else {
            return None;
        };
        Some(select(dialog).clone())
    }

    /// Индекс выбранного пункта в селекте создания. `None` — пункт сброшен
    /// или диалог уже закрыт; это не повод паниковать.
    fn create_select_index(
        &self,
        select: impl FnOnce(&CreateDialog) -> &CreateSelect,
        cx: &App,
    ) -> Option<usize> {
        let Some(Modal::Create(dialog)) = &self.modal else {
            return None;
        };
        select(dialog)
            .read(cx)
            .selected_index(cx)
            .map(|index| index.row)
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
        self.modal = Some(Modal::Create(dialog));
        cx.notify();
    }

    pub(crate) fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Create(dialog)) = self.modal.take() else {
            return;
        };

        let archive = dialog.archive.read(cx).value().to_string();
        let password = dialog.password.read(cx).value().to_string();
        let repeat = dialog.repeat.read(cx).value().to_string();
        let volume = dialog.volume.read(cx).value().to_string();
        let params = dialog.params.read(cx).value().to_string();

        let archive = archive.trim().to_string();
        if archive.is_empty() {
            return self.reject_create(dialog, "Имя архива пустое", cx);
        }
        // В поле может быть и полный путь, и одно имя: относительное
        // достраиваем от каталога панели, как 7-Zip.
        let mut destination = PathBuf::from(archive);
        if destination.is_relative() {
            destination = dialog.directory.join(destination);
        }
        destination.set_extension(dialog.format.extension());
        if destination.exists() {
            return self.reject_create(
                dialog,
                format!("Файл уже существует: {}", destination.display()),
                cx,
            );
        }

        // 7-Zip требует, чтобы повтор совпадал: опечатка в пароле — это
        // недоступный архив, а не мелкое неудобство.
        if password != repeat {
            return self.reject_create(dialog, "Пароль и повтор не совпадают", cx);
        }

        if dialog.encrypt_names && password.is_empty() {
            return self.reject_create(dialog, "Для шифрования имён введите пароль", cx);
        }

        // Берём снимок, сделанный при открытии диалога, а не текущее выделение.
        let sources = dialog.sources.clone();
        if sources.is_empty() {
            return self.reject_create(dialog, "Ничего не выбрано", cx);
        }

        self.ui_log(&format!(
            "create archive={} sources=[{}]",
            destination.display(),
            sources
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let mut request = CreateRequest::new(&destination, sources);
        request.format = dialog.format;
        request.level = dialog.level;
        request.method = dialog.method;
        request.dictionary = dialog.dictionary;
        request.order = dialog.order;
        request.block_size = dialog.block_size;
        request.threads = dialog.threads;
        request.path_mode = dialog.path_mode;
        request.compress_open = dialog.compress_open;
        request.delete_after = dialog.delete_after;
        request.encryption = (!password.is_empty()).then_some(dialog.encryption);
        request.encrypt_names = dialog.encrypt_names;
        request.password = if password.is_empty() {
            None
        } else {
            Some(password)
        };
        request.volume = if volume.trim().is_empty() {
            None
        } else {
            Some(volume.trim().to_string())
        };
        request.params = if params.trim().is_empty() {
            None
        } else {
            Some(params.trim().to_string())
        };

        if let Err(error) = request.validate() {
            return self.reject_create(dialog, error.to_string(), cx);
        }

        // История полей — только после успешной проверки: неудачная попытка
        // не должна засорять список.
        self.create_history
            .remember_archive(&display_path(&destination));
        self.create_history.remember_volume(&volume);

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
        if let Some(job) = &mut self.job {
            job.retry_dialog = Some(Modal::Create(dialog));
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
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        // Имя записи приходит из чужого файла: `../` и ему подобные не должны
        // уводить извлечение за пределы временной папки.
        if !entry_path_is_safe(&entry) {
            self.notice = Some(format!("Небезопасное имя в архиве: «{entry}»"));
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

        self.notice = None;
        self.modal = Some(Modal::Open(OpenDialog {
            archive,
            entry,
            password,
        }));
    }

    pub(crate) fn submit_open_password(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Open(dialog)) = self.modal.take() else {
            return;
        };
        let password = dialog.password.read(cx).value().to_string();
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
        if self.job.is_some() {
            return;
        }

        let dir = match temp_open_dir() {
            Ok(dir) => dir,
            Err(err) => {
                self.notice = Some(format!(
                    "Не удалось создать временную папку: {}",
                    fs_error(&err)
                ));
                return;
            }
        };
        // Папку убираем при закрытии окна даже если извлечение упадёт.
        self.temp_dirs.push(dir.clone());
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

        self.notice = None;
        self.start_job(JobKind::Open, archive, cancel, receiver, cx);
        if let Some(job) = &mut self.job {
            job.open_after = vec![open_path];
        }
    }

    /// «Файл → CRC»: контрольные суммы выделенных файлов (`7z h`) в фоне.
    ///
    /// Внутри архива не работаем: `7z h` считает файлы на диске, для содержимого
    /// архива пришлось бы сначала извлекать — это отдельное решение.
    pub(crate) fn start_hash(&mut self, algorithm: HashAlgorithm, cx: &mut Context<Self>) {
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        let paths: Vec<PathBuf> = {
            let panel = self.active();
            if panel.is_archive {
                self.notice = Some("Контрольные суммы доступны для файлов в каталоге".to_string());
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
            self.notice = Some("Выделите файлы для подсчёта сумм".to_string());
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

        self.notice = None;
        let target = self.active().path.clone();
        self.start_job(JobKind::Hash, target, cancel, receiver, cx);
    }
}
// ── dialogs ──
#[derive(Debug, Clone, Copy)]
pub(crate) enum PromptAction {
    CreateFolder,
    CreateFile,
    SelectMask,
    DeselectMask,
}

impl PromptAction {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::CreateFolder => "Новая папка",
            Self::CreateFile => "Новый файл",
            Self::SelectMask => "Выделить",
            Self::DeselectMask => "Убрать выделение",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::CreateFolder => "Имя папки:",
            Self::CreateFile => "Имя файла:",
            Self::SelectMask | Self::DeselectMask => "Маска:",
        }
    }

    pub(crate) fn button(self) -> &'static str {
        match self {
            Self::CreateFolder | Self::CreateFile => "Создать",
            Self::SelectMask => "Выделить",
            Self::DeselectMask => "Убрать",
        }
    }
}

/// Однострочный диалог с полем ввода — «Создать папку/файл» и маска выделения.
pub(crate) struct PromptDialog {
    pub(crate) action: PromptAction,
    pub(crate) input: Entity<InputState>,
    /// Ошибка показывается в самом диалоге, а не только в статус-баре:
    /// «имя занято» внизу окна легко не заметить.
    pub(crate) error: Option<String>,
}

/// Переименование прямо в строке списка (F2, как в проводнике).
///
/// Отдельного окна нет: строка на месте меняет подпись на поле ввода.
pub(crate) struct RenameEdit {
    /// В какой панели правим имя: вторая панель — отдельный список.
    pub(crate) panel: usize,
    /// Индекс строки в списке — привязка к видимому уровню, не к имени.
    pub(crate) index: usize,
    /// Имя до правки: по нему ищем объект на диске.
    pub(crate) original: String,
    /// Настоящий путь записи, если он есть. Нужен для не-UTF-8 имён:
    /// `original` — уже lossy-строка и такому файлу не соответствует.
    pub(crate) source: Option<PathBuf>,
    pub(crate) input: Entity<InputState>,
    /// Ошибка последней попытки сохранить имя. Показывается строкой над
    /// списком, а не в общем статус-баре: тот затирается следующим уведомлением
    /// и человек не видит, почему имя не принято.
    pub(crate) error: Option<String>,
}

/// Диалог «Копировать в…» / «Переместить в…».
pub(crate) struct TransferDialog {
    pub(crate) kind: TransferKind,
    /// Снимок объектов на момент открытия — выделение за диалогом не меняется.
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) destination: Entity<InputState>,
    pub(crate) overwrite: Overwrite,
    pub(crate) error: Option<String>,
}

/// Выпадающий список диалога создания архива. Варианты — строки, потому что
/// числа и размеры с единицами («256 MB») приходят из core.
pub(crate) type CreateSelect = Entity<SelectState<SearchableVec<String>>>;

/// Недавние значения полей «Архив» и «Разбить на тома».
///
/// 7-Zip держит их в реестре; у нас файл настроек пока не пишется, поэтому
/// история живёт на сессию. Для «Архива» это ещё и быстрый способ вернуться
/// к недавнему пути без обхода дерева.
#[derive(Default)]
pub(crate) struct CreateHistory {
    pub(crate) archives: Vec<String>,
    pub(crate) volumes: Vec<String>,
}

impl CreateHistory {
    const LIMIT: usize = 8;

    pub(crate) fn remember_archive(&mut self, value: &str) {
        remember_history(&mut self.archives, value);
    }

    pub(crate) fn remember_volume(&mut self, value: &str) {
        remember_history(&mut self.volumes, value);
    }
}

fn remember_history(list: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    list.retain(|item| item != value);
    list.insert(0, value.to_string());
    list.truncate(CreateHistory::LIMIT);
}

/// Состояние диалога создания архива.
///
/// Поля ввода — штатные `InputState` из gpui-kit. Самописное поле на `on_key_down`
/// было ошибкой: оно обходило нормальный путь ввода и давало задержку в кадр.
pub(crate) struct CreateDialog {
    pub(crate) directory: PathBuf,
    /// Полный путь нового архива — одно поле, как в 7-Zip.
    pub(crate) archive: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
    /// Ошибка в самом диалоге: имя пустое/занято, пароли не совпали и т. п.
    pub(crate) error: Option<String>,
    /// Повтор пароля: 7-Zip не даёт создать архив, если строки расходятся.
    pub(crate) repeat: Entity<InputState>,
    /// Показывать пароль открытым текстом (переключает маску у обоих полей).
    pub(crate) show_password: bool,
    pub(crate) format: ArchiveFormat,
    pub(crate) level: Level,
    /// `None` — метод «Авто»: `-m0` не передаётся.
    pub(crate) method: Option<Method>,
    /// `None` — словарь «Авто»: `-md` не передаётся.
    pub(crate) dictionary: Option<u64>,
    /// `None` — размер слова «Авто»: `-mfb` не передаётся.
    pub(crate) order: Option<u32>,
    /// `Auto` — размер блока «Авто»: `-ms` не передаётся.
    pub(crate) block_size: BlockSize,
    /// `None` — потоки «Авто»: `-mmt` не передаётся.
    pub(crate) threads: Option<u32>,
    /// Как хранить пути в архиве (относительные/полные/абсолютные).
    pub(crate) path_mode: CreatePathMode,
    /// `-ssw`: сжимать файлы, открытые на запись.
    pub(crate) compress_open: bool,
    /// `-sdel`: удалить исходники после успешного сжатия.
    pub(crate) delete_after: bool,
    /// `-mem=`: метод шифрования. Действует только при непустом пароле.
    pub(crate) encryption: EncryptionMethod,
    pub(crate) encrypt_names: bool,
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
    /// Открыт список истории у «Архива» / «Разбить на тома».
    pub(crate) archive_dropdown: bool,
    pub(crate) volume_dropdown: bool,
    /// Что именно архивируем — зафиксировано в момент открытия диалога.
    /// Иначе любое изменение выделения (стрелка, клик мимо) тихо меняет содержимое архива.
    pub(crate) sources: Vec<PathBuf>,
}

/// Список вариантов в выпадающем списке диалога извлечения.
pub(crate) type ExtractSelect = Entity<SelectState<SearchableVec<&'static str>>>;

/// Диалог «Извлечь»: как в 7-Zip FM — куда, подпапка с именем архива,
/// структура путей, перезапись и пароль.
pub(crate) struct ExtractDialog {
    pub(crate) error: Option<String>,
    /// Архив, который распакуем: открытый или выделенный в списке.
    pub(crate) archive: PathBuf,
    /// Пусто — весь архив; иначе только эти элементы внутри него.
    pub(crate) entries: Vec<String>,
    pub(crate) destination: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
    pub(crate) overwrite: Overwrite,
    pub(crate) path_mode: PathMode,
    /// Отдельная подпапка с именем архива, как галочка «rox\» в 7-Zip.
    pub(crate) subfolder: bool,
    pub(crate) subfolder_name: String,
    /// Варианты «Полные пути / Без путей» и режим перезаписи.
    pub(crate) paths_select: ExtractSelect,
    pub(crate) overwrite_select: ExtractSelect,
    pub(crate) show_password: bool,
}

/// Диалог проверки архива: только пароль. Обычный архив проверяется сразу,
/// диалог нужен лишь когда содержимое зашифровано (`Listing::encrypted`).
pub(crate) struct TestDialog {
    /// Что проверяем — открытый архив или файл, выделенный в списке.
    pub(crate) archive: PathBuf,
    /// Выделение на момент запуска проверки. За время диалога пароля
    /// пользователь может переключить панель — чужие имена сюда не попадут.
    pub(crate) entries: Vec<String>,
    /// Объём работы для прогресса, снятый тогда же.
    pub(crate) totals: (u64, u64),
    pub(crate) password: Entity<InputState>,
}

/// Итог проверки как в 7-Zip: счётчики и «Ошибок не найдено» либо текст ошибки.
pub(crate) struct TestResultDialog {
    pub(crate) stats: TestStats,
    /// Замечания 7z (код 1): проверка прошла, но не для всего.
    pub(crate) warnings: String,
    /// Проверка не пройдена или 7z не запустился.
    pub(crate) error: Option<String>,
}

/// Диалог пароля при открытии файла из шифрованного архива (Enter/F3).
pub(crate) struct OpenDialog {
    pub(crate) archive: PathBuf,
    /// Путь записи внутри архива — что извлечь во временную папку и открыть.
    pub(crate) entry: String,
    pub(crate) password: Entity<InputState>,
}

/// Отчёт контрольных сумм: список файлов сверху, суммы выбранного снизу.
pub(crate) struct HashDialog {
    pub(crate) report: HashReport,
    /// Индекс файла в `report.files`; `files.len()` — строка «Все данные».
    pub(crate) selected: usize,
    /// Прокрутка виртуализованного списка файлов.
    pub(crate) scroll: UniformListScrollHandle,
}
// ── job ──
pub(crate) struct JobOutcome {
    pub(crate) cancelled: bool,
    /// Предупреждения 7z: код 1 означает «сделано, но не всё».
    pub(crate) warnings: String,
}

/// Сообщения из фонового потока.
pub(crate) enum JobMessage {
    Progress(Progress),
    /// Объём работы, посчитанный до запуска 7z: байты и число файлов.
    /// Для создания архива — обход источников, для распаковки/проверки —
    /// суммарный размер записей архива.
    Totals {
        bytes: u64,
        files: u64,
    },
    /// Отчёт `7z h` — приходит перед `Done`, диалог откроется в `finish_job`.
    Hashes(HashReport),
    /// Итоги `7z t` — приходят перед `Done`, окно результата откроется там же.
    TestStats(TestStats),
    Done(Result<JobOutcome, String>),
}

/// Какая операция идёт в фоне.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobKind {
    Extract,
    Create,
    Test,
    Copy,
    Move,
    /// Просмотр файла из архива: извлечение во временную папку, затем открытие.
    Open,
    /// Контрольные суммы (`7z h`): по готовности открывается диалог отчёта.
    Hash,
}

impl JobKind {
    /// Кнопка тулбара, которая на время этой операции становится «Отменой».
    pub(crate) fn tool_action(self) -> ToolAction {
        match self {
            Self::Extract => ToolAction::Extract,
            Self::Create => ToolAction::Add,
            Self::Test => ToolAction::Test,
            Self::Copy => ToolAction::Copy,
            Self::Move => ToolAction::Move,
            // Отдельной кнопки у просмотра нет: отменять его можно кнопкой
            // «Извлечь» — по сути это и есть извлечение.
            Self::Open => ToolAction::Extract,
            // Кнопки у хеширования нет: отмена — в окне прогресса.
            Self::Hash => ToolAction::None,
        }
    }

    /// Подпись операции в окне прогресса — как в 7-Zip.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Extract => "Распаковка",
            Self::Create => "Упаковка",
            Self::Test => "Тестирование",
            Self::Copy => "Копирование",
            Self::Move => "Перемещение",
            Self::Open => "Распаковка",
            Self::Hash => "Хеширование",
        }
    }

    /// Строка операции над текущим файлом («Добавление», «Извлечение»…).
    pub(crate) fn action(self) -> &'static str {
        match self {
            Self::Extract => "Извлечение",
            Self::Create => "Добавление",
            Self::Test => "Проверка",
            Self::Copy => "Копирование",
            Self::Move => "Перемещение",
            Self::Open => "Извлечение",
            Self::Hash => "Хеширование",
        }
    }
}

pub(crate) struct Job {
    pub(crate) kind: JobKind,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) percent: u8,
    pub(crate) item: String,
    pub(crate) target: PathBuf,
    /// Когда операция началась: от этого считаются «Прошло» и «Осталось».
    pub(crate) started: Instant,
    /// Объём работы из [`JobMessage::Totals`]; пока не пришёл — нули (неизвестно).
    pub(crate) total_bytes: u64,
    pub(crate) total_files: u64,
    /// Сколько файлов 7z уже назвал (`-bb1`) — счётчик для «Файлов».
    pub(crate) seen_files: u64,
    /// Окно прогресса убрано кнопкой «Фон»: работа идёт, виден статус-бар.
    pub(crate) hidden: bool,
    /// Только для `JobKind::Open`: что открыть оболочкой после извлечения.
    pub(crate) open_after: Vec<PathBuf>,
    /// Только для `JobKind::Hash`: готовый отчёт, диалог откроется по Done.
    pub(crate) hashes: Option<HashReport>,
    /// Только для `JobKind::Test`: счётчики итогов, окно откроется по Done.
    pub(crate) test_stats: Option<TestStats>,
    /// Время, застывшее на завершении: у оставленного окна прогресса
    /// «Прошло» не должно тикать, пока человек читает итоги.
    pub(crate) done_elapsed: Option<Duration>,
    pub(crate) retry_dialog: Option<Modal>,
    /// Последний размер файла архива и время замера. `Cell` нужен потому,
    /// что диалог прогресса рисуется через `&self`, а лишние `metadata` на
    /// сетевом шаре блокируют UI-поток.
    archive_size_cache: Cell<Option<(Instant, Option<u64>)>>,
}

impl Job {
    pub(crate) fn verb(&self) -> &'static str {
        match self.kind {
            JobKind::Extract => "Извлечение",
            JobKind::Create => "Создание",
            JobKind::Test => "Проверка",
            JobKind::Copy => "Копирование",
            JobKind::Move => "Перемещение",
            JobKind::Open => "Открытие",
            JobKind::Hash => "Хеширование",
        }
    }

    pub(crate) fn text(&self) -> String {
        let mut text = format!(
            "{} {}% → {}",
            self.verb(),
            self.percent,
            self.target.display()
        );
        if !self.item.is_empty() {
            text.push_str(" · ");
            text.push_str(&self.item);
        }
        text
    }

    /// Оценка обработанных байт: 7z даёт только процент, объём известен из
    /// [`JobMessage::Totals`]. Ноль объёма — оценки нет.
    pub(crate) fn processed_bytes(&self) -> Option<u64> {
        (self.total_bytes > 0).then(|| self.total_bytes * self.percent as u64 / 100)
    }

    /// «Осталось» по темпу: время_прошло × (100 − p) / p. Это оценка, а не
    /// прогноз 7z (тот в CLI времени не сообщает).
    pub(crate) fn remaining(&self) -> Option<Duration> {
        if self.percent == 0 {
            return None;
        }
        let elapsed = self.started.elapsed().as_secs_f64();
        let remaining = elapsed * (100.0 - self.percent as f64) / self.percent as f64;
        Some(Duration::from_secs_f64(remaining.clamp(0.0, 359_999.0)))
    }

    /// Скорость в байтах в секунду: обработанное / прошедшее время.
    pub(crate) fn speed(&self) -> Option<u64> {
        let processed = self.processed_bytes()? as f64;
        let seconds = self
            .done_elapsed
            .unwrap_or_else(|| self.started.elapsed())
            .as_secs_f64();
        (seconds > 0.0 && processed > 0.0).then(|| (processed / seconds) as u64)
    }

    /// Размер файла архива на диске — только для упаковки и только после
    /// замера. На сетевом шаре `metadata` может блокировать UI, поэтому
    /// результат переиспользуется `ARCHIVE_SIZE_TTL`.
    pub(crate) fn archive_size(&self) -> Option<u64> {
        if self.kind != JobKind::Create {
            return None;
        }
        cached_archive_size(&self.archive_size_cache, &self.target, Instant::now())
    }

    /// Степень сжатия: размер архива к обработанным байтам.
    pub(crate) fn ratio(&self) -> Option<u8> {
        let processed = self.processed_bytes()?;
        let archive = self.archive_size()?;
        (processed > 0).then(|| ((archive.min(processed) * 100) / processed) as u8)
    }
}

pub(crate) fn with_warnings(base: &str, outcome: &JobOutcome) -> String {
    let text = outcome.warnings.trim();
    if text.is_empty() {
        base.to_string()
    } else {
        format!("{base} с предупреждениями:\n{text}")
    }
}

/// Объём работы по путям/маскам внутри архива; пусто — весь архив.
/// `prefix*` — «всё в подпапке»: так `selected_paths` отдаёт выделенный
/// целиком уровень, и итог должен совпадать с выделением.
pub(crate) fn totals_for_entries(entries: &[Entry], selected: &[String]) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    for entry in entries {
        if entry.is_dir {
            continue;
        }
        let included = selected.is_empty()
            || selected.iter().any(|path| match path.strip_suffix('*') {
                Some(prefix) => entry.name.starts_with(prefix),
                None => entry.name == *path || entry.name.starts_with(&format!("{path}/")),
            });
        if included {
            bytes += entry.size;
            files += 1;
        }
    }
    (bytes, files)
}

/// Запускает операцию в фоновом потоке и отдаёт канал с прогрессом и результатом.
///
/// 7z на гигабайтах живёт минутами, поэтому окно ждать не должно: UI только
/// опрашивает канал. Прогресс из фонового потока приходит событиями, а не
/// напрямую в состояние — иначе пришлось бы держать мьютекс вокруг модели окна.
///
/// В замыкание передаётся отправитель сообщений: так операция может сначала
/// посчитать объём работы (`Totals`) и только потом запустить 7z.
pub(crate) fn spawn_job(
    operation: impl FnOnce(&mut dyn FnMut(JobMessage)) -> Result<JobOutcome, String> + Send + 'static,
) -> std::sync::mpsc::Receiver<JobMessage> {
    let (sender, receiver) = std::sync::mpsc::channel::<JobMessage>();

    std::thread::spawn(move || {
        let channel = sender.clone();
        let mut send = move |message: JobMessage| {
            let _ = channel.send(message);
        };
        let done = operation(&mut send);
        let _ = sender.send(JobMessage::Done(done));
    });

    receiver
}

impl MainWindow {
    pub(crate) fn cancel_job(&mut self) {
        if let Some(job) = &mut self.job {
            job.cancel.store(true, Ordering::Relaxed);
            // Окно прогресса закрываем, как 7-Zip: итог придёт в статус-бар.
            job.hidden = true;
            self.notice = Some("Отмена…".to_string());
        }
    }

    /// «Фон»: окно прогресса убираем, работа продолжается, статус-бар виден.
    pub(crate) fn job_to_background(&mut self) {
        if let Some(job) = &mut self.job {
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
        self.done_job = None;
        self.job = Some(Job {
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
            retry_dialog: None,
            archive_size_cache: Cell::new(None),
        });

        self.job_task = Some(cx.spawn(async move |this, cx| {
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
                                if let Some(job) = &mut this.job {
                                    job.percent = value;
                                }
                            });
                        }
                        Ok(JobMessage::Progress(Progress::Item(name))) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.job {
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
                                if let Some(job) = &mut this.job {
                                    job.total_bytes = bytes;
                                    job.total_files = files;
                                }
                            });
                        }
                        Ok(JobMessage::Hashes(report)) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.job {
                                    job.hashes = Some(report);
                                }
                            });
                        }
                        Ok(JobMessage::TestStats(stats)) => {
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(job) = &mut this.job {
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
        let mut job = self.job.take();
        let mut retry_dialog = job.as_mut().and_then(|job| job.retry_dialog.take());
        if let Err(error) = &result {
            match retry_dialog.as_mut() {
                Some(Modal::Create(dialog)) => dialog.error = Some(error.clone()),
                Some(Modal::Extract(dialog)) => dialog.error = Some(error.clone()),
                Some(Modal::Transfer(dialog)) => dialog.error = Some(error.clone()),
                _ => {}
            }
        } else {
            retry_dialog = None;
        }
        let kind = job.as_ref().map(|job| job.kind).unwrap_or(JobKind::Extract);
        let open_after = job
            .as_mut()
            .map(|job| std::mem::take(&mut job.open_after))
            .unwrap_or_default();
        let hashes = job.as_mut().and_then(|job| job.hashes.take());
        let test_stats = job.as_mut().and_then(|job| job.test_stats.take());

        // Окно прогресса проверки остаётся под окном итогов, как в 7-Zip.
        // Убранное в «Фон» не возвращаем; при отмене итогов нет — окно закрываем.
        let keep_progress = kind == JobKind::Test
            && !matches!(&result, Ok(outcome) if outcome.cancelled)
            && !job.as_ref().is_some_and(|job| job.hidden);
        if keep_progress && let Some(mut job) = job {
            job.percent = 100;
            job.done_elapsed = Some(job.started.elapsed());
            self.done_job = Some(job);
        }

        self.notice = Some(match (kind, result) {
            (JobKind::Extract, Ok(outcome)) if outcome.cancelled => {
                "Распаковка отменена".to_string()
            }
            (JobKind::Extract, Ok(outcome)) => with_warnings("Распаковка завершена", &outcome),
            (JobKind::Extract, Err(err)) => format!("Ошибка распаковки: {err}"),
            (JobKind::Create, Ok(outcome)) if outcome.cancelled => "Упаковка отменена".to_string(),
            (JobKind::Create, Ok(outcome)) => with_warnings("Архив обновлен", &outcome),
            (JobKind::Create, Err(err)) => format!("Ошибка упаковки: {err}"),
            (JobKind::Test, Ok(outcome)) if outcome.cancelled => "Проверка отменена".to_string(),
            (JobKind::Test, Ok(outcome)) => {
                // Как в 7-Zip: прогресс закрылся, поверх — маленькое окно итогов.
                // Открытую пользователем модалку не затираем: итог виден в статус-баре.
                if self.modal.is_none() {
                    self.modal = Some(Modal::TestResult(TestResultDialog {
                        stats: test_stats.unwrap_or_default(),
                        warnings: outcome.warnings.clone(),
                        error: None,
                    }));
                }
                // Код 1 — «проверено, но не всё»: архив цел, замечания в warnings.
                let base = if outcome.warnings.trim().is_empty() {
                    "Проверка завершена: ошибок нет"
                } else {
                    "Проверка завершена с замечаниями"
                };
                with_warnings(base, &outcome)
            }
            (JobKind::Test, Err(err)) => {
                if self.modal.is_none() {
                    self.modal = Some(Modal::TestResult(TestResultDialog {
                        stats: TestStats::default(),
                        warnings: String::new(),
                        error: Some(err.clone()),
                    }));
                }
                format!("Проверка не пройдена: {err}")
            }
            (JobKind::Copy, Ok(outcome)) if outcome.cancelled => "Копирование отменено".to_string(),
            (JobKind::Copy, Ok(outcome)) => with_warnings("Скопировано", &outcome),
            (JobKind::Copy, Err(err)) => format!("Ошибка копирования: {err}"),
            (JobKind::Move, Ok(outcome)) if outcome.cancelled => "Перемещение отменено".to_string(),
            (JobKind::Move, Ok(outcome)) => with_warnings("Перемещено", &outcome),
            (JobKind::Move, Err(err)) => format!("Ошибка перемещения: {err}"),
            (JobKind::Open, Ok(outcome)) if outcome.cancelled => "Открытие отменено".to_string(),
            (JobKind::Open, Ok(outcome)) => self.open_extracted(&open_after, &outcome),
            (JobKind::Open, Err(err)) => format!("Ошибка открытия: {err}"),
            (JobKind::Hash, Ok(outcome)) if outcome.cancelled => "Хеширование отменено".to_string(),
            (JobKind::Hash, Ok(outcome)) => {
                if let Some(report) = hashes
                    && self.modal.is_none()
                {
                    self.modal = Some(Modal::Hash(HashDialog {
                        report,
                        selected: 0,
                        scroll: UniformListScrollHandle::new(),
                    }));
                }
                with_warnings("Хеширование завершено", &outcome)
            }
            (JobKind::Hash, Err(err)) => format!("Ошибка хеширования: {err}"),
        });

        if let Some(dialog) = retry_dialog
            && self.modal.is_none()
        {
            self.modal = Some(dialog);
        }
        if self.modal.is_some() {
            self.address_edit = None;
        }

        // После создания/обновления архива, распаковки или копирования/перемещения
        // списки обеих панелей перечитываются: файлы могли появиться или удалиться.
        // Чтение — в фоне, окно не морозит даже большой сетевой папкой.
        if matches!(
            kind,
            JobKind::Create | JobKind::Extract | JobKind::Copy | JobKind::Move
        ) {
            let active = self.active_panel;
            self.reload_panel(active, cx, |_, _| {});
            if let Some(other) = self.two_panel.then_some(1 - active)
                && self.panels[other].loaded
            {
                self.reload_panel(other, cx, |_, _| {});
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod history_tests {
    use super::CreateHistory;

    #[test]
    fn recent_values_are_unique_and_newest_first() {
        let mut history = CreateHistory::default();
        history.remember_volume("100m");
        history.remember_volume("1g");
        history.remember_volume(" 100m ");
        history.remember_volume("");

        assert_eq!(history.volumes, ["100m", "1g"]);
        assert!(history.archives.is_empty());
    }

    #[test]
    fn archive_history_keeps_the_last_values_only() {
        let mut history = CreateHistory::default();
        for index in 0..12 {
            history.remember_archive(&format!("out{index}.7z"));
        }

        assert_eq!(history.archives.len(), CreateHistory::LIMIT);
        assert_eq!(history.archives.first().unwrap(), "out11.7z");
        assert_eq!(history.archives.last().unwrap(), "out4.7z");
    }
}

#[cfg(test)]
mod warning_tests {
    use super::{JobOutcome, with_warnings};

    #[test]
    fn operation_details_preserve_multiline_warnings() {
        let mut outcome = JobOutcome {
            cancelled: false,
            warnings: String::new(),
        };
        assert_eq!(with_warnings("Завершено", &outcome), "Завершено");
        outcome.warnings = "Warning\nlocked.txt\nAccess denied\n".to_string();
        assert_eq!(
            with_warnings("Завершено", &outcome),
            "Завершено с предупреждениями:\nWarning\nlocked.txt\nAccess denied"
        );
    }
}

#[cfg(test)]
mod totals_tests {
    use super::totals_for_entries;
    use archiver_core::Entry;

    fn sample() -> Vec<Entry> {
        let mut a = Entry::file("docs/a.txt");
        a.size = 10;
        let mut b = Entry::file("docs/sub/b.txt");
        b.size = 20;
        let mut c = Entry::file("other.txt");
        c.size = 40;
        vec![a, b, c, Entry::dir("docs")]
    }

    #[test]
    fn wildcard_mask_totals_match_selected_level() {
        let entries = sample();
        assert_eq!(
            totals_for_entries(&entries, &["docs/*".to_string()]),
            (30, 2),
            "маска уровня должна считать всех детей"
        );
    }

    #[test]
    fn explicit_paths_and_empty_selection() {
        let entries = sample();
        assert_eq!(
            totals_for_entries(&entries, &["docs/a.txt".to_string()]),
            (10, 1)
        );
        assert_eq!(totals_for_entries(&entries, &["docs".to_string()]), (30, 2));
        assert_eq!(totals_for_entries(&entries, &[]), (70, 3));
    }
}

#[cfg(test)]
mod archive_size_tests {
    use super::{ARCHIVE_SIZE_TTL, cached_archive_size};
    use crate::prelude::temp_open_dir;
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    #[test]
    fn archive_size_is_cached_between_frames() {
        let dir = temp_open_dir().expect("временная папка должна создаться");
        let target = dir.join("out.7z");
        std::fs::write(&target, b"abc").expect("тестовый архив должен записаться");

        let cache = Cell::new(None);
        let now = Instant::now();
        assert_eq!(cached_archive_size(&cache, &target, now), Some(3));

        std::fs::write(&target, b"hello").expect("размер тестового архива должен измениться");
        assert_eq!(
            cached_archive_size(&cache, &target, now + Duration::from_millis(100)),
            Some(3),
            "в пределах TTL старый размер переиспользуется"
        );
        assert_eq!(
            cached_archive_size(&cache, &target, now + ARCHIVE_SIZE_TTL),
            Some(5),
            "после TTL размер перечитывается"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ── bench ──
pub(crate) enum BenchEvent {
    /// Очередная строка вывода 7z (шапка, строка таблицы, итог).
    Line(String),
    /// Пргон завершился: результат или ошибка запуска.
    Done(Result<BenchOutcome, String>),
}

/// Окно бенчмарка: сводка `7z b` в виде таблиц, как в 7-Zip FM.
///
/// Вывод 7z приходит одним куском (CRT буферизует пайп), поэтому разбираем его
/// в [`BenchReport`] по завершении прогона. Сырые строки храним до тех пор: если
/// формат вывода окажется незнакомым, окно покажет их как есть.
/// `task` держим здесь же: при закрытии/перезапуске диалог дропается вместе с
/// задачей опроса, а `cancel` убивает сам процесс 7z.
pub(crate) struct BenchDialog {
    pub(crate) lines: Vec<String>,
    pub(crate) report: BenchReport,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) running: bool,
    pub(crate) cancelled: bool,
    pub(crate) error: Option<String>,
    /// Отсчёт «Прошло»: тикает, пока идёт прогон.
    pub(crate) started: Instant,
    pub(crate) elapsed: Option<Duration>,
    pub(crate) scroll: UniformListScrollHandle,
    pub(crate) task: Option<Task<()>>,
}

impl MainWindow {
    /// «Сервис → Тестирование производительности»: открыть окно и запустить прогон.
    pub(crate) fn open_bench(&mut self, cx: &mut Context<Self>) {
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        self.start_bench(cx);
    }

    /// «Стоп»: убить текущий 7z. Окно перестанет быть «идущим», когда придёт
    /// `Done` — до этого момента флаг только просит процесс завершиться.
    pub(crate) fn stop_bench(&mut self, cx: &mut Context<Self>) {
        if let Some(Modal::Bench(dialog)) = &mut self.modal {
            dialog.cancel.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    /// Запускает `7z b` в фоне и опрашивает канал строк раз в 250 мс.
    ///
    /// Повторный вызов (кнопка «Перезапуск») гасит прошлый прогон прежде, чем
    /// заменить диалог: старая задача опроса дропается вместе с прежним окном.
    fn start_bench(&mut self, cx: &mut Context<Self>) {
        if let Some(Modal::Bench(old)) = &self.modal {
            old.cancel.store(true, Ordering::Relaxed);
        }

        let tool = match Locator::for_current_exe()
            .map_err(|err| err.to_string())
            .and_then(|locator| locator.resolve().map_err(|err| err.to_string()))
        {
            Ok(tool) => tool,
            Err(err) => {
                self.notice = Some(format!("7-Zip недоступен: {err}"));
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

        self.notice = None;
        self.modal = Some(Modal::Bench(BenchDialog {
            lines: Vec::new(),
            report: BenchReport::default(),
            cancel,
            running: true,
            cancelled: false,
            error: None,
            started: Instant::now(),
            elapsed: None,
            scroll: UniformListScrollHandle::new(),
            task: None,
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
                                if let Some(Modal::Bench(dialog)) = &mut this.modal {
                                    dialog.lines.push(line);
                                    let last = dialog.lines.len().saturating_sub(1);
                                    // Живой вывод держим внизу: новая строка сразу видна.
                                    dialog.scroll.scroll_to_item(last, ScrollStrategy::Nearest);
                                }
                            });
                        }
                        Ok(BenchEvent::Done(result)) => {
                            finished = true;
                            updated = true;
                            let _ = this.update(cx, |this, _| {
                                if let Some(Modal::Bench(dialog)) = &mut this.modal {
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
                                if let Some(Modal::Bench(dialog)) = &mut this.modal {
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

        if let Some(Modal::Bench(dialog)) = &mut self.modal {
            dialog.task = Some(task);
        }
    }
}

/// Причина ненулевого кода: первая непустая строка stderr, иначе голый код.
fn bench_error(outcome: &BenchOutcome) -> String {
    let reason = outcome
        .stderr
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    if reason.is_empty() {
        format!("7z завершился с кодом {}", outcome.code)
    } else {
        reason.to_string()
    }
}
