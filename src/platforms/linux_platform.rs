//! Linux AT-SPI backend for the retained accessibility tree.
use alloc::{string::String, vec::Vec};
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
    // Keep only the latest window list, including when the bus is unavailable.
    windows: watch::Sender<Vec<Window>>,
    // Dropping this sender also interrupts a pending D-Bus handshake or Embed.
    shutdown: Cell<Option<oneshot::Sender<()>>>,
}

#[derive(Clone, PartialEq)]
struct Window {
    key: AccessKey,
    name: String,
    description: String,
    enabled: bool,
    hidden: bool,
}

// D-Bus strings cannot contain embedded NULs.
fn bus_text(mut text: String) -> String {
    text.retain(|c| c != '\0');
    text
}

impl Window {
    fn read<T: AccessWindow, U: AccessNodeContext>(
        tree: &AccessTree<T, U>,
        key: AccessKey,
    ) -> Option<Self> {
        let node = tree.get_node(key)?;
        if node.parent.is_some() || tree.get_root_window(key).is_none() {
            return None;
        }
        Some(Self {
            key,
            name: bus_text(tree.accessible_name(key)?),
            description: bus_text(node.description().into()),
            enabled: node.enabled(),
            hidden: tree.is_hidden(key),
        })
    }
}

impl LinuxPlatform {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    // Root removal has no callback. Recheck registered roots on the next
    // notification, without holding the watch lock while reading the tree.
    fn sync_windows<T: AccessWindow, U: AccessNodeContext>(
        &self,
        tree: &AccessTree<T, U>,
        register: Option<AccessKey>,
    ) {
        let mut keys: Vec<_> = self.windows.borrow().iter().map(|w| w.key).collect();
        if let Some(key) = register
            && !keys.contains(&key)
        {
            keys.push(key);
        }
        let next: Vec<_> = keys
            .into_iter()
            .filter_map(|key| Window::read(tree, key))
            .collect();
        self.windows.send_if_modified(|windows| {
            if *windows == next {
                return false;
            }
            *windows = next;
            true
        });
    }

    fn start(&self, toolkit: String) -> Result<(), ()> {
        let (stop, stopped) = oneshot::channel();
        let updates = self.windows.subscribe();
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
        if self.windows.is_closed() {
            self.start(bus_text(tree.framework_name()))?;
        }
        self.sync_windows(tree, Some(key));
        Ok(())
    }

    fn children_changed(&self, _: AccessKey, tree: &AccessTree<T, U>) -> Result<(), ()> {
        self.sync_windows(tree, None);
        Ok(())
    }

    fn focus_changed(&self, _: AccessKey, tree: &AccessTree<T, U>) -> Result<(), ()> {
        self.sync_windows(tree, None);
        Ok(())
    }

    fn wants_name_changes(&self) -> bool {
        !self.windows.borrow().is_empty()
    }

    fn property_changed(
        &self,
        _: AccessKey,
        property: AccessProperty,
        _: AccessPropertyValue<'_>,
        _: AccessPropertyValue<'_>,
        tree: &AccessTree<T, U>,
    ) -> Result<(), ()> {
        if property == AccessProperty::Name {
            self.sync_windows(tree, None);
        }
        Ok(())
    }
}

async fn run(toolkit: &str, mut updates: watch::Receiver<Vec<Window>>) {
    let mut retry = RETRY_MIN;
    loop {
        // Do not keep trying to launch a missing bus for a tree with no windows.
        if updates
            .wait_for(|windows| windows.iter().any(|w| !w.hidden))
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

async fn serve(toolkit: &str, updates: &mut watch::Receiver<Vec<Window>>) -> zbus::Result<()> {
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
    server
        .at(
            ROOT,
            Accessible {
                name,
                description: String::new(),
                enabled: true,
                role: Role::Application,
                app: app.clone(),
                parent: ObjectRefOwned::default(),
                index: -1,
                children: Vec::new(),
            },
        )
        .await?;
    let root = server.interface::<_, Accessible>(ROOT).await?;
    // Always release the watch read lock before awaiting any I/O.
    let windows = updates.borrow_and_update().clone();
    if !windows.iter().any(|window| !window.hidden) {
        return Ok(());
    }
    timed(publish_windows(&connection, &app, windows)).await?;

    // During Embed the registry can call back into Application.Id.
    let reply =
        timed(connection.call_method(Some(REGISTRY), ROOT, Some(SOCKET), "Embed", &(&app,)))
            .await?;
    let owner = reply
        .header()
        .sender()
        .ok_or(zbus::Error::MissingField)?
        .to_owned();
    let parent: ObjectRefOwned = reply.body().deserialize()?;
    let index = timed(application_index(&connection, &parent, &app))
        .await
        .unwrap_or(-1);
    {
        let mut root = root.get_mut().await;
        root.parent = parent;
        root.index = index;
    }
    timed(root.get().await.parent_changed(root.signal_emitter())).await?;
    timed(Cache::refresh(server)).await?;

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
                let windows = updates.borrow_and_update().clone();
                timed(publish_windows(&connection, &app, windows)).await?;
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

async fn publish_windows(
    connection: &Connection,
    app: &ObjectRefOwned,
    windows: Vec<Window>,
) -> zbus::Result<()> {
    let server = connection.object_server();
    let root = server.interface::<_, Accessible>(ROOT).await?;
    let bus_name = connection.unique_name().ok_or(zbus::Error::MissingField)?;
    let previous = root.get().await.get_children();
    let mut children = Vec::with_capacity(windows.len());
    for (index, window) in windows.into_iter().filter(|w| !w.hidden).enumerate() {
        let path = ObjectPath::try_from(format!(
            "/org/a11y/atspi/accessible/{}",
            window.key.data().as_ffi()
        ))?;
        let child = ObjectRef::new_owned(bus_name.clone(), path.clone());
        if !previous.contains(&child) {
            server
                .at(
                    path,
                    Accessible {
                        name: window.name,
                        description: window.description,
                        enabled: window.enabled,
                        role: Role::Frame,
                        app: app.clone(),
                        parent: app.clone(),
                        index: index as i32,
                        children: Vec::new(),
                    },
                )
                .await?;
        } else {
            // A remove and re-registration can share one watch update.
            let frame = server.interface::<_, Accessible>(path).await?;
            let emitter = frame.signal_emitter();
            let mut frame = frame.get_mut().await;
            frame.index = index as i32;
            frame.enabled = window.enabled;
            if frame.name != window.name {
                frame.name = window.name;
                frame.name_changed(emitter).await?;
            }
            if frame.description != window.description {
                frame.description = window.description;
                frame.description_changed(emitter).await?;
            }
        }
        children.push(child);
    }
    root.get_mut().await.children = children.clone();
    if previous.len() != children.len() {
        root.get()
            .await
            .child_count_changed(root.signal_emitter())
            .await?;
    }
    for removed in previous.iter().filter(|child| !children.contains(child)) {
        server
            .remove::<Accessible, _>(removed.path().clone())
            .await?;
    }

    Cache::refresh(server).await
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

    fn test_tree() -> (Tree, watch::Receiver<Vec<Window>>) {
        let platform = LinuxPlatform::new();
        let updates = platform.windows.subscribe();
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
        assert_eq!(updates.borrow().len(), 1);
        assert_eq!(updates.borrow()[0].key, first);

        tree.detach_node(first);
        tree.set_root_window(second, test_window(2));
        tree.register_window(test_window(2));
        assert_eq!(updates.borrow().len(), 1);
        assert_eq!(updates.borrow()[0].key, second);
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
        assert_eq!(updates.borrow().len(), 3);
        tree.set_children(parent, &[b, c]);
        assert_eq!(updates.borrow().len(), 1);
        tree.remove_node(d);
        // Root removal alone does not notify the platform.
        assert_eq!(updates.borrow().len(), 1);
        tree.insert_node(AccessNode::new(), Some(parent));
        assert!(updates.borrow().is_empty());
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
            let windows = updates.borrow_and_update();
            assert_eq!(windows.len(), 1);
            assert_eq!(windows[0].key, root);
            assert_eq!(windows[0].name, "Counter");
            assert_eq!(windows[0].description, "Counts clicks");
            assert!(!windows[0].enabled);
        }
        tree.register_window(window);
        let child = tree.insert_node(AccessNode::new(), Some(root));
        tree.remove_node(child);
        assert!(!updates.has_changed().unwrap());
        tree.set_hidden(root, true);
        assert!(updates.borrow_and_update()[0].hidden);
        tree.set_hidden(root, false);
        assert!(!updates.borrow_and_update()[0].hidden);
        tree.set_label(root, "New\0 title");
        assert_eq!(updates.borrow_and_update()[0].name, "New title");

        // Changes to a separate label node also update the computed name.
        let mut label = AccessNode::new();
        label.set_role(crate::Role::Label);
        label.set_text_content("Initial");
        let label = tree.insert_node(label, Some(root));
        tree.set_labelled_by(root, &[label]);
        assert_eq!(updates.borrow_and_update()[0].name, "Initial");
        tree.set_text_content(label, "Updated");
        assert_eq!(updates.borrow_and_update()[0].name, "Updated");

        let mut replacement = AccessNode::new();
        replacement.set_role(crate::Role::Window);
        replacement.set_description("New description");
        tree.update_node(root, replacement);
        // Description and enabled state have no dedicated property event.
        assert!(!updates.has_changed().unwrap());
        tree.insert_node(AccessNode::new(), Some(root));
        {
            let windows = updates.borrow_and_update();
            assert_eq!(windows[0].name, "Updated");
            assert_eq!(windows[0].description, "New description");
            assert!(windows[0].enabled);
        }
        tree.set_labelled_by(root, &[]);
        assert_eq!(updates.borrow_and_update()[0].name, "");
        tree.set_hidden(root, true);
        assert!(updates.borrow_and_update()[0].hidden);
        tree.remove_node(root);
        assert!(updates.borrow().iter().all(|window| window.hidden));
        drop(tree);
        assert!(updates.has_changed().is_err());
    }
}
