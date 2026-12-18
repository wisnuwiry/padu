use bezel::ui::{context_menu::Place, icons::Icon, menu::Item};
use chrono::{Datelike as _, Local, NaiveDate};
use gpui::{BoxShadow, KeyBinding, Point, actions};

use super::*;
use crate::app::right_panel::EmptyStateCardAction;
use padu_client::sidebar as daemon_sidebar;

actions!(padu_sidebar, [CancelSessionRename]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SidebarSessionMenuAction {
    TogglePin(bool),
    Archive,
    Rename,
    CopyTaskLink,
    Remove,
}

fn session_task_link(cursor: Option<&ProviderResumeCursor>) -> Option<String> {
    cursor
        .and_then(ProviderResumeCursor::session_file)
        .map(|path| path.display().to_string())
}

fn provider_supports_task_link(provider: ProviderKind) -> bool {
    matches!(
        provider,
        ProviderKind::Cursor
            | ProviderKind::Grok
            | ProviderKind::OhMyPi
            | ProviderKind::Pi
            | ProviderKind::PiRust
    )
}

pub(crate) fn sidebar_session_context_menu_items(
    is_pinned: bool,
    is_busy: bool,
    has_session_file: bool,
) -> (Vec<Item>, Vec<Option<SidebarSessionMenuAction>>) {
    let mut items = Vec::new();
    let mut actions = Vec::new();

    items.push(
        Item::action(if is_pinned {
            tr!("session.unpin")
        } else {
            tr!("session.pin")
        })
        .with_icon(Icon::asset("icons/pin.svg")),
    );
    actions.push(Some(SidebarSessionMenuAction::TogglePin(!is_pinned)));

    let archive_item =
        Item::action(tr!("session.archive")).with_icon(Icon::asset("icons/archive.svg"));
    let archive_item = archive_item.disabled(is_busy);
    items.push(archive_item);
    actions.push(Some(SidebarSessionMenuAction::Archive));

    items.push(Item::Separator);
    actions.push(None);

    items.push(Item::action(tr!("common.rename")).with_icon(Icon::asset("icons/pencil.svg")));
    actions.push(Some(SidebarSessionMenuAction::Rename));

    let copy_link_item = Item::action(tr!("session.copy_task_link"))
        .with_icon(Icon::asset("icons/external-link.svg"));
    let copy_link_item = copy_link_item.disabled(!has_session_file);
    items.push(copy_link_item);
    actions.push(Some(SidebarSessionMenuAction::CopyTaskLink));

    items.push(Item::Separator);
    actions.push(None);

    items.push(Item::action(tr!("common.remove")).with_icon(Icon::asset("icons/trash.svg")));
    actions.push(Some(SidebarSessionMenuAction::Remove));

    (items, actions)
}

const SESSION_RENAME_PARENT_CONTEXT: &str = "SessionRename";
const SESSION_RENAME_FIELD_CONTEXT: &str = "SessionRename > TextInput";

/// Keep Escape inside the focused inline editor so it cancels the rename,
/// rather than falling through to the window-wide Stop action.
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        CancelSessionRename,
        Some(SESSION_RENAME_FIELD_CONTEXT),
    )]);
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SessionDateGroup {
    Today,
    Yesterday,
    ThisWeek,
    ThisMonth,
    ThisYear,
    More,
}

impl SessionDateGroup {
    /// Bridge from the daemon-owned engine (`padu_protocol::sidebar`) to the
    /// local presentation enum. The daemon's `Week`/`Month`/`Year` are this
    /// view's `ThisWeek`/`ThisMonth`/`ThisYear`.
    fn from_daemon(group: daemon_sidebar::SidebarDateGroup) -> Self {
        match group {
            daemon_sidebar::SidebarDateGroup::Today => Self::Today,
            daemon_sidebar::SidebarDateGroup::Yesterday => Self::Yesterday,
            daemon_sidebar::SidebarDateGroup::Week => Self::ThisWeek,
            daemon_sidebar::SidebarDateGroup::Month => Self::ThisMonth,
            daemon_sidebar::SidebarDateGroup::Year => Self::ThisYear,
            daemon_sidebar::SidebarDateGroup::More => Self::More,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Today => 0,
            Self::Yesterday => 1,
            Self::ThisWeek => 2,
            Self::ThisMonth => 3,
            Self::ThisYear => 4,
            Self::More => 5,
        }
    }

    fn label(self) -> String {
        match self {
            Self::Today => tr!("sidebar.today"),
            Self::Yesterday => tr!("sidebar.yesterday"),
            Self::ThisWeek => tr!("sidebar.this_week"),
            Self::ThisMonth => tr!("sidebar.this_month"),
            Self::ThisYear => tr!("sidebar.this_year"),
            Self::More => tr!("sidebar.more"),
        }
    }
}

/// Stable identity for a collapsible sidebar section. Keeping both variants in
/// one set preserves each view's disclosure state when the user switches
/// between Project and Updated grouping.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SidebarGroup {
    Pinned,
    Updated(SessionDateGroup),
    Project(Uuid),
    Projectless,
    Status(daemon_sidebar::SidebarGroupKind),
}

impl SidebarGroup {
    fn element_key(self) -> SharedString {
        match self {
            Self::Pinned => "pinned".into(),
            Self::Updated(group) => format!("updated-{}", group.index()).into(),
            Self::Project(project_id) => format!("project-{project_id}").into(),
            Self::Projectless => "projectless".into(),
            Self::Status(kind) => format!("status-{}", status_group_key(kind)).into(),
        }
    }

    fn mix_fingerprint(self, fingerprint: u64) -> u64 {
        match self {
            Self::Pinned => mix(fingerprint, 0x001),
            Self::Updated(group) => mix(fingerprint, group.index() as u64 + 1),
            Self::Project(project_id) => mix_uuid(mix(fingerprint, 0x100), project_id),
            Self::Projectless => mix(fingerprint, 0x200),
            Self::Status(kind) => mix(fingerprint, 0x300 + status_group_key(kind) as u64),
        }
    }
}

fn session_status_fingerprint(status: SessionStatus) -> u64 {
    match status {
        SessionStatus::Idle => 1,
        SessionStatus::Connecting => 2,
        SessionStatus::Working => 3,
        SessionStatus::Waiting => 4,
        SessionStatus::Failed => 5,
    }
}

fn status_group_key(kind: daemon_sidebar::SidebarGroupKind) -> u8 {
    match kind {
        daemon_sidebar::SidebarGroupKind::NeedsYou => 1,
        daemon_sidebar::SidebarGroupKind::Running => 2,
        daemon_sidebar::SidebarGroupKind::Unread => 3,
        daemon_sidebar::SidebarGroupKind::Reviewed => 4,
        daemon_sidebar::SidebarGroupKind::Pinned
        | daemon_sidebar::SidebarGroupKind::Updated
        | daemon_sidebar::SidebarGroupKind::Project
        | daemon_sidebar::SidebarGroupKind::Projectless => 0,
    }
}

fn sidebar_grouping_label(grouping: SidebarGrouping) -> String {
    match grouping {
        SidebarGrouping::Project => tr!("sidebar.grouping_project"),
        SidebarGrouping::Updated => tr!("sidebar.grouping_updated"),
        SidebarGrouping::Status => tr!("sidebar.grouping_status"),
    }
}

fn status_group_label(kind: daemon_sidebar::SidebarGroupKind) -> String {
    match kind {
        daemon_sidebar::SidebarGroupKind::NeedsYou => tr!("sidebar.status_needs_you"),
        daemon_sidebar::SidebarGroupKind::Running => tr!("sidebar.status_running"),
        daemon_sidebar::SidebarGroupKind::Unread => tr!("sidebar.status_unread"),
        daemon_sidebar::SidebarGroupKind::Reviewed => tr!("sidebar.status_reviewed"),
        daemon_sidebar::SidebarGroupKind::Pinned => tr!("sidebar.pinned"),
        daemon_sidebar::SidebarGroupKind::Updated => tr!("sidebar.today"),
        daemon_sidebar::SidebarGroupKind::Project
        | daemon_sidebar::SidebarGroupKind::Projectless => tr!("project.no_project_name"),
    }
}

fn sidebar_ordering_label(ordering: SidebarOrdering) -> String {
    match ordering {
        SidebarOrdering::Newest => tr!("sidebar.ordering_newest"),
        SidebarOrdering::Oldest => tr!("sidebar.ordering_oldest"),
    }
}

fn session_group_header(theme: &Theme) -> Div {
    div()
        .h(sp(SIDEBAR_GROUP_HEADER_HEIGHT))
        .px(sp(6.0))
        .flex()
        .items_center()
        .text_size(sp(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text_secondary)
}

fn append_sidebar_group_rows(
    rows: &mut Vec<SidebarRow>,
    group: SidebarGroup,
    sessions: &[Uuid],
    collapsed: bool,
    show_more: bool,
) {
    if sessions.is_empty() && !show_more {
        return;
    }

    rows.push(SidebarRow::Header(group));
    if !collapsed {
        rows.extend(sessions.iter().copied().map(SidebarRow::Session));
        if show_more {
            rows.push(SidebarRow::ShowMore(group));
        }
    }
    if group == SidebarGroup::Pinned {
        rows.push(SidebarRow::PinnedSeparator);
    } else {
        rows.push(SidebarRow::GroupSpacer);
    }
}

fn updater_button_available_content(
    foreground: Hsla,
    label: SharedString,
    label_reveal: f32,
) -> Div {
    div()
        .relative()
        .size_full()
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .opacity(1.0 - label_reveal)
                .child(icon("icons/download.svg", 12.0, foreground)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .opacity(label_reveal)
                .child(label),
        )
}

/// Height of a session card plus the separation reserved beneath it in the
/// virtualized sidebar list. Keep the gap inside the list row so measured and
/// estimated heights stay identical for off-screen sessions.
const SIDEBAR_SESSION_CARD_HEIGHT: f32 = 51.0;

/// Status rows add two excerpts under the title. Each excerpt is `lines`
/// high at the sidebar's 15px meta line.
fn status_session_card_height(lines: u8) -> f32 {
    60.0 + 30.0 * f32::from(lines.clamp(1, 3))
}

fn sidebar_preview_line(
    label: SharedString,
    text: String,
    lines: u8,
    text_color: gpui::Hsla,
    label_color: gpui::Hsla,
) -> Div {
    div()
        .min_w_0()
        .flex()
        .items_start()
        .gap(sp(4.0))
        .child(
            div()
                .flex_none()
                .text_size(sp(12.5))
                .line_height(sp(15.0))
                .text_color(label_color)
                .line_clamp(1)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(sp(12.5))
                .line_height(sp(15.0))
                .text_color(text_color)
                .line_clamp(usize::from(lines))
                .child(text),
        )
}
const SIDEBAR_PROJECT_SESSION_CARD_HEIGHT: f32 = 34.0;
const SIDEBAR_SESSION_ROW_GAP: f32 = 1.0;
const SIDEBAR_SESSION_ROW_HEIGHT: f32 = SIDEBAR_SESSION_CARD_HEIGHT + SIDEBAR_SESSION_ROW_GAP;
const SIDEBAR_PROJECT_SESSION_ROW_HEIGHT: f32 =
    SIDEBAR_PROJECT_SESSION_CARD_HEIGHT + SIDEBAR_SESSION_ROW_GAP;
const SIDEBAR_ACTION_ROW_HEIGHT: f32 = 32.0;

const SIDEBAR_GROUP_HEADER_HEIGHT: f32 = 28.0;
const SIDEBAR_GROUP_HEADER_BOTTOM_GAP: f32 = 2.0;
const SIDEBAR_SHOW_MORE_ROW_HEIGHT: f32 = 30.0;
const SIDEBAR_GROUP_SPACER_HEIGHT: f32 = 10.0;
const SIDEBAR_PINNED_SEPARATOR_HEIGHT: f32 = 9.0;
const SIDEBAR_GROUP_CHILD_PADDING: f32 = 25.0;
/// Recent-window and reveal batch come from the daemon-owned engine so every
/// client paginates project history identically.
use daemon_sidebar::{SIDEBAR_PROJECT_RECENT_WINDOW_SECONDS, SIDEBAR_PROJECT_REVEAL_BATCH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SidebarSessionDotKind {
    Selected,
    NeedsApproval,
    UnreadComplete,
    Default,
}

pub(super) fn sidebar_session_dot_kind(
    selected: bool,
    status: SessionStatus,
    unread: bool,
) -> SidebarSessionDotKind {
    if selected {
        SidebarSessionDotKind::Selected
    } else if status == SessionStatus::Waiting {
        SidebarSessionDotKind::NeedsApproval
    } else if unread && matches!(status, SessionStatus::Idle | SessionStatus::Failed) {
        SidebarSessionDotKind::UnreadComplete
    } else {
        SidebarSessionDotKind::Default
    }
}

/// The session row's trailing time: how long the live turn has been working,
/// or how long ago the agent last replied. A session that has never replied
/// shows nothing.
pub(super) fn session_time_label(session: &AgentSession, now: u64) -> Option<String> {
    if session.is_busy()
        && let Some(turn) = session
            .turns
            .last()
            .filter(|turn| turn.status == TurnStatus::Running)
    {
        return Some(tr!(
            "sidebar.working",
            elapsed = format_working_elapsed(now.saturating_sub(turn.started_at))
        ));
    }
    session
        .last_reply_at
        .map(|last_reply_at| format_time_ago(now.saturating_sub(last_reply_at)))
}

#[derive(Clone)]
struct SessionTooltip {
    title: SharedString,
    project: SharedString,
    host: SharedString,
    provider_kind: ProviderKind,
    model: Option<SharedString>,
    branch: Option<SharedString>,
    runtime_mode: Option<SharedString>,
    runtime_mode_icon: &'static str,
    status_text: Option<SharedString>,
    status: SessionStatus,
    activity_time: Option<SharedString>,
    turn_count: usize,
    context_tokens: Option<String>,
    goal: Option<SharedString>,
}

impl SessionTooltip {
    fn build(self, _window: &mut Window, cx: &mut App) -> gpui::AnyView {
        cx.new(|_| self).into()
    }
}

impl Render for SessionTooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let bezel_theme = bezel::theme::Theme::of(cx);
        let surface_radius = bezel::theme::Theme::surface_radius();
        let control_radius = bezel::theme::Theme::control_radius();
        let is_remote_host =
            self.host.as_ref() != "Local" && self.host.as_ref() != tr!("host.local").as_str();

        let card = div()
            .min_w(sp(240.0))
            .max_w(sp(320.0))
            .px(sp(12.0))
            .py(sp(10.0))
            .rounded(sp(surface_radius))
            .flex()
            .flex_col()
            .gap(sp(8.0))
            // Prominent title with increased font size
            .child(
                div()
                    .text_size(sp(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(sp(18.0))
                    .text_color(theme.text)
                    .whitespace_normal()
                    .child(self.title.clone()),
            )
            // Optional goal / pursuit
            .when_some(self.goal.clone(), |el, goal| {
                el.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(sp(5.0))
                        .text_size(sp(12.0))
                        .line_height(sp(15.0))
                        .text_color(theme.text_secondary)
                        .child(icon("icons/target.svg", 13.0, theme.accent))
                        .child(div().flex_1().min_w_0().whitespace_normal().child(goal)),
                )
            })
            // Primary metadata chips
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(sp(5.0))
                    .flex_wrap()
                    .when_some(self.model.clone(), |row, model| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sp(4.0))
                                .px(sp(6.0))
                                .py(sp(2.5))
                                .rounded(sp(control_radius))
                                .bg(theme.overlay)
                                .text_size(sp(11.0))
                                .text_color(theme.text_secondary)
                                .child(icon(
                                    provider_icon(self.provider_kind),
                                    11.0,
                                    provider_color(&theme, self.provider_kind),
                                ))
                                .child(model),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(sp(4.0))
                            .px(sp(6.0))
                            .py(sp(2.5))
                            .rounded(sp(control_radius))
                            .bg(theme.overlay)
                            .text_size(sp(11.0))
                            .text_color(theme.text_secondary)
                            .child(icon("icons/folder.svg", 11.0, theme.text_tertiary))
                            .child(self.project.clone()),
                    )
                    .when_some(self.branch.clone(), |row, branch| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sp(4.0))
                                .px(sp(6.0))
                                .py(sp(2.5))
                                .rounded(sp(control_radius))
                                .bg(theme.overlay)
                                .text_size(sp(11.0))
                                .text_color(theme.text_secondary)
                                .child(icon("icons/git-branch.svg", 11.0, theme.accent))
                                .child(branch),
                        )
                    })
                    .when_some(self.runtime_mode.clone(), |row, mode| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sp(4.0))
                                .px(sp(6.0))
                                .py(sp(2.5))
                                .rounded(sp(control_radius))
                                .bg(theme.overlay)
                                .text_size(sp(11.0))
                                .text_color(theme.text_secondary)
                                .child(icon(self.runtime_mode_icon, 11.0, theme.text_tertiary))
                                .child(mode),
                        )
                    })
                    .when(is_remote_host, |row| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sp(4.0))
                                .px(sp(6.0))
                                .py(sp(2.5))
                                .rounded(sp(control_radius))
                                .bg(theme.overlay)
                                .text_size(sp(11.0))
                                .text_color(theme.text_secondary)
                                .child(icon("icons/server.svg", 11.0, theme.text_tertiary))
                                .child(self.host.clone()),
                        )
                    }),
            )
            // Secondary metrics & recency footer
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(sp(10.0))
                    .text_size(sp(11.0))
                    .text_color(theme.text_tertiary)
                    .when_some(self.activity_time.clone(), |row, time| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sp(3.5))
                                .child(icon("icons/clock.svg", 11.0, theme.text_ghost))
                                .child(time),
                        )
                    })
                    .when(self.turn_count > 0, |row| {
                        let count = self.turn_count;
                        let label = format!("{count} turn{}", if count == 1 { "" } else { "s" });
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sp(3.5))
                                .child(icon("icons/list-checks.svg", 11.0, theme.text_ghost))
                                .child(label),
                        )
                    })
                    .when_some(self.context_tokens.clone(), |row, tokens| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sp(3.5))
                                .child(icon("icons/zap.svg", 11.0, theme.text_ghost))
                                .child(tokens),
                        )
                    }),
            )
            // Live status banner (if active/waiting/failed)
            .when_some(self.status_text.clone(), |el, status_text| {
                let status_color = status_color(&theme, self.status);
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sp(5.0))
                        .px(sp(6.0))
                        .py(sp(3.0))
                        .rounded(sp(control_radius))
                        .bg(status_color.opacity(0.10))
                        .text_size(sp(11.0))
                        .text_color(status_color)
                        .when(
                            matches!(
                                self.status,
                                SessionStatus::Working | SessionStatus::Connecting
                            ),
                            |e| {
                                e.child(motion::spin_slow(icon(
                                    "icons/loader-circle.svg",
                                    11.0,
                                    status_color,
                                )))
                            },
                        )
                        .when(self.status == SessionStatus::Waiting, |e| {
                            e.child(icon("icons/alert.svg", 11.0, status_color))
                        })
                        .when(self.status == SessionStatus::Failed, |e| {
                            e.child(icon("icons/x.svg", 11.0, status_color))
                        })
                        .child(div().font_weight(FontWeight::MEDIUM).child(status_text)),
                )
            });
        div().pt(sp(4.0)).pl(sp(2.0)).child(bezel::ui::surface::of(
            "session-tooltip-surface",
            bezel_theme.popover_surface,
            |_, _, _| card,
        ))
    }
}

/// Daemon-owned sort & grouping engine.
///
/// Sorting, date-bucket grouping, project grouping, and pagination (recent
/// window plus an always-visible per-project minimum, extended by "show
/// more") all live in `padu_protocol::sidebar` — the exact function the
/// daemon's `GetSidebarGroups` RPC runs over its authoritative task state.
/// The desktop calls it synchronously over its synced session snapshot (which
/// mirrors daemon state) so `render` never performs IPC; remote web clients
/// use the RPC. Row building, collapsed sections, and reveal counts below are
/// presentation state that travels with the request / renders the response.
fn daemon_sidebar_view(
    projects: &[Project],
    sessions: &[AgentSession],
    grouping: SidebarGrouping,
    ordering: SidebarOrdering,
    today: NaiveDate,
    now: u64,
    revealed_older: &HashMap<String, u32>,
) -> Vec<daemon_sidebar::SidebarGroupView> {
    let offset = Local::now().offset().local_minus_utc();
    daemon_sidebar::build_sidebar_groups(
        projects,
        sessions,
        grouping,
        ordering,
        today,
        now,
        offset,
        revealed_older,
    )
}

/// Convert the daemon's per-section reveal counts (keyed by local
/// [`SidebarGroup`]) to the wire ids the engine expects.
fn daemon_revealed_older(counts: &HashMap<SidebarGroup, usize>) -> HashMap<String, u32> {
    counts
        .iter()
        .map(|(group, count)| {
            let (kind, date_group, project_id) = match *group {
                SidebarGroup::Pinned => (daemon_sidebar::SidebarGroupKind::Pinned, None, None),
                SidebarGroup::Updated(group) => (
                    daemon_sidebar::SidebarGroupKind::Updated,
                    Some(daemon_date_group(group)),
                    None,
                ),
                SidebarGroup::Project(project_id) => (
                    daemon_sidebar::SidebarGroupKind::Project,
                    None,
                    Some(project_id),
                ),
                SidebarGroup::Projectless => {
                    (daemon_sidebar::SidebarGroupKind::Projectless, None, None)
                }
                SidebarGroup::Status(kind) => (kind, None, None),
            };
            (
                daemon_sidebar::sidebar_group_id(kind, date_group, project_id),
                u32::try_from(*count).unwrap_or(u32::MAX),
            )
        })
        .collect()
}

fn daemon_date_group(group: SessionDateGroup) -> daemon_sidebar::SidebarDateGroup {
    match group {
        SessionDateGroup::Today => daemon_sidebar::SidebarDateGroup::Today,
        SessionDateGroup::Yesterday => daemon_sidebar::SidebarDateGroup::Yesterday,
        SessionDateGroup::ThisWeek => daemon_sidebar::SidebarDateGroup::Week,
        SessionDateGroup::ThisMonth => daemon_sidebar::SidebarDateGroup::Month,
        SessionDateGroup::ThisYear => daemon_sidebar::SidebarDateGroup::Year,
        SessionDateGroup::More => daemon_sidebar::SidebarDateGroup::More,
    }
}

/// Map one daemon group to the local collapsible section identity.
fn sidebar_group_for_view(group: &daemon_sidebar::SidebarGroupView) -> SidebarGroup {
    match group.kind {
        daemon_sidebar::SidebarGroupKind::Pinned => SidebarGroup::Pinned,
        daemon_sidebar::SidebarGroupKind::Updated => SidebarGroup::Updated(
            group
                .date_group
                .map(SessionDateGroup::from_daemon)
                .unwrap_or(SessionDateGroup::Today),
        ),
        daemon_sidebar::SidebarGroupKind::Project => group
            .project_id
            .map(SidebarGroup::Project)
            .unwrap_or(SidebarGroup::Projectless),
        daemon_sidebar::SidebarGroupKind::Projectless => SidebarGroup::Projectless,
        daemon_sidebar::SidebarGroupKind::NeedsYou
        | daemon_sidebar::SidebarGroupKind::Running
        | daemon_sidebar::SidebarGroupKind::Unread
        | daemon_sidebar::SidebarGroupKind::Reviewed => SidebarGroup::Status(group.kind),
    }
}

fn persisted_sidebar_branch_label(workspace: &SessionWorkspace) -> Option<&str> {
    match workspace {
        SessionWorkspace::Local => None,
        SessionWorkspace::NewWorktree { base_branch } => base_branch.as_deref(),
        SessionWorkspace::Worktree { branch, .. } => Some(branch.as_str()),
    }
    .filter(|branch| !branch.is_empty())
}

/// Branch shown beside the project name. A worktree uses the branch stored on
/// the session; an ordinary checkout uses the cached HEAD for that project.
fn sidebar_row_branch_label(
    workspace: &SessionWorkspace,
    project: Option<&Project>,
    labels: &HashMap<PathBuf, SharedString>,
) -> Option<SharedString> {
    if let Some(branch) = persisted_sidebar_branch_label(workspace) {
        return Some(SharedString::from(branch));
    }
    let project = project.filter(|project| !project.is_projectless())?;
    labels.get(&project.path).cloned()
}

/// Compact "how long ago" for the sidebar: "just now", then one coarse unit —
/// "5m", "3h", "420d". Days are the largest unit so a glance still reads as a
/// count rather than a date.
pub(super) fn format_time_ago(seconds: u64) -> String {
    match seconds {
        0..=59 => tr!("sidebar.just_now"),
        60..=3_599 => tr!("sidebar.minutes_ago", count = seconds / 60),
        3_600..=86_399 => tr!("sidebar.hours_ago", count = seconds / 3_600),
        _ => tr!("sidebar.days_ago", count = seconds / 86_400),
    }
}

/// One row of the virtualized sidebar session history.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SidebarRow {
    /// Opens the window-wide command palette and scrolls with history.
    Search,
    /// Opens the task board workspace.
    #[allow(dead_code)]
    Board,
    /// Opens the notes workspace.
    Notes,
    /// Group header; the first row also carries the sidebar actions.
    Header(SidebarGroup),
    /// A started session.
    Session(Uuid),
    /// Reveals the next batch of older sessions in a project section.
    ShowMore(SidebarGroup),
    /// Spacing between date groups.
    GroupSpacer,
    /// Visual divider between pinned and regular groups.
    PinnedSeparator,
}

fn sidebar_session_row_index(rows: &[SidebarRow], session_id: Uuid) -> Option<usize> {
    rows.iter()
        .position(|row| *row == SidebarRow::Session(session_id))
}

fn sidebar_session_row_height(grouping: SidebarGrouping, preview_lines: u8) -> f32 {
    match grouping {
        SidebarGrouping::Project => SIDEBAR_PROJECT_SESSION_ROW_HEIGHT,
        SidebarGrouping::Updated => SIDEBAR_SESSION_ROW_HEIGHT,
        SidebarGrouping::Status => status_session_card_height(preview_lines) + SIDEBAR_SESSION_ROW_GAP,
    }
}

fn sidebar_row_height(row: SidebarRow, grouping: SidebarGrouping, preview_lines: u8) -> Pixels {
    sx(match row {
        SidebarRow::Search => SIDEBAR_ACTION_ROW_HEIGHT,
        SidebarRow::Board => SIDEBAR_ACTION_ROW_HEIGHT,
        SidebarRow::Notes => SIDEBAR_ACTION_ROW_HEIGHT,
        SidebarRow::Header(_) => SIDEBAR_GROUP_HEADER_HEIGHT + SIDEBAR_GROUP_HEADER_BOTTOM_GAP,
        SidebarRow::Session(_) => sidebar_session_row_height(grouping, preview_lines),
        SidebarRow::ShowMore(_) => SIDEBAR_SHOW_MORE_ROW_HEIGHT,
        SidebarRow::GroupSpacer => SIDEBAR_GROUP_SPACER_HEIGHT,
        SidebarRow::PinnedSeparator => SIDEBAR_PINNED_SEPARATOR_HEIGHT,
    })
}

fn sidebar_bottom_aligned_offset(
    rows: &[SidebarRow],
    target: usize,
    viewport_height: Pixels,
    grouping: SidebarGrouping,
    preview_lines: u8,
) -> ListOffset {
    let mut item_ix = target;
    let mut height = sidebar_row_height(rows[target], grouping, preview_lines);
    while item_ix > 0 && height < viewport_height {
        item_ix -= 1;
        height += sidebar_row_height(rows[item_ix], grouping, preview_lines);
    }
    ListOffset {
        item_ix,
        offset_in_item: (height - viewport_height).max(Pixels::ZERO),
    }
}

fn reveal_sidebar_list_row(
    list: &ListState,
    rows: &[SidebarRow],
    index: usize,
    grouping: SidebarGrouping,
    preview_lines: u8,
) {
    let viewport = list.viewport_bounds();
    if viewport.size.height <= Pixels::ZERO {
        return;
    }
    if let Some(item) = list.bounds_for_item(index) {
        if item.top() >= viewport.top() && item.bottom() <= viewport.bottom() {
            return;
        }
        list.scroll_to_reveal_item(index);
    } else if index <= list.logical_scroll_top().item_ix {
        list.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: Pixels::ZERO,
        });
    } else {
        // Off-screen rows have not necessarily been measured yet. Their
        // sidebar heights are fixed, so align a lower target to the viewport
        // bottom just like scrollIntoView({ block: "nearest" }).
        list.scroll_to(sidebar_bottom_aligned_offset(
            rows,
            index,
            viewport.size.height,
            grouping,
            preview_lines,
        ));
    }
}

impl Padu {
    pub(super) fn window_drag_region(
        &self,
        region: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // Windows drags from the hit test, not from a mouse-move handler:
        // `DefWindowProc` moves the window once the region reports itself as
        // caption, and performs the user's configured double-click action.
        #[cfg(target_os = "windows")]
        let region = region.window_control_area(gpui::WindowControlArea::Drag);

        region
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
    // ── Sidebar ────────────────────────────────────────────────────────────

    fn render_fps_counter(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let fps = self.fps_value;
        let dot = if fps == 0 {
            theme.text_ghost
        } else if fps >= 55 {
            theme.success
        } else if fps >= 30 {
            theme.warning
        } else {
            theme.danger
        };
        div()
            .flex_none()
            .h(sp(26.0))
            .px(sp(6.0))
            .flex()
            .items_center()
            .gap(sp(5.0))
            .text_size(sp(12.5))
            .line_height(sp(0.0))
            .child(div().w(sp(6.0)).h(sp(6.0)).rounded_full().bg(dot))
            .child(
                div()
                    .text_color(theme.text_tertiary)
                    .font_family(crate::md::render::MONO_FAMILY)
                    .child(SharedString::from(format!("{fps} FPS"))),
            )
    }

    pub(super) fn render_sidebar_toggle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let label = if self.sidebar_visible {
            tr!("sidebar.close")
        } else {
            tr!("sidebar.open")
        };
        div()
            .id("toggle-sidebar")
            .w(sp(26.0))
            .h(sp(26.0))
            .flex_none()
            .rounded(sp(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|element| element.bg(theme.overlay))
            .active(|element| element.bg(theme.overlay_strong))
            .tooltip(Tooltip::with_shortcut(
                label,
                crate::platform::primary_shortcut("⌘B", "Ctrl+B"),
            ))
            .child(icon("icons/panel-left.svg", 14.0, theme.text_tertiary))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.set_sidebar_visible(!this.sidebar_visible, cx);
            }))
    }

    pub(super) fn render_history_button(
        &self,
        id: &'static str,
        icon_path: &'static str,
        enabled: bool,
        navigate_back: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let shortcut = if navigate_back {
            crate::platform::primary_shortcut("⌘[", "Ctrl+[")
        } else {
            crate::platform::primary_shortcut("⌘]", "Ctrl+]")
        };
        let label = if navigate_back {
            tr!("sidebar.back")
        } else {
            tr!("sidebar.forward")
        };
        div()
            .id(id)
            .w(sp(26.0))
            .h(sp(26.0))
            .flex_none()
            .rounded(sp(6.0))
            .flex()
            .items_center()
            .justify_center()
            .tooltip(Tooltip::with_shortcut(label, shortcut))
            .when(enabled, |el| el.cursor_pointer())
            .when(!enabled, |el| el.cursor_default())
            .when(!enabled, |element| element.opacity(0.35))
            .when(enabled, |element| {
                element
                    .hover(|element| element.bg(theme.overlay))
                    .active(|element| element.bg(theme.overlay_strong))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if navigate_back {
                            this.navigate_back_action(&NavigateBack, window, cx);
                        } else {
                            this.navigate_forward_action(&NavigateForward, window, cx);
                        }
                    }))
            })
            .child(icon(icon_path, 14.0, theme.text_tertiary))
    }

    pub(super) fn render_sidebar_navigation_controls(
        &self,
        show_history: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(sp(6.0))
            .child(self.render_sidebar_toggle(cx))
            .when(show_history, |element| {
                element.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sp(2.0))
                        .child(self.render_history_button(
                            "navigate-back",
                            "icons/arrow-left.svg",
                            self.workspace_navigation.back_target().is_some()
                                || !self.session_navigation.back.is_empty(),
                            true,
                            cx,
                        ))
                        .child(self.render_history_button(
                            "navigate-forward",
                            "icons/arrow-right.svg",
                            self.workspace_navigation.forward_target().is_some()
                                || !self.session_navigation.forward.is_empty(),
                            false,
                            cx,
                        )),
                )
            })
    }

    fn render_sidebar_titlebar(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("sidebar-titlebar")
            .h(sp(48.0))
            .flex_none()
            .flex()
            .items_center()
            .children(self.render_client_window_controls(
                super::window_chrome::WindowControlSide::Left,
                window,
                cx,
            ))
            .child(
                self.window_drag_region(
                    div()
                        .id("sidebar-traffic-light-drag-region")
                        .w(px(TRAFFIC_LIGHT_CLEARANCE))
                        .h_full()
                        .flex_none(),
                    cx,
                ),
            )
            .child(self.render_sidebar_navigation_controls(true, cx))
            .child(self.window_drag_region(
                div().id("sidebar-titlebar-drag-region").h_full().flex_1(),
                cx,
            ))
    }

    fn render_sidebar_header_actions(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let menu = self.menu_handle("sidebar-options", cx);
        let menu_open = menu.is_open();
        let weak = cx.entity().downgrade();
        let grouping = self.state.sidebar_grouping;
        let ordering = self.state.sidebar_ordering;
        let preview_lines = self.state.sidebar_preview_lines.clamp(1, 3);
        let options = dropdown_menu(
            div()
                .id("sidebar-options")
                .w(sp(20.0))
                .h(sp(20.0))
                .rounded(sp(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .focus_visible(|style| style.border_1().border_color(theme.accent))
                .when(menu_open, |element| element.bg(theme.overlay_strong))
                .hover(|element| element.bg(theme.overlay))
                .active(|element| element.bg(theme.overlay_strong))
                .tooltip(Tooltip::text(tr!("sidebar.options")))
                .child(icon("icons/list-filter.svg", 14.0, theme.text_secondary)),
            "sidebar-options-menu",
            &menu,
            MenuAlign::BelowLeft,
            move |_| {
                let grouping_weak = weak.clone();
                let ordering_weak = weak.clone();
                let preview_weak = weak.clone();
                let mut items = vec![
                    MenuItem::submenu_with_value(
                        tr!("sidebar.grouping"),
                        sidebar_grouping_label(grouping),
                        move |_| {
                            let project_weak = grouping_weak.clone();
                            let updated_weak = grouping_weak.clone();
                            let status_weak = grouping_weak.clone();
                            vec![
                                MenuItem::new(tr!("sidebar.grouping_project"), move |_, cx| {
                                    let _ = project_weak.update(cx, |this, cx| {
                                        this.set_sidebar_grouping(SidebarGrouping::Project, cx);
                                    });
                                })
                                .selected(grouping == SidebarGrouping::Project),
                                MenuItem::new(tr!("sidebar.grouping_updated"), move |_, cx| {
                                    let _ = updated_weak.update(cx, |this, cx| {
                                        this.set_sidebar_grouping(SidebarGrouping::Updated, cx);
                                    });
                                })
                                .selected(grouping == SidebarGrouping::Updated),
                                MenuItem::new(tr!("sidebar.grouping_status"), move |_, cx| {
                                    let _ = status_weak.update(cx, |this, cx| {
                                        this.set_sidebar_grouping(SidebarGrouping::Status, cx);
                                    });
                                })
                                .selected(grouping == SidebarGrouping::Status),
                            ]
                        },
                    ),
                    MenuItem::submenu_with_value(
                        tr!("sidebar.ordering"),
                        sidebar_ordering_label(ordering),
                        move |_| {
                            let newest_weak = ordering_weak.clone();
                            let oldest_weak = ordering_weak.clone();
                            vec![
                                MenuItem::new(tr!("sidebar.ordering_newest"), move |_, cx| {
                                    let _ = newest_weak.update(cx, |this, cx| {
                                        this.set_sidebar_ordering(SidebarOrdering::Newest, cx);
                                    });
                                })
                                .selected(ordering == SidebarOrdering::Newest),
                                MenuItem::new(tr!("sidebar.ordering_oldest"), move |_, cx| {
                                    let _ = oldest_weak.update(cx, |this, cx| {
                                        this.set_sidebar_ordering(SidebarOrdering::Oldest, cx);
                                    });
                                })
                                .selected(ordering == SidebarOrdering::Oldest),
                            ]
                        },
                    ),
                ];
                // Excerpts are drawn only in status grouping, so the line
                // count is meaningless for project and updated.
                if grouping == SidebarGrouping::Status {
                    items.push(MenuItem::submenu_with_value(
                        tr!("sidebar.preview_lines"),
                        tr!("sidebar.preview_lines_n", count = preview_lines),
                        move |_| {
                            let weak_1 = preview_weak.clone();
                            let weak_2 = preview_weak.clone();
                            let weak_3 = preview_weak.clone();
                            vec![
                                MenuItem::new(tr!("sidebar.preview_lines_n", count = 1), move |_, cx| {
                                    let _ = weak_1.update(cx, |this, cx| {
                                        this.set_sidebar_preview_lines(1, cx);
                                    });
                                })
                                .selected(preview_lines == 1),
                                MenuItem::new(tr!("sidebar.preview_lines_n", count = 2), move |_, cx| {
                                    let _ = weak_2.update(cx, |this, cx| {
                                        this.set_sidebar_preview_lines(2, cx);
                                    });
                                })
                                .selected(preview_lines == 2),
                                MenuItem::new(tr!("sidebar.preview_lines_n", count = 3), move |_, cx| {
                                    let _ = weak_3.update(cx, |this, cx| {
                                        this.set_sidebar_preview_lines(3, cx);
                                    });
                                })
                                .selected(preview_lines == 3),
                            ]
                        },
                    ));
                }
                items
            },
        );
        let add_project = div()
            .id("add-project")
            .tab_index(0)
            .w(sp(20.0))
            .h(sp(22.0))
            .rounded(sp(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .hover(|element| element.bg(theme.overlay))
            .active(|element| element.bg(theme.overlay_strong))
            .tooltip(Tooltip::with_shortcut(
                tr!("project.new_project"),
                crate::platform::primary_shortcut("⌘O", "Ctrl+O"),
            ))
            .child(icon("icons/folder-new.svg", 14.0, theme.text_secondary))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.add_project(cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.add_project(cx);
                    cx.stop_propagation();
                }
            }));

        div()
            .flex()
            .items_center()
            .gap(sp(2.0))
            .child(options)
            .child(add_project)
    }

    fn render_sidebar_action_row(
        &self,
        id: &'static str,
        icon_path: &'static str,
        label: String,
        shortcut: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = Theme::current(cx);
        let bezel_theme = bezel::theme::Theme::of(cx);
        div()
            .id(id)
            .tab_index(0)
            .w_full()
            .h(sp(SIDEBAR_ACTION_ROW_HEIGHT))
            .flex_none()
            .px(sp(6.0))
            .rounded(sp(bezel::theme::Theme::control_radius()))
            .flex()
            .items_center()
            .gap(sp(10.0))
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .hover(|element| element.bg(bezel_theme.element_hover))
            .active(|element| element.bg(bezel_theme.element_active))
            .child(
                div()
                    .size(sp(20.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(icon_path, 14.0, theme.text_secondary)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(sp(13.0))
                    .text_color(theme.text_secondary)
                    .child(label),
            )
            .when_some(shortcut, |row, shortcut| {
                row.child(crate::ui::kbd_badge(shortcut, &theme))
            })
    }

    fn render_sidebar_new_session(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        self.render_sidebar_action_row(
            "sidebar-new-session",
            "icons/plus.svg",
            tr!("menu.new_task"),
            Some(crate::platform::primary_shortcut("⌘N", "Ctrl+N")),
            cx,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.new_session_action(&NewSession, window, cx);
        }))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.new_session_action(&NewSession, window, cx);
                cx.stop_propagation();
            }
        }))
    }

    fn render_sidebar_search(&self, cx: &mut Context<Self>) -> Div {
        let search = self
            .render_sidebar_action_row(
                "sidebar-search",
                "icons/search.svg",
                tr!("sidebar.search"),
                Some(crate::platform::primary_shortcut("⌘K", "Ctrl+K")),
                cx,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_command_palette_action(&ToggleCommandPalette, window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.toggle_command_palette_action(&ToggleCommandPalette, window, cx);
                    cx.stop_propagation();
                }
            }));
        div()
            .w_full()
            .h(sp(SIDEBAR_ACTION_ROW_HEIGHT))
            .flex_none()
            .child(search)
    }

    fn render_sidebar_board(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        self.render_sidebar_action_row(
            "sidebar-board",
            "icons/list-checks.svg",
            tr!("board.title"),
            Some(crate::platform::primary_shortcut("⌘⇧T", "Ctrl+Shift+T")),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.open_board(cx);
        }))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.open_board(cx);
                cx.stop_propagation();
            }
        }))
    }

    fn render_sidebar_notes(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        self.render_sidebar_action_row(
            "sidebar-notes",
            "icons/note.svg",
            tr!("settings.notes"),
            Some(crate::platform::primary_shortcut("⌘⇧M", "Ctrl+Shift+M")),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.open_notes(cx);
        }))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.open_notes(cx);
                cx.stop_propagation();
            }
        }))
    }

    pub(super) fn start_available_update(&mut self, cx: &mut Context<Self>) {
        if self.updater_status != crate::updater::UpdateStatus::Available {
            return;
        }
        let started = cx
            .try_global::<crate::updater::UpdaterState>()
            .and_then(|state| state.0.as_ref())
            .is_some_and(|updater| updater.install_available_update());
        if started {
            self.updater_status = crate::updater::UpdateStatus::Updating;
            self.reset_updater_button_animation();
            cx.notify();
        }
    }

    fn render_updater_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let status = self.updater_status;
        if status == crate::updater::UpdateStatus::Idle {
            return None;
        }

        let theme = Theme::current(cx);
        let foreground = rgb(0xFFFFFF).into();
        let available = status == crate::updater::UpdateStatus::Available;
        let button = div()
            .id("sidebar-update")
            .track_focus(&self.updater_button_focus)
            .when(available, |button| button.tab_index(0))
            .w(sp(UPDATER_BUTTON_COLLAPSED_WIDTH))
            .h(sp(20.0))
            .flex_none()
            .overflow_hidden()
            .rounded_full()
            .relative()
            .when(available, |el| el.cursor_pointer())
            .when(!available, |el| el.cursor_default())
            .bg(theme.gauge)
            .text_color(foreground)
            .text_size(sp(12.5))
            .font_weight(FontWeight::MEDIUM)
            .when(available, |button| {
                button
                    .hover(|style| style.opacity(0.92))
                    .focus_visible(|style| style.border_1().border_color(rgb(0xFFFFFF)))
                    .active(|style| style.opacity(0.8))
                    .on_hover(cx.listener(|this, hovering: &bool, _, cx| {
                        this.set_updater_button_hovered(*hovering, cx);
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_available_update(cx);
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.start_available_update(cx);
                            cx.stop_propagation();
                        }
                    }))
            });

        if !available {
            let indicator = motion::spin_slow(icon("icons/loader-circle.svg", 14.0, foreground));
            return Some(
                button
                    .tooltip(Tooltip::text(tr!("updater.updating")))
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(indicator),
                    )
                    .into_any_element(),
            );
        }

        let label: SharedString = tr_cow!("updater.update").into();
        let animation_generation = self.updater_button_animation_generation;
        if animation_generation == 0 {
            return Some(
                button
                    .child(updater_button_available_content(foreground, label, 0.0))
                    .into_any_element(),
            );
        }

        let from_width = self.updater_button_animation_from_width;
        let from_reveal = self.updater_button_animation_from_reveal;
        let target_width = if self.updater_button_expanded() {
            UPDATER_BUTTON_EXPANDED_WIDTH
        } else {
            UPDATER_BUTTON_COLLAPSED_WIDTH
        };
        let target_reveal = if self.updater_button_expanded() {
            1.0
        } else {
            0.0
        };
        let current_width = self.updater_button_width.clone();
        let current_reveal = self.updater_button_label_reveal.clone();

        Some(
            button
                .with_animation(
                    SharedString::from(format!("sidebar-updater-expand-{animation_generation}")),
                    Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
                    move |button, delta| {
                        let width = from_width + (target_width - from_width) * delta;
                        let reveal = from_reveal + (target_reveal - from_reveal) * delta;
                        current_width.set(width);
                        current_reveal.set(reveal);
                        button.w(sx(width)).child(updater_button_available_content(
                            foreground,
                            label.clone(),
                            reveal,
                        ))
                    },
                )
                .into_any_element(),
        )
    }

    pub(super) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.updater_checking {
            return;
        }
        self.updater_checking = true;
        cx.notify();

        let has_updater = cx
            .try_global::<crate::updater::UpdaterState>()
            .and_then(|state| state.0.as_ref())
            .is_some();

        if has_updater {
            if let Some(updater) = cx
                .try_global::<crate::updater::UpdaterState>()
                .and_then(|state| state.0.as_ref())
            {
                updater.check_for_updates();
            }
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.updater_checking {
                        this.updater_checking = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1000))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.updater_checking {
                        this.updater_checking = false;
                        this.show_success_toast(tr!("updater.up_to_date"));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn render_sidebar_host_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let menu = self.menu_handle("sidebar-host", cx);
        let menu_open = menu.is_open();
        let weak = cx.entity().downgrade();
        let is_local_active = self.state.is_local_host();
        let local_label = tr!("host.local");
        let active_display_name = self.state.active_host_display_name(&local_label);
        let hosts = self.state.hosts.clone();
        let active_host_id = self.state.active_host_id.clone();
        let is_connecting = self.host_switch_pending;

        let host_name_label = if is_connecting {
            tr!("host.connecting")
        } else {
            active_display_name
        };

        dropdown_menu(
            div()
                .id("sidebar-host-button")
                .tab_index(0)
                .focus_visible(|style| style.border_1().border_color(theme.accent))
                .h(sp(26.0))
                .px(sp(6.0))
                .rounded(sp(6.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(sp(5.0))
                .cursor_pointer()
                .when(menu_open, |element| element.bg(theme.overlay_strong))
                .hover(|element| element.bg(theme.overlay))
                .active(|element| element.bg(theme.overlay_strong))
                .tooltip(Tooltip::text(tr!("host.switch_host")))
                .child(icon("icons/server.svg", 13.0, theme.text_tertiary))
                .child(
                    div()
                        .max_w(sp(100.0))
                        .min_w_0()
                        .truncate()
                        .text_size(sp(12.0))
                        .text_color(theme.text_secondary)
                        .child(host_name_label),
                )
                .child(icon(
                    if menu_open {
                        "icons/chevron-up.svg"
                    } else {
                        "icons/chevron-down.svg"
                    },
                    10.0,
                    theme.text_ghost,
                )),
            "sidebar-host-menu",
            &menu,
            MenuAlign::AboveLeft,
            move |_| {
                let mut items = vec![MenuItem::Header(tr!("host.hosts").into())];

                let local_weak = weak.clone();
                items.push(
                    MenuItem::new(tr!("host.local"), move |_, cx| {
                        let _ = local_weak.update(cx, |this, cx| {
                            this.switch_to_host(None, cx);
                        });
                    })
                    .icon("icons/server.svg")
                    .selected(is_local_active),
                );

                for host in &hosts {
                    let host_id = host.id.clone();
                    let host_weak = weak.clone();
                    let is_selected = active_host_id.as_deref() == Some(&host.id);
                    items.push(
                        MenuItem::new(host.display_name().to_string(), move |_, cx| {
                            let _ = host_weak.update(cx, |this, cx| {
                                this.switch_to_host(Some(host_id.clone()), cx);
                            });
                        })
                        .icon("icons/server.svg")
                        .selected(is_selected),
                    );
                }

                items.push(MenuItem::Separator);

                let add_weak = weak.clone();
                items.push(
                    MenuItem::new(tr!("host.add_host"), move |_, cx| {
                        let _ = add_weak.update(cx, |this, cx| {
                            this.request_host_dialog(None, cx);
                        });
                    })
                    .icon("icons/plus.svg"),
                );

                let settings_weak = weak.clone();
                items.push(
                    MenuItem::new(tr!("host.settings"), move |window, cx| {
                        let _ = settings_weak.update(cx, |this, cx| {
                            this.open_settings_action(&OpenSettings, window, cx);
                            this.open_settings_page(SettingsPage::Daemon, cx);
                        });
                    })
                    .icon("icons/settings.svg"),
                );

                items
            },
        )
        .into_any_element()
    }

    /// Bottom sidebar: the full-width "what's new" button (only while an
    /// update is unseen) directly on top of the settings icon row. Only Done
    /// in the dialog marks the version seen; closing via X, backdrop, or
    /// Escape keeps the button visible.
    fn render_sidebar_footer(&self, cx: &mut Context<Self>) -> Div {
        let show_whats_new = self.should_show_whats_new();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .when(show_whats_new, |footer| {
                footer.child(self.render_whats_new_button(cx))
            })
            .child(self.render_sidebar_footer_row(cx))
    }

    fn render_sidebar_footer_row(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let checking_updates = self.updater_checking;
        div()
            .flex_none()
            .h(sp(40.0))
            .px(sp(10.0))
            .flex()
            .items_center()
            .gap(sp(2.0))
            .child(
                div()
                    .id("open-settings")
                    .tab_index(0)
                    .focus_visible(|style| style.border_1().border_color(theme.accent))
                    .w(sp(26.0))
                    .h(sp(26.0))
                    .flex_none()
                    .rounded(sp(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|element| element.bg(theme.overlay))
                    .active(|element| element.bg(theme.overlay_strong))
                    .tooltip(Tooltip::with_shortcut(
                        tr_cow!("common.settings"),
                        crate::platform::primary_shortcut("⌘,", "Ctrl+,"),
                    ))
                    .child(icon("icons/settings.svg", 14.0, theme.text_tertiary))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings_action(&OpenSettings, window, cx);
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.open_settings_action(&OpenSettings, window, cx);
                            cx.stop_propagation();
                        }
                    })),
            )
            .child(self.render_sidebar_host_button(cx))
            .child(div().flex_1())
            .child(
                div()
                    .id("open-usage")
                    .tab_index(0)
                    .focus_visible(|style| style.border_1().border_color(theme.accent))
                    .w(sp(26.0))
                    .h(sp(26.0))
                    .flex_none()
                    .rounded(sp(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|element| element.bg(theme.overlay))
                    .active(|element| element.bg(theme.overlay_strong))
                    .tooltip(Tooltip::text(tr!("settings.usage")))
                    .child(icon("icons/chart-column.svg", 14.0, theme.text_tertiary))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings_action(&OpenSettings, window, cx);
                        this.open_settings_page(SettingsPage::Usage, cx);
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.open_settings_action(&OpenSettings, window, cx);
                            this.open_settings_page(SettingsPage::Usage, cx);
                            cx.stop_propagation();
                        }
                    })),
            )
            .child(
                div()
                    .id("check-updates")
                    .tab_index(0)
                    .focus_visible(|style| style.border_1().border_color(theme.accent))
                    .w(sp(26.0))
                    .h(sp(26.0))
                    .flex_none()
                    .rounded(sp(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(checking_updates, |button| button.cursor_default())
                    .hover(|element| element.bg(theme.overlay))
                    .active(|element| element.bg(theme.overlay_strong))
                    .tooltip(Tooltip::text(if checking_updates {
                        tr!("about.checking_for_updates")
                    } else {
                        tr!("menu.check_for_updates")
                    }))
                    .child(if checking_updates {
                        motion::spin_slow(icon(
                            "icons/loader-circle.svg",
                            14.0,
                            theme.text_tertiary,
                        ))
                        .into_any_element()
                    } else {
                        icon("icons/rotate-cw.svg", 14.0, theme.text_tertiary).into_any_element()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !checking_updates {
                            this.check_for_updates(cx);
                        }
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if !checking_updates
                            && matches!(event.keystroke.key.as_str(), "enter" | "space")
                        {
                            this.check_for_updates(cx);
                            cx.stop_propagation();
                        }
                    })),
            )
            .when_some(self.render_updater_button(cx), |footer, button| {
                footer.child(button)
            })
    }

    /// Resolve every ordinary local project's branch in one background pass.
    /// The render path only computes an allocation-free source fingerprint;
    /// collection building and daemon requests happen once when that moves.
    /// Rows read the cache and draw nothing until that pass lands.
    fn ensure_sidebar_branch_labels(&self, cx: &mut Context<Self>) {
        let mut fingerprint = 0xb4a7_c4e5_51de_ba11;
        for session in &self.state.sessions {
            if session.has_started() && matches!(&session.workspace, SessionWorkspace::Local) {
                fingerprint = mix_uuid(fingerprint, session.id);
                fingerprint = mix_uuid(fingerprint, session.project_id);
            }
        }
        for project in &self.state.projects {
            fingerprint = mix_uuid(fingerprint, project.id);
        }
        if self.sidebar_branch_scan_fingerprint.get() == Some(fingerprint) {
            return;
        }
        self.sidebar_branch_scan_fingerprint.set(Some(fingerprint));
        let generation = self.sidebar_branch_scan_generation.get().wrapping_add(1);
        self.sidebar_branch_scan_generation.set(generation);

        let local_project_ids = self
            .state
            .sessions
            .iter()
            .filter(|session| {
                session.has_started() && matches!(&session.workspace, SessionWorkspace::Local)
            })
            .map(|session| session.project_id)
            .collect::<HashSet<_>>();
        let paths = self
            .state
            .projects
            .iter()
            .filter(|project| local_project_ids.contains(&project.id))
            .filter(|project| !project.is_projectless())
            .map(|project| project.path.clone())
            .collect::<HashSet<_>>();
        if paths.is_empty() {
            self.sidebar_branch_labels.borrow_mut().clear();
            return;
        }

        let workspace = padu_client::WorkspaceClient::new(self.daemon.client());
        cx.spawn(async move |padu, cx| {
            let labels = cx
                .background_executor()
                .spawn(async move {
                    let mut labels = HashMap::new();
                    for path in paths {
                        let branch = match workspace.request(
                            padu_client::WorkspaceOperation::InspectBranches { cwd: path.clone() },
                        ) {
                            Ok(padu_client::WorkspaceResult::Branches {
                                snapshot: Some(snapshot),
                            }) => snapshot.display_branch().map(str::to_owned),
                            _ => None,
                        };
                        if let Some(branch) = branch {
                            labels.insert(path, branch);
                        }
                    }
                    labels
                })
                .await;
            let _ = padu.update(cx, |padu, cx| {
                if padu.sidebar_branch_scan_generation.get() != generation {
                    return;
                }
                *padu.sidebar_branch_labels.borrow_mut() = labels
                    .into_iter()
                    .map(|(path, branch)| (path, SharedString::from(branch)))
                    .collect();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cache_sidebar_branch_label(&self, path: &Path, branch: Option<&str>) {
        let mut labels = self.sidebar_branch_labels.borrow_mut();
        if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
            labels.insert(path.to_path_buf(), SharedString::from(branch.to_owned()));
        } else {
            labels.remove(path);
        }
    }

    pub(super) fn render_sidebar(
        &self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = Theme::current(cx);
        self.ensure_sidebar_branch_labels(cx);

        let rows = self.sidebar_rows_cached(Local::now().date_naive(), unix_time());
        self.sync_sidebar_rows(&rows);
        // Restored selection exists before ListState knows the viewport size.
        // Retry after the first layout so nearest-edge alignment has a height.
        if self.sidebar_list_state.viewport_bounds().size.height <= Pixels::ZERO
            && let Some(session_id) = self
                .pending_session_activation
                .map(|pending| pending.session_id)
                .or(self.state.selected_session)
        {
            let entity = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = entity.update(cx, |this, cx| {
                    let selected_session = this
                        .pending_session_activation
                        .map(|pending| pending.session_id)
                        .or(this.state.selected_session);
                    if selected_session == Some(session_id) {
                        this.reveal_sidebar_session(session_id);
                        cx.notify();
                    }
                });
            });
        }
        let history_scrolled =
            self.sidebar_list_state.scroll_px_offset_for_scrollbar().y < px(-0.5);
        let entity = cx.entity().downgrade();

        div()
            .w(px(width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme.frosted)
            .child(self.render_sidebar_titlebar(window, cx))
            .child(
                div()
                    .flex_none()
                    .px(sp(10.0))
                    .child(self.render_sidebar_new_session(cx)),
            )
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div().px(sp(10.0)).size_full().child(
                            list(
                                self.sidebar_list_state.clone(),
                                move |index, _window, cx| {
                                    entity
                                        .upgrade()
                                        .map(|entity| {
                                            entity.update(cx, |this, cx| {
                                                this.sidebar_row(index, &rows, cx)
                                            })
                                        })
                                        .unwrap_or_else(|| div().into_any_element())
                                },
                            )
                            .size_full(),
                        ),
                    )
                    .child(scrollbar::vertical(
                        &self.sidebar_list_state,
                        &self.sidebar_scrollbar,
                    ))
                    .when(history_scrolled, |scroll| {
                        scroll.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .w_full()
                                .h(sp(1.0))
                                .bg(theme.border),
                        )
                    }),
            )
            .when_some(self.render_sidebar_quota_card(cx), |sidebar, card| {
                sidebar.child(card)
            })
            .child(self.render_sidebar_footer(cx))
            .children(self.sidebar_session_menu.render(
                "sidebar-session-context-menu",
                |this| &mut this.sidebar_session_menu,
                window,
                cx,
            ))
    }

    /// Keep a newly selected task visible without disturbing the sidebar when
    /// its row is already fully inside the viewport.
    pub(super) fn reveal_sidebar_session(&self, session_id: Uuid) {
        let rows = self.sidebar_rows_cached(Local::now().date_naive(), unix_time());
        self.sync_sidebar_rows(&rows);
        if let Some(index) = sidebar_session_row_index(&rows, session_id) {
            reveal_sidebar_list_row(
                &self.sidebar_list_state,
                &rows,
                index,
                self.state.sidebar_grouping,
                self.state.sidebar_preview_lines,
            );
        }
    }

    /// The sidebar row snapshot, rebuilt only when its inputs move.
    ///
    /// The sidebar re-renders at pulse cadence whenever one of its session
    /// rows shows a working spinner, and rebuilding the snapshot sorts every
    /// started session and runs calendar math per session — far too much per
    /// tick for values that move at most once per stream commit. The
    /// fingerprint is an allocation-free scan of exactly what
    /// [`Self::sidebar_rows`] reads: started sessions with their project and
    /// recency, the presentation preferences, the collapsed-group set, and
    /// today's date and the moving project-recency boundary.
    pub(super) fn sidebar_rows_cached(&self, today: NaiveDate, now: u64) -> Rc<Vec<SidebarRow>> {
        let mut fingerprint = mix(0x51de_ba5e_5eed_c0de, today.num_days_from_ce() as u64);
        fingerprint = mix(
            fingerprint,
            match self.state.sidebar_grouping {
                SidebarGrouping::Project => 1,
                SidebarGrouping::Updated => 2,
                SidebarGrouping::Status => 3,
            },
        );
        fingerprint = mix(
            fingerprint,
            match self.state.sidebar_ordering {
                SidebarOrdering::Newest => 1,
                SidebarOrdering::Oldest => 2,
            },
        );
        for session in &self.state.sessions {
            if !session.has_started() {
                continue;
            }
            fingerprint = mix_uuid(fingerprint, session.id);
            fingerprint = mix_uuid(fingerprint, session.project_id);
            fingerprint = mix(
                fingerprint,
                daemon_sidebar::sidebar_session_timestamp(session),
            );
            fingerprint = mix(fingerprint, u64::from(session.pinned_at.is_some()));
            fingerprint = mix(fingerprint, u64::from(session.archived_at.is_some()));
            fingerprint = mix(fingerprint, session_status_fingerprint(session.status));
            fingerprint = mix(fingerprint, u64::from(session.needs_review()));
            if self.state.sidebar_grouping == SidebarGrouping::Project {
                fingerprint = mix(
                    fingerprint,
                    u64::from(
                        daemon_sidebar::sidebar_session_timestamp(session)
                            >= now.saturating_sub(SIDEBAR_PROJECT_RECENT_WINDOW_SECONDS),
                    ),
                );
            }
        }
        if matches!(
            self.state.sidebar_grouping,
            SidebarGrouping::Project | SidebarGrouping::Status
        ) {
            for project in &self.state.projects {
                fingerprint = mix_uuid(fingerprint, project.id);
            }
            // A map has no stable iteration order; combine order-independently.
            let revealed =
                self.sidebar_project_reveal_counts
                    .iter()
                    .fold(0u64, |combined, (group, count)| {
                        combined.wrapping_add(group.mix_fingerprint(*count as u64))
                    });
            fingerprint = mix(
                mix(fingerprint, self.sidebar_project_reveal_counts.len() as u64),
                revealed,
            );
        }
        // A set has no stable iteration order; combine order-independently.
        let collapsed = self
            .sidebar_collapsed_groups
            .iter()
            .fold(0u64, |combined, group| {
                combined.wrapping_add(group.mix_fingerprint(0))
            });
        fingerprint = mix(
            mix(fingerprint, self.sidebar_collapsed_groups.len() as u64),
            collapsed,
        );
        if self.sidebar_rows_fingerprint.get() != Some(fingerprint) {
            *self.sidebar_rows_snapshot.borrow_mut() = Rc::new(self.sidebar_rows(today, now));
            self.sidebar_rows_fingerprint.set(Some(fingerprint));
        }
        self.sidebar_rows_snapshot.borrow().clone()
    }

    /// Snapshot the session history as a flat list of lightweight rows.
    ///
    /// Sort, grouping, and recent-window pagination come from the
    /// daemon-owned engine ([`daemon_sidebar_view`]); this only turns the
    /// returned groups into rows, applying the local collapsed state.
    fn sidebar_rows(&self, today: NaiveDate, now: u64) -> Vec<SidebarRow> {
        let mut rows = vec![
            SidebarRow::Search,
            SidebarRow::Notes,
            SidebarRow::PinnedSeparator,
            SidebarRow::GroupSpacer,
        ];
        let revealed = daemon_revealed_older(&self.sidebar_project_reveal_counts);
        for view in daemon_sidebar_view(
            &self.state.projects,
            &self.state.sessions,
            self.state.sidebar_grouping,
            self.state.sidebar_ordering,
            today,
            now,
            &revealed,
        ) {
            let group = sidebar_group_for_view(&view);
            append_sidebar_group_rows(
                &mut rows,
                group,
                &view.session_ids,
                self.sidebar_collapsed_groups.contains(&group),
                view.has_more,
            );
        }
        if rows.len() == 4 {
            // Keep the header actions visible while there is no history.
            let group = match self.state.sidebar_grouping {
                SidebarGrouping::Updated => SidebarGroup::Updated(SessionDateGroup::Today),
                SidebarGrouping::Status => {
                    SidebarGroup::Status(daemon_sidebar::SidebarGroupKind::Reviewed)
                }
                SidebarGrouping::Project => self
                    .state
                    .selected_project
                    .and_then(|project_id| {
                        self.state
                            .projects
                            .iter()
                            .find(|project| project.id == project_id)
                    })
                    .or_else(|| self.state.projects.first())
                    .map(|project| {
                        if project.is_projectless() {
                            SidebarGroup::Projectless
                        } else {
                            SidebarGroup::Project(project.id)
                        }
                    })
                    .unwrap_or(SidebarGroup::Projectless),
            };
            rows.push(SidebarRow::Header(group));
        }
        rows
    }

    /// Keep the virtualized list in sync with the current row snapshot.
    /// Rows are cheap values, so only the minimal changed suffix is spliced,
    /// preserving scroll position and measured heights across unrelated churn
    /// (e.g. the active session's `updated_at` bumping on every stream tick).
    fn sync_sidebar_rows(&self, rows: &[SidebarRow]) {
        let mut cached = self.sidebar_row_cache.borrow_mut();
        if cached.as_slice() == rows {
            return;
        }
        let prefix = cached
            .iter()
            .zip(rows.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let old_count = cached.len();
        *cached = rows.to_vec();
        let hint = sx(sidebar_session_row_height(
            self.state.sidebar_grouping,
            self.state.sidebar_preview_lines,
        ));
        if old_count == 0 {
            self.sidebar_list_state
                .reset_with_uniform_height(rows.len(), hint);
        } else {
            self.sidebar_list_state
                .splice(prefix..old_count, rows.len() - prefix);
            // Newly inserted rows have no measured height yet; give them the
            // uniform hint so the scrollbar keeps a correct total height.
            self.sidebar_list_state
                .clone()
                .with_uniform_item_height(hint);
        }
    }

    fn sidebar_row(&self, index: usize, rows: &[SidebarRow], cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = rows.get(index) else {
            return div().into_any_element();
        };
        match *row {
            SidebarRow::Search => self.render_sidebar_search(cx).into_any_element(),
            SidebarRow::Board => self.render_sidebar_board(cx).into_any_element(),
            SidebarRow::Notes => self.render_sidebar_notes(cx).into_any_element(),
            SidebarRow::Header(group) => {
                let first_regular_group = rows.iter().position(|row| {
                    matches!(row, SidebarRow::Header(group) if *group != SidebarGroup::Pinned)
                });
                self.render_sidebar_group_header(group, Some(index) == first_regular_group, cx)
                    .into_any_element()
            }
            SidebarRow::Session(session_id) => self
                .render_sidebar_session_item(session_id, cx)
                .into_any_element(),
            SidebarRow::ShowMore(group) => {
                self.render_sidebar_show_more(group, cx).into_any_element()
            }
            SidebarRow::GroupSpacer => div()
                .w_full()
                .h(sp(SIDEBAR_GROUP_SPACER_HEIGHT))
                .into_any_element(),
            SidebarRow::PinnedSeparator => div()
                .w_full()
                .h(sp(SIDEBAR_PINNED_SEPARATOR_HEIGHT))
                .px(sp(6.0))
                .flex()
                .items_center()
                .child(div().w_full().h(sp(1.0)).bg(Theme::current(cx).border))
                .into_any_element(),
        }
    }

    fn render_sidebar_group_header(
        &self,
        group: SidebarGroup,
        first: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = Theme::current(cx);
        let bezel_theme = bezel::theme::Theme::of(cx);
        let collapsed = self.sidebar_collapsed_groups.contains(&group);
        let group_key = group.element_key();
        let group_name = SharedString::from(format!("sidebar-group-header-{group_key}"));
        let header_focus = self
            .sidebar_group_header_focuses
            .borrow_mut()
            .entry(group)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let show_folder_icon =
            matches!(group, SidebarGroup::Project(_) | SidebarGroup::Projectless);
        let folder_icon = if collapsed {
            "icons/folder.svg"
        } else {
            "icons/folder-open.svg"
        };
        let label = match group {
            SidebarGroup::Pinned => tr!("sidebar.pinned"),
            SidebarGroup::Updated(date_group) => date_group.label(),
            SidebarGroup::Project(project_id) => self
                .state
                .projects
                .iter()
                .find(|project| project.id == project_id)
                .map(Project::display_name)
                .unwrap_or_else(|| tr!("project.no_project_name")),
            SidebarGroup::Projectless => tr!("project.no_project_name"),
            SidebarGroup::Status(kind) => status_group_label(kind),
        };
        let group_chevron = Some(
            icon("icons/chevron-down.svg", 14.0, theme.text_secondary)
                .when(collapsed, |icon| {
                    icon.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.75)))
                })
                .invisible()
                .group_hover(group_name.clone(), |icon| icon.visible()),
        );

        let project_new_task = match group {
            SidebarGroup::Project(project_id) => {
                let focus = self
                    .sidebar_project_new_task_focuses
                    .borrow_mut()
                    .entry(project_id)
                    .or_insert_with(|| cx.focus_handle())
                    .clone();
                Some(
                    div()
                        .id(SharedString::from(format!(
                            "sidebar-project-new-task-{project_id}"
                        )))
                        .track_focus(&focus)
                        .tab_index(0)
                        .flex_none()
                        .size(sp(22.0))
                        .rounded(sp(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .focus_visible(|style| style.border_1().border_color(theme.accent))
                        .hover(|style| style.bg(theme.overlay))
                        .active(|style| style.bg(theme.overlay_strong))
                        .tooltip(Tooltip::text(tr!("sidebar.new_task_in_project")))
                        .child(icon("icons/plus.svg", 13.0, theme.text_secondary))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.navigate_workspace_page(WorkspacePage::Conversation, cx);
                            this.create_session_for(project_id, this.state.last_provider, cx);
                            let focus = this.composer_focus(cx);
                            window.focus(&focus, cx);
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.navigate_workspace_page(WorkspacePage::Conversation, cx);
                                this.create_session_for(project_id, this.state.last_provider, cx);
                                let focus = this.composer_focus(cx);
                                window.focus(&focus, cx);
                            }
                        })),
                )
            }
            _ => None,
        };

        let header = session_group_header(&theme)
            .id(SharedString::from(format!(
                "sidebar-group-toggle-{group_key}"
            )))
            .track_focus(&header_focus)
            .tab_index(0)
            .tab_group()
            .tab_stop(true)
            .group(group_name)
            .relative()
            .w_full()
            .rounded(sp(bezel::theme::Theme::control_radius()))
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .hover(|style| style.bg(bezel_theme.element_hover))
            .active(|style| style.bg(bezel_theme.element_active))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(sp(22.0))
                    .flex()
                    .items_center()
                    .gap(sp(5.0))
                    .when(show_folder_icon, |element| {
                        element.child(icon(folder_icon, 14.0, theme.text_secondary))
                    })
                    .when(group == SidebarGroup::Pinned, |element| {
                        element.child(icon("icons/pin.svg", 14.0, theme.text_secondary))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(sp(2.0))
                            .child(div().min_w_0().truncate().child(label))
                            .when_some(group_chevron, |element, chevron| element.child(chevron)),
                    )
                    .child(div().flex_1()),
            )
            .when_some(project_new_task, |element, button| element.child(button))
            .when(first, |element| {
                element.child(self.render_sidebar_header_actions(cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_sidebar_group(group, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "left" if !collapsed => {
                        this.set_sidebar_group_collapsed(group, true, cx);
                        cx.stop_propagation();
                    }
                    "right" if collapsed => {
                        this.set_sidebar_group_collapsed(group, false, cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        this.select_adjacent_sidebar_session(None, 1, cx);
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.select_adjacent_sidebar_session(None, -1, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }));

        div()
            .w_full()
            .pb(sp(SIDEBAR_GROUP_HEADER_BOTTOM_GAP))
            .child(header)
    }

    fn render_sidebar_show_more(&self, group: SidebarGroup, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let group_key = group.element_key();
        let focus = self
            .sidebar_show_more_focuses
            .borrow_mut()
            .entry(group)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let button = div()
            .id(SharedString::from(format!("sidebar-show-more-{group_key}")))
            .track_focus(&focus)
            .tab_index(0)
            .tab_stop(true)
            .flex_none()
            .cursor_pointer()
            .text_size(sp(12.5))
            .text_color(theme.text_tertiary)
            .focus_visible(|style| style.text_color(theme.text))
            .hover(|style| style.text_color(theme.text))
            .child(tr!("sidebar.show_more"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.show_more_project_sessions(group, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.show_more_project_sessions(group, cx);
                    cx.stop_propagation();
                }
            }));

        div()
            .relative()
            .w_full()
            .h(sp(SIDEBAR_SHOW_MORE_ROW_HEIGHT))
            .pl(sp(SIDEBAR_GROUP_CHILD_PADDING))
            .flex()
            .items_center()
            .child(button)
    }

    fn show_more_project_sessions(&mut self, group: SidebarGroup, cx: &mut Context<Self>) {
        let revealed = self.sidebar_project_reveal_counts.entry(group).or_default();
        *revealed = revealed.saturating_add(SIDEBAR_PROJECT_REVEAL_BATCH as usize);
        self.sidebar_rows_fingerprint.set(None);
        cx.notify();
    }

    pub(super) fn select_previous_session_action(
        &mut self,
        _: &SelectPreviousSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.take().is_some() {
            let focus_handle = self.composer_focus(cx);
            window.focus(&focus_handle, cx);
            cx.notify();
        }
        self.select_adjacent_sidebar_session(self.state.selected_session, -1, cx);
    }

    pub(super) fn select_next_session_action(
        &mut self,
        _: &SelectNextSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.take().is_some() {
            let focus_handle = self.composer_focus(cx);
            window.focus(&focus_handle, cx);
            cx.notify();
        }
        self.select_adjacent_sidebar_session(self.state.selected_session, 1, cx);
    }

    pub(super) fn select_adjacent_sidebar_session(
        &mut self,
        current_session: Option<Uuid>,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let rows = self.sidebar_rows_cached(Local::now().date_naive(), unix_time());
        let mut sessions = rows
            .iter()
            .filter_map(|r| match r {
                SidebarRow::Session(id) => Some(*id),
                _ => None,
            })
            .collect::<Vec<_>>();
        if sessions.is_empty() {
            let mut sorted_sessions = self
                .state
                .sessions
                .iter()
                .filter(|session| session.has_started() && session.archived_at.is_none())
                .collect::<Vec<_>>();
            daemon_sidebar::sort_sidebar_sessions(
                &mut sorted_sessions,
                self.state.sidebar_ordering,
            );
            sessions = sorted_sessions.iter().map(|s| s.id).collect();
        }
        if sessions.is_empty() {
            return;
        }
        let next_session =
            match current_session.and_then(|id| sessions.iter().position(|&s| s == id)) {
                Some(pos) => {
                    let next_pos = if delta > 0 {
                        (pos + 1).min(sessions.len() - 1)
                    } else {
                        pos.saturating_sub(1)
                    };
                    sessions[next_pos]
                }
                None => {
                    if delta > 0 {
                        sessions[0]
                    } else {
                        sessions[sessions.len() - 1]
                    }
                }
            };
        if let Some(target_session) = self.state.sessions.iter().find(|s| s.id == next_session) {
            let group = if target_session.pinned_at.is_some() {
                SidebarGroup::Pinned
            } else {
                match self.state.sidebar_grouping {
                    SidebarGrouping::Status => SidebarGroup::Status(
                        daemon_sidebar::status_group_kind(target_session),
                    ),
                    SidebarGrouping::Updated => {
                        let today = Local::now().date_naive();
                        let offset = Local::now().offset().local_minus_utc();
                        let timestamp = daemon_sidebar::sidebar_session_timestamp(target_session);
                        let date =
                            daemon_sidebar::session_local_date(timestamp, offset).unwrap_or(today);
                        SidebarGroup::Updated(SessionDateGroup::from_daemon(
                            daemon_sidebar::date_group_for_dates(date, today),
                        ))
                    }
                    SidebarGrouping::Project => {
                        let is_projectless = self
                            .state
                            .projects
                            .iter()
                            .find(|p| p.id == target_session.project_id)
                            .is_some_and(|p| p.is_projectless());
                        if is_projectless {
                            SidebarGroup::Projectless
                        } else {
                            SidebarGroup::Project(target_session.project_id)
                        }
                    }
                }
            };
            if self.sidebar_collapsed_groups.remove(&group) {
                self.sidebar_rows_fingerprint.set(None);
            }
        }
        self.select_session(next_session, cx);
        self.reveal_sidebar_session(next_session);
    }

    fn select_first_sidebar_session(&mut self, cx: &mut Context<Self>) {
        let rows = self.sidebar_rows_cached(Local::now().date_naive(), unix_time());
        if let Some(first) = rows.iter().find_map(|r| match r {
            SidebarRow::Session(id) => Some(*id),
            _ => None,
        }) {
            self.select_session(first, cx);
            self.reveal_sidebar_session(first);
        }
    }

    fn select_last_sidebar_session(&mut self, cx: &mut Context<Self>) {
        let rows = self.sidebar_rows_cached(Local::now().date_naive(), unix_time());
        if let Some(last) = rows.iter().rev().find_map(|r| match r {
            SidebarRow::Session(id) => Some(*id),
            _ => None,
        }) {
            self.select_session(last, cx);
            self.reveal_sidebar_session(last);
        }
    }

    fn toggle_sidebar_group(&mut self, group: SidebarGroup, cx: &mut Context<Self>) {
        let collapsed = !self.sidebar_collapsed_groups.contains(&group);
        self.set_sidebar_group_collapsed(group, collapsed, cx);
    }

    pub(super) fn collapse_all_sidebar_groups(&mut self, cx: &mut Context<Self>) {
        let groups = self
            .sidebar_rows_cached(Local::now().date_naive(), unix_time())
            .iter()
            .filter_map(|row| match row {
                SidebarRow::Header(group) => Some(*group),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut changed = false;
        for group in groups {
            changed |= self.sidebar_collapsed_groups.insert(group);
            changed |= self.sidebar_project_reveal_counts.remove(&group).is_some();
        }
        if changed {
            self.sidebar_rows_fingerprint.set(None);
            cx.notify();
        }
    }

    fn set_sidebar_group_collapsed(
        &mut self,
        group: SidebarGroup,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) {
        let collapse_changed = if collapsed {
            self.sidebar_collapsed_groups.insert(group)
        } else {
            self.sidebar_collapsed_groups.remove(&group)
        };
        let reveal_reset = collapsed && self.sidebar_project_reveal_counts.remove(&group).is_some();
        if collapse_changed || reveal_reset {
            self.sidebar_rows_fingerprint.set(None);
            cx.notify();
        }
    }

    fn set_sidebar_grouping(&mut self, grouping: SidebarGrouping, cx: &mut Context<Self>) {
        if self.state.sidebar_grouping == grouping {
            return;
        }
        self.state.sidebar_grouping = grouping;
        self.sidebar_rows_fingerprint.set(None);
        self.sidebar_branch_scan_fingerprint.set(None);
        self.sidebar_branch_scan_generation
            .set(self.sidebar_branch_scan_generation.get().wrapping_add(1));
        self.sidebar_list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: Pixels::ZERO,
        });
        self.reset_sidebar_list_heights();
        self.save();
        cx.notify();
    }

    fn set_sidebar_preview_lines(&mut self, lines: u8, cx: &mut Context<Self>) {
        let lines = lines.clamp(1, 3);
        if self.state.sidebar_preview_lines == lines {
            return;
        }
        self.state.sidebar_preview_lines = lines;
        self.sidebar_rows_fingerprint.set(None);
        self.reset_sidebar_list_heights();
        self.save();
        cx.notify();
    }

    fn reset_sidebar_list_heights(&self) {
        let count = self.sidebar_row_cache.borrow().len();
        if count == 0 {
            return;
        }
        self.sidebar_list_state.reset_with_uniform_height(
            count,
            sx(sidebar_session_row_height(
                self.state.sidebar_grouping,
                self.state.sidebar_preview_lines,
            )),
        );
    }

    fn set_sidebar_ordering(&mut self, ordering: SidebarOrdering, cx: &mut Context<Self>) {
        if self.state.sidebar_ordering == ordering {
            return;
        }
        self.state.sidebar_ordering = ordering;
        self.sidebar_rows_fingerprint.set(None);
        self.sidebar_list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: Pixels::ZERO,
        });
        self.save();
        cx.notify();
    }

    fn begin_session_rename(
        &mut self,
        session_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .map(localized_session_title)
        else {
            return;
        };

        self.session_rename = Some(session_id);
        self.session_rename_input.update(cx, |input, cx| {
            input.set_content(title, cx);
            input.select_all_text(cx);
        });
        let focus = self.session_rename_input.read(cx).focus();
        window.on_next_frame(move |window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    pub(super) fn commit_session_rename(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.session_rename.take() else {
            return;
        };
        let title = self
            .session_rename_input
            .read(cx)
            .content()
            .trim()
            .to_owned();
        let should_update = !title.is_empty()
            && self
                .state
                .sessions
                .iter()
                .find(|session| session.id == session_id)
                .is_some_and(|session| session.title != title);
        if should_update {
            self.rename_session(session_id, title, cx);
        } else {
            cx.notify();
        }
    }

    fn cancel_session_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session_rename.take().is_none() {
            return;
        }
        let focus = self.composer_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn open_sidebar_session_context_menu(
        &mut self,
        session_id: Uuid,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
        else {
            return;
        };
        let is_pinned = session.pinned_at.is_some();
        let is_busy = session.is_busy();
        let provider = session.provider;
        let session_file = session_task_link(session.provider_cursor.as_ref());
        // Cold sessions load as list projections without their cursor; resolve
        // the native path lazily when the user asks for the task link.
        let can_resolve_task_link = session_file.is_none()
            && session.has_started()
            && provider_supports_task_link(provider);
        let (items, actions) = sidebar_session_context_menu_items(
            is_pinned,
            is_busy,
            session_file.is_some() || can_resolve_task_link,
        );

        self.sidebar_session_menu.open(
            session_id,
            Place::At(position),
            items,
            move |this, path, window, cx| {
                if let Some(&index) = path.first() {
                    match actions.get(index).copied().flatten() {
                        Some(SidebarSessionMenuAction::TogglePin(pin)) => {
                            this.set_session_pinned(session_id, pin, cx);
                        }
                        Some(SidebarSessionMenuAction::Archive) => {
                            this.set_session_archived(session_id, true, cx);
                        }
                        Some(SidebarSessionMenuAction::Rename) => {
                            this.begin_session_rename(session_id, window, cx);
                        }
                        Some(SidebarSessionMenuAction::CopyTaskLink) => {
                            if let Some(file_path) = session_file.as_ref() {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    file_path.to_owned(),
                                ));
                                this.show_success_toast(tr!("session.task_link_copied"));
                            } else if can_resolve_task_link {
                                let daemon = this.daemon.clone();
                                let provider_name = provider.display_name();
                                cx.spawn(async move |padu, cx| {
                                    let result = cx
                                        .background_executor()
                                        .spawn(async move {
                                            padu_client::persistence::hydrate_session(
                                                &daemon, session_id,
                                            )
                                        })
                                        .await;
                                    let _ = padu.update(cx, |this, cx| {
                                        let link = match result {
                                            Ok(Some(session)) => {
                                                let link = session_task_link(
                                                    session.provider_cursor.as_ref(),
                                                );
                                                if let Some(existing) = this
                                                    .state
                                                    .sessions
                                                    .iter_mut()
                                                    .find(|row| row.id == session_id)
                                                {
                                                    existing.provider_cursor =
                                                        session.provider_cursor;
                                                }
                                                link
                                            }
                                            Ok(None) | Err(_) => None,
                                        };
                                        if let Some(link) = link {
                                            cx.write_to_clipboard(ClipboardItem::new_string(link));
                                            this.show_success_toast(tr!(
                                                "session.task_link_copied"
                                            ));
                                        } else {
                                            this.show_toast(tr!(
                                                "errors.provider_session_file_unavailable",
                                                provider = provider_name
                                            ));
                                        }
                                        cx.notify();
                                    });
                                })
                                .detach();
                            }
                        }
                        Some(SidebarSessionMenuAction::Remove) => {
                            this.confirm_delete_session(session_id, window, cx);
                        }
                        None => {}
                    }
                }
            },
            window,
            cx,
        );
    }

    fn render_sidebar_session_item(&self, session_id: Uuid, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let Some(session) = self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
        else {
            return div().into_any_element();
        };
        let selected = sidebar_session_selected(
            self.state.selected_session,
            self.pending_session_activation
                .map(|pending| pending.session_id),
            session_id,
        );
        let working = matches!(
            session.status,
            SessionStatus::Connecting | SessionStatus::Working
        );
        let project = self
            .state
            .projects
            .iter()
            .find(|project| project.id == session.project_id);
        let grouped_by_project = self.state.sidebar_grouping == SidebarGrouping::Project;
        let status_grouping = self.state.sidebar_grouping == SidebarGrouping::Status;
        let preview_lines = self.state.sidebar_preview_lines.clamp(1, 3);
        let left_padding = 6.0;
        let row_height = if grouped_by_project {
            SIDEBAR_PROJECT_SESSION_CARD_HEIGHT
        } else if status_grouping {
            status_session_card_height(preview_lines)
        } else {
            SIDEBAR_SESSION_CARD_HEIGHT
        };
        let row_py = if grouped_by_project { 4.0 } else { 7.0 };

        let rename_input =
            (self.session_rename == Some(session_id)).then(|| self.session_rename_input.clone());
        let renaming = rename_input.is_some();
        let control_radius = bezel::theme::Theme::control_radius();
        let row_group_id = SharedString::from(format!("session-row-{session_id}"));
        let title = if let Some(rename_input) = rename_input {
            div()
                .id(SharedString::from(format!(
                    "session-rename-field-{session_id}"
                )))
                .key_context(SESSION_RENAME_PARENT_CONTEXT)
                .on_action(cx.listener(|this, _: &CancelSessionRename, window, cx| {
                    this.cancel_session_rename(window, cx);
                }))
                .h(sp(18.0))
                .flex_1()
                .min_w_0()
                .px(sp(4.0))
                .rounded(sp(control_radius))
                .bg(theme.inset)
                .flex()
                .items_center()
                .text_size(sp(13.5))
                .text_color(theme.text)
                .child(rename_input)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .line_clamp(1)
                .text_overflow(gpui::TextOverflow::Truncate("...".into()))
                .text_size(sp(if grouped_by_project { 13.0 } else { 13.5 }))
                .text_color(if grouped_by_project && !selected {
                    theme.text_secondary
                } else {
                    theme.text
                })
                .when(grouped_by_project && !selected, |el| {
                    el.group_hover(row_group_id.clone(), |style| style.text_color(theme.text))
                })
                .child(SharedString::from(localized_session_title(session)))
                .into_any_element()
        };

        let time_label = if working {
            None
        } else {
            session_time_label(session, unix_time()).map(SharedString::from)
        };

        let hover_status_text = if session.is_busy()
            && let Some(turn) = session
                .turns
                .last()
                .filter(|turn| turn.status == TurnStatus::Running)
        {
            Some(SharedString::from(tr!(
                "sidebar.working",
                elapsed = format_working_elapsed(unix_time().saturating_sub(turn.started_at))
            )))
        } else if working {
            Some(SharedString::from(tr!("sidebar.status_working")))
        } else if session.status == SessionStatus::Waiting {
            Some(SharedString::from(tr!("sidebar.status_waiting")))
        } else if session.status == SessionStatus::Failed {
            Some(SharedString::from(tr!("sidebar.status_failed")))
        } else {
            None
        };

        let project_name = project
            .map(Project::display_name)
            .unwrap_or_else(|| tr!("project.no_project_name"));

        let branch = {
            let labels = self.sidebar_branch_labels.borrow();
            sidebar_row_branch_label(&session.workspace, project, &labels)
        };

        let model = session
            .model
            .as_deref()
            .filter(|model| !model.is_empty())
            .or_else(|| self.model_for_session(session))
            .map(|m| {
                self.provider_probe(session.provider)
                    .and_then(|probe| probe.models.iter().find(|candidate| candidate.id == m))
                    .map(|candidate| SharedString::from(candidate.name.clone()))
                    .unwrap_or_else(|| SharedString::from(m.to_owned()))
            })
            .or_else(|| {
                padu_protocol::model_catalog::fallback_models(session.provider)
                    .into_iter()
                    .find(|m| m.is_default)
                    .map(|m| SharedString::from(m.name))
            });

        let now = unix_time();
        let activity_time = session
            .last_reply_at
            .map(|ts| SharedString::from(format_time_ago(now.saturating_sub(ts))))
            .or_else(|| {
                Some(SharedString::from(format_time_ago(
                    now.saturating_sub(session.created_at),
                )))
            });

        let context_tokens = session
            .context_usage
            .as_ref()
            .map(|u| crate::usage::format_tokens(u.tokens));

        let goal = session
            .thread_goal
            .as_ref()
            .map(|g| g.objective.trim())
            .filter(|obj| !obj.is_empty())
            .map(SharedString::from);

        let session_tooltip = SessionTooltip {
            title: SharedString::from(localized_session_title(session)),
            project: SharedString::from(project_name),
            host: SharedString::from(self.state.active_host_display_name(&tr!("host.local"))),
            provider_kind: session.provider,
            model,
            branch: branch.clone(),
            runtime_mode: Some(SharedString::from(session.runtime_mode.label())),
            runtime_mode_icon: session.runtime_mode.icon(),
            status_text: hover_status_text,
            status: session.status,
            activity_time,
            turn_count: session.turns.len(),
            context_tokens,
            goal,
        };

        let dot_kind = sidebar_session_dot_kind(selected, session.status, session.needs_review());
        let dot_color = match dot_kind {
            SidebarSessionDotKind::Selected => theme.accent,
            SidebarSessionDotKind::NeedsApproval => theme.session_dot_approval,
            SidebarSessionDotKind::UnreadComplete => theme.session_dot_unread,
            SidebarSessionDotKind::Default => theme.text_tertiary,
        };
        let halo_color = Hsla {
            a: 0.45,
            ..dot_color
        };
        let dot = div()
            .w(sp(14.0))
            .h(sp(14.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(sp(6.0))
                    .h(sp(6.0))
                    .rounded_full()
                    .bg(dot_color)
                    .when(dot_kind != SidebarSessionDotKind::Default, |dot| {
                        dot.shadow(vec![
                            BoxShadow::new(px(0.0), px(0.0), halo_color)
                                .blur_radius(px(2.0))
                                .spread_radius(px(1.0)),
                            BoxShadow::new(
                                px(0.0),
                                px(0.0),
                                Hsla {
                                    a: 0.22,
                                    ..dot_color
                                },
                            )
                            .blur_radius(px(3.0)),
                        ])
                    })
                    .when(dot_kind == SidebarSessionDotKind::Default, |dot| {
                        dot.group_hover(row_group_id.clone(), |style| {
                            style.bg(theme.text_secondary)
                        })
                    }),
            );
        let row_content = if grouped_by_project {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(sp(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(sp(5.0))
                        .child(dot)
                        .when(self.state.sidebar_show_provider, |element| {
                            element.child(icon(
                                provider_icon(session.provider),
                                12.0,
                                provider_color(&theme, session.provider),
                            ))
                        })
                        .child(title)
                        .when(working, |element| {
                            element.child(motion::spin_slow(icon(
                                "icons/loader-circle.svg",
                                12.0,
                                status_color(&theme, session.status),
                            )))
                        })
                        .when(session.status == SessionStatus::Waiting, |element| {
                            element.child(icon(
                                "icons/alert.svg",
                                12.0,
                                status_color(&theme, session.status),
                            ))
                        })
                        .when(session.status == SessionStatus::Failed, |element| {
                            element.child(icon(
                                "icons/x.svg",
                                12.0,
                                status_color(&theme, session.status),
                            ))
                        }),
                )
                .when_some(time_label, |element, label| {
                    element.child(
                        div()
                            .flex_none()
                            .text_size(sp(11.5))
                            .text_color(if session.is_busy() {
                                theme.text_tertiary
                            } else {
                                theme.text_ghost
                            })
                            .when(!selected && !session.is_busy(), |el| {
                                el.group_hover(row_group_id.clone(), |style| {
                                    style.text_color(theme.text_tertiary)
                                })
                            })
                            .child(label),
                    )
                })
        } else {
            let detail_label = Some(SharedString::from(
                project
                    .map(Project::display_name)
                    .unwrap_or_else(|| tr!("sidebar.unknown_project")),
            ));
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(sp(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sp(5.0))
                        .overflow_hidden()
                        .line_height(sp(18.0))
                        .child(dot)
                        .when(self.state.sidebar_show_provider, |element| {
                            element.child(icon(
                                provider_icon(session.provider),
                                12.0,
                                provider_color(&theme, session.provider),
                            ))
                        })
                        .child(title)
                        .when(working, |element| {
                            element.child(motion::spin_slow(icon(
                                "icons/loader-circle.svg",
                                12.0,
                                status_color(&theme, session.status),
                            )))
                        })
                        .when(session.status == SessionStatus::Waiting, |element| {
                            element.child(icon(
                                "icons/alert.svg",
                                12.0,
                                status_color(&theme, session.status),
                            ))
                        })
                        .when(session.status == SessionStatus::Failed, |element| {
                            element.child(icon(
                                "icons/x.svg",
                                12.0,
                                status_color(&theme, session.status),
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sp(5.0))
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(sp(13.0))
                        .line_height(sp(15.0))
                        .when_some(detail_label, |element, label| {
                            let name_color = if selected {
                                theme.text_secondary
                            } else {
                                theme.text_tertiary
                            };
                            element
                                .child(
                                    div()
                                        .w(sp(14.0))
                                        .h(sp(14.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        // Centered on the line box, the folder tab sits
                                        // above the cap height. One pixel down lines the
                                        // tab up with the ascender.
                                        .child(
                                            icon("icons/folder.svg", 12.5, name_color)
                                                .with_transformation(gpui::Transformation::translate(
                                                    point(px(0.0), px(1.0)),
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .when(branch.is_none(), |name| name.flex_1())
                                        .when(branch.is_some(), |name| {
                                            name.flex_shrink(1.0).max_w(gpui::relative(0.46))
                                        })
                                        .text_color(name_color)
                                        .when(!selected, |el| {
                                            el.group_hover(row_group_id.clone(), |style| {
                                                style.text_color(theme.text_secondary)
                                            })
                                        })
                                        .child(label),
                                )
                                .when(branch.is_some(), |element| {
                                    element.child(
                                        div()
                                            .flex_none()
                                            .text_color(theme.text_ghost)
                                            .child("·"),
                                    )
                                })
                                .when_some(branch.clone(), |element, branch_name| {
                                    element.child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_color(name_color)
                                            .child(branch_name),
                                    )
                                })
                        })
                        .when_some(time_label, |element, label| {
                            element.child(
                                div()
                                    .flex_none()
                                    .text_size(sp(12.5))
                                    .text_color(if session.is_busy() {
                                        theme.text_tertiary
                                    } else {
                                        theme.text_ghost
                                    })
                                    .when(!selected && !session.is_busy(), |el| {
                                        el.group_hover(row_group_id.clone(), |style| {
                                            style.text_color(theme.text_tertiary)
                                        })
                                    })
                                    .child(label),
                            )
                        }),
                )
                .when(status_grouping, |element| {
                    let user_preview = session.last_user_preview.clone();
                    let assistant_preview = if working {
                        session
                            .sidebar_live_thinking_preview()
                            .or_else(|| session.last_assistant_preview.clone())
                    } else {
                        session.last_assistant_preview.clone()
                    };
                    element
                        .when_some(user_preview, |element, preview| {
                            element.child(sidebar_preview_line(
                                tr_cow!("sidebar.preview_you").into(),
                                preview,
                                preview_lines,
                                theme.text_tertiary,
                                theme.text_ghost,
                            ))
                        })
                        .when_some(assistant_preview, |element, preview| {
                            element.child(sidebar_preview_line(
                                tr_cow!("sidebar.preview_agent").into(),
                                preview,
                                preview_lines,
                                if working {
                                    theme.text_secondary
                                } else {
                                    theme.text_tertiary
                                },
                                theme.text_ghost,
                            ))
                        })
                })
        };

        let bezel_theme = bezel::theme::Theme::of(cx);
        let row_focus = self
            .sidebar_session_focuses
            .borrow_mut()
            .entry(session_id)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let is_menu_open = self.sidebar_session_menu.showing(&session_id);
        let is_active = selected || is_menu_open;
        let row = div()
            .id(SharedString::from(format!("session-{}", session.id)))
            .group(row_group_id)
            .w_full()
            .min_w_0()
            .h(sx(row_height))
            .flex()
            .items_center()
            .pl(sx(left_padding))
            .pr(sp(8.0))
            .py(sx(row_py))
            .rounded(sp(control_radius))
            .cursor_pointer()
            .when(is_active, |element| {
                element
                    .bg(bezel_theme.card_selected_bg())
                    .shadow(bezel::theme::card_selected_shadows())
                    .hover(|el| el.bg(bezel_theme.element_active))
                    .active(|el| el.bg(bezel_theme.element_active))
            })
            .when(!is_active, |element| {
                element
                    .hover(|el| el.bg(bezel_theme.element_hover))
                    .active(|el| el.bg(bezel_theme.element_active))
            })
            .child(row_content)
            .when(!renaming, |element| {
                let right_click_focus = row_focus.clone();
                element
                    .tooltip(move |window, cx| session_tooltip.clone().build(window, cx))
                    .track_focus(&row_focus)
                    .tab_index(0)
                    .focus_visible(|style| style.border_1().border_color(theme.accent))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            window.focus(&right_click_focus, cx);
                            this.open_sidebar_session_context_menu(
                                session_id,
                                event.position,
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let key = event.keystroke.key.as_str();
                        if key == "down" {
                            this.select_adjacent_sidebar_session(Some(session_id), 1, cx);
                            cx.stop_propagation();
                        } else if key == "up" {
                            this.select_adjacent_sidebar_session(Some(session_id), -1, cx);
                            cx.stop_propagation();
                        } else if key == "home" {
                            this.select_first_sidebar_session(cx);
                            cx.stop_propagation();
                        } else if key == "end" {
                            this.select_last_sidebar_session(cx);
                            cx.stop_propagation();
                        } else if matches!(key, "enter" | "space") {
                            this.select_session(session_id, cx);
                            cx.stop_propagation();
                        } else if key == "f2" {
                            this.begin_session_rename(session_id, window, cx);
                            cx.stop_propagation();
                        } else if (key == "delete" || key == "backspace")
                            && (event.keystroke.modifiers.platform
                                || event.keystroke.modifiers.control)
                        {
                            this.confirm_delete_session(session_id, window, cx);
                            cx.stop_propagation();
                        } else if key == "f10" && event.keystroke.modifiers.shift {
                            this.open_sidebar_session_context_menu(
                                session_id,
                                window.mouse_position(),
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_session(session_id, cx);
                    }))
            });
        let row = if renaming {
            div()
                .w_full()
                .child(row)
                .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                    if this.session_rename == Some(session_id) {
                        this.commit_session_rename(cx);
                    }
                }))
                .into_any_element()
        } else {
            row.into_any_element()
        };

        div()
            .relative()
            .w_full()
            .pb(sp(SIDEBAR_SESSION_ROW_GAP))
            .child(row)
            .into_any_element()
    }

    // ── Header ─────────────────────────────────────────────────────────────

    pub(super) fn render_header(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::current(cx);
        let session = self.selected_session();
        let provider = session.map(|session| session.provider);
        let title = session
            .map(localized_session_title)
            .unwrap_or_else(|| tr!("session.new_task"));
        let agent_preset_label = session
            .filter(|session| session.provider == ProviderKind::DeepSeek && session.has_started())
            .and_then(|session| self.agent_preset_label_for_session(session));
        let left_window_controls = (!self.sidebar_visible)
            .then(|| {
                self.render_client_window_controls(
                    super::window_chrome::WindowControlSide::Left,
                    window,
                    cx,
                )
            })
            .flatten();
        let right_window_controls = (!self.right_panel_visible)
            .then(|| {
                self.render_client_window_controls(
                    super::window_chrome::WindowControlSide::Right,
                    window,
                    cx,
                )
            })
            .flatten();
        div()
            .id("window-header")
            .h(sp(48.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(sp(8.0))
            .children(left_window_controls)
            // The header starts where the sidebar ends, so until the sidebar
            // is wide enough to host the traffic lights itself the header has
            // to clear them. Steady state with the sidebar open adds nothing;
            // a sidebar sliding in shrinks the inset as it takes the lights
            // over, which is what keeps the title from passing under them.
            .pl(if self.sidebar_visible {
                px(6.0 * crate::theme::ui_scale()
                    + (TRAFFIC_LIGHT_CLEARANCE - self.sidebar_rendered_width).max(0.0))
            } else {
                px(0.0)
            })
            .pr(if self.right_panel_visible {
                sp(6.0)
            } else {
                sp(14.0)
            })
            .when(!self.sidebar_visible, |element| {
                element
                    .child(
                        self.window_drag_region(
                            div()
                                .id("header-traffic-light-drag-region")
                                .w(px(TRAFFIC_LIGHT_CLEARANCE - 8.0))
                                .h_full()
                                .flex_none(),
                            cx,
                        ),
                    )
                    .child(self.render_sidebar_navigation_controls(true, cx))
            })
            .child(
                self.window_drag_region(
                    div()
                        .id("header-title-drag-region")
                        .h_full()
                        .min_w_0()
                        .flex_shrink(1.0)
                        .flex()
                        .items_center()
                        .gap(sp(7.0))
                        .children(provider.map(|provider| {
                            icon(
                                provider_icon(provider),
                                14.0,
                                provider_color(&theme, provider),
                            )
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(sp(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(SharedString::from(title)),
                        )
                        .children(agent_preset_label.map(|label| {
                            div()
                                .h(sp(22.0))
                                .max_w(sp(180.0))
                                .px(sp(6.0))
                                .rounded(sp(6.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(sp(4.0))
                                .bg(theme.overlay)
                                .text_size(sp(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(icon("icons/bot.svg", 10.5, theme.text_tertiary))
                                .child(div().min_w_0().truncate().child(SharedString::from(label)))
                        })),
                    cx,
                ),
            )
            .child(
                self.window_drag_region(
                    div().id("header-center-drag-region").h_full().flex_1(),
                    cx,
                ),
            )
            .child(self.render_background_work_summary(cx))
            .when(!self.right_panel_visible, |element| {
                element
                    .when(self.fps_counter_visible, |element| {
                        element.child(self.render_fps_counter(cx))
                    })
                    .child(self.render_right_panel_toggle(cx))
            })
            .children(right_window_controls)
    }

    // ── Empty states ───────────────────────────────────────────────────────

    pub(super) fn render_empty_state(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let content = if self.selected_project().is_none() {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px_8()
                .pb(sp(46.0))
                .child(icon("icons/logo.svg", 64.0, theme.text))
                .child(
                    div()
                        .mt(sp(16.0))
                        .text_size(sp(20.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(tr_cow!("onboarding.open_project_to_begin")),
                )
                .child(
                    div()
                        .mt(sp(8.0))
                        .max_w(sp(380.0))
                        .text_center()
                        .text_size(sp(12.5))
                        .line_height(sp(19.0))
                        .text_color(theme.text_tertiary)
                        .child(tr_cow!("onboarding.description")),
                )
                .child(
                    div()
                        .mt(sp(20.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(sp(8.0))
                        .tab_index(0)
                        .tab_group()
                        .tab_stop(false)
                        .child(
                            div()
                                .id("onboarding-add-project")
                                .track_focus(&self.onboarding_add_project_focus)
                                .tab_index(0)
                                .focus_visible(|style| style.border_1().border_color(theme.accent))
                                .h(sp(32.0))
                                .px(sp(14.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .bg(theme.inverse)
                                .text_color(theme.on_inverse)
                                .text_size(sp(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .hover(|element| element.opacity(0.9))
                                .active(|element| element.opacity(0.8))
                                .child(tr_cow!("onboarding.open_project_folder"))
                                .on_click(cx.listener(|this, _, _, cx| this.add_project(cx)))
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        this.add_project(cx);
                                        cx.stop_propagation();
                                    }
                                })),
                        )
                        .child(
                            div()
                                .id("onboarding-projectless")
                                .track_focus(&self.onboarding_projectless_focus)
                                .tab_index(1)
                                .focus_visible(|style| style.border_1().border_color(theme.accent))
                                .h(sp(30.0))
                                .px(sp(12.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .gap(sp(6.0))
                                .cursor_pointer()
                                .text_color(theme.text_secondary)
                                .text_size(sp(12.5))
                                .hover(|element| element.bg(theme.overlay))
                                .active(|element| element.bg(theme.overlay_strong))
                                .child(icon("icons/x.svg", 11.0, theme.text_tertiary))
                                .child(tr_cow!("project.no_project"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.create_projectless_session(cx);
                                }))
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        this.create_projectless_session(cx);
                                        cx.stop_propagation();
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .mt(sp(20.0))
                        .w_full()
                        .max_w(sp(480.0))
                        .flex()
                        .flex_col()
                        .gap(sp(8.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .gap(sp(8.0))
                                .child(
                                    self.render_empty_state_card(
                                        EmptyStateCardAction::NewProject,
                                        cx,
                                    ),
                                )
                                .child(
                                    self.render_empty_state_card(EmptyStateCardAction::Notes, cx),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .gap(sp(8.0))
                                .child(
                                    self.render_empty_state_card(EmptyStateCardAction::Browser, cx),
                                )
                                .child(
                                    self.render_empty_state_card(
                                        EmptyStateCardAction::Terminal,
                                        cx,
                                    ),
                                ),
                        ),
                )
        } else {
            let selected_project_id = self.state.selected_project;
            let projectless_selected = self.selected_project().is_some_and(Project::is_projectless);
            let project_name = self
                .selected_project()
                .map(|project| {
                    if project.is_projectless() {
                        tr!("project.without_a_project")
                    } else {
                        project.display_name()
                    }
                })
                .unwrap_or_else(|| tr!("project.your_project"));
            let project_options = self
                .state
                .projects
                .iter()
                .filter(|project| !project.is_projectless())
                .filter(|project| Some(project.id) == selected_project_id)
                .chain(
                    self.state
                        .projects
                        .iter()
                        .filter(|project| !project.is_projectless())
                        .filter(|project| Some(project.id) != selected_project_id),
                )
                .map(|project| (project.id, project.display_name()))
                .collect::<Vec<_>>();
            let weak = cx.entity().downgrade();
            let handle = self.menu_handle("empty-state-project", cx);
            let project_selector = dropdown_menu(
                ProjectNameSelector::new("empty-state-project", project_name)
                    .selected(handle.is_open()),
                "empty-state-project-menu",
                &handle,
                MenuAlign::BelowLeft,
                move |_| {
                    let mut items = project_options
                        .clone()
                        .into_iter()
                        .map(|(project_id, project_name)| {
                            let weak = weak.clone();
                            MenuItem::new(project_name, move |_, cx| {
                                if Some(project_id) == selected_project_id {
                                    return;
                                }
                                let _ =
                                    weak.update(cx, |this, cx| this.select_project(project_id, cx));
                            })
                            .selected(Some(project_id) == selected_project_id)
                        })
                        .collect::<Vec<_>>();
                    if !items.is_empty() {
                        items.push(MenuItem::Separator);
                    }
                    let add_project_weak = weak.clone();
                    items.push(
                        MenuItem::new(tr!("project.new_project"), move |_, cx| {
                            let _ = add_project_weak.update(cx, |this, cx| this.add_project(cx));
                        })
                        .icon("icons/folder-new.svg"),
                    );
                    let projectless_weak = weak.clone();
                    items.push(
                        MenuItem::new(tr!("project.no_project"), move |_, cx| {
                            let _ = projectless_weak.update(cx, |this, cx| {
                                if !this.selected_project().is_some_and(Project::is_projectless) {
                                    this.create_projectless_session(cx);
                                }
                            });
                        })
                        .icon("icons/x.svg")
                        .selected(projectless_selected),
                    );
                    items
                },
            );
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px_8()
                .pb(sp(52.0))
                .child(icon("icons/logo.svg", 56.0, theme.text))
                .child(
                    div()
                        .mt(sp(14.0))
                        .flex()
                        .items_baseline()
                        .text_size(sp(20.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .when(projectless_selected, |element| {
                            element.child(tr_cow!("onboarding.what_should_we_build"))
                        })
                        .when(!projectless_selected, |element| {
                            element
                                .child(tr_cow!("onboarding.what_should_we_build_in"))
                                .child(project_selector)
                                .child(tr_cow!("onboarding.question_mark"))
                        }),
                )
                .child(
                    div()
                        .mt(sp(20.0))
                        .w_full()
                        .max_w(sp(480.0))
                        .flex()
                        .gap(sp(8.0))
                        .child(self.render_empty_state_card(EmptyStateCardAction::Notes, cx))
                        .child(self.render_empty_state_card(EmptyStateCardAction::Browser, cx))
                        .child(self.render_empty_state_card(EmptyStateCardAction::Terminal, cx)),
                )
        };

        div().relative().flex_1().min_h_0().w_full().child(content)
    }
}

pub(super) fn localized_session_title(session: &AgentSession) -> String {
    let title = session.display_title();
    if title == AgentSession::DEFAULT_TITLE {
        tr!("session.new_task")
    } else {
        title.to_owned()
    }
}

fn sidebar_session_selected(
    selected_session: Option<Uuid>,
    pending_session: Option<Uuid>,
    session_id: Uuid,
) -> bool {
    pending_session.map_or(selected_session == Some(session_id), |pending| {
        pending == session_id
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sort, date-bucket grouping, project grouping, and recent-window
    // pagination are owned by the daemon engine (`padu_protocol::sidebar`,
    // served through `Command::GetSidebarGroups`) and tested there. The
    // tests below cover what stays client-side: row building, geometry,
    // selection, and the daemon/local group-identity bridge.

    #[test]
    fn format_time_ago_handles_time_boundaries() {
        assert_eq!(format_time_ago(30), "just now");
        assert_eq!(format_time_ago(90), "1m");
        assert_eq!(format_time_ago(3_600), "1h");
        assert_eq!(format_time_ago(7_200), "2h");
        assert_eq!(format_time_ago(86_400), "1d");
        assert_eq!(format_time_ago(172_800), "2d");
    }

    #[test]
    fn collapsed_sidebar_group_keeps_only_its_header_and_spacer() {
        let sessions = [Uuid::from_u128(1), Uuid::from_u128(2)];
        let group = SidebarGroup::Updated(SessionDateGroup::Today);
        let mut expanded = Vec::new();
        append_sidebar_group_rows(&mut expanded, group, &sessions, false, false);
        assert_eq!(
            expanded,
            vec![
                SidebarRow::Header(group),
                SidebarRow::Session(sessions[0]),
                SidebarRow::Session(sessions[1]),
                SidebarRow::GroupSpacer,
            ]
        );

        let mut collapsed = Vec::new();
        append_sidebar_group_rows(&mut collapsed, group, &sessions, true, false);
        assert_eq!(
            collapsed,
            vec![SidebarRow::Header(group), SidebarRow::GroupSpacer,]
        );

        let mut pinned = Vec::new();
        append_sidebar_group_rows(&mut pinned, SidebarGroup::Pinned, &sessions, false, false);
        assert_eq!(
            pinned,
            vec![
                SidebarRow::Header(SidebarGroup::Pinned),
                SidebarRow::Session(sessions[0]),
                SidebarRow::Session(sessions[1]),
                SidebarRow::PinnedSeparator,
            ]
        );
    }

    #[test]
    fn hidden_project_sessions_keep_a_keyboard_reveal_row() {
        let group = SidebarGroup::Project(Uuid::from_u128(1));
        let mut expanded = Vec::new();
        append_sidebar_group_rows(&mut expanded, group, &[], false, true);
        assert_eq!(
            expanded,
            vec![
                SidebarRow::Header(group),
                SidebarRow::ShowMore(group),
                SidebarRow::GroupSpacer,
            ]
        );

        let mut collapsed = Vec::new();
        append_sidebar_group_rows(&mut collapsed, group, &[], true, true);
        assert_eq!(
            collapsed,
            vec![SidebarRow::Header(group), SidebarRow::GroupSpacer]
        );
    }

    #[test]
    fn sidebar_group_item_dot_and_header_geometry() {
        assert_eq!(SIDEBAR_GROUP_CHILD_PADDING, 25.0);

        // Header icon center (14px icon at px 6.0) is at 13.0px.
        let header_icon_center = 6.0 + 14.0 / 2.0;
        // Session dot center (14px container at pl 6.0) is at 13.0px.
        let session_dot_center = 6.0 + 14.0 / 2.0;
        assert_eq!(header_icon_center, 13.0);
        assert_eq!(session_dot_center, 13.0);

        // Header label starts at 25.0px (6 + 14 + 5 gap).
        let header_text_x = 6.0 + 14.0 + 5.0;
        // Session title starts at 25.0px (6 + 14 + 5 gap).
        let session_text_x = 6.0 + 14.0 + 5.0;
        assert_eq!(header_text_x, SIDEBAR_GROUP_CHILD_PADDING);
        assert_eq!(session_text_x, SIDEBAR_GROUP_CHILD_PADDING);
    }

    #[test]
    fn sidebar_session_dot_prioritizes_selection_approval_and_unread() {
        assert_eq!(
            sidebar_session_dot_kind(true, SessionStatus::Idle, true),
            SidebarSessionDotKind::Selected
        );
        assert_eq!(
            sidebar_session_dot_kind(false, SessionStatus::Waiting, true),
            SidebarSessionDotKind::NeedsApproval
        );
        assert_eq!(
            sidebar_session_dot_kind(false, SessionStatus::Idle, true),
            SidebarSessionDotKind::UnreadComplete
        );
        assert_eq!(
            sidebar_session_dot_kind(false, SessionStatus::Working, true),
            SidebarSessionDotKind::Default
        );
        assert_eq!(
            sidebar_session_dot_kind(false, SessionStatus::Idle, false),
            SidebarSessionDotKind::Default
        );
    }

    #[test]
    fn daemon_group_views_map_to_local_collapsible_sections() {
        let project_id = Uuid::from_u128(7);
        let week = daemon_sidebar::SidebarGroupView {
            id: daemon_sidebar::sidebar_group_id(
                daemon_sidebar::SidebarGroupKind::Updated,
                Some(daemon_sidebar::SidebarDateGroup::Week),
                None,
            ),
            kind: daemon_sidebar::SidebarGroupKind::Updated,
            date_group: Some(daemon_sidebar::SidebarDateGroup::Week),
            project_id: None,
            session_ids: vec![],
            has_more: false,
        };
        assert_eq!(
            sidebar_group_for_view(&week),
            SidebarGroup::Updated(SessionDateGroup::ThisWeek)
        );

        let project = daemon_sidebar::SidebarGroupView {
            id: daemon_sidebar::sidebar_group_id(
                daemon_sidebar::SidebarGroupKind::Project,
                None,
                Some(project_id),
            ),
            kind: daemon_sidebar::SidebarGroupKind::Project,
            date_group: None,
            project_id: Some(project_id),
            session_ids: vec![],
            has_more: true,
        };
        assert_eq!(
            sidebar_group_for_view(&project),
            SidebarGroup::Project(project_id)
        );

        let revealed = daemon_revealed_older(&HashMap::from([(
            SidebarGroup::Project(project_id),
            30usize,
        )]));
        assert_eq!(
            revealed.get(&project.id).copied(),
            Some(30u32),
            "reveal counts must travel under the daemon's wire ids"
        );
    }

    #[test]
    fn persisted_worktree_branches_supply_sidebar_labels() {
        let local = SessionWorkspace::Local;
        let planned = SessionWorkspace::NewWorktree {
            base_branch: Some("develop".to_owned()),
        };
        let worktree = SessionWorkspace::Worktree {
            path: PathBuf::from("/tmp/worktree"),
            branch: "feature/sidebar".to_owned(),
        };

        assert_eq!(persisted_sidebar_branch_label(&local), None);
        assert_eq!(persisted_sidebar_branch_label(&planned), Some("develop"));
        assert_eq!(
            persisted_sidebar_branch_label(&worktree),
            Some("feature/sidebar")
        );
    }

    #[test]
    fn local_sidebar_branch_uses_the_cached_checkout() {
        let project = Project::from_path(PathBuf::from("/repo/padu"));
        let labels = HashMap::from([(
            project.path.clone(),
            SharedString::from("release/local"),
        )]);
        assert_eq!(
            sidebar_row_branch_label(&SessionWorkspace::Local, Some(&project), &labels).as_deref(),
            Some("release/local")
        );
        let worktree = SessionWorkspace::Worktree {
            path: PathBuf::from("/repo/padu-worktree"),
            branch: "feature/sidebar".into(),
        };
        assert_eq!(
            sidebar_row_branch_label(&worktree, Some(&project), &labels).as_deref(),
            Some("feature/sidebar")
        );
        assert_eq!(
            sidebar_row_branch_label(&SessionWorkspace::Local, None, &labels),
            None
        );
    }

    #[test]
    fn pending_session_replaces_sidebar_selection_immediately() {
        let current = Uuid::from_u128(1);
        let pending = Uuid::from_u128(2);

        assert!(!sidebar_session_selected(
            Some(current),
            Some(pending),
            current
        ));
        assert!(sidebar_session_selected(
            Some(current),
            Some(pending),
            pending
        ));
        assert!(sidebar_session_selected(Some(current), None, current));
    }

    #[test]
    fn selected_session_uses_nearest_bottom_edge_for_an_unmeasured_lower_row() {
        let target = Uuid::from_u128(31);
        let group = SidebarGroup::Updated(SessionDateGroup::Today);
        let mut rows = vec![
            SidebarRow::Search,
            SidebarRow::Notes,
            SidebarRow::PinnedSeparator,
            SidebarRow::GroupSpacer,
            SidebarRow::Header(group),
        ];
        rows.extend((1..=40).map(|id| SidebarRow::Session(Uuid::from_u128(id))));
        rows.push(SidebarRow::GroupSpacer);

        let index = sidebar_session_row_index(&rows, target).unwrap();
        let offset = sidebar_bottom_aligned_offset(
            &rows,
            index,
            px(400.0),
            SidebarGrouping::Updated,
            2,
        );

        assert_eq!(index, 35);
        assert_eq!(offset.item_ix, 28);
        assert_eq!(offset.offset_in_item, px(16.0));
        let visible_height = rows[offset.item_ix..=index]
            .iter()
            .copied()
            .map(|r| sidebar_row_height(r, SidebarGrouping::Updated, 2))
            .fold(Pixels::ZERO, |height, row| height + row)
            - offset.offset_in_item;
        assert_eq!(visible_height, px(400.0));
        assert_eq!(sidebar_session_row_index(&rows, Uuid::from_u128(41)), None);
    }

    #[test]
    fn sidebar_session_context_menu_items_structure() {
        let (unpinned_items, unpinned_actions) =
            sidebar_session_context_menu_items(false, false, true);
        assert_eq!(unpinned_items.len(), 7);
        assert_eq!(unpinned_actions.len(), 7);
        assert_eq!(
            unpinned_actions[0],
            Some(SidebarSessionMenuAction::TogglePin(true))
        );
        assert_eq!(unpinned_actions[1], Some(SidebarSessionMenuAction::Archive));
        assert!(unpinned_items[1].selectable());
        assert_eq!(unpinned_items[2], Item::Separator);
        assert_eq!(unpinned_actions[2], None);
        assert_eq!(unpinned_actions[3], Some(SidebarSessionMenuAction::Rename));
        assert_eq!(
            unpinned_actions[4],
            Some(SidebarSessionMenuAction::CopyTaskLink)
        );
        assert!(unpinned_items[4].selectable());
        assert_eq!(unpinned_items[5], Item::Separator);
        assert_eq!(unpinned_actions[5], None);
        assert_eq!(unpinned_actions[6], Some(SidebarSessionMenuAction::Remove));

        let (no_file_items, _) = sidebar_session_context_menu_items(false, false, false);
        assert!(!no_file_items[4].selectable());

        let (pinned_busy_items, pinned_busy_actions) =
            sidebar_session_context_menu_items(true, true, true);
        assert_eq!(
            pinned_busy_actions[0],
            Some(SidebarSessionMenuAction::TogglePin(false))
        );
        assert_eq!(
            pinned_busy_actions[1],
            Some(SidebarSessionMenuAction::Archive)
        );
        assert!(!pinned_busy_items[1].selectable());
    }

    #[test]
    fn session_task_link_reads_supported_cursor_session_files() {
        use std::path::PathBuf;

        let path = PathBuf::from("/tmp/provider-session");
        let expected = Some(path.display().to_string());
        for cursor in [
            ProviderResumeCursor::Cursor {
                session_id: "cursor-session".into(),
                session_file: Some(path.clone()),
                fork_context: None,
            },
            ProviderResumeCursor::Grok {
                session_id: "grok-session".into(),
                session_file: Some(path.clone()),
            },
            ProviderResumeCursor::PiRust {
                session_id: "pi-session".into(),
                session_file: Some(path),
            },
        ] {
            assert_eq!(session_task_link(Some(&cursor)), expected);
        }
    }
}
