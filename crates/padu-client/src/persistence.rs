//! Desktop-owned preferences and RPC proxies for daemon-owned task state.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::thread::JoinHandle;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Command, DaemonExposureSettings, DaemonSettings, DaemonSupervisor, ResponsePayload};
use padu_protocol::computer_use::ComputerAppGrant;
use padu_protocol::i18n::AppLanguage;
use padu_protocol::identity::DATA_DIRECTORY_NAME;
use padu_protocol::model::{
    AgentSession, FavoriteModel, Project, ProviderKind, ProviderResumeCursor,
    ProviderSessionHistory, ProviderSessionSummary, RuntimeMode,
};
use padu_protocol::theme::ThemePreference;

pub use padu_protocol::persistence::{
    CloudflareHostConfig, ComposerDraft, ComposerDraftAttachment, ComposerDraftChange,
    ComposerDraftKey, ComposerDraftTarget, ComposerDrafts, HostKind, HostProfile,
    SessionMessageMatch, SshHostConfig, TailscaleHostConfig,
};

const STATE_VERSION: u32 = 5;
const APP_STATE_VERSION: u32 = 1;

pub const DEFAULT_SIDEBAR_WIDTH: f32 = 252.0;
pub const DEFAULT_RIGHT_PANEL_WIDTH: f32 = 460.0;

pub const DEFAULT_BACKGROUND_OPACITY: f32 = 0.18;
pub const DEFAULT_BACKGROUND_HEIGHT: f32 = 50.0;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationBackgroundEffect {
    #[default]
    None,
    Dither,
    Ascii,
}

impl ConversationBackgroundEffect {
    pub const ALL: [Self; 3] = [Self::None, Self::Dither, Self::Ascii];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Dither => "dither",
            Self::Ascii => "ascii",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DitherEffectConfig {
    pub max_width: u32,
    pub color_step: f32,
    pub spread: f32,
}

impl Default for DitherEffectConfig {
    fn default() -> Self {
        Self {
            max_width: 800,
            color_step: 32.0,
            spread: 40.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AsciiEffectConfig {
    pub min_columns: u32,
    pub max_columns: u32,
    pub cell_size: u32,
    pub color_step: f32,
    pub spread: f32,
    pub bg_dim: f32,
}

impl Default for AsciiEffectConfig {
    fn default() -> Self {
        Self {
            min_columns: 80,
            max_columns: 256,
            cell_size: 8,
            color_step: 32.0,
            spread: 40.0,
            bg_dim: 0.18,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundEffectFilterConfig {
    pub dither: DitherEffectConfig,
    pub ascii: AsciiEffectConfig,
}

pub static EFFECT_FILTER_CONFIG: std::sync::LazyLock<BackgroundEffectFilterConfig> =
    std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../background-effects.json")).unwrap_or_default()
    });

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct ConversationBackgroundSettings {
    pub image_path: Option<PathBuf>,
    pub opacity: f32,
    pub height_percent: f32,
    #[serde(default)]
    pub effect: ConversationBackgroundEffect,
}

impl Default for ConversationBackgroundSettings {
    fn default() -> Self {
        Self {
            image_path: None,
            opacity: DEFAULT_BACKGROUND_OPACITY,
            height_percent: DEFAULT_BACKGROUND_HEIGHT,
            effect: ConversationBackgroundEffect::None,
        }
    }
}

impl ConversationBackgroundSettings {
    pub fn sanitized(mut self) -> Self {
        self.opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.0, 1.0)
        } else {
            DEFAULT_BACKGROUND_OPACITY
        };
        self.height_percent = if self.height_percent.is_finite() {
            self.height_percent.clamp(20.0, 100.0)
        } else {
            DEFAULT_BACKGROUND_HEIGHT
        };
        self
    }
}

/// How the desktop groups task history in the sidebar.
///
/// Canonical definition lives in [`padu_protocol::sidebar`]: the daemon owns
/// the sort & grouping engine and serves it through
/// `Command::GetSidebarGroups`. This re-export keeps the desktop's persisted
/// app state (`AppState`) on the exact same type the engine and RPC use, so
/// no conversion can drift. Serialized form is unchanged (`project`,
/// `updated`, `newest`, `oldest`).
pub use padu_protocol::sidebar::{SidebarGrouping, SidebarOrdering};

fn default_sidebar_visibility() -> bool {
    true
}

pub fn default_sidebar_show_provider() -> bool {
    true
}

pub fn default_fold_transcript_work() -> bool {
    true
}

fn default_code_word_wrap() -> bool {
    true
}

fn default_right_panel_visibility() -> bool {
    false
}

fn default_computer_use_enabled() -> bool {
    false
}

fn default_ui_font_size() -> f32 {
    DEFAULT_UI_FONT_SIZE
}

fn default_code_font_size() -> f32 {
    DEFAULT_CODE_FONT_SIZE
}

fn default_chat_content_width_percent() -> f32 {
    DEFAULT_CHAT_CONTENT_WIDTH_PERCENT
}

fn default_chat_line_height() -> f32 {
    DEFAULT_CHAT_LINE_HEIGHT
}

fn default_chat_paragraph_spacing() -> f32 {
    DEFAULT_CHAT_PARAGRAPH_SPACING
}

fn default_analytics_enabled() -> bool {
    true
}

fn default_provider() -> ProviderKind {
    ProviderKind::Codex
}

fn default_sidebar_preview_lines() -> u8 {
    2
}

fn default_sidebar_width() -> f32 {
    DEFAULT_SIDEBAR_WIDTH
}

fn default_right_panel_width() -> f32 {
    DEFAULT_RIGHT_PANEL_WIDTH
}

fn default_notifications_enabled() -> bool {
    true
}

fn default_notification_sound_enabled() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RememberedModelTraits {
    provider: ProviderKind,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context_window: Option<String>,
}

/// Remote composer-draft proxy. Draft bytes and attachments remain owned by
/// the daemon even though the desktop keeps an in-memory editing snapshot.
#[derive(Clone)]
pub struct ComposerDraftStore {
    daemon: DaemonSupervisor,
    save_state: Arc<Mutex<ComposerDraftSaveState>>,
}

#[derive(Default)]
struct ComposerDraftSaveState {
    snapshot: ComposerDrafts,
    latest_generation: u64,
}

impl ComposerDraftStore {
    pub fn remote(daemon: DaemonSupervisor) -> Self {
        Self {
            daemon,
            save_state: Arc::new(Mutex::new(ComposerDraftSaveState::default())),
        }
    }

    pub fn load(&self) -> io::Result<ComposerDrafts> {
        match self
            .daemon
            .client()
            .request(Uuid::nil(), Uuid::nil(), Command::LoadComposerDrafts)
            .map_err(to_io_error)?
        {
            ResponsePayload::ComposerDrafts { drafts } => {
                self.save_state.lock().snapshot = drafts.clone();
                Ok(drafts)
            }
            _ => Err(io::Error::other(
                "Padu daemon returned an invalid composer-drafts response",
            )),
        }
    }

    pub fn save(&self, drafts: ComposerDrafts, generation: u64) -> io::Result<()> {
        // Serialize this client's detached background saves and compare only
        // against its last local snapshot. A second client may add or remove
        // other keys without those changes being interpreted as ours.
        let mut state = self.save_state.lock();
        if generation < state.latest_generation {
            return Ok(());
        }
        let changes = composer_draft_changes(&state.snapshot, &drafts);
        if changes.is_empty() {
            state.latest_generation = generation;
            return Ok(());
        }
        match self
            .daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::ApplyComposerDraftChanges { changes },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::Ack => {
                state.snapshot = drafts;
                state.latest_generation = generation;
                Ok(())
            }
            _ => Err(io::Error::other(
                "Padu daemon returned an invalid composer-drafts save response",
            )),
        }
    }
}

fn composer_draft_changes(
    previous: &ComposerDrafts,
    next: &ComposerDrafts,
) -> Vec<ComposerDraftChange> {
    let mut changes = Vec::new();
    collect_composer_draft_changes(
        &previous.new_sessions,
        &next.new_sessions,
        |project_id| ComposerDraftTarget::NewSession { project_id },
        &mut changes,
    );
    collect_composer_draft_changes(
        &previous.sessions,
        &next.sessions,
        |session_id| ComposerDraftTarget::Session { session_id },
        &mut changes,
    );
    changes
}

fn collect_composer_draft_changes(
    previous: &HashMap<Uuid, ComposerDraft>,
    next: &HashMap<Uuid, ComposerDraft>,
    target: impl Fn(Uuid) -> ComposerDraftTarget,
    changes: &mut Vec<ComposerDraftChange>,
) {
    for (id, draft) in next {
        if previous.get(id) != Some(draft) {
            changes.push(ComposerDraftChange {
                target: target(*id),
                draft: Some(draft.clone()),
            });
        }
    }
    for id in previous.keys() {
        if !next.contains_key(id) {
            changes.push(ComposerDraftChange {
                target: target(*id),
                draft: None,
            });
        }
    }
}

/// Last observed main-window frame in logical pixels. GPUI window bounds are
/// relative to the display the window sits on, so the frame only means
/// something together with `display` — the stable display UUID (Zed persists
/// the same pair; display *ids* renumber across reboots and replugs). While
/// the window is maximized or fullscreen these bounds keep the floating frame
/// the window returns to, not the screen-filling one.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct PersistedWindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AppSettings {
    pub analytics_enabled: bool,
    pub favorite_models: Vec<FavoriteModel>,
    pub theme: ThemePreference,
    #[serde(default)]
    pub color_scheme: Option<String>,
    pub language: AppLanguage,
    /// Base text size for the interface, in pixels: chrome and prose are
    /// authored against the 14px default and scale from it. Hand-edited
    /// values are clamped when applied.
    pub ui_font_size: f32,
    /// Text size for code surfaces — the file editor, diffs, code blocks,
    /// and tool output — in pixels. Hand-edited values are clamped when
    /// applied.
    pub code_font_size: f32,
    /// Whether long lines soft-wrap in the file editor, diffs, and code
    /// blocks. When off those surfaces scroll horizontally instead.
    #[serde(default = "default_code_word_wrap")]
    pub code_word_wrap: bool,
    /// Width of the conversation column (messages and composer) as a
    /// percentage of the available conversation area. Wider windows keep the
    /// column centred and proportional.
    #[serde(default = "default_chat_content_width_percent")]
    pub chat_content_width_percent: f32,
    /// Line height of chat prose, as a multiple of the message text size.
    #[serde(default = "default_chat_line_height")]
    pub chat_line_height: f32,
    /// Vertical gap between blocks inside chat messages, as a multiple of
    /// the default block gap.
    #[serde(default = "default_chat_paragraph_spacing")]
    pub chat_paragraph_spacing: f32,
    pub daemon_exposure: DaemonExposureSettings,
    /// Preferred target of the header's "open project in app" control, by
    /// catalog id. `None` — and an id no longer installed — fall back to the
    /// platform file manager.
    pub open_in_app: Option<String>,
    /// Saved remote daemon endpoints. Order is display order in the host menu.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<HostProfile>,
    /// `None` -> local daemon (default). `Some(id)` -> remote profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_host_id: Option<String>,
    #[serde(default = "default_notifications_enabled")]
    pub notifications_enabled: bool,
    #[serde(default = "default_notification_sound_enabled")]
    pub notification_sound_enabled: bool,
    #[serde(default = "default_sidebar_show_provider")]
    pub sidebar_show_provider: bool,
    /// Fold thoughts, commands, and interim assistant text into the turn's
    /// "Worked for" disclosure. Off leaves that work in transcript order.
    #[serde(default = "default_fold_transcript_work")]
    pub fold_transcript_work: bool,
    #[serde(default)]
    pub conversation_background: ConversationBackgroundSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            analytics_enabled: default_analytics_enabled(),
            favorite_models: Vec::new(),
            theme: ThemePreference::System,
            color_scheme: None,
            language: AppLanguage::default(),
            ui_font_size: DEFAULT_UI_FONT_SIZE,
            code_font_size: DEFAULT_CODE_FONT_SIZE,
            code_word_wrap: default_code_word_wrap(),
            chat_content_width_percent: DEFAULT_CHAT_CONTENT_WIDTH_PERCENT,
            chat_line_height: DEFAULT_CHAT_LINE_HEIGHT,
            chat_paragraph_spacing: DEFAULT_CHAT_PARAGRAPH_SPACING,
            daemon_exposure: DaemonExposureSettings::default(),
            open_in_app: None,
            hosts: Vec::new(),
            active_host_id: None,
            notifications_enabled: default_notifications_enabled(),
            notification_sound_enabled: default_notification_sound_enabled(),
            sidebar_show_provider: default_sidebar_show_provider(),
            fold_transcript_work: default_fold_transcript_work(),
            conversation_background: ConversationBackgroundSettings::default(),
        }
    }
}

pub fn normalize_daemon_address(value: &str) -> anyhow::Result<String> {
    let mut address = value.trim().to_owned();
    if address.is_empty() {
        anyhow::bail!("enter the daemon address");
    }

    if address.starts_with("http://") {
        address = format!("ws://{}", &address[7..]);
    } else if address.starts_with("https://") {
        address = format!("wss://{}", &address[8..]);
    } else if !address.contains("://") {
        address = format!("ws://{address}");
    }

    let mut parsed = url::Url::parse(&address)
        .map_err(|_| anyhow::anyhow!("enter a valid ws:// or wss:// daemon address"))?;
    if parsed.scheme() != "ws" && parsed.scheme() != "wss" {
        anyhow::bail!("the daemon address must use ws:// or wss://");
    }
    if parsed.host_str().is_none() || !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("the daemon address must contain a host and no credentials");
    }

    parsed.set_path("");
    parsed.set_query(None);
    parsed.set_fragment(None);
    let mut normalized = parsed.to_string();
    if normalized.ends_with('/') {
        normalized.pop();
    }
    Ok(normalized)
}

pub fn display_host(address: &str) -> String {
    if let Ok(normalized) = normalize_daemon_address(address) {
        if let Ok(url) = url::Url::parse(&normalized) {
            if let Some(host) = url.host_str() {
                if let Some(port) = url.port() {
                    return format!("{host}:{port}");
                }
                return host.to_string();
            }
        }
    }
    address.trim().to_string()
}

pub const DEFAULT_UI_FONT_SIZE: f32 = 14.0;
pub const DEFAULT_CODE_FONT_SIZE: f32 = 13.0;
pub const MIN_FONT_SIZE: f32 = 9.0;
pub const MAX_FONT_SIZE: f32 = 32.0;

pub const DEFAULT_CHAT_CONTENT_WIDTH_PERCENT: f32 = 75.0;
pub const MIN_CHAT_CONTENT_WIDTH_PERCENT: f32 = 30.0;
pub const MAX_CHAT_CONTENT_WIDTH_PERCENT: f32 = 100.0;

pub const DEFAULT_CHAT_LINE_HEIGHT: f32 = 1.5;
pub const MIN_CHAT_LINE_HEIGHT: f32 = 1.0;
pub const MAX_CHAT_LINE_HEIGHT: f32 = 2.5;

pub const DEFAULT_CHAT_PARAGRAPH_SPACING: f32 = 1.0;
pub const MIN_CHAT_PARAGRAPH_SPACING: f32 = 0.0;
pub const MAX_CHAT_PARAGRAPH_SPACING: f32 = 3.0;

/// Bounds a possibly hand-edited font size to something the layout survives.
fn sanitized_font_size(size: f32, fallback: f32) -> f32 {
    if size.is_finite() {
        size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    } else {
        fallback
    }
}

pub fn sanitized_ui_font_size(size: f32) -> f32 {
    sanitized_font_size(size, DEFAULT_UI_FONT_SIZE)
}

pub fn sanitized_code_font_size(size: f32) -> f32 {
    sanitized_font_size(size, DEFAULT_CODE_FONT_SIZE)
}

/// Bounds the conversation column width percentage.
pub fn sanitized_chat_content_width_percent(percent: f32) -> f32 {
    if percent.is_finite() {
        percent.round().clamp(
            MIN_CHAT_CONTENT_WIDTH_PERCENT,
            MAX_CHAT_CONTENT_WIDTH_PERCENT,
        )
    } else {
        DEFAULT_CHAT_CONTENT_WIDTH_PERCENT
    }
}

fn sanitized_stepped(value: f32, step: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if !value.is_finite() {
        return fallback;
    }
    let steps = ((value.clamp(min, max) - min) / step).round();
    let snapped = (min + steps * step).clamp(min, max);
    (snapped * 1000.0).round() / 1000.0
}

/// Bounds chat line height to a readable multiplier of the message text size.
pub fn sanitized_chat_line_height(height: f32) -> f32 {
    sanitized_stepped(
        height,
        0.05,
        MIN_CHAT_LINE_HEIGHT,
        MAX_CHAT_LINE_HEIGHT,
        DEFAULT_CHAT_LINE_HEIGHT,
    )
}

/// Bounds the multiplier applied to the default chat paragraph gap.
pub fn sanitized_chat_paragraph_spacing(spacing: f32) -> f32 {
    sanitized_stepped(
        spacing,
        0.1,
        MIN_CHAT_PARAGRAPH_SPACING,
        MAX_CHAT_PARAGRAPH_SPACING,
        DEFAULT_CHAT_PARAGRAPH_SPACING,
    )
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct AppState {
    app_state_version: u32,
    #[serde(default = "Uuid::new_v4")]
    analytics_id: Uuid,
    #[serde(default)]
    selected_project: Option<Uuid>,
    #[serde(default)]
    selected_session: Option<Uuid>,
    #[serde(default = "default_provider")]
    last_provider: ProviderKind,
    #[serde(default)]
    last_runtime_mode: RuntimeMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_context_window: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remembered_model_traits: Vec<RememberedModelTraits>,
    #[serde(default = "default_sidebar_visibility")]
    sidebar_visible: bool,
    #[serde(default = "default_right_panel_visibility")]
    right_panel_visible: bool,
    #[serde(default = "default_sidebar_width")]
    sidebar_width: f32,
    #[serde(default)]
    sidebar_grouping: SidebarGrouping,
    #[serde(default)]
    sidebar_ordering: SidebarOrdering,
    #[serde(default = "default_sidebar_preview_lines")]
    sidebar_preview_lines: u8,
    #[serde(default = "default_right_panel_width")]
    right_panel_width: f32,
    /// Whether markdown files in the right panel open as a rendered preview
    /// instead of source. One global mode, not per file.
    #[serde(default)]
    markdown_preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_state: Option<PersistedWindowState>,
    #[serde(default)]
    has_completed_onboarding: bool,
    /// Last app version whose release notes the user has seen. `None` means
    /// the version has never been recorded (fresh install): callers must
    /// stamp the current version silently instead of showing what's new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_seen_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PersistedState {
    pub version: u32,
    #[serde(default = "Uuid::new_v4")]
    pub analytics_id: Uuid,
    #[serde(default = "default_analytics_enabled")]
    pub analytics_enabled: bool,
    pub projects: Vec<Project>,
    pub sessions: Vec<AgentSession>,
    pub selected_project: Option<Uuid>,
    pub selected_session: Option<Uuid>,
    pub last_provider: ProviderKind,
    #[serde(default)]
    pub last_runtime_mode: RuntimeMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_context_window: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remembered_model_traits: Vec<RememberedModelTraits>,
    #[serde(default)]
    pub favorite_models: Vec<FavoriteModel>,
    #[serde(default)]
    pub theme: ThemePreference,
    #[serde(default)]
    pub color_scheme: Option<String>,
    #[serde(default)]
    pub language: AppLanguage,
    #[serde(default = "default_ui_font_size")]
    pub ui_font_size: f32,
    #[serde(default = "default_code_font_size")]
    pub code_font_size: f32,
    /// Whether long lines soft-wrap in the file editor, diffs, and code
    /// blocks. When off those surfaces scroll horizontally instead.
    #[serde(default = "default_code_word_wrap")]
    pub code_word_wrap: bool,
    #[serde(default = "default_chat_content_width_percent")]
    pub chat_content_width_percent: f32,
    #[serde(default = "default_chat_line_height")]
    pub chat_line_height: f32,
    #[serde(default = "default_chat_paragraph_spacing")]
    pub chat_paragraph_spacing: f32,
    #[serde(default)]
    pub daemon_exposure: DaemonExposureSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_in_app: Option<String>,
    #[serde(default = "default_sidebar_visibility")]
    pub sidebar_visible: bool,
    #[serde(default = "default_right_panel_visibility")]
    pub right_panel_visible: bool,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default)]
    pub sidebar_grouping: SidebarGrouping,
    #[serde(default)]
    pub sidebar_ordering: SidebarOrdering,
    /// Shared line count for both status-sidebar excerpts. 1, 2, or 3.
    #[serde(default = "default_sidebar_preview_lines")]
    pub sidebar_preview_lines: u8,
    #[serde(default = "default_sidebar_show_provider")]
    pub sidebar_show_provider: bool,
    /// See [`AppSettings::fold_transcript_work`].
    #[serde(default = "default_fold_transcript_work")]
    pub fold_transcript_work: bool,
    #[serde(default = "default_right_panel_width")]
    pub right_panel_width: f32,
    /// Whether markdown files in the right panel open as a rendered preview
    /// instead of source. One global mode, not per file.
    #[serde(default)]
    pub markdown_preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_state: Option<PersistedWindowState>,
    #[serde(default)]
    pub has_completed_onboarding: bool,
    /// Last app version whose release notes the user has seen. `None` means
    /// the version has never been recorded (fresh install): callers must
    /// stamp the current version silently instead of showing what's new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_version: Option<String>,
    #[serde(default = "default_computer_use_enabled")]
    pub computer_use_enabled: bool,
    #[serde(default)]
    pub computer_use_allowed_apps: Vec<ComputerAppGrant>,
    #[serde(default)]
    pub disabled_providers: Vec<ProviderKind>,
    #[serde(default)]
    pub provider_binary_overrides: HashMap<ProviderKind, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<HostProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_host_id: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub last_invoked_script: HashMap<Uuid, String>,
    #[serde(default = "default_notifications_enabled")]
    pub notifications_enabled: bool,
    #[serde(default = "default_notification_sound_enabled")]
    pub notification_sound_enabled: bool,
    #[serde(default)]
    pub conversation_background: ConversationBackgroundSettings,
    #[serde(skip)]
    daemon_settings_extra: BTreeMap<String, serde_json::Value>,
    #[serde(skip)]
    dirty_sessions: HashSet<Uuid>,
}

/// Whether the full-width "what's new" affordance should be shown for
/// `current_version` given the last version whose notes the user has seen.
///
/// A missing record means a fresh install (or a profile predating version
/// tracking): the caller must stamp the current version silently instead of
/// showing anything. Any recorded version that differs — older *or* newer —
/// counts as unseen, so downgrades surface the current notes once rather
/// than nagging.
pub fn should_show_whats_new(last_seen_version: Option<&str>, current_version: &str) -> bool {
    match last_seen_version {
        None => false,
        Some(seen) => seen != current_version,
    }
}

impl PersistedState {
    /// Whether the "what's new" affordance should be shown for `current_version`.
    pub fn shows_whats_new_for(&self, current_version: &str) -> bool {
        should_show_whats_new(self.last_seen_version.as_deref(), current_version)
    }

    /// Returns a mutable reference to a hydrated session and marks it dirty.
    ///
    /// List skeletons (`!detail_loaded`) have empty transcripts because their
    /// history has not been fetched, not because they are empty. Refusing to
    /// borrow or dirty a skeleton here prevents stale callers from uploading
    /// an incomplete snapshot through `SaveTaskState`. Metadata-only updates
    /// on unloaded sessions must use explicit daemon commands (`RenameSession`,
    /// `SetSessionPinned`, `SetSessionArchived`).
    pub fn session_mut(&mut self, id: Uuid) -> Option<&mut AgentSession> {
        let session = self.sessions.iter_mut().find(|session| session.id == id)?;
        if !session.detail_loaded {
            return None;
        }
        self.dirty_sessions.insert(id);
        Some(session)
    }

    pub fn mark_session_dirty(&mut self, id: Uuid) {
        if self
            .sessions
            .iter()
            .any(|session| session.id == id && session.detail_loaded)
        {
            self.dirty_sessions.insert(id);
        }
    }

    pub fn is_session_dirty(&self, id: Uuid) -> bool {
        self.dirty_sessions.contains(&id)
    }

    pub fn push_session(&mut self, session: AgentSession) {
        self.dirty_sessions.insert(session.id);
        self.sessions.push(session);
    }

    pub fn empty() -> Self {
        Self {
            version: STATE_VERSION,
            analytics_id: Uuid::new_v4(),
            analytics_enabled: true,
            projects: Vec::new(),
            sessions: Vec::new(),
            selected_project: None,
            selected_session: None,
            last_provider: ProviderKind::Codex,
            last_runtime_mode: RuntimeMode::default(),
            last_model: None,
            last_reasoning_effort: None,
            last_service_tier: None,
            last_context_window: None,
            remembered_model_traits: Vec::new(),
            favorite_models: Vec::new(),
            theme: ThemePreference::System,
            color_scheme: None,
            language: AppLanguage::default(),
            ui_font_size: DEFAULT_UI_FONT_SIZE,
            code_font_size: DEFAULT_CODE_FONT_SIZE,
            code_word_wrap: default_code_word_wrap(),
            chat_content_width_percent: DEFAULT_CHAT_CONTENT_WIDTH_PERCENT,
            chat_line_height: DEFAULT_CHAT_LINE_HEIGHT,
            chat_paragraph_spacing: DEFAULT_CHAT_PARAGRAPH_SPACING,
            daemon_exposure: DaemonExposureSettings::default(),
            open_in_app: None,
            hosts: Vec::new(),
            active_host_id: None,
            last_invoked_script: HashMap::new(),
            notifications_enabled: true,
            notification_sound_enabled: true,
            conversation_background: ConversationBackgroundSettings::default(),
            sidebar_visible: true,
            right_panel_visible: false,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            sidebar_grouping: SidebarGrouping::Project,
            sidebar_ordering: SidebarOrdering::Newest,
            sidebar_preview_lines: default_sidebar_preview_lines(),
            sidebar_show_provider: default_sidebar_show_provider(),
            fold_transcript_work: default_fold_transcript_work(),
            right_panel_width: DEFAULT_RIGHT_PANEL_WIDTH,
            markdown_preview: false,
            window_state: None,
            has_completed_onboarding: false,
            last_seen_version: None,
            computer_use_enabled: false,
            computer_use_allowed_apps: Vec::new(),
            disabled_providers: Vec::new(),
            provider_binary_overrides: HashMap::new(),
            daemon_settings_extra: BTreeMap::new(),
            dirty_sessions: HashSet::new(),
        }
    }

    pub fn fresh(cwd: PathBuf) -> Self {
        let project = Project::from_path(cwd);
        let session = AgentSession::new(project.id, ProviderKind::Codex);
        Self {
            selected_project: Some(project.id),
            selected_session: Some(session.id),
            projects: vec![project],
            sessions: vec![session],
            ..Self::empty()
        }
    }

    pub fn new_session(&self, project_id: Uuid, provider: ProviderKind) -> AgentSession {
        let mut session = AgentSession::new(project_id, provider);
        session.runtime_mode = self.last_runtime_mode;
        if provider == self.last_provider {
            session.model.clone_from(&self.last_model);
            session
                .reasoning_effort
                .clone_from(&self.last_reasoning_effort);
            session.service_tier.clone_from(&self.last_service_tier);
            session.context_window.clone_from(&self.last_context_window);
        }
        session
    }

    pub fn remember_model_traits(
        &mut self,
        provider: ProviderKind,
        model: &str,
        reasoning_effort: Option<String>,
        service_tier: Option<String>,
        context_window: Option<String>,
    ) {
        let existing = self
            .remembered_model_traits
            .iter()
            .position(|traits| traits.provider == provider && traits.model == model);
        if reasoning_effort.is_none() && service_tier.is_none() && context_window.is_none() {
            if let Some(index) = existing {
                self.remembered_model_traits.remove(index);
            }
            return;
        }
        if let Some(index) = existing {
            let traits = &mut self.remembered_model_traits[index];
            traits.reasoning_effort = reasoning_effort;
            traits.service_tier = service_tier;
            traits.context_window = context_window;
        } else {
            self.remembered_model_traits.push(RememberedModelTraits {
                provider,
                model: model.to_owned(),
                reasoning_effort,
                service_tier,
                context_window,
            });
        }
    }

    pub fn model_traits_for(
        &self,
        provider: ProviderKind,
        model: &str,
    ) -> (Option<String>, Option<String>, Option<String>) {
        self.remembered_model_traits
            .iter()
            .find(|traits| traits.provider == provider && traits.model == model)
            .map(|traits| {
                (
                    traits.reasoning_effort.clone(),
                    traits.service_tier.clone(),
                    traits.context_window.clone(),
                )
            })
            .unwrap_or_default()
    }

    pub fn daemon_settings(&self) -> DaemonSettings {
        DaemonSettings {
            computer_use_enabled: self.computer_use_enabled,
            computer_use_allowed_apps: self.computer_use_allowed_apps.clone(),
            disabled_providers: self.disabled_providers.clone(),
            provider_binary_overrides: self.provider_binary_overrides.clone(),
            extra: self.daemon_settings_extra.clone(),
        }
    }

    pub fn apply_daemon_settings(&mut self, settings: DaemonSettings) {
        self.computer_use_enabled = settings.computer_use_enabled;
        self.computer_use_allowed_apps = settings.computer_use_allowed_apps;
        self.disabled_providers = settings.disabled_providers;
        self.provider_binary_overrides = settings.provider_binary_overrides;
        self.daemon_settings_extra = settings.extra;
    }

    pub fn app_settings(&self) -> AppSettings {
        AppSettings {
            analytics_enabled: self.analytics_enabled,
            favorite_models: self.favorite_models.clone(),
            theme: self.theme,
            color_scheme: self.color_scheme.clone(),
            language: self.language,
            ui_font_size: self.ui_font_size,
            code_font_size: self.code_font_size,
            code_word_wrap: self.code_word_wrap,
            chat_content_width_percent: self.chat_content_width_percent,
            chat_line_height: self.chat_line_height,
            chat_paragraph_spacing: self.chat_paragraph_spacing,
            daemon_exposure: self.daemon_exposure.clone(),
            open_in_app: self.open_in_app.clone(),
            hosts: self.hosts.clone(),
            active_host_id: self.active_host_id.clone(),
            notifications_enabled: self.notifications_enabled,
            notification_sound_enabled: self.notification_sound_enabled,
            sidebar_show_provider: self.sidebar_show_provider,
            fold_transcript_work: self.fold_transcript_work,
            conversation_background: self.conversation_background.clone(),
        }
    }

    fn app_state(&self) -> AppState {
        AppState {
            app_state_version: APP_STATE_VERSION,
            analytics_id: self.analytics_id,
            selected_project: self.selected_project,
            selected_session: self.persistable_selected_session(),
            last_provider: self.last_provider,
            last_runtime_mode: self.last_runtime_mode,
            last_model: self.last_model.clone(),
            last_reasoning_effort: self.last_reasoning_effort.clone(),
            last_service_tier: self.last_service_tier.clone(),
            last_context_window: self.last_context_window.clone(),
            remembered_model_traits: self.remembered_model_traits.clone(),
            sidebar_visible: self.sidebar_visible,
            right_panel_visible: self.right_panel_visible,
            sidebar_width: self.sidebar_width,
            sidebar_grouping: self.sidebar_grouping,
            sidebar_ordering: self.sidebar_ordering,
            sidebar_preview_lines: self.sidebar_preview_lines,
            right_panel_width: self.right_panel_width,
            markdown_preview: self.markdown_preview,
            window_state: self.window_state,
            has_completed_onboarding: self.has_completed_onboarding,
            last_seen_version: self.last_seen_version.clone(),
        }
    }

    pub fn apply_app_settings(&mut self, settings: AppSettings) {
        self.analytics_enabled = settings.analytics_enabled;
        self.favorite_models = settings.favorite_models;
        self.theme = settings.theme;
        self.color_scheme = settings.color_scheme;
        self.language = settings.language;
        self.ui_font_size = sanitized_ui_font_size(settings.ui_font_size);
        self.code_font_size = sanitized_code_font_size(settings.code_font_size);
        self.code_word_wrap = settings.code_word_wrap;
        self.chat_content_width_percent =
            sanitized_chat_content_width_percent(settings.chat_content_width_percent);
        self.chat_line_height = sanitized_chat_line_height(settings.chat_line_height);
        self.chat_paragraph_spacing =
            sanitized_chat_paragraph_spacing(settings.chat_paragraph_spacing);
        self.daemon_exposure = settings.daemon_exposure;
        self.open_in_app = settings.open_in_app;
        self.hosts = settings.hosts;
        self.active_host_id = settings.active_host_id;
        self.notifications_enabled = settings.notifications_enabled;
        self.notification_sound_enabled = settings.notification_sound_enabled;
        self.sidebar_show_provider = settings.sidebar_show_provider;
        self.fold_transcript_work = settings.fold_transcript_work;
        self.conversation_background = settings.conversation_background.sanitized();
    }

    pub fn active_host_profile(&self) -> Option<&HostProfile> {
        let active_id = self.active_host_id.as_ref()?;
        self.hosts.iter().find(|h| &h.id == active_id)
    }

    pub fn active_host_display_name(&self, local_hostname: &str) -> String {
        if let Some(profile) = self.active_host_profile() {
            if profile.name.trim().is_empty() {
                display_host(&profile.address)
            } else {
                profile.name.trim().to_string()
            }
        } else if !local_hostname.trim().is_empty() {
            local_hostname.trim().to_string()
        } else {
            "Local".to_string()
        }
    }

    pub fn is_local_host(&self) -> bool {
        self.active_host_id.is_none()
    }

    pub fn add_host_profile(&mut self, profile: HostProfile) {
        self.hosts.push(profile);
    }

    pub fn update_host_profile(&mut self, profile: HostProfile) {
        if let Some(existing) = self.hosts.iter_mut().find(|h| h.id == profile.id) {
            *existing = profile;
        } else {
            self.hosts.push(profile);
        }
    }

    pub fn remove_host_profile(&mut self, id: &str) {
        self.hosts.retain(|h| h.id != id);
        if self.active_host_id.as_deref() == Some(id) {
            self.active_host_id = None;
        }
    }

    pub fn set_active_host(&mut self, id: Option<String>) {
        self.active_host_id = id;
    }

    fn apply_app_state(&mut self, app_state: AppState) {
        self.analytics_id = app_state.analytics_id;
        self.selected_project = app_state.selected_project;
        self.selected_session = app_state.selected_session;
        self.last_provider = app_state.last_provider;
        self.last_runtime_mode = app_state.last_runtime_mode;
        self.last_model = app_state.last_model;
        self.last_reasoning_effort = app_state.last_reasoning_effort;
        self.last_service_tier = app_state.last_service_tier;
        self.last_context_window = app_state.last_context_window;
        self.remembered_model_traits = app_state.remembered_model_traits;
        self.sidebar_visible = app_state.sidebar_visible;
        self.right_panel_visible = app_state.right_panel_visible;
        self.sidebar_width = app_state.sidebar_width;
        self.sidebar_grouping = app_state.sidebar_grouping;
        self.sidebar_ordering = app_state.sidebar_ordering;
        self.sidebar_preview_lines = app_state.sidebar_preview_lines.clamp(1, 3);
        self.right_panel_width = app_state.right_panel_width;
        self.markdown_preview = app_state.markdown_preview;
        self.window_state = app_state.window_state;
        self.has_completed_onboarding = app_state.has_completed_onboarding;
        self.last_seen_version = app_state.last_seen_version;
    }

    fn persistable_selected_session(&self) -> Option<Uuid> {
        self.selected_session.filter(|selected| {
            self.sessions
                .iter()
                .any(|session| session.id == *selected && session.has_started())
        })
    }

    fn ensure_runtime_session(&mut self) {
        if self
            .selected_session
            .is_some_and(|selected| self.sessions.iter().any(|session| session.id == selected))
        {
            return;
        }
        self.selected_session = None;
        let Some(project_id) = self
            .selected_project
            .filter(|selected| self.projects.iter().any(|project| project.id == *selected))
        else {
            return;
        };
        let session = self.new_session(project_id, self.last_provider);
        self.selected_session = Some(session.id);
        self.sessions.push(session);
    }

    fn migrate_loaded(&mut self) {
        for session in &mut self.sessions {
            // Startup loads list skeletons whose transcripts have not been
            // fetched yet; never migrate or dirty skeletons on load.
            if !session.detail_loaded {
                continue;
            }
            let checkpoint_totals_current = session.turns.iter().all(|turn| {
                turn.checkpoint
                    .as_ref()
                    .is_none_or(padu_protocol::model::Checkpoint::totals_are_current)
            });
            let before = (
                session.turns.len(),
                session.last_reply_at,
                session.provider_cursor.is_some(),
            );
            session.migrate_legacy_state();
            session.backfill_last_reply_at();
            if !checkpoint_totals_current
                || before
                    != (
                        session.turns.len(),
                        session.last_reply_at,
                        session.provider_cursor.is_some(),
                    )
            {
                self.dirty_sessions.insert(session.id);
            }
        }
        self.version = STATE_VERSION;
        normalize_computer_app_grants(&mut self.computer_use_allowed_apps);
        self.backfill_remembered_selection();
    }

    fn backfill_remembered_selection(&mut self) {
        let Some(session) = self
            .selected_session
            .and_then(|selected| self.sessions.iter().find(|session| session.id == selected))
            .cloned()
        else {
            return;
        };
        if self.last_model.is_none() {
            self.last_model = session.model;
        }
        if self.last_reasoning_effort.is_none() {
            self.last_reasoning_effort = session.reasoning_effort;
        }
        if self.last_service_tier.is_none() {
            self.last_service_tier = session.service_tier;
        }
        if self.last_context_window.is_none() {
            self.last_context_window = session.context_window;
        }
    }
}

fn configuration_directory() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(".padu")
}

fn default_app_settings_path() -> PathBuf {
    if cfg!(debug_assertions) {
        StateStore::default_path().with_file_name("app.json")
    } else {
        configuration_directory().join("app.json")
    }
}

fn default_app_state_path() -> PathBuf {
    StateStore::default_path().with_file_name("state.json")
}

fn read_app_state_file(path: &Path) -> Option<AppState> {
    let bytes = fs::read(path).ok()?;
    let app_state = serde_json::from_slice::<AppState>(&bytes).ok()?;
    (app_state.app_state_version == APP_STATE_VERSION).then_some(app_state)
}

/// Read the last persisted window frame ahead of the full state load. The
/// main window opens before the daemon connection and `StateStore` exist, and
/// `WindowOptions` needs its frame at `open_window` time.
pub fn load_window_state() -> Option<PersistedWindowState> {
    read_app_state_file(&default_app_state_path())?.window_state
}

fn default_legacy_settings_paths() -> Vec<PathBuf> {
    if cfg!(debug_assertions) {
        vec![StateStore::default_path().with_file_name("settings.json")]
    } else {
        vec![configuration_directory().join("settings.json")]
    }
}

fn read_app_settings_source(
    app_settings_path: &Path,
    legacy_settings_paths: &[PathBuf],
) -> io::Result<Option<(Vec<u8>, bool)>> {
    match fs::read(app_settings_path) {
        Ok(bytes) => return Ok(Some((bytes, true))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    for path in legacy_settings_paths {
        match fs::read(path) {
            Ok(bytes) => return Ok(Some((bytes, false))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Load the app-owned launch settings before the managed daemon starts.
/// Missing settings are initialized immediately so its bearer token remains
/// stable between this process launch and the later UI state load.
pub fn load_or_create_app_settings() -> io::Result<AppSettings> {
    let path = default_app_settings_path();
    let source = read_app_settings_source(&path, &default_legacy_settings_paths())?;
    let loaded_from_primary = source.as_ref().is_some_and(|(_, primary)| *primary);
    let token_was_persisted = source
        .as_ref()
        .and_then(|(bytes, _)| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .and_then(|value| {
            value
                .get("daemon_exposure")
                .and_then(|daemon| daemon.get("token"))
                .and_then(serde_json::Value::as_str)
                .map(|token| !token.trim().is_empty())
        })
        .unwrap_or(false);
    let mut settings: AppSettings = source
        .map(|(bytes, _)| serde_json::from_slice::<AppSettings>(&bytes).map_err(to_io_error))
        .transpose()?
        .unwrap_or_default();
    let generated_token = settings.daemon_exposure.ensure_token();
    if !loaded_from_primary || !token_was_persisted || generated_token {
        write_json_atomically(&path, &settings)?;
    }
    Ok(settings)
}

struct PendingLocalWrites {
    app_settings: Option<(PathBuf, Vec<u8>)>,
    app_state: Option<(PathBuf, Vec<u8>)>,
    closed: bool,
}

/// Single background thread that coalesces local JSON file writes off the UI thread.
struct LocalFileWriter {
    shared: Arc<(StdMutex<PendingLocalWrites>, Condvar)>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl LocalFileWriter {
    fn new() -> Self {
        let shared = Arc::new((
            StdMutex::new(PendingLocalWrites {
                app_settings: None,
                app_state: None,
                closed: false,
            }),
            Condvar::new(),
        ));
        Self {
            shared,
            thread: Mutex::new(None),
        }
    }

    fn ensure_started(&self) {
        let mut handle = self.thread.lock();
        if handle.is_some() {
            return;
        }
        let shared = self.shared.clone();
        if let Ok(join) = std::thread::Builder::new()
            .name("padu-local-state-writer".into())
            .spawn(move || run_local_file_writer(shared))
        {
            *handle = Some(join);
        }
    }

    fn enqueue_app_settings(&self, path: PathBuf, data: Vec<u8>) {
        self.ensure_started();
        let (lock, condvar) = &*self.shared;
        if let Ok(mut pending) = lock.lock() {
            pending.app_settings = Some((path, data));
            condvar.notify_one();
        }
    }

    fn enqueue_app_state(&self, path: PathBuf, data: Vec<u8>) {
        self.ensure_started();
        let (lock, condvar) = &*self.shared;
        if let Ok(mut pending) = lock.lock() {
            pending.app_state = Some((path, data));
            condvar.notify_one();
        }
    }

    fn flush_and_stop(&self) {
        let (lock, condvar) = &*self.shared;
        if let Ok(mut pending) = lock.lock() {
            pending.closed = true;
            condvar.notify_one();
        }
        if let Some(join) = self.thread.lock().take() {
            let _ = join.join();
        }
    }
}

impl Drop for LocalFileWriter {
    fn drop(&mut self) {
        self.flush_and_stop();
    }
}

fn run_local_file_writer(shared: Arc<(StdMutex<PendingLocalWrites>, Condvar)>) {
    let (lock, condvar) = &*shared;
    loop {
        let (settings, state, closed) = {
            let Ok(mut pending) = lock.lock() else {
                return;
            };
            while pending.app_settings.is_none() && pending.app_state.is_none() && !pending.closed {
                pending = match condvar.wait(pending) {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
            }
            (
                pending.app_settings.take(),
                pending.app_state.take(),
                pending.closed,
            )
        };
        if let Some((path, data)) = settings {
            let _ = write_bytes_atomically(&path, &data, true);
        }
        if let Some((path, data)) = state {
            // UI layout state uses atomic temp-file + rename without F_FULLFSYNC
            // to avoid stalling SSD write caches on routine state updates.
            let _ = write_bytes_atomically(&path, &data, false);
        }
        if closed {
            let Ok(pending) = lock.lock() else {
                return;
            };
            if pending.app_settings.is_none() && pending.app_state.is_none() {
                return;
            }
        }
    }
}

/// Desktop state store: app files stay local, task data crosses RPC.
pub struct StateStore {
    path: PathBuf,
    app_state_path: PathBuf,
    app_settings_path: PathBuf,
    legacy_settings_paths: Vec<PathBuf>,
    daemon: DaemonSupervisor,
    remote_default_cwd: Mutex<Option<PathBuf>>,
    /// A task snapshot may only be written after this client has successfully
    /// loaded the daemon's authoritative state. Falling back to an empty UI
    /// after a transient RPC failure must never turn the next ordinary save
    /// into a destructive replacement of the daemon database.
    task_state_loaded: AtomicBool,
    saved_app_settings: Mutex<Option<Vec<u8>>>,
    saved_app_state: Mutex<Option<Vec<u8>>>,
    saved_projects_and_ids: Mutex<Option<(Vec<u8>, Vec<Uuid>)>>,
    local_writer: LocalFileWriter,
}

impl StateStore {
    pub fn default_path() -> PathBuf {
        if cfg!(debug_assertions) {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")))
                .join("temp")
                .join("app.db")
        } else {
            dirs::data_local_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join(DATA_DIRECTORY_NAME)
                .join("app.db")
        }
    }

    pub fn remote(daemon: DaemonSupervisor) -> Self {
        Self {
            app_state_path: default_app_state_path(),
            app_settings_path: default_app_settings_path(),
            legacy_settings_paths: default_legacy_settings_paths(),
            path: Self::default_path(),
            daemon,
            remote_default_cwd: Mutex::new(None),
            task_state_loaded: AtomicBool::new(false),
            saved_app_settings: Mutex::new(None),
            saved_app_state: Mutex::new(None),
            saved_projects_and_ids: Mutex::new(None),
            local_writer: LocalFileWriter::new(),
        }
    }

    pub fn session_message_search(
        &self,
        query: String,
        limit: usize,
    ) -> impl FnOnce() -> io::Result<Vec<SessionMessageMatch>> + Send + 'static {
        let daemon = self.daemon.clone();
        move || match daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::SearchSessionMessages { query, limit },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::SessionMessageMatches { matches } => Ok(matches),
            _ => Err(io::Error::other(
                "Padu daemon returned an invalid message-search response",
            )),
        }
    }

    pub fn provider_sessions(
        &self,
        provider: ProviderKind,
        limit: usize,
    ) -> impl FnOnce() -> io::Result<Vec<ProviderSessionSummary>> + Send + 'static {
        let daemon = self.daemon.clone();
        move || match daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::ListProviderSessions { provider, limit },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::ProviderSessions { sessions } => Ok(sessions),
            _ => Err(io::Error::other(
                "Padu daemon returned an invalid provider-session response",
            )),
        }
    }

    pub fn provider_session_history(
        &self,
        cursor: ProviderResumeCursor,
        cwd: PathBuf,
    ) -> impl FnOnce() -> io::Result<ProviderSessionHistory> + Send + 'static {
        let daemon = self.daemon.clone();
        move || match daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::LoadProviderSession { cursor, cwd },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::ProviderSessionHistory { history } => Ok(history),
            _ => Err(io::Error::other(
                "Padu daemon returned an invalid provider-session history response",
            )),
        }
    }

    pub fn load_or_fresh(&self, cwd: PathBuf) -> PersistedState {
        let mut state = match self.load() {
            Ok(state) => {
                self.task_state_loaded.store(true, Ordering::Release);
                state
            }
            Err(_) if cwd.parent().is_none() => PersistedState::empty(),
            Err(_) => PersistedState::fresh(cwd),
        };
        if state.projects.is_empty()
            && let Some(cwd) = self.remote_default_cwd.lock().clone()
            && cwd.parent().is_some()
        {
            let project = Project::from_path(cwd);
            let session = state.new_session(project.id, state.last_provider);
            state.selected_project = Some(project.id);
            state.selected_session = Some(session.id);
            state.projects.push(project);
            state.push_session(session);
        }
        state.ensure_runtime_session();
        if let Some(selected) = state.selected_session
            && let Some(session) = state
                .sessions
                .iter_mut()
                .find(|session| session.id == selected)
        {
            let _ = self.hydrate(session);
        }
        state
    }

    pub fn load(&self) -> io::Result<PersistedState> {
        let (projects, mut sessions, default_cwd) = match self
            .daemon
            .client()
            .request(Uuid::nil(), Uuid::nil(), Command::LoadTaskState)
            .map_err(to_io_error)?
        {
            ResponsePayload::TaskState {
                projects,
                sessions,
                default_cwd,
                projectless_root,
            } => {
                padu_protocol::projectless::set_workspace_root(projectless_root);
                (projects, sessions, default_cwd)
            }
            _ => {
                return Err(io::Error::other(
                    "Padu daemon returned an invalid task-state response",
                ));
            }
        };
        restore_task_state_skeletons(&mut sessions);
        *self.remote_default_cwd.lock() = Some(default_cwd);
        let mut state = PersistedState::empty();
        state.projects = projects;
        state.sessions = sessions;
        let app_settings_missing = !self.app_settings_path.is_file();
        let loaded_app_settings = self.read_app_settings()?;
        if let Some(settings) = loaded_app_settings.clone() {
            state.apply_app_settings(settings);
        }
        let app_state = read_app_state_file(&self.app_state_path);
        let app_state_missing = app_state.is_none();
        if let Some(app_state) = app_state.clone() {
            state.apply_app_state(app_state);
        }
        state.migrate_loaded();
        if app_settings_missing {
            let _ = self.write_app_settings(&state.app_settings());
        } else if let Some(loaded) = loaded_app_settings
            && let Ok(bytes) = serde_json::to_vec_pretty(&loaded)
        {
            *self.saved_app_settings.lock() = Some(bytes);
        }
        if app_state_missing {
            let _ = self.write_app_state(&state.app_state());
        } else if let Some(loaded) = app_state
            && let Ok(bytes) = serde_json::to_vec_pretty(&loaded)
        {
            *self.saved_app_state.lock() = Some(bytes);
        }
        let live_session_ids = state.sessions.iter().map(|session| session.id).collect();
        if let Ok(projects_bytes) = serde_json::to_vec(&state.projects) {
            *self.saved_projects_and_ids.lock() = Some((projects_bytes, live_session_ids));
        }
        Ok(state)
    }

    pub fn hydrate(&self, session: &mut AgentSession) -> io::Result<()> {
        if session.detail_loaded {
            return Ok(());
        }
        match hydrate_session(&self.daemon, session.id)? {
            Some(stored) => {
                *session = stored;
                Ok(())
            }
            None => {
                session.detail_loaded = true;
                Ok(())
            }
        }
    }

    pub fn save(&self, state: &mut PersistedState) -> io::Result<()> {
        let settings_bytes =
            serde_json::to_vec_pretty(&state.app_settings()).map_err(to_io_error)?;
        {
            let mut cached = self.saved_app_settings.lock();
            if cached.as_deref() != Some(settings_bytes.as_slice()) {
                self.local_writer
                    .enqueue_app_settings(self.app_settings_path.clone(), settings_bytes.clone());
                *cached = Some(settings_bytes);
            }
        }
        let app_state_bytes = serde_json::to_vec_pretty(&state.app_state()).map_err(to_io_error)?;
        {
            let mut cached = self.saved_app_state.lock();
            if cached.as_deref() != Some(app_state_bytes.as_slice()) {
                self.local_writer
                    .enqueue_app_state(self.app_state_path.clone(), app_state_bytes.clone());
                *cached = Some(app_state_bytes);
            }
        }
        if !self.task_state_loaded.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "task state was not loaded; refusing to overwrite daemon data",
            ));
        }
        let dirty_ids = state.dirty_sessions.clone();
        // Never transmit list skeletons (`!detail_loaded`): `detail_loaded` is
        // not serialized, so an unloaded skeleton would arrive at the daemon
        // looking like a hydrated empty transcript.
        let sessions: Vec<AgentSession> = state
            .sessions
            .iter()
            .filter(|session| dirty_ids.contains(&session.id) && session.detail_loaded)
            .cloned()
            .collect();
        let live_session_ids: Vec<Uuid> = state.sessions.iter().map(|session| session.id).collect();
        let projects_bytes = serde_json::to_vec(&state.projects).map_err(to_io_error)?;
        let projects_or_ids_changed = {
            let cached = self.saved_projects_and_ids.lock();
            cached.as_ref().is_none_or(|(prev_projects, prev_ids)| {
                prev_projects != &projects_bytes || prev_ids != &live_session_ids
            })
        };
        if sessions.is_empty() && !projects_or_ids_changed {
            return Ok(());
        }
        self.daemon
            .client()
            .notify(
                Uuid::nil(),
                Uuid::nil(),
                Command::SaveTaskState {
                    projects: state.projects.clone(),
                    live_session_ids: live_session_ids.clone(),
                    sessions,
                },
            )
            .map_err(to_io_error)?;
        *self.saved_projects_and_ids.lock() = Some((projects_bytes, live_session_ids));
        state.dirty_sessions.clear();
        Ok(())
    }

    pub fn remove_session(&self, session_id: Uuid) -> io::Result<()> {
        self.daemon
            .client()
            .notify(session_id, Uuid::nil(), Command::RemoveSession)
            .map_err(to_io_error)
    }

    pub fn blob_sweep(&self) -> impl FnOnce() + Send + 'static {
        let daemon = self.daemon.clone();
        move || {
            let _ = daemon
                .client()
                .request(Uuid::nil(), Uuid::nil(), Command::SweepBlobs);
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_app_settings(&self) -> io::Result<Option<AppSettings>> {
        let source =
            read_app_settings_source(&self.app_settings_path, &self.legacy_settings_paths)?;
        source
            .map(|(bytes, _)| serde_json::from_slice(&bytes).map_err(to_io_error))
            .transpose()
    }

    pub fn write_app_settings(&self, settings: &AppSettings) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(settings).map_err(to_io_error)?;
        write_bytes_atomically(&self.app_settings_path, &data, true)?;
        *self.saved_app_settings.lock() = Some(data);
        Ok(())
    }

    fn write_app_state(&self, state: &AppState) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(state).map_err(to_io_error)?;
        write_bytes_atomically(&self.app_state_path, &data, false)?;
        *self.saved_app_state.lock() = Some(data);
        Ok(())
    }
}

/// Fetches one daemon-owned session. Remote image materialization is kept
/// separate so presentation code can show the transcript before large blobs
/// finish crossing the daemon boundary.
pub fn hydrate_session(
    daemon: &DaemonSupervisor,
    session_id: Uuid,
) -> io::Result<Option<AgentSession>> {
    match daemon
        .client()
        .request(
            Uuid::nil(),
            Uuid::nil(),
            Command::HydrateSession { session_id },
        )
        .map_err(to_io_error)?
    {
        ResponsePayload::Session { session } => Ok(session),
        _ => Err(io::Error::other(
            "Padu daemon returned an invalid session-hydration response",
        )),
    }
}

/// Fetches the daemon-owned sidebar sort & grouping view.
///
/// Sorting, date-bucket grouping, project grouping, and recent-window
/// pagination all run on the daemon over its authoritative task state. The
/// caller supplies its local calendar context (today + UTC offset) so a
/// remote daemon computes the same buckets the client sees locally.
#[allow(clippy::too_many_arguments)]
pub fn sidebar_groups(
    daemon: &DaemonSupervisor,
    grouping: padu_protocol::sidebar::SidebarGrouping,
    ordering: padu_protocol::sidebar::SidebarOrdering,
    today_year: i32,
    today_month: u32,
    today_day: u32,
    now_secs: u64,
    local_utc_offset_secs: i32,
    revealed_older: std::collections::HashMap<String, u32>,
) -> io::Result<Vec<padu_protocol::sidebar::SidebarGroupView>> {
    match daemon
        .client()
        .request(
            Uuid::nil(),
            Uuid::nil(),
            Command::GetSidebarGroups {
                grouping,
                ordering,
                today_year,
                today_month,
                today_day,
                now_secs,
                local_utc_offset_secs,
                revealed_older,
            },
        )
        .map_err(to_io_error)?
    {
        ResponsePayload::SidebarGroups { groups } => Ok(groups),
        _ => Err(io::Error::other(
            "Padu daemon returned an invalid sidebar-groups response",
        )),
    }
}

fn write_json_atomically(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let data = serde_json::to_vec_pretty(value).map_err(to_io_error)?;
    write_bytes_atomically(path, &data, true)
}

fn write_bytes_atomically(path: &Path, data: &[u8], durable: bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(data)?;
    if durable {
        file.sync_all()?;
    }
    fs::rename(&temporary, path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn restore_task_state_skeletons(sessions: &mut [AgentSession]) {
    for session in sessions {
        session.detail_loaded = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_settings_paths_are_build_specific() {
        let app_settings_path = default_app_settings_path();
        let legacy_settings_paths = default_legacy_settings_paths();

        #[cfg(debug_assertions)]
        {
            let state_path = StateStore::default_path();
            assert_eq!(app_settings_path, state_path.with_file_name("app.json"));
            assert_eq!(
                legacy_settings_paths,
                [state_path.with_file_name("settings.json")]
            );
        }

        #[cfg(not(debug_assertions))]
        {
            assert_eq!(
                app_settings_path,
                configuration_directory().join("app.json")
            );
            assert_eq!(
                legacy_settings_paths,
                [configuration_directory().join("settings.json")]
            );
        }
    }

    #[test]
    fn legacy_app_state_defaults_sidebar_presentation() {
        let state: AppState = serde_json::from_str(r#"{"app_state_version":1}"#).unwrap();

        assert_eq!(state.sidebar_grouping, SidebarGrouping::Project);
        assert_eq!(state.sidebar_ordering, SidebarOrdering::Newest);
        assert_eq!(state.last_runtime_mode, RuntimeMode::FullAccess);
        assert!(!state.has_completed_onboarding);
        assert_eq!(state.last_seen_version, None);
    }

    #[test]
    fn whats_new_shows_only_for_recorded_older_versions() {
        // Fresh install (never recorded): never show; the caller stamps silently.
        assert!(!should_show_whats_new(None, "0.1.5"));
        // Same version: already seen.
        assert!(!should_show_whats_new(Some("0.1.5"), "0.1.5"));
        // Older recorded version: updated, show once.
        assert!(should_show_whats_new(Some("0.1.4"), "0.1.5"));
        // Newer recorded version (downgrade): show current notes once, not nag.
        assert!(should_show_whats_new(Some("0.2.0"), "0.1.5"));

        let mut state = PersistedState::empty();
        assert!(!state.shows_whats_new_for("0.1.5"));
        state.last_seen_version = Some("0.1.4".to_string());
        assert!(state.shows_whats_new_for("0.1.5"));
        state.last_seen_version = Some("0.1.5".to_string());
        assert!(!state.shows_whats_new_for("0.1.5"));
    }

    #[test]
    fn last_seen_version_round_trips_through_app_state() {
        let mut state = PersistedState::empty();
        state.last_seen_version = Some("0.1.4".to_string());

        let encoded = serde_json::to_vec(&state.app_state()).unwrap();
        let decoded: AppState = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.last_seen_version.as_deref(), Some("0.1.4"));

        let mut restored = PersistedState::empty();
        restored.apply_app_state(decoded);
        assert_eq!(restored.last_seen_version.as_deref(), Some("0.1.4"));
    }

    #[test]
    fn new_tasks_inherit_the_remembered_access_mode() {
        let mut state = PersistedState::fresh(PathBuf::from("/tmp/project"));
        state.last_runtime_mode = RuntimeMode::Ask;

        let session = state.new_session(state.projects[0].id, ProviderKind::OpenCode);

        assert_eq!(session.runtime_mode, RuntimeMode::Ask);
        assert_eq!(state.app_state().last_runtime_mode, RuntimeMode::Ask);
    }

    #[test]
    fn daemon_task_state_becomes_list_only_after_crossing_the_client_boundary() {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        session.detail_loaded = false;
        assert!(
            session.has_started(),
            "a stored skeleton is visible history"
        );

        let encoded = serde_json::to_vec(&ResponsePayload::TaskState {
            projects: Vec::new(),
            sessions: vec![session],
            default_cwd: PathBuf::from("/daemon/project"),
            projectless_root: None,
        })
        .unwrap();
        let ResponsePayload::TaskState { mut sessions, .. } =
            serde_json::from_slice(&encoded).unwrap()
        else {
            panic!("task state response changed shape");
        };

        assert!(
            !sessions[0].has_started(),
            "serde cannot carry the process-local skeleton marker"
        );
        restore_task_state_skeletons(&mut sessions);
        assert!(!sessions[0].detail_loaded);
        assert!(sessions[0].has_started());
    }

    #[test]
    fn daemon_address_normalization_and_display() {
        assert_eq!(
            normalize_daemon_address("127.0.0.1:34123").unwrap(),
            "ws://127.0.0.1:34123"
        );
        assert_eq!(
            normalize_daemon_address("http://192.168.1.50:34123/").unwrap(),
            "ws://192.168.1.50:34123"
        );
        assert_eq!(
            normalize_daemon_address("https://remote.server:443").unwrap(),
            "wss://remote.server"
        );
        assert_eq!(
            normalize_daemon_address("https://remote.server:8443").unwrap(),
            "wss://remote.server:8443"
        );
        assert_eq!(
            normalize_daemon_address("wss://remote.server:8443/v1/ws").unwrap(),
            "wss://remote.server:8443"
        );
        assert!(normalize_daemon_address("").is_err());
        assert!(normalize_daemon_address("ftp://invalid").is_err());

        assert_eq!(display_host("ws://127.0.0.1:34123"), "127.0.0.1:34123");
        assert_eq!(
            display_host("https://my-host.internal:8443"),
            "my-host.internal:8443"
        );
        assert_eq!(display_host("wss://my-host.internal"), "my-host.internal");
    }

    #[test]
    fn persisted_state_host_profile_crud() {
        let mut state = PersistedState::empty();
        assert!(state.is_local_host());
        assert_eq!(state.active_host_display_name("MacBook"), "MacBook");

        let profile = HostProfile {
            id: "host-1".into(),
            name: "Dev Box".into(),
            kind: padu_protocol::persistence::HostKind::Direct,
            address: "ws://192.168.1.10:34123".into(),
            token: Some("secret-token".into()),
            tailscale: None,
            cloudflare: None,
            ssh: None,
            created_at: 100,
            updated_at: 100,
            last_connected_at: None,
        };
        state.add_host_profile(profile.clone());
        assert_eq!(state.hosts.len(), 1);

        state.set_active_host(Some("host-1".into()));
        assert!(!state.is_local_host());
        assert_eq!(state.active_host_display_name("MacBook"), "Dev Box");
        assert_eq!(
            state.active_host_profile().unwrap().address,
            "ws://192.168.1.10:34123"
        );

        let mut updated = profile.clone();
        updated.name = "Production Box".into();
        state.update_host_profile(updated);
        assert_eq!(state.active_host_display_name("MacBook"), "Production Box");

        state.remove_host_profile("host-1");
        assert!(state.hosts.is_empty());
        assert!(state.is_local_host());
        assert_eq!(state.active_host_display_name("MacBook"), "MacBook");
    }

    #[test]
    fn font_sizes_and_chat_width_clamp_to_supported_ranges() {
        assert_eq!(sanitized_ui_font_size(64.0), MAX_FONT_SIZE);
        assert_eq!(sanitized_code_font_size(32.0), 32.0);
        assert_eq!(sanitized_ui_font_size(1.0), MIN_FONT_SIZE);
        assert_eq!(sanitized_code_font_size(f32::NAN), DEFAULT_CODE_FONT_SIZE);
        assert_eq!(
            sanitized_chat_content_width_percent(10.0),
            MIN_CHAT_CONTENT_WIDTH_PERCENT
        );
        assert_eq!(
            sanitized_chat_content_width_percent(500.0),
            MAX_CHAT_CONTENT_WIDTH_PERCENT
        );
        assert_eq!(sanitized_chat_content_width_percent(72.4), 72.0);
        assert_eq!(
            sanitized_chat_content_width_percent(f32::INFINITY),
            DEFAULT_CHAT_CONTENT_WIDTH_PERCENT
        );
        assert_eq!(sanitized_chat_line_height(0.2), MIN_CHAT_LINE_HEIGHT);
        assert_eq!(sanitized_chat_line_height(9.0), MAX_CHAT_LINE_HEIGHT);
        assert_eq!(sanitized_chat_line_height(1.62), 1.6);
        assert_eq!(
            sanitized_chat_line_height(f32::NAN),
            DEFAULT_CHAT_LINE_HEIGHT
        );
        assert_eq!(
            sanitized_chat_paragraph_spacing(0.04),
            MIN_CHAT_PARAGRAPH_SPACING
        );
        assert_eq!(
            sanitized_chat_paragraph_spacing(9.0),
            MAX_CHAT_PARAGRAPH_SPACING
        );
        assert_eq!(sanitized_chat_paragraph_spacing(1.24), 1.2);
        assert_eq!(
            sanitized_chat_paragraph_spacing(f32::INFINITY),
            DEFAULT_CHAT_PARAGRAPH_SPACING
        );
    }

    #[test]
    fn sidebar_show_provider_round_trips_and_defaults() {
        let default_state = PersistedState::empty();
        assert!(default_state.sidebar_show_provider);

        let default_app_settings = AppSettings::default();
        assert!(default_app_settings.sidebar_show_provider);

        let deserialized_state: PersistedState = serde_json::from_str(
            r#"{"version":1,"projects":[],"sessions":[],"last_provider":"codex"}"#,
        )
        .unwrap();
        assert!(deserialized_state.sidebar_show_provider);

        let deserialized_settings: AppSettings = serde_json::from_str(r#"{}"#).unwrap();
        assert!(deserialized_settings.sidebar_show_provider);

        let mut custom_state = PersistedState::empty();
        custom_state.sidebar_show_provider = false;
        let settings = custom_state.app_settings();
        assert!(!settings.sidebar_show_provider);

        let mut applied_state = PersistedState::empty();
        applied_state.apply_app_settings(settings);
        assert!(!applied_state.sidebar_show_provider);
    }

    #[test]
    fn fold_transcript_work_defaults_on_and_round_trips() {
        assert!(PersistedState::empty().fold_transcript_work);
        assert!(AppSettings::default().fold_transcript_work);
        let missing: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(missing.fold_transcript_work);

        let mut state = PersistedState::empty();
        state.fold_transcript_work = false;
        let mut applied = PersistedState::empty();
        applied.apply_app_settings(state.app_settings());
        assert!(!applied.fold_transcript_work);
    }

    #[test]
    fn conversation_background_effect_round_trips_and_defaults() {
        let legacy: ConversationBackgroundSettings =
            serde_json::from_str(r#"{"opacity":0.5,"height_percent":80.0}"#).unwrap();
        assert_eq!(legacy.effect, ConversationBackgroundEffect::None);

        let dither: ConversationBackgroundSettings =
            serde_json::from_str(r#"{"opacity":0.5,"height_percent":80.0,"effect":"dither"}"#)
                .unwrap();
        assert_eq!(dither.effect, ConversationBackgroundEffect::Dither);

        let ascii: ConversationBackgroundSettings =
            serde_json::from_str(r#"{"opacity":0.5,"height_percent":80.0,"effect":"ascii"}"#)
                .unwrap();
        assert_eq!(ascii.effect, ConversationBackgroundEffect::Ascii);

        let serialized = serde_json::to_string(&ascii).unwrap();
        assert!(serialized.contains(r#""effect":"ascii""#));
    }

    #[test]
    fn background_effect_filter_config_loads_from_root_json() {
        let config = &*EFFECT_FILTER_CONFIG;
        assert_eq!(config.dither.max_width, 800);
        assert_eq!(config.dither.color_step, 32.0);
        assert_eq!(config.dither.spread, 40.0);
        assert_eq!(config.ascii.min_columns, 80);
        assert_eq!(config.ascii.max_columns, 256);
        assert_eq!(config.ascii.cell_size, 8);
        assert_eq!(config.ascii.color_step, 32.0);
        assert_eq!(config.ascii.spread, 40.0);
        assert_eq!(config.ascii.bg_dim, 0.18);
    }

    #[test]
    fn skeleton_session_mut_refuses_borrow_and_never_marks_dirty() {
        let project_id = Uuid::new_v4();
        let mut hydrated = AgentSession::new(project_id, ProviderKind::Codex);
        hydrated.begin_turn("Hello");
        let skeleton = hydrated.list_projection();
        let id = skeleton.id;
        assert!(!skeleton.detail_loaded);

        let mut state = PersistedState::empty();
        state.sessions.push(skeleton);
        assert!(state.session_mut(id).is_none());
        assert!(!state.is_session_dirty(id));

        state.mark_session_dirty(id);
        assert!(!state.is_session_dirty(id));
    }

    #[test]
    fn migrate_loaded_skips_skeleton_sessions() {
        let project_id = Uuid::new_v4();
        let mut skeleton = AgentSession::new(project_id, ProviderKind::Codex).list_projection();
        skeleton.provider_session_id = Some("legacy-id".into());
        let id = skeleton.id;
        assert!(!skeleton.detail_loaded);

        let mut state = PersistedState::empty();
        state.sessions.push(skeleton);
        state.migrate_loaded();

        assert!(!state.is_session_dirty(id));
    }
}

/// Reads one daemon-owned binary payload. Clients decide how to present the
/// bytes; this transport layer deliberately creates no client-side files.
pub fn read_remote_reference(
    reference: &str,
    daemon_path: Option<&Path>,
    daemon: &DaemonSupervisor,
) -> Option<Vec<u8>> {
    let command = if padu_protocol::blob::is_reference(reference) {
        Command::ReadBlob {
            reference: reference.to_owned(),
        }
    } else if reference.starts_with(padu_protocol::attachments::ATTACHMENT_SCHEME) {
        let path = daemon_path?;
        Command::ReadAttachment {
            reference: reference.to_owned(),
            path: path.to_owned(),
        }
    } else {
        return None;
    };
    let Ok(ResponsePayload::BlobData { bytes }) =
        daemon.client().request(Uuid::nil(), Uuid::nil(), command)
    else {
        return None;
    };
    Some(bytes)
}

fn normalize_computer_app_grants(grants: &mut Vec<ComputerAppGrant>) {
    let mut seen_bundle_ids = HashSet::new();
    grants.retain(|grant| {
        !grant.bundle_id.trim().is_empty() && seen_bundle_ids.insert(grant.bundle_id.clone())
    });
}

fn to_io_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}
