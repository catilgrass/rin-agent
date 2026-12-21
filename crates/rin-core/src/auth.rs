//! Handshake token storage shared by the backend and the frontends.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::paths::config_dir;

/// File name of the handshake token inside the Rin configuration directory.
pub const TOKEN_FILE: &str = "backend.token";

/// Number of random bytes in a generated handshake token.
const TOKEN_BYTES: usize = 32;

/// Returns the handshake token path inside the user's config directory.
#[must_use]
pub fn token_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(TOKEN_FILE))
}

/// Reads the handshake token, if the token file exists.
///
/// # Errors
///
/// Returns an I/O error when the token file exists but cannot be read.
pub fn read_token() -> io::Result<Option<String>> {
    let Some(path) = token_path() else {
        return Ok(None);
    };
    read_token_at(&path)
}

/// Loads the handshake token, creating the token file when none exists.
///
/// # Errors
///
/// Returns an I/O error when the home directory cannot be determined, the
/// config directory or token file cannot be created, randomness cannot be
/// read or the token file cannot be written.
pub fn load_or_create_token() -> io::Result<String> {
    let Some(path) = token_path() else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "cannot determine the home directory",
        ));
    };
    load_or_create_token_at(&path)
}

fn read_token_at(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let token = text.trim();
            Ok((!token.is_empty()).then(|| token.to_string()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn load_or_create_token_at(path: &Path) -> io::Result<String> {
    if let Some(token) = read_token_at(path)? {
        return Ok(token);
    }
    match create_token_file(path) {
        Ok(token) => Ok(token),
        // Another process created the file first; use its token when the write finished.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            read_token_at(path)?.ok_or(error)
        }
        Err(error) => Err(error),
    }
}

fn create_token_file(path: &Path) -> io::Result<String> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    let token = hex(&bytes);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    Ok(token)
}

fn hex(bytes: &[u8]) -> String {
    let digits = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(digits[usize::from(byte >> 4)]));
        out.push(char::from(digits[usize::from(byte & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{TOKEN_FILE, load_or_create_token_at, read_token_at};
    use std::fs;
    use tempfile::tempdir;

    fn token_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempdir().expect("temp dir");
        let path = dir.path().join("rin").join(TOKEN_FILE);
        (dir, path)
    }

    #[test]
    fn creates_a_token_and_reuses_it() {
        let (_dir, path) = token_file();
        assert_eq!(read_token_at(&path).expect("reads missing"), None);

        let first = load_or_create_token_at(&path).expect("creates token");
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));

        let second = load_or_create_token_at(&path).expect("reuses token");
        assert_eq!(second, first);
    }

    #[test]
    fn ignores_blank_token_files() {
        let (dir, path) = token_file();
        fs::create_dir_all(dir.path().join("rin")).expect("creates config dir");
        fs::write(&path, "  \n").expect("writes blank token");
        assert_eq!(read_token_at(&path).expect("reads blank"), None);
    }
}
