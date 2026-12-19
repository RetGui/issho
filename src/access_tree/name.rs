use alloc::string::String;
use alloc::vec::Vec;
use hashbrown::HashSet;
use smallvec::SmallVec;

use super::{AccessTree, AccessTreeInternal};
use crate::{
    AccessKey, AccessNode, AccessNodeContext, AccessProperty, AccessPropertyValue, AccessWindow,
    Role, SelectionData,
};

type Names = SmallVec<[(AccessKey, String); 2]>;

impl<T: AccessWindow, U: AccessNodeContext> AccessTree<T, U> {
    /// Returns the accessible name for `node`.
    ///
    /// Returns an empty string if no name is found, or `None` if `node` does not belong to this tree.
    pub fn accessible_name(&self, node: AccessKey) -> Option<String> {
        self.internal.borrow().accessible_name(node)
    }

    pub fn labelled_by(&self, node: AccessKey) -> Vec<AccessKey> {
        let tree = self.internal.borrow();
        let Some(labels) = tree.labelled_by.get(&node) else {
            return Vec::new();
        };
        labels
            .iter()
            .copied()
            .filter(|&key| tree.nodes.contains_key(key))
            .collect()
    }

    pub fn set_labelled_by(&self, node: AccessKey, labels: &[AccessKey]) {
        assert!(self.contains_node(node), "node not found");
        let before = self.names_before([node]);
        let mut tree = self.internal.borrow_mut();
        if labels.is_empty() {
            tree.labelled_by.remove(&node);
        } else {
            tree.labelled_by.insert(node, labels.into());
        }
        drop(tree);
        self.notify_names_changed(before);
    }

    // A mutation can change a node's own name and those of its naming
    // ancestors. Only explicit references can reach beyond those paths.
    pub(super) fn names_before(&self, changed: impl IntoIterator<Item = AccessKey>) -> Names {
        let mut names = Names::new();
        let tree = self.internal.borrow();
        if !tree.platform.wants_name_changes() {
            return names;
        }
        let mut capture = |key| {
            let mut current = Some(key);
            while let Some(id) = current {
                let Some(node) = tree.nodes.get(id) else {
                    break;
                };
                if (id == key || node.name_from_contents())
                    && !names.iter().any(|(captured, _)| *captured == id)
                {
                    names.push((id, tree.accessible_name(id).unwrap()));
                }
                current = node.parent;
            }
        };
        for key in changed {
            capture(key);
            for (&owner, labels) in &tree.labelled_by {
                if labels.iter().any(|&label| {
                    tree.contains_in_subtree(label, key) || tree.contains_in_subtree(key, label)
                }) {
                    capture(owner);
                }
            }
        }
        names
    }

    pub(super) fn notify_names_changed(&self, before: Names) {
        for (key, old) in before {
            if let Some(new) = self.accessible_name(key)
                && new != old
            {
                // Native callbacks can reenter the tree.
                let platform = self.internal.borrow().platform.clone();
                let _ = platform.property_changed(
                    key,
                    AccessProperty::Name,
                    AccessPropertyValue::Text(&old),
                    AccessPropertyValue::Text(&new),
                    self,
                );
            }
        }
    }
}

impl<T: AccessWindow, U: AccessNodeContext> AccessTreeInternal<T, U> {
    fn accessible_name(&self, root: AccessKey) -> Option<String> {
        let node = self.nodes.get(root)?;
        // 1. https://www.w3.org/TR/accname-1.2/#comp_init
        // The prohibition applies only when starting a computation.
        if node.role().prohibits_naming() || self.is_hidden(root) {
            return Some(String::new());
        }
        let mut computation = Computation {
            tree: self,
            root,
            text: String::new(),
            visited: HashSet::new(),
        };
        computation.visit(root, Traversal::Root);
        Some(computation.text)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Traversal {
    Root,
    Contents,
    LabelledBy,
    HiddenLabelledBy,
}

impl Traversal {
    fn via_reference(self) -> bool {
        matches!(self, Self::LabelledBy | Self::HiddenLabelledBy)
    }
}

struct Computation<'a, T: AccessWindow, U: AccessNodeContext> {
    tree: &'a AccessTreeInternal<T, U>,
    root: AccessKey,
    text: String,
    visited: HashSet<AccessKey>,
}

impl<T: AccessWindow, U: AccessNodeContext> Computation<'_, T, U> {
    // §4.3.1 Flat string. ASCII whitespace excludes non-breaking spaces.
    // Write directly to one buffer for the whole computation.
    fn append(&mut self, text: &str) {
        for token in text.split_ascii_whitespace() {
            if !self.text.is_empty() {
                self.text.push(' ');
            }
            self.text.push_str(token);
        }
    }

    fn visit(&mut self, key: AccessKey, traversal: Traversal) {
        let Some(node) = self.tree.nodes.get(key) else {
            return;
        };
        // 2.1 https://www.w3.org/TR/accname-1.2/#comp_hidden_not_referenced
        // Only a directly referenced hidden root admits its entire hidden subtree.
        if node.hidden() && traversal != Traversal::HiddenLabelledBy {
            return;
        }
        // Without references each child has exactly one path from the root.
        if !self.tree.labelled_by.is_empty() && !self.visited.insert(key) {
            return;
        }

        // 2.2 https://www.w3.org/TR/accname-1.2/#comp_labelledby
        // Follow references in author order, without chaining labelled-by.
        if !traversal.via_reference()
            && let Some(labels) = self.tree.labelled_by.get(&key)
        {
            let start = self.text.len();
            let mut used_self = false;
            for &label in labels {
                let reference = if self.tree.is_hidden(label) {
                    Traversal::HiddenLabelledBy
                } else {
                    Traversal::LabelledBy
                };
                if label == key {
                    // Example 5: a self-reference may use this node's own label.
                    if !used_self {
                        used_self = true;
                        self.alternative(key, node, reference);
                    }
                } else {
                    self.visit(label, reference);
                }
            }
            if self.text.len() != start {
                return;
            }
        }
        self.alternative(key, node, traversal);
    }

    fn alternative(&mut self, key: AccessKey, node: &AccessNode<U>, traversal: Traversal) {
        // 2.3 https://www.w3.org/TR/accname-1.2/#comp_embedded_control
        // When labelling another control, use the user-adjustable value.
        if key != self.root {
            match (node.role(), node.selection_data()) {
                (Role::TextInput | Role::TextArea | Role::Slider | Role::ScrollBar, _) => {
                    return self.append(node.value());
                }
                (Role::ComboBox | Role::ListBox, _) | (Role::List, Some(SelectionData::SelectionGroup(_))) => {
                    let start = self.text.len();
                    self.selected_options(node, traversal);
                    if self.text.len() == start {
                        self.append(node.value());
                    }
                    return;
                }
                _ => {}
            }
        }

        // 2.4–2.5 https://www.w3.org/TR/accname-1.2/#comp_label
        // Issho uses label() for both author labels and native alternatives.
        let start = self.text.len();
        self.append(node.label());
        if self.text.len() != start {
            return;
        }

        // 2.6 https://www.w3.org/TR/accname-1.2/#comp_name_from_content
        if node.name_from_contents() || traversal.via_reference() {
            self.contents(node, traversal);
        } else if matches!(node.role(), Role::Label | Role::Status) {
            // 2.7 https://www.w3.org/TR/accname-1.2/#comp_text_node
            // Native static text can itself be a label or a live status.
            self.append(node.text_content());
        }

        // Older clients may supply static text through the value property.
        if self.text.len() == start && node.role() == Role::Label {
            self.append(node.value());
        }

        // 2.8 https://www.w3.org/TR/accname-1.2/#comp_recursive_name_from_content
        // Intermediate wrappers need not support naming from content themselves.
        if self.text.len() == start
            && traversal == Traversal::Contents
            && !node.name_from_contents()
        {
            self.contents(node, traversal);
        }

        // 2.9 https://www.w3.org/TR/accname-1.2/#comp_tooltip
        if self.text.len() == start {
            self.append(node.tooltip());
        }
    }

    // 2.6.4 https://www.w3.org/TR/accname-1.2/#comp_name_from_content_for_each_child
    fn contents(&mut self, node: &AccessNode<U>, traversal: Traversal) {
        // A toolkit can store the leading text directly on the element.
        self.append(node.text_content());
        let traversal = match traversal {
            Traversal::Root => Traversal::Contents,
            other => other,
        };
        for &child in &node.children {
            self.visit(child, traversal);
        }
    }

    fn selected_options(&mut self, node: &AccessNode<U>, traversal: Traversal) {
        for &child in &node.children {
            let option = &self.tree.nodes[child];
            if option.hidden() && traversal != Traversal::HiddenLabelledBy {
                continue;
            }
            match option.selection_data() {
                Some(SelectionData::SelectionGroupItem(item)) if item.is_selected => {
                    self.visit(child, traversal);
                }
                Some(SelectionData::SelectionGroup(_)) if matches!(option.role(), Role::List | Role::ListBox) => {
                    self.selected_options(option, traversal);
                }
                None => self.selected_options(option, traversal),
                _ => {}
            }
        }
    }
}
