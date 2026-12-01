//! Protection for what CoNET stores: pairing secrets are encrypted for this Windows user (DPAPI),
//! and the folder they live in is readable only by that user and the system.

use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows::Win32::Security::{
    GetTokenInformation, SetFileSecurityW, TokenUser, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Mixed into the encryption so another program of the same user cannot decrypt the file by
/// simply handing it to DPAPI.
const ENTROPY: &[u8] = b"CoNET pairing store v1";

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
}

unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
    let _ = LocalFree(HLOCAL(out.pbData as *mut _));
    bytes
}

/// Encrypts `data` so that only this Windows user on this PC can read it back.
pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&blob(data), PCWSTR::null(), Some(&blob(ENTROPY)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            .ok()?;
        Some(take(out))
    }
}

/// Reverses [`protect`]; `None` for tampered data or another user's.
pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&blob(data), None, Some(&blob(ENTROPY)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        Some(take(out))
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn current_user_sid() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        // u64 storage: TOKEN_USER holds a pointer and needs its alignment.
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut _), len, &mut len);
        let _ = CloseHandle(token);
        ok.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(HLOCAL(text.0 as *mut _));
        sid
    }
}

/// Replaces the access list of `path` (and what is later created in it) with this user and the
/// system, dropping everything inherited from the parent folder.
pub fn restrict_to_user(path: &Path) -> bool {
    let Some(sid) = current_user_sid() else { return false };
    let inherit = if path.is_dir() { "OICI" } else { "" };
    let sddl = wide(&format!("D:P(A;{inherit};FA;;;SY)(A;{inherit};FA;;;{sid})"));
    let target = wide(&path.to_string_lossy());
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None).is_err() {
            return false;
        }
        let info = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        let ok = SetFileSecurityW(PCWSTR(target.as_ptr()), info, sd).as_bool();
        let _ = LocalFree(HLOCAL(sd.0));
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_data_round_trips_and_hides_the_content() {
        let secret = b"device 0011 aabb Tablet";
        let sealed = protect(secret).unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"Tablet"));
        assert_eq!(unprotect(&sealed).as_deref(), Some(&secret[..]));
    }

    #[test]
    fn tampered_data_is_refused() {
        let mut sealed = protect(b"secret").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(unprotect(&sealed), None);
    }

    #[test]
    fn a_restricted_folder_lists_only_the_user_and_the_system() {
        let dir = std::env::temp_dir().join(format!("conet-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(restrict_to_user(&dir));
        std::fs::write(dir.join("x"), b"1").unwrap();
        for target in [dir.clone(), dir.join("x")] {
            let out = std::process::Command::new("icacls").arg(&target).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            let entries = text.lines().filter(|l| l.contains(":(")).count();
            assert_eq!(entries, 2, "{text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
