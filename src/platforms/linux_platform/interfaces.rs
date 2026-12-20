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

use atspi_common::{
    CacheItem, Interface, InterfaceSet, ObjectRefOwned, RelationType, Role, State, StateSet,
};
use zbus::{ObjectServer, object_server::SignalEmitter};

#[derive(Default)]
pub(super) struct Cache {
    items: Arc<[CacheItem]>,
}

impl Cache {
    pub(super) const PATH: &str = "/org/a11y/atspi/cache";

    pub(super) async fn publish(
        server: &ObjectServer,
        objects: Vec<(ObjectRefOwned, Accessible)>,
    ) -> zbus::Result<()> {
        let cache = server.interface::<_, Cache>(Self::PATH).await?;
        let previous = cache.get().await.items.clone();
        let old: HashMap<_, _> = previous.iter().map(|item| (&item.object, item)).collect();
        let items: Arc<[_]> = objects
            .iter()
            .map(|(object, node)| node.cache_item(object.clone()))
            .collect();
        let current: HashSet<_> = items.iter().map(|item| &item.object).collect();

        // Install descendants before their parents expose them. Compare paths
        // across the whole tree so moving a widget preserves its identity.
        let mut changed = Vec::new();
        for ((object, node), item) in objects.into_iter().zip(items.iter()).rev() {
            if let Some(&prior) = old.get(&object) {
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
            .filter(|item| !current.contains(&item.object))
            .collect();
        for item in &removed {
            server.remove::<Accessible, _>(item.object.path()).await?;
        }

        // Clients can query GetItems as soon as they see the first signal.
        cache.get_mut().await.items = items.clone();
        let mut compacted = HashSet::new();
        for item in removed {
            cache.remove_accessible(&item.object).await?;
            compacted.insert(&item.parent);
        }
        for item in items.iter() {
            // libatspi compacts sibling slots on removal. Repopulate even
            // unchanged slots when a child is replaced at the same index.
            let prior = old.get(&item.object).copied();
            if prior != Some(item) || compacted.contains(&item.parent) {
                cache.add_accessible(item).await?;
            }
            if let Some(prior) = prior
                && prior != item
            {
                Accessible::notify_changes(server, prior, item).await?;
            }
        }
        Ok(())
    }
}

#[zbus::interface(name = "org.a11y.atspi.Cache")]
impl Cache {
    fn get_items(&self) -> &[CacheItem] {
        &self.items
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
    pub(super) enabled: bool,
    pub(super) role: Role,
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
    fn accessible_id(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn help_text(&self) -> &str {
        ""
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
        Vec::new()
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
        let mut states = StateSet::new(State::Visible | State::Showing);
        if self.enabled {
            states.insert(State::Enabled | State::Sensitive);
        }
        states
    }

    fn get_attributes(&self) -> HashMap<String, String> {
        HashMap::new()
    }

    fn get_interfaces(&self) -> InterfaceSet {
        if self.role == Role::Application {
            InterfaceSet::new(Interface::Accessible | Interface::Application)
        } else {
            Interface::Accessible.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ROOT;
    use super::*;

    #[test]
    fn window_cache_matches_accessible_metadata() {
        let app = ObjectRefOwned::from_static_str_unchecked(":1.2", ROOT);
        let window = ObjectRefOwned::from_static_str_unchecked(":1.2", "/window");
        let mut frame = Accessible {
            name: "Counter".into(),
            description: "Counts clicks".into(),
            enabled: false,
            role: Role::Frame,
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
        assert_eq!(item.ifaces, Interface::Accessible.into());
        frame.enabled = true;
        assert!(
            frame
                .get_state()
                .contains(State::Enabled | State::Sensitive)
        );
        assert!(frame.get_child_at_index(-1).0.is_null());
    }
}
