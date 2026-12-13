# Порт GUI на pure xgpui + xgpui-pure-theme: решения и roadmap

Статус: обсуждён, порт не начат. Контрольная точка на старом стеке — коммит `005`
(разрез biz/GUI). Кит: `C:\vibecode\xgpui-pure-theme`, коммит `000`, чист.

История: первый заход (этап 1 — `006`, этап 2 — `007`) запустили до правки доков,
сессия сошла с rails; всё откачено жёстким reset к `005` (откаченные коммиты
остаются в reflog). Порядок исправлен: сначала этот док-коммит (доки под xgpui),
затем порт заново с этапа 1.

## Принятые решения

1. **Стек**: xgpui 7 / xgpui-platform 6 (`font-kit`), caret majors, без точных пинов.
   Зависимости приложения: `xgpui-pure-theme` (path `../xgpui-pure-theme`) + xgpui
   как в ките. `file_icon_provider` / `image` / `freedesktop-icons` / `mime_guess`
   не трогаем — это OS-иконки файлов.
2. **custom-theme.json вырезан** вместе с загрузчиком и Gray-палитрой.
   `ThemePreference` = System/Light/Dark, enum живёт в `biz/state.rs` (~20 строк);
   импорт в `biz/state.rs:1` меняется на локальный, остальной biz не трогаем.
3. **System-тема живая**: `window.appearance()` + `cx.observe_window_appearance`
   есть в xgpui 7 — подписка на смену оформления ОС переносится как была.
4. **FontScale — от системного**: System = `xgpui_pure_theme::system_text_size()`
   (13px), Small = System − 1pt, Medium = System, Large = System + 1pt
   (шаг 4/3 px сохраняется). Один кегль везде, шрифты — `theme.font_family()` /
   `mono_font_family()` кита, литералов цветов/размеров в приложении нет.
5. **Rename в строке**: семантика как сейчас — Blur = подтвердить (submit,
   `via_blur=true`), Enter = подтвердить, Esc = отмена. Детект blur — сравнением
   сфокусированного поля между кадрами (в pure Blur-событий нет).
6. **Автоматизация запуска вырезается**: `--press`, `--dump-state`, `--select`,
   `--extract`, `--add` и прочие за `ARCHIVER_TEST_FLAGS` уходят вместе с
   инфраструктурой (`gpui_kit::open_window`, ожидание Root). Остаются: путь
   позиционно, `--theme=`, `--font=`. Следствие: `scripts/shot.ps1` и
   `test-app.ps1`, завязанные на эти флаги, надо обновить или пометить
   устаревшими (см. этап 8). Launch-тесты на удалённые флаги переписываются.
7. **Коммиты — по кускам в main**, только на зелёной сборке приложения;
   нумерация продолжается (следующий — `006`). Промежуточно не компилирующееся
   дерево коммитом не фиксируем.
8. **Диалоги приложения — in-window слои** (`modal_overlay_ext`, `dialog_card`,
   `alert_dialog` кита), не реальные окна. Прогресс — карточка снизу
   (`dialog_card` позиционируется приложением), picker — слой поверх модалки
   со своим `dim: false` в `modal_overlay_ext`.

## Чем закрыты неизвестности (проверено по исходникам xgpui 7.0.0)

- Drag&drop: `ExternalPaths`, `FileDragPaths`, `ExternalDragPayload`,
  `on_drag`/`on_drop`/`drag_over` — в ядре xgpui (`interactive.rs`, `div.rs`).
- Appearance: `Window::appearance()`, `Context::observe_window_appearance`.
- IME: образец pure-check — `active_field(window)` цепочкой `is_focused`;
  в приложении тот же приём, но `Option` и порядок по слоям сверху вниз
  (rename → поля диалогов → адресные поля), плюс явный вид поля для
  Change-реакций (подсказки адреса, валидация).
- internals `UniformListScrollHandle` (bounds/offset/max_offset) публичны.

## Дизайн Shell (целевое состояние)

- Поля: `TextFieldHandle` вместо `Entity<InputState>` — address[2], rename,
  prompt, transfer, test_password, open_password, create (archive, password,
  repeat, volume, params), extract (destination, password).
- Селекты: `SelectHandle` вместо `Entity<SelectState<…>>` — 11 в создании
  (update/format/level/method/dictionary/order/block/threads/memory/paths/
  encryption) и 2 в извлечении; перекрёстные обновления — через `on_confirm`.
- Деревья: `TreeHandle` + `TreeNode` вместо `Entity<TreeState>`; конвертер
  `FolderNode → TreeNode` (`has_children` → `unloaded_folder`), expanded
  `BTreeSet<PathBuf>` biz ↔ `BTreeSet<String>` кита через существующий
  `folder_id`. Дерево в picker задаётся высотой явно (h_full внутри попапа
  не имеет высоты сам).
- Меню: `MenuState` ×4 caption + контекстное; пункты — конвертер текущих
  `MenuEntry` в `xgpui_pure_theme::MenuItem` (checked/disabled/shortcut/icon
  уже поддержаны китом). `CaptionState` уходит.
- Focus/Blur/Change полей: снимок текста до `dispatch_field_key` и в
  IME-обработчике, сравнение после; blur — по смене сфокусированного поля
  между кадрами (поле `prev_field` в Shell, проверка в render и в начале
  корневого key-обработчика).
- Корневой key-обработчик: приоритет — Tab-ловушка открытой модалки
  (`handle_tab_in` по handle-ам диалога из Shell) → поля
  (`dispatch_field_key`, outcome Submit трактует приложение) → меню
  (`handle_menu_key`, Esc — `handle_escape`) → списки/панели (логика
  `input.rs::handle_key` сохраняется как точка входа, её зовут и клавиши
  с клавиатуры). Tab вне модалки переключает панели (не focus-next).
- Focus-handle-ы кнопок диалогов лежат в Shell (переиспользуемые tab-stop
  на пару OK/Cancel + на кнопки конкретных диалогов при открытии — фокус
  ставится на primary при open_dialog/*).

## Предстартовая подготовка (этап 0, до кода)

- [ ] Снять базовые скриншоты старого стека вручную (главное окно, две панели,
      создание архива, extract, picker, контекстное меню) — после вырезания
      автоматизации сравнивать будет не с чем.
- [ ] Перепроверить зелень кита: `cargo test --release` в xgpui-pure-theme.
- [ ] Решить судьбу `dump_state`/`Panel::dump_json` в biz: при вырезанной
      автоматизации GUI-потребителя нет. Варианты: удалить dump_json из biz
      (минимальная правка против «biz не трогаем») или оставить мёртвым кодом
      с `#[allow(dead_code)]`. Решение на этапе 8 вместе с чисткой Launch.

## Этапы порта

Каждый этап: `cargo build -p archiver-app` + `cargo test -p archiver-app`
зелёные, core/cli не затронуты; коммит в main по завершении этапа.

| # | Этап | Содержание | Гейт |
|---|---|---|---|
| 1 | Зависимости и bootstrap | Cargo.toml (workspace + app), prelude main.rs на pure xgpui, `ThemePreference` в biz, `gpui_platform::application()`, `WindowOptions` с kit `title_bar`, каркас MainWindow/Shell (состояние собирается, рендер — title_bar + пустой body) | сборка + тесты app (Launch урезан) |
| 2 | Тема приложения | `theme.rs`: PureTheme-адаптер `Colors` (роли 1:1, включая `row_hover`), FontScale-маппинг от `system_text_size()`, иконки файлов без изменений, `apply` = смена темы + кегля + observe appearance | тесты theme (новые ступени) |
| 3 | Shell: поля и фокус | TextFieldHandle-ы, `EntityInputHandler` для MainWindow (`active_field`), Change-сравнения, blur-детект, address bar (ghost, подсказки, Tab-дополнение), rename-поле | сборка; ручная проверка: ввод в адрес/rename, ghost «ndows» |
| 4 | Списки | ui_list: `uniform_list` ядро, `header_*` sortable, `RowLook`-рецепты, вертикальный скроллбар кита, details/plain/grid/tiles, drag&drop, rubber-band; nav.rs (скролл/колонки) без смены логики | тесты ui_list (колонки) |
| 5 | Панели и навигация | ui.rs: тулбар (`toolbar_band`, icon/toolbar кнопки), адресная строка целиком, статус-бар, адресное дерево в `anchored_popup`; transfer.rs (picker-дерево — `tree` кита) | сборка; ручная: picker, адресное дерево, F9 |
| 6 | Диалоги | ui_dialogs/ui_dialog_create/archive/transfer: `modal_overlay_ext` ×11 Modal-вариантов, picker поверх, progress `dialog_card` снизу, 3 alert через `alert_dialog`, focus-ловушки и возврат фокуса; селекты создания на `on_confirm` + `refresh_create_selects`; комбо-поля (история архива/томов) = поле + `anchored_popup` + `popup_row_button` | сборка; ручная: создание (все селекты), extract, prompt, transfer, hash, bench, test-result |
| 7 | Меню и клавиши | caption-меню в `title_bar`, контекстное меню списка (`open_at`+`menu_panel`), корневая маршрутизация клавиш (см. Shell), menu_action_enabled/checked без изменений логики | сборка; ручная: меню с клавиатуры, Esc по слоям, контекстное |
| 8 | Чистка и правила | удаление автоматизации (Launch, main spawn-блок, dump_state — решение по biz), `crates/app/tests/ui_rules.rs` под pure-имена (один кегль, контролы только из кита, без hex/rgb-литералов, без `#[gpui::test]`), AGENTS.md §5, `doc/ui.md` §Автоматизация, пометить/обновить scripts | тесты app, включая ui_rules |
| 9 | Приёмка | полные гейты; визуальный чеклист по SKILL §18 (caption, полосы, фокус, Esc-слои, масштаб Large, узкое окно); сверка с базовыми скриншотами этапа 0; pure-check переоткрыть (кит не трогали — если нашёлся разрыв, чинится в ките отдельным коммитом кита, по SKILL §19/§20) | `cargo test -p archiver-core -p archiver-cli`, `-p archiver-app`, clippy core/cli `-D warnings`, fmt |

## Прогресс

- [x] **Этап 1** — зависимости на pure xgpui 7 / xgpui-platform 6 /
      xgpui-pure-theme (path), `ThemePreference` в `biz/state.rs`,
      `gpui_platform::application()` + kit `title_bar` в `WindowOptions`,
      каркас `MainWindow`/`Shell` (состояние собирается, рендер — caption +
      пустой body), автоматизация запуска вырезана из `Launch` уже здесь.
      Старые GUI-модули (`ui*.rs`, `nav.rs`, …) до своего этапа лежат в `src/`
      вне дерева модулей; `ui_rules` переписан под pure уже здесь (сканирует
      только достижимые из `main.rs` файлы), финальная чистка — этап 8.
- [x] **Этап 2** — `theme.rs`: адаптер `Colors` поверх `PureTheme` (роли 1:1,
      включая `row_hover`/`row_selected`, `drop_target`/`drop_zone` китами),
      `FontScale` от `system_text_size()` (Small −1pt, Medium = System,
      Large +1pt), метрики (`row_h`/`scrollbar_w`/плитки/ширины колонок) от
      лестницы кита, файловые иконки ОС перенесены без изменений,
      `apply` = пересчёт темы; `Shell.theme` + `observe_window_appearance`.

## Известные риски (проверить на соответствующих этапах)

- Селект внутри скроллящегося тела диалога создания: anchored-панель рисуется
  `deferred`, но `overflow` предка может её клипить — проверить на широком
  диалоге у нижнего края; если клипит — тело диалога не скроллить, а капить
  высоту карточки.
- Blur-rename при клике в другую панель: детект в render должен сработать до
  обработки клика по новому списку (порядок: сначала зафиксировать blur,
  потом клик) — иначе `rename_finished`-логика в nav.rs разойдётся.
- IME fallback: если ни одно поле не сфокусировано, обработчики отдают `None`,
  а не первое попавшееся поле (отличие от pure-check).
- `system_text_size()` сегодня = 13px литерал кита; реальное чтение ОС —
  позже внутри кита, приложение не меняется.
