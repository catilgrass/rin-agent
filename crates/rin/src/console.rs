//! Console output for the Windows GUI subsystem executable.

use std::ptr;

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_UNKNOWN, GetFileType, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE, SetStdHandle,
};

/// Attaches the process to the parent console when standard error has no stream.
///
/// The executable uses the Windows GUI subsystem so a normal GUI launch opens no console
/// window. A command-line run from a terminal still has to show its message, so the process
/// connects to that terminal before writing to standard error. A redirected standard error
/// stays untouched.
pub fn attach_parent_console() {
    // SAFETY: Querying the standard error handle only reads the process handle table, and
    // `GetFileType` accepts any handle value.
    let has_stream = unsafe {
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        !handle.is_null()
            && handle != INVALID_HANDLE_VALUE
            && GetFileType(handle) != FILE_TYPE_UNKNOWN
    };
    if has_stream {
        return;
    }
    // SAFETY: `ATTACH_PARENT_PROCESS` attaches to the console of the parent process. Failure
    // means the parent has no console and there is nothing to show the message in.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return;
    }
    let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
    // SAFETY: The name is NUL terminated, the null attributes and template arguments are valid
    // defaults, and `OPEN_EXISTING` opens the attached console output buffer for writing.
    let console = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if console == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: `console` is a valid writable handle from `CreateFileW`; assigning it as standard
    // error lets the Rust streams write to the attached console.
    unsafe {
        SetStdHandle(STD_ERROR_HANDLE, console);
    }
}

/// Attaches the process to the parent console for terminal raw mode and drawing.
///
/// The executable uses the Windows GUI subsystem, so stdin and stdout may start
/// without usable console handles even when launched from a terminal. Missing
/// handles are opened from `CONIN$` and `CONOUT$` after attaching to the parent
/// console; handles that already carry a stream, including redirected ones, stay
/// untouched.
pub fn attach_terminal_console() {
    let missing_input = !has_stream(STD_INPUT_HANDLE);
    let missing_output = !has_stream(STD_OUTPUT_HANDLE);
    let missing_error = !has_stream(STD_ERROR_HANDLE);
    if !missing_input && !missing_output && !missing_error {
        return;
    }
    // SAFETY: `ATTACH_PARENT_PROCESS` attaches to the console of the parent process. Failure
    // means there is no parent console or this process is already attached, so the handle
    // checks below still decide whether opening the console devices is useful.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if !has_stream(STD_INPUT_HANDLE)
        && let Some(handle) = open_console_device("CONIN$\0", GENERIC_READ | GENERIC_WRITE)
    {
        // SAFETY: `handle` is a valid console input handle from `CreateFileW`; assigning it as
        // standard input lets the terminal backend enter raw mode and read key events.
        unsafe {
            SetStdHandle(STD_INPUT_HANDLE, handle);
        }
    }
    if !has_stream(STD_OUTPUT_HANDLE)
        && let Some(handle) = open_console_device("CONOUT$\0", GENERIC_READ | GENERIC_WRITE)
    {
        // SAFETY: `handle` is a valid console output handle from `CreateFileW`; assigning it as
        // standard output lets the terminal backend draw alternate-screen frames.
        unsafe {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
        }
    }
    if !has_stream(STD_ERROR_HANDLE)
        && let Some(handle) = open_console_device("CONOUT$\0", GENERIC_READ | GENERIC_WRITE)
    {
        // SAFETY: `handle` is a valid console output handle from `CreateFileW`; assigning it as
        // standard error keeps terminal diagnostics visible after the UI restores the shell.
        unsafe {
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

/// Returns whether a standard handle currently refers to an open stream.
fn has_stream(standard: u32) -> bool {
    // SAFETY: Querying a standard handle only reads the process handle table, and `GetFileType`
    // accepts any handle value.
    unsafe {
        let handle = GetStdHandle(standard);
        !handle.is_null()
            && handle != INVALID_HANDLE_VALUE
            && GetFileType(handle) != FILE_TYPE_UNKNOWN
    }
}

/// Opens one attached console device with the requested access rights.
fn open_console_device(name: &str, access: u32) -> Option<HANDLE> {
    let name: Vec<u16> = name.encode_utf16().collect();
    // SAFETY: `name` is NUL terminated, the null attributes and template arguments are valid
    // defaults, and `OPEN_EXISTING` opens an attached console device.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    (handle != INVALID_HANDLE_VALUE).then_some(handle)
}
