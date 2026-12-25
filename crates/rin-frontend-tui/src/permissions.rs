//! Permission order, labels and descriptions shared by overlay keys and drawing.

use rin_core::Permission;

/// Permission modes in display order.
pub const PERMISSIONS: [Permission; 5] = [
    Permission::Chat,
    Permission::ReadOnly,
    Permission::AskAll,
    Permission::AskTerminal,
    Permission::Allow,
];

/// Mutable state of the permission chooser.
#[derive(Debug)]
pub struct PermissionsState {
    /// Selected index in [`PERMISSIONS`].
    pub selected: usize,
}

impl PermissionsState {
    /// Opens the chooser at the active session permission.
    #[must_use]
    pub const fn new(permission: Permission) -> Self {
        Self {
            selected: index_of(permission),
        }
    }
}

/// Returns the index of a permission in [`PERMISSIONS`].
#[must_use]
pub const fn index_of(permission: Permission) -> usize {
    match permission {
        Permission::Chat => 0,
        Permission::ReadOnly => 1,
        Permission::AskAll => 2,
        Permission::AskTerminal => 3,
        Permission::Allow => 4,
    }
}

/// Returns the permission label shown in the GUI and TUI.
#[must_use]
pub const fn label(permission: Permission) -> &'static str {
    match permission {
        Permission::Chat => "Chat",
        Permission::ReadOnly => "ReadOnly",
        Permission::AskAll => "Ask All",
        Permission::AskTerminal => "Ask Terminal",
        Permission::Allow => "Allow",
    }
}

/// Returns the permission description shown in the chooser.
#[must_use]
pub const fn description(permission: Permission) -> &'static str {
    match permission {
        Permission::Chat => "Chat only, no tools, may ask questions",
        Permission::ReadOnly => "Read-only, terminal disabled",
        Permission::AskAll => "Ask before every operation",
        Permission::AskTerminal => "File edits stay in associated directories, terminal asks first",
        Permission::Allow => "Full permissions",
    }
}

#[cfg(test)]
mod tests {
    use super::{PERMISSIONS, PermissionsState, index_of, label};
    use rin_core::Permission;

    #[test]
    fn keeps_gui_permission_order_and_initial_index() {
        assert_eq!(
            PERMISSIONS
                .iter()
                .map(|permission| label(*permission))
                .collect::<Vec<_>>(),
            vec!["Chat", "ReadOnly", "Ask All", "Ask Terminal", "Allow"]
        );
        assert_eq!(PermissionsState::new(Permission::AskAll).selected, 2);
        assert_eq!(index_of(Permission::Allow), 4);
    }
}
