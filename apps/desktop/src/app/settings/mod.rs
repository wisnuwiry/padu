use gpui::actions;

use super::composer::next_picker_highlight;
use super::*;
use crate::ui::button::{Button, ButtonStyle};
use bezel::ui::widgets::{Content, Scaffolding};

actions!(padu_settings, [FocusSettingsSearch]);

mod about;
mod appearance;
mod archive;
pub(crate) mod browser;
mod computer_use;
mod daemon;
mod general;
mod keybindings;
mod notifications;
mod providers;
pub(crate) mod skills;
pub(crate) mod usage;

pub(crate) use skills::SkillsRow;
pub use skills::init as init_skills_keys;

const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.0;

/// The Usage page is a dashboard, not a form; it mirrors T3 Code's wide
/// two-column layout and needs the extra room for the chart.
const SETTINGS_USAGE_MAX_WIDTH: f32 = 1024.0;

/// Key context the settings sidebar declares around its search field.
const SETTINGS_SIDEBAR_CONTEXT: &str = "SettingsSidebar";

/// Key context the settings content column declares. Lets window-wide
/// settings shortcuts (like focusing the search) fire from the content
/// side too — the sidebar on its own is never focused, so a
/// sidebar-scoped binding would be dead everywhere except the search
/// field itself.
const SETTINGS_CONTENT_CONTEXT: &str = "SettingsContent";

/// The search field while focused inside the sidebar. The field holds real
/// focus the whole time — the sidebar's selection is only drawn — so `up` and
/// `down` have to be claimed from under it, and only a binding can do that:
/// they arrive as actions, which consume the keystroke before the field sees
/// it.
const SETTINGS_SEARCH_CONTEXT: &str = "SettingsSidebar > TextInput";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SettingsGroup {
    Preferences,
    Integration,
    Agents,
    System,
}

impl SettingsGroup {
    pub(crate) fn label_key(self) -> Option<&'static str> {
        match self {
            Self::Preferences => None,
            Self::Integration => Some("settings.group_integration"),
            Self::Agents => Some("settings.group_agents"),
            Self::System => Some("settings.group_system"),
        }
    }

    pub(crate) fn id_str(self) -> &'static str {
        match self {
            Self::Preferences => "preferences",
            Self::Integration => "integration",
            Self::Agents => "agents",
            Self::System => "system",
        }
    }
}

/// The sidebar's rows in display order, each with the keyword haystack the
/// search field filters against.
const SETTINGS_PAGES: [(SettingsGroup, SettingsPage, &str, &str, &str); 12] = [
    (
        SettingsGroup::Preferences,
        SettingsPage::General,
        "settings.general",
        "icons/settings.svg",
        "settings.general_keywords",
    ),
    (
        SettingsGroup::Preferences,
        SettingsPage::Appearance,
        "settings.appearance",
        "icons/appearance.svg",
        "settings.appearance_keywords",
    ),
    (
        SettingsGroup::Preferences,
        SettingsPage::Keybindings,
        "settings.keybindings",
        "icons/command.svg",
        "settings.keybindings_keywords",
    ),
    (
        SettingsGroup::Preferences,
        SettingsPage::Notifications,
        "settings.notifications",
        "icons/bell.svg",
        "settings.notifications_keywords",
    ),
    (
        SettingsGroup::Integration,
        SettingsPage::Browser,
        "settings.browser",
        "icons/globe.svg",
        "settings.browser_keywords",
    ),
    (
        SettingsGroup::Agents,
        SettingsPage::Providers,
        "settings.providers",
        "icons/bot.svg",
        "settings.providers_keywords",
    ),
    (
        SettingsGroup::Agents,
        SettingsPage::Skills,
        "settings.skills",
        "icons/package.svg",
        "settings.skills_keywords",
    ),
    (
        SettingsGroup::Agents,
        SettingsPage::Usage,
        "settings.usage",
        "icons/chart-column.svg",
        "settings.usage_keywords",
    ),
    (
        SettingsGroup::Agents,
        SettingsPage::ComputerUse,
        "settings.computer_use",
        "icons/cursor-spark.svg",
        "settings.computer_use_keywords",
    ),
    (
        SettingsGroup::System,
        SettingsPage::Daemon,
        "settings.daemon",
        "icons/server.svg",
        "settings.daemon_keywords",
    ),
    (
        SettingsGroup::System,
        SettingsPage::Archived,
        "settings.archived",
        "icons/archive.svg",
        "settings.archived_keywords",
    ),
    (
        SettingsGroup::System,
        SettingsPage::About,
        "settings.about",
        "icons/info.svg",
        "settings.about_keywords",
    ),
];

/// Bind the search field's list-navigation keys. Called once at startup.
pub fn init(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("down", SelectNextEntry, Some(SETTINGS_SEARCH_CONTEXT)),
        KeyBinding::new("up", SelectPreviousEntry, Some(SETTINGS_SEARCH_CONTEXT)),
        // Action bindings consume the keystroke before the focused field
        // sees it, so a plain sidebar/content `/` binding would swallow
        // the character while typing in a content-page text field
        // (provider paths, API keys, daemon address). The `!TextInput`
        // arm keeps the shortcut for buttons and rows while leaving
        // typing alone; refocusing the already-focused search field is
        // harmless, same as the review filter.
        KeyBinding::new(
            "/",
            FocusSettingsSearch,
            Some("SettingsSidebar || (SettingsContent && !TextInput)"),
        ),
    ]);
}

fn settings_search_shortcut() -> &'static str {
    "/"
}

/// The sidebar rows the query leaves visible, in display order. `query` must
/// already be trimmed and lowercased; when it is empty every page matches.
pub(super) fn visible_settings_pages(
    query: &str,
) -> impl Iterator<Item = (SettingsGroup, SettingsPage, String, &'static str)> + '_ {
    SETTINGS_PAGES
        .into_iter()
        .filter(|(_, page, ..)| page.is_visible_in_navigation())
        .filter_map(move |(group, page, label_key, icon, keywords_key)| {
            let label = crate::i18n::translate(label_key);
            let keywords = crate::i18n::translate(keywords_key).to_lowercase();
            (query.is_empty() || keywords.contains(query)).then_some((group, page, label, icon))
        })
}

impl Padu {
    pub(super) fn render_settings(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);

        div()
            .key_context("Padu")
            .track_focus(&self.settings_focus)
            .on_action(|_: &CloseWindow, window, _| crate::platform::hide_window(window))
            .on_action(cx.listener(Self::new_session_action))
            .on_action(cx.listener(Self::new_project_action))
            .on_action(cx.listener(Self::open_settings_action))
            .on_action(cx.listener(Self::toggle_sidebar_action))
            .on_action(cx.listener(Self::toggle_right_panel_action))
            .on_action(cx.listener(Self::open_browser_action))
            .on_action(cx.listener(Self::open_terminal_action))
            .on_action(cx.listener(Self::open_files_action))
            .on_action(cx.listener(Self::open_review_action))
            .on_action(cx.listener(|this, _: &OpenNotes, _, cx| this.open_notes(cx)))
            .on_action(cx.listener(Self::toggle_command_palette_action))
            .on_action(cx.listener(Self::toggle_fps_counter_action))
            .on_action(cx.listener(Self::navigate_back_action))
            .on_action(cx.listener(Self::navigate_forward_action))
            .on_action(cx.listener(Self::focus_composer_action))
            .on_action(cx.listener(Self::cancel_turn_action))
            .on_action(cx.listener(|this, _: &FocusSettingsSearch, window, cx| {
                this.focus_settings_search(window, cx);
            }))
            .capture_any_mouse_down(cx.listener(Self::navigation_mouse_down))
            .size_full()
            .flex()
            .bg(theme.frosted)
            .text_color(theme.text)
            .font_family(".SystemUIFont")
            .child(self.render_settings_sidebar(window, cx))
            .child(self.render_settings_content(window, cx))
            .into_any_element()
    }

    fn render_settings_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let current_page = self.settings_page.unwrap_or(SettingsPage::General);
        let query = self.settings_search_query(cx);
        let mut navigation = div().flex().flex_col().gap(sp(2.0));
        let mut current_group: Option<SettingsGroup> = None;
        let mut is_first_group = true;

        for (group, page, label, icon_path) in visible_settings_pages(&query) {
            if current_group != Some(group) {
                current_group = Some(group);
                if let Some(label_key) = group.label_key() {
                    navigation = navigation.child(
                        div()
                            .id(SharedString::from(format!(
                                "settings-group-{}",
                                group.id_str()
                            )))
                            .pt(if is_first_group { sp(0.0) } else { sp(8.0) })
                            .pb(sp(2.0))
                            .px(sp(10.0))
                            .text_size(sp(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_tertiary)
                            .child(crate::i18n::translate(label_key)),
                    );
                }
                is_first_group = false;
            }

            let selected = current_page == page;
            navigation = navigation.child(
                div()
                    .id(SharedString::from(format!(
                        "settings-tab-{}",
                        label.to_lowercase()
                    )))
                    .h(sp(36.0))
                    .px(sp(11.0))
                    .rounded(sp(8.0))
                    .flex()
                    .items_center()
                    .gap(sp(10.0))
                    .cursor_pointer()
                    .text_size(sp(13.0))
                    .text_color(if selected {
                        theme.text
                    } else {
                        theme.text_secondary
                    })
                    .when(selected, |element| {
                        element.bg(theme.sidebar_item_background)
                    })
                    .hover(|element| element.bg(theme.sidebar_item_background))
                    .active(|element| element.bg(theme.sidebar_item_background))
                    .child(icon(
                        icon_path,
                        15.0,
                        if selected {
                            theme.text_secondary
                        } else {
                            theme.text_tertiary
                        },
                    ))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_settings_page(page, cx);
                    })),
            );
        }

        div()
            .key_context(SETTINGS_SIDEBAR_CONTEXT)
            .on_action(cx.listener(|this, _: &SelectNextEntry, _, cx| {
                this.cycle_settings_page("down", cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPreviousEntry, _, cx| {
                this.cycle_settings_page("up", cx);
            }))
            .w(sp(DEFAULT_SIDEBAR_WIDTH))
            .max_w(gpui::relative(0.36))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme.frosted)
            .child(self.render_settings_sidebar_titlebar(window, cx))
            .child(
                div().px(sp(12.0)).pt(sp(8.0)).child(
                    TextField::new("settings-search-field", self.settings_search.clone())
                        .icon("icons/search.svg", 13.0)
                        .suffix(kbd_badge(settings_search_shortcut(), &theme)),
                ),
            )
            .child(
                div()
                    .id("settings-sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(sp(10.0))
                    .pb(sp(14.0))
                    .px(sp(12.0))
                    .child(navigation),
            )
    }

    /// The search field's content, normalized the way the page filter expects.
    fn settings_search_query(&self, cx: &App) -> String {
        self.settings_search
            .read(cx)
            .content()
            .trim()
            .to_lowercase()
    }

    /// Step the selected page through the rows the search leaves visible,
    /// wrapping at both ends. The field keeps focus so typing keeps narrowing
    /// the list; the landing page renders immediately, so there is no separate
    /// confirm step. A selection filtered out by the query re-enters the list
    /// from whichever end matches the key.
    fn cycle_settings_page(&mut self, key: &str, cx: &mut Context<Self>) {
        let query = self.settings_search_query(cx);
        let pages = visible_settings_pages(&query)
            .map(|(_, page, ..)| page)
            .collect::<Vec<_>>();
        let current_page = self.settings_page.unwrap_or(SettingsPage::General);
        let current = pages.iter().position(|page| *page == current_page);
        let Some(next) = next_picker_highlight(current, pages.len(), key) else {
            return;
        };
        self.open_settings_page(pages[next], cx);
    }

    /// Focus the sidebar search field, mirroring the review diff filter's
    /// `/` shortcut. Idempotent when the field already holds focus.
    fn focus_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.settings_search.read(cx).focus();
        window.focus(&focus, cx);
    }

    fn render_settings_back_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("settings-back", tr!("settings.back"))
            .button_style(ButtonStyle::Ghost)
            .icon("icons/arrow-left.svg")
            .tooltip(Tooltip::text(tr!("settings.back")))
            .on_press(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.settings_page = None;
                let focus_handle = this.composer_focus(cx);
                window.focus(&focus_handle, cx);
                cx.notify();
            }))
    }

    fn render_settings_sidebar_titlebar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let left_window_controls = self.render_client_window_controls(
            super::window_chrome::WindowControlSide::Left,
            window,
            cx,
        );
        // Mirrors the main sidebar titlebar: fixed 48px so the back button
        // sits in the same row as the window controls, after the
        // traffic-light clearance that keeps it clear of macOS's native
        // lights — the same safe area `render_sidebar_navigation_controls`
        // gets from `TRAFFIC_LIGHT_CLEARANCE`.
        div()
            .id("settings-sidebar-titlebar")
            .h(sp(48.0))
            .flex_none()
            .flex()
            .items_center()
            .children(left_window_controls)
            .child(
                self.window_drag_region(
                    div()
                        .id("settings-sidebar-traffic-light-drag-region")
                        .w(px(TRAFFIC_LIGHT_CLEARANCE))
                        .h_full()
                        .flex_none(),
                    cx,
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(sp(6.0))
                    .child(self.render_settings_back_button(cx)),
            )
            .child(
                self.render_settings_drag_region("settings-sidebar-titlebar-drag-region", cx)
                    .h(sp(48.0))
                    .flex_1(),
            )
    }

    fn render_settings_content(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let page = self.settings_page.unwrap_or(SettingsPage::General);
        let right_window_controls = self.render_client_window_controls(
            super::window_chrome::WindowControlSide::Right,
            window,
            cx,
        );
        let page_title = match page {
            SettingsPage::General => tr!("settings.general"),
            SettingsPage::Appearance => tr!("settings.appearance"),
            SettingsPage::Keybindings => tr!("settings.keybindings"),
            SettingsPage::Notifications => tr!("settings.notifications"),
            SettingsPage::Browser => tr!("settings.browser"),
            SettingsPage::Providers => tr!("settings.providers"),
            SettingsPage::Skills => tr!("settings.skills"),
            SettingsPage::Usage => tr!("settings.usage"),
            SettingsPage::Daemon => tr!("settings.daemon"),
            SettingsPage::ComputerUse => tr!("settings.computer_use"),
            SettingsPage::Archived => tr!("settings.archived"),
            SettingsPage::About => tr!("settings.about"),
        };
        // The Monthly and Projects list views own their own scrolling, so
        // their pages fill the viewport instead of riding the shared scroll
        // container.
        let fills_viewport = page == SettingsPage::Usage
            && matches!(
                self.usage_view,
                UsageViewMode::Monthly | UsageViewMode::Projects
            );

        let card_content = if page == SettingsPage::Skills {
            self.render_skills_settings(cx)
        } else {
            let inner = div()
                .w_full()
                .max_w(sp(match page {
                    SettingsPage::Usage => SETTINGS_USAGE_MAX_WIDTH,
                    _ => SETTINGS_CONTENT_MAX_WIDTH,
                }))
                .mx_auto()
                .pt(sp(24.0))
                .when(fills_viewport, |element| {
                    element.h_full().min_h_0().flex().flex_col()
                })
                .child(
                    div()
                        .flex_none()
                        .text_size(sp(18.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(page_title.clone()),
                )
                .child(match page {
                    SettingsPage::General => self.render_general_settings(cx),
                    SettingsPage::Appearance => self.render_appearance_settings(cx),
                    SettingsPage::Keybindings => self.render_keybindings_settings(cx),
                    SettingsPage::Notifications => self.render_notifications_settings(cx),
                    SettingsPage::Browser => self.render_browser_settings(cx),
                    SettingsPage::Providers => self.render_providers_settings(cx),
                    SettingsPage::Skills => self.render_skills_settings(cx),
                    SettingsPage::Usage => self.render_usage_settings(cx),
                    SettingsPage::Daemon => self.render_daemon_settings(cx),
                    SettingsPage::ComputerUse => self.render_computer_use_settings(cx),
                    SettingsPage::Archived => self.render_archived_settings(cx).into_any_element(),
                    SettingsPage::About => self.render_about_settings(cx),
                });

            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .id("settings-content-scroll")
                        .size_full()
                        .when(!fills_viewport, |element| {
                            element
                                .overflow_y_scroll()
                                .track_scroll(&self.settings_scroll)
                                .pb(sp(48.0))
                        })
                        .when(fills_viewport, |element| {
                            element.min_h_0().flex().flex_col()
                        })
                        .px(sp(32.0))
                        .child(inner),
                )
                .when(!fills_viewport, |element| {
                    element.child(scrollbar::vertical(
                        &self.settings_scroll,
                        &self.settings_scrollbar,
                    ))
                })
                .into_any_element()
        };

        let titlebar_drag_region =
            self.render_settings_drag_region("settings-content-titlebar", cx);
        let bezel_theme = bezel::theme::Theme::of(cx);
        let breadcrumb = bezel_theme
            .breadcrumb()
            .id("settings-breadcrumb")
            .self_center()
            .pl(sp(16.0))
            .pr(sp(32.0))
            .flex_none()
            .child(
                bezel_theme
                    .breadcrumb_item(tr!("common.settings"), false)
                    .id("settings-breadcrumb-root")
                    .hover(|element| element.text_color(bezel_theme.text))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_settings_page(SettingsPage::General, cx);
                    })),
            )
            .child(bezel_theme.breadcrumb_separator())
            .child(bezel_theme.breadcrumb_item(page_title, true));

        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .flex_col()
            .key_context(SETTINGS_CONTENT_CONTEXT)
            .bg(theme.frosted)
            .child(
                div()
                    .h(sp(48.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(breadcrumb)
                    .child(titlebar_drag_region.flex_1())
                    .children(right_window_controls),
            )
            .child(
                bezel_theme
                    .group_box()
                    .id("settings-content-card")
                    .flex_1()
                    .min_h_0()
                    .ml(sp(2.0))
                    .mr(sp(8.0))
                    .mb(sp(8.0))
                    .bg(theme.surface)
                    .child(card_content),
            )
    }

    fn render_settings_drag_region(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let region = div().id(id);
        // Windows drags from the hit test rather than a mouse-move handler.
        #[cfg(target_os = "windows")]
        let region = region.window_control_area(gpui::WindowControlArea::Drag);

        region
            .h(sp(48.0))
            .flex_none()
            .on_click(|event, window, _| {
                if event.click_count() == 2 {
                    crate::platform::titlebar_double_click(window);
                }
            })
            .on_mouse_down_out(cx.listener(|this, _, _, _| {
                this.header_drag_armed = false;
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.header_drag_armed = true;
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.header_drag_armed = false;
                }),
            )
            .on_mouse_move(cx.listener(|this, _, window, _| {
                if this.header_drag_armed {
                    this.header_drag_armed = false;
                    crate::platform::start_window_move(window);
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    /// `KeyBinding::new` panics on a context-predicate parse error, which
    /// would otherwise surface as a crash at startup. Exercise `init` so
    /// the `/`-to-focus-search predicate stays valid.
    #[gpui::test]
    fn settings_key_bindings_register(cx: &mut TestAppContext) {
        cx.update(super::init);
    }

    #[test]
    fn settings_pages_are_grouped() {
        use super::{SETTINGS_PAGES, SettingsGroup, SettingsPage};

        assert_eq!(SettingsGroup::Preferences.label_key(), None);
        assert_eq!(
            SettingsGroup::Integration.label_key(),
            Some("settings.group_integration")
        );
        assert_eq!(
            SettingsGroup::Agents.label_key(),
            Some("settings.group_agents")
        );
        assert_eq!(
            SettingsGroup::System.label_key(),
            Some("settings.group_system")
        );

        for (group, page, ..) in SETTINGS_PAGES {
            match page {
                SettingsPage::General
                | SettingsPage::Appearance
                | SettingsPage::Keybindings
                | SettingsPage::Notifications => assert_eq!(group, SettingsGroup::Preferences),
                SettingsPage::Browser => assert_eq!(group, SettingsGroup::Integration),
                SettingsPage::Providers
                | SettingsPage::Skills
                | SettingsPage::Usage
                | SettingsPage::ComputerUse => assert_eq!(group, SettingsGroup::Agents),
                SettingsPage::Daemon | SettingsPage::Archived | SettingsPage::About => {
                    assert_eq!(group, SettingsGroup::System)
                }
            }
        }
    }
}
