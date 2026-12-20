#![cfg(target_os = "linux")]

use std::{env, io, process::Command, sync::Arc, thread, time::Duration};

use atspi_common::{CacheItem, ObjectRef, ObjectRefOwned, Role, State, StateSet};
use issho::{
    AccessEvent, AccessKey, AccessNode, AccessRect, AccessTree, RangeValue, Role as R,
    ScrollAmount, ScrollContainerData, ScrollData, SelectionData, SelectionGroup,
    SelectionGroupItem, SupportedTextSelection, platforms::LinuxEventLoop,
};
use raw_window_handle::{WindowHandle, XlibWindowHandle};
use tokio::{
    io::AsyncReadExt,
    net::UnixListener,
    sync::Notify,
    time::{sleep, timeout},
};
use zbus::{
    Connection, Message, MessageStream, Proxy, connection::Builder,
    export::ordered_stream::OrderedStreamExt, zvariant::ObjectPath,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Tree = AccessTree<WindowHandle<'static>, ()>;
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const CHILD: &str = "ISSHO_PRIVATE_BUS_TEST";

// Re-exec just this test with a private bus. Changing the process environment
// in place would also redirect unrelated tests.
fn isolated(command: &mut Command) -> TestResult {
    let output = command
        .args(["--exact", thread::current().name().unwrap()])
        .env(CHILD, "1")
        .output();
    match output {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            eprintln!("skipping test: {command:?} unavailable")
        }
        Err(e) => return Err(e.into()),
        Ok(output) => assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    }
    Ok(())
}

fn add_window(tree: &Tree, id: u32, name: &str, enabled: bool) -> AccessKey {
    // SAFETY: Xlib window handles contain only numeric IDs.
    let window = unsafe { WindowHandle::borrow_raw(XlibWindowHandle::new(id.into()).into()) };
    let mut node = AccessNode::new();
    node.set_role(issho::Role::Window);
    node.set_label(name);
    node.set_enabled(enabled);
    let key = tree.insert_node(node, None);
    tree.set_root_window(key, window);
    tree.register_window(window);
    key
}

struct Bus;

#[zbus::interface(name = "org.a11y.Bus")]
impl Bus {
    fn get_address(&self) -> String {
        env::var("DBUS_SESSION_BUS_ADDRESS").unwrap()
    }
}

// zbus decodes "so" and "(so)" into the same Rust type. Check the D-Bus
// signature field on the wire before deserializing a single object reference.
fn reference(message: &Message) -> TestResult<ObjectRefOwned> {
    let field = b"\x08\x01g\0\x04(so)\0";
    let bytes = message.data().bytes();
    assert!(bytes.windows(field.len()).any(|w| w == field));
    Ok(message.body().deserialize()?)
}

async fn registry() -> TestResult<(Connection, MessageStream)> {
    let conn = Connection::session().await?;
    let calls = MessageStream::for_match_rule("type='method_call'", &conn, None).await?;
    conn.request_name(REGISTRY).await?;
    Ok((conn, calls))
}

async fn embed(conn: &Connection, mut calls: MessageStream, id: i32) -> TestResult<ObjectRefOwned> {
    let request = calls.next().await.unwrap()?;
    let header = request.header();
    assert_eq!(header.member().unwrap(), "Embed");
    assert_eq!(header.interface().unwrap(), "org.a11y.atspi.Socket");
    let app = reference(&request)?;
    assert_eq!(app.name(), header.sender());
    assert_eq!(app.path_as_str(), ROOT);

    // Like registryd, call back into the app before answering Embed.
    let name = app.name_as_str().unwrap();
    let application = Proxy::new(conn, name, ROOT, "org.a11y.atspi.Application").await?;
    application.set_property("Id", id).await?;
    assert_eq!(application.get_property::<i32>("Id").await?, id);
    let owner = conn.unique_name().unwrap().clone();
    let desktop = ObjectRef::new_owned(owner, ObjectPath::try_from(ROOT)?);
    conn.reply(&header, &(desktop,)).await?;
    let children = calls.next().await.unwrap()?;
    assert_eq!(children.header().member().unwrap(), "GetChildren");
    conn.reply(&children.header(), &vec![&app]).await?;
    Ok(app)
}

async fn wait_for_cache(
    conn: &Connection,
    app: &ObjectRefOwned,
    count: usize,
) -> TestResult<Vec<CacheItem>> {
    let name = app.name_as_str().unwrap();
    let cache = Proxy::new(conn, name, "/org/a11y/atspi/cache", "org.a11y.atspi.Cache").await?;
    // Wait for the worker's complete post-Embed snapshot, or a later update.
    loop {
        let items: Vec<CacheItem> = cache.call("GetItems", &()).await?;
        if items.len() == count && !items[0].parent.is_null() {
            return Ok(items);
        }
        sleep(Duration::from_millis(10)).await;
    }
}

async fn check_children(
    conn: &Connection,
    parent: &ObjectRefOwned,
    items: &[CacheItem],
    expected: &[(&str, Role)],
) -> TestResult<Vec<ObjectRefOwned>> {
    let cached = |object: &ObjectRefOwned| items.iter().find(|i| &i.object == object).unwrap();
    let app = &items[0].object;
    let name = app.name_as_str().unwrap();
    let node = Proxy::new(conn, name, parent.path(), ACCESSIBLE).await?;
    let children: Vec<ObjectRefOwned> = node.call("GetChildren", &()).await?;
    assert_eq!(children.len(), expected.len());
    assert_eq!(
        node.get_property::<i32>("ChildCount").await?,
        expected.len() as i32
    );
    assert_eq!(cached(parent).children, expected.len() as i32);
    for index in [-1, expected.len() as i32] {
        let missing = node.call_method("GetChildAtIndex", &index).await?;
        assert!(reference(&missing)?.is_null());
    }
    for (i, &(label, role)) in expected.iter().enumerate() {
        let item = cached(&children[i]);
        assert_eq!(item.index, i as i32);
        assert_eq!(item.role, role);
        assert_eq!(item.short_name, label);
        assert_eq!(&item.app, app);
        assert_eq!(&item.parent, parent);
        let child = node.call_method("GetChildAtIndex", &(i as i32,)).await?;
        assert_eq!(reference(&child)?, item.object);
        let child = Proxy::new(conn, name, item.object.path(), ACCESSIBLE).await?;
        assert_eq!(child.get_property::<String>("Name").await?, label);
        assert_eq!(child.call::<_, _, Role>("GetRole", &()).await?, role);
        assert_eq!(
            &child.get_property::<ObjectRefOwned>("Parent").await?,
            parent
        );
        assert_eq!(
            child.call::<_, _, i32>("GetIndexInParent", &()).await?,
            i as i32
        );
        let application = child.call_method("GetApplication", &()).await?;
        assert_eq!(&reference(&application)?, app);
        let states: StateSet = child.call("GetState", &()).await?;
        assert_eq!(states, item.states);
        assert!(states.contains(State::Showing | State::Visible));
    }
    Ok(children)
}

async fn check_windows(
    conn: &Connection,
    app: &ObjectRefOwned,
    expected: &[(&str, bool)],
) -> TestResult<Vec<ObjectRefOwned>> {
    let items = wait_for_cache(conn, app, expected.len() + 1).await?;
    let desktop = conn.unique_name().unwrap().as_str();
    assert_eq!(items[0].parent.name_as_str(), Some(desktop));
    assert_eq!(&items[0].object, app);
    assert_eq!(items[0].role, Role::Application);
    assert_eq!(items[0].index, 0);
    let frames: Vec<_> = expected
        .iter()
        .map(|&(name, _)| (name, Role::Frame))
        .collect();
    let children = check_children(conn, app, &items, &frames).await?;
    for (i, &(_, enabled)) in expected.iter().enumerate() {
        assert_eq!(items[i + 1].object, children[i]);
        assert_eq!(items[i + 1].states.contains(State::Enabled), enabled);
    }
    Ok(children)
}

fn run_on_private_bus() -> TestResult {
    isolated(
        Command::new("dbus-run-session")
            .env_remove("AT_SPI_BUS_ADDRESS")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .arg("--")
            .arg(env::current_exe()?),
    )
}

async fn start_bus() -> zbus::Result<Connection> {
    Builder::session()?
        .serve_at("/org/a11y/bus", Bus)?
        .name("org.a11y.Bus")?
        .build()
        .await
}

#[test]
fn registry_tracks_windows() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _bus = runtime.block_on(start_bus())?;
    let (conn, calls) = runtime.block_on(registry())?;

    // No runtime is entered when the UI thread registers windows.
    let tree = Tree::new();
    tree.set_native_platform();
    let first = add_window(&tree, 1, "First", true);
    let second = add_window(&tree, 2, "Second", false);
    let verify = async {
        let app = embed(&conn, calls, 42).await?;
        let both = [("First", true), ("Second", false)];
        let children = check_windows(&conn, &app, &both).await?;

        // A client may keep its proxy and cache properties across updates.
        let name = app.name_as_str().unwrap();
        let frame = Proxy::new(&conn, name, children[0].path(), ACCESSIBLE).await?;
        assert_eq!(frame.get_property::<String>("Name").await?, "First");
        tree.set_label(first, "Renamed");
        while frame.get_property::<String>("Name").await? != "Renamed" {
            sleep(Duration::from_millis(10)).await;
        }
        tree.set_label(first, "First");
        tree.set_hidden(first, true);
        let visible = check_windows(&conn, &app, &both[1..]).await?;
        assert_eq!(visible, children[1..]);
        tree.set_hidden(first, false);
        assert_eq!(check_windows(&conn, &app, &both).await?, children);

        // Removing a root sends no event. The next change to the surviving
        // window must also remove the closed frame from the bus and cache.
        tree.remove_node(first);
        tree.set_label(second, "Remaining");
        let expected = [("Remaining", false)];
        let remaining = check_windows(&conn, &app, &expected).await?;
        assert_eq!(remaining, children[1..]);
        let removed = Proxy::new(&conn, name, children[0].path(), ACCESSIBLE).await?;
        assert!(
            matches!(removed.call_method("GetRole", &()).await, Err(zbus::Error::MethodError(name, _, _)) if name == "org.freedesktop.DBus.Error.UnknownObject")
        );

        // Replacing the registry must not require another UI update.
        conn.close().await?;
        let (replacement, calls) = registry().await?;
        let app = embed(&replacement, calls, 43).await?;
        check_windows(&replacement, &app, &expected).await?;
        Ok(())
    };
    runtime.block_on(async { timeout(Duration::from_secs(10), verify).await? })
}

#[tokio::test(flavor = "current_thread")]
async fn navigate_widgets() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }

    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    tree.set_native_platform();
    let window = add_window(&tree, 1, "Editor", true);
    timeout(Duration::from_secs(10), async {
        let app = embed(&conn, calls, 42).await?;
        let frames = check_windows(&conn, &app, &[("Editor", true)]).await?;
        let frame = &frames[0];

        let add = |parent, role, label: &str| {
            let mut node = AccessNode::new();
            node.set_role(role);
            node.set_label(label);
            tree.insert_node(node, Some(parent))
        };
        let toolbar = add(window, issho::Role::ToolBar, "Tools");
        let save = add(toolbar, issho::Role::Button, "");
        add(save, issho::Role::Label, "Save");
        let mut hidden = AccessNode::new();
        hidden.set_hidden(true);
        let hidden = tree.insert_node(hidden, Some(toolbar));
        add(hidden, issho::Role::Button, "Delete");
        let pin = add(toolbar, issho::Role::CheckBox, "Pin");

        let items = wait_for_cache(&conn, &app, 5).await?;
        let tools = check_children(&conn, frame, &items, &[("Tools", Role::ToolBar)]).await?;
        let controls = [("Save", Role::Button), ("Pin", Role::CheckBox)];
        let children = check_children(&conn, &tools[0], &items, &controls).await?;
        // The passive label names the button without becoming a navigation stop.
        check_children(&conn, &children[0], &items, &[]).await?;

        let name = app.name_as_str().unwrap();
        let button = Proxy::new(&conn, name, children[0].path(), ACCESSIBLE).await?;
        assert_eq!(
            button.get_property::<ObjectRefOwned>("Parent").await?,
            tools[0]
        );

        // Removing the toolbar moves both controls into the window in reverse order.
        tree.set_children(window, &[pin, save]);
        let items = wait_for_cache(&conn, &app, 4).await?;
        let moved = check_children(&conn, frame, &items, &[controls[1], controls[0]]).await?;
        assert_eq!(moved[0], children[1]);
        assert_eq!(moved[1], children[0]);
        while &button.get_property::<ObjectRefOwned>("Parent").await? != frame {
            sleep(Duration::from_millis(10)).await;
        }

        // A reorder leaves the parent, child count and object paths unchanged.
        tree.set_children(window, &[save, pin]);
        let items = loop {
            let items = wait_for_cache(&conn, &app, 4).await?;
            if items
                .iter()
                .any(|i| i.object == children[0] && i.index == 0)
            {
                break items;
            }
            sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(
            check_children(&conn, frame, &items, &controls).await?,
            children
        );
        Ok(())
    })
    .await?
}

async fn expect_event(
    events: &mut MessageStream,
    source: &ObjectRefOwned,
    member: &str,
    kind: &str,
    detail: i32,
) -> TestResult<atspi_common::events::EventBodyOwned> {
    loop {
        let message = events.next().await.unwrap()?;
        let header = message.header();
        let interface = header.interface().unwrap().as_str();
        if !interface.starts_with("org.a11y.atspi.Event.") {
            continue;
        }
        let expected = match member {
            "Activate" | "Deactivate" => "org.a11y.atspi.Event.Window",
            _ => "org.a11y.atspi.Event.Object",
        };
        assert_eq!(interface, expected);
        assert_eq!(header.sender(), source.name());
        assert_eq!(header.path().unwrap().as_str(), source.path_as_str());
        assert_eq!(header.member().unwrap().as_str(), member);
        let body: atspi_common::events::EventBodyOwned = message.body().deserialize()?;
        assert_eq!(body.kind, kind);
        assert_eq!(body.detail1, detail);
        return Ok(body);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn announce_focus_and_live_changes() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let mut events = MessageStream::for_match_rule(
        "type='signal',path_namespace='/org/a11y/atspi/accessible'",
        &conn,
        None,
    )
    .await?;
    let tree = Tree::new();
    tree.set_native_platform();
    let add = |parent, role, label: &str| {
        let mut node = AccessNode::new();
        node.set_role(role);
        node.set_label(label);
        tree.insert_node(node, parent)
    };
    let window = add(None, issho::Role::Window, "Counter");
    let status = add(Some(window), issho::Role::Status, "Count 0");
    let button = add(Some(window), issho::Role::Button, "");
    let label = add(Some(button), issho::Role::Label, "Increment");
    // SAFETY: Xlib window handles contain only numeric IDs.
    let handle = unsafe { WindowHandle::borrow_raw(XlibWindowHandle::new(1).into()) };
    tree.set_root_window(window, handle);
    tree.set_focus(window, Some(window));
    tree.register_window(handle);

    timeout(Duration::from_secs(10), async {
        let app = embed(&conn, calls, 42).await?;
        let items = wait_for_cache(&conn, &app, 4).await?;
        let frame = &items[1].object;
        let control = &items[3].object;
        assert!(items[1].states.contains(State::Active | State::Focused));
        assert!(items[3].states.contains(State::Focusable));
        assert!(!items[3].states.contains(State::Focused));
        expect_event(&mut events, frame, "StateChanged", "active", 1).await?;
        expect_event(&mut events, frame, "Activate", "", 0).await?;
        expect_event(&mut events, frame, "StateChanged", "focused", 1).await?;

        // Like Windows, redirect focus on passive text to the exposed control.
        tree.set_focus(window, Some(label));
        expect_event(&mut events, frame, "StateChanged", "focused", 0).await?;
        expect_event(&mut events, control, "StateChanged", "focused", 1).await?;
        let items = wait_for_cache(&conn, &app, 4).await?;
        assert!(items[3].states.contains(State::Focused));
        assert!(!items[1].states.contains(State::Focused));
        check_children(
            &conn,
            frame,
            &items,
            &[("Count 0", Role::StatusBar), ("Increment", Role::Button)],
        )
        .await?;

        tree.set_label(status, "Count 1");
        let count = &items[2].object;
        expect_event(&mut events, count, "PropertyChange", "accessible-name", 0).await?;
        let announcement = expect_event(&mut events, count, "Announcement", "", 1).await?;
        assert_eq!(String::try_from(announcement.any_data)?, "Count 1");

        // Returning to the same control must reactivate and announce it.
        tree.set_focus(window, None);
        expect_event(&mut events, control, "StateChanged", "focused", 0).await?;
        expect_event(&mut events, frame, "StateChanged", "active", 0).await?;
        expect_event(&mut events, frame, "Deactivate", "", 0).await?;
        tree.set_focus(window, Some(button));
        expect_event(&mut events, frame, "StateChanged", "active", 1).await?;
        expect_event(&mut events, frame, "Activate", "", 0).await?;
        expect_event(&mut events, control, "StateChanged", "focused", 1).await?;
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "current_thread")]
async fn drop_interrupts_stalled_handshake() -> TestResult {
    if env::var_os(CHILD).is_none() {
        let address = format!("unix:abstract=issho-{}", std::process::id());
        return isolated(
            Command::new(env::current_exe()?)
                .env("AT_SPI_BUS_ADDRESS", &address)
                .env("DBUS_SESSION_BUS_ADDRESS", address),
        );
    }

    let address = env::var("AT_SPI_BUS_ADDRESS")?;
    let name = address.strip_prefix("unix:abstract=").unwrap();
    let listener = UnixListener::bind(format!("\0{name}"))?;
    timeout(Duration::from_secs(2), async {
        for interactive in [false, true] {
            let tree = Tree::new();
            tree.set_native_platform();
            let mut ui = interactive.then(|| install(&tree).0);
            add_window(&tree, 1, "Stalled", true);
            if let Some(ui) = &mut ui {
                ui.process_events();
            }
            let (mut socket, _) = listener.accept().await?;
            // Do not finish authentication. Both ownership models must
            // stop the worker before its normal connection timeout.
            socket.read_exact(&mut [0]).await?;
            let retained = interactive.then(|| tree.clone());
            drop(tree);
            drop(ui);
            socket.read_to_end(&mut Vec::new()).await?;
            if let Some(tree) = retained {
                add_window(&tree, 2, "Closed", true);
                assert!(
                    timeout(Duration::from_millis(100), listener.accept())
                        .await
                        .is_err()
                );
            }
        }
        Ok(())
    })
    .await?
}

type Ui = LinuxEventLoop<WindowHandle<'static>, ()>;

fn install(tree: &Tree) -> (Ui, Arc<Notify>) {
    let wake = Arc::new(Notify::new());
    let sender = wake.clone();
    (Ui::install(tree, move || sender.notify_one()), wake)
}

// Run a non-Send UI alongside a D-Bus client. Only wake-ups from the backend
// drive the UI after initial publication.
async fn drive(
    mut ui: Ui,
    wake: Arc<Notify>,
    client: impl Future<Output = TestResult>,
) -> TestResult {
    ui.process_events();
    timeout(Duration::from_secs(10), async {
        tokio::pin!(client);
        loop {
            tokio::select! {
                result = &mut client => return result,
                _ = wake.notified() => ui.process_events(),
            }
        }
    })
    .await?
}

fn widget(tree: &Tree, parent: AccessKey, role: R, label: &str) -> AccessKey {
    let mut node = AccessNode::new();
    node.set_role(role);
    node.set_label(label);
    tree.insert_node(node, Some(parent))
}

async fn interface<'a>(
    conn: &'a Connection,
    item: &'a CacheItem,
    name: &str,
) -> TestResult<Proxy<'a>> {
    Ok(Proxy::new(
        conn,
        item.object.name_as_str().unwrap(),
        item.object.path(),
        format!("org.a11y.atspi.{name}"),
    )
    .await?)
}

#[tokio::test(flavor = "current_thread")]
async fn operate_controls_on_ui_thread() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    let (mut ui, wake) = install(&tree);
    let root = add_window(&tree, 1, "Settings", true);
    ui.set_window_origin(root, 400, -100);
    tree.get_node_mut(root)
        .unwrap()
        .set_bounding_rect(AccessRect::new(0., 0., 400., 250.));
    let pane = widget(&tree, root, R::Group, "Pane");
    let button = widget(&tree, pane, R::Button, "Reset");
    let check = widget(&tree, pane, R::CheckBox, "Pin");
    let slider = widget(&tree, root, R::Slider, "Brightness");
    tree.get_node_mut(pane)
        .unwrap()
        .set_bounding_rect(AccessRect::new(10., 20., 200., 100.));
    tree.get_node_mut(pane)
        .unwrap()
        .set_scroll_data(ScrollData::ScrollContainer(ScrollContainerData {
            vertical_size: 50.,
            vertical_percentage: Some(25.),
            horizontal_size: 100.,
            horizontal_percentage: None,
        }));
    tree.get_node_mut(button)
        .unwrap()
        .set_bounding_rect(AccessRect::new(20., 45., 60., 20.));
    tree.get_node_mut(check)
        .unwrap()
        .set_bounding_rect(AccessRect::new(60., 45., 60., 20.));
    let range = RangeValue {
        minimum: 0.,
        maximum: 100.,
        value: 10.,
        small_change: 1.,
        large_change: 10.,
        read_only: false,
    };
    tree.set_range_value_with_text(slider, range, Some("Dim".into()));
    let ui_thread = thread::current().id();
    let scrolled = std::rc::Rc::new(std::cell::Cell::new(0));
    let received = scrolled.clone();
    tree.set_on_access_event(move |tree, key, event| {
        assert_eq!(thread::current().id(), ui_thread);
        match event {
            AccessEvent::Focus if key == button => tree.set_focus(root, Some(check)),
            AccessEvent::Focus if key == check => {}
            AccessEvent::Toggle if key == check => tree.set_checked(check, true),
            AccessEvent::Invoke if key == button => tree.set_label(button, "Done"),
            AccessEvent::Scroll(e) if key == pane => {
                assert_eq!(e.horizontal, ScrollAmount::NoChange);
                assert_eq!(
                    e.vertical,
                    [
                        ScrollAmount::SmallIncrement,
                        ScrollAmount::GoToPercentage(50.),
                        ScrollAmount::GoToPercentage(50.),
                        ScrollAmount::GoToPercentage(0.),
                        ScrollAmount::GoToPercentage(100.),
                    ][received.get()]
                );
                received.set(received.get() + 1);
            }
            AccessEvent::SetRangeValue(value) if key == slider => {
                assert_eq!(value, 33.);
                tree.set_range_value_with_text(
                    slider,
                    RangeValue {
                        value,
                        read_only: true,
                        ..range
                    },
                    Some("Locked".into()),
                );
                // Adding an interface from Properties.Set must not deadlock zbus.
                widget(tree, root, R::Label, "Updated");
            }
            _ => panic!("unexpected access event"),
        }
        Ok(())
    });
    drive(ui, wake, async {
        let app = embed(&conn, calls, 42).await?;
        let cache = wait_for_cache(&conn, &app, 6).await?;
        let frame = interface(&conn, &cache[1], "Component").await?;
        let scroll = interface(&conn, &cache[2], "Action").await?;
        let component = interface(&conn, &cache[3], "Component").await?;
        let action = interface(&conn, &cache[3], "Action").await?;
        let toggle = interface(&conn, &cache[4], "Action").await?;
        let value = interface(&conn, &cache[5], "Value").await?;
        for (kind, x, y) in [(0u32, 420, -55), (1, 20, 45), (2, 10, 25)] {
            let bounds: (i32, i32, i32, i32) = component.call("GetExtents", &(kind,)).await?;
            assert_eq!(bounds, (x, y, 60, 20));
            assert!(
                component
                    .call::<_, _, bool>("Contains", &(x, y, kind))
                    .await?
            );
            assert!(
                !component
                    .call::<_, _, bool>("Contains", &(x + 60, y, kind))
                    .await?
            );
        }
        let hit = frame
            .call_method("GetAccessibleAtPoint", &(465, -50, 0u32))
            .await?;
        assert_eq!(reference(&hit)?, cache[4].object);
        assert!(component.call::<_, _, bool>("GrabFocus", &()).await?);
        assert_eq!(tree.get_focus(root), Some(check));
        assert_eq!(action.get_property::<i32>("NActions").await?, 1);
        assert!(!action.call::<_, _, bool>("DoAction", &(-1,)).await?);
        assert!(action.call::<_, _, bool>("DoAction", &(0,)).await?);
        assert_eq!(tree.get_node(button).unwrap().label(), "Done");
        assert!(toggle.call::<_, _, bool>("DoAction", &(0,)).await?);
        assert!(tree.get_node(check).unwrap().checked());
        // The worker has not yet seen this direct edit. The UI must reject it.
        tree.get_node_mut(check).unwrap().set_enabled(false);
        assert!(!toggle.call::<_, _, bool>("DoAction", &(0,)).await?);
        assert!(scroll.call::<_, _, bool>("DoAction", &(1,)).await?);
        assert!(
            component
                .call::<_, _, bool>("ScrollToPoint", &(1u32, 20, 20))
                .await?
        );
        for edge in [
            atspi_common::ScrollType::TopEdge,
            atspi_common::ScrollType::BottomEdge,
        ] {
            assert!(component.call::<_, _, bool>("ScrollTo", &(edge,)).await?);
        }
        // Recalculate the percentage from the latest position, even though
        // the client has not yet observed this direct layout change.
        tree.get_node_mut(button)
            .unwrap()
            .set_bounding_rect(AccessRect::new(20., 145., 60., 20.));
        assert!(
            component
                .call::<_, _, bool>("ScrollToPoint", &(1u32, 20, 20))
                .await?
        );
        assert_eq!(scrolled.get(), 5);
        let offscreen = wait_for_cache(&conn, &app, 6).await?;
        assert!(offscreen[3].states.contains(State::Visible));
        assert!(!offscreen[3].states.contains(State::Showing));
        assert_eq!(value.get_property::<f64>("MinimumIncrement").await?, 1.);
        assert_eq!(value.get_property::<String>("Text").await?, "Dim");
        for invalid in [f64::NAN, f64::INFINITY, -1., 101.] {
            assert!(value.set_property("CurrentValue", invalid).await.is_err());
        }
        value.set_property("CurrentValue", 33.).await?;
        let next = wait_for_cache(&conn, &app, 7).await?;
        assert!(next[5].states.contains(State::ReadOnly));
        assert_eq!(next[6].short_name, "Updated");
        assert!(value.set_property("CurrentValue", 40.).await.is_err());
        assert_eq!(
            tree.get_node(slider).unwrap().range_value().unwrap().value,
            33.
        );
        tree.remove_node(button);
        assert!(
            !component
                .call::<_, _, bool>("ScrollToPoint", &(1u32, 20, 20))
                .await?
        );
        assert_eq!(scrolled.get(), 5);
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "current_thread")]
async fn focus_across_windows_and_remove_action_target() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    let (ui, wake) = install(&tree);
    let first = add_window(&tree, 1, "First", true);
    let button = widget(&tree, first, R::Button, "Dismiss");
    let second = add_window(&tree, 2, "Second", true);
    tree.set_focus(first, Some(button));
    tree.set_focus(second, Some(second));
    let focused = std::rc::Rc::new(std::cell::Cell::new(None));
    let received = focused.clone();
    tree.set_on_access_event(move |tree, key, event| {
        match event {
            AccessEvent::Focus => received.set(Some(key)),
            AccessEvent::Invoke if key == button => tree.remove_node(button),
            _ => panic!("unexpected event"),
        }
        Ok(())
    });
    drive(ui, wake, async {
        let app = embed(&conn, calls, 42).await?;
        let cache = wait_for_cache(&conn, &app, 4).await?;
        assert!(cache[3].states.contains(State::Active | State::Focused));
        let component = interface(&conn, &cache[2], "Component").await?;
        assert!(component.call::<_, _, bool>("GrabFocus", &()).await?);
        let active = wait_for_cache(&conn, &app, 4).await?;
        assert!(active[1].states.contains(State::Active));
        assert!(active[2].states.contains(State::Focused));
        assert!(!active[3].states.contains(State::Active));
        assert_eq!(focused.get(), Some(button));
        let frame = interface(&conn, &cache[3], "Component").await?;
        assert!(frame.call::<_, _, bool>("GrabFocus", &()).await?);
        assert_eq!(focused.get(), Some(second));

        // The callback removes its own object while DoAction is pending.
        let action = interface(&conn, &cache[2], "Action").await?;
        assert!(action.call::<_, _, bool>("DoAction", &(0,)).await?);
        let after = wait_for_cache(&conn, &app, 3).await?;
        assert_eq!(after[1].children, 0);
        assert_eq!(after[2].object, cache[3].object);
        assert!(action.call::<_, _, bool>("DoAction", &(0,)).await.is_err());
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "current_thread")]
async fn grab_focus_waits_for_native_activation() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    let (mut ui, wake) = install(&tree);
    let first = add_window(&tree, 1, "Active", true);
    let second = add_window(&tree, 2, "Background", true);
    let button = widget(&tree, second, R::Button, "Apply");
    tree.set_focus(first, Some(first));

    let requested = Arc::new(Notify::new());
    let notify = requested.clone();
    let allow_activation = std::cell::Cell::new(false);
    ui.set_window_activation_handler(move |_| {
        if !allow_activation.replace(true) {
            return false;
        }
        notify.notify_one();
        true
    });
    tree.set_on_access_event(move |tree, key, event| {
        assert!(matches!(event, AccessEvent::Focus));
        assert_eq!(key, button);
        assert_eq!(tree.get_focus(second), Some(second));
        Ok(())
    });
    drive(ui, wake.clone(), async {
        let app = embed(&conn, calls, 42).await?;
        let cache = wait_for_cache(&conn, &app, 4).await?;
        let component = interface(&conn, &cache[3], "Component").await?;
        assert!(!component.call::<_, _, bool>("GrabFocus", &()).await?);
        let activation = async {
            requested.notified().await;
            assert_eq!(tree.get_focus(first), Some(first));
            assert_eq!(tree.get_focus(second), None);
            tree.set_focus(first, None);
            tree.set_focus(second, Some(second));
            wake.notify_one();
        };
        let (reply, ()) = tokio::join!(component.call::<_, _, bool>("GrabFocus", &()), activation);
        assert!(reply?);
        assert_eq!(tree.get_focus(second), Some(button));
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "current_thread")]
async fn newer_focus_supersedes_pending_activation() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    let (mut ui, wake) = install(&tree);
    let root = add_window(&tree, 1, "Background", true);
    let _old = widget(&tree, root, R::Button, "Cancel");
    let new = widget(&tree, root, R::Button, "Apply");
    let requested = Arc::new(Notify::new());
    let notify = requested.clone();
    let host = tree.clone();
    let first = std::cell::Cell::new(true);
    ui.set_window_activation_handler(move |_| {
        if first.replace(false) {
            notify.notify_one();
        } else {
            // A synchronous activation must not require another native event.
            host.set_focus(root, Some(root));
        }
        true
    });
    tree.set_on_access_event(move |_, key, event| {
        assert!(matches!(event, AccessEvent::Focus));
        assert_eq!(key, new, "superseded focus reached the widget");
        Ok(())
    });
    drive(ui, wake, async {
        let app = embed(&conn, calls, 42).await?;
        let cache = wait_for_cache(&conn, &app, 4).await?;
        let old_target = interface(&conn, &cache[2], "Component").await?;
        let new_target = interface(&conn, &cache[3], "Component").await?;
        let replace = async {
            requested.notified().await;
            // The newer request wakes the UI just as activation is granted.
            tree.set_focus(root, Some(root));
            new_target.call::<_, _, bool>("GrabFocus", &()).await
        };
        let (old, current) = tokio::join!(old_target.call::<_, _, bool>("GrabFocus", &()), replace);
        assert!(!old?);
        assert!(current?);
        assert_eq!(tree.get_focus(root), Some(new));
        tree.set_focus(root, None);
        assert!(new_target.call::<_, _, bool>("GrabFocus", &()).await?);
        assert_eq!(tree.get_focus(root), Some(new));
        Ok(())
    })
    .await
}

fn selection_group(tree: &Tree, key: AccessKey, multi: bool, required: bool) {
    tree.get_node_mut(key)
        .unwrap()
        .set_selection_data(Some(SelectionData::SelectionGroup(SelectionGroup {
            multiple_selectable: multi,
            is_mandatory: required,
        })));
}

fn selected(tree: &Tree, key: AccessKey, is_selected: bool) {
    tree.get_node_mut(key)
        .unwrap()
        .set_selection_data(Some(SelectionData::SelectionGroupItem(
            SelectionGroupItem { is_selected },
        )));
}

#[tokio::test(flavor = "current_thread")]
async fn navigate_selections_and_calendar() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    let (ui, wake) = install(&tree);
    let root = add_window(&tree, 1, "Calendar", true);
    let group = widget(&tree, root, R::ListBox, "Colors");
    selection_group(&tree, group, true, false);
    let red = widget(&tree, group, R::Option, "Red");
    widget(&tree, group, R::Separator, "");
    let blue = widget(&tree, group, R::Option, "Blue");
    selected(&tree, red, false);
    selected(&tree, blue, true);
    let cal = widget(&tree, group, R::Calendar, "Dates");
    selection_group(&tree, cal, false, true);
    let header = widget(&tree, cal, R::Row, "Weekdays");
    widget(&tree, header, R::ColumnHeader, "Sun");
    widget(&tree, header, R::ColumnHeader, "Mon");
    let row = widget(&tree, cal, R::Row, "First");
    let first = widget(&tree, row, R::GridCell, "First day");
    let second = widget(&tree, row, R::GridCell, "Second day");
    let row = widget(&tree, cal, R::Row, "Last");
    let last = widget(&tree, row, R::GridCell, "Last day");
    selected(&tree, first, true);
    selected(&tree, second, false);
    selected(&tree, last, false);
    tree.set_on_access_event(move |tree, key, event| {
        match event {
            AccessEvent::AddToSelection | AccessEvent::UnSelect if [red, blue].contains(&key) => {
                selected(tree, key, matches!(event, AccessEvent::AddToSelection));
            }
            AccessEvent::Select if key == first => {
                selected(tree, first, true);
                selected(tree, second, false);
            }
            AccessEvent::Invoke if key == second => {
                selected(tree, first, false);
                selected(tree, second, true);
            }
            _ => panic!("unexpected selection event"),
        }
        Ok(())
    });
    drive(ui, wake, async {
        let app = embed(&conn, calls, 42).await?;
        let items = wait_for_cache(&conn, &app, 15).await?;
        let list = interface(&conn, &items[2], "Selection").await?;
        let dates = interface(&conn, &items[6], "Selection").await?;
        let table = interface(&conn, &items[6], "Table").await?;
        let cell = interface(&conn, &items[12], "TableCell").await?;
        assert_eq!(list.get_property::<i32>("NSelectedChildren").await?, 1);
        assert_eq!(
            reference(&list.call_method("GetSelectedChild", &(0,)).await?)?,
            items[5].object
        );
        assert!(list.call::<_, _, bool>("IsChildSelected", &(2,)).await?);
        for index in [-1, 1, 3, 4] {
            assert!(!list.call::<_, _, bool>("SelectChild", &(index,)).await?);
        }
        // The worker still sees Blue as selected. Resolve this on the UI.
        selected(&tree, blue, false);
        assert!(list.call::<_, _, bool>("SelectChild", &(2,)).await?);
        assert!(list.call::<_, _, bool>("IsChildSelected", &(2,)).await?);
        assert!(list.call::<_, _, bool>("SelectAll", &()).await?);
        assert!(
            list.call::<_, _, bool>("DeselectSelectedChild", &(1,))
                .await?
        );
        assert!(list.call::<_, _, bool>("IsChildSelected", &(0,)).await?);
        assert!(!list.call::<_, _, bool>("IsChildSelected", &(2,)).await?);
        assert!(list.call::<_, _, bool>("ClearSelection", &()).await?);
        assert!(reference(&list.call_method("GetSelectedChild", &(0,)).await?)?.is_null());
        tree.get_node_mut(group).unwrap().set_enabled(false);
        assert!(!list.call::<_, _, bool>("SelectChild", &(0,)).await?);
        tree.get_node_mut(group).unwrap().set_enabled(true);

        assert!(!dates.call::<_, _, bool>("ClearSelection", &()).await?);
        assert!(
            !dates
                .call::<_, _, bool>("DeselectSelectedChild", &(0,))
                .await?
        );
        assert_eq!(table.get_property::<i32>("NRows").await?, 2);
        assert_eq!(table.get_property::<i32>("NColumns").await?, 2);
        assert_eq!(
            table
                .call::<_, _, String>("GetColumnDescription", &(1,))
                .await?,
            "Mon"
        );
        assert_eq!(
            reference(&table.call_method("GetAccessibleAt", &(0, 1)).await?)?,
            items[12].object
        );
        assert_eq!(table.call::<_, _, i32>("GetIndexAt", &(1, 0)).await?, 2);
        assert_eq!(table.call::<_, _, i32>("GetIndexAt", &(1, 1)).await?, -1);
        assert!(reference(&table.call_method("GetAccessibleAt", &(-1, 0)).await?)?.is_null());
        assert_eq!(
            cell.get_property::<ObjectRefOwned>("Table").await?,
            items[6].object
        );
        assert_eq!(cell.get_property::<(i32, i32)>("Position").await?, (0, 1));
        assert_eq!(
            cell.call::<_, _, (i32, i32, i32, i32)>("GetRowColumnSpan", &())
                .await?,
            (0, 1, 1, 1)
        );
        assert_eq!(
            cell.call::<_, _, Vec<ObjectRefOwned>>("GetColumnHeaderCells", &())
                .await?,
            [items[9].object.clone()]
        );
        let action = interface(&conn, &items[12], "Action").await?;
        assert!(action.call::<_, _, bool>("DoAction", &(0,)).await?);
        assert!(table.call::<_, _, bool>("IsSelected", &(0, 1)).await?);
        assert_eq!(
            reference(&dates.call_method("GetSelectedChild", &(0,)).await?)?,
            items[12].object
        );
        assert!(dates.call::<_, _, bool>("IsChildSelected", &(1,)).await?);
        assert!(!dates.call::<_, _, bool>("SelectChild", &(3,)).await?);
        assert!(dates.call::<_, _, bool>("SelectChild", &(0,)).await?);
        assert!(table.call::<_, _, bool>("IsSelected", &(0, 0)).await?);
        assert!(!dates.call::<_, _, bool>("DeselectChild", &(0,)).await?);
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "current_thread")]
async fn read_text_and_select_unicode() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    let (mut ui, wake) = install(&tree);
    let root = add_window(&tree, 1, "Document", true);
    let label = widget(&tree, root, R::Status, "Greeting");
    tree.set_text_content(label, "A🦀 café\n二");
    tree.get_node_mut(label)
        .unwrap()
        .set_text_supported_text_selection(SupportedTextSelection::Single);
    let field = widget(&tree, root, R::TextArea, "Search");
    tree.get_node_mut(field)
        .unwrap()
        .set_bounding_rect(AccessRect::new(10., 20., 60., 60.));
    ui.set_window_origin(root, 100, -100);
    tree.set_value(field, "a😀二");
    tree.get_node_mut(field)
        .unwrap()
        .set_scroll_data(ScrollData::ScrollContainer(ScrollContainerData {
            vertical_size: 50.,
            horizontal_size: 100.,
            horizontal_percentage: None,
            vertical_percentage: Some(0.),
        }));
    tree.get_node_mut(field).unwrap().set_context(());
    // The field has a host-reported backwards selection in UTF-8 bytes.
    ui.set_text_layout_reader(|_| {
        let cluster = |bytes, line, x, width| issho::platforms::LinuxTextCluster {
            bytes,
            line,
            bounds: AccessRect::new(x, line as f64 * 15., width, 15.),
        };
        Some(issho::platforms::LinuxTextLayout {
            selection: (5, 1),
            origin: (12., 22.),
            viewport: None,
            end_caret: Some(AccessRect::new(0., 30., 1., 15.)),
            clusters: Arc::from([
                cluster(0..1, 0, 0., 10.),
                cluster(1..5, 0, 10., 15.),
                cluster(5..8, 1, 0., 10.),
            ]),
        })
    });
    let selected = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let results = selected.clone();
    tree.set_on_access_event(move |_, key, event| {
        if let AccessEvent::Scroll(scroll) = event {
            assert_eq!(key, field);
            let ScrollAmount::GoToPercentage(percent) = scroll.vertical else {
                panic!("expected scroll percentage")
            };
            assert!((percent - 100. * 17. / 60.).abs() < 1e-6);
            return Ok(());
        }
        assert_eq!(key, label);
        let AccessEvent::TextSelection(range) = event else {
            panic!("expected selection")
        };
        results.borrow_mut().push(range);
        Ok(())
    });
    drive(ui, wake, async {
        let app = embed(&conn, calls, 42).await?;
        let items = wait_for_cache(&conn, &app, 4).await?;
        let text = interface(&conn, &items[2], "Text").await?;
        let input = interface(&conn, &items[3], "Text").await?;
        assert_eq!(text.get_property::<i32>("CharacterCount").await?, 9);
        assert_eq!(
            text.call::<_, _, String>("GetText", &(1, -1)).await?,
            "🦀 café\n二"
        );
        assert_eq!(
            text.call::<_, _, i32>("GetCharacterAtOffset", &(1,))
                .await?,
            '🦀' as i32
        );
        let line: (String, i32, i32) = text.call("GetStringAtOffset", &(4, 3u32)).await?;
        assert_eq!(line, ("A🦀 café\n".into(), 0, 8));
        assert_eq!(items[3].role, Role::Entry);
        assert!(items[3].states.contains(State::MultiLine));
        assert_eq!(input.get_property::<i32>("CaretOffset").await?, 1);
        // The line is already visible. Scrolling the whole editor would
        // displace the exact text range that the client is asking to see.
        assert!(
            input
                .call::<_, _, bool>(
                    "ScrollSubstringTo",
                    &(2, 2, atspi_common::ScrollType::Anywhere)
                )
                .await?
        );
        for (granularity, expected, end) in [(3u32, "a😀", 2), (4u32, "a😀二", 3)] {
            let run: (String, i32, i32) =
                input.call("GetStringAtOffset", &(1, granularity)).await?;
            assert_eq!(run, (expected.into(), 0, end));
        }
        let rect: (i32, i32, i32, i32) = input.call("GetCharacterExtents", &(1, 0u32)).await?;
        assert_eq!(rect, (122, -78, 15, 15));
        assert_eq!(
            input
                .call::<_, _, i32>("GetOffsetAtPoint", &(123, -70, 0u32))
                .await?,
            1
        );
        assert_eq!(
            input
                .call::<_, _, i32>("GetOffsetAtPoint", &(13, 40, 1u32))
                .await?,
            2
        );
        let rect: (i32, i32, i32, i32) = input.call("GetRangeExtents", &(0, 3, 1u32)).await?;
        assert_eq!(rect, (12, 22, 25, 30));
        let caret: (i32, i32, i32, i32) = input.call("GetCharacterExtents", &(3, 1u32)).await?;
        assert_eq!(caret, (12, 52, 1, 15));
        assert!(
            input
                .call::<_, _, bool>(
                    "ScrollSubstringTo",
                    &(2, 2, atspi_common::ScrollType::TopEdge)
                )
                .await?
        );
        assert!(
            input
                .call::<_, _, bool>("ScrollSubstringToPoint", &(2, 2, 1u32, 12, 20))
                .await?
        );
        let bounded: Vec<(i32, i32, String, zbus::zvariant::OwnedValue)> = input
            .call("GetBoundedRanges", &(22, 22, 15, 15, 1u32, 3u32, 3u32))
            .await?;
        assert_eq!(bounded.len(), 1);
        assert_eq!(
            (bounded[0].0, bounded[0].1, bounded[0].2.as_str()),
            (1, 2, "😀")
        );
        assert_eq!(
            input
                .call::<_, _, (i32, i32)>("GetSelection", &(0,))
                .await?,
            (1, 2)
        );
        assert!(!input.call::<_, _, bool>("SetCaretOffset", &(0,)).await?);
        assert!(!text.call::<_, _, bool>("SetSelection", &(0, 1, 10)).await?);
        assert!(text.call::<_, _, bool>("AddSelection", &(1, 3)).await?);
        assert_eq!(text.call::<_, _, i32>("GetNSelections", &()).await?, 1);
        assert_eq!(
            text.call::<_, _, (i32, i32)>("GetSelection", &(0,)).await?,
            (1, 3)
        );
        assert!(text.call::<_, _, bool>("RemoveSelection", &(0,)).await?);
        assert_eq!(text.call::<_, _, i32>("GetNSelections", &()).await?, 0);
        assert!(text.call::<_, _, bool>("SetCaretOffset", &(9,)).await?);
        assert_eq!(*selected.borrow(), [1..4, 4..4, 10..10]);
        let mut events = MessageStream::for_match_rule(
            "type='signal',interface='org.a11y.atspi.Event.Object',member='Announcement'",
            &conn,
            None,
        )
        .await?;
        // A pending selection must not be applied to different text of the same length.
        tree.set_text_content(label, "something");
        assert!(!text.call::<_, _, bool>("SetCaretOffset", &(2,)).await?);
        // The accessible name remains "Greeting". Its message is still live.
        let announcement =
            expect_event(&mut events, &items[2].object, "Announcement", "", 1).await?;
        assert_eq!(String::try_from(announcement.any_data)?, "something");
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "current_thread")]
async fn scroll_substring_through_nested_viewports() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return run_on_private_bus();
    }
    let _bus = start_bus().await?;
    let (conn, calls) = registry().await?;
    let tree = Tree::new();
    let (mut ui, wake) = install(&tree);
    let root = add_window(&tree, 1, "Document", true);
    let outer = widget(&tree, root, R::Group, "Panel");
    let field = widget(&tree, outer, R::TextArea, "Editor");
    for (key, y, height) in [(outer, 0., 100.), (field, 150., 40.)] {
        let mut node = tree.get_node_mut(key).unwrap();
        node.set_bounding_rect(AccessRect::new(10., y, 100., height));
        node.set_scroll_data(ScrollData::ScrollContainer(ScrollContainerData {
            vertical_percentage: Some(0.),
            vertical_size: 50.,
            horizontal_percentage: (key == field).then_some(0.),
            horizontal_size: 100. / 3.,
        }));
    }
    tree.set_value(field, "ab");
    tree.get_node_mut(field).unwrap().set_context(());
    ui.set_text_layout_reader(|_| {
        Some(issho::platforms::LinuxTextLayout {
            origin: (14., 150.),
            viewport: Some(AccessRect::new(14., 150., 92., 40.)),
            clusters: Arc::from([
                issho::platforms::LinuxTextCluster {
                    bytes: 0..1,
                    line: 0,
                    bounds: AccessRect::new(-4., 0., 8., 10.),
                },
                issho::platforms::LinuxTextCluster {
                    bytes: 1..2,
                    line: 1,
                    bounds: AccessRect::new(108., 50., 10., 10.),
                },
            ]),
            ..Default::default()
        })
    });
    let received = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let events = received.clone();
    tree.set_on_access_event(move |_, key, event| {
        let AccessEvent::Scroll(scroll) = event else {
            panic!("expected scroll")
        };
        events.borrow_mut().push((key, scroll));
        Ok(())
    });
    drive(ui, wake, async {
        let app = embed(&conn, calls, 42).await?;
        let items = wait_for_cache(&conn, &app, 4).await?;
        let text = interface(&conn, &items[3], "Text").await?;
        // Padding belongs to the component but cannot contain a glyph.
        assert_eq!(
            text.call::<_, _, i32>("GetOffsetAtPoint", &(11, 151, 1u32))
                .await?,
            -1
        );
        assert!(
            text.call::<_, _, bool>(
                "ScrollSubstringTo",
                &(1, 2, atspi_common::ScrollType::Anywhere)
            )
            .await?
        );
        let events = received.borrow();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, field);
        // Move the last glyph 26px left and 20px up to the inner clip.
        let ScrollAmount::GoToPercentage(percent) = events[0].1.horizontal else {
            panic!()
        };
        assert!((percent - 13.).abs() < 1e-6);
        assert_eq!(events[0].1.vertical, ScrollAmount::GoToPercentage(50.));
        // After that movement its bottom is at y=190 in a 100px panel.
        assert_eq!(events[1].0, outer);
        assert_eq!(events[1].1.vertical, ScrollAmount::GoToPercentage(90.));
        Ok(())
    })
    .await
}
