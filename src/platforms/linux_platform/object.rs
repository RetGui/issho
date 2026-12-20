//! Each D-Bus interface at a path resolves its key against the same revision.
use alloc::{sync::Arc, vec::Vec};
use core::ops::Deref;
use std::collections::HashMap;

use atspi_common::{CacheItem, Interface, InterfaceSet, ObjectRefOwned};
use tokio::sync::watch;
use zbus::{ObjectServer, fdo};

use super::{
    actions::{Actions, Value},
    component::Component,
    dispatch::{ACTION_TIMEOUT, Command, Dispatcher},
    model::{Node, Snapshot},
    selection::Selection,
    table::{Table, TableCell},
    text::Text,
};
use crate::AccessKey;

#[derive(Default)]
pub(super) struct Published {
    pub snapshot: Arc<Snapshot>,
    pub items: Arc<[CacheItem]>,
    pub label_for: HashMap<AccessKey, Vec<AccessKey>>,
}

impl Published {
    pub fn object(&self, key: AccessKey) -> ObjectRefOwned {
        // The application occupies cache slot zero.
        self.snapshot
            .indices
            .get(key)
            .map(|index| self.items[index + 1].object.clone())
            .unwrap_or_default()
    }
}

pub(super) struct View {
    pub tree: Arc<Published>,
    pub index: usize,
}

impl Deref for View {
    type Target = Node;
    fn deref(&self) -> &Node {
        &self.tree.snapshot.nodes[self.index]
    }
}

#[derive(Clone)]
pub(super) struct Object {
    pub key: AccessKey,
    pub tree: watch::Receiver<Arc<Published>>,
    pub dispatcher: Option<Dispatcher>,
}

impl Object {
    pub fn read(&self) -> fdo::Result<View> {
        let tree = self.tree.borrow().clone();
        let index = *tree
            .snapshot
            .indices
            .get(self.key)
            .ok_or_else(|| fdo::Error::UnknownObject("Accessible no longer exists".into()))?;
        Ok(View { tree, index })
    }

    pub async fn dispatch(&self, node: &Node, command: Command) -> bool {
        let Some(dispatcher) = &self.dispatcher else {
            return false;
        };
        let Some((ok, revision)) = dispatcher.request(node, command).await else {
            return false;
        };
        // A client may query another interface as soon as it receives a reply.
        // Waiting on the publication watch holds no UI or object-server lock.
        let mut updates = self.tree.clone();
        ok && matches!(
            tokio::time::timeout(
                ACTION_TIMEOUT,
                updates.wait_for(|tree| tree.snapshot.revision >= revision)
            )
            .await,
            Ok(Ok(_))
        )
    }

    pub async fn install(
        &self,
        server: &ObjectServer,
        object: &ObjectRefOwned,
        new: InterfaceSet,
        old: InterfaceSet,
    ) -> zbus::Result<()> {
        for interface in new.iter().filter(|&iface| !old.contains(iface)) {
            let path = object.path();
            match interface {
                Interface::Action => server.at(path, Actions(self.clone())).await?,
                Interface::Component => server.at(path, Component(self.clone())).await?,
                Interface::Selection => server.at(path, Selection(self.clone())).await?,
                Interface::Value => server.at(path, Value(self.clone())).await?,
                Interface::Table => server.at(path, Table(self.clone())).await?,
                Interface::TableCell => server.at(path, TableCell(self.clone())).await?,
                Interface::Text => server.at(path, Text(self.clone())).await?,
                _ => continue,
            };
        }
        Ok(())
    }

    pub async fn remove(
        server: &ObjectServer,
        item: &CacheItem,
        keep: InterfaceSet,
    ) -> zbus::Result<()> {
        for interface in item.ifaces.iter().filter(|&iface| !keep.contains(iface)) {
            let path = item.object.path();
            match interface {
                Interface::Action => server.remove::<Actions, _>(path).await?,
                Interface::Component => server.remove::<Component, _>(path).await?,
                Interface::Selection => server.remove::<Selection, _>(path).await?,
                Interface::Value => server.remove::<Value, _>(path).await?,
                Interface::Table => server.remove::<Table, _>(path).await?,
                Interface::TableCell => server.remove::<TableCell, _>(path).await?,
                Interface::Text => server.remove::<Text, _>(path).await?,
                _ => continue,
            };
        }
        Ok(())
    }
}
