// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The few Win32 calls the desktop needs as a Windows program. They are here, like
//! [`super::set_app_id`], because the desktop forbids unsafe code.

use std::os::windows::io::IntoRawHandle as _;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HANDLE, WIN32_ERROR};
use windows::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
    STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_ANY, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
use windows::core::HSTRING;

/// The standard handle, if it leads somewhere: a console, a pipe or a file.
fn usable(which: STD_HANDLE) -> Option<HANDLE> {
    // SAFETY: both calls only look at a handle value; a stale one is answered with "unknown".
    unsafe {
        let handle = GetStdHandle(which).ok()?;
        (!handle.is_invalid() && GetFileType(handle) != FILE_TYPE_UNKNOWN).then_some(handle)
    }
}

/// Whether what is printed to stdout reaches anything.
#[must_use]
pub fn has_stdout() -> bool {
    usable(STD_OUTPUT_HANDLE).is_some()
}

/// Whether what is printed to stderr reaches anything.
#[must_use]
pub fn has_stderr() -> bool {
    usable(STD_ERROR_HANDLE).is_some()
}

/// A program without a console of its own that was started from a terminal prints to that
/// terminal. Output already sent to a pipe or a file stays there.
pub fn attach_parent_console() {
    let given = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| (which, usable(which)));
    if given.iter().all(|(_, handle)| handle.is_some()) {
        return;
    }
    // SAFETY: no pointers; fails when the parent has no console or this process has one.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return;
    }
    for (which, handle) in given {
        let handle = handle.or_else(|| {
            let console = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("CONOUT$")
                .ok()?;
            // Kept open for as long as the process runs.
            Some(HANDLE(console.into_raw_handle()))
        });
        if let Some(handle) = handle {
            // SAFETY: an open handle that nothing closes.
            let _ = unsafe { SetStdHandle(which, handle) };
        }
    }
}

/// A message box with an OK button; returns when it is closed.
pub fn message_box(title: &str, text: &str) {
    let (title, text) = (HSTRING::from(title), HSTRING::from(text));
    // SAFETY: both strings are valid for the call; no owner window.
    unsafe {
        MessageBoxW(None, &text, &title, MB_OK | MB_ICONINFORMATION);
    }
}

/// The local time's distance from UTC now, in minutes (positive east of Greenwich).
#[must_use]
pub fn local_offset_minutes() -> i32 {
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: the pointer is to a struct of the type the call fills in.
    let season = unsafe { GetTimeZoneInformation(&raw mut zone) };
    // The bias is UTC minus local time; 1 is standard time, 2 daylight saving time.
    let extra = match season {
        1 => zone.StandardBias,
        2 => zone.DaylightBias,
        0 => 0,
        _ => return 0,
    };
    -(zone.Bias + extra)
}

/// Nothing there is `None`.
fn found(result: WIN32_ERROR) -> std::io::Result<Option<()>> {
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    match result.ok() {
        Ok(()) => Ok(Some(())),
        Err(e) => Err(std::io::Error::other(e)),
    }
}

/// The bytes of a value of the user's registry (`HKEY_CURRENT_USER`); text is UTF-16.
pub fn user_value(key: &str, name: &str) -> std::io::Result<Option<Vec<u8>>> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    // Longer than anything Windows starts.
    let mut data = vec![0_u8; 68 * 1024];
    let mut len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    // SAFETY: `len` is the size of `data`; both and the strings outlive the call.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_ANY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&raw mut len),
        )
    };
    Ok(found(result)?.map(|()| {
        data.truncate(len as usize);
        data
    }))
}

/// Writes a text value of the user's registry, making the key if needed.
pub fn set_user_text(key: &str, name: &str, value: &str) -> std::io::Result<()> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let bytes = u32::try_from(text.len() * 2).map_err(std::io::Error::other)?;
    // SAFETY: `bytes` is the size of `text`, which outlives the call, as the strings do.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            REG_SZ.0,
            Some(text.as_ptr().cast()),
            bytes,
        )
    };
    result.ok().map_err(std::io::Error::other)
}

/// Removes a value of the user's registry; one that is not there is fine.
pub fn delete_user_value(key: &str, name: &str) -> std::io::Result<()> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    // SAFETY: the strings outlive the call.
    let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, &name) };
    found(result).map(|_| ())
}

#[cfg(test)]
mod registry_tests {
    use super::*;

    #[test]
    fn a_user_value_is_written_read_and_removed() {
        let key = r"Software\HarmonyTest\Run";
        assert_eq!(user_value(key, "v").unwrap(), None);
        set_user_text(key, "v", "a b").unwrap();
        let text: Vec<u8> = "a b\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(user_value(key, "v").unwrap(), Some(text));
        delete_user_value(key, "v").unwrap();
        delete_user_value(key, "v").unwrap();
        assert_eq!(user_value(key, "v").unwrap(), None);
    }
}
