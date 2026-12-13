# 7ruzt

Файловый менеджер с архиватором в духе 7-Zip File Manager: две панели, таблица,
список и значки, распаковка, упаковка, проверка и переименование записей.
Движок — вендоренный 7-Zip, запускаемый дочерним процессом.

## Крейты

| Крейт | Назначение |
|---|---|
| `crates/core` | вся логика без UI: листинг, создание, распаковка, проверка, файловые операции |
| `crates/cli` | headless-обвязка ядра для окружений без GUI и для smoke-проверок |
| `crates/app` | GUI на чистом xgpui + семейном ките `xgpui-pure-theme` |

## Сборка и запуск

```powershell
cargo run -p archiver-app
```

7-Zip (`7z.exe` + `7z.dll` на Windows, `7zz` на unix) лежит в `vendor/7zip/`
и копируется рядом с бинарником скриптом `crates/core/build.rs`. Версия и хеши
зафиксированы в `vendor/7zip/manifest.json`; снаружи 7-Zip не ищется.

CLI:

```powershell
cargo run -p archiver-cli --quiet -- tool-info
cargo run -p archiver-cli --quiet -- list C:\some\folder
cargo run -p archiver-cli --quiet -- extract archive.7z output
```

## Проверки

```powershell
cargo fmt --all --check
cargo clippy -p archiver-core -p archiver-cli --all-targets -- -D warnings
cargo test -p archiver-core
cargo test -p archiver-cli
```

GUI-пакет собирается только там, где есть системные библиотеки gpui/wgpu.
Подробности, ловушки и формат отчёта — в `AGENTS.md`.

## Документация

- `doc/architecture.md` — слои, панели, фоновые операции, гейты;
- `doc/ui.md` — интерфейс, темы, меню, диалоги;
- `doc/gotchas.md` — уже пойманные платформенные грабли;
- `doc/vendor.md` — политика поставки 7-Zip;
- `REVIEW.md` — журнал найденных и исправленных дефектов.
