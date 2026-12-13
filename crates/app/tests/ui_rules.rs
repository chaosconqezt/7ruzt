//! Guards the single family typography and the compact control scale.
//!
//! The palette, type base, radii, focus and shadow belong to
//! `gpui-kit-theme`. A local `text_size(...)`, a raw `font_family`, or a
//! control at the library's default size would quietly add a second type step
//! next to the family one, so these tests fail on any such occurrence.
//!
//! The project already funnels every control through `control_size()`,
//! `control_input()`, `dialog_button()` and `ui_button()`; the second test
//! keeps new `Button::new` / `Input::new` call sites on that path.

use std::fs;
use std::path::{Path, PathBuf};

/// The only module allowed to set the window rem base.
const THEME_FILE: &str = "theme.rs";

/// Explicit type steps that would introduce a second size next to `text_sm`
/// (the family `TEXT` step). `text_body` comes from the family theme.
const SIZE_STEPS: &[&str] = &[
    ".text_xs(",
    ".text_sm(",
    ".text_base(",
    ".text_lg(",
    ".text_xl(",
    ".text_2xl(",
    ".text_3xl(",
    ".text_4xl(",
    ".text_5xl(",
];

/// Raw size overrides; the line must derive the size from `theme::font_size()`.
const SIZE_OVERRIDES: &[&str] = &["text_size("];

/// A raw font-family literal. Copying `cx.theme().font_family` or naming
/// `MONO_FONT` for the benchmark console is fine; inventing a UI family is not.
const FAMILY_OVERRIDES: &[&str] = &["font_family(\"", "font_family = \""];

/// Constructors whose default typography is the library's medium step.
const SIZED_CONTROLS: &[&str] = &[
    "Checkbox::new(",
    "Input::new(",
    "NumberInput::new(",
    "Radio::new(",
    "Select::new(",
];

/// Chain methods that put a control on the shared compact size.
const PINNING_METHODS: &[&str] = &["control_size", "text_body", "ui_button"];

#[test]
fn interface_has_one_text_token() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = rust_files(&root);
    assert!(
        !files.is_empty(),
        "no Rust sources under {}",
        root.display()
    );

    let mut violations = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let source = fs::read_to_string(&path).expect("read UI source");
        if name != THEME_FILE {
            for needle in SIZE_STEPS {
                push_hits(&path, &source, needle, &mut violations);
            }
            // theme.rs — единственное место, где размеры текста собираются:
            // вьюхи берут их через `theme::font_size()`.
            for (index, line) in source.lines().enumerate() {
                if SIZE_OVERRIDES.iter().any(|needle| line.contains(needle))
                    && !line.contains("theme::font_size")
                {
                    violations.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
                }
            }
        }
        for needle in FAMILY_OVERRIDES {
            push_hits(&path, &source, needle, &mut violations);
        }
    }

    assert!(
        violations.is_empty(),
        "stray typography outside theme.rs (use text_body and the family font):\n{}",
        violations.join("\n")
    );
}

#[test]
fn controls_pin_the_shared_compact_size() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();

    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        let chars: Vec<char> = source.chars().collect();
        for pattern in SIZED_CONTROLS {
            for start in occurrences(&chars, pattern) {
                let methods = chain_methods(&chars, start);
                if !PINNING_METHODS
                    .iter()
                    .any(|pinning| methods.iter().any(|method| method == pinning))
                {
                    let line = chars[..start].iter().filter(|c| **c == '\n').count() + 1;
                    violations.push(format!(
                        "{}:{line}: `{pattern}` chain {methods:?} does not pin control_size()",
                        path.display()
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "controls at the library's medium size:\n{}",
        violations.join("\n")
    );
}

/// Every `.rs` file under `root`, in a stable order.
fn rust_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read source directory") {
            let path = entry.expect("read source entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Records every line of `source` that contains `needle`.
fn push_hits(path: &Path, source: &str, needle: &str, violations: &mut Vec<String>) {
    for (index, line) in source.lines().enumerate() {
        if line.contains(needle) {
            violations.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
        }
    }
}

/// Byte positions of `needle` inside the character buffer.
fn occurrences(source: &[char], needle: &str) -> Vec<usize> {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() || source.len() < needle.len() {
        return Vec::new();
    }
    (0..=source.len() - needle.len())
        .filter(|&start| source[start..start + needle.len()] == needle[..])
        .collect()
}

/// Method names of the builder chain that starts at `start`.
///
/// The constructor's own argument list is skipped, then every `.name(...)`
/// group is collected until the next non-whitespace character is not a `.`.
fn chain_methods(source: &[char], start: usize) -> Vec<String> {
    let mut index = start;
    while index < source.len() && source[index] != '(' {
        index += 1;
    }
    if index == source.len() {
        return Vec::new();
    }
    index = consume_group(source, index);

    let mut methods = Vec::new();
    loop {
        index = skip_trivia(source, index);
        if source.get(index) != Some(&'.') {
            break;
        }
        index = skip_trivia(source, index + 1);
        let begin = index;
        while index < source.len() && (source[index].is_alphanumeric() || source[index] == '_') {
            index += 1;
        }
        methods.push(source[begin..index].iter().collect());
        index = skip_trivia(source, index);
        if matches!(source.get(index), Some(&'(') | Some(&'[') | Some(&'{')) {
            index = consume_group(source, index);
        }
    }
    methods
}

/// Index just past the group that opens at `open`, skipping strings and comments.
fn consume_group(source: &[char], open: usize) -> usize {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Code,
        Str,
        Char,
        LineComment,
        BlockComment,
    }

    let mut state = State::Code;
    let mut depth = 0usize;
    let mut index = open;
    while index < source.len() {
        let current = source[index];
        match state {
            State::Code => match current {
                '"' => state = State::Str,
                '\'' => {
                    // A lifetime (`'static`) has no closing quote; a char
                    // literal does, possibly through an escape.
                    let escaped = source.get(index + 1) == Some(&'\\');
                    let closes = source.get(index + 2) == Some(&'\'');
                    if escaped || closes {
                        state = State::Char;
                    }
                }
                '/' if source.get(index + 1) == Some(&'/') => {
                    state = State::LineComment;
                    index += 1;
                }
                '/' if source.get(index + 1) == Some(&'*') => {
                    state = State::BlockComment;
                    index += 1;
                }
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    if depth == 0 {
                        return index + 1;
                    }
                    depth -= 1;
                    if depth == 0 {
                        return index + 1;
                    }
                }
                _ => {}
            },
            State::Str => match current {
                '\\' => index += 1,
                '"' => state = State::Code,
                _ => {}
            },
            State::Char => match current {
                '\\' => index += 1,
                '\'' => state = State::Code,
                _ => {}
            },
            State::LineComment => {
                if current == '\n' {
                    state = State::Code;
                }
            }
            State::BlockComment => {
                if current == '*' && source.get(index + 1) == Some(&'/') {
                    state = State::Code;
                    index += 1;
                }
            }
        }
        index += 1;
    }
    source.len()
}

/// Skips whitespace and comments.
fn skip_trivia(source: &[char], mut index: usize) -> usize {
    loop {
        while index < source.len() && source[index].is_whitespace() {
            index += 1;
        }
        if source.get(index) == Some(&'/') && source.get(index + 1) == Some(&'/') {
            index += 2;
            while index < source.len() && source[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if source.get(index) == Some(&'/') && source.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < source.len() && !(source[index] == '*' && source[index + 1] == '/') {
                index += 1;
            }
            index = (index + 2).min(source.len());
            continue;
        }
        return index;
    }
}

/// Family controls and non-animated operation states are mandatory in views.
#[test]
fn ui_uses_family_controls_and_no_loading_animations() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        for needle in [
            "Button::new(",
            "GroupBox::new(",
            "Toolbar::new(",
            "StatusBar::new(",
            "Spinner::new(",
            "Skeleton::new(",
            ".rounded_full(",
        ] {
            push_hits(&path, &source, needle, &mut violations);
        }
    }
    assert!(
        violations.is_empty(),
        "non-family controls or loading animation:\n{}",
        violations.join("\n")
    );
}

/// **Buttons, dialogs and choice controls come from the kit** (pilot
/// surface 1, `gpui-kit-theme` ROADMAP step 7).
///
/// The old `gpui_kit_theme::controls` module is gone: buttons are built by
/// `button::*`, choice by `choice::*`, dialog furniture by `dialog::*`.
/// Constructing a framework `Checkbox`/`Radio`/`RadioGroup` directly, or
/// writing a raw `#RRGGBB`/`rgb()` colour literal, bypasses both — colours
/// live only in the family theme. Comment lines are prose, not breaches.
#[test]
fn buttons_choice_and_colors_come_from_the_kit() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        for needle in [
            "gpui_kit_theme::controls",
            "Checkbox::new(",
            "Radio::new(",
            "RadioGroup::",
        ] {
            push_hits(&path, &source, needle, &mut violations);
        }
        for (index, line) in source.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let hex_literal = line.split('#').skip(1).any(|tail| {
                let digits: String = tail.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
                digits.len() == 6 || digits.len() == 8
            });
            if hex_literal || line.contains("rgb(") || line.contains("rgba(") {
                violations.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "buttons/choice bypassing gpui-kit-theme, or raw colour literals:\n{}",
        violations.join("\n")
    );
}

/// **Menus come from the kit** (pilot surface 2, `gpui-kit-theme` ROADMAP
/// step 7).
///
/// Menu content, checks, shortcuts and pick callbacks are the kit's `Item`
/// model (`menu::menu_bar`, `menu::menu_button`,
/// `menu::caption_theme_button`, `menu::context_menu`). The title bar is
/// the kit strip itself: both popups (sections and theme) are the one
/// canonical surface the kit draws, never a framework `PopupMenu` or a
/// popover-anchored trigger built here. Building any of those by hand in
/// the app would fork that model per application; the kit's own API is
/// the only door.
#[test]
fn menus_come_from_the_kit() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        for needle in [
            "PopupMenu::build(",
            "PopupMenuItem::",
            "Entity<PopupMenu>",
            "submenu_with_icon(",
            "ContextMenuExt",
            "menu_button_with_trigger(",
            "popup_menu_entity(",
            "popup_menu_bar(",
            "popup_menu_trigger(",
            "caption_menu_button(",
        ] {
            push_hits(&path, &source, needle, &mut violations);
        }
    }
    assert!(
        violations.is_empty(),
        "menus bypassing gpui-kit-theme:\n{}",
        violations.join("\n")
    );
}

/// **Fields and dropdowns come from the kit** (pilot surface 3).
///
/// Text fields render through `field::frameless_input`/`field::field_frame`
/// (or the `Field` entity) and dropdowns through the `SelectField` entity;
/// constructing a framework `Input`/`Select` element in the app would draw
/// a second field chrome next to the family's. Owning an `InputState`/
/// `SelectState` for subscriptions stays legal — only element construction
/// is banned.
#[test]
fn fields_and_dropdowns_come_from_the_kit() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        for needle in ["Input::new(", "Select::new("] {
            push_hits(&path, &source, needle, &mut violations);
        }
    }
    assert!(
        violations.is_empty(),
        "fields/dropdowns bypassing gpui-kit-theme:\n{}",
        violations.join("\n")
    );
}

/// **Dialogs are hosted by the kit stack** (pilot surface 1, finished with
/// the framework bridge).
///
/// The app owns modal state and supplies parts (title/body/footer); the
/// overlay, Esc, focus trap and stacking belong to the framework dialog
/// through `gpui_kit_theme::dialog::open_hosted`. A local card/layer shell
/// would fork that behaviour per application.
#[test]
fn dialogs_are_hosted_by_the_kit() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        for needle in ["dialog_layer(", "dialog_card(", "shell_layer("] {
            push_hits(&path, &source, needle, &mut violations);
        }
    }
    assert!(
        violations.is_empty(),
        "local dialog shells bypassing gpui-kit-theme:\n{}",
        violations.join("\n")
    );
}

/// **Popovers, scrollbars, tooltips and button variants come from the kit.**
///
/// Anchored popups go through `menu::anchored_popup` on the canonical
/// surface (`popup_surface`/`popup_row_button`); scrollbars through
/// `scrollbar::vertical_scrollbar` with the `SCROLLBAR_WIDTH` gutter;
/// tooltips through `tooltip::tooltip`; button variants and sizes are the
/// kit's — a `.primary()`/`.small()` chain on a kit button would restyle it
/// behind the family's back (`.ghost()` stays legal: the kit's compact icon
/// button sanctions flattening with it). Framework paths belong to the
/// prelude in `main.rs` (and the font-scale writes in `theme.rs`); anywhere
/// else a `gpui_kit::component::` path is a bypass. Comment lines are prose
/// about the rule, not breaches.
#[test]
fn popovers_scrollbars_tooltips_and_variants_come_from_the_kit() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        for (index, line) in source.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for needle in [
                "Tooltip::new(",
                "Scrollbar::vertical(",
                "ScrollbarMode",
                "Popover::new(",
                ".primary(",
                ".danger(",
                ".warning(",
                ".outline(",
                ".link(",
                ".xsmall(",
                ".small(",
                ".large(",
                ".toggled(",
            ] {
                if line.contains(needle) {
                    violations.push(format!(
                        "{}:{}: `{}` — bypasses gpui-kit-theme (kit popover, scrollbar, \
                         tooltip or button variant instead); line: {}",
                        path.display(),
                        index + 1,
                        needle,
                        line.trim()
                    ));
                }
            }
            if name != "main.rs" && name != "theme.rs" && line.contains("gpui_kit::component::") {
                violations.push(format!(
                    "{}:{}: framework path outside the prelude — the kit door instead; line: {}",
                    path.display(),
                    index + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "popovers/scrollbars/tooltips/variants bypassing gpui-kit-theme:\n{}",
        violations.join("\n")
    );
}

/// **Alphas, spacing and framework-theme reads come from the kit.**
///
/// Stage 5 of the family contract (`gpui-kit-theme`): a view has no own
/// `fade`, no literal `.opacity(0.…)` weight (zero stays a reset), no
/// half-step spacing helper (`gap_0p5` …) off the `GAP_*` ladder, and no
/// colour read from `cx.theme()` — colours name family roles through
/// `Colors`/`active_palette(cx)`. Font families and the rem base are
/// metrics, not palette roles, so those framework reads stay legal.
/// Comment lines are prose about the rule, not breaches of it.
#[test]
fn alphas_spacing_and_theme_reads_come_from_the_kit() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for path in rust_files(&root) {
        let source = fs::read_to_string(&path).expect("read UI source");
        for (index, line) in source.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let at = format!("{}:{}", path.display(), index + 1);
            if line.contains("fade(") {
                violations.push(format!(
                    "{at}: `fade(` — a weight comes from the kit (`tint`, `OPACITY_*`, roles), \
                     not a local recipe"
                ));
            }
            for prop in [
                "gap", "p", "px", "py", "pl", "pr", "pt", "pb", "m", "mx", "my", "ml", "mr", "mt",
                "mb",
            ] {
                for step in ["0p5", "1p5", "2p5", "3p5"] {
                    let needle = format!(".{prop}_{step}(");
                    if line.contains(&needle) {
                        violations.push(format!(
                            "{at}: `{needle}` — half-step spacing; name it with a `GAP_*` ladder token"
                        ));
                    }
                }
            }
            if let Some(start) = line.find(".opacity(") {
                let rest = &line[start + ".opacity(".len()..];
                let literal = rest.chars().next().is_some_and(|c| c.is_ascii_digit());
                let reset = rest.starts_with("0.)") || rest.starts_with("0.0");
                if literal && !reset {
                    violations.push(format!(
                        "{at}: literal alpha in `.opacity(…)` — name it with a kit token or role"
                    ));
                }
            }
            let metric_read = [
                "font_size",
                "font_family",
                "mono_font_family",
                "mono_font_size",
                "line_height",
            ]
            .iter()
            .any(|member| line.contains(member));
            if line.contains("cx.theme()") && !metric_read {
                violations.push(format!(
                    "{at}: `cx.theme()` colour read — name the family role via `Colors`/`active_palette(cx)` \
                     (only font/rem metrics stay the framework's)"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "local look recipes bypassing gpui-kit-theme:\n{}",
        violations.join("\n")
    );
}
