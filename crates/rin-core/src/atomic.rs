//! Atomic file replacement through a temporary sibling file and rename.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// File-name marker of a pending atomic replacement.
const WRITE_MARKER: &str = "rin-writing";
/// Number of temporary names tried before giving up.
const MAX_TEMP_INDEX: u32 = 1000;

/// Writes `bytes` to `path` through a temporary sibling file and then renames
/// it into place.
///
/// The temporary file keeps the full target file name and appends
/// `.rin-writing.0N`, where `N` is the first unused counter so concurrent
/// writers do not collide. A failed write or rename removes the temporary
/// file.
///
/// # Errors
///
/// Returns an I/O error when the target has no file name, the temporary file
/// cannot be created or written, or the rename fails.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let Some(name) = path.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "atomic write target has no file name",
        ));
    };
    let (mut file, temp) = create_temp(path, name)?;
    let write_result = file.write_all(bytes);
    // Close the handle before rename so Windows releases the file.
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

fn create_temp(path: &Path, name: &OsStr) -> io::Result<(File, PathBuf)> {
    for index in 0..MAX_TEMP_INDEX {
        let mut temp_name = name.to_os_string();
        temp_name.push(format!(".{WRITE_MARKER}.{index:02}"));
        let temp = path.with_file_name(temp_name);
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => return Ok((file, temp)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "atomic write temporary name limit reached",
    ))
}

#[cfg(test)]
mod tests {
    use super::write_atomic;
    use std::ffi::OsString;
    use std::fs;
    use tempfile::tempdir;

    fn leftover_temps(root: &std::path::Path) -> Vec<OsString> {
        fs::read_dir(root)
            .expect("lists directory")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().contains("rin-writing"))
            .collect()
    }

    #[test]
    fn replaces_the_target_through_a_unique_temporary_file() {
        let root = tempdir().expect("temp dir");
        let target = root.path().join("session.md");
        fs::write(&target, "old").expect("writes old target");
        let taken = root.path().join("session.md.rin-writing.00");
        fs::write(&taken, "occupied").expect("writes occupied temp");

        write_atomic(&target, b"new").expect("writes atomically");
        assert_eq!(fs::read(&target).expect("reads target"), b"new");
        assert_eq!(fs::read(&taken).expect("reads occupied temp"), b"occupied");
        assert_eq!(
            leftover_temps(root.path()),
            vec![OsString::from("session.md.rin-writing.00")]
        );
    }

    #[test]
    fn cleans_up_the_temporary_file_when_the_rename_fails() {
        let root = tempdir().expect("temp dir");
        let target = root.path().join("target.md");
        fs::create_dir(&target).expect("creates directory target");

        assert!(write_atomic(&target, b"nope").is_err());
        assert_eq!(leftover_temps(root.path()), Vec::<OsString>::new());
    }
}
