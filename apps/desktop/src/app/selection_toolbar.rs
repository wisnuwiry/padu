//! Floating actions over a selected assistant reply, and the composer's
//! user-adjustable growth cap.
//!
//! The toolbar is derived entirely from the transcript's selection state and
//! the geometry the markdown frame registered last paint: no per-frame I/O, no
//! duplicated selection bookkeeping. Deferred drawing puts it above the
//! virtualized list, and `occlude` plus a stopped mouse-down keep the global
//! selection listener from clearing the selection when a button is pressed.

use gpui::{Anchor, Pixels, Point, anchored, deferred, point};

use super::*;
use crate::ui::Button;

/// Tallest the composer grows before its text scrolls; the user can drag the
/// card's top edge (or use the keyboard) to change this cap. Authored pixels,
/// scaled through `sp` like the rest of the chrome.
pub(super) const COMPOSER_DEFAULT_MAX_HEIGHT: f32 = 300.0;
pub(super) const COMPOSER_MIN_HEIGHT: f32 = 96.0;
pub(super) const COMPOSER_MAX_HEIGHT_LIMIT: f32 = 600.0;
/// Two line breaks — pressing return twice — between blocks of the draft.
const TWO_BLANK_LINES: &str = "\n\n";

/// A Markdown block quote of `selected`, prefixed line by line so a multi-line
/// drag stays inside one quote instead of quoting only its first line.
pub(super) fn quote_text(selected: &str) -> String {
    let selected = selected.trim_matches(['\r', '\n']);
    selected
        .lines()
        .map(|line| {
            if line.is_empty() {
                ">".to_owned()
            } else {
                format!("> {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Append a quoted selection to a composer draft: one blank line before it
/// when the draft already has content, and two line breaks after it so the
/// caret lands on a fresh line. Trailing whitespace is normalized first, so
/// repeated quotes never pile up blank lines.
pub(super) fn append_quote(existing: &str, selected: &str) -> String {
    let quote = quote_text(selected);
    let mut out = existing
        .trim_end_matches([' ', '\t', '\r', '\n'])
        .to_owned();
    if quote.is_empty() {
        return out;
    }
    if !out.is_empty() {
        out.push_str(TWO_BLANK_LINES);
    }
    out.push_str(&quote);
    out.push_str(TWO_BLANK_LINES);
    out
}

impl Padu {
    /// Toolbar shown only for a settled, non-empty selection that begins in an
    /// assistant message. Other transcript rows keep their plain copy path.
    fn selection_toolbar_text(&self) -> Option<String> {
        let selection = self.transcript_selection.selection.borrow();
        if selection.dragging() || selection.is_empty() {
            return None;
        }
        let first = selection.spans().first()?;
        let id = Uuid::parse_str(first.key.row.strip_prefix("message-")?).ok()?;
        let session = self.selected_session()?;
        if !session
            .messages
            .iter()
            .any(|message| message.id == id && message.role == MessageRole::Assistant)
        {
            return None;
        }
        selection.selected_text()
    }

    /// Window-coordinate point above the first painted glyph box of the
    /// selection; `anchored()` flips it if the row is near a window edge.
    fn selection_toolbar_anchor(&self) -> Option<Point<Pixels>> {
        let selection = self.transcript_selection.selection.borrow();
        let span = selection
            .spans()
            .iter()
            .find(|span| !span.range.is_empty())?;
        let registry = self.transcript_selection.registry.borrow();
        let entry = registry
            .entries()
            .iter()
            .find(|entry| entry.key == span.key)?;
        let rect = md::render::range_rects(&entry.geometry, &span.range, 0.0, 0.0)
            .into_iter()
            .next()?;
        Some(point(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y - sx(6.0),
        ))
    }

    pub(super) fn render_selection_toolbar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.selection_toolbar_text()?;
        let position = self.selection_toolbar_anchor()?;
        let theme = Theme::current(cx);
        let quote = text.clone();
        Some(
            deferred(
                anchored()
                    .position(position)
                    .anchor(Anchor::BottomCenter)
                    .snap_to_window_with_margin(sx(8.0))
                    .child(
                        div()
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(sp(2.0))
                            .px(sp(4.0))
                            .py(sp(3.0))
                            .rounded(sp(9.0))
                            .border_1()
                            .border_color(theme.border_strong)
                            .bg(theme.raised)
                            .shadow_lg()
                            .child(
                                Button::new("selection-quote", tr!("common.quote_selection"))
                                    .icon("icons/compose.svg")
                                    .tooltip(Tooltip::text(tr!("common.quote_to_composer")))
                                    .on_press(cx.listener(move |this, _, window, cx| {
                                        this.quote_selected_text(quote.clone(), window, cx);
                                    })),
                            )
                            .child(
                                Button::new("selection-copy", tr!("common.copy_selection"))
                                    .icon("icons/copy.svg")
                                    .on_press(cx.listener(move |_, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            text.clone(),
                                        ));
                                    })),
                            ),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn quote_selected_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.composer.read(cx).content(cx).to_owned();
        let next = append_quote(&existing, &text);
        // Editing the field (rather than replacing Padu state) keeps undo,
        // draft persistence, and the caret at the end of the quote.
        self.composer
            .update(cx, |composer, cx| composer.set_content(next, cx));
        self.transcript_selection.clear();
        let focus = self.composer_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// An invisible grip overlaid on the composer card's top edge. It takes no
    /// layout height; the pill only shows on hover, drag, or keyboard focus.
    /// Dragging it grows the field's cap rather than setting a fixed height:
    /// short prompts still auto-grow from one line.
    pub(super) fn render_composer_resize_handle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let active = self.composer_resize_drag.is_some();
        div()
            .id("composer-resize-handle")
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(sp(9.0))
            .flex()
            .items_center()
            .justify_center()
            .group("composer-resize-handle")
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.composer_resize_drag = Some(ComposerResizeDrag {
                        start_mouse_y: f32::from(event.position.y),
                        start_height: this.composer_max_height,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("composer-resize-grip")
                    .w(sp(36.0))
                    .h(sp(3.0))
                    .rounded(sp(2.0))
                    .cursor_row_resize()
                    .track_focus(&self.composer_resize_focus.clone().tab_stop(true))
                    .focus_visible(|style| style.bg(theme.accent))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        let step = if event.keystroke.modifiers.shift {
                            40.0
                        } else {
                            16.0
                        };
                        let next = match event.keystroke.key.as_str() {
                            "up" => Some(this.composer_max_height + step),
                            "down" => Some(this.composer_max_height - step),
                            "home" => Some(COMPOSER_MIN_HEIGHT),
                            "end" => Some(COMPOSER_MAX_HEIGHT_LIMIT),
                            _ => None,
                        };
                        if let Some(next) = next {
                            this.set_composer_max_height(next, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .bg(if active {
                        theme.resize_handle
                    } else {
                        gpui::transparent_black()
                    })
                    .group_hover("composer-resize-handle", |grip| {
                        grip.bg(theme.resize_handle)
                    }),
            )
    }

    pub(super) fn set_composer_max_height(&mut self, value: f32, cx: &mut Context<Self>) {
        let next = value.clamp(COMPOSER_MIN_HEIGHT, COMPOSER_MAX_HEIGHT_LIMIT);
        if (self.composer_max_height - next).abs() < 0.5 {
            return;
        }
        self.composer_max_height = next;
        self.composer.update(cx, |composer, cx| {
            composer.set_auto_height_max(next, cx);
        });
        cx.notify();
    }

    /// Root-level mouse listeners serve both the panel edges and the composer
    /// grip, so a drag that leaves the card still updates.
    pub(super) fn resize_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = self.composer_resize_drag {
            let delta = drag.start_mouse_y - f32::from(event.position.y);
            self.set_composer_max_height(drag.start_height + delta, cx);
        }
        self.resize_panel_mouse_move(event, window, cx);
    }

    pub(super) fn finish_resize(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.composer_resize_drag = None;
        }
        self.finish_panel_resize(event, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_prefixes_every_line() {
        assert_eq!(quote_text("first\n\nthird"), "> first\n>\n> third");
    }

    #[test]
    fn first_quote_ends_after_two_returns() {
        assert_eq!(append_quote("", "hello"), "> hello\n\n");
    }

    #[test]
    fn later_quotes_are_separated_by_one_blank_line() {
        let first = append_quote("", "hello");
        let with_reply = format!("{first}my reply");
        assert_eq!(
            append_quote(&with_reply, "world"),
            "> hello\n\nmy reply\n\n> world\n\n"
        );
    }

    #[test]
    fn trailing_blank_lines_do_not_accumulate() {
        assert_eq!(
            append_quote("> hello\n\n   \n", "again"),
            "> hello\n\n> again\n\n"
        );
    }
}
