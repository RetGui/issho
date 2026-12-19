use super::{AccessTree, AccessTreeInternal};
use crate::ExpandCollapseState::ExpandCollapseState;
use crate::{
    AccessKey, AccessNode, AccessNodeContext, AccessWindow, LiveSetting, Role, ScrollData,
};

impl<T: AccessWindow, U: AccessNodeContext> AccessTree<T, U> {
    pub fn navigation_target(&self, key: AccessKey) -> Option<AccessKey> {
        let tree = self.internal.borrow();
        let mut current = Some(key);
        let mut target = key;
        while let Some(id) = current {
            let node = tree.nodes.get(id)?;
            if node.hidden() {
                return None;
            }
            if id != key && tree.has_presentational_children(node) {
                target = id;
            }
            current = node.parent;
        }
        Some(target)
    }

    pub fn has_presentational_children(&self, key: AccessKey) -> bool {
        let tree = self.internal.borrow();
        tree.nodes.get(key).is_some_and(|node| {
            (node.is_select_only_combo_box() && node.expanded() == ExpandCollapseState::Collapsed)
                || tree.has_presentational_children(node)
        })
    }
}

impl<T: AccessWindow, U: AccessNodeContext> AccessTreeInternal<T, U> {
    fn has_presentational_children(&self, node: &AccessNode<U>) -> bool {
        // A calendar cell exposes its own complete name, including the date.
        // Keep its passive text in the naming tree without a duplicate stop.
        (node.role().children_presentational()
            || node.is_option()
            || matches!(node.role(), Role::ColumnHeader | Role::GridCell))
            && matches!(node.scroll_data(), ScrollData::None)
            && node
                .children
                .iter()
                .all(|&child| self.is_presentation(child))
    }

    // Preserve the whole subtree if a descendant needs independent interaction
    // or announcements. Selecting static text alone does not create a control.
    fn is_presentation(&self, key: AccessKey) -> bool {
        let node = &self.nodes[key];
        node.hidden()
            || (matches!(
                node.role(),
                Role::GenericContainer | Role::Group | Role::Heading | Role::Label | Role::Image
            ) && matches!(node.scroll_data(), ScrollData::None)
                && node.selection_data().is_none()
                && node.expanded() == ExpandCollapseState::LeafNode
                && node.live_setting() == LiveSetting::Off
                && node
                    .children
                    .iter()
                    .all(|&child| self.is_presentation(child)))
    }
}
