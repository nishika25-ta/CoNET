use anyhow::{bail, Result};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use super::framing::{PacketReader, PacketWriter};
use super::handshake::host_handshake;
use super::usb_tether;
use crate::capture::rate_control::{Link, MIN_KBPS};
use crate::capture::{find_virtual_display, monitor_rect, virtual_display, VideoPacket};
use crate::input::spawn_cursor_tracker;
use crate::shared::{HostShared, LinkKind, SessionInfo};
use conet_common::input::{KeyEvent, PointerEvent};
use conet_common::protocol::{
    flags, msg_types, ClientHello, ControlMessage, CursorEvent, PacketHeader, ServerConfig, VideoCodec, BITRATE_AUTO,
    HEADER_SIZE,
};
use conet_common::DeviceSecret;

pub const DEFAULT_PORT: u16 = 59200;

/// Largest control or input packet accepted from the tablet. Anything bigger is a corrupt stream.
const MAX_CLIENT_PAYLOAD: usize = 64 * 1024;
/// The tablet sends a ping at least once a second; silence this long means the link is dead.
const CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(6);
/// Whole connection handshake, including the pause after a wrong PIN.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
/// Network connections allowed to sit in the handshake at once; extra ones are dropped immediately.
const MAX_PENDING_HANDSHAKES: usize = 8;
/// Pending network handshakes allowed per remote address, so one LAN device cannot take every slot.
const MAX_PENDING_PER_ADDRESS: usize = 2;
/// Separate slots for loopback (USB) handshakes: a LAN flood must never lock out the cable.
const MAX_PENDING_LOOPBACK: usize = 4;
/// A small kernel send buffer keeps stale video from queueing up on a slow Wi-Fi link.
const NETWORK_SEND_BUFFER: usize = 256 * 1024;
/// Highest bitrate the tablet may fix explicitly.
const MAX_MANUAL_KBPS: u32 = 150_000;

/// A connection that finished the handshake and is waiting to become the active session.
struct AuthedConn {
    reader: PacketReader<OwnedReadHalf>,
    writer: PacketWriter<OwnedWriteHalf>,
    hello: ClientHello,
    new_secret: Option<DeviceSecret>,
    peer: SocketAddr,
}

/// How long the tablet may stay disconnected before its monitor is detached from the desktop.
/// The tablet auto-reconnects after Wi-Fi blips, which should not reshuffle the user's windows.
const DETACH_GRACE: Duration = Duration::from_secs(4);

/// Bumped by every new session, so a pending detach knows a tablet came back meanwhile.
static SESSION_EPOCH: AtomicU64 = AtomicU64::new(0);

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Resets host state when a session ends for any reason, including being replaced.
struct SessionGuard {
    shared: Arc<HostShared>,
}

impl SessionGuard {
    fn new(shared: Arc<HostShared>) -> Self {
        Self { shared }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        let shared = &self.shared;
        shared.session_ended();
        shared.injector.lock().unwrap_or_else(|e| e.into_inner()).release_all();
        shared.keyboard.release_all();
        *shared.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if !shared.settings().auto_connect {
            shared.hold.store(true, Ordering::Relaxed);
        }
        let epoch = SESSION_EPOCH.load(Ordering::SeqCst);
        std::thread::spawn(move || {
            std::thread::sleep(DETACH_GRACE);
            virtual_display::detach_if(|| SESSION_EPOCH.load(Ordering::SeqCst) == epoch);
        });
    }
}

/// How long a replaced session gets to deliver `SessionTaken` before it is cut off.
const SESSION_TAKEN_GRACE: Duration = Duration::from_millis(300);

struct ActiveSession {
    task: JoinHandle<()>,
    client_id: conet_common::ClientId,
    ctrl_tx: mpsc::Sender<ControlMessage>,
}

pub struct TransportServer {
    listener: TcpListener,
    port: u16,
    shared: Arc<HostShared>,
}

impl TransportServer {
    /// Binds `preferred`, or any free port when Windows has reserved it (Hyper-V and WSL claim
    /// whole port ranges that change between boots). Wi-Fi tablets learn the real port from
    /// discovery and USB goes through `adb reverse`, so a fallback port still works.
    pub async fn bind(preferred: u16, shared: Arc<HostShared>) -> Result<Self> {
        let bind_host = std::env::var("CONET_BIND_ADDR").unwrap_or_else(|_| "0.0.0.0".to_string());
        let listener = match TcpListener::bind((bind_host.as_str(), preferred)).await {
            Ok(listener) => listener,
            Err(e) if preferred != 0 => {
                warn!("Port {preferred} is unavailable ({e}); using a free port instead");
                TcpListener::bind((bind_host.as_str(), 0)).await?
            }
            Err(e) => return Err(e.into()),
        };
        let port = listener.local_addr()?.port();
        info!("Transport server listening on {bind_host}:{port} (cable and Wi-Fi, always encrypted)");
        Ok(Self { listener, port, shared })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub async fn run(self, video_rx: mpsc::Receiver<VideoPacket>) -> Result<()> {
        let video_rx = Arc::new(Mutex::new(video_rx));

        let (conn_tx, mut conn_rx) = mpsc::channel::<AuthedConn>(4);
        tokio::spawn(accept_loop(self.listener, conn_tx, self.shared.clone()));

        let mut session: Option<ActiveSession> = None;
        loop {
            tokio::select! {
                conn = conn_rx.recv() => {
                    let Some(conn) = conn else { bail!("accept loop stopped") };
                    // An authenticated connection replaces the current session. From the same
                    // device it is a reconnect (for example after a Wi-Fi drop) and the old
                    // half-dead session must not block it. From another device, the old one is
                    // told first, so it stops reconnecting instead of taking the screen back.
                    if let Some(old) = session.take() {
                        info!("Replacing the existing session with a new connection from {}", conn.peer);
                        if old.client_id != conn.hello.client_id {
                            let by_device = conn.hello.device_name.clone();
                            if old.ctrl_tx.try_send(ControlMessage::SessionTaken { by_device }).is_ok() {
                                // Give the send loop a moment to put it on the wire.
                                let mut task = old.task;
                                if tokio::time::timeout(SESSION_TAKEN_GRACE, &mut task).await.is_err() {
                                    task.abort();
                                    let _ = task.await;
                                }
                            } else {
                                old.task.abort();
                                let _ = old.task.await;
                            }
                        } else {
                            old.task.abort();
                            let _ = old.task.await;
                        }
                    }
                    let client_id = conn.hello.client_id;
                    // Outgoing control packets (ServerConfig, Pong, PairingComplete, SessionTaken).
                    let (ctrl_tx, ctrl_rx) = mpsc::channel::<ControlMessage>(16);
                    let task = tokio::spawn(run_session(conn, self.shared.clone(), video_rx.clone(), ctrl_tx.clone(), ctrl_rx));
                    session = Some(ActiveSession { task, client_id, ctrl_tx });
                }
                _ = self.shared.disconnect.notified() => {
                    if let Some(old) = session.take() {
                        info!("Disconnected from the CoNET window");
                        let mut task = old.task;
                        let told = old.ctrl_tx.try_send(ControlMessage::SessionPaused).is_ok();
                        if !told || tokio::time::timeout(SESSION_TAKEN_GRACE, &mut task).await.is_err() {
                            task.abort();
                            let _ = task.await;
                        }
                    }
                }
                _ = async { if let Some(s) = session.as_mut() { let _ = (&mut s.task).await; } }, if session.is_some() => {
                    session = None;
                }
            }
        }
    }
}

/// Accepts connections and authenticates each on its own task, so a stalled or hostile
/// connection can neither block a real tablet nor hold the active session.
async fn accept_loop(listener: TcpListener, ready: mpsc::Sender<AuthedConn>, shared: Arc<HostShared>) {
    let limits = HandshakeLimits::new();
    let host_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    loop {
        let (socket, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                warn!("accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Disconnected by the user: nothing gets in until Connect is pressed.
        if shared.hold.load(Ordering::Relaxed) {
            continue;
        }
        let Some(permit) = limits.admit(peer.ip()) else {
            debug!("Too many pending handshakes; dropping connection from {peer}");
            continue;
        };
        tune_socket(&socket, peer);

        let (ready, shared, host_name) = (ready.clone(), shared.clone(), host_name.clone());
        tokio::spawn(async move {
            let _permit = permit;
            info!("Connection from {peer}");
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, authenticate(socket, peer, &shared, &host_name)).await {
                Ok(Ok(conn)) => {
                    let _ = ready.send(conn).await;
                }
                Ok(Err(e)) => warn!("Connection from {peer} rejected: {e:#}"),
                Err(_) => warn!("Connection from {peer} timed out during the handshake"),
            }
        });
    }
}

type PerAddressMap = Arc<std::sync::Mutex<HashMap<IpAddr, usize>>>;

/// Admission control for connections that have not authenticated yet. An unauthenticated peer
/// can hold a slot for the whole handshake timeout, so without limits a single LAN device could
/// open a handful of idle sockets and keep every real tablet (USB included) from connecting.
struct HandshakeLimits {
    network: Arc<Semaphore>,
    loopback: Arc<Semaphore>,
    per_address: PerAddressMap,
}

/// Holds a handshake slot; releases it (and the per-address count) on drop.
struct HandshakePermit {
    _slot: OwnedSemaphorePermit,
    address: Option<(IpAddr, PerAddressMap)>,
}

impl Drop for HandshakePermit {
    fn drop(&mut self) {
        if let Some((ip, map)) = self.address.take() {
            let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = map.get_mut(&ip) {
                *n -= 1;
                if *n == 0 {
                    map.remove(&ip);
                }
            }
        }
    }
}

impl HandshakeLimits {
    fn new() -> Self {
        Self {
            network: Arc::new(Semaphore::new(MAX_PENDING_HANDSHAKES)),
            loopback: Arc::new(Semaphore::new(MAX_PENDING_LOOPBACK)),
            per_address: Arc::default(),
        }
    }

    fn admit(&self, ip: IpAddr) -> Option<HandshakePermit> {
        if ip.is_loopback() {
            let slot = self.loopback.clone().try_acquire_owned().ok()?;
            return Some(HandshakePermit { _slot: slot, address: None });
        }
        let mut map = self.per_address.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&ip).copied().unwrap_or(0) >= MAX_PENDING_PER_ADDRESS {
            return None;
        }
        let slot = self.network.clone().try_acquire_owned().ok()?;
        *map.entry(ip).or_insert(0) += 1;
        Some(HandshakePermit { _slot: slot, address: Some((ip, self.per_address.clone())) })
    }
}

fn tune_socket(socket: &TcpStream, peer: SocketAddr) {
    let _ = socket.set_nodelay(true);
    let sock = socket2::SockRef::from(socket);
    // Also for USB (`adb reverse` arrives from loopback): the adb pipe is much slower than
    // loopback, and an auto-tuned multi-MB buffer would hide seconds of stale video from the
    // congestion control, which only reacts once the send queue backs up.
    let _ = sock.set_send_buffer_size(NETWORK_SEND_BUFFER);
    if peer.ip().is_loopback() {
        return;
    }
    // Backstop for the application-level idle timeout.
    let keepalive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(5)).with_interval(Duration::from_secs(2));
    let _ = sock.set_tcp_keepalive(&keepalive);
}

async fn authenticate(socket: TcpStream, peer: SocketAddr, shared: &HostShared, host_name: &str) -> Result<AuthedConn> {
    let (read_half, mut write_half) = socket.into_split();
    let mut reader = PacketReader::new(read_half, None);
    let mut established = host_handshake(&mut reader, &mut write_half, &shared.pairing, host_name).await?;
    let (sealer, opener) = match established.secure.take() {
        Some((sealer, opener)) => (Some(sealer), Some(opener)),
        None => (None, None),
    };
    reader.set_opener(opener);
    Ok(AuthedConn {
        reader,
        writer: PacketWriter::new(write_half, sealer),
        hello: established.hello,
        new_secret: established.new_secret,
        peer,
    })
}

/// Runs one tablet session until the link drops or the session is replaced.
async fn run_session(
    conn: AuthedConn,
    shared: Arc<HostShared>,
    video_rx: Arc<Mutex<mpsc::Receiver<VideoPacket>>>,
    ctrl_tx: mpsc::Sender<ControlMessage>,
    ctrl_rx: mpsc::Receiver<ControlMessage>,
) {
    let AuthedConn { reader, writer, hello, new_secret, peer } = conn;
    let link_kind = if usb_tether::is_usb_tether_peer(peer.ip()) {
        LinkKind::UsbTether
    } else {
        LinkKind::Wifi
    };
    SESSION_EPOCH.fetch_add(1, Ordering::SeqCst);
    let _guard = SessionGuard::new(shared.clone());
    info!("Android client '{}' connected from {peer} via {:?}", hello.device_name, link_kind);

    let attach_shared = shared.clone();
    let panel_hz = session_hz(shared.settings().fps, hello.max_refresh_rate);
    shared.panel_hz.store(hello.max_refresh_rate, Ordering::Relaxed);
    let (panel_w, panel_h) = ( hello.screen_width, hello.screen_height);
    let _ = tokio::task::spawn_blocking(move || show_tablet_display(&attach_shared, panel_hz, panel_w, panel_h)).await;

    // Drain any stale video packets so the newly connected client receives zero queue lag
    {
        let mut rx = video_rx.lock().await;
        while rx.try_recv().is_ok() {}
    }

    *shared.session.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(SessionInfo { device_name: hello.device_name.clone(), link: link_kind, client_id: hello.client_id });

    // Latest-only watch channel for decoupled hardware cursor updates: stale positions are
    // overwritten in place rather than piling up in a FIFO queue during brief link stalls.
    let (cursor_tx, cursor_rx) = watch::channel::<Option<CursorEvent>>(None);

    let _cursor_task = AbortOnDrop(spawn_cursor_tracker(shared.clone(), cursor_tx));
    let mut rx_task = AbortOnDrop(tokio::spawn(receive_loop(reader, shared.clone(), ctrl_tx, hello, new_secret, link_kind)));
    let mut tx_task = AbortOnDrop(tokio::spawn(send_loop(writer, shared.clone(), video_rx, ctrl_rx, cursor_rx)));

    tokio::select! {
        _ = &mut rx_task.0 => info!("Client receiver task ended (client disconnected)"),
        _ = &mut tx_task.0 => info!("Client sender task ended"),
    }
}

/// Puts the tablet's monitor back on the desktop and records its (new) geometry.
fn show_tablet_display(shared: &HostShared, panel_hz: u32, panel_w: u32, panel_h: u32) {
    if !virtual_display::attach(panel_hz, panel_w, panel_h) {
        return;
    }
    match find_virtual_display(Duration::from_secs(3)) {
        Some(info) => *shared.display.lock().unwrap_or_else(|e| e.into_inner()) = info,
        None => warn!("Tablet display attached but Windows has not listed it yet"),
    }
}

/// Applies the tablet's capabilities and returns the stream configuration to confirm to it.
/// Keep automatic sessions at 60 Hz. Explicit choices still respect the tablet's limit.
fn session_hz(chosen: u32, tablet: u32) -> u32 {
    (if chosen == 0 { 60 } else { chosen }).min(tablet)
}

fn apply_hello(shared: &HostShared, hello: &ClientHello, link_kind: LinkKind) -> ServerConfig {
    info!(
        "Handshake verified for '{}' ({}x{} @ {}Hz, max pixel rate: {} Mpx/s, stylus: {})",
        hello.device_name,
        hello.screen_width,
        hello.screen_height,
        hello.max_refresh_rate,
        hello.max_decoding_pixel_rate / 1_000_000,
        hello.supports_stylus
    );

    // Displays may have been rearranged since startup.
    let active_disp = {
        let mut d = shared.display.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(fresh) = monitor_rect(d.hmonitor, d.refresh_hz) {
            *d = fresh;
        }
        *d
    };

    // Stream at the rate the virtual monitor runs at (the tablet's panel rate), so frames are
    // produced on the same clock the panel refreshes on.
    shared.target_fps.store(active_disp.stream_fps(), Ordering::Relaxed);

    let tablet_ratio = hello.screen_width as f32 / hello.screen_height.max(1) as f32;
    let current_ratio = active_disp.width as f32 / active_disp.height.max(1) as f32;
    if (tablet_ratio - current_ratio).abs() < 0.05 {
        info!(
            "Display Aspect Ratio Match: Tablet {:.3} ({}x{}) vs Host Monitor {:.3} ({}x{}). Razor-sharp 1:1 pixel rendering with zero letterboxing.",
            tablet_ratio, hello.screen_width, hello.screen_height, current_ratio, active_disp.width, active_disp.height
        );
    } else {
        warn!(
            "Display Aspect Ratio Mismatch: Tablet {:.3} ({}x{}) vs Host Monitor {:.3} ({}x{}).",
            tablet_ratio, hello.screen_width, hello.screen_height, current_ratio, active_disp.width, active_disp.height
        );
    }

    {
        let mut inj = shared.injector.lock().unwrap_or_else(|e| e.into_inner());
        inj.set_monitor_rect(active_disp.left, active_disp.top, active_disp.width, active_disp.height);
        inj.set_tablet_resolution(hello.screen_width, hello.screen_height);
    }

    let chosen_codec = if hello.supported_codecs.contains(&VideoCodec::Hevc) && crate::capture::supports_hardware_hevc() {
        info!("Negotiated HEVC / H.265 hardware video codec for client '{}'", hello.device_name);
        VideoCodec::Hevc
    } else {
        info!("Negotiated H.264 hardware video codec for client '{}'", hello.device_name);
        VideoCodec::H264
    };
    *shared.active_codec.lock().unwrap_or_else(|e| e.into_inner()) = chosen_codec;

    // Start from the chosen bitrate, not wherever adaptive bitrate left the previous session: a
    // link that dies looks congested for seconds before it times out, which used to throttle
    // the stream to its floor and leave the next session blurry and stuttering while it climbed
    // back up.
    let link = match link_kind {
        LinkKind::UsbTether => Link::Usb,
        LinkKind::Wifi => Link::Network,
    };
    let start = shared.start_session_bitrate(link);
    info!(
        "Session bitrate: {} up to {} kbps over {:?}, starting at {start} kbps",
        if shared.bitrate_is_auto() { "auto" } else { "fixed" },
        shared.chosen_bitrate_kbps.load(Ordering::Relaxed),
        link
    );

    stream_config(shared, &active_disp, chosen_codec)
}

fn stream_config(shared: &HostShared, display: &crate::capture::ActiveDisplayInfo, codec: VideoCodec) -> ServerConfig {
    let (w, h) = display.stream_size();
    ServerConfig {
        stream_width: w,
        stream_height: h,
        target_fps: shared.target_fps.load(Ordering::Relaxed),
        codec,
        bitrate_kbps: shared.target_bitrate_kbps.load(Ordering::Relaxed),
        intra_refresh_interval: 120,
    }
}

/// Task 1: Receiver (Touch, Stylus, Heartbeat)
async fn receive_loop(
    mut reader: PacketReader<OwnedReadHalf>,
    shared: Arc<HostShared>,
    ctrl_tx: mpsc::Sender<ControlMessage>,
    hello: ClientHello,
    new_secret: Option<DeviceSecret>,
    link_kind: LinkKind,
) {
    let mut events: Vec<PointerEvent> = Vec::with_capacity(256);

    if let Some(device_secret) = new_secret {
        let _ = ctrl_tx.send(ControlMessage::PairingComplete { device_secret }).await;
    }
    let config = apply_hello(&shared, &hello, link_kind);
    let _ = ctrl_tx.send(ControlMessage::ServerConfig(config)).await;
    shared.request_idr.store(true, Ordering::Relaxed);
    shared.session_began();

    loop {
        let header = match reader.read(CLIENT_IDLE_TIMEOUT, MAX_CLIENT_PAYLOAD).await {
            Ok(h) => h,
            Err(e) => {
                warn!("Client link closed: {e:#}");
                break;
            }
        };
        let payload: &[u8] = &reader.payload;

        match header.msg_type {
            msg_types::CONTROL => {
                let Ok(ctrl) = bincode::deserialize::<ControlMessage>(payload) else {
                    continue;
                };
                let reply = match ctrl {
                    ControlMessage::UpdateStreamSettings(update) => {
                        info!("Received runtime stream settings update from tablet: {:?}", update);
                        // The stream rate is the monitor's rate (see `display_hz_for`): switch the
                        // virtual monitor first, off the async threads since it reconfigures the display.
                        if let Some(fps) = update.target_fps {
                            let fps = fps.clamp(30, 144);
                            let current_hz = shared.display.lock().unwrap_or_else(|e| e.into_inner()).refresh_hz;
                            if virtual_display::display_hz_for(fps) != current_hz {
                                let display_shared = shared.clone();
                                let (panel_w, panel_h) = (hello.screen_width, hello.screen_height);
                                let _ = tokio::task::spawn_blocking(move || show_tablet_display(&display_shared, fps, panel_w, panel_h)).await;
                            }
                        }
                        let mut d = shared.display.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(fresh) = monitor_rect(d.hmonitor, d.refresh_hz) {
                            *d = fresh;
                        }
                        if let Some(fps) = update.target_fps {
                            let clamped_fps = fps.clamp(30, 144);
                            d.refresh_hz = clamped_fps;
                            shared.target_fps.store(clamped_fps, Ordering::Relaxed);
                        }
                        drop(d);
                        let link = match link_kind {
                            LinkKind::UsbTether => Link::Usb,
                            LinkKind::Wifi => Link::Network,
                        };
                        match update.bitrate_kbps {
                            Some(BITRATE_AUTO) => shared.choose_auto_bitrate(),
                            Some(kbps) => shared.choose_bitrate_kbps(kbps.clamp(MIN_KBPS, MAX_MANUAL_KBPS)),
                            None => {}
                        }
                        // In auto mode the ceiling follows the new rate (a no-op when fixed).
                        if update.target_fps.is_some() {
                            shared.stream_rate_changed(link);
                        }
                        shared.remember_stream_choice(update.target_fps, update.bitrate_kbps);
                        let d = *shared.display.lock().unwrap_or_else(|e| e.into_inner());
                        shared.reconfigure_encoder.store(true, Ordering::Relaxed);
                        shared.request_idr.store(true, Ordering::Relaxed);

                        let codec = *shared.active_codec.lock().unwrap_or_else(|e| e.into_inner());
                        Some(ControlMessage::ServerConfig(stream_config(&shared, &d, codec)))
                    }
                    ControlMessage::KeyframeRequest => {
                        info!("Tablet requested immediate IDR keyframe");
                        shared.request_idr.store(true, Ordering::Relaxed);
                        None
                    }
                    ControlMessage::Ping { send_timestamp_us } => Some(ControlMessage::Pong { send_timestamp_us }),
                    _ => None,
                };

                if let Some(msg) = reply {
                    let _ = ctrl_tx.send(msg).await;
                }
            }
            msg_types::INPUT_BATCH => {
                let event_size = std::mem::size_of::<PointerEvent>();
                if !payload.len().is_multiple_of(event_size) {
                    warn!("Malformed input batch of {} bytes", payload.len());
                    continue;
                }
                let event_count = payload.len() / event_size;
                const MAX_POINTER_BATCH_EVENTS: usize = 256;
                if event_count > MAX_POINTER_BATCH_EVENTS {
                    warn!(
                        "Input batch contains {} events exceeding limit of {}; dropped to prevent injection starvation",
                        event_count, MAX_POINTER_BATCH_EVENTS
                    );
                    continue;
                }
                // The payload buffer has no alignment guarantee, so decode each event unaligned.
                if !shared.settings().input {
                    continue;
                }
                events.clear();
                events.extend(payload.chunks_exact(event_size).map(bytemuck::pod_read_unaligned::<PointerEvent>));
                let started = std::time::Instant::now();
                shared.injector.lock().unwrap_or_else(|e| e.into_inner()).process_batch(&events);
                shared.stats.record_input(events.len(), started.elapsed());
            }
            msg_types::KEY_EVENT => {
                let key_size = std::mem::size_of::<KeyEvent>();
                if payload.len() != key_size {
                    warn!("Malformed key event of {} bytes (expected {})", payload.len(), key_size);
                    continue;
                }
                let key_event = bytemuck::pod_read_unaligned::<KeyEvent>(&payload[..key_size]);
                if shared.settings().input {
                    shared.keyboard.inject(&key_event);
                }
            }
            _ => {}
        }
    }
    // Teardown (lifting held pen/keys, clearing state) happens in `SessionGuard`.
}

async fn send_control(
    writer: &mut PacketWriter<OwnedWriteHalf>,
    seq: &mut u32,
    msg: &ControlMessage,
) -> std::io::Result<()> {
    let bytes = bincode::serialize(msg).map_err(std::io::Error::other)?;
    let hdr = PacketHeader::new(msg_types::CONTROL, flags::NONE, 0, *seq, bytes.len() as u32, 0);
    *seq = seq.wrapping_add(1);
    writer.send(hdr, &bytes).await
}

/// Task 2: Video stream transmitter (raw NAL payload)
async fn send_loop(
    mut writer: PacketWriter<OwnedWriteHalf>,
    shared: Arc<HostShared>,
    video_rx: Arc<Mutex<mpsc::Receiver<VideoPacket>>>,
    mut ctrl_rx: mpsc::Receiver<ControlMessage>,
    mut cursor_rx: watch::Receiver<Option<CursorEvent>>,
) {
    let mut frame_seq = 0u32;
    let mut cursor_seq = 0u32;
    let mut ctrl_seq = 0u32;
    let mut video_rx = video_rx.lock_owned().await;

    // Step 1: Deliver the pairing secret (if any) and the initial ServerConfig before any video.
    let initial_config = loop {
        let Some(msg) = ctrl_rx.recv().await else { return };
        if let Err(e) = send_control(&mut writer, &mut ctrl_seq, &msg).await {
            warn!("Failed to write initial control message: {e}");
            return;
        }
        if let ControlMessage::ServerConfig(cfg) = msg {
            break cfg;
        }
    };

    // Step 2: Send cached IDR keyframe if available *and* its codec & resolution match the
    // negotiated stream so a newly connected tablet gets an instant picture without codec mismatch.
    let cached = shared.latest_idr.lock().ok().and_then(|g| g.clone());
    if let Some(idr) = cached.filter(|c| {
        c.codec == initial_config.codec
            && c.width == initial_config.stream_width
            && c.height == initial_config.stream_height
    }) {
        let mut flag = flags::KEYFRAME;
        if idr.packet.is_config {
            flag |= flags::CONFIG;
        }
        let header = PacketHeader::new(
            msg_types::VIDEO_RAW,
            flag,
            0,
            frame_seq,
            idr.packet.data.len() as u32,
            idr.packet.pts_us,
        );
        frame_seq = frame_seq.wrapping_add(1);
        if writer.send(header, &idr.packet.data).await.is_ok() {
            info!("Sent immediate cached IDR keyframe ({} bytes) on client connect", idr.packet.data.len());
        }
    }

    // What the tablet was last told: its decoder's codec and the stream rate.
    let mut announced_codec = initial_config.codec;
    let mut announced_fps = initial_config.target_fps;

    loop {
        tokio::select! {
            biased;

            // Priority 1: control messages (ServerConfig, Pong, SessionTaken)
            Some(msg) = ctrl_rx.recv() => {
                if let ControlMessage::ServerConfig(cfg) = &msg {
                    announced_codec = cfg.codec;
                    announced_fps = cfg.target_fps;
                }
                let end_session = matches!(msg, ControlMessage::SessionTaken { .. } | ControlMessage::SessionPaused);
                if let Err(e) = send_control(&mut writer, &mut ctrl_seq, &msg).await {
                    warn!("Error writing control packet: {}", e);
                    break;
                }
                if end_session {
                    break;
                }
            }

            // Priority 2: Decoupled Hardware Cursor Updates (latest-only, zero queue lag)
            Ok(()) = cursor_rx.changed() => {
                let Some(cursor_evt) = *cursor_rx.borrow_and_update() else {
                    continue;
                };
                let payload = cursor_evt.to_bytes();
                let hdr = PacketHeader::new(
                    msg_types::CURSOR_EVENT,
                    flags::NONE,
                    0,
                    cursor_seq,
                    payload.len() as u32,
                    0,
                );
                cursor_seq = cursor_seq.wrapping_add(1);
                if let Err(e) = writer.send(hdr, &payload).await {
                    warn!("Error writing cursor packet: {}", e);
                    break;
                }
            }

            // Priority 3: Video stream transmitter
            frame_opt = video_rx.recv() => {
                let Some(pkt) = frame_opt else {
                    error!("Capture pipeline closed the video channel");
                    break;
                };

                // The encoder fell back to another codec after the handshake: have the tablet
                // rebuild its decoder, then give it a keyframe to start from.
                let codec = *shared.active_codec.lock().unwrap_or_else(|e| e.into_inner());
                let fps = shared.target_fps.load(Ordering::Relaxed);
                if codec != announced_codec || fps != announced_fps {
                    let display = *shared.display.lock().unwrap_or_else(|e| e.into_inner());
                    let msg = ControlMessage::ServerConfig(stream_config(&shared, &display, codec));
                    if let Err(e) = send_control(&mut writer, &mut ctrl_seq, &msg).await {
                        warn!("Error announcing the codec change: {}", e);
                        break;
                    }
                    announced_fps = fps;
                    if codec != announced_codec {
                        info!("Told the tablet to decode {codec:?} instead of {announced_codec:?}");
                        announced_codec = codec;
                        shared.request_idr.store(true, Ordering::Relaxed);
                    }
                }

                let mut flag = flags::NONE;
                if pkt.is_config {
                    flag |= flags::CONFIG;
                }
                if pkt.is_keyframe {
                    flag |= flags::KEYFRAME;
                }

                let header = PacketHeader::new(
                    msg_types::VIDEO_RAW,
                    flag,
                    0,
                    frame_seq,
                    pkt.data.len() as u32,
                    pkt.pts_us,
                );

                if let Err(e) = writer.send(header, &pkt.data).await {
                    warn!("Error writing video frame: {}", e);
                    break;
                }
                shared.stats.record_sent(pkt.data.len() + HEADER_SIZE, pkt.captured_at.elapsed());
                frame_seq = frame_seq.wrapping_add(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_lan_address_cannot_take_every_handshake_slot() {
        let limits = HandshakeLimits::new();
        let attacker: IpAddr = "192.168.1.66".parse().unwrap();
        let held: Vec<_> = (0..MAX_PENDING_PER_ADDRESS).map(|_| limits.admit(attacker).expect("first slots")).collect();
        assert!(limits.admit(attacker).is_none(), "per-address cap");
        // Another device on the network and the USB cable still get in.
        assert!(limits.admit("192.168.1.20".parse().unwrap()).is_some());
        assert!(limits.admit("127.0.0.1".parse().unwrap()).is_some());
        drop(held);
        assert!(limits.admit(attacker).is_some(), "slots are returned when a handshake ends");
    }

    #[test]
    fn a_lan_flood_never_blocks_usb() {
        let limits = HandshakeLimits::new();
        let flood: Vec<_> = (0..64u8)
            .filter_map(|i| limits.admit(IpAddr::from([10, 0, i / 2, i])))
            .collect();
        assert_eq!(flood.len(), MAX_PENDING_HANDSHAKES, "network slots are bounded");
        assert!(limits.admit("10.9.9.9".parse().unwrap()).is_none());
        let usb: Vec<_> = (0..MAX_PENDING_LOOPBACK).map(|_| limits.admit("127.0.0.1".parse().unwrap())).collect();
        assert!(usb.iter().all(Option::is_some), "loopback has its own slots");
        drop(flood);
        assert!(limits.per_address.lock().unwrap().is_empty(), "no per-address entries leak");
    }

    #[tokio::test]
    async fn loopback_sockets_get_the_small_send_buffer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (server, peer) = listener.accept().await.unwrap();
        assert!(peer.ip().is_loopback());
        tune_socket(&server, peer);
        let size = socket2::SockRef::from(&server).send_buffer_size().unwrap();
        assert!(size <= 2 * NETWORK_SEND_BUFFER, "send buffer {size} not capped");
        assert!(server.nodelay().unwrap());
        drop(client);
    }

    // ---- whole sessions over real sockets, as a tablet sees them ----

    use conet_common::protocol::{AuthMode, AuthRejectReason};
    use conet_common::{transcript, PakeClient, Role, CLIENT_ID_LEN};

    const TABLET: [u8; CLIENT_ID_LEN] = [7; CLIENT_ID_LEN];

    struct Tablet {
        reader: PacketReader<OwnedReadHalf>,
        writer: PacketWriter<OwnedWriteHalf>,
        seq: u32,
    }

    impl Tablet {
        async fn recv(&mut self) -> Result<ControlMessage> {
            loop {
                let h = self.reader.read(Duration::from_secs(3), 1 << 20).await?;
                if h.msg_type == msg_types::CONTROL {
                    return Ok(bincode::deserialize(&self.reader.payload)?);
                }
            }
        }
        async fn send(&mut self, msg: &ControlMessage) -> Result<()> {
            let bytes = bincode::serialize(msg)?;
            let hdr = PacketHeader::new(msg_types::CONTROL, flags::NONE, 0, self.seq, bytes.len() as u32, 0);
            self.seq += 1;
            Ok(self.writer.send(hdr, &bytes).await?)
        }
        /// Connects and authenticates; the error names the host's reason when it refused.
        async fn connect(port: u16, mode: AuthMode, password: &[u8]) -> Result<Self> {
            let (r, w) = TcpStream::connect(("127.0.0.1", port)).await?.into_split();
            let mut t = Tablet { reader: PacketReader::new(r, None), writer: PacketWriter::new(w, None), seq: 0 };
            let hello = ClientHello {
                device_name: "Pad".into(),
                screen_width: 2880,
                screen_height: 1800,
                max_refresh_rate: 144,
                max_decoding_pixel_rate: 0,
                dpi: 300,
                supported_codecs: vec![VideoCodec::H264],
                supports_stylus: true,
                client_id: TABLET,
            };
            t.send(&ControlMessage::ClientHello(hello)).await?;
            let ControlMessage::HelloAck(ack) = t.recv().await? else { bail!("no ack") };
            assert_eq!(ack.auth, conet_common::protocol::AuthPolicy::PasswordRequired, "loopback gets no shortcut");
            let (pake, msg) = PakeClient::start(password, &ack.host_id);
            t.send(&ControlMessage::AuthStart { mode, spake_msg: msg.clone() }).await?;
            let spake_msg = match t.recv().await? {
                ControlMessage::AuthReply { spake_msg } => spake_msg,
                ControlMessage::AuthReject(why) => bail!("{why:?}"),
                _ => bail!("unexpected"),
            };
            let key = pake.finish(&spake_msg)?;
            let tr = transcript(&TABLET, &ack.host_id, &msg, &spake_msg);
            t.send(&ControlMessage::AuthConfirm { confirm: key.confirmation(Role::Client, &tr) }).await?;
            match t.recv().await? {
                ControlMessage::AuthAccept { confirm } => assert!(key.verify(Role::Host, &tr, &confirm)),
                ControlMessage::AuthReject(why) => bail!("{why:?}"),
                _ => bail!("unexpected"),
            }
            let (sealer, opener) = key.into_channel(Role::Client, &tr);
            t.reader.set_opener(Some(opener));
            t.writer = PacketWriter::new(t.writer.into_inner(), Some(sealer));
            t.seq = 0;
            Ok(t)
        }
    }

    #[test]
    fn a_session_runs_at_60_hz_unless_the_user_chose_another_rate() {
        assert_eq!(session_hz(0, 144), 60);
        assert_eq!(session_hz(144, 144), 144);
        assert_eq!(session_hz(144, 90), 90);
        assert_eq!(session_hz(0, 48), 48);
    }

    async fn start() -> (Arc<HostShared>, u16, mpsc::Sender<VideoPacket>) {
        std::env::set_var("CONET_NO_DISPLAY_CHANGES", "1");
        let display = crate::capture::ActiveDisplayInfo { hmonitor: 0, left: 0, top: 0, width: 2880, height: 1800, refresh_hz: 144 };
        let injector = crate::input::PointerInjector::new(2880, 1800).unwrap();
        let pairing = Arc::new(crate::transport::PairingStore::load(None));
        let shared = Arc::new(HostShared::with_pairing(injector, display, pairing));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel(4);
        tokio::spawn(TransportServer { listener, port, shared: shared.clone() }.run(rx));
        (shared, port, tx)
    }

    async fn until(what: &str, mut ok: impl FnMut() -> bool) {
        for _ in 0..200 {
            if ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never happened: {what}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_tablet_pairs_once_then_returns_by_itself() {
        let (shared, port, _tx) = start().await;
        let closed = Tablet::connect(port, AuthMode::Pair, shared.pairing.pin().as_bytes()).await.err().unwrap();
        assert_eq!(closed.to_string(), format!("{:?}", AuthRejectReason::PairingClosed));
        shared.pairing.open_pairing();
        let mut t = Tablet::connect(port, AuthMode::Pair, shared.pairing.pin().as_bytes()).await.unwrap();
        let ControlMessage::PairingComplete { device_secret } = t.recv().await.unwrap() else { panic!("no secret") };
        assert!(matches!(t.recv().await.unwrap(), ControlMessage::ServerConfig(_)));
        drop(t);
        until("the first session ends", || !shared.client_connected.load(Ordering::Relaxed)).await;
        let mut t = Tablet::connect(port, AuthMode::Resume, &device_secret).await.unwrap();
        assert!(matches!(t.recv().await.unwrap(), ControlMessage::ServerConfig(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn disconnect_tells_the_tablet_and_keeps_it_out_until_connect() {
        let (shared, port, _tx) = start().await;
        let secret = shared.pairing.complete_pairing(TABLET, "Pad").unwrap();
        let mut t = Tablet::connect(port, AuthMode::Resume, &secret).await.unwrap();
        assert!(matches!(t.recv().await.unwrap(), ControlMessage::ServerConfig(_)));
        until("the session counts as connected", || shared.client_connected.load(Ordering::Relaxed)).await;
        shared.hold_connections();
        assert!(matches!(t.recv().await.unwrap(), ControlMessage::SessionPaused));
        until("the session ends", || !shared.client_connected.load(Ordering::Relaxed)).await;
        assert!(Tablet::connect(port, AuthMode::Resume, &secret).await.is_err(), "held");
        shared.resume();
        assert!(Tablet::connect(port, AuthMode::Resume, &secret).await.is_ok());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn pausing_with_nobody_connected_does_not_cut_off_the_next_session() {
        let (shared, port, _tx) = start().await;
        let secret = shared.pairing.complete_pairing(TABLET, "Pad").unwrap();
        shared.hold_connections();
        tokio::time::sleep(Duration::from_millis(100)).await;
        shared.resume();
        let mut t = Tablet::connect(port, AuthMode::Resume, &secret).await.unwrap();
        assert!(matches!(t.recv().await.unwrap(), ControlMessage::ServerConfig(_)));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(shared.client_connected.load(Ordering::Relaxed));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn with_automatic_connection_off_a_tablet_gets_in_once() {
        let (shared, port, _tx) = start().await;
        let secret = shared.pairing.complete_pairing(TABLET, "Pad").unwrap();
        shared.change_settings(|s| s.auto_connect = false);
        let t = Tablet::connect(port, AuthMode::Resume, &secret).await.unwrap();
        until("connected", || shared.client_connected.load(Ordering::Relaxed)).await;
        drop(t);
        until("held afterwards", || shared.hold.load(Ordering::Relaxed)).await;
        assert!(Tablet::connect(port, AuthMode::Resume, &secret).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn video_reaches_the_tablet_and_its_choices_are_kept() {
        let (shared, port, tx) = start().await;
        let secret = shared.pairing.complete_pairing(TABLET, "Pad").unwrap();
        let mut t = Tablet::connect(port, AuthMode::Resume, &secret).await.unwrap();
        assert!(matches!(t.recv().await.unwrap(), ControlMessage::ServerConfig(_)));
        until("connected", || shared.client_connected.load(Ordering::Relaxed)).await;
        let data = Arc::new(vec![0x5A; 40_000]);
        let pkt = VideoPacket { data: data.clone(), pts_us: 42, is_keyframe: true, is_config: false, captured_at: std::time::Instant::now() };
        tx.send(pkt).await.unwrap();
        let got = loop {
            let h = t.reader.read(Duration::from_secs(3), 1 << 20).await.unwrap();
            if h.msg_type == msg_types::VIDEO_RAW {
                break (h.timestamp_us, t.reader.payload.to_vec());
            }
        };
        assert_eq!(got, (42, data.to_vec()));
        let update = conet_common::protocol::StreamSettingsUpdate { target_fps: None, bitrate_kbps: Some(60_000) };
        t.send(&ControlMessage::UpdateStreamSettings(update)).await.unwrap();
        until("the tablet's choice is kept", || shared.settings().kbps == 60_000).await;
    }
}
