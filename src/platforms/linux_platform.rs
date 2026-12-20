//! Linux AT-SPI backend for the retained accessibility tree.
use alloc::{rc::Rc, string::String, sync::Arc, vec::Vec};

use std::{env, format, thread, time::Duration};

use atspi_common::{Interface, InterfaceSet, ObjectRef, ObjectRefOwned, Role, State, StateSet};
use slotmap::Key;
use tokio::sync::{oneshot, watch};
use tokio::time::{sleep, timeout};
use zbus::export::ordered_stream::OrderedStreamExt;
use zbus::zvariant::ObjectPath;
use zbus::{Connection, Proxy, connection::Builder};

mod actions;
mod component;
mod dispatch;
mod events;
mod interfaces;
mod model;
mod object;
mod selection;
mod table;
mod text;

pub use dispatch::LinuxEventLoop;
use dispatch::{Dispatcher, UiState};
use interfaces::{Accessible, Application, Cache};
use model::Snapshot;
pub use text::{LinuxTextCluster, LinuxTextLayout};

use super::AccessPlatform;
use crate::{
    AccessKey, AccessNodeContext, AccessProperty, AccessPropertyValue, AccessTree, AccessWindow,
};

const ROOT: &str = "/org/a11y/atspi/accessible/root";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const SOCKET: &str = "org.a11y.atspi.Socket";
const RETRY_MIN: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(8);
const BUS_TIMEOUT: Duration = Duration::from_secs(5);

/// Linux AT-SPI backend. Discovery starts with the first visible window.
#[derive(Default)]
pub(crate) struct LinuxPlatform {
    state: Rc<UiState>,
    dispatcher: Option<Dispatcher>,
}

// D-Bus strings cannot contain embedded NULs.
fn bus_text(mut text: String) -> String {
    text.retain(|c| c != '\0');
    text
}

impl LinuxPlatform {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn sync_tree<T: AccessWindow, U: AccessNodeContext>(&self, tree: &AccessTree<T, U>) {
        // Hosts with an event loop publish once at the end of the UI turn.
        // Other hosts keep the immediate update behavior of set_native_platform.
        if self.dispatcher.is_none() {
            self.state.refresh(tree, None, None);
        }
    }

    fn start(&self, toolkit: String) -> Result<(), ()> {
        let (stop, stopped) = oneshot::channel();
        let updates = self.state.snapshot.subscribe();
        let dispatcher = self.dispatcher.clone();
        thread::Builder::new()
            .name("issho-atspi".into())
            .spawn(move || {
                // Both zbus connections run on this thread, independently of
                // any runtime or event loop used by the host application.
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    // Bound the helper pool even if the bus socket stops accepting.
                    .max_blocking_threads(1)
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log::debug!("Could not start AT-SPI runtime: {error}");
                        return;
                    }
                };
                runtime.block_on(async {
                    tokio::select! {
                        _ = stopped => {}
                        _ = run(&toolkit, updates, dispatcher) => {}
                    }
                });
                // zbus may still be connecting a socket in Tokio's blocking pool.
                runtime.shutdown_background();
            })
            .map_err(|error| log::debug!("Could not start AT-SPI worker: {error}"))?;
        self.state.shutdown.set(Some(stop));
        Ok(())
    }
}

impl<T: AccessWindow, U: AccessNodeContext> AccessPlatform<T, U> for LinuxPlatform {
    fn register_platform(&self) -> Result<(), ()> {
        Ok(())
    }

    fn register_window(&self, window: T, tree: &AccessTree<T, U>) -> Result<(), ()> {
        if self.dispatcher.as_ref().is_some_and(Dispatcher::is_closed) {
            return Err(());
        }
        let key = tree.get_window_root(&window).ok_or(())?;
        if self.state.snapshot.is_closed() {
            self.start(bus_text(tree.framework_name()))?;
        }
        // A window may have received focus before registration.
        if !self.state.roots.borrow().contains(&key) {
            self.state.roots.borrow_mut().push(key);
            if tree.get_focus(key).is_some() {
                self.state.active_root.set(Some(key));
            }
        }
        self.sync_tree(tree);
        Ok(())
    }

    fn children_changed(&self, _: AccessKey, tree: &AccessTree<T, U>) -> Result<(), ()> {
        self.sync_tree(tree);
        Ok(())
    }

    fn focus_changed(&self, node: AccessKey, tree: &AccessTree<T, U>) -> Result<(), ()> {
        let root = tree.get_node_root(node).ok_or(())?;
        if self.state.roots.borrow().contains(&root) {
            self.state.active_root.set(Some(root));
            self.sync_tree(tree);
        }
        Ok(())
    }

    fn focus_cleared(&self, root: AccessKey, tree: &AccessTree<T, U>) -> Result<(), ()> {
        if self.state.active_root.get() == Some(root) {
            self.state.active_root.set(None);
            self.sync_tree(tree);
        }
        Ok(())
    }

    fn wants_name_changes(&self) -> bool {
        self.dispatcher.is_none() && !self.state.roots.borrow().is_empty()
    }

    fn property_changed(
        &self,
        _: AccessKey,
        _: AccessProperty,
        _: AccessPropertyValue<'_>,
        _: AccessPropertyValue<'_>,
        tree: &AccessTree<T, U>,
    ) -> Result<(), ()> {
        // A replacement can also change a node's role or presentation.
        self.sync_tree(tree);
        Ok(())
    }
}

async fn run(
    toolkit: &str,
    mut updates: watch::Receiver<Arc<Snapshot>>,
    dispatcher: Option<Dispatcher>,
) {
    let mut retry = RETRY_MIN;
    loop {
        // Do not keep trying to launch a missing bus for a tree with no windows.
        if updates
            .wait_for(|snapshot| !snapshot.nodes.is_empty())
            .await
            .is_err()
        {
            return;
        }
        match serve(toolkit, &mut updates, dispatcher.clone()).await {
            Ok(()) => retry = RETRY_MIN,
            Err(error) => log::debug!("AT-SPI unavailable: {error}"),
        }
        sleep(retry).await;
        retry = (retry * 2).min(RETRY_MAX);
    }
}

async fn timed<T>(operation: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    timeout(BUS_TIMEOUT, operation)
        .await
        .map_err(|_| zbus::Error::Failure("AT-SPI request timed out".into()))?
}

async fn connect(dispatcher: Option<Dispatcher>) -> zbus::Result<Connection> {
    let address = match env::var("AT_SPI_BUS_ADDRESS") {
        Ok(address) if !address.is_empty() => address,
        _ => {
            let session = Builder::session()?.internal_executor(false).build().await?;
            session
                .call_method(
                    Some("org.a11y.Bus"),
                    "/org/a11y/bus",
                    Some("org.a11y.Bus"),
                    "GetAddress",
                    &(),
                )
                .await?
                .body()
                .deserialize::<String>()?
        }
    };
    Builder::address(address.as_str())?
        .internal_executor(false)
        // Starting the object server during build ensures the registry's
        // first callback has a listener before we call Embed.
        .serve_at(Cache::PATH, Cache::new(dispatcher))?
        .method_timeout(BUS_TIMEOUT)
        .build()
        .await
}

async fn serve(
    toolkit: &str,
    updates: &mut watch::Receiver<Arc<Snapshot>>,
    dispatcher: Option<Dispatcher>,
) -> zbus::Result<()> {
    let connection = timed(connect(dispatcher)).await?;
    // Subscribe before Embed so a registry restart during registration cannot
    // strand the application on a live bus with a stale desktop parent.
    let registry = Proxy::new(&connection, REGISTRY, ROOT, SOCKET).await?;
    let mut owners = timed(registry.receive_owner_changed()).await?;
    let bus_name = connection.unique_name().ok_or(zbus::Error::MissingField)?;
    let app = ObjectRef::new_owned(bus_name.clone(), ObjectPath::try_from(ROOT)?);
    let server = connection.object_server();
    let name = env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| toolkit.into());
    server
        .at(
            ROOT,
            Application {
                toolkit: toolkit.into(),
                id: -1,
            },
        )
        .await?;
    let mut application = Accessible {
        name,
        description: String::new(),
        states: StateSet::new(State::Visible | State::Showing | State::Enabled | State::Sensitive),
        role: Role::Application,
        interfaces: InterfaceSet::new(Interface::Accessible | Interface::Application),
        provider: None,
        app: app.clone(),
        parent: ObjectRefOwned::default(),
        index: -1,
        children: Vec::new(),
    };
    // Always release the watch read lock before awaiting any I/O.
    let snapshot = updates.borrow_and_update().clone();
    if snapshot.nodes.is_empty() {
        return Ok(());
    }
    timed(publish_tree(&connection, &application, snapshot)).await?;

    // During Embed the registry can call back into Application.Id.
    let reply =
        timed(connection.call_method(Some(REGISTRY), ROOT, Some(SOCKET), "Embed", &(&app,)))
            .await?;
    let owner = reply
        .header()
        .sender()
        .ok_or(zbus::Error::MissingField)?
        .to_owned();
    application.parent = reply.body().deserialize()?;
    application.index = timed(application_index(&connection, &application.parent, &app))
        .await
        .unwrap_or(-1);
    let snapshot = updates.borrow_and_update().clone();
    timed(publish_tree(&connection, &application, snapshot)).await?;

    loop {
        tokio::select! {
            _ = connection.closed() => return Ok(()),
            next = owners.next() => {
                // Bus activation may queue a signal for the same owner that
                // just replied. Only a different owner requires a new Embed.
                if next.flatten().as_ref() != Some(&owner) {
                    return Ok(());
                }
            }
            changed = updates.changed() => {
                if changed.is_err() { return Ok(()); }
                let snapshot = updates.borrow_and_update().clone();
                timed(publish_tree(&connection, &application, snapshot)).await?;
            }
        }
    }
}

async fn application_index(
    connection: &Connection,
    desktop: &ObjectRefOwned,
    app: &ObjectRefOwned,
) -> zbus::Result<i32> {
    let reply = connection
        .call_method(
            desktop.name_as_str(),
            desktop.path().clone(),
            Some("org.a11y.atspi.Accessible"),
            "GetChildren",
            &(),
        )
        .await?;
    let children: Vec<ObjectRefOwned> = reply.body().deserialize()?;
    Ok(children
        .iter()
        .position(|child| child == app)
        .map_or(-1, |index| index as i32))
}

async fn publish_tree(
    connection: &Connection,
    application: &Accessible,
    snapshot: Arc<Snapshot>,
) -> zbus::Result<()> {
    let bus_name = connection.unique_name().ok_or(zbus::Error::MissingField)?;
    let mut objects = Vec::with_capacity(snapshot.nodes.len() + 1);
    objects.push((application.app.clone(), application.clone()));
    for node in &snapshot.nodes {
        // Object paths follow retained identities, even across parent changes.
        let path = ObjectPath::try_from(format!(
            "/org/a11y/atspi/accessible/{}",
            node.key.data().as_ffi()
        ))?;
        let object = ObjectRef::new_owned(bus_name.clone(), path);
        // The application occupies slot zero, followed by the snapshot nodes.
        let (parent, accessible) = &mut objects[node.parent.map_or(0, |index| index + 1)];
        let index = accessible.children.len() as i32;
        accessible.children.push(object.clone());
        let child = Accessible {
            name: node.name.clone(),
            description: node.description.clone(),
            states: node.states,
            role: node.role,
            interfaces: node.interfaces(),
            provider: None,
            app: application.app.clone(),
            parent: parent.clone(),
            index,
            children: Vec::new(),
        };
        objects.push((object, child));
    }
    Cache::publish(connection.object_server(), objects, snapshot).await
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use super::*;
    use crate::AccessNode;
    use raw_window_handle::{WindowHandle, XlibWindowHandle};

    type Tree = AccessTree<WindowHandle<'static>, ()>;

    fn test_window(id: u32) -> WindowHandle<'static> {
        // SAFETY: Xlib handles contain only numeric IDs, no borrowed pointers.
        unsafe { WindowHandle::borrow_raw(XlibWindowHandle::new(id.into()).into()) }
    }

    fn test_tree() -> (Tree, watch::Receiver<Arc<Snapshot>>) {
        let platform = LinuxPlatform::new();
        let updates = platform.state.snapshot.subscribe();
        let tree = Tree::new();
        tree.set_platform(Box::new(platform)).unwrap();
        (tree, updates)
    }

    #[test]
    fn registration_prunes_detached_roots_and_reuses_existing_entries() {
        let (tree, updates) = test_tree();
        let first = tree.insert_node(AccessNode::new(), None);
        let second = tree.insert_node(AccessNode::new(), None);
        tree.set_root_window(first, test_window(1));
        tree.register_window(test_window(1));
        tree.set_root_window(first, test_window(2));
        tree.register_window(test_window(2));
        assert_eq!(updates.borrow().roots.len(), 1);
        assert_eq!(updates.borrow().roots[0], first);

        tree.detach_node(first);
        tree.set_root_window(second, test_window(2));
        tree.register_window(test_window(2));
        assert_eq!(updates.borrow().roots.len(), 1);
        assert_eq!(updates.borrow().roots[0], second);
        tree.set_platform(Box::new(crate::platforms::BlankPlatform::new()))
            .unwrap();
        assert!(updates.has_changed().is_err());
    }

    #[test]
    fn structural_notifications_prune_reparented_and_removed_roots() {
        let (tree, updates) = test_tree();
        let parent = tree.insert_node(AccessNode::new(), None);
        let [a, b, c, d] = [1, 2, 3, 4].map(|id| {
            let root = tree.insert_node(AccessNode::new(), None);
            tree.set_root_window(root, test_window(id));
            tree.register_window(test_window(id));
            root
        });
        tree.append_child(parent, a);
        assert_eq!(updates.borrow().roots.len(), 3);
        tree.set_children(parent, &[b, c]);
        assert_eq!(updates.borrow().roots.len(), 1);
        tree.remove_node(d);
        // Root removal alone does not notify the platform.
        assert_eq!(updates.borrow().roots.len(), 1);
        tree.insert_node(AccessNode::new(), Some(parent));
        assert!(updates.borrow().roots.is_empty());
    }

    #[test]
    fn collapsed_combo_box_hides_options_until_expanded() {
        use crate::ExpandCollapseState::ExpandCollapseState::{Collapsed, Expanded};

        let (tree, updates) = test_tree();
        let root = tree.insert_node(AccessNode::new(), None);
        let mut combo = AccessNode::new();
        combo.set_role(crate::Role::ComboBox);
        combo.set_selection_data(Some(crate::SelectionData::SelectionGroup(
            Default::default(),
        )));
        combo.set_expanded(Collapsed);
        let combo = tree.insert_node(combo, Some(root));
        let mut option = AccessNode::new();
        option.set_role(crate::Role::Option);
        let option = tree.insert_node(option, Some(combo));

        tree.set_root_window(root, test_window(1));
        tree.register_window(test_window(1));
        assert_eq!(updates.borrow().nodes.len(), 2);
        tree.set_expanded(combo, Expanded);
        assert_eq!(updates.borrow().nodes[2].key, option);
        assert_eq!(updates.borrow().nodes[2].parent, Some(1));
        tree.set_focus(root, Some(option));
        assert!(updates.borrow().nodes[2].states.contains(State::Focused));
        tree.set_expanded(combo, Collapsed);
        assert_eq!(updates.borrow().nodes.len(), 2);
        assert!(updates.borrow().nodes[1].states.contains(State::Focused));
    }

    #[test]
    fn radio_state_tracks_selection_even_when_checked_disagrees() {
        use crate::{SelectionData, SelectionGroupItem};
        let (tree, updates) = test_tree();
        let root = tree.insert_node(AccessNode::new(), None);
        for is_selected in [false, true] {
            let mut radio = AccessNode::new();
            radio.set_role(crate::Role::RadioButton);
            radio.set_checked(!is_selected);
            radio.set_selection_data(Some(SelectionData::SelectionGroupItem(
                SelectionGroupItem { is_selected },
            )));
            tree.insert_node(radio, Some(root));
        }
        tree.set_root_window(root, test_window(1));
        tree.register_window(test_window(1));
        for (radio, selected) in updates.borrow().nodes[1..].iter().zip([false, true]) {
            assert_eq!(radio.states.contains(State::Selected), selected);
            assert_eq!(radio.states.contains(State::Checked), selected);
        }
    }

    #[test]
    fn presentation_changes_keep_interactive_descendants_reachable() {
        let (tree, updates) = test_tree();
        let root = tree.insert_node(AccessNode::new(), None);
        let mut group = AccessNode::new();
        group.set_role(crate::Role::Group);
        group.set_label("Save");
        let control = tree.insert_node(group, Some(root));
        let mut label = AccessNode::new();
        label.set_role(crate::Role::Label);
        tree.insert_node(label, Some(control));
        tree.set_root_window(root, test_window(1));
        tree.register_window(test_window(1));
        assert_eq!(updates.borrow().nodes.len(), 3);

        // Checked is the only event emitted for this same-name replacement.
        let mut checkbox = AccessNode::new();
        checkbox.set_role(crate::Role::CheckBox);
        checkbox.set_checked(true);
        checkbox.set_label("Save");
        tree.update_node(control, checkbox);
        assert_eq!(updates.borrow().nodes.len(), 2);
        assert_eq!(updates.borrow().nodes[1].role, Role::CheckBox);

        let mut link = AccessNode::new();
        link.set_role(crate::Role::Link);
        let link = tree.insert_node(link, Some(control));
        assert_eq!(updates.borrow().nodes.len(), 4);
        assert_eq!(updates.borrow().nodes[3].key, link);
        tree.set_hidden(link, true);
        assert_eq!(updates.borrow().nodes.len(), 2);
    }

    #[test]
    fn registered_nodes_track_name_visibility_and_replacement() {
        let (tree, mut updates) = test_tree();
        let window = test_window(1);
        tree.register_window(window);
        assert!(!updates.has_changed().unwrap());

        let mut node = AccessNode::new();
        node.set_role(crate::Role::Window);
        node.set_label("Counter");
        node.set_description("Counts clicks");
        node.set_enabled(false);
        let root = tree.insert_node(node, None);
        tree.set_root_window(root, window);
        tree.register_window(window);
        {
            let snapshot = updates.borrow_and_update();
            assert_eq!(snapshot.nodes.len(), 1);
            assert_eq!(snapshot.nodes[0].key, root);
            assert_eq!(snapshot.nodes[0].name, "Counter");
            assert_eq!(snapshot.nodes[0].description, "Counts clicks");
            assert!(!snapshot.nodes[0].states.contains(State::Enabled));
        }
        tree.register_window(window);
        let child = tree.insert_node(AccessNode::new(), Some(root));
        assert_eq!(updates.borrow_and_update().nodes[1].key, child);
        tree.remove_node(child);
        assert_eq!(updates.borrow_and_update().nodes.len(), 1);
        tree.set_hidden(root, true);
        assert!(updates.borrow_and_update().nodes.is_empty());
        tree.set_hidden(root, false);
        assert!(!updates.borrow_and_update().nodes.is_empty());
        tree.set_label(root, "New\0 title");
        assert_eq!(updates.borrow_and_update().nodes[0].name, "New title");

        // Changes to a separate label node also update the computed name.
        let mut label = AccessNode::new();
        label.set_role(crate::Role::Label);
        label.set_text_content("Initial");
        let label = tree.insert_node(label, Some(root));
        tree.set_labelled_by(root, &[label]);
        assert_eq!(updates.borrow_and_update().nodes[0].name, "Initial");
        tree.set_text_content(label, "Updated");
        assert_eq!(updates.borrow_and_update().nodes[0].name, "Updated");

        let mut replacement = AccessNode::new();
        replacement.set_role(crate::Role::Window);
        replacement.set_description("New description");
        tree.update_node(root, replacement);
        // Description and enabled state have no dedicated property event.
        assert!(!updates.has_changed().unwrap());
        tree.insert_node(AccessNode::new(), Some(root));
        {
            let snapshot = updates.borrow_and_update();
            assert_eq!(snapshot.nodes[0].name, "Updated");
            assert_eq!(snapshot.nodes[0].description, "New description");
            assert!(snapshot.nodes[0].states.contains(State::Enabled));
        }
        tree.set_labelled_by(root, &[]);
        assert_eq!(updates.borrow_and_update().nodes[0].name, "");
        tree.set_hidden(root, true);
        assert!(updates.borrow_and_update().nodes.is_empty());
        tree.remove_node(root);
        assert!(updates.borrow().nodes.is_empty());
        drop(tree);
        assert!(updates.has_changed().is_err());
    }
}
