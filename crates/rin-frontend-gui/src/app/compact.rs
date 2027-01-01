//! Session compaction, forks and the conversation length helper.

use super::*;

/// Collects every session file path under a session tree.
pub(super) fn collect_session_paths(nodes: &[SessionNode]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for node in nodes {
        match node {
            SessionNode::Session(file) => paths.push(file.path.clone()),
            SessionNode::Folder(folder) => paths.extend(collect_session_paths(&folder.children)),
        }
    }
    paths
}

impl RinView {
    pub(super) fn conversation_len(&self) -> usize {
        self.session
            .elements
            .iter()
            .filter(|element| {
                !matches!(
                    element.kind,
                    ElementKind::System | ElementKind::Skills | ElementKind::Mcp
                )
            })
            .count()
    }

    pub(super) fn compact_now(&mut self, _window: &Window, cx: &mut Context<'_, Self>) {
        if self.live.is_some() || self.compact_stream.is_some() {
            return;
        }
        self.commit_edit(cx);
        if self.conversation_len() == 0 {
            return;
        }
        self.overlay = Overlay::None;
        self.send_command(CommandBody::CompactNow, cx);
        cx.notify();
    }

    pub(super) fn cancel_compact_stream(&mut self, cx: &mut Context<'_, Self>) {
        if self.compact_stream.take().is_some() {
            self.refresh_tail_item(CONTEXT_TAIL_ITEM);
            self.send_command(CommandBody::Stop, cx);
        }
    }

    pub(super) fn fork_session(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.fork_session_at(None, window, cx);
    }

    pub(super) fn fork_session_at(
        &mut self,
        index: Option<usize>,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.is_some() || self.compact_stream.is_some() {
            return;
        }
        if let Some(index) = index
            && index >= self.session.elements.len()
        {
            return;
        }
        self.commit_edit(cx);
        self.accept_new_session = true;
        self.send_command(CommandBody::ForkSession { index }, cx);
        self.overlay = Overlay::None;
        cx.notify();
    }
}
