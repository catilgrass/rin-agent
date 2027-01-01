//! Process-local coordination between GUI windows.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, WeakEntity, WindowId};

use crate::app::RinView;

/// Shared session occupancy and backend-selection state for all windows.
#[derive(Clone, Default)]
pub struct WindowRegistry {
    inner: Rc<RefCell<Inner>>,
}

#[derive(Default)]
struct Inner {
    windows: Vec<WindowEntry>,
    backend_session: Option<PathBuf>,
    closed_subscription: Option<gpui::Subscription>,
}

struct WindowEntry {
    window: WindowId,
    session: Option<PathBuf>,
    view: WeakEntity<RinView>,
}

impl WindowRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps the app-level window-closed observer alive for as long as any window exists.
    pub fn hold_closed_subscription(&self, subscription: gpui::Subscription) {
        self.inner.borrow_mut().closed_subscription = Some(subscription);
    }

    /// Records a newly opened window and the session the backend has selected for it.
    pub fn register(
        &self,
        window: WindowId,
        session: Option<PathBuf>,
        view: WeakEntity<RinView>,
    ) {
        let mut inner = self.inner.borrow_mut();
        inner.windows.retain(|entry| entry.window != window);
        inner.windows.push(WindowEntry {
            window,
            session: session.clone(),
            view,
        });
        inner.backend_session = session;
    }

    /// Removes a closed window.
    pub fn unregister(&self, window: WindowId) {
        self.inner
            .borrow_mut()
            .windows
            .retain(|entry| entry.window != window);
    }

    /// Updates the session occupied by one window and, when it drove the backend, the active one.
    pub fn set_session(
        &self,
        window: WindowId,
        session: Option<PathBuf>,
        make_active: bool,
    ) {
        let mut inner = self.inner.borrow_mut();
        if let Some(entry) = inner.windows.iter_mut().find(|entry| entry.window == window) {
            entry.session.clone_from(&session);
        }
        if make_active {
            inner.backend_session = session;
        }
    }

    /// Records the session currently selected in the shared backend.
    pub fn set_backend_session(&self, session: Option<PathBuf>) {
        self.inner.borrow_mut().backend_session = session;
    }

    /// Returns the session currently selected in the shared backend.
    pub fn backend_session(&self) -> Option<PathBuf> {
        self.inner.borrow().backend_session.clone()
    }

    /// Returns whether another window occupies the session.
    pub fn occupied_by_other(&self, session: &Path, window: WindowId) -> bool {
        self.inner
            .borrow()
            .windows
            .iter()
            .any(|entry| entry.window != window && entry.session.as_deref() == Some(session))
    }

    /// Returns whether any window occupies the session.
    pub fn occupied(&self, session: &Path) -> bool {
        self.inner
            .borrow()
            .windows
            .iter()
            .any(|entry| entry.session.as_deref() == Some(session))
    }

    /// Reminds every other open window that occupancy changed.
    pub fn notify_except(&self, window: WindowId, cx: &mut App) {
        let views: Vec<WeakEntity<RinView>> = self
            .inner
            .borrow()
            .windows
            .iter()
            .filter(|entry| entry.window != window)
            .map(|entry| entry.view.clone())
            .collect();
        for view in views {
            let _ = view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Reminds every open window that occupancy changed.
    pub fn notify(&self, cx: &mut App) {
        let views: Vec<WeakEntity<RinView>> = self
            .inner
            .borrow()
            .windows
            .iter()
            .map(|entry| entry.view.clone())
            .collect();
        for view in views {
            let _ = view.update(cx, |_, cx| cx.notify());
        }
    }
}
