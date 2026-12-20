//! Linux AT-SPI backend for the retained accessibility tree.
use alloc::{string::String, sync::Arc, vec::Vec};
use core::cell::Cell;
use std::{env, format, thread, time::Duration};

use atspi_common::{ObjectRef, ObjectRefOwned, Role};
use slotmap::Key;
use tokio::sync::{oneshot, watch};
use tokio::time::{sleep, timeout};
use zbus::export::ordered_stream::OrderedStreamExt;
use zbus::zvariant::ObjectPath;
use zbus::{Connection, Proxy, connection::Builder};

mod interfaces;
use interfaces::{Accessible, Application, Cache};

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
    // Keep only the latest tree, including when the bus is unavailable.
    snapshot: watch::Sender<Arc<Snapshot>>,
    // Dropping this sender also interrupts a pending D-Bus handshake or Embed.
    shutdown: Cell<Option<oneshot::Sender<()>>>,
}

#[derive(Default, PartialEq)]
struct Snapshot {
    // Hidden roots stay registered so showing them restores their subtrees.
    roots: Vec<AccessKey>,
    nodes: Vec<Node>,
}

#[derive(PartialEq)]
struct Node {
    key: AccessKey,
    // Index in the parent-first list, or None for a top-level window.
    parent: Option<usize>,
    role: Role,
    name: String,
    description: String,
    enabled: bool,
}

// D-Bus strings cannot contain embedded NULs.
fn bus_text(mut text: String) -> String {
    text.retain(|c| c != '\0');
    text
}

fn atspi_role(role: crate::Role, named: bool) -> Role {
    use crate::Role as R;

    match role {
        R::Window => Role::Frame,
        R::GenericContainer => Role::Panel,
        R::Group | R::RadioGroup => Role::Grouping,
        R::Region if !named => Role::Section,
        R::Navigation | R::Main | R::Region => Role::Landmark,
        R::Status => Role::StatusBar,
        R::Button => Role::Button,
        R::CheckBox => Role::CheckBox,
        R::ComboBox => Role::ComboBox,
        R::Label => Role::Label,
        R::Heading => Role::Heading,
        R::Link => Role::Link,
        R::Image => Role::Image,
        R::TextInput => Role::Entry,
        R::TextArea => Role::Text,
        R::Calendar => Role::Calendar,
        R::Row => Role::TableRow,
        R::ColumnHeader => Role::TableColumnHeader,
        R::GridCell => Role::TableCell,
        R::List => Role::List,
        R::ListItem | R::Option => Role::ListItem,
        R::ListBox => Role::ListBox,
        R::Menu => Role::Menu,
        R::MenuItem => Role::MenuItem,
        R::ProgressBar => Role::ProgressBar,
        R::RadioButton => Role::RadioButton,
        R::ScrollBar => Role::ScrollBar,
        R::Slider => Role::Slider,
        R::TabList => Role::PageTabList,
        R::Tab => Role::PageTab,
        R::ToolBar => Role::ToolBar,
        R::Tree => Role::Tree,
        R::TreeItem => Role::TreeItem,
        R::Separator => Role::Separator,
    }
}

impl Snapshot {
    fn read<T: AccessWindow, U: AccessNodeContext>(
        tree: &AccessTree<T, U>,
        mut roots: Vec<AccessKey>,
    ) -> Self {
        // Root removal has no callback. Recheck registrations on the next update.
        roots.retain(|&key| {
            tree.get_node(key).is_some_and(|node| node.parent.is_none())
                && tree.get_root_window(key).is_some()
        });
        let mut nodes = Vec::new();
        let mut pending: Vec<_> = roots.iter().rev().map(|&key| (key, None)).collect();
        while let Some((key, parent)) = pending.pop() {
            let Some(node) = tree.get_node(key) else {
                continue;
            };
            // Windows Navigate skips hidden siblings and stops at controls
            // whose children only contribute to their accessible name.
            if node.hidden() {
                continue;
            }
            if !tree.has_presentational_children(key) {
                let index = nodes.len();
                pending.extend(
                    node.children
                        .iter()
                        .rev()
                        .map(|&child| (child, Some(index))),
                );
            }
            let name = bus_text(tree.accessible_name(key).unwrap_or_default());
            nodes.push(Node {
                key,
                parent,
                role: if parent.is_none() {
                    Role::Frame
                } else {
                    atspi_role(node.role(), !name.is_empty())
                },
                name,
                description: bus_text(node.description().into()),
                enabled: node.enabled(),
            });
        }
        Self { roots, nodes }
    }
}

impl LinuxPlatform {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn sync_tree<T: AccessWindow, U: AccessNodeContext>(
        &self,
        tree: &AccessTree<T, U>,
        register: Option<AccessKey>,
    ) {
        let mut roots = self.snapshot.borrow().roots.clone();
        if let Some(key) = register
            && !roots.contains(&key)
        {
            roots.push(key);
        }
        let next = Snapshot::read(tree, roots);
        if self.snapshot.borrow().as_ref() != &next {
            self.snapshot.send_replace(Arc::new(next));
        }
    }

    fn start(&self, toolkit: String) -> Result<(), ()> {
        let (stop, stopped) = oneshot::channel();
        let updates = self.snapshot.subscribe();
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
                        _ = run(&toolkit, updates) => {}
                    }
                });
                // zbus may still be connecting a socket in Tokio's blocking pool.
                runtime.shutdown_background();
            })
            .map_err(|error| log::debug!("Could not start AT-SPI worker: {error}"))?;
        self.shutdown.set(Some(stop));
        Ok(())
    }
}

impl<T: AccessWindow, U: AccessNodeContext> AccessPlatform<T, U> for LinuxPlatform {
    fn register_platform(&self) -> Result<(), ()> {
        Ok(())
    }

    fn register_window(&self, window: T, tree: &AccessTree<T, U>) -> Result<(), ()> {
        let key = tree.get_window_root(&window).ok_or(())?;
        if self.snapshot.is_closed() {
            self.start(bus_text(tree.framework_name()))?;
        }
        self.sync_tree(tree, Some(key));
        Ok(())
    }

    fn children_changed(&self, _: AccessKey, tree: &AccessTree<T, U>) -> Result<(), ()> {
        self.sync_tree(tree, None);
        Ok(())
    }

    fn focus_changed(&self, _: AccessKey, tree: &AccessTree<T, U>) -> Result<(), ()> {
        self.sync_tree(tree, None);
        Ok(())
    }

    fn wants_name_changes(&self) -> bool {
        !self.snapshot.borrow().roots.is_empty()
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
        self.sync_tree(tree, None);
        Ok(())
    }
}

async fn run(toolkit: &str, mut updates: watch::Receiver<Arc<Snapshot>>) {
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
        match serve(toolkit, &mut updates).await {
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

async fn connect() -> zbus::Result<Connection> {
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
        .serve_at(Cache::PATH, Cache::default())?
        .method_timeout(BUS_TIMEOUT)
        .build()
        .await
}

async fn serve(toolkit: &str, updates: &mut watch::Receiver<Arc<Snapshot>>) -> zbus::Result<()> {
    let connection = timed(connect()).await?;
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
        enabled: true,
        role: Role::Application,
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
            enabled: node.enabled,
            role: node.role,
            app: application.app.clone(),
            parent: parent.clone(),
            index,
            children: Vec::new(),
        };
        objects.push((object, child));
    }
    Cache::publish(connection.object_server(), objects).await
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
        let updates = platform.snapshot.subscribe();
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
        tree.set_expanded(combo, Collapsed);
        assert_eq!(updates.borrow().nodes.len(), 2);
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
            assert!(!snapshot.nodes[0].enabled);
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
            assert!(snapshot.nodes[0].enabled);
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
