#![recursion_limit = "256"]

use std::rc::Rc;

rust_i18n::i18n!("../../locales", fallback = "en");

// rust-i18n expands locale data in a proc macro, which Cargo does not always
// discover as an input when only a YAML file changes. Keep explicit source
// dependencies so the watcher rebuilds the translation registry itself.
const _LOCALE_SOURCES: [&str; 4] = [
    include_str!("../../../locales/app.yml"),
    include_str!("../../../locales/zh-CN.yml"),
    include_str!("../../../locales/ja.yml"),
    include_str!("../../../locales/id.yml"),
];

macro_rules! tr {
    ($key:expr) => {
        crate::i18n::translate($key)
    };
    ($key:expr, $($args:tt)*) => {
        rust_i18n::t!($key, $($args)*).into_owned()
    };
}

/// Borrow static translations on hot render paths; interpolation uses `tr!`
/// because formatted messages necessarily allocate.
macro_rules! tr_cow {
    ($key:literal) => {
        rust_i18n::t!($key)
    };
}

mod analytics;
mod app;
mod assets;
pub mod browse;
mod browser;
mod computer_use;
pub mod daemon;
mod driver;
mod inline_file;
mod input;
pub mod mcp_serve;
mod md;
mod platform;
mod query;
mod review_diff;
mod terminal;
mod theme;
mod theme_palette;
mod ui;
mod updater;

pub use padu_client::{
    checkpoint, command_env, composer_complete, git_branch, git_commit, i18n, identity, model,
    model_catalog, persistence, projectless, skills, usage, usage_history, worktree,
};

use gpui::{
    App, Application, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBackgroundAppearance,
    WindowOptions, actions, point, px, size,
};

use crate::app::{MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, Padu, restored_window_placement};
use crate::identity::{APP_ID, APP_NAME};

/// Builds a key binding, resolving `secondary` to the host's primary modifier.
fn key_binding<A: gpui::Action>(
    cx: &App,
    keystrokes: &str,
    action: A,
    context: Option<&str>,
) -> KeyBinding {
    let context = context.map(|source| {
        Rc::new(
            gpui::KeyBindingContextPredicate::parse(source)
                .unwrap_or_else(|error| panic!("invalid key binding context {source:?}: {error}")),
        )
    });
    KeyBinding::load(keystrokes, Box::new(action), context, false, None, cx)
        .unwrap_or_else(|error| panic!("invalid key binding {keystrokes:?}: {error:?}"))
}
actions!(
    padu,
    [
        Quit,
        About,
        CloseWindow,
        NewSession,
        NewProject,
        OpenSettings,
        CheckForUpdates,
        ToggleSidebar,
        ToggleRightPanel,
        ToggleRightPanelFullscreen,
        NextRightPanelTab,
        PrevRightPanelTab,
        OpenBrowser,
        OpenTerminal,
        OpenFiles,
        OpenFilePicker,
        OpenReview,
        OpenNotes,
        OpenBoard,
        ToggleCommandPalette,
        OpenResumePicker,
        OpenNotePicker,
        ToggleFpsCounter,
        NavigateBack,
        NavigateForward,
        SelectPreviousSession,
        SelectNextSession,
        SwitchTaskForward,
        SwitchTaskBackward,
        SelectFirstTask,
        SelectLastTask,
        ConfirmTaskSwitch,
        CancelTaskSwitch,
        FocusComposer,
        ToggleModelPicker,
        ToggleUsagePanel,
        SaveFile,
        CancelTurn,
        CopySelection,
        OpenFind,
        OpenFindReplace,
        CloseFind,
        FindNext,
        FindPrevious,
        ToggleFindCaseSensitive,
        ToggleFindWholeWord,
        ToggleFindRegex,
        ReplaceAllMatches,
        BrowserBack,
        BrowserForward,
        BrowserReload,
        BrowserHardReload,
        BrowserStop,
        FocusBrowserAddress,
        BrowserAddressCancel,
        WebviewCopy,
        WebviewCut,
        WebviewPaste,
        WebviewSelectAll
    ]
);

trait PaduApplicationExt {
    fn with_main_window_reopen(self) -> Self;
}

impl PaduApplicationExt for Application {
    fn with_main_window_reopen(self) -> Self {
        self.on_reopen(|cx| {
            if let Some(window) = cx.windows().into_iter().next() {
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            }
            cx.activate(true);
        });
        self
    }
}

pub fn run() {
    let daemon = crate::daemon::start_process()
        .unwrap_or_else(|error| panic!("failed to start Padu daemon: {error:#}"));
    gpui_platform::application()
        .with_assets(crate::assets::Assets)
        .with_main_window_reopen()
        .run(move |cx: &mut App| {
            // Linux uses this for Wayland app_id/X11 WM_CLASS and notification
            // attribution. Other platforms also benefit from one stable
            // process identity.
            cx.set_app_identity(APP_ID, APP_NAME);
            crate::assets::register_fonts(cx).expect("failed to register bundled fonts");
            let _ = bezel::ui::init(bezel::theme::appearance::AppearanceMode::System, cx);
            crate::input::init(cx);
            crate::md::init(cx);
            bezel_editor::init(cx);
            crate::ui::menu::init(cx);
            crate::app::init_composer_autocomplete(cx);
            crate::app::init_settings_keys(cx);
            crate::app::init_command_palette(cx);
            crate::app::init_dialog_keys(cx);
            crate::app::init_image_preview_keys(cx);
            crate::app::init_note_preview_keys(cx);
            crate::app::init_onboarding_keys(cx);
            crate::app::init_whats_new_keys(cx);
            crate::app::init_sidebar_keys(cx);
            crate::app::init_right_panel_files_keys(cx);
            crate::app::init_right_panel_diff_keys(cx);
            crate::app::init_skills_keys(cx);
            crate::terminal::init(cx);
            crate::theme::init(cx);
            crate::browser::init(cx);
            let browsing = cx
                .try_global::<crate::browser::Browsing>()
                .cloned()
                .unwrap_or_default();
            crate::mcp_serve::set_browser(browsing.agents_read, browsing.agents_act);
            crate::mcp_serve::serve(true);
            crate::platform::init_reduce_motion(cx);

            // Platform updaters only run from a supported release layout (or
            // when explicitly forced for development); everywhere else the
            // menu item is omitted along with the updater itself.
            let updater = crate::updater::Updater::init();
            let updater_available = updater.is_some();
            cx.set_global(crate::updater::UpdaterState(updater));
            cx.on_action(|_: &CheckForUpdates, cx| {
                if let Some(updater) = &cx.global::<crate::updater::UpdaterState>().0 {
                    updater.check_for_updates();
                }
            });
            cx.on_action(|_: &About, _| crate::platform::show_about_panel());

            cx.bind_keys(
                [
                    // `secondary` is Command on macOS and Control elsewhere.
                    crate::key_binding(cx, "secondary-q", Quit, None),
                    crate::key_binding(cx, "secondary-w", CloseWindow, None),
                    crate::key_binding(cx, "secondary-n", NewSession, None),
                    crate::key_binding(cx, "secondary-o", NewProject, None),
                    crate::key_binding(cx, "secondary-,", OpenSettings, None),
                    crate::key_binding(cx, "secondary-b", ToggleSidebar, None),
                    crate::key_binding(cx, "secondary-shift-b", ToggleRightPanel, None),
                    crate::key_binding(cx, "secondary-j", ToggleRightPanelFullscreen, None),
                    crate::key_binding(cx, "secondary-alt-right", NextRightPanelTab, None),
                    crate::key_binding(cx, "secondary-alt-left", PrevRightPanelTab, None),
                    crate::key_binding(cx, "secondary-alt-b", OpenBrowser, None),
                    crate::key_binding(cx, "secondary-t", OpenTerminal, None),
                    crate::key_binding(cx, "secondary-shift-e", OpenFiles, None),
                    crate::key_binding(cx, "secondary-p", OpenFilePicker, None),
                    crate::key_binding(cx, "secondary-d", OpenReview, None),
                    crate::key_binding(cx, "secondary-shift-m", OpenNotes, None),
                    crate::key_binding(cx, "secondary-shift-t", OpenBoard, None),
                    crate::key_binding(cx, "secondary-k", ToggleCommandPalette, None),
                    crate::key_binding(cx, "secondary-alt-shift-f", ToggleFpsCounter, None),
                    crate::key_binding(cx, "secondary-[", NavigateBack, Some("Padu")),
                    crate::key_binding(cx, "secondary-]", NavigateForward, Some("Padu")),
                    crate::key_binding(cx, "secondary-alt-up", SelectPreviousSession, Some("Padu")),
                    crate::key_binding(cx, "secondary-alt-down", SelectNextSession, Some("Padu")),
                    crate::key_binding(
                        cx,
                        "secondary-shift-[",
                        SelectPreviousSession,
                        Some("Padu"),
                    ),
                    crate::key_binding(cx, "secondary-shift-]", SelectNextSession, Some("Padu")),
                    crate::key_binding(cx, "ctrl-tab", SwitchTaskForward, Some("Padu")),
                    crate::key_binding(cx, "ctrl-shift-tab", SwitchTaskBackward, Some("Padu")),
                    crate::key_binding(cx, "ctrl-escape", CancelTaskSwitch, Some("Padu")),
                    crate::key_binding(cx, "ctrl-shift-escape", CancelTaskSwitch, Some("Padu")),
                    crate::key_binding(cx, "down", SwitchTaskForward, Some("TaskSwitcher")),
                    crate::key_binding(cx, "right", SwitchTaskForward, Some("TaskSwitcher")),
                    crate::key_binding(cx, "up", SwitchTaskBackward, Some("TaskSwitcher")),
                    crate::key_binding(cx, "left", SwitchTaskBackward, Some("TaskSwitcher")),
                    crate::key_binding(cx, "home", SelectFirstTask, Some("TaskSwitcher")),
                    crate::key_binding(cx, "end", SelectLastTask, Some("TaskSwitcher")),
                    crate::key_binding(cx, "enter", ConfirmTaskSwitch, Some("TaskSwitcher")),
                    crate::key_binding(cx, "escape", CancelTaskSwitch, Some("TaskSwitcher")),
                    crate::key_binding(cx, "secondary-l", FocusComposer, None),
                    crate::key_binding(cx, "secondary-/", ToggleModelPicker, None),
                    crate::key_binding(cx, "secondary-u", ToggleUsagePanel, None),
                    crate::key_binding(cx, "secondary-s", SaveFile, None),
                    crate::key_binding(cx, "escape", CancelTurn, Some("Padu")),
                    crate::key_binding(cx, "secondary-c", CopySelection, Some("Padu")),
                    // Find and replace in the right panel's file editor, on the
                    // conventional VS Code bindings. The primary shortcut + G cycles matches from
                    // the editor without moving focus to the bar.
                    crate::key_binding(cx, "secondary-f", OpenFind, Some("Padu")),
                    // The text input's macOS-style Ctrl-F caret binding is more
                    // specific than Padu's root context. Reassert the platform
                    // primary shortcut for inputs inside this window so Ctrl-F
                    // remains find-in-page on Linux/Windows while Cmd-F keeps the
                    // native behavior on macOS.
                    crate::key_binding(cx, "secondary-f", OpenFind, Some("Padu > TextInput")),
                    crate::key_binding(cx, "secondary-alt-f", OpenFindReplace, Some("Padu")),
                    crate::key_binding(cx, "secondary-g", FindNext, Some("Padu")),
                    crate::key_binding(cx, "secondary-shift-g", FindPrevious, Some("Padu")),
                    // Scoped to the editor pane: escape closes the bar there and
                    // falls through to CancelTurn anywhere else.
                    crate::key_binding(cx, "escape", CloseFind, Some("FileEditorPane")),
                    crate::key_binding(cx, "escape", CloseFind, Some("FindBar")),
                    crate::key_binding(
                        cx,
                        "secondary-alt-c",
                        ToggleFindCaseSensitive,
                        Some("FileEditorPane"),
                    ),
                    crate::key_binding(
                        cx,
                        "secondary-alt-w",
                        ToggleFindWholeWord,
                        Some("FileEditorPane"),
                    ),
                    crate::key_binding(
                        cx,
                        "secondary-alt-r",
                        ToggleFindRegex,
                        Some("FileEditorPane"),
                    ),
                    crate::key_binding(cx, "shift-enter", FindPrevious, Some("FindBar")),
                    crate::key_binding(
                        cx,
                        "secondary-alt-enter",
                        ReplaceAllMatches,
                        Some("FindBar"),
                    ),
                    // Browser surface. Deeper than "Padu", so while focus is on the
                    // page or its address bar the browser reads the platform's
                    // conventional navigation shortcuts; the same keys elsewhere
                    // keep their app meanings. The clipboard trio is rebound
                    // because GPUI's window view claims key equivalents before
                    // AppKit can walk the responder chain into the webview.
                    crate::key_binding(cx, "secondary-l", FocusBrowserAddress, Some("Browser")),
                    crate::key_binding(cx, "secondary-r", BrowserReload, Some("Browser")),
                    crate::key_binding(cx, "secondary-shift-r", BrowserHardReload, Some("Browser")),
                    crate::key_binding(cx, "secondary-[", BrowserBack, Some("Browser")),
                    crate::key_binding(cx, "secondary-]", BrowserForward, Some("Browser")),
                    crate::key_binding(cx, "escape", BrowserStop, Some("Browser")),
                    crate::key_binding(cx, "secondary-c", WebviewCopy, Some("Browser")),
                    crate::key_binding(cx, "secondary-x", WebviewCut, Some("Browser")),
                    crate::key_binding(cx, "secondary-v", WebviewPaste, Some("Browser")),
                    crate::key_binding(cx, "secondary-a", WebviewSelectAll, Some("Browser")),
                    crate::key_binding(cx, "escape", BrowserAddressCancel, Some("BrowserAddress")),
                ]
                .into_iter()
                .chain(crate::browser::bindings(cx)),
            );

            cx.on_action(|_: &Quit, cx| cx.quit());

            // Unlike AppKit, Linux has no Dock activation path that can
            // restore a hidden last window. Follow Zed's GPUI precedent and
            // terminate when the final window closes.
            #[cfg(not(target_os = "macos"))]
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let (window_bounds, display_id) = restored_window_placement(cx);
            cx.spawn(async move |cx| {
                let window = cx
                    .open_window(
                        WindowOptions {
                            titlebar: Some(TitlebarOptions {
                                title: Some(APP_NAME.into()),
                                // Windows creates the window without `WS_CAPTION`
                                // either way; asking for the transparent titlebar
                                // is what extends the client area over the frame
                                // so Padu's own header can host the caption
                                // buttons and drag region.
                                appears_transparent: cfg!(any(
                                    target_os = "macos",
                                    target_os = "windows"
                                )),
                                traffic_light_position: cfg!(target_os = "macos")
                                    .then(|| point(px(16.0), px(17.0))),
                            }),
                            // Padu moves its custom macOS titlebar explicitly. Keep
                            // the NSWindow movable so native controls and Window-menu
                            // tiling remain enabled.
                            is_movable: true,
                            app_owns_titlebar_drag: cfg!(target_os = "macos"),
                            window_background: if cfg!(target_os = "macos") {
                                WindowBackgroundAppearance::Blurred
                            } else {
                                WindowBackgroundAppearance::Opaque
                            },
                            app_id: Some(APP_ID.to_owned()),
                            // GPUI defaults to compositor/server decorations. If a
                            // Wayland compositor declines them, it reports the
                            // client fallback and Padu renders that frame itself.
                            #[cfg(target_os = "linux")]
                            icon: crate::platform::linux_app_icon(),
                            window_bounds: Some(window_bounds),
                            display_id,
                            window_min_size: Some(size(
                                px(MIN_WINDOW_WIDTH),
                                px(MIN_WINDOW_HEIGHT),
                            )),
                            ..Default::default()
                        },
                        move |window, cx| {
                            bezel::theme::appearance::observe_window(window, cx).detach();
                            crate::platform::configure_main_window_close_behavior(window, cx);
                            let padu = Padu::new(window, cx, daemon);
                            padu.update(cx, |_, cx| {
                                crate::browse::take_browser(window, cx);
                            });
                            let composer_focus = padu.read(cx).composer_focus(cx);
                            window.focus(&composer_focus, cx);
                            // Relay tunnels (`cloudflared`, `ssh -R`) are child
                            // processes, so they must be reaped explicitly or they
                            // outlive the app.
                            let transports = padu.read(cx).host_transports().clone();
                            cx.on_app_quit(move |_| {
                                let transports = transports.clone();
                                async move {
                                    transports.shutdown_all().await;
                                }
                            })
                            .detach();
                            padu
                        },
                    )
                    .await
                    .expect("failed to open Padu window");

                cx.update(|cx| {
                    cx.on_system_notification_response({
                        let window = window;
                        move |response, cx| {
                            let Some(session_id) =
                                crate::app::task_id_from_notification_tag(&response.tag)
                            else {
                                return;
                            };
                            window
                                .update(cx, |padu, window, cx| {
                                    padu.open_task_from_notification(session_id, cx);
                                    window.activate_window();
                                    cx.activate(true);
                                })
                                .ok();
                            cx.dismiss_system_notification(&response.tag);
                        }
                    });

                    window
                        .update(cx, |_, window, cx| {
                            crate::platform::configure_sidebar_material(
                                window,
                                crate::theme::Theme::current(cx).is_dark,
                            );
                            cx.activate(true);
                        })
                        .ok();

                    set_app_menus(cx, updater_available);
                    // A Linux handoff retains the previous prefix until this freshly
                    // relaunched build has successfully opened its main window.
                    crate::updater::signal_relaunch_ready();
                });
            })
            .detach();
        });
}

/// Rebuild the native menu bar in the active locale. GPUI menus own their
/// labels, so changing language must replace the model as well as redraw the
/// window.
pub(crate) fn set_app_menus(cx: &mut App, updater_available: bool) {
    cx.set_menus(vec![
        Menu {
            name: APP_NAME.into(),
            disabled: false,
            items: {
                let mut items = vec![MenuItem::action(tr!("menu.about", app = APP_NAME), About)];
                if updater_available {
                    items.push(MenuItem::action(
                        tr!("menu.check_for_updates"),
                        CheckForUpdates,
                    ));
                }
                items.push(MenuItem::separator());
                items.extend([
                    MenuItem::action(tr!("menu.settings"), OpenSettings),
                    MenuItem::separator(),
                    MenuItem::action(tr!("menu.quit", app = APP_NAME), Quit),
                ]);
                items
            },
        },
        Menu {
            name: tr!("menu.file").into(),
            disabled: false,
            items: vec![
                MenuItem::action(tr!("menu.new_task"), NewSession),
                MenuItem::action(tr!("menu.new_project"), NewProject),
            ],
        },
        Menu {
            name: tr!("menu.edit").into(),
            disabled: false,
            items: vec![
                MenuItem::action(tr!("menu.undo"), input::Undo),
                MenuItem::action(tr!("menu.redo"), input::Redo),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.cut"), input::Cut),
                MenuItem::action(tr!("menu.copy"), input::Copy),
                MenuItem::action(tr!("menu.paste"), input::Paste),
                MenuItem::action(tr!("menu.select_all"), input::SelectAll),
            ],
        },
        Menu {
            name: tr!("menu.view").into(),
            disabled: false,
            items: vec![
                MenuItem::action(tr!("menu.command_palette"), ToggleCommandPalette),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.toggle_sidebar"), ToggleSidebar),
                MenuItem::action(tr!("menu.toggle_right_panel"), ToggleRightPanel),
                MenuItem::action(
                    tr!("menu.toggle_right_panel_fullscreen"),
                    ToggleRightPanelFullscreen,
                ),
                MenuItem::action(tr!("menu.next_tab"), NextRightPanelTab),
                MenuItem::action(tr!("menu.previous_tab"), PrevRightPanelTab),
                MenuItem::action(tr!("menu.open_browser"), OpenBrowser),
                MenuItem::action(tr!("menu.open_terminal"), OpenTerminal),
                MenuItem::action(tr!("menu.open_files"), OpenFiles),
                MenuItem::action(tr!("menu.open_review"), OpenReview),
                MenuItem::action(tr!("board.title"), OpenBoard),
                MenuItem::action(tr!("menu.focus_composer"), FocusComposer),
                MenuItem::action(tr!("menu.toggle_model_picker"), ToggleModelPicker),
                MenuItem::action(tr!("menu.toggle_usage_panel"), ToggleUsagePanel),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.previous_session"), SelectPreviousSession),
                MenuItem::action(tr!("menu.next_session"), SelectNextSession),
            ],
        },
        Menu {
            name: tr!("menu.window").into(),
            disabled: false,
            items: vec![
                MenuItem::action(tr!("menu.toggle_fps_counter"), ToggleFpsCounter),
                MenuItem::action(tr!("menu.close_window"), CloseWindow),
            ],
        },
    ]);
}
