use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::fd::{AsRawFd as _, RawFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context as _, bail};
use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use subtle::ConstantTimeEq as _;
use tungstenite::handshake::server::{
    ErrorResponse, Request as HandshakeRequest, Response as HandshakeResponse,
};
use tungstenite::http::{StatusCode, header::ORIGIN};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket, accept_hdr_with_config};
use uuid::Uuid;

use crate::model::{AgentSession, Project, ProviderKind, SessionStatus};
use crate::protocol::{
    ClientMessage, Command, MAX_WIRE_MESSAGE_BYTES, PADU_CLIENT_HEADER, PADU_CLIENT_NATIVE,
    PROTOCOL_VERSION, ReplayCursor, Request, ResponseOutcome, ResponsePayload, RpcError,
    SequencedEvent, ServerMessage, WireDriverEvent,
};

#[cfg(not(unix))]
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(25);
#[cfg(not(unix))]
const SOCKET_POLL_INTERVAL: Duration = Duration::from_millis(25);
/// Upper bound between checks of the external `shutdown: AtomicBool` flag while
/// Unix `poll(2)` is idle. Live traffic and WebSocket shutdown commands wake
/// `poll(2)` immediately through their `WakePipe`s.
#[cfg(unix)]
const SHUTDOWN_POLL_MS: libc::c_int = 250;
const MAX_HANDSHAKE_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 64;
const MAX_REPLAY_EVENTS_PER_SESSION: usize = 4096;
const MAX_CACHED_RESPONSES: usize = 2048;

#[cfg(unix)]
struct WakePipe {
    read_fd: RawFd,
    write_fd: RawFd,
}

#[cfg(unix)]
impl WakePipe {
    fn new() -> io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let pipe = Self {
            read_fd: fds[0],
            write_fd: fds[1],
        };
        configure_nonblocking_cloexec(pipe.read_fd)?;
        configure_nonblocking_cloexec(pipe.write_fd)?;
        Ok(pipe)
    }

    fn wake(&self) {
        let byte = 1u8;
        let _ = unsafe { libc::write(self.write_fd, (&byte as *const u8).cast(), 1) };
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n = unsafe { libc::read(self.read_fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

#[cfg(unix)]
impl Drop for WakePipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

#[cfg(unix)]
fn configure_nonblocking_cloexec(fd: RawFd) -> io::Result<()> {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags < 0 || libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(unix)]
#[derive(Default)]
struct ShutdownWakes {
    pipes: Mutex<Vec<Weak<WakePipe>>>,
}

#[cfg(unix)]
impl ShutdownWakes {
    fn register(&self, pipe: &Arc<WakePipe>) {
        let mut pipes = self.pipes.lock();
        pipes.retain(|weak| weak.strong_count() > 0);
        pipes.push(Arc::downgrade(pipe));
    }

    fn wake_all(&self) {
        let mut pipes = self.pipes.lock();
        pipes.retain(|weak| {
            if let Some(pipe) = weak.upgrade() {
                pipe.wake();
                true
            } else {
                false
            }
        });
    }
}

#[derive(Clone)]
pub(crate) struct OutgoingSender {
    sender: Sender<ServerMessage>,
    #[cfg(unix)]
    wake: Option<Arc<WakePipe>>,
}

impl OutgoingSender {
    #[cfg(unix)]
    fn with_wake(sender: Sender<ServerMessage>, wake: Arc<WakePipe>) -> Self {
        Self {
            sender,
            wake: Some(wake),
        }
    }

    fn send(
        &self,
        message: ServerMessage,
    ) -> Result<(), crossbeam_channel::SendError<ServerMessage>> {
        self.sender.send(message)?;
        #[cfg(unix)]
        if let Some(wake) = &self.wake {
            wake.wake();
        }
        Ok(())
    }
}

impl From<Sender<ServerMessage>> for OutgoingSender {
    fn from(sender: Sender<ServerMessage>) -> Self {
        Self {
            sender,
            #[cfg(unix)]
            wake: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ServerOptions {
    /// Browser WebSocket handshakes always carry an Origin header. Native
    /// clients do not. An empty set therefore permits native clients only.
    pub allowed_origins: HashSet<String>,
    /// Only a daemon owned by the desktop process should accept the global
    /// shutdown control message. Service-managed daemons keep running when an
    /// authenticated client disconnects.
    pub allow_shutdown: bool,
}

struct ConnectionPermit(Arc<AtomicUsize>);

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub trait Backend: Send + Sync + 'static {
    fn handle(&self, request: Request, events: EventSink) -> anyhow::Result<ResponsePayload>;

    fn shutdown(&self) {}
}

#[derive(Clone)]
pub struct EventSink {
    session_id: Uuid,
    runtime_id: Uuid,
    hub: Arc<Hub>,
}

impl EventSink {
    pub fn send(&self, event: WireDriverEvent) -> anyhow::Result<()> {
        self.hub.emit(self.session_id, self.runtime_id, event, true);
        Ok(())
    }

    /// Broadcast a live-only event without retaining it in the replay journal.
    /// High-volume PTY output is meaningful only to a terminal emulator that
    /// is currently attached; replaying raw chunks into a fresh emulator would
    /// also retain an unbounded terminal transcript in daemon memory.
    pub fn send_ephemeral(&self, event: WireDriverEvent) -> anyhow::Result<()> {
        self.hub
            .emit(self.session_id, self.runtime_id, event, false);
        Ok(())
    }

    pub fn send_provider_install_progress(
        &self,
        provider: crate::model::ProviderKind,
        phase: impl Into<String>,
        percent: u8,
    ) {
        self.hub
            .broadcast_provider_install_progress(provider, phase.into(), percent);
    }

    pub fn send_provider_auth_url(
        &self,
        provider: crate::model::ProviderKind,
        url: impl Into<String>,
    ) {
        self.hub.broadcast_provider_auth_url(provider, url.into());
    }

    pub fn send_task_queued(&self, task_id: Uuid) {
        self.hub.broadcast_task_queued(task_id);
    }

    pub fn send_workspace_started(&self, task_id: Uuid, session_id: Uuid) {
        self.hub.broadcast_workspace_started(task_id, session_id);
    }

    pub fn send_agent_completed(&self, task_id: Uuid, session_id: Uuid) {
        self.hub.broadcast_agent_completed(task_id, session_id);
    }

    pub fn send_checkpoint_failed(&self, task_id: Uuid, session_id: Uuid, streak: u32) {
        self.hub
            .broadcast_checkpoint_failed(task_id, session_id, streak);
    }

    pub fn send_task_state_changed(&self) {
        let mut state = self.hub.state.lock();
        Hub::broadcast_task_state_changed(&mut state, 0);
    }

    pub fn send_card_updated(&self, task_id: Uuid) {
        self.hub.broadcast_card_updated(0, task_id);
    }
}

struct HubState {
    next_subscriber_id: u64,
    task_state_revision: u64,
    subscribers: HashMap<u64, OutgoingSender>,
    active_runtimes: HashMap<Uuid, Uuid>,
    next_sequences: HashMap<(Uuid, Uuid), u64>,
    journal: HashMap<(Uuid, Uuid), VecDeque<SequencedEvent>>,
    responses: VecDeque<(Uuid, ResponseOutcome)>,
    catalog_projects: HashMap<Uuid, ProjectCatalogEntry>,
    catalog_sessions: HashMap<Uuid, SessionCatalogEntry>,
}

impl Default for HubState {
    fn default() -> Self {
        Self {
            next_subscriber_id: 1,
            task_state_revision: 0,
            subscribers: HashMap::new(),
            active_runtimes: HashMap::new(),
            next_sequences: HashMap::new(),
            journal: HashMap::new(),
            responses: VecDeque::new(),
            catalog_projects: HashMap::new(),
            catalog_sessions: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ProjectCatalogEntry {
    name: String,
    path: std::path::PathBuf,
    created_at: u64,
}

impl From<&Project> for ProjectCatalogEntry {
    fn from(project: &Project) -> Self {
        Self {
            name: project.name.clone(),
            path: project.path.clone(),
            created_at: project.created_at,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SessionCatalogEntry {
    title: String,
    auto_title: Option<String>,
    project_id: Uuid,
    provider: ProviderKind,
    model: Option<String>,
    status: SessionStatus,
    created_at: u64,
    last_reply_at: Option<u64>,
}

impl From<&AgentSession> for SessionCatalogEntry {
    fn from(session: &AgentSession) -> Self {
        Self {
            title: session.title.clone(),
            auto_title: session.auto_title.clone(),
            project_id: session.project_id,
            provider: session.provider,
            model: session.model.clone(),
            status: session.status,
            created_at: session.created_at,
            last_reply_at: session.last_reply_at,
        }
    }
}

pub(crate) struct Hub {
    epoch: Uuid,
    state: Mutex<HubState>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            epoch: Uuid::new_v4(),
            state: Mutex::new(HubState::default()),
        }
    }
}

struct DispatchedRequest {
    request: Request,
    outgoing: OutgoingSender,
    source_subscriber_id: u64,
}

struct RuntimeMailbox {
    id: Uuid,
    sender: Sender<DispatchedRequest>,
}

struct RequestDispatcher {
    backend: Arc<dyn Backend>,
    hub: Arc<Hub>,
    /// A live provider runtime is an actor owned by the daemon, not by any
    /// particular WebSocket connection. One mailbox per session preserves
    /// lifecycle order across desktop and web clients without serializing
    /// unrelated sessions or read-only requests.
    runtime_mailboxes: Arc<Mutex<HashMap<Uuid, RuntimeMailbox>>>,
}

impl Hub {
    pub(crate) fn event_sink(self: &Arc<Self>, session_id: Uuid, runtime_id: Uuid) -> EventSink {
        EventSink {
            session_id,
            runtime_id,
            hub: self.clone(),
        }
    }

    fn begin_runtime(&self, session_id: Uuid, runtime_id: Uuid) {
        let mut state = self.state.lock();
        state.active_runtimes.insert(session_id, runtime_id);
        state
            .next_sequences
            .retain(|(candidate, _), _| *candidate != session_id);
        state
            .journal
            .retain(|(candidate, _), _| *candidate != session_id);
    }

    fn end_runtime(&self, session_id: Uuid, runtime_id: Option<Uuid>) {
        let mut state = self.state.lock();
        let matches_active = runtime_id
            .is_none_or(|runtime_id| state.active_runtimes.get(&session_id) == Some(&runtime_id));
        if !matches_active {
            return;
        }
        state.active_runtimes.remove(&session_id);
        state
            .next_sequences
            .retain(|(candidate, _), _| *candidate != session_id);
        state
            .journal
            .retain(|(candidate, _), _| *candidate != session_id);
    }

    fn emit(&self, session_id: Uuid, runtime_id: Uuid, event: WireDriverEvent, replayable: bool) {
        let mut state = self.state.lock();
        if state.active_runtimes.get(&session_id) != Some(&runtime_id) {
            return;
        }
        let sequence = state
            .next_sequences
            .entry((session_id, runtime_id))
            .or_default();
        *sequence = sequence.saturating_add(1);
        let event = SequencedEvent {
            session_id,
            runtime_id,
            epoch: self.epoch,
            sequence: *sequence,
            event,
        };
        if replayable {
            let journal = state.journal.entry((session_id, runtime_id)).or_default();
            journal.push_back(event.clone());
            while journal.len() > MAX_REPLAY_EVENTS_PER_SESSION {
                journal.pop_front();
            }
        }
        let message = ServerMessage::Event(event);
        state
            .subscribers
            .retain(|_, subscriber| subscriber.send(message.clone()).is_ok());
    }

    pub(crate) fn subscribe(
        &self,
        resume_from: &[ReplayCursor],
        sender: impl Into<OutgoingSender>,
    ) -> u64 {
        let sender = sender.into();
        let mut state = self.state.lock();
        for (&(session_id, runtime_id), events) in &state.journal {
            let sequence = resume_from
                .iter()
                .find(|cursor| {
                    cursor.session_id == session_id
                        && cursor.runtime_id == runtime_id
                        && cursor.epoch == self.epoch
                })
                .map(|cursor| cursor.sequence)
                .unwrap_or_default();
            for event in events.iter().filter(|event| event.sequence > sequence) {
                let _ = sender.send(ServerMessage::Event(event.clone()));
            }
        }
        let id = state.next_subscriber_id;
        state.next_subscriber_id = state.next_subscriber_id.saturating_add(1);
        state.subscribers.insert(id, sender);
        id
    }

    fn unsubscribe(&self, subscriber_id: u64) {
        self.state.lock().subscribers.remove(&subscriber_id);
    }

    fn task_state_changed(&self, source_subscriber_id: u64) {
        let mut state = self.state.lock();
        Self::broadcast_task_state_changed(&mut state, source_subscriber_id);
    }

    /// Fan one card transition out to every client but the source (P1-05).
    /// Clients re-fetch the card; the event carries a fresh id for dedup.
    fn broadcast_card_updated(&self, source_subscriber_id: u64, task_id: Uuid) {
        let message = ServerMessage::CardUpdated {
            event_id: Uuid::new_v4(),
            task_id,
        };
        self.state
            .lock()
            .subscribers
            .retain(|subscriber_id, subscriber| {
                (source_subscriber_id != 0 && *subscriber_id == source_subscriber_id)
                    || subscriber.send(message.clone()).is_ok()
            });
    }

    fn broadcast_task_queued(&self, task_id: Uuid) {
        let message = ServerMessage::TaskQueued {
            event_id: Uuid::new_v4(),
            task_id,
        };
        self.state
            .lock()
            .subscribers
            .retain(|_, subscriber| subscriber.send(message.clone()).is_ok());
    }

    fn broadcast_workspace_started(&self, task_id: Uuid, session_id: Uuid) {
        let message = ServerMessage::WorkspaceStarted {
            event_id: Uuid::new_v4(),
            task_id,
            session_id,
        };
        self.state
            .lock()
            .subscribers
            .retain(|_, subscriber| subscriber.send(message.clone()).is_ok());
    }

    fn broadcast_agent_completed(&self, task_id: Uuid, session_id: Uuid) {
        let message = ServerMessage::AgentCompleted {
            event_id: Uuid::new_v4(),
            task_id,
            session_id,
        };
        self.state
            .lock()
            .subscribers
            .retain(|_, subscriber| subscriber.send(message.clone()).is_ok());
    }

    fn broadcast_checkpoint_failed(&self, task_id: Uuid, session_id: Uuid, streak: u32) {
        let message = ServerMessage::CheckpointFailed {
            event_id: Uuid::new_v4(),
            task_id,
            session_id,
            streak,
        };
        self.state
            .lock()
            .subscribers
            .retain(|_, subscriber| subscriber.send(message.clone()).is_ok());
    }

    fn replace_task_catalog(&self, projects: &[Project], sessions: &[AgentSession]) {
        let mut state = self.state.lock();
        state.catalog_projects = projects
            .iter()
            .map(|project| (project.id, ProjectCatalogEntry::from(project)))
            .collect();
        state.catalog_sessions = sessions
            .iter()
            .map(|session| (session.id, SessionCatalogEntry::from(session)))
            .collect();
    }

    fn task_state_saved(
        &self,
        source_subscriber_id: u64,
        projects: &[Project],
        sessions: &[AgentSession],
    ) {
        let mut state = self.state.lock();
        let mut changed = false;
        for project in projects {
            let next = ProjectCatalogEntry::from(project);
            changed |= state
                .catalog_projects
                .insert(project.id, next.clone())
                .is_none_or(|previous| previous != next);
        }
        for session in sessions {
            let next = SessionCatalogEntry::from(session);
            changed |= state
                .catalog_sessions
                .insert(session.id, next.clone())
                .is_none_or(|previous| previous != next);
        }
        if changed {
            Self::broadcast_task_state_changed(&mut state, source_subscriber_id);
        }
    }

    fn broadcast_provider_install_progress(
        &self,
        provider: crate::model::ProviderKind,
        phase: String,
        percent: u8,
    ) {
        let message = ServerMessage::ProviderInstallProgress {
            provider,
            phase,
            percent,
        };
        self.state
            .lock()
            .subscribers
            .retain(|_, subscriber| subscriber.send(message.clone()).is_ok());
    }

    fn broadcast_provider_auth_url(&self, provider: crate::model::ProviderKind, url: String) {
        let message = ServerMessage::ProviderAuthUrl { provider, url };
        self.state
            .lock()
            .subscribers
            .retain(|_, subscriber| subscriber.send(message.clone()).is_ok());
    }

    fn broadcast_task_state_changed(state: &mut HubState, source_subscriber_id: u64) {
        state.task_state_revision = state.task_state_revision.saturating_add(1);
        let message = ServerMessage::TaskStateChanged {
            revision: state.task_state_revision,
        };
        state.subscribers.retain(|subscriber_id, subscriber| {
            (source_subscriber_id != 0 && *subscriber_id == source_subscriber_id)
                || subscriber.send(message.clone()).is_ok()
        });
    }

    fn cached_response(&self, request_id: Uuid) -> Option<ResponseOutcome> {
        self.state
            .lock()
            .responses
            .iter()
            .rev()
            .find_map(|(cached_id, outcome)| (*cached_id == request_id).then(|| outcome.clone()))
    }

    fn cache_response(&self, request_id: Uuid, outcome: ResponseOutcome) {
        let mut state = self.state.lock();
        state.responses.push_back((request_id, outcome));
        while state.responses.len() > MAX_CACHED_RESPONSES {
            state.responses.pop_front();
        }
    }
}

impl RequestDispatcher {
    fn new(backend: Arc<dyn Backend>, hub: Arc<Hub>) -> Self {
        Self {
            backend,
            hub,
            runtime_mailboxes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn dispatch(
        &self,
        request: Request,
        outgoing: impl Into<OutgoingSender>,
        source_subscriber_id: u64,
    ) {
        let outgoing = outgoing.into();
        if command_targets_runtime(&request.command) {
            self.dispatch_runtime(request, outgoing, source_subscriber_id);
        } else {
            self.dispatch_independent(request, outgoing, source_subscriber_id);
        }
    }

    fn dispatch_independent(
        &self,
        request: Request,
        outgoing: OutgoingSender,
        source_subscriber_id: u64,
    ) {
        let backend = self.backend.clone();
        let hub = self.hub.clone();
        let failed_request_id = request.request_id;
        let failed_outgoing = outgoing.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("padu-daemon-request".into())
            .spawn(move || {
                handle_request(request, outgoing, source_subscriber_id, backend, hub);
            })
        {
            send_dispatch_error(
                failed_request_id,
                failed_outgoing,
                &self.hub,
                format!("could not start daemon request worker: {error}"),
            );
        }
    }

    fn dispatch_runtime(
        &self,
        request: Request,
        outgoing: OutgoingSender,
        source_subscriber_id: u64,
    ) {
        let session_id = request.session_id;
        let failed_request_id = request.request_id;
        let failed_outgoing = outgoing.clone();
        let mut dispatched = DispatchedRequest {
            request,
            outgoing,
            source_subscriber_id,
        };
        loop {
            let mut mailboxes = self.runtime_mailboxes.lock();
            if let Some(mailbox) = mailboxes.get(&session_id) {
                match mailbox.sender.send(dispatched) {
                    Ok(()) => return,
                    Err(error) => {
                        dispatched = error.0;
                        mailboxes.remove(&session_id);
                        continue;
                    }
                }
            }

            let mailbox_id = Uuid::new_v4();
            let (sender, requests) = unbounded();
            sender
                .send(dispatched)
                .expect("a new runtime mailbox still has its receiver");
            mailboxes.insert(
                session_id,
                RuntimeMailbox {
                    id: mailbox_id,
                    sender,
                },
            );

            let backend = self.backend.clone();
            let hub = self.hub.clone();
            let mailbox_registry = Arc::downgrade(&self.runtime_mailboxes);
            let worker = std::thread::Builder::new()
                .name(format!("padu-daemon-runtime-{session_id}"))
                .spawn(move || {
                    run_runtime_mailbox(
                        session_id,
                        mailbox_id,
                        requests,
                        mailbox_registry,
                        backend,
                        hub,
                    );
                });
            if let Err(error) = worker {
                if mailboxes
                    .get(&session_id)
                    .is_some_and(|mailbox| mailbox.id == mailbox_id)
                {
                    mailboxes.remove(&session_id);
                }
                drop(mailboxes);
                send_dispatch_error(
                    failed_request_id,
                    failed_outgoing,
                    &self.hub,
                    format!("could not start runtime worker: {error}"),
                );
            }
            return;
        }
    }
}

pub fn serve(
    listener: TcpListener,
    token: String,
    backend: Arc<dyn Backend>,
    shutdown: Arc<AtomicBool>,
    options: ServerOptions,
) -> anyhow::Result<()> {
    listener
        .set_nonblocking(true)
        .context("could not configure Padu daemon listener")?;
    let hub = Arc::new(Hub::default());
    let dispatcher = Arc::new(RequestDispatcher::new(backend.clone(), hub.clone()));
    let options = Arc::new(options);
    let active_connections = Arc::new(AtomicUsize::new(0));
    #[cfg(unix)]
    serve_unix(
        &listener,
        &token,
        &dispatcher,
        &hub,
        &shutdown,
        &options,
        &active_connections,
    )?;
    #[cfg(not(unix))]
    serve_polling(
        &listener,
        &token,
        &dispatcher,
        &hub,
        &shutdown,
        &options,
        &active_connections,
    )?;
    backend.shutdown();
    Ok(())
}

#[cfg(unix)]
fn serve_unix(
    listener: &TcpListener,
    token: &str,
    dispatcher: &Arc<RequestDispatcher>,
    hub: &Arc<Hub>,
    shutdown: &Arc<AtomicBool>,
    options: &Arc<ServerOptions>,
    active_connections: &Arc<AtomicUsize>,
) -> anyhow::Result<()> {
    let shutdown_wakes = Arc::new(ShutdownWakes::default());
    let accept_wake =
        Arc::new(WakePipe::new().context("could not create Padu daemon listener wake pipe")?);
    shutdown_wakes.register(&accept_wake);
    let listener_fd = listener.as_raw_fd();

    while !shutdown.load(Ordering::Acquire) {
        accept_wake.drain();
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    spawn_connection_thread(
                        stream,
                        token,
                        dispatcher,
                        hub,
                        shutdown,
                        options,
                        active_connections,
                        &shutdown_wakes,
                    )?;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error).context("Padu daemon listener failed"),
            }
        }
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let mut poll_fds = [
            libc::pollfd {
                fd: listener_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: accept_wake.read_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ready = unsafe {
            libc::poll(
                poll_fds.as_mut_ptr(),
                poll_fds.len() as libc::nfds_t,
                SHUTDOWN_POLL_MS,
            )
        };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error).context("Padu daemon listener poll failed");
        }
    }
    shutdown_wakes.wake_all();
    Ok(())
}

#[cfg(not(unix))]
fn serve_polling(
    listener: &TcpListener,
    token: &str,
    dispatcher: &Arc<RequestDispatcher>,
    hub: &Arc<Hub>,
    shutdown: &Arc<AtomicBool>,
    options: &Arc<ServerOptions>,
    active_connections: &Arc<AtomicUsize>,
) -> anyhow::Result<()> {
    while !shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                spawn_connection_thread(
                    stream,
                    token,
                    dispatcher,
                    hub,
                    shutdown,
                    options,
                    active_connections,
                )?;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error).context("Padu daemon listener failed"),
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn spawn_connection_thread(
    stream: TcpStream,
    token: &str,
    dispatcher: &Arc<RequestDispatcher>,
    hub: &Arc<Hub>,
    shutdown: &Arc<AtomicBool>,
    options: &Arc<ServerOptions>,
    active_connections: &Arc<AtomicUsize>,
    #[cfg(unix)] shutdown_wakes: &Arc<ShutdownWakes>,
) -> anyhow::Result<()> {
    if active_connections
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
            (active < MAX_CONNECTIONS).then_some(active + 1)
        })
        .is_err()
    {
        return Ok(());
    }
    let connection_permit = ConnectionPermit(active_connections.clone());
    let token = token.to_owned();
    let dispatcher = dispatcher.clone();
    let hub = hub.clone();
    let shutdown = shutdown.clone();
    let options = options.clone();
    #[cfg(unix)]
    let shutdown_wakes = shutdown_wakes.clone();
    std::thread::Builder::new()
        .name("padu-daemon-connection".into())
        .spawn(move || {
            let _connection_permit = connection_permit;
            if let Err(error) = handle_connection(
                stream,
                &token,
                dispatcher,
                hub,
                shutdown,
                &options,
                #[cfg(unix)]
                &shutdown_wakes,
            ) {
                eprintln!("padu-daemon connection ended: {error:#}");
            }
        })
        .context("could not start Padu daemon connection thread")?;
    Ok(())
}

fn handle_connection(
    stream: TcpStream,
    expected_token: &str,
    dispatcher: Arc<RequestDispatcher>,
    hub: Arc<Hub>,
    shutdown: Arc<AtomicBool>,
    options: &ServerOptions,
    #[cfg(unix)] shutdown_wakes: &Arc<ShutdownWakes>,
) -> anyhow::Result<()> {
    // Accepted sockets can inherit the listener's nonblocking flag on some
    // platforms. The handshake is deliberately blocking; steady-state I/O
    // switches to non-blocking `poll(2)` on Unix (or bounded SO_RCVTIMEO on
    // non-Unix platforms) right after authentication completes.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_HANDSHAKE_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_HANDSHAKE_MESSAGE_BYTES));
    let allowed_origins = options.allowed_origins.clone();
    let mut socket = accept_hdr_with_config(
        stream,
        move |request: &HandshakeRequest, response: HandshakeResponse| {
            validate_handshake(request, response, &allowed_origins)
        },
        Some(config),
    )
    .context("WebSocket handshake failed")?;
    let hello = read_client_message(&mut socket)?;
    let resume_from = match hello {
        ClientMessage::Hello {
            protocol_version,
            token,
            resume_from,
            ..
        } if protocol_version == PROTOCOL_VERSION && token_matches(expected_token, &token) => {
            resume_from
        }
        ClientMessage::Hello {
            protocol_version, ..
        } if protocol_version != PROTOCOL_VERSION => {
            write_json(
                &mut socket,
                &ServerMessage::Rejected {
                    message: format!(
                        "protocol {protocol_version} is unsupported; expected {PROTOCOL_VERSION}"
                    ),
                },
            )?;
            return Ok(());
        }
        ClientMessage::Hello { .. } => {
            write_json(
                &mut socket,
                &ServerMessage::Rejected {
                    message: "authentication failed".into(),
                },
            )?;
            return Ok(());
        }
        _ => bail!("first daemon message was not a hello"),
    };
    write_json(
        &mut socket,
        &ServerMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: env!("CARGO_PKG_VERSION").into(),
        },
    )?;
    socket.set_config(|config| {
        config.max_message_size = Some(MAX_WIRE_MESSAGE_BYTES);
        config.max_frame_size = Some(MAX_WIRE_MESSAGE_BYTES);
    });

    #[cfg(unix)]
    {
        socket.get_mut().set_read_timeout(None)?;
        socket.get_mut().set_nonblocking(true)?;
        let wake =
            Arc::new(WakePipe::new().context("could not create Padu daemon connection wake pipe")?);
        shutdown_wakes.register(&wake);
        let (outgoing_tx, outgoing_rx) = unbounded();
        let outgoing = OutgoingSender::with_wake(outgoing_tx, wake.clone());
        let subscriber_id = hub.subscribe(&resume_from, outgoing.clone());
        let result = run_connection_unix(
            &mut socket,
            &outgoing,
            &outgoing_rx,
            &wake,
            &dispatcher,
            subscriber_id,
            &shutdown,
            options,
            shutdown_wakes,
        );
        hub.unsubscribe(subscriber_id);
        return result;
    }

    #[cfg(not(unix))]
    {
        socket
            .get_mut()
            .set_read_timeout(Some(SOCKET_POLL_INTERVAL))?;
        let (outgoing_tx, outgoing_rx) = unbounded();
        let outgoing = OutgoingSender::from(outgoing_tx);
        let subscriber_id = hub.subscribe(&resume_from, outgoing.clone());
        let result = run_connection_polling(
            &mut socket,
            &outgoing,
            &outgoing_rx,
            &dispatcher,
            subscriber_id,
            &shutdown,
            options,
        );
        hub.unsubscribe(subscriber_id);
        return result;
    }
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn run_connection_unix(
    socket: &mut WebSocket<TcpStream>,
    outgoing: &OutgoingSender,
    outgoing_rx: &Receiver<ServerMessage>,
    wake: &WakePipe,
    dispatcher: &Arc<RequestDispatcher>,
    subscriber_id: u64,
    shutdown: &Arc<AtomicBool>,
    options: &ServerOptions,
    shutdown_wakes: &Arc<ShutdownWakes>,
) -> anyhow::Result<()> {
    let socket_fd = socket.get_ref().as_raw_fd();
    let mut pending_frame: Option<Message> = None;
    let mut needs_flush = false;

    'connection: while !shutdown.load(Ordering::Acquire) {
        // Drain wake signals before inspecting `outgoing_rx` and `shutdown` so
        // any producer sending after our check leaves a fresh byte in the pipe.
        wake.drain();
        if shutdown.load(Ordering::Acquire) {
            break 'connection;
        }

        if needs_flush {
            match socket.flush() {
                Ok(()) => needs_flush = false,
                Err(tungstenite::Error::Io(error)) if retryable_io(&error) => {}
                Err(_) => break 'connection,
            }
        }

        if !needs_flush {
            loop {
                let next_frame = if let Some(frame) = pending_frame.take() {
                    Some(frame)
                } else {
                    match outgoing_rx.try_recv() {
                        Ok(message) => {
                            let Ok(payload) = serde_json::to_string(&message) else {
                                break 'connection;
                            };
                            Some(Message::Text(payload.into()))
                        }
                        Err(_) => None,
                    }
                };
                let Some(frame) = next_frame else {
                    break;
                };
                match socket.write(frame) {
                    Ok(()) => {
                        needs_flush = true;
                        match socket.flush() {
                            Ok(()) => needs_flush = false,
                            Err(tungstenite::Error::Io(error)) if retryable_io(&error) => break,
                            Err(_) => break 'connection,
                        }
                    }
                    Err(tungstenite::Error::WriteBufferFull(frame)) => {
                        pending_frame = Some(*frame);
                        needs_flush = true;
                        break;
                    }
                    Err(tungstenite::Error::Io(error)) if retryable_io(&error) => {
                        needs_flush = true;
                        break;
                    }
                    Err(_) => break 'connection,
                }
            }
        }

        loop {
            match socket.read() {
                Ok(Message::Text(text)) => match serde_json::from_str(text.as_ref()) {
                    Ok(ClientMessage::Request(request)) => {
                        dispatcher.dispatch(request, outgoing.clone(), subscriber_id);
                    }
                    Ok(ClientMessage::Shutdown) => {
                        if options.allow_shutdown {
                            if let Ok(payload) = serde_json::to_string(&ServerMessage::ShuttingDown)
                            {
                                let _ = socket.write(Message::Text(payload.into()));
                                flush_for_shutdown(socket, socket_fd);
                            }
                            shutdown.store(true, Ordering::Release);
                            shutdown_wakes.wake_all();
                            break 'connection;
                        }
                        let _ = outgoing.send(ServerMessage::Rejected {
                            message: "daemon shutdown is managed by its service owner".into(),
                        });
                    }
                    Ok(ClientMessage::Hello { .. }) => {}
                    Err(error) => {
                        eprintln!("padu-daemon ignored invalid message: {error}");
                    }
                },
                Ok(Message::Close(_)) => break 'connection,
                Ok(Message::Ping(_)) => {
                    needs_flush = true;
                    match socket.flush() {
                        Ok(()) => needs_flush = false,
                        Err(tungstenite::Error::Io(error)) if retryable_io(&error) => {}
                        Err(_) => break 'connection,
                    }
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(error)) if retryable_io(&error) => break,
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    break 'connection;
                }
                Err(error) => return Err(error).context("Padu daemon WebSocket failed"),
            }
        }

        if shutdown.load(Ordering::Acquire) {
            break 'connection;
        }
        if !needs_flush && (pending_frame.is_some() || !outgoing_rx.is_empty()) {
            continue 'connection;
        }

        let mut poll_fds = [
            libc::pollfd {
                fd: socket_fd,
                events: libc::POLLIN | if needs_flush { libc::POLLOUT } else { 0 },
                revents: 0,
            },
            libc::pollfd {
                fd: wake.read_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ready = unsafe {
            libc::poll(
                poll_fds.as_mut_ptr(),
                poll_fds.len() as libc::nfds_t,
                SHUTDOWN_POLL_MS,
            )
        };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue 'connection;
            }
            return Err(error).context("Padu daemon connection poll failed");
        }
        if (poll_fds[0].revents & (libc::POLLERR | libc::POLLNVAL)) != 0
            && (poll_fds[0].revents & libc::POLLIN) == 0
        {
            break 'connection;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn flush_for_shutdown(socket: &mut WebSocket<TcpStream>, socket_fd: RawFd) {
    for _ in 0..20 {
        match socket.flush() {
            Ok(()) => return,
            Err(tungstenite::Error::Io(error)) if retryable_io(&error) => {
                let mut pfd = libc::pollfd {
                    fd: socket_fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
                if ready <= 0 {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

#[cfg(not(unix))]
fn run_connection_polling(
    socket: &mut WebSocket<TcpStream>,
    outgoing: &OutgoingSender,
    outgoing_rx: &Receiver<ServerMessage>,
    dispatcher: &Arc<RequestDispatcher>,
    subscriber_id: u64,
    shutdown: &Arc<AtomicBool>,
    options: &ServerOptions,
) -> anyhow::Result<()> {
    'connection: while !shutdown.load(Ordering::Acquire) {
        while let Ok(message) = outgoing_rx.try_recv() {
            if write_json(socket, &message).is_err() {
                break 'connection;
            }
        }
        match socket.read() {
            Ok(Message::Text(text)) => match serde_json::from_str(text.as_ref()) {
                Ok(ClientMessage::Request(request)) => {
                    dispatcher.dispatch(request, outgoing.clone(), subscriber_id);
                }
                Ok(ClientMessage::Shutdown) => {
                    if options.allow_shutdown {
                        write_json(socket, &ServerMessage::ShuttingDown)?;
                        shutdown.store(true, Ordering::Release);
                        break;
                    }
                    write_json(
                        socket,
                        &ServerMessage::Rejected {
                            message: "daemon shutdown is managed by its service owner".into(),
                        },
                    )?;
                }
                Ok(ClientMessage::Hello { .. }) => {}
                Err(error) => {
                    eprintln!("padu-daemon ignored invalid message: {error}");
                }
            },
            Ok(Message::Close(_)) => break,
            Ok(Message::Ping(_)) => {
                let _ = socket.flush();
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error)) if retryable_io(&error) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => break,
            Err(error) => return Err(error).context("Padu daemon WebSocket failed"),
        }
    }
    Ok(())
}

fn validate_handshake(
    request: &HandshakeRequest,
    response: HandshakeResponse,
    allowed_origins: &HashSet<String>,
) -> Result<HandshakeResponse, ErrorResponse> {
    if request.uri().path() != "/v1" {
        return Err(handshake_error(
            StatusCode::NOT_FOUND,
            "unknown daemon endpoint",
        ));
    }
    // Native clients (such as Padu Mobile via React Native) send `X-Padu-Client: native`.
    // Standard browser WebSockets cannot attach custom handshake headers, so this header
    // cannot be forged by an untrusted web page. Because React Native's WebSocket implementation
    // attaches an Origin header even on native sockets, bypass browser origin validation when
    // this native client marker is present.
    let is_native = request
        .headers()
        .get(PADU_CLIENT_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case(PADU_CLIENT_NATIVE));

    if !is_native {
        if let Some(origin) = request.headers().get(ORIGIN) {
            let allowed = origin
                .to_str()
                .ok()
                .is_some_and(|origin| allowed_origins.contains(origin));
            if !allowed {
                return Err(handshake_error(
                    StatusCode::FORBIDDEN,
                    "WebSocket origin is not allowed",
                ));
            }
        }
    }
    Ok(response)
}

fn handshake_error(status: StatusCode, message: &str) -> ErrorResponse {
    tungstenite::http::Response::builder()
        .status(status)
        .body(Some(message.to_owned()))
        .expect("static WebSocket rejection is valid")
}

fn token_matches(expected: &str, candidate: &str) -> bool {
    expected.as_bytes().ct_eq(candidate.as_bytes()).into()
}

fn command_targets_runtime(command: &Command) -> bool {
    matches!(
        command,
        Command::AttachSession
            | Command::Start { .. }
            | Command::Prompt { .. }
            | Command::Steer { .. }
            | Command::Cancel
            | Command::CancelComputerUse
            | Command::RefreshBackgroundWork
            | Command::StopBackgroundWork { .. }
            | Command::Respond { .. }
            | Command::RespondUserInput { .. }
            | Command::RunComputerTool { .. }
            | Command::RejectComputerTool { .. }
            | Command::ApplyOptions { .. }
            | Command::Rollback { .. }
            | Command::Fork { .. }
            | Command::ForkSessionFromResponse { .. }
            | Command::RewindSessionToMessage { .. }
            | Command::OpenTerminal { .. }
            | Command::WriteTerminal { .. }
            | Command::ResizeTerminal { .. }
            | Command::CloseTerminal
            | Command::CloseSession
            | Command::RemoveSession
    )
}

fn run_runtime_mailbox(
    session_id: Uuid,
    mailbox_id: Uuid,
    requests: Receiver<DispatchedRequest>,
    mailbox_registry: Weak<Mutex<HashMap<Uuid, RuntimeMailbox>>>,
    backend: Arc<dyn Backend>,
    hub: Arc<Hub>,
) {
    let mut active_runtime_id = None;
    let mut pending = None;
    loop {
        let dispatched = match pending.take() {
            Some(request) => request,
            None => match requests.recv() {
                Ok(request) => request,
                Err(_) => return,
            },
        };
        let runtime_id = dispatched.request.runtime_id;
        let starts_runtime = matches!(
            &dispatched.request.command,
            Command::Start { .. } | Command::OpenTerminal { .. }
        );
        let closes_runtime = matches!(
            &dispatched.request.command,
            Command::CloseSession | Command::CloseTerminal | Command::RemoveSession
        );
        let removes_session = matches!(&dispatched.request.command, Command::RemoveSession);
        let handled = handle_request(
            dispatched.request,
            dispatched.outgoing,
            dispatched.source_subscriber_id,
            backend.clone(),
            hub.clone(),
        );

        if handled.executed {
            if starts_runtime {
                active_runtime_id =
                    matches!(&handled.outcome, ResponseOutcome::Ok { .. }).then_some(runtime_id);
            } else if let ResponseOutcome::Ok {
                payload:
                    ResponsePayload::SessionRuntime {
                        runtime_id: Some(attached_runtime_id),
                        ..
                    },
            } = &handled.outcome
            {
                // A replacement mailbox can rediscover a provider runtime
                // that survived its previous actor worker.
                active_runtime_id = Some(*attached_runtime_id);
            } else if closes_runtime {
                if (removes_session || active_runtime_id == Some(runtime_id))
                    && matches!(&handled.outcome, ResponseOutcome::Ok { .. })
                {
                    hub.end_runtime(session_id, (!removes_session).then_some(runtime_id));
                    active_runtime_id = None;
                }
            } else if active_runtime_id.is_none()
                && !matches!(
                    &handled.outcome,
                    ResponseOutcome::Ok {
                        payload: ResponsePayload::SessionRuntime { .. }
                    }
                )
                && matches!(&handled.outcome, ResponseOutcome::Ok { .. })
            {
                // Recover the supervisor state if a previous mailbox worker
                // exited unexpectedly while the backend runtime stayed alive.
                active_runtime_id = Some(runtime_id);
            }
        }

        if active_runtime_id.is_none() {
            pending =
                take_queued_request_or_retire(session_id, mailbox_id, &requests, &mailbox_registry);
            if pending.is_none() {
                return;
            }
        }
    }
}

fn take_queued_request_or_retire(
    session_id: Uuid,
    mailbox_id: Uuid,
    requests: &Receiver<DispatchedRequest>,
    mailbox_registry: &Weak<Mutex<HashMap<Uuid, RuntimeMailbox>>>,
) -> Option<DispatchedRequest> {
    let Some(mailbox_registry) = mailbox_registry.upgrade() else {
        return requests.try_recv().ok();
    };
    // Dispatchers send while holding this same lock. Therefore an empty
    // receiver followed by removal is atomic with respect to a new command:
    // it either joins this actor before retirement or creates its successor.
    let mut mailboxes = mailbox_registry.lock();
    match requests.try_recv() {
        Ok(request) => Some(request),
        Err(crossbeam_channel::TryRecvError::Empty) => {
            if mailboxes
                .get(&session_id)
                .is_some_and(|mailbox| mailbox.id == mailbox_id)
            {
                mailboxes.remove(&session_id);
            }
            None
        }
        Err(crossbeam_channel::TryRecvError::Disconnected) => None,
    }
}

struct HandledRequest {
    outcome: ResponseOutcome,
    executed: bool,
}

enum TaskCatalogAction {
    None,
    Load,
    Save {
        projects: Vec<Project>,
    },
    Changed,
    /// A Kanban card mutation: broadcast `card_updated` with the affected
    /// task id on success (P1-05). The id comes from the response, since
    /// creates assign it.
    CardUpdated,
}

fn handle_request(
    request: Request,
    outgoing: impl Into<OutgoingSender>,
    source_subscriber_id: u64,
    backend: Arc<dyn Backend>,
    hub: Arc<Hub>,
) -> HandledRequest {
    let outgoing = outgoing.into();
    let request_id = request.request_id;
    let notification = request_id.is_nil();
    let session_id = request.session_id;
    let runtime_id = request.runtime_id;
    let task_catalog_action = task_catalog_action(&request.command);
    let starts_runtime = matches!(
        &request.command,
        Command::Start { .. } | Command::OpenTerminal { .. }
    );
    let (outcome, executed) = if !notification && let Some(cached) = hub.cached_response(request_id)
    {
        (cached, false)
    } else {
        if starts_runtime {
            hub.begin_runtime(session_id, runtime_id);
        }
        let outcome = match backend.handle(request, hub.event_sink(session_id, runtime_id)) {
            Ok(payload) => ResponseOutcome::Ok { payload },
            Err(error) => ResponseOutcome::Error {
                error: RpcError::from(error),
            },
        };
        if !notification {
            hub.cache_response(request_id, outcome.clone());
        }
        (outcome, true)
    };
    if executed && starts_runtime && matches!(&outcome, ResponseOutcome::Error { .. }) {
        hub.end_runtime(session_id, Some(runtime_id));
    }
    if executed {
        match (&task_catalog_action, &outcome) {
            (
                TaskCatalogAction::Load,
                ResponseOutcome::Ok {
                    payload:
                        ResponsePayload::TaskState {
                            projects, sessions, ..
                        },
                },
            ) => hub.replace_task_catalog(projects, sessions),
            (
                TaskCatalogAction::Save { projects },
                ResponseOutcome::Ok {
                    payload: ResponsePayload::TaskStateSaved { sessions },
                },
            ) => hub.task_state_saved(source_subscriber_id, projects, sessions),
            (TaskCatalogAction::Changed, ResponseOutcome::Ok { .. }) => {
                hub.task_state_changed(source_subscriber_id);
            }
            (TaskCatalogAction::CardUpdated, ResponseOutcome::Ok { payload }) => {
                if let Some(task_id) = card_updated_task_id(payload) {
                    hub.broadcast_card_updated(source_subscriber_id, task_id);
                }
            }
            _ => {}
        }
    }
    if !notification {
        let _ = outgoing.send(ServerMessage::Response {
            request_id,
            outcome: outcome.clone(),
        });
    }
    HandledRequest { outcome, executed }
}

fn task_catalog_action(command: &Command) -> TaskCatalogAction {
    match command {
        Command::LoadTaskState => TaskCatalogAction::Load,
        Command::SaveTaskState { projects, .. } => TaskCatalogAction::Save {
            projects: projects.clone(),
        },
        Command::RemoveSession
        | Command::SetSessionPinned { .. }
        | Command::SetSessionArchived { .. }
        | Command::MarkSessionSeen
        | Command::RenameSession { .. }
        | Command::ForkSessionFromResponse { .. }
        | Command::RewindSessionToMessage { .. } => TaskCatalogAction::Changed,
        Command::CreateTask { .. }
        | Command::UpdateTask { .. }
        | Command::MoveTask { .. }
        | Command::DeleteTask { .. } => TaskCatalogAction::CardUpdated,
        _ => TaskCatalogAction::None,
    }
}

/// The card a task-mutation response carried, if any. Hydration reads are
/// excluded by the caller: opening a detail panel must not fan other
/// clients out to re-fetch.
fn card_updated_task_id(payload: &ResponsePayload) -> Option<Uuid> {
    match payload {
        ResponsePayload::TaskCreated { task }
        | ResponsePayload::TaskUpdated { task }
        | ResponsePayload::TaskMoved { task }
        | ResponsePayload::TaskHydrated { task, .. } => Some(task.id),
        ResponsePayload::TaskDeleted { task_id, .. } => Some(*task_id),
        _ => None,
    }
}

fn send_dispatch_error(
    request_id: Uuid,
    outgoing: OutgoingSender,
    hub: &Arc<Hub>,
    message: String,
) {
    if request_id.is_nil() {
        return;
    }
    let outcome = hub
        .cached_response(request_id)
        .unwrap_or_else(|| ResponseOutcome::Error {
            error: RpcError { message },
        });
    hub.cache_response(request_id, outcome.clone());
    let _ = outgoing.send(ServerMessage::Response {
        request_id,
        outcome,
    });
}

fn retryable_io(error: &io::Error) -> bool {
    retryable_error(error)
}

fn retryable_error(error: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(error) = error.downcast_ref::<io::Error>() {
        if matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
        ) {
            return true;
        }
        #[cfg(unix)]
        if error.raw_os_error() == Some(libc::EAGAIN)
            || error.raw_os_error() == Some(libc::EWOULDBLOCK)
        {
            return true;
        }
    }
    error.source().is_some_and(retryable_error)
}

fn read_client_message(socket: &mut WebSocket<TcpStream>) -> anyhow::Result<ClientMessage> {
    loop {
        match socket.read()? {
            Message::Text(text) => return Ok(serde_json::from_str(text.as_ref())?),
            Message::Ping(_) => socket.flush()?,
            Message::Close(_) => bail!("client closed during daemon handshake"),
            _ => {}
        }
    }
}

fn write_json<S: io::Read + io::Write, T: serde::Serialize>(
    socket: &mut WebSocket<S>,
    value: &T,
) -> anyhow::Result<()> {
    socket.send(Message::Text(serde_json::to_string(value)?.into()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::daemon::PaduBackend;
    #[cfg(unix)]
    use crate::model::Project;
    use crate::model::{AgentSession, ProviderKind};
    #[cfg(unix)]
    use crate::persistence::StateStore;
    #[cfg(unix)]
    use crate::settings::DaemonSettingsStore;
    use crate::{DaemonSettings, WireDriverStartOptions};
    #[cfg(unix)]
    use base64::Engine as _;
    use crossbeam_channel::{RecvTimeoutError, bounded};
    use padu_client::{DaemonClient, DaemonSupervisor};
    use serde_json::json;
    use std::path::PathBuf;

    #[derive(Default)]
    struct TestBackend {
        runtimes: Mutex<HashMap<Uuid, Uuid>>,
    }

    impl Backend for TestBackend {
        fn handle(&self, request: Request, events: EventSink) -> anyhow::Result<ResponsePayload> {
            let session_id = request.session_id;
            let runtime_id = request.runtime_id;
            match request.command {
                Command::Start { .. } => {
                    self.runtimes.lock().insert(session_id, runtime_id);
                    events.send(WireDriverEvent::new("connected", json!({})))?;
                    Ok(ResponsePayload::Started {
                        supports_steer: true,
                    })
                }
                Command::AttachSession => Ok(ResponsePayload::SessionRuntime {
                    runtime_id: self.runtimes.lock().get(&session_id).copied(),
                    supports_steer: true,
                }),
                Command::GetSettings => Ok(ResponsePayload::Settings {
                    settings: DaemonSettings::default(),
                }),
                Command::Prompt { prompt } => {
                    events.send(WireDriverEvent::new("textDelta", json!(prompt)))?;
                    Ok(ResponsePayload::Ack)
                }
                Command::CloseSession => {
                    self.runtimes.lock().remove(&session_id);
                    Ok(ResponsePayload::Ack)
                }
                _ => Ok(ResponsePayload::Ack),
            }
        }
    }

    #[derive(Default)]
    struct TaskStateBackend {
        sessions: Mutex<Vec<AgentSession>>,
    }

    impl Backend for TaskStateBackend {
        fn handle(&self, request: Request, _events: EventSink) -> anyhow::Result<ResponsePayload> {
            match request.command {
                Command::SaveTaskState { sessions, .. } => {
                    let mut stored = self.sessions.lock();
                    for session in sessions {
                        if let Some(existing) =
                            stored.iter_mut().find(|existing| existing.id == session.id)
                        {
                            *existing = session;
                        } else {
                            stored.push(session);
                        }
                    }
                    Ok(ResponsePayload::TaskStateSaved {
                        sessions: stored.clone(),
                    })
                }
                Command::LoadTaskState => Ok(ResponsePayload::TaskState {
                    projects: Vec::new(),
                    sessions: self.sessions.lock().clone(),
                    default_cwd: PathBuf::from("/tmp"),
                    projectless_root: Some(PathBuf::from("/tmp/.padu/projects")),
                }),
                _ => Ok(ResponsePayload::Ack),
            }
        }
    }

    #[test]
    fn task_state_revisions_notify_other_clients_only() {
        let hub = Hub::default();
        let (source_tx, source_rx) = unbounded();
        let source_id = hub.subscribe(&[], source_tx);
        let (observer_tx, observer_rx) = unbounded();
        hub.subscribe(&[], observer_tx);

        hub.task_state_changed(source_id);

        assert!(source_rx.try_recv().is_err());
        assert!(matches!(
            observer_rx.recv_timeout(Duration::from_secs(1)),
            Ok(ServerMessage::TaskStateChanged { revision: 1 })
        ));
    }

    #[test]
    fn card_updates_notify_other_clients_only() {
        let hub = Hub::default();
        let (source_tx, source_rx) = unbounded();
        let source_id = hub.subscribe(&[], source_tx);
        let (observer_tx, observer_rx) = unbounded();
        hub.subscribe(&[], observer_tx);

        let task_id = Uuid::new_v4();
        hub.broadcast_card_updated(source_id, task_id);

        assert!(source_rx.try_recv().is_err());
        assert!(matches!(
            observer_rx.recv_timeout(Duration::from_secs(1)),
            Ok(ServerMessage::CardUpdated {
                task_id: received,
                ..
            }) if received == task_id
        ));
    }

    #[test]
    fn task_mutations_map_to_card_updates_but_reads_do_not() {
        use padu_protocol::kanban::{CreateTask, Task, TaskStatus};

        let project_id = Uuid::new_v4();
        let task_id = Uuid::new_v4();
        assert!(matches!(
            task_catalog_action(&Command::CreateTask {
                task: CreateTask {
                    project_id,
                    title: "New".into(),
                    ..Default::default()
                },
            }),
            TaskCatalogAction::CardUpdated
        ));
        assert!(matches!(
            task_catalog_action(&Command::UpdateTask {
                task: Task::default(),
                expected_version: 1,
            }),
            TaskCatalogAction::CardUpdated
        ));
        assert!(matches!(
            task_catalog_action(&Command::MoveTask {
                task_id,
                status: TaskStatus::Queued,
                expected_version: 1,
            }),
            TaskCatalogAction::CardUpdated
        ));
        assert!(matches!(
            task_catalog_action(&Command::DeleteTask {
                task_id,
                expected_version: 1,
            }),
            TaskCatalogAction::CardUpdated
        ));
        assert!(matches!(
            task_catalog_action(&Command::ListTasks),
            TaskCatalogAction::None
        ));
        assert!(matches!(
            task_catalog_action(&Command::HydrateTask { task_id }),
            TaskCatalogAction::None
        ));
    }

    #[test]
    fn card_updated_task_id_covers_mutation_responses() {
        use padu_protocol::kanban::Task;

        let task = Task {
            id: Uuid::new_v4(),
            ..Default::default()
        };
        assert_eq!(
            card_updated_task_id(&ResponsePayload::TaskCreated { task: task.clone() }),
            Some(task.id)
        );
        assert_eq!(
            card_updated_task_id(&ResponsePayload::TaskUpdated { task: task.clone() }),
            Some(task.id)
        );
        assert_eq!(
            card_updated_task_id(&ResponsePayload::TaskMoved { task: task.clone() }),
            Some(task.id)
        );
        assert_eq!(
            card_updated_task_id(&ResponsePayload::TaskHydrated {
                task: task.clone(),
                session: None,
            }),
            Some(task.id)
        );
        assert_eq!(
            card_updated_task_id(&ResponsePayload::TaskDeleted {
                task_id: task.id,
                version: 2,
            }),
            Some(task.id)
        );
        assert_eq!(card_updated_task_id(&ResponsePayload::Ack), None);
    }

    #[test]
    fn websocket_task_state_changes_reach_another_client() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = shutdown.clone();
        let server = std::thread::spawn(move || {
            serve(
                listener,
                "secret".into(),
                Arc::new(TaskStateBackend::default()),
                server_shutdown,
                ServerOptions {
                    allow_shutdown: true,
                    ..ServerOptions::default()
                },
            )
            .unwrap()
        });

        let source = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let observer = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let source_revisions = source.subscribe_task_state();
        let observer_revisions = observer.subscribe_task_state();
        let session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        let session_id = session.id;

        assert!(matches!(
            source
                .request(
                    Uuid::nil(),
                    Uuid::nil(),
                    Command::SaveTaskState {
                        projects: Vec::new(),
                        live_session_ids: vec![session_id],
                        sessions: vec![session],
                    },
                )
                .unwrap(),
            ResponsePayload::TaskStateSaved { .. }
        ));
        assert_eq!(
            observer_revisions.recv_timeout(Duration::from_secs(1)),
            Ok(1)
        );
        assert!(source_revisions.try_recv().is_err());
        let ResponsePayload::TaskState { sessions, .. } = observer
            .request(Uuid::nil(), Uuid::nil(), Command::LoadTaskState)
            .unwrap()
        else {
            panic!("expected daemon task state");
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, session_id);

        // Streaming checkpoints update transcript detail and `updated_at`,
        // but do not change anything rendered in another client's task
        // catalog. They must not trigger a list reload for every stream save.
        let mut checkpoint = sessions[0].clone();
        checkpoint.updated_at = checkpoint.updated_at.saturating_add(1);
        source
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::SaveTaskState {
                    projects: Vec::new(),
                    live_session_ids: vec![session_id],
                    sessions: vec![checkpoint],
                },
            )
            .unwrap();
        assert!(
            observer_revisions
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        );

        // Desktop persistence uses fire-and-forget notifications, while Web
        // uses requests. Both directions must wake the other application's
        // catalog without echoing back to the source connection.
        let second = AgentSession::new(Uuid::new_v4(), ProviderKind::Claude);
        let second_id = second.id;
        observer
            .notify(
                Uuid::nil(),
                Uuid::nil(),
                Command::SaveTaskState {
                    projects: Vec::new(),
                    live_session_ids: vec![session_id, second_id],
                    sessions: vec![second],
                },
            )
            .unwrap();
        assert_eq!(source_revisions.recv_timeout(Duration::from_secs(1)), Ok(2));
        assert!(observer_revisions.try_recv().is_err());
        let ResponsePayload::TaskState { sessions, .. } = source
            .request(Uuid::nil(), Uuid::nil(), Command::LoadTaskState)
            .unwrap()
        else {
            panic!("expected daemon task state");
        };
        assert_eq!(sessions.len(), 2);
        assert!(sessions.iter().any(|session| session.id == second_id));

        source.shutdown();
        server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stale_projection_cannot_resurrect_a_removed_session() {
        let root = std::env::temp_dir().join(format!("padu-remove-race-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let backend = PaduBackend::new(
            DaemonSettingsStore::open(root.join("settings.json")).unwrap(),
            StateStore::daemon(root.join("app.db")),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = shutdown.clone();
        let server = std::thread::spawn(move || {
            serve(
                listener,
                "secret".into(),
                Arc::new(backend),
                server_shutdown,
                ServerOptions {
                    allow_shutdown: true,
                    ..ServerOptions::default()
                },
            )
            .unwrap()
        });

        let stale_client = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let remover = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let project = Project::from_path(root.join("repo"));
        let mut session = AgentSession::new(project.id, ProviderKind::Codex);
        session.begin_turn("persist me");
        stale_client
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::SaveTaskState {
                    projects: vec![project.clone()],
                    live_session_ids: vec![session.id],
                    sessions: vec![session.clone()],
                },
            )
            .unwrap();
        remover
            .request(session.id, Uuid::nil(), Command::RemoveSession)
            .unwrap();
        let ResponsePayload::TaskStateSaved { sessions } = stale_client
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::SaveTaskState {
                    projects: vec![project],
                    live_session_ids: vec![session.id],
                    sessions: vec![session],
                },
            )
            .unwrap()
        else {
            panic!("expected task-state save response");
        };
        assert!(sessions.is_empty());
        let ResponsePayload::TaskState { sessions, .. } = stale_client
            .request(Uuid::nil(), Uuid::nil(), Command::LoadTaskState)
            .unwrap()
        else {
            panic!("expected task state");
        };
        assert!(sessions.is_empty());

        stale_client.shutdown();
        server.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn websocket_round_trip_sequences_provider_events() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = shutdown.clone();
        let server = std::thread::spawn(move || {
            serve(
                listener,
                "secret".into(),
                Arc::new(TestBackend::default()),
                server_shutdown,
                ServerOptions {
                    allow_shutdown: true,
                    ..ServerOptions::default()
                },
            )
            .unwrap()
        });

        assert!(
            DaemonClient::connect(&address.to_string(), "wrong-secret".into()).is_err(),
            "the server must reject a client before it can issue requests"
        );
        let client = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let session_id = Uuid::new_v4();
        let runtime_id = Uuid::new_v4();
        let response = client
            .request(
                session_id,
                runtime_id,
                Command::Start {
                    options: WireDriverStartOptions {
                        provider: "codex".into(),
                        binary: PathBuf::from("codex"),
                        cwd: PathBuf::from("."),
                        mode: "fullAccess".into(),
                        interaction_mode: "build".into(),
                        model: None,
                        reasoning_effort: None,
                        service_tier: None,
                        context_window: None,
                        agent_preset: None,
                        computer_use_enabled: false,
                        provider_cursor: None,
                    },
                },
            )
            .unwrap();
        assert!(matches!(
            response,
            ResponsePayload::Started {
                supports_steer: true
            }
        ));
        // Start can emit before a refreshed app discovers and subscribes to
        // the daemon-owned runtime. The client must retain that replay.
        let events = client.subscribe(session_id, runtime_id);
        let event = events.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(event.runtime_id, runtime_id);
        assert_eq!(event.sequence, 1);
        assert_eq!(event.event.kind, "connected");

        client.shutdown();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        ));
        server.join().unwrap();
    }

    #[test]
    fn late_client_attaches_to_replay_and_live_runtime_events() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = shutdown.clone();
        let server = std::thread::spawn(move || {
            serve(
                listener,
                "secret".into(),
                Arc::new(TestBackend::default()),
                server_shutdown,
                ServerOptions {
                    allow_shutdown: true,
                    ..ServerOptions::default()
                },
            )
            .unwrap()
        });

        let source = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let session_id = Uuid::new_v4();
        let runtime_id = Uuid::new_v4();
        let source_events = source.subscribe(session_id, runtime_id);
        source
            .request(
                session_id,
                runtime_id,
                Command::Start {
                    options: WireDriverStartOptions {
                        provider: "codex".into(),
                        binary: PathBuf::from("codex"),
                        cwd: PathBuf::from("."),
                        mode: "fullAccess".into(),
                        interaction_mode: "build".into(),
                        model: None,
                        reasoning_effort: None,
                        service_tier: None,
                        context_window: None,
                        agent_preset: None,
                        computer_use_enabled: false,
                        provider_cursor: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(
            source_events
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .event
                .kind,
            "connected"
        );

        let late = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        assert!(matches!(
            late.request(session_id, Uuid::nil(), Command::AttachSession)
                .unwrap(),
            ResponsePayload::SessionRuntime {
                runtime_id: Some(attached),
                supports_steer: true,
            } if attached == runtime_id
        ));
        let late_events = late.subscribe(session_id, runtime_id);
        let replayed = late_events.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(replayed.sequence, 1);
        assert_eq!(replayed.event.kind, "connected");

        source
            .request(
                session_id,
                runtime_id,
                Command::Prompt {
                    prompt: "streamed from the first client".into(),
                },
            )
            .unwrap();
        for events in [&source_events, &late_events] {
            let live = events.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(live.sequence, 2);
            assert_eq!(live.event.kind, "textDelta");
            assert_eq!(live.event.payload, json!("streamed from the first client"));
        }

        source
            .request(session_id, runtime_id, Command::CloseSession)
            .unwrap();
        let after_close = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        assert!(matches!(
            after_close
                .request(session_id, Uuid::nil(), Command::AttachSession)
                .unwrap(),
            ResponsePayload::SessionRuntime {
                runtime_id: None,
                supports_steer: true,
            }
        ));
        let stale_events = after_close.subscribe(session_id, runtime_id);
        assert!(
            stale_events
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "an explicitly closed runtime must not replay into future clients"
        );

        source.shutdown();
        server.join().unwrap();
    }

    #[test]
    fn remote_supervisor_reconnects_without_losing_the_daemon_runtime() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        // Keep the address reserved between servers. If the first listener is
        // dropped before the replacement binds, a parallel test can claim the
        // newly freed ephemeral port and make this test fail with AddrInUse.
        let replacement_listener = listener.try_clone().unwrap();
        let address = listener.local_addr().unwrap();
        let backend = Arc::new(TestBackend::default());
        let first_shutdown = Arc::new(AtomicBool::new(false));
        let first_server = {
            let backend = backend.clone();
            let shutdown = first_shutdown.clone();
            std::thread::spawn(move || {
                serve(
                    listener,
                    "secret".into(),
                    backend,
                    shutdown,
                    ServerOptions::default(),
                )
                .unwrap()
            })
        };

        let supervisor = DaemonSupervisor::connect(&address.to_string(), "secret".into()).unwrap();
        let clients = supervisor.subscribe_clients();
        let initial = clients.recv_timeout(Duration::from_secs(1)).unwrap();
        let session_id = Uuid::new_v4();
        let runtime_id = Uuid::new_v4();
        initial
            .request(
                session_id,
                runtime_id,
                Command::Start {
                    options: WireDriverStartOptions {
                        provider: "codex".into(),
                        binary: PathBuf::from("codex"),
                        cwd: PathBuf::from("."),
                        mode: "fullAccess".into(),
                        interaction_mode: "build".into(),
                        model: None,
                        reasoning_effort: None,
                        service_tier: None,
                        context_window: None,
                        agent_preset: None,
                        computer_use_enabled: false,
                        provider_cursor: None,
                    },
                },
            )
            .unwrap();

        first_shutdown.store(true, Ordering::Release);
        first_server.join().unwrap();

        let second_shutdown = Arc::new(AtomicBool::new(false));
        let second_server = {
            let backend = backend.clone();
            let shutdown = second_shutdown.clone();
            std::thread::spawn(move || {
                serve(
                    replacement_listener,
                    "secret".into(),
                    backend,
                    shutdown,
                    ServerOptions::default(),
                )
                .unwrap()
            })
        };

        let replacement = clients.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!initial.same_connection(&replacement));
        assert!(matches!(
            replacement
                .request(session_id, Uuid::nil(), Command::AttachSession)
                .unwrap(),
            ResponsePayload::SessionRuntime {
                runtime_id: Some(attached),
                supports_steer: true,
            } if attached == runtime_id
        ));

        second_shutdown.store(true, Ordering::Release);
        second_server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dropping_an_idle_terminal_does_not_wait_for_output() {
        let root = std::env::temp_dir().join(format!("padu-terminal-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let hub = Arc::new(Hub::default());
        let terminal = crate::terminal::DaemonTerminal::open(
            &root,
            80,
            24,
            hub.event_sink(Uuid::new_v4(), Uuid::new_v4()),
        )
        .unwrap();
        let (dropped, finished) = bounded(1);
        std::thread::spawn(move || {
            drop(terminal);
            let _ = dropped.send(());
        });

        assert!(
            finished.recv_timeout(Duration::from_secs(3)).is_ok(),
            "dropping an idle daemon terminal blocked on its output reader"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn websocket_terminal_round_trip_streams_input_and_output() {
        let root = std::env::temp_dir().join(format!("padu-terminal-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let backend = PaduBackend::new(
            DaemonSettingsStore::open(root.join("settings.json")).unwrap(),
            StateStore::daemon(root.join("app.db")),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = shutdown.clone();
        let server = std::thread::spawn(move || {
            serve(
                listener,
                "secret".into(),
                Arc::new(backend),
                server_shutdown,
                ServerOptions {
                    allow_shutdown: true,
                    ..ServerOptions::default()
                },
            )
            .unwrap()
        });

        let client = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let terminal_id = Uuid::new_v4();
        let events = client.subscribe(terminal_id, terminal_id);
        assert!(matches!(
            client
                .request(
                    terminal_id,
                    terminal_id,
                    Command::OpenTerminal {
                        cwd: root.clone(),
                        cols: 80,
                        rows: 24,
                    },
                )
                .unwrap(),
            ResponsePayload::Ack
        ));
        client
            .request(
                terminal_id,
                terminal_id,
                Command::WriteTerminal {
                    data: b"padu-terminal-round-trip\r".to_vec(),
                },
            )
            .unwrap();

        // The raw test client intentionally does not emulate wterm's replies
        // to terminal capability queries. The PTY's local echo is enough to
        // prove that daemon-side input and output both crossed the WebSocket.
        let marker = b"padu-terminal-round-trip";
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut output = Vec::new();
        let mut seen_events = Vec::new();
        while std::time::Instant::now() < deadline
            && !output.windows(marker.len()).any(|window| window == marker)
        {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let Ok(event) = events.recv_timeout(remaining) else {
                break;
            };
            seen_events.push(event.event.kind.clone());
            if event.event.kind != "terminalOutput" {
                continue;
            }
            let data = event.event.payload["data"].as_str().unwrap();
            output.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
            );
        }
        assert!(
            output.windows(marker.len()).any(|window| window == marker),
            "daemon terminal did not return the shell marker; events={seen_events:?}, output={}",
            String::from_utf8_lossy(&output)
        );
        assert!(matches!(
            client
                .request(terminal_id, terminal_id, Command::CloseTerminal)
                .unwrap(),
            ResponsePayload::Ack
        ));

        client.shutdown();
        server.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nil_request_ids_execute_without_responses_or_cache_entries() {
        let (outgoing, responses) = unbounded();
        let hub = Arc::new(Hub::default());
        let handled = handle_request(
            Request {
                request_id: Uuid::nil(),
                session_id: Uuid::nil(),
                runtime_id: Uuid::nil(),
                command: Command::GetSettings,
            },
            outgoing,
            0,
            Arc::new(TestBackend::default()),
            hub.clone(),
        );

        assert!(handled.executed);
        assert!(matches!(handled.outcome, ResponseOutcome::Ok { .. }));
        assert!(responses.try_recv().is_err());
        assert!(hub.cached_response(Uuid::nil()).is_none());
    }

    #[test]
    fn browser_origins_are_denied_unless_explicitly_allowed() {
        let request = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "https://app.padu.test")
            .body(())
            .unwrap();
        let response = HandshakeResponse::new(());
        assert_eq!(
            validate_handshake(&request, response, &HashSet::new())
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        let allowed = HashSet::from(["https://app.padu.test".to_owned()]);
        assert!(validate_handshake(&request, HandshakeResponse::new(()), &allowed).is_ok());
        let native = HandshakeRequest::builder().uri("/v1").body(()).unwrap();
        assert!(validate_handshake(&native, HandshakeResponse::new(()), &HashSet::new()).is_ok());

        let native_mobile = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "http://localhost:8081")
            .header(PADU_CLIENT_HEADER, PADU_CLIENT_NATIVE)
            .body(())
            .unwrap();
        assert!(
            validate_handshake(&native_mobile, HandshakeResponse::new(()), &HashSet::new()).is_ok()
        );
    }

    #[test]
    fn comprehensive_handshake_security_scenarios() {
        let allowed = HashSet::from(["https://app.padu.dev".to_owned()]);

        // Scenario 1: Exact allowed origin is accepted
        let req_valid = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "https://app.padu.dev")
            .body(())
            .unwrap();
        assert!(validate_handshake(&req_valid, HandshakeResponse::new(()), &allowed).is_ok());

        // Scenario 2: Subdomain hijack attempt (e.g. app.padu.dev.evil.com) is rejected
        let req_subdomain = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "https://app.padu.dev.evil.com")
            .body(())
            .unwrap();
        assert_eq!(
            validate_handshake(&req_subdomain, HandshakeResponse::new(()), &allowed)
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Scenario 3: Prefix spoof (e.g. evil-app.padu.dev) is rejected
        let req_prefix = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "https://evil-app.padu.dev")
            .body(())
            .unwrap();
        assert_eq!(
            validate_handshake(&req_prefix, HandshakeResponse::new(()), &allowed)
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Scenario 4: Protocol downgrade attack (http:// instead of https://) is rejected
        let req_http = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "http://app.padu.dev")
            .body(())
            .unwrap();
        assert_eq!(
            validate_handshake(&req_http, HandshakeResponse::new(()), &allowed)
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Scenario 5: Port spoofing (e.g. port 8080) is rejected
        let req_port = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "https://app.padu.dev:8080")
            .body(())
            .unwrap();
        assert_eq!(
            validate_handshake(&req_port, HandshakeResponse::new(()), &allowed)
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Scenario 6: Null origin is rejected
        let req_null = HandshakeRequest::builder()
            .uri("/v1")
            .header(ORIGIN, "null")
            .body(())
            .unwrap();
        assert_eq!(
            validate_handshake(&req_null, HandshakeResponse::new(()), &allowed)
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Scenario 7: Spoofed or invalid X-Padu-Client header is rejected when origin is disallowed
        for invalid_header in ["web", "browser", "true", "1", "Native-Spoof", ""] {
            let req_spoofed = HandshakeRequest::builder()
                .uri("/v1")
                .header(ORIGIN, "https://evil.com")
                .header(PADU_CLIENT_HEADER, invalid_header)
                .body(())
                .unwrap();
            assert_eq!(
                validate_handshake(&req_spoofed, HandshakeResponse::new(()), &allowed)
                    .unwrap_err()
                    .status(),
                StatusCode::FORBIDDEN
            );
        }

        // Scenario 8: Valid native header bypasses origin check case-insensitively
        for valid_header in ["native", "Native", "NATIVE"] {
            let req_native = HandshakeRequest::builder()
                .uri("/v1")
                .header(ORIGIN, "http://localhost:8081")
                .header(PADU_CLIENT_HEADER, valid_header)
                .body(())
                .unwrap();
            assert!(
                validate_handshake(&req_native, HandshakeResponse::new(()), &HashSet::new())
                    .is_ok()
            );
        }

        // Scenario 9: Invalid URI paths are rejected with 404
        for path in ["/", "/v1/", "/v2", "/api", "/ws", "/index.html"] {
            let req_path = HandshakeRequest::builder().uri(path).body(()).unwrap();
            assert_eq!(
                validate_handshake(&req_path, HandshakeResponse::new(()), &allowed)
                    .unwrap_err()
                    .status(),
                StatusCode::NOT_FOUND
            );
        }
    }

    #[test]
    fn daemon_tokens_require_an_exact_match() {
        assert!(token_matches("secret", "secret"));
        assert!(!token_matches("secret", "Secret"));
        assert!(!token_matches("secret", "secret-extra"));
        assert!(!token_matches("secret-extra", "secret"));
        assert!(!token_matches("secret", ""));
        assert!(!token_matches("", "secret"));
        assert!(token_matches("", ""));
        assert!(!token_matches(
            "0e666721cc0140daa222d9dd3ea4e17e",
            "0E666721CC0140DAA222D9DD3EA4E17E"
        ));
        assert!(!token_matches(
            "0e666721cc0140daa222d9dd3ea4e17e",
            "0e666721cc0140daa222d9dd3ea4e17f"
        ));
    }

    #[test]
    fn replaced_runtime_ignores_late_events_from_the_old_generation() {
        let hub = Arc::new(Hub::default());
        let session_id = Uuid::new_v4();
        let old_runtime_id = Uuid::new_v4();
        let new_runtime_id = Uuid::new_v4();
        let (outgoing, events) = unbounded();
        hub.subscribe(&[], outgoing);

        hub.begin_runtime(session_id, old_runtime_id);
        let old_sink = hub.event_sink(session_id, old_runtime_id);
        old_sink
            .send(WireDriverEvent::new("old", serde_json::Value::Null))
            .unwrap();
        assert!(matches!(
            events.recv().unwrap(),
            ServerMessage::Event(event) if event.runtime_id == old_runtime_id
        ));

        hub.begin_runtime(session_id, new_runtime_id);
        old_sink
            .send(WireDriverEvent::new("stale", serde_json::Value::Null))
            .unwrap();
        hub.event_sink(session_id, new_runtime_id)
            .send(WireDriverEvent::new("new", serde_json::Value::Null))
            .unwrap();

        let ServerMessage::Event(event) = events.recv().unwrap() else {
            panic!("expected a daemon event");
        };
        assert_eq!(event.runtime_id, new_runtime_id);
        assert_eq!(event.sequence, 1);
        assert_eq!(event.event.kind, "new");
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn replay_cursor_from_an_old_daemon_epoch_does_not_hide_new_events() {
        let hub = Arc::new(Hub::default());
        let session_id = Uuid::new_v4();
        let runtime_id = Uuid::new_v4();
        hub.begin_runtime(session_id, runtime_id);
        hub.event_sink(session_id, runtime_id)
            .send(WireDriverEvent::new("new-daemon", serde_json::Value::Null))
            .unwrap();

        let (outgoing, events) = unbounded();
        hub.subscribe(
            &[ReplayCursor {
                session_id,
                runtime_id,
                epoch: Uuid::nil(),
                sequence: u64::MAX,
            }],
            outgoing,
        );

        let ServerMessage::Event(event) = events.recv().unwrap() else {
            panic!("expected the new daemon event to replay");
        };
        assert_eq!(event.epoch, hub.epoch);
        assert_eq!(event.sequence, 1);
    }

    struct BlockingProbeBackend {
        probe_started: Sender<()>,
        release_probe: Receiver<()>,
    }

    impl Backend for BlockingProbeBackend {
        fn handle(&self, request: Request, _: EventSink) -> anyhow::Result<ResponsePayload> {
            if matches!(request.command, Command::ProbeProvider { .. }) {
                self.probe_started.send(()).unwrap();
                self.release_probe.recv().unwrap();
            }
            Ok(ResponsePayload::Ack)
        }
    }

    #[test]
    fn slow_background_command_does_not_block_session_hydration() {
        let (outgoing, response_rx) = unbounded();
        let (probe_started, probe_started_rx) = bounded(1);
        let (release_probe, release_probe_rx) = bounded(1);
        let backend: Arc<dyn Backend> = Arc::new(BlockingProbeBackend {
            probe_started,
            release_probe: release_probe_rx,
        });
        let hub = Arc::new(Hub::default());
        let dispatcher = RequestDispatcher::new(backend, hub);

        let probe_id = Uuid::new_v4();
        dispatcher.dispatch(
            Request {
                request_id: probe_id,
                session_id: Uuid::nil(),
                runtime_id: Uuid::nil(),
                command: Command::ProbeProvider {
                    provider: crate::model::ProviderKind::Codex,
                    binary_override: None,
                    discover_models: false,
                    probe_version: false,
                },
            },
            outgoing.clone(),
            0,
        );
        probe_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();

        let hydration_id = Uuid::new_v4();
        dispatcher.dispatch(
            Request {
                request_id: hydration_id,
                session_id: Uuid::nil(),
                runtime_id: Uuid::nil(),
                command: Command::HydrateSession {
                    session_id: Uuid::new_v4(),
                },
            },
            outgoing,
            0,
        );
        assert!(matches!(
            response_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            ServerMessage::Response { request_id, .. } if request_id == hydration_id
        ));

        release_probe.send(()).unwrap();
        assert!(matches!(
            response_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            ServerMessage::Response { request_id, .. } if request_id == probe_id
        ));
    }

    struct RuntimeOrderingBackend {
        blocked_session_id: Uuid,
        handled: Sender<(Uuid, &'static str)>,
        release_start: Receiver<()>,
    }

    impl Backend for RuntimeOrderingBackend {
        fn handle(&self, request: Request, _: EventSink) -> anyhow::Result<ResponsePayload> {
            let command = match request.command {
                Command::Start { .. } => {
                    self.handled.send((request.session_id, "start")).unwrap();
                    if request.session_id == self.blocked_session_id {
                        self.release_start.recv().unwrap();
                    }
                    return Ok(ResponsePayload::Started {
                        supports_steer: true,
                    });
                }
                Command::Prompt { .. } => "prompt",
                Command::CloseSession => "close",
                _ => "other",
            };
            self.handled.send((request.session_id, command)).unwrap();
            Ok(ResponsePayload::Ack)
        }
    }

    #[test]
    fn runtime_commands_are_ordered_per_session_without_blocking_other_sessions() {
        let blocked_session_id = Uuid::new_v4();
        let blocked_runtime_id = Uuid::new_v4();
        let other_session_id = Uuid::new_v4();
        let other_runtime_id = Uuid::new_v4();
        let (handled, handled_rx) = unbounded();
        let (release_start, release_start_rx) = bounded(1);
        let dispatcher = RequestDispatcher::new(
            Arc::new(RuntimeOrderingBackend {
                blocked_session_id,
                handled,
                release_start: release_start_rx,
            }),
            Arc::new(Hub::default()),
        );
        let (start_outgoing, start_responses) = unbounded();
        let (second_client_outgoing, second_client_responses) = unbounded();
        let (other_outgoing, other_responses) = unbounded();

        let blocked_start_id = Uuid::new_v4();
        dispatcher.dispatch(
            Request {
                request_id: blocked_start_id,
                session_id: blocked_session_id,
                runtime_id: blocked_runtime_id,
                command: Command::Start {
                    options: test_start_options(),
                },
            },
            start_outgoing,
            0,
        );
        assert_eq!(
            handled_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            (blocked_session_id, "start")
        );

        let prompt_id = Uuid::new_v4();
        dispatcher.dispatch(
            Request {
                request_id: prompt_id,
                session_id: blocked_session_id,
                runtime_id: blocked_runtime_id,
                command: Command::Prompt {
                    prompt: "after start".into(),
                },
            },
            second_client_outgoing,
            0,
        );

        let other_start_id = Uuid::new_v4();
        dispatcher.dispatch(
            Request {
                request_id: other_start_id,
                session_id: other_session_id,
                runtime_id: other_runtime_id,
                command: Command::Start {
                    options: test_start_options(),
                },
            },
            other_outgoing.clone(),
            0,
        );
        assert_eq!(
            handled_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            (other_session_id, "start")
        );
        assert!(matches!(
            other_responses
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            ServerMessage::Response { request_id, .. } if request_id == other_start_id
        ));
        assert!(handled_rx.recv_timeout(Duration::from_millis(50)).is_err());

        release_start.send(()).unwrap();
        assert!(matches!(
            start_responses
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            ServerMessage::Response { request_id, .. } if request_id == blocked_start_id
        ));
        assert_eq!(
            handled_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            (blocked_session_id, "prompt")
        );
        assert!(matches!(
            second_client_responses
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            ServerMessage::Response { request_id, .. } if request_id == prompt_id
        ));

        let blocked_close_id = Uuid::new_v4();
        dispatcher.dispatch(
            Request {
                request_id: blocked_close_id,
                session_id: blocked_session_id,
                runtime_id: blocked_runtime_id,
                command: Command::CloseSession,
            },
            other_outgoing.clone(),
            0,
        );
        let other_close_id = Uuid::new_v4();
        dispatcher.dispatch(
            Request {
                request_id: other_close_id,
                session_id: other_session_id,
                runtime_id: other_runtime_id,
                command: Command::CloseSession,
            },
            other_outgoing,
            0,
        );
        let mut close_responses = [false; 2];
        for _ in 0..2 {
            let ServerMessage::Response { request_id, .. } = other_responses
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
            else {
                panic!("expected a close response");
            };
            if request_id == blocked_close_id {
                close_responses[0] = true;
            } else if request_id == other_close_id {
                close_responses[1] = true;
            }
        }
        assert_eq!(close_responses, [true, true]);
    }

    #[cfg(unix)]
    #[test]
    fn unix_wake_pipe_and_shutdown_wakes_are_event_driven() {
        let pipe = Arc::new(WakePipe::new().unwrap());
        let poll_ready = |pipe: &WakePipe| -> i32 {
            let mut pfd = libc::pollfd {
                fd: pipe.read_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe { libc::poll(&mut pfd, 1, 0) }
        };
        assert_eq!(poll_ready(&pipe), 0);

        let shutdown_wakes = ShutdownWakes::default();
        let ephemeral = Arc::new(WakePipe::new().unwrap());
        shutdown_wakes.register(&pipe);
        shutdown_wakes.register(&ephemeral);
        drop(ephemeral);

        shutdown_wakes.wake_all();
        assert_eq!(poll_ready(&pipe), 1);
        pipe.drain();
        assert_eq!(poll_ready(&pipe), 0);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = shutdown.clone();
        let server = std::thread::spawn(move || {
            serve(
                listener,
                "secret".into(),
                Arc::new(TaskStateBackend::default()),
                server_shutdown,
                ServerOptions {
                    allow_shutdown: true,
                    ..ServerOptions::default()
                },
            )
            .unwrap()
        });

        let source = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let observer = DaemonClient::connect(&address.to_string(), "secret".into()).unwrap();
        let observer_revisions = observer.subscribe_task_state();
        // Let both server threads settle into `poll(2)` before firing events.
        std::thread::sleep(Duration::from_millis(20));

        let session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        let session_id = session.id;
        source
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::SaveTaskState {
                    projects: Vec::new(),
                    live_session_ids: vec![session_id],
                    sessions: vec![session],
                },
            )
            .unwrap();
        assert_eq!(
            observer_revisions.recv_timeout(Duration::from_secs(1)),
            Ok(1)
        );

        let started = std::time::Instant::now();
        source.shutdown();
        server.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(SHUTDOWN_POLL_MS as u64),
            "shutdown should wake the listener via WakePipe without waiting for the fallback poll timeout"
        );
        drop(observer);
    }

    fn test_start_options() -> WireDriverStartOptions {
        WireDriverStartOptions {
            provider: "codex".into(),
            binary: PathBuf::from("codex"),
            cwd: PathBuf::from("."),
            mode: "fullAccess".into(),
            interaction_mode: "build".into(),
            model: None,
            reasoning_effort: None,
            service_tier: None,
            context_window: None,
            agent_preset: None,
            computer_use_enabled: false,
            provider_cursor: None,
        }
    }
}
