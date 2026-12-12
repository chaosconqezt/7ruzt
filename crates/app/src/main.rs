//! Главное окно — клон 7-Zip File Manager.
//!
//! Здесь только точка входа: разбор аргументов, запуск и диагностика. Логика —
//! в `window.rs`, отрисовка — в `ui*.rs`. Модулей немного, и они сгруппированы
//! по смыслу, чтобы файлов было меньше и искать было проще.
//!
//! `windows_subsystem = "windows"`: без этого рядом с GUI-окном висит консоль,
//! и она же перехватывает `MainWindowHandle` при автоматическом скриншоте.

mod archive;
mod input;
mod nav;
mod theme;
mod transfer;
mod ui;
mod ui_dialog_create;
mod ui_dialogs;
mod ui_list;
mod window;

pub(crate) use std::collections::BTreeSet;
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::sync::Arc;
pub(crate) use std::sync::atomic::{AtomicBool, Ordering};
pub(crate) use std::time::{Duration, Instant};

pub(crate) use archiver_core::{
    ArchiveFormat, BenchOutcome, BenchReport, BenchValue, BlockSize, ConflictPolicy,
    CreatePathMode, CreateRequest, EncryptionMethod, Entry, ExtractRequest, HashAlgorithm,
    HashReport, HashRequest, Level, Listing, Locator, Method, Overwrite, PathMode, Progress,
    SortKey, TestRequest, TestStats, auto_options, can_add_to_archive_name, check_name,
    child_prefix, copy_paths, copy_to, create, create_empty_file, create_folder, delete_paths,
    extract, file_extension, group_digits, hash_files, human_size, is_archive_name, list_archive,
    list_archive_cancellable, list_dir, mask_matches, move_pairs, move_paths, move_to,
    parent_prefix, parse_bench_output, rename_entries, rename_in, run_benchmark, sort_entries,
    test_archive, view_at,
};

// Трейты — по именам, а не `as _`: модули берут их через `prelude`,
// а анонимные импорты глобом не подхватываются.
pub(crate) use gpui_kit::assets::IconName;
pub(crate) use gpui_kit::base::{Popover, h_flex, v_flex};
pub(crate) use gpui_kit::component::Sizable;
pub(crate) use gpui_kit::component::WindowExt;
pub(crate) use gpui_kit::component::button::{Button, ButtonVariants};
pub(crate) use gpui_kit::component::checkbox::Checkbox;
pub(crate) use gpui_kit::component::input::{Input, InputEvent, InputState};
pub(crate) use gpui_kit::component::list::ListItem;
pub(crate) use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
pub(crate) use gpui_kit::component::radio::{Radio, RadioGroup};
pub(crate) use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
pub(crate) use gpui_kit::component::searchable_list::SearchableVec;
pub(crate) use gpui_kit::component::select::{Select, SelectEvent, SelectState};
pub(crate) use gpui_kit::component::tooltip::Tooltip;
pub(crate) use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
pub(crate) use gpui_kit::component::{ActiveTheme, Disableable, Icon, IndexPath, TitleBar};
pub(crate) use gpui_kit::prelude::FluentBuilder;
pub(crate) use gpui_kit::*;

pub(crate) use crate::theme::{DIALOG_LABEL_W, FontScale, ThemePreference};

/// Общие имена для всех модулей приложения.
///
/// Модулей немного, и они сгруппированы по смыслу; вместо десятка
/// `use crate::archive::…` в каждом файле — один `use crate::prelude::*;`.
/// Это внутренний prelude: наружу (в другие крейты) ничего не торчит.
///
/// `allow(unused_imports)`: prelude импортирует всё сразу, и часть имён
/// конкретному модулю не нужна — это нормально для prelude, а не ошибка.
#[allow(unused_imports)]
pub(crate) mod prelude {
    pub(crate) use crate::*;

    pub(crate) use crate::archive::*;
    pub(crate) use crate::input::*;
    pub(crate) use crate::nav::*;
    pub(crate) use crate::theme::*;
    pub(crate) use crate::transfer::*;
    pub(crate) use crate::ui::*;
    pub(crate) use crate::ui_dialog_create::*;
    pub(crate) use crate::ui_dialogs::*;
    pub(crate) use crate::ui_list::*;
    pub(crate) use crate::window::*;
}

fn main() {
    let launch = Launch::from_env();
    let path = launch.path.clone();
    let workspace_root = launch.workspace_root.clone();
    let prefix = launch.prefix.clone();
    let preset = launch.preset.clone();
    let address_override = launch.address.clone();
    let auto_address = address_override.is_some();
    let auto_extract = launch.auto_extract;
    let auto_extract_dialog = launch.auto_extract_dialog;
    let auto_menu = launch.auto_menu;
    let title_bench = launch.title_bench;
    let auto_add = launch.auto_add;
    let auto_submit = launch.auto_submit;
    let auto_test = launch.auto_test;
    let auto_hash = launch.auto_hash;
    let auto_bench = launch.auto_bench;
    let theme_pref = launch.theme;
    let font_scale = launch.font;
    let auto_two_panel = launch.two_panel;
    let right_panel = launch.right.clone();
    let dump_state_target = launch.dump_state.clone();
    let test_keys = launch.test_keys.clone();
    let quit_after = launch.quit_after;

    let title = launch.title();
    let mut titlebar = TitleBar::title_bar_options();
    titlebar.title = Some(title.clone().into());
    let options = WindowOptions {
        titlebar: Some(titlebar),
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(10.), px(10.)),
            size(px(1000.), px(640.)),
        ))),
        ..TitleBar::window_options()
    };

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx| {
        // `gpui_kit::init` уже инициализирует и base, и component.
        gpui_kit::init(cx);
        // Tab в gpui-base занят переходом по фокусу. Наш биндинг в контексте
        // окна перекрывает его: в 7-Zip FM Tab переключает панели.
        cx.bind_keys([
            KeyBinding::new("tab", window::SwitchPanel, Some("Archiver")),
            KeyBinding::new("shift-tab", window::SwitchPanel, Some("Archiver")),
            // Пока адрес правится, Tab дополняет введённый путь, а не
            // переключает панели. Контекст живёт только на время правки.
            KeyBinding::new("tab", window::Complete, Some("AddressSuggestions")),
        ]);
        // Кегль и гарнитура живут в теме: Root на каждой отрисовке ставит
        // окну rem = theme.font_size, поэтому менять надо именно тему.
        theme::init(theme_pref, font_scale, cx);
        let path = path.clone();
        let prefix = prefix.clone();
        let workspace_root = workspace_root.clone();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            let path = path.clone();
            let prefix = prefix.clone();
            let workspace_root = workspace_root.clone();
            let view = {
                // Окно нужно конструктору для подписки на смену системного
                // оформления; берём его повторно, чтобы оно осталось доступно
                // ниже (фокус списка, автоматические действия).
                let window_ref = &mut *window;
                cx.new(move |cx| {
                    window::MainWindow::with_prefix(
                        path.clone(),
                        prefix,
                        workspace_root,
                        theme_pref,
                        font_scale,
                        window_ref,
                        cx,
                    )
                })
            };

            // Сразу отдаём фокус списку: стрелки должны работать без предварительного клика.
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
            view
        });
        // С 0.13 `open_window` возвращает задачу: ручка и вьюха приходят с её
        // завершением, автоматические действия ждут именно её.
        cx.spawn(async move |cx| {
            let (window_handle, view) = match opened.await {
                Ok(opened) => opened,
                Err(error) => {
                    eprintln!("не удалось открыть окно: {error:?}");
                    return;
                }
            };
            let automated = !test_keys.is_empty()
                || dump_state_target.is_some()
                || quit_after.is_some()
                || preset.is_some()
                || auto_two_panel
                || auto_extract
                || title_bench
                || auto_menu
                || auto_extract_dialog
                || auto_add
                || auto_test
                || auto_hash
                || auto_bench
                || auto_address;
            if automated {
                let view_test = view.clone();
                cx.spawn(async move |cx| {
                    // Даём окну смонтировать Root и WindowState перед запуском действий
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;

                    // Стартовая загрузка теперь асинхронная: ждём её, иначе пресет
                    // выделения и автодействия увидят пустой список.
                    for _ in 0..200 {
                        let ready = cx.update(|cx| {
                            let panel = &view_test.read(cx).panels[0];
                            panel.loaded || panel.error.is_some()
                        });
                        if ready {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(25))
                            .await;
                    }

                    let _ = window_handle.update(cx, |_root, window, cx| {
                        // Выделение из `--select=` ставим до всех автоматических действий:
                        // им пользуются и `--add`, и просто скриншот выделенной строки.
                        if let Some(indices) = &preset {
                            let indices = indices.clone();
                            view_test.update(cx, |this, cx| {
                                let panel = this.active_mut();
                                panel.selection = Arc::new(
                                    indices
                                        .iter()
                                        .copied()
                                        .filter(|index| *index < panel.entries.len())
                                        .collect(),
                                );
                                panel.active = panel.selection.iter().next_back().copied();
                                panel.anchor = panel.selection.iter().next().copied();
                                cx.notify();
                            });
                        }

                        if let Some(text) = address_override.clone() {
                            view_test.update(cx, |this, cx| {
                                this.edit_address(0, window, cx);
                                if let Some(edit) = this.address_edit.as_ref() {
                                    let input = edit.input.clone();
                                    input.update(cx, |state, cx| {
                                        state.set_value(text.clone(), window, cx);
                                    });
                                }
                                this.refresh_address_suggestions(cx);
                                cx.notify();
                            });
                        }

                        if auto_two_panel {
                            let right_panel = right_panel.clone();
                            view_test.update(cx, move |this, cx| {
                                if let Some(path) = right_panel {
                                    this.show_second_panel(path, cx);
                                } else {
                                    this.toggle_two_panels(cx);
                                }
                            });
                        }

                        if auto_extract {
                            view_test.update(cx, |this, cx| {
                                this.open_extract_dialog(window, cx);
                                this.submit_extract(cx);
                            });
                        }

                        if title_bench {
                            // Сколько на этой машине стоит SetWindowText. Раньше мы звали его
                            // на каждое нажатие клавиши — если он дорогой, это и был фриз.
                            let started = Instant::now();
                            for index in 0..20 {
                                window.set_window_title(&format!("title-bench {index}"));
                            }
                            let per_call = started.elapsed().as_secs_f64() * 1000.0 / 20.0;
                            let _ = std::fs::write(
                                "titlebench.log",
                                format!("SetWindowText: {per_call:.3} ms per call\n"),
                            );
                        }

                        if auto_menu {
                            view_test.update(cx, |this, cx| {
                                this.open_menu = Some(ui::TopMenu::View);
                                cx.notify();
                            });
                        }

                        if auto_extract_dialog {
                            view_test.update(cx, |this, cx| {
                                this.open_extract_dialog(window, cx);
                                cx.notify();
                            });
                        }

                        if auto_add {
                            view_test.update(cx, |this, cx| {
                                if preset.is_none() {
                                    let panel = this.active_mut();
                                    panel.selection = Arc::new((0..panel.entries.len()).collect());
                                    panel.active = panel.entries.len().checked_sub(1);
                                    panel.anchor = Some(0);
                                }
                                this.open_create_dialog(window, cx);
                                if auto_submit {
                                    this.submit_create(cx);
                                }
                                cx.notify();
                            });
                        }

                        if auto_test {
                            view_test.update(cx, |this, cx| {
                                // Тот же путь, что и «Сервис → Проверить архив»: шифрованный
                                // архив покажет диалог пароля, обычный проверится сразу.
                                this.test_current(window, cx);
                                cx.notify();
                            });
                        }

                        if auto_hash {
                            view_test.update(cx, |this, cx| {
                                this.start_hash(HashAlgorithm::Sha256, cx);
                                cx.notify();
                            });
                        }

                        if auto_bench {
                            view_test.update(cx, |this, cx| {
                                // Тот же путь, что и «Сервис → Тестирование производительности».
                                this.open_bench(cx);
                                cx.notify();
                            });
                        }

                        view_test.update(cx, |this, cx| {
                            for key in &test_keys {
                                let (key, shift, control, alt) = parse_test_key(key);
                                this.handle_key(key, shift, control, alt, window, cx);
                                this.sync_title(window);
                                cx.notify();
                            }

                            if let Some(target) = &dump_state_target {
                                this.write_dump_state(target, cx);
                            }
                        });
                    });

                    if let Some(delay_ms) = quit_after {
                        if delay_ms > 0 {
                            cx.background_executor()
                                .timer(Duration::from_millis(delay_ms))
                                .await;
                        }
                        // Повторный дамп перед выходом: фоновые операции к этому
                        // моменту завершились, и видно итог, а не старт.
                        if let Some(target) = &dump_state_target {
                            cx.update(|cx| view_test.read(cx).write_dump_state(target, cx));
                        }
                        cx.update(|cx| cx.quit());
                    }
                })
                .detach();
            }
        })
        .detach();
    });
}
// ── launch ──
// Разбор аргументов командной строки.
//
// Отдельный модуль, чтобы это можно было покрыть тестами: окно и процесс 7z
// для проверки флагов не нужны.
//
// Флаги автоматизации (`--extract`, `--add`, `--select=…`) включаются только
// при `ARCHIVER_TEST_FLAGS=1`: в продуктовом бинаре случайный флаг не должен
// ничего запускать. `scripts/shot.ps1` выставляет переменную сам.
pub(crate) struct Launch {
    /// Каталог или архив; по умолчанию — текущий каталог.
    pub(crate) path: PathBuf,
    /// Рабочая папка проекта: граница, при выходе за которую предупреждаем.
    /// `None` — приложение запущено без явного пути, границы нет.
    pub(crate) workspace_root: Option<PathBuf>,
    /// Необязательный подкаталог внутри архива (`docs/img`).
    pub(crate) prefix: Option<String>,
    /// Индексы для `--select=0,2`.
    pub(crate) preset: Option<Vec<usize>>,
    /// Начальное значение поля адреса (`--address=C:\Wi`) — для проверки
    /// автодополнения без ручного набора.
    pub(crate) address: Option<String>,
    pub(crate) auto_extract: bool,
    pub(crate) auto_extract_dialog: bool,
    pub(crate) auto_menu: bool,
    pub(crate) title_bench: bool,
    pub(crate) auto_add: bool,
    pub(crate) auto_submit: bool,
    pub(crate) auto_test: bool,
    /// Сразу посчитать SHA-256 выделенного (`--hash-now`).
    pub(crate) auto_hash: bool,
    /// Сразу открыть тестирование производительности (`--bench`).
    pub(crate) auto_bench: bool,
    /// Тема на старте (`--theme=dark`); по умолчанию — системная.
    pub(crate) theme: ThemePreference,
    /// Масштаб текста на старте (`--font=large`); по умолчанию — системный.
    pub(crate) font: FontScale,
    /// Показать вторую панель (F9) сразу при запуске.
    pub(crate) two_panel: bool,
    /// Путь для второй панели при запуске (`--right=…`).
    pub(crate) right: Option<PathBuf>,
    /// Куда записать JSON-дамп состояния окна.
    pub(crate) dump_state: Option<PathBuf>,
    /// Клавиши для автоматического нажатия в окне (`--press=f5,enter`).
    pub(crate) test_keys: Vec<String>,
    /// Завершить приложение через N мс (`--quit-after=500` или `--quit`).
    pub(crate) quit_after: Option<u64>,
}

impl Launch {
    /// `test_flags` передаётся явно: тесты не должны зависеть от окружения.
    pub(crate) fn parse(args: impl IntoIterator<Item = String>, test_flags: bool) -> Self {
        let mut positional: Vec<String> = Vec::new();
        let mut preset = None;
        let mut address = None;
        let (mut auto_extract, mut auto_extract_dialog, mut auto_menu) = (false, false, false);
        let (mut title_bench, mut auto_add, mut auto_submit, mut auto_test) =
            (false, false, false, false);
        let mut auto_hash = false;
        let mut auto_bench = false;
        let mut theme = ThemePreference::System;
        let mut font = FontScale::System;
        let mut two_panel = false;
        let mut right = None;
        let mut dump_state = None;
        let mut test_keys = Vec::new();
        let mut quit_after = None;

        for arg in args {
            if !test_flags {
                // Без разрешения единственный аргумент — путь; «--» считаем опечаткой.
                if !arg.starts_with("--") {
                    positional.push(arg);
                }
                continue;
            }

            match arg.as_str() {
                "--extract" => auto_extract = true,
                "--extract-dialog" => auto_extract_dialog = true,
                "--menu-view" => auto_menu = true,
                "--title-bench" => title_bench = true,
                "--add" => auto_add = true,
                "--create-now" => {
                    auto_add = true;
                    auto_submit = true;
                }
                "--test-now" => auto_test = true,
                "--hash-now" => auto_hash = true,
                "--bench" => auto_bench = true,
                "--two-panel" => two_panel = true,
                "--dump-state" => dump_state = Some(PathBuf::from("target/app-state.json")),
                "--quit" => quit_after = Some(0),
                _ => {
                    if let Some(value) = arg.strip_prefix("--right=") {
                        right = Some(PathBuf::from(value));
                        two_panel = true;
                    } else if let Some(value) = arg.strip_prefix("--theme=") {
                        let id = value.trim().to_lowercase();
                        let id = if matches!(id.as_str(), "black" | "carbon") {
                            "dark"
                        } else {
                            &id
                        };
                        theme = ThemePreference::from_id_or_default(id);
                    } else if let Some(value) = arg.strip_prefix("--font=") {
                        font = match value.trim().to_lowercase().as_str() {
                            "system" | "sys" | "системный" => FontScale::System,
                            "small" | "s" | "малый" => FontScale::Small,
                            "medium" | "m" | "средний" => FontScale::Medium,
                            "large" | "l" | "большой" => FontScale::Large,
                            _ => FontScale::System,
                        };
                    } else if let Some(value) = arg.strip_prefix("--address=") {
                        address = Some(value.to_string());
                    } else if let Some(value) = arg.strip_prefix("--dump-state=") {
                        dump_state = Some(PathBuf::from(value));
                    } else if let Some(value) = arg
                        .strip_prefix("--press=")
                        .or_else(|| arg.strip_prefix("--test-keys="))
                    {
                        test_keys = value
                            .split(',')
                            .map(|s| s.trim().to_lowercase())
                            .filter(|s| !s.is_empty())
                            .collect();
                    } else if let Some(value) = arg.strip_prefix("--quit-after=") {
                        quit_after = value.trim().parse::<u64>().ok();
                    } else if let Some(value) = arg.strip_prefix("--select=") {
                        preset = Some(
                            value
                                .split(',')
                                .filter_map(|part| part.trim().parse::<usize>().ok())
                                .collect(),
                        );
                    } else {
                        positional.push(arg);
                    }
                }
            }
        }

        let mut positional = positional.into_iter();
        let path = positional
            .next()
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        // Рабочая папка проекта — тот путь, с которым приложение запустили.
        // Без явного аргумента это текущий каталог: выход из папки запуска
        // тоже должен спрашивать подтверждение. Если путь — архив, границей
        // считаем его родительский каталог.
        let workspace_root = Some(if path.is_dir() {
            path.clone()
        } else {
            path.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| path.clone())
        });

        Self {
            path,
            workspace_root,
            prefix: positional.next(),
            preset,
            address,
            auto_extract,
            auto_extract_dialog,
            auto_menu,
            title_bench,
            auto_add,
            auto_submit,
            auto_test,
            auto_hash,
            auto_bench,
            theme,
            font,
            two_panel,
            right,
            dump_state,
            test_keys,
            quit_after,
        }
    }

    pub(crate) fn from_env() -> Self {
        Self::parse(
            std::env::args().skip(1),
            std::env::var_os("ARCHIVER_TEST_FLAGS").is_some_and(|value| value == "1"),
        )
    }

    /// Заголовок окна: путь плюс подкаталог архива, если он задан.
    pub(crate) fn title(&self) -> String {
        match &self.prefix {
            Some(prefix) => {
                let sep = if cfg!(windows) { "\\" } else { "/" };
                format!("{}{sep}{}", self.path.display(), prefix.replace('/', sep))
            }
            None => self.path.display().to_string(),
        }
    }
}

/// Разбирает синтетическое нажатие из `--press=`: «ctrl+a», «shift+enter»,
/// «alt+up». Голый «+» — тоже клавиша (диалог маски), а не разделитель.
pub(crate) fn parse_test_key(raw: &str) -> (&str, bool, bool, bool) {
    if raw == "+" {
        return ("+", false, false, false);
    }
    let mut shift = false;
    let mut control = false;
    let mut alt = false;
    let mut key = raw;
    while let Some((prefix, rest)) = key.split_once('+') {
        match prefix {
            "ctrl" => control = true,
            "shift" => shift = true,
            "alt" => alt = true,
            _ => break,
        }
        key = rest;
    }
    (key, shift, control, alt)
}

#[cfg(all(test, windows))]
mod tests_launch {
    use super::{Launch, parse_test_key};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn explicit_path_sets_workspace_root_and_default_uses_current_dir() {
        let default = Launch::parse(args(&[]), true);
        assert_eq!(
            default.workspace_root.as_deref(),
            std::env::current_dir().ok().as_deref()
        );

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "archiver-launch-root-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dir_arg = dir.to_string_lossy().into_owned();
        let launch = Launch::parse(args(&[&dir_arg]), true);
        assert_eq!(launch.workspace_root.as_deref(), Some(dir.as_path()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_key_modifiers_parse() {
        assert_eq!(parse_test_key("ctrl+a"), ("a", false, true, false));
        assert_eq!(parse_test_key("shift+enter"), ("enter", true, false, false));
        assert_eq!(parse_test_key("alt+up"), ("up", false, false, true));
        assert_eq!(parse_test_key("ctrl+shift+f3"), ("f3", true, true, false));
        assert_eq!(parse_test_key("+"), ("+", false, false, false));
        assert_eq!(parse_test_key("f5"), ("f5", false, false, false));
    }

    #[test]
    fn select_parses_indices() {
        let launch = Launch::parse(args(&["--select=0, 2,abc,5"]), true);
        assert_eq!(launch.preset, Some(vec![0, 2, 5]));
    }

    #[test]
    fn create_now_implies_add_and_submit() {
        let launch = Launch::parse(args(&["--create-now"]), true);
        assert!(launch.auto_add && launch.auto_submit);
    }

    #[test]
    fn hash_now_parses() {
        let launch = Launch::parse(args(&["--hash-now"]), true);
        assert!(launch.auto_hash);
    }

    #[test]
    fn bench_flag_parses() {
        let launch = Launch::parse(args(&["--bench"]), true);
        assert!(launch.auto_bench);
    }

    #[test]
    fn theme_flag_parses_and_defaults_to_system() {
        let dark = Launch::parse(args(&["--theme=dark"]), true);
        assert_eq!(dark.theme.id(), "dark");
        let gray = Launch::parse(args(&["--theme=gray"]), true);
        assert_eq!(gray.theme.id(), "gray");
        let carbon = Launch::parse(args(&["--theme=carbon"]), true);
        assert_eq!(carbon.theme.id(), "dark");
        let light = Launch::parse(args(&["--theme=LIGHT"]), true);
        assert_eq!(light.theme.id(), "light");
        // Брендовые палитры удалены: прежние значения не включают тему.
        let blackout = Launch::parse(args(&["--theme=blackout"]), true);
        assert_eq!(blackout.theme.id(), "system");
        let pony = Launch::parse(args(&["--theme=pony"]), true);
        assert_eq!(pony.theme.id(), "system");
        let unknown = Launch::parse(args(&["--theme=xp"]), true);
        assert_eq!(unknown.theme.id(), "system");
        let default = Launch::parse(args(&[]), true);
        assert_eq!(default.theme.id(), "system");
    }

    #[test]
    fn font_flag_parses_and_defaults_to_system() {
        let system = Launch::parse(args(&["--font=system"]), true);
        assert_eq!(system.font.as_str(), "system");
        let small = Launch::parse(args(&["--font=small"]), true);
        assert_eq!(small.font.as_str(), "small");
        let medium = Launch::parse(args(&["--font=medium"]), true);
        assert_eq!(medium.font.as_str(), "medium");
        let large = Launch::parse(args(&["--font=LARGE"]), true);
        assert_eq!(large.font.as_str(), "large");
        let unknown = Launch::parse(args(&["--font=huge"]), true);
        assert_eq!(unknown.font.as_str(), "system");
        let default = Launch::parse(args(&[]), true);
        assert_eq!(default.font.as_str(), "system");
    }

    #[test]
    fn address_override_parses() {
        let launch = Launch::parse(args(&["--address=C:\\Wi"]), true);
        assert_eq!(launch.address.as_deref(), Some("C:\\Wi"));
        let default = Launch::parse(args(&[]), true);
        assert!(default.address.is_none());
    }

    #[test]
    fn flags_are_ignored_without_permission() {
        let launch = Launch::parse(args(&["--add", "--select=1", "C:\\tmp"]), false);
        assert!(!launch.auto_add);
        assert_eq!(launch.preset, None);
        assert_eq!(launch.path, std::path::PathBuf::from("C:\\tmp"));
    }

    #[test]
    fn two_panel_flag_opens_second_panel() {
        let launch = Launch::parse(args(&["--two-panel"]), true);
        assert!(launch.two_panel);
        assert!(launch.right.is_none());
    }

    #[test]
    fn dump_state_and_press_and_quit_flags() {
        let launch = Launch::parse(
            args(&[
                "--dump-state=target/test.json",
                "--press=f5,enter",
                "--quit-after=300",
            ]),
            true,
        );
        assert_eq!(
            launch.dump_state,
            Some(std::path::PathBuf::from("target/test.json"))
        );
        assert_eq!(launch.test_keys, vec!["f5", "enter"]);
        assert_eq!(launch.quit_after, Some(300));
    }

    #[test]
    fn right_path_implies_two_panels() {
        let launch = Launch::parse(args(&["--right=C:\\tmp\\docs"]), true);
        assert!(launch.two_panel);
        assert_eq!(
            launch.right,
            Some(std::path::PathBuf::from("C:\\tmp\\docs"))
        );
    }

    #[test]
    fn second_positional_is_archive_prefix() {
        let launch = Launch::parse(args(&["C:\\tmp\\a.7z", "docs/img"]), true);
        assert_eq!(launch.prefix.as_deref(), Some("docs/img"));
        assert_eq!(launch.title(), "C:\\tmp\\a.7z\\docs\\img");
    }
}
// ── diag ──
// Диагностика: лог событий интерфейса.
//
// Живёт отдельно от логики: это инструмент, а не поведение приложения.
// Включается переменной `ARCHIVER_UI_LOG=1`, файл пишется рядом с exe.
pub(crate) struct FrameMeter {
    pub(crate) last_render: Instant,
    pub(crate) frame_ms: f32,
    pub(crate) render_ms: f32,
    /// Когда пришло последнее нажатие клавиши — от него считается отклик.
    pub(crate) key_at: Option<Instant>,
    pub(crate) key_ms: f32,
    /// Непрерывный замер (`ARCHIVER_FPS=1`): просим кадр каждый кадр.
    pub(crate) fps_spin: bool,
}

impl FrameMeter {
    pub(crate) fn new() -> Self {
        Self {
            last_render: Instant::now(),
            frame_ms: 0.0,
            render_ms: 0.0,
            key_at: None,
            key_ms: 0.0,
            fps_spin: std::env::var_os("ARCHIVER_FPS").is_some_and(|value| value == "1"),
        }
    }

    /// Начало кадра: сглаживает интервал между кадрами.
    ///
    /// В обычном режиме кадры рисуются только по изменению состояния, и всплески
    /// «два кадра за 2 мс» дают фантастические 400 fps — такие интервалы не
    /// считаем. Возвращает момент старта и «просить ли следующий кадр».
    pub(crate) fn begin(&mut self) -> (Instant, bool) {
        let now = Instant::now();
        let delta = now.duration_since(self.last_render).as_secs_f32();
        if delta > 0.004 && delta < 1.0 {
            // Сглаживаем ИНТЕРВАЛ, а fps считаем из него: если сглаживать обе
            // величины по отдельности, они расходятся (36 fps и 237 мс сразу).
            let millis = delta * 1000.0;
            self.frame_ms = if self.frame_ms <= 0.0 {
                millis
            } else {
                self.frame_ms * 0.85 + millis * 0.15
            };
        }
        self.last_render = now;
        (now, self.fps_spin)
    }

    /// Конец кадра: стоимость сборки дерева и отклик ввода.
    pub(crate) fn finish(&mut self, started: Instant) {
        if let Some(pressed) = self.key_at.take() {
            let echo = pressed.elapsed().as_secs_f32() * 1000.0;
            self.key_ms = if self.key_ms <= 0.0 {
                echo
            } else {
                self.key_ms * 0.7 + echo * 0.3
            };
        }

        let spent = started.elapsed().as_secs_f32() * 1000.0;
        self.render_ms = if self.render_ms <= 0.0 {
            spent
        } else {
            self.render_ms * 0.85 + spent * 0.15
        };
    }

    /// Текст для правого края статус-бара.
    pub(crate) fn status_text(&self) -> String {
        if self.fps_spin && self.frame_ms > 0.0 {
            // Непрерывный замер: настоящая частота конвейера и стоимость кадра.
            format!(
                "{:.0} fps · {:.1} мс · кадр {:.1} мс",
                1000.0 / self.frame_ms,
                self.frame_ms,
                self.render_ms
            )
        } else if self.key_ms > 0.0 {
            // Отклик ввода важнее «fps»: именно он ощущается как тормоз.
            format!("кадр {:.1} мс · ввод {:.0} мс", self.render_ms, self.key_ms)
        } else {
            format!("кадр {:.1} мс", self.render_ms)
        }
    }
}

use std::io::Write;
use std::sync::{Mutex, OnceLock};

static LOG_FILE: OnceLock<Mutex<Option<std::io::BufWriter<std::fs::File>>>> = OnceLock::new();

/// Пишет строку в `ui.log` рядом с exe, если задан `ARCHIVER_UI_LOG=1`.
///
/// Метка времени — от старта окна, чтобы по логу было видно паузы между
/// событиями, не сверяясь с системными часами.
pub(crate) fn log(clock: Instant, line: &str) {
    let mutex = LOG_FILE.get_or_init(|| {
        if !std::env::var_os("ARCHIVER_UI_LOG").is_some_and(|value| value == "1") {
            return Mutex::new(None);
        }
        let path = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("ui.log")))
            .unwrap_or_else(|| PathBuf::from("ui.log"));
        let writer = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
            .map(std::io::BufWriter::new);
        Mutex::new(writer)
    });

    if let Ok(mut guard) = mutex.lock()
        && let Some(writer) = guard.as_mut()
    {
        let _ = writeln!(writer, "t={:>6} {line}", clock.elapsed().as_millis());
        let _ = writer.flush();
    }
}
