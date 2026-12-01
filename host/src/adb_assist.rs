//! Optional helper for tablets with USB debugging on: when one is plugged in, opens CoNET on it and
//! switches its cable to networking, so nothing has to be tapped. Off unless the user turns it on.
//! It never carries the picture: the session itself is always the encrypted network one.

use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use crate::shared::HostShared;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const POLL: Duration = Duration::from_secs(3);
const APP: &str = "com.conet.display/com.conet.ConnectActivity";

/// adb from the Android SDK. Deliberately not searched on PATH or in the current folder, where
/// another program could plant its own `adb.exe`.
pub fn adb_path() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let candidate = local.join(r"Android\Sdk\platform-tools\adb.exe");
    candidate.is_file().then_some(candidate)
}

fn adb(args: &[&str]) -> Option<String> {
    let out = Command::new(adb_path()?).args(args).creation_flags(CREATE_NO_WINDOW).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Serial numbers of authorized devices in `adb devices` output.
fn authorized(listing: &str) -> HashSet<String> {
    listing
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some(serial), Some("device")) => Some(serial.to_string()),
                _ => None,
            }
        })
        .collect()
}

pub fn spawn(shared: Arc<HostShared>) {
    let spawned = std::thread::Builder::new().name("conet-adb-assist".into()).spawn(move || {
        let mut seen: HashSet<String> = HashSet::new();
        while shared.is_running.load(Ordering::Relaxed) {
            std::thread::sleep(POLL);
            if !shared.settings().adb_assist {
                seen.clear();
                continue;
            }
            if shared.client_connected.load(Ordering::Relaxed) || shared.hold.load(Ordering::Relaxed) {
                continue;
            }
            let Some(listing) = adb(&["devices"]) else { continue };
            let now = authorized(&listing);
            for serial in now.difference(&seen) {
                info!("Starting CoNET on the tablet over USB debugging");
                let opened = adb(&["-s", serial, "shell", "am", "start", "-n", APP]).is_some();
                let networked = adb(&["-s", serial, "shell", "svc", "usb", "setFunctions", "rndis"]).is_some();
                if !(opened && networked) {
                    warn!("USB debugging helper: app opened {opened}, cable networking {networked}");
                }
            }
            seen = now;
        }
    });
    if let Err(e) = spawned {
        warn!("USB debugging helper unavailable: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_authorized_devices_are_touched() {
        let listing = "List of devices attached\n300abf76\tdevice\nAAAA\tunauthorized\nBBBB\toffline\n\n";
        assert_eq!(authorized(listing), HashSet::from(["300abf76".to_string()]));
    }
}
