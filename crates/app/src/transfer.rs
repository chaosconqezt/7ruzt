use crate::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferKind {
    Copy,
    Move,
}

impl TransferKind {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Copy => "Копировать в…",
            Self::Move => "Переместить в…",
        }
    }

    pub(crate) fn button(self) -> &'static str {
        match self {
            Self::Copy => "Копировать",
            Self::Move => "Переместить",
        }
    }

    pub(crate) fn job(self) -> JobKind {
        match self {
            Self::Copy => JobKind::Copy,
            Self::Move => JobKind::Move,
        }
    }
}

/// Куда именно уедет выделение.
pub(crate) enum TransferTarget {
    /// Каталог: копируем внутрь (существующий или только что созданный).
    IntoDir(PathBuf),
    /// Точный путь: один объект копируется как новый файл/папка с этим именем.
    AsPath(PathBuf),
}

/// Политика диалога извлечения → политика копирования (одинаковые по смыслу).
pub(crate) fn conflict_policy(overwrite: Overwrite) -> ConflictPolicy {
    match overwrite {
        Overwrite::All => ConflictPolicy::Replace,
        Overwrite::Skip => ConflictPolicy::Skip,
        Overwrite::Rename => ConflictPolicy::Rename,
    }
}

/// Что делать с путём назначения — как `cp` и 7-Zip:
///
/// * существующий каталог → копируем внутрь;
/// * путь со слэшем на конце или несколько объектов → создаём каталог и копируем внутрь;
/// * один объект в несуществующий путь → копируем как новый файл/папку с этим именем.
pub(crate) fn plan_transfer(
    sources: &[PathBuf],
    destination: &str,
) -> Result<TransferTarget, String> {
    let raw = destination.trim();
    if raw.is_empty() {
        return Err("Куда копировать — пусто".to_string());
    }
    let path = PathBuf::from(raw);
    let trailing_separator = raw.ends_with('\\') || raw.ends_with('/');

    if path.is_dir() {
        return Ok(TransferTarget::IntoDir(path));
    }
    if path.exists() {
        return if sources.len() == 1 {
            Ok(TransferTarget::AsPath(path))
        } else {
            Err("Нужен каталог: выделено несколько объектов".to_string())
        };
    }

    if trailing_separator || sources.len() > 1 {
        std::fs::create_dir_all(&path)
            .map_err(|err| format!("Не удалось создать каталог: {}", fs_error(&err)))?;
        return Ok(TransferTarget::IntoDir(path));
    }
    Ok(TransferTarget::AsPath(path))
}

fn validate_archive_move(destination: &Path, sources: &[PathBuf]) -> Result<(), String> {
    let destination = if destination.exists() {
        destination.canonicalize()
    } else {
        destination
            .parent()
            .unwrap_or(Path::new("."))
            .canonicalize()
            .map(|parent| parent.join(destination.file_name().unwrap_or_default()))
    }
    .map_err(|error| format!("Не удалось проверить путь архива: {}", fs_error(&error)))?;
    for source in sources {
        let source = source
            .canonicalize()
            .map_err(|error| format!("Не удалось проверить исходный путь: {}", fs_error(&error)))?;
        if destination.starts_with(&source) {
            return Err(
                "Нельзя добавлять каталог, содержащий целевой архив, или сам архив в самого себя"
                    .to_string(),
            );
        }
    }
    Ok(())
}

impl MainWindow {
    /// F5/F6: копировать или переместить выделенное в выбранный каталог.
    pub(crate) fn open_transfer(
        &mut self,
        kind: TransferKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if self.active().is_archive {
            self.notice = Some(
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
            self.notice = Some("Ничего не выделено".to_string());
            return;
        }

        // В двухпанельном режиме «Куда» по умолчанию — вторая панель: ради
        // этого F5/F6 и нажимают. Если там архив, копировать некуда — остаёмся
        // в текущем каталоге.
        let other = 1 - self.active_panel;
        let default_dir = if self.two_panel && !self.panels[other].is_archive {
            self.panels[other].path.clone()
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
                    if this.modal.is_none() {
                        window.focus(&this.focus, cx);
                    }
                }
            },
        )
        .detach();

        let focus = destination.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        self.notice = None;
        self.modal = Some(Modal::Transfer(TransferDialog {
            kind,
            sources,
            destination,
            // Не перезаписывать — безопасный вариант по умолчанию.
            overwrite: Overwrite::Skip,
            error: None,
        }));
    }

    pub(crate) fn submit_transfer(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Transfer(mut dialog)) = self.modal.take() else {
            return;
        };

        let destination = dialog.destination.read(cx).value().trim().to_string();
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
                match planned {
                    Ok(target) => {
                        // Пока планирование шло в фоне, могла стартовать другая
                        // операция. Не привязываем к ней чужой диалог повтора и
                        // не теряем запрос молча.
                        if this.job.is_some() {
                            let message = "Дождитесь окончания текущей операции".to_string();
                            if this.modal.is_none() {
                                dialog.error = Some(message);
                                this.modal = Some(Modal::Transfer(dialog));
                            } else {
                                this.notice = Some(message);
                            }
                            cx.notify();
                            return;
                        }
                        this.start_transfer(kind, sources, target, conflict_policy(overwrite), cx);
                        if let Some(job) = &mut this.job {
                            job.retry_dialog = Some(Modal::Transfer(dialog));
                        }
                    }
                    Err(err) => {
                        // Ошибку показываем в нашем диалоге, но не поверх
                        // чужого, который успели открыть за время планирования.
                        if this.modal.is_none() {
                            dialog.error = Some(err);
                            this.modal = Some(Modal::Transfer(dialog));
                        } else {
                            this.notice = Some(err);
                        }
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
        self.notice = None;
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
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }

        if move_files {
            self.notice = Some(
                "Перемещение в архив временно отключено — будет в следующих сборках".to_string(),
            );
            return;
        }

        if !archive_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(can_add_to_archive_name)
        {
            self.notice = Some(
                "Добавлять файлы можно только в 7z и ZIP: этот архив только для чтения".to_string(),
            );
            return;
        }

        if let Err(error) = validate_archive_move(&archive_path, &sources) {
            self.notice = Some(error);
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
            self.notice = Some("Нельзя упаковать архив сам в себя".to_string());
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
            self.notice = Some(format!(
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
            // `7z a` first writes source basenames at archive root. For an
            // existing archive, guard both those temporary root names and the
            // intended destination prefix before allowing 7z to update it.
            if request.destination.exists() {
                let listing = list_archive(&exe, &request.destination).map_err(|error| {
                    format!("Не удалось проверить архив перед добавлением: {error}")
                })?;
                if listing.incomplete {
                    return Err("Список архива неполон; добавление отменено, чтобы не заменить существующую запись.".to_string());
                }
                let existing: Vec<String> = listing
                    .entries
                    .into_iter()
                    .map(|entry| entry.name)
                    .collect();
                if let Some(collision) = archive_add_collision(&prefix, &request.sources, &existing)
                {
                    return Err(format!(
                        "В архиве уже есть «{collision}»: одноимённая запись не добавлена"
                    ));
                }
            }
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
        self.notice = None;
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
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }

        if files.is_empty() {
            return;
        }
        if self.panels[panel_index].is_archive && self.panels[panel_index].incomplete {
            self.notice = Some(
                "Список архива неполон; добавление заблокировано, чтобы не заменить существующую запись. Перечитайте архив и повторите операцию."
                    .to_string(),
            );
            return;
        }

        let panel = self.panel(panel_index);

        let over_list = {
            let state = panel.list_scroll.0.borrow();
            let bounds = state.base_handle.bounds();
            let x = f32::from(position.x);
            x >= f32::from(bounds.left()) && x <= f32::from(bounds.right())
        };
        let over_row = over_list && !panel.below_rows(position.y);
        let target_entry = over_row
            .then(|| panel.entry_at(position))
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
                self.notice = Some("Объекты уже в этой папке".to_string());
                return;
            }
            Err(DropError::CannotArchiveSelf) => {
                self.notice = Some("Нельзя упаковать архив сам в себя".to_string());
                return;
            }
            Err(DropError::ArchiveEditUnsupported) => {
                self.notice = Some(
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
                    archive_add_collision(&archive_prefix, &sources, &archive_existing)
                {
                    self.notice = Some(format!(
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
        if self.job.is_some() {
            self.notice = Some("Дождитесь окончания текущей операции".to_string());
            return;
        }
        if entries.is_empty() {
            self.notice = Some("Ничего не выделено".to_string());
            return;
        }
        if encrypted {
            self.notice = Some(
                "Архив зашифрован: распакуйте через «Извлечь», чтобы ввести пароль".to_string(),
            );
            return;
        }

        let target_dir = {
            let panel = self.panel(panel_index);
            if panel.is_archive {
                self.notice =
                    Some("Записи архива распаковываются в папку, а не в другой архив".to_string());
                return;
            }
            let over_list = {
                let state = panel.list_scroll.0.borrow();
                let bounds = state.base_handle.bounds();
                let x = f32::from(position.x);
                x >= f32::from(bounds.left()) && x <= f32::from(bounds.right())
            };
            let over_row = over_list && !panel.below_rows(position.y);
            let target_entry = over_row
                .then(|| panel.entry_at(position))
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
        if self.job.is_some() {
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

        self.notice = None;
        self.start_job(kind.job(), job_target, cancel, receiver, cx);
    }
}

/// Какое действие выполнять при перетаскивании.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DropAction {
    /// Копировать в каталог
    CopyInto(PathBuf),
    /// Переместить в каталог
    MoveInto(PathBuf),
    /// Добавить файлы в архив (с `move_files: true` — удалить исходники после добавления)
    AddToArchive {
        archive_path: PathBuf,
        move_files: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DropError {
    AlreadyInTargetFolder,
    CannotArchiveSelf,
    ArchiveEditUnsupported,
}

/// Определение целевого действия при сбросе файлов на панель.
pub(crate) fn resolve_drop(
    is_panel_archive: bool,
    panel_path: &Path,
    target_entry: Option<(&str, bool)>, // (name, is_dir)
    sources: &[PathBuf],
    shift: bool,
) -> Result<DropAction, DropError> {
    if is_panel_archive {
        let archive_path = panel_path.to_path_buf();
        if sources.iter().any(|s| s == &archive_path) {
            return Err(DropError::CannotArchiveSelf);
        }
        if !archive_name_writable(panel_path) {
            return Err(DropError::ArchiveEditUnsupported);
        }
        return Ok(DropAction::AddToArchive {
            archive_path,
            move_files: shift,
        });
    }

    match target_entry {
        Some((name, false)) if is_archive_name(name) => {
            let archive_path = panel_path.join(name);
            if sources.iter().any(|s| s == &archive_path) {
                return Err(DropError::CannotArchiveSelf);
            }
            if !can_add_to_archive_name(name) {
                return Err(DropError::ArchiveEditUnsupported);
            }
            Ok(DropAction::AddToArchive {
                archive_path,
                move_files: shift,
            })
        }
        Some((name, true)) => {
            let target_dir = panel_path.join(name);
            if sources.iter().all(|path| parent_is(path, &target_dir)) {
                return Err(DropError::AlreadyInTargetFolder);
            }
            if shift {
                Ok(DropAction::MoveInto(target_dir))
            } else {
                Ok(DropAction::CopyInto(target_dir))
            }
        }
        _ => {
            let target_dir = panel_path.to_path_buf();
            if sources.iter().all(|path| parent_is(path, &target_dir)) {
                return Err(DropError::AlreadyInTargetFolder);
            }
            if shift {
                Ok(DropAction::MoveInto(target_dir))
            } else {
                Ok(DropAction::CopyInto(target_dir))
            }
        }
    }
}

fn archive_name_writable(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(can_add_to_archive_name)
}

/// Первое совпадение имени в целевой папке архива. `7z a` может молча
/// заменить запись с тем же путём, поэтому проверяем корень и подпапки.
fn archive_collision(prefix: &str, sources: &[PathBuf], existing: &[String]) -> Option<String> {
    let prefix = prefix.trim_matches('/');
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        let name = name.to_string_lossy();
        let target = if prefix.is_empty() {
            name.into_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if existing
            .iter()
            .any(|entry| entry == &target || entry.starts_with(&format!("{target}/")))
        {
            return Some(target);
        }
    }
    None
}

/// Архивное добавление временно пишет все источники в корень, затем `rn`
/// перемещает их в `prefix`. Поэтому обе группы имён должны быть свободны.
fn archive_add_collision(prefix: &str, sources: &[PathBuf], existing: &[String]) -> Option<String> {
    archive_collision("", sources, existing)
        .or_else(|| archive_collision(prefix, sources, existing))
}

#[cfg(test)]
mod tests {
    use super::{
        DropAction, DropError, archive_add_collision, archive_collision, resolve_drop,
        validate_archive_move,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn archive_move_rejects_self_and_destination_inside_source() {
        let directory = super::temp_open_dir().unwrap();
        let source = directory.join("source");
        std::fs::create_dir(&source).unwrap();
        let archive = directory.join("out.7z");
        std::fs::write(&archive, b"archive").unwrap();
        assert!(validate_archive_move(&archive, std::slice::from_ref(&archive)).is_err());
        assert!(
            validate_archive_move(&source.join("new.7z"), std::slice::from_ref(&source)).is_err()
        );
        assert!(validate_archive_move(&archive, std::slice::from_ref(&source)).is_ok());
        assert!(
            validate_archive_move(&directory.join("new.7z"), std::slice::from_ref(&source)).is_ok()
        );
        assert_eq!(std::fs::read(&archive).unwrap(), b"archive");
        assert!(source.is_dir());
        std::fs::remove_file(archive).unwrap();
        std::fs::remove_dir(source).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn drop_on_folder_copies_without_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action =
            resolve_drop(false, panel_path, Some(("docs", true)), &sources, false).unwrap();
        assert_eq!(action, DropAction::CopyInto(panel_path.join("docs")));
    }

    #[test]
    fn drop_on_folder_moves_with_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action = resolve_drop(false, panel_path, Some(("docs", true)), &sources, true).unwrap();
        assert_eq!(action, DropAction::MoveInto(panel_path.join("docs")));
    }

    #[test]
    fn drop_on_archive_adds_without_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action = resolve_drop(
            false,
            panel_path,
            Some(("backup.7z", false)),
            &sources,
            false,
        )
        .unwrap();
        assert_eq!(
            action,
            DropAction::AddToArchive {
                archive_path: panel_path.join("backup.7z"),
                move_files: false,
            }
        );
    }

    #[test]
    fn drop_on_archive_moves_with_shift() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let action =
            resolve_drop(false, panel_path, Some(("data.zip", false)), &sources, true).unwrap();
        assert_eq!(
            action,
            DropAction::AddToArchive {
                archive_path: panel_path.join("data.zip"),
                move_files: true,
            }
        );
    }

    #[test]
    fn drop_inside_archive_adds_files() {
        let panel_path = Path::new("work").join("archive.7z");
        let sources = vec![Path::new("other").join("file.txt")];
        let action = resolve_drop(true, &panel_path, None, &sources, false).unwrap();
        assert_eq!(
            action,
            DropAction::AddToArchive {
                archive_path: Path::new("work").join("archive.7z"),
                move_files: false,
            }
        );
    }

    #[test]
    fn drop_archive_onto_itself_is_refused() {
        let panel_path = Path::new("work");
        let self_archive = panel_path.join("archive.7z");
        let sources = vec![self_archive];
        let err = resolve_drop(
            false,
            panel_path,
            Some(("archive.7z", false)),
            &sources,
            false,
        )
        .unwrap_err();
        assert_eq!(err, DropError::CannotArchiveSelf);
    }

    #[test]
    fn drop_already_in_folder_is_refused() {
        let panel_path = Path::new("work");
        let sources = vec![panel_path.join("file.txt")];
        let err = resolve_drop(false, panel_path, None, &sources, false).unwrap_err();
        assert_eq!(err, DropError::AlreadyInTargetFolder);
    }

    #[test]
    fn drop_on_read_only_archive_explains_why_add_is_refused() {
        let panel_path = Path::new("work");
        let sources = vec![Path::new("other").join("file.txt")];
        let err = resolve_drop(
            false,
            panel_path,
            Some(("data.tar", false)),
            &sources,
            false,
        )
        .unwrap_err();
        assert_eq!(err, DropError::ArchiveEditUnsupported);

        let open_tar = panel_path.join("data.tar");
        let err = resolve_drop(true, &open_tar, None, &sources, false).unwrap_err();
        assert_eq!(err, DropError::ArchiveEditUnsupported);
    }

    #[test]
    fn adding_into_archive_subfolder_detects_existing_target() {
        let sources = vec![PathBuf::from("work").join("a.txt")];
        let existing = vec!["docs/a.txt".to_string(), "docs/old.txt".to_string()];
        assert_eq!(
            archive_collision("docs/", &sources, &existing).as_deref(),
            Some("docs/a.txt")
        );
        assert!(archive_collision("docs/img/", &sources, &existing).is_none());
        assert!(archive_collision("", &sources, &existing).is_none());

        let root_sources = vec![PathBuf::from("work").join("root.txt")];
        let root_existing = vec!["root.txt".to_string()];
        assert_eq!(
            archive_collision("", &root_sources, &root_existing).as_deref(),
            Some("root.txt")
        );
    }

    #[test]
    fn archive_add_rejects_name_collision_in_staging_root() {
        let sources = vec![PathBuf::from("work").join("same.txt")];
        let existing = vec!["same.txt".to_string()];
        // Even though docs/same.txt is free, create() would first overwrite
        // same.txt in the archive root before the later rename into docs/.
        assert_eq!(
            archive_add_collision("docs", &sources, &existing).as_deref(),
            Some("same.txt")
        );
    }

    #[test]
    fn archive_add_rejects_name_collision_in_target_prefix() {
        let sources = vec![PathBuf::from("work").join("same.txt")];
        let existing = vec!["docs/same.txt".to_string()];
        assert_eq!(
            archive_add_collision("docs", &sources, &existing).as_deref(),
            Some("docs/same.txt")
        );
    }
}
// ── fsutil ──
pub(crate) fn open_failure(name: &str, error: &str) -> String {
    let reason = error
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("ERROR: "))
        .unwrap_or_else(|| error.trim());
    format!("«{name}» не открывается как архив: {reason}")
}

/// Лежит ли файл в этом каталоге.
///
/// Сравниваем канонические пути: перетащенный путь приходит абсолютным, а
/// открытый каталог мог быть передан относительным (`.\target\smoke`).
pub(crate) fn parent_is(path: &std::path::Path, dir: &std::path::Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    match (std::fs::canonicalize(parent), std::fs::canonicalize(dir)) {
        (Ok(parent), Ok(dir)) => parent == dir,
        _ => parent == dir,
    }
}

/// Лежит ли путь внутри рабочей папки проекта (включая её саму).
///
/// Сравниваем лексически нормализованные абсолютные пути: цель может ещё не
/// существовать (ввод в адресной строке), поэтому `canonicalize` не годится.
/// Симлинки не раскрываются — для предупреждения этого достаточно.
pub(crate) fn path_inside_root(root: &std::path::Path, target: &std::path::Path) -> bool {
    let root = normalize_path(root);
    let target = normalize_path(target);
    let mut root_parts = root.components();
    let mut target_parts = target.components();
    loop {
        match (root_parts.next(), target_parts.next()) {
            (None, _) => return true,
            (Some(_), None) => return false,
            (Some(root), Some(target)) if component_eq(root.as_os_str(), target.as_os_str()) => {}
            _ => return false,
        }
    }
}

fn normalize_path(path: &std::path::Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn component_eq(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// Суммарный размер и число файлов под путями источников.
///
/// Нужно окну прогресса: 7z в CLI сообщает только процент, а «Всего»/«Скорость»
/// без объёма не посчитать. Обход идёт в фоновом потоке — на UI это заморозило бы
/// окно, а 7z всё равно пройдёт по тем же каталогам. Отмена проверяется на
/// каждом шаге: иначе после «Отмены» ещё долго считали бы дерево.
pub(crate) fn scan_totals(
    paths: &[PathBuf],
    cancelled: &std::sync::atomic::AtomicBool,
) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    for path in paths {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        scan_path(path, &mut bytes, &mut files, cancelled);
    }
    (bytes, files)
}

pub(crate) fn scan_path(
    path: &std::path::Path,
    bytes: &mut u64,
    files: &mut u64,
    cancelled: &std::sync::atomic::AtomicBool,
) {
    if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // symlink_metadata, а не metadata: в ссылку не заходим, иначе junction
    // в Windows может увести обход по кругу.
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        *files += 1;
        return;
    }
    if meta.is_file() {
        *bytes += meta.len();
        *files += 1;
        return;
    }
    if meta.is_dir()
        && let Ok(entries) = std::fs::read_dir(path)
    {
        for entry in entries.flatten() {
            scan_path(&entry.path(), bytes, files, cancelled);
        }
    }
}

/// Находит рабочий 7-Zip. Блокирующая (при первом вызове — `7z i`):
/// звать из фонового потока.
pub(crate) fn resolve_tool() -> Result<archiver_core::ResolvedTool, String> {
    Locator::for_current_exe()
        .map_err(|err| err.to_string())
        .and_then(|locator| {
            locator
                .resolve()
                .map_err(|err| format!("7-Zip недоступен: {err}"))
        })
}

/// Листинг архива через найденный 7-Zip.
///
/// Отдельной функцией, а не методом окна: её зовут и обычная загрузка (`reload`),
/// и вход в архив по Enter, которому нужно узнать об ошибке до переезда.
pub(crate) fn read_archive(
    path: &std::path::Path,
    cancelled: &AtomicBool,
) -> Result<Listing, String> {
    let tool = resolve_tool()?;
    list_archive_cancellable(&tool.info.exe, path, cancelled)
        .map_err(|err| format!("не удалось открыть архив: {err}"))
}

/// Содержимое панели, прочитанное с диска/из архива.
pub(crate) struct PanelRead {
    pub entries: Vec<Entry>,
    pub kind: Option<String>,
    pub encrypted: bool,
    pub is_archive: bool,
    /// Неполный листинг: часть записей 7z прочитать не смог.
    pub incomplete: bool,
    pub warning: Option<String>,
}

/// Блокирующее чтение содержимого панели: каталог или архив (`7z i` + `7z l`).
/// Звать ТОЛЬКО из фонового потока — на UI это заморозило бы окно.
pub(crate) fn read_panel(
    path: &std::path::Path,
    cancelled: &AtomicBool,
) -> Result<PanelRead, String> {
    if path.is_dir() {
        let entries =
            list_dir(path).map_err(|err| format!("не удалось прочитать каталог: {err}"))?;
        Ok(PanelRead {
            entries,
            kind: None,
            encrypted: false,
            is_archive: false,
            incomplete: false,
            warning: None,
        })
    } else {
        let listing = read_archive(path, cancelled)?;
        let warning = listing.incomplete.then(|| {
            if listing.warnings.trim().is_empty() {
                "Список архива может быть неполным".to_string()
            } else {
                format!("Список архива может быть неполным: {}", listing.warnings)
            }
        });
        Ok(PanelRead {
            entries: listing.entries,
            kind: listing.kind,
            encrypted: listing.encrypted,
            is_archive: true,
            incomplete: listing.incomplete,
            warning,
        })
    }
}

/// Отображает путь в адресной строке без потери не-UTF-8 байтов на Unix.
/// `%` кодируется как `%25`, чтобы обратное преобразование было однозначным.
pub(crate) fn encode_address_path(path: &std::path::Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        encode_address_bytes(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        path.display().to_string()
    }
}

#[cfg(unix)]
fn encode_address_bytes(bytes: &[u8]) -> String {
    let mut encoded = String::new();
    let mut offset = 0;
    while offset < bytes.len() {
        match std::str::from_utf8(&bytes[offset..]) {
            Ok(valid) => {
                encoded.push_str(&valid.replace('%', "%25"));
                break;
            }
            Err(error) => {
                let valid_len = error.valid_up_to();
                if valid_len > 0 {
                    let valid = std::str::from_utf8(&bytes[offset..offset + valid_len])
                        .expect("valid_up_to guarantees valid UTF-8");
                    encoded.push_str(&valid.replace('%', "%25"));
                    offset += valid_len;
                    continue;
                }
                encoded.push_str(&format!("%{:02X}", bytes[offset]));
                offset += 1;
            }
        }
    }
    encoded
}

fn decode_address_path(address: &str) -> PathBuf {
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        let raw = address.as_bytes();
        let mut bytes = Vec::with_capacity(raw.len());
        let mut offset = 0;
        while offset < raw.len() {
            if raw[offset] == b'%'
                && offset + 2 < raw.len()
                && let (Some(high), Some(low)) =
                    (hex_digit(raw[offset + 1]), hex_digit(raw[offset + 2]))
            {
                bytes.push((high << 4) | low);
                offset += 3;
                continue;
            }
            let character = address[offset..]
                .chars()
                .next()
                .expect("offset is within the UTF-8 string");
            let mut buffer = [0; 4];
            bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            offset += character.len_utf8();
        }
        PathBuf::from(OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(address)
    }
}

#[cfg(unix)]
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Разбирает введённый адрес относительно базы панели: каталог или архив
/// с подкаталогом. Блокирующая (метаданные ФС) — звать из фонового потока.
pub(crate) fn resolve_address(
    base: &std::path::Path,
    address: &str,
) -> Result<(PathBuf, String), String> {
    let address = clean_address_text(address);
    if address.is_empty() {
        return Err("Введите путь к папке или архиву".to_string());
    }
    let requested = base.join(decode_address_path(&address));
    if requested.is_dir() {
        let path = requested.canonicalize().map_err(|err| fs_error(&err))?;
        return Ok((path, String::new()));
    }
    let archive = requested
        .ancestors()
        .find(|path| path.is_file())
        .ok_or_else(|| "Папка или архив не найдены".to_string())?;
    let prefix = requested
        .strip_prefix(archive)
        .map_err(|err| err.to_string())?
        .to_string_lossy()
        .replace('\\', "/");
    Ok((archive.to_path_buf(), prefix.trim_matches('/').to_string()))
}

/// Текст из буфера обмена пригодный для адреса.
///
/// «Копировать как путь» в Проводнике кладёт путь в кавычках, а некоторые
/// программы добавляют перевод строки. Раньше такой путь не открывался:
/// `Path::join` искал папку с кавычкой в имени. Кавычки снимаем только
/// парные, чтобы не испортить имя, которое действительно начинается с `"`.
pub(crate) fn clean_address_text(text: &str) -> String {
    let trimmed = text.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    unquoted
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect::<String>()
        .trim()
        .to_string()
}

/// Есть ли в листинге архива подкаталог `prefix` (для адреса вида `a.7z\docs`).
pub(crate) fn prefix_exists(entries: &[Entry], prefix: &str) -> bool {
    let directory = format!("{prefix}/");
    entries.iter().any(|entry| {
        let name = entry.name.replace('\\', "/");
        name.starts_with(&directory) || (entry.is_dir && name.trim_end_matches('/') == prefix)
    })
}

/// Каталог и префикс для подсказок адреса: введённый путь режем на родитель
/// и хвост. Хвостовой разделитель означает «показать содержимое этого каталога».
/// Абсолютный путь в вводе замещает базу (`Path::join` так умеет).
pub(crate) fn split_address_hint(base: &std::path::Path, value: &str) -> (PathBuf, String) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return (base.to_path_buf(), String::new());
    }
    let requested = base.join(trimmed);
    if trimmed.ends_with('\\') || trimmed.ends_with('/') {
        return (requested, String::new());
    }
    let parent = requested
        .parent()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| base.to_path_buf());
    let prefix = requested
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    (parent, prefix)
}

/// Подсказки адреса: дети каталога с префиксом, каталоги первыми, не больше 12.
/// Блокирующая (read_dir) — звать из фонового потока.
pub(crate) fn list_address_suggestions(
    dir: &std::path::Path,
    prefix: &str,
) -> Vec<(PathBuf, bool)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix_lower = prefix.to_lowercase();
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().starts_with(&prefix_lower) {
            continue;
        }
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            dirs.push((entry.path(), true));
        } else {
            files.push((entry.path(), false));
        }
    }
    dirs.sort();
    files.sort();
    dirs.extend(files);
    dirs.truncate(12);
    dirs
}

/// Хвост адреса после последнего разделителя: то, что человек уже набрал.
fn address_tail(value: &str) -> &str {
    value.rsplit(['\\', '/']).next().unwrap_or(value)
}

/// Остаток имени после набранного хвоста, без учёта регистра.
///
/// `completion_rest("Windows", "wi") == Some("ndows")`. `None` — имя не
/// начинается с хвоста; тогда подсказка не подходит.
pub(crate) fn completion_rest(name: &str, typed: &str) -> Option<String> {
    let mut chars = name.char_indices();
    let mut end = 0;
    for typed_char in typed.chars() {
        let (index, name_char) = chars.next()?;
        // `to_lowercase` у `char` понимает Unicode, поэтому «Док» дополнит
        // «Документы», а не только латиницу.
        if !name_char.to_lowercase().eq(typed_char.to_lowercase()) {
            return None;
        }
        end = index + name_char.len_utf8();
    }
    Some(name[end..].to_string())
}

/// Бледный хвост, который дополняет набранный адрес.
///
/// Если совпадений несколько, показываем их общий префикс (как shell: Tab
/// дополнит до него). Когда общего префикса нет, берём первый вариант, который
/// действительно что-то дополняет, — иначе Tab на точном имени файла молчал бы.
pub(crate) fn completion_ghost(value: &str, suggestions: &[(PathBuf, bool)]) -> Option<String> {
    if suggestions.is_empty() {
        return None;
    }
    let typed = address_tail(value);
    let rests: Vec<(String, bool)> = suggestions
        .iter()
        .filter_map(|(path, is_dir)| {
            let name = path.file_name()?.to_string_lossy();
            completion_rest(&name, typed).map(|rest| (rest, *is_dir))
        })
        .collect();
    if rests.is_empty() {
        return None;
    }
    if rests.len() == 1 {
        let (rest, is_dir) = &rests[0];
        // Точное имя файла дополнять нечем — пустой хвост не рисуем.
        return (*is_dir || !rest.is_empty()).then(|| finish_completion(rest, *is_dir));
    }
    let common = common_prefix(rests.iter().map(|(rest, _)| rest.as_str()));
    if !common.is_empty() {
        return Some(common);
    }
    // Общего продолжения нет: подсказка была бы произвольным первым именем
    // из каталога. Для адресной строки это только мешает — ждём следующего
    // символа или пользуемся выпадающим деревом папок.
    None
}

/// Каталогу добавляем разделитель: Tab сразу открывает следующий уровень.
fn finish_completion(rest: &str, is_dir: bool) -> String {
    if is_dir && !rest.ends_with(std::path::MAIN_SEPARATOR) {
        format!("{rest}{}", std::path::MAIN_SEPARATOR)
    } else {
        rest.to_string()
    }
}

/// Наибольший общий префикс строк (по байтам, с выравниванием по границе UTF-8).
fn common_prefix<'a>(mut items: impl Iterator<Item = &'a str>) -> String {
    let Some(first) = items.next() else {
        return String::new();
    };
    let mut prefix = first.to_string();
    for item in items {
        let mut len = prefix
            .bytes()
            .zip(item.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while len > 0 && !prefix.is_char_boundary(len) {
            len -= 1;
        }
        prefix.truncate(len);
        if prefix.is_empty() {
            break;
        }
    }
    prefix
}

/// Зашифрован ли архив, который мы ещё не открывали. Блокирующая: звать
/// из фонового потока. Ошибку чтения считаем как «неизвестно» — битый архив
/// проверить всё равно надо, а лишний вопрос о пароле только помешает.
pub(crate) fn probe_encrypted(archive: &std::path::Path) -> bool {
    let Ok(tool) = resolve_tool() else {
        return false;
    };
    list_archive(&tool.info.exe, archive)
        .map(|listing| listing.encrypted)
        .unwrap_or(false)
}

/// Временная папка для просмотра файла из архива: `%TEMP%\7zO…`, как в 7-Zip FM.
///
/// Имя уникально (счётчик процесса + наносекунды): два открытых файла не должны
/// затирать друг друга, а повторное открытие — попадать в старое содержимое.
pub(crate) fn temp_open_dir() -> std::io::Result<PathBuf> {
    use std::sync::atomic::AtomicU64;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("7zO{stamp:x}-{seq:x}"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Можно ли безопасно передать путь записи архиву.
///
/// Запрещаем traversal/абсолютные пути на всех ОС и символы wildcard, иначе
/// 7z может раскрыть выбранную запись как маску. Ограничения файловой системы
/// Windows применяем только при извлечении на Windows: POSIX-имена с `:`, `?`
/// или конечной точкой допустимы на Unix.
pub(crate) fn entry_path_is_safe(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') {
        return false;
    }
    let mut components: Vec<&str> = name.split('/').collect();
    if components.last() == Some(&"") {
        components.pop();
    }
    if components.is_empty()
        || components.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || part.chars().any(|ch| matches!(ch, '*' | '?' | '[' | ']'))
        })
    {
        return false;
    }
    if components[0].len() == 2
        && components[0].as_bytes()[0].is_ascii_alphabetic()
        && components[0].as_bytes()[1] == b':'
    {
        return false;
    }
    #[cfg(windows)]
    if !components.iter().all(|part| check_name(part).is_ok()) {
        return false;
    }
    true
}

/// Имя объекта для сообщений: без пути, но с запасным вариантом.
pub(crate) fn name_of(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Ошибка файловой операции по-русски и коротко.
pub(crate) fn fs_error(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::AlreadyExists => "такое имя уже занято".to_string(),
        std::io::ErrorKind::PermissionDenied => "нет прав доступа".to_string(),
        std::io::ErrorKind::NotFound => "объект не найден".to_string(),
        std::io::ErrorKind::InvalidInput => err.to_string(),
        _ => err.to_string(),
    }
}

#[cfg(test)]
mod tests_fsutil {
    use super::{
        clean_address_text, completion_ghost, completion_rest, entry_path_is_safe,
        path_inside_root, split_address_hint, temp_open_dir,
    };

    #[test]
    fn clipboard_path_drops_quotes_and_line_breaks() {
        assert_eq!(clean_address_text("  C:\\Windows  "), "C:\\Windows");
        assert_eq!(
            clean_address_text("\"C:\\Program Files\""),
            "C:\\Program Files"
        );
        assert_eq!(clean_address_text("'D:/data'\r\n"), "D:/data");
        // Парные кавычки снимаем, одиночную внутри имени не трогаем.
        assert_eq!(clean_address_text("\"C:\\a'b\""), "C:\\a'b");
    }

    #[test]
    fn workspace_root_contains_itself_and_children_only() {
        let root = std::env::temp_dir().join("archiver-workspace-root");
        assert!(path_inside_root(&root, &root));
        assert!(path_inside_root(&root, &root.join("docs")));
        assert!(path_inside_root(
            &root,
            &root.join("docs").join("..").join("file.txt")
        ));
        assert!(!path_inside_root(
            &root,
            &root.join("..").join("outside").join("file.txt")
        ));
        assert!(!path_inside_root(
            &root,
            &root.parent().unwrap().join("outside")
        ));
        // Похожее имя — не вложенный путь.
        assert!(!path_inside_root(
            &root,
            &root.with_file_name("archiver-workspace-root2")
        ));
    }

    #[test]
    fn completion_adds_rest_of_the_name_and_separator_for_directories() {
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(completion_rest("Windows", "wi").as_deref(), Some("ndows"));
        assert_eq!(completion_rest("Windows", "Wi").as_deref(), Some("ndows"));
        assert_eq!(completion_rest("Windows", "x"), None);
        assert_eq!(
            completion_rest("Документы", "док").as_deref(),
            Some("ументы")
        );
        let dir = std::path::PathBuf::from("C:/Windows");
        assert_eq!(
            completion_ghost("C:\\Wi", &[(dir.clone(), true)]),
            Some(format!("ndows{sep}"))
        );
        assert_eq!(
            completion_ghost("C:\\Windows", &[(dir, true)]),
            Some(sep.to_string())
        );
    }

    #[test]
    fn completion_uses_common_prefix_when_matches_diverge() {
        let suggestions = vec![
            (std::path::PathBuf::from("C:/Windows"), true),
            (std::path::PathBuf::from("C:/WinRAR"), true),
        ];
        // Общий хвост «n»: Tab дополнит до C:\Win.
        assert_eq!(
            completion_ghost("C:\\Wi", &suggestions).as_deref(),
            Some("n")
        );
        // Общего хвоста нет — не подставляем произвольное первое имя.
        assert_eq!(completion_ghost("C:\\Win", &suggestions), None);
    }

    #[test]
    fn completion_handles_trailing_separator_and_empty_tail() {
        let sep = std::path::MAIN_SEPARATOR;
        let child = vec![(std::path::PathBuf::from("C:/Windows/System32"), true)];
        assert_eq!(
            completion_ghost("C:\\Windows\\", &child),
            Some(format!("System32{sep}"))
        );
        assert_eq!(completion_ghost("", &child), Some(format!("System32{sep}")));
        assert_eq!(completion_ghost("C:\\x", &[]), None);
    }

    #[test]
    fn entry_paths_reject_traversal_and_unsafe_names() {
        assert!(entry_path_is_safe("readme.txt"));
        assert!(entry_path_is_safe("docs/img/photo.png"));
        assert!(!entry_path_is_safe("../evil.txt"));
        assert!(!entry_path_is_safe("docs/../../evil.txt"));
        assert!(!entry_path_is_safe("C:/evil.txt"));
        assert!(!entry_path_is_safe("/evil.txt"));
        assert!(!entry_path_is_safe("docs\\evil.txt"));
        assert!(!entry_path_is_safe("docs/./evil.txt"));
        assert!(!entry_path_is_safe("a?.txt"));
        assert!(!entry_path_is_safe("star*.log"));
        assert!(!entry_path_is_safe("docs/[a-z].txt"));
        assert!(!entry_path_is_safe("docs//empty.txt"));
        assert!(!entry_path_is_safe(""));
        #[cfg(unix)]
        {
            assert!(entry_path_is_safe("colon:name.txt"));
            assert!(entry_path_is_safe("trail."));
            assert!(entry_path_is_safe("CON"));
        }
        #[cfg(windows)]
        {
            assert!(!entry_path_is_safe("colon:name.txt"));
            assert!(!entry_path_is_safe("trail."));
            assert!(!entry_path_is_safe("CON"));
        }
    }

    #[test]
    fn temp_open_dirs_are_unique_and_created() {
        let first = temp_open_dir().expect("временная папка создаётся");
        let second = temp_open_dir().expect("временная папка создаётся");
        assert_ne!(first, second);
        assert!(first.is_dir());
        assert!(second.is_dir());
        assert!(first.starts_with(std::env::temp_dir()));
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn address_hint_splits_parent_and_prefix() {
        let base = std::path::Path::new("C:/base");
        // Пустой ввод — содержимое базы.
        assert_eq!(
            split_address_hint(base, ""),
            (base.to_path_buf(), String::new())
        );
        // Хвост — префикс имени в родителе.
        let (dir, prefix) = split_address_hint(base, "sub/na");
        assert_eq!(dir, base.join("sub"));
        assert_eq!(prefix, "na");
        // Хвостовой разделитель — содержимое введённого каталога. На Windows
        // это `\`, на Unix — `/`: обратный слэш там обычный символ имени, а
        // «C:/base» не абсолютный, поэтому хвостовые кейсы платформенны.
        #[cfg(windows)]
        let (dir, prefix) = split_address_hint(base, "sub\\");
        #[cfg(not(windows))]
        let (dir, prefix) = split_address_hint(base, "sub/");
        assert_eq!(dir, base.join("sub"));
        assert!(prefix.is_empty());
        // Абсолютный путь замещает базу.
        #[cfg(windows)]
        let (dir, prefix) = split_address_hint(base, "D:/other/fo");
        #[cfg(not(windows))]
        let (dir, prefix) = split_address_hint(base, "/other/fo");
        #[cfg(windows)]
        assert_eq!(dir, std::path::Path::new("D:/other"));
        #[cfg(not(windows))]
        assert_eq!(dir, std::path::Path::new("/other"));
        assert_eq!(prefix, "fo");
    }
}
// ── shell ──
#[derive(Clone, Copy)]
pub(crate) enum ShellVerb {
    Open,
    Edit,
    Properties,
}

/// Открывает путь системной оболочкой.
///
/// `windows`-крейт не тянем (`unsafe` запрещён правилами), поэтому через
/// PowerShell: `Start-Process` — это ShellExecute, свойства — через
/// `Shell.Application`. Действие редкое и по нажатию, лишние 200–300 мс на
/// запуск PowerShell не заметны.
pub(crate) fn shell_open(path: &Path, verb: ShellVerb) -> std::io::Result<std::process::Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let quoted = path.display().to_string().replace('\'', "''");
        let script = match verb {
            ShellVerb::Open => format!("Start-Process -FilePath '{quoted}'"),
            // Если у типа файла нет глагола Edit, Windows открывает программу
            // по умолчанию — ровно как проводник (F3 и F4 тогда совпадают).
            ShellVerb::Edit => format!(
                "try {{ Start-Process -FilePath '{quoted}' -Verb Edit -ErrorAction Stop }} \
                 catch {{ Start-Process -FilePath '{quoted}' }}"
            ),
            // Свойства: глагол `properties` через Shell.Application на части
            // сборок Windows не показывает диалог. Рабочий путь — ShellExecuteEx
            // с SEE_MASK_INVOKEIDLIST; собираем вызов в PowerShell (без unsafe).
            ShellVerb::Properties => PROPERTIES_SCRIPT.replace("__PATH__", &quoted),
        };

        let mut command = std::process::Command::new("powershell");
        // `-EncodedCommand` вместо `-Command`: скрипт с кавычками и here-string
        // переживает передачу аргументом без экранирования, которое PowerShell
        // и Windows понимают по-разному.
        let encoded = powershell_encoded(&script);
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded,
        ]);
        command.creation_flags(CREATE_NO_WINDOW);
        command.spawn()
    }
    #[cfg(not(windows))]
    {
        if !matches!(verb, ShellVerb::Open) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "на этой платформе доступно только открытие",
            ));
        }
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(program).arg(path).spawn()
    }
}

/// Кодирует PowerShell-скрипт для `-EncodedCommand`: UTF-16LE и Base64.
#[cfg(windows)]
pub(crate) fn powershell_encoded(script: &str) -> String {
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64(&bytes)
}

#[cfg(windows)]
pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((triple >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((triple >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(triple & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// PowerShell-скрипт для системного диалога свойств.
///
/// `ShellExecuteEx` с `SEE_MASK_INVOKEIDLIST` (0x0C) — способ показать штатные
/// свойства файла без `unsafe` и без `windows`-крейта: `Add-Type` компилирует
/// крошечную обёртку в памяти. Глагол `properties` через `Shell.Application`
/// на части сборок Windows молчит, поэтому здесь P/Invoke.
#[cfg(windows)]
const PROPERTIES_SCRIPT: &str = r#"$src = @"
using System;
using System.Runtime.InteropServices;
public static class ArchiverShell {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct SEI {
        public int cbSize; public uint fMask; public IntPtr hwnd;
        public string lpVerb; public string lpFile; public string lpParameters; public string lpDirectory;
        public int nShow; public IntPtr hInstApp; public IntPtr lpIDList; public string lpClass;
        public IntPtr hkeyClass; public uint dwHotKey; public IntPtr hIcon; public IntPtr hProcess;
    }
    [DllImport("shell32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool ShellExecuteEx(ref SEI info);
    public static bool ShowProperties(string path) {
        var info = new SEI();
        info.cbSize = Marshal.SizeOf(typeof(SEI));
        info.fMask = 0x0000000C;
        info.lpVerb = "properties";
        info.lpFile = path;
        info.nShow = 1;
        return ShellExecuteEx(ref info);
    }
}
"@
Add-Type -TypeDefinition $src
if (-not [ArchiverShell]::ShowProperties('__PATH__')) { exit 1 }
"#;

#[cfg(all(test, windows))]
mod tests_shell {
    use super::{base64, powershell_encoded};

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn powershell_encoding_is_utf16_le() {
        // 'A' в UTF-16LE — 0x41 0x00, в base64 это «QQA=».
        assert_eq!(powershell_encoded("A"), "QQA=");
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
                self.notice = Some("Ничего не выделено".to_string());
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
                self.notice =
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
                                this.notice = Some("Не удалось показать свойства".to_string());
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
            Err(err) => self.notice = Some(format!("Не удалось открыть: {err}")),
        }
    }
}
// ── picker ──
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerTarget {
    Transfer,
    Extract,
    /// «…» у поля «Архив»: выбираем папку, имя файла остаётся прежним.
    CreateArchive,
}

/// Дерево каталогов для выбора папки (как «Обзор папок» в 7-Zip).
///
/// Узлы и раскрытие ведёт кит (`TreeState`), мы храним только то, чего в ките
/// нет: какие каталоги уже прочитаны с диска и куда вернуть выбор.
pub(crate) struct FolderPicker {
    pub(crate) target: PickerTarget,
    /// Состояние дерева кита: выделение, прокрутка, мышь — его.
    pub(crate) tree: Entity<TreeState>,
    /// Какие узлы развёрнуты. Дети читаются только для них — иначе обход
    /// всего диска на каждое открытие.
    pub(crate) expanded: BTreeSet<PathBuf>,
    /// Поколение пересборки: устаревший фоновый результат не применяется.
    generation: u64,
    /// Что выделить после первой загрузки (стартовый каталог).
    pending_select: Option<SharedString>,
}

/// Выпадающее дерево папок у адресной строки — как в 7-Zip FM.
///
/// От `FolderPicker` отличается не только оформлением: здесь клик по узлу
/// сразу переходит в папку, а не ждёт «ОК». Сканирование и раскрытие общие.
pub(crate) struct AddressDropdown {
    pub(crate) panel: usize,
    pub(crate) tree: Entity<TreeState>,
    expanded: BTreeSet<PathBuf>,
    generation: u64,
    pending_select: Option<SharedString>,
}

/// Корни дерева папок — диски (Windows) или корень файловой системы (Unix).
#[cfg(windows)]
pub(crate) fn drive_roots() -> Vec<PathBuf> {
    (b'C'..=b'Z')
        .map(|letter| format!("{}:\\", letter as char))
        .filter(|path| Path::new(path).is_dir())
        .map(PathBuf::from)
        .collect()
}

#[cfg(not(windows))]
pub(crate) fn drive_roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

pub(crate) fn folder_has_children(path: &Path) -> bool {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        })
        .unwrap_or(false)
}

pub(crate) fn folder_children(path: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort_by_key(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    dirs
}

pub(crate) fn folder_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Идентификатор узла — путь. Так дерево и файловая система говорят на одном
/// языке: выбранный узел сразу превращается в `PathBuf` без словаря.
pub(crate) fn folder_id(path: &Path) -> SharedString {
    SharedString::from(path.to_string_lossy().into_owned())
}

/// Узел дерева: у развёрнутого — настоящие дети, у свёрнутого — заглушка.
///
/// Кит считает папкой только узел с детьми (`TreeItem::is_folder`), а читать
/// весь диск на открытии нельзя. Поэтому у свёрнутой папки лежит один погашенный
/// ребёнок «…»: он даёт стрелку и раскрытие, а при `Expanded` заменяется детьми.
///
/// Scan-представление отдельно от `TreeItem`: китовый узел содержит `Rc`
/// и не пересекает потоки, а обход диска должен идти в фоне.
struct FolderNode {
    path: PathBuf,
    expanded: bool,
    children: Vec<FolderNode>,
    has_children: bool,
}

fn scan_folder(path: &Path, expanded: &BTreeSet<PathBuf>) -> FolderNode {
    if expanded.contains(path) {
        FolderNode {
            path: path.to_path_buf(),
            expanded: true,
            children: folder_children(path)
                .into_iter()
                .map(|child| scan_folder(&child, expanded))
                .collect(),
            has_children: false,
        }
    } else {
        FolderNode {
            path: path.to_path_buf(),
            expanded: false,
            children: Vec::new(),
            has_children: folder_has_children(path),
        }
    }
}

/// Корни дерева и всё, что развёрнуто под ними. Блокирующая: звать из фона.
fn scan_tree(expanded: &BTreeSet<PathBuf>) -> Vec<FolderNode> {
    drive_roots()
        .into_iter()
        .map(|root| scan_folder(&root, expanded))
        .collect()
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
        // Фокус забираем у поля ввода под диалогом: иначе набор текста уходил
        // бы в невидимое поле, пока открыто дерево.
        window.focus(&self.focus, cx);
        let start = {
            let value = match (target, &self.modal) {
                (PickerTarget::Transfer, Some(Modal::Transfer(dialog))) => Some(PathBuf::from(
                    dialog.destination.read(cx).value().to_string(),
                )),
                (PickerTarget::Extract, Some(Modal::Extract(dialog))) => Some(PathBuf::from(
                    dialog.destination.read(cx).value().to_string(),
                )),
                (PickerTarget::CreateArchive, Some(Modal::Create(dialog))) => {
                    // У «Архива» в поле полный путь: дерево начинается с его
                    // каталога, как системный диалог сохранения.
                    let value = dialog.archive.read(cx).value().to_string();
                    let path = PathBuf::from(value);
                    Some(path.parent().map(Path::to_path_buf).unwrap_or(path))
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

        let start_id = folder_id(&start);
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

        self.folder_picker = Some(FolderPicker {
            target,
            tree,
            expanded,
            generation: 0,
            pending_select: Some(start_id),
        });
        self.rebuild_picker_items(cx);
    }

    /// Пересборка узлов дерева в фоне. Результат применяется, только если
    /// дерево ещё то же самое и поколение не устарело (быстрые toggle'ы).
    fn rebuild_picker_items(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.folder_picker.as_mut() else {
            return;
        };
        picker.generation = picker.generation.wrapping_add(1);
        let generation = picker.generation;
        let expanded = picker.expanded.clone();
        let tree = picker.tree.clone();
        cx.spawn(async move |this, cx| {
            let nodes = cx
                .background_executor()
                .spawn(async move { scan_tree(&expanded) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(picker) = this.folder_picker.as_mut() else {
                    return;
                };
                if picker.generation != generation || picker.tree != tree {
                    return;
                }
                let tree = picker.tree.clone();
                let select_id = picker
                    .pending_select
                    .take()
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
        let Some(picker) = self.folder_picker.as_mut() else {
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
        let Some(picker) = self.folder_picker.as_ref() else {
            return;
        };
        let tree = picker.tree.clone();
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
        let Some(picker) = self.folder_picker.as_ref() else {
            return;
        };
        let Some(path) = picker
            .tree
            .read(cx)
            .selected_item()
            .map(|item| PathBuf::from(item.id.as_ref()))
        else {
            return;
        };
        let target = picker.target;
        self.folder_picker = None;
        let text = path.display().to_string();

        match target {
            PickerTarget::Transfer => {
                if let Some(Modal::Transfer(dialog)) = &mut self.modal {
                    dialog
                        .destination
                        .update(cx, |state, cx| state.set_value(text, window, cx));
                    dialog.error = None;
                }
            }
            PickerTarget::Extract => {
                if let Some(Modal::Extract(dialog)) = &mut self.modal {
                    dialog
                        .destination
                        .update(cx, |state, cx| state.set_value(text, window, cx));
                }
            }
            PickerTarget::CreateArchive => {
                if let Some(Modal::Create(dialog)) = &mut self.modal {
                    // Меняем только каталог: имя нового архива человек уже
                    // набрал, и терять его при выборе папки нельзя.
                    let current = dialog.archive.read(cx).value().to_string();
                    let file_name = Path::new(&current)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| format!("archive.{}", dialog.format.extension()));
                    let value = path.join(file_name);
                    let value = display_path(&value);
                    dialog.archive.update(cx, |state, cx| {
                        let len = value.len();
                        state.set_value(value.clone(), window, cx);
                        state.set_selected_range(len..len, cx);
                    });
                    dialog.archive_dropdown = false;
                    dialog.error = None;
                    let focus = dialog.archive.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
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
        let start_id = folder_id(&start);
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

        self.address_edit = None;
        self.address_dropdown = Some(AddressDropdown {
            panel,
            tree,
            expanded,
            generation: 0,
            pending_select: Some(start_id),
        });
        self.rebuild_address_dropdown_items(cx);
    }

    /// Пересборка узлов выпадающего дерева в фоне, как у `FolderPicker`.
    fn rebuild_address_dropdown_items(&mut self, cx: &mut Context<Self>) {
        let Some(dropdown) = self.address_dropdown.as_mut() else {
            return;
        };
        dropdown.generation = dropdown.generation.wrapping_add(1);
        let generation = dropdown.generation;
        let expanded = dropdown.expanded.clone();
        let tree = dropdown.tree.clone();
        cx.spawn(async move |this, cx| {
            let nodes = cx
                .background_executor()
                .spawn(async move { scan_tree(&expanded) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(dropdown) = this.address_dropdown.as_mut() else {
                    return;
                };
                if dropdown.generation != generation || dropdown.tree != tree {
                    return;
                }
                let tree = dropdown.tree.clone();
                let select_id = dropdown
                    .pending_select
                    .take()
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
        let Some(dropdown) = self.address_dropdown.as_mut() else {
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
        let Some(dropdown) = self.address_dropdown.take() else {
            return;
        };
        self.activate_panel(dropdown.panel);
        let raw = path.display().to_string();
        self.navigate_to_address(dropdown.panel, None, raw, cx);
        cx.notify();
    }

    /// Попап закрылся (клик вне, Escape): состояние дерева больше не нужно.
    pub(crate) fn close_address_dropdown(&mut self, panel: usize, cx: &mut Context<Self>) {
        if self
            .address_dropdown
            .as_ref()
            .is_some_and(|dropdown| dropdown.panel == panel)
        {
            self.address_dropdown = None;
            cx.notify();
        }
    }
}
