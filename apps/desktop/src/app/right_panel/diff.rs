use gpui::actions;

use super::*;

actions!(
    padu_review_diff,
    [
        RefreshReviewDiff,
        ToggleReviewDiffLayout,
        ToggleReviewDiffFiles,
        ToggleReviewDiffFileCollapse,
        ToggleReviewDiffAllFiles,
        FocusReviewDiffFilter,
        ToggleReviewDiffTree
    ]
);

const REVIEW_DIFF_CONTEXT: &str = "ReviewDiff";
const REVIEW_DIFF_TREE_CONTEXT: &str = "ReviewDiffTree";

pub fn init_keys(cx: &mut App) {
    cx.bind_keys([
        crate::key_binding(
            cx,
            "secondary-r",
            RefreshReviewDiff,
            Some(REVIEW_DIFF_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-r",
            RefreshReviewDiff,
            Some(REVIEW_DIFF_TREE_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-t",
            ToggleReviewDiffLayout,
            Some(REVIEW_DIFF_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-t",
            ToggleReviewDiffLayout,
            Some(REVIEW_DIFF_TREE_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-\\",
            ToggleReviewDiffFiles,
            Some(REVIEW_DIFF_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-\\",
            ToggleReviewDiffFiles,
            Some(REVIEW_DIFF_TREE_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-c",
            ToggleReviewDiffAllFiles,
            Some(REVIEW_DIFF_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-c",
            ToggleReviewDiffAllFiles,
            Some(REVIEW_DIFF_TREE_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-k",
            ToggleReviewDiffFileCollapse,
            Some(REVIEW_DIFF_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-k",
            ToggleReviewDiffFileCollapse,
            Some(REVIEW_DIFF_TREE_CONTEXT),
        ),
        crate::key_binding(cx, "/", FocusReviewDiffFilter, Some(REVIEW_DIFF_CONTEXT)),
        crate::key_binding(
            cx,
            "/",
            FocusReviewDiffFilter,
            Some(REVIEW_DIFF_TREE_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-o",
            ToggleReviewDiffTree,
            Some(REVIEW_DIFF_CONTEXT),
        ),
        crate::key_binding(
            cx,
            "secondary-shift-o",
            ToggleReviewDiffTree,
            Some(REVIEW_DIFF_TREE_CONTEXT),
        ),
    ]);
}

fn review_refresh_shortcut() -> &'static str {
    crate::platform::primary_shortcut("⌘R", "Ctrl+R")
}

fn review_layout_shortcut() -> &'static str {
    crate::platform::primary_shortcut("⇧⌘T", "Ctrl+Shift+T")
}

fn review_files_shortcut() -> &'static str {
    crate::platform::primary_shortcut("⌘\\", "Ctrl+\\")
}

fn review_collapse_all_shortcut() -> &'static str {
    crate::platform::primary_shortcut("⇧⌘C", "Ctrl+Shift+C")
}

fn review_file_shortcut() -> &'static str {
    crate::platform::primary_shortcut("⇧⌘K", "Ctrl+Shift+K")
}

fn review_filter_shortcut() -> &'static str {
    "/"
}

fn review_tree_shortcut() -> &'static str {
    crate::platform::primary_shortcut("⇧⌘O", "Ctrl+Shift+O")
}

impl Padu {
    pub(crate) fn render_right_panel_diff(
        &mut self,
        panel_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let toolbar = self.render_right_panel_diff_toolbar(cx);
        let content = match self.right_panel_diff_snapshot.clone() {
            Some(snapshot) => {
                let tree_width = fitted_file_tree_width(
                    panel_width,
                    self.right_panel_file_tree_width.max(220.0),
                );
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .child(self.render_right_panel_unified_diff(snapshot.clone(), cx))
                    .when(self.right_panel_diff_files_visible, |content| {
                        content.child(
                            div()
                                .w(px(tree_width))
                                .min_w(px(FILE_TREE_MIN_WIDTH))
                                .h_full()
                                .flex_none()
                                .relative()
                                .border_l_1()
                                .border_color(theme.border_strong)
                                .child(self.render_right_panel_diff_tree(window, cx))
                                .child(self.render_panel_resize_handle(
                                    "right-panel-diff-tree-resize-handle",
                                    PanelResizeTarget::FileTree,
                                    cx,
                                )),
                        )
                    })
                    .into_any_element()
            }
            None if self.right_panel_diff_loading => self
                .render_right_panel_empty_message(
                    tr!("diff.loading"),
                    tr!("diff.loading_description"),
                    cx,
                )
                .into_any_element(),
            None if self.right_panel_diff_error.is_some() => self
                .render_right_panel_empty_message(
                    tr!("diff.unavailable"),
                    self.right_panel_diff_error.clone().unwrap_or_default(),
                    cx,
                )
                .into_any_element(),
            None => self
                .render_right_panel_empty_message(
                    tr!("diff.no_changes"),
                    tr!("diff.no_changes_description"),
                    cx,
                )
                .into_any_element(),
        };

        let focus = self.transcript_control_focus("right-panel-diff", cx);

        div()
            .id("right-panel-diff")
            .track_focus(&focus)
            .tab_index(0)
            .key_context(REVIEW_DIFF_CONTEXT)
            .on_action(cx.listener(|this, _: &RefreshReviewDiff, _, cx| {
                this.refresh_right_panel_diff(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleReviewDiffLayout, _, cx| {
                this.toggle_right_panel_diff_file_layout(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleReviewDiffFiles, _, cx| {
                this.toggle_right_panel_diff_files(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleReviewDiffAllFiles, _, cx| {
                this.toggle_right_panel_diff_all_files(cx);
            }))
            .on_action(
                cx.listener(|this, _: &ToggleReviewDiffFileCollapse, _, cx| {
                    this.toggle_selected_right_panel_diff_file(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &FocusReviewDiffFilter, window, cx| {
                this.focus_right_panel_diff_filter(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleReviewDiffTree, _, cx| {
                this.toggle_right_panel_diff_directories(cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    let focus = this.transcript_control_focus("right-panel-diff", cx);
                    window.focus(&focus, cx);
                }),
            )
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .child(md::render::frame_reset(
                self.right_panel_diff_selection.clone(),
            ))
            .child(toolbar)
            .child(content)
            .child(self.right_panel_diff_selection_input())
    }

    pub(crate) fn render_right_panel_diff_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let selected = self.right_panel_diff_source;
        let latest_turn = self.latest_review_turn_source();
        let source_label = self.review_diff_source_label(selected);
        let weak = cx.entity().downgrade();
        let handle = self.menu_handle("right-panel-diff-source", cx);
        let source = dropdown_menu(
            MenuChip::new("right-panel-diff-source")
                .label(source_label)
                .height(px(28.0))
                .background(theme.surface)
                .selected(handle.is_open()),
            "right-panel-diff-source-menu",
            &handle,
            MenuAlign::BelowLeft,
            move |_| {
                let mut items = Vec::new();
                let last_turn_source = latest_turn.unwrap_or_default();
                let last_turn_weak = weak.clone();
                items.push(
                    MenuItem::new(tr!("diff.source_last_turn"), move |_, cx| {
                        let _ = last_turn_weak.update(cx, |this, cx| {
                            this.set_right_panel_diff_source(last_turn_source, cx)
                        });
                    })
                    .selected(latest_turn == Some(selected))
                    .disabled(latest_turn.is_none()),
                );
                items.push(MenuItem::Separator);
                for (choice, label) in [
                    (
                        ReviewDiffSource::Uncommitted,
                        tr!("diff.source_uncommitted"),
                    ),
                    (ReviewDiffSource::Unstaged, tr!("diff.source_unstaged")),
                    (ReviewDiffSource::Staged, tr!("diff.source_staged")),
                ] {
                    let choice_weak = weak.clone();
                    items.push(
                        MenuItem::new(label, move |_, cx| {
                            let _ = choice_weak.update(cx, |this, cx| {
                                this.set_right_panel_diff_source(choice, cx)
                            });
                        })
                        .selected(choice == selected),
                    );
                }
                items.push(MenuItem::Separator);
                for (choice, label) in [
                    (ReviewDiffSource::Committed, tr!("diff.source_committed")),
                    (ReviewDiffSource::Branch, tr!("diff.source_branch")),
                ] {
                    let choice_weak = weak.clone();
                    items.push(
                        MenuItem::new(label, move |_, cx| {
                            let _ = choice_weak.update(cx, |this, cx| {
                                this.set_right_panel_diff_source(choice, cx)
                            });
                        })
                        .selected(choice == selected),
                    );
                }
                items
            },
        );

        let (additions, deletions, truncated) = self
            .right_panel_diff_snapshot
            .as_ref()
            .map_or((0, 0, false), |snapshot| {
                (snapshot.additions, snapshot.deletions, snapshot.truncated)
            });
        let expand_all = self.right_panel_diff_all_files_collapsed();
        let files_visible = self.right_panel_diff_files_visible;
        let layout = self.right_panel_diff_file_layout;
        let expand_control = self.review_diff_toolbar_button(
            "right-panel-diff-expand-all",
            if expand_all {
                "icons/chevrons-up-down.svg"
            } else {
                "icons/chevrons-down-up.svg"
            },
            if expand_all {
                tr!("diff.expand_all_files")
            } else {
                tr!("diff.collapse_all_files")
            },
            review_collapse_all_shortcut(),
            false,
            false,
            cx,
            |this, cx| this.toggle_right_panel_diff_all_files(cx),
        );
        let layout_control = self.review_diff_toolbar_button(
            "right-panel-diff-layout",
            layout.icon(),
            layout.toggle().label(),
            review_layout_shortcut(),
            false,
            false,
            cx,
            |this, cx| this.toggle_right_panel_diff_file_layout(cx),
        );
        let refresh = self.review_diff_toolbar_button(
            "right-panel-diff-refresh",
            if self.right_panel_diff_loading {
                "icons/loader-circle.svg"
            } else {
                "icons/rotate-cw.svg"
            },
            tr!("diff.refresh"),
            review_refresh_shortcut(),
            false,
            self.right_panel_diff_loading,
            cx,
            |this, cx| this.refresh_right_panel_diff(cx),
        );
        let files_control = self.review_diff_toolbar_button(
            "right-panel-diff-files-visible",
            "icons/list.svg",
            if files_visible {
                tr!("diff.hide_files")
            } else {
                tr!("diff.show_files")
            },
            review_files_shortcut(),
            !files_visible,
            false,
            cx,
            |this, cx| this.toggle_right_panel_diff_files(cx),
        );

        div()
            .h(px(44.0))
            .flex_none()
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .border_b_1()
            .border_color(theme.border)
            .child(source)
            .child(
                div()
                    .text_size(sp(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.success)
                    .child(format!("+{additions}")),
            )
            .child(
                div()
                    .text_size(sp(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.danger)
                    .child(format!("-{deletions}")),
            )
            .when(truncated, |row| {
                row.child(
                    div()
                        .text_size(sp(12.5))
                        .text_color(theme.warning)
                        .child(tr!("diff.truncated")),
                )
            })
            .child(div().flex_1())
            .when(
                self.right_panel_diff_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| !snapshot.files.is_empty()),
                |toolbar| toolbar.child(expand_control),
            )
            .when(files_visible, |toolbar| toolbar.child(layout_control))
            .child(refresh)
            .child(files_control)
            .into_any_element()
    }

    fn review_diff_toolbar_button(
        &self,
        id: &'static str,
        icon_path: &'static str,
        tooltip: String,
        shortcut: &'static str,
        selected: bool,
        spinning: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Padu, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let focus = self.transcript_control_focus(id, cx);
        let glyph = icon(icon_path, 13.0, theme.text_tertiary);
        let glyph: AnyElement = if spinning {
            motion::spin(glyph)
        } else {
            glyph.into_any_element()
        };
        let action = Rc::new(action);
        let click_action = action.clone();
        div()
            .id(id)
            .track_focus(&focus)
            .tab_index(0)
            .size(px(28.0))
            .rounded(px(7.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(selected, |button| button.bg(theme.overlay))
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .hover(|style| style.bg(theme.overlay))
            .child(glyph)
            .tooltip(Tooltip::with_shortcut(tooltip, shortcut))
            .on_click(cx.listener(move |this, _, _, cx| {
                click_action(this, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    action(this, cx);
                    cx.stop_propagation();
                }
            }))
    }

    pub(crate) fn render_right_panel_unified_diff(
        &self,
        snapshot: Arc<ReviewDiffSnapshot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if snapshot.files.is_empty() {
            return self
                .render_right_panel_empty_message(
                    tr!("diff.no_changes"),
                    tr!("diff.no_changes_description"),
                    cx,
                )
                .into_any_element();
        }
        let entity = cx.entity().downgrade();
        // With word wrap off the whole panel pans sideways as one unit: the
        // virtualized list is the sole vertical scroller, and it sits inside a
        // horizontally scrolling viewport sized to the widest row so every
        // row stays aligned.
        let wrap = self.state.code_word_wrap;
        let panning_width = DiffRowStyle::review(self.state.code_font_size, wrap)
            .panning_width(snapshot.max_content_columns);
        let rows = list(
            self.right_panel_diff_list_state.clone(),
            move |index, _window, cx| {
                entity
                    .upgrade()
                    .map(|entity| {
                        entity.update(cx, |this, cx| this.render_right_panel_diff_line(index, cx))
                    })
                    .unwrap_or_else(|| div().into_any_element())
            },
        )
        .size_full();
        div()
            .id("right-panel-unified-diff")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    let focus = this.transcript_control_focus("right-panel-diff", cx);
                    window.focus(&focus, cx);
                }),
            )
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .child(
                div()
                    .id("right-panel-unified-diff-pan")
                    .size_full()
                    .when(!wrap, |viewport| {
                        let pan = self.right_panel_diff_h_scroll_handle.clone();
                        viewport
                            .overflow_x_scroll()
                            .track_scroll(&pan)
                            // A vertical wheel keeps scrolling the list; only
                            // a horizontal gesture pans, and it stops here
                            // rather than jumping the page too.
                            .restrict_scroll_to_axis()
                            .on_scroll_wheel(move |event, window, cx| {
                                contain_horizontal_scroll(&pan, event, window, cx)
                            })
                    })
                    .child(
                        div()
                            .h_full()
                            .when(!wrap, |content| content.min_w(px(panning_width)))
                            .child(rows),
                    ),
            )
            .child(scrollbar::vertical(
                &self.right_panel_diff_list_state,
                &self.right_panel_diff_scrollbar,
            ))
            .when(!wrap, |pane| {
                pane.child(scrollbar::horizontal(
                    &self.right_panel_diff_h_scroll_handle,
                    &self.right_panel_diff_h_scrollbar,
                ))
            })
            .into_any_element()
    }

    pub(crate) fn render_right_panel_diff_line(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(snapshot) = self.right_panel_diff_snapshot.as_ref() else {
            return div().into_any_element();
        };
        let line_index = self
            .right_panel_diff_visible_lines
            .get(index)
            .copied()
            .unwrap_or(index);
        let Some(line) = snapshot.lines.get(line_index) else {
            return div().into_any_element();
        };
        let Some(file) = snapshot.files.get(line.file_index) else {
            return div().into_any_element();
        };
        let theme = Theme::current(cx);
        let style = DiffRowStyle::review(self.state.code_font_size, self.state.code_word_wrap);
        // Chrome rows keep their gutters flush with the code rows'.
        let gutter_width = style.gutter_width();

        match &line.kind {
            crate::review_diff::LineKind::FileHeader => {
                self.render_right_panel_diff_file_header(line.file_index, file, cx)
            }
            crate::review_diff::LineKind::Gap(gap) => {
                let expandable = gap.is_expandable();
                let chunked = gap.count() > crate::review_diff::DEFAULT_EXPANSION_LINE_COUNT as u32;
                let directions = review_diff_gap_directions(gap.position, chunked);
                let two_directions = directions.len() > 1;
                let gutter = div()
                    .w(px(gutter_width))
                    .h_full()
                    .flex_none()
                    .flex()
                    .when(two_directions, |gutter| gutter.flex_col())
                    .border_r_1()
                    .border_color(theme.border)
                    .bg(theme.overlay)
                    .when(expandable, |mut gutter| {
                        for (button_index, direction) in directions.iter().copied().enumerate() {
                            gutter = gutter.child(self.render_right_panel_diff_gap_action(
                                index,
                                gap.id,
                                direction,
                                review_diff_gap_icon_path(direction),
                                review_diff_gap_tooltip(direction),
                                two_directions,
                                two_directions && button_index == 0,
                                cx,
                            ));
                        }
                        gutter
                    });
                let label_focus = self
                    .transcript_control_focus(format!("right-panel-diff-gap-{}-label", gap.id), cx);
                let label = div()
                    .id(SharedString::from(format!(
                        "right-panel-diff-gap-{}-label",
                        gap.id
                    )))
                    .track_focus(&label_focus)
                    .h_full()
                    .min_w_0()
                    .flex_1()
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .bg(theme.overlay)
                    .child(tr!("diff.unmodified_lines", count = gap.count()))
                    .when(expandable, |label| {
                        label
                            .tab_index(0)
                            .cursor_pointer()
                            .focus_visible(|style| style.border_1().border_color(theme.accent))
                            .hover(|style| {
                                style
                                    .bg(theme.overlay_strong)
                                    .text_color(theme.text_secondary)
                            })
                            .active(|style| style.bg(theme.overlay))
                            .tooltip(Tooltip::text(tr!("diff.expand_context")))
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                                let direction = if event.modifiers().shift {
                                    crate::review_diff::ExpansionDirection::All
                                } else {
                                    crate::review_diff::ExpansionDirection::Both
                                };
                                this.expand_right_panel_diff_gap(index, direction, cx);
                                cx.stop_propagation();
                            }))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    let direction = if event.keystroke.modifiers.shift {
                                        crate::review_diff::ExpansionDirection::All
                                    } else {
                                        crate::review_diff::ExpansionDirection::Both
                                    };
                                    this.expand_right_panel_diff_gap(index, direction, cx);
                                    cx.stop_propagation();
                                }
                            }))
                    });
                div()
                    .h(px(32.0))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .text_color(theme.text_tertiary)
                    .child(gutter)
                    .child(label)
                    .into_any_element()
            }
            crate::review_diff::LineKind::HunkHeader => div()
                .min_h(px(24.0))
                .w_full()
                .min_w_0()
                .flex()
                .items_stretch()
                .font_family(md::render::MONO_FAMILY)
                .text_size(px(12.5))
                .line_height(px(16.0))
                .text_color(theme.text_tertiary)
                .child(
                    div()
                        .w(px(gutter_width))
                        .min_h(px(24.0))
                        .self_stretch()
                        .flex_none()
                        .border_r_1()
                        .border_color(theme.border)
                        .bg(theme.overlay),
                )
                .child(
                    div()
                        .min_h(px(24.0))
                        .min_w_0()
                        .flex_1()
                        .px(px(12.0))
                        .py(px(4.0))
                        .flex()
                        .items_start()
                        .overflow_hidden()
                        .when(style.wrap, |label| label.whitespace_normal())
                        .when(!style.wrap, |label| label.whitespace_nowrap())
                        .bg(theme.overlay)
                        .child(line.content.clone()),
                )
                .into_any_element(),
            crate::review_diff::LineKind::Meta => div()
                .min_h(px(24.0))
                .w_full()
                .min_w_0()
                .flex()
                .items_stretch()
                .font_family(md::render::MONO_FAMILY)
                .text_size(px(12.5))
                .line_height(px(16.0))
                .text_color(theme.text_tertiary)
                .child(
                    div()
                        .w(px(gutter_width))
                        .min_h(px(24.0))
                        .self_stretch()
                        .flex_none(),
                )
                .child(
                    div()
                        .min_h(px(24.0))
                        .min_w_0()
                        .flex_1()
                        .py(px(4.0))
                        .overflow_hidden()
                        .when(style.wrap, |label| label.whitespace_normal())
                        .when(!style.wrap, |label| label.whitespace_nowrap())
                        .pr(px(10.0))
                        .child(line.content.clone()),
                )
                .into_any_element(),
            crate::review_diff::LineKind::Context
            | crate::review_diff::LineKind::Addition
            | crate::review_diff::LineKind::Deletion => render_diff_code_row(
                line,
                line_index,
                "review-diff",
                &self.right_panel_diff_selection,
                style,
                &theme,
            ),
        }
    }

    fn render_right_panel_diff_file_header(
        &self,
        file_index: usize,
        file: &crate::review_diff::File,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        let collapsed = self.right_panel_diff_collapsed_files.contains(&file_index);
        let collapsible = file.diff_line.is_some_and(|start| {
            self.right_panel_diff_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.lines.get(start + 1))
                .is_some_and(|line| line.file_index == file_index)
        });
        let header_id = SharedString::from(format!("review-diff-file-{file_index}"));
        let focus = self.transcript_control_focus(header_id.clone(), cx);
        let collapse_tooltip = if collapsed {
            tr!("diff.expand_file")
        } else {
            tr!("diff.collapse_file")
        };
        div()
            .id(header_id)
            .track_focus(&focus)
            .tab_index(0)
            .w_full()
            .min_w_0()
            .h(px(36.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .hover(|style| style.bg(theme.overlay))
            .tooltip(Tooltip::with_shortcut(
                collapse_tooltip.clone(),
                review_file_shortcut(),
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_right_panel_diff_file(file_index, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.toggle_right_panel_diff_file(file_index, cx);
                    cx.stop_propagation();
                }
            }))
            .child(file_icon(file_icon_for_path(&file.path), 14.0))
            .child(
                div()
                    .id(SharedString::from(format!(
                        "review-diff-file-path-{file_index}"
                    )))
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_secondary)
                    .tooltip(Tooltip::text(file.path.clone()))
                    .child(file.path.clone()),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.success)
                    .child(format!("+{}", file.additions)),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .child(format!("-{}", file.deletions)),
            )
            .when(collapsible, |header| {
                let button_id =
                    SharedString::from(format!("review-diff-file-collapse-{file_index}"));
                let button_focus = self.transcript_control_focus(button_id.clone(), cx);
                header.child(
                    div()
                        .id(button_id)
                        .track_focus(&button_focus)
                        .tab_index(0)
                        .size(px(22.0))
                        .rounded(px(6.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .focus_visible(|style| style.border_1().border_color(theme.accent))
                        .hover(|style| style.bg(theme.overlay_strong))
                        .tooltip(Tooltip::with_shortcut(
                            collapse_tooltip,
                            review_file_shortcut(),
                        ))
                        .child(icon(
                            if collapsed {
                                "icons/chevron-right.svg"
                            } else {
                                "icons/chevron-down.svg"
                            },
                            12.0,
                            theme.text_tertiary,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_right_panel_diff_file(file_index, cx);
                            cx.stop_propagation();
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                this.toggle_right_panel_diff_file(file_index, cx);
                                cx.stop_propagation();
                            }
                        })),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_right_panel_diff_gap_action(
        &self,
        line_index: usize,
        gap_id: u64,
        direction: crate::review_diff::ExpansionDirection,
        icon_path: &'static str,
        tooltip: String,
        compact_half: bool,
        border_bottom: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let direction_name = match direction {
            crate::review_diff::ExpansionDirection::Start => "start",
            crate::review_diff::ExpansionDirection::End => "end",
            crate::review_diff::ExpansionDirection::Both => "both",
            crate::review_diff::ExpansionDirection::All => "all",
        };
        let focus = self.transcript_control_focus(
            format!("right-panel-diff-gap-{gap_id}-button-{direction_name}"),
            cx,
        );
        div()
            .id(SharedString::from(format!(
                "right-panel-diff-gap-{gap_id}-button-{direction_name}"
            )))
            .track_focus(&focus)
            .tab_index(0)
            .w_full()
            .h_full()
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(compact_half, |button| button.h(px(16.0)).flex_none())
            .when(border_bottom, |button| {
                button.border_b_1().border_color(theme.border)
            })
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .hover(|style| style.bg(theme.overlay_strong))
            .active(|style| style.bg(theme.overlay))
            .tooltip(Tooltip::text(tooltip))
            .child(icon(icon_path, 11.0, theme.text_tertiary))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                let direction = if event.modifiers().shift {
                    crate::review_diff::ExpansionDirection::All
                } else {
                    direction
                };
                this.expand_right_panel_diff_gap(line_index, direction, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    let direction = if event.keystroke.modifiers.shift {
                        crate::review_diff::ExpansionDirection::All
                    } else {
                        direction
                    };
                    this.expand_right_panel_diff_gap(line_index, direction, cx);
                    cx.stop_propagation();
                }
            }))
    }

    pub(crate) fn expand_right_panel_diff_gap(
        &mut self,
        list_index: usize,
        direction: crate::review_diff::ExpansionDirection,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot_index) = self.right_panel_diff_visible_lines.get(list_index).copied()
        else {
            return;
        };
        let expansion = self
            .right_panel_diff_snapshot
            .as_mut()
            .and_then(|snapshot| Arc::make_mut(snapshot).expand_gap(snapshot_index, direction));
        let Some(expansion) = expansion else {
            return;
        };
        self.right_panel_diff_list_state
            .splice(list_index..list_index + 1, expansion.replacement_count);
        self.rebuild_right_panel_diff_visible_lines();
        cx.notify();
    }

    /// One listener set covers every selectable code line registered while
    /// the virtualized Review list paints this frame.
    pub(crate) fn right_panel_diff_selection_input(&self) -> impl IntoElement {
        let selection = self.right_panel_diff_selection.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| md::render::install_selection_input(window, &selection),
        )
        .absolute()
        .w(px(0.0))
        .h(px(0.0))
    }

    pub(crate) fn render_right_panel_diff_tree(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = Theme::current(cx);
        let focus = self.transcript_control_focus("right-panel-diff-tree", cx);
        let tree_focused = focus.is_focused(window);
        let entity = cx.entity().downgrade();
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(44.0))
                    .flex_none()
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        TextField::new(
                            "right-panel-diff-filter",
                            self.right_panel_diff_filter.clone(),
                        )
                        .icon("icons/search.svg", 13.0)
                        .suffix(kbd_badge(review_filter_shortcut(), &theme))
                        .w_full()
                        .min_w_0()
                        .flex_1()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                let focus = this.right_panel_diff_filter.read(cx).focus();
                                window.focus(&focus, cx);
                                cx.stop_propagation();
                            }),
                        ),
                    )
                    .when(
                        self.right_panel_diff_file_layout == DiffFileLayout::Tree,
                        |header| {
                            let expand_tree = self.right_panel_diff_tree_needs_expand();
                            header.child(self.review_diff_toolbar_button(
                                "right-panel-diff-expand-tree",
                                if expand_tree {
                                    "icons/chevrons-up-down.svg"
                                } else {
                                    "icons/chevrons-down-up.svg"
                                },
                                if expand_tree {
                                    tr!("diff.expand_tree")
                                } else {
                                    tr!("diff.collapse_tree")
                                },
                                review_tree_shortcut(),
                                false,
                                false,
                                cx,
                                |this, cx| this.toggle_right_panel_diff_directories(cx),
                            ))
                        },
                    ),
            )
            .child(
                div()
                    .id("right-panel-diff-tree")
                    .track_focus(&focus)
                    .tab_index(0)
                    .key_context(REVIEW_DIFF_TREE_CONTEXT)
                    .on_action(cx.listener(|this, _: &RefreshReviewDiff, _, cx| {
                        this.refresh_right_panel_diff(cx);
                    }))
                    .on_action(cx.listener(|this, _: &ToggleReviewDiffLayout, _, cx| {
                        this.toggle_right_panel_diff_file_layout(cx);
                    }))
                    .on_action(cx.listener(|this, _: &ToggleReviewDiffFiles, _, cx| {
                        this.toggle_right_panel_diff_files(cx);
                    }))
                    .on_action(cx.listener(|this, _: &ToggleReviewDiffAllFiles, _, cx| {
                        this.toggle_right_panel_diff_all_files(cx);
                    }))
                    .on_action(
                        cx.listener(|this, _: &ToggleReviewDiffFileCollapse, _, cx| {
                            this.toggle_selected_right_panel_diff_file(cx);
                        }),
                    )
                    .on_action(cx.listener(|this, _: &FocusReviewDiffFilter, window, cx| {
                        this.focus_right_panel_diff_filter(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &ToggleReviewDiffTree, _, cx| {
                        this.toggle_right_panel_diff_directories(cx);
                    }))
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .focus_visible(|style| style.border_1().border_color(theme.accent))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        this.right_panel_diff_tree_key_down(event, window, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            let focus = this.transcript_control_focus("right-panel-diff-tree", cx);
                            window.focus(&focus, cx);
                        }),
                    )
                    .child(
                        list(
                            self.right_panel_diff_tree_list_state.clone(),
                            move |index, _window, cx| {
                                entity
                                    .upgrade()
                                    .map(|entity| {
                                        entity.update(cx, |this, cx| {
                                            this.render_right_panel_diff_tree_row(
                                                index,
                                                tree_focused,
                                                cx,
                                            )
                                        })
                                    })
                                    .unwrap_or_else(|| div().into_any_element())
                            },
                        )
                        .size_full()
                        .py(px(4.0)),
                    )
                    .child(scrollbar::vertical(
                        &self.right_panel_diff_tree_list_state,
                        &self.right_panel_diff_tree_scrollbar,
                    )),
            )
    }

    pub(crate) fn render_right_panel_diff_tree_row(
        &self,
        index: usize,
        tree_focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.right_panel_diff_tree_rows.borrow().get(index).cloned() else {
            return div().h(px(30.0)).into_any_element();
        };
        let theme = Theme::current(cx);
        let cursor = tree_focused && self.right_panel_diff_tree_cursor == Some(index);
        match row {
            ReviewDiffTreeRow::Directory {
                path,
                name,
                depth,
                expanded,
            } => div()
                .w_full()
                .h(px(30.0))
                .min_h(px(30.0))
                .flex_none()
                .px(px(6.0))
                .flex()
                .items_center()
                .child(
                    div()
                        .id(SharedString::from(format!("review-diff-directory-{path}")))
                        .h(px(26.0))
                        .flex_1()
                        .min_w_0()
                        .pl(px(7.0 + depth as f32 * 14.0))
                        .pr(px(7.0))
                        .rounded(px(5.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .when(cursor, |row| row.bg(theme.overlay_strong))
                        .when(!cursor, |row| row.hover(|row| row.bg(theme.overlay)))
                        .child(icon(
                            if expanded {
                                "icons/chevron-down.svg"
                            } else {
                                "icons/chevron-right.svg"
                            },
                            10.0,
                            theme.text_ghost,
                        ))
                        .child(icon("icons/folder.svg", 13.0, theme.text_tertiary))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(sp(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(name),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let focus = this.transcript_control_focus("right-panel-diff-tree", cx);
                            focus.focus(window, cx);
                            this.right_panel_diff_tree_cursor = Some(index);
                            this.toggle_right_panel_diff_directory(path.clone(), cx);
                        })),
                )
                .into_any_element(),
            ReviewDiffTreeRow::File { file_index, depth } => {
                let Some(snapshot) = self.right_panel_diff_snapshot.as_ref() else {
                    return div().h(px(30.0)).into_any_element();
                };
                let Some(file) = snapshot.files.get(file_index) else {
                    return div().h(px(30.0)).into_any_element();
                };
                let path = file.path.clone();
                let name = if self.right_panel_diff_file_layout == DiffFileLayout::Flat {
                    path.clone()
                } else {
                    path.rsplit('/').next().unwrap_or(&path).to_owned()
                };
                let selected = self.right_panel_diff_selected_file == Some(file_index);
                let (status, status_color) = match file.status {
                    crate::review_diff::FileStatus::Added => ("A", theme.success),
                    crate::review_diff::FileStatus::Deleted => ("D", theme.danger),
                    crate::review_diff::FileStatus::Binary => ("B", theme.warning),
                    crate::review_diff::FileStatus::Modified => ("M", theme.warning),
                };
                div()
                    .w_full()
                    .h(px(30.0))
                    .min_h(px(30.0))
                    .flex_none()
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(SharedString::from(format!("review-diff-tree-file-{path}")))
                            .h(px(26.0))
                            .flex_1()
                            .min_w_0()
                            .pl(px(
                                if self.right_panel_diff_file_layout == DiffFileLayout::Flat {
                                    7.0
                                } else {
                                    23.0 + depth as f32 * 14.0
                                },
                            ))
                            .pr(px(7.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .when(selected && cursor, |row| row.bg(theme.overlay_strong))
                            .when(selected ^ cursor, |row| row.bg(theme.overlay))
                            .when(!selected && !cursor, |row| {
                                row.hover(|row| row.bg(theme.overlay))
                            })
                            .child(file_icon(file_icon_for_path(&path), 13.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "review-diff-tree-file-path-{file_index}"
                                    )))
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(sp(12.5))
                                    .text_color(if selected {
                                        theme.text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .tooltip(Tooltip::text(path.clone()))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .flex_none()
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(status_color.opacity(0.65))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(sp(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(status_color)
                                    .child(status),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let focus =
                                    this.transcript_control_focus("right-panel-diff-tree", cx);
                                focus.focus(window, cx);
                                this.right_panel_diff_tree_cursor = Some(index);
                                this.select_right_panel_diff_file(file_index, cx);
                            })),
                    )
                    .into_any_element()
            }
        }
    }

    pub(crate) fn latest_review_turn_source(&self) -> Option<ReviewDiffSource> {
        let session = self.selected_session()?;
        session
            .turns
            .iter()
            .rev()
            .find(|turn| {
                turn.turn_count > 0
                    && turn
                        .checkpoint
                        .as_ref()
                        .is_some_and(|checkpoint| checkpoint.status == CheckpointStatus::Ready)
            })
            .map(|turn| ReviewDiffSource::LastTurn {
                session_id: session.id,
                turn_id: turn.id,
                turn_count: turn.turn_count,
            })
    }

    pub(crate) fn review_diff_source_label(&self, source: ReviewDiffSource) -> String {
        match source {
            ReviewDiffSource::LastTurn { .. }
                if self.latest_review_turn_source() == Some(source) =>
            {
                tr!("diff.source_last_turn")
            }
            ReviewDiffSource::LastTurn { turn_count, .. } => {
                tr!("diff.source_turn", turn = turn_count)
            }
            ReviewDiffSource::Uncommitted => tr!("diff.source_uncommitted"),
            ReviewDiffSource::Unstaged => tr!("diff.source_unstaged"),
            ReviewDiffSource::Staged => tr!("diff.source_staged"),
            ReviewDiffSource::Committed => tr!("diff.source_committed"),
            ReviewDiffSource::Branch => tr!("diff.source_branch"),
        }
    }

    pub(crate) fn set_right_panel_diff_source(
        &mut self,
        source: ReviewDiffSource,
        cx: &mut Context<Self>,
    ) {
        if self.right_panel_diff_source != source {
            self.right_panel_diff_selection.clear();
            self.right_panel_diff_source = source;
            self.right_panel_diff_snapshot = None;
            self.right_panel_diff_error = None;
            self.right_panel_diff_selected_file = None;
            self.right_panel_diff_expanded_paths.clear();
            self.right_panel_diff_collapsed_files.clear();
            self.right_panel_diff_visible_lines.clear();
            self.right_panel_diff_tree_cursor = None;
            self.right_panel_diff_tree_rows.borrow_mut().clear();
            self.right_panel_diff_tree_list_state.reset(0);
            self.right_panel_diff_list_state.reset(0);
        }
        self.open_right_panel_surface(RightPanelSurface::Diff, cx);
    }

    /// Captures one stable Git range and turns it into render-ready rows. Git,
    /// patch parsing, and syntax tokenization all stay off the UI thread; the
    /// generation check prevents an old source or session from landing late.
    pub(crate) fn refresh_right_panel_diff(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.state.selected_session else {
            self.right_panel_diff_selection.clear();
            self.right_panel_diff_snapshot = None;
            self.right_panel_diff_loading = false;
            self.right_panel_diff_error = Some(tr!("diff.unavailable"));
            return;
        };
        let Some(project_path) = self
            .selected_workspace_path()
            .map(std::path::Path::to_path_buf)
        else {
            self.right_panel_diff_selection.clear();
            self.right_panel_diff_snapshot = None;
            self.right_panel_diff_loading = false;
            self.right_panel_diff_error = Some(tr!("diff.unavailable"));
            return;
        };

        self.right_panel_diff_generation = self.right_panel_diff_generation.wrapping_add(1);
        let generation = self.right_panel_diff_generation;
        let source = self.right_panel_diff_source;
        let had_snapshot = self.right_panel_diff_snapshot.is_some();
        let previous_directories = self
            .right_panel_diff_snapshot
            .as_ref()
            .map_or_else(HashSet::new, |snapshot| {
                review_diff_directory_paths(&snapshot.files)
            });
        let selected_path = self.right_panel_diff_selected_file.and_then(|index| {
            self.right_panel_diff_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.files.get(index))
                .map(|file| file.path.clone())
        });
        let collapsed_paths = self
            .right_panel_diff_collapsed_files
            .iter()
            .filter_map(|index| {
                self.right_panel_diff_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.files.get(*index))
                    .map(|file| file.path.clone())
            })
            .collect::<HashSet<_>>();
        self.right_panel_diff_loading = true;
        self.right_panel_diff_error = None;
        cx.notify();

        let workspace = padu_client::WorkspaceClient::new(self.daemon.client());
        cx.spawn(async move |padu, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let project_path = project_path.clone();
                    async move {
                        match workspace.request(
                            padu_client::WorkspaceOperation::CollectReviewDiff {
                                cwd: project_path,
                                source: crate::review_diff::wire_source(source),
                            },
                        )? {
                            padu_client::WorkspaceResult::ReviewDiff { data } => {
                                Ok(crate::review_diff::parse_collected(
                                    source,
                                    &data.numstat,
                                    &data.patch,
                                    data.complete_context,
                                ))
                            }
                            _ => anyhow::bail!("the daemon returned an invalid diff response"),
                        }
                    }
                })
                .await;
            padu.update(cx, |padu, cx| {
                let still_current = padu.state.selected_session == Some(session_id)
                    && padu.right_panel_diff_generation == generation
                    && padu.right_panel_diff_source == source
                    && padu
                        .selected_workspace_path()
                        .is_some_and(|path| path == project_path);
                if !still_current {
                    return;
                }

                padu.right_panel_diff_loading = false;
                match result {
                    Ok(snapshot) => {
                        padu.right_panel_diff_selection.clear();
                        let directories = review_diff_directory_paths(&snapshot.files);
                        if had_snapshot {
                            padu.right_panel_diff_expanded_paths
                                .retain(|path| directories.contains(path));
                            padu.right_panel_diff_expanded_paths
                                .extend(directories.difference(&previous_directories).cloned());
                        } else {
                            padu.right_panel_diff_expanded_paths = directories;
                        }
                        padu.right_panel_diff_selected_file = selected_path
                            .as_deref()
                            .and_then(|path| {
                                snapshot.files.iter().position(|file| file.path == path)
                            })
                            .or_else(|| (!snapshot.files.is_empty()).then_some(0));
                        padu.right_panel_diff_collapsed_files = snapshot
                            .files
                            .iter()
                            .enumerate()
                            .filter(|(_, file)| collapsed_paths.contains(&file.path))
                            .map(|(index, _)| index)
                            .collect();
                        padu.right_panel_diff_snapshot = Some(Arc::new(snapshot));
                        padu.right_panel_diff_error = None;
                        padu.sync_right_panel_diff_visible_lines(true);
                        padu.sync_right_panel_diff_tree_rows(cx);
                    }
                    Err(error) => {
                        let message = error.to_string();
                        if padu.right_panel_diff_snapshot.is_some() {
                            padu.show_toast(tr!("diff.refresh_failed", error = message));
                        } else {
                            padu.right_panel_diff_error = Some(message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn sync_right_panel_diff_tree_rows(&mut self, cx: &mut Context<Self>) {
        let filter = self.right_panel_diff_filter.read(cx).content().to_owned();
        let previous_cursor_row = self
            .right_panel_diff_tree_cursor
            .and_then(|index| self.right_panel_diff_tree_rows.borrow().get(index).cloned());
        let rows = self
            .right_panel_diff_snapshot
            .as_ref()
            .map_or_else(Vec::new, |snapshot| {
                match self.right_panel_diff_file_layout {
                    DiffFileLayout::Tree => review_diff_tree_rows(
                        &snapshot.files,
                        &self.right_panel_diff_expanded_paths,
                        &filter,
                    ),
                    DiffFileLayout::Flat => review_diff_flat_rows(&snapshot.files, &filter),
                }
            });
        let cursor = previous_cursor_row
            .as_ref()
            .and_then(|previous| {
                rows.iter().position(|row| match (previous, row) {
                    (
                        ReviewDiffTreeRow::Directory { path: left, .. },
                        ReviewDiffTreeRow::Directory { path: right, .. },
                    ) => left == right,
                    (
                        ReviewDiffTreeRow::File {
                            file_index: left, ..
                        },
                        ReviewDiffTreeRow::File {
                            file_index: right, ..
                        },
                    ) => left == right,
                    _ => false,
                })
            })
            .or_else(|| {
                self.right_panel_diff_selected_file.and_then(|selected| {
                    rows.iter().position(|row| {
                        matches!(
                            row,
                            ReviewDiffTreeRow::File { file_index, .. }
                                if *file_index == selected
                        )
                    })
                })
            })
            .or_else(|| (!rows.is_empty()).then_some(0));
        let row_count = rows.len();
        *self.right_panel_diff_tree_rows.borrow_mut() = rows;
        self.right_panel_diff_tree_cursor = cursor;
        self.right_panel_diff_tree_list_state
            .reset_with_uniform_height(row_count, px(30.0));
    }

    pub(crate) fn set_right_panel_diff_file_layout(
        &mut self,
        layout: DiffFileLayout,
        cx: &mut Context<Self>,
    ) {
        if self.right_panel_diff_file_layout != layout {
            self.right_panel_diff_file_layout = layout;
            self.sync_right_panel_diff_tree_rows(cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_right_panel_diff_file_layout(&mut self, cx: &mut Context<Self>) {
        self.set_right_panel_diff_file_layout(self.right_panel_diff_file_layout.toggle(), cx);
    }

    pub(crate) fn toggle_right_panel_diff_files(&mut self, cx: &mut Context<Self>) {
        self.right_panel_diff_files_visible = !self.right_panel_diff_files_visible;
        cx.notify();
    }

    fn rebuild_right_panel_diff_visible_lines(&mut self) {
        self.right_panel_diff_visible_lines =
            self.right_panel_diff_snapshot
                .as_ref()
                .map_or_else(Vec::new, |snapshot| {
                    review_diff_visible_line_indices(
                        &snapshot.lines,
                        &self.right_panel_diff_collapsed_files,
                    )
                });
    }

    pub(crate) fn sync_right_panel_diff_visible_lines(&mut self, reset: bool) {
        let next = self
            .right_panel_diff_snapshot
            .as_ref()
            .map_or_else(Vec::new, |snapshot| {
                review_diff_visible_line_indices(
                    &snapshot.lines,
                    &self.right_panel_diff_collapsed_files,
                )
            });
        if reset {
            self.right_panel_diff_list_state.reset(next.len());
        } else if let Some((range, count)) =
            review_diff_list_splice(&self.right_panel_diff_visible_lines, &next)
        {
            self.right_panel_diff_list_state.splice(range, count);
        }
        self.right_panel_diff_visible_lines = next;
    }

    fn right_panel_diff_all_files_collapsed(&self) -> bool {
        let Some(snapshot) = self.right_panel_diff_snapshot.as_ref() else {
            return true;
        };
        let mut any = false;
        for file_index in review_diff_collapsible_files(snapshot) {
            any = true;
            if !self.right_panel_diff_collapsed_files.contains(&file_index) {
                return false;
            }
        }
        any
    }

    pub(crate) fn toggle_right_panel_diff_all_files(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.right_panel_diff_snapshot.clone() else {
            return;
        };
        let collapsible = review_diff_collapsible_files(&snapshot).collect::<Vec<_>>();
        if collapsible.is_empty() {
            return;
        }
        if collapsible
            .iter()
            .all(|index| self.right_panel_diff_collapsed_files.contains(index))
        {
            self.right_panel_diff_collapsed_files.clear();
        } else {
            self.right_panel_diff_collapsed_files.extend(collapsible);
        }
        self.sync_right_panel_diff_visible_lines(false);
        cx.notify();
    }

    pub(crate) fn toggle_right_panel_diff_file(
        &mut self,
        file_index: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.right_panel_diff_collapsed_files.remove(&file_index) {
            self.right_panel_diff_collapsed_files.insert(file_index);
        }
        self.right_panel_diff_selected_file = Some(file_index);
        self.sync_right_panel_diff_visible_lines(false);
        cx.notify();
    }

    pub(crate) fn toggle_selected_right_panel_diff_file(&mut self, cx: &mut Context<Self>) {
        if let Some(file_index) = self.right_panel_diff_selected_file {
            self.toggle_right_panel_diff_file(file_index, cx);
        }
    }

    pub(crate) fn focus_right_panel_diff_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.right_panel_diff_files_visible {
            self.right_panel_diff_files_visible = true;
            cx.notify();
        }
        let focus = self.right_panel_diff_filter.read(cx).focus();
        window.focus(&focus, cx);
    }

    fn right_panel_diff_tree_needs_expand(&self) -> bool {
        let Some(snapshot) = self.right_panel_diff_snapshot.as_ref() else {
            return false;
        };
        if self.right_panel_diff_file_layout != DiffFileLayout::Tree {
            return false;
        }
        let directories = review_diff_directory_paths(&snapshot.files);
        !directories.is_empty() && !directories.is_subset(&self.right_panel_diff_expanded_paths)
    }

    pub(crate) fn toggle_right_panel_diff_directories(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.right_panel_diff_snapshot.as_ref() else {
            return;
        };
        if self.right_panel_diff_file_layout != DiffFileLayout::Tree {
            return;
        }
        let directories = review_diff_directory_paths(&snapshot.files);
        if directories.is_subset(&self.right_panel_diff_expanded_paths) {
            self.right_panel_diff_expanded_paths.clear();
        } else {
            self.right_panel_diff_expanded_paths = directories;
        }
        self.sync_right_panel_diff_tree_rows(cx);
        cx.notify();
    }

    pub(crate) fn toggle_right_panel_diff_directory(
        &mut self,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if !self.right_panel_diff_expanded_paths.remove(&path) {
            self.right_panel_diff_expanded_paths.insert(path);
        }
        self.sync_right_panel_diff_tree_rows(cx);
        cx.notify();
    }

    pub(crate) fn select_right_panel_diff_file(
        &mut self,
        file_index: usize,
        cx: &mut Context<Self>,
    ) {
        self.right_panel_diff_selected_file = Some(file_index);
        if self.right_panel_diff_collapsed_files.remove(&file_index) {
            self.sync_right_panel_diff_visible_lines(false);
        }
        if let Some(line) = self
            .right_panel_diff_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.files.get(file_index))
            .and_then(|file| file.diff_line)
        {
            // `scroll_to_reveal_item` bottom-aligns targets below the viewport,
            // which can reveal only the file header and leave its diff body
            // off-screen. A tree selection is an explicit jump, so top-anchor
            // the header and expose the content immediately below it.
            let item_ix = self
                .right_panel_diff_visible_lines
                .iter()
                .position(|visible| *visible == line)
                .unwrap_or(line);
            self.right_panel_diff_list_state
                .scroll_to(gpui::ListOffset {
                    item_ix,
                    offset_in_item: px(0.0),
                });
        }
        cx.notify();
    }

    pub(crate) fn right_panel_diff_tree_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let rows = self.right_panel_diff_tree_rows.borrow().clone();
        if rows.is_empty() {
            return;
        }
        let current = self
            .right_panel_diff_tree_cursor
            .filter(|index| *index < rows.len())
            .unwrap_or(0);
        let key = event.keystroke.key.as_str();
        let target = match key {
            "up" => Some(current.saturating_sub(1)),
            "down" => Some((current + 1).min(rows.len() - 1)),
            "home" => Some(0),
            "end" => Some(rows.len() - 1),
            "left" => match &rows[current] {
                ReviewDiffTreeRow::Directory {
                    path,
                    expanded: true,
                    ..
                } => {
                    self.toggle_right_panel_diff_directory(path.clone(), cx);
                    None
                }
                ReviewDiffTreeRow::Directory { depth, .. }
                | ReviewDiffTreeRow::File { depth, .. } => {
                    rows[..current].iter().rposition(|row| {
                        matches!(
                            row,
                            ReviewDiffTreeRow::Directory {
                                depth: parent_depth,
                                ..
                            } if *parent_depth < *depth
                        )
                    })
                }
            },
            "right" => match &rows[current] {
                ReviewDiffTreeRow::Directory {
                    path,
                    expanded: false,
                    ..
                } => {
                    self.toggle_right_panel_diff_directory(path.clone(), cx);
                    None
                }
                ReviewDiffTreeRow::Directory { depth, .. }
                    if rows.get(current + 1).is_some_and(|row| match row {
                        ReviewDiffTreeRow::Directory {
                            depth: child_depth, ..
                        }
                        | ReviewDiffTreeRow::File {
                            depth: child_depth, ..
                        } => child_depth > depth,
                    }) =>
                {
                    Some(current + 1)
                }
                _ => None,
            },
            "enter" | "space" => {
                match &rows[current] {
                    ReviewDiffTreeRow::Directory { path, .. } => {
                        self.toggle_right_panel_diff_directory(path.clone(), cx)
                    }
                    ReviewDiffTreeRow::File { file_index, .. } => {
                        self.select_right_panel_diff_file(*file_index, cx)
                    }
                }
                None
            }
            _ => return,
        };
        if let Some(target) = target {
            self.right_panel_diff_tree_cursor = Some(target);
            self.right_panel_diff_tree_list_state
                .scroll_to_reveal_item(target);
            cx.notify();
        }
        cx.stop_propagation();
    }
}
