//! AT-SPI interfaces for the application, its windows and the discovery cache.

use alloc::{
    boxed::Box,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use core::mem;
use std::{collections::HashMap, env};

use atspi_common::{
    CacheItem, Interface, InterfaceSet, ObjectRefOwned, RelationType, Role, State, StateSet,
};
use zbus::{ObjectServer, object_server::SignalEmitter};

use super::ROOT;

#[derive(Default)]
pub(super) struct Cache {
    items: Arc<[CacheItem]>,
}

impl Cache {
    pub(super) const PATH: &str = "/org/a11y/atspi/cache";

    pub(super) async fn refresh(server: &ObjectServer) -> zbus::Result<()> {
        let root = server.interface::<_, Accessible>(ROOT).await?;
        let (mut items, children) = {
            let root = root.get().await;
            let mut items = Vec::with_capacity(root.children.len() + 1);
            items.push(root.cache_item(root.app.clone()));
            (items, root.get_children())
        };
        for child in children {
            let window = server
                .interface::<_, Accessible>(child.path_as_str())
                .await?;
            items.push(window.get().await.cache_item(child));
        }

        // Publish the complete tree before notifying clients. Release the
        // interface lock so clients can call GetItems while signals are sent.
        let cache = server.interface::<_, Cache>(Self::PATH).await?;
        let items: Arc<[CacheItem]> = items.into();
        let previous = mem::replace(&mut cache.get_mut().await.items, items.clone());
        for old in previous.iter() {
            if !items.iter().any(|item| item.object == old.object) {
                cache.remove_accessible(&old.object).await?;
            }
        }
        for item in items.iter() {
            // A surviving window can change index when a sibling closes.
            if !previous.contains(item) {
                cache.add_accessible(item).await?;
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
