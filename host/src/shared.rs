use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use crate::capture::rate_control::{self, Link};
use crate::capture::{bitrate_for, ActiveDisplayInfo, VideoPacket};
use crate::input::{KeyboardInjector, PointerInjector};
use crate::settings::Settings;
use crate::stats::PipelineStats;
use crate::transport::PairingStore;
use conet_common::protocol::VideoCodec;

/// Attaches the calling thread to the interactive `"Default"` desktop once per thread.
/// Caching per thread avoids both kernel handle leaks and repeated syscalls on the 240 Hz
/// input fast path.
#[cfg(windows)]
pub fn attach_to_default_desktop() {
    use std::cell::Cell;
    thread_local! {
        static ATTACHED: Cell<bool> = const { Cell::new(false) };
    }
    if ATTACHED.with(Cell::get) {
        return;
    }
    unsafe {
        use windows::core::w;
        use windows::Win32::System::StationsAndDesktops::{
            CloseDesktop, OpenDesktopW, SetThreadDesktop, DESKTOP_CONTROL_FLAGS,
        };
        if let Ok(hdesk) = OpenDesktopW(w!("Default"), DESKTOP_CONTROL_FLAGS(0), false, 0x01FF) {
            let _ = SetThreadDesktop(hdesk);
            let _ = CloseDesktop(hdesk);
            ATTACHED.with(|a| a.set(true));
        }
    }
}

#[cfg(not(windows))]
pub fn attach_to_default_desktop() {}

/// Nudges a latency-sensitive streaming thread (capture, MFT event pump, USB bridge) above normal
/// background work so heavy apps on the PC do not stall frame delivery.
#[cfg(windows)]
pub fn raise_thread_priority() {
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

#[cfg(not(windows))]
pub fn raise_thread_priority() {}

/// Requests 1 ms Windows timer resolution while held (for the duration of an active session) so
/// 120 Hz cursor polling, WGC idle-pump flushes, and tokio timers do not quantize to 15.6 ms.
pub struct HighResTimerGuard {
    #[cfg(windows)]
    active: bool,
}

impl HighResTimerGuard {
    pub fn acquire() -> Self {
        #[cfg(windows)]
        {
            #[link(name = "winmm")]
            extern "system" {
                fn timeBeginPeriod(uperiod: u32) -> u32;
            }
            let active = unsafe { timeBeginPeriod(1) == 0 };
            Self { active }
        }
        #[cfg(not(windows))]
        Self {}
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.active {
            #[link(name = "winmm")]
            extern "system" {
                fn timeEndPeriod(uperiod: u32) -> u32;
            }
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

/// Cached keyframe tagged with the stream format it was encoded for, so a new client with a
/// different codec or resolution never receives an incompatible IDR.
#[derive(Clone, Debug)]
pub struct CachedIdr {
    pub packet: VideoPacket,
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
}

/// Physical transport carrying the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// Android USB Tethering (RNDIS / USB NCM — full wired USB speed, encrypted).
    UsbTether,
    /// Wi-Fi or local Ethernet LAN (encrypted).
    Wifi,
}

/// Who is connected right now, for the dashboard.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub device_name: String,
    pub link: LinkKind,
    pub client_id: conet_common::ClientId,
}

impl SessionInfo {
    pub fn link(&self) -> Link {
        match self.link {
            LinkKind::UsbTether => Link::Usb,
            LinkKind::Wifi => Link::Network,
        }
    }
}

/// State shared between the capture thread and the transport server.
pub struct HostShared {
    pub injector: Mutex<PointerInjector>,
    pub keyboard: KeyboardInjector,
    /// Most recent decodable keyframe (SPS/PPS + IDR), replayed to newly connected clients
    /// when its codec and resolution match the negotiated stream.
    pub latest_idr: Mutex<Option<CachedIdr>>,
    pub request_idr: AtomicBool,
    /// Capture skips encoding entirely while nobody is connected.
    pub client_connected: AtomicBool,
    pub is_running: AtomicBool,
    pub display: Mutex<ActiveDisplayInfo>,
    pub target_fps: AtomicU32,
    pub target_bitrate_kbps: AtomicU32,
    pub reconfigure_encoder: AtomicBool,
    pub active_codec: Mutex<VideoCodec>,
    pub stats: PipelineStats,
    pub pairing: Arc<PairingStore>,
    /// TCP port the transport server actually listens on (see `TransportServer::bind`).
    pub tcp_port: AtomicU16,
    pub session: Mutex<Option<SessionInfo>>,
    /// Ceiling of the current session: the explicit choice, or in auto mode the best bitrate
    /// for the tablet's panel and link. Adaptive bitrate only moves `target_bitrate_kbps` at or
    /// below it, and every new session starts over, so a link that died (and looked congested
    /// while dying) cannot leave the next session blurry.
    pub chosen_bitrate_kbps: AtomicU32,
    /// Bitrate picked on the dashboard or the tablet; 0 = auto (the default).
    pub manual_bitrate_kbps: AtomicU32,
    /// Disconnected by the user: refuse tablets and stay silent until Connect is pressed.
    pub hold: AtomicBool,
    /// Ends the current session (Disconnect button).
    pub disconnect: tokio::sync::Notify,
    /// The connected tablet's own panel rate (0 before the first session).
    pub panel_hz: AtomicU32,
    /// The picture has not changed for a while: timers may relax.
    pub idle: AtomicBool,
    settings: Mutex<Settings>,
    settings_path: Option<std::path::PathBuf>,
    /// The PC went down during the last session, and the user has not let the tablet back in yet.
    pub went_down: AtomicBool,
    session_note: Option<std::path::PathBuf>,
}

impl HostShared {
    pub fn new(injector: PointerInjector, display: ActiveDisplayInfo) -> Self {
        let mut shared = Self::with_pairing(injector, display, Arc::new(PairingStore::load_default()));
        shared.settings_path = Settings::default_path();
        let settings = Settings::load(shared.settings_path.as_ref());
        shared.manual_bitrate_kbps.store(settings.kbps, Ordering::Relaxed);
        // With automatic connection off the user lets the tablet in each time.
        shared.hold.store(!settings.auto_connect, Ordering::Relaxed);
        shared.settings = Mutex::new(settings);
        shared.session_note = crate::crash_guard::default_path();
        shared.check_last_session();
        shared
    }

    /// After the PC went down during a session, no tablet connects by itself: that could bring the
    /// PC down again and again.
    fn check_last_session(&self) {
        if self.session_note.as_deref().is_some_and(crate::crash_guard::check) {
            tracing::warn!("This PC went down during the last session; waiting for the user");
            self.went_down.store(true, Ordering::Relaxed);
            self.hold.store(true, Ordering::Relaxed);
        }
    }

    pub fn session_began(&self) {
        if let Some(path) = &self.session_note {
            crate::crash_guard::begin(path);
        }
        self.client_connected.store(true, Ordering::Relaxed);
    }

    pub fn session_ended(&self) {
        self.client_connected.store(false, Ordering::Relaxed);
        if let Some(path) = &self.session_note {
            crate::crash_guard::end(path);
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut s = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        let before = s.clone();
        change(&mut s);
        if *s != before {
            s.save(self.settings_path.as_ref());
        }
    }

    /// Keeps a rate or bitrate picked on the tablet for next time, like one picked here.
    pub fn remember_stream_choice(&self, fps: Option<u32>, kbps: Option<u32>) {
        self.change_settings(|s| {
            if let Some(fps) = fps.filter(|f| crate::settings::RATES.contains(f)) {
                s.fps = fps;
            }
            if let Some(kbps) = kbps {
                s.kbps = kbps.min(crate::settings::MAX_KBPS);
            }
        });
    }

    /// Ends the session and keeps every tablet out until [`Self::resume`].
    pub fn hold_connections(&self) {
        self.hold.store(true, Ordering::Relaxed);
        self.disconnect.notify_one();
    }

    pub fn resume(&self) {
        if self.went_down.swap(false, Ordering::Relaxed) {
            if let Some(path) = &self.session_note {
                crate::crash_guard::end(path);
            }
        }
        self.hold.store(false, Ordering::Relaxed);
    }

    /// Moves the tablet's monitor on the Windows desktop.
    pub fn move_tablet(&self, x: i32, y: i32) -> bool {
        let moved = crate::capture::virtual_display::move_to(x, y);
        self.refresh_display_geometry();
        moved
    }

    /// Like `new`, with an explicit pairing store (tests must not touch the user's real one).
    pub fn with_pairing(injector: PointerInjector, display: ActiveDisplayInfo, pairing: Arc<PairingStore>) -> Self {
        let default_fps = display.stream_fps();
        let default_kbps = bitrate_for(display.width, display.height, default_fps) / 1000;
        let default_codec = if crate::capture::supports_hardware_hevc() {
            VideoCodec::Hevc
        } else {
            VideoCodec::H264
        };
        Self {
            injector: Mutex::new(injector),
            keyboard: KeyboardInjector::new(),
            latest_idr: Mutex::new(None),
            request_idr: AtomicBool::new(true),
            client_connected: AtomicBool::new(false),
            is_running: AtomicBool::new(true),
            display: Mutex::new(display),
            target_fps: AtomicU32::new(default_fps),
            target_bitrate_kbps: AtomicU32::new(default_kbps),
            reconfigure_encoder: AtomicBool::new(false),
            active_codec: Mutex::new(default_codec),
            stats: PipelineStats::default(),
            pairing,
            tcp_port: AtomicU16::new(crate::transport::DEFAULT_PORT),
            session: Mutex::new(None),
            chosen_bitrate_kbps: AtomicU32::new(default_kbps),
            manual_bitrate_kbps: AtomicU32::new(0),
            hold: AtomicBool::new(false),
            disconnect: tokio::sync::Notify::new(),
            panel_hz: AtomicU32::new(0),
            idle: AtomicBool::new(false),
            settings: Mutex::new(Settings::default()),
            settings_path: None,
            went_down: AtomicBool::new(false),
            session_note: None,
        }
    }

    /// Applies an explicit FPS choice from the dashboard.
    pub fn choose_fps(&self, fps: u32) {
        let clamped = fps.clamp(30, 144);
        self.target_fps.store(clamped, Ordering::Relaxed);
        let link = self.session.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.link());
        if let Some(link) = link {
            self.stream_rate_changed(link);
        }
        self.reconfigure_encoder.store(true, Ordering::Relaxed);
        self.request_idr.store(true, Ordering::Relaxed);
    }

    /// Applies an explicit bitrate choice (dashboard or tablet settings).
    pub fn choose_bitrate_kbps(&self, kbps: u32) {
        self.manual_bitrate_kbps.store(kbps, Ordering::Relaxed);
        self.chosen_bitrate_kbps.store(kbps, Ordering::Relaxed);
        self.target_bitrate_kbps.store(kbps, Ordering::Relaxed);
        self.reconfigure_encoder.store(true, Ordering::Relaxed);
    }

    /// Returns to automatic bitrate; a running session re-derives its ceiling at once.
    pub fn choose_auto_bitrate(&self) {
        self.manual_bitrate_kbps.store(0, Ordering::Relaxed);
        let link = self.session.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.link());
        if let Some(link) = link {
            self.start_session_bitrate(link);
        }
    }

    pub fn bitrate_is_auto(&self) -> bool {
        self.manual_bitrate_kbps.load(Ordering::Relaxed) == 0
    }

    /// Sets the ceiling and starting bitrate for a session on `link`, from the stream's current
    /// size and rate. Returns the starting bitrate.
    pub fn start_session_bitrate(&self, link: Link) -> u32 {
        let manual = self.manual_bitrate_kbps.load(Ordering::Relaxed);
        let ceiling = if manual > 0 {
            manual
        } else {
            let (width, height) = self.display.lock().unwrap_or_else(|e| e.into_inner()).stream_size();
            rate_control::auto_bitrate_kbps(width, height, self.target_fps.load(Ordering::Relaxed), link)
        };
        let start = rate_control::start_kbps(ceiling, link);
        self.chosen_bitrate_kbps.store(ceiling, Ordering::Relaxed);
        self.target_bitrate_kbps.store(start, Ordering::Relaxed);
        self.reconfigure_encoder.store(true, Ordering::Relaxed);
        start
    }

    /// The stream rate changed mid-session: in auto mode the ceiling follows it.
    pub fn stream_rate_changed(&self, link: Link) {
        if !self.bitrate_is_auto() {
            return;
        }
        let (width, height) = self.display.lock().unwrap_or_else(|e| e.into_inner()).stream_size();
        let ceiling = rate_control::auto_bitrate_kbps(width, height, self.target_fps.load(Ordering::Relaxed), link);
        self.chosen_bitrate_kbps.store(ceiling, Ordering::Relaxed);
        let target = self.target_bitrate_kbps.load(Ordering::Relaxed);
        if target > ceiling {
            self.target_bitrate_kbps.store(ceiling, Ordering::Relaxed);
            self.reconfigure_encoder.store(true, Ordering::Relaxed);
        }
    }

    /// Re-reads where the tablet's monitor sits on the desktop. `display` is otherwise only set
    /// at handshake, but Windows can re-attach, re-mode or move the monitor mid-session (detach
    /// after a disconnect, a refresh-rate switch, the user rearranging displays). Capture finds
    /// the monitor again by itself, while the cursor tracker and pen injector would keep the
    /// stale rect: the cursor then counts as off-screen and is never sent.
    pub fn refresh_display_geometry(&self) {
        let Some(live) = crate::capture::find_virtual_display(std::time::Duration::ZERO) else {
            return;
        };
        if live.width == 0 || live.height == 0 {
            return;
        }
        let mut d = self.display.lock().unwrap_or_else(|e| e.into_inner());
        if (d.hmonitor, d.left, d.top, d.width, d.height) == (live.hmonitor, live.left, live.top, live.width, live.height) {
            return;
        }
        // The stream rate is managed separately (tablet settings); keep it.
        *d = ActiveDisplayInfo { refresh_hz: d.refresh_hz, ..live };
        self.injector
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_monitor_rect(live.left, live.top, live.width, live.height);
    }
}

#[cfg(test)]
mod crash_tests {
    use super::*;

    #[test]
    fn after_the_pc_went_down_only_the_user_lets_a_tablet_in() {
        let dir = std::env::temp_dir().join(format!("conet-shared-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let note = dir.join("session.lock");
        let host = || {
            let display = ActiveDisplayInfo { hmonitor: 0, left: 0, top: 0, width: 64, height: 64, refresh_hz: 60 };
            let mut s = HostShared::with_pairing(PointerInjector::new(64, 64).unwrap(), display, Arc::new(PairingStore::load(None)));
            s.session_note = Some(note.clone());
            s.check_last_session();
            s
        };
        let s = host();
        assert!(!s.hold.load(Ordering::Relaxed));
        s.session_began();
        assert!(note.exists() && s.client_connected.load(Ordering::Relaxed));
        s.session_ended();
        assert!(!note.exists() && !s.client_connected.load(Ordering::Relaxed));

        std::fs::write(&note, "1000").unwrap();
        // Starting CoNET again and again does not get past it...
        for _ in 0..2 {
            let s = host();
            assert!(s.hold.load(Ordering::Relaxed) && s.went_down.load(Ordering::Relaxed));
        }
        // ...only the user does, once.
        let s = host();
        s.resume();
        assert!(!s.hold.load(Ordering::Relaxed) && !s.went_down.load(Ordering::Relaxed) && !note.exists());
        assert!(!host().hold.load(Ordering::Relaxed));
        std::fs::remove_dir(dir).unwrap();
    }
}
