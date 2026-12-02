//! What the user chose, kept between runs in `%APPDATA%\CoNET\settings.conf`.

use std::path::PathBuf;

use tracing::warn;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Stream rate; 0 was never chosen, which means 60.
    pub fps: u32,
    /// Fixed bitrate; 0 adapts to the link.
    pub kbps: u32,
    /// Let a paired tablet connect by itself. Off: the user presses Connect each time.
    pub auto_connect: bool,
    /// Touch, pen and keys from the tablet reach this PC.
    pub input: bool,
    /// Relax timers while the picture is still.
    pub idle_saver: bool,
    /// Open CoNET and cable networking on a tablet that has USB debugging on.
    pub adb_assist: bool,
    /// The "still running" hint was shown.
    pub tray_hint_shown: bool,
    /// 0 follows Windows, 1 light, 2 dark.
    pub theme: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self { fps: 0, kbps: 0, auto_connect: true, input: true, idle_saver: true, adb_assist: false, tray_hint_shown: false, theme: 0 }
    }
}

pub const RATES: [u32; 4] = [60, 90, 120, 144];
pub const MAX_KBPS: u32 = 150_000;

impl Settings {
    pub fn default_path() -> Option<PathBuf> {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("CoNET").join("settings.conf"))
    }

    pub fn load(path: Option<&PathBuf>) -> Self {
        path.and_then(|p| std::fs::read_to_string(p).ok()).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once(' ') else { continue };
            let number = value.trim().parse::<u32>();
            let flag = value.trim() == "1";
            match key {
                "fps" => s.fps = number.ok().filter(|n| RATES.contains(n)).unwrap_or(0),
                "kbps" => s.kbps = number.ok().filter(|n| (5_000..=MAX_KBPS).contains(n)).unwrap_or(0),
                "auto_connect" => s.auto_connect = flag,
                "input" => s.input = flag,
                "idle_saver" => s.idle_saver = flag,
                "adb_assist" => s.adb_assist = flag,
                "tray_hint_shown" => s.tray_hint_shown = flag,
                "theme" => s.theme = number.ok().filter(|n| *n <= 2).unwrap_or(0) as u8,
                _ => {}
            }
        }
        s
    }

    fn serialize(&self) -> String {
        format!(
            "fps {}\nkbps {}\nauto_connect {}\ninput {}\nidle_saver {}\nadb_assist {}\ntray_hint_shown {}\ntheme {}\n",
            self.fps,
            self.kbps,
            self.auto_connect as u8,
            self.input as u8,
            self.idle_saver as u8,
            self.adb_assist as u8,
            self.tray_hint_shown as u8,
            self.theme
        )
    }

    pub fn save(&self, path: Option<&PathBuf>) {
        let Some(path) = path else { return };
        let tmp = path.with_extension("tmp");
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::write(&tmp, self.serialize()))
            .and_then(|_| std::fs::rename(&tmp, path));
        if let Err(e) = result {
            warn!("Could not save settings: {e}");
        }
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "CoNET";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Whether Windows starts CoNET when this user signs in.
pub fn starts_with_windows() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut len = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(value.as_ptr()), RRF_RT_REG_SZ, None, None, Some(&mut len))
            .is_ok()
    }
}

pub fn set_start_with_windows(on: bool) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    };
    let (key_name, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_name.as_ptr()), 0, KEY_SET_VALUE, &mut key).is_err() {
            return false;
        }
        let done = if on {
            let Ok(exe) = std::env::current_exe() else {
                let _ = RegCloseKey(key);
                return false;
            };
            let command = wide(&format!("\"{}\" --minimized", exe.display()));
            let bytes: Vec<u8> = command.iter().flat_map(|c| c.to_le_bytes()).collect();
            RegSetValueExW(key, PCWSTR(value.as_ptr()), 0, REG_SZ, Some(&bytes)).is_ok()
        } else {
            RegDeleteValueW(key, PCWSTR(value.as_ptr())).is_ok() || !starts_with_windows()
        };
        let _ = RegCloseKey(key);
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_survive_a_restart() {
        let s = Settings { fps: 144, kbps: 60_000, auto_connect: false, input: false, idle_saver: false, adb_assist: true, tray_hint_shown: true, theme: 2 };
        assert_eq!(Settings::parse(&s.serialize()), s);
    }

    #[test]
    fn damaged_or_hostile_values_fall_back() {
        let s = Settings::parse("fps 9999\nkbps 1\nnonsense\nauto_connect maybe\nkbps 99999999999\n");
        assert_eq!((s.fps, s.kbps, s.auto_connect), (0, 0, false));
        assert_eq!(Settings::parse(""), Settings::default());
    }
}
