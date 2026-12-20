//! Only owned requests and immutable snapshots cross the UI thread boundary.
use alloc::{
    boxed::Box,
    rc::{Rc, Weak},
    sync::Arc,
    vec::Vec,
};
use core::cell::{Cell, RefCell};
use std::{collections::HashMap, time::Duration};

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use super::{
    LinuxPlatform, LinuxTextLayout,
    component::Destination,
    model::{Node, Snapshot},
};
use crate::{AccessEvent, AccessKey, AccessNodeContext, AccessTree, AccessWindow};

const QUEUE_SIZE: usize = 32;
pub(super) const ACTION_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct UiState {
    pub roots: RefCell<Vec<AccessKey>>,
    pub active_root: Cell<Option<AccessKey>>,
    pub snapshot: watch::Sender<Arc<Snapshot>>,
    pub shutdown: Cell<Option<oneshot::Sender<()>>>,
}

impl UiState {
    pub fn refresh<T: AccessWindow, U: AccessNodeContext>(
        &self,
        tree: &AccessTree<T, U>,
        ui: Option<&LinuxEventLoop<T, U>>,
        selection: Option<(AccessKey, (i32, i32))>,
    ) -> Arc<Snapshot> {
        let mut roots = self.roots.borrow_mut();
        // A detached or removed root has no parent to notify.
        roots.retain(|&key| tree.get_root_window(key).is_some());
        let origins = ui.map(|ui| &ui.origins);
        let previous = self.snapshot.borrow().clone();
        let mut next = Snapshot::read(
            tree,
            roots.clone(),
            self.active_root.get(),
            origins,
            previous.nodes.len(),
        );
        drop(roots);
        if let Some(ui) = ui {
            for node in next.nodes.iter_mut().filter(|node| node.text.is_some()) {
                let layout = ui.text_reader.as_ref().and_then(|read| {
                    let context = tree.get_node(node.key)?.context()?.clone();
                    read(&context)
                });
                let accepted = selection
                    .filter(|(key, _)| *key == node.key)
                    .map(|(_, range)| range);
                node.update_text_layout(layout, previous.node(node.key), accepted);
            }
        }
        // The key index is derived entirely from the ordered nodes.
        if previous.roots == next.roots && previous.nodes == next.nodes {
            return previous;
        }
        next.revision = previous.revision + 1;
        let next = Arc::new(next);
        self.snapshot.send_replace(next.clone());
        next
    }
}

// Resolve selection, text offsets and scroll geometry against the live UI.
// A client may have issued a request just before an edit or a layout pass.
pub(super) enum Command {
    Event(AccessEvent),
    Select(bool),
    SelectText(i32, i32),
    ScrollTo(Destination, Option<(i32, i32)>),
}

struct Request {
    target: AccessKey,
    root: AccessKey,
    group: Option<AccessKey>,
    command: Command,
    text: Option<alloc::string::String>,
    reply: oneshot::Sender<(bool, u64)>,
}

#[derive(Clone)]
pub(super) struct Dispatcher {
    sender: mpsc::Sender<Request>,
    wake: alloc::sync::Weak<dyn Fn() + Send + Sync>,
}

impl Dispatcher {
    pub fn is_closed(&self) -> bool {
        self.sender.is_closed()
    }

    pub async fn request(&self, node: &Node, command: Command) -> Option<(bool, u64)> {
        let (reply, response) = oneshot::channel();
        self.sender
            .try_send(Request {
                target: node.key,
                root: node.root,
                group: node.group,
                text: match command {
                    Command::SelectText(..) | Command::ScrollTo(_, Some(_)) => node.text.clone(),
                    _ => None,
                },
                command,
                reply,
            })
            .ok()?;
        (self.wake.upgrade()?)();
        timeout(ACTION_TIMEOUT, response).await.ok()?.ok()
    }
}

type TextReader<U> = Box<dyn Fn(&U) -> Option<LinuxTextLayout>>;
type ActivateWindow<T> = Box<dyn Fn(&T) -> bool>;

/// Connects the Linux AT-SPI backend to a toolkit's UI thread.
///
/// Install once before registering windows. The worker calls `wake` to wake
/// the UI event loop. Call [`process_events`](Self::process_events) on the
/// UI thread before it sleeps, outside any tree or widget borrows.
///
/// This also publishes changes made via `AccessTree::get_node_mut`. Hosts
/// that only need automatic read-only discovery can use `set_native_platform`.
pub struct LinuxEventLoop<T: AccessWindow, U: AccessNodeContext> {
    tree: AccessTree<T, U>,
    state: Weak<UiState>,
    pending: mpsc::Receiver<Request>,
    wake: Arc<dyn Fn() + Send + Sync>,
    origins: HashMap<AccessKey, (i32, i32)>,
    text_reader: Option<TextReader<U>>,
    activate_window: Option<ActivateWindow<T>>,
    pending_focus: Option<Request>,
}

impl<T: AccessWindow, U: AccessNodeContext> Drop for LinuxEventLoop<T, U> {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            state.shutdown.take();
        }
    }
}

impl<T: AccessWindow, U: AccessNodeContext> LinuxEventLoop<T, U> {
    /// Installs the Linux platform. `wake` must schedule a UI turn and return
    /// promptly, for example by calling a window system event loop proxy.
    pub fn install(tree: &AccessTree<T, U>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (sender, pending) = mpsc::channel(QUEUE_SIZE);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let platform = LinuxPlatform {
            dispatcher: Some(Dispatcher {
                sender,
                wake: Arc::downgrade(&wake),
            }),
            ..LinuxPlatform::default()
        };
        let state = Rc::downgrade(&platform.state);
        // LinuxPlatform::register_platform is infallible; bus discovery is lazy.
        tree.set_platform(Box::new(platform))
            .expect("installing Linux accessibility platform");
        Self {
            tree: tree.clone(),
            state,
            pending,
            wake,
            origins: HashMap::new(),
            text_reader: None,
            activate_window: None,
            pending_focus: None,
        }
    }

    /// Set the physical screen origin of a window's client area. On Wayland,
    /// where the compositor withholds this position, leave it unset. Screen
    /// coordinates then use the same origin as window coordinates.
    pub fn set_window_origin(&mut self, root: AccessKey, x: i32, y: i32) {
        self.origins.insert(root, (x, y));
    }

    /// Request native activation for GrabFocus on a background window.
    /// Return false if activation is unavailable. Otherwise the request waits
    /// for the host to report native focus through `AccessTree::set_focus`.
    /// A timeout or a newer focus request cancels the pending operation.
    pub fn set_window_activation_handler(&mut self, activate: impl Fn(&T) -> bool + 'static) {
        self.activate_window = Some(Box::new(activate));
    }

    /// Read the current selection and optional shaped text from the node context.
    /// The callback runs on the UI thread and should only read existing layout.
    pub fn set_text_layout_reader(
        &mut self,
        read: impl Fn(&U) -> Option<LinuxTextLayout> + 'static,
    ) {
        self.text_reader = Some(Box::new(read));
    }

    /// Apply pending requests and publish a consistent snapshot of the UI.
    pub fn process_events(&mut self) {
        let Some(state) = self.state.upgrade() else {
            return; // The tree's platform was replaced.
        };
        let mut snapshot = state.refresh(&self.tree, Some(self), None);
        self.origins.retain(|key, _| snapshot.roots.contains(key));
        drop(state);
        // Process the current batch before retrying native activation. A newer
        // focus request supersedes the waiting one even if focus just arrived.
        let queued = self.pending.len();
        let mut waiting = self.pending_focus.take();
        for index in 0..=queued {
            let retry = index == queued;
            let next = if retry {
                waiting.take()
            } else {
                self.pending.try_recv().ok()
            };
            let Some(request) = next else { break };
            if request.reply.is_closed() {
                continue;
            }
            let target = request.target;
            let Some(node) = snapshot.node(target).filter(|node| {
                node.root == request.root
                    && node.group == request.group
                    && (request.text.is_none() || request.text == node.text)
            }) else {
                let _ = request.reply.send((false, snapshot.revision));
                continue;
            };
            if let Command::Event(AccessEvent::Focus) = request.command
                && let Some(activate) = &self.activate_window
            {
                waiting = None;
                if !node.accepts(&AccessEvent::Focus, &snapshot) {
                    let _ = request.reply.send((false, snapshot.revision));
                    continue;
                }
                if !snapshot
                    .node(node.root)
                    .is_some_and(|window| window.states.contains(atspi_common::State::Active))
                {
                    if retry {
                        // Wait for the next native turn without repeatedly waking it.
                        self.pending_focus = Some(request);
                        break;
                    }
                    if self
                        .tree
                        .get_root_window(node.root)
                        .is_some_and(|window| activate(&window))
                    {
                        waiting = Some(request);
                    } else {
                        let _ = request.reply.send((false, snapshot.revision));
                    }
                    // Activation may have completed synchronously or closed the
                    // window. Revalidate before dispatching the next request.
                    let Some(state) = self.state.upgrade() else {
                        return;
                    };
                    snapshot = state.refresh(&self.tree, Some(self), None);
                    continue;
                }
            }
            let Request {
                command,
                text,
                reply,
                ..
            } = request;
            let selection = match command {
                Command::SelectText(start, end) => Some((target, (start, end))),
                _ => None,
            };
            let accepted = self.dispatch(&snapshot, node, command);
            // A handler can synchronously remove the target or replace the
            // platform. Never dispatch another queued request to a new host.
            let Some(state) = self.state.upgrade() else {
                return;
            };
            snapshot = state.refresh(&self.tree, Some(self), selection.filter(|_| accepted));
            let applied = selection.is_none_or(|(_, caret)| {
                snapshot
                    .node(target)
                    .is_some_and(|node| node.caret == caret && node.text == text)
            });
            let _ = reply.send((accepted && applied, snapshot.revision));
        }
        if !self.pending.is_empty() {
            (self.wake)();
        }
    }

    fn dispatch(&self, snapshot: &Snapshot, source: &Node, command: Command) -> bool {
        use atspi_common::State;
        let (node, event) = match command {
            Command::Event(event) => (source, event),
            Command::Select(select) => {
                let Some(group) = source.group.and_then(|key| snapshot.node(key)) else {
                    return false;
                };
                if !source.states.contains(State::Enabled) || !group.states.contains(State::Enabled)
                {
                    return false;
                }
                if source.selected() == select {
                    return true;
                }
                let event = if !select {
                    AccessEvent::UnSelect
                } else if group.states.contains(State::Multiselectable) {
                    AccessEvent::AddToSelection
                } else {
                    AccessEvent::Select
                };
                (source, event)
            }
            Command::SelectText(start, end) => {
                let Some(range) = source.utf16_range(start, end) else {
                    return false;
                };
                (source, AccessEvent::TextSelection(range))
            }
            Command::ScrollTo(dest, range) => {
                return source.scroll_to(snapshot, dest, range, |node, event| {
                    // An inner scroll handler can detach the target or replace
                    // the platform before an outer scroll is delivered.
                    self.state.strong_count() != 0
                        && self.tree.get_node_root(source.key) == Some(source.root)
                        && core::iter::successors(Some(source.key), |&k| self.tree.get_parent(k))
                            .any(|key| key == node.key)
                        && node.accepts(&event, snapshot)
                        && self.tree.dispatch_access_event(node.key, event).is_ok()
                });
            }
        };
        if !node.accepts(&event, snapshot) {
            return false;
        }
        let (key, root) = (node.key, node.root);
        let tree = &self.tree;
        if !matches!(event, AccessEvent::Focus) {
            return tree.dispatch_access_event(key, event).is_ok();
        }
        // Follow UIA SetFocus. Give the toolkit a chance to route the keyboard
        // first, and preserve a synchronous redirection to another widget.
        let previous = tree.get_focus(root);
        let active_root = self.state.upgrade().and_then(|s| s.active_root.get());
        if tree.dispatch_access_event(key, event).is_err() {
            return false;
        }
        let Some(state) = self.state.upgrade() else {
            return false;
        };
        if tree.get_root_window(root).is_none()
            || tree.get_node_root(key) != Some(root)
            || tree.is_hidden(key)
            || core::iter::successors(tree.get_parent(key), |&key| tree.get_parent(key))
                .any(|ancestor| tree.has_presentational_children(ancestor))
            || !tree
                .get_node(key)
                .is_some_and(|n| n.enabled() && n.is_keyboard_focusable())
        {
            return false;
        }
        if tree.get_focus(root) == previous && state.active_root.get() == active_root {
            // set_focus skips its notification when a background window
            // still remembers this same control.
            state.active_root.set(Some(root));
            tree.set_focus(root, Some(key));
        }
        true
    }
}
