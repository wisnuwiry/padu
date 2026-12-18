use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bezel::theme::AppExt as _;
use chrono::{DateTime, Local, Utc};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, ClipboardEntry, ClipboardItem, Context, Div,
    Entity, ExternalPaths, FocusHandle, Focusable, FontWeight, Hsla, IntoElement, KeyDownEvent,
    ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, NavigationDirection, ObjectFit, PathPromptOptions, Pixels, Render, ScrollHandle,
    SharedString, Stateful, StyleRefinement, TextRun, WeakEntity, Window, WindowBounds, canvas,
    div, ease_out_quint, fill, font, img, linear_color_stop, linear_gradient, list, point,
    prelude::*, pulsating_between, px, rgb, size,
};
use uuid::Uuid;

use crate::checkpoint;
use crate::composer_complete::{FileEntry, SlashCommand};
use crate::computer_use::{
    ComputerPermissions, ComputerTarget, ComputerUsePhase, ComputerUseState,
    PendingComputerApproval,
};
use crate::driver::{self, DriverHandle, DriverStartOptions, SessionOptions};
use crate::git_branch::BranchSnapshot;
use crate::input::{ComposerAttachmentPaste, ComposerEvent, ComposerInput, InputEvent, TextInput};
use crate::md;
use crate::model::{
    ActivityItem, ActivityKind, AgentSession, BackgroundWorkEvent, BackgroundWorkItem,
    BackgroundWorkKey, BackgroundWorkKind, BackgroundWorkStatus, Checkpoint, CheckpointStatus,
    ContextUsage, DriverEvent, FavoriteModel, InteractionMode, Message, MessageAttachment,
    MessageRole, PendingPermission, Project, ProviderKind, ProviderModel, ProviderProbe,
    ProviderResumeCursor, ProviderSessionHistory, ProviderSessionSummary, QueuedMessage,
    ReasoningBlock, RuntimeMode, SessionStatus, SessionWorkspace, TranscriptBlock, TurnStatus,
    UserInputAnswer, UserInputQuestion, compact_path, unix_time, unix_time_millis,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::md::render::{
    Ctx as MarkdownCtx, MarkdownView, Metrics as MarkdownMetrics, Palette as MarkdownPalette,
    TranscriptSelection,
};
use crate::ui::menu::{
    ConfirmEntry, ContextMenuHandle, DismissMenu, MenuAlign, MenuItem, SelectNextEntry,
    SelectNextTab, SelectPreviousEntry, SelectPreviousTab, context_menu, dropdown_menu, popover,
};
use crate::ui::scrollbar::{self, ScrollbarState};
use crate::ui::tooltip::Tooltip;

use crate::browser::BrowserView;
use crate::persistence::{
    ComposerDraftStore, ComposerDrafts, DEFAULT_RIGHT_PANEL_WIDTH, DEFAULT_SIDEBAR_WIDTH,
    PersistedState, PersistedWindowState, SidebarGrouping, SidebarOrdering, StateStore,
};
use crate::query::{Query, QueryCache};
use crate::review_diff::{Snapshot as ReviewDiffSnapshot, Source as ReviewDiffSource};
use crate::terminal::TerminalView;
use crate::theme::{ColorScheme, Theme, ThemePreference, sp, sx};
pub(crate) use crate::ui::RestrictScrollExt;
use crate::ui::text_field::TextField;
use crate::ui::{
    MenuChip, ProjectNameSelector, activity_icon, activity_noun, contain_horizontal_scroll,
    contain_scroll, file_icon, icon, icon_button, motion, provider_color, provider_icon,
    status_color,
};
use crate::{
    CancelTaskSwitch, CancelTurn, CloseFind, CloseWindow, ConfirmTaskSwitch, CopySelection,
    FindNext, FindPrevious, FocusComposer, NavigateBack, NavigateForward, NewProject, NewSession,
    NextRightPanelTab, OpenBoard, OpenBrowser, OpenFilePicker, OpenFiles, OpenFind,
    OpenFindReplace, OpenNotePicker, OpenNotes, OpenResumePicker, OpenReview, OpenSettings,
    OpenTerminal, PrevRightPanelTab, ReplaceAllMatches, SaveFile, SelectFirstTask, SelectLastTask,
    SelectNextSession, SelectPreviousSession, SwitchTaskBackward, SwitchTaskForward,
    ToggleCommandPalette, ToggleFindCaseSensitive, ToggleFindRegex, ToggleFindWholeWord,
    ToggleFpsCounter, ToggleModelPicker, ToggleRightPanel, ToggleRightPanelFullscreen,
    ToggleSidebar, ToggleUsagePanel,
};

#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_CLEARANCE: f32 = 86.0;
#[cfg(not(target_os = "macos"))]
const TRAFFIC_LIGHT_CLEARANCE: f32 = 8.0;
pub const DEFAULT_WINDOW_WIDTH: f32 = 1120.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 700.0;
pub const MIN_WINDOW_WIDTH: f32 = 840.0;
pub const MIN_WINDOW_HEIGHT: f32 = 560.0;
/// Menu-registry id of the composer's model picker, shared by its render site
/// and the primary-modifier `/` toggle action.
const MODEL_PICKER_MENU_ID: &str = "provider-model-picker";
const BRANCH_PICKER_MENU_ID: &str = "workspace-branch-picker";
const BRANCH_PICKER_ROW_HEIGHT: f32 = 26.0;
const SIDEBAR_MIN_WIDTH: f32 = 180.0;
const SIDEBAR_MAX_WIDTH: f32 = 560.0;
const UPDATER_BUTTON_COLLAPSED_WIDTH: f32 = 20.0;
const UPDATER_BUTTON_EXPANDED_WIDTH: f32 = 58.0;
const RIGHT_PANEL_MIN_WIDTH: f32 = 280.0;
const RIGHT_PANEL_MAX_WIDTH: f32 = 1000.0;
const DEFAULT_FILE_TREE_WIDTH: f32 = 184.0;
const FILE_TREE_MIN_WIDTH: f32 = 140.0;
const FILE_TREE_MAX_WIDTH: f32 = 360.0;
const FILE_EDITOR_MIN_WIDTH: f32 = 140.0;
const FILE_EDITOR_INITIAL_WIDTH: f32 = 500.0;
const REVIEW_INITIAL_WIDTH: f32 = 820.0;
const MAIN_PANEL_MIN_WIDTH: f32 = 360.0;
const FOLLOWUP_TURN_TOP_GAP: f32 = 48.0;
const NAVIGATION_RAIL_WIDTH: f32 = 44.0;
const NAVIGATION_RAIL_LEFT: f32 = 16.0;
const NAVIGATION_RAIL_CONTENT_GAP: f32 = 16.0;
const NAVIGATION_RAIL_VIEWPORT_HEIGHT_RATIO: f32 = 0.80;
const NAVIGATION_RAIL_TICK_WIDTH: f32 = 32.0;
const NAVIGATION_RAIL_TICK_HEIGHT: f32 = 2.0;
const NAVIGATION_RAIL_TICK_GAP: f32 = 10.0;
const NAVIGATION_RAIL_INACTIVE_OPACITY: f32 = 0.45;
const NAVIGATION_RAIL_TURN_HEIGHT: f32 = NAVIGATION_RAIL_TICK_HEIGHT + NAVIGATION_RAIL_TICK_GAP;
const NAVIGATION_RAIL_FADE_HEIGHT: f32 = 20.0;
const NAVIGATION_RAIL_ANIMATION_DURATION: Duration = Duration::from_millis(300);
const ESCAPE_STOP_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(3);
/// Presentation pacing only. The app sleeps until a provider or background
/// result wakes it, then uses this cadence while streamed chunks remain.
/// 120 ms matches Zeron's `STREAM_COMMIT_MS`: chunks queue for a full
/// interval and fold into one drain → one notify → one remeasure, so the
/// per-commit parse/flatten/highlight work runs at ~8 Hz regardless of the
/// provider's chunk rate, and the veil dissolve spans the gap so streamed
/// text still reads as continuous.
const STREAM_FRAME_INTERVAL: Duration = Duration::from_millis(120);
/// Minimum interval between recomputing a working session's status-sidebar
/// thinking excerpt during reasoning streams (~1 Hz).
const SIDEBAR_THINKING_PREVIEW_INTERVAL: Duration = Duration::from_secs(1);
/// How long a session may sit untouched before its provider process is released.
/// Codex and Pi stay resident between turns, so without this an afternoon of
/// abandoned tasks is an afternoon of idle agent processes.
const IDLE_SESSION_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const IDLE_SESSION_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const BACKGROUND_WORK_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const BACKGROUND_WORK_TICK_INTERVAL: Duration = Duration::from_secs(1);
const PLAN_USAGE_MAINTENANCE_INTERVAL: Duration = Duration::from_secs(30);
/// Cadence for mid-stream state snapshots. Settled turns, cancellations, and
/// session switches still force an immediate save; 4 s cuts full-session
/// serialization and SQLite WAL traffic during active streaming by 75%.
const STREAM_SAVE_INTERVAL: Duration = Duration::from_secs(4);
/// Maximum number of sessions whose full transcript detail stays hydrated in
/// desktop memory; colder idle sessions dehydrate back to list skeletons and
/// re-hydrate asynchronously from the local daemon on demand.
const MAX_HYDRATED_SESSIONS: usize = 4;
/// Maximum number of stashed right-panel session states allowed to retain clean
/// file editor entities; dirty editors are never evicted.
const MAX_CACHED_RIGHT_PANEL_EDITOR_SESSIONS: usize = 3;
/// Zed keeps status toasts on screen for ten seconds, pausing the countdown
/// while the pointer is over the toast so a long message remains readable.
const DEFAULT_TOAST_DURATION: Duration = Duration::from_secs(5);
const MINIMUM_TOAST_RESUME_DURATION: Duration = Duration::from_millis(800);
const TOAST_ANIMATION_DURATION: Duration = Duration::from_millis(150);
const TASK_NOTIFICATION_TAG_PREFIX: &str = "padu-task:";

pub(crate) fn task_notification_tag(session_id: Uuid) -> String {
    format!("{TASK_NOTIFICATION_TAG_PREFIX}{session_id}")
}

pub(crate) fn task_id_from_notification_tag(tag: &str) -> Option<Uuid> {
    tag.strip_prefix(TASK_NOTIFICATION_TAG_PREFIX)?.parse().ok()
}

fn signal_event_pump(wake: &smol::channel::Sender<()>) {
    let _ = wake.try_send(());
}

/// Source bytes of parsed messages kept across session switches.
///
/// Measured at ~17x expansion into parsed structures, plus flattened text and
/// shaped runs on top, so this is bounded by source size rather than entry
/// count — one long message costs far more than several short ones. 512 KB
/// holds several sessions' transcripts for a few MB of structures.
const MAX_CACHED_MESSAGE_SOURCE_BYTES: usize = 512 * 1024;
/// Projects whose workspace lookups are remembered — branch, diff listing,
/// working tree. A window rarely has more than a handful open, and the diff
/// and tree caches are invalidated on every refresh, so they hold one entry in
/// practice. 8 is generous and caps the tree cache, the only large one, at a
/// few hundred KB.
const MAX_CACHED_WORKSPACES: usize = 8;
const STREAM_REMEASURE_TAIL_ROWS: usize = 3;
/// Top-level markdown blocks the live reasoning peek renders, counted from
/// the tail. The peek is a 400 px viewport pinned to the newest thought, so
/// this only bounds how far a mid-stream scrollback reaches — the full trace
/// renders once the turn settles. 48 blocks is far more than the viewport
/// shows and keeps a long think from costing O(document) per pulse tick.
const LIVE_REASONING_TAIL_BLOCKS: usize = 48;
/// Source bytes the live reasoning peek keeps parsed, counted from the tail.
/// Markdown cost is O(rendered source) per pulse tick regardless of block
/// shape — a wall-of-text think is one giant paragraph and a bulleted think
/// one giant list, so the block cap above bounds neither. Six KB is several
/// viewports of scrollback; the full trace renders once the turn settles.
const LIVE_REASONING_WINDOW_TARGET: usize = 6 * 1024;
/// Slide hysteresis: the window re-anchors (and the peek reparses from a
/// fresh view) only once the tail outgrows this. Fast reasoning can append
/// several KB per commit, so the gap to the target is deliberately wide —
/// a slide costs a full window rebuild, and sliding every commit would pay
/// it at commit rate.
const LIVE_REASONING_WINDOW_MAX: usize = 18 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamPhase {
    Text,
    Reasoning,
    Activity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamDeltaKind {
    Text,
    Reasoning,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ModelPickerTab {
    Favorites,
    Provider(ProviderKind),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum BranchPickerMode {
    #[default]
    Browse,
    Create,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum BranchPickerAction {
    Checkout(String),
    Create,
}

/// What the last `InspectBranches` probe found for a workspace path. Render
/// only reads the cached value, so the failure case has to be stored too:
/// otherwise a host without Git looks identical to "not a repository".
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkspaceRepoStatus {
    Repository,
    NotARepository,
    /// The probe could not run at all — most often Git is not installed.
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkspacePage {
    Conversation,
    Notes,
    Board,
}

#[derive(Debug, Default)]
struct WorkspaceNavigation {
    back: Vec<WorkspacePage>,
    forward: Vec<WorkspacePage>,
}

impl WorkspaceNavigation {
    fn visit(&mut self, current: WorkspacePage, next: WorkspacePage) {
        if current != next {
            self.back.push(current);
            self.forward.clear();
        }
    }

    fn back_target(&self) -> Option<WorkspacePage> {
        self.back.last().copied()
    }

    fn forward_target(&self) -> Option<WorkspacePage> {
        self.forward.last().copied()
    }

    fn go_back(&mut self, current: WorkspacePage) -> Option<WorkspacePage> {
        let target = self.back.pop()?;
        self.forward.push(current);
        Some(target)
    }

    fn go_forward(&mut self, current: WorkspacePage) -> Option<WorkspacePage> {
        let target = self.forward.pop()?;
        self.back.push(current);
        Some(target)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub(crate) enum AgyActionState {
    #[default]
    Idle,
    Installing,
    CancellingInstall,
    SigningIn,
    SigningOut,
    Removing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SettingsPage {
    General,
    Appearance,
    Keybindings,
    Notifications,
    Browser,
    Providers,
    Skills,
    Usage,
    Daemon,
    ComputerUse,
    Archived,
    About,
}

impl SettingsPage {
    /// Computer Use is still experimental, so only development builds expose
    /// its navigation entry points. Keeping this decision on the page itself
    /// makes the Settings sidebar and command palette use the same gate.
    fn is_visible_in_navigation(self) -> bool {
        self != Self::ComputerUse || cfg!(all(debug_assertions, target_os = "macos"))
    }
}

/// Which presentation the Usage page shows: the daily dashboard, the monthly
/// statement, or the per-project ranking.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UsageViewMode {
    Daily,
    Monthly,
    Projects,
}

/// Which unit the Usage page's headline and chart read in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UsageMetric {
    Cost,
    Tokens,
}

/// Which table the Usage page's breakdown section shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UsageBreakdown {
    Model,
    Day,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PanelResizeTarget {
    Sidebar,
    RightPanel,
    FileTree,
    #[allow(dead_code)]
    NotesSplit,
}

#[derive(Clone, Copy, Debug)]
struct PanelResizeDrag {
    target: PanelResizeTarget,
    start_mouse_x: f32,
    start_width: f32,
}

#[derive(Clone, Copy, Debug)]
struct ComposerResizeDrag {
    start_mouse_y: f32,
    start_height: f32,
}

#[derive(Debug)]
struct ToastState {
    message: String,
    tone: ToastTone,
    id: u64,
    timer_generation: u64,
    duration_remaining: Duration,
    timer_started: Option<Instant>,
    hovered: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ToastTone {
    Alert,
    Success,
}

fn paused_toast_duration(remaining: Duration, elapsed: Duration) -> Duration {
    remaining
        .saturating_sub(elapsed)
        .max(MINIMUM_TOAST_RESUME_DURATION)
}

/// A file dropped onto the composer, staged as a chip until the next
/// submission carries it as an `@` mention.
#[derive(Clone, Debug)]
struct ComposerAttachment {
    /// Materialized path on the daemon host. This is the only path sent to a
    /// provider or persisted with a task.
    path: PathBuf,
    /// Ephemeral decoded client image used only for an immediate preview after
    /// upload. It is never persisted or sent to the daemon.
    client_preview_image: Option<Arc<gpui::Image>>,
    /// What the submission sends: relative to the project root when the file
    /// is inside it, absolute otherwise, directories with a trailing slash.
    mention: String,
    /// Basename drawn on the chip.
    name: SharedString,
    is_dir: bool,
    /// Whether the chip shows a thumbnail. Decided by extension at drop time
    /// so render never touches the filesystem.
    is_image: bool,
    /// Daemon-issued durable reference retained by task persistence.
    blob_reference: Option<String>,
}

#[derive(Clone, Debug)]
enum RemoteImageState {
    Loading,
    Ready(Arc<gpui::Image>),
    Unavailable,
}

/// One accepted composer submission. `prompt` preserves the composer and
/// transcript syntax; provider-specific command syntax resolves only at the
/// transport boundary. Presentation metadata keeps appended attachment
/// mentions out of the user bubble.
#[derive(Clone, Debug)]
struct ComposerSubmission {
    prompt: String,
    display_content: Option<String>,
    attachments: Vec<MessageAttachment>,
    embedded_notes: Vec<padu_protocol::notes::EmbeddedNote>,
}

impl ComposerSubmission {
    fn plain(prompt: String) -> Self {
        Self {
            prompt,
            display_content: None,
            attachments: Vec::new(),
            embedded_notes: Vec::new(),
        }
    }

    fn into_queued_message(self) -> QueuedMessage {
        QueuedMessage::with_presentation(self.prompt, self.display_content, self.attachments)
            .with_embedded_notes(self.embedded_notes)
    }

    fn from_queued_message(message: QueuedMessage) -> Self {
        Self {
            prompt: message.content,
            display_content: message.display_content,
            attachments: message.attachments,
            embedded_notes: message.embedded_notes,
        }
    }

    /// Human-facing task text for titles and generated worktree names. An
    /// attachment-only submission uses basenames instead of its transport
    /// paths; providers still receive `prompt` unchanged.
    fn human_prompt(&self) -> String {
        let visible = self
            .display_content
            .as_deref()
            .unwrap_or(&self.prompt)
            .trim();
        if !visible.is_empty() {
            return visible.to_owned();
        }
        if !self.attachments.is_empty() {
            return self
                .attachments
                .iter()
                .map(|attachment| attachment.name.as_str())
                .collect::<Vec<_>>()
                .join(" ");
        }
        self.prompt.trim().to_owned()
    }
}

/// Whether an untouched session's provider process may be released.
///
/// A session mid-turn is not idle however long it has been quiet: a slow tool
/// call, or an approval waiting on the user, must not have its agent pulled out
/// from under it.
fn session_is_reapable(
    session: Option<&AgentSession>,
    idle_for: Duration,
    has_live_background_work: bool,
) -> bool {
    !has_live_background_work
        && idle_for >= IDLE_SESSION_TIMEOUT
        && session.is_none_or(|session| {
            session.active_turn_id().is_none()
                && matches!(session.status, SessionStatus::Idle | SessionStatus::Failed)
        })
}

fn sanitize_panel_width(width: f32, default: f32, min: f32, max: f32) -> f32 {
    if width.is_finite() {
        width.clamp(min, max)
    } else {
        default
    }
}

fn persisted_window_state(
    bounds: Bounds<Pixels>,
    maximized: bool,
    display: Option<Uuid>,
) -> PersistedWindowState {
    PersistedWindowState {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
        maximized,
        display,
    }
}

/// Compute default window bounds that fit comfortably within the target display's
/// visible bounds, scaled down on compact displays so the window never overflows
/// the active screen or taskbar on any operating system.
pub fn compute_default_window_bounds(visible_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let visible_size = visible_bounds.size;
    let visible_width = f32::from(visible_size.width);
    let visible_height = f32::from(visible_size.height);

    let max_target_width = (visible_width * 0.90).max(MIN_WINDOW_WIDTH.min(visible_width));
    let max_target_height = (visible_height * 0.88).max(MIN_WINDOW_HEIGHT.min(visible_height));

    let width = DEFAULT_WINDOW_WIDTH
        .min(max_target_width)
        .min(visible_width);
    let height = DEFAULT_WINDOW_HEIGHT
        .min(max_target_height)
        .min(visible_height);

    let window_size = size(px(width), px(height));
    Bounds::centered_at(visible_bounds.center(), window_size)
}

pub fn default_window_bounds(display: Option<&dyn gpui::PlatformDisplay>) -> Bounds<Pixels> {
    let Some(display) = display else {
        return Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
        );
    };
    compute_default_window_bounds(display.visible_bounds())
}

/// Clamp saved window bounds to the target display's visible bounds.
/// If saved bounds match previous oversized defaults or overflow the screen,
/// re-center with responsive default bounds sized for the active display.
pub fn clamp_window_bounds_to_display(
    saved: &PersistedWindowState,
    visible_bounds: Bounds<Pixels>,
) -> Bounds<Pixels> {
    let visible_size = visible_bounds.size;
    let visible_width = f32::from(visible_size.width);
    let visible_height = f32::from(visible_size.height);

    let is_legacy_oversized = saved.width >= 1380.0 && saved.height >= 880.0;
    let exceeds_screen = saved.width >= visible_width || saved.height >= visible_height;

    if is_legacy_oversized || exceeds_screen {
        compute_default_window_bounds(visible_bounds)
    } else {
        let max_w = visible_width;
        let max_h = visible_height;
        let min_w = MIN_WINDOW_WIDTH.min(max_w);
        let min_h = MIN_WINDOW_HEIGHT.min(max_h);

        let width = saved.width.min(max_w).max(min_w);
        let height = saved.height.min(max_h).max(min_h);

        let min_x = f32::from(visible_bounds.origin.x);
        let max_x = (min_x + visible_width - width).max(min_x);
        let min_y = f32::from(visible_bounds.origin.y);
        let max_y = (min_y + visible_height - height).max(min_y);

        let x = saved.x.clamp(min_x, max_x);
        let y = saved.y.clamp(min_y, max_y);

        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }
}

/// Reopen the main window where the user last left it, on the display it was
/// left on. GPUI window bounds are display-relative, so the persisted frame is
/// anchored by resolving the saved display UUID against the connected
/// displays — Zed's scheme — and `display_id` rides along in `WindowOptions`.
/// When that display is gone the same offsets re-anchor on the primary
/// display, and dimensions/positions are clamped so the window never overflows
/// the display on any OS.
pub fn restored_window_placement(cx: &App) -> (WindowBounds, Option<gpui::DisplayId>) {
    let displays = cx.displays();
    let primary = cx.primary_display();

    let saved_state = crate::persistence::load_window_state().filter(|saved| {
        [saved.x, saved.y, saved.width, saved.height]
            .iter()
            .all(|value| value.is_finite())
    });

    let (anchor, saved) = match saved_state {
        Some(saved) => {
            let matched_display = saved.display.and_then(|uuid| {
                displays
                    .iter()
                    .find(|d| d.uuid().ok() == Some(uuid))
                    .cloned()
            });
            let anchor = matched_display.or_else(|| primary.clone());
            (anchor, Some(saved))
        }
        None => (primary.clone(), None),
    };

    let Some(anchor) = anchor else {
        return (
            WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
            )),
            None,
        );
    };

    let display_id = Some(anchor.id());
    let (bounds, maximized) = if let Some(saved) = saved {
        (
            clamp_window_bounds_to_display(&saved, anchor.visible_bounds()),
            saved.maximized,
        )
    } else {
        (default_window_bounds(Some(anchor.as_ref())), false)
    };

    let window_bounds = if maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    };

    (window_bounds, display_id)
}

fn fitted_file_tree_width(panel_width: f32, file_tree_width: f32) -> f32 {
    let maximum = FILE_TREE_MAX_WIDTH
        .min(panel_width - FILE_EDITOR_MIN_WIDTH)
        .max(FILE_TREE_MIN_WIDTH);
    sanitize_panel_width(
        file_tree_width,
        DEFAULT_FILE_TREE_WIDTH.clamp(FILE_TREE_MIN_WIDTH, maximum),
        FILE_TREE_MIN_WIDTH,
        maximum,
    )
}

fn widened_panel_width_for_file_editor(panel_width: f32, file_tree_width: f32) -> f32 {
    let panel_width = sanitize_panel_width(
        panel_width,
        DEFAULT_RIGHT_PANEL_WIDTH,
        RIGHT_PANEL_MIN_WIDTH,
        RIGHT_PANEL_MAX_WIDTH,
    );
    let file_tree_width = sanitize_panel_width(
        file_tree_width,
        DEFAULT_FILE_TREE_WIDTH,
        FILE_TREE_MIN_WIDTH,
        FILE_TREE_MAX_WIDTH,
    );
    panel_width
        .max(file_tree_width + FILE_EDITOR_INITIAL_WIDTH)
        .min(RIGHT_PANEL_MAX_WIDTH)
}

fn widened_panel_width_for_review(panel_width: f32) -> f32 {
    sanitize_panel_width(
        panel_width,
        DEFAULT_RIGHT_PANEL_WIDTH,
        RIGHT_PANEL_MIN_WIDTH,
        RIGHT_PANEL_MAX_WIDTH,
    )
    .max(REVIEW_INITIAL_WIDTH)
}

fn fitted_panel_widths(
    viewport_width: f32,
    sidebar_visible: bool,
    right_panel_visible: bool,
    sidebar_width: f32,
    right_panel_width: f32,
) -> (f32, f32) {
    let sidebar_min = if sidebar_visible {
        SIDEBAR_MIN_WIDTH
    } else {
        0.0
    };
    let right_panel_min = if right_panel_visible {
        RIGHT_PANEL_MIN_WIDTH
    } else {
        0.0
    };
    let mut sidebar = if sidebar_visible {
        sanitize_panel_width(
            sidebar_width,
            DEFAULT_SIDEBAR_WIDTH,
            SIDEBAR_MIN_WIDTH,
            SIDEBAR_MAX_WIDTH,
        )
    } else {
        0.0
    };
    let mut right_panel = if right_panel_visible {
        sanitize_panel_width(
            right_panel_width,
            DEFAULT_RIGHT_PANEL_WIDTH,
            RIGHT_PANEL_MIN_WIDTH,
            RIGHT_PANEL_MAX_WIDTH,
        )
    } else {
        0.0
    };

    let available = (viewport_width - MAIN_PANEL_MIN_WIDTH).max(0.0);
    let mut overflow = (sidebar + right_panel - available).max(0.0);
    let right_reduction = overflow.min((right_panel - right_panel_min).max(0.0));
    right_panel -= right_reduction;
    overflow -= right_reduction;
    let sidebar_reduction = overflow.min((sidebar - sidebar_min).max(0.0));
    sidebar -= sidebar_reduction;
    overflow -= sidebar_reduction;

    // The configured minimum window easily fits both panel minima. This final
    // fallback only protects layout if the host temporarily reports a smaller
    // viewport during a resize or display transition.
    if overflow > 0.0 {
        let right_reduction = overflow.min(right_panel);
        right_panel -= right_reduction;
        overflow -= right_reduction;
        sidebar = (sidebar - overflow).max(0.0);
    }

    (sidebar, right_panel)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RightPanelSurface {
    Browser(Uuid),
    Terminal(Uuid),
    BackgroundWork {
        key: BackgroundWorkKey,
        title: String,
    },
    Files,
    Diff,
    File(String),
}

/// A turn whose checkpoint still has to be captured.
struct PendingCheckpointCapture {
    session_id: Uuid,
    turn_count: usize,
    project_path: PathBuf,
}

/// Sessions between accepting a submission and handing it to a provider.
///
/// Worktree creation and the pre-turn checkpoint both run off the UI thread,
/// but neither operation has a safe interrupt contract. Keeping this separate
/// from [`SessionStatus`] lets the composer distinguish that non-cancellable
/// preparation window from a connecting provider that can already be stopped.
struct PreparedSubmission {
    workspace: SessionWorkspace,
    checkpoint_warning: Option<String>,
    /// `None` reuses an already-live runtime. `Some` contains the result of a
    /// provider process start performed on the background executor.
    driver: Option<anyhow::Result<PreparedDriver>>,
}

/// Everything needed to start a provider process, captured while the session
/// is still on the UI thread. `cwd` is replaced with the materialized
/// worktree path by the background preparation task.
struct DriverStartRequest {
    session_id: Uuid,
    provider: ProviderKind,
    options: DriverStartOptions,
    event_wake: smol::channel::Sender<()>,
    daemon: padu_client::DaemonSupervisor,
}

/// A provider process that has started off-thread but is not installed into
/// Padu's runtime map yet. Its event receiver safely buffers early events.
struct PreparedDriver {
    handle: DriverHandle,
    events: Receiver<DriverEvent>,
}

struct RemoteTaskStateSnapshot {
    projects: Vec<Project>,
    sessions: Vec<AgentSession>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EscapeStopTarget {
    session_id: Uuid,
    turn_id: Option<Uuid>,
}

impl EscapeStopTarget {
    fn for_session(session: &AgentSession) -> Self {
        Self {
            session_id: session.id,
            turn_id: session.active_turn_id(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EscapeStopPress {
    Arm(EscapeStopArm),
    Stop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EscapeStopArm {
    target: EscapeStopTarget,
    expires_at: Instant,
}

#[derive(Default)]
struct EscapeStopConfirmation {
    arm: Option<EscapeStopArm>,
}

impl EscapeStopConfirmation {
    fn press(&mut self, target: EscapeStopTarget, now: Instant) -> EscapeStopPress {
        if self
            .arm
            .is_some_and(|arm| arm.target == target && now < arm.expires_at)
        {
            self.arm = None;
            EscapeStopPress::Stop
        } else {
            let arm = EscapeStopArm {
                target,
                expires_at: now + ESCAPE_STOP_CONFIRMATION_TIMEOUT,
            };
            self.arm = Some(arm);
            EscapeStopPress::Arm(arm)
        }
    }

    fn is_armed_for(&self, target: EscapeStopTarget, now: Instant) -> bool {
        self.arm
            .is_some_and(|arm| arm.target == target && now < arm.expires_at)
    }

    fn expire(&mut self, arm: EscapeStopArm) -> bool {
        if self.arm != Some(arm) {
            return false;
        }
        self.arm = None;
        true
    }

    fn clear(&mut self) {
        self.arm = None;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EventPumpSchedule {
    Idle,
    StreamFrame,
    BackgroundOutput(Duration),
}

/// One cached island of the root view: a region rendered by delegating back
/// into [`Padu`] under its own view identity.
///
/// All state stays on the root entity. A notify dirties that entity and its
/// ancestors, not its siblings, so a nested island stays cached when only its
/// sibling was notified. The transcript uses that split: `transcript_body`
/// holds the rows and [`WorkingIndicator`] holds the pulsing dots. The body's
/// `size_full` flex column has to be part of the body render. A cached view
/// lays its contents out as a root, so a flex parent wrapped around the
/// cached slot does not stretch `flex_1` children inside it. Observing the
/// root preserves content invalidation — a root notify still re-renders every
/// island.
struct PaduPane {
    padu: Option<WeakEntity<Padu>>,
    content: fn(&mut Padu, &mut Window, &mut Context<Padu>) -> AnyElement,
}

impl PaduPane {
    fn new(
        content: fn(&mut Padu, &mut Window, &mut Context<Padu>) -> AnyElement,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|_| Self {
            padu: None,
            content,
        })
    }

    fn bind(&mut self, padu: &Entity<Padu>, cx: &mut Context<Self>) {
        self.padu = Some(padu.downgrade());
        cx.observe(padu, |_, padu, cx| {
            // A panel slide notifies the root at display rate for its 200ms,
            // and this fan-out would price every one of those ticks at a
            // three-island rebuild. Skipping it hands the decision to the
            // cached-view keys: the sliding panel (its clip moves) and the
            // transcript (its bounds move) miss their caches and re-render
            // with fresh state anyway, while the island nothing is moving
            // re-plays its cached subtree. Root-state changes it displays
            // can wait out the slide: updates born inside an island
            // (terminal output, pulse leases) dirty their ancestor pane
            // without this observer, and the slide's retirement notify
            // below re-runs the fan-out, so nothing outlasts the 200ms.
            if !padu.read(cx).panels_sliding() {
                cx.notify();
            }
        })
        .detach();
    }
}

impl Render for PaduPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(padu) = self.padu.as_ref().and_then(WeakEntity::upgrade) else {
            return gpui::div().into_any_element();
        };
        let content = self.content;
        padu.update(cx, |padu, cx| content(padu, window, cx))
    }
}

pub(crate) struct RightPanelFileEditor {
    pub(crate) state: Entity<TextInput>,
    pub(crate) disk_content: String,
    pub(crate) writable: bool,
    pub(crate) dirty: bool,
    /// A read is in flight on the background executor. Set from the moment the
    /// editor is created, because `render` may not touch the filesystem: until
    /// the first read lands the editor is empty and locked, and that means
    /// "not read yet", never "empty file".
    pub(crate) reading: bool,
    /// Bumped whenever the editor's idea of the file changes, so a read that
    /// started earlier cannot apply over a newer truth — a save in particular,
    /// which makes any read already in flight describe the pre-save file.
    pub(crate) read_epoch: u64,
}

pub(crate) struct RightPanelSessionState {
    pub(crate) visible: bool,
    pub(crate) fullscreen: bool,
    pub(crate) fullscreen_conversation: bool,
    pub(crate) surfaces: Vec<RightPanelSurface>,
    pub(crate) active_surface: Option<usize>,
    pub(crate) tabs_scroll_handle: ScrollHandle,
    pub(crate) pending_tab_reveal: Option<usize>,
    pub(crate) expanded_paths: HashSet<PathBuf>,
    pub(crate) files_selected_path: Option<String>,
    pub(crate) file_tree_width: f32,
    pub(crate) file_editors: HashMap<String, RightPanelFileEditor>,
    pub(crate) diff_source: ReviewDiffSource,
    pub(crate) diff_snapshot: Option<Arc<ReviewDiffSnapshot>>,
    pub(crate) diff_selected_file: Option<usize>,
    pub(crate) diff_expanded_paths: HashSet<String>,
    pub(crate) diff_collapsed_files: HashSet<usize>,
    pub(crate) diff_file_layout: right_panel::DiffFileLayout,
    pub(crate) diff_files_visible: bool,
}

impl RightPanelSessionState {
    pub(crate) fn empty(visible: bool) -> Self {
        Self {
            visible,
            fullscreen: false,
            fullscreen_conversation: false,
            surfaces: Vec::new(),
            active_surface: None,
            tabs_scroll_handle: ScrollHandle::new(),
            pending_tab_reveal: None,
            expanded_paths: HashSet::new(),
            files_selected_path: None,
            file_tree_width: DEFAULT_FILE_TREE_WIDTH,
            file_editors: HashMap::new(),
            diff_source: ReviewDiffSource::default(),
            diff_snapshot: None,
            diff_selected_file: None,
            diff_expanded_paths: HashSet::new(),
            diff_collapsed_files: HashSet::new(),
            diff_file_layout: right_panel::DiffFileLayout::default(),
            diff_files_visible: true,
        }
    }

    pub(crate) fn take_or_closed(states: &mut HashMap<Uuid, Self>, session_id: Uuid) -> Self {
        states
            .remove(&session_id)
            .unwrap_or_else(|| Self::empty(false))
    }
}

/// One choice in the model-traits menu: a label plus a badge marking the
/// provider's own default, so the current selection and the default read apart.
fn traits_choice(theme: Theme, label: String, is_default: bool, selected: bool) -> MenuItem {
    MenuItem::custom(move |_, _| {
        div()
            .w(sp(190.0))
            .py(sp(2.0))
            .flex()
            .items_center()
            .gap(sp(10.0))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(theme.text_secondary)
                    .child(label.clone()),
            )
            .when(is_default, |element| {
                element.child(
                    div()
                        .h(sp(18.0))
                        .px(sp(5.0))
                        .flex_none()
                        .rounded(sp(4.0))
                        .border_1()
                        .border_color(theme.border_strong)
                        .bg(theme.overlay)
                        .flex()
                        .items_center()
                        .text_size(sp(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_tertiary)
                        .child(tr!("common.default")),
                )
            })
            .when(selected, |element| {
                element.child(icon("icons/check.svg", 11.0, theme.text_tertiary))
            })
            .into_any_element()
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UserMessageAction {
    pub(crate) session_id: Uuid,
    /// The prompt that opened the turn. A turn can hold several user messages
    /// once a steer lands in it, and only the opening one is a rewind
    /// boundary, so this is what the editor and the rewind both address.
    pub(crate) message_id: Uuid,
    pub(crate) turn_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AssistantMessageAction {
    pub(crate) session_id: Uuid,
    pub(crate) turn_count: usize,
    pub(crate) enabled: bool,
    pub(crate) preparing: bool,
}

#[derive(Clone)]
struct MessageEdit {
    session_id: Uuid,
    /// Identifies the edited bubble outright. Matching by turn alone would
    /// open this one input on every user message the turn holds.
    message_id: Uuid,
    turn_count: usize,
    input: Entity<ComposerInput>,
    attachments: Vec<MessageAttachment>,
    embedded_notes: Vec<padu_protocol::notes::EmbeddedNote>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TranscriptAnchor {
    session_id: Uuid,
    turn_id: Uuid,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct NavigationRailVisualState {
    emphasized_turn: Option<Uuid>,
}

struct SessionRuntime {
    driver: DriverHandle,
    /// Invalidates stale ApplyOptions responses when settings change again or
    /// this runtime is replaced while the RPC is in flight.
    options_generation: u64,
    events: Receiver<DriverEvent>,
    pending_events: VecDeque<DriverEvent>,
    /// Presentation metadata for steering messages awaiting the provider's
    /// accepted/rejected acknowledgement, in transport order.
    pending_steers: VecDeque<ComposerSubmission>,
    stream_phase: Option<StreamPhase>,
    stream_remeasure_pending: bool,
    pending_permission: Option<PendingPermission>,
    pending_user_input: Option<PendingUserInput>,
    pending_computer_approval: Option<PendingComputerApproval>,
    /// Back-to-front stack of window previews captured during the active turn.
    computer_use_previews: Vec<ComputerUsePreview>,
    computer_session_grants: HashSet<String>,
    last_driver_error: Option<String>,
    /// When this session last sent or received anything, for idle reaping.
    last_active_at: Instant,
    /// Background-process snapshots are provider IPC. Keep the polling clock
    /// on the runtime so switching tasks never creates duplicate probes.
    last_background_refresh_at: Instant,
}

#[derive(Clone)]
struct PendingUserInput {
    request_id: String,
    questions: Vec<UserInputQuestion>,
    question_index: usize,
    selections: HashMap<String, Vec<String>>,
    custom_answers: HashMap<String, String>,
}

impl PendingUserInput {
    fn new(request_id: String, questions: Vec<UserInputQuestion>) -> Self {
        Self {
            request_id,
            questions,
            question_index: 0,
            selections: HashMap::new(),
            custom_answers: HashMap::new(),
        }
    }

    fn current_question(&self) -> Option<&UserInputQuestion> {
        self.questions.get(self.question_index)
    }

    fn answers(&self) -> Vec<UserInputAnswer> {
        self.questions
            .iter()
            .map(|question| {
                let custom = self
                    .custom_answers
                    .get(&question.id)
                    .map(|answer| answer.trim())
                    .filter(|answer| !answer.is_empty());
                UserInputAnswer {
                    question_id: question.id.clone(),
                    answers: custom.map_or_else(
                        || {
                            self.selections
                                .get(&question.id)
                                .cloned()
                                .unwrap_or_default()
                        },
                        |answer| vec![answer.to_owned()],
                    ),
                }
            })
            .collect()
    }
}

struct ComputerUsePreview {
    target: Option<ComputerTarget>,
    phase: ComputerUsePhase,
    visible: bool,
    screenshot: Option<Arc<gpui::Image>>,
}

#[derive(Debug, Default)]
struct SessionNavigation {
    back: Vec<Uuid>,
    forward: Vec<Uuid>,
    /// The most recently selected unstarted task. The global New Task entry
    /// may reuse it only when it belongs to the currently selected project.
    new_task: Option<Uuid>,
}

impl SessionNavigation {
    fn visit(&mut self, current: Option<Uuid>, next: Uuid) {
        if let Some(current) = current.filter(|current| *current != next) {
            self.back.push(current);
            self.forward.clear();
        }
    }

    fn go_back(&mut self, current: Uuid) -> Option<Uuid> {
        let target = self.back.pop()?;
        self.forward.push(current);
        Some(target)
    }

    fn back_target(&self) -> Option<Uuid> {
        self.back.last().copied()
    }

    fn go_forward(&mut self, current: Uuid) -> Option<Uuid> {
        let target = self.forward.pop()?;
        self.back.push(current);
        Some(target)
    }

    fn forward_target(&self) -> Option<Uuid> {
        self.forward.last().copied()
    }

    fn remove(&mut self, session_id: Uuid) {
        self.back.retain(|entry| *entry != session_id);
        self.forward.retain(|entry| *entry != session_id);
        if self.new_task == Some(session_id) {
            self.new_task = None;
        }
    }

    fn remember_new_task(&mut self, session_id: Uuid) {
        self.new_task = Some(session_id);
    }

    fn remembered_new_task(
        &self,
        sessions: &[AgentSession],
        current_project_id: Uuid,
    ) -> Option<Uuid> {
        self.new_task.filter(|session_id| {
            sessions.iter().any(|session| {
                session.id == *session_id
                    && session.project_id == current_project_id
                    && !session.has_started()
            })
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SessionActivationTransition {
    Visit,
    Back { from: Uuid },
    Forward { from: Uuid },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PendingSessionActivation {
    session_id: Uuid,
    transition: SessionActivationTransition,
}

#[derive(Clone)]
struct ActivityScrollViewport {
    scroll_handle: ScrollHandle,
    scrollbar: Rc<ScrollbarState>,
    /// Horizontal pan for an expanded diff whose rows do not wrap.
    pan_handle: ScrollHandle,
    pan_scrollbar: Rc<ScrollbarState>,
    follow_tail: Rc<Cell<bool>>,
    last_scrolled: Rc<Cell<Option<Pixels>>>,
    last_max_offset: Rc<Cell<Option<Pixels>>>,
}

impl Default for ActivityScrollViewport {
    fn default() -> Self {
        Self {
            scroll_handle: ScrollHandle::new(),
            scrollbar: ScrollbarState::new(),
            pan_handle: ScrollHandle::new(),
            pan_scrollbar: ScrollbarState::new(),
            follow_tail: Rc::new(Cell::new(true)),
            last_scrolled: Rc::new(Cell::new(None)),
            last_max_offset: Rc::new(Cell::new(None)),
        }
    }
}

pub struct Padu {
    /// Owns the active headless provider process/connection. All live driver
    /// handles below are lightweight RPC proxies.
    daemon: padu_client::DaemonSupervisor,
    /// Preserves the desktop-managed local daemon supervisor so it remains running
    /// when the user connects to a remote host, and allows instant reconnection
    /// without spawning a redundant daemon process.
    local_daemon: Option<padu_client::DaemonSupervisor>,
    /// Cached once at construction for the Daemon settings connection URL;
    /// rendering must not query account or network configuration.
    daemon_hostname: String,
    /// LAN IPv4 detected once at construction via the default route. Used as
    /// the Direct tab's default so the user does not have to type 192.168.x.x.
    daemon_lan_address: Option<String>,
    /// Port the active local daemon bound to, refreshed whenever the supervisor
    /// is replaced. `state.daemon_exposure.port` is only what the desktop asked
    /// for: another Padu instance can own it, and the daemon then binds an
    /// ephemeral loopback port. Cached because rendering must not take the
    /// supervisor's lock.
    daemon_local_port: Option<u16>,
    /// Whether the credentials card's "Details to connect" disclosure is open.
    /// Collapsed by default so the token stays out of sight until requested.
    daemon_connection_details_expanded: bool,
    /// Session details currently being fetched from the daemon. Sidebar rows
    /// stay usable while the selected transcript hydrates asynchronously.
    session_hydrations: HashSet<Uuid>,
    /// Selection is committed only after this target's transcript arrives, so
    /// the currently visible task stays intact during daemon latency.
    pending_session_activation: Option<PendingSessionActivation>,
    analytics: crate::analytics::Analytics,
    state: PersistedState,
    store: StateStore,
    /// Cached before rendering so path labels can abbreviate the home prefix
    /// without consulting the environment or account database in a frame.
    home_directory: Option<PathBuf>,
    composer: Entity<ComposerInput>,
    user_input_answer: Entity<TextInput>,
    /// Drafts are independent of transcript persistence: started tasks key by
    /// session id, while blank New Task pages key by project id.
    composer_drafts: ComposerDrafts,
    composer_draft_store: ComposerDraftStore,
    composer_draft_save_generation: u64,
    command_palette: command_palette::CommandPaletteUi,
    task_switcher: task_switcher::TaskSwitcherUi,
    model_search: Entity<TextInput>,
    settings_search: Entity<TextInput>,
    archived_search: Entity<TextInput>,
    pub(crate) browser_data: crate::app::settings::browser::BrowserData,
    pub(crate) browser_search_combobox: Entity<bezel::ui::combobox::Combobox>,
    pub(crate) browser_home_input: Entity<TextInput>,
    pub(crate) browser_blocked_input: Entity<TextInput>,
    pub(crate) editing_browser_home: bool,
    pub(crate) editing_browser_blocked: bool,
    pub(crate) adding_custom_engine: bool,
    pub(crate) custom_engine_name_input: Entity<TextInput>,
    pub(crate) custom_engine_url_input: Entity<TextInput>,
    keybindings_search: Entity<TextInput>,
    language_combobox: Entity<bezel::ui::combobox::Combobox>,
    pub(crate) background_effect_combobox: Entity<bezel::ui::combobox::Combobox>,
    daemon_port_input: Entity<TextInput>,
    daemon_origin_inputs: Vec<Entity<TextInput>>,
    daemon_reconfigure_pending: bool,
    /// Which transport the credentials QR tells another device to use.
    daemon_qr_transport: padu_client::persistence::HostKind,
    /// Tailscale name or `host:port` for the credentials QR's address.
    daemon_qr_field_input: Entity<TextInput>,
    daemon_qr_port_input: Entity<TextInput>,
    /// `(encoded payload, rendered SVG)` for the last QR the credentials card
    /// drew, so the matrix is only re-encoded when the payload changes.
    /// `RefCell` because the settings renderer takes `&self`.
    daemon_qr_cache: RefCell<Option<(String, String)>>,
    /// True while the credential card's Cloudflare tunnel is starting. Kept
    /// on the app (not derived from the registry) so the button shows
    /// "Starting…" immediately on click — the registry key is removed first
    /// and would otherwise read as idle for the whole startup window.
    daemon_qr_tunnel_starting: bool,
    /// Last Cloudflare tunnel failure, rendered inline under the button so a
    /// failed start is never silent (toasts alone are easy to miss).
    daemon_qr_tunnel_error: Option<String>,
    settings_focus: FocusHandle,
    onboarding_add_project_focus: FocusHandle,
    onboarding_projectless_focus: FocusHandle,
    /// Mirror of Sparkle's persisted automatic-check setting. Refreshed when
    /// settings opens and on toggle, so frames never read user defaults —
    /// that lookup can reach cfprefsd.
    automatic_updates_enabled: bool,
    updater_status: crate::updater::UpdateStatus,
    updater_checking: bool,
    updater_button_focus: FocusHandle,
    updater_button_hovered: bool,
    updater_button_focused: bool,
    updater_button_width: Rc<Cell<f32>>,
    updater_button_label_reveal: Rc<Cell<f32>>,
    updater_button_animation_from_width: f32,
    updater_button_animation_from_reveal: f32,
    updater_button_animation_generation: u64,
    /// Live output-token rate samples for the selected running turn, fed by
    /// streamed deltas. Render only reads the precomputed rate; no frame ever
    /// touches the transcript or the clock beyond this store.
    token_speed: token_speed::TokenSpeedMeter,
    probes: Vec<ProviderProbe>,
    provider_probe_tx: Sender<ProviderProbe>,
    provider_probe_events: Receiver<ProviderProbe>,
    provider_model_discoveries: HashSet<ProviderKind>,
    provider_model_discoveries_pending: HashSet<ProviderKind>,
    /// CLI version per provider, probed off-thread. Missing key means the
    /// probe has not answered yet; `None` means it ran and found nothing.
    provider_versions: HashMap<ProviderKind, Option<String>>,
    provider_version_tx: Sender<(ProviderKind, Option<String>)>,
    provider_version_events: Receiver<(ProviderKind, Option<String>)>,
    /// Providers with a version probe in flight, so a re-detect cannot stack
    /// a second subprocess on one that has not answered.
    provider_version_probes_pending: HashSet<ProviderKind>,
    /// Fast provider detection results from the daemon, including its cached
    /// model catalog. Live discovery revalidates these probes afterward.
    provider_detection_tx: Sender<ProviderProbe>,
    provider_detection_events: Receiver<ProviderProbe>,
    /// Providers the running re-detection has not answered for yet; empty
    /// means no re-detection is in flight.
    provider_detection_remaining: usize,
    /// Agent Profile registry snapshot from the daemon (`ListAgentProfiles`),
    /// ordered by priority. Empty until the Providers page loads it; rows
    /// fall back to `ProviderKind::ALL` order with settings-backed toggles
    /// while empty, so a slow or unreachable daemon never blanks the page.
    agent_profiles: Vec<padu_client::agent_profile::AgentProfile>,
    /// Whether an agent-profile fetch is in flight.
    agent_profiles_pending: bool,
    /// Generation used to discard stale profile fetches and mutations.
    agent_profiles_generation: u64,
    /// The current lifecycle/operation state of Antigravity ACP (install, auth, logout, remove).
    pub(crate) agy_action: AgyActionState,
    /// Whether the current Agy ACP credential is authenticated.
    pub(crate) agy_authenticated: bool,
    /// Google account identity reported with the Agy auth status, when the
    /// local credential exposes one. `None` hides the settings account row.
    pub(crate) agy_account: Option<String>,
    /// Whether an asynchronous Agy auth-status check is in flight.
    pub(crate) agy_auth_checking: bool,
    /// Generation used to discard stale Agy auth-status results.
    pub(crate) agy_auth_check_generation: u64,
    /// Latest daemon-reported Agy download percentage.
    pub(crate) agy_install_percent: u8,
    /// The latest OAuth sign-in URL emitted by the ACP server (for copy-to-clipboard fallback).
    pub(crate) agy_auth_url: Option<String>,
    agy_install_progress_events: Receiver<(ProviderKind, String, u8)>,
    agy_auth_url_events: Receiver<(ProviderKind, String)>,
    /// When provider detection last completed, for the page's "Checked" label.
    provider_detection_checked_at: Option<Instant>,
    /// The provider row expanded on the Providers page, if any. The binary
    /// override input below edits this provider's entry.
    expanded_provider_settings: Option<ProviderKind>,
    provider_path_input: Entity<TextInput>,
    computer_permissions: ComputerPermissions,
    computer_permission_tx: Sender<Result<ComputerPermissions, String>>,
    computer_permission_events: Receiver<Result<ComputerPermissions, String>>,
    computer_permission_request_pending: bool,
    /// Account rate-limit meters per provider, fetched off-thread (Claude,
    /// Codex, and OpenCode Go over HTTPS; Grok through a stdio probe) and
    /// refreshed live by Codex's own stream. Frames read only this snapshot.
    plan_usage: HashMap<ProviderKind, crate::usage::PlanUsage>,
    /// Why a provider's last fetch failed, kept alongside stale data for the
    /// meter's tooltip. Cleared by that provider's next success.
    plan_usage_error: HashMap<ProviderKind, String>,
    plan_usage_tx: Sender<(
        ProviderKind,
        Result<Option<crate::usage::PlanUsage>, String>,
    )>,
    plan_usage_events: Receiver<(
        ProviderKind,
        Result<Option<crate::usage::PlanUsage>, String>,
    )>,
    plan_usage_pending: HashSet<ProviderKind>,
    /// Fetchable providers with no matching account credential. Unlike a
    /// request failure, this hides the plan section until a later refresh
    /// discovers a newly configured account.
    plan_usage_unconfigured: HashSet<ProviderKind>,
    /// When each provider's last fetch settled, successful or not — the
    /// refresh backoff measures from here.
    plan_usage_checked_at: HashMap<ProviderKind, Instant>,
    /// Providers whose turn settled since the last fetch, so the meters have
    /// moved.
    plan_usage_stale: HashSet<ProviderKind>,
    /// The settings Usage page's snapshot: historical token/cost usage
    /// scanned from provider transcripts off-thread. Frames read only this.
    usage_history: Option<crate::usage_history::UsageHistory>,
    /// The window a scan is currently in flight for, so a repeat request for
    /// the same window coalesces while a changed window supersedes it.
    usage_history_pending_for: Option<crate::usage_history::UsageWindow>,
    /// Bumped per scan; a result from a superseded scan is discarded.
    usage_history_generation: u64,
    /// When the current snapshot landed, for the reopen-staleness check.
    usage_history_scanned_at: Option<Instant>,
    usage_view: UsageViewMode,
    /// The selected window for the daily and project views; the statement
    /// view fixes its own.
    usage_window: crate::usage_history::UsageWindow,
    usage_metric: UsageMetric,
    usage_breakdown: UsageBreakdown,
    /// Scroll position of the monthly statement card, which scrolls
    /// internally like the projects card so the two list views feel alike.
    usage_months_scroll: ScrollHandle,
    usage_months_scrollbar: Rc<ScrollbarState>,
    /// Filter query over the Usage page's project rows.
    usage_project_filter: Entity<TextInput>,
    /// Virtualized list over the filtered project rows, so only visible rows
    /// build elements no matter how many working directories have usage.
    usage_projects_list: ListState,
    usage_projects_scrollbar: Rc<ScrollbarState>,
    /// Indices into `usage_history.projects` the filter leaves visible — the
    /// row builder reads only this.
    usage_projects_rows: RefCell<Vec<usize>>,
    /// `(peak value, rank-by-cost)` for the visible rows' bars, refreshed
    /// once per frame rather than per row.
    usage_projects_scale: Cell<(f64, bool)>,
    /// Hovered or keyboard-selected day index on the Usage page's chart.
    usage_chart_hover: Option<usize>,
    /// The chart plot's window bounds, written during paint so the mouse-move
    /// handler can map positions to day indices.
    usage_chart_bounds: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    computer_use_app_icons: RefCell<HashMap<String, Option<std::sync::Arc<gpui::Image>>>>,
    computer_use_app_icon_loads: RefCell<HashSet<String>>,
    /// Installed folder-capable apps for the header's "open project in"
    /// control, icons included, resolved once at launch on the background
    /// executor. Render only reads this; empty means not resolved yet (or
    /// nothing to offer) and hides the control.
    open_in_apps: Rc<Vec<crate::platform::ExternalApp>>,
    /// Project-script configs (`padu.json` / `t3.json`) per project path, read
    /// through the daemon. Render only reads this map; a miss starts one fetch
    /// on the background executor.
    cached_file_scripts: std::collections::HashMap<
        std::path::PathBuf,
        (Vec<crate::app::project_actions::FileScript>, &'static str),
    >,
    /// Project paths whose script config is mid-fetch, so a header that draws
    /// again before the answer cannot queue another daemon read every frame.
    pending_file_scripts: RefCell<HashSet<PathBuf>>,
    model_picker_tab: ModelPickerTab,
    /// Keyboard cursor over the model picker's filtered rows. `None` means the
    /// keyboard has not moved yet, so `enter` takes the first row.
    model_picker_highlight: Option<usize>,
    model_picker_scroll: ScrollHandle,
    model_picker_scrollbar: Rc<ScrollbarState>,
    /// Focus for the picker's no-providers state. The panel takes focus on
    /// open so `escape` has a focused descendant to dispatch up from, and
    /// normally that is the filter field — which the empty state does not
    /// draw, so its one button holds focus instead.
    model_picker_empty_focus: FocusHandle,
    branch_search: Entity<TextInput>,
    branch_create_input: Entity<TextInput>,
    branch_picker_mode: BranchPickerMode,
    /// Keyboard cursor over the branch picker's enabled actions. Disabled
    /// rows remain visible but never enter this index.
    branch_picker_highlight: Option<usize>,
    branch_picker_list_state: ListState,
    branch_picker_row_cache: RefCell<Vec<crate::git_branch::BranchEntry>>,
    /// Git subprocess results per concrete workspace path. Render only reads
    /// this in-memory cache; misses are fulfilled on the background executor.
    branch_snapshots: QueryCache<PathBuf, Result<Option<BranchSnapshot>, String>>,
    /// Stale-while-revalidate value for the selected path, avoiding label
    /// flicker when app activation invalidates the query.
    visible_branch_snapshot: Option<(PathBuf, BranchSnapshot)>,
    /// Mirrors the last `InspectBranches` outcome for the visible workspace so
    /// `&self` render paths can separate "not a repository" from "not fetched
    /// yet" and from "Git could not run". A plain option, because the
    /// `QueryCache` backing the fetch needs `&mut self` to read.
    visible_workspace_repo_status: Option<(PathBuf, WorkspaceRepoStatus)>,
    branch_operation_pending: bool,
    /// Window-modal Git commit/push UI. Its repository snapshot is filled
    /// off-thread; frames only read this in-memory value.
    commit_dialog: Option<dialogs::commit::CommitDialogState>,
    confirm_dialog: Option<dialogs::confirm::ConfirmDialogState>,
    goal_dialog: Option<dialogs::goal::GoalDialogState>,
    goal_dialog_request: Option<dialogs::goal::GoalDialogRequest>,
    host_dialog: Option<dialogs::host::HostDialogState>,
    host_dialog_request: Option<dialogs::host::HostDialogRequest>,
    project_action_dialog: Option<dialogs::project_action::ProjectActionDialogState>,
    project_action_dialog_request: Option<dialogs::project_action::ProjectActionDialogRequest>,
    /// Live transports (SSH relays, Cloudflare tunnels) keyed by host id.
    /// Started when a remote host is provisioned or activated, torn down on
    /// host switch and on app shutdown.
    host_transports: padu_client::transport::TransportRegistry,
    host_switch_pending: bool,
    host_switch_generation: u64,
    onboarding: onboarding::OnboardingState,
    /// Post-update release notes. `Some` while the modal is open; the
    /// full-width sidebar button shows while the persisted last-seen
    /// version differs from the running version.
    whats_new: Option<whats_new::WhatsNewState>,
    /// Goal operations accepted before the session's runtime exists. Goals
    /// attach to the provider thread, not to any turn, so `/goal` on a fresh
    /// task starts the provider and these drain once it installs.
    pending_goal_operations: HashMap<Uuid, Vec<crate::model::GoalOperation>>,
    /// Sessions whose runtime is being started by a goal operation rather
    /// than a submission. Submissions queue behind this instead of racing a
    /// second provider process into existence.
    goal_runtime_starts: HashSet<Uuid>,
    /// When each session's goal accounting was last reported. The chip adds
    /// the wall clock since then while an active goal's turn runs, so elapsed
    /// pursuit time ticks live the way the Codex CLI shows it.
    goal_observed_at: HashMap<Uuid, Instant>,
    /// Commit-message generation and Git mutation outlive the modal that
    /// started them. Keeping the operation on the app also lets every
    /// Environment surface reflect and gate the same in-flight action.
    commit_operation: Option<dialogs::commit::CommitOperationState>,
    /// Slash commands discovered per (provider, project root, CLI override).
    /// Filesystem and CLI probes live off the UI thread; frames read this cache.
    slash_commands: QueryCache<(ProviderKind, PathBuf, Option<String>), Vec<SlashCommand>>,
    /// The merged command list the autocomplete popup draws, and the key it
    /// was built for — a stale key means "no commands", never another
    /// provider's list.
    slash_command_index: Rc<Vec<SlashCommand>>,
    slash_command_index_key: Option<(ProviderKind, PathBuf, Option<String>)>,
    slash_command_index_loading: bool,
    /// Workspace file index per project root, for `@` mentions.
    mention_files: QueryCache<PathBuf, Vec<FileEntry>>,
    mention_file_index: Rc<Vec<FileEntry>>,
    mention_file_index_path: Option<PathBuf>,
    mention_file_index_loading: bool,
    /// Set when a driver reports its command registry mid-drain; the drain
    /// has no `Context` to rebuild the drawn index itself.
    composer_sources_stale: bool,
    composer_autocomplete: autocomplete::AutocompleteUi,
    /// Files dropped onto the composer, drawn as chips above the input and
    /// drained into the next submission.
    composer_attachments: Vec<ComposerAttachment>,
    /// Immutable note snapshots selected with `/note`, drained into the next submission.
    composer_embedded_notes: Vec<padu_protocol::notes::EmbeddedNote>,
    /// Window-modal expansion of an image attachment. The path is already
    /// cached attachment metadata; render never probes the filesystem.
    image_preview: Option<image_preview::ImagePreviewState>,
    image_preview_generation: u64,
    note_preview: Option<note_preview::NotePreviewState>,
    note_preview_generation: u64,
    /// In-memory GPUI images for daemon-owned bytes. A missing entry schedules
    /// one background fetch only when a visible row asks to render it; the
    /// desktop never creates another attachment file.
    remote_images: RefCell<HashMap<String, RemoteImageState>>,
    conversation_background_image: RefCell<Option<Arc<gpui::Image>>>,
    conversation_background_raw: RefCell<Option<(gpui::ImageFormat, Arc<Vec<u8>>)>>,
    #[allow(dead_code)]
    conversation_background_cache:
        RefCell<HashMap<padu_client::persistence::ConversationBackgroundEffect, Arc<gpui::Image>>>,
    conversation_background_generation: Cell<u64>,
    /// Coalesced edge trigger for provider and background result queues. The
    /// payloads stay in their typed channels; this channel only wakes the UI.
    event_wake_tx: smol::channel::Sender<()>,
    task_state_sync_tx: Sender<Result<RemoteTaskStateSnapshot, String>>,
    task_state_sync_events: Receiver<Result<RemoteTaskStateSnapshot, String>>,
    runtimes: HashMap<Uuid, SessionRuntime>,
    runtime_attach_pending: HashSet<Uuid>,
    runtime_attach_misses: HashMap<Uuid, u8>,
    /// Provider-neutral session work which may remain live after a turn ends.
    /// Runtime-only by design: providers reconcile their authoritative state
    /// when the resident transport reconnects.
    background_work: HashMap<Uuid, BackgroundWorkRegistry>,
    last_background_work_tick: Instant,
    /// Accepted submissions still creating their workspace/checkpoint, or an
    /// edited past message still rewinding its workspace and provider. The
    /// session is busy immediately, while the composer draws a spinner until
    /// the non-cancellable preparation is complete.
    submission_preparations: HashSet<Uuid>,
    /// First Escape press for the current turn. A matching second press stops
    /// the response; otherwise this returns to the ordinary Stop icon after a
    /// short timeout.
    escape_stop_confirmation: EscapeStopConfirmation,
    /// Response fork target per source session while its provider-native
    /// branch and Git checkpoint refs are being prepared off the UI thread.
    /// A source can have only one in flight because Pi temporarily changes
    /// its resident session while producing a branch.
    response_fork_preparations: HashMap<Uuid, usize>,
    /// Sessions whose just-settled turn should start the next queued
    /// follow-up. The request stays here until the ending checkpoint lands, so
    /// the next provider cannot edit the worktree while that snapshot is still
    /// being collected; it then reuses the runtime after the event drain has
    /// re-inserted it.
    pending_queue_drains: Vec<Uuid>,
    stream_state_dirty: bool,
    last_stream_save: Instant,
    /// Monotonic access recency per hydrated session for LRU detail eviction.
    session_detail_lru: HashMap<Uuid, u64>,
    session_detail_tick: u64,
    /// User expansion overrides keyed by persisted transcript block index.
    activities_expanded: HashMap<usize, bool>,
    /// Activity groups the user has reopened past the four-row preview. Runtime
    /// only, like the other transcript disclosures.
    activities_show_all: HashSet<usize>,
    /// Per-item disclosure overrides. Reasoning starts open while live; tool
    /// details start closed, so the stored bool must preserve either choice.
    expanded_activity_items: HashMap<Uuid, bool>,
    /// Settled turns whose folded work the user has reopened.
    expanded_turns: HashSet<Uuid>,
    /// Per-response file cards the user expanded beyond their three-file
    /// preview. Runtime-only, like the other transcript disclosures.
    expanded_changed_files: HashSet<Uuid>,
    /// Stable focus identities for controls inside virtualized transcript and
    /// diff rows. Recreating a handle on every row build would drop keyboard
    /// focus whenever GPUI re-renders the list.
    transcript_control_focuses: RefCell<HashMap<String, FocusHandle>>,
    session_navigation: SessionNavigation,
    /// Sidebar task currently showing its inline rename field.
    session_rename: Option<Uuid>,
    /// One stable field reused across sidebar rows so virtualization never
    /// replaces the focused editor while a rename is in progress.
    session_rename_input: Entity<TextInput>,
    /// Groups the user has folded in either sidebar view. This is
    /// intentionally runtime-only, like transcript disclosure state.
    sidebar_collapsed_groups: HashSet<SidebarGroup>,
    /// Number of older sessions revealed inside each project section. This is
    /// runtime-only so every launch starts with the recent three-day view.
    sidebar_project_reveal_counts: HashMap<SidebarGroup, usize>,
    /// Stable keyboard focus for each virtualized sidebar group header.
    sidebar_group_header_focuses: RefCell<HashMap<SidebarGroup, FocusHandle>>,
    /// Stable keyboard focus for each project's "new task" action in the
    /// sidebar header.
    sidebar_project_new_task_focuses: RefCell<HashMap<Uuid, FocusHandle>>,
    /// Stable keyboard focus for each virtualized project-history reveal row.
    sidebar_show_more_focuses: RefCell<HashMap<SidebarGroup, FocusHandle>>,
    /// Stable keyboard focus for each virtualized sidebar session row.
    sidebar_session_focuses: RefCell<HashMap<Uuid, FocusHandle>>,
    sidebar_visible: bool,
    sidebar_width: f32,
    right_panel_visible: bool,
    right_panel_width: f32,
    /// Fullscreen surface mode: the right panel takes the transcript column
    /// as well as its dock, with Conversation as a switchable tab. Per
    /// session, never persisted to disk — a relaunch always starts docked.
    right_panel_fullscreen: bool,
    /// While fullscreen, whether the Conversation tab (transcript + composer)
    /// is shown instead of the active surface.
    right_panel_fullscreen_conversation: bool,
    /// The show/hide slide each panel is in the middle of, if any. Driven by
    /// hand from `render` (see [`motion::WidthTween`]) because the width these
    /// produce is what the transcript column between them is laid out against.
    sidebar_slide: Option<motion::WidthTween>,
    right_panel_slide: Option<motion::WidthTween>,
    /// Width each panel actually occupied in the last frame — where a toggle
    /// starts its slide from, and what the transcript measures itself against
    /// while one is running.
    sidebar_rendered_width: f32,
    right_panel_rendered_width: f32,
    fps_counter_visible: bool,
    panel_resize_drag: Option<PanelResizeDrag>,
    /// User-adjustable cap for the auto-growing composer, in authored pixels.
    composer_max_height: f32,
    composer_resize_drag: Option<ComposerResizeDrag>,
    composer_resize_focus: FocusHandle,
    right_panel_session_states: HashMap<Uuid, RightPanelSessionState>,
    right_panel_surfaces: Vec<RightPanelSurface>,
    right_panel_active_surface: Option<usize>,
    right_panel_tabs_scroll_handle: ScrollHandle,
    right_panel_files_scroll_handle: ScrollHandle,
    right_panel_files_scrollbar: Rc<ScrollbarState>,
    right_panel_diff_filter: Entity<TextInput>,
    /// Unified diff rows and changed-file tree rows are independently
    /// virtualized. Large generated patches stay proportional to what is on
    /// screen rather than the size of the repository change.
    right_panel_diff_list_state: ListState,
    right_panel_diff_scrollbar: Rc<ScrollbarState>,
    /// Horizontal pan for the Review diff while code word wrap is off. The
    /// vertical `list` above owns vertical scrolling; this moves the whole
    /// panel sideways so every row stays aligned.
    right_panel_diff_h_scroll_handle: ScrollHandle,
    right_panel_diff_h_scrollbar: Rc<ScrollbarState>,
    /// Selection spans and visible glyph geometry for the Review surface.
    /// Kept separate from the transcript because both surfaces paint at once.
    right_panel_diff_selection: TranscriptSelection,
    right_panel_diff_tree_list_state: ListState,
    right_panel_diff_tree_scrollbar: Rc<ScrollbarState>,
    right_panel_editor_scroll_handle: ScrollHandle,
    right_panel_editor_scrollbar: Rc<ScrollbarState>,
    /// Horizontal pan for the file editor's text column while word wrap is
    /// off. The line-number gutter stays outside it, so numbers never move.
    right_panel_editor_h_scroll_handle: ScrollHandle,
    right_panel_editor_h_scrollbar: Rc<ScrollbarState>,
    /// Rendered-markdown preview of the visible file editor, cached per path
    /// the way `skills_detail_markdown` caches the skill document.
    file_preview_markdown: RefCell<Option<(String, MarkdownView)>>,
    file_preview_selection: TranscriptSelection,
    file_preview_scroll_handle: ScrollHandle,
    file_preview_scrollbar: Rc<ScrollbarState>,
    notes_editor_scroll_handle: ScrollHandle,
    notes_editor_scrollbar: Rc<ScrollbarState>,
    right_panel_pending_tab_reveal: Option<usize>,
    right_panel_pending_terminal_focus: Option<Uuid>,
    right_panel_expanded_paths: HashSet<PathBuf>,
    right_panel_show_hidden_files: bool,

    right_panel_inline_file_operation: Option<right_panel::InlineFileOperation>,
    right_panel_files_selected_path: Option<String>,
    pub(crate) right_panel_files_cursor: Option<usize>,
    right_panel_file_tree_width: f32,
    right_panel_file_editors: HashMap<String, RightPanelFileEditor>,
    /// Last file whose editor had caret following re-armed. File editors
    /// share one horizontal scroll handle, so switching files must reset
    /// the returning editor's reconciliation state (see input.rs).
    right_panel_files_reconciled_path: Option<String>,
    /// Find-and-replace over the visible file editor. Created on first use of
    /// the primary find shortcut and kept for the window's lifetime so the
    /// query and toggles survive closing the bar; `open` says whether it shows.
    file_search: Option<file_search::FileSearch>,
    right_panel_diff_source: ReviewDiffSource,
    right_panel_diff_snapshot: Option<Arc<ReviewDiffSnapshot>>,
    right_panel_diff_loading: bool,
    right_panel_diff_error: Option<String>,
    right_panel_diff_generation: u64,
    right_panel_diff_selected_file: Option<usize>,
    right_panel_diff_expanded_paths: HashSet<String>,
    right_panel_diff_collapsed_files: HashSet<usize>,
    right_panel_diff_visible_lines: Vec<usize>,
    right_panel_diff_file_layout: right_panel::DiffFileLayout,
    right_panel_diff_files_visible: bool,
    right_panel_diff_tree_rows: RefCell<Vec<right_panel::ReviewDiffTreeRow>>,
    right_panel_diff_tree_cursor: Option<usize>,
    /// The working tree as currently drawn. Held so a refresh can redraw the
    /// previous listing instead of blanking the panel.
    right_panel_working_tree: Vec<right_panel::WorkingTreeEntry>,
    /// Working tree per project path. Walking it is filesystem I/O and must
    /// never happen in a frame.
    working_trees: QueryCache<PathBuf, Vec<right_panel::WorkingTreeEntry>>,
    /// Set when a turn finishes; the drain loop drops the workspace queries,
    /// since the event handler has no `Context` to refresh them itself.
    workspace_queries_stale: bool,
    right_panel_terminals: HashMap<Uuid, Entity<TerminalView>>,
    pub(crate) right_panel_browsers: HashMap<Uuid, Entity<BrowserView>>,
    /// A Browser surface was just opened; the next right panel render moves
    /// focus into its address bar.
    right_panel_pending_browser_focus: Option<Uuid>,
    pub(crate) right_panel_pending_browser_urls: HashMap<Uuid, String>,
    pub(crate) right_panel_add_menu: bezel::ui::context_menu::ContextMenu<Self>,
    pub(crate) right_panel_files_menu:
        bezel::ui::context_menu::ContextMenu<Self, crate::app::right_panel::RightPanelFilesMenuKey>,
    pub(crate) sidebar_session_menu: bezel::ui::context_menu::ContextMenu<Self, Uuid>,
    pub(crate) chat_message_menu: bezel::ui::context_menu::ContextMenu<Self, Uuid>,
    pub(crate) right_panel_tab_reorder:
        bezel::ui::tabs::Reorder<crate::app::right_panel::RightPanelTabId>,
    _keystroke_interceptor: Option<gpui::Subscription>,
    /// GPUI is compositing deferred draws on a plane above native views, so
    /// menus render over the live webview and no snapshot occlusion is needed.
    /// When the overlay could not be enabled, the browser falls back to
    /// swapping in frozen page pixels while an overlay is open.
    scene_overlay_enabled: bool,
    settings_page: Option<SettingsPage>,
    workspace_page: WorkspacePage,
    workspace_navigation: WorkspaceNavigation,
    /// Cached notification permission status, refreshed when the Notifications
    /// page is opened and after permission is requested.
    notification_permission: crate::platform::NotificationPermissionStatus,

    /// Cached project Notes state. Loading and mutations are performed through
    /// daemon RPCs off the UI thread; render only reads this snapshot.
    notes: Vec<notes::Note>,
    notes_selected: usize,
    notes_title: Entity<TextInput>,
    notes_body: Entity<bezel_editor::Editor>,
    notes_code_body: Entity<TextInput>,
    notes_search: Entity<TextInput>,
    notes_tags: Entity<TextInput>,
    notes_tags_list: Vec<String>,
    notes_layout: notes::NotesLayout,
    notes_turn_open: bool,
    notes_list_collapsed: bool,
    notes_heading_indicator_visible: bool,
    notes_heading_rail: Entity<notes::NotesHeadingRail>,
    notes_heading_rail_reset_generation: Cell<u64>,
    notes_headings_cache: RefCell<Rc<Vec<notes::NoteHeadingItem>>>,
    notes_headings_fingerprint: Cell<Option<u64>>,
    notes_split_ratio: f32,
    notes_save_generation: u64,
    notes_loaded: bool,
    notes_load_pending: bool,
    /// Bumped per daemon load; a completion from a superseded request is
    /// discarded so a stale project's notes cannot replace the current set.
    notes_load_generation: u64,
    /// Bumped whenever the in-memory note set changes shape or content.
    notes_data_generation: u64,
    /// Filtered note indices for the Notes list, rebuilt only when the search
    /// query or the note set changes instead of every frame.
    notes_filtered: RefCell<Vec<usize>>,
    notes_filtered_query: String,
    notes_filtered_generation: u64,
    notes_visible_limit: usize,
    notes_filtered_total: usize,
    notes_loading_more: bool,
    notes_body_load_generation: u64,
    /// Virtualized Notes list and its scrollbar, mirroring the sidebar pattern
    /// so frame work stays proportional to the visible rows.
    notes_list_state: ListState,
    notes_scrollbar: Rc<ScrollbarState>,
    board_tasks: Vec<padu_client::kanban::TaskSummary>,
    board_loaded: bool,
    board_load_pending: bool,
    board_load_generation: u64,
    board_filter_project: Option<Uuid>,
    board_filter_agent: Option<ProviderKind>,
    board_filter_needs_attention: bool,
    board_filter_sync_failed: bool,
    board_search: Entity<TextInput>,
    board_selected_task_id: Option<Uuid>,
    board_hydrated_task: Option<padu_client::kanban::Task>,
    board_new_task_modal_open: bool,
    board_new_task_project_id: Option<Uuid>,
    board_new_task_title: Entity<TextInput>,
    board_new_task_description: Entity<bezel_editor::Editor>,
    board_new_task_turn_open: bool,
    board_new_task_agent: Option<ProviderKind>,
    board_new_task_model: Option<String>,
    #[allow(dead_code)]
    board_new_task_cancel_focus: FocusHandle,
    board_new_task_preview: bool,
    board_edit_title: Entity<TextInput>,
    board_edit_description: Entity<bezel_editor::Editor>,
    board_edit_turn_open: bool,
    board_edit_labels: Entity<TextInput>,
    board_edit_labels_list: Vec<String>,
    board_edit_agent: Option<ProviderKind>,
    board_edit_saving: bool,
    #[allow(dead_code)]
    board_edit_preview: bool,
    #[allow(dead_code)]
    board_markdown_preview: RefCell<MarkdownView>,
    board_collapsed_columns: std::collections::HashSet<padu_client::kanban::TaskStatus>,
    card_updated_events: Receiver<Uuid>,
    /// The Settings page's library snapshot, scanned off-thread. Frames read
    /// only this; `None` means the first scan has not landed yet.
    skills_catalog: Option<Rc<crate::skills::SkillsCatalog>>,
    /// Bumped per scan; a result from a superseded scan is discarded.
    skills_scan_generation: u64,
    skills_scan_pending: bool,
    /// When the current catalog landed, for the reopen-staleness check.
    skills_scanned_at: Option<Instant>,
    /// Filter query over the Skills page's rows.
    skills_search: Entity<TextInput>,
    /// Virtualized list over the filtered skill rows.
    skills_list_state: ListState,
    skills_scrollbar: Rc<ScrollbarState>,
    /// The rows the list currently draws — sections and catalog indices —
    /// refreshed once per frame rather than per row.
    skills_rows: RefCell<Vec<settings::SkillsRow>>,
    /// The skill directory the detail pane shows. `None` falls back to the
    /// first visible row, so the pane never opens empty.
    skills_selected: Option<PathBuf>,
    /// Parsed markdown for the selected skill's document, keyed by the skill
    /// directory it was built from. One entry: only one detail shows at once.
    skills_detail_markdown: RefCell<Option<(PathBuf, MarkdownView)>>,
    /// Text selection over the detail pane's rendered document. Its own
    /// registry, like the toast's, so it can never join a drag to another
    /// surface's text.
    skills_selection: TranscriptSelection,
    /// Scroll position of the detail pane, tracked so it can draw a
    /// scrollbar and land at the top when the selection moves.
    skills_detail_scroll: ScrollHandle,
    skills_detail_scrollbar: Rc<ScrollbarState>,
    /// Source the list is narrowed to; `None` shows every ecosystem.
    skills_source_filter: Option<crate::skills::SkillSource>,
    /// The skill directory whose delete button is armed for its confirming
    /// second click.
    skills_delete_arming: Option<PathBuf>,
    /// Scroll position of the settings content column, tracked so the pane
    /// can draw a scrollbar and mark the titlebar boundary once content
    /// slides under it.
    settings_scroll: ScrollHandle,
    settings_scrollbar: Rc<ScrollbarState>,
    header_drag_armed: bool,
    toast: Option<ToastState>,
    toast_generation: u64,
    copied_control_feedback: HashMap<String, u64>,
    copied_control_generation: u64,
    copied_message_feedback: HashMap<Uuid, u64>,
    copied_message_generation: u64,
    copied_activity_feedback: HashMap<(Uuid, ActivityDisclosureSectionKind), u64>,
    copied_activity_generation: u64,
    message_edit: Option<MessageEdit>,
    transcript_rows: ListState,
    /// Active turns use top alignment so row remeasurement cannot invoke the
    /// bottom-aligned list's implicit pin and displace the sent-message anchor.
    anchored_transcript_rows: ListState,
    /// Virtualized list backing the sidebar session history, so only visible
    /// rows are built and laid out regardless of how many sessions exist.
    sidebar_list_state: ListState,
    sidebar_scrollbar: Rc<ScrollbarState>,
    /// Snapshot of the sidebar rows the list state currently corresponds to.
    sidebar_row_cache: RefCell<Vec<SidebarRow>>,
    /// Fingerprint + snapshot pair backing `sidebar_rows_cached`.
    sidebar_rows_fingerprint: Cell<Option<u64>>,
    sidebar_rows_snapshot: RefCell<Rc<Vec<SidebarRow>>>,
    /// Branch labels for ordinary local project paths, resolved together on a
    /// background executor so sidebar rows only read memory.
    sidebar_branch_labels: RefCell<HashMap<PathBuf, SharedString>>,
    sidebar_branch_scan_fingerprint: Cell<Option<u64>>,
    sidebar_branch_scan_generation: Cell<u64>,
    transcript_row_kinds: RefCell<Vec<TranscriptRowKind>>,
    /// Fingerprint of the transcript inputs `transcript_row_kinds` was folded
    /// from, so an unchanged transcript costs nothing on a frame. `None` until
    /// the first fold. See `transcript_rows_fingerprint`.
    transcript_row_kinds_fingerprint: Cell<Option<u64>>,
    /// The navigation rail's turn list, shared by `Rc` so a frame hands the
    /// rail a pointer instead of re-extracting every turn's snippets. Rebuilt
    /// by `navigation_turns` when the row-kinds fingerprint moves.
    transcript_navigation_turns: RefCell<Rc<Vec<TranscriptNavigationTurn>>>,
    /// The row-kinds fingerprint `transcript_navigation_turns` was built from.
    transcript_navigation_turns_fingerprint: Cell<Option<u64>>,
    /// Response-footer copy content and completion time per message index,
    /// rebuilt when the row-kinds fingerprint moves. The row builder asks for
    /// every visible row on every frame, and the underlying turn walk and
    /// answer join are O(session). Footers exist only for settled turns,
    /// whose parts are immutable, and settling moves the fingerprint.
    assistant_footer_cache: RefCell<HashMap<usize, (Option<SharedString>, Option<u64>)>>,
    /// The row-kinds fingerprint `assistant_footer_cache` was built under.
    assistant_footer_fingerprint: Cell<Option<u64>>,
    /// The response row currently under the pointer. Response footers are
    /// separate virtual-list rows, so GPUI's ancestor-scoped `group_hover`
    /// cannot reveal them when a sibling response row is hovered.
    hovered_response_row: Option<(Uuid, TranscriptRowKind)>,
    /// Checkpoint-ref existence per (session, retained turn count), filled by
    /// `prefetch_checkpoint_refs` on the background executor. Rows read only
    /// this cache: resolving a ref forks a `git` subprocess, which must stay
    /// off the frame path.
    checkpoint_ref_cache: RefCell<HashMap<(Uuid, usize), bool>>,
    /// Bumped whenever checkpoint refs may have changed. A prefetch launched
    /// under an older generation is stale and discarded on arrival.
    checkpoint_ref_generation: Cell<u64>,
    /// The (session, generation) the latest scheduled prefetch covers.
    checkpoint_ref_prefetch: Cell<Option<(Uuid, u64)>>,
    /// Turn checkpoints asked for but not started yet.
    ///
    /// `capture_turn` is upwards of ten `git` invocations, one of them a
    /// `git add -A` over the whole worktree, and the driver-event drain that
    /// asks for it shares the UI thread with rendering. Requests queue here and
    /// `start_pending_checkpoint_captures` runs them on the background executor.
    pending_checkpoint_captures: Vec<PendingCheckpointCapture>,
    /// The (session, turn) captures currently running, so a repeated request —
    /// a turn that finishes while its own capture is still going — does not
    /// fork a second `git add -A` over the same worktree.
    checkpoint_captures_in_flight: HashSet<(Uuid, usize)>,
    /// Clock for the idle-session sweep, so the check costs one comparison per
    /// frame instead of a scan.
    last_idle_session_sweep: Instant,
    transcript_anchor: Cell<Option<TranscriptAnchor>>,
    transcript_anchor_end_space: Rc<Cell<Pixels>>,
    transcript_anchor_following: Rc<Cell<bool>>,
    /// A wheel scroll has landed and where it came to rest is not classified
    /// yet. The first frame that can measure the tail consumes this and
    /// re-engages following when the reader scrolled back onto it; a frame that
    /// cannot measure the tail leaves it set, so a stream remeasure cannot
    /// swallow the re-engage.
    transcript_tail_recheck: Rc<Cell<bool>>,
    transcript_is_scrolled: Rc<Cell<bool>>,
    /// Last decided visibility of the scroll-to-tail affordance. The tail's
    /// position is unknowable on the frames a stream commit remeasures it, and
    /// those arrive at commit cadence — deciding "show" from that silence
    /// strobes the button against the frames in between.
    transcript_scroll_to_bottom_visible: Cell<bool>,
    /// Whether the transcript's scrollbar thumb was held at the last frame, so
    /// render can notice a drag starting and ending.
    transcript_scrollbar_dragging: Cell<bool>,
    transcript_layout_width: Cell<Pixels>,
    /// Parsed markdown per assistant message, keeping each response's
    /// incremental parse and flattened blocks alive across frames.
    message_markdown: RefCell<HashMap<Uuid, MarkdownView>>,
    /// Parsed markdown for reasoning activities, keyed by stable activity id.
    activity_markdown: RefCell<HashMap<Uuid, MarkdownView>>,
    /// Byte offsets live reasoning peeks render from, slid forward as the
    /// thought grows; see `live_reasoning_window_start`.
    reasoning_window_starts: RefCell<HashMap<Uuid, usize>>,
    /// Independent capped viewports for expanded thoughts and command output.
    /// Keeping these stable preserves scroll position through virtualization.
    activity_scroll_viewports: RefCell<HashMap<Uuid, ActivityScrollViewport>>,
    /// Positioned, syntax-tokenized diff rows for expanded file-change
    /// activities. Built once when the activity is expanded and dropped when it
    /// collapses or its changes are replaced, so a frame only indexes rows.
    activity_diffs: RefCell<HashMap<Uuid, Rc<activity_diff::Diff>>>,
    /// Viewports for those diffs. Separate from `activity_scroll_viewports`
    /// because a failed edit shows both its diff and the error it returned.
    activity_diff_viewports: RefCell<HashMap<Uuid, ActivityScrollViewport>>,
    /// Syntax-highlighted disclosure text, keyed by activity and section, with
    /// the source and palette it was built from. An expanded file read or
    /// command output is re-lexed only when its own text or the theme changes,
    /// never once per frame.
    activity_section_flats: RefCell<
        HashMap<
            (Uuid, ActivityDisclosureSectionKind),
            (SharedString, MarkdownPalette, Rc<md::render::FlatText>),
        >,
    >,
    /// One allocation for every transcript markdown context to share. The
    /// callback knows about the active workspace; the renderer deliberately
    /// does not.
    markdown_link_handler: md::render::LinkHandler,
    /// Transcript-wide text selection, spanning messages and tool output.
    transcript_selection: TranscriptSelection,
    /// Programmatic focus for the transcript canvas. Clicking the transcript
    /// moves focus here so the shared find action can distinguish it from the
    /// right-panel file editor without putting the canvas in the tab order.
    transcript_focus: FocusHandle,
    /// Find-in-page state for the selected transcript, created lazily on the
    /// first primary-modifier F press.
    transcript_search: Option<transcript_search::TranscriptSearch>,
    /// Independent selection for the transient toast message. Keeping it out
    /// of the transcript registry prevents an overlay from joining a drag to
    /// whatever happens to be painted beneath it.
    toast_selection: TranscriptSelection,
    transcript_scrollbar: Rc<ScrollbarState>,
    /// Every menu site in the app, keyed by a stable id. Handles are created on
    /// first use and live as long as the window.
    menus: RefCell<HashMap<SharedString, ContextMenuHandle>>,
    navigation_rail: Entity<ConversationNavigationRail>,
    navigation_rail_reset_generation: Cell<u64>,
    /// Cached islands of the root view; see [`PaduPane`].
    header_pane: Entity<PaduPane>,
    composer_pane: Entity<PaduPane>,
    sidebar_pane: Entity<PaduPane>,
    /// Throttled live thinking excerpts for status-grouped sidebar rows, keyed
    /// by session id. Updated off the render path on a ~1 Hz cadence.
    sidebar_thinking_previews: RefCell<HashMap<Uuid, (Instant, Option<String>)>>,
    transcript_pane: Entity<PaduPane>,
    /// Virtualized transcript rows. Notified by root observation, not by the
    /// working-indicator pulse.
    transcript_body: Entity<PaduPane>,
    working_indicator: Entity<WorkingIndicator>,
    right_panel_pane: Entity<PaduPane>,
    notes_pane: Entity<PaduPane>,
    board_pane: Entity<PaduPane>,
    /// The unix second and target panes the pending time-label wake-up aims at,
    /// or `None` when none is armed. See `schedule_time_label_wake`.
    time_label_wake: Cell<Option<(u64, TimeLabelWakeTargets)>>,
    /// Bumped per (re)arm so a superseded wake-up discards itself.
    time_label_wake_generation: Cell<u64>,
    /// Live frames-per-second measurement for the header counter.
    fps_last_frame: Instant,
    fps_frame_count: u64,
    fps_value: u32,
}

mod activity_diff;
mod autocomplete;
mod background_work;
mod board;
mod branches;
mod command_palette;
mod components;
mod composer;
mod conversation_background;
pub(crate) mod dialogs;
mod drafts;
mod file_search;
mod image_preview;
mod note_preview;
mod notes;
mod notes_utils;
mod onboarding;
pub(crate) mod project_actions;
mod render;
pub(crate) mod right_panel;
mod runtime;
mod selection_toolbar;
mod sessions;
mod settings;
mod sidebar;
mod streaming;
mod task_switcher;
mod token_speed;
mod transcript;
mod transcript_search;
mod transcript_view;
mod usage_meter;
mod whats_new;
mod window_chrome;

pub use autocomplete::init as init_composer_autocomplete;
use background_work::{
    BackgroundWorkRegistry, work_kind_icon, work_status_color, work_status_label,
};
pub use command_palette::init as init_command_palette;
use components::*;
pub use dialogs::init as init_dialog_keys;
pub use image_preview::init as init_image_preview_keys;
pub use note_preview::init as init_note_preview_keys;
pub use onboarding::init as init_onboarding_keys;
pub use right_panel::init_diff_keys as init_right_panel_diff_keys;
pub use right_panel::init_files_keys as init_right_panel_files_keys;
pub use right_panel::{AddRightPanelTab, ToggleRightPanelAddMenu};
pub use settings::init as init_settings_keys;
pub use settings::init_skills_keys;
pub use sidebar::init as init_sidebar_keys;
use sidebar::{SidebarGroup, SidebarRow};
use streaming::*;
use transcript::*;
use transcript_view::{ConversationNavigationRail, WorkingIndicator};
pub use whats_new::init as init_whats_new_keys;

/// Collapse provider- or page-supplied text into a label that cannot contain
/// hard line breaks. GPUI's `truncate()` prevents wrapping, but explicit
/// newlines still produce multiple visual lines.
fn single_line_label(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct TimeLabelWakeTargets {
    working_indicator: bool,
    sidebar: bool,
    board: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TimeLabelWakePlan {
    delay_secs: u64,
    targets: TimeLabelWakeTargets,
}

fn session_has_running_turn(session: &AgentSession) -> bool {
    session.is_busy()
        && session
            .turns
            .last()
            .is_some_and(|turn| turn.status == TurnStatus::Running)
}

fn next_settled_time_label_change(sessions: &[AgentSession], now: u64) -> Option<u64> {
    let mut next: Option<u64> = None;
    for session in sessions {
        if let Some(last_reply_at) = session.last_reply_at {
            let elapsed = now.saturating_sub(last_reply_at);
            let step = match elapsed {
                0..=3_599 => 60,
                3_600..=86_399 => 3_600,
                _ => 86_400,
            };
            let remaining = (step - elapsed % step).max(1);
            next = Some(next.map_or(remaining, |next| next.min(remaining)));
        }
    }
    next
}

/// Seconds until any session's time label next changes value, or `None` when
/// no label is on the clock at all. A running turn's elapsed counter moves
/// every second; a settled reply's "5m"/"3h"/"2d" moves only at its unit
/// boundary, so the wake-up this feeds gets rarer as the history ages.
#[cfg(test)]
fn next_time_label_change(sessions: &[AgentSession], now: u64) -> Option<u64> {
    if sessions.iter().any(session_has_running_turn) {
        return Some(1);
    }
    next_settled_time_label_change(sessions, now)
}

/// Plan the next time-label wake-up and which panes actually display a label
/// that rolls over at that boundary.
///
/// Running-turn elapsed counters only appear in the selected conversation's
/// `working_indicator` (or `board_pane` on the Board page); sidebar rows hide
/// the time label while working. Targeting only those panes avoids fanning a
/// full-window root redraw out at 1 Hz during streaming or background runs.
fn next_time_label_wake(
    sessions: &[AgentSession],
    selected_session: Option<Uuid>,
    workspace_page: WorkspacePage,
    now: u64,
) -> Option<TimeLabelWakePlan> {
    let settled_delay = next_settled_time_label_change(sessions, now);
    let selected_running = selected_session.is_some_and(|selected_id| {
        sessions
            .iter()
            .find(|session| session.id == selected_id)
            .is_some_and(session_has_running_turn)
    });
    let working_1s = workspace_page == WorkspacePage::Conversation && selected_running;
    let board_1s =
        workspace_page == WorkspacePage::Board && sessions.iter().any(session_has_running_turn);

    if working_1s || board_1s {
        return Some(TimeLabelWakePlan {
            delay_secs: 1,
            targets: TimeLabelWakeTargets {
                working_indicator: working_1s,
                sidebar: settled_delay == Some(1),
                board: board_1s,
            },
        });
    }

    settled_delay.map(|delay_secs| TimeLabelWakePlan {
        delay_secs,
        targets: TimeLabelWakeTargets {
            working_indicator: false,
            sidebar: true,
            board: workspace_page == WorkspacePage::Board,
        },
    })
}

fn migrate_legacy_projectless_projects(
    state: &mut PersistedState,
    workspace: &padu_client::WorkspaceClient,
) -> (bool, Option<anyhow::Error>) {
    let legacy_indices = state
        .projects
        .iter()
        .enumerate()
        .filter_map(|(index, project)| {
            crate::projectless::needs_migration(&project.path).then_some(index)
        })
        .collect::<Vec<_>>();
    if legacy_indices.is_empty() {
        return (false, None);
    }

    let mut changed = false;
    for index in legacy_indices {
        let path = state.projects[index].path.clone();
        let response = workspace
            .request(padu_client::WorkspaceOperation::MigrateProjectlessWorkspace { path });
        let cwd = match response {
            Ok(padu_client::WorkspaceResult::ProjectlessWorkspace { cwd }) => cwd,
            Ok(_) => {
                return (
                    changed,
                    Some(anyhow::anyhow!(
                        "the daemon returned an invalid projectless response"
                    )),
                );
            }
            Err(error) => return (changed, Some(error)),
        };
        state.projects[index].name = Project::PROJECTLESS_NAME.to_owned();
        state.projects[index].path = cwd;
        changed = true;
    }
    (changed, None)
}

impl Padu {
    pub(crate) fn color_scheme(&self) -> ColorScheme {
        self.state
            .color_scheme
            .as_deref()
            .and_then(ColorScheme::parse)
            .unwrap_or_default()
    }

    /// Changes the primary workspace without allowing individual pages to
    /// duplicate route-reset logic. Page-local entities remain alive while
    /// another workspace is visible.
    fn navigate_workspace_page(&mut self, page: WorkspacePage, cx: &mut Context<Self>) {
        let left_settings = self.settings_page.take().is_some();
        if self.workspace_page == page {
            if left_settings {
                cx.notify();
            }
            return;
        }
        self.workspace_navigation.visit(self.workspace_page, page);
        self.workspace_page = page;
        if page == WorkspacePage::Notes {
            self.ensure_notes_loaded(cx);
        } else if page == WorkspacePage::Board {
            self.ensure_board_tasks_loaded(cx);
        }
        cx.notify();
    }

    fn navigate_workspace_page_back(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(page) = self.workspace_navigation.go_back(self.workspace_page) else {
            return false;
        };
        self.workspace_page = page;
        if page == WorkspacePage::Notes {
            self.ensure_notes_loaded(cx);
        } else if page == WorkspacePage::Board {
            self.ensure_board_tasks_loaded(cx);
        }
        cx.notify();
        true
    }

    fn navigate_workspace_page_forward(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(page) = self.workspace_navigation.go_forward(self.workspace_page) else {
            return false;
        };
        self.workspace_page = page;
        if page == WorkspacePage::Notes {
            self.ensure_notes_loaded(cx);
        } else if page == WorkspacePage::Board {
            self.ensure_board_tasks_loaded(cx);
        }
        cx.notify();
        true
    }

    fn updater_button_expanded(&self) -> bool {
        self.updater_button_hovered || self.updater_button_focused
    }

    fn begin_updater_button_animation(&mut self, cx: &mut Context<Self>) {
        self.updater_button_animation_from_width = self.updater_button_width.get();
        self.updater_button_animation_from_reveal = self.updater_button_label_reveal.get();
        self.updater_button_animation_generation = self
            .updater_button_animation_generation
            .wrapping_add(1)
            .max(1);
        cx.notify();
    }

    fn set_updater_button_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.updater_button_hovered == hovered {
            return;
        }
        let was_expanded = self.updater_button_expanded();
        self.updater_button_hovered = hovered;
        if was_expanded != self.updater_button_expanded() {
            self.begin_updater_button_animation(cx);
        }
    }

    fn set_updater_button_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.updater_button_focused == focused {
            return;
        }
        let was_expanded = self.updater_button_expanded();
        self.updater_button_focused = focused;
        if was_expanded != self.updater_button_expanded() {
            self.begin_updater_button_animation(cx);
        }
    }

    fn reset_updater_button_animation(&mut self) {
        self.updater_button_hovered = false;
        self.updater_button_focused = false;
        self.updater_button_width
            .set(UPDATER_BUTTON_COLLAPSED_WIDTH);
        self.updater_button_label_reveal.set(0.0);
        self.updater_button_animation_from_width = UPDATER_BUTTON_COLLAPSED_WIDTH;
        self.updater_button_animation_from_reveal = 0.0;
        self.updater_button_animation_generation = 0;
    }

    fn handle_updater_event(
        &mut self,
        event: crate::updater::UpdaterEvent,
        cx: &mut Context<Self>,
    ) {
        self.updater_checking = false;
        match event {
            crate::updater::UpdaterEvent::StatusChanged(status) => {
                self.updater_status = status;
                self.reset_updater_button_animation();
            }
            crate::updater::UpdaterEvent::UpToDate => {
                self.updater_status = crate::updater::UpdateStatus::Idle;
                self.reset_updater_button_animation();
                self.show_success_toast(tr!("updater.up_to_date"));
            }
            crate::updater::UpdaterEvent::Failed(error) => {
                self.updater_status = crate::updater::UpdateStatus::Idle;
                self.reset_updater_button_animation();
                self.show_toast(tr!("updater.failed", error = error));
            }
            #[cfg(target_os = "linux")]
            crate::updater::UpdaterEvent::QuitAndInstall => {
                // The helper has already validated both prefixes and now
                // waits for GPUI's normal asynchronous quit hooks to finish
                // saving drafts and window state before it swaps them.
                cx.quit();
            }
        }
        cx.notify();
    }

    pub(super) fn teardown_all_runtimes(&mut self) {
        let session_ids = self.runtimes.keys().copied().collect::<Vec<_>>();
        for session_id in session_ids {
            self.reset_session_runtime(session_id);
        }
        self.session_hydrations.clear();
        self.pending_session_activation = None;
        self.background_work.clear();
        self.branch_snapshots.clear();
        self.working_trees.clear();
        self.slash_commands.clear();
        self.mention_files.clear();
        self.sidebar_branch_scan_fingerprint.set(None);
        self.sidebar_rows_fingerprint.set(None);
        self.transcript_row_kinds_fingerprint.set(None);
        self.transcript_navigation_turns_fingerprint.set(None);
        self.assistant_footer_fingerprint.set(None);
    }

    /// Live transports for remote hosts. Exposed so the app's quit hook can
    /// tear every tunnel down without reaching into `Padu`.
    pub(crate) fn host_transports(&self) -> &padu_client::transport::TransportRegistry {
        &self.host_transports
    }

    /// Stop and forget the transport backing `host_id`, if one is running.
    /// A relay host's tunnel is only valid while that host is active, so this
    /// runs when switching away rather than leaving the subprocess behind.
    fn stop_host_transport(&self, host_id: &str) {
        let Some(slot) = self.host_transports.remove(host_id) else {
            return;
        };
        smol::spawn(async move {
            let mut transport = slot.lock().await;
            let _ = transport.stop().await;
        })
        .detach();
    }

    pub(super) fn switch_to_host(&mut self, host_id: Option<String>, cx: &mut Context<Self>) {
        self.save();

        let previous_host = self.state.active_host_id.clone();
        self.state.set_active_host(host_id.clone());
        let _ = self.store.write_app_settings(&self.state.app_settings());

        if let Some(previous) = previous_host
            && host_id.as_deref() != Some(previous.as_str())
        {
            self.stop_host_transport(&previous);
        }

        self.teardown_all_runtimes();

        self.host_switch_generation = self.host_switch_generation.wrapping_add(1);
        let generation = self.host_switch_generation;
        self.host_switch_pending = true;
        cx.notify();

        let profile = host_id
            .as_ref()
            .and_then(|id| self.state.hosts.iter().find(|h| &h.id == id))
            .cloned();

        let existing_local = self.local_daemon.clone();
        let registry = self.host_transports.clone();
        // A Cloudflare or SSH relay fronts *this* desktop's daemon, so it has to
        // forward to the port that daemon actually bound. `daemon_exposure.port`
        // is only what the desktop asked for, and another Padu instance can own
        // it — the daemon then lands on an ephemeral port, and a relay aimed at
        // the requested port would reach the other instance's daemon instead.
        let local_port = existing_local
            .as_ref()
            .and_then(|daemon| daemon.local_port())
            .unwrap_or(self.state.daemon_exposure.port);

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(profile) = profile else {
                        return if let Some(local) = existing_local {
                            Ok((local, None))
                        } else {
                            crate::daemon::start_process().map(|daemon| (daemon, None))
                        };
                    };

                    let token = profile.token.clone().unwrap_or_default();
                    let context = padu_client::transport::TransportContext {
                        local_port,
                        token: token.clone(),
                    };

                    // Relay transports open their tunnel before the client
                    // connects, and report the address actually carrying
                    // traffic. A stale saved address — most often a Quick
                    // Tunnel rotated by a restart — is replaced.
                    let address = match profile.kind {
                        padu_client::persistence::HostKind::Direct
                        | padu_client::persistence::HostKind::Tailscale => profile.address.clone(),
                        padu_client::persistence::HostKind::SshRelay => {
                            let ssh = profile.ssh.clone().ok_or_else(|| {
                                anyhow::anyhow!("host has no SSH relay configuration")
                            })?;
                            let transport = padu_client::transport::SshTransport::new(
                                padu_client::transport::ssh::SshConfig {
                                    user: ssh.user,
                                    host: ssh.host,
                                    remote_port: ssh.remote_port,
                                    identity_file: ssh.identity_file,
                                },
                            );
                            registry
                                .ensure_started(&profile.id, || Box::new(transport), &context)
                                .await
                                .map_err(anyhow::Error::from)?
                                .address
                        }
                        padu_client::persistence::HostKind::Cloudflare => {
                            let transport = padu_client::transport::CloudflareTransport::new();
                            registry
                                .ensure_started(&profile.id, || Box::new(transport), &context)
                                .await
                                .map_err(anyhow::Error::from)?
                                .address
                        }
                    };

                    let rotated = (address != profile.address).then(|| address.clone());
                    let daemon = padu_client::DaemonSupervisor::connect(&address, token)?;
                    Ok((daemon, rotated))
                })
                .await;

            this.update(cx, |this, cx| {
                if this.host_switch_generation != generation {
                    return;
                }
                this.host_switch_pending = false;
                match result {
                    Ok((daemon, rotated)) => {
                        if let Some(address) = rotated
                            && let Some(id) = this.state.active_host_id.clone()
                            && let Some(profile) = this.state.hosts.iter_mut().find(|h| h.id == id)
                        {
                            profile.address = address.clone();
                            if let Some(cloudflare) = profile.cloudflare.as_mut() {
                                cloudflare.hostname = address
                                    .trim_start_matches("wss://")
                                    .trim_start_matches("ws://")
                                    .to_string();
                            }
                            let _ = this.store.write_app_settings(&this.state.app_settings());
                            this.show_toast(tr!("host.tunnel_url_changed"));
                        }
                        if !daemon.is_remote() {
                            this.local_daemon = Some(daemon.clone());
                        }
                        this.apply_new_daemon(daemon, cx);
                    }
                    Err(error) => {
                        this.show_toast(tr!("host.connection_failed", error = error.to_string()));
                        this.state.set_active_host(None);
                        let _ = this.store.write_app_settings(&this.state.app_settings());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_new_daemon(&mut self, daemon: padu_client::DaemonSupervisor, cx: &mut Context<Self>) {
        self.agy_install_progress_events = daemon.client().subscribe_provider_install_progress();
        self.agy_auth_url_events = daemon.client().subscribe_provider_auth_url();
        self.card_updated_events = daemon.client().subscribe_card_updated();
        // The QR and tunnel target this daemon's bound port, so it has to
        // follow every supervisor swap, not just the first construction.
        self.daemon_local_port = daemon.local_port();
        self.daemon = daemon.clone();
        self.store = StateStore::remote(daemon.clone());
        self.composer_draft_store = ComposerDraftStore::remote(daemon.clone());
        self.composer_drafts = self.composer_draft_store.load().unwrap_or_default();

        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut new_state = self.store.load_or_fresh(cwd);
        new_state.apply_daemon_settings(daemon.settings());

        // Carry over desktop-owned settings
        new_state.hosts = self.state.hosts.clone();
        new_state.active_host_id = self.state.active_host_id.clone();
        new_state.analytics_enabled = self.state.analytics_enabled;
        new_state.favorite_models = self.state.favorite_models.clone();
        new_state.theme = self.state.theme;
        new_state.language = self.state.language;
        new_state.ui_font_size = self.state.ui_font_size;
        new_state.code_font_size = self.state.code_font_size;
        new_state.code_word_wrap = self.state.code_word_wrap;
        new_state.chat_content_width_percent = self.state.chat_content_width_percent;
        new_state.chat_line_height = self.state.chat_line_height;
        new_state.chat_paragraph_spacing = self.state.chat_paragraph_spacing;
        new_state.daemon_exposure = self.state.daemon_exposure.clone();
        new_state.open_in_app = self.state.open_in_app.clone();
        new_state.sidebar_visible = self.state.sidebar_visible;
        new_state.right_panel_visible = self.state.right_panel_visible;
        new_state.sidebar_width = self.state.sidebar_width;
        new_state.right_panel_width = self.state.right_panel_width;
        new_state.sidebar_grouping = self.state.sidebar_grouping;
        new_state.sidebar_ordering = self.state.sidebar_ordering;
        new_state.markdown_preview = self.state.markdown_preview;
        new_state.window_state = self.state.window_state;
        new_state.has_completed_onboarding = self.state.has_completed_onboarding;

        if let Some(id) = &new_state.active_host_id {
            if let Some(profile) = new_state.hosts.iter_mut().find(|h| &h.id == id) {
                profile.last_connected_at = Some(unix_time());
            }
        }

        self.state = new_state;
        // Notes belong to the active daemon. Retain the page entities and
        // sidebar, but invalidate the daemon-backed Notes snapshot on host
        // changes so a later activation cannot show another host's data.
        self.notes_loaded = false;
        self.notes_load_pending = false;
        self.notes.clear();
        self.notes_selected = 0;
        self.notes_data_generation = self.notes_data_generation.wrapping_add(1);
        if self.workspace_page == WorkspacePage::Notes {
            self.ensure_notes_loaded(cx);
        }
        self.board_loaded = false;
        self.board_load_pending = false;
        self.board_load_generation = self.board_load_generation.wrapping_add(1);
        self.board_tasks.clear();
        if self.workspace_page == WorkspacePage::Board {
            self.ensure_board_tasks_loaded(cx);
        }

        let row_count = self.transcript_row_count();
        self.reset_transcript_rows(row_count);

        self.restart_task_state_sync();
        self.refresh_composer_sources(cx);
        self.refresh_provider_detection(None, cx);

        cx.notify();
    }

    pub(crate) fn show_toast(&mut self, message: impl Into<String>) {
        self.show_toast_with_tone(message, ToastTone::Alert);
    }

    pub(crate) fn show_success_toast(&mut self, message: impl Into<String>) {
        self.show_toast_with_tone(message, ToastTone::Success);
    }

    fn show_toast_with_tone(&mut self, message: impl Into<String>, tone: ToastTone) {
        self.toast_selection.selection.borrow_mut().clear();
        self.toast_selection.registry.borrow_mut().clear();
        self.toast_generation = self.toast_generation.wrapping_add(1);
        self.toast = Some(ToastState {
            message: message.into(),
            tone,
            id: self.toast_generation,
            timer_generation: self.toast_generation,
            duration_remaining: DEFAULT_TOAST_DURATION,
            timer_started: None,
            hovered: false,
        });
    }

    pub(crate) fn agy_is_installing(&self) -> bool {
        matches!(
            self.agy_action,
            AgyActionState::Installing | AgyActionState::CancellingInstall
        )
    }

    pub(crate) fn agy_is_cancelling_install(&self) -> bool {
        self.agy_action == AgyActionState::CancellingInstall
    }

    pub(crate) fn agy_is_signing_in(&self) -> bool {
        self.agy_action == AgyActionState::SigningIn
    }

    pub(crate) fn agy_is_signing_out(&self) -> bool {
        self.agy_action == AgyActionState::SigningOut
    }

    pub(crate) fn agy_is_removing(&self) -> bool {
        self.agy_action == AgyActionState::Removing
    }

    pub(crate) fn agy_is_busy(&self) -> bool {
        self.agy_action != AgyActionState::Idle
    }

    /// Arm one wake-up for the moment a time-derived label next changes —
    /// the sidebar's relative reply times and every "Working for Ns" elapsed.
    ///
    /// There is deliberately no standing timer. Render calls this each frame;
    /// while the scheduled instant is unchanged it is a `Cell` comparison and
    /// nothing spawns. The timer fires exactly when a visible label rolls to
    /// its next value, notifies once, and the frame that draws the new value
    /// arms the next boundary. An idle window with hour-old sessions wakes
    /// once an hour; with nothing to show it wakes never. (T3 Code's
    /// equivalent is one minute-aligned interval gated on subscribers; label
    /// boundaries make even that unnecessary.) A busy session pins the chain
    /// to one-second steps — that is what keeps its elapsed counters moving
    /// under reduce-motion, where the pulse animations that normally drive
    /// frames are suppressed, and while a background turn sits between
    /// stream events.
    fn schedule_time_label_wake(&self, cx: &mut Context<Self>) {
        let now = unix_time();
        let next = next_time_label_wake(
            &self.state.sessions,
            self.state.selected_session,
            self.workspace_page,
            now,
        )
        .map(|plan| (now + plan.delay_secs, plan.targets));
        if self.time_label_wake.get() == next {
            return;
        }
        self.time_label_wake.set(next);
        let generation = self.time_label_wake_generation.get().wrapping_add(1);
        self.time_label_wake_generation.set(generation);
        let Some((target, targets)) = next else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let delay = target.saturating_sub(unix_time()).max(1);
            cx.background_executor()
                .timer(Duration::from_secs(delay))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.time_label_wake_generation.get() != generation {
                    return;
                }
                // Consumed: the notified frame re-arms the next boundary.
                this.time_label_wake.set(None);
                // Notify only the panes that render the rolling time label so
                // 1 Hz working-duration updates do not fan a root redraw out
                // to the transcript list, sidebar, header, and right panel.
                if targets.working_indicator {
                    this.working_indicator.update(cx, |_, cx| cx.notify());
                }
                if targets.sidebar {
                    this.sidebar_pane.update(cx, |_, cx| cx.notify());
                }
                if targets.board {
                    this.board_pane.update(cx, |_, cx| cx.notify());
                }
            });
        })
        .detach();
    }

    pub(super) fn hide_toast(&mut self) {
        if self.toast.take().is_some() {
            self.toast_selection.selection.borrow_mut().clear();
            self.toast_selection.registry.borrow_mut().clear();
            // Detached timers are deliberately cheap, but their generation
            // must stop them from dismissing a newer toast.
            self.toast_generation = self.toast_generation.wrapping_add(1);
        }
    }

    fn start_toast_dismiss_timer(&mut self, cx: &mut Context<Self>) {
        let Some(toast) = self.toast.as_mut() else {
            return;
        };
        if toast.hovered || toast.timer_started.is_some() {
            return;
        }

        let duration = toast.duration_remaining;
        let generation = toast.timer_generation;
        toast.timer_started = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .toast
                    .as_ref()
                    .is_some_and(|toast| toast.timer_generation == generation && !toast.hovered)
                {
                    this.hide_toast();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_toast_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let Some(toast) = self.toast.as_ref() else {
            return;
        };
        if toast.hovered == hovered {
            return;
        }

        self.toast_generation = self.toast_generation.wrapping_add(1);
        let generation = self.toast_generation;
        let toast = self.toast.as_mut().expect("toast checked above");
        toast.timer_generation = generation;
        toast.hovered = hovered;
        if hovered {
            if let Some(started) = toast.timer_started.take() {
                toast.duration_remaining =
                    paused_toast_duration(toast.duration_remaining, started.elapsed());
            }
        } else {
            toast.timer_started = None;
            self.start_toast_dismiss_timer(cx);
        }
    }

    pub fn new(
        window: &mut Window,
        cx: &mut App,
        daemon: padu_client::DaemonSupervisor,
    ) -> Entity<Self> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let store = StateStore::remote(daemon.clone());
        let daemon_hostname = crate::daemon::local_hostname().unwrap_or_else(|| "this-mac".into());
        let daemon_lan_address = crate::daemon::local_lan_address();
        let composer_draft_store = ComposerDraftStore::remote(daemon.clone());
        let composer_drafts = composer_draft_store.load().unwrap_or_default();
        let mut state = store.load_or_fresh(cwd);
        let home_directory = crate::projectless::home_directory();
        state.apply_daemon_settings(daemon.settings());
        if let Err(error) = daemon.update_settings(state.daemon_settings()) {
            eprintln!("could not normalize daemon settings after migration: {error:#}");
        }
        crate::i18n::set_language(state.language);
        // Chrome text is authored in `sp` rems against the default UI font
        // size, so the window's rem size *is* the UI font size setting.
        let ui_font_size = padu_client::persistence::sanitized_ui_font_size(state.ui_font_size);
        crate::theme::set_ui_font_size(ui_font_size);
        window.set_rem_size(px(ui_font_size));
        cx.set_base_text_size(
            ui_font_size * bezel::theme::TextStyle::Body.size()
                / padu_client::persistence::DEFAULT_UI_FONT_SIZE,
        );
        let analytics = crate::analytics::Analytics::new(
            state.language.locale(),
            state.analytics_id,
            state.analytics_enabled,
        );
        analytics.track(crate::analytics::Event::AppLaunched {
            task_count: state
                .sessions
                .iter()
                .filter(|session| session.has_started())
                .count(),
            project_count: state
                .projects
                .iter()
                .filter(|project| !project.is_projectless())
                .count(),
        });

        let composer = cx.new(|cx| ComposerInput::new(window, cx).padding_x(14.0, cx));
        let user_input_answer = cx
            .new(|cx| TextInput::new(window, cx).placeholder(tr!("user_input.other_placeholder")));
        let command_palette_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("command_palette.placeholder"))
        });
        let model_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("input.search_models"))
        });
        let branch_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("input.search_branches"))
        });
        let branch_create_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("input.new_branch_name"))
        });
        let settings_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("settings.search"))
        });
        let archived_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("settings.archived_search"))
        });
        let browser_home_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder("https://duckduckgo.com")
        });
        let browser_blocked_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder("example.com, api.site.com")
        });
        let custom_engine_name_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("settings.browser_engine_name_placeholder"))
        });
        let custom_engine_url_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("settings.browser_engine_url_placeholder"))
        });
        let notes_editor_scroll_handle = ScrollHandle::new();
        let notes_editor_scrollbar = ScrollbarState::new();
        let notes_title =
            cx.new(|cx| TextInput::new(window, cx).placeholder(tr!("notes.title_placeholder")));
        let notes_body = cx.new(|cx| {
            bezel_editor::Editor::new("", cx).with_scroll(notes_editor_scroll_handle.clone())
        });
        let notes_code_body = cx.new(|cx| {
            TextInput::new(window, cx)
                .multi_line()
                .syntax(Some("markdown"))
                .placeholder(tr!("notes.body_placeholder"))
        });
        let notes_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("notes.search_placeholder"))
        });
        let notes_tags =
            cx.new(|cx| TextInput::new(window, cx).placeholder(tr!("notes.tags_placeholder")));
        let board_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("board.filter_search_placeholder"))
        });
        let board_new_task_title =
            cx.new(|cx| TextInput::new(window, cx).placeholder(tr!("board.task_title")));
        let board_new_task_description = cx.new(|cx| bezel_editor::Editor::new("", cx));
        let board_new_task_turn_open = false;
        let board_edit_title =
            cx.new(|cx| TextInput::new(window, cx).placeholder(tr!("board.task_title")));
        let board_edit_description = cx.new(|cx| bezel_editor::Editor::new("", cx));
        let board_edit_turn_open = false;
        let board_edit_labels =
            cx.new(|cx| TextInput::new(window, cx).placeholder(tr!("board.labels_placeholder")));
        let keybindings_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("keybindings.search"))
        });
        let daemon_port = state.daemon_exposure.port.to_string();
        let daemon_port_input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx)
                .select_all_on_focus_click()
                .placeholder(tr!("daemon.port_placeholder"));
            input.set_content(daemon_port, cx);
            input
        });
        let daemon_origin_inputs: Vec<Entity<TextInput>> = state
            .daemon_exposure
            .allowed_origins
            .iter()
            .map(|origin| {
                let origin = origin.clone();
                cx.new(|cx| {
                    let mut input = TextInput::new(window, cx)
                        .select_all_on_focus_click()
                        .placeholder(tr!("daemon.allowed_origins_placeholder"));
                    input.set_content(origin, cx);
                    input
                })
            })
            .collect();
        let skills_search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("skills.search"))
        });
        let session_rename_input = cx.new(|cx| TextInput::new(window, cx));
        let provider_path_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .select_all_on_focus_click()
                .placeholder(tr!("input.detected_automatically"))
        });
        let usage_project_filter =
            cx.new(|cx| TextInput::new(window, cx).placeholder(tr!("input.filter_projects")));
        let right_panel_diff_filter =
            cx.new(|cx| TextInput::new(window, cx).placeholder(tr!("diff.filter_files")));
        let navigation_rail = cx.new(|_| ConversationNavigationRail::new());
        let notes_heading_rail = cx.new(|_| notes::NotesHeadingRail::new());
        let header_pane = PaduPane::new(Padu::header_pane_content, cx);
        let composer_pane = PaduPane::new(Padu::composer_pane_content, cx);
        let sidebar_pane = PaduPane::new(Padu::sidebar_pane_content, cx);
        let transcript_pane = PaduPane::new(Padu::transcript_pane_content, cx);
        let transcript_body = PaduPane::new(Padu::transcript_body_content, cx);
        let working_indicator = cx.new(|_| WorkingIndicator::new());
        let right_panel_pane = PaduPane::new(Padu::right_panel_pane_content, cx);
        let notes_pane = PaduPane::new(Padu::notes_pane_content, cx);
        let board_pane = PaduPane::new(Padu::board_pane_content, cx);
        let workspace_client = padu_client::WorkspaceClient::new(daemon.client());
        let (projectless_migrated, projectless_migration_error) =
            migrate_legacy_projectless_projects(&mut state, &workspace_client);
        let projectless_save_error = projectless_migrated
            .then(|| store.save(&mut state).err())
            .flatten();
        let startup_toast = projectless_migration_error
            .map(|error| tr!("errors.move_projectless_task", error = error))
            .or_else(|| {
                projectless_save_error
                    .map(|error| tr!("errors.save_projectless_migration", error = error))
            });
        let sidebar_visible = state.sidebar_visible;
        let right_panel_visible = state.right_panel_visible;
        let sidebar_width = sanitize_panel_width(
            state.sidebar_width,
            DEFAULT_SIDEBAR_WIDTH,
            SIDEBAR_MIN_WIDTH,
            SIDEBAR_MAX_WIDTH,
        );
        let right_panel_width = sanitize_panel_width(
            state.right_panel_width,
            DEFAULT_RIGHT_PANEL_WIDTH,
            RIGHT_PANEL_MIN_WIDTH,
            RIGHT_PANEL_MAX_WIDTH,
        );
        state.sidebar_width = sidebar_width;
        state.right_panel_width = right_panel_width;
        // First launch has no persisted frame yet; seed from the freshly
        // opened window so an immediate zoom or fullscreen still has a
        // floating frame to restore to. The bounds observer keeps it current
        // from here.
        if state.window_state.is_none() {
            state.window_state = Some(persisted_window_state(
                window.bounds(),
                false,
                window.display(cx).and_then(|display| display.uuid().ok()),
            ));
        }
        let initial_scheme = state
            .color_scheme
            .as_deref()
            .and_then(ColorScheme::parse)
            .unwrap_or_default();
        crate::theme::apply_theme(state.theme, initial_scheme, window, cx);
        crate::platform::set_sidebar_material_width(window, sidebar_width);
        let mut onboarding = onboarding::OnboardingState::new(cx);
        if !state.has_completed_onboarding {
            onboarding.open = true;
        }
        // Fresh installs have no recorded version: stamp the running version
        // silently so the "what's new" button never appears for them. The
        // stamp persists with the next regular save; even if it is lost, the
        // next launch re-stamps instead of showing — never the reverse.
        if state.last_seen_version.is_none() {
            state.last_seen_version = Some(env!("CARGO_PKG_VERSION").to_string());
        }
        let project_paths = state
            .projects
            .iter()
            .map(|project| (project.id, project.path.clone()))
            .collect::<HashMap<_, _>>();
        let mut startup_live_session_ids = state
            .sessions
            .iter()
            .filter(|session| session.status.is_busy())
            .map(|session| session.id)
            .collect::<Vec<_>>();
        if let Some(selected) = state.selected_session
            && state
                .sessions
                .iter()
                .find(|session| session.id == selected)
                .is_some_and(AgentSession::has_started)
            && !startup_live_session_ids.contains(&selected)
        {
            startup_live_session_ids.push(selected);
        }
        let mut interrupted_turn_checkpoints = Vec::new();
        for session in &mut state.sessions {
            session.migrate_legacy_state();
            // A provider runtime belongs to the daemon and may still be
            // streaming after this desktop process restarted. Leave its
            // persisted projection intact until the background attachment
            // check proves there is no live runtime to resume.
            if session.status.is_busy() {
                continue;
            }
            if session.status != SessionStatus::Idle {
                session.status = SessionStatus::Idle;
            }
            let interrupted_turn = if let Some(turn) = session
                .turns
                .last_mut()
                .filter(|turn| turn.status == TurnStatus::Running)
            {
                turn.status = TurnStatus::Interrupted;
                turn.completed_at = Some(unix_time());
                Some(turn.turn_count)
            } else {
                None
            };
            // A crash mid-turn leaves work in the tree worth checkpointing, but
            // one `capture_turn` per interrupted session is upwards of ten
            // `git` invocations each — paid here, before the window has drawn
            // once. Queue them and let the first frames go out first.
            if let Some(turn_count) = interrupted_turn
                && let Some(project_path) = session
                    .workspace
                    .path()
                    .map(std::path::Path::to_path_buf)
                    .or_else(|| project_paths.get(&session.project_id).cloned())
            {
                interrupted_turn_checkpoints.push(PendingCheckpointCapture {
                    session_id: session.id,
                    turn_count,
                    project_path,
                });
            }
            for message in &mut session.messages {
                message.streaming = false;
            }
            for block in &mut session.transcript_blocks {
                block.activities.retain(|activity| {
                    activity
                        .reasoning
                        .as_ref()
                        .is_none_or(|reasoning| !reasoning.content.trim().is_empty())
                });
                for activity in &mut block.activities {
                    activity.complete = true;
                }
            }
            session
                .transcript_blocks
                .retain(|block| !block.activities.is_empty());
        }
        let initial_composer_draft = state
            .selected_session
            .and_then(|selected| state.sessions.iter().find(|session| session.id == selected))
            .and_then(|session| composer_drafts.get_for(session))
            .cloned()
            .unwrap_or_default();
        let crate::persistence::ComposerDraft {
            text: initial_composer_text,
            attachments: initial_composer_attachments,
            embedded_notes: initial_composer_embedded_notes,
        } = initial_composer_draft;
        if !initial_composer_text.is_empty() {
            composer.update(cx, |input, cx| input.set_content(initial_composer_text, cx));
        }
        let composer_attachments = initial_composer_attachments
            .into_iter()
            .map(ComposerAttachment::from)
            .collect();
        let probes = ProviderKind::ALL
            .into_iter()
            .map(|provider| ProviderProbe {
                provider,
                installed: false,
                path: None,
                models: crate::model_catalog::fallback_models(provider),
                agent_presets: crate::model_catalog::fallback_agent_presets(provider),
            })
            .collect::<Vec<_>>();
        let (provider_probe_tx, provider_probe_events) = unbounded();
        let (provider_version_tx, provider_version_events) = unbounded();
        let (provider_detection_tx, provider_detection_events) = unbounded();
        let agy_install_progress_events = daemon.client().subscribe_provider_install_progress();
        let agy_auth_url_events = daemon.client().subscribe_provider_auth_url();
        let card_updated_events = daemon.client().subscribe_card_updated();
        let (computer_permission_tx, computer_permission_events) = unbounded();
        let (plan_usage_tx, plan_usage_events) = unbounded();
        let (event_wake_tx, event_wake_events) = smol::channel::bounded(1);
        let (task_state_sync_tx, task_state_sync_events) = unbounded();
        #[cfg(target_os = "macos")]
        {
            let computer_permission_tx = computer_permission_tx.clone();
            let event_wake = event_wake_tx.clone();
            let daemon = daemon.client();
            std::thread::Builder::new()
                .name("padu-computer-permission-probe".into())
                .spawn(move || {
                    let result = match daemon.request(
                        Uuid::nil(),
                        Uuid::nil(),
                        padu_client::Command::ProbeComputerPermissions { prompt: false },
                    ) {
                        Ok(padu_client::ResponsePayload::ComputerPermissions { permissions }) => {
                            Ok(permissions)
                        }
                        Ok(_) => Err("the daemon returned an invalid permission response".into()),
                        Err(error) => Err(error.to_string()),
                    };
                    if computer_permission_tx.send(result).is_ok() {
                        signal_event_pump(&event_wake);
                    }
                })
                .ok();
        }
        let model_picker_tab = ModelPickerTab::Provider(
            state
                .selected_session
                .and_then(|id| state.sessions.iter().find(|session| session.id == id))
                .map(|session| session.provider)
                .unwrap_or(state.last_provider),
        );
        let mut session_navigation = SessionNavigation::default();
        if let Some(session_id) = state.selected_session.filter(|session_id| {
            state
                .sessions
                .iter()
                .any(|session| session.id == *session_id && !session.has_started())
        }) {
            session_navigation.remember_new_task(session_id);
        }
        // Measure visible rows only, with a generous overdraw — the same shape
        // Zed's own agent chat uses. `measure_all` lays out every row in the
        // session on the first frame and again after any structural splice,
        // which a long transcript cannot afford.
        let transcript_rows = ListState::new(0, ListAlignment::Bottom, px(2048.0));
        let anchored_transcript_rows = ListState::new(0, ListAlignment::Top, px(2048.0));
        let sidebar_list_state = ListState::new(0, ListAlignment::Top, px(256.0));
        let usage_projects_list = ListState::new(0, ListAlignment::Top, px(256.0));
        let branch_picker_list_state = ListState::new(0, ListAlignment::Top, px(152.0));
        let transcript_is_scrolled = Rc::new(Cell::new(false));
        let transcript_anchor_following = Rc::new(Cell::new(false));
        let transcript_tail_recheck = Rc::new(Cell::new(false));
        // A wheel scroll drops tail following and asks the next measured frame
        // whether it landed back on the tail. GPUI re-engages its own tail pin
        // when a bottom-aligned list reaches the end — it represents that end as
        // no logical offset — but a turn renders through the top-aligned
        // anchored list, whose end is an ordinary offset, so only this can.
        transcript_rows.set_scroll_handler({
            let transcript_is_scrolled = transcript_is_scrolled.clone();
            let transcript_anchor_following = transcript_anchor_following.clone();
            let transcript_tail_recheck = transcript_tail_recheck.clone();
            move |event, window, _| {
                transcript_is_scrolled.set(event.is_scrolled);
                transcript_anchor_following.set(false);
                transcript_tail_recheck.set(true);
                window.refresh();
            }
        });
        anchored_transcript_rows.set_scroll_handler({
            let transcript_is_scrolled = transcript_is_scrolled.clone();
            let transcript_anchor_following = transcript_anchor_following.clone();
            let transcript_tail_recheck = transcript_tail_recheck.clone();
            move |event, window, _| {
                transcript_is_scrolled.set(event.is_scrolled);
                transcript_anchor_following.set(false);
                transcript_tail_recheck.set(true);
                window.refresh();
            }
        });
        // Enable GPUI's experimental overlay plane so deferred draws (menus,
        // tooltips, popovers) composite above native content — without it the
        // browser surface would cover them.
        //
        // Browser native surface is decoupled; overlay plane is not required.
        let scene_overlay_enabled = false;
        let (updater_status, updater_events) = cx
            .try_global::<crate::updater::UpdaterState>()
            .and_then(|state| state.0.as_ref())
            .map(|updater| (updater.status(), Some(updater.events())))
            .unwrap_or_default();
        // Pre-fill the Direct tab with the auto-detected LAN address so the
        // QR works without typing. Tailscale/SSH still start blank — they
        // need a MagicDNS or jump host the route probe cannot know.
        let daemon_lan_prefill = daemon_lan_address.clone().unwrap_or_default();
        let qr_field_input = cx.new(|cx| {
            let mut input =
                TextInput::new(window, cx).placeholder(tr!("daemon.qr_field_placeholder"));
            if !daemon_lan_prefill.trim().is_empty() {
                input.set_content(daemon_lan_prefill.clone(), cx);
            }
            input
        });
        let qr_port_input = cx.new(|cx| {
            let mut input =
                TextInput::new(window, cx).placeholder(tr!("daemon.qr_port_placeholder"));
            input.set_content("19999", cx);
            input
        });

        let entity = cx.new(|cx| {
            let language_combobox = Self::create_language_combobox(state.language, cx);
            let background_effect_combobox =
                Self::create_background_effect_combobox(state.conversation_background.effect, cx);
            let browser_search_combobox = Self::create_browser_search_combobox(cx);
            let settings_focus = cx.focus_handle();
            let onboarding_add_project_focus = cx.focus_handle();
            let onboarding_projectless_focus = cx.focus_handle();
            let updater_button_focus = cx.focus_handle();
            let model_picker_empty_focus = cx.focus_handle();
            let task_switcher_focus = cx.focus_handle();
            cx.on_focus_out(
                &task_switcher_focus,
                window,
                |this: &mut Self, _, window, cx| {
                    this.cancel_task_switcher(window, cx);
                },
            )
            .detach();
            let mut task_switcher = task_switcher::TaskSwitcherUi::new(task_switcher_focus);
            if let Some(selected_session) = state.selected_session {
                task_switcher.record_access(selected_session);
            }

            cx.on_focus(&updater_button_focus, window, |this: &mut Self, _, cx| {
                this.set_updater_button_focused(true, cx);
            })
            .detach();
            cx.on_blur(&updater_button_focus, window, |this: &mut Self, _, cx| {
                this.set_updater_button_focused(false, cx);
            })
            .detach();

            if let Some(updater_events) = updater_events {
                cx.spawn(async move |this: WeakEntity<Self>, cx| {
                    while let Ok(event) = updater_events.recv().await {
                        if this
                            .update(cx, |this: &mut Self, cx| {
                                this.handle_updater_event(event, cx)
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }

            cx.observe_window_appearance(window, |this: &mut Self, window, cx| {
                if this.state.theme == ThemePreference::System {
                    crate::theme::apply_theme(this.state.theme, this.color_scheme(), window, cx);
                    cx.notify();
                }
            })
            .detach();

            cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
                this.capture_window_state(window, cx);
            })
            .detach();

            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                if window.is_window_active() {
                    this.reload_clean_right_panel_file_editors(cx);
                    // The working tree and branch may have moved while another
                    // app had focus — a checkout in a terminal, an edit in an
                    // editor. Coming back is the moment to re-check.
                    this.invalidate_workspace_queries(cx);
                    if this.settings_page == Some(SettingsPage::ComputerUse) {
                        this.request_computer_permissions(false, cx);
                    }
                    // Skill files are routinely edited in another app; coming
                    // back to the window is the moment to re-read them.
                    if this.settings_page == Some(SettingsPage::Skills) {
                        this.ensure_skills_catalog(true, cx);
                    }
                    // Re-check notification permission whenever the window
                    // regains focus while the Notifications page is open.
                    if this.settings_page == Some(SettingsPage::Notifications) {
                        this.check_and_update_notification_permission(cx);
                    }
                } else {
                    this.trim_cold_memory_on_deactivate();
                }
            })
            .detach();

            // A closed surface can take the window's focus down with it —
            // closing a browser tab drops the focused address input — and
            // with nothing focused, action availability walks only the root
            // dispatch node, so every app menu item greys out. When focus
            // dies with its element, send it home to the composer, the way
            // Zed's workspace refocuses itself.
            cx.on_focus_lost(window, |this: &mut Self, window, cx| {
                let focus = this.composer_focus(cx);
                window.focus(&focus, cx);
            })
            .detach();

            // Edits, not raw notifies: a field also notifies for caret blinks
            // and selection changes, and none of the app chrome depends on
            // those — re-rendering the window twice a second for a blinking
            // caret is exactly what the Performance guidance forbids.
            cx.subscribe(
                &composer,
                |this: &mut Self, _, event: &ComposerEvent, cx| match event {
                    ComposerEvent::Submit(prompt) => {
                        if let Some(session_id) = this.selected_session().and_then(|session| {
                            this.response_fork_preparations
                                .contains_key(&session.id)
                                .then_some(session.id)
                        }) {
                            this.defer_restore_composer_after_fork(session_id, prompt.clone(), cx);
                        } else if let Some(submission) =
                            this.submission_with_attachments(prompt, cx)
                        {
                            this.submit_composer_submission(submission, cx);
                        }
                    }
                    ComposerEvent::SubmitSteer(prompt) => {
                        if let Some(session_id) = this.selected_session().and_then(|session| {
                            this.response_fork_preparations
                                .contains_key(&session.id)
                                .then_some(session.id)
                        }) {
                            this.defer_restore_composer_after_fork(session_id, prompt.clone(), cx);
                        } else if let Some(submission) =
                            this.submission_with_attachments(prompt, cx)
                        {
                            this.steer_composer_submission(submission, cx);
                        }
                    }
                    ComposerEvent::SteerQueued => {
                        // Staged attachments make this a real draft even when
                        // the text field is empty. Preserve the shortcut's
                        // previous no-op behavior until that draft is sent or
                        // cleared.
                        if this.composer_attachments.is_empty() {
                            this.steer_oldest_queued_message(cx);
                        }
                    }
                    ComposerEvent::Edited => {
                        this.schedule_composer_draft_save(cx);
                        // Notify only the composer dock so typing does not fan a
                        // root redraw out to the transcript list, sidebar, and right panel.
                        this.composer_pane.update(cx, |_, cx| cx.notify());
                    }
                    ComposerEvent::Focus => {}
                    ComposerEvent::BackspaceOnEmpty => {
                        if this.composer_attachments.pop().is_some() {
                            this.schedule_composer_draft_save(cx);
                            this.composer_pane.update(cx, |_, cx| cx.notify());
                        }
                    }
                },
            )
            .detach();

            cx.subscribe(
                &user_input_answer,
                |this: &mut Self, input, event: &InputEvent, cx| match event {
                    InputEvent::Submit(answer) => {
                        this.submit_user_input_custom_answer(answer.clone(), cx);
                    }
                    InputEvent::Edited => {
                        let answer = input.read(cx).content().to_owned();
                        this.update_user_input_custom_answer(answer, cx);
                    }
                    InputEvent::Focus | InputEvent::BackspaceOnEmpty => {}
                },
            )
            .detach();

            // Clipboard images and Finder file copies are attachment payloads,
            // not text paths. The input owns representation priority; Padu
            // owns durable staging and composer/session state.
            cx.subscribe(
                &composer,
                |this: &mut Self, _, event: &ComposerAttachmentPaste, cx| {
                    this.stage_pasted_attachments(event.0.clone(), cx);
                },
            )
            .detach();

            // A normal Cmd-Q waits briefly for this future, so even an edit
            // made inside the debounce window is durable before the process
            // exits. Filesystem work still stays off the UI thread.
            cx.on_app_quit(|this, cx| {
                this.capture_current_composer_draft(cx);
                this.composer_draft_save_generation =
                    this.composer_draft_save_generation.saturating_add(1);
                let generation = this.composer_draft_save_generation;
                let store = this.composer_draft_store.clone();
                let drafts = this.composer_drafts.clone();
                let save = cx
                    .background_executor()
                    .spawn(async move { store.save(drafts, generation) });
                async move {
                    let _ = save.await;
                }
            })
            .detach();

            // Window-frame changes are only mirrored in memory; the quit save
            // is what lands the final position and size on disk.
            cx.on_app_quit(|this, _| {
                this.save();
                async {}
            })
            .detach();

            // A changed query re-filters the picker rows and renumbers them,
            // so the drawn selection cannot carry over. While a filter is
            // active the cursor lands on the first match so `enter` has a
            // visible target; clearing the query returns to the opening
            // state — nothing highlighted, the current model's row in view.
            cx.subscribe(
                &model_search,
                |this: &mut Self, search, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        if search.read(cx).content().trim().is_empty() {
                            this.model_picker_highlight = None;
                            this.reveal_selected_picker_model();
                        } else {
                            this.model_picker_highlight = Some(0);
                            this.model_picker_scroll.scroll_to_item(0);
                        }
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(
                &command_palette_search,
                |this: &mut Self, search, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        let query = search.read(cx).content().to_owned();
                        this.command_palette_query_edited(&query, cx);
                    }
                },
            )
            .detach();
            cx.subscribe(
                &branch_search,
                |this: &mut Self, search, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited)
                        && this.branch_picker_mode == BranchPickerMode::Browse
                    {
                        if search.read(cx).content().trim().is_empty() {
                            this.branch_picker_highlight = None;
                        } else {
                            this.branch_picker_highlight = Some(0);
                            this.branch_picker_list_state.scroll_to_reveal_item(0);
                        }
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(
                &branch_create_input,
                |_: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(
                &settings_search,
                |_: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(
                &archived_search,
                |_: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(
                &keybindings_search,
                |_: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(&notes_search, |_: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Edited) {
                    cx.notify();
                }
            })
            .detach();
            cx.subscribe(&board_search, |_: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Edited) {
                    cx.notify();
                }
            })
            .detach();
            cx.subscribe(
                &board_edit_labels,
                |this: &mut Self, input, event: &InputEvent, cx| match event {
                    InputEvent::Submit(_) => {
                        this.commit_board_edit_label(cx);
                    }
                    InputEvent::Edited => {
                        let content = input.read(cx).content();
                        if content.contains(',') || content.contains('，') || content.contains(';')
                        {
                            this.commit_board_edit_label(cx);
                        }
                    }
                    InputEvent::BackspaceOnEmpty => {
                        if this.board_edit_labels_list.pop().is_some() {
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            )
            .detach();
            cx.subscribe(
                &notes_tags,
                |this: &mut Self, input, event: &InputEvent, cx| match event {
                    InputEvent::Submit(_) => {
                        this.commit_note_tag(cx);
                    }
                    InputEvent::Edited => {
                        let content = input.read(cx).content();
                        if content.contains(',') || content.contains('，') || content.contains(';')
                        {
                            this.commit_note_tag(cx);
                        }
                    }
                    InputEvent::BackspaceOnEmpty => {
                        if this.notes_tags_list.pop().is_some() {
                            this.schedule_note_save(cx);
                        }
                    }
                    _ => {}
                },
            )
            .detach();
            cx.subscribe(
                &notes_title,
                |this: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        this.schedule_note_save(cx);
                    }
                },
            )
            .detach();
            cx.subscribe(
                &notes_body,
                |this: &mut Self, _, event: &bezel_editor::EditorEvent, cx| {
                    if matches!(event, bezel_editor::EditorEvent::Changed) {
                        this.schedule_note_save(cx);
                    }
                },
            )
            .detach();
            cx.observe(&notes_body, |this: &mut Self, _, cx| {
                if this.workspace_page == WorkspacePage::Notes
                    && this.notes_layout == notes::NotesLayout::Rich
                {
                    cx.notify();
                }
            })
            .detach();
            cx.observe(&board_new_task_description, |this: &mut Self, _, cx| {
                if this.board_new_task_modal_open {
                    cx.notify();
                }
            })
            .detach();
            cx.observe(&board_edit_description, |this: &mut Self, _, cx| {
                if this.board_selected_task_id.is_some() {
                    cx.notify();
                }
            })
            .detach();
            cx.subscribe(
                &notes_code_body,
                |this: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        this.schedule_note_save(cx);
                    }
                },
            )
            .detach();
            cx.subscribe(
                &daemon_port_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(_) => this.apply_daemon_exposure_fields(cx),
                    InputEvent::Edited => cx.notify(),
                    _ => {}
                },
            )
            .detach();
            for input in &daemon_origin_inputs {
                cx.subscribe(
                    input,
                    |this: &mut Self, _, event: &InputEvent, cx| match event {
                        InputEvent::Submit(_) => this.apply_daemon_exposure_fields(cx),
                        InputEvent::Edited => cx.notify(),
                        _ => {}
                    },
                )
                .detach();
            }
            cx.subscribe(&skills_search, |_: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Edited) {
                    cx.notify();
                }
            })
            .detach();
            cx.subscribe(
                &session_rename_input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::Submit(_) => this.commit_session_rename(cx),
                    InputEvent::Edited if this.session_rename.is_some() => cx.notify(),
                    _ => {}
                },
            )
            .detach();
            cx.subscribe(
                &usage_project_filter,
                |_: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(
                &right_panel_diff_filter,
                |this: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Edited) {
                        this.sync_right_panel_diff_tree_rows(cx);
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.subscribe(
                &provider_path_input,
                |this: &mut Self, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Submit(_)) {
                        this.apply_provider_path_override(cx);
                    }
                },
            )
            .detach();

            // Like T3 Code's adapter subscriptions feeding its ingestion
            // worker, provider threads push an edge into this bounded wake
            // channel. The UI does no standing scan: the short follow-up tick
            // exists only to remeasure Markdown after a changed text frame.
            cx.spawn(async move |this, cx| {
                while event_wake_events.recv().await.is_ok() {
                    loop {
                        // The typed queues are drained below, so all wake edges
                        // already represented by those payloads can coalesce.
                        while event_wake_events.try_recv().is_ok() {}
                        let schedule = match this.update(cx, |this, cx| this.drain_event_pump(cx)) {
                            Ok(schedule) => schedule,
                            Err(_) => return,
                        };
                        match schedule {
                            EventPumpSchedule::Idle => break,
                            EventPumpSchedule::StreamFrame => {
                                // Deliberately not raced against the wake
                                // channel: waking per chunk made the notify
                                // rate equal the provider's chunk rate, and
                                // every notify is a full re-render. Chunks
                                // queue during the sleep and fold into the
                                // next drain's single batch.
                                cx.background_executor().timer(STREAM_FRAME_INTERVAL).await;
                            }
                            EventPumpSchedule::BackgroundOutput(delay) => {
                                // A log cache has its own 100 ms batching
                                // cadence. A new provider edge interrupts that
                                // wait; it must not wait behind log rendering.
                                futures_lite::future::race(
                                    async {
                                        let _ = event_wake_events.recv().await;
                                    },
                                    async {
                                        cx.background_executor().timer(delay).await;
                                    },
                                )
                                .await;
                            }
                        }
                    }
                }
            })
            .detach();

            // Maintenance clocks are intentionally independent of provider
            // ingestion and run at the slowest cadence their UI requires.
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(BACKGROUND_WORK_TICK_INTERVAL)
                        .await;
                    if this
                        .update(cx, |this, cx| this.maybe_refresh_background_work(cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();

            cx.spawn(async move |this, cx| {
                loop {
                    if this
                        .update(cx, |this, cx| this.maybe_refresh_plan_usage(cx))
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor()
                        .timer(PLAN_USAGE_MAINTENANCE_INTERVAL)
                        .await;
                }
            })
            .detach();

            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(IDLE_SESSION_SWEEP_INTERVAL)
                        .await;
                    if this
                        .update(cx, |this, _| this.reap_idle_sessions())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();

            let markdown_link_handler: md::render::LinkHandler = {
                let padu = cx.entity().downgrade();
                Rc::new(move |target, _, cx| {
                    let handled = padu
                        .update(cx, |padu, cx| padu.open_transcript_link(target, cx))
                        .unwrap_or(false);
                    if !handled {
                        cx.open_url(target);
                    }
                })
            };

            let local_daemon = if !daemon.is_remote() {
                Some(daemon.clone())
            } else {
                None
            };
            let daemon_local_port = daemon.local_port();

            Self {
                daemon,
                local_daemon,
                daemon_hostname,
                daemon_lan_address,
                daemon_local_port,
                daemon_connection_details_expanded: false,
                session_hydrations: HashSet::new(),
                pending_session_activation: None,
                analytics,
                state,
                store,
                home_directory,
                composer,
                user_input_answer,
                composer_drafts,
                composer_draft_store,
                composer_draft_save_generation: 0,
                command_palette: command_palette::CommandPaletteUi::new(command_palette_search),
                task_switcher,
                model_search,
                branch_search,
                branch_create_input,
                settings_search,
                archived_search,
                browser_data: crate::app::settings::browser::BrowserData::default(),
                browser_search_combobox,
                browser_home_input,
                browser_blocked_input,
                editing_browser_home: false,
                editing_browser_blocked: false,
                adding_custom_engine: false,
                custom_engine_name_input,
                custom_engine_url_input,
                keybindings_search,
                language_combobox,
                background_effect_combobox,
                daemon_port_input,
                daemon_origin_inputs,
                daemon_reconfigure_pending: false,
                daemon_qr_cache: RefCell::new(None),
                daemon_qr_tunnel_starting: false,
                daemon_qr_tunnel_error: None,
                daemon_qr_transport: padu_client::persistence::HostKind::Direct,
                daemon_qr_field_input: qr_field_input,
                daemon_qr_port_input: qr_port_input,
                settings_focus,
                onboarding_add_project_focus,
                onboarding_projectless_focus,
                automatic_updates_enabled: cx
                    .try_global::<crate::updater::UpdaterState>()
                    .and_then(|updater| updater.0.as_ref())
                    .is_some_and(|updater| updater.automatically_checks_for_updates()),
                updater_status,
                updater_checking: false,
                updater_button_focus,
                updater_button_hovered: false,
                updater_button_focused: false,
                updater_button_width: Rc::new(Cell::new(UPDATER_BUTTON_COLLAPSED_WIDTH)),
                updater_button_label_reveal: Rc::new(Cell::new(0.0)),
                updater_button_animation_from_width: UPDATER_BUTTON_COLLAPSED_WIDTH,
                updater_button_animation_from_reveal: 0.0,
                updater_button_animation_generation: 0,
                token_speed: token_speed::TokenSpeedMeter::default(),
                probes,
                provider_probe_tx,
                provider_probe_events,
                provider_model_discoveries: HashSet::new(),
                provider_model_discoveries_pending: HashSet::new(),
                provider_versions: HashMap::new(),
                provider_version_tx,
                provider_version_events,
                provider_version_probes_pending: HashSet::new(),
                provider_detection_tx,
                provider_detection_events,
                provider_detection_remaining: 0,
                agent_profiles: Vec::new(),
                agent_profiles_pending: false,
                agent_profiles_generation: 0,
                agy_action: AgyActionState::Idle,
                agy_authenticated: false,
                agy_account: None,
                agy_auth_checking: false,
                agy_auth_check_generation: 0,
                agy_install_percent: 0,
                agy_auth_url: None,
                agy_install_progress_events,
                agy_auth_url_events,
                provider_detection_checked_at: None,
                expanded_provider_settings: None,
                provider_path_input,
                computer_permissions: ComputerPermissions::default(),
                computer_permission_tx,
                computer_permission_events,
                computer_permission_request_pending: false,
                plan_usage: HashMap::new(),
                plan_usage_error: HashMap::new(),
                plan_usage_tx,
                plan_usage_events,
                plan_usage_pending: HashSet::new(),
                plan_usage_unconfigured: HashSet::new(),
                plan_usage_checked_at: HashMap::new(),
                plan_usage_stale: HashSet::new(),
                usage_history: None,
                usage_history_pending_for: None,
                usage_history_generation: 0,
                usage_history_scanned_at: None,
                usage_view: UsageViewMode::Daily,
                usage_window: crate::usage_history::UsageWindow::TrailingDays(30),
                usage_metric: UsageMetric::Cost,
                usage_breakdown: UsageBreakdown::Model,
                usage_months_scroll: ScrollHandle::new(),
                usage_months_scrollbar: ScrollbarState::new(),
                usage_project_filter,
                usage_projects_list,
                usage_projects_scrollbar: ScrollbarState::new(),
                usage_projects_rows: RefCell::new(Vec::new()),
                usage_projects_scale: Cell::new((0.0, true)),
                usage_chart_hover: None,
                usage_chart_bounds: Rc::default(),
                computer_use_app_icons: RefCell::new(HashMap::new()),
                computer_use_app_icon_loads: RefCell::new(HashSet::new()),
                open_in_apps: Rc::new(Vec::new()),
                cached_file_scripts: std::collections::HashMap::new(),
                pending_file_scripts: RefCell::new(HashSet::new()),
                model_picker_tab,
                model_picker_highlight: None,
                model_picker_scroll: ScrollHandle::new(),
                model_picker_scrollbar: ScrollbarState::new(),
                model_picker_empty_focus,
                branch_picker_mode: BranchPickerMode::Browse,
                branch_picker_highlight: None,
                branch_picker_list_state,
                branch_picker_row_cache: RefCell::new(Vec::new()),
                branch_snapshots: QueryCache::new(MAX_CACHED_WORKSPACES),
                visible_branch_snapshot: None,
                visible_workspace_repo_status: None,
                branch_operation_pending: false,
                commit_dialog: None,
                confirm_dialog: None,
                goal_dialog: None,
                goal_dialog_request: None,
                host_dialog: None,
                host_dialog_request: None,
                project_action_dialog: None,
                project_action_dialog_request: None,
                host_transports: padu_client::transport::TransportRegistry::new(),
                host_switch_pending: false,
                host_switch_generation: 0,
                onboarding,
                whats_new: None,
                pending_goal_operations: HashMap::new(),
                goal_runtime_starts: HashSet::new(),
                goal_observed_at: HashMap::new(),
                commit_operation: None,
                // Providers × workspaces; both scans are small, the cache
                // only exists to keep them off the frame path.
                slash_commands: QueryCache::new(2 * MAX_CACHED_WORKSPACES),
                slash_command_index: Rc::new(Vec::new()),
                slash_command_index_key: None,
                slash_command_index_loading: false,
                mention_files: QueryCache::new(MAX_CACHED_WORKSPACES),
                mention_file_index: Rc::new(Vec::new()),
                mention_file_index_path: None,
                mention_file_index_loading: false,
                composer_sources_stale: false,
                composer_autocomplete: autocomplete::AutocompleteUi::new(),
                composer_attachments,
                composer_embedded_notes: initial_composer_embedded_notes,
                image_preview: None,
                image_preview_generation: 0,
                note_preview: None,
                note_preview_generation: 0,
                remote_images: RefCell::new(HashMap::new()),
                conversation_background_image: RefCell::new(None),
                conversation_background_raw: RefCell::new(None),
                conversation_background_cache: RefCell::new(HashMap::new()),
                conversation_background_generation: Cell::new(0),
                event_wake_tx,
                task_state_sync_tx,
                task_state_sync_events,
                runtimes: HashMap::new(),
                runtime_attach_pending: HashSet::new(),
                runtime_attach_misses: HashMap::new(),
                background_work: HashMap::new(),
                last_background_work_tick: Instant::now(),
                submission_preparations: HashSet::new(),
                escape_stop_confirmation: EscapeStopConfirmation::default(),
                response_fork_preparations: HashMap::new(),
                pending_queue_drains: Vec::new(),
                stream_state_dirty: false,
                last_stream_save: Instant::now(),
                session_detail_lru: HashMap::new(),
                session_detail_tick: 0,
                activities_expanded: HashMap::new(),
                activities_show_all: HashSet::new(),
                expanded_activity_items: HashMap::new(),
                expanded_turns: HashSet::new(),
                expanded_changed_files: HashSet::new(),
                transcript_control_focuses: RefCell::new(HashMap::new()),
                session_navigation,
                session_rename: None,
                session_rename_input,
                sidebar_collapsed_groups: HashSet::new(),
                sidebar_project_reveal_counts: HashMap::new(),
                sidebar_group_header_focuses: RefCell::new(HashMap::new()),
                sidebar_project_new_task_focuses: RefCell::new(HashMap::new()),
                sidebar_show_more_focuses: RefCell::new(HashMap::new()),
                sidebar_session_focuses: RefCell::new(HashMap::new()),
                sidebar_visible,
                sidebar_width,
                right_panel_visible,
                right_panel_width,
                right_panel_fullscreen: false,
                right_panel_fullscreen_conversation: false,
                sidebar_slide: None,
                right_panel_slide: None,
                sidebar_rendered_width: if sidebar_visible { sidebar_width } else { 0.0 },
                right_panel_rendered_width: if right_panel_visible {
                    right_panel_width
                } else {
                    0.0
                },
                fps_counter_visible: false,
                panel_resize_drag: None,
                composer_max_height: selection_toolbar::COMPOSER_DEFAULT_MAX_HEIGHT,
                composer_resize_drag: None,
                composer_resize_focus: cx.focus_handle(),
                right_panel_session_states: HashMap::new(),
                right_panel_surfaces: Vec::new(),
                right_panel_active_surface: None,
                right_panel_tabs_scroll_handle: ScrollHandle::new(),
                right_panel_files_scroll_handle: ScrollHandle::new(),
                right_panel_files_scrollbar: ScrollbarState::new(),
                right_panel_diff_filter,
                right_panel_diff_list_state: ListState::new(0, ListAlignment::Top, px(512.0)),
                right_panel_diff_scrollbar: ScrollbarState::new(),
                right_panel_diff_h_scroll_handle: ScrollHandle::new(),
                right_panel_diff_h_scrollbar: ScrollbarState::new(),
                right_panel_diff_selection: TranscriptSelection::default(),
                right_panel_diff_tree_list_state: ListState::new(0, ListAlignment::Top, px(180.0))
                    .with_uniform_item_height(px(30.0)),
                right_panel_diff_tree_scrollbar: ScrollbarState::new(),
                right_panel_editor_scroll_handle: ScrollHandle::new(),
                right_panel_editor_scrollbar: ScrollbarState::new(),
                right_panel_editor_h_scroll_handle: ScrollHandle::new(),
                right_panel_editor_h_scrollbar: ScrollbarState::new(),
                file_preview_markdown: RefCell::new(None),
                file_preview_selection: TranscriptSelection::default(),
                file_preview_scroll_handle: ScrollHandle::new(),
                file_preview_scrollbar: ScrollbarState::new(),
                notes_editor_scroll_handle,
                notes_editor_scrollbar,
                right_panel_pending_tab_reveal: None,
                right_panel_pending_terminal_focus: None,
                right_panel_expanded_paths: HashSet::new(),
                right_panel_show_hidden_files: false,

                right_panel_inline_file_operation: None,
                right_panel_files_selected_path: None,
                right_panel_files_cursor: None,
                right_panel_file_tree_width: DEFAULT_FILE_TREE_WIDTH,
                right_panel_file_editors: HashMap::new(),
                right_panel_files_reconciled_path: None,
                file_search: None,
                right_panel_diff_source: ReviewDiffSource::default(),
                right_panel_diff_snapshot: None,
                right_panel_diff_loading: false,
                right_panel_diff_error: None,
                right_panel_diff_generation: 0,
                right_panel_diff_selected_file: None,
                right_panel_diff_expanded_paths: HashSet::new(),
                right_panel_diff_collapsed_files: HashSet::new(),
                right_panel_diff_visible_lines: Vec::new(),
                right_panel_diff_file_layout: right_panel::DiffFileLayout::default(),
                right_panel_diff_files_visible: true,
                right_panel_diff_tree_rows: RefCell::new(Vec::new()),
                right_panel_diff_tree_cursor: None,
                right_panel_working_tree: Vec::new(),
                working_trees: QueryCache::new(MAX_CACHED_WORKSPACES),
                workspace_queries_stale: false,
                right_panel_terminals: HashMap::new(),
                right_panel_browsers: HashMap::new(),
                right_panel_pending_browser_focus: None,
                right_panel_pending_browser_urls: HashMap::new(),
                right_panel_add_menu: bezel::ui::context_menu::ContextMenu::default(),
                right_panel_files_menu: bezel::ui::context_menu::ContextMenu::default(),
                sidebar_session_menu: bezel::ui::context_menu::ContextMenu::default(),
                chat_message_menu: bezel::ui::context_menu::ContextMenu::default(),
                right_panel_tab_reorder: bezel::ui::tabs::Reorder::new(),
                _keystroke_interceptor: None,
                scene_overlay_enabled,
                settings_page: None,
                workspace_page: WorkspacePage::Conversation,
                workspace_navigation: WorkspaceNavigation::default(),
                notes: Vec::new(),
                notes_selected: 0,
                notes_title,
                notes_body,
                notes_code_body,
                notes_search,
                notes_tags,
                notes_tags_list: Vec::new(),
                notes_layout: notes::NotesLayout::Rich,
                notes_turn_open: false,
                notes_list_collapsed: false,
                notes_split_ratio: 0.5,
                notes_save_generation: 0,
                notes_loaded: false,
                notes_load_pending: false,
                notes_load_generation: 0,
                notes_data_generation: 0,
                notes_filtered: RefCell::new(Vec::new()),
                notes_filtered_query: String::new(),
                notes_filtered_generation: 0,
                notes_visible_limit: notes::NOTES_PAGE_SIZE,
                notes_filtered_total: 0,
                notes_loading_more: false,
                notes_body_load_generation: 0,
                notes_list_state: ListState::new(0, ListAlignment::Top, px(480.0)),
                notes_scrollbar: ScrollbarState::new(),
                board_tasks: Vec::new(),
                board_loaded: false,
                board_load_pending: false,
                board_load_generation: 0,
                board_filter_project: None,
                board_filter_agent: None,
                board_filter_needs_attention: false,
                board_filter_sync_failed: false,
                board_search,
                board_selected_task_id: None,
                board_hydrated_task: None,
                board_new_task_modal_open: false,
                board_new_task_project_id: None,
                board_new_task_title,
                board_new_task_description,
                board_new_task_turn_open,
                board_new_task_agent: None,
                board_new_task_model: None,
                board_new_task_cancel_focus: cx.focus_handle(),
                board_new_task_preview: false,
                board_edit_title,
                board_edit_description,
                board_edit_turn_open,
                board_edit_labels,
                board_edit_labels_list: Vec::new(),
                board_edit_agent: None,
                board_edit_saving: false,
                board_edit_preview: false,
                board_markdown_preview: RefCell::new(MarkdownView::new()),
                board_collapsed_columns: std::collections::HashSet::new(),
                notification_permission:
                    crate::platform::NotificationPermissionStatus::NotDetermined,

                skills_catalog: None,
                skills_scan_generation: 0,
                skills_scan_pending: false,
                skills_scanned_at: None,
                skills_search,
                skills_list_state: ListState::new(0, ListAlignment::Top, px(512.0)),
                skills_scrollbar: ScrollbarState::new(),
                skills_rows: RefCell::new(Vec::new()),
                skills_selected: None,
                skills_detail_markdown: RefCell::new(None),
                skills_selection: TranscriptSelection::default(),
                skills_detail_scroll: ScrollHandle::new(),
                skills_detail_scrollbar: ScrollbarState::new(),
                skills_source_filter: None,
                skills_delete_arming: None,
                settings_scroll: ScrollHandle::new(),
                settings_scrollbar: ScrollbarState::new(),
                header_drag_armed: false,
                toast: startup_toast.map(|message| ToastState {
                    message,
                    tone: ToastTone::Alert,
                    id: 0,
                    timer_generation: 0,
                    duration_remaining: DEFAULT_TOAST_DURATION,
                    timer_started: None,
                    hovered: false,
                }),
                toast_generation: 0,
                copied_control_feedback: HashMap::new(),
                copied_control_generation: 0,
                copied_message_feedback: HashMap::new(),
                copied_message_generation: 0,
                copied_activity_feedback: HashMap::new(),
                copied_activity_generation: 0,
                message_edit: None,
                transcript_rows,
                anchored_transcript_rows,
                sidebar_list_state,
                sidebar_scrollbar: ScrollbarState::new(),
                sidebar_row_cache: RefCell::new(Vec::new()),
                sidebar_rows_fingerprint: Cell::new(None),
                sidebar_rows_snapshot: RefCell::new(Rc::new(Vec::new())),
                sidebar_branch_labels: RefCell::new(HashMap::new()),
                sidebar_branch_scan_fingerprint: Cell::new(None),
                sidebar_branch_scan_generation: Cell::new(0),
                transcript_row_kinds: RefCell::new(Vec::new()),
                transcript_row_kinds_fingerprint: Cell::new(None),
                transcript_navigation_turns: RefCell::new(Rc::new(Vec::new())),
                transcript_navigation_turns_fingerprint: Cell::new(None),
                assistant_footer_cache: RefCell::new(HashMap::new()),
                assistant_footer_fingerprint: Cell::new(None),
                hovered_response_row: None,
                checkpoint_ref_cache: RefCell::new(HashMap::new()),
                checkpoint_ref_generation: Cell::new(0),
                checkpoint_ref_prefetch: Cell::new(None),
                pending_checkpoint_captures: interrupted_turn_checkpoints,
                checkpoint_captures_in_flight: HashSet::new(),
                last_idle_session_sweep: Instant::now(),
                transcript_anchor: Cell::new(None),
                transcript_anchor_end_space: Rc::new(Cell::new(Pixels::ZERO)),
                transcript_anchor_following,
                transcript_tail_recheck,
                transcript_is_scrolled,
                transcript_scroll_to_bottom_visible: Cell::new(false),
                transcript_scrollbar_dragging: Cell::new(false),
                transcript_layout_width: Cell::new(Pixels::ZERO),
                message_markdown: RefCell::new(HashMap::new()),
                activity_markdown: RefCell::new(HashMap::new()),
                reasoning_window_starts: RefCell::new(HashMap::new()),
                activity_scroll_viewports: RefCell::new(HashMap::new()),
                activity_diffs: RefCell::new(HashMap::new()),
                activity_diff_viewports: RefCell::new(HashMap::new()),
                activity_section_flats: RefCell::new(HashMap::new()),
                markdown_link_handler,
                transcript_selection: TranscriptSelection::default(),
                transcript_focus: cx.focus_handle(),
                transcript_search: None,
                toast_selection: TranscriptSelection::default(),
                transcript_scrollbar: ScrollbarState::new(),
                menus: RefCell::new(HashMap::new()),
                navigation_rail: navigation_rail.clone(),
                navigation_rail_reset_generation: Cell::new(0),
                notes_heading_indicator_visible: true,
                notes_heading_rail: notes_heading_rail.clone(),
                notes_heading_rail_reset_generation: Cell::new(0),
                notes_headings_cache: RefCell::new(Rc::new(Vec::new())),
                notes_headings_fingerprint: Cell::new(None),
                header_pane: header_pane.clone(),
                composer_pane: composer_pane.clone(),
                sidebar_pane: sidebar_pane.clone(),
                sidebar_thinking_previews: RefCell::new(HashMap::new()),
                transcript_pane: transcript_pane.clone(),
                transcript_body: transcript_body.clone(),
                working_indicator: working_indicator.clone(),
                right_panel_pane: right_panel_pane.clone(),
                notes_pane: notes_pane.clone(),
                board_pane: board_pane.clone(),
                card_updated_events,
                time_label_wake: Cell::new(None),
                time_label_wake_generation: Cell::new(0),
                fps_last_frame: Instant::now(),
                fps_frame_count: 0,
                fps_value: 0,
            }
        });
        navigation_rail.update(cx, |rail, _| rail.set_padu(entity.downgrade()));
        notes_heading_rail.update(cx, |rail, _| rail.set_padu(entity.downgrade()));
        working_indicator.update(cx, |indicator, _| indicator.set_padu(entity.downgrade()));
        for pane in [
            &header_pane,
            &composer_pane,
            &sidebar_pane,
            &transcript_pane,
            &transcript_body,
            &right_panel_pane,
            &notes_pane,
            &board_pane,
        ] {
            pane.update(cx, |pane, cx| pane.bind(&entity, cx));
        }
        let initial_row_count = entity.read(cx).transcript_row_count();
        entity.read(cx).reset_transcript_rows(initial_row_count);
        // Everything launch needs from `git` or the filesystem, started now
        // that there is an entity to notify and deliberately not before the
        // first frame.
        entity.update(cx, |this, cx| {
            this.restart_task_state_sync();
            this.load_persisted_conversation_background(cx);
            for session_id in startup_live_session_ids {
                this.start_runtime_attachment(session_id, cx);
            }
            this.start_pending_checkpoint_captures(cx);
            // The autocomplete indexes prefetch alongside, so typing `/` or
            // `@` into the very first prompt already has data to draw.
            this.refresh_composer_sources(cx);
            // Re-detect providers after resolving the user's login-shell
            // environment off-thread. Detection then starts model and version
            // discovery for every CLI it finds, including nvm/fnm-managed
            // installs.
            this.refresh_provider_detection(None, cx);
            // The skill library too: the Skills settings page must open onto
            // data, not a scan.
            this.ensure_skills_catalog(false, cx);
            // And the header's "open project in app" targets, so its menu
            // lists installed apps and icons without ever probing on a frame.
            this.detect_open_in_apps(cx);
            this.sync_open_projects();
            let keystroke_listener =
                cx.listener(|this, event: &gpui::KeystrokeEvent, window, cx| {
                    this.handle_project_action_keystroke_event(event, window, cx);
                });
            this._keystroke_interceptor = Some(cx.intercept_keystrokes(keystroke_listener));
            if this.onboarding.open {
                window.focus(&this.onboarding.focus, cx);
            }
        });
        entity
    }

    pub(crate) fn sync_open_projects(&self) {
        let open_paths = self.state.projects.iter().map(|p| p.path.clone()).collect();
        padu_mcp::rail::set_open(open_paths);
    }
}

#[cfg(test)]
mod tests;
