use super::*;

fn should_render_empty_state(session: Option<&AgentSession>) -> bool {
    // Turns count as content even before any message exists: a
    // provider-initiated turn (Codex goal continuation) reasons for a while
    // before its first text delta, and the transcript's working indicator —
    // not the new-task greeting — is what represents that state.
    session
        .map(|session| {
            session.detail_loaded && session.messages.is_empty() && session.turns.is_empty()
        })
        .unwrap_or(true)
}

impl Padu {
    pub(super) fn render_panel_resize_handle(
        &self,
        id: &'static str,
        target: PanelResizeTarget,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let active = self
            .panel_resize_drag
            .is_some_and(|drag| drag.target == target);
        // The right panel's left edge abuts the browser webview, a native view
        // that composites above every base-scene pixel at or beyond the edge.
        // Its bar and hover strip therefore sit entirely left of the edge,
        // where GPUI still owns rendering and input; the other edges keep the
        // conventional straddle.
        let (strip_left, strip_width) = match target {
            PanelResizeTarget::RightPanel => (-7.0, 8.0),
            PanelResizeTarget::Sidebar
            | PanelResizeTarget::FileTree
            | PanelResizeTarget::NotesSplit => (-5.0, 10.0),
        };
        let has_indicator = !matches!(
            target,
            PanelResizeTarget::Sidebar | PanelResizeTarget::RightPanel
        );
        div()
            .id(id)
            .absolute()
            .top_0()
            .left(sx(strip_left))
            .w(sx(strip_width))
            .h_full()
            .group("panel-resize-handle")
            .cursor_col_resize()
            .when(has_indicator, |element| {
                element.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(sp(5.0))
                        .w(sp(2.0))
                        .h_full()
                        .bg(if active {
                            theme.resize_handle
                        } else {
                            gpui::transparent_black()
                        })
                        .group_hover("panel-resize-handle", |element| {
                            element.bg(theme.resize_handle)
                        }),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| {
                    this.begin_panel_resize(target, event, window, cx);
                }),
            )
    }
}

/// Panel geometry for the frame being built.
#[derive(Clone, Copy)]
struct PanelFrame {
    /// Width each panel lays its content out at, sliding or not.
    sidebar_content: f32,
    right_panel_content: f32,
    /// Width each panel occupies on screen: the eased slide while one runs.
    sidebar: f32,
    right_panel: f32,
    /// Which edge is mid-slide. The clip that keeps a sliding panel inside its
    /// narrowing container also cuts whatever that panel draws outside its own
    /// bounds — the right panel's resize handle sits entirely left of its edge
    /// — so each clip only goes on while its own panel is actually moving.
    sidebar_sliding: bool,
    right_panel_sliding: bool,
    /// An edge is still moving, so the frame loop has to keep going.
    sliding: bool,
}

/// Advance one panel's slide: the eased width while it runs, the settled
/// target once it is over. Retiring the tween here is what lets a closed
/// panel leave the element tree instead of lingering at zero width, still
/// rebuilding itself on every notify.
fn slide_width(slide: &mut Option<motion::WidthTween>, target: f32) -> f32 {
    match slide.and_then(|slide| slide.width_toward(target)) {
        Some(width) => width,
        None => {
            *slide = None;
            target
        }
    }
}

impl Padu {
    /// An edge is currently animating. While this holds, the pane islands'
    /// root observer stops fanning root notifies out to every island (see
    /// [`PaduPane::bind`]) and lets the cached-view geometry checks decide
    /// which islands a slide tick actually rebuilds.
    pub(super) fn panels_sliding(&self) -> bool {
        self.sidebar_slide.is_some() || self.right_panel_slide.is_some()
    }

    /// Settle both panel slides for this frame and publish the widths the
    /// pane islands — which render later, during layout — have to agree with.
    fn settle_panel_slides(&mut self, window: &Window) -> PanelFrame {
        let was_sliding = self.panels_sliding();
        if self.settings_page.is_some() {
            // Settings covers the workspace, so there is no edge on screen to
            // move. Retire the slide rather than animate a layout nobody can
            // see; reopening the workspace finds the panels where they belong.
            self.sidebar_slide = None;
            self.right_panel_slide = None;
        }
        let (sidebar_content, right_panel_content) = self.effective_panel_widths(window);
        let sidebar = slide_width(
            &mut self.sidebar_slide,
            if self.sidebar_visible {
                sidebar_content
            } else {
                0.0
            },
        );
        // Fullscreen takes the transcript column, so the docked panel slides
        // away and the center renders the surface at full width instead.
        let fullscreen = self.right_panel_fullscreen_active();
        let right_panel = slide_width(
            &mut self.right_panel_slide,
            if self.right_panel_visible && !fullscreen {
                right_panel_content
            } else {
                0.0
            },
        );
        self.sidebar_rendered_width = sidebar;
        self.right_panel_rendered_width = right_panel;
        let sliding = self.panels_sliding();
        if was_sliding && !sliding {
            // The observer gate held root-state fan-out away from any island
            // the slide left geometry-stable. One ungated notify now that
            // the slide is over rebuilds every island once, so whatever
            // root state changed during those 200ms lands the next frame.
            let root = window.current_view();
            window.on_next_frame(move |_, cx| cx.notify(root));
        }
        PanelFrame {
            sidebar_content,
            right_panel_content,
            sidebar,
            right_panel,
            sidebar_sliding: self.sidebar_slide.is_some(),
            right_panel_sliding: self.right_panel_slide.is_some(),
            sliding,
        }
    }

    /// Width left for the chat column once the panels take theirs — the
    /// widths they are painted at this frame, so a transcript measured
    /// mid-slide matches the column it is laid out in. Fullscreen gives the
    /// transcript the whole center (sidebar aside) since the dock is gone.
    fn chat_viewport_width(&self, window: &Window) -> f32 {
        if self.right_panel_fullscreen_active() {
            f32::from(window.viewport_size().width) - self.sidebar_rendered_width
        } else {
            f32::from(window.viewport_size().width)
                - self.sidebar_rendered_width
                - self.right_panel_rendered_width
        }
    }

    /// Width for the fullscreen surface: everything right of the sidebar.
    fn fullscreen_panel_width(&self, window: &Window) -> f32 {
        let (sidebar_width, _) = self.effective_panel_widths(window);
        f32::from(window.viewport_size().width) - sidebar_width
    }

    /// [`PaduPane`] delegate for the window header island.
    pub(super) fn header_pane_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_header(window, cx).into_any_element()
    }

    /// [`PaduPane`] delegate for the composer dock. Mounted uncached so its
    /// content-driven height and autocomplete overlay behave identically while
    /// edit notifies and preparing spinners stay off the root observer fan-out.
    pub(super) fn composer_pane_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_composer(window, cx).into_any_element()
    }

    /// [`PaduPane`] delegate for the sidebar island.
    pub(super) fn sidebar_pane_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (sidebar_width, _) = self.effective_panel_widths(window);
        self.render_sidebar(sidebar_width, window, cx)
            .into_any_element()
    }

    /// [`PaduPane`] delegate for the transcript list. Observes the root, so a
    /// content commit rebuilds rows. The working-dots pulse does not notify
    /// this entity.
    ///
    /// A cached view lays this element out as a root. The list sizes itself
    /// with `flex_1`, which only stretches inside the flex column below. That
    /// column has to live in here: wrapping the cached view from the outside
    /// sizes the slot, then this root collapses to the zero flex basis and
    /// the transcript paints nothing.
    pub(super) fn transcript_body_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat_viewport_width = self.chat_viewport_width(window);
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(self.render_transcript(window, chat_viewport_width, cx))
            .into_any_element()
    }

    /// [`PaduPane`] delegate for the transcript island.
    ///
    /// The list and the working indicator are sibling cached views. Notifying
    /// the indicator marks this pane dirty, but this render only places the
    /// two entities. The list stays out of `dirty_views` and replays.
    pub(super) fn transcript_pane_content(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let show_working = self.selected_session().is_some_and(shows_working_indicator);
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(
                self.transcript_body
                    .clone()
                    .cached(StyleRefinement::default().flex_1().min_h(sp(0.0)).w_full()),
            )
            .when(show_working, |element| {
                element.child(self.working_indicator.clone().cached(
                    // py(8) + the 22px row, matching a transcript row's box.
                    StyleRefinement::default().w_full().h(sp(38.0)).flex_none(),
                ))
            })
            .into_any_element()
    }

    /// [`PaduPane`] delegate for the Notes island.
    pub(super) fn notes_pane_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_notes_page(window, cx)
    }

    /// [`PaduPane`] delegate for the right-panel island.
    pub(super) fn right_panel_pane_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (_, right_panel_width) = self.effective_panel_widths(window);
        self.render_right_panel(right_panel_width, window, cx)
            .into_any_element()
    }

    /// Fullscreen takeover: the panel owns the transcript column, with
    /// Conversation as just another tab. Sidebar stays; the dock goes away.
    fn fullscreen_center_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        if !self.right_panel_fullscreen_conversation {
            let width = self.fullscreen_panel_width(window);
            return div()
                .flex_1()
                .h_full()
                .min_w_0()
                .flex()
                .flex_col()
                .bg(theme.frosted)
                .relative()
                .child(self.render_right_panel(width, window, cx))
                .when(self.sidebar_visible, |element| {
                    element.child(self.render_panel_resize_handle(
                        "sidebar-resize-handle",
                        PanelResizeTarget::Sidebar,
                        cx,
                    ))
                })
                .into_any_element();
        }
        // Conversation fullscreen: the usual transcript column, headed by the
        // same tab strip so ←/→ never strands the user away from surfaces.
        let empty = should_render_empty_state(self.selected_session());
        let permission = self.render_permission(cx);
        let computer_use = self.render_computer_use_overlay(cx);
        let toast = self.render_active_toast(cx);
        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(theme.frosted)
            .child(self.render_right_panel_header(window, cx))
            .child(
                div()
                    .id("fullscreen-conversation-card")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .ml(if self.sidebar_visible {
                        sp(2.0)
                    } else {
                        sp(8.0)
                    })
                    .mr(sp(8.0))
                    .mb(sp(8.0))
                    .rounded(sp(bezel::theme::Theme::panel_radius()))
                    .bg(theme.surface)
                    .overflow_hidden()
                    .relative()
                    .children(self.render_conversation_background(cx))
                    .child(if empty {
                        self.render_empty_state(cx).into_any_element()
                    } else {
                        self.transcript_pane
                            .clone()
                            .cached(StyleRefinement::default().flex_1().min_h(sp(0.0)).w_full())
                            .into_any_element()
                    })
                    .children(permission)
                    .when(self.selected_project().is_some(), |element| {
                        element
                            .children(self.render_queued_messages(cx))
                            .child(self.composer_pane.clone())
                            .child(self.render_workspace_footer(cx))
                    }),
            )
            .relative()
            .children(toast)
            .children(computer_use)
            .when(self.sidebar_visible, |element| {
                element.child(self.render_panel_resize_handle(
                    "sidebar-resize-handle",
                    PanelResizeTarget::Sidebar,
                    cx,
                ))
            })
            .into_any_element()
    }

    /// Measure live frame rate by counting renders over a sliding one-second
    /// window and keep requesting animation frames so the counter stays current.
    fn tick_fps(&mut self, window: &Window) {
        let now = Instant::now();
        self.fps_frame_count = self.fps_frame_count.saturating_add(1);
        if now.duration_since(self.fps_last_frame) >= Duration::from_secs(1) {
            self.fps_value = self.fps_frame_count as u32;
            self.fps_frame_count = 0;
            self.fps_last_frame = now;
        }
        window.request_animation_frame();
    }
}

impl Render for Padu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Panel geometry first: the browser sync right below reads whether a
        // panel is mid-slide, and settling here rather than at the point of
        // use keeps the pane islands and the transcript on one set of widths.
        let panels = self.settle_panel_slides(window);
        if panels.sliding {
            // The manual drive for the width tweens — the same scheduling
            // `with_animation` would do, minus its element-id keying.
            window.request_animation_frame();
        }
        // Before anything can early-return (the settings page below), settle
        // whether each native browser webview belongs on screen this frame —
        // it floats above everything GPUI paints.
        self.sync_browser_webviews(cx);
        if self.fps_counter_visible {
            self.tick_fps(window);
        }
        let image_preview = self.render_image_preview(cx);
        let note_preview = self.render_note_preview(cx);
        let task_switcher = self.render_task_switcher(window, cx);
        let onboarding_modal = self.render_onboarding_modal(window, cx);
        let whats_new_modal = self.render_whats_new_modal(window, cx);
        if self.settings_page.is_some() {
            let command_palette = self.render_command_palette(window, cx);
            let active_dialog = self.render_active_dialog(window, cx);
            let toast = self.render_active_toast(cx);
            let content = div()
                .relative()
                .size_full()
                .on_action(cx.listener(Self::toggle_command_palette_action))
                .on_action(cx.listener(Self::open_resume_picker_action))
                .on_action(cx.listener(Self::open_note_picker_action))
                .on_action(cx.listener(Self::switch_task_forward_action))
                .on_action(cx.listener(Self::switch_task_backward_action))
                .on_action(cx.listener(Self::select_first_task_action))
                .on_action(cx.listener(Self::select_last_task_action))
                .on_action(cx.listener(Self::confirm_task_switch_action))
                .on_action(cx.listener(Self::cancel_task_switch_action))
                .on_modifiers_changed(cx.listener(Self::task_switcher_modifiers_changed))
                .child(self.render_settings(window, cx))
                .children(toast)
                .children(command_palette)
                .children(active_dialog)
                .children(image_preview)
                .children(note_preview)
                .children(task_switcher)
                .children(onboarding_modal)
                .children(whats_new_modal)
                .children(self.chat_message_menu.render(
                    "chat-message-context-menu",
                    |this| &mut this.chat_message_menu,
                    window,
                    cx,
                ))
                .into_any_element();
            return self.render_window_frame(content, window, cx);
        }
        // Re-armed every frame this window shows time labels; parks while
        // settings covers them and while the window isn't drawing at all.
        self.schedule_time_label_wake(cx);

        let theme = Theme::current(cx);
        let notes_page = self.workspace_page == WorkspacePage::Notes;
        let board_page = self.workspace_page == WorkspacePage::Board;
        let standalone_page = notes_page || board_page;
        let empty = !standalone_page && should_render_empty_state(self.selected_session());
        let permission = self.render_permission(cx);
        let computer_use = self.render_computer_use_overlay(cx);
        let command_palette = self.render_command_palette(window, cx);
        let active_dialog = self.render_active_dialog(window, cx);
        let toast = self.render_active_toast(cx);
        // Fullscreen owns the transcript column, except Notes/Board which replace
        // the center workspace and never share the right-panel takeover.
        let fullscreen = self.right_panel_fullscreen_active() && !standalone_page;
        let content = div()
            .key_context("Padu")
            .on_action(cx.listener(Self::close_window_or_right_panel_tab_action))
            .on_action(cx.listener(Self::new_session_action))
            .on_action(cx.listener(Self::new_project_action))
            .on_action(cx.listener(Self::open_settings_action))
            .on_action(cx.listener(Self::toggle_sidebar_action))
            .on_action(cx.listener(Self::toggle_right_panel_action))
            .on_action(cx.listener(Self::toggle_right_panel_fullscreen_action))
            .on_action(cx.listener(Self::next_right_panel_tab_action))
            .on_action(cx.listener(Self::prev_right_panel_tab_action))
            .on_action(
                cx.listener(|this, _: &ToggleRightPanelAddMenu, window, cx| {
                    this.toggle_right_panel_add_menu(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &AddRightPanelTab, window, cx| {
                this.toggle_right_panel_add_menu(window, cx);
            }))
            .on_action(cx.listener(Self::open_browser_action))
            .on_action(cx.listener(Self::open_terminal_action))
            .on_action(cx.listener(Self::open_files_action))
            .on_action(cx.listener(Self::open_file_picker_action))
            .on_action(cx.listener(Self::open_review_action))
            .on_action(cx.listener(|this, _: &OpenNotes, _, cx| this.open_notes(cx)))
            .on_action(cx.listener(|this, _: &OpenBoard, _, cx| this.open_board(cx)))
            .on_action(cx.listener(Self::toggle_command_palette_action))
            .on_action(cx.listener(Self::open_resume_picker_action))
            .on_action(cx.listener(Self::open_note_picker_action))
            .on_action(cx.listener(Self::toggle_fps_counter_action))
            .on_action(cx.listener(Self::navigate_back_action))
            .on_action(cx.listener(Self::navigate_forward_action))
            .on_action(cx.listener(Self::select_previous_session_action))
            .on_action(cx.listener(Self::select_next_session_action))
            .on_action(cx.listener(Self::switch_task_forward_action))
            .on_action(cx.listener(Self::switch_task_backward_action))
            .on_action(cx.listener(Self::select_first_task_action))
            .on_action(cx.listener(Self::select_last_task_action))
            .on_action(cx.listener(Self::confirm_task_switch_action))
            .on_action(cx.listener(Self::cancel_task_switch_action))
            .on_action(cx.listener(Self::focus_composer_action))
            .on_action(cx.listener(Self::toggle_model_picker_action))
            .on_action(cx.listener(Self::toggle_usage_panel_action))
            .on_action(cx.listener(Self::save_right_panel_file_action))
            .on_action(cx.listener(Self::cancel_turn_action))
            .on_action(cx.listener(Self::copy_selection_action))
            .on_action(cx.listener(Self::open_find_action))
            .on_action(cx.listener(Self::open_find_replace_action))
            .on_action(cx.listener(Self::close_find_action))
            .on_action(cx.listener(Self::find_next_action))
            .on_action(cx.listener(Self::find_previous_action))
            .on_action(cx.listener(Self::toggle_find_case_action))
            .on_action(cx.listener(Self::toggle_find_whole_word_action))
            .on_action(cx.listener(Self::toggle_find_regex_action))
            .on_action(cx.listener(Self::replace_all_matches_action))
            .on_modifiers_changed(cx.listener(Self::task_switcher_modifiers_changed))
            .capture_any_mouse_down(cx.listener(Self::navigation_mouse_down))
            .on_mouse_move(cx.listener(Self::resize_mouse_move))
            .capture_any_mouse_up(cx.listener(Self::finish_resize))
            .size_full()
            .relative()
            .flex()
            .text_color(theme.text)
            .font_family(".SystemUIFont")
            // Both panels slide through a container that narrows while their
            // content keeps its full width and is clipped: the sidebar list
            // and the right panel's surfaces never reflow on the way in or
            // out, and their bounds stay put so only the clip moves.
            .when(panels.sidebar > 0.0, |root| {
                root.child(
                    div()
                        .h_full()
                        .flex_none()
                        .w(px(panels.sidebar))
                        .when(panels.sidebar_sliding, |element| element.overflow_hidden())
                        .child(
                            self.sidebar_pane.clone().cached(
                                StyleRefinement::default()
                                    .w(px(panels.sidebar_content))
                                    .h_full()
                                    .flex_none(),
                            ),
                        ),
                )
            })
            .child(if fullscreen {
                self.fullscreen_center_content(window, cx)
            } else if standalone_page {
                div()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .bg(theme.frosted)
                    .child(if notes_page {
                        self.notes_pane
                            .clone()
                            .cached(StyleRefinement::default().flex_1().min_h(sp(0.0)).w_full())
                            .into_any_element()
                    } else {
                        self.board_pane
                            .clone()
                            .cached(StyleRefinement::default().flex_1().min_h(sp(0.0)).w_full())
                            .into_any_element()
                    })
                    .children(toast)
                    .children(computer_use)
                    .when(self.sidebar_visible, |element| {
                        element.child(self.render_panel_resize_handle(
                            "sidebar-resize-handle",
                            PanelResizeTarget::Sidebar,
                            cx,
                        ))
                    })
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .bg(theme.frosted)
                    .child(
                        self.header_pane
                            .clone()
                            .cached(StyleRefinement::default().w_full().h(sp(48.0)).flex_none()),
                    )
                    .child(
                        div()
                            .id("conversation-card")
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .ml(if self.sidebar_visible {
                                sp(2.0)
                            } else {
                                sp(8.0)
                            })
                            .mr(if self.right_panel_visible {
                                sp(2.0)
                            } else {
                                sp(8.0)
                            })
                            .mb(sp(8.0))
                            .rounded(sp(bezel::theme::Theme::panel_radius()))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface)
                            .overflow_hidden()
                            .relative()
                            .children(self.render_conversation_background(cx))
                            .child(if empty {
                                self.render_empty_state(cx).into_any_element()
                            } else {
                                self.transcript_pane
                                    .clone()
                                    .cached(
                                        StyleRefinement::default().flex_1().min_h(sp(0.0)).w_full(),
                                    )
                                    .into_any_element()
                            })
                            .children(permission)
                            .when(self.selected_project().is_some(), |element| {
                                element
                                    .children(self.render_queued_messages(cx))
                                    .child(self.composer_pane.clone())
                                    .child(self.render_workspace_footer(cx))
                            }),
                    )
                    .relative()
                    .children(toast)
                    .children(computer_use)
                    .when(self.sidebar_visible, |element| {
                        element.child(self.render_panel_resize_handle(
                            "sidebar-resize-handle",
                            PanelResizeTarget::Sidebar,
                            cx,
                        ))
                    })
                    .into_any_element()
            })
            .when(
                panels.right_panel > 0.0 && !fullscreen && !standalone_page,
                |root| {
                    root.child(
                        div()
                            .h_full()
                            .flex_none()
                            .w(px(panels.right_panel))
                            .flex()
                            .relative()
                            .when(panels.right_panel_sliding, |element| {
                                element.overflow_hidden()
                            })
                            // Pinned to the window's right edge, so the panel is
                            // uncovered from that edge inward rather than dragged
                            // across the screen.
                            .child(
                                self.right_panel_pane.clone().cached(
                                    StyleRefinement::default()
                                        .absolute()
                                        .top_0()
                                        .right_0()
                                        .w(px(panels.right_panel_content))
                                        .h_full(),
                                ),
                            ),
                    )
                },
            )
            .children(self.render_selection_toolbar(cx))
            .children(command_palette)
            .children(active_dialog)
            .children(image_preview)
            .children(note_preview)
            .children(task_switcher)
            .children(onboarding_modal)
            .children(whats_new_modal)
            .children(self.chat_message_menu.render(
                "chat-message-context-menu",
                |this| &mut this.chat_message_menu,
                window,
                cx,
            ))
            .into_any_element();

        self.render_window_frame(content, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unloaded_history_never_renders_the_new_task_prompt() {
        let mut stored = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        stored.detail_loaded = false;

        assert!(!should_render_empty_state(Some(&stored)));

        let draft = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        assert!(should_render_empty_state(Some(&draft)));
        assert!(should_render_empty_state(None));
    }
}

impl Padu {
    /// Arm the dismiss timer and build the floating toast layer, if a toast
    /// is active. Every full-window surface (workspace and settings alike)
    /// must include this, or a toast raised there stays invisible until the
    /// user navigates away.
    fn render_active_toast(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.start_toast_dismiss_timer(cx);
        let toast = self
            .toast
            .as_ref()
            .map(|toast| (toast.message.clone(), toast.tone, toast.id));
        toast.map(|(message, tone, generation)| {
            self.render_toast(message, tone, generation, cx)
                .into_any_element()
        })
    }

    fn render_toast(
        &self,
        message: String,
        tone: ToastTone,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::current(cx);
        let (status_icon, status_color) = match tone {
            ToastTone::Alert => ("icons/alert.svg", theme.danger),
            ToastTone::Success => ("icons/check.svg", theme.success),
        };
        let palette = MarkdownPalette::from_theme(&theme);
        let text_ctx = MarkdownCtx::new(
            format!("toast-{generation}"),
            &palette,
            self.scaled_markdown_metrics(MarkdownMetrics::COMPACT),
            self.toast_selection.clone(),
        );
        let message = md::render::plain_text(
            message,
            md::render::SANS_FAMILY,
            FontWeight::NORMAL,
            theme.text,
            &text_ctx,
        );
        let dismiss = div()
            .id(SharedString::from(format!("dismiss-toast-{generation}")))
            .tab_index(0)
            .size(sp(26.0))
            .flex_none()
            .rounded(sp(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .hover(|element| element.bg(theme.overlay))
            .active(|element| element.bg(theme.overlay_strong))
            .tooltip(Tooltip::text(tr!("common.dismiss_notification")))
            .child(icon("icons/x.svg", 12.0, theme.text_tertiary))
            .on_click(cx.listener(|this, _, _, cx| {
                this.hide_toast();
                cx.notify();
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | "escape") {
                    this.hide_toast();
                    cx.notify();
                    cx.stop_propagation();
                }
            }));

        div()
            .id(SharedString::from(format!("toast-layer-{generation}")))
            .absolute()
            .left_0()
            .top(sp(56.0))
            .w_full()
            .px(sp(20.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .id(SharedString::from(format!("toast-{generation}")))
                    .occlude()
                    .max_w(sp(560.0))
                    .min_w_0()
                    .px(sp(10.0))
                    .py(sp(7.0))
                    .rounded(sp(10.0))
                    .border_1()
                    .border_color(theme.border_strong)
                    .bg(theme.raised)
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .gap(sp(8.0))
                    .text_size(sp(12.5))
                    .line_height(sp(16.0))
                    .text_color(theme.text)
                    .on_hover(cx.listener(|this, hovering: &bool, _, cx| {
                        this.set_toast_hovered(*hovering, cx);
                    }))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(md::render::frame_reset(self.toast_selection.clone()))
                    .child(icon(status_icon, 14.0, status_color))
                    .child(div().flex_1().min_w_0().whitespace_normal().child(message))
                    .child(dismiss)
                    .child(self.toast_selection_input()),
            )
            // Keep the toast top-centered just beneath Padu's 48px header.
            // GPUI's animation path honors the system reduce-motion preference
            // and resolves immediately.
            .with_animation(
                SharedString::from(format!("toast-enter-{generation}")),
                Animation::new(TOAST_ANIMATION_DURATION).with_easing(ease_out_quint()),
                |element, delta| {
                    element
                        .top(sp(48.0 + 8.0 * delta))
                        .opacity(0.4 + 0.6 * delta)
                },
            )
    }
}
