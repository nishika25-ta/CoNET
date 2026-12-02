//! Keeps CoNET from reconnecting by itself after the PC went down during a session.
//!
//! A blue screen while streaming would otherwise repeat: Windows restarts, CoNET starts, the tablet
//! connects, and the same thing happens again. A note is kept on disk while a tablet is connected.
//! If it is still there and Windows has started since, the session did not end; the PC did.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn default_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("CoNET").join("session.lock"))
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A session starts. Written through to the disk: after a blue screen nothing else would be.
pub fn begin(path: &Path) {
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = File::create(path)?;
        write!(f, "{}", secs(SystemTime::now()))?;
        f.sync_all()
    };
    if let Err(e) = write() {
        tracing::warn!("Could not note the session: {e}");
    }
}

/// The session ended the normal way, or the user knows about the crash.
pub fn end(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// Whether the PC went down during the noted session: Windows has started since.
fn went_down(note: Option<&str>, boot: u64) -> bool {
    // Reading the clock and the uptime apart may differ by a second.
    note.and_then(|n| n.trim().parse::<u64>().ok()).is_some_and(|began| boot > began + 2)
}

/// Checks the note an earlier run left. It stays until the user lets the tablet in again, so
/// restarting CoNET does not skip the question.
pub fn check(path: &Path) -> bool {
    let note = std::fs::read_to_string(path).ok();
    let crashed = went_down(note.as_deref(), secs(SystemTime::now() - uptime()));
    if note.is_some() && !crashed {
        end(path);
    }
    crashed
}

#[cfg(windows)]
fn uptime() -> Duration {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }
    Duration::from_millis(unsafe { GetTickCount64() })
}

#[cfg(not(windows))]
fn uptime() -> Duration {
    Duration::ZERO
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_restart_after_the_session_began_counts() {
        assert!(went_down(Some("1000"), 1030), "Windows started after the session began");
        assert!(!went_down(Some("1000"), 900), "only CoNET stopped");
        assert!(!went_down(Some("1000"), 1001), "clock noise");
        assert!(!went_down(None, 1030), "no session was open");
        assert!(!went_down(Some("half a wri"), 1030));
    }

    #[test]
    fn the_note_lasts_until_the_session_ends_or_the_user_answers() {
        let dir = std::env::temp_dir().join(format!("conet-guard-{}", std::process::id()));
        let path = dir.join("deep").join("session.lock");
        begin(&path);
        assert!(path.exists());
        // Windows did not restart during this test, so it is a leftover and goes away.
        assert!(!check(&path));
        assert!(!path.exists());
        // A session from before this boot: reported every time until it is answered.
        std::fs::write(&path, "1000").unwrap();
        assert!(check(&path) && check(&path));
        end(&path);
        assert!(!check(&path));
        std::fs::remove_dir(dir.join("deep")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
