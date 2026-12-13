use crate::biz::ops::{PanelRead, encode_address_path};
use crate::{
    Arc, AtomicBool, BTreeSet, Entry, Ordering, PathBuf, SortKey, file_extension, is_archive_name,
    mask_matches, sort_entries, view_at,
};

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

pub(crate) fn json_str(s: &str) -> String {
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

    /// Подготовка перезагрузки: новое поколение чтения, список очищен,
    /// тип «архив» временно угадан по расширению до фактического чтения.
    pub(crate) fn prepare_load(&mut self) -> (u64, Arc<AtomicBool>) {
        let (generation, cancel) = self.begin_load();
        self.loading = true;
        self.error = None;
        self.clear_selection();
        self.clear_entries();
        self.incomplete = false;
        // Не вызываем `is_dir()` на UI-потоке: сетевой диск может зависнуть.
        // Временная догадка по расширению заменится фактическим типом из read_panel.
        self.is_archive = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_archive_name);
        (generation, cancel)
    }

    /// Применение результата чтения панели. Возвращает успешность и
    /// предупреждение чтения (показывается в статус-баре).
    pub(crate) fn apply_read(
        &mut self,
        result: Result<PanelRead, String>,
        load_ms: u128,
    ) -> (bool, Option<String>) {
        self.loading = false;
        self.loaded = true;
        self.load_ms = load_ms;
        match result {
            Ok(read) => {
                let warning = read.warning;
                self.is_archive = read.is_archive;
                self.incomplete = read.incomplete;
                self.kind = read.kind;
                self.encrypted = read.encrypted;
                self.all_entries = read.entries;
                self.error = None;
                if let Some(prefix) = self.pending_prefix.take()
                    && self.is_archive
                {
                    self.prefix = if prefix.ends_with('/') {
                        prefix
                    } else {
                        format!("{prefix}/")
                    };
                }
                self.rebuild_view();
                // A cursor is not a mark: keep selection empty but
                // give a freshly opened nonempty panel a keyboard row.
                self.active = (!self.entries.is_empty()).then_some(0);
                (true, warning)
            }
            Err(err) => {
                self.all_entries = Vec::new();
                self.clear_entries();
                self.error = Some(err);
                (false, None)
            }
        }
    }
}

#[cfg(test)]
mod tests_panel {
    // Не `super::*`: он тянет макрос `test` из prelude кита, и `#[test]`
    // раскручивается сам в себя до предела рекурсии.
    use super::Panel;
    use super::json_str;
    use crate::Entry;
    use crate::biz::ops::{prefix_exists, resolve_address, temp_open_dir};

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
        use crate::biz::ops::encode_address_path;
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

impl Panel {
    /// Пересобирает видимый уровень из `all_entries` и сортирует его.
    pub(crate) fn rebuild_view(&mut self) {
        let mut entries = if self.is_archive {
            view_at(&self.all_entries, &self.prefix)
        } else {
            self.all_entries.clone()
        };
        sort_entries(&mut entries, self.sort_key, self.sort_asc);
        self.set_entries(entries);
    }

    /// Переключение вида (Ctrl+1…4 и меню «Вид»). Возвращает курсор, к
    /// которому GUI должен прокрутить список (эффект — на стороне shell).
    pub(crate) fn set_view(&mut self, mode: ViewMode) -> Option<usize> {
        if self.view_mode == mode {
            return None;
        }
        self.view_mode = mode;
        self.active
    }

    /// Сколько значков в строке при ширине `width` и плитке `tile`.
    ///
    /// Ширина и плитка — замеры GUI (прошлый кадр списка и метрики темы):
    /// окно меняет размер, а считать геометрию руками в трёх местах —
    /// источник расхождений.
    pub(crate) fn grid_columns(&self, width: f32, tile: f32) -> usize {
        if !self.view_mode.is_grid() {
            return 1;
        }
        if width <= 0.0 || tile <= 0.0 {
            return 6;
        }
        ((width / tile).floor() as usize).max(1)
    }

    /// Строка прокрутки к объекту: в сетке строк меньше, чем объектов.
    pub(crate) fn scroll_row(&self, index: usize, width: f32, tile: f32) -> usize {
        if self.view_mode.is_grid() {
            index / self.grid_columns(width, tile).max(1)
        } else {
            index
        }
    }

    /// Ставит курсор и выделение на запись с таким именем.
    ///
    /// Нужно при выходе из архива: 7-Zip FM возвращает в каталог с выделенным
    /// архивом, иначе Enter → Backspace → Enter начинается с поиска строки заново.
    pub(crate) fn select_by_name(&mut self, name: &str) -> Option<usize> {
        let index = self.entries.iter().position(|entry| entry.name == name)?;
        self.select_only(index);
        Some(index)
    }

    /// Сортирует текущий уровень, сохраняя объекты, а не прежние индексы строк.
    /// Возвращает курсор, к которому GUI должен прокрутить список.
    pub(crate) fn set_sort(&mut self, key: SortKey, ascending: bool) -> Option<usize> {
        // Имена берём из видимого уровня: в архиве all_entries содержит полные пути.
        let previous = Arc::clone(&self.entries);
        let selected: BTreeSet<_> = self
            .selection
            .iter()
            .filter_map(|index| previous.get(*index))
            .map(|entry| entry.name.as_str())
            .collect();
        let active = self
            .active
            .and_then(|index| previous.get(index))
            .map(|entry| entry.name.as_str());
        let anchor = self
            .anchor
            .and_then(|index| previous.get(index))
            .map(|entry| entry.name.as_str());

        self.sort_key = key;
        self.sort_asc = ascending;
        self.rebuild_view();
        self.clear_selection();
        let selection = Arc::make_mut(&mut self.selection);
        for (index, entry) in self.entries.iter().enumerate() {
            if selected.contains(entry.name.as_str()) {
                selection.insert(index);
            }
            // Курсор и якорь могут стоять на невыделенных объектах.
            if active == Some(entry.name.as_str()) {
                self.active = Some(index);
            }
            if anchor == Some(entry.name.as_str()) {
                self.anchor = Some(index);
            }
        }
        self.active
    }

    pub(crate) fn toggle_sort(&mut self, key: SortKey) -> Option<usize> {
        let ascending = self.sort_key != key || !self.sort_asc;
        self.set_sort(key, ascending)
    }

    /// Элементы текущего уровня, выделенные пользователем, в виде путей архива.
    ///
    /// На корне пустой список означает «весь архив» — ровно так 7z понимает
    /// отсутствие шаблонов: команда короче и не теряются вложенные элементы.
    /// Внутри подпапки «выделено всё» — это только её содержимое, поэтому
    /// отдаём маску `prefix*`, а не пустой список: иначе распаковка одного
    /// уровня вытащила бы весь архив.
    pub(crate) fn selected_paths(&self) -> Vec<String> {
        if self.selection.is_empty() {
            return Vec::new();
        }
        if self.selection.len() >= self.entries.len() {
            if self.prefix.is_empty() {
                return Vec::new();
            }
            return vec![format!("{}*", self.prefix)];
        }
        self.selection
            .iter()
            .filter_map(|index| self.entries.get(*index))
            .map(|entry| format!("{}{}", self.prefix, entry.name))
            .collect()
    }
}

impl Panel {
    pub(crate) fn clear_selection(&mut self) {
        Arc::make_mut(&mut self.selection).clear();
        self.active = None;
        self.anchor = None;
    }

    pub(crate) fn select_only(&mut self, index: usize) {
        let selection = Arc::make_mut(&mut self.selection);
        selection.clear();
        selection.insert(index);
        self.active = Some(index);
        self.anchor = Some(index);
    }

    pub(crate) fn toggle_selection(&mut self, index: usize) {
        let selection = Arc::make_mut(&mut self.selection);
        if !selection.remove(&index) {
            selection.insert(index);
        }
        self.active = Some(index);
        self.anchor = Some(index);
    }

    /// Shift: диапазон от якоря до курсора. Якорь не двигаем — как в проводнике.
    pub(crate) fn extend_selection(&mut self, index: usize) {
        let anchor = self.anchor.unwrap_or(index);
        let (from, to) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        let selection = Arc::make_mut(&mut self.selection);
        selection.clear();
        for position in from..=to {
            selection.insert(position);
        }
        self.active = Some(index);
    }

    /// Grey +/-: добавить к выделению (или снять) всё, что совпало с маской.
    /// Курсор и якорь не двигаются — как в 7-Zip FM. При выделении возвращает
    /// число совпавших, при снятии — число реально снятых.
    pub(crate) fn select_by_mask(&mut self, mask: &str, deselect: bool) -> usize {
        let mut count = 0;
        let selection = Arc::make_mut(&mut self.selection);
        for (index, entry) in self.entries.iter().enumerate() {
            if mask_matches(&entry.name, mask) {
                if deselect {
                    if selection.remove(&index) {
                        count += 1;
                    }
                } else {
                    selection.insert(index);
                    count += 1;
                }
            }
        }
        count
    }

    /// Alt+Grey+/-: выделить/снять объекты того же типа, что и текущая строка.
    /// Тип файла — его расширение; для папки тип — «папка» (выделяются все папки).
    /// `None` — курсор ни на чём не стоит.
    pub(crate) fn select_by_type(&mut self, deselect: bool) -> Option<usize> {
        let (is_dir, extension) = {
            let current = self.active.and_then(|index| self.entries.get(index))?;
            (current.is_dir, file_extension(&current.name).to_lowercase())
        };
        let mut count = 0;
        let selection = Arc::make_mut(&mut self.selection);
        for (index, entry) in self.entries.iter().enumerate() {
            let same = if is_dir {
                entry.is_dir
            } else {
                !entry.is_dir && file_extension(&entry.name).to_lowercase() == extension
            };
            if same {
                count += 1;
                if deselect {
                    selection.remove(&index);
                } else {
                    selection.insert(index);
                }
            }
        }
        Some(count)
    }
}

/// 2D-прямоугольник индексов в сетке значков от `first` до `last`.
pub(crate) fn grid_selection_indices(
    first: usize,
    last: usize,
    cols: usize,
    total: usize,
) -> Vec<usize> {
    if cols == 0 || total == 0 {
        return Vec::new();
    }
    let (r1, c1) = (first / cols, first % cols);
    let (r2, c2) = (last / cols, last % cols);
    let (min_r, max_r) = (r1.min(r2), r1.max(r2));
    let (min_c, max_c) = (c1.min(c2), c1.max(c2));
    let mut indices = Vec::new();
    for r in min_r..=max_r {
        for c in min_c..=max_c {
            let index = r * cols + c;
            if index < total {
                indices.push(index);
            }
        }
    }
    indices
}

#[cfg(test)]
mod tests_select {
    use super::{Panel, grid_selection_indices};
    use crate::{Arc, Entry, PathBuf};

    fn panel_with(entries: Vec<Entry>) -> Panel {
        let mut panel = Panel::new(PathBuf::from("."));
        panel.set_entries(entries);
        panel
    }

    fn selected(panel: &Panel) -> Vec<usize> {
        panel.selection.iter().copied().collect()
    }

    #[test]
    fn mask_select_adds_to_existing_and_keeps_cursor() {
        let mut panel = panel_with(vec![
            Entry::dir("docs"),
            Entry::file("main.rs"),
            Entry::file("lib.rs"),
            Entry::file("note.txt"),
        ]);
        panel.select_only(3);
        assert_eq!(panel.select_by_mask("*.rs", false), 2);
        assert_eq!(selected(&panel), vec![1, 2, 3]);
        assert_eq!(panel.active, Some(3));
    }

    #[test]
    fn mask_deselect_removes_only_matching() {
        let mut panel = panel_with(vec![
            Entry::dir("docs"),
            Entry::file("main.rs"),
            Entry::file("lib.rs"),
            Entry::file("note.txt"),
        ]);
        panel.selection = Arc::new((0..4).collect());
        assert_eq!(panel.select_by_mask("*.rs", true), 2);
        assert_eq!(selected(&panel), vec![0, 3]);
    }

    #[test]
    fn mask_accepts_several_patterns_and_matches_dirs() {
        let mut panel = panel_with(vec![
            Entry::dir("docs"),
            Entry::file("main.rs"),
            Entry::file("note.txt"),
        ]);
        assert_eq!(panel.select_by_mask("*.rs docs", false), 2);
        assert_eq!(selected(&panel), vec![0, 1]);
    }

    #[test]
    fn type_selects_same_extension_ignoring_case() {
        let mut panel = panel_with(vec![
            Entry::file("a.rs"),
            Entry::file("b.RS"),
            Entry::file("c.txt"),
            Entry::dir("d.rs"),
            Entry::file("README"),
        ]);
        panel.active = Some(0);
        assert_eq!(panel.select_by_type(false), Some(2));
        assert_eq!(selected(&panel), vec![0, 1]);
    }

    #[test]
    fn type_on_dir_selects_all_dirs() {
        let mut panel = panel_with(vec![Entry::dir("a"), Entry::file("b.txt"), Entry::dir("c")]);
        panel.active = Some(0);
        assert_eq!(panel.select_by_type(false), Some(2));
        assert_eq!(selected(&panel), vec![0, 2]);
    }

    #[test]
    fn type_groups_extensionless_files() {
        let mut panel = panel_with(vec![
            Entry::file("README"),
            Entry::file("LICENSE"),
            Entry::file("a.txt"),
        ]);
        panel.active = Some(0);
        assert_eq!(panel.select_by_type(false), Some(2));
        assert_eq!(selected(&panel), vec![0, 1]);
    }

    #[test]
    fn type_deselect_and_missing_cursor() {
        let mut panel = panel_with(vec![Entry::file("a.rs"), Entry::file("b.rs")]);
        assert_eq!(panel.select_by_type(false), None);
        panel.selection = Arc::new((0..2).collect());
        panel.active = Some(1);
        assert_eq!(panel.select_by_type(true), Some(2));
        assert!(panel.selection.is_empty());
    }

    #[test]
    fn grid_selection_selects_2d_rectangle_not_snake() {
        // Сетка 4 колонки:
        // 0  1  2  3
        // 4  5  6  7
        // 8  9 10 11
        // Рамка от 1 (ряд 0, кол 1) до 6 (ряд 1, кол 2).
        // Должны выбраться: 1, 2 и 5, 6 (прямоугольник).
        // 3 и 4 не должны попасть.
        let indices = grid_selection_indices(1, 6, 4, 12);
        assert_eq!(indices, vec![1, 2, 5, 6]);
    }

    #[test]
    fn grid_selection_reverse_drag() {
        // Тянем снизу вверх справа налево: от 6 до 1.
        let indices = grid_selection_indices(6, 1, 4, 12);
        assert_eq!(indices, vec![1, 2, 5, 6]);
    }

    #[test]
    fn grid_selection_from_empty_space_below_keeps_column() {
        // 4 колонки, 10 объектов. Нажали под сеткой в колонке 1 (ряд 5),
        // тянем в ряд 1, колонку 2. Раньше entry_at схлопывал якорь в
        // последний индекс, и рамка строилась от правого нижнего угла.
        let first = 5 * 4 + 1;
        let last = 4 + 2;
        let indices = grid_selection_indices(first, last, 4, 10);
        assert_eq!(indices, vec![5, 6, 9]);
    }
}
