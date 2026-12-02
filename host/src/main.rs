// Release builds are a windowed app (dashboard + tray icon) with no console window; the log
// goes to %LOCALAPPDATA%\CoNET\logs. Debug builds keep the console for development.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::Result;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::{error, info, warn};

mod capture;
mod crash_guard;
#[cfg(windows)]
mod driver_setup;
mod input;
mod log_writer;
#[cfg(windows)]
mod secure;
mod settings;
mod shared;
mod stats;
mod transport;
#[cfg(windows)]
mod adb_assist;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod look;
#[cfg(windows)]
use capture::{detect_display, start_wgc_capture};
use input::PointerInjector;
use shared::HostShared;
use transport::{spawn_discovery_server, TransportServer, DEFAULT_PORT};

const STATS_INTERVAL: Duration = Duration::from_secs(5);

pub use shared::attach_to_default_desktop;

#[cfg(windows)]
unsafe fn acquire_single_instance_mutex() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    use windows::core::w;

    match CreateMutexW(None, true, w!("Global\\CoNETHostSingleInstanceMutex")) {
        Ok(handle) => {
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if let Ok(hwnd) = FindWindowW(w!("CoNETWindow"), None) {
                    if !hwnd.0.is_null() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                None
            } else {
                Some(handle)
            }
        }
        Err(_) => None,
    }
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        log_writer::report_fatal(&format!("CoNET could not start: {e:#}"));
        // Let the log thread write the error out.
        std::thread::sleep(Duration::from_millis(200));
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    #[cfg(windows)]
    {
        let mut args = std::env::args().skip(1);
        match args.next().as_deref() {
            Some(mode @ (driver_setup::INSTALL_ARG | driver_setup::UNINSTALL_ARG | driver_setup::QUERY_ARG)) => {
                std::process::exit(driver_setup::run_cli(mode, args.next()));
            }
            Some(capture::virtual_display::GUARD_ARG) => {
                if let Some(pid) = args.next().and_then(|p| p.parse().ok()) {
                    capture::virtual_display::run_guard(pid);
                    // CoNET is gone but Windows is not: that was no crash of the PC. (A note from
                    // before this start of Windows stays: the user has not answered it.)
                    if let Some(path) = crash_guard::default_path() {
                        crash_guard::check(&path);
                    }
                }
                return Ok(());
            }
            Some(capture::virtual_display::LOGON_CLEANUP_ARG) => {
                capture::virtual_display::run_logon_cleanup();
                return Ok(());
            }
            Some(capture::virtual_display::WATCHDOG_ARG) => {
                capture::virtual_display::run_watchdog();
                return Ok(());
            }
            Some(capture::virtual_display::STOP_WATCHDOG_ARG) => {
                capture::virtual_display::stop_watchdog();
                return Ok(());
            }
            Some(capture::virtual_display::REMOVE_WATCHDOG_ARG) => {
                capture::virtual_display::remove_watchdog();
                return Ok(());
            }
            Some(transport::usb_tether::CONFIGURE_METRIC_ARG) => {
                transport::usb_tether::configure_tether_metrics();
                return Ok(());
            }
            _ => {}
        }
    }

    #[cfg(windows)]
    attach_to_default_desktop();

    // Before logging starts: a second launch only brings the running dashboard forward, and must
    // not rotate the running host's log file.
    #[cfg(windows)]
    let _instance_lock = match unsafe { acquire_single_instance_mutex() } {
        Some(handle) => handle,
        None => return Ok(()),
    };

    // XDisplay drives the same virtual monitor, so only one of the two may run. Holding its lock
    // also tells its sign-in cleanup that the monitor is in use.
    #[cfg(windows)]
    let _xdisplay_lock = match gui::take_over_from_xdisplay() {
        Some(handle) => handle,
        None => return Ok(()),
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "conet_host=debug,info".into()),
        )
        .with_writer(log_writer::NonBlockingStdout::new())
        .with_ansi(false)
        .init();


    // Monitor rects, capture sizes and injected pointer coordinates must all be physical pixels.
    unsafe {
        use windows::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        if let Err(e) = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) {
            warn!("Could not enable per-monitor DPI awareness: {}", e);
        }
    }

    info!("=======================================================");
    info!("   CoNET Host Service (Rust Ultra-Low Latency)");
    info!("   Screen Extension & Stylus Digitizer Server");
    info!("=======================================================");

    let disp = detect_display()?;
    info!(
        "Secondary display at ({}, {}) [{}x{} @ {} Hz]",
        disp.left, disp.top, disp.width, disp.height, disp.refresh_hz
    );

    // No tablet yet: take its monitor off the desktop so the cursor and new windows stay away.
    #[cfg(windows)]
    {
        capture::virtual_display::init();
    }

    let mut injector = PointerInjector::new(disp.width, disp.height)?;
    injector.set_monitor_rect(disp.left, disp.top, disp.width, disp.height);
    let shared = Arc::new(HostShared::new(injector, disp));

    // Bind before anything advertises the port (adb reverse, dashboard, Wi-Fi beacons).
    let server = TransportServer::bind(DEFAULT_PORT, shared.clone()).await?;
    shared.tcp_port.store(server.port(), Ordering::Relaxed);
    if server.port() != DEFAULT_PORT {
        warn!("Listening on port {} instead of {DEFAULT_PORT}", server.port());
    }

    #[cfg(windows)]
    {
        adb_assist::spawn(shared.clone());
        // Autostart passes --minimized: start in the tray instead of opening the dashboard.
        let minimized = std::env::args().any(|a| a == "--minimized");
        gui::spawn(shared.clone(), !minimized);
    }

    // Capture stops at two queued frames (`wgc::backed_up`): more is latency. The other slots are for
    // frames already inside the encoder at that point.
    let (video_tx, video_rx) = mpsc::channel::<capture::VideoPacket>(4);

    info!("Starting Windows Graphics Capture (WGC) for extended secondary screen...");
    start_wgc_capture(video_tx, shared.clone())?;

    let stats_shared = shared.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(STATS_INTERVAL);
        tick.tick().await;
        loop {
            tick.tick().await;
            stats_shared.stats.log_and_reset(STATS_INTERVAL);
        }
    });

    spawn_discovery_server(server.port(), shared.clone());

    let server_handle = tokio::spawn(async move {
        if let Err(e) = server.run(video_rx).await {
            error!("Transport server error: {}", e);
        }
    });

    tokio::select! {
        _ = server_handle => {
            info!("Transport server stopped");
        }
        _ = tokio::signal::ctrl_c() => {
            info!("Shutdown signal received. Exiting CoNET host.");
        }
        _ = console_closing() => {
            info!("Console closing. Exiting CoNET host.");
        }
    }

    shared.is_running.store(false, Ordering::SeqCst);
    #[cfg(windows)]
    capture::virtual_display::detach();
    Ok(())
}


/// Resolves when the console window is closed or the session ends, so the tablet display is still detached.
#[cfg(windows)]
async fn console_closing() {
    use tokio::signal::windows;
    let (Ok(mut close), Ok(mut brk), Ok(mut shutdown)) =
        (windows::ctrl_close(), windows::ctrl_break(), windows::ctrl_shutdown())
    else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = close.recv() => {}
        _ = brk.recv() => {}
        _ = shutdown.recv() => {}
    }
}

#[cfg(not(windows))]
async fn console_closing() {
    std::future::pending::<()>().await
}

/// Run on the discrete GPU of a hybrid laptop. NVIDIA's encoder refuses to start in a process on
/// the integrated GPU, and Intel's is too slow for a 2880x1800 panel at 144 Hz.
#[cfg(windows)]
#[no_mangle]
#[used]
#[allow(non_upper_case_globals)]
pub static NvOptimusEnablement: u32 = 1;
#[cfg(windows)]
#[no_mangle]
#[used]
#[allow(non_upper_case_globals)]
pub static AmdPowerXpressRequestHighPerformance: u32 = 1;
