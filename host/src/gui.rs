//! The CoNET window and tray icon.
//!
//! One list of [`Item`]s, rebuilt from the current state for the current page, drives painting, hit
//! testing, keyboard focus and actions, so nothing can be drawn that does nothing. Drawn with
//! Direct2D in software, so an open window costs no GPU time.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tracing::{info, warn};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
    PAINTSTRUCT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::look::{color, icon, mix, Align, Face, Painter, Theme, Type, DARK, LIGHT, R};
use crate::settings;
use crate::shared::{HostShared, LinkKind};
use crate::transport::{lan_addresses, usb_tether_addresses};
use conet_common::ClientId;

// Measures in device independent pixels.
const W: f32 = 1080.0;
const H: f32 = 692.0;
const SIDE: f32 = 216.0;
const PANEL: R = R::new(SIDE, 4.0, W - SIDE - 12.0, H - 16.0);
const CX: f32 = SIDE + 32.0;
const CW: f32 = W - 12.0 - 32.0 - CX;

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_TICK: usize = 1;
/// Runs only while something moves on screen.
const TIMER_FRAME: usize = 2;
/// Seconds of history in the charts.
const HISTORY: usize = 60;

const CMD_OPEN: usize = 1001;
const CMD_PAIR: usize = 1002;
const CMD_LINK: usize = 1003;
/// Also posted by the installer to close a running CoNET cleanly.
const CMD_QUIT: usize = 1004;

static SHARED: OnceLock<Arc<HostShared>> = OnceLock::new();
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static UI: Mutex<Option<Ui>> = Mutex::new(None);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// ------------------------------------------------------------------------------------------------
// What can be pressed
// ------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Page {
    Overview,
    Display,
    Devices,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Side {
    Left,
    Right,
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Id {
    Nav(Page),
    Tablet,
    Place(Side),
    Rate(u32),
    Quality(u32),
    Pair,
    CancelPair,
    Link,
    AutoConnect,
    StartWithWindows,
    Input,
    IdleSaver,
    AdbAssist,
    Forget(ClientId),
    MoreTablets,
    Theme(u8),
    Displays,
    Redraw,
    CopyAddress,
    Logs,
    Report,
    License,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Nav { on: bool },
    Primary,
    Button,
    Danger,
    Segment { on: bool },
    Tile { on: bool },
    Switch { on: bool },
    Map,
}

struct Item {
    id: Id,
    r: R,
    label: String,
    /// Second line of tiles and switches.
    note: &'static str,
    glyph: &'static str,
    kind: Kind,
}

// ------------------------------------------------------------------------------------------------
// State
// ------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct Screen {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    name: String,
    tablet: bool,
}

/// Everything the window shows, read once per paint.
struct Model {
    connected: bool,
    device: Option<String>,
    link: Option<LinkKind>,
    active: Option<ClientId>,
    held: bool,
    /// The PC went down while a tablet was connected.
    went_down: bool,
    screens: Vec<Screen>,
    rate: u32,
    chosen_rate: u32,
    panel_hz: u32,
    kbps: u32,
    settings: settings::Settings,
    autostart: bool,
    devices: Vec<(ClientId, String)>,
    pin: Option<(String, u64)>,
    paused: Option<u64>,
    asking: Option<String>,
    driver: bool,
    addresses: String,
    fps: Vec<f32>,
    delay: Vec<f32>,
    mbps: Vec<f32>,
}

struct Drag {
    /// Pointer position relative to the tablet's corner on the map.
    grab: (f32, f32),
    at: (f32, f32),
}

struct Ui {
    d2d: ID2D1Factory,
    target: Option<ID2D1HwndRenderTarget>,
    kind: Type,
    dpi: f32,
    page: Page,
    hover: Option<Id>,
    focus: Option<Id>,
    /// The focus ring is drawn only for keyboard users.
    keyboard: bool,
    pressed: Option<Id>,
    drag: Option<Drag>,
    confirm: Option<(ClientId, Instant)>,
    list_page: usize,
    message: Option<(String, bool, Instant)>,
    totals: (u64, u64, u64, Instant),
    fps: VecDeque<f32>,
    delay: VecDeque<f32>,
    mbps: VecDeque<f32>,
    addresses: (String, Instant),
    driver: (bool, Instant),
    last_asking: Option<String>,
    was_connected: bool,
    /// 0..1 progress of hovers and switches, and of the page and dialog appearing.
    glow: HashMap<Id, f32>,
    thumb: HashMap<Id, f32>,
    page_in: f32,
    dialog_in: f32,
    caption: Option<bool>,
}

unsafe extern "system" fn collect_monitor(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
    let list = &mut *(out.0 as *mut Vec<(HMONITOR, RECT, String)>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(h, &mut info as *mut _ as *mut MONITORINFO).as_bool() {
        let name = String::from_utf16_lossy(&info.szDevice).trim_matches('\0').to_string();
        list.push((h, info.monitorInfo.rcMonitor, name));
    }
    TRUE
}

/// Monitors as Windows arranges them, in physical pixels. The tablet's place is included while it
/// is away, where it will come back.
fn read_screens(shared: &HostShared, device: Option<&str>) -> Vec<Screen> {
    let mut raw: Vec<(HMONITOR, RECT, String)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(HDC::default(), None, Some(collect_monitor), LPARAM(&mut raw as *mut _ as isize));
    }
    let tablet_handle = crate::capture::find_virtual_display(Duration::ZERO).map(|d| d.hmonitor);
    let mut screens: Vec<Screen> = raw
        .iter()
        .map(|(h, r, _)| {
            let tablet = tablet_handle == Some(h.0 as usize);
            let name = if tablet {
                device.unwrap_or("Tablet").to_string()
            } else if r.left == 0 && r.top == 0 {
                "This PC".to_string()
            } else {
                "Screen".to_string()
            };
            Screen { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, name, tablet }
        })
        .collect();
    if !screens.iter().any(|s| s.tablet) {
        let primary = screens.iter().find(|s| s.x == 0 && s.y == 0).cloned();
        let (pw, ph) = primary.map_or((1920, 1080), |p| (p.w, p.h));
        let (x, y, w, h) = crate::capture::virtual_display::saved_place().unwrap_or((pw, 0, pw as u32, ph as u32));
        let name = shared.pairing.device_names().last().cloned().unwrap_or_else(|| "Your tablet".into());
        screens.push(Screen { x, y, w: w as i32, h: h as i32, name, tablet: true });
    }
    screens
}

fn friendly(name: &str) -> String {
    // Android reports the model code; show the name people know where there is one.
    match name {
        "Xiaomi 23043RP34G" => "Xiaomi Pad 6".to_string(),
        other => other.to_string(),
    }
}


/// Whether Windows is set to dark apps.
fn system_dark() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let (mut value, mut len) = (1u32, 4u32);
    unsafe {
        let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let ok = RegGetValueW(HKEY_CURRENT_USER, key, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut value as *mut u32 as *mut _), Some(&mut len));
        ok.is_ok() && value == 0
    }
}

fn theme_for(choice: u8) -> &'static Theme {
    match choice {
        1 => &LIGHT,
        2 => &DARK,
        _ if system_dark() => &DARK,
        _ => &LIGHT,
    }
}

impl Ui {
    fn new(d2d: ID2D1Factory, dpi: f32) -> windows::core::Result<Self> {
        let past = Instant::now().checked_sub(Duration::from_secs(60)).unwrap_or_else(Instant::now);
        Ok(Self {
            d2d,
            target: None,
            kind: Type::new()?,
            dpi,
            page: Page::Overview,
            hover: None,
            focus: None,
            keyboard: false,
            pressed: None,
            drag: None,
            confirm: None,
            list_page: 0,
            message: None,
            totals: (0, 0, 0, Instant::now()),
            fps: VecDeque::new(),
            delay: VecDeque::new(),
            mbps: VecDeque::new(),
            addresses: (String::new(), past),
            driver: (true, past),
            last_asking: None,
            was_connected: false,
            glow: HashMap::new(),
            thumb: HashMap::new(),
            page_in: 1.0,
            dialog_in: 0.0,
            caption: None,
        })
    }

    fn model(&mut self, shared: &HostShared) -> Model {
        let connected = shared.client_connected.load(Ordering::Relaxed);
        let session = shared.session.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let device = session.as_ref().map(|s| friendly(&s.device_name));
        if self.addresses.1.elapsed() > Duration::from_secs(3) {
            let cable = usb_tether_addresses();
            let mut parts: Vec<String> = cable.iter().map(|a| a.to_string()).collect();
            parts.extend(lan_addresses().into_iter().filter(|a| !cable.contains(a)).take(2).map(|a| a.to_string()));
            self.addresses = (parts.join("  ·  "), Instant::now());
        }
        if self.driver.1.elapsed() > Duration::from_secs(5) {
            self.driver = (crate::capture::virtual_display::driver_present(), Instant::now());
        }
        let settings = shared.settings();
        let rate = shared.target_fps.load(Ordering::Relaxed);
        Model {
            screens: read_screens(shared, device.as_deref()),
            connected,
            link: session.as_ref().map(|s| s.link),
            active: session.as_ref().map(|s| s.client_id),
            held: shared.hold.load(Ordering::Relaxed),
            went_down: shared.went_down.load(Ordering::Relaxed),
            device,
            rate,
            chosen_rate: if settings.fps != 0 { settings.fps } else { rate },
            panel_hz: shared.panel_hz.load(Ordering::Relaxed),
            kbps: shared.manual_bitrate_kbps.load(Ordering::Relaxed),
            autostart: settings::starts_with_windows(),
            settings,
            devices: shared.pairing.devices(),
            pin: shared.pairing.pairing_open().map(|left| (shared.pairing.pin(), left.as_secs())),
            paused: shared.pairing.pairing_paused().map(|d| d.as_secs().max(1)),
            asking: shared.pairing.pair_request(),
            driver: self.driver.0,
            addresses: self.addresses.0.clone(),
            fps: self.fps.iter().copied().collect(),
            delay: self.delay.iter().copied().collect(),
            mbps: self.mbps.iter().copied().collect(),
        }
    }

    fn items(&self, m: &Model) -> Vec<Item> {
        layout(m, self.page, self.confirm.map(|c| c.0), self.list_page, false)
    }

    fn say(&mut self, text: impl Into<String>, error: bool) {
        self.message = Some((text.into(), error, Instant::now()));
    }

    fn go(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.page_in = 0.0;
            self.confirm = None;
        }
    }

    /// Moves every animation one frame on. Returns whether any is still moving.
    fn animate(&mut self, shared: &HostShared) -> bool {
        let m = self.model(shared);
        let items = self.items(&m);
        let mut moving = false;
        let mut toward = |v: &mut f32, goal: f32, rate: f32| {
            if (*v - goal).abs() < 0.01 {
                *v = goal;
            } else {
                *v += (goal - *v) * rate;
                moving = true;
            }
        };
        for it in &items {
            toward(self.glow.entry(it.id).or_insert(0.0), (self.hover == Some(it.id)) as u8 as f32, 0.32);
            if let Kind::Switch { on } = it.kind {
                toward(self.thumb.entry(it.id).or_insert(on as u8 as f32), on as u8 as f32, 0.3);
            }
        }
        toward(&mut self.page_in, 1.0, 0.24);
        toward(&mut self.dialog_in, m.pin.is_some() as u8 as f32, 0.26);
        moving
    }
}

// ------------------------------------------------------------------------------------------------
// Map
// ------------------------------------------------------------------------------------------------

/// Maps desktop pixels into `area` so that every screen fits, with room to drag.
#[derive(Clone, Copy, Debug)]
struct MapView {
    scale: f32,
    ox: f32,
    oy: f32,
}

impl MapView {
    fn fit(screens: &[Screen], area: R) -> Self {
        let (mut l, mut t, mut r, mut b) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for s in screens {
            l = l.min(s.x);
            t = t.min(s.y);
            r = r.max(s.x + s.w);
            b = b.max(s.y + s.h);
        }
        let (w, h) = ((r - l).max(1) as f32, (b - t).max(1) as f32);
        let scale = ((area.w - 120.0) / w).min((area.h - 60.0) / h);
        Self {
            scale,
            ox: area.x + (area.w - w * scale) / 2.0 - l as f32 * scale,
            oy: area.y + (area.h - h * scale) / 2.0 - t as f32 * scale,
        }
    }
    fn rect(&self, s: &Screen) -> R {
        R::new(self.ox + s.x as f32 * self.scale, self.oy + s.y as f32 * self.scale, s.w as f32 * self.scale, s.h as f32 * self.scale)
    }
    fn to_desktop(self, x: f32, y: f32) -> (i32, i32) {
        (((x - self.ox) / self.scale).round() as i32, ((y - self.oy) / self.scale).round() as i32)
    }
}

/// Where the map is on each page that has one.
fn map_area(page: Page) -> Option<R> {
    match page {
        Page::Overview => Some(R::new(CX, 108.0, CW, 268.0)),
        Page::Display => Some(R::new(CX, 108.0, CW - 168.0, 224.0)),
        _ => None,
    }
}

/// Snaps a dropped tablet against the nearest edge of the nearest other screen. Windows only
/// accepts arrangements in which screens touch, and an exact drop is impossible by hand.
fn snap(x: i32, y: i32, w: i32, h: i32, others: &[Screen]) -> (i32, i32) {
    let mut best: Option<(i64, i32, i32)> = None;
    for o in others {
        // Keep at least a quarter of the shorter side in contact, so the pointer can cross.
        let overlap_y = (h.min(o.h) / 4).max(1);
        let overlap_x = (w.min(o.w) / 4).max(1);
        let cy = near(y.clamp(o.y - h + overlap_y, o.y + o.h - overlap_y), &[o.y, o.y + o.h - h, o.y + (o.h - h) / 2], o.h / 12);
        let cx = near(x.clamp(o.x - w + overlap_x, o.x + o.w - overlap_x), &[o.x, o.x + o.w - w, o.x + (o.w - w) / 2], o.w / 12);
        for (px, py) in [(o.x + o.w, cy), (o.x - w, cy), (cx, o.y - h), (cx, o.y + o.h)] {
            let hit = others.iter().any(|s| px < s.x + s.w && px + w > s.x && py < s.y + s.h && py + h > s.y);
            let (dx, dy) = ((px - x) as i64, (py - y) as i64);
            let dist = dx * dx + dy * dy;
            if !hit && best.is_none_or(|b| dist < b.0) {
                best = Some((dist, px, py));
            }
        }
    }
    best.map_or((x, y), |b| (b.1, b.2))
}

/// `v`, or the first of `marks` within `reach` of it (edges and centers line up by themselves).
fn near(v: i32, marks: &[i32], reach: i32) -> i32 {
    marks.iter().copied().find(|m| (v - m).abs() <= reach).unwrap_or(v)
}


fn side_of(tablet: &Screen, pc: &Screen) -> Side {
    if tablet.x >= pc.x + pc.w {
        Side::Right
    } else if tablet.x + tablet.w <= pc.x {
        Side::Left
    } else if tablet.y + tablet.h <= pc.y {
        Side::Above
    } else {
        Side::Below
    }
}

fn side_name(s: Side) -> &'static str {
    match s {
        Side::Left => "Left",
        Side::Right => "Right",
        Side::Above => "Above",
        Side::Below => "Below",
    }
}

const ROW: f32 = 66.0;
const ROWS: usize = 6;

/// The pairing dialog's frame.
const DIALOG: R = R::new(SIDE + (W - SIDE - 12.0 - 460.0) / 2.0, 168.0, 460.0, 312.0);

/// The controls of `page`. `behind` asks for those under an open dialog, to draw them dimmed.
fn layout(m: &Model, page: Page, confirm: Option<ClientId>, list_page: usize, behind: bool) -> Vec<Item> {
    let mut v: Vec<Item> = Vec::new();
    let item = |id, r, label: &str, kind| Item { id, r, label: label.to_string(), note: "", glyph: "", kind };

    // While pairing, the dialog is all there is to press.
    if m.pin.is_some() && !behind {
        v.push(item(Id::CancelPair, R::new(DIALOG.x + 32.0, DIALOG.bottom() - 72.0, DIALOG.w - 64.0, 40.0), "Cancel", Kind::Button));
        return v;
    }

    for (i, (p, label, glyph)) in [
        (Page::Overview, "Overview", icon::HOME),
        (Page::Display, "Display", icon::SCREEN),
        (Page::Devices, "Devices", icon::DEVICES),
        (Page::Settings, "Settings", icon::SETTINGS),
    ]
    .into_iter()
    .enumerate()
    {
        let mut it = item(Id::Nav(p), R::new(14.0, 84.0 + 42.0 * i as f32, SIDE - 28.0, 38.0), label, Kind::Nav { on: p == page });
        it.glyph = glyph;
        v.push(it);
    }

    let tablet = m.screens.iter().find(|s| s.tablet);
    if let (Some(area), Some(t), true) = (map_area(page), tablet, m.connected) {
        v.push(item(Id::Tablet, MapView::fit(&m.screens, area).rect(t), "Tablet screen", Kind::Map));
    }

    let right = CX + CW;
    let pair = |y: f32, x: f32, kind| Item { id: Id::Pair, r: R::new(x - 138.0, y, 138.0, 38.0), label: "Pair tablet".into(), note: "", glyph: icon::ADD, kind };
    match page {
        Page::Overview => {
            let (label, glyph) = if m.connected {
                ("Disconnect", "")
            } else if m.held {
                ("Connect", icon::PLAY)
            } else {
                ("Pause", icon::PAUSE)
            };
            // With no tablet yet, pairing is the thing to do; while paused, connecting is.
            let link_kind = if m.held { Kind::Primary } else { Kind::Button };
            let mut link = item(Id::Link, R::new(right - 122.0, 40.0, 122.0, 38.0), label, link_kind);
            link.glyph = glyph;
            v.push(link);
            v.push(pair(40.0, right - 132.0, if m.devices.is_empty() && !m.held { Kind::Primary } else { Kind::Button }));
            let r = R::new(right - 166.0, 560.0 + 24.0, 142.0, 36.0);
            if m.connected {
                let mut redraw = item(Id::Redraw, r, "Redraw picture", Kind::Button);
                redraw.glyph = icon::REFRESH;
                v.push(redraw);
            } else if !m.addresses.is_empty() {
                v.push(item(Id::CopyAddress, r, "Copy address", Kind::Button));
            }
        }
        Page::Display => {
            let here = tablet.zip(m.screens.iter().find(|s| !s.tablet && s.x == 0 && s.y == 0)).map(|(t, p)| side_of(t, p));
            for (i, s) in [Side::Left, Side::Right, Side::Above, Side::Below].into_iter().enumerate() {
                let r = R::new(right - 152.0, 140.0 + 48.0 * i as f32, 152.0, 40.0);
                v.push(item(Id::Place(s), r, side_name(s), Kind::Segment { on: here == Some(s) }));
            }
            let rates: Vec<u32> = settings::RATES.into_iter().filter(|r| m.panel_hz == 0 || *r <= m.panel_hz.max(60)).collect();
            let seg = 84.0;
            let x0 = right - 24.0 - seg * rates.len() as f32;
            for (i, r) in rates.iter().enumerate() {
                v.push(item(Id::Rate(*r), R::new(x0 + seg * i as f32, 372.0, seg, 38.0), &format!("{r} Hz"), Kind::Segment { on: *r == m.chosen_rate }));
            }
            let w = (CW - 48.0 - 36.0) / 4.0;
            let tiles = [
                (0, "Auto", "Follows the connection"),
                (25_000, "Light", "25 Mbps, busy Wi-Fi"),
                (60_000, "Sharp", "60 Mbps, clear text"),
                (120_000, "Max", "120 Mbps, cable"),
            ];
            for (i, (kbps, label, note)) in tiles.into_iter().enumerate() {
                let mut it = item(Id::Quality(kbps), R::new(CX + 24.0 + (w + 12.0) * i as f32, 508.0, w, 84.0), label, Kind::Tile { on: kbps == m.kbps });
                it.note = note;
                v.push(it);
            }
            let mut d = item(Id::Displays, R::new(right - 186.0, 40.0, 186.0, 38.0), "Windows display settings", Kind::Button);
            d.glyph = "";
            v.push(d);
        }
        Page::Devices => {
            v.push(pair(40.0, right, Kind::Primary));
            let pages = m.devices.len().div_ceil(ROWS).max(1);
            for (i, (id, _)) in m.devices.iter().skip((list_page % pages) * ROWS).take(ROWS).enumerate() {
                let sure = confirm == Some(*id);
                let r = R::new(right - 24.0 - 108.0, 108.0 + ROW * i as f32 + 15.0, 108.0, 36.0);
                v.push(item(Id::Forget(*id), r, if sure { "Forget it" } else { "Forget" }, if sure { Kind::Danger } else { Kind::Button }));
            }
            if pages > 1 {
                v.push(item(Id::MoreTablets, R::new(right - 108.0, 108.0 + ROW * ROWS as f32 + 16.0, 108.0, 36.0), "More", Kind::Button));
            }
        }
        Page::Settings => {
            let mut row = |id, y: f32, label: &str, note, on| {
                let mut it = item(id, R::new(CX, y, CW, 58.0), label, Kind::Switch { on });
                it.note = note;
                v.push(it);
            };
            row(Id::AutoConnect, 108.0, "Connect automatically", "A paired tablet connects as soon as it appears", m.settings.auto_connect);
            row(Id::StartWithWindows, 166.0, "Start with Windows", "Waits in the tray after you sign in", m.autostart);
            row(Id::AdbAssist, 224.0, "Start over USB debugging", "Opens CoNET on a tablet that has USB debugging on", m.settings.adb_assist);
            row(Id::Input, 296.0, "Touch and pen", "Let the tablet control this PC", m.settings.input);
            row(Id::IdleSaver, 354.0, "Save power", "Slow down while the picture is still", m.settings.idle_saver);
            for (i, label) in ["System", "Light", "Dark"].into_iter().enumerate() {
                let r = R::new(right - 24.0 - 88.0 * (3 - i) as f32, 436.0, 88.0, 38.0);
                v.push(item(Id::Theme(i as u8), r, label, Kind::Segment { on: m.settings.theme == i as u8 }));
            }
            let mut x = CX + 24.0;
            for (id, label, w) in [(Id::Logs, "Open logs", 106.0), (Id::Report, "Copy report", 118.0), (Id::License, "License", 96.0)] {
                v.push(item(id, R::new(x, 570.0, w, 38.0), label, Kind::Button));
                x += w + 12.0;
            }
            v.push(item(Id::Quit, R::new(right - 24.0 - 118.0, 570.0, 118.0, 38.0), "Quit CoNET", Kind::Danger));
        }
    }
    // A tablet that asks to pair brings its own button, wherever the user is.
    if m.asking.is_some() && page != Page::Overview && page != Page::Devices {
        v.push(pair(H - 74.0, right, Kind::Primary));
    }
    v
}

// ------------------------------------------------------------------------------------------------
// Painting
// ------------------------------------------------------------------------------------------------

fn status(m: &Model) -> (&'static str, bool) {
    match (m.connected, m.held) {
        (true, _) => ("Live", true),
        (_, true) => ("Paused", false),
        _ => ("Waiting", false),
    }
}

fn sentence(m: &Model) -> (String, bool) {
    let how = if m.link == Some(LinkKind::UsbTether) { "cable" } else { "Wi-Fi" };
    match (&m.device, m.connected) {
        (Some(name), true) => (format!("{name} is your second screen, over {how}."), false),
        _ if !m.driver => ("The display driver is missing. Run the CoNET installer again.".into(), true),
        _ if m.paused.is_some() => (format!("Too many wrong PINs. Pairing reopens in {} s.", m.paused.unwrap_or(0)), true),
        _ if m.went_down => ("This PC restarted while your tablet was connected. Press Connect to try again.".into(), true),
        _ if m.held => ("Paused. Press Connect to let your tablet in.".into(), false),
        _ if m.asking.is_some() => (format!("{} wants to pair. Press Pair tablet if it is yours.", friendly(m.asking.as_deref().unwrap_or(""))), false),
        _ if m.addresses.is_empty() => ("Plug in your tablet, or connect this PC to Wi-Fi.".into(), false),
        _ if m.devices.is_empty() => ("Install CoNET on your tablet, then pair it once.".into(), false),
        _ => ("Plug in your tablet, or put both on the same Wi-Fi.".into(), false),
    }
}

/// A screen as a small device: bezel, wallpaper, and a window or two.
unsafe fn device(p: &Painter, r: R, tablet: bool, live: bool, ring: bool) {
    let rad = (r.w * 0.035).clamp(5.0, 12.0);
    p.shadow(r, rad, 18.0, if p.t.dark { 0.45 } else { 0.2 });
    p.fill(r, rad, 0x0D0F12);
    if p.t.dark {
        p.line(r, rad, 0x3A404A, 1.0);
    }
    let bezel = (r.w * 0.018).clamp(2.5, 5.0);
    let s = r.inset(bezel);
    let rs = (rad - bezel).max(2.0);
    if tablet && live {
        p.gradient(s, rs, 0xFFDD66, 0xFFB000);
    } else if tablet {
        p.gradient(s, rs, 0x3A4049, 0x2A2F36);
    } else {
        p.gradient(s, rs, 0x3E6BB5, 0x1B2F57);
    }
    // The little windows stay clear of the name above them and of the bar below, or stay away.
    let top = (r.y + if tablet { 56.0 } else { 50.0 }).max(s.y + s.h * 0.4);
    let tall = (s.y + s.h * if tablet { 0.84 } else { 0.78 }).max(top + 34.0).min(s.bottom() - if tablet { 8.0 } else { 15.0 }) - top;
    let room = tall >= 32.0;
    let paper = |x: f32, w: f32, a: f32| {
        let f = R::new(s.x + s.w * x, top, s.w * w, tall);
        p.fill_a(f, 4.0, 0xFFFFFF, a);
        f
    };
    if !tablet {
        if room {
            let f = paper(0.42, 0.46, 0.92);
            p.fill_a(R::new(f.x + 8.0, f.y + 9.0, f.w * 0.4, 4.0), 2.0, 0x1B2F57, 0.55);
            p.fill_a(R::new(f.x + 8.0, f.y + 18.0, f.w * 0.72, 3.0), 1.5, 0x1B2F57, 0.25);
            p.fill_a(R::new(f.x + 8.0, f.y + 25.0, f.w * 0.6, 3.0), 1.5, 0x1B2F57, 0.25);
        }
        let bar = R::new(s.x + s.w * 0.36, s.bottom() - 11.0, s.w * 0.28, 6.0);
        p.fill_a(bar, 3.0, 0xFFFFFF, 0.55);
    } else if live && room {
        let f = paper(0.1, 0.34, 0.95);
        p.fill_a(R::new(f.x + 8.0, f.y + 9.0, f.w * 0.5, 4.0), 2.0, 0x7A5200, 0.6);
        p.fill_a(R::new(f.x + 8.0, f.y + 19.0, f.w * 0.7, 3.0), 1.5, 0x7A5200, 0.25);
        let g = paper(0.5, 0.4, 0.42);
        for (i, k) in [0.35, 0.6, 0.45, 0.8, 0.62].into_iter().enumerate() {
            let w = (g.w - 28.0) / 5.0;
            let h = (g.h - 20.0) * k;
            p.fill_a(R::new(g.x + 8.0 + (w + 3.0) * i as f32, g.bottom() - 8.0 - h, w, h), 2.0, 0x7A5200, 0.5);
        }
    }
    if ring {
        p.line(R::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 8.0), rad + 4.0, p.t.brand, 2.0);
    }
}

unsafe fn paint_map(p: &Painter, ui: &Ui, m: &Model, area: R, labels: bool) {
    p.fill(area, 12.0, p.t.raised);
    // A quiet dot grid: this surface can be arranged.
    let mut y = area.y + 14.0;
    while y < area.bottom() - 8.0 {
        let mut x = area.x + 14.0;
        while x < area.right() - 8.0 {
            p.dot(x, y, 0.8, p.t.line_strong);
            x += 18.0;
        }
        y += 18.0;
    }
    p.line(area, 12.0, p.t.line, 1.0);
    let view = MapView::fit(&m.screens, area);
    for s in m.screens.iter().filter(|s| !s.tablet) {
        let r = view.rect(s).inset(3.0);
        device(p, r, false, true, false);
        if labels {
            p.text_in(&s.name, R::new(r.x + 14.0, r.y + 10.0, r.w - 28.0, 20.0), 13.0, Face::Semibold, Align::Left, 0xFFFFFF);
            p.text_in(&format!("{} × {}", s.w, s.h), R::new(r.x + 14.0, r.y + 28.0, r.w - 28.0, 18.0), 12.0, Face::Regular, Align::Left, 0xD3DEF2);
        }
    }
    let Some(t) = m.screens.iter().find(|s| s.tablet) else { return };
    let mut r = view.rect(t);
    if let Some(d) = &ui.drag {
        (r.x, r.y) = d.at;
    }
    let r = r.inset(3.0);
    let ring = ui.drag.is_some() || (m.connected && (ui.hover == Some(Id::Tablet) || (ui.keyboard && ui.focus == Some(Id::Tablet))));
    device(p, r, true, m.connected, ring);
    if labels {
        let (ink, sub) = if m.connected { (0x2E1F00, 0x5E4100) } else { (0xF3F4F6, 0xB7BFCA) };
        p.text_in(&friendly(&t.name), R::new(r.x + 16.0, r.y + 12.0, r.w - 32.0, 20.0), 13.0, Face::Semibold, Align::Left, ink);
        let line = if ui.drag.is_some() {
            "Drop to move the screen".to_string()
        } else if m.connected {
            format!("{} × {}, {} Hz", t.w, t.h, m.rate)
        } else if m.held {
            "Paused".to_string()
        } else {
            "Not connected".to_string()
        };
        p.text_in(&line, R::new(r.x + 16.0, r.y + 30.0, r.w - 32.0, 18.0), 12.0, Face::Regular, Align::Left, sub);
    }
}

unsafe fn title(p: &Painter, text: &str, note: &str, bad: bool) {
    p.text_in(text, R::new(CX, 32.0, 420.0, 34.0), 25.0, Face::Semibold, Align::Left, p.t.text);
    p.text_in(note, R::new(CX, 64.0, 520.0, 22.0), 14.0, Face::Regular, Align::Left, if bad { p.t.bad } else { p.t.dim });
}

unsafe fn stat(p: &Painter, r: R, label: &str, value: &str, unit: &str, history: &[f32], top: f32) {
    p.card(r);
    p.text_in(label, R::new(r.x + 20.0, r.y + 14.0, r.w - 40.0, 20.0), 13.0, Face::Regular, Align::Left, p.t.dim);
    p.text_in(value, R::new(r.x + 20.0, r.y + 36.0, r.w - 40.0, 40.0), 30.0, Face::Semibold, Align::Left, p.t.text);
    let w = p.kind.width(value, 30.0, Face::Semibold);
    p.text_in(unit, R::new(r.x + 26.0 + w, r.y + 46.0, 90.0, 24.0), 13.5, Face::Regular, Align::Left, p.t.faint);
    let chart = R::new(r.x + 20.0, r.y + 88.0, r.w - 40.0, r.h - 88.0 - 16.0);
    if history.iter().any(|v| *v > 0.0) {
        p.spark(chart, history, top, if p.t.dark { p.t.brand } else { 0xE0A000 });
    } else {
        p.fill(R::new(chart.x, chart.bottom() - 2.0, chart.w, 2.0), 1.0, p.t.line);
    }
}

unsafe fn paint_overview(p: &Painter, ui: &Ui, m: &Model) {
    let (note, bad) = sentence(m);
    title(p, "Overview", &note, bad);
    let area = map_area(Page::Overview).unwrap_or(PANEL);
    paint_map(p, ui, m, area, true);
    let (word, good) = status(m);
    let (ground, ink) = if good { (p.t.good_soft, p.t.good) } else { (p.t.hover, p.t.dim) };
    p.badge(word, area.x + 16.0, area.y + 16.0, ground, ink, true);

    let w = (CW - 32.0) / 3.0;
    let y = 392.0;
    let last = |v: &[f32]| v.last().copied().unwrap_or(0.0);
    let idle = !m.connected;
    let show = |v: f32, digits: usize| if idle { "–".to_string() } else { format!("{v:.digits$}") };
    stat(p, R::new(CX, y, w, 152.0), "Frame rate", &show(last(&m.fps), 0), "fps", &m.fps, m.rate as f32);
    stat(p, R::new(CX + w + 16.0, y, w, 152.0), "Delay to send", &show(last(&m.delay), 1), "ms", &m.delay, 16.0);
    stat(p, R::new(CX + 2.0 * (w + 16.0), y, w, 152.0), "Bandwidth", &show(last(&m.mbps), 1), "Mbps", &m.mbps, 20.0);

    let r = R::new(CX, 560.0, CW, 84.0);
    p.card(r);
    let cable = m.link == Some(LinkKind::UsbTether);
    let tile = R::new(r.x + 24.0, r.y + 20.0, 44.0, 44.0);
    p.fill(tile, 10.0, if m.connected { p.t.brand_soft } else { p.t.raised });
    let glyph = if m.connected && cable { icon::CABLE } else { icon::WIFI };
    p.icon(glyph, tile, 19.0, if m.connected { p.t.brand_text } else { p.t.dim });
    let (a, b) = if m.connected {
        (if cable { "Connected by cable" } else { "Connected by Wi-Fi" }, "Paired and encrypted end to end".to_string())
    } else if m.addresses.is_empty() {
        ("No connection", "No cable and no network found".to_string())
    } else {
        ("Ready", format!("This PC is at {}", m.addresses))
    };
    p.strong(a, R::new(r.x + 84.0, r.y + 20.0, 440.0, 22.0), p.t.text);
    p.text_in(&b, R::new(r.x + 84.0, r.y + 42.0, 440.0, 20.0), 13.0, Face::Regular, Align::Left, p.t.dim);
}

unsafe fn paint_display(p: &Painter, ui: &Ui, m: &Model) {
    title(p, "Display", "Where the tablet's screen is, and how it looks.", false);
    let map = map_area(Page::Display).unwrap_or(PANEL);
    paint_map(p, ui, m, map, true);
    p.text_in("Position", R::new(CX + CW - 150.0, 108.0, 128.0, 24.0), 13.0, Face::Semibold, Align::Left, p.t.text);

    let r = R::new(CX, 348.0, CW, 86.0);
    p.card(r);
    p.strong("Refresh rate", R::new(r.x + 24.0, r.y + 20.0, 260.0, 22.0), p.t.text);
    p.text_in("Higher is smoother and uses more power", R::new(r.x + 24.0, r.y + 42.0, 320.0, 20.0), 13.0, Face::Regular, Align::Left, p.t.dim);

    let r = R::new(CX, 450.0, CW, 166.0);
    p.card(r);
    p.strong("Picture quality", R::new(r.x + 24.0, r.y + 18.0, 300.0, 24.0), p.t.text);
}

unsafe fn paint_devices(p: &Painter, ui: &Ui, m: &Model) {
    let n = m.devices.len();
    let note = match (n, &m.asking) {
        (_, Some(who)) => format!("{} wants to pair. Press Pair tablet if it is yours.", friendly(who)),
        (0, _) => "No tablets yet.".to_string(),
        (1, _) => "One tablet can use this PC.".to_string(),
        _ => format!("{n} tablets can use this PC."),
    };
    title(p, "Devices", &note, false);
    if n == 0 {
        let r = R::new(CX, 108.0, CW, 372.0);
        p.card(r);
        let d = R::new(r.x + r.w / 2.0 - 86.0, r.y + 66.0, 172.0, 108.0);
        device(p, d, true, false, false);
        p.icon(icon::ADD, d, 26.0, 0xF3F4F6);
        p.text_in("Pair your first tablet", R::new(r.x, r.y + 206.0, r.w, 30.0), 19.0, Face::Semibold, Align::Center, p.t.text);
        p.text_in("Open CoNET on the tablet, then press Pair tablet and type the PIN.", R::new(r.x, r.y + 238.0, r.w, 24.0), 14.0, Face::Regular, Align::Center, p.t.dim);
        return;
    }
    let pages = n.div_ceil(ROWS).max(1);
    let shown: Vec<_> = m.devices.iter().skip((ui.list_page % pages) * ROWS).take(ROWS).collect();
    p.card(R::new(CX, 108.0, CW, ROW * shown.len() as f32));
    for (i, (id, name)) in shown.into_iter().enumerate() {
        let y = 108.0 + ROW * i as f32;
        if i > 0 {
            p.rule(CX + 24.0, y, CW - 48.0);
        }
        let live = m.active == Some(*id) && m.connected;
        let tile = R::new(CX + 24.0, y + 13.0, 40.0, 40.0);
        p.fill(tile, 10.0, if live { p.t.brand_soft } else { p.t.raised });
        p.icon(icon::TABLET, tile, 18.0, if live { p.t.brand_text } else { p.t.dim });
        p.strong(&friendly(name), R::new(CX + 80.0, y + 12.0, 360.0, 22.0), p.t.text);
        let sub = match (live, m.link) {
            (true, Some(LinkKind::UsbTether)) => "Connected by cable",
            (true, _) => "Connected by Wi-Fi",
            _ => "Paired",
        };
        p.text_in(sub, R::new(CX + 80.0, y + 33.0, 360.0, 20.0), 13.0, Face::Regular, Align::Left, p.t.dim);
        if live {
            p.badge("Live", CX + CW - 24.0 - 108.0 - 84.0, y + 21.0, p.t.good_soft, p.t.good, true);
        }
    }
}

unsafe fn paint_settings(p: &Painter) {
    title(p, "Settings", "Changes apply at once.", false);
    p.card(R::new(CX, 108.0, CW, 174.0));
    p.card(R::new(CX, 296.0, CW, 116.0));
    for y in [166.0, 224.0, 354.0] {
        p.rule(CX + 24.0, y, CW - 48.0);
    }
    let r = R::new(CX, 426.0, CW, 58.0);
    p.card(r);
    p.strong("Appearance", R::new(r.x + 24.0, r.y, 260.0, r.h), p.t.text);
    let r = R::new(CX, 498.0, CW, 126.0);
    p.card(r);
    p.strong(concat!("CoNET ", env!("CARGO_PKG_VERSION")), R::new(r.x + 24.0, r.y + 16.0, 300.0, 22.0), p.t.text);
    p.text_in("Free software under GPL-3.0. Based on XDisplay by Hrisit Roy.", R::new(r.x + 24.0, r.y + 38.0, 520.0, 20.0), 13.0, Face::Regular, Align::Left, p.t.dim);
}

unsafe fn paint_item(p: &Painter, ui: &Ui, it: &Item) {
    let t = p.t;
    let glow = ui.glow.get(&it.id).copied().unwrap_or(0.0);
    let down = ui.pressed == Some(it.id) && ui.hover == Some(it.id);
    let r = if down && !matches!(it.kind, Kind::Switch { .. } | Kind::Map) { it.r.inset(0.75) } else { it.r };
    let label = |ink: u32, face: Face| {
        if it.glyph.is_empty() {
            p.text_in(&it.label, r, 14.0, face, Align::Center, ink);
        } else {
            let w = p.kind.width(&it.label, 14.0, face) + 24.0;
            let x = r.x + (r.w - w) / 2.0;
            p.icon(it.glyph, R::new(x - 2.0, r.y, 18.0, r.h), 13.0, ink);
            p.text_in(&it.label, R::new(x + 24.0, r.y, w, r.h), 14.0, face, Align::Left, ink);
        }
    };
    match it.kind {
        Kind::Map => {}
        Kind::Nav { on } => {
            if on {
                if !t.dark {
                    p.shadow(r, 9.0, 8.0, 0.06);
                }
                p.fill(r, 9.0, if t.dark { t.raised } else { t.card });
            } else if glow > 0.01 {
                p.fill_a(r, 9.0, if t.dark { t.raised } else { 0xE4E6EA }, glow * 0.8);
            }
            let ink = if on { t.text } else { mix(t.dim, t.text, glow) };
            p.icon(it.glyph, R::new(r.x + 10.0, r.y, 24.0, r.h), 16.0, ink);
            p.text_in(&it.label, R::new(r.x + 44.0, r.y, r.w - 50.0, r.h), 14.0, if on { Face::Semibold } else { Face::Regular }, Align::Left, ink);
        }
        Kind::Primary => {
            p.fill(r, 9.0, mix(t.primary, t.primary_hover, glow));
            label(t.on_primary, Face::Semibold);
        }
        Kind::Button => {
            p.fill(r, 9.0, mix(t.card, t.hover, glow));
            p.line(r, 9.0, t.line_strong, 1.0);
            label(t.text, Face::Semibold);
        }
        Kind::Danger => {
            p.fill(r, 9.0, mix(t.card, t.bad_soft, glow));
            p.line(r, 9.0, mix(t.line_strong, t.bad, 0.35 + glow * 0.4), 1.0);
            label(t.bad, Face::Semibold);
        }
        Kind::Segment { on } => {
            if on {
                p.fill(r.inset(2.0), 8.0, t.primary);
                label(t.on_primary, Face::Semibold);
            } else {
                p.fill_a(r.inset(2.0), 8.0, t.hover, glow);
                label(mix(t.dim, t.text, glow), Face::Regular);
            }
        }
        Kind::Tile { on } => {
            p.fill(r, 10.0, if on { t.brand_soft } else { mix(t.card, t.raised, glow) });
            p.line(r, 10.0, if on { t.brand } else { t.line_strong }, if on { 2.0 } else { 1.0 });
            p.text_in(&it.label, R::new(r.x + 16.0, r.y + 16.0, r.w - 44.0, 24.0), 15.0, Face::Semibold, Align::Left, t.text);
            p.text_in(it.note, R::new(r.x + 16.0, r.y + 42.0, r.w - 24.0, 22.0), 12.5, Face::Regular, Align::Left, t.dim);
            if on {
                p.dot(r.right() - 22.0, r.y + 28.0, 9.0, t.brand);
                p.icon(icon::CHECK, R::new(r.right() - 31.0, r.y + 19.0, 18.0, 18.0), 10.0, 0x16130A);
            }
        }
        Kind::Switch { on } => {
            if glow > 0.01 {
                p.fill_a(r.inset(5.0), 8.0, t.hover, glow * 0.55);
            }
            p.strong(&it.label, R::new(r.x + 24.0, r.y + 9.0, r.w - 120.0, 21.0), t.text);
            p.text_in(it.note, R::new(r.x + 24.0, r.y + 29.0, r.w - 120.0, 20.0), 13.0, Face::Regular, Align::Left, t.dim);
            let k = ui.thumb.get(&it.id).copied().unwrap_or(on as u8 as f32);
            let sw = R::new(r.right() - 24.0 - 44.0, r.y + (r.h - 24.0) / 2.0, 44.0, 24.0);
            let off = if t.dark { 0x434A55 } else { 0x8C95A1 };
            p.fill(sw, 12.0, mix(off, if t.dark { t.brand } else { t.primary }, k));
            p.dot(sw.x + 12.0 + 20.0 * k, sw.y + 12.0, 9.0, mix(0xFFFFFF, if t.dark { 0x16130A } else { 0xFFFFFF }, k));
        }
    }
    if ui.keyboard && ui.focus == Some(it.id) && it.kind != Kind::Map {
        p.line(R::new(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0), 12.0, t.brand, 2.0);
    }
}

unsafe fn paint_dialog(p: &Painter, m: &Model) {
    let d = DIALOG;
    p.shadow(d, 18.0, 48.0, 0.34);
    p.fill(d, 18.0, p.t.card);
    p.line(d, 18.0, p.t.line, 1.0);
    p.text_in("Pair a tablet", R::new(d.x, d.y + 28.0, d.w, 32.0), 22.0, Face::Semibold, Align::Center, p.t.text);
    p.text_in("Open CoNET on the tablet, press Pair, and type this PIN.", R::new(d.x, d.y + 62.0, d.w, 22.0), 14.0, Face::Regular, Align::Center, p.t.dim);
    let (pin, left) = m.pin.clone().unwrap_or_else(|| ("      ".into(), 0));
    let (bw, bh, gap) = (54.0, 64.0, 10.0);
    let total = bw * 6.0 + gap * 5.0 + 14.0;
    let mut x = d.x + (d.w - total) / 2.0;
    for (i, c) in pin.chars().take(6).enumerate() {
        let b = R::new(x, d.y + 108.0, bw, bh);
        p.fill(b, 12.0, p.t.raised);
        p.line(b, 12.0, p.t.line_strong, 1.0);
        p.text_in(&c.to_string(), b, 30.0, Face::Semibold, Align::Center, p.t.text);
        x += bw + gap + if i == 2 { 14.0 } else { 0.0 };
    }
    let bar = R::new(d.x + 32.0, d.y + 196.0, d.w - 64.0, 4.0);
    p.fill(bar, 2.0, p.t.line);
    let share = left as f32 / crate::transport::pairing::PAIRING_WINDOW.as_secs_f32();
    p.fill(R::new(bar.x, bar.y, (bar.w * share.clamp(0.0, 1.0)).max(4.0), 4.0), 2.0, p.t.brand);
    p.text_in(&format!("Closes in {left} s"), R::new(d.x, d.y + 206.0, d.w, 22.0), 13.0, Face::Regular, Align::Center, p.t.dim);
}

unsafe fn paint_all(p: &mut Painter, ui: &Ui, m: &Model, items: &[Item]) {
    let t = p.t;
    p.rt.Clear(Some(&color(t.canvas, 1.0)));

    // Sidebar
    p.mark(R::new(22.0, 20.0, 34.0, 34.0));
    p.text_in("CoNET", R::new(66.0, 20.0, 130.0, 34.0), 19.0, Face::Semibold, Align::Left, t.text);
    let foot = R::new(14.0, H - 88.0, SIDE - 28.0, 70.0);
    p.fill(foot, 12.0, if t.dark { t.panel } else { 0xE9EBEE });
    let (word, good) = status(m);
    p.dot(foot.x + 20.0, foot.y + 25.0, 4.5, if good { t.good } else { t.faint });
    let name = m.device.clone().filter(|_| m.connected).unwrap_or_else(|| word.to_string());
    p.text_in(&name, R::new(foot.x + 34.0, foot.y + 14.0, foot.w - 44.0, 22.0), 13.5, Face::Semibold, Align::Left, t.text);
    let sub = match (m.connected, m.link) {
        (true, Some(LinkKind::UsbTether)) => "Cable, encrypted",
        (true, _) => "Wi-Fi, encrypted",
        (_, _) if m.held => "No tablet can connect",
        _ => "For your tablet",
    };
    p.small(sub, R::new(foot.x + 34.0, foot.y + 35.0, foot.w - 44.0, 20.0), t.dim);

    // Page
    if !t.dark {
        p.shadow(PANEL, 14.0, 10.0, 0.05);
    }
    p.fill(PANEL, 14.0, t.panel);
    p.line(PANEL, 14.0, t.line, 1.0);
    p.alpha = ui.page_in;
    // Segmented controls share one track.
    let mut track: Option<R> = None;
    let tracks = |p: &Painter, r: R| {
        p.fill(r, 10.0, t.raised);
        p.line(r, 10.0, t.line, 1.0);
    };
    match ui.page {
        Page::Overview => paint_overview(p, ui, m),
        Page::Display => paint_display(p, ui, m),
        Page::Devices => paint_devices(p, ui, m),
        Page::Settings => paint_settings(p),
    }
    let under = if m.pin.is_some() { layout(m, ui.page, None, ui.list_page, true) } else { Vec::new() };
    let page_items = if m.pin.is_some() { under.iter().collect::<Vec<_>>() } else { items.iter().collect::<Vec<_>>() };
    for it in &page_items {
        if matches!(it.kind, Kind::Segment { .. }) && !matches!(it.id, Id::Place(_)) {
            track = Some(match track {
                Some(a) if (a.y - it.r.y).abs() < 1.0 => R::new(a.x, a.y, it.r.right() - a.x, a.h),
                Some(a) => {
                    tracks(p, a);
                    it.r
                }
                None => it.r,
            });
        }
    }
    if let Some(a) = track {
        tracks(p, a);
    }
    for it in &page_items {
        if let (Id::Place(_), Kind::Segment { on: false }) = (it.id, it.kind) {
            p.line(it.r.inset(2.0), 8.0, t.line_strong, 1.0);
        }
    }
    for it in &page_items {
        p.alpha = if matches!(it.id, Id::Nav(_)) { 1.0 } else { ui.page_in };
        paint_item(p, ui, it);
    }
    p.alpha = 1.0;
    if let Some(nav) = page_items.iter().find(|i| i.id == Id::Nav(Page::Devices)) {
        if m.asking.is_some() {
            p.dot(nav.r.right() - 18.0, nav.r.y + nav.r.h / 2.0, 4.5, t.brand);
        } else if !m.devices.is_empty() {
            p.text_in(&m.devices.len().to_string(), R::new(nav.r.right() - 44.0, nav.r.y, 32.0, nav.r.h), 12.5, Face::Regular, Align::Right, t.faint);
        }
    }

    // Dialog
    if m.pin.is_some() || ui.dialog_in > 0.01 {
        // The page stays where it was, dimmed.
        p.alpha = if m.pin.is_some() { ui.dialog_in.max(0.02) } else { ui.dialog_in };
        p.fill_a(R::new(0.0, 0.0, W, H), 0.0, if t.dark { 0x000000 } else { 0x15181C }, if t.dark { 0.6 } else { 0.32 });
        if m.pin.is_some() {
            paint_dialog(p, m);
            for it in items {
                paint_item(p, ui, it);
            }
        }
        p.alpha = 1.0;
    }

    // Message
    if let Some((text, error, _)) = &ui.message {
        let w = p.kind.width(text, 14.0, Face::Semibold) + 58.0;
        let r = R::new(PANEL.x + (PANEL.w - w) / 2.0, PANEL.bottom() - 58.0, w, 42.0);
        p.shadow(r, 12.0, 22.0, 0.28);
        p.fill(r, 12.0, if t.dark { 0xF3F4F6 } else { 0x15181C });
        let (glyph, tint) = if *error { (icon::WARNING, if t.dark { 0xC4261D } else { 0xFF9D96 }) } else { (icon::CHECK, if t.dark { 0x0E8A4B } else { 0x5FE39B }) };
        p.icon(glyph, R::new(r.x + 14.0, r.y, 20.0, r.h), 13.0, tint);
        p.text_in(text, R::new(r.x + 42.0, r.y, r.w - 46.0, r.h), 14.0, Face::Semibold, Align::Left, if t.dark { 0x111418 } else { 0xFFFFFF });
    }
}

impl Ui {
    unsafe fn paint(&mut self, hwnd: HWND, shared: &HostShared) {
        let m = self.model(shared);
        let items = self.items(&m);
        let theme = theme_for(m.settings.theme);
        if self.caption != Some(theme.dark) {
            self.caption = Some(theme.dark);
            paint_caption(hwnd, theme);
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let fits = self.target.as_ref().is_some_and(|t| {
            let s = t.GetPixelSize();
            (s.width, s.height) == (rc.right.max(1) as u32, rc.bottom.max(1) as u32)
        });
        if dpi != self.dpi || !fits {
            self.dpi = dpi;
            self.target = None;
        }
        if self.target.is_none() {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: self.dpi,
                dpiY: self.dpi,
                ..Default::default()
            };
            let size = D2D_SIZE_U { width: rc.right.max(1) as u32, height: rc.bottom.max(1) as u32 };
            let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd, pixelSize: size, presentOptions: D2D1_PRESENT_OPTIONS_NONE };
            match self.d2d.CreateHwndRenderTarget(&props, &hprops) {
                Ok(t) => self.target = Some(t),
                Err(e) => {
                    warn!("Could not draw the window: {e}");
                    return;
                }
            }
        }
        let Some(rt) = self.target.clone() else { return };
        rt.BeginDraw();
        if let Ok(brush) = rt.CreateSolidColorBrush(&color(0, 1.0), None) {
            let base: ID2D1RenderTarget = rt.clone().into();
            let mut p = Painter { rt: &base, d2d: &self.d2d, brush, kind: &self.kind, t: theme, alpha: 1.0 };
            paint_all(&mut p, self, &m, &items);
        }
        if rt.EndDraw(None, None).is_err() {
            self.target = None;
        }
    }

    fn hit(&mut self, shared: &HostShared, x: f32, y: f32) -> Option<Id> {
        let m = self.model(shared);
        self.items(&m).iter().rev().find(|i| i.r.contains(x, y)).map(|i| i.id)
    }
}

/// Windows 11 paints the caption in the window's own colors; Windows 10 only gets dark or light.
unsafe fn paint_caption(hwnd: HWND, t: &Theme) {
    let bgr = |rgb: u32| ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | (rgb >> 16);
    for (attr, value) in [(20, t.dark as u32), (35, bgr(t.canvas)), (36, bgr(t.canvas)), (34, bgr(t.line))] {
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(attr), &value as *const u32 as *const _, 4);
    }
}

/// What to attach to a bug report. No names, addresses or PINs.
fn report(m: &Model) -> String {
    let avg = |v: &[f32]| if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 };
    format!(
        "CoNET {}\nConnected: {}\nLink: {:?}\nScreens: {}\nRate: {} Hz (panel {} Hz)\nQuality: {}\nLast minute: {:.0} fps, {:.1} ms, {:.1} Mbps\nDriver: {}\nPaired tablets: {}\n{:?}\n",
        env!("CARGO_PKG_VERSION"),
        m.connected,
        m.link,
        m.screens.iter().map(|s| format!("{}x{} at {},{}{}", s.w, s.h, s.x, s.y, if s.tablet { " (tablet)" } else { "" })).collect::<Vec<_>>().join("; "),
        m.rate,
        m.panel_hz,
        if m.kbps == 0 { "auto".to_string() } else { format!("{} Mbps", m.kbps / 1000) },
        avg(&m.fps),
        avg(&m.delay),
        avg(&m.mbps),
        m.driver,
        m.devices.len(),
        m.settings
    )
}

unsafe fn to_clipboard(hwnd: HWND, text: &str) -> bool {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let t = wide(text);
    let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, t.len() * 2) else { return false };
    let dst = GlobalLock(mem) as *mut u16;
    if dst.is_null() {
        return false;
    }
    std::ptr::copy_nonoverlapping(t.as_ptr(), dst, t.len());
    let _ = GlobalUnlock(mem);
    if OpenClipboard(hwnd).is_err() {
        return false;
    }
    let _ = EmptyClipboard();
    let ok = SetClipboardData(13, HANDLE(mem.0)).is_ok();
    let _ = CloseClipboard();
    ok
}

// ------------------------------------------------------------------------------------------------
// Actions
// ------------------------------------------------------------------------------------------------

fn open(hwnd: HWND, what: &str) -> bool {
    let target = wide(what);
    unsafe { ShellExecuteW(hwnd, w!("open"), PCWSTR(target.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL).0 as isize > 32 }
}

/// Carries out a press. Returns false only for Quit.
fn act(ui: &mut Ui, shared: &Arc<HostShared>, hwnd: HWND, id: Id) -> bool {
    match id {
        Id::Tablet => {}
        Id::Nav(page) => ui.go(page),
        Id::Place(side) => {
            if !shared.client_connected.load(Ordering::Relaxed) {
                ui.say("Connect a tablet first", true);
            } else {
                put(ui, shared, side);
            }
        }
        Id::Theme(choice) => shared.change_settings(|s| s.theme = choice),
        Id::Report => {
            let text = report(&ui.model(shared));
            let ok = unsafe { to_clipboard(hwnd, &text) };
            ui.say(if ok { "Report copied" } else { "The clipboard is busy. Try again." }, !ok);
        }
        Id::CopyAddress => {
            // One address: the cable's, which comes first, or else the network's.
            let all = ui.model(shared).addresses;
            let one = all.split("  ·  ").next().unwrap_or_default();
            let ok = !one.is_empty() && unsafe { to_clipboard(hwnd, one) };
            ui.say(if ok { format!("Copied {one}") } else { "The clipboard is busy. Try again.".into() }, !ok);
        }
        Id::License => {
            let file = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("LICENSE.txt")));
            if !file.is_some_and(|f| f.exists() && open(hwnd, &f.display().to_string())) {
                ui.say("LICENSE.txt is missing next to CoNET", true);
            }
        }
        Id::Rate(hz) => {
            shared.change_settings(|s| s.fps = hz);
            if shared.client_connected.load(Ordering::Relaxed) {
                shared.choose_fps(hz);
                // The monitor runs at the stream's rate. Changing its mode takes a moment, so it
                // happens off this thread.
                let s = shared.clone();
                std::thread::spawn(move || {
                    let (w, h) = {
                        let d = s.display.lock().unwrap_or_else(|e| e.into_inner());
                        (d.width, d.height)
                    };
                    crate::capture::virtual_display::attach(hz, w, h);
                    s.refresh_display_geometry();
                    s.request_idr.store(true, Ordering::Relaxed);
                });
            }
            ui.say(format!("Refresh rate set to {hz} Hz"), false);
        }
        Id::Quality(0) => {
            shared.change_settings(|s| s.kbps = 0);
            shared.choose_auto_bitrate();
            ui.say("Picture quality follows the connection", false);
        }
        Id::Quality(kbps) => {
            shared.change_settings(|s| s.kbps = kbps);
            shared.choose_bitrate_kbps(kbps);
            ui.say(format!("Picture quality set to {} Mbps", kbps / 1000), false);
        }
        Id::Pair => {
            shared.resume();
            shared.pairing.open_pairing();
            ui.message = None;
        }
        Id::CancelPair => shared.pairing.close_pairing(),
        Id::Link => {
            if shared.hold.load(Ordering::Relaxed) {
                shared.resume();
                ui.say("Your tablet can connect again", false);
            } else {
                shared.hold_connections();
                ui.say("Paused. No tablet can connect until you press Connect.", false);
            }
        }
        Id::AutoConnect => {
            shared.change_settings(|s| s.auto_connect = !s.auto_connect);
            let on = shared.settings().auto_connect;
            if on {
                shared.resume();
            } else if !shared.client_connected.load(Ordering::Relaxed) {
                shared.hold.store(true, Ordering::Relaxed);
            }
        }
        Id::StartWithWindows => {
            let want = !settings::starts_with_windows();
            if !settings::set_start_with_windows(want) {
                ui.say("Windows did not save the startup setting", true);
            }
        }
        Id::Input => {
            shared.change_settings(|s| s.input = !s.input);
            if !shared.settings().input {
                // Nothing may stay pressed once the tablet can no longer release it.
                shared.injector.lock().unwrap_or_else(|e| e.into_inner()).release_all();
                shared.keyboard.release_all();
            }
        }
        Id::IdleSaver => shared.change_settings(|s| s.idle_saver = !s.idle_saver),
        Id::AdbAssist => {
            if !shared.settings().adb_assist && crate::adb_assist::adb_path().is_none() {
                ui.say("This needs adb from the Android SDK, which is not installed", true);
            } else {
                shared.change_settings(|s| s.adb_assist = !s.adb_assist);
            }
        }
        Id::Forget(client) => match ui.confirm {
            Some((c, at)) if c == client && at.elapsed() < Duration::from_secs(4) => {
                ui.confirm = None;
                let active = shared.session.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.client_id);
                shared.pairing.forget(&client);
                // A forgotten tablet must not keep the screen it already has.
                if active == Some(client) {
                    shared.disconnect.notify_one();
                }
                ui.say("Tablet forgotten. It needs a new PIN to come back.", false);
            }
            _ => ui.confirm = Some((client, Instant::now())),
        },
        Id::MoreTablets => ui.list_page += 1,
        Id::Displays => {
            if !open(hwnd, "ms-settings:display") {
                ui.say("Could not open Windows settings", true);
            }
        }
        Id::Redraw => {
            if shared.client_connected.load(Ordering::Relaxed) {
                shared.request_idr.store(true, Ordering::SeqCst);
                ui.say("Sent a fresh picture to the tablet", false);
            } else {
                ui.say("No tablet is connected", true);
            }
        }
        Id::Logs => {
            let dir = crate::log_writer::log_dir().map(|d| d.display().to_string()).unwrap_or_default();
            if dir.is_empty() || !open(hwnd, &dir) {
                ui.say("Could not open the log folder", true);
            }
        }
        Id::Quit => return false,
    }
    true
}

/// Finishes a drag: snaps the tablet into place and moves the real monitor there.
fn drop_tablet(ui: &mut Ui, shared: &Arc<HostShared>, at: (f32, f32)) {
    let m = ui.model(shared);
    let Some(t) = m.screens.iter().find(|s| s.tablet) else { return };
    let Some(area) = map_area(ui.page) else { return };
    let (x, y) = MapView::fit(&m.screens, area).to_desktop(at.0, at.1);
    place(ui, shared, &m, t, x, y);
}

fn place(ui: &mut Ui, shared: &Arc<HostShared>, m: &Model, t: &Screen, x: i32, y: i32) {
    let others: Vec<Screen> = m.screens.iter().filter(|s| !s.tablet).cloned().collect();
    let (x, y) = snap(x, y, t.w, t.h, &others);
    if (x, y) == (t.x, t.y) {
        return;
    }
    #[cfg(test)]
    if tests::place_seen(x, y) {
        return;
    }
    if shared.move_tablet(x, y) {
        ui.say("Screen moved", false);
    } else {
        ui.say("Windows did not accept that position", true);
    }
}

/// Puts the tablet on that side of the PC, lined up with it.
fn put(ui: &mut Ui, shared: &Arc<HostShared>, side: Side) {
    let m = ui.model(shared);
    let (Some(t), Some(pc)) = (m.screens.iter().find(|s| s.tablet), m.screens.iter().find(|s| !s.tablet && s.x == 0 && s.y == 0)) else {
        return;
    };
    let (x, y) = match side {
        Side::Left => (-t.w, 0),
        Side::Right => (pc.w, 0),
        Side::Above => (0, -t.h),
        Side::Below => (0, pc.h),
    };
    place(ui, shared, &m, t, x, y);
}

/// Arrow keys move the focused tablet from side to side.
fn nudge(ui: &mut Ui, shared: &Arc<HostShared>, key: VIRTUAL_KEY) -> bool {
    if ui.focus != Some(Id::Tablet) {
        return false;
    }
    let side = match key {
        VK_LEFT => Side::Left,
        VK_RIGHT => Side::Right,
        VK_UP => Side::Above,
        VK_DOWN => Side::Below,
        _ => return false,
    };
    put(ui, shared, side);
    true
}

// ------------------------------------------------------------------------------------------------
// Window and tray
// ------------------------------------------------------------------------------------------------

unsafe fn app_icon() -> HICON {
    let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).map(|h| HINSTANCE(h.0)).unwrap_or_default();
    LoadIconW(module, PCWSTR(1 as *const u16)).or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default()
}

unsafe fn tray(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: app_icon(),
        ..Default::default()
    };
    let tip = match SHARED.get() {
        Some(s) if s.client_connected.load(Ordering::Relaxed) => "CoNET: tablet connected",
        Some(s) if s.hold.load(Ordering::Relaxed) => "CoNET: paused",
        _ => "CoNET: waiting for your tablet",
    };
    let tip = wide(tip);
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

unsafe fn balloon(hwnd: HWND, title: &str, text: &str) {
    let mut nid = tray(hwnd);
    nid.uFlags |= NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    let put = |dst: &mut [u16], s: &str| {
        let v: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
        dst[..v.len()].copy_from_slice(&v);
    };
    put(&mut nid.szInfoTitle, title);
    put(&mut nid.szInfo, text);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn show(hwnd: HWND) {
    let _ = ShowWindow(hwnd, SW_RESTORE);
    let _ = SetForegroundWindow(hwnd);
}

unsafe fn quit(hwnd: HWND) -> ! {
    if let Some(shared) = SHARED.get() {
        shared.is_running.store(false, Ordering::SeqCst);
        // Tell the tablet rather than leave it to time out.
        shared.hold_connections();
        std::thread::sleep(Duration::from_millis(350));
        if !shared.went_down.load(Ordering::Relaxed) {
            shared.session_ended();
        }
    }
    let _ = KillTimer(hwnd, TIMER_TICK);
    let _ = Shell_NotifyIconW(NIM_DELETE, &tray(hwnd));
    crate::capture::virtual_display::detach();
    std::process::exit(0);
}

unsafe fn tray_menu(hwnd: HWND) {
    let Some(shared) = SHARED.get() else { return };
    let Ok(menu) = CreatePopupMenu() else { return };
    let link = if shared.client_connected.load(Ordering::Relaxed) {
        "Disconnect"
    } else if shared.hold.load(Ordering::Relaxed) {
        "Connect"
    } else {
        "Pause"
    };
    for (id, text) in [(CMD_OPEN, "Open CoNET"), (CMD_PAIR, "Pair a tablet"), (CMD_LINK, link), (0, ""), (CMD_QUIT, "Quit CoNET")] {
        let t = wide(text);
        let flags = if id == 0 { MF_SEPARATOR } else { MF_STRING };
        let _ = AppendMenuW(menu, flags, id, PCWSTR(t.as_ptr()));
    }
    let mut at = POINT::default();
    let _ = GetCursorPos(&mut at);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_BOTTOMALIGN | TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, None);
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

/// `None` while a button acts: Windows may send this window messages in the middle of that (moving
/// a monitor does), and waiting here for this very thread would freeze the window for good. What
/// such a message would have changed, `paint` reads afresh.
fn with_ui<T>(f: impl FnOnce(&mut Ui, &Arc<HostShared>) -> T) -> Option<T> {
    let shared = SHARED.get()?;
    let mut guard = match UI.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    guard.as_mut().map(|ui| f(ui, shared))
}

unsafe fn repaint(hwnd: HWND) {
    let _ = InvalidateRect(hwnd, None, false);
}

/// Repaints, and keeps repainting until every animation has settled.
unsafe fn stir(hwnd: HWND) {
    SetTimer(hwnd, TIMER_FRAME, 15, None);
    repaint(hwnd);
}

fn press(hwnd: HWND, id: Id) {
    #[cfg(test)]
    if tests::press_seen(id) {
        return;
    }
    let keep = with_ui(|ui, shared| act(ui, shared, hwnd, id)).unwrap_or(true);
    unsafe {
        if !keep {
            quit(hwnd);
        }
        stir(hwnd);
    }
}

/// Client size for `dpi`, as an outer window size.
unsafe fn outer_size(dpi: u32) -> (i32, i32) {
    let k = dpi as f32 / 96.0;
    let mut rc = RECT { left: 0, top: 0, right: (W * k).round() as i32, bottom: (H * k).round() as i32 };
    let _ = windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut rc, STYLE, false, WINDOW_EX_STYLE(0), dpi);
    (rc.right - rc.left, rc.bottom - rc.top)
}

const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);

fn point(lp: LPARAM, dpi: f32) -> (f32, f32) {
    let x = (lp.0 & 0xFFFF) as i16 as f32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
    (x * 96.0 / dpi, y * 96.0 / dpi)
}

unsafe fn on_tick(hwnd: HWND) {
    let news = with_ui(|ui, shared| {
        let (frames, us, bytes) = shared.stats.totals();
        let (f0, u0, b0, at) = ui.totals;
        let secs = at.elapsed().as_secs_f32().max(0.1);
        let n = frames.saturating_sub(f0);
        let live = shared.client_connected.load(Ordering::Relaxed);
        let delay = if n > 0 { us.saturating_sub(u0) as f32 / n as f32 / 1000.0 } else { ui.delay.back().copied().unwrap_or(0.0) };
        ui.totals = (frames, us, bytes, Instant::now());
        for (list, value) in [
            (&mut ui.fps, n as f32 / secs),
            (&mut ui.delay, if live { delay } else { 0.0 }),
            (&mut ui.mbps, bytes.saturating_sub(b0) as f32 * 8.0 / 1e6 / secs),
        ] {
            list.push_back(value);
            while list.len() > HISTORY {
                list.pop_front();
            }
        }
        if ui.message.as_ref().is_some_and(|(_, _, at)| at.elapsed() > Duration::from_secs(5)) {
            ui.message = None;
        }
        if ui.confirm.is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(4)) {
            ui.confirm = None;
        }
        let asking = shared.pairing.pair_request();
        let new_asking = (asking.is_some() && asking != ui.last_asking).then(|| asking.clone()).flatten();
        ui.last_asking = asking;
        let connected = shared.client_connected.load(Ordering::Relaxed);
        let changed = connected != ui.was_connected;
        ui.was_connected = connected;
        (new_asking, changed)
    });
    if let Some((asking, changed)) = news {
        if changed {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &tray(hwnd));
        }
        if let Some(name) = asking {
            balloon(hwnd, &format!("{} wants to pair", friendly(&name)), "Open CoNET and press Pair a tablet, if this is yours.");
        }
    }
    if IsWindowVisible(hwnd).as_bool() {
        stir(hwnd);
    }
}

unsafe fn on_key(hwnd: HWND, key: VIRTUAL_KEY) {
    if key == VK_ESCAPE {
        let cancelled = with_ui(|ui, shared| {
            let pairing = shared.pairing.pairing_open().is_some();
            shared.pairing.close_pairing();
            ui.drag.take().is_some() || pairing
        })
        .unwrap_or(false);
        if cancelled {
            let _ = ReleaseCapture();
        } else {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        repaint(hwnd);
        return;
    }
    let chosen = with_ui(|ui, shared| {
        ui.keyboard = true;
        match key {
            VK_TAB => {
                let m = ui.model(shared);
                let ids: Vec<Id> = ui.items(&m).iter().map(|i| i.id).collect();
                let back = GetKeyState(VK_SHIFT.0 as i32) < 0;
                let at = ui.focus.and_then(|f| ids.iter().position(|i| *i == f));
                let next = match (at, back) {
                    (None, false) => 0,
                    (None, true) => ids.len() - 1,
                    (Some(i), false) => (i + 1) % ids.len(),
                    (Some(i), true) => (i + ids.len() - 1) % ids.len(),
                };
                ui.focus = ids.get(next).copied();
                None
            }
            VK_RETURN | VK_SPACE => ui.focus,
            k => {
                nudge(ui, shared, k);
                None
            }
        }
    })
    .flatten();
    if let Some(id) = chosen {
        press(hwnd, id);
    }
    repaint(hwnd);
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let taskbar = TASKBAR_CREATED.load(Ordering::Relaxed);
    if taskbar != 0 && msg == taskbar {
        let _ = Shell_NotifyIconW(NIM_ADD, &tray(hwnd));
        return LRESULT(0);
    }
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            with_ui(|ui, shared| ui.paint(hwnd, shared));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            if wp.0 == TIMER_FRAME {
                let moving = with_ui(|ui, shared| ui.animate(shared)).unwrap_or(false);
                if !moving || !IsWindowVisible(hwnd).as_bool() {
                    let _ = KillTimer(hwnd, TIMER_FRAME);
                }
                repaint(hwnd);
            } else {
                on_tick(hwnd);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            repaint(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let rc = &*(lp.0 as *const RECT);
            with_ui(|ui, _| {
                ui.dpi = (wp.0 & 0xFFFF) as f32;
                ui.target = None;
            });
            let _ = SetWindowPos(hwnd, None, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            repaint(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            with_ui(|ui, _| ui.target = None);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
            let changed = with_ui(|ui, shared| {
                let (x, y) = point(lp, ui.dpi);
                if let Some(d) = &mut ui.drag {
                    d.at = (x - d.grab.0, y - d.grab.1);
                    return true;
                }
                let hover = ui.hit(shared, x, y);
                let changed = hover != ui.hover;
                ui.hover = hover;
                changed
            });
            if changed == Some(true) {
                stir(hwnd);
            }
            LRESULT(0)
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with_ui(|ui, _| ui.hover = None);
            stir(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let shape = with_ui(|ui, _| match (ui.drag.is_some(), ui.hover) {
                (true, _) | (_, Some(Id::Tablet)) => IDC_SIZEALL,
                (_, Some(_)) => IDC_HAND,
                _ => IDC_ARROW,
            });
            if let Ok(c) = LoadCursorW(None, shape.unwrap_or(IDC_ARROW)) {
                SetCursor(c);
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            with_ui(|ui, shared| {
                let (x, y) = point(lp, ui.dpi);
                ui.keyboard = false;
                let id = ui.hit(shared, x, y);
                ui.hover = id;
                ui.pressed = id;
                ui.focus = id;
                if id == Some(Id::Tablet) {
                    let m = ui.model(shared);
                    if let Some(t) = m.screens.iter().find(|s| s.tablet) {
                        let Some(area) = map_area(ui.page) else { return };
                        let r = MapView::fit(&m.screens, area).rect(t);
                        ui.drag = Some(Drag { grab: (x - r.x, y - r.y), at: (r.x, r.y) });
                    }
                }
            });
            SetCapture(hwnd);
            stir(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // Before letting go of the mouse: that sends WM_CAPTURECHANGED, which forgets the press.
            let (pressed, drag) = with_ui(|ui, _| (ui.pressed.take(), ui.drag.take())).unwrap_or_default();
            let _ = ReleaseCapture();
            let id = with_ui(|ui, shared| {
                if let Some(d) = drag {
                    drop_tablet(ui, shared, d.at);
                    return None;
                }
                let (x, y) = point(lp, ui.dpi);
                // Released elsewhere: the press is taken back.
                pressed.filter(|p| ui.hit(shared, x, y) == Some(*p))
            })
            .flatten();
            if let Some(id) = id {
                press(hwnd, id);
            }
            stir(hwnd);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_ui(|ui, _| {
                ui.drag = None;
                ui.pressed = None;
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            on_key(hwnd, VIRTUAL_KEY(wp.0 as u16));
            LRESULT(0)
        }
        WM_TRAY => {
            match (lp.0 & 0xFFFF) as u32 {
                WM_RBUTTONUP => tray_menu(hwnd),
                WM_LBUTTONUP | NIN_BALLOONUSERCLICK => show(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match wp.0 & 0xFFFF {
                CMD_OPEN => show(hwnd),
                CMD_PAIR => {
                    show(hwnd);
                    press(hwnd, Id::Pair);
                }
                CMD_LINK => press(hwnd, Id::Link),
                CMD_QUIT => quit(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            if let Some(shared) = SHARED.get() {
                if !shared.settings().tray_hint_shown {
                    shared.change_settings(|s| s.tray_hint_shown = true);
                    balloon(hwnd, "CoNET is still running", "It waits here for your tablet. Right-click the icon to quit.");
                }
            }
            LRESULT(0)
        }
        // Windows is shutting down or the user is signing out: the normal exit path will not run.
        WM_ENDSESSION => {
            if wp.0 != 0 {
                if let Some(shared) = SHARED.get() {
                    if !shared.went_down.load(Ordering::Relaxed) {
                        shared.session_ended();
                    }
                    shared.is_running.store(false, Ordering::SeqCst);
                }
                crate::capture::virtual_display::detach();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The window, not shown yet, and its state.
unsafe fn create_window() -> windows::core::Result<HWND> {
    let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).map(|h| HINSTANCE(h.0))?;
    let class = WNDCLASSW { lpfnWndProc: Some(window_proc), hInstance: module, hIcon: app_icon(), lpszClassName: w!("CoNETWindow"), ..Default::default() };
    RegisterClassW(&class);
    let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("CoNETWindow"), w!("CoNET"), STYLE, CW_USEDEFAULT, CW_USEDEFAULT, W as i32, H as i32, None, None, module, None)?;
    let dpi = GetDpiForWindow(hwnd).max(96);
    *UI.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ui::new(d2d, dpi as f32)?);
    let (w, h) = outer_size(dpi);
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let _ = SetWindowPos(hwnd, None, ((sw - w) / 2).max(0), ((sh - h) / 2).max(0), w, h, SWP_NOZORDER);
    Ok(hwnd)
}

unsafe fn run_window(shared: &Arc<HostShared>, visible: bool) -> windows::core::Result<()> {
    let hwnd = create_window()?;
    if visible {
        show(hwnd);
    }
    TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
    let _ = Shell_NotifyIconW(NIM_ADD, &tray(hwnd));
    SetTimer(hwnd, TIMER_TICK, 1000, None);
    info!("CoNET window ready");
    if shared.went_down.load(Ordering::Relaxed) {
        balloon(hwnd, "CoNET is paused", "This PC restarted while your tablet was connected. Open CoNET to continue.");
    }

    let mut msg = MSG::default();
    while shared.is_running.load(Ordering::Relaxed) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    let _ = Shell_NotifyIconW(NIM_DELETE, &tray(hwnd));
    Ok(())
}

pub fn spawn(shared: Arc<HostShared>, visible: bool) {
    let _ = SHARED.set(shared.clone());
    let spawned = std::thread::Builder::new().name("conet-window".into()).spawn(move || {
        crate::shared::attach_to_default_desktop();
        if let Err(e) = unsafe { run_window(&shared, visible) } {
            warn!("The CoNET window could not be created: {e}");
        }
    });
    if let Err(e) = spawned {
        warn!("The CoNET window thread could not start: {e}");
    }
}

/// Takes XDisplay's single-instance lock. If XDisplay is running, offers to close it. `None` means
/// the user kept XDisplay, so CoNET must not start.
pub fn take_over_from_xdisplay() -> Option<HANDLE> {
    use windows::Win32::System::Threading::CreateMutexW;
    const NAME: PCWSTR = w!("Global\\XDisplayHostSingleInstanceMutex");
    unsafe {
        let handle = CreateMutexW(None, true, NAME).ok()?;
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Some(handle);
        }
        let _ = CloseHandle(handle);
        let answer = MessageBoxW(
            None,
            w!("XDisplay is running and uses the same virtual screen, so only one of the two can run.\n\nClose XDisplay and start CoNET?"),
            w!("CoNET"),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        );
        if answer != IDYES {
            return None;
        }
        if let Ok(window) = FindWindowW(w!("XDisplayDashboardClass"), None) {
            // XDisplay's own tray Exit command, so it puts its monitor away.
            let _ = PostMessageW(window, WM_COMMAND, WPARAM(1003), LPARAM(0));
        }
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            let handle = CreateMutexW(None, true, NAME).ok()?;
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return Some(handle);
            }
            let _ = CloseHandle(handle);
        }
        MessageBoxW(None, w!("XDisplay did not close. Quit it from its tray icon, then start CoNET again."), w!("CoNET"), MB_ICONWARNING);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGES: [Page; 4] = [Page::Overview, Page::Display, Page::Devices, Page::Settings];

    static PRESSED: Mutex<Vec<Id>> = Mutex::new(Vec::new());
    static PLACED: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());

    /// Notes a press. True for those whose effect reaches outside CoNET: a test only notes them.
    pub fn press_seen(id: Id) -> bool {
        PRESSED.lock().unwrap().push(id);
        matches!(id, Id::StartWithWindows | Id::AdbAssist | Id::Displays | Id::Logs | Id::Report | Id::CopyAddress | Id::License | Id::Quit)
    }

    /// Notes a move of the monitor, which no test may carry out.
    pub fn place_seen(x: i32, y: i32) -> bool {
        PLACED.lock().unwrap().push((x, y));
        true
    }

    unsafe fn mouse(hwnd: HWND, msg: u32, x: f32, y: f32) {
        let k = with_ui(|ui, _| ui.dpi).unwrap() / 96.0;
        let (px, py) = ((x * k).round() as i32, (y * k).round() as i32);
        SendMessageW(hwnd, msg, WPARAM((msg != WM_LBUTTONUP) as usize), LPARAM(((py << 16) | (px & 0xFFFF)) as isize));
    }

    unsafe fn click(hwnd: HWND, r: R) -> Vec<Id> {
        PRESSED.lock().unwrap().clear();
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        mouse(hwnd, WM_MOUSEMOVE, x, y);
        mouse(hwnd, WM_LBUTTONDOWN, x, y);
        mouse(hwnd, WM_LBUTTONUP, x, y);
        PRESSED.lock().unwrap().clone()
    }

    fn shown() -> Vec<(Id, R)> {
        with_ui(|ui, shared| {
            let m = ui.model(shared);
            ui.items(&m).iter().map(|i| (i.id, i.r)).collect()
        })
        .unwrap()
    }

    unsafe fn click_on(hwnd: HWND, page: Page, id: Id) {
        with_ui(|ui, _| ui.page = page);
        let r = shown().into_iter().find(|i| i.0 == id).unwrap_or_else(|| panic!("{id:?} is not on {page:?}")).1;
        assert_eq!(click(hwnd, r), vec![id], "a click on {id:?}");
    }

    /// Real mouse messages to the real window: every control on every page must answer a click,
    /// and those that stay inside CoNET must do what they say.
    #[test]
    fn every_control_answers_a_real_mouse_click() {
        unsafe {
            std::env::set_var("CONET_NO_DISPLAY_CHANGES", "1");
            let display = crate::capture::ActiveDisplayInfo { hmonitor: 0, left: 0, top: 0, width: 2880, height: 1800, refresh_hz: 144 };
            let pairing = Arc::new(crate::transport::PairingStore::load(None));
            pairing.open_pairing();
            for i in 0..9u8 {
                let _ = pairing.complete_pairing([i; conet_common::CLIENT_ID_LEN], &format!("Pad {i}"));
            }
            pairing.close_pairing();
            let injector = crate::input::PointerInjector::new(2880, 1800).unwrap();
            let shared = Arc::new(HostShared::with_pairing(injector, display, pairing));
            assert!(SHARED.set(shared.clone()).is_ok(), "only this test opens the window");
            let hwnd = create_window().unwrap();

            let mut answered: Vec<Id> = Vec::new();
            for connected in [false, true] {
                for page in PAGES {
                    shared.client_connected.store(connected, Ordering::Relaxed);
                    with_ui(|ui, _| ui.page = page);
                    for (id, _) in shown() {
                        // Dragged below; its rate would start a display change while connected.
                        if id == Id::Tablet || (connected && matches!(id, Id::Rate(_))) {
                            continue;
                        }
                        shared.pairing.close_pairing();
                        with_ui(|ui, _| {
                            ui.confirm = None;
                            ui.list_page = 0;
                        });
                        click_on(hwnd, page, id);
                        answered.push(id);
                        shared.client_connected.store(connected, Ordering::Relaxed);
                    }
                }
            }
            shared.client_connected.store(false, Ordering::Relaxed);
            for want in [
                Id::Pair,
                Id::Link,
                Id::Redraw,
                Id::MoreTablets,
                Id::AutoConnect,
                Id::StartWithWindows,
                Id::AdbAssist,
                Id::Input,
                Id::IdleSaver,
                Id::Displays,
                Id::Logs,
                Id::Report,
                Id::License,
                Id::Quit,
            ] {
                assert!(answered.contains(&want), "{want:?} was never on screen");
            }

            for page in [Page::Overview, Page::Devices] {
                shared.pairing.close_pairing();
                click_on(hwnd, page, Id::Pair);
                assert!(shared.pairing.pairing_open().is_some(), "Pair tablet opens pairing");
                assert_eq!(shown().len(), 1, "only Cancel can be pressed while the PIN shows");
                click_on(hwnd, page, Id::CancelPair);
                assert!(shared.pairing.pairing_open().is_none(), "Cancel closes pairing");
            }
            for to in PAGES {
                click_on(hwnd, Page::Overview, Id::Nav(to));
                assert_eq!(with_ui(|ui, _| ui.page), Some(to));
            }
            for hz in settings::RATES {
                click_on(hwnd, Page::Display, Id::Rate(hz));
                assert_eq!(shared.settings().fps, hz);
            }
            with_ui(|ui, _| ui.page = Page::Display);
            for (id, _) in shown() {
                if let Id::Quality(kbps) = id {
                    click_on(hwnd, Page::Display, id);
                    assert_eq!(shared.settings().kbps, kbps);
                }
            }
            for theme in [1u8, 2, 0] {
                click_on(hwnd, Page::Settings, Id::Theme(theme));
                assert_eq!(shared.settings().theme, theme);
            }
            let flags = || {
                let s = shared.settings();
                (s.auto_connect, s.input, s.idle_saver)
            };
            let (a, i, s) = flags();
            click_on(hwnd, Page::Settings, Id::Input);
            click_on(hwnd, Page::Settings, Id::IdleSaver);
            click_on(hwnd, Page::Settings, Id::AutoConnect);
            assert_eq!(flags(), (!a, !i, !s));
            shared.resume();
            click_on(hwnd, Page::Overview, Id::Link);
            assert!(shared.hold.load(Ordering::Relaxed), "Pause pauses");
            click_on(hwnd, Page::Overview, Id::Link);
            assert!(!shared.hold.load(Ordering::Relaxed), "Connect resumes");

            with_ui(|ui, _| ui.page = Page::Devices);
            let first = shown().into_iter().map(|i| i.0).find(|i| matches!(i, Id::Forget(_))).unwrap();
            let before = shared.pairing.device_count();
            with_ui(|ui, _| ui.confirm = None);
            click_on(hwnd, Page::Devices, first);
            assert_eq!(shared.pairing.device_count(), before, "the first click only asks");
            click_on(hwnd, Page::Devices, first);
            assert_eq!(shared.pairing.device_count(), before - 1, "the second one forgets");

            shared.client_connected.store(true, Ordering::Relaxed);
            shared.request_idr.store(false, Ordering::SeqCst);
            click_on(hwnd, Page::Overview, Id::Redraw);
            assert!(shared.request_idr.load(Ordering::SeqCst), "Redraw asks for a fresh picture");
            for page in [Page::Overview, Page::Display] {
                with_ui(|ui, _| ui.page = page);
                let r = shown().into_iter().find(|i| i.0 == Id::Tablet).unwrap().1;
                let area = map_area(page).unwrap();
                PLACED.lock().unwrap().clear();
                let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                mouse(hwnd, WM_LBUTTONDOWN, x, y);
                mouse(hwnd, WM_MOUSEMOVE, area.x + 30.0, y + 5.0);
                mouse(hwnd, WM_LBUTTONUP, area.x + 30.0, y + 5.0);
                assert_eq!(PLACED.lock().unwrap().len(), 1, "dragging the tablet on {page:?} moves the screen");
            }
            // Pressed on a button but released elsewhere: taken back.
            shared.client_connected.store(false, Ordering::Relaxed);
            with_ui(|ui, _| ui.page = Page::Overview);
            let r = shown().into_iter().find(|i| i.0 == Id::Pair).unwrap().1;
            PRESSED.lock().unwrap().clear();
            mouse(hwnd, WM_LBUTTONDOWN, r.x + 8.0, r.y + 8.0);
            mouse(hwnd, WM_LBUTTONUP, PANEL.x + 20.0, PANEL.bottom() - 4.0);
            assert!(PRESSED.lock().unwrap().is_empty());
            // Messages that arrive while a button acts are let through instead of locking up.
            with_ui(|_, _| {
                for msg in [WM_SIZE, WM_MOUSEMOVE, WM_CAPTURECHANGED, WM_DISPLAYCHANGE, WM_TIMER, WM_LBUTTONDOWN, WM_LBUTTONUP, 0x02A3] {
                    SendMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
                }
            })
            .unwrap();
            let _ = DestroyWindow(hwnd);
            *UI.lock().unwrap() = None;
        }
    }

    fn pc() -> Screen {
        Screen { x: 0, y: 0, w: 1920, h: 1200, name: "This PC".into(), tablet: false }
    }

    fn tablet(x: i32, y: i32) -> Screen {
        Screen { x, y, w: 2880, h: 1800, name: "Xiaomi Pad 6".into(), tablet: true }
    }

    fn model(connected: bool, devices: usize) -> Model {
        let wave = |base: f32, swing: f32| (0..HISTORY).map(|i| base + swing * ((i as f32 * 0.55).sin() + (i as f32 * 0.21).cos()) / 2.0).collect();
        let devices: Vec<(ClientId, String)> = (0..devices).map(|i| ([i as u8; conet_common::CLIENT_ID_LEN], if i == 0 { "Xiaomi 23043RP34G".into() } else { format!("Galaxy Tab {i}") })).collect();
        Model {
            connected,
            device: connected.then(|| "Xiaomi Pad 6".to_string()),
            link: connected.then_some(LinkKind::UsbTether),
            active: devices.first().map(|d| d.0).filter(|_| connected),
            held: false,
            went_down: false,
            screens: vec![pc(), tablet(1920, 0)],
            rate: 144,
            chosen_rate: 144,
            panel_hz: 144,
            kbps: 0,
            settings: settings::Settings::default(),
            autostart: true,
            devices,
            pin: None,
            paused: None,
            asking: None,
            driver: true,
            addresses: "192.168.42.10  ·  192.168.1.20".into(),
            fps: if connected { wave(128.0, 18.0) } else { vec![0.0; HISTORY] },
            delay: if connected { wave(6.6, 1.6) } else { vec![0.0; HISTORY] },
            mbps: if connected { wave(21.0, 9.0) } else { vec![0.0; HISTORY] },
        }
    }

    #[test]
    fn a_dropped_tablet_always_touches_a_screen_and_never_overlaps_one() {
        for x in (-6000..6000).step_by(370) {
            for y in (-4000..4000).step_by(310) {
                let (sx, sy) = snap(x, y, 2880, 1800, &[pc()]);
                let p = pc();
                let overlap = sx < p.x + p.w && sx + 2880 > p.x && sy < p.y + p.h && sy + 1800 > p.y;
                let touch_x = (sx == p.x + p.w || sx + 2880 == p.x) && sy < p.y + p.h && sy + 1800 > p.y;
                let touch_y = (sy == p.y + p.h || sy + 1800 == p.y) && sx < p.x + p.w && sx + 2880 > p.x;
                assert!(!overlap && (touch_x || touch_y), "dropped at {x},{y} landed at {sx},{sy}");
            }
        }
    }

    #[test]
    fn a_tablet_dropped_near_the_top_edge_lines_up_with_it() {
        assert_eq!(snap(1990, 40, 2880, 1800, &[pc()]), (1920, 0));
        assert_eq!(side_of(&tablet(1920, 0), &pc()), Side::Right);
        assert_eq!(side_of(&tablet(-2880, 0), &pc()), Side::Left);
        assert_eq!(side_of(&tablet(0, -1800), &pc()), Side::Above);
        assert_eq!(side_of(&tablet(0, 1200), &pc()), Side::Below);
    }

    #[test]
    fn the_map_converts_both_ways() {
        for page in [Page::Overview, Page::Display] {
            let area = map_area(page).unwrap();
            let v = MapView::fit(&[pc(), tablet(1920, 0)], area);
            let r = v.rect(&tablet(1920, 0));
            assert_eq!(v.to_desktop(r.x, r.y), (1920, 0));
            assert!(r.x >= area.x && r.right() <= area.right() && r.y >= area.y && r.bottom() <= area.bottom());
        }
    }

    #[test]
    fn on_every_page_controls_stay_inside_and_never_overlap() {
        for page in PAGES {
            for connected in [false, true] {
                for n in [0, 1, 2, 6, 13] {
                    for (pin, asking) in [(None, None), (Some(("123456".to_string(), 90)), None), (None, Some("Pad".to_string()))] {
                        let mut m = model(connected, n);
                        m.pin = pin;
                        m.asking = asking;
                        let items = layout(&m, page, None, 0, false);
                        for (i, a) in items.iter().enumerate() {
                            let limit = if matches!(a.id, Id::Nav(_)) { R::new(0.0, 0.0, SIDE, H) } else { PANEL };
                            assert!(a.r.x >= limit.x && a.r.right() <= limit.right() && a.r.y >= limit.y && a.r.bottom() <= limit.bottom(), "{page:?} {:?} {:?}", a.id, a.r);
                            for b in &items[i + 1..] {
                                let apart = a.r.right() <= b.r.x + 0.5 || b.r.right() <= a.r.x + 0.5 || a.r.bottom() <= b.r.y + 0.5 || b.r.bottom() <= a.r.y + 0.5;
                                assert!(apart, "{page:?}: {:?} overlaps {:?}", a.id, b.id);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn every_label_fits_its_control() {
        let kind = Type::new().unwrap();
        for page in PAGES {
            for (connected, held) in [(false, false), (true, false), (false, true)] {
                let mut m = model(connected, 13);
                m.held = held;
                for it in layout(&m, page, m.devices.first().map(|d| d.0), 0, false) {
                    let room = match it.kind {
                        Kind::Map => continue,
                        Kind::Nav { .. } => it.r.w - 50.0,
                        Kind::Switch { .. } => it.r.w - 120.0,
                        Kind::Tile { .. } => it.r.w - 44.0,
                        _ => it.r.w - if it.glyph.is_empty() { 10.0 } else { 32.0 },
                    };
                    let w = kind.width(&it.label, 14.0, Face::Semibold);
                    assert!(w <= room, "{page:?} '{}' needs {w}, has {room}", it.label);
                    if matches!(it.kind, Kind::Tile { .. }) {
                        let w = kind.width(it.note, 12.5, Face::Regular);
                        assert!(w <= it.r.w - 24.0, "'{}' needs {w}", it.note);
                    }
                }
            }
        }
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        fn lum(c: u32) -> f32 {
            let f = |s: u32| {
                let v = ((c >> s) & 0xFF) as f32 / 255.0;
                if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * f(16) + 0.7152 * f(8) + 0.0722 * f(0)
        }
        for t in [&LIGHT, &DARK] {
            for (name, ink, ground) in [
                ("text", t.text, t.card), ("text on hover", t.text, t.hover), ("dim", t.dim, t.card), ("dim on raised", t.dim, t.raised), ("dim on canvas", t.dim, t.canvas),
                ("faint", t.faint, t.panel), ("primary", t.on_primary, t.primary), ("primary hover", t.on_primary, t.primary_hover), ("brand", t.brand_text, t.brand_soft),
                ("good", t.good, t.good_soft), ("bad", t.bad, t.bad_soft), ("bad on card", t.bad, t.card),
            ] {
                let (a, b) = (lum(ink), lum(ground));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= 4.2, "{} theme, {name}: {ratio:.2}", if t.dark { "dark" } else { "light" });
            }
        }
    }

    #[test]
    fn rates_above_the_panel_are_not_offered() {
        let mut m = model(true, 1);
        m.panel_hz = 90;
        let rates: Vec<u32> = layout(&m, Page::Display, None, 0, false).iter().filter_map(|i| if let Id::Rate(r) = i.id { Some(r) } else { None }).collect();
        assert_eq!(rates, vec![60, 90]);
    }

    #[test]
    fn the_report_names_nothing_private() {
        let text = report(&model(true, 2));
        for secret in ["Xiaomi", "Galaxy", "10.91", "172.16"] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    /// Draws every page to raw files for a look at them: set `CONET_RENDER_DIR`.
    #[test]
    fn renders_every_page() {
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
            let k = 1.25f32;
            let (pw, ph) = ((W * k) as i32, (H * k) as i32);
            let mut shots: Vec<(String, Model, Page, &Theme)> = Vec::new();
            for t in [&LIGHT, &DARK] {
                let n = if t.dark { "dark" } else { "light" };
                for page in PAGES {
                    let mut m = model(true, 3);
                    m.settings.theme = if t.dark { 2 } else { 1 };
                    shots.push((format!("{n}-{page:?}"), m, page, t));
                }
                let mut m = model(false, 0);
                m.pin = Some(("204815".into(), 97));
                shots.push((format!("{n}-pairing"), m, Page::Devices, t));
            }
            shots.push(("light-empty".into(), model(false, 0), Page::Devices, &LIGHT));
            shots.push(("light-waiting".into(), model(false, 1), Page::Overview, &LIGHT));
            let mut above = model(true, 1);
            above.screens = vec![pc(), tablet(-480, -1800)];
            shots.push(("dark-above".into(), above, Page::Overview, &DARK));
            for (name, m, page, t) in shots {
                let mut ui = Ui::new(d2d.clone(), 96.0 * k).unwrap();
                ui.page = page;
                ui.dialog_in = m.pin.is_some() as u8 as f32;
                let dc = CreateCompatibleDC(None);
                let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: pw, biHeight: -ph, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
                let mut bits = std::ptr::null_mut();
                let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
                SelectObject(dc, bmp);
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                    dpiX: 96.0 * k,
                    dpiY: 96.0 * k,
                    ..Default::default()
                };
                let rt = d2d.CreateDCRenderTarget(&props).unwrap();
                rt.BindDC(dc, &RECT { left: 0, top: 0, right: pw, bottom: ph }).unwrap();
                let base: ID2D1RenderTarget = rt.into();
                let started = Instant::now();
                base.BeginDraw();
                let items = ui.items(&m);
                let mut p = Painter { rt: &base, d2d: &d2d, brush: base.CreateSolidColorBrush(&color(0, 1.0), None).unwrap(), kind: &ui.kind, t, alpha: 1.0 };
                paint_all(&mut p, &ui, &m, &items);
                base.EndDraw(None, None).unwrap();
                println!("{name}: drawn in {:.1} ms", started.elapsed().as_secs_f32() * 1000.0);
                if let Some(dir) = std::env::var_os("CONET_RENDER_DIR") {
                    let px = std::slice::from_raw_parts(bits as *const u8, (pw * ph * 4) as usize);
                    std::fs::write(std::path::Path::new(&dir).join(format!("{name}-{pw}x{ph}.raw")), px).unwrap();
                }
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bmp);
            }
        }
    }
}
