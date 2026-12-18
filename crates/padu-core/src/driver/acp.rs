//! Agent Client Protocol transport backed by the official Rust SDK.
//!
//! The SDK owns JSON-RPC framing, request IDs, response routing, cancellation,
//! unknown-method errors, stdio lifetime, and protocol type validation. Padu
//! only adapts typed ACP messages to its provider-neutral [`DriverEvent`]s.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    CancelNotification, ClientCapabilities, ContentBlock, Implementation, InitializeRequest,
    InitializeResponse, LoadSessionRequest, NewSessionRequest, PermissionOptionKind, PromptRequest,
    PromptResponse, RequestId, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigKind,
    SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOptions, SessionId,
    SessionModeId, SessionModeState, SessionNotification, SetSessionConfigOptionRequest,
    SetSessionModeRequest, StopReason, TextContent,
};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, Client, ConnectionTo, Handled, LineDirection, Responder,
    UntypedMessage,
};
use anyhow::{Context as _, anyhow};
use parking_lot::{Condvar, Mutex};
use serde_json::{Map, Value, json};

use super::activity;
use crate::driver::{
    DriverControl, DriverEventSender, DriverEventSink, DriverStartOptions, SessionOptions,
};
use crate::model::{
    ActivityKind, DriverEvent, InteractionMode, PermissionOption, ProviderKind,
    ProviderResumeCursor, RuntimeMode, UserInputAnswer, UserInputOption, UserInputQuestion,
};

enum CommandMessage {
    Prompt(String),
    Steer(String),
    Cancel,
    Respond {
        request_id: String,
        option_id: String,
    },
    RespondUserInput {
        request_id: String,
        answers: Vec<UserInputAnswer>,
    },
    Options(SessionOptions),
    Shutdown,
}

pub struct AcpDriver {
    commands: smol::channel::Sender<CommandMessage>,
    supports_steer: bool,
    mode: RuntimeMode,
    interaction_mode: InteractionMode,
    computer_use: Option<super::support::HeadlessComputerUseRuntime>,
    /// Per-session Antigravity scratch dir. Held for the driver's lifetime so
    /// the active-registry entry (and the directory) survives as long as the
    /// child process runs; parallel sessions each hold their own.
    _agy_session_temp: Option<crate::agy_install::AgySessionTempDir>,
}

/// Per-provider launch details. Everything after process launch is ACP.
pub(crate) struct AcpLaunch {
    pub(crate) args: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
}

pub(crate) fn launch_for(
    provider: ProviderKind,
    reasoning_effort: Option<&str>,
    agy_session_temp: Option<&Path>,
) -> anyhow::Result<AcpLaunch> {
    match provider {
        ProviderKind::Agy => super::acp_agy::agy_launch(agy_session_temp),
        ProviderKind::Cursor => Ok(AcpLaunch {
            args: vec!["acp".into()],
            env: Vec::new(),
        }),
        ProviderKind::Grok => {
            let mut args = vec!["agent".into()];
            if let Some(effort) = reasoning_effort.filter(|effort| !effort.is_empty()) {
                args.push("--reasoning-effort".into());
                args.push(effort.to_owned());
            }
            args.push("stdio".into());
            Ok(AcpLaunch {
                args,
                env: vec![("GROK_OAUTH2_REFERRER".into(), "padu".into())],
            })
        }
        ProviderKind::Fx => Ok(AcpLaunch {
            args: vec!["acp".into()],
            env: Vec::new(),
        }),
        ProviderKind::Kimi => Ok(AcpLaunch {
            args: vec!["acp".into()],
            env: Vec::new(),
        }),
        ProviderKind::Qoder => Ok(AcpLaunch {
            args: vec!["--acp".into()],
            env: Vec::new(),
        }),
        ProviderKind::OpenCode => Ok(AcpLaunch {
            args: vec!["acp".into()],
            env: Vec::new(),
        }),
        _ => Err(anyhow!(
            "{} does not speak the Agent Client Protocol",
            provider.display_name()
        )),
    }
}

impl AcpDriver {
    pub fn start(
        provider: ProviderKind,
        options: DriverStartOptions,
        events: DriverEventSender,
    ) -> anyhow::Result<Self> {
        let DriverStartOptions {
            binary,
            cwd,
            mode,
            interaction_mode,
            model,
            reasoning_effort,
            service_tier: _,
            context_window: _,
            agent_preset: _,
            computer_use_enabled,
            provider_cursor,
        } = options;
        let fork_context = match &provider_cursor {
            Some(ProviderResumeCursor::Cursor { fork_context, .. }) => fork_context.clone(),
            Some(ProviderResumeCursor::Agy { fork_context, .. }) => fork_context.clone(),
            _ => None,
        };
        let resume_session_id = match provider_cursor {
            Some(cursor) if cursor.provider() == provider => {
                let id = cursor.native_id();
                (!id.is_empty()).then(|| id.to_owned())
            }
            Some(cursor) => {
                return Err(anyhow!(
                    "cannot resume {} from a {} cursor",
                    provider.display_name(),
                    cursor.provider().display_name()
                ));
            }
            None => None,
        };

        let agy_session_temp = (provider == ProviderKind::Agy && cfg!(windows))
            .then(crate::agy_install::create_agy_session_temp_dir)
            .transpose()
            .context("could not create Antigravity session temp directory")?;
        let launch = launch_for(
            provider,
            reasoning_effort.as_deref(),
            agy_session_temp.as_ref().map(|dir| dir.path()),
        )?;
        // Reap crash orphans now that this session is registered as active.
        if provider == ProviderKind::Agy {
            crate::agy_install::cleanup_stale_antigravity_temp_dirs();
        }
        let computer_use = (provider == ProviderKind::Grok && computer_use_enabled)
            .then(|| super::support::HeadlessComputerUseRuntime::start(provider, events.clone()))
            .transpose()?;
        let grok_title_home = computer_use
            .as_ref()
            .and_then(super::support::HeadlessComputerUseRuntime::grok_home)
            .map(ToOwned::to_owned);
        let stderr_lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let agent = sdk_agent(
            &binary,
            &cwd,
            launch,
            computer_use.as_ref().map(|runtime| &runtime.config),
            stderr_lines.clone(),
        )?;
        let (commands, command_rx) = smol::channel::unbounded();
        let provider_name = provider.display_name();
        let thread_events = events.clone();

        thread::Builder::new()
            .name(format!("padu-{}-acp", provider.id()))
            .spawn(move || {
                if let Err(error) = crate::command_env::unblock_sigchld_for_current_thread() {
                    let _ = thread_events.send(DriverEvent::Error(format!(
                        "{provider_name}: failed to normalize the provider signal mask: {error}"
                    )));
                    let _ = thread_events.send(DriverEvent::ProcessExited);
                    return;
                }
                let result = smol::block_on(run_sdk_connection(
                    agent,
                    provider,
                    cwd,
                    mode,
                    interaction_mode,
                    model,
                    reasoning_effort,
                    resume_session_id,
                    fork_context,
                    grok_title_home,
                    command_rx,
                    thread_events.clone(),
                ));
                if let Err(error) = result {
                    let stderr = super::support::provider_stderr_error(stderr_lines.lock().clone());
                    let detail = stderr.unwrap_or_else(|| error.to_string());
                    let _ = thread_events
                        .send(DriverEvent::Error(format!("{provider_name}: {detail}")));
                }
                let _ = thread_events.send(DriverEvent::ProcessExited);
            })
            .with_context(|| format!("failed to start {provider_name} ACP runtime"))?;

        Ok(Self {
            commands,
            supports_steer: provider != ProviderKind::Fx,
            mode,
            interaction_mode,
            computer_use,
            _agy_session_temp: agy_session_temp,
        })
    }
}

pub(crate) fn sdk_agent(
    binary: &Path,
    cwd: &Path,
    launch: AcpLaunch,
    computer_use: Option<&super::support::HeadlessComputerUseConfig>,
    stderr_lines: Arc<Mutex<Vec<String>>>,
) -> anyhow::Result<AcpAgent> {
    sdk_agent_with_stderr_callback(binary, cwd, launch, computer_use, stderr_lines, None)
}

pub(crate) fn sdk_agent_with_stderr_callback(
    binary: &Path,
    cwd: &Path,
    mut launch: AcpLaunch,
    computer_use: Option<&super::support::HeadlessComputerUseConfig>,
    stderr_lines: Arc<Mutex<Vec<String>>>,
    on_stderr: Option<Arc<dyn Fn(&str) + Send + Sync>>,
) -> anyhow::Result<AcpAgent> {
    crate::command_env::ensure_job_object_for_process_tree()
        .context("could not bind the ACP process tree to a Windows job object")?;
    let binary = binary
        .to_str()
        .ok_or_else(|| anyhow!("the ACP executable path is not valid UTF-8"))?;
    #[cfg(not(windows))]
    let cwd = cwd
        .to_str()
        .ok_or_else(|| anyhow!("the ACP working directory is not valid UTF-8"))?;
    let (computer_args, computer_env) =
        super::support::grok_computer_use_launch_configuration(computer_use);
    launch.args.extend(computer_args);
    let mut environment = crate::command_env::shell_environment()
        .into_iter()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect::<Vec<_>>();
    environment.append(&mut launch.env);
    environment.extend(computer_env);

    // `AcpAgentConfig` deliberately contains only argv and environment. Unix
    // `env -C` supplies the session cwd without a shell, preserving exact
    // argument boundaries and the SDK's process-group lifecycle management.
    // Windows does not provide `/usr/bin/env`, so launch the downloaded .exe
    // directly. Antigravity authentication and its persisted credentials do
    // not require a shell wrapper or a working-directory mutation.
    #[cfg(windows)]
    let config = AcpAgentConfig::new(binary)
        .args(launch.args)
        .envs(environment);

    #[cfg(not(windows))]
    let config = {
        let mut args = vec!["-C".to_owned(), cwd.to_owned(), binary.to_owned()];
        args.extend(launch.args);
        AcpAgentConfig::new("/usr/bin/env")
            .args(args)
            .envs(environment)
    };
    Ok(AcpAgent::new(config).with_debug(move |line, direction| {
        if direction != LineDirection::Stderr || line.trim().is_empty() {
            return;
        }
        if let Some(callback) = on_stderr.as_ref() {
            callback(line);
        }
        let mut lines = stderr_lines.lock();
        if lines.len() == 128 {
            lines.remove(0);
        }
        lines.push(line.to_owned());
    }))
}

/// Builds a short-lived ACP process for session discovery or history replay.
///
/// Catalog work runs on the daemon request thread, never a render path. It
/// intentionally shares the production launch contract so provider argv and
/// environment quirks cannot drift between a resumed task and the picker that
/// discovered it.
pub(crate) fn catalog_agent(
    provider: ProviderKind,
    binary: &Path,
    cwd: &Path,
) -> anyhow::Result<AcpAgent> {
    let launch = launch_for(provider, None, None)?;
    sdk_agent(binary, cwd, launch, None, Arc::new(Mutex::new(Vec::new())))
}

type PermissionResponder = Responder<RequestPermissionResponse>;
type PendingPermissions = Arc<Mutex<HashMap<String, PermissionResponder>>>;

#[derive(Clone, Copy)]
enum AcpUserInputKind {
    Cursor,
    Xai,
}

enum PendingAcpUserInput {
    Generic {
        kind: AcpUserInputKind,
        params: Value,
        responder: Responder<Value>,
    },
    Permission {
        request: RequestPermissionRequest,
        responder: PermissionResponder,
    },
}

type PendingAcpUserInputs = Arc<Mutex<HashMap<String, PendingAcpUserInput>>>;

#[derive(Default)]
struct PendingPrompts(Vec<PendingPrompt>);

struct PendingPrompt {
    request_id: RequestId,
    extension_id: Option<String>,
    session_id: String,
}

impl PendingPrompts {
    fn insert(&mut self, request_id: RequestId, extension_id: Option<String>, session_id: String) {
        self.0.push(PendingPrompt {
            request_id,
            extension_id,
            session_id,
        });
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn is_pending(&self, request_id: &RequestId) -> bool {
        self.0.iter().any(|prompt| &prompt.request_id == request_id)
    }

    fn settle_request(&mut self, request_id: &RequestId) -> bool {
        let Some(index) = self
            .0
            .iter()
            .position(|prompt| &prompt.request_id == request_id)
        else {
            return false;
        };
        self.0.remove(index);
        self.0.is_empty()
    }

    fn settle_extension(&mut self, session_id: &str, extension_id: Option<&str>) -> bool {
        let Some(index) = self.0.iter().position(|prompt| {
            prompt.session_id == session_id
                && extension_id
                    .is_none_or(|extension_id| prompt.extension_id.as_deref() == Some(extension_id))
        }) else {
            return false;
        };
        self.0.remove(index);
        self.0.is_empty()
    }
}

type PendingPromptRequests = Arc<Mutex<PendingPrompts>>;

const CURSOR_USAGE_POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Default)]
struct CursorUsagePollState {
    generation: u64,
    stopped: bool,
}

/// Cursor's ACP server never sends `usage_update`; its checkpoints still write
/// context occupancy to the local session store, so poll that store while a
/// turn is running and sleep between turns.
struct CursorUsagePoller {
    state: Arc<(Mutex<CursorUsagePollState>, Condvar)>,
    thread: Option<thread::JoinHandle<()>>,
}

impl CursorUsagePoller {
    fn start(
        session_id: String,
        prompt_requests: PendingPromptRequests,
        events: DriverEventSender,
    ) -> Self {
        let state = Arc::new((Mutex::new(CursorUsagePollState::default()), Condvar::new()));
        let thread_state = state.clone();
        let thread = thread::Builder::new()
            .name("padu-cursor-usage".into())
            .spawn(move || {
                let mut seen_generation = 0;
                let mut last_reported = None;
                loop {
                    {
                        let (lock, condvar) = &*thread_state;
                        let mut poll = lock.lock();
                        while !poll.stopped && poll.generation == seen_generation {
                            condvar.wait(&mut poll);
                        }
                        if poll.stopped {
                            return;
                        }
                        seen_generation = poll.generation;
                    }
                    loop {
                        if let Some(usage) = crate::cursor_session::context_usage(&session_id) {
                            let key = (usage.tokens, usage.window);
                            if last_reported != Some(key) {
                                last_reported = Some(key);
                                let _ = events.send(DriverEvent::UsageUpdated {
                                    context_tokens: Some(usage.tokens),
                                    context_window: usage.window,
                                });
                            }
                        }
                        if prompt_requests.lock().is_empty() {
                            break;
                        }
                        let (lock, condvar) = &*thread_state;
                        let mut poll = lock.lock();
                        if poll.stopped {
                            return;
                        }
                        condvar.wait_for(&mut poll, CURSOR_USAGE_POLL_INTERVAL);
                    }
                }
            })
            .ok();
        Self { state, thread }
    }

    fn wake(&self) {
        let (lock, condvar) = &*self.state;
        let mut poll = lock.lock();
        poll.generation = poll.generation.wrapping_add(1);
        condvar.notify_all();
    }
}

impl Drop for CursorUsagePoller {
    fn drop(&mut self) {
        let (lock, condvar) = &*self.state;
        lock.lock().stopped = true;
        condvar.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Whether a permission request is answered without surfacing it.
///
/// Antigravity advertises its own permission profiles through the session
/// modes it is put in, so it only blanket-approves when the user chose auto or
/// full access. Every other ACP provider keeps the historic rule: approve in
/// anything but ask.
fn should_auto_approve(
    provider: ProviderKind,
    mode: RuntimeMode,
    interaction_mode: InteractionMode,
) -> bool {
    if provider == ProviderKind::Agy {
        interaction_mode != InteractionMode::Plan
            && matches!(mode, RuntimeMode::Auto | RuntimeMode::FullAccess)
    } else {
        mode != RuntimeMode::Ask
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_sdk_connection(
    agent: AcpAgent,
    provider: ProviderKind,
    cwd: std::path::PathBuf,
    mode: RuntimeMode,
    interaction_mode: InteractionMode,
    model: Option<String>,
    reasoning_effort: Option<String>,
    resume_session_id: Option<String>,
    fork_context: Option<String>,
    grok_title_home: Option<std::path::PathBuf>,
    commands: smol::channel::Receiver<CommandMessage>,
    events: DriverEventSender,
) -> agent_client_protocol::Result<()> {
    let suppress_session_updates = Arc::new(AtomicBool::new(false));
    let stream_state = Arc::new(Mutex::new(AcpStreamState::default()));
    let pending_permissions: PendingPermissions = Arc::new(Mutex::new(HashMap::new()));
    let pending_user_inputs: PendingAcpUserInputs = Arc::new(Mutex::new(HashMap::new()));
    let prompt_requests = Arc::new(Mutex::new(PendingPrompts::default()));
    let title_refresh = super::title_refresh::NativeTitleRefresh::default();
    let auto_approve = should_auto_approve(provider, mode, interaction_mode);
    // Lets an Agy turn watchdog stop sampling the moment this connection ends.
    let turn_watchdogs_live = Arc::new(AtomicBool::new(true));
    let watchdog_live = turn_watchdogs_live.clone();

    let result = Client
        .builder()
        .name("padu")
        .on_receive_notification(
            {
                let events = events.clone();
                let suppress_session_updates = suppress_session_updates.clone();
                let stream_state = stream_state.clone();
                async move |notification: SessionNotification, _connection| {
                    if !suppress_session_updates.load(Ordering::Acquire) {
                        handle_session_update(
                            provider,
                            notification,
                            &events,
                            &mut stream_state.lock(),
                        )?;
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            {
                let events = events.clone();
                let prompt_requests = prompt_requests.clone();
                let grok_title_home = grok_title_home.clone();
                let title_refresh = title_refresh.clone();
                async move |notification: UntypedMessage, _connection| {
                    if notification.method() == "_x.ai/session/prompt_complete" {
                        if let Some(session_id) = finish_xai_prompt_complete(
                            notification.params(),
                            &prompt_requests,
                            &events,
                        ) {
                            start_grok_title_refresh(
                                grok_title_home.as_deref(),
                                &session_id,
                                &title_refresh,
                                events.clone(),
                            );
                        }
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            {
                let events = events.clone();
                let pending_permissions = pending_permissions.clone();
                let pending_user_inputs = pending_user_inputs.clone();
                async move |request: RequestPermissionRequest, responder, _connection| {
                    handle_permission_request(
                        provider,
                        request,
                        responder,
                        auto_approve,
                        &pending_permissions,
                        &pending_user_inputs,
                        &events,
                    )
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let events = events.clone();
                let pending = pending_user_inputs.clone();
                async move |request: UntypedMessage, responder, _connection| {
                    let kind = match request.method() {
                        "cursor/ask_question" => AcpUserInputKind::Cursor,
                        "_x.ai/ask_user_question" | "x.ai/ask_user_question" => {
                            AcpUserInputKind::Xai
                        }
                        _ => {
                            return Ok(Handled::No {
                                message: (request, responder),
                                retry: false,
                            });
                        }
                    };
                    let request_id = responder.id().to_string();
                    let params = match kind {
                        AcpUserInputKind::Cursor => request.params().clone(),
                        AcpUserInputKind::Xai => {
                            unwrap_xai_question_params(request.params()).clone()
                        }
                    };
                    let questions = match kind {
                        AcpUserInputKind::Cursor => cursor_user_input_questions(&params),
                        AcpUserInputKind::Xai => xai_user_input_questions(&params),
                    };
                    if questions.is_empty() {
                        responder.respond(cancelled_user_input_response(kind))?;
                        return Ok(Handled::Yes);
                    }
                    pending.lock().insert(
                        request_id.clone(),
                        PendingAcpUserInput::Generic {
                            kind,
                            params,
                            responder,
                        },
                    );
                    if events
                        .send(DriverEvent::UserInputRequested {
                            request_id: request_id.clone(),
                            questions,
                        })
                        .is_err()
                        && let Some(PendingAcpUserInput::Generic {
                            kind, responder, ..
                        }) = pending.lock().remove(&request_id)
                    {
                        let _ = responder.respond(cancelled_user_input_response(kind));
                    }
                    Ok(Handled::Yes)
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |connection: ConnectionTo<Agent>| {
            let mut client_capabilities = ClientCapabilities::new().terminal(false);
            if provider == ProviderKind::Cursor {
                // Cursor only exposes its parameterized model controls to
                // clients that opt in. Padu applies the returned config option
                // ids rather than assuming Cursor's private ids stay stable.
                let mut meta = Map::new();
                meta.insert("parameterizedModelPicker".to_owned(), Value::Bool(true));
                client_capabilities = client_capabilities.meta(meta);
            }
            let initialize = connection
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1)
                        .client_capabilities(client_capabilities)
                        .client_info(Implementation::new("padu", env!("CARGO_PKG_VERSION"))),
                )
                .block_task()
                .await?;
            if provider == ProviderKind::Agy {
                super::acp_agy::authenticate_agy_connection(&connection, &initialize).await?
            }
            let (session_id, modes, config_options) = establish_session(
                &connection,
                &initialize,
                resume_session_id.as_deref(),
                &cwd,
                &suppress_session_updates,
            )
            .await?;

            if let Some(mode_id) = desired_mode(provider, modes.as_ref(), mode, interaction_mode) {
                // Mode selection is opportunistic: an agent can advertise a
                // mode but reject a later transition without invalidating the
                // session itself.
                let _ = connection
                    .send_request(SetSessionModeRequest::new(session_id.clone(), mode_id))
                    .block_task()
                    .await;
            }
            let native_session_id = session_id.to_string();
            let _ = events.send(DriverEvent::Connected {
                provider_cursor: Some(crate::model::resume_cursor(
                    provider,
                    native_session_id.clone(),
                )),
            });
            let cursor_usage = (provider == ProviderKind::Cursor).then(|| {
                let poller = CursorUsagePoller::start(
                    native_session_id.clone(),
                    prompt_requests.clone(),
                    events.clone(),
                );
                poller.wake();
                poller
            });

            let mut current_model = model;
            let mut current_effort = reasoning_effort;
            apply_model(
                &connection,
                provider,
                &session_id,
                config_options.as_deref(),
                current_model.as_deref(),
                current_effort.as_deref(),
                &events,
            )
            .await;
            let mut fork_context = fork_context;

            while let Ok(command) = commands.recv().await {
                match command {
                    CommandMessage::Prompt(text) => {
                        let mut text = fork_context
                            .take()
                            .map(|context| prompt_with_fork_context(provider, &context, &text))
                            .unwrap_or(text);
                        if provider == ProviderKind::Agy
                            && (interaction_mode == InteractionMode::Plan
                                || mode == RuntimeMode::Plan)
                            && !text.trim_start().starts_with("/plan")
                        {
                            text = format!("/plan {text}");
                        }
                        let _ = events.send(DriverEvent::TurnStarted);
                        if let Err(error) = send_prompt(
                            &connection,
                            &session_id,
                            text,
                            &prompt_requests,
                            &events,
                            provider,
                            &native_session_id,
                            grok_title_home.clone(),
                            title_refresh.clone(),
                            stream_state.clone(),
                            watchdog_live.clone(),
                        ) {
                            let _ = events.send(DriverEvent::Error(error.to_string()));
                            let _ = events.send(DriverEvent::TurnFinished {
                                success: false,
                                summary: None,
                            });
                        }
                        if let Some(poller) = cursor_usage.as_ref() {
                            poller.wake();
                        }
                    }
                    CommandMessage::Steer(text) => {
                        if prompt_requests.lock().is_empty() {
                            let _ = events.send(DriverEvent::SteerRejected {
                                message: text,
                                reason: format!(
                                    "{} has no active turn to steer.",
                                    provider.display_name()
                                ),
                            });
                            continue;
                        }
                        let mut text = text;
                        if provider == ProviderKind::Agy
                            && (interaction_mode == InteractionMode::Plan
                                || mode == RuntimeMode::Plan)
                            && !text.trim_start().starts_with("/plan")
                        {
                            text = format!("/plan {text}");
                        }
                        match send_prompt(
                            &connection,
                            &session_id,
                            text.clone(),
                            &prompt_requests,
                            &events,
                            provider,
                            &native_session_id,
                            grok_title_home.clone(),
                            title_refresh.clone(),
                            stream_state.clone(),
                            watchdog_live.clone(),
                        ) {
                            Ok(()) => {
                                let _ = events.send(DriverEvent::SteerAccepted { message: text });
                            }
                            Err(error) => {
                                let _ = events.send(DriverEvent::SteerRejected {
                                    message: text,
                                    reason: error.to_string(),
                                });
                            }
                        }
                        if let Some(poller) = cursor_usage.as_ref() {
                            poller.wake();
                        }
                    }
                    CommandMessage::Cancel => {
                        let _ = connection
                            .send_notification(CancelNotification::new(session_id.clone()));
                        cancel_pending_permissions(&pending_permissions);
                        cancel_pending_user_inputs(&pending_user_inputs);
                    }
                    CommandMessage::Respond {
                        request_id,
                        option_id,
                    } => {
                        if let Some(responder) = pending_permissions.lock().remove(&request_id) {
                            let _ = responder.respond(RequestPermissionResponse::new(
                                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                                    option_id,
                                )),
                            ));
                        }
                    }
                    CommandMessage::RespondUserInput {
                        request_id,
                        answers,
                    } => {
                        if let Some(pending) = pending_user_inputs.lock().remove(&request_id) {
                            match pending {
                                PendingAcpUserInput::Generic {
                                    kind,
                                    params,
                                    responder,
                                } => {
                                    let response = match kind {
                                        AcpUserInputKind::Cursor => {
                                            cursor_user_input_response(&params, &answers)
                                        }
                                        AcpUserInputKind::Xai => {
                                            xai_user_input_response(&params, &answers)
                                        }
                                    };
                                    let _ = responder.respond(response);
                                }
                                PendingAcpUserInput::Permission { request, responder } => {
                                    let response =
                                        super::acp_agy::agy_user_input_response(&request, &answers);
                                    let _ = responder.respond(response);
                                }
                            }
                        }
                    }
                    CommandMessage::Options(options) => {
                        if options.model != current_model
                            || ((provider == ProviderKind::Grok || provider == ProviderKind::Agy)
                                && options.reasoning_effort != current_effort)
                        {
                            current_model = options.model;
                            current_effort = options.reasoning_effort;
                            apply_model(
                                &connection,
                                provider,
                                &session_id,
                                config_options.as_deref(),
                                current_model.as_deref(),
                                current_effort.as_deref(),
                                &events,
                            )
                            .await;
                        }
                    }
                    CommandMessage::Shutdown => break,
                }
            }
            cancel_pending_permissions(&pending_permissions);
            cancel_pending_user_inputs(&pending_user_inputs);
            Ok(())
        })
        .await;
    // Any Agy turn watchdog still sampling belongs to a connection that is gone.
    turn_watchdogs_live.store(false, Ordering::Release);
    result
}

/// Logged-in Google identity for Antigravity, scoped strictly to the ACP
/// server credentials (`antigravity-acp` in Keychain or `acp_token.json` files).
/// Never reads Gemini CLI's global credentials (`oauth_creds.json`).
///
/// Looks in order:
/// 1. Cached identity file `account_identity.json` in Padu's Antigravity directory
/// 2. Local Antigravity token files (`antigravity-cli`, `jetski`, `antigravity-acp`)
/// 3. If only `refresh_token` is present in ACP credentials (e.g. macOS Keychain or
///    acp_token.json), resolves the user's email via a token refresh request,
///    caches it to `account_identity.json`, and returns it.
fn prompt_with_fork_context(provider: ProviderKind, context: &str, prompt: &str) -> String {
    if provider == ProviderKind::Agy {
        crate::agy_session::prompt_with_fork_context(context, prompt)
    } else {
        crate::cursor_session::prompt_with_fork_context(context, prompt)
    }
}

async fn establish_session(
    connection: &ConnectionTo<Agent>,
    initialize: &InitializeResponse,
    resume_session_id: Option<&str>,
    cwd: &Path,
    suppress_session_updates: &AtomicBool,
) -> agent_client_protocol::Result<(
    SessionId,
    Option<SessionModeState>,
    Option<Vec<SessionConfigOption>>,
)> {
    if let Some(existing) = resume_session_id {
        if initialize
            .agent_capabilities
            .session_capabilities
            .resume
            .is_some()
            && let Ok(response) = connection
                .send_request(ResumeSessionRequest::new(existing.to_owned(), cwd))
                .block_task()
                .await
        {
            return Ok((
                SessionId::new(existing.to_owned()),
                response.modes,
                response.config_options,
            ));
        }

        if initialize.agent_capabilities.load_session {
            suppress_session_updates.store(true, Ordering::Release);
            let response = connection
                .send_request(LoadSessionRequest::new(existing.to_owned(), cwd))
                .block_task()
                .await;
            suppress_session_updates.store(false, Ordering::Release);
            if let Ok(response) = response {
                return Ok((
                    SessionId::new(existing.to_owned()),
                    response.modes,
                    response.config_options,
                ));
            }
        }
    }

    let response = connection
        .send_request(NewSessionRequest::new(cwd))
        .block_task()
        .await?;
    Ok((response.session_id, response.modes, response.config_options))
}

fn desired_mode(
    provider: ProviderKind,
    modes: Option<&SessionModeState>,
    mode: RuntimeMode,
    interaction_mode: InteractionMode,
) -> Option<SessionModeId> {
    let modes = modes?;
    let desired = if provider == ProviderKind::Fx {
        if mode == RuntimeMode::Ask {
            "ask"
        } else {
            "code"
        }
    } else if provider == ProviderKind::Qoder {
        match mode {
            RuntimeMode::Plan | RuntimeMode::Ask => "default",
            RuntimeMode::AutoAcceptEdits => "acceptEdits",
            RuntimeMode::Auto => "auto",
            RuntimeMode::FullAccess => "yolo",
        }
    } else if provider == ProviderKind::Agy {
        if interaction_mode == InteractionMode::Plan || mode == RuntimeMode::Plan {
            "default"
        } else {
            match mode {
                RuntimeMode::Plan | RuntimeMode::Ask => "default",
                RuntimeMode::AutoAcceptEdits => "auto_edit",
                RuntimeMode::Auto | RuntimeMode::FullAccess => "yolo",
            }
        }
    } else {
        if interaction_mode != InteractionMode::Plan && mode != RuntimeMode::Plan {
            return None;
        }
        "plan"
    };
    let desired = modes
        .available_modes
        .iter()
        .find(|mode| mode.id.to_string().eq_ignore_ascii_case(desired))?
        .id
        .clone();
    (modes.current_mode_id != desired).then_some(desired)
}

/// Which session config option carries reasoning effort. ACP leaves the id to
/// the agent: Kimi Code exposes it as its `thinking` level, while the other
/// agents Padu drives keep it on `mode`. Grok does not use this path: its
/// effort rides on `session/set_model` as `_meta.reasoningEffort`.
fn reasoning_effort_config_id(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Kimi => "thinking",
        ProviderKind::Qoder => "reasoning_effort",
        _ => "mode",
    }
}

#[derive(Debug, Eq, PartialEq)]
struct CursorModelSelection {
    value: String,
    suffix: String,
}

pub(crate) fn session_config_select_values(option: &SessionConfigOption) -> Vec<&str> {
    let SessionConfigKind::Select(select) = &option.kind else {
        return Vec::new();
    };
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options
            .iter()
            .map(|option| option.value.0.as_ref())
            .collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter())
            .map(|option| option.value.0.as_ref())
            .collect(),
        _ => Vec::new(),
    }
}

fn cursor_model_aliases(requested: &str) -> Vec<String> {
    let mut aliases = vec![requested.to_owned()];
    if let Some(alias) = requested.strip_prefix("cursor-") {
        aliases.push(alias.to_owned());
    }

    // Cursor's CLI spells a few aliases as `claude-4.6-sonnet-*`, while ACP
    // advertises the same family as `claude-sonnet-4-6`.
    if let Some(rest) = requested.strip_prefix("claude-")
        && let Some((version, family_and_suffix)) = rest.split_once('-')
    {
        let (family, suffix) = family_and_suffix
            .split_once('-')
            .map_or((family_and_suffix, ""), |(family, suffix)| (family, suffix));
        if matches!(family, "haiku" | "opus" | "sonnet") {
            let mut alias = format!("claude-{family}-{}", version.replace('.', "-"));
            if !suffix.is_empty() {
                alias.push('-');
                alias.push_str(suffix);
            }
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
    }
    aliases
}

/// Resolves Cursor's CLI-facing model aliases against the base values its
/// parameterized ACP picker advertises. The unconsumed suffix carries values
/// such as `thinking`, `xhigh`, and `fast` for the dynamic options returned
/// after the base model changes.
fn cursor_model_selection(
    option: &SessionConfigOption,
    requested: &str,
) -> Option<CursorModelSelection> {
    let values = session_config_select_values(option);
    let aliases = cursor_model_aliases(requested);

    for alias in &aliases {
        if let Some(value) = values.iter().find(|value| **value == alias) {
            return Some(CursorModelSelection {
                value: (*value).to_owned(),
                suffix: String::new(),
            });
        }
    }
    if requested == "auto"
        && let Some(value) = values.iter().find(|value| **value == "default")
    {
        return Some(CursorModelSelection {
            value: (*value).to_owned(),
            suffix: String::new(),
        });
    }

    aliases
        .iter()
        .flat_map(|alias| {
            values.iter().filter_map(move |value| {
                alias
                    .strip_prefix(*value)
                    .and_then(|suffix| suffix.strip_prefix('-'))
                    .map(|suffix| CursorModelSelection {
                        value: (*value).to_owned(),
                        suffix: suffix.to_owned(),
                    })
            })
        })
        .max_by_key(|selection| selection.value.len())
}

fn cursor_suffix_has(suffix: &str, value: &str) -> bool {
    suffix.split('-').any(|part| part == value)
}

fn cursor_desired_select_value(
    option: &SessionConfigOption,
    selection: &CursorModelSelection,
    reasoning_effort: Option<&str>,
) -> Option<String> {
    let values = session_config_select_values(option);
    match option.category.as_ref()? {
        SessionConfigOptionCategory::ThoughtLevel => {
            if let Some(effort) = reasoning_effort
                && values.contains(&effort)
            {
                return Some(effort.to_owned());
            }
            if selection.suffix.contains("extra-high") && values.contains(&"xhigh") {
                return Some("xhigh".to_owned());
            }
            values
                .iter()
                .find(|value| cursor_suffix_has(&selection.suffix, value))
                .map(|value| (*value).to_owned())
        }
        SessionConfigOptionCategory::ModelConfig => {
            let id = option.id.to_string().to_ascii_lowercase();
            let enabled = match id.as_str() {
                "fast" => cursor_suffix_has(&selection.suffix, "fast"),
                "thinking" => cursor_suffix_has(&selection.suffix, "thinking"),
                _ => return None,
            };
            let value = if enabled { "true" } else { "false" };
            values.contains(&value).then(|| value.to_owned())
        }
        _ => None,
    }
}

fn session_config_current_value(option: &SessionConfigOption) -> Option<&str> {
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    Some(select.current_value.0.as_ref())
}

async fn apply_cursor_variant_configs(
    connection: &ConnectionTo<Agent>,
    session_id: &SessionId,
    mut options: Vec<SessionConfigOption>,
    selection: &CursorModelSelection,
    reasoning_effort: Option<&str>,
) -> agent_client_protocol::Result<()> {
    // Thinking can reveal a thought-level option, so apply it first and use
    // each response's refreshed option set for the next selection.
    for target in ["thinking", "thought_level", "fast"] {
        let Some(option) = options.iter().find(|option| match target {
            "thinking" => {
                option.category == Some(SessionConfigOptionCategory::ModelConfig)
                    && option.id.to_string().eq_ignore_ascii_case("thinking")
            }
            "thought_level" => option.category == Some(SessionConfigOptionCategory::ThoughtLevel),
            "fast" => {
                option.category == Some(SessionConfigOptionCategory::ModelConfig)
                    && option.id.to_string().eq_ignore_ascii_case("fast")
            }
            _ => false,
        }) else {
            continue;
        };
        let Some(value) = cursor_desired_select_value(option, selection, reasoning_effort) else {
            continue;
        };
        if session_config_current_value(option) == Some(value.as_str()) {
            continue;
        }
        let config_id = option.id.clone();
        options = connection
            .send_request(SetSessionConfigOptionRequest::new(
                session_id.clone(),
                config_id,
                value.as_str(),
            ))
            .block_task()
            .await?
            .config_options;
    }
    Ok(())
}

pub(crate) fn find_config_option(
    config_options: &[SessionConfigOption],
    category: SessionConfigOptionCategory,
) -> Option<&SessionConfigOption> {
    config_options
        .iter()
        .find(|option| option.category.as_ref() == Some(&category))
}

fn fx_model_option(config_options: &[SessionConfigOption]) -> Option<&SessionConfigOption> {
    config_options.iter().find(|option| {
        option.category == Some(SessionConfigOptionCategory::Model)
            && option.id.to_string().eq_ignore_ascii_case("model")
    })
}

fn fx_model_provider_switch<'a>(
    config_options: &'a [SessionConfigOption],
    model: &str,
) -> Option<(&'a SessionConfigOption, &'static str)> {
    if fx_model_option(config_options)
        .is_some_and(|option| session_config_select_values(option).contains(&model))
    {
        return None;
    }
    // Fx scopes model options to the selected account route. AI Gateway IDs
    // are provider/model pairs, while subscription IDs are flat. Selecting the
    // Gateway route returns a refreshed model option that contains these IDs.
    if !model.contains('/') {
        return None;
    }
    let provider = config_options.iter().find(|option| {
        option.category == Some(SessionConfigOptionCategory::Model)
            && option.id.to_string().eq_ignore_ascii_case("provider")
    })?;
    (session_config_current_value(provider) != Some("gateway")
        && session_config_select_values(provider).contains(&"gateway"))
    .then_some((provider, "gateway"))
}

fn set_model_params(
    session_id: &SessionId,
    model: &str,
    reasoning_effort: Option<&str>,
    provider: ProviderKind,
) -> serde_json::Value {
    let mut params = json!({"sessionId": session_id, "modelId": model});
    if provider == ProviderKind::Grok
        && let Some(effort) = reasoning_effort.filter(|effort| !effort.is_empty())
    {
        params["_meta"] = json!({"reasoningEffort": effort});
    }
    params
}

async fn apply_model(
    connection: &ConnectionTo<Agent>,
    provider: ProviderKind,
    session_id: &SessionId,
    config_options: Option<&[SessionConfigOption]>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
    events: &DriverEventSender,
) {
    let Some(model) = model else {
        return;
    };
    let resolved_model_storage;
    let model = if provider == ProviderKind::Agy {
        resolved_model_storage =
            super::acp_agy::resolve_agy_model_id(model, reasoning_effort, config_options);
        resolved_model_storage.as_str()
    } else {
        model
    };
    let cursor_model_option = (provider == ProviderKind::Cursor)
        .then_some(config_options)
        .flatten()
        .and_then(|options| find_config_option(options, SessionConfigOptionCategory::Model));
    let qoder_model_option = (provider == ProviderKind::Qoder)
        .then_some(config_options)
        .flatten()
        .and_then(|options| {
            options.iter().find(|option| {
                option.category == Some(SessionConfigOptionCategory::Model)
                    && option.id.to_string().eq_ignore_ascii_case("model")
            })
        });
    if let Some(option) = cursor_model_option
        && let Some(selection) = cursor_model_selection(option, model)
    {
        match connection
            .send_request(SetSessionConfigOptionRequest::new(
                session_id.clone(),
                option.id.clone(),
                selection.value.as_str(),
            ))
            .block_task()
            .await
        {
            Ok(response) => {
                if let Err(error) = apply_cursor_variant_configs(
                    connection,
                    session_id,
                    response.config_options,
                    &selection,
                    reasoning_effort,
                )
                .await
                {
                    let _ = events.send(DriverEvent::Error(tr!(
                        "errors.select_model",
                        error = error
                    )));
                }
            }
            Err(error) => {
                let _ = events.send(DriverEvent::Error(tr!(
                    "errors.select_model",
                    error = error
                )));
            }
        }
        return;
    }

    if let Some(option) = qoder_model_option {
        let requested = model.to_ascii_lowercase();
        let value = session_config_select_values(option)
            .iter()
            .find(|value| {
                value.eq_ignore_ascii_case(model) || value.to_ascii_lowercase().contains(&requested)
            })
            .copied()
            .or_else(|| {
                // Qoder's catalog command exposes the display model name while
                // ACP may expose a provider-internal model id.
                match &option.kind {
                    SessionConfigKind::Select(select) => match &select.options {
                        SessionConfigSelectOptions::Ungrouped(options) => options
                            .iter()
                            .find(|candidate| {
                                candidate.name.to_ascii_lowercase().contains(&requested)
                            })
                            .map(|candidate| candidate.value.0.as_ref()),
                        SessionConfigSelectOptions::Grouped(_) => None,
                        _ => None,
                    },
                    _ => None,
                }
            });
        if let Some(value) = value {
            let mut options = config_options.unwrap_or_default().to_vec();
            if session_config_current_value(option) != Some(value) {
                match connection
                    .send_request(SetSessionConfigOptionRequest::new(
                        session_id.clone(),
                        option.id.clone(),
                        value,
                    ))
                    .block_task()
                    .await
                {
                    Ok(response) => options = response.config_options,
                    Err(error) => {
                        let _ = events.send(DriverEvent::Error(tr!(
                            "errors.select_model",
                            error = error
                        )));
                        return;
                    }
                }
            }
            if let Some(effort) = reasoning_effort
                && let Some(option) = options.iter().find(|option| {
                    option
                        .id
                        .to_string()
                        .eq_ignore_ascii_case("reasoning_effort")
                })
                && session_config_select_values(option).contains(&effort)
                && session_config_current_value(option) != Some(effort)
            {
                let _ = connection
                    .send_request(SetSessionConfigOptionRequest::new(
                        session_id.clone(),
                        option.id.clone(),
                        effort,
                    ))
                    .block_task()
                    .await;
            }
        }
        return;
    }

    if provider == ProviderKind::Fx {
        let mut options = config_options.unwrap_or_default().to_vec();
        if let Some((provider_option, value)) = fx_model_provider_switch(&options, model) {
            let config_id = provider_option.id.clone();
            match connection
                .send_request(SetSessionConfigOptionRequest::new(
                    session_id.clone(),
                    config_id,
                    value,
                ))
                .block_task()
                .await
            {
                Ok(response) => options = response.config_options,
                Err(error) => {
                    let _ = events.send(DriverEvent::Error(tr!(
                        "errors.select_model",
                        error = error
                    )));
                    return;
                }
            }
        }
        let Some(option) = fx_model_option(&options) else {
            let _ = events.send(DriverEvent::Error(tr!(
                "errors.select_model",
                error = "Fx did not advertise its model configuration"
            )));
            return;
        };
        if !session_config_select_values(option).contains(&model) {
            let _ = events.send(DriverEvent::Error(tr!(
                "errors.select_model",
                error = format!("Fx did not advertise model {model}")
            )));
            return;
        }
        if let Err(error) = connection
            .send_request(SetSessionConfigOptionRequest::new(
                session_id.clone(),
                option.id.clone(),
                model,
            ))
            .block_task()
            .await
        {
            let _ = events.send(DriverEvent::Error(tr!(
                "errors.select_model",
                error = error
            )));
        }
        return;
    }

    // Grok, Kimi, OpenCode, and Cursor agents that do not advertise a model
    // config option retain the legacy request unchanged. Fx intentionally
    // stays on session/set_config_option, its documented model API.
    let request = match UntypedMessage::new(
        "session/set_model",
        set_model_params(session_id, model, reasoning_effort, provider),
    ) {
        Ok(request) => request,
        Err(error) => {
            let _ = events.send(DriverEvent::Error(tr!(
                "errors.select_model",
                error = error
            )));
            return;
        }
    };
    if let Err(error) = connection.send_request(request).block_task().await {
        let _ = events.send(DriverEvent::Error(tr!(
            "errors.select_model",
            error = error
        )));
        return;
    }
    if provider != ProviderKind::Grok
        && provider != ProviderKind::Agy
        && let Some(effort) = reasoning_effort
    {
        // Reasoning effort is an optional config extension and is deliberately
        // non-fatal when an agent does not expose it.
        let _ = connection
            .send_request(SetSessionConfigOptionRequest::new(
                session_id.clone(),
                reasoning_effort_config_id(provider),
                effort,
            ))
            .block_task()
            .await;
    }
}

#[allow(clippy::too_many_arguments)]
fn send_prompt(
    connection: &ConnectionTo<Agent>,
    session_id: &SessionId,
    text: String,
    prompt_requests: &PendingPromptRequests,
    events: &DriverEventSender,
    provider: ProviderKind,
    native_session_id: &str,
    grok_title_home: Option<std::path::PathBuf>,
    title_refresh: super::title_refresh::NativeTitleRefresh,
    stream_state: Arc<Mutex<AcpStreamState>>,
    turn_watchdogs_live: Arc<AtomicBool>,
) -> agent_client_protocol::Result<()> {
    {
        let mut state = stream_state.lock();
        state.produced_content = false;
        state.agy.reset();
    }
    // Read before the turn runs, so the failure lookup cannot mistake an
    // earlier turn's record for this one's.
    let wire_offset = (provider == ProviderKind::Kimi)
        .then(|| crate::kimi_session::wire_offset(native_session_id));
    let extension_id =
        (provider == ProviderKind::Grok).then(|| format!("padu-{}", uuid::Uuid::new_v4()));
    let mut request = PromptRequest::new(
        session_id.clone(),
        vec![ContentBlock::Text(TextContent::new(text))],
    );
    if let Some(extension_id) = extension_id.as_ref() {
        let mut meta = serde_json::Map::new();
        meta.insert("promptId".into(), Value::String(extension_id.clone()));
        meta.insert("requestId".into(), Value::String(extension_id.clone()));
        request = request.meta(meta);
    }
    let sent = connection.send_request(request);
    let request_id = sent.id().clone();
    prompt_requests.lock().insert(
        request_id.clone(),
        extension_id,
        native_session_id.to_owned(),
    );
    let callback_request_id = request_id.clone();
    let callback_requests = prompt_requests.clone();
    let callback_events = events.clone();
    let watchdog_state = stream_state.clone();
    let native_session_id = native_session_id.to_owned();
    let registered = sent.on_receiving_result(async move |result| {
        if settle_prompt_request(&callback_requests, &callback_request_id) {
            super::acp_agy::maybe_inline_agy_plan(
                provider,
                &mut stream_state.lock().agy,
                &callback_events,
            );
            // Only an empty turn pays for this lookup, so a healthy turn never
            // waits on Kimi's records.
            let native_failure = wire_offset
                .filter(|_| !stream_state.lock().produced_content)
                .and_then(|offset| crate::kimi_session::turn_failure(&native_session_id, offset));
            let success = finish_prompt(result, native_failure, &callback_events);
            if provider == ProviderKind::Grok && success {
                start_grok_title_refresh(
                    grok_title_home.as_deref(),
                    &native_session_id,
                    &title_refresh,
                    callback_events,
                );
            }
        }
        Ok(())
    });
    if registered.is_err() {
        prompt_requests.lock().settle_request(&request_id);
    } else if provider == ProviderKind::Agy {
        // The reply is this turn's only terminator, and Antigravity does not
        // always send one. Watch the stream so a turn whose work is visibly
        // finished can still be settled instead of spinning forever.
        let pending_requests = prompt_requests.clone();
        let settling_requests = prompt_requests.clone();
        let cancel_connection = connection.clone();
        let cancel_session = session_id.clone();
        super::acp_agy::watch_agy_turn(
            super::acp_agy::AGY_TURN_QUIET,
            watchdog_state,
            request_id,
            turn_watchdogs_live,
            move |id| pending_requests.lock().is_pending(id),
            move |id| settle_prompt_request(&settling_requests, id),
            move || {
                let _ = cancel_connection
                    .send_notification(CancelNotification::new(cancel_session.clone()));
            },
            events.clone(),
        );
    }
    registered
}

fn settle_prompt_request(prompt_requests: &Mutex<PendingPrompts>, request_id: &RequestId) -> bool {
    prompt_requests.lock().settle_request(request_id)
}

fn finish_xai_prompt_complete(
    params: &Value,
    prompt_requests: &Mutex<PendingPrompts>,
    events: &DriverEventSender,
) -> Option<String> {
    let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
        return None;
    };
    let prompt_id = params.get("promptId").and_then(Value::as_str);
    if !prompt_requests
        .lock()
        .settle_extension(session_id, prompt_id)
    {
        return None;
    }

    let stop_reason = match params.get("stopReason").and_then(Value::as_str) {
        Some("cancelled") => StopReason::Cancelled,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("max_turn_requests") => StopReason::MaxTurnRequests,
        Some("refusal") => StopReason::Refusal,
        _ => StopReason::EndTurn,
    };
    finish_prompt(Ok(PromptResponse::new(stop_reason)), None, events).then(|| session_id.to_owned())
}

fn start_grok_title_refresh(
    grok_title_home: Option<&Path>,
    native_session_id: &str,
    title_refresh: &super::title_refresh::NativeTitleRefresh,
    events: DriverEventSender,
) {
    let grok_title_home = grok_title_home.map(ToOwned::to_owned);
    let native_session_id = native_session_id.to_owned();
    title_refresh.start(
        "padu-grok-title",
        vec![
            Duration::ZERO,
            Duration::from_millis(250),
            Duration::from_millis(750),
            Duration::from_millis(1_500),
            Duration::from_secs(3),
            Duration::from_secs(5),
            Duration::from_millis(7_500),
            Duration::from_secs(10),
        ],
        events,
        move || match grok_title_home.as_deref() {
            Some(home) => crate::grok_session::generated_title_in(home, &native_session_id),
            None => crate::grok_session::generated_title(&native_session_id),
        },
    );
}

fn finish_prompt(
    result: agent_client_protocol::Result<PromptResponse>,
    native_failure: Option<String>,
    events: &impl DriverEventSink,
) -> bool {
    let response = match result {
        Ok(response) => response,
        Err(error) => {
            let _ = events.send(DriverEvent::Error(error.to_string()));
            let _ = events.send(DriverEvent::TurnFinished {
                success: false,
                summary: None,
            });
            return false;
        }
    };
    // An agent can end a turn cleanly and still have failed upstream. Where
    // that failure is recoverable from the provider's own records, it outranks
    // the protocol's verdict: reporting success here would show the user an
    // empty answer and no reason for it.
    if let Some(failure) = native_failure {
        let _ = events.send(DriverEvent::Error(failure));
        let _ = events.send(DriverEvent::TurnFinished {
            success: false,
            summary: None,
        });
        return false;
    }
    let (success, summary) = match response.stop_reason {
        StopReason::EndTurn | StopReason::Cancelled => (true, None),
        StopReason::MaxTokens => (false, Some(tr!("session.agent_ran_out_of_context"))),
        StopReason::Refusal => (false, Some(tr!("session.agent_declined_turn"))),
        StopReason::MaxTurnRequests => (
            false,
            Some(tr!(
                "session.agent_stopped_reason",
                reason = "max_turn_requests"
            )),
        ),
        _ => (
            false,
            Some(tr!("session.agent_stopped_reason", reason = "unknown")),
        ),
    };
    let _ = events.send(DriverEvent::TurnFinished { success, summary });
    success
}

fn cancel_pending_permissions(pending: &PendingPermissions) {
    for (_, responder) in pending.lock().drain() {
        let _ = responder.respond(RequestPermissionResponse::new(
            RequestPermissionOutcome::Cancelled,
        ));
    }
}

fn cancel_pending_user_inputs(pending: &PendingAcpUserInputs) {
    for (_, pending) in pending.lock().drain() {
        match pending {
            PendingAcpUserInput::Generic {
                kind, responder, ..
            } => {
                let _ = responder.respond(cancelled_user_input_response(kind));
            }
            PendingAcpUserInput::Permission { responder, .. } => {
                let _ = responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Cancelled,
                ));
            }
        }
    }
}

fn cancelled_user_input_response(kind: AcpUserInputKind) -> Value {
    match kind {
        AcpUserInputKind::Cursor => json!({"answers": {}}),
        AcpUserInputKind::Xai => json!({"outcome": "cancelled"}),
    }
}

fn unwrap_xai_question_params(params: &Value) -> &Value {
    if matches!(
        params.get("method").and_then(Value::as_str),
        Some("x.ai/ask_user_question" | "_x.ai/ask_user_question")
    ) {
        params.get("params").unwrap_or(params)
    } else {
        params
    }
}

fn cursor_user_input_questions(params: &Value) -> Vec<UserInputQuestion> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|question| {
            let text = question.get("prompt").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let mut options = question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let label = option.get("label").and_then(Value::as_str)?.trim();
                    (!label.is_empty()).then(|| UserInputOption {
                        label: label.to_owned(),
                        description: Some(label.to_owned()),
                    })
                })
                .collect::<Vec<_>>();
            if options.is_empty() {
                options.push(UserInputOption {
                    label: "OK".into(),
                    description: Some("Continue".into()),
                });
            }
            Some(UserInputQuestion {
                id: question
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .unwrap_or(text)
                    .to_owned(),
                header: "Question".into(),
                question: text.to_owned(),
                options,
                multi_select: question
                    .get("allowMultiple")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

fn cursor_user_input_response(params: &Value, submitted: &[UserInputAnswer]) -> Value {
    let mut answers = serde_json::Map::new();
    for question in params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = question.get("id").and_then(Value::as_str) else {
            continue;
        };
        let values = submitted
            .iter()
            .find(|answer| answer.question_id == id)
            .map(|answer| answer.answers.as_slice())
            .unwrap_or_default();
        let value = if question
            .get("allowMultiple")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            json!(values)
        } else {
            values
                .first()
                .map_or(Value::String(String::new()), |value| json!(value))
        };
        answers.insert(id.to_owned(), value);
    }
    json!({"answers": answers})
}

fn xai_user_input_questions(params: &Value) -> Vec<UserInputQuestion> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, question)| {
            let text = question.get("question").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let mut options = question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let label = option.get("label").and_then(Value::as_str)?.trim();
                    (!label.is_empty()).then(|| UserInputOption {
                        label: label.to_owned(),
                        description: option
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|description| !description.is_empty())
                            .map(str::to_owned),
                    })
                })
                .collect::<Vec<_>>();
            if options.is_empty() {
                options.push(UserInputOption {
                    label: "OK".into(),
                    description: Some("Continue".into()),
                });
            }
            Some(UserInputQuestion {
                id: question
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .unwrap_or(text)
                    .to_owned(),
                header: format!("Question {}", index + 1),
                question: text.to_owned(),
                options,
                multi_select: question
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

fn xai_user_input_response(params: &Value, submitted: &[UserInputAnswer]) -> Value {
    let mut answers = serde_json::Map::new();
    let mut annotations = serde_json::Map::new();
    for question in params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(question_text) = question.get("question").and_then(Value::as_str) else {
            continue;
        };
        let id = question
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(question_text);
        let values = submitted
            .iter()
            .find(|answer| answer.question_id == id || answer.question_id == question_text)
            .map(|answer| answer.answers.as_slice())
            .unwrap_or_default();
        let options = question
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let option_labels = options
            .iter()
            .filter_map(|option| option.get("label").and_then(Value::as_str))
            .collect::<Vec<_>>();
        let selected = values
            .iter()
            .filter(|value| option_labels.contains(&value.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let notes = values
            .iter()
            .filter(|value| !option_labels.contains(&value.as_str()))
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let preview = if question
            .get("multiSelect")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            None
        } else {
            selected.iter().find_map(|selected| {
                options.iter().find_map(|option| {
                    (option.get("label").and_then(Value::as_str) == Some(selected.as_str()))
                        .then(|| {
                            option
                                .get("preview")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|preview| !preview.is_empty())
                                .map(str::to_owned)
                        })
                        .flatten()
                })
            })
        };
        answers.insert(
            question_text.to_owned(),
            json!(if selected.is_empty() && !notes.is_empty() {
                vec!["Other".to_owned()]
            } else {
                selected
            }),
        );
        let mut annotation = serde_json::Map::new();
        if let Some(preview) = preview {
            annotation.insert("preview".into(), Value::String(preview));
        }
        if !notes.is_empty() {
            annotation.insert("notes".into(), Value::String(notes));
        }
        if !annotation.is_empty() {
            annotations.insert(question_text.to_owned(), Value::Object(annotation));
        }
    }
    let mut response = json!({"outcome": "accepted", "answers": answers});
    if !annotations.is_empty() {
        response["annotations"] = Value::Object(annotations);
    }
    response
}

fn handle_permission_request(
    provider: ProviderKind,
    request: RequestPermissionRequest,
    responder: PermissionResponder,
    auto_approve: bool,
    pending_permissions: &PendingPermissions,
    pending_user_inputs: &PendingAcpUserInputs,
    events: &impl DriverEventSink,
) -> agent_client_protocol::Result<()> {
    let request_id = responder.id().to_string();
    let params = serde_json::to_value(&request)?;

    if provider == ProviderKind::Agy && super::acp_agy::is_agy_question_request(&params, &request) {
        let questions = super::acp_agy::agy_user_input_questions(&params, &request);
        if questions.is_empty() {
            let _ = responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ));
            return Ok(());
        }
        pending_user_inputs.lock().insert(
            request_id.clone(),
            PendingAcpUserInput::Permission { request, responder },
        );
        if events
            .send(DriverEvent::UserInputRequested {
                request_id: request_id.clone(),
                questions,
            })
            .is_err()
            && let Some(PendingAcpUserInput::Permission { responder, .. }) =
                pending_user_inputs.lock().remove(&request_id)
        {
            let _ = responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ));
        }
        return Ok(());
    }

    let options = request
        .options
        .iter()
        .map(|option| PermissionOption {
            id: option.option_id.to_string(),
            label: option.name.clone(),
            allow: matches!(
                option.kind,
                PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways
            ),
        })
        .collect::<Vec<_>>();

    if auto_approve {
        let choice = request
            .options
            .iter()
            .find(|option| option.kind == PermissionOptionKind::AllowAlways)
            .or_else(|| {
                request
                    .options
                    .iter()
                    .find(|option| option.kind == PermissionOptionKind::AllowOnce)
            });
        return match choice {
            Some(choice) => responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                    choice.option_id.clone(),
                )),
            )),
            None => responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            )),
        };
    }

    let title = params
        .pointer("/toolCall/title")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| tr!("permission.run_a_tool"));
    let detail = permission_reason(&params).unwrap_or_else(|| {
        params
            .pointer("/toolCall/kind")
            .and_then(Value::as_str)
            .map(|kind| tr!("permission.agent_wants_to", action = kind))
            .unwrap_or_else(|| tr!("permission.agent_asks_for_permission"))
    });
    pending_permissions
        .lock()
        .insert(request_id.clone(), responder);
    if events
        .send(DriverEvent::Permission {
            request_id: request_id.clone(),
            title,
            detail,
            options,
        })
        .is_err()
        && let Some(responder) = pending_permissions.lock().remove(&request_id)
    {
        let _ = responder.respond(RequestPermissionResponse::new(
            RequestPermissionOutcome::Cancelled,
        ));
    }
    Ok(())
}

pub(crate) fn handle_session_update(
    provider: ProviderKind,
    notification: SessionNotification,
    events: &impl DriverEventSink,
    state: &mut AcpStreamState,
) -> agent_client_protocol::Result<()> {
    let update = serde_json::to_value(notification.update)?;
    let kind = update.get("sessionUpdate").and_then(Value::as_str);
    if provider == ProviderKind::Agy {
        // Every update, whatever its kind, is evidence that the turn is alive:
        // the watchdog reads this stamp to tell a stalled turn from a live one.
        state.agy.note_activity();
    }
    if provider == ProviderKind::Fx
        && !state.produced_content
        && kind == Some("agent_message_chunk")
        && update
            .pointer("/content/text")
            .and_then(Value::as_str)
            .is_some_and(fx_context_notice)
    {
        return Ok(());
    }
    if matches!(
        kind,
        Some(
            "agent_message_chunk"
                | "agent_thought_chunk"
                | "tool_call"
                | "tool_call_update"
                | "plan"
        )
    ) {
        state.produced_content = true;
    }
    match kind {
        Some("agent_message_chunk") => {
            if let Some(text) = update
                .pointer("/content/text")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                if provider == ProviderKind::Agy {
                    state.agy.observe_text_chunk(text);
                }
                let _ = events.send(DriverEvent::TextDelta(text.to_owned()));
            }
        }
        Some("agent_thought_chunk") => {
            if let Some(text) = update
                .pointer("/content/text")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                let _ = events.send(DriverEvent::ReasoningDelta(text.to_owned()));
            }
        }
        Some("tool_call" | "tool_call_update") => {
            if provider == ProviderKind::Agy {
                super::acp_agy::extract_agy_tool_plan(&update, &mut state.agy);
            }
            tool_activity(&update, events, state);
        }
        Some("plan") => {
            let _ = events.send(DriverEvent::Activity {
                id: Some("acp-plan".into()),
                kind: ActivityKind::Plan,
                title: tr!("activity.plan_updated"),
                detail: None,
                complete: false,
            });
        }
        Some("available_commands_update") => {
            let commands = update
                .get("availableCommands")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|command| {
                            let name = command.get("name").and_then(Value::as_str)?;
                            Some(crate::model::ReportedCommand {
                                name: name.to_owned(),
                                description: command
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if !commands.is_empty() {
                let _ = events.send(DriverEvent::AvailableCommands(commands));
            }
        }
        Some("session_info_update") => {
            if update.get("title").is_some() {
                let title = update
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let _ = events.send(DriverEvent::AutoTitleUpdated(title));
            }
        }
        Some("usage_update") => {
            let used = update
                .get("used")
                .and_then(Value::as_u64)
                .filter(|used| *used > 0);
            let window = ["max", "limit", "size", "contextWindow", "context_window"]
                .into_iter()
                .find_map(|key| update.get(key).and_then(Value::as_u64))
                .filter(|window| *window > 0);
            if used.is_some() || window.is_some() {
                let _ = events.send(DriverEvent::UsageUpdated {
                    context_tokens: used,
                    context_window: window,
                });
            }
        }
        // `user_message_chunk` is Padu's own prompt echoed back. Other typed
        // updates currently have no transcript representation.
        _ => {}
    }
    Ok(())
}

fn fx_context_notice(text: &str) -> bool {
    text.starts_with("[context] ") || text.starts_with("skill discovery warning: ")
}

#[derive(Default)]
pub(crate) struct AcpStreamState {
    tools: HashMap<String, (ActivityKind, String)>,
    /// Whether the running turn has produced anything visible. A turn that
    /// ends having produced nothing is the shape a swallowed provider error
    /// takes, which is what makes a native failure worth looking up.
    produced_content: bool,
    pub(crate) agy: super::acp_agy::AgyPlanState,
}

impl AcpStreamState {
    /// Whether the running turn already looks finished: something streamed, and
    /// no announced tool call is still open. Antigravity closes a tool call with
    /// a terminal `tool_call_update`, so an empty table means every tool this
    /// turn started has reported its outcome. The Agy turn watchdog settles a
    /// turn that is shaped this way and has then gone quiet.
    pub(crate) fn agy_turn_looks_settled(&self) -> bool {
        self.produced_content && self.tools.is_empty()
    }
}

/// Pull the agent's explanation out of a permission request's tool call.
fn permission_reason(params: &Value) -> Option<String> {
    let content = params
        .pointer("/toolCall/content")
        .and_then(Value::as_array)?;
    let reason = content
        .iter()
        .filter_map(|entry| {
            entry
                .pointer("/content/text")
                .or_else(|| entry.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!reason.is_empty()).then(|| truncate(&reason, 400))
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars()
        .take(max_chars)
        .chain(std::iter::once('…'))
        .collect()
}

fn tool_activity(update: &Value, events: &impl DriverEventSink, state: &mut AcpStreamState) {
    let id = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Antigravity frames an interactive question as a dummy tool call that must
    // never reach the transcript. It is still tracked as open below, because the
    // agent waits on the user for as long as that frame is unanswered.
    let is_interaction = id
        .as_deref()
        .is_some_and(|id| id.starts_with("interaction_"));
    let status = update
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("pending");
    let complete = matches!(status, "completed" | "failed");
    let failed = status == "failed";

    let wire_kind = update.get("kind").and_then(Value::as_str);
    let wire_title = update.get("title").and_then(Value::as_str);
    let clean_wire_title =
        wire_title.map(|title| title.strip_prefix("Running ").unwrap_or(title).trim());
    let stored = id.as_ref().and_then(|id| {
        if complete {
            state.tools.remove(id)
        } else {
            state.tools.get(id).cloned()
        }
    });
    let mut kind = wire_kind
        .map(classify)
        .or_else(|| stored.as_ref().map(|(kind, _)| *kind))
        .unwrap_or(ActivityKind::Tool);
    if matches!(
        kind,
        ActivityKind::Search | ActivityKind::Tool | ActivityKind::FileRead
    ) && let Some(wire_title) = clean_wire_title
    {
        let named_kind = ActivityKind::from_tool_name(wire_title);
        if named_kind != ActivityKind::Tool {
            kind = named_kind;
        }
    }
    let arguments = update.get("rawInput").filter(|value| !value.is_null());
    let title = activity::input_title(arguments)
        .or_else(|| {
            clean_wire_title
                .filter(|title| !title.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| stored.map(|(_, title)| title))
        .unwrap_or_else(|| "Tool".to_owned());
    if !complete && let Some(id) = id.as_ref() {
        state.tools.insert(id.clone(), (kind, title.clone()));
    }
    if is_interaction {
        return;
    }

    let output = update
        .get("content")
        .filter(|value| !value.is_null())
        .or_else(|| update.get("rawOutput").filter(|value| !value.is_null()));
    let item =
        activity::tool_activity(id, kind, title, arguments, output, output, failed, complete);
    let _ = events.send(DriverEvent::RichActivity(item));
}

fn classify(kind: &str) -> ActivityKind {
    match kind {
        "execute" => ActivityKind::Command,
        "edit" | "delete" | "move" => ActivityKind::FileChange,
        "read" => ActivityKind::FileRead,
        "search" | "fetch" => ActivityKind::Search,
        "think" => ActivityKind::Reasoning,
        _ => ActivityKind::Tool,
    }
}

impl DriverControl for AcpDriver {
    fn prompt(&self, prompt: String) {
        let _ = self.commands.try_send(CommandMessage::Prompt(prompt));
    }

    fn supports_steer(&self) -> bool {
        self.supports_steer
    }

    fn steer(&self, prompt: String) {
        let _ = self.commands.try_send(CommandMessage::Steer(prompt));
    }

    fn cancel(&self) {
        let _ = self.commands.try_send(CommandMessage::Cancel);
    }

    fn cancel_computer_use(&self) {
        if let Some(computer_use) = self.computer_use.as_ref() {
            computer_use.stop();
        }
    }

    fn respond(&self, request_id: String, option_id: String) {
        let _ = self.commands.try_send(CommandMessage::Respond {
            request_id,
            option_id,
        });
    }

    fn respond_user_input(&self, request_id: String, answers: Vec<UserInputAnswer>) {
        let _ = self.commands.try_send(CommandMessage::RespondUserInput {
            request_id,
            answers,
        });
    }

    fn apply_options(&self, options: SessionOptions) -> bool {
        if options.mode != self.mode || options.interaction_mode != self.interaction_mode {
            return false;
        }
        self.commands
            .try_send(CommandMessage::Options(options))
            .is_ok()
    }

    fn rollback(&self, _turns: usize) -> anyhow::Result<Option<ProviderResumeCursor>> {
        Err(anyhow!(
            "conversation rollback is not supported by this provider transport"
        ))
    }
}

impl Drop for AcpDriver {
    fn drop(&mut self) {
        self.cancel_computer_use();
        let _ = self.commands.try_send(CommandMessage::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::v1::{
        SessionConfigSelectOption, SessionMode, SessionModeState, ToolCallUpdate,
        ToolCallUpdateFields,
    };

    fn select_config_option(
        id: &str,
        category: SessionConfigOptionCategory,
        current: &str,
        values: &[&str],
    ) -> SessionConfigOption {
        SessionConfigOption::select(
            id.to_owned(),
            id.to_owned(),
            current.to_owned(),
            values
                .iter()
                .map(|value| SessionConfigSelectOption::new((*value).to_owned(), *value))
                .collect::<Vec<_>>(),
        )
        .category(category)
    }

    #[test]
    fn launch_for_qoder_starts_its_documented_acp_server() {
        let launch =
            launch_for(ProviderKind::Qoder, None, None).expect("Qoder launch should succeed");
        assert_eq!(launch.args, vec!["--acp"]);
        assert!(launch.env.is_empty());
    }

    #[test]
    fn fork_context_envelope_is_provider_specific() {
        let agy = prompt_with_fork_context(ProviderKind::Agy, "[]", "go");
        assert!(agy.starts_with("PADU_AGY_BRANCH_CONTEXT_V1 "));
        assert!(agy.contains("PADU_AGY_CURRENT_PROMPT_V1 "));

        let cursor = prompt_with_fork_context(ProviderKind::Cursor, "[]", "go");
        assert!(cursor.starts_with("PADU_CURSOR_BRANCH_CONTEXT_V1 "));
        assert!(!cursor.contains("PADU_AGY"));
    }

    #[test]
    fn launch_for_agy_sets_appropriate_arguments() {
        let launch = launch_for(ProviderKind::Agy, None, None).expect("agy launch should succeed");
        #[cfg(target_os = "linux")]
        assert_eq!(launch.args, vec!["--uid="]);
        #[cfg(not(target_os = "linux"))]
        assert!(launch.args.is_empty());
        #[cfg(windows)]
        {
            let allowed_keys = [
                "ANTIGRAVITY_HARNESS_PATH",
                "RULES_PYTHON_EXTRACT_ROOT",
                "TEMP",
                "TMP",
            ];
            for (key, val) in &launch.env {
                assert!(
                    allowed_keys.contains(&key.as_str()),
                    "unexpected env key {key}"
                );
                assert!(!val.is_empty());
            }
            assert!(
                launch
                    .env
                    .iter()
                    .any(|(key, _)| key == "RULES_PYTHON_EXTRACT_ROOT")
            );
        }
        #[cfg(not(windows))]
        {
            assert!(
                !launch
                    .env
                    .iter()
                    .any(|(key, _)| key == "RULES_PYTHON_EXTRACT_ROOT")
            );
            assert!(!launch.env.iter().any(|(key, _)| key == "TEMP"));
            assert!(!launch.env.iter().any(|(key, _)| key == "TMPDIR"));
        }
    }

    #[test]
    fn cursor_question_response_uses_native_scalar_and_array_answers() {
        let params = json!({
            "toolCallId": "ask-1",
            "questions": [
                {
                    "id": "scope",
                    "prompt": "Which scope?",
                    "options": [{"id": "workspace", "label": "Workspace"}]
                },
                {
                    "id": "checks",
                    "prompt": "Which checks?",
                    "options": [
                        {"id": "tests", "label": "Tests"},
                        {"id": "lint", "label": "Lint"}
                    ],
                    "allowMultiple": true
                }
            ]
        });

        let questions = cursor_user_input_questions(&params);
        assert_eq!(questions.len(), 2);
        assert!(!questions[0].multi_select);
        assert!(questions[1].multi_select);

        let response = cursor_user_input_response(
            &params,
            &[
                UserInputAnswer {
                    question_id: "scope".into(),
                    answers: vec!["Workspace".into()],
                },
                UserInputAnswer {
                    question_id: "checks".into(),
                    answers: vec!["Tests".into(), "Lint".into()],
                },
            ],
        );
        assert_eq!(
            response.pointer("/answers/scope"),
            Some(&json!("Workspace"))
        );
        assert_eq!(
            response.pointer("/answers/checks"),
            Some(&json!(["Tests", "Lint"]))
        );
    }

    #[test]
    fn grok_question_response_keeps_native_labels_and_annotates_custom_text() {
        let params = json!({
            "sessionId": "session-1",
            "toolCallId": "tool-1",
            "mode": "default",
            "questions": [
                {
                    "id": "environment",
                    "question": "Where should this deploy?",
                    "options": [{"label": "Preview", "preview": "Deploy to preview"}],
                    "multiSelect": false
                },
                {
                    "id": "notes",
                    "question": "Anything else?",
                    "options": [{"label": "No"}],
                    "multiSelect": false
                }
            ]
        });
        let response = xai_user_input_response(
            &params,
            &[
                UserInputAnswer {
                    question_id: "environment".into(),
                    answers: vec!["Preview".into()],
                },
                UserInputAnswer {
                    question_id: "notes".into(),
                    answers: vec!["Use the EU region".into()],
                },
            ],
        );

        assert_eq!(response["outcome"], "accepted");
        assert_eq!(
            response.pointer("/answers/Where should this deploy?/0"),
            Some(&json!("Preview"))
        );
        assert_eq!(
            response.pointer("/answers/Anything else?/0"),
            Some(&json!("Other"))
        );
        assert_eq!(
            response.pointer("/annotations/Where should this deploy?/preview"),
            Some(&json!("Deploy to preview"))
        );
        assert_eq!(
            response.pointer("/annotations/Anything else?/notes"),
            Some(&json!("Use the EU region"))
        );
    }

    #[test]
    fn plan_mode_selects_the_advertised_plan_mode() {
        let modes = SessionModeState::new(
            "agent",
            vec![
                SessionMode::new("agent", "Agent"),
                SessionMode::new("plan", "Plan"),
            ],
        );
        assert_eq!(
            desired_mode(
                ProviderKind::Cursor,
                Some(&modes),
                RuntimeMode::FullAccess,
                InteractionMode::Plan
            )
            .map(|mode| mode.to_string()),
            Some("plan".to_owned())
        );
        assert!(
            desired_mode(
                ProviderKind::Cursor,
                Some(&modes),
                RuntimeMode::FullAccess,
                InteractionMode::Build
            )
            .is_none()
        );
    }

    #[test]
    fn fx_access_mode_selects_ask_or_code() {
        let modes = SessionModeState::new(
            "code",
            vec![
                SessionMode::new("ask", "Ask before sensitive actions"),
                SessionMode::new("code", "Review sensitive actions automatically"),
            ],
        );
        assert_eq!(
            desired_mode(
                ProviderKind::Fx,
                Some(&modes),
                RuntimeMode::Ask,
                InteractionMode::Build
            )
            .map(|mode| mode.to_string()),
            Some("ask".to_owned())
        );
        assert!(
            desired_mode(
                ProviderKind::Fx,
                Some(&modes),
                RuntimeMode::FullAccess,
                InteractionMode::Build
            )
            .is_none()
        );
    }

    #[test]
    fn qoder_access_modes_select_its_advertised_permission_profiles() {
        let modes = SessionModeState::new(
            "default",
            vec![
                SessionMode::new("default", "Default"),
                SessionMode::new("acceptEdits", "Accept Edits"),
                SessionMode::new("auto", "Auto"),
                SessionMode::new("yolo", "Bypass Permissions"),
            ],
        );
        for (runtime_mode, expected) in [
            (RuntimeMode::Ask, None),
            (RuntimeMode::AutoAcceptEdits, Some("acceptEdits")),
            (RuntimeMode::Auto, Some("auto")),
            (RuntimeMode::FullAccess, Some("yolo")),
        ] {
            assert_eq!(
                desired_mode(
                    ProviderKind::Qoder,
                    Some(&modes),
                    runtime_mode,
                    InteractionMode::Build,
                )
                .map(|mode| mode.to_string()),
                expected.map(str::to_owned)
            );
        }
    }

    #[test]
    fn agy_access_modes_select_its_advertised_permission_profiles() {
        let modes = SessionModeState::new(
            "default",
            vec![
                SessionMode::new("default", "Default"),
                SessionMode::new("auto_edit", "Auto Edit"),
                SessionMode::new("yolo", "YOLO"),
            ],
        );
        for (runtime_mode, interaction_mode, expected) in [
            (RuntimeMode::Ask, InteractionMode::Build, None),
            (
                RuntimeMode::Ask,
                InteractionMode::Plan,
                None, // current is already "default"
            ),
            (
                RuntimeMode::AutoAcceptEdits,
                InteractionMode::Build,
                Some("auto_edit"),
            ),
            (RuntimeMode::Auto, InteractionMode::Build, Some("yolo")),
            (
                RuntimeMode::FullAccess,
                InteractionMode::Build,
                Some("yolo"),
            ),
            (
                RuntimeMode::Plan,
                InteractionMode::Build,
                None, // current is already "default"
            ),
        ] {
            assert_eq!(
                desired_mode(
                    ProviderKind::Agy,
                    Some(&modes),
                    runtime_mode,
                    interaction_mode,
                )
                .map(|mode| mode.to_string()),
                expected.map(str::to_owned)
            );
        }

        let modes_yolo = SessionModeState::new(
            "yolo",
            vec![
                SessionMode::new("default", "Default"),
                SessionMode::new("auto_edit", "Auto Edit"),
                SessionMode::new("yolo", "YOLO"),
            ],
        );
        assert_eq!(
            desired_mode(
                ProviderKind::Agy,
                Some(&modes_yolo),
                RuntimeMode::Ask,
                InteractionMode::Plan,
            )
            .map(|mode| mode.to_string()),
            Some("default".to_owned())
        );
    }

    #[test]
    fn agy_tool_activity_ignores_interaction_and_cleans_running_prefix() {
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AcpStreamState::default();

        let updates = [
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "interaction_xyz789",
                "title": "Which fruit?",
                "status": "pending"
            }),
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_dir_1",
                "title": "Running list_directory",
                "kind": "read",
                "status": "pending",
                "rawInput": { "directory_path": "crates/padu-protocol" }
            }),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call_dir_1",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "{\"result\": [\"src/lib.rs\"]}" } }]
            }),
        ];

        for update in updates {
            let update = serde_json::from_value(update).unwrap();
            handle_session_update(
                ProviderKind::Agy,
                SessionNotification::new("s", update),
                &events,
                &mut state,
            )
            .unwrap();
        }

        let seen = event_rx.try_iter().collect::<Vec<_>>();
        assert_eq!(seen.len(), 2);
        assert!(matches!(&seen[0], DriverEvent::RichActivity(item)
            if item.kind == ActivityKind::FileList
                && item.title == "list_directory"
                && !item.complete
                && item.display_target.as_deref() == Some("crates/padu-protocol")));
        assert!(matches!(&seen[1], DriverEvent::RichActivity(item)
            if item.kind == ActivityKind::FileList && item.complete));
    }

    #[test]
    fn fx_launches_its_documented_acp_subcommand() {
        let launch = launch_for(ProviderKind::Fx, None, None).unwrap();
        assert_eq!(launch.args, ["acp"]);
        assert!(launch.env.is_empty());
    }

    #[test]
    fn fx_model_option_ignores_provider_selector_in_same_category() {
        let provider = select_config_option(
            "provider",
            SessionConfigOptionCategory::Model,
            "gateway",
            &["gateway", "codex", "grok"],
        );
        let model = select_config_option(
            "model",
            SessionConfigOptionCategory::Model,
            "openai/gpt-5.6-sol",
            &["openai/gpt-5.6-sol", "anthropic/claude-sonnet-5"],
        );

        assert_eq!(
            fx_model_option(&[provider, model]).map(|option| option.id.to_string()),
            Some("model".to_owned())
        );
    }

    #[test]
    fn fx_gateway_model_selects_the_gateway_route_first() {
        let provider = select_config_option(
            "provider",
            SessionConfigOptionCategory::Model,
            "codex",
            &["gateway", "codex", "grok"],
        );
        let model = select_config_option(
            "model",
            SessionConfigOptionCategory::Model,
            "gpt-5.6-luna",
            &["gpt-5.6-sol", "gpt-5.6-luna"],
        );
        let options = [provider, model];

        let (option, value) =
            fx_model_provider_switch(&options, "openai/gpt-5.6-luna-fast").unwrap();
        assert_eq!(option.id.to_string(), "provider");
        assert_eq!(value, "gateway");
    }

    #[test]
    fn cursor_model_aliases_resolve_to_advertised_parameterized_picker_values() {
        let option = select_config_option(
            "model",
            SessionConfigOptionCategory::Model,
            "default",
            &["default", "grok-4.6", "composer-2.5", "claude-sonnet-4-6"],
        );

        assert_eq!(
            cursor_model_selection(&option, "auto"),
            Some(CursorModelSelection {
                value: "default".into(),
                suffix: String::new(),
            })
        );
        assert_eq!(
            cursor_model_selection(&option, "composer-2.5"),
            Some(CursorModelSelection {
                value: "composer-2.5".into(),
                suffix: String::new(),
            })
        );
        assert_eq!(
            cursor_model_selection(&option, "cursor-grok-4.6-xhigh-fast"),
            Some(CursorModelSelection {
                value: "grok-4.6".into(),
                suffix: "xhigh-fast".into(),
            })
        );
        assert_eq!(
            cursor_model_selection(&option, "claude-4.6-sonnet-medium-thinking"),
            Some(CursorModelSelection {
                value: "claude-sonnet-4-6".into(),
                suffix: "medium-thinking".into(),
            })
        );
    }

    #[test]
    fn cursor_model_suffix_selects_dynamic_effort_thinking_and_fast_options() {
        let selection = CursorModelSelection {
            value: "claude-opus-5".into(),
            suffix: "thinking-extra-high-fast".into(),
        };
        let effort = select_config_option(
            "effort",
            SessionConfigOptionCategory::ThoughtLevel,
            "high",
            &["low", "medium", "high", "xhigh"],
        );
        let thinking = select_config_option(
            "thinking",
            SessionConfigOptionCategory::ModelConfig,
            "false",
            &["false", "true"],
        );
        let fast = select_config_option(
            "fast",
            SessionConfigOptionCategory::ModelConfig,
            "false",
            &["false", "true"],
        );

        assert_eq!(
            cursor_desired_select_value(&effort, &selection, None).as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            cursor_desired_select_value(&thinking, &selection, None).as_deref(),
            Some("true")
        );
        assert_eq!(
            cursor_desired_select_value(&fast, &selection, None).as_deref(),
            Some("true")
        );
        assert_eq!(
            cursor_desired_select_value(&effort, &selection, Some("low")).as_deref(),
            Some("low")
        );
    }

    #[test]
    fn a_steer_only_settles_when_the_last_sdk_request_finishes() {
        let requests = Mutex::new(PendingPrompts::default());
        requests
            .lock()
            .insert(RequestId::Str("first".into()), None, "session".into());
        requests
            .lock()
            .insert(RequestId::Str("steer".into()), None, "session".into());
        assert!(!settle_prompt_request(
            &requests,
            &RequestId::Str("first".into())
        ));
        assert!(settle_prompt_request(
            &requests,
            &RequestId::Str("steer".into())
        ));
        assert!(!settle_prompt_request(
            &requests,
            &RequestId::Str("steer".into())
        ));
    }

    #[test]
    fn xai_prompt_complete_settles_a_missing_standard_response_once() {
        let requests = Mutex::new(PendingPrompts::default());
        let request_id = RequestId::Str("sdk-request".into());
        requests.lock().insert(
            request_id.clone(),
            Some("padu-prompt".into()),
            "grok-session".into(),
        );
        let (events, event_rx) = crate::driver::test_event_channel();

        assert_eq!(
            finish_xai_prompt_complete(
                &json!({
                    "sessionId": "grok-session",
                    "promptId": "padu-prompt",
                    "stopReason": "end_turn"
                }),
                &requests,
                &events,
            ),
            Some("grok-session".into())
        );
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            DriverEvent::TurnFinished {
                success: true,
                summary: None
            }
        ));
        assert!(!settle_prompt_request(&requests, &request_id));
        assert!(event_rx.try_recv().is_err());
    }

    /// Antigravity can stream a whole answer and then never send the
    /// `session/prompt` response that ends the turn. The watchdog settles the
    /// turn from the stream alone so the session cannot spin forever.
    #[test]
    fn the_turn_watchdog_settles_a_quiet_finished_agy_turn() {
        let (events, event_rx) = crate::driver::test_event_channel();
        let state = Arc::new(Mutex::new(AcpStreamState::default()));
        let requests = Arc::new(Mutex::new(PendingPrompts::default()));
        let request_id = RequestId::Str("agy-request".into());
        requests
            .lock()
            .insert(request_id.clone(), None, "agy-session".into());

        // The shape of a finished turn: something streamed, nothing left open.
        handle_session_update(
            ProviderKind::Agy,
            agy_message_update("all done"),
            &events,
            &mut state.lock(),
        )
        .unwrap();

        let pending = requests.clone();
        let settling = requests.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_signal = cancelled.clone();
        crate::driver::acp_agy::watch_agy_turn(
            Duration::ZERO,
            state,
            request_id.clone(),
            Arc::new(AtomicBool::new(true)),
            move |id| pending.lock().is_pending(id),
            move |id| settle_prompt_request(&settling, id),
            move || cancel_signal.store(true, Ordering::Release),
            events,
        );

        assert_eq!(
            wait_for_turn_finished(&event_rx, Duration::from_secs(10)),
            Some(true)
        );
        assert!(!requests.lock().is_pending(&request_id));
        // The provider is told to abandon the turn it still believes is open, so
        // the session can take another prompt.
        assert!(cancelled.load(Ordering::Acquire));
    }

    /// Silence alone must not end a turn: an announced tool call keeps the turn
    /// open until the provider reports its outcome, exactly as it does on the
    /// wire.
    #[test]
    fn an_open_agy_tool_call_holds_the_turn_watchdog_off() {
        let (events, event_rx) = crate::driver::test_event_channel();
        let state = Arc::new(Mutex::new(AcpStreamState::default()));
        let requests = Arc::new(Mutex::new(PendingPrompts::default()));
        let request_id = RequestId::Str("agy-request".into());
        requests
            .lock()
            .insert(request_id.clone(), None, "agy-session".into());

        handle_session_update(
            ProviderKind::Agy,
            SessionNotification::new(
                "s",
                serde_json::from_value(json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_1",
                    "title": "run_command",
                    "kind": "execute",
                    "status": "pending",
                    "rawInput": {}
                }))
                .unwrap(),
            ),
            &events,
            &mut state.lock(),
        )
        .unwrap();

        let pending = requests.clone();
        let settling = requests.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_signal = cancelled.clone();
        crate::driver::acp_agy::watch_agy_turn(
            Duration::ZERO,
            state.clone(),
            request_id.clone(),
            Arc::new(AtomicBool::new(true)),
            move |id| pending.lock().is_pending(id),
            move |id| settle_prompt_request(&settling, id),
            move || cancel_signal.store(true, Ordering::Release),
            events.clone(),
        );

        // Several watchdog samples pass without the turn being settled.
        std::thread::sleep(Duration::from_millis(1_500));
        assert!(requests.lock().is_pending(&request_id));
        assert!(!cancelled.load(Ordering::Acquire));
        assert!(
            event_rx
                .try_iter()
                .all(|event| !matches!(event, DriverEvent::TurnFinished { .. }))
        );

        // The tool reports its outcome, and the now-quiet turn settles.
        handle_session_update(
            ProviderKind::Agy,
            SessionNotification::new(
                "s",
                serde_json::from_value(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_1",
                    "status": "completed"
                }))
                .unwrap(),
            ),
            &events,
            &mut state.lock(),
        )
        .unwrap();

        assert_eq!(
            wait_for_turn_finished(&event_rx, Duration::from_secs(10)),
            Some(true)
        );
        assert!(cancelled.load(Ordering::Acquire));
    }

    /// A turn that is still producing output is never settled, however long the
    /// watchdog has been sampling.
    #[test]
    fn a_still_producing_agy_turn_is_not_settled() {
        let (events, event_rx) = crate::driver::test_event_channel();
        let state = Arc::new(Mutex::new(AcpStreamState::default()));
        let requests = Arc::new(Mutex::new(PendingPrompts::default()));
        let request_id = RequestId::Str("agy-request".into());
        requests
            .lock()
            .insert(request_id.clone(), None, "agy-session".into());

        handle_session_update(
            ProviderKind::Agy,
            agy_message_update("working"),
            &events,
            &mut state.lock(),
        )
        .unwrap();

        let pending = requests.clone();
        let settling = requests.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_signal = cancelled.clone();
        crate::driver::acp_agy::watch_agy_turn(
            Duration::from_secs(30),
            state,
            request_id.clone(),
            Arc::new(AtomicBool::new(true)),
            move |id| pending.lock().is_pending(id),
            move |id| settle_prompt_request(&settling, id),
            move || cancel_signal.store(true, Ordering::Release),
            events,
        );

        std::thread::sleep(Duration::from_millis(1_500));
        assert!(requests.lock().is_pending(&request_id));
        assert!(!cancelled.load(Ordering::Acquire));
        assert!(
            event_rx
                .try_iter()
                .all(|event| !matches!(event, DriverEvent::TurnFinished { .. }))
        );
    }

    /// A question the agent is waiting on is not the silence of a finished
    /// turn: the frame stays open until the user answers it.
    #[test]
    fn an_unanswered_agy_question_keeps_the_turn_open() {
        let (events, event_rx) = crate::driver::test_event_channel();
        let mut state = AcpStreamState::default();

        feed_agy_update(
            &mut state,
            &events,
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "interaction_abc123",
                "title": "Which database?",
                "status": "pending"
            }),
        );
        assert!(!state.agy_turn_looks_settled());

        feed_agy_update(
            &mut state,
            &events,
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "interaction_abc123",
                "status": "completed"
            }),
        );
        assert!(state.agy_turn_looks_settled());

        // Neither update belongs in the transcript.
        assert!(
            event_rx
                .try_iter()
                .all(|event| !matches!(event, DriverEvent::RichActivity(_)))
        );
    }

    fn feed_agy_update(state: &mut AcpStreamState, events: &DriverEventSender, update: Value) {
        handle_session_update(
            ProviderKind::Agy,
            SessionNotification::new("s", serde_json::from_value(update).unwrap()),
            events,
            state,
        )
        .unwrap();
    }

    fn agy_message_update(text: &str) -> SessionNotification {
        SessionNotification::new(
            "s",
            serde_json::from_value(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}
            }))
            .unwrap(),
        )
    }

    /// Waits up to `deadline` for the turn to settle, ignoring everything else
    /// the stream emitted.
    fn wait_for_turn_finished(
        event_rx: &crossbeam_channel::Receiver<DriverEvent>,
        deadline: Duration,
    ) -> Option<bool> {
        let until = std::time::Instant::now() + deadline;
        loop {
            let remaining = until.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let Ok(event) = event_rx.recv_timeout(remaining.min(Duration::from_millis(50))) else {
                continue;
            };
            if let DriverEvent::TurnFinished { success, .. } = event {
                return Some(success);
            }
        }
    }

    /// Kimi ends a failed turn with `end_turn` and no content at all, so the
    /// provider's own record is the only thing that can name the cause.
    #[test]
    fn a_recovered_provider_failure_overrides_a_clean_stop_reason() {
        let (events, event_rx) = crossbeam_channel::unbounded();

        assert!(!finish_prompt(
            Ok(PromptResponse::new(StopReason::EndTurn)),
            Some("402 membership inactive".to_owned()),
            &events
        ));

        assert!(matches!(
            event_rx.try_recv().unwrap(),
            DriverEvent::Error(message) if message == "402 membership inactive"
        ));
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            DriverEvent::TurnFinished {
                success: false,
                summary: None
            }
        ));
    }

    #[test]
    fn typed_prompt_response_settles_the_turn() {
        let (events, event_rx) = crossbeam_channel::unbounded();
        assert!(finish_prompt(
            Ok(PromptResponse::new(StopReason::EndTurn)),
            None,
            &events
        ));
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            DriverEvent::TurnFinished {
                success: true,
                summary: None
            }
        ));
    }

    #[test]
    fn typed_updates_preserve_text_reasoning_and_correlated_tools() {
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AcpStreamState::default();
        let updates = [
            json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}),
            json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"read","kind":"read","status":"pending","rawInput":{}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"completed","title":"fixture.txt","content":[{"type":"content","content":{"type":"text","text":"padu probe fixture"}}]}),
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"OK"}}),
            json!({"sessionUpdate":"usage_update","used":9677,"size":500000}),
        ];
        for update in updates {
            let update = serde_json::from_value(update).unwrap();
            handle_session_update(
                ProviderKind::Cursor,
                SessionNotification::new("s", update),
                &events,
                &mut state,
            )
            .unwrap();
        }

        let seen = event_rx.try_iter().collect::<Vec<_>>();
        assert!(matches!(&seen[0], DriverEvent::ReasoningDelta(text) if text == "thinking"));
        assert!(matches!(&seen[1], DriverEvent::RichActivity(item)
                if item.kind == ActivityKind::FileRead && !item.complete));
        assert!(matches!(&seen[2], DriverEvent::RichActivity(item)
                if item.complete
                    && item.title == "fixture.txt"
                    && item.output.as_deref().is_some_and(|output| output.contains("padu probe fixture"))));
        assert!(matches!(&seen[3], DriverEvent::TextDelta(text) if text == "OK"));
        assert!(matches!(
            &seen[4],
            DriverEvent::UsageUpdated {
                context_tokens: Some(9677),
                context_window: Some(500000),
            }
        ));
    }

    #[test]
    fn fx_context_notices_do_not_become_assistant_text() {
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AcpStreamState::default();
        for text in [
            "[context] skill catalog omitted 19 entries",
            "skill discovery warning: candidate was skipped",
            "Hi! How can I help?",
            "[context] is ordinary text after the answer starts",
        ] {
            let update = serde_json::from_value(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}
            }))
            .unwrap();
            handle_session_update(
                ProviderKind::Fx,
                SessionNotification::new("s", update),
                &events,
                &mut state,
            )
            .unwrap();
        }

        let seen = event_rx.try_iter().collect::<Vec<_>>();
        assert_eq!(seen.len(), 2);
        assert!(matches!(&seen[0], DriverEvent::TextDelta(text) if text == "Hi! How can I help?"));
        assert!(matches!(&seen[1], DriverEvent::TextDelta(text) if text.starts_with("[context]")));
        assert!(state.produced_content);
    }

    #[test]
    fn grok_launch_passes_reasoning_effort_before_stdio() {
        let launch = launch_for(ProviderKind::Grok, Some("xhigh"), None).unwrap();
        assert_eq!(
            launch.args,
            ["agent", "--reasoning-effort", "xhigh", "stdio"]
        );
        let bare = launch_for(ProviderKind::Grok, None, None).unwrap();
        assert_eq!(bare.args, ["agent", "stdio"]);
    }

    #[test]
    fn grok_set_model_includes_reasoning_effort_meta() {
        let params = set_model_params(
            &SessionId::new("sess"),
            "grok-4.6",
            Some("xhigh"),
            ProviderKind::Grok,
        );
        assert_eq!(params["modelId"], "grok-4.6");
        assert_eq!(params["_meta"]["reasoningEffort"], "xhigh");
    }

    #[test]
    fn permission_reason_preserves_the_agents_explanation() {
        let tool_call = ToolCallUpdate::new(
            "tool-1",
            serde_json::from_value::<ToolCallUpdateFields>(json!({
                "title": "rm -rf build",
                "kind": "execute",
                "content": [
                    {"type":"content","content":{"type":"text","text":"Not in allowlist: rm"}}
                ]
            }))
            .unwrap(),
        );
        let request = RequestPermissionRequest::new("s", tool_call, Vec::new());
        let params = serde_json::to_value(request).unwrap();
        assert_eq!(
            permission_reason(&params).as_deref(),
            Some("Not in allowlist: rm")
        );
    }

    /// Drives a real agent through the SDK-backed driver. Ignored by default:
    /// it needs the CLI installed, credentials, and the network.
    #[test]
    #[ignore = "requires an installed, authenticated grok"]
    fn grok_prompt_response_from_the_sdk_finishes_the_turn() {
        let binary = crate::command_env::find_executable("grok").expect("grok is not installed");
        let (events, event_rx) = crate::driver::test_event_channel();
        let driver = AcpDriver::start(
            ProviderKind::Grok,
            DriverStartOptions {
                binary,
                cwd: std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
                mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Build,
                model: Some("grok-4.5".into()),
                reasoning_effort: None,
                service_tier: None,
                context_window: None,
                agent_preset: None,
                computer_use_enabled: false,
                provider_cursor: None,
            },
            events,
        )
        .expect("the ACP session should open");

        loop {
            let event = event_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("the agent should report its session");
            match event {
                DriverEvent::Connected {
                    provider_cursor: Some(ProviderResumeCursor::Grok { .. }),
                } => break,
                DriverEvent::Error(error) => panic!("the agent reported: {error}"),
                _ => {}
            }
        }
        driver.prompt("hi".into());
        let mut finished = None;
        while let Ok(event) = event_rx.recv_timeout(Duration::from_secs(120)) {
            match event {
                DriverEvent::TurnFinished { success, .. } => {
                    finished = Some(success);
                    break;
                }
                DriverEvent::Error(error) => panic!("the agent reported: {error}"),
                _ => {}
            }
        }
        assert_eq!(finished, Some(true));
    }

    /// Covers Cursor's provider-private parameterized picker with a model id
    /// whose CLI alias carries both effort and fast-mode values.
    #[test]
    #[ignore = "requires an installed, authenticated cursor-agent"]
    fn cursor_parameterized_model_selection_finishes_a_real_turn() {
        let binary = crate::command_env::find_executable("cursor-agent")
            .expect("cursor-agent is not installed");
        let (events, event_rx) = crate::driver::test_event_channel();
        let driver = AcpDriver::start(
            ProviderKind::Cursor,
            DriverStartOptions {
                binary,
                cwd: std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
                mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Build,
                model: Some("cursor-grok-4.6-xhigh".into()),
                reasoning_effort: None,
                service_tier: None,
                context_window: None,
                agent_preset: None,
                computer_use_enabled: false,
                provider_cursor: None,
            },
            events,
        )
        .expect("the ACP session should open");

        loop {
            let event = event_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("the agent should report its session");
            match event {
                DriverEvent::Connected {
                    provider_cursor: Some(ProviderResumeCursor::Cursor { .. }),
                } => break,
                DriverEvent::Error(error) => panic!("the agent reported: {error}"),
                _ => {}
            }
        }
        driver.prompt("Reply exactly OK.".into());

        let mut produced_text = false;
        let mut finished = None;
        while let Ok(event) = event_rx.recv_timeout(Duration::from_secs(120)) {
            match event {
                DriverEvent::TextDelta(text) => produced_text |= !text.is_empty(),
                DriverEvent::TurnFinished { success, .. } => {
                    finished = Some(success);
                    break;
                }
                DriverEvent::Error(error) => panic!("the agent reported: {error}"),
                _ => {}
            }
        }
        assert!(produced_text, "the Cursor turn produced no text");
        assert_eq!(finished, Some(true));
    }

    /// The invariant Kimi's silent failures break: a turn may finish
    /// successfully or report why it did not, but it must never claim success
    /// having produced nothing at all. Holds whether or not the account is
    /// currently able to serve the request.
    #[test]
    #[ignore = "requires an installed, authenticated kimi"]
    fn kimi_never_reports_an_empty_turn_as_a_success() {
        let binary = crate::command_env::find_executable("kimi").expect("kimi is not installed");
        let (events, event_rx) = crate::driver::test_event_channel();
        let driver = AcpDriver::start(
            ProviderKind::Kimi,
            DriverStartOptions {
                binary,
                cwd: std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
                mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Build,
                model: None,
                reasoning_effort: None,
                service_tier: None,
                context_window: None,
                agent_preset: None,
                computer_use_enabled: false,
                provider_cursor: None,
            },
            events,
        )
        .expect("the ACP session should open");

        loop {
            let event = event_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("the agent should report its session");
            match event {
                DriverEvent::Connected {
                    provider_cursor: Some(ProviderResumeCursor::Kimi { .. }),
                } => break,
                DriverEvent::Error(error) => panic!("the agent reported: {error}"),
                _ => {}
            }
        }
        driver.prompt("Say hi in three words.".into());

        let mut produced_content = false;
        let mut reported_error = None;
        let mut finished = None;
        while let Ok(event) = event_rx.recv_timeout(Duration::from_secs(120)) {
            match event {
                DriverEvent::TextDelta(_) | DriverEvent::ReasoningDelta(_) => {
                    produced_content = true;
                }
                DriverEvent::Error(error) => reported_error = Some(error),
                DriverEvent::TurnFinished { success, .. } => {
                    finished = Some(success);
                    break;
                }
                _ => {}
            }
        }

        match finished.expect("the turn should settle") {
            true => assert!(
                produced_content,
                "the turn was reported successful without producing anything"
            ),
            false => assert!(
                reported_error.is_some_and(|error| !error.trim().is_empty()),
                "the turn failed without naming a reason"
            ),
        }
    }

    #[test]
    fn auto_approve_narrows_only_for_antigravity() {
        // Antigravity: only the auto profiles blanket-approve, never plan.
        assert!(should_auto_approve(
            ProviderKind::Agy,
            RuntimeMode::Auto,
            InteractionMode::Build
        ));
        assert!(should_auto_approve(
            ProviderKind::Agy,
            RuntimeMode::FullAccess,
            InteractionMode::Build
        ));
        assert!(!should_auto_approve(
            ProviderKind::Agy,
            RuntimeMode::AutoAcceptEdits,
            InteractionMode::Build
        ));
        assert!(!should_auto_approve(
            ProviderKind::Agy,
            RuntimeMode::Auto,
            InteractionMode::Plan
        ));

        // Every other provider keeps the historic rule for its own modes.
        for provider in [ProviderKind::Cursor, ProviderKind::Grok, ProviderKind::Kimi] {
            for mode in [
                RuntimeMode::AutoAcceptEdits,
                RuntimeMode::Auto,
                RuntimeMode::FullAccess,
                RuntimeMode::Plan,
            ] {
                assert!(
                    should_auto_approve(provider, mode, InteractionMode::Build),
                    "{provider:?} should keep auto-approving in {mode:?}"
                );
            }
            assert!(!should_auto_approve(
                provider,
                RuntimeMode::Ask,
                InteractionMode::Build
            ));
        }
    }
}
