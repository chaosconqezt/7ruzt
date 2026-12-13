use crate::biz::dialogs::Modal;
use crate::biz::dialogs::{
    TransferDecision, TransferDialog, apply_picker_to_create, apply_picker_to_transfer,
    transfer_decision,
};
use crate::biz::job::{JobKind, JobMessage, JobOutcome, spawn_job, with_warnings};
use crate::biz::ops::strip_verbatim_path;
use crate::biz::ops::{
    AddressDropdown, DropAction, DropError, FolderNode, FolderPicker, PickerTarget, ShellVerb,
    TransferKind, TransferTarget, archive_collision, conflict_policy, folder_label, fs_error,
    name_of, plan_transfer, resolve_drop, resolve_tool, scan_totals, scan_tree, shell_open,
    validate_archive_move,
};
use crate::input::{panel_below_rows, panel_entry_at};
use crate::window::MainWindow;
use crate::{
    AppContext, Arc, AtomicBool, ConflictPolicy, Context, CreateRequest, ExtractRequest, Focusable,
    InputEvent, InputState, Ordering, Overwrite, Path, PathBuf, Pixels, Point, Progress,
    ScrollStrategy, SharedString, TreeEvent, TreeItem, TreeState, Window, WindowExt,
    can_add_to_archive_name, copy_paths, copy_to, create, move_pairs, move_paths, move_to, point,
    px, rename_entries,
};

impl MainWindow {
    /// F5/F6: копировать или переместить выделенное в выбранный каталог.
    pub(crate) fn open_transfer(
        &mut self,
        kind: TransferKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if self.active().is_archive {
            self.state.notice = Some(
                "Перенос из архива временно отключён — будет в следующих сборках. Сначала извлеките"
                    .to_string(),
            );
            return;
        }

        let panel = self.active();
        let sources: Vec<PathBuf> = panel
            .selection
            .iter()
            .filter_map(|index| panel.entries.get(*index))
            .map(|entry| entry.path_in(&panel.path))
            .collect();
        if sources.is_empty() {
            self.state.notice = Some("Ничего не выделено".to_string());
            return;
        }

        // В двухпанельном режиме «Куда» по умолчанию — вторая панель: ради
        // этого F5/F6 и нажимают. Если там архив, копировать некуда — остаёмся
        // в текущем каталоге.
        let other = 1 - self.state.active_panel;
        let default_dir = if self.state.two_panel && !self.state.panels[other].is_archive {
            self.state.panels[other].path.clone()
        } else {
            panel.path.clone()
        };

        let destination = cx
            .new(|cx| InputState::new(window, cx).default_value(default_dir.display().to_string()));

        cx.subscribe_in(
            &destination,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_transfer(cx);
                    if this.state.modal.is_none() {
                        window.focus(&this.shell.focus, cx);
                    }
                }
            },
        )
        .detach();

        let focus = destination.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.state.notice = None;
        self.shell.transfer_input = Some(destination);
        self.state.modal = Some(Modal::Transfer(TransferDialog {
            kind,
            sources,
            destination_text: default_dir.display().to_string(),
            // Не перезаписывать — безопасный вариант по умолчанию.
            overwrite: Overwrite::Skip,
            error: None,
        }));
    }

    pub(crate) fn submit_transfer(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Transfer(mut dialog)) = self.state.modal.take() else {
            return;
        };

        let destination = self
            .shell
            .transfer_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        dialog.destination_text = destination.clone();
        let sources = dialog.sources.clone();
        let kind = dialog.kind;
        let overwrite = dialog.overwrite;
        // Планирование — дисковый IO (is_dir/exists/create_dir_all): на сетевых
        // путях может блокировать, поэтому в фон. Диалог на это время закрыт;
        // при ошибке планирования вернётся с красной строкой.
        cx.spawn(async move |this, cx| {
            let plan_sources = sources.clone();
            let planned = cx
                .background_executor()
                .spawn(async move { plan_transfer(&plan_sources, &destination) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match transfer_decision(
                    planned,
                    this.state.job.is_some(),
                    this.state.modal.is_some(),
                ) {
                    TransferDecision::Start(target) => {
                        this.start_transfer(kind, sources, target, conflict_policy(overwrite), cx);
                        if this.state.job.is_some() {
                            this.state.job_retry_dialog = Some(Modal::Transfer(dialog));
                        }
                    }
                    TransferDecision::ErrorInDialog(message) => {
                        dialog.error = Some(message);
                        this.state.modal = Some(Modal::Transfer(dialog));
                    }
                    TransferDecision::ErrorInNotice(message) => {
                        this.state.notice = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Перемещение в архив удаляет исходники после упаковки. Пока это
    /// небезопасно (файл могли изменить после чтения 7z), функция отключена.
    fn warn_archive_move_disabled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.notice = None;
        window.open_alert_dialog(cx, |alert, _window, _cx| {
            alert
                .title("Перемещение в архив")
                .description(
                    "Перемещение в архив временно отключено: исходные файлы не удаляются.\n\
                     Функция вернётся в следующих сборках. Пока используйте обычное добавление без Shift.",
                )
                .ok_text("Понятно")
                .show_cancel(false)
        });
    }

    /// Добавление файлов в существующий или новый архив.
    /// Перемещение (`move_files`) временно отключено: исходники не удаляются.
    pub(crate) fn add_to_archive(
        &mut self,
        archive_path: PathBuf,
        mut sources: Vec<PathBuf>,
        move_files: bool,
        prefix: String,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }

        if move_files {
            self.state.notice = Some(
                "Перемещение в архив временно отключено — будет в следующих сборках".to_string(),
            );
            return;
        }

        if !archive_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(can_add_to_archive_name)
        {
            self.state.notice = Some(
                "Добавлять файлы можно только в 7z и ZIP: этот архив только для чтения".to_string(),
            );
            return;
        }

        if let Err(error) = validate_archive_move(&archive_path, &sources) {
            self.state.notice = Some(error);
            return;
        }
        // Сравнение строк обходится относительным путём или алиасом регистра:
        // нормализуем обе стороны (канонизация, для нового архива — абсолютный путь).
        let normalized = |path: &Path| {
            std::fs::canonicalize(path).unwrap_or_else(|_| {
                std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
            })
        };
        let archive_normalized = normalized(&archive_path);
        sources.retain(|source| normalized(source) != archive_normalized);
        if sources.is_empty() {
            self.state.notice = Some("Нельзя упаковать архив сам в себя".to_string());
            return;
        }

        // `7z a` всегда кладёт источник в корень. Если пользователь стоит
        // внутри папки архива, после добавления переносим записи через `rn`.
        let prefix = prefix.trim_matches('/').to_string();
        let log_prefix = prefix.clone();
        let (pairs, pair_problems) = if prefix.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            move_pairs(&sources, &prefix)
        };
        if !pair_problems.is_empty() {
            self.state.notice = Some(format!(
                "Не удалось добавить в подпапку: {}",
                pair_problems.join("; ")
            ));
            return;
        }

        let request = CreateRequest::new(&archive_path, sources.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let target_display = archive_path.clone();

        let receiver = spawn_job(move |send| {
            let tool = resolve_tool()?;
            let exe = tool.info.exe.clone();
            let utf8 = tool.info.version.supports_utf8_console();
            let (bytes, files) = scan_totals(&request.sources, &flag);
            send(JobMessage::Totals { bytes, files });
            let mut progress = |event: Progress| send(JobMessage::Progress(event));

            match create(&exe, &request, utf8, &flag, &mut progress) {
                Ok(summary) => {
                    let mut cancelled = summary.cancelled || flag.load(Ordering::Relaxed);
                    let mut warnings = summary.warnings;
                    if !cancelled && !pairs.is_empty() {
                        if summary.code == 0 {
                            match rename_entries(&exe, &request.destination, &pairs, utf8, &flag) {
                                Ok(renamed) => {
                                    cancelled |= renamed.cancelled;
                                    if !renamed.warnings.is_empty() {
                                        if !warnings.is_empty() {
                                            warnings.push('\n');
                                        }
                                        warnings.push_str(&renamed.warnings);
                                    }
                                }
                                Err(err) => {
                                    if !warnings.is_empty() {
                                        warnings.push('\n');
                                    }
                                    warnings.push_str(&format!(
                                        "Файлы добавлены, но перенести в «{prefix}» не удалось: {err}. Они остались в корне архива."
                                    ));
                                }
                            }
                        } else if summary.code == 1 {
                            if !warnings.is_empty() {
                                warnings.push('\n');
                            }
                            warnings.push_str(
                                "Файлы могли остаться в корне архива: упаковка завершилась с предупреждениями.",
                            );
                        }
                    }
                    if cancelled && !pairs.is_empty() {
                        if !warnings.is_empty() {
                            warnings.push('\n');
                        }
                        warnings
                            .push_str("Перенос в подпапку отменён: проверьте содержимое архива.");
                    }
                    Ok(JobOutcome {
                        cancelled,
                        warnings,
                    })
                }
                Err(err) => Err(err.to_string()),
            }
        });

        self.ui_log(&format!(
            "add to archive={} sources={} move={move_files} prefix={log_prefix}",
            archive_path.display(),
            sources.len(),
        ));
        self.state.notice = None;
        self.start_job(JobKind::Create, target_display, cancel, receiver, cx);
    }

    /// Файлы, перетащенные из другой панели.
    ///
    /// Цель зависит от точки отпускания:
    /// * строка архива или открытая панель архива — файлы добавляются в архив
    ///   (Shift-перемещение временно отключено и показывает предупреждение);
    /// * строка папки — копируются внутрь неё (с Shift — перемещаются);
    /// * пустое место панели — в текущий каталог панели.
    pub(crate) fn drop_files_on_panel(
        &mut self,
        files: &[(PathBuf, bool)],
        panel_index: usize,
        position: Point<Pixels>,
        move_files: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }

        if files.is_empty() {
            return;
        }
        if self.state.panels[panel_index].is_archive && self.state.panels[panel_index].incomplete {
            self.state.notice = Some(
                "Список архива неполон; добавление заблокировано, чтобы не заменить существующую запись. Перечитайте архив и повторите операцию."
                    .to_string(),
            );
            return;
        }

        let panel = self.panel(panel_index);
        let scroll = &self.shell.list_scrolls[panel_index];

        let over_list = {
            let state = scroll.0.borrow();
            let bounds = state.base_handle.bounds();
            let x = f32::from(position.x);
            x >= f32::from(bounds.left()) && x <= f32::from(bounds.right())
        };
        let over_row = over_list && !panel_below_rows(panel, scroll, position.y);
        let target_entry = over_row
            .then(|| panel_entry_at(panel, scroll, position))
            .flatten()
            .and_then(|index| panel.entries.get(index));

        let sources: Vec<PathBuf> = files.iter().map(|(path, _)| path.clone()).collect();
        let target_spec = target_entry.map(|e| (e.name.as_str(), e.is_dir));
        // В открытом архиве добавление идёт в текущую папку, а не в корень.
        let archive_prefix = if panel.is_archive {
            panel.prefix.clone()
        } else {
            String::new()
        };
        let archive_existing: Vec<String> = if panel.is_archive {
            panel
                .all_entries
                .iter()
                .map(|entry| entry.name.clone())
                .collect()
        } else {
            Vec::new()
        };

        let action = match resolve_drop(
            panel.is_archive,
            &panel.path,
            target_spec,
            &sources,
            move_files,
        ) {
            Ok(action) => action,
            Err(DropError::AlreadyInTargetFolder) => {
                self.state.notice = Some("Объекты уже в этой папке".to_string());
                return;
            }
            Err(DropError::CannotArchiveSelf) => {
                self.state.notice = Some("Нельзя упаковать архив сам в себя".to_string());
                return;
            }
            Err(DropError::ArchiveEditUnsupported) => {
                self.state.notice = Some(
                    "Добавлять файлы можно только в 7z и ZIP; этот архив доступен только для чтения"
                        .to_string(),
                );
                return;
            }
        };

        match action {
            DropAction::CopyInto(target) => {
                self.ui_log(&format!(
                    "drop copy files={} -> {}",
                    sources.len(),
                    target.display()
                ));
                self.start_transfer(
                    TransferKind::Copy,
                    sources,
                    TransferTarget::IntoDir(target),
                    ConflictPolicy::Skip,
                    cx,
                );
            }
            DropAction::MoveInto(target) => {
                self.ui_log(&format!(
                    "drop move files={} -> {}",
                    sources.len(),
                    target.display()
                ));
                self.start_transfer(
                    TransferKind::Move,
                    sources,
                    TransferTarget::IntoDir(target),
                    ConflictPolicy::Skip,
                    cx,
                );
            }
            DropAction::AddToArchive {
                move_files: true, ..
            } => {
                self.warn_archive_move_disabled(window, cx);
            }
            DropAction::AddToArchive {
                archive_path,
                move_files: false,
            } => {
                if let Some(collision) =
                    archive_collision(&archive_prefix, &sources, &archive_existing)
                {
                    self.state.notice = Some(format!(
                        "В архиве уже есть «{collision}»: одноимённая запись не добавлена"
                    ));
                    return;
                }
                self.add_to_archive(archive_path, sources, false, archive_prefix, cx);
            }
        }
    }

    /// Записи архива, перетащенные из панели архива на папку.
    ///
    /// Распаковываем **только** выбранные записи: их имена уходят в 7z после
    /// `--`, поэтому сброс одного файла не вытаскивает весь архив. Цель — как
    /// у файлов: строка папки или текущий каталог панели. На архивный файл не
    /// сбрасываем: это не папка, а добавлять записи в архив — другая операция.
    pub(crate) fn drop_archive_entries(
        &mut self,
        archive: &Path,
        entries: &[String],
        encrypted: bool,
        panel_index: usize,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            self.state.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if entries.is_empty() {
            self.state.notice = Some("Ничего не выделено".to_string());
            return;
        }
        if encrypted {
            self.state.notice = Some(
                "Архив зашифрован: распакуйте через «Извлечь», чтобы ввести пароль".to_string(),
            );
            return;
        }

        let target_dir = {
            let panel = self.panel(panel_index);
            if panel.is_archive {
                self.state.notice =
                    Some("Записи архива распаковываются в папку, а не в другой архив".to_string());
                return;
            }
            let scroll = &self.shell.list_scrolls[panel_index];
            let over_list = {
                let state = scroll.0.borrow();
                let bounds = state.base_handle.bounds();
                let x = f32::from(position.x);
                x >= f32::from(bounds.left()) && x <= f32::from(bounds.right())
            };
            let over_row = over_list && !panel_below_rows(panel, scroll, position.y);
            let target_entry = over_row
                .then(|| panel_entry_at(panel, scroll, position))
                .flatten()
                .and_then(|index| panel.entries.get(index));
            match target_entry {
                Some(entry) if entry.is_dir => entry.path_in(&panel.path),
                _ => panel.path.clone(),
            }
        };

        let mut request = ExtractRequest::new(archive, &target_dir);
        request.entries = entries.to_vec();
        // Сброс мышью не должен молча стирать существующие файлы.
        request.overwrite = Overwrite::Skip;

        self.ui_log(&format!(
            "drop archive entries={} -> {}",
            entries.len(),
            target_dir.display()
        ));
        self.start_extract(request, cx);
    }

    /// Запускает копирование/перемещение в фоне: у больших каталогов это минуты.
    pub(crate) fn start_transfer(
        &mut self,
        kind: TransferKind,
        sources: Vec<PathBuf>,
        target: TransferTarget,
        policy: ConflictPolicy,
        cx: &mut Context<Self>,
    ) {
        if self.state.job.is_some() {
            return;
        }

        let job_target = match &target {
            TransferTarget::IntoDir(path) | TransferTarget::AsPath(path) => path.clone(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let receiver = spawn_job(move |send| {
            let (bytes, files) = scan_totals(&sources, &flag);
            send(JobMessage::Totals { bytes, files });
            let mut progress = |event: Progress| send(JobMessage::Progress(event));

            match &target {
                TransferTarget::IntoDir(dir) => {
                    let summary = match kind {
                        TransferKind::Copy => {
                            copy_paths(&sources, dir, policy, &flag, &mut progress)
                        }
                        TransferKind::Move => {
                            move_paths(&sources, dir, policy, &flag, &mut progress)
                        }
                    };
                    if summary.cancelled {
                        return Ok(JobOutcome {
                            cancelled: true,
                            warnings: String::new(),
                        });
                    }
                    if let Some((path, err)) = summary.errors.first() {
                        return Err(format!("«{}»: {}", name_of(path), fs_error(err)));
                    }
                    Ok(JobOutcome {
                        cancelled: false,
                        warnings: if summary.skipped > 0 {
                            format!("пропущено: {}", summary.skipped)
                        } else {
                            String::new()
                        },
                    })
                }
                TransferTarget::AsPath(destination) => {
                    let Some(source) = sources.first() else {
                        return Err("ничего не выделено".to_string());
                    };
                    let result = match kind {
                        TransferKind::Copy => {
                            copy_to(source, destination, policy, &flag, &mut progress)
                        }
                        TransferKind::Move => {
                            move_to(source, destination, policy, &flag, &mut progress)
                        }
                    };
                    match result {
                        Ok(Some(_)) => Ok(JobOutcome {
                            cancelled: false,
                            warnings: String::new(),
                        }),
                        Ok(None) => Ok(JobOutcome {
                            cancelled: false,
                            warnings: "пропущено: 1".to_string(),
                        }),
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                            Ok(JobOutcome {
                                cancelled: true,
                                warnings: String::new(),
                            })
                        }
                        Err(err) => Err(format!("«{}»: {}", name_of(source), fs_error(&err))),
                    }
                }
            }
        });

        self.state.notice = None;
        self.start_job(kind.job(), job_target, cancel, receiver, cx);
    }
}

impl MainWindow {
    /// Открывает извлечённые во временную папку файлы; итог — строкой в статус-бар.
    pub(crate) fn open_extracted(&mut self, paths: &[PathBuf], outcome: &JobOutcome) -> String {
        for path in paths {
            if !path.is_file() {
                return with_warnings(&format!("«{}» не извлечён", name_of(path)), outcome);
            }
            match shell_open(path, ShellVerb::Open) {
                // Дочерний процесс нужно дождаться: на Unix иначе остался бы
                // зомби. Отдельный поток — окно ждать внешнюю программу не должно.
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(err) => return format!("Не удалось открыть «{}»: {err}", name_of(path)),
            }
        }
        with_warnings("Файл открыт во внешней программе", outcome)
    }

    /// F3/F4/Shift+Enter/Alt+Enter: открыть выделенное системной оболочкой.
    ///
    /// Внутри архива файла на диске нет: Enter/F3 извлекают его во временную
    /// папку и открывают ассоциированной программой, как 7-Zip FM. Правка с
    /// обратной упаковкой (F4) и свойства для содержимого архива не делаются.
    pub(crate) fn open_entry_with(
        &mut self,
        verb: ShellVerb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (is_archive, is_dir, name, prefix, path) = {
            let panel = self.active();
            let Some(index) = panel
                .active
                .or_else(|| panel.selection.iter().next().copied())
            else {
                self.state.notice = Some("Ничего не выделено".to_string());
                return;
            };
            let Some(entry) = panel.entries.get(index) else {
                return;
            };
            (
                panel.is_archive,
                entry.is_dir,
                entry.name.clone(),
                panel.prefix.clone(),
                entry.path_in(&panel.path),
            )
        };

        if is_archive {
            if !matches!(verb, ShellVerb::Open) {
                self.state.notice =
                    Some("Внутри архива доступно только открытие (Enter или F3)".to_string());
                return;
            }
            if is_dir {
                return;
            }
            self.open_from_archive(format!("{prefix}{name}"), window, cx);
            return;
        }

        match shell_open(&path, verb) {
            Ok(mut child) => {
                // Свойства рисует оболочка после выхода PowerShell: если процесс
                // упал, человек должен увидеть причину, а не тишину.
                if matches!(verb, ShellVerb::Properties) {
                    cx.spawn(async move |this, cx| {
                        let status = cx
                            .background_executor()
                            .spawn(async move { child.wait() })
                            .await;
                        if !matches!(status, Ok(status) if status.success()) {
                            let _ = this.update(cx, |this, cx| {
                                this.state.notice =
                                    Some("Не удалось показать свойства".to_string());
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                } else {
                    #[cfg(not(windows))]
                    cx.spawn(async move |_this, cx| {
                        let _ = cx
                            .background_executor()
                            .spawn(async move { child.wait() })
                            .await;
                    })
                    .detach();
                }
            }
            Err(err) => self.state.notice = Some(format!("Не удалось открыть: {err}")),
        }
    }
}

/// Идентификатор узла — путь. Так дерево и файловая система говорят на одном
/// языке: выбранный узел сразу превращается в `PathBuf` без словаря.
pub(crate) fn folder_id(path: &Path) -> SharedString {
    SharedString::from(path.to_string_lossy().into_owned())
}

fn node_to_item(node: &FolderNode) -> TreeItem {
    let item = TreeItem::new(folder_id(&node.path), folder_label(&node.path));
    if node.expanded {
        item.expanded(true)
            .children(node.children.iter().map(node_to_item))
    } else if node.has_children {
        item.child(
            TreeItem::new(
                SharedString::from(format!("{}::placeholder", folder_id(&node.path))),
                "…",
            )
            .disabled(true),
        )
    } else {
        item
    }
}

impl MainWindow {
    /// «…»: открыть дерево выбора папки для диалога копирования/извлечения.
    pub(crate) fn open_picker(
        &mut self,
        target: PickerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shell.picker_scroll.set_offset(point(px(0.), px(0.)));
        // Фокус забираем у поля ввода под диалогом: иначе набор текста уходил
        // бы в невидимое поле, пока открыто дерево.
        window.focus(&self.shell.focus, cx);
        let start = {
            let value = match (target, &self.state.modal) {
                (PickerTarget::Transfer, Some(Modal::Transfer(_))) => self
                    .shell
                    .transfer_input
                    .as_ref()
                    .map(|input| PathBuf::from(input.read(cx).value().to_string())),
                (PickerTarget::Extract, Some(Modal::Extract(_))) => {
                    self.shell.extract_bindings.as_ref().map(|bindings| {
                        PathBuf::from(bindings.destination.read(cx).value().to_string())
                    })
                }
                // У «Архива» в поле полный путь: дерево начинается с его
                // каталога, как системный диалог сохранения.
                (PickerTarget::CreateArchive, Some(Modal::Create(_))) => {
                    self.shell.create_bindings.as_ref().and_then(|bindings| {
                        let value = bindings.archive.read(cx).value().to_string();
                        let path = PathBuf::from(value);
                        Some(path.parent().map(Path::to_path_buf).unwrap_or(path))
                    })
                }
                _ => None,
            };
            value
                .map(|path| strip_verbatim_path(&path))
                .filter(|path| path.is_dir())
                .unwrap_or_else(|| self.active().path.clone())
        };

        // Разворачиваем цепочку до стартового каталога, чтобы он был виден
        // сразу: иначе дерево открывается свёрнутым на диске.
        let mut expanded = std::collections::BTreeSet::new();
        for ancestor in start.ancestors() {
            expanded.insert(ancestor.to_path_buf());
        }

        // Узлы читаются в фоне: опрос дисков и read_dir не морозят окно.
        let tree = cx.new(|cx| TreeState::new(cx));

        // Раскрытие и сворачивание ведёт кит; нам остаётся прочитать детей.
        // Пересборку откладываем: событие приходит из `toggle_expand`, где
        // `TreeState` уже занят, и обновлять его в этот момент нельзя.
        let weak = cx.entity().downgrade();
        cx.subscribe(&tree, move |_this, _, event: &TreeEvent, cx| {
            let (id, expand) = match event {
                TreeEvent::Expanded(id) => (id.to_string(), true),
                TreeEvent::Collapsed(id) => (id.to_string(), false),
            };
            let weak = weak.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.picker_set_expanded(&id, expand, cx);
                    cx.notify();
                });
            });
        })
        .detach();

        self.shell.picker_tree = Some(tree);
        self.state.folder_picker = Some(FolderPicker {
            target,
            expanded,
            generation: 0,
            pending_select: Some(start.to_string_lossy().into_owned()),
        });
        self.rebuild_picker_items(cx);
    }

    /// Пересборка узлов дерева в фоне. Результат применяется, только если
    /// дерево ещё то же самое и поколение не устарело (быстрые toggle'ы).
    fn rebuild_picker_items(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.state.folder_picker.as_mut() else {
            return;
        };
        picker.generation = picker.generation.wrapping_add(1);
        let generation = picker.generation;
        let expanded = picker.expanded.clone();
        let Some(tree) = self.shell.picker_tree.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let nodes = cx
                .background_executor()
                .spawn(async move { scan_tree(&expanded) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(picker) = this.state.folder_picker.as_mut() else {
                    return;
                };
                if picker.generation != generation || this.shell.picker_tree.as_ref() != Some(&tree)
                {
                    return;
                }
                let tree = this
                    .shell
                    .picker_tree
                    .clone()
                    .expect("picker has its tree binding");
                let select_id = picker
                    .pending_select
                    .take()
                    .map(SharedString::from)
                    .or_else(|| tree.read(cx).selected_item().map(|item| item.id.clone()));
                let items: Vec<TreeItem> = nodes.iter().map(node_to_item).collect();
                tree.update(cx, |state, cx| {
                    state.set_items(items, cx);
                    if let Some(id) = select_id
                        && let Some(index) = state.index_of(&id)
                    {
                        state.set_selected_index(Some(index), cx);
                        state.scroll_to_item(index, ScrollStrategy::Nearest);
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Дерево сообщило, что узел раскрыт/свёрнут: обновляем набор и перечитываем
    /// детей. Выделение и прокрутку сохраняем по id — иначе они сбросятся.
    pub(crate) fn picker_set_expanded(&mut self, id: &str, expand: bool, cx: &mut Context<Self>) {
        let Some(picker) = self.state.folder_picker.as_mut() else {
            return;
        };
        let path = PathBuf::from(id);
        if expand {
            picker.expanded.insert(path);
        } else {
            picker.expanded.remove(&path);
        }
        self.rebuild_picker_items(cx);
    }

    /// Стрелки в дереве. Клавиатуру слушает корень окна, поэтому двигаем
    /// выделение сами; мышь и раскрытие — на ките.
    pub(crate) fn picker_step(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(_picker) = self.state.folder_picker.as_ref() else {
            return;
        };
        let tree = self
            .shell
            .picker_tree
            .clone()
            .expect("picker has its tree binding");
        tree.update(cx, |state, cx| {
            let mut len = 0;
            while state.entry(len).is_some() {
                len += 1;
            }
            if len == 0 {
                return;
            }
            let next = match (state.selected_index(), up) {
                (Some(index), true) => index.saturating_sub(1),
                (Some(index), false) => (index + 1).min(len - 1),
                (None, _) => 0,
            };
            state.set_selected_index(Some(next), cx);
            state.scroll_to_item(next, ScrollStrategy::Nearest);
        });
    }

    /// «OK» в дереве: подставляем выбранный путь в поле диалога.
    /// Если ничего не выделено, дерево остаётся открытым — закрывать нечего.
    pub(crate) fn picker_ok(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.state.folder_picker.as_ref() else {
            return;
        };
        let Some(path) = self.shell.picker_tree.as_ref().and_then(|tree| {
            tree.read(cx)
                .selected_item()
                .map(|item| PathBuf::from(item.id.as_ref()))
        }) else {
            return;
        };
        let target = picker.target;
        self.state.folder_picker = None;
        self.shell.picker_tree = None;
        let text = path.display().to_string();

        match target {
            PickerTarget::Transfer => {
                if let Some(Modal::Transfer(dialog)) = &mut self.state.modal {
                    apply_picker_to_transfer(dialog, &path);
                    let text = dialog.destination_text.clone();
                    if let Some(input) = &self.shell.transfer_input {
                        input.update(cx, |state, cx| state.set_value(text, window, cx));
                    }
                }
            }
            PickerTarget::Extract => {
                if let Some(Modal::Extract(_dialog)) = &mut self.state.modal
                    && let Some(bindings) = &self.shell.extract_bindings
                {
                    bindings
                        .destination
                        .update(cx, |state, cx| state.set_value(text, window, cx));
                }
            }
            PickerTarget::CreateArchive => {
                if let Some(Modal::Create(dialog)) = &mut self.state.modal {
                    // Меняем только каталог: имя нового архива человек уже
                    // набрал, и терять его при выборе папки нельзя.
                    if let Some(bindings) = &self.shell.create_bindings {
                        let current = bindings.archive.read(cx).value().to_string();
                        let value = apply_picker_to_create(dialog, &path, &current);
                        bindings.archive.update(cx, |state, cx| {
                            let len = value.len();
                            state.set_value(value.clone(), window, cx);
                            state.set_selected_range(len..len, cx);
                        });
                        let focus = bindings.archive.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    } else {
                        apply_picker_to_create(dialog, &path, "");
                    }
                }
            }
        }
    }

    // ── address dropdown ──
    /// Открыть дерево папок у адресной строки. Стартовый каталог разворачиваем
    /// до корня, чтобы текущая папка была видна сразу.
    pub(crate) fn open_address_dropdown(&mut self, panel: usize, cx: &mut Context<Self>) {
        let start = {
            let panel = self.panel(panel);
            if panel.is_archive {
                panel
                    .path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| panel.path.clone())
            } else {
                panel.path.clone()
            }
        };
        let mut expanded = std::collections::BTreeSet::new();
        for ancestor in start.ancestors() {
            expanded.insert(ancestor.to_path_buf());
        }
        let tree = cx.new(|cx| TreeState::new(cx));
        let weak = cx.entity().downgrade();
        cx.subscribe(&tree, move |_this, _, event: &TreeEvent, cx| {
            let (id, expand) = match event {
                TreeEvent::Expanded(id) => (id.to_string(), true),
                TreeEvent::Collapsed(id) => (id.to_string(), false),
            };
            let weak = weak.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.address_dropdown_set_expanded(&id, expand, cx);
                    cx.notify();
                });
            });
        })
        .detach();

        self.state.address_edit = None;
        self.shell.address_tree = Some(tree);
        self.state.address_dropdown = Some(AddressDropdown {
            panel,
            expanded,
            generation: 0,
            pending_select: Some(start.to_string_lossy().into_owned()),
        });
        self.rebuild_address_dropdown_items(cx);
    }

    /// Пересборка узлов выпадающего дерева в фоне, как у `FolderPicker`.
    fn rebuild_address_dropdown_items(&mut self, cx: &mut Context<Self>) {
        let Some(dropdown) = self.state.address_dropdown.as_mut() else {
            return;
        };
        dropdown.generation = dropdown.generation.wrapping_add(1);
        let generation = dropdown.generation;
        let expanded = dropdown.expanded.clone();
        let Some(tree) = self.shell.address_tree.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let nodes = cx
                .background_executor()
                .spawn(async move { scan_tree(&expanded) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(dropdown) = this.state.address_dropdown.as_mut() else {
                    return;
                };
                if dropdown.generation != generation
                    || this.shell.address_tree.as_ref() != Some(&tree)
                {
                    return;
                }
                let tree = this
                    .shell
                    .address_tree
                    .clone()
                    .expect("address dropdown has its tree binding");
                let select_id = dropdown
                    .pending_select
                    .take()
                    .map(SharedString::from)
                    .or_else(|| tree.read(cx).selected_item().map(|item| item.id.clone()));
                let items: Vec<TreeItem> = nodes.iter().map(node_to_item).collect();
                tree.update(cx, |state, cx| {
                    state.set_items(items, cx);
                    if let Some(id) = select_id
                        && let Some(index) = state.index_of(&id)
                    {
                        state.set_selected_index(Some(index), cx);
                        state.scroll_to_item(index, ScrollStrategy::Nearest);
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn address_dropdown_set_expanded(&mut self, id: &str, expand: bool, cx: &mut Context<Self>) {
        let Some(dropdown) = self.state.address_dropdown.as_mut() else {
            return;
        };
        let path = PathBuf::from(id);
        if expand {
            dropdown.expanded.insert(path);
        } else {
            dropdown.expanded.remove(&path);
        }
        self.rebuild_address_dropdown_items(cx);
    }

    /// Клик по папке в выпадающем дереве: закрыть его и перейти в папку.
    pub(crate) fn address_dropdown_pick(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(dropdown) = self.state.address_dropdown.take() else {
            return;
        };
        self.activate_panel(dropdown.panel);
        let raw = path.display().to_string();
        self.navigate_to_address(dropdown.panel, false, raw, cx);
        cx.notify();
    }

    /// Попап закрылся (клик вне, Escape): состояние дерева больше не нужно.
    pub(crate) fn close_address_dropdown(&mut self, panel: usize, cx: &mut Context<Self>) {
        if self
            .state
            .address_dropdown
            .as_ref()
            .is_some_and(|dropdown| dropdown.panel == panel)
        {
            self.state.address_dropdown = None;
            self.shell.address_tree = None;
            cx.notify();
        }
    }
}
