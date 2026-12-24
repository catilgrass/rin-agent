//! Backend-owned storage paths and file operations.
//!
//! Storage takes an explicit directory layout so tests and embedded runs never
//! depend on the process environment.

use std::path::Path;

use rin_core::DirectoryLayout;

pub mod atomic;
pub mod attachments;
pub mod browse;
pub mod directories;
pub mod opening;
pub mod session_state;
pub mod sessions;

/// Backend storage rooted at one user home, or unset when no home is known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Storage {
    layout: Option<DirectoryLayout>,
}

impl Storage {
    /// Resolves storage from the process environment.
    pub fn from_environment() -> Self {
        Self {
            layout: DirectoryLayout::from_environment(),
        }
    }

    /// Resolves storage below one explicit home directory.
    #[cfg(test)]
    pub fn from_home(home: std::path::PathBuf) -> Self {
        Self {
            layout: Some(DirectoryLayout::from_home(home)),
        }
    }

    /// Returns the home directory when storage is resolved.
    pub fn home(&self) -> Option<&Path> {
        self.layout.as_ref().map(|layout| layout.home.as_path())
    }

    /// Returns the config directory when storage is resolved.
    pub fn config_dir(&self) -> Option<&Path> {
        self.layout.as_ref().map(|layout| layout.config.as_path())
    }

    /// Returns the session library directory when storage is resolved.
    pub fn sessions_dir(&self) -> Option<&Path> {
        self.layout.as_ref().map(|layout| layout.sessions.as_path())
    }

    /// Returns the attachment CAS directory when storage is resolved.
    pub fn cas_dir(&self) -> Option<&Path> {
        self.layout.as_ref().map(|layout| layout.cas.as_path())
    }
}
