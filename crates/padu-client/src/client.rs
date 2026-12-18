use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::TcpStream;
#[cfg(unix)]
use std::os::fd::{AsRawFd as _, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use parking_lot::Mutex;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};
use uuid::Uuid;

use padu_protocol::MAX_WIRE_MESSAGE_BYTES;
use padu_protocol::{
    ClientMessage, Command, PROTOCOL_VERSION, ReplayCursor, Request, ResponseOutcome,
    ResponsePayload, RpcError, SequencedEvent, ServerMessage,
};

#[cfg(not(unix))]
const READ_POLL_INTERVAL: Duration = Duration::from_millis(25);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_BUFFERED_EVENTS_PER_RUNTIME: usize = 4096;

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

enum Outgoing {
    Message(ClientMessage),
    Shutdown,
}

struct ClientInner {
    outgoing: Sender<Outgoing>,
    #[cfg(unix)]
    wake: WakePipe,
    pending: Mutex<HashMap<Uuid, Sender<Result<ResponsePayload, RpcError>>>>,
    sessions: Mutex<HashMap<(Uuid, Uuid), Sender<SequencedEvent>>>,
    pending_events: Mutex<HashMap<(Uuid, Uuid), VecDeque<SequencedEvent>>>,
    task_state_subscribers: Mutex<Vec<Sender<u64>>>,
    card_updated_subscribers: Mutex<Vec<Sender<Uuid>>>,
    provider_install_subscribers:
        Mutex<Vec<Sender<(padu_protocol::model::ProviderKind, String, u8)>>>,
    provider_auth_url_subscribers: Mutex<Vec<Sender<(padu_protocol::model::ProviderKind, String)>>>,
    last_sequences: Mutex<HashMap<(Uuid, Uuid), LastSequence>>,
    disconnected: AtomicBool,
}

#[derive(Clone, Copy)]
struct LastSequence {
    epoch: Uuid,
    sequence: u64,
}

#[derive(Clone)]
pub struct DaemonClient {
    inner: Arc<ClientInner>,
}

impl DaemonClient {
    pub fn connect(address: &str, token: String) -> anyhow::Result<Self> {
        Self::connect_with_resume(address, token, Vec::new())
    }

    pub fn connect_with_resume(
        address: &str,
        token: String,
        resume_from: Vec<ReplayCursor>,
    ) -> anyhow::Result<Self> {
        let last_sequences = resume_from
            .iter()
            .map(|cursor| {
                (
                    (cursor.session_id, cursor.runtime_id),
                    LastSequence {
                        epoch: cursor.epoch,
                        sequence: cursor.sequence,
                    },
                )
            })
            .collect();
        let url = daemon_url(address)?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WIRE_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_WIRE_MESSAGE_BYTES));
        let (mut socket, _) =
            tungstenite::client::connect_with_config(url.as_str(), Some(config), 3)
                .context("could not connect to Padu daemon")?;
        set_client_read_timeout(&mut socket, Some(Duration::from_secs(5)))?;
        write_json(
            &mut socket,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                token,
                client_id: Uuid::new_v4(),
                resume_from,
            },
        )?;
        let hello = read_server_message(&mut socket)?;
        match hello {
            ServerMessage::Hello {
                protocol_version, ..
            } if protocol_version == PROTOCOL_VERSION => {}
            ServerMessage::Hello {
                protocol_version, ..
            } => bail!(
                "daemon protocol {protocol_version} does not match desktop protocol {PROTOCOL_VERSION}"
            ),
            ServerMessage::Rejected { message } => bail!("daemon rejected connection: {message}"),
            other => bail!("daemon sent an invalid handshake response: {other:?}"),
        }
        #[cfg(unix)]
        {
            set_client_read_timeout(&mut socket, None)?;
            set_client_nonblocking(&mut socket, true)?;
        }
        #[cfg(not(unix))]
        set_client_read_timeout(&mut socket, Some(READ_POLL_INTERVAL))?;

        let (outgoing, outgoing_rx) = unbounded();
        #[cfg(unix)]
        let wake = WakePipe::new().context("could not create daemon client wake pipe")?;
        let inner = Arc::new(ClientInner {
            outgoing,
            #[cfg(unix)]
            wake,
            pending: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            pending_events: Mutex::new(HashMap::new()),
            task_state_subscribers: Mutex::new(Vec::new()),
            card_updated_subscribers: Mutex::new(Vec::new()),
            provider_install_subscribers: Mutex::new(Vec::new()),
            provider_auth_url_subscribers: Mutex::new(Vec::new()),
            last_sequences: Mutex::new(last_sequences),
            disconnected: AtomicBool::new(false),
        });
        let thread_inner = inner.clone();
        std::thread::Builder::new()
            .name("padu-daemon-client".into())
            .spawn(move || run_client(socket, outgoing_rx, thread_inner))
            .context("could not start Padu daemon client thread")?;
        Ok(Self { inner })
    }

    pub fn subscribe(&self, session_id: Uuid, runtime_id: Uuid) -> Receiver<SequencedEvent> {
        let (events, receiver) = unbounded();
        let key = (session_id, runtime_id);
        let mut sessions = self.inner.sessions.lock();
        sessions.insert(key, events.clone());
        // Keep the subscription lock while draining the pre-subscription
        // replay queue. The socket thread takes these locks in the same order,
        // so a new live event cannot overtake older replayed events here.
        if let Some(buffered) = self.inner.pending_events.lock().remove(&key) {
            for event in buffered {
                let _ = events.send(event);
            }
        }
        receiver
    }

    /// Whether two handles send through the same WebSocket connection.
    ///
    /// The daemon supervisor publishes replacement clients after a managed
    /// restart. Runtime adapters use this identity check to ignore the
    /// subscription's initial snapshot and wait for an actual replacement.
    pub fn same_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn is_disconnected(&self) -> bool {
        self.inner.disconnected.load(Ordering::Acquire)
    }

    pub fn unsubscribe(&self, session_id: Uuid, runtime_id: Uuid) {
        self.inner.sessions.lock().remove(&(session_id, runtime_id));
    }

    pub fn subscribe_task_state(&self) -> Receiver<u64> {
        let (events, receiver) = unbounded();
        self.inner.task_state_subscribers.lock().push(events);
        receiver
    }

    pub fn subscribe_card_updated(&self) -> Receiver<Uuid> {
        let (events, receiver) = unbounded();
        self.inner.card_updated_subscribers.lock().push(events);
        receiver
    }

    pub fn subscribe_provider_install_progress(
        &self,
    ) -> Receiver<(padu_protocol::model::ProviderKind, String, u8)> {
        let (events, receiver) = unbounded();
        self.inner.provider_install_subscribers.lock().push(events);
        receiver
    }

    pub fn subscribe_provider_auth_url(
        &self,
    ) -> Receiver<(padu_protocol::model::ProviderKind, String)> {
        let (events, receiver) = unbounded();
        self.inner.provider_auth_url_subscribers.lock().push(events);
        receiver
    }

    pub fn request(
        &self,
        session_id: Uuid,
        runtime_id: Uuid,
        command: Command,
    ) -> anyhow::Result<ResponsePayload> {
        self.request_with_timeout(session_id, runtime_id, command, REQUEST_TIMEOUT)
    }

    /// Send a request with a caller-selected response timeout. Long-running
    /// maintenance operations such as provider installation should use this
    /// instead of extending the timeout for normal interactive commands.
    pub fn request_with_timeout(
        &self,
        session_id: Uuid,
        runtime_id: Uuid,
        command: Command,
        timeout: Duration,
    ) -> anyhow::Result<ResponsePayload> {
        if self.inner.disconnected.load(Ordering::Acquire) {
            bail!("Padu daemon is disconnected");
        }
        let request_id = Uuid::new_v4();
        let (response, response_rx) = bounded(1);
        self.inner.pending.lock().insert(request_id, response);
        let message = ClientMessage::Request(Request {
            request_id,
            session_id,
            runtime_id,
            command,
        });
        if self
            .inner
            .outgoing
            .send(Outgoing::Message(message))
            .is_err()
        {
            self.inner.pending.lock().remove(&request_id);
            bail!("Padu daemon connection is closed");
        }
        #[cfg(unix)]
        self.inner.wake.wake();
        match response_rx.recv_timeout(timeout) {
            Ok(Ok(payload)) => Ok(payload),
            Ok(Err(error)) => Err(anyhow!(error.message)),
            Err(error) => {
                self.inner.pending.lock().remove(&request_id);
                Err(anyhow!("timed out waiting for Padu daemon: {error}"))
            }
        }
    }

    pub fn notify(
        &self,
        session_id: Uuid,
        runtime_id: Uuid,
        command: Command,
    ) -> anyhow::Result<()> {
        if self.inner.disconnected.load(Ordering::Acquire) {
            bail!("Padu daemon is disconnected");
        }
        self.inner
            .outgoing
            .send(Outgoing::Message(ClientMessage::Request(Request {
                // The nil request id is reserved for fire-and-forget controls;
                // the daemon executes them in the runtime mailbox but does
                // not allocate or send a response.
                request_id: Uuid::nil(),
                session_id,
                runtime_id,
                command,
            })))
            .map_err(|_| anyhow!("Padu daemon connection is closed"))?;
        #[cfg(unix)]
        self.inner.wake.wake();
        Ok(())
    }

    pub fn last_sequences(&self) -> Vec<ReplayCursor> {
        self.inner
            .last_sequences
            .lock()
            .iter()
            .map(|(&(session_id, runtime_id), cursor)| ReplayCursor {
                session_id,
                runtime_id,
                epoch: cursor.epoch,
                sequence: cursor.sequence,
            })
            .collect()
    }

    pub fn shutdown(&self) {
        let _ = self.inner.outgoing.send(Outgoing::Shutdown);
        #[cfg(unix)]
        self.inner.wake.wake();
    }
}

fn daemon_url(address: &str) -> anyhow::Result<String> {
    let normalized = if address.starts_with("ws://") || address.starts_with("wss://") {
        address.to_owned()
    } else {
        format!("ws://{address}")
    };
    let mut url = url::Url::parse(&normalized).context("Padu daemon address is invalid")?;
    url.set_path("/v1");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.into())
}

fn run_client(
    mut socket: WebSocket<MaybeTlsStream<TcpStream>>,
    outgoing: Receiver<Outgoing>,
    inner: Arc<ClientInner>,
) {
    #[cfg(unix)]
    run_client_unix(&mut socket, &outgoing, &inner);
    #[cfg(not(unix))]
    run_client_polling(&mut socket, &outgoing, &inner);

    inner.disconnected.store(true, Ordering::Release);
    let pending = std::mem::take(&mut *inner.pending.lock());
    for (_, response) in pending {
        let _ = response.send(Err(RpcError {
            message: "Padu daemon disconnected".into(),
        }));
    }
    // Closing the desktop transport is not evidence that a daemon-owned
    // provider exited. Drop the subscription senders so runtime adapters can
    // hand off to a replacement client and ask the daemon whether the same
    // runtime still exists. Real provider exits arrive through the replayable
    // `processExited` event emitted by the daemon.
    drop(std::mem::take(&mut *inner.sessions.lock()));
    inner.task_state_subscribers.lock().clear();
    inner.card_updated_subscribers.lock().clear();
}

#[cfg(unix)]
fn run_client_unix(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    outgoing: &Receiver<Outgoing>,
    inner: &Arc<ClientInner>,
) {
    let Some(socket_fd) = client_raw_fd(socket) else {
        return;
    };
    let mut pending_frame: Option<Message> = None;
    let mut needs_flush = false;

    'connection: loop {
        // Drain wake signals before inspecting `outgoing` so any send occurring
        // after our check leaves a fresh byte in the pipe and wakes `poll`.
        inner.wake.drain();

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
                    match outgoing.try_recv() {
                        Ok(Outgoing::Message(message)) => {
                            let Ok(payload) = serde_json::to_string(&message) else {
                                break 'connection;
                            };
                            Some(Message::Text(payload.into()))
                        }
                        Ok(Outgoing::Shutdown) => {
                            if let Ok(payload) = serde_json::to_string(&ClientMessage::Shutdown) {
                                let _ = socket.write(Message::Text(payload.into()));
                                flush_for_shutdown(socket, socket_fd);
                            }
                            break 'connection;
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
                Ok(Message::Text(text)) => {
                    if !dispatch_server_text(text.as_ref(), inner) {
                        break 'connection;
                    }
                }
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
                Err(_) => break 'connection,
            }
        }

        if !needs_flush && (pending_frame.is_some() || !outgoing.is_empty()) {
            continue 'connection;
        }

        let mut poll_fds = [
            libc::pollfd {
                fd: socket_fd,
                events: libc::POLLIN | if needs_flush { libc::POLLOUT } else { 0 },
                revents: 0,
            },
            libc::pollfd {
                fd: inner.wake.read_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ready =
            unsafe { libc::poll(poll_fds.as_mut_ptr(), poll_fds.len() as libc::nfds_t, -1) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue 'connection;
            }
            break 'connection;
        }
        if (poll_fds[0].revents & (libc::POLLERR | libc::POLLNVAL)) != 0
            && (poll_fds[0].revents & libc::POLLIN) == 0
        {
            break 'connection;
        }
    }
}

#[cfg(unix)]
fn flush_for_shutdown(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, socket_fd: RawFd) {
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
fn run_client_polling(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    outgoing: &Receiver<Outgoing>,
    inner: &Arc<ClientInner>,
) {
    'connection: loop {
        while let Ok(message) = outgoing.try_recv() {
            match message {
                Outgoing::Message(message) => {
                    if write_json(socket, &message).is_err() {
                        break 'connection;
                    }
                }
                Outgoing::Shutdown => {
                    let _ = write_json(socket, &ClientMessage::Shutdown);
                    let _ = socket.flush();
                    break 'connection;
                }
            }
        }

        match socket.read() {
            Ok(Message::Text(text)) => {
                if !dispatch_server_text(text.as_ref(), inner) {
                    break 'connection;
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(Message::Ping(_)) => {
                let _ = socket.flush();
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error)) if retryable_io(&error) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => break,
            Err(_) => break,
        }
    }
}

fn dispatch_server_text(text: &str, inner: &Arc<ClientInner>) -> bool {
    let Ok(message) = serde_json::from_str::<ServerMessage>(text) else {
        return true;
    };
    match message {
        ServerMessage::Response {
            request_id,
            outcome,
        } => {
            if let Some(pending) = inner.pending.lock().remove(&request_id) {
                let result = match outcome {
                    ResponseOutcome::Ok { payload } => Ok(payload),
                    ResponseOutcome::Error { error } => Err(error),
                };
                let _ = pending.send(result);
            }
        }
        ServerMessage::Event(event) => {
            let should_deliver = {
                let mut sequences = inner.last_sequences.lock();
                let previous = sequences
                    .entry((event.session_id, event.runtime_id))
                    .or_insert(LastSequence {
                        epoch: event.epoch,
                        sequence: 0,
                    });
                if previous.epoch == event.epoch && event.sequence <= previous.sequence {
                    false
                } else {
                    previous.epoch = event.epoch;
                    previous.sequence = event.sequence;
                    true
                }
            };
            if should_deliver {
                let key = (event.session_id, event.runtime_id);
                let sessions = inner.sessions.lock();
                if let Some(events) = sessions.get(&key) {
                    let _ = events.send(event);
                } else {
                    let mut pending = inner.pending_events.lock();
                    let buffered = pending.entry(key).or_default();
                    buffered.push_back(event);
                    while buffered.len() > MAX_BUFFERED_EVENTS_PER_RUNTIME {
                        buffered.pop_front();
                    }
                }
            }
        }
        ServerMessage::TaskStateChanged { revision } => {
            inner
                .task_state_subscribers
                .lock()
                .retain(|subscriber| subscriber.send(revision).is_ok());
        }
        ServerMessage::ProviderInstallProgress {
            provider,
            phase,
            percent,
        } => {
            inner
                .provider_install_subscribers
                .lock()
                .retain(|subscriber| subscriber.send((provider, phase.clone(), percent)).is_ok());
        }
        ServerMessage::ProviderAuthUrl { provider, url } => {
            inner
                .provider_auth_url_subscribers
                .lock()
                .retain(|subscriber| subscriber.send((provider, url.clone())).is_ok());
        }
        ServerMessage::ShuttingDown => return false,
        ServerMessage::Hello { .. } | ServerMessage::Rejected { .. } => {}
        ServerMessage::TaskQueued { task_id, .. }
        | ServerMessage::WorkspaceStarted { task_id, .. }
        | ServerMessage::AgentCompleted { task_id, .. }
        | ServerMessage::CheckpointFailed { task_id, .. }
        | ServerMessage::CardUpdated { task_id, .. } => {
            inner
                .card_updated_subscribers
                .lock()
                .retain(|subscriber| subscriber.send(task_id).is_ok());
        }
        ServerMessage::RuleTriggered { .. }
        | ServerMessage::ApprovalRequested { .. }
        | ServerMessage::IssueCreated { .. }
        | ServerMessage::PrOpened { .. }
        | ServerMessage::PrMerged { .. }
        | ServerMessage::MrMerged { .. }
        | ServerMessage::IssueClosed { .. } => {}
    }
    true
}

#[cfg(unix)]
fn set_client_nonblocking(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    nonblocking: bool,
) -> io::Result<()> {
    match socket.get_mut() {
        MaybeTlsStream::Plain(stream) => stream.set_nonblocking(nonblocking),
        MaybeTlsStream::Rustls(stream) => stream.sock.set_nonblocking(nonblocking),
        #[allow(unreachable_patterns)]
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn client_raw_fd(socket: &WebSocket<MaybeTlsStream<TcpStream>>) -> Option<RawFd> {
    match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => Some(stream.as_raw_fd()),
        MaybeTlsStream::Rustls(stream) => Some(stream.sock.as_raw_fd()),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

fn set_client_read_timeout(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    timeout: Option<Duration>,
) -> io::Result<()> {
    match socket.get_mut() {
        MaybeTlsStream::Plain(stream) => stream.set_read_timeout(timeout),
        MaybeTlsStream::Rustls(stream) => stream.sock.set_read_timeout(timeout),
        #[allow(unreachable_patterns)]
        _ => Ok(()),
    }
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

fn write_json<S: io::Read + io::Write, T: serde::Serialize>(
    socket: &mut WebSocket<S>,
    value: &T,
) -> anyhow::Result<()> {
    let payload = serde_json::to_string(value)?;
    socket.send(Message::Text(payload.into()))?;
    Ok(())
}

fn read_server_message(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
) -> anyhow::Result<ServerMessage> {
    loop {
        match socket.read()? {
            Message::Text(text) => return Ok(serde_json::from_str(text.as_ref())?),
            Message::Ping(_) => socket.flush()?,
            Message::Close(_) => bail!("Padu daemon closed during handshake"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_endpoint_accepts_addresses_and_secure_urls() {
        assert_eq!(
            daemon_url("127.0.0.1:4312").unwrap(),
            "ws://127.0.0.1:4312/v1"
        );
        assert_eq!(
            daemon_url("wss://padu.example.test/old?ignored=1").unwrap(),
            "wss://padu.example.test/v1"
        );
    }
}
