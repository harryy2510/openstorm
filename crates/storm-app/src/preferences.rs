//! Opens the user configuration in a normal editor tab and applies saved preferences.

use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    path::{Path, PathBuf},
};

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{
    App, AppContext as _, BorrowAppContext as _, Context, Entity, Global, KeyBinding, PromptLevel,
    WindowHandle, actions, font, px,
};
use storm_editor::{Editor, EditorFont};
use storm_ui::{Theme, ThemeOverride};
use storm_workspace::{EditorPreferences, ThemePreference};

use super::{MainWindow, app_menus, open, open_windows};

actions!(openstorm, [OpenPreferences, ReloadPreferences]);

struct Preferences {
    path: Option<PathBuf>,
    defaults: Vec<KeyBinding>,
    generation: u64,
    applied: EditorPreferences,
}

impl Global for Preferences {}

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-,", OpenPreferences, None)]);
    cx.on_action(|_: &OpenPreferences, cx| cx.defer(open_preferences));
    cx.on_action(|_: &ReloadPreferences, cx| cx.defer(|cx| reload(true, cx)));
    let defaults = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(Preferences {
        path: (!cx.background_executor().is_test())
            .then(EditorPreferences::path)
            .flatten(),
        defaults,
        generation: 0,
        applied: EditorPreferences::default(),
    });
    reload(false, cx);
}

fn active_window(cx: &App) -> Option<WindowHandle<MainWindow>> {
    cx.active_window()?.downcast()
}

fn warn(message: &str, detail: &str, cx: &mut App) {
    eprintln!("openstorm: {message} {detail}");
    if let Some(window) = active_window(cx) {
        let _ = window.update(cx, |_, window, cx| {
            let _prompt = window.prompt(PromptLevel::Warning, message, Some(detail), &["OK"], cx);
        });
    }
}

fn open_preferences(cx: &mut App) {
    let state = cx.global::<Preferences>();
    let Some(path) = state.path.clone() else {
        warn(
            "Could not open preferences.",
            "The user configuration directory is unavailable.",
            cx,
        );
        return;
    };
    let template = template(&state.defaults, cx);
    let create_path = path.clone();
    let create = cx.background_spawn(async move {
        EditorPreferences::create_if_missing(&create_path, &template)
    });
    cx.spawn(async move |cx| {
        let result = create.await;
        cx.update(|cx| match result {
            Ok(()) => {
                if let Some(window) = active_window(cx) {
                    let _ = window.update(cx, |view, _, cx| view.open_file(path, cx));
                } else {
                    let open = open(Some(path), cx);
                    cx.spawn(async move |cx| {
                        if let Err(error) = open.await {
                            cx.update(|cx| {
                                warn("Could not open preferences.", &error.to_string(), cx)
                            });
                        }
                    })
                    .detach();
                }
            }
            Err(error) => warn("Could not open preferences.", &error.to_string(), cx),
        });
    })
    .detach();
}

fn template(defaults: &[KeyBinding], cx: &App) -> String {
    let os = cx.platform_info().os;
    let mut shortcuts = BTreeMap::new();
    for binding in defaults
        .iter()
        .filter(|binding| binding.action_input().is_none())
    {
        let sequence = binding
            .keystrokes()
            .iter()
            .map(|key| key.unparse(os))
            .collect::<Vec<_>>()
            .join(" ");
        shortcuts.insert(binding.action().name(), sequence);
    }
    let mut source = String::from(
        "# Save this file to apply your editor preferences.\n\n\
         # Choose system, light, or dark.\ntheme = \"system\"\n\n\
         # Uncomment to use an installed monospace family or a size from 8 to 48.\n\
         # font_family = \"JetBrains Mono\"\n# font_size = 13\n\n\
         [shortcuts]\n# Uncomment an action and edit its shortcut.\n",
    );
    for (action, sequence) in shortcuts {
        writeln!(source, "# {action:?} = {sequence:?}").expect("writing to String is infallible");
    }
    source
}

pub(super) fn observe_save(path: &Path, editor: &Entity<Editor>, cx: &mut Context<MainWindow>) {
    if cx
        .try_global::<Preferences>()
        .and_then(|state| state.path.as_deref())
        != Some(path)
    {
        return;
    }
    let (saved, mut saves) = mpsc::unbounded();
    editor.update(cx, |editor, _| {
        editor.observe_saved(move |_, _| {
            let _ = saved.unbounded_send(());
        });
    });
    cx.spawn(async move |_, cx| {
        while saves.next().await.is_some() {
            cx.update(|cx| reload(true, cx));
        }
    })
    .detach();
}

fn reload(interactive: bool, cx: &mut App) {
    let (path, generation) = cx.update_global::<Preferences, _>(|state, _| {
        state.generation += 1;
        (state.path.clone(), state.generation)
    });
    let Some(path) = path else { return };
    let read = cx.background_spawn(async move { EditorPreferences::load(&path) });
    cx.spawn(async move |cx| {
        let result = read.await;
        cx.update(|cx| {
            if cx.global::<Preferences>().generation != generation {
                return;
            }
            match result {
                Ok(preferences) => {
                    let warnings = apply(preferences, cx);
                    if interactive && !warnings.is_empty() {
                        warn(
                            "Some preferences use their defaults.",
                            &warnings.join("\n"),
                            cx,
                        );
                    }
                }
                Err(error) if interactive => {
                    warn("Could not load preferences.", &error.to_string(), cx)
                }
                Err(error) => eprintln!("openstorm: could not load preferences: {error}"),
            }
        });
    })
    .detach();
}

fn apply(preferences: EditorPreferences, cx: &mut App) -> Vec<String> {
    let mut warnings = Vec::new();
    let state = cx.global::<Preferences>();
    if !preferences.shortcuts.is_empty() || !state.applied.shortcuts.is_empty() {
        let keys = customized_keys(&state.defaults, &preferences.shortcuts, &mut warnings, cx);
        if preferences.shortcuts != state.applied.shortcuts {
            cx.clear_key_bindings();
            cx.bind_keys(keys);
            cx.set_menus(app_menus());
        }
    }

    let mut editor_font = EditorFont::default();
    if let Some(size) = preferences.font_size {
        if (8..=48).contains(&size) {
            editor_font.size = size.into();
        } else {
            warnings.push("Editor font size must be from 8 to 48.".into());
        }
    }
    if let Some(family) = preferences.font_family.as_deref()
        && family != editor_font.family.as_ref()
    {
        if monospace_family(family, cx) {
            editor_font.family = family.to_owned().into();
        } else {
            warnings.push(format!("{family:?} is unavailable as a monospace font."));
        }
    }
    cx.set_global(editor_font);
    let theme = match preferences.theme {
        ThemePreference::System => None,
        ThemePreference::Light => Some(Theme::Light),
        ThemePreference::Dark => Some(Theme::Dark),
    };
    cx.set_global(ThemeOverride(theme));
    cx.update_global::<Preferences, _>(|state, _| state.applied = preferences);
    for window in open_windows(cx) {
        let _ = window.update(cx, |view, window, cx| {
            view.set_appearance(window.appearance(), cx)
        });
    }
    cx.refresh_windows();
    warnings
}

fn monospace_family(family: &str, cx: &App) -> bool {
    let text = cx.text_system();
    if !text.all_font_names().iter().any(|name| name == family) {
        return false;
    }
    let id = text.resolve_font(&font(family.to_owned()));
    let width = |character| text.advance(id, px(16.), character).map(|size| size.width);
    let (Ok(narrow), Ok(wide), Ok(space)) = (width('i'), width('W'), width(' ')) else {
        return false;
    };
    (narrow - wide).abs() <= px(0.1) && (narrow - space).abs() <= px(0.1)
}

// GPUI parses modifiers but accepts any trailing key name, including an empty one.
// Check its normalized key so a literal hyphen (cmd--) remains a printable key.
fn supported_key(key: &str) -> bool {
    if let Ok(ch) = key.parse::<char>() {
        return !ch.is_control() && !ch.is_whitespace();
    }
    if let Some(number) = key.strip_prefix('f')
        && matches!(number.as_bytes().first(), Some(b'1'..=b'9'))
    {
        return matches!(number.parse::<u8>(), Ok(1..=35));
    }
    matches!(
        key,
        "space"
            | "tab"
            | "enter"
            | "escape"
            | "backspace"
            | "delete"
            | "insert"
            | "left"
            | "right"
            | "up"
            | "down"
            | "pageup"
            | "pagedown"
            | "home"
            | "end"
            | "back"
            | "forward"
            | "cut"
            | "copy"
            | "paste"
            | "new"
            | "open"
            | "save"
            | "shift"
            | "control"
            | "alt"
            | "platform"
            | "function"
    )
}

fn customized_keys(
    defaults: &[KeyBinding],
    settings: &BTreeMap<String, String>,
    warnings: &mut Vec<String>,
    cx: &App,
) -> Vec<KeyBinding> {
    let mut defaults = defaults.to_vec();
    let mut overrides = Vec::new();
    for (name, shortcut) in settings {
        let mut contexts = HashSet::new();
        let mut replacements = defaults
            .iter()
            .filter(|binding| {
                binding.action().name() == name
                    && binding.action_input().is_none()
                    && contexts.insert(binding.predicate())
            })
            .peekable();
        if replacements.peek().is_none() {
            warnings.push(format!("Unknown shortcut action {name:?}."));
            continue;
        }
        let parsed = (1..=4)
            .contains(&shortcut.split_whitespace().count())
            .then(|| {
                replacements
                    .map(|binding| {
                        KeyBinding::load(
                            shortcut,
                            binding.action().boxed_clone(),
                            binding.predicate(),
                            false,
                            None,
                            cx,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()
            });
        if let Some(Ok(parsed)) = parsed
            && parsed
                .iter()
                .flat_map(KeyBinding::keystrokes)
                .all(|stroke| supported_key(stroke.key()))
        {
            overrides.extend(parsed);
            defaults.retain(|binding| {
                binding.action().name() != name || binding.action_input().is_some()
            });
        } else {
            warnings.push(format!("Invalid shortcut {shortcut:?} for {name}."));
        }
    }
    defaults.extend(overrides);
    defaults
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Action as _, TestAppContext};

    #[gpui_kit::test]
    fn invalid_strokes_keep_defaults_without_discarding_valid_siblings(cx: &mut TestAppContext) {
        fn binding(cx: &App, name: &str) -> KeyBinding {
            cx.key_bindings()
                .borrow()
                .bindings()
                .find(|key| key.action().name() == name)
                .unwrap()
                .clone()
        }

        cx.update(|cx| {
            crate::init(cx);
            let find = crate::FindInFiles.name();
            let other = OpenPreferences.name();
            let original = binding(cx, find);
            let valid = "alt-k cmd-- f12 enter";
            let expected = KeyBinding::new(valid, OpenPreferences, None);
            for invalid in ["cmd-", "cmd-k cmd-nosuchkey"] {
                let preferences = EditorPreferences {
                    shortcuts: [(find.into(), invalid.into()), (other.into(), valid.into())].into(),
                    ..EditorPreferences::default()
                };
                let warnings = apply(preferences, cx);
                assert_eq!(warnings.len(), 1);
                assert!(warnings[0].contains(invalid));
                assert_eq!(binding(cx, find).keystrokes(), original.keystrokes());
                assert_eq!(binding(cx, other).keystrokes(), expected.keystrokes());
            }
        });
    }

    #[gpui_kit::test]
    async fn saves_settings_from_the_editor_and_reloads_both_windows(cx: &mut TestAppContext) {
        let directory = crate::tests::temp_project("preferences");
        let path = directory.join("preferences.toml");
        cx.update(|cx| {
            crate::init(cx);
            cx.update_global::<Preferences, _>(|state, _| state.path = Some(path.clone()));
        });
        let open = cx.update(|cx| crate::open_main_window(None, cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        window
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.dispatch_action(window.into(), OpenPreferences);
        cx.run_until_parked();
        let editor = window
            .update(cx, |view, _, _| view.editor().unwrap().clone())
            .unwrap();
        assert_eq!(
            EditorPreferences::load(&path).unwrap(),
            EditorPreferences::default()
        );

        let second = cx.update(|cx| crate::open_main_window(None, cx));
        cx.run_until_parked();
        let second = second.await.unwrap();
        let find = crate::FindInFiles.name();
        let get_shortcut = |cx: &mut App| {
            cx.key_bindings()
                .borrow()
                .bindings()
                .find(|key| key.action().name() == find)
                .unwrap()
                .keystrokes()[0]
                .unparse(cx.platform_info().os)
        };
        let original = cx.update(get_shortcut);
        let metrics = editor.read_with(cx, |editor, _| editor.layout().metrics.line_height);
        cx.update(|cx| {
            editor.update(cx, |editor, cx| {
                let source = editor.buffer().rope().clone();
                let config = format!(
                    "theme = \"dark\"\nfont_size = 19\n[shortcuts]\n{find:?} = \"alt-f\"\n"
                );
                assert!(editor.apply_replacements(
                    &source,
                    vec![(0..source.len_chars(), config)],
                    cx
                ));
                editor.save(cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(EditorPreferences::load(&path).unwrap().font_size, Some(19));
        assert_eq!(cx.update(get_shortcut), "alt-f");
        for handle in [window, second] {
            handle
                .update(cx, |view, window, cx| {
                    assert_eq!(view.theme(), crate::Theme::Dark);
                    assert_eq!(Theme::effective(window.appearance(), cx), Theme::Dark);
                })
                .unwrap();
        }
        assert!(editor.read_with(cx, |editor, _| editor.layout().metrics.line_height) > metrics);

        EditorPreferences {
            theme: ThemePreference::Light,
            font_family: Some("nonexistent-font-name".into()),
            font_size: Some(999),
            shortcuts: [(find.into(), "unknown-modifier-f".into())].into(),
        }
        .save(&path)
        .unwrap();
        cx.update(|cx| reload(false, cx));
        cx.run_until_parked();
        assert_eq!(cx.update(get_shortcut), original);
        assert_eq!(
            cx.update(|cx| cx.global::<EditorFont>().clone()),
            EditorFont::default()
        );
        assert_eq!(
            window.update(cx, |view, _, _| view.theme()).unwrap(),
            crate::Theme::Light
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
}
