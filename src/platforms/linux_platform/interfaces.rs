//! AT-SPI interfaces for the application, its accessible tree and the discovery cache.

use alloc::{
    boxed::Box,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use std::{
    collections::{HashMap, HashSet},
    env,
};

use super::{
    Dispatcher, Snapshot, events,
    object::{Object, Published},
};
use atspi_common::{CacheItem, InterfaceSet, ObjectRefOwned, RelationType, Role, StateSet};
use slotmap::Key;
use tokio::sync::watch;
use zbus::{ObjectServer, object_server::SignalEmitter};

#[derive(Default)]
pub(super) struct Cache {
    tree: watch::Sender<Arc<Published>>,
    dispatcher: Option<Dispatcher>,
}

impl Cache {
    pub(super) const PATH: &str = "/org/a11y/atspi/cache";

    pub(super) fn new(dispatcher: Option<Dispatcher>) -> Self {
        Self {
            dispatcher,
            ..Default::default()
        }
    }

    pub(super) async fn publish(
        server: &ObjectServer,
        objects: Vec<(ObjectRefOwned, Accessible)>,
        snapshot: Arc<Snapshot>,
    ) -> zbus::Result<()> {
        let cache = server.interface::<_, Cache>(Self::PATH).await?;
        let (tree, dispatcher) = {
            let cache = cache.get().await;
            (cache.tree.clone(), cache.dispatcher.clone())
        };
        let prior_tree = tree.borrow().clone();
        let previous = &prior_tree.items;
        let old: HashMap<_, _> = previous.iter().map(|item| (&item.object, item)).collect();
        let items: Arc<[_]> = objects
            .iter()
            .map(|(object, node)| node.cache_item(object.clone()))
            .collect();
        let current: HashMap<_, _> = items.iter().map(|item| (&item.object, item)).collect();

        // Install descendants before their parents expose them. Compare paths
        // across the whole tree so moving a widget preserves its identity.
        let mut changed = Vec::new();
        for (slot, ((object, mut node), item)) in
            objects.into_iter().zip(items.iter()).enumerate().rev()
        {
            let prior = old.get(&object).copied();
            if slot != 0 {
                let provider = Object {
                    key: snapshot.nodes[slot - 1].key,
                    tree: tree.subscribe(),
                    dispatcher: dispatcher.clone(),
                };
                let was = prior.map_or(InterfaceSet::empty(), |old| old.ifaces);
                if was != item.ifaces {
                    provider.install(server, &object, item.ifaces, was).await?;
                    if let Some(old) = prior {
                        Object::remove(server, old, item.ifaces).await?;
                    }
                }
                node.provider = Some(provider);
            }
            if let Some(prior) = prior {
                // A reorder can change the child list without changing its length.
                if prior != item || item.children != 0 {
                    changed.push((object, node));
                }
            } else {
                server.at(object.path(), node).await?;
            }
        }
        for (object, node) in changed {
            let interface = server.interface::<_, Accessible>(object.path()).await?;
            *interface.get_mut().await = node;
        }
        let removed: Vec<_> = previous
            .iter()
            .rev()
            .filter(|item| !current.contains_key(&item.object))
            .collect();
        // Clients can query GetItems as soon as they see the first signal.
        let mut label_for = HashMap::new();
        for node in &snapshot.nodes {
            for &label in &node.labels {
                label_for
                    .entry(label)
                    .or_insert_with(Vec::new)
                    .push(node.key);
            }
        }
        let published = Arc::new(Published {
            snapshot,
            label_for,
            items: items.clone(),
        });
        tree.send_replace(published.clone());
        let connection = cache.signal_emitter().connection();
        // Send losses while the old objects are still available.
        events::notify_focus(connection, previous, &items, false).await?;
        let embedded = previous.first().is_some_and(|app| !app.parent.is_null());
        let mut compacted = HashSet::new();
        if embedded {
            // Remove from the end so each index is still valid for the listener.
            for item in previous.iter().skip(1).rev() {
                if current.contains_key(&item.parent)
                    && current
                        .get(&item.object)
                        .is_none_or(|new| new.parent != item.parent || new.index != item.index)
                {
                    let emitter = SignalEmitter::new(connection, item.parent.path())?;
                    events::child(&emitter, item, false).await?;
                    compacted.insert(&item.parent);
                }
            }
        }
        for item in removed {
            Object::remove(server, item, InterfaceSet::empty()).await?;
            server.remove::<Accessible, _>(item.object.path()).await?;
            cache.remove_accessible(&item.object).await?;
        }
        for item in items.iter() {
            // libatspi compacts sibling slots on removal. Repopulate even
            // unchanged slots when another child moves or is replaced.
            let prior = old.get(&item.object).copied();
            if prior != Some(item) || compacted.contains(&item.parent) {
                cache.add_accessible(item).await?;
            }
        }
        if embedded {
            for item in items.iter().skip(1) {
                if old.contains_key(&item.parent)
                    && old.get(&item.object).is_none_or(|prior| {
                        prior.parent != item.parent || prior.index != item.index
                    })
                {
                    let emitter = SignalEmitter::new(connection, item.parent.path())?;
                    events::child(&emitter, item, true).await?;
                }
            }
            events::attributes(connection, &prior_tree, &published).await?;
        }
        // Orca checks the frame and control states when it handles focus.
        events::notify_focus(connection, &items, previous, true).await?;
        for item in items.iter() {
            if let Some(&prior) = old.get(&item.object)
                && prior != item
            {
                Accessible::notify_changes(server, prior, item).await?;
            }
        }
        events::changes(connection, &prior_tree, &published).await
    }
}

#[zbus::interface(name = "org.a11y.atspi.Cache")]
impl Cache {
    fn get_items(&self) -> Vec<CacheItem> {
        self.tree.borrow().items.to_vec()
    }

    #[zbus(signal)]
    async fn add_accessible(emitter: &SignalEmitter<'_>, item: &CacheItem) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn remove_accessible(
        emitter: &SignalEmitter<'_>,
        object: &ObjectRefOwned,
    ) -> zbus::Result<()>;
}

pub(super) struct Application {
    pub(super) toolkit: String,
    pub(super) id: i32,
}

#[zbus::interface(name = "org.a11y.atspi.Application")]
impl Application {
    #[zbus(property)]
    fn toolkit_name(&self) -> &str {
        if self.toolkit.is_empty() {
            "Issho"
        } else {
            &self.toolkit
        }
    }

    #[zbus(property)]
    fn version(&self) -> &str {
        // AccessTree provides the host toolkit name but no version.
        if self.toolkit.is_empty() {
            env!("CARGO_PKG_VERSION")
        } else {
            ""
        }
    }

    #[zbus(property)]
    fn atspi_version(&self) -> &str {
        "2.1"
    }

    #[zbus(property)]
    fn id(&self) -> i32 {
        self.id
    }

    #[zbus(property)]
    fn set_id(&mut self, id: i32) {
        self.id = id;
    }

    fn get_locale(&self, _lctype: u32) -> String {
        ui_locale()
    }
}

fn ui_locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| env::var(key).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "C".into())
}

#[derive(Clone)]
pub(super) struct Accessible {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) states: StateSet,
    pub(super) role: Role,
    pub(super) interfaces: InterfaceSet,
    pub(super) provider: Option<Object>,
    pub(super) app: ObjectRefOwned,
    pub(super) parent: ObjectRefOwned,
    pub(super) index: i32,
    pub(super) children: Vec<ObjectRefOwned>,
}

impl Accessible {
    // Notify retained proxies only after the whole tree is queryable.
    async fn notify_changes(
        server: &ObjectServer,
        old: &CacheItem,
        new: &CacheItem,
    ) -> zbus::Result<()> {
        let interface = server.interface::<_, Self>(new.object.path()).await?;
        let node = interface.get().await;
        let emitter = interface.signal_emitter();
        if old.parent != new.parent {
            node.parent_changed(emitter).await?;
        }
        if old.children != new.children {
            node.child_count_changed(emitter).await?;
        }
        if old.short_name != new.short_name {
            node.name_changed(emitter).await?;
        }
        if old.name != new.name {
            node.description_changed(emitter).await?;
        }
        Ok(())
    }

    fn cache_item(&self, object: ObjectRefOwned) -> CacheItem {
        CacheItem {
            object,
            app: self.app.clone(),
            parent: self.parent(),
            index: self.get_index_in_parent(),
            children: self.child_count(),
            ifaces: self.get_interfaces(),
            short_name: self.name.clone(),
            role: self.role,
            // The second string in CacheItem is the accessible description.
            name: self.description.clone(),
            states: self.get_state(),
        }
    }
}

#[zbus::interface(name = "org.a11y.atspi.Accessible")]
impl Accessible {
    #[zbus(property)]
    fn name(&self) -> &str {
        &self.name
    }

    #[zbus(property)]
    fn description(&self) -> &str {
        &self.description
    }

    #[zbus(property)]
    fn parent(&self) -> ObjectRefOwned {
        self.parent.clone()
    }

    #[zbus(property)]
    fn child_count(&self) -> i32 {
        self.children.len() as i32
    }

    #[zbus(property)]
    fn locale(&self) -> String {
        ui_locale()
    }

    #[zbus(property)]
    fn accessible_id(&self) -> String {
        self.provider
            .as_ref()
            .map(|p| p.key.data().as_ffi().to_string())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn help_text(&self) -> String {
        self.provider
            .as_ref()
            .and_then(|p| p.read().ok())
            .map(|node| node.tooltip.clone())
            .unwrap_or_default()
    }

    pub(super) fn get_children(&self) -> Vec<ObjectRefOwned> {
        self.children.clone()
    }

    // The outer tuple makes each reference a single (so) argument on D-Bus.
    fn get_child_at_index(&self, index: i32) -> (ObjectRefOwned,) {
        (self
            .children
            .get(index as usize)
            .cloned()
            .unwrap_or_default(),)
    }

    fn get_index_in_parent(&self) -> i32 {
        self.index
    }

    fn get_application(&self) -> (ObjectRefOwned,) {
        (self.app.clone(),)
    }

    fn get_relation_set(&self) -> Vec<(RelationType, Vec<ObjectRefOwned>)> {
        let mut relations = Vec::new();
        if let Some(node) = self.provider.as_ref().and_then(|p| p.read().ok()) {
            let labels: Vec<_> = node
                .labels
                .iter()
                .map(|&key| node.tree.object(key))
                .filter(|o| !o.is_null())
                .collect();
            if !labels.is_empty() {
                relations.push((RelationType::LabelledBy, labels));
            }
            if let Some(targets) = node.tree.label_for.get(&node.key) {
                let targets = targets.iter().map(|&key| node.tree.object(key)).collect();
                relations.push((RelationType::LabelFor, targets));
            }
            // MemberOf is the set of peers (including this radio), not the
            // parent. Ordinary list items already expose their sibling order.
            if node.role == Role::RadioButton
                && let Some(group) = node.group.and_then(|key| node.tree.snapshot.node(key))
                && let Some(members) = &group.members
            {
                let peers = members.iter().map(|&key| node.tree.object(key)).collect();
                relations.push((RelationType::MemberOf, peers));
            }
        }
        relations
    }

    fn get_role(&self) -> Role {
        self.role
    }

    fn get_role_name(&self) -> &str {
        self.role.name()
    }

    fn get_localized_role_name(&self) -> &str {
        self.get_role_name()
    }

    fn get_state(&self) -> StateSet {
        self.states
    }

    fn get_attributes(&self) -> HashMap<String, String> {
        self.provider
            .as_ref()
            .and_then(|p| p.read().ok())
            .map(|node| {
                node.attributes
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn get_interfaces(&self) -> InterfaceSet {
        self.interfaces
    }
}

#[cfg(test)]
mod tests {
    use super::super::ROOT;
    use super::*;
    use atspi_common::{Interface, State};

    #[test]
    fn window_cache_matches_accessible_metadata() {
        let app = ObjectRefOwned::from_static_str_unchecked(":1.2", ROOT);
        let window = ObjectRefOwned::from_static_str_unchecked(":1.2", "/window");
        let mut frame = Accessible {
            name: "Counter".into(),
            description: "Counts clicks".into(),
            states: StateSet::new(State::Visible | State::Showing),
            role: Role::Frame,
            provider: None,
            interfaces: InterfaceSet::new(Interface::Accessible | Interface::Component),
            app: app.clone(),
            parent: app.clone(),
            index: 0,
            children: Vec::new(),
        };
        let item = frame.cache_item(window);
        assert_eq!(item.short_name, frame.name());
        assert_eq!(item.name, frame.description());
        assert_eq!(item.parent, app);
        assert_eq!(item.states, StateSet::new(State::Visible | State::Showing));
        assert_eq!(item.ifaces, frame.interfaces);
        frame.states.insert(State::Enabled | State::Sensitive);
        assert!(
            frame
                .get_state()
                .contains(State::Enabled | State::Sensitive)
        );
        assert!(frame.get_child_at_index(-1).0.is_null());
    }
}
