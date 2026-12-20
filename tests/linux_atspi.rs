#![cfg(target_os = "linux")]

use std::{env, io, process::Command, thread, time::Duration};

use atspi_common::{CacheItem, ObjectRef, ObjectRefOwned, Role, State, StateSet};
use issho::{AccessKey, AccessNode, AccessTree};
use raw_window_handle::{WindowHandle, XlibWindowHandle};
use tokio::{
    io::AsyncReadExt,
    net::UnixListener,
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

async fn check_windows(
    conn: &Connection,
    app: &ObjectRefOwned,
    expected: &[(&str, bool)],
) -> TestResult<Vec<ObjectRefOwned>> {
    let name = app.name_as_str().unwrap();
    let cache = Proxy::new(conn, name, "/org/a11y/atspi/cache", "org.a11y.atspi.Cache").await?;
    // Wait for the worker's complete post-Embed snapshot, or a later removal.
    let items = loop {
        let items: Vec<CacheItem> = cache.call("GetItems", &()).await?;
        if items.len() == expected.len() + 1 && !items[0].parent.is_null() {
            break items;
        }
        sleep(Duration::from_millis(10)).await;
    };
    let desktop = conn.unique_name().unwrap().as_str();
    assert_eq!(items[0].parent.name_as_str(), Some(desktop));
    assert_eq!(&items[0].object, app);
    assert_eq!(items[0].role, Role::Application);
    assert_eq!(items[0].index, 0);
    assert_eq!(items[0].children as usize, expected.len());
    let root = Proxy::new(conn, name, ROOT, ACCESSIBLE).await?;
    let children: Vec<ObjectRefOwned> = root.call("GetChildren", &()).await?;
    assert_eq!(children.len(), expected.len());
    for (i, &(label, enabled)) in expected.iter().enumerate() {
        let item = &items[i + 1];
        assert_eq!(item.object, children[i]);
        assert_eq!(item.index, i as i32);
        assert_eq!(item.role, Role::Frame);
        assert_eq!(item.short_name, label);
        assert_eq!(&item.app, app);
        assert_eq!(&item.parent, app);
        let child = root.call_method("GetChildAtIndex", &(i as i32,)).await?;
        assert_eq!(reference(&child)?, item.object);
        let frame = Proxy::new(conn, name, item.object.path(), ACCESSIBLE).await?;
        assert_eq!(frame.get_property::<String>("Name").await?, label);
        assert_eq!(&frame.get_property::<ObjectRefOwned>("Parent").await?, app);
        assert_eq!(
            frame.call::<_, _, i32>("GetIndexInParent", &()).await?,
            i as i32
        );
        let application = frame.call_method("GetApplication", &()).await?;
        assert_eq!(&reference(&application)?, app);
        let states: StateSet = frame.call("GetState", &()).await?;
        assert_eq!(states, item.states);
        assert_eq!(states.contains(State::Enabled), enabled);
        assert!(states.contains(State::Showing | State::Visible));
    }
    Ok(children)
}

#[test]
fn registry_tracks_windows() -> TestResult {
    if env::var_os(CHILD).is_none() {
        return isolated(
            Command::new("dbus-run-session")
                .env_remove("AT_SPI_BUS_ADDRESS")
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .arg("--")
                .arg(env::current_exe()?),
        );
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let bus = Builder::session()?
        .serve_at("/org/a11y/bus", Bus)?
        .name("org.a11y.Bus")?;
    let _bus = runtime.block_on(bus.build())?;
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
    let tree = Tree::new();
    tree.set_native_platform();
    add_window(&tree, 1, "Stalled", true);
    timeout(Duration::from_secs(2), async {
        let (mut socket, _) = listener.accept().await?;
        // Wait for the authentication request but never reply. Tree drop
        // must close the peer before the normal connection timeout.
        socket.read_exact(&mut [0]).await?;
        drop(tree);
        socket.read_to_end(&mut Vec::new()).await?;
        Ok(())
    })
    .await?
}
