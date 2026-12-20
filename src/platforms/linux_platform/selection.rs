//! AT-SPI distinguishes a child index from an index in the current selection.
use super::{
    dispatch::Command,
    model::Node,
    object::{Object, View},
};
use crate::AccessKey;
use alloc::string::ToString;
use alloc::{boxed::Box, vec::Vec};
use atspi_common::{ObjectRefOwned, State};
use zbus::fdo;

pub(super) struct Selection(pub Object);

impl Selection {
    fn child(view: &View, index: i32) -> Option<&Node> {
        let child = if view.grid.is_some() {
            // Calendar children include headers and row containers. Use the
            // same day indices as Table.GetIndexAt, including sparse rows.
            let (row, column) = view.position(index)?;
            view.tree.snapshot.node(view.at(row, column)?)?
        } else {
            &view.tree.snapshot.nodes[*view.children.get(index as usize)?]
        };
        (child.group == Some(view.key)).then_some(child)
    }

    async fn change(&self, view: &View, key: AccessKey, select: bool) -> bool {
        let Some(node) = view.tree.snapshot.node(key) else {
            return false;
        };
        node.group == Some(view.key) && self.0.dispatch(node, Command::Select(select)).await
    }
}

#[zbus::interface(name = "org.a11y.atspi.Selection")]
impl Selection {
    #[zbus(property)]
    fn n_selected_children(&self) -> fdo::Result<i32> {
        let group = self.0.read()?;
        Ok(group.selected_keys(&group.tree.snapshot).count() as i32)
    }

    fn get_selected_child(&self, index: i32) -> fdo::Result<(ObjectRefOwned,)> {
        let group = self.0.read()?;
        let key = group
            .selected_keys(&group.tree.snapshot)
            .nth(index as usize);
        Ok((key.map(|key| group.tree.object(key)).unwrap_or_default(),))
    }

    fn is_child_selected(&self, index: i32) -> fdo::Result<bool> {
        let group = self.0.read()?;
        Ok(Self::child(&group, index).is_some_and(Node::selected))
    }

    async fn select_child(&self, index: i32) -> fdo::Result<bool> {
        let group = self.0.read()?;
        let Some(child) = Self::child(&group, index) else {
            return Ok(false);
        };
        Ok(self.change(&group, child.key, true).await)
    }

    async fn deselect_child(&self, index: i32) -> fdo::Result<bool> {
        let group = self.0.read()?;
        let Some(child) = Self::child(&group, index) else {
            return Ok(false);
        };
        Ok(self.change(&group, child.key, false).await)
    }

    async fn deselect_selected_child(&self, index: i32) -> fdo::Result<bool> {
        let group = self.0.read()?;
        let Some(key) = group
            .selected_keys(&group.tree.snapshot)
            .nth(index as usize)
        else {
            return Ok(false);
        };
        Ok(self.change(&group, key, false).await)
    }

    async fn select_all(&self) -> fdo::Result<bool> {
        let group = self.0.read()?;
        if !group.states.contains(State::Multiselectable) {
            return Ok(false);
        }
        for &key in group.members.iter().flatten() {
            if !self.change(&group, key, true).await {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn clear_selection(&self) -> fdo::Result<bool> {
        let group = self.0.read()?;
        if group.states.contains(State::Required) {
            return Ok(false);
        }
        let keys: Vec<_> = group.selected_keys(&group.tree.snapshot).collect();
        for key in keys {
            if !self.change(&group, key, false).await {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
