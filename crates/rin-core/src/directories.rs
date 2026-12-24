//! Pinned directory rules shared by the backend and the frontends.

/// Prefix that marks a pinned directory as a remote SSH address.
const SSH_PREFIX: &str = "ssh://";

/// Returns whether a pinned directory entry is an SSH address.
#[must_use]
pub fn is_ssh_directory(entry: &str) -> bool {
    entry.starts_with(SSH_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::is_ssh_directory;

    #[test]
    fn recognizes_ssh_addresses() {
        assert!(is_ssh_directory("ssh://catil@box/var/rin"));
        assert!(!is_ssh_directory("/home/catil/rin"));
    }
}
