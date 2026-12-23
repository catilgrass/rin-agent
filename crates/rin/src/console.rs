//! Console output for the Windows GUI subsystem executable.

use std::ptr;

use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_WRITE, FILE_TYPE_UNKNOWN, GetFileType, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, SetStdHandle,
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
