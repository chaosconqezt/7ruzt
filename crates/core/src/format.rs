//! Что считать архивом по имени файла.
//!
//! Нужно, чтобы «Извлечь» и «Проверить» оживали, когда в папке выделен файл
//! архива: открывать его двойным щелчком для этого не обязательно, 7-Zip FM
//! так и работает. Формат определяет движок, поэтому список расширений шире,
//! чем то, что мы умеем создавать.

/// Расширения, которые 7-Zip открывает как архивы.
///
/// `exe` намеренно нет: самораспаковывающийся архив не отличить от обычной
/// программы по имени, а «Проверить» на случайном `.exe` — это ошибка на пустом
/// месте.
const EXTENSIONS: [&str; 38] = [
    "7z", "zip", "zipx", "rar", "tar", "gz", "tgz", "tpz", "bz2", "tbz2", "tbz", "xz", "txz",
    "lzma", "z", "zst", "tzst", "lz4", "br", "cab", "arj", "lzh", "lha", "iso", "wim", "swm",
    "esd", "msi", "msp", "udf", "xar", "cpio", "rpm", "deb", "dmg", "vhd", "vhdx", "squashfs",
];

/// Путь к первому тому многотомного 7z-набора.
///
/// 7-Zip требует открывать набор через `.001`: последующие тома распознаются
/// нами как архивы для удобства входа, но сам движок не открывает `.002` и выше.
/// Остальные форматы и одиночные файлы не меняются.
pub fn first_7z_volume(path: &std::path::Path) -> std::path::PathBuf {
    use std::ffi::OsString;

    let Some(number) = path.extension().and_then(|ext| ext.to_str()) else {
        return path.to_path_buf();
    };
    if !is_volume_suffix(number) {
        return path.to_path_buf();
    }

    let Some(stem) = path.file_stem() else {
        return path.to_path_buf();
    };
    if !std::path::Path::new(stem)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("7z"))
    {
        return path.to_path_buf();
    }

    let mut first = OsString::from(stem);
    first.push(".001");
    path.with_file_name(first)
}

/// Похоже ли имя файла на архив.
///
/// Учитывает тома (`backup.7z.001` — это тоже архив, 7z открывает его с `.001`)
/// и регистр (`PHOTO.JPG` не архив, а `PHOTO.ZIP` — архив).
pub fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();

    // Числовой хвост из трёх цифр — номер тома, а не расширение.
    let stem = match lower.rsplit_once('.') {
        Some((head, tail)) if is_volume_suffix(tail) => head,
        _ => lower.as_str(),
    };

    let Some((_, extension)) = stem.rsplit_once('.') else {
        return false;
    };
    EXTENSIONS.contains(&extension)
}

/// `001` … `999` — номер тома.
fn is_volume_suffix(tail: &str) -> bool {
    tail != "000" && tail.len() == 3 && tail.bytes().all(|byte| byte.is_ascii_digit())
}

/// Можно ли добавлять файлы в этот архив. Читать умеем больше форматов,
/// чем обновлять: `7z a` с чужим TAR/RAR не работает или создаёт архив
/// другого типа под старым именем.
pub fn can_add_to_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".7z") || lower.ends_with(".zip")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_targets_are_limited_to_7z_and_zip() {
        for name in ["a.7z", "A.ZIP", "backup.7z"] {
            assert!(can_add_to_archive_name(name), "{name}");
        }
        for name in ["a.tar", "a.tar.gz", "a.rar", "a.zipx", "a.7z.001"] {
            assert!(!can_add_to_archive_name(name), "{name}");
        }
    }

    #[test]
    fn recognises_common_archives() {
        for name in [
            "debug.7z",
            "photos.ZIP",
            "backup.tar",
            "logs.tar.gz",
            "image.iso",
            "setup.msi",
            "movie.mkv.7z",
            "x.zst",
        ] {
            assert!(is_archive_name(name), "{name} должен считаться архивом");
        }
    }

    #[test]
    fn volumes_are_archives() {
        assert!(is_archive_name("backup.7z.001"));
        assert!(is_archive_name("backup.7z.999"));
        // Хвост не из трёх цифр — уже не номер тома.
        assert!(!is_archive_name("backup.7z.01"));
        assert!(!is_archive_name("numbers.001"));
        assert!(!is_archive_name("backup.7z.000"));
    }

    #[test]
    fn later_7z_parts_resolve_to_first_volume_only() {
        assert_eq!(
            first_7z_volume(std::path::Path::new("backup.7z.002")),
            std::path::PathBuf::from("backup.7z.001")
        );
        assert_eq!(
            first_7z_volume(std::path::Path::new("dir/Backup.7Z.999")),
            std::path::PathBuf::from("dir/Backup.7Z.001")
        );
        for path in [
            "backup.7z.001",
            "backup.zip.002",
            "backup.7z",
            "x.7z.01",
            "x.7z.000",
        ] {
            assert_eq!(
                first_7z_volume(std::path::Path::new(path)),
                std::path::PathBuf::from(path),
                "{path}"
            );
        }
    }

    #[test]
    fn ordinary_files_are_not_archives() {
        for name in [
            "readme.txt",
            "photo.jpg",
            "archiver-app.exe",
            "archive",
            ".gitignore",
        ] {
            assert!(!is_archive_name(name), "{name} не архив");
        }
    }

    #[test]
    fn name_without_extension_is_not_archive() {
        assert!(!is_archive_name("7z"));
        assert!(is_archive_name(".7z"));
    }
}

// ── mask ──
// Выделение по маске (Grey + / Grey - в 7-Zip FM).
//
// Маска — привычные `*` (любая последовательность) и `?` (один символ),
// несколько масок через пробел: `*.rs *.toml`. Сравнение регистронезависимое,
// как в имени колонки «Имя»: `IMAGE*.PNG` выделяет `image01.png`.

/// Совпадает ли имя с маской (или с любой из масок, разделённых пробелами).
pub fn mask_matches(name: &str, mask: &str) -> bool {
    mask.split_whitespace()
        .any(|pattern| wildcard_match(name, pattern))
}

/// Одна маска: жадный проход с возвратом к последней `*` при несовпадении.
fn wildcard_match(name: &str, pattern: &str) -> bool {
    let name: Vec<char> = name.chars().flat_map(|ch| ch.to_lowercase()).collect();
    let pattern: Vec<char> = pattern.chars().flat_map(|ch| ch.to_lowercase()).collect();

    let (mut n, mut p) = (0, 0);
    // Позиция последней `*` в маске и граница имени, которую она уже съела.
    let mut star: Option<usize> = None;
    let mut star_n = 0;
    while n < name.len() {
        match pattern.get(p) {
            Some('?') => {
                n += 1;
                p += 1;
            }
            Some('*') => {
                star = Some(p);
                star_n = n;
                p += 1;
            }
            Some(&ch) if ch == name[n] => {
                n += 1;
                p += 1;
            }
            // Не совпало — последняя `*` съедает ещё один символ имени.
            _ => match star {
                Some(position) => {
                    star_n += 1;
                    n = star_n;
                    p = position + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&ch| ch == '*')
}

#[cfg(test)]
mod tests_mask {
    use super::*;

    #[test]
    fn star_matches_any_sequence() {
        assert!(mask_matches("main.rs", "*.rs"));
        assert!(mask_matches("image01.png", "image*.png"));
        assert!(mask_matches("image.png", "image*.png"));
        assert!(mask_matches("anything", "*"));
        assert!(mask_matches("", "*"));
        assert!(!mask_matches("main.toml", "*.rs"));
        // `*` в середине и несколько звёзд.
        assert!(mask_matches("aXbYc", "a*b*c"));
        assert!(mask_matches("ac", "a**c"));
        assert!(!mask_matches("ab", "a*c"));
    }

    #[test]
    fn question_matches_exactly_one_char() {
        assert!(mask_matches("file1.txt", "file?.txt"));
        assert!(!mask_matches("file10.txt", "file?.txt"));
        assert!(!mask_matches("file.txt", "file?.txt"));
        assert!(mask_matches("файл1", "?????"));
    }

    #[test]
    fn match_is_case_insensitive() {
        assert!(mask_matches("IMAGE01.PNG", "image*.png"));
        assert!(mask_matches("main.RS", "*.rs"));
        assert!(mask_matches("Отчёт.PDF", "*.pdf"));
    }

    #[test]
    fn several_masks_are_split_by_whitespace() {
        assert!(mask_matches("main.rs", "*.cpp *.rs"));
        assert!(mask_matches("lib.cpp", "*.cpp\t*.rs"));
        assert!(!mask_matches("main.h", "*.cpp *.rs"));
        // Пробел — разделитель масок, а не часть имени.
        assert!(mask_matches("b.txt", "a b.txt"));
        assert!(!mask_matches("a b.txt", "a b.txt"));
    }

    #[test]
    fn empty_mask_matches_nothing() {
        assert!(!mask_matches("main.rs", ""));
        assert!(!mask_matches("main.rs", "   "));
    }

    #[test]
    fn dot_is_literal_not_dos_wildcard() {
        // `*.*` требует точку: имя без расширения не совпадает.
        assert!(mask_matches("main.rs", "*.*"));
        assert!(!mask_matches("README", "*.*"));
        assert!(mask_matches(".gitignore", "*.*"));
        assert!(mask_matches(".gitignore", ".*"));
    }

    #[test]
    fn trailing_star_backtracks_correctly() {
        assert!(mask_matches("aaaab", "*aab"));
        assert!(mask_matches("ababab", "*ab"));
        assert!(!mask_matches("aaaab", "*ac"));
    }
}
