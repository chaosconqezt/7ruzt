use crate::biz::dialogs::TestResultDialog;
use crate::{
    Arc, AtomicBool, BenchOutcome, Cell, Duration, Entry, HashReport, Instant, PathBuf, Progress,
    TestStats,
};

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
    pub(crate) fn archive_size(&self, cache: &Cell<Option<(Instant, Option<u64>)>>) -> Option<u64> {
        if self.kind != JobKind::Create {
            return None;
        }
        cached_archive_size(cache, &self.target, Instant::now())
    }

    /// Степень сжатия: размер архива к обработанным байтам.
    pub(crate) fn ratio(&self, cache: &Cell<Option<(Instant, Option<u64>)>>) -> Option<u8> {
        let processed = self.processed_bytes()?;
        let archive = self.archive_size(cache)?;
        (processed > 0).then(|| ((archive.min(processed) * 100) / processed) as u8)
    }
}

/// Решение по завершению операции: текст статус-бара и окна, которые
/// нужно показать поверх. `notice: None` — только успешное открытие файла:
/// текст даёт GUI (открывает извлечённое внешней программой).
pub(crate) struct JobFinish {
    pub(crate) notice: Option<String>,
    pub(crate) test_result: Option<TestResultDialog>,
    pub(crate) hash: Option<HashReport>,
}

pub(crate) fn job_finish(
    kind: JobKind,
    result: &Result<JobOutcome, String>,
    modal_open: bool,
    hashes: Option<HashReport>,
    test_stats: Option<TestStats>,
) -> JobFinish {
    let mut finish = JobFinish {
        notice: None,
        test_result: None,
        hash: None,
    };
    finish.notice = Some(match (kind, result) {
        (JobKind::Extract, Ok(outcome)) if outcome.cancelled => "Распаковка отменена".to_string(),
        (JobKind::Extract, Ok(outcome)) => with_warnings("Распаковка завершена", outcome),
        (JobKind::Extract, Err(err)) => format!("Ошибка распаковки: {err}"),
        (JobKind::Create, Ok(outcome)) if outcome.cancelled => "Упаковка отменена".to_string(),
        (JobKind::Create, Ok(outcome)) => with_warnings("Архив обновлен", outcome),
        (JobKind::Create, Err(err)) => format!("Ошибка упаковки: {err}"),
        (JobKind::Test, Ok(outcome)) if outcome.cancelled => "Проверка отменена".to_string(),
        (JobKind::Test, Ok(outcome)) => {
            // Как в 7-Zip: прогресс закрылся, поверх — маленькое окно итогов.
            // Открытую пользователем модалку не затираем: итог виден в статус-баре.
            if !modal_open {
                finish.test_result = Some(TestResultDialog {
                    stats: test_stats.unwrap_or_default(),
                    warnings: outcome.warnings.clone(),
                    error: None,
                });
            }
            // Код 1 — «проверено, но не всё»: архив цел, замечания в warnings.
            let base = if outcome.warnings.trim().is_empty() {
                "Проверка завершена: ошибок нет"
            } else {
                "Проверка завершена с замечаниями"
            };
            with_warnings(base, outcome)
        }
        (JobKind::Test, Err(err)) => {
            if !modal_open {
                finish.test_result = Some(TestResultDialog {
                    stats: TestStats::default(),
                    warnings: String::new(),
                    error: Some(err.clone()),
                });
            }
            format!("Проверка не пройдена: {err}")
        }
        (JobKind::Copy, Ok(outcome)) if outcome.cancelled => "Копирование отменено".to_string(),
        (JobKind::Copy, Ok(outcome)) => with_warnings("Скопировано", outcome),
        (JobKind::Copy, Err(err)) => format!("Ошибка копирования: {err}"),
        (JobKind::Move, Ok(outcome)) if outcome.cancelled => "Перемещение отменено".to_string(),
        (JobKind::Move, Ok(outcome)) => with_warnings("Перемещено", outcome),
        (JobKind::Move, Err(err)) => format!("Ошибка перемещения: {err}"),
        (JobKind::Open, Ok(outcome)) if outcome.cancelled => "Открытие отменено".to_string(),
        (JobKind::Open, Ok(_)) => return finish,
        (JobKind::Open, Err(err)) => format!("Ошибка открытия: {err}"),
        (JobKind::Hash, Ok(outcome)) if outcome.cancelled => "Хеширование отменено".to_string(),
        (JobKind::Hash, Ok(outcome)) => {
            if !modal_open {
                finish.hash = hashes;
            }
            with_warnings("Хеширование завершено", outcome)
        }
        (JobKind::Hash, Err(err)) => format!("Ошибка хеширования: {err}"),
    });
    finish
}

/// Окно прогресса проверки остаётся под окном итогов, как в 7-Zip.
/// Убранное в «Фон» не возвращаем; при отмене итогов нет — окно закрываем.
pub(crate) fn keep_test_progress(
    kind: JobKind,
    result: &Result<JobOutcome, String>,
    hidden: bool,
) -> bool {
    kind == JobKind::Test && !matches!(result, Ok(outcome) if outcome.cancelled) && !hidden
}

/// После этих операций списки перечитываются: файлы могли появиться или удалиться.
pub(crate) fn job_reloads_panels(kind: JobKind) -> bool {
    matches!(
        kind,
        JobKind::Create | JobKind::Extract | JobKind::Copy | JobKind::Move
    )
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
    use crate::biz::ops::temp_open_dir;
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

/// Причина ненулевого кода: первая непустая строка stderr, иначе голый код.
pub(crate) fn bench_error(outcome: &BenchOutcome) -> String {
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
