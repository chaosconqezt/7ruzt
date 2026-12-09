//! Ядро архиватора. Ничего не знает про UI и про GPUI.
//!
//! Модули сгруппированы по смыслу, чтобы файлов было немного:
//!
//! * [`locate`] — где взять 7-Zip, какая у него версия и архитектура;
//! * [`list`] — разбор `7z l -slt`, «вид из корня» архива и бенчмарк `7z b`;
//! * [`fs`] — обычный каталог и файловые операции без 7z;
//! * [`entry`] — общая модель строки для всех источников;
//! * [`format`] — имена архивов и маски выделения;
//! * [`run`] — общий запуск 7z с прогрессом и отменой, контрольные суммы;
//! * [`extract`], [`create`] — операции поверх него: распаковка, проверка,
//!   переименование записей и создание архива.

pub mod create;
pub mod entry;
pub mod extract;
pub mod format;
pub mod fs;
pub mod list;
pub mod locate;
pub mod run;

pub use create::{
    ArchiveFormat, AutoOptions, BlockSize, CreateError, CreatePathMode, CreateRequest,
    CreateSummary, EncryptionMethod, Level, Method, auto_options, block_size_options,
    build_args as build_create_args, create, dictionary_options, order_options, thread_options,
};
pub use entry::{
    Entry, SortKey, file_extension, format_time, group_digits, human_size, sort_entries,
};
pub use extract::{
    ExtractError, ExtractRequest, ExtractSummary, Overwrite, PathMode, RenameError, RenameSummary,
    TestError, TestRequest, TestStats, TestSummary, build_args as build_extract_args,
    build_rename_args, build_test_args, extract, move_pairs, parse_stats, rename_entries,
    test_archive,
};
pub use format::{can_add_to_archive_name, first_7z_volume, is_archive_name, mask_matches};
pub use fs::{
    ConflictPolicy, DeleteSummary, NameError, TransferSummary, check_name, copy_paths, copy_to,
    create_empty_file, create_folder, delete_paths, list_dir, move_paths, move_to, rename_in,
};
pub use list::{
    BenchFreq, BenchOutcome, BenchPair, BenchReport, BenchRow, BenchValue, ListError, Listing,
    build_args as build_bench_args, child_prefix, list_archive, list_archive_cancellable,
    parent_prefix, parse_output as parse_bench_output, parse_slt, root_view, run_benchmark,
    view_at,
};
pub use locate::{
    Arch, Banner, LocateError, Locator, ProbeError, ResolvedTool, ToolInfo, Version, Warning,
    binary_name, binary_names, outdated_warnings, parse_banner, probe,
};
pub use run::{
    HashAlgorithm, HashError, HashReport, HashRequest, HashSummary, HashedFile, Progress, RunError,
    RunOutcome, build_args as build_hash_args, hash_files, parse_report as parse_hash_report,
    run_7z, run_7z_captured,
};

/// Вендоренный 7-Zip для тестов, которым нужно запускать его по-настоящему.
///
/// Лежит рядом с профилем сборки, но расположение самого тестового бинарника
/// зависит от версии cargo: старые кладут его в `deps`, новые — в
/// `build/<пакет>/<хеш>/out`. Поэтому не считаем глубину, а идём вверх до
/// первого найденного файла.
#[cfg(test)]
pub(crate) fn test_7z() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = if cfg!(windows) { "7z.exe" } else { "7zz" };
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}
