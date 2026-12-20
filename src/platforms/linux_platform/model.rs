//! Thread-independent projection of the same navigation stops used by UIA.
use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use atspi_common::{Interface, InterfaceSet, Politeness, Role, State, StateSet};
use raw_window_handle::RawWindowHandle;
use slotmap::SecondaryMap;
use std::collections::HashMap;

use super::{actions::Action, bus_text};
use crate::{
    AccessEvent, AccessKey, AccessNode, AccessNodeContext, AccessRect, AccessTree, AccessWindow,
    ExpandCollapseState::ExpandCollapseState as Expansion,
    LiveSetting, RangeValue, Role as R, ScrollData, SelectionData, SupportedTextSelection,
    platforms::calendar::{CalendarGrid, calendar_for},
};

#[derive(Default)]
pub(super) struct Snapshot {
    pub revision: u64,
    // Hidden roots stay registered so showing them restores their subtrees.
    pub roots: Vec<AccessKey>,
    pub nodes: Vec<Node>,
    pub indices: SecondaryMap<AccessKey, usize>,
}

#[derive(PartialEq)]
pub(super) struct Node {
    pub key: AccessKey,
    pub root: AccessKey,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub role: Role,
    pub name: String,
    pub description: String,
    pub tooltip: String,
    pub states: StateSet,
    pub live: Politeness,
    pub attributes: HashMap<&'static str, String>,
    pub labels: Vec<AccessKey>,
    pub bounds: AccessRect,
    pub origin: (i32, i32),
    pub actions: smallvec::SmallVec<[Action; 1]>,
    pub range: Option<RangeValue>,
    pub scroll: ScrollData,
    pub group: Option<AccessKey>,
    pub members: Option<Vec<AccessKey>>,
    pub grid: Option<Box<CalendarGrid>>,
    pub cell: Option<(AccessKey, usize, usize)>,
    pub text: Option<String>,
    pub text_selection: SupportedTextSelection,
    pub caret: (i32, i32),
    pub layout: Option<Box<super::LinuxTextLayout>>,
}

fn intersection(a: AccessRect, b: AccessRect) -> AccessRect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    AccessRect::new(
        x,
        y,
        (a.x + a.width).min(b.x + b.width) - x,
        (a.y + a.height).min(b.y + b.height) - y,
    )
}

impl Snapshot {
    pub fn node(&self, key: AccessKey) -> Option<&Node> {
        self.nodes.get(*self.indices.get(key)?)
    }

    pub fn read<T: AccessWindow, U: AccessNodeContext>(
        tree: &AccessTree<T, U>,
        roots: Vec<AccessKey>,
        active_root: Option<AccessKey>,
        origins: Option<&HashMap<AccessKey, (i32, i32)>>,
        capacity: usize,
    ) -> Self {
        let mut result = Self {
            roots,
            nodes: Vec::with_capacity(capacity),
            indices: SecondaryMap::with_capacity(capacity),
            revision: 0,
        };
        let focus = active_root
            .and_then(|root| tree.get_focus(root))
            .filter(|&node| tree.get_node_root(node) == active_root);
        let mut pending: Vec<_> = result
            .roots
            .iter()
            .rev()
            .map(|&key| (key, key, None, None, None))
            .collect();
        while let Some((key, root, parent, group, clip)) = pending.pop() {
            let Some(node) = tree.get_node(key) else {
                continue;
            };
            if node.hidden() {
                continue;
            }
            let index = result.nodes.len();
            let group_key = matches!(
                node.selection_data(),
                Some(SelectionData::SelectionGroup(_))
            );
            let is_item = matches!(
                node.selection_data(),
                Some(SelectionData::SelectionGroupItem(_))
            );
            if let Some(parent) = parent {
                let parent: &mut Node = &mut result.nodes[parent];
                parent.children.push(index);
            }
            let bounds = node.bounding_rect();
            let measured = bounds.width > 0.0 && bounds.height > 0.0;
            if !tree.has_presentational_children(key) {
                // The popup can extend outside a scrolling ancestor.
                let child_clip = if node.is_select_only_combo_box() {
                    None
                } else if measured && matches!(node.scroll_data(), ScrollData::ScrollContainer(_)) {
                    Some(clip.map_or(bounds, |clip| intersection(clip, bounds)))
                } else {
                    clip
                };
                // As on Windows, nested selection groups own their own items.
                let owner = if group_key { Some(key) } else { group };
                pending.extend(
                    node.children
                        .iter()
                        .rev()
                        .map(|&child| (child, root, Some(index), owner, child_clip)),
                );
            }
            let group = group.filter(|_| is_item);
            if let Some(owner) = group {
                let owner_index = result.indices[owner];
                if let Some(items) = &mut result.nodes[owner_index].members {
                    items.push(key);
                }
            }
            let name = bus_text(tree.accessible_name(key).unwrap_or_default());
            let role = if parent.is_none() {
                Role::Frame
            } else {
                atspi_role(node.role(), !name.is_empty())
            };
            let mut states = states(&node);
            if measured && let Some(clip) = clip {
                let visible = intersection(clip, bounds);
                if visible.width <= 0.0 || visible.height <= 0.0 {
                    states.remove(State::Showing);
                }
            }
            if Some(key) == active_root && focus.is_some() {
                states.insert(State::Active);
            }
            let mut attributes = attributes(&node, role);
            if parent.is_none()
                && let Some(window) = tree.get_root_window(root)
                && let Ok(handle) = window.window_handle()
            {
                match handle.as_raw() {
                    RawWindowHandle::Xlib(x) => {
                        attributes.insert("window-id", x.window.to_string());
                    }
                    RawWindowHandle::Xcb(x) => {
                        attributes.insert("window-id", x.window.get().to_string());
                    }
                    _ => {}
                }
            }
            let grid = (node.role() == R::Calendar)
                .then(|| CalendarGrid::read(tree, key))
                .flatten()
                .map(Box::new);
            let cell = if node.role() == R::GridCell {
                calendar_for(tree, key).and_then(|calendar| {
                    let (row, col) = result.node(calendar)?.grid.as_ref()?.position(key)?;
                    Some((calendar, row, col))
                })
            } else {
                None
            };
            let text = match node.role() {
                R::TextInput | R::TextArea => Some(node.value()),
                role if matches!(role, R::Label | R::Heading)
                    || (role == R::Status && !node.text_content().is_empty())
                    || node.supports_text_selection() != SupportedTextSelection::None =>
                {
                    Some(if !node.text_content().is_empty() {
                        node.text_content()
                    } else if !node.value().is_empty() {
                        node.value()
                    } else {
                        node.label()
                    })
                }
                _ => None,
            };
            result.indices.insert(key, index);
            result.nodes.push(Node {
                key,
                root,
                parent,
                children: Vec::new(),
                role,
                name,
                description: bus_text(node.description().into()),
                tooltip: bus_text(node.tooltip().into()),
                states,
                attributes,
                live: match node.live_setting() {
                    LiveSetting::Off => Politeness::None,
                    LiveSetting::Polite => Politeness::Polite,
                    LiveSetting::Assertive => Politeness::Assertive,
                },
                labels: tree.labelled_by(key),
                bounds,
                origin: origins
                    .and_then(|o| o.get(&root))
                    .copied()
                    .unwrap_or_default(),
                actions: Action::for_node(&node, group.is_some()),
                range: node.range_value(),
                scroll: *node.scroll_data(),
                group,
                members: group_key.then(Vec::new),
                grid,
                cell,
                // Keep offsets stable even for text that is invalid on D-Bus.
                text: text.map(|text| text.replace('\0', " ")),
                text_selection: node.supports_text_selection(),
                caret: (0, 0),
                layout: None,
            });
        }
        // The exposed ancestor is the navigation stop for presentational
        // descendants and for an option whose popup just collapsed.
        if let Some(key) = focus.filter(|&key| !tree.is_hidden(key))
            && let Some(index) = core::iter::successors(Some(key), |&key| tree.get_parent(key))
                .find_map(|key| result.indices.get(key).copied())
        {
            result.nodes[index].states.insert(State::Focused);
        }
        result
    }
}

impl Node {
    pub fn interfaces(&self) -> InterfaceSet {
        let mut set = InterfaceSet::new(Interface::Accessible | Interface::Component);
        if !self.actions.is_empty() {
            set.insert(Interface::Action);
        }
        if self.range.is_some() {
            set.insert(Interface::Value);
        }
        if self.members.is_some() {
            set.insert(Interface::Selection);
        }
        if self.grid.is_some() {
            set.insert(Interface::Table);
        }
        if self.cell.is_some() {
            set.insert(Interface::TableCell);
        }
        if self.text.is_some() {
            set.insert(Interface::Text);
        }
        set
    }

    pub fn selected(&self) -> bool {
        self.states.contains(State::Selected)
    }

    pub fn selected_keys<'a>(&'a self, tree: &'a Snapshot) -> impl Iterator<Item = AccessKey> + 'a {
        self.members
            .iter()
            .flatten()
            .copied()
            .filter(|&key| tree.node(key).is_some_and(Node::selected))
    }

    pub fn accepts(&self, event: &AccessEvent, tree: &Snapshot) -> bool {
        if !self.states.contains(State::Enabled) {
            return false;
        }
        match event {
            AccessEvent::Focus => self.states.contains(State::Focusable),
            AccessEvent::ScrollIntoView => true,
            AccessEvent::Scroll(event) => {
                use crate::ScrollAmount::*;
                let ScrollData::ScrollContainer(scroll) = self.scroll else {
                    return false;
                };
                let valid = |amount, percent: Option<f64>| match amount {
                    NoChange => true,
                    GoToPercentage(n) => percent.is_some() && (0.0..=100.0).contains(&n),
                    _ => percent.is_some(),
                };
                (event.horizontal != NoChange || event.vertical != NoChange)
                    && valid(event.horizontal, scroll.horizontal_percentage)
                    && valid(event.vertical, scroll.vertical_percentage)
            }
            AccessEvent::SetRangeValue(value) => self.range.is_some_and(|r| {
                !r.read_only && value.is_finite() && (r.minimum..=r.maximum).contains(value)
            }),
            AccessEvent::TextSelection(range) => {
                self.text_selection != SupportedTextSelection::None
                    && self.text.as_ref().is_some_and(|s| {
                        range.start <= range.end && range.end <= s.encode_utf16().count() as u64
                    })
            }
            AccessEvent::Select | AccessEvent::AddToSelection | AccessEvent::UnSelect => {
                let Some(group) = self.group.and_then(|key| tree.node(key)) else {
                    return false;
                };
                if !group.states.contains(State::Enabled) {
                    return false;
                }
                match event {
                    AccessEvent::AddToSelection => group.states.contains(State::Multiselectable),
                    AccessEvent::UnSelect => {
                        self.selected()
                            && (!group.states.contains(State::Required)
                                || group.selected_keys(tree).nth(1).is_some())
                    }
                    _ => true,
                }
            }
            _ => self.actions.iter().any(|action| action.matches(event)),
        }
    }
}

fn states<U: AccessNodeContext>(node: &AccessNode<U>) -> StateSet {
    let mut states = StateSet::new(State::Visible | State::Showing);
    if node.enabled() {
        states.insert(State::Enabled | State::Sensitive);
    }
    if node.is_keyboard_focusable() {
        states.insert(State::Focusable);
    }
    if node.is_option() && (node.bounding_rect().width <= 0.0 || node.bounding_rect().height <= 0.0)
    {
        states.remove(State::Showing);
    }
    if !node.tooltip().is_empty() {
        states.insert(State::HasTooltip);
    }
    if node.range_value().is_some_and(|r| r.read_only) {
        states.insert(State::ReadOnly);
    }
    if node.supports_text_selection() != SupportedTextSelection::None {
        states.insert(State::SelectableText);
    }
    match node.role() {
        R::TextArea => states.insert(State::Editable | State::MultiLine),
        R::TextInput => states.insert(State::Editable | State::SingleLine),
        R::CheckBox | R::RadioButton => {
            states.insert(State::Checkable);
            let checked = match (node.role(), node.selection_data()) {
                (R::RadioButton, Some(SelectionData::SelectionGroupItem(item))) => item.is_selected,
                _ => node.checked(),
            };
            if checked {
                states.insert(State::Checked);
            }
        }
        R::ComboBox => states.insert(State::HasPopup),
        _ => {}
    }
    match node.expanded() {
        Expansion::Collapsed => states.insert(State::Expandable | State::Collapsed),
        Expansion::Expanded | Expansion::PartiallyExpanded => {
            states.insert(State::Expandable | State::Expanded)
        }
        Expansion::LeafNode => {}
    }
    match node.selection_data() {
        Some(SelectionData::SelectionGroup(group)) => {
            if group.multiple_selectable {
                states.insert(State::Multiselectable);
            }
            if group.is_mandatory {
                states.insert(State::Required);
            }
        }
        Some(SelectionData::SelectionGroupItem(item)) => {
            states.insert(State::Selectable);
            if item.is_selected {
                states.insert(State::Selected);
            }
        }
        None => {}
    }
    states
}

fn attributes<U: AccessNodeContext>(
    node: &AccessNode<U>,
    role: Role,
) -> HashMap<&'static str, String> {
    let mut attrs = HashMap::new();
    let xml_role = match node.role() {
        R::Navigation => Some("navigation"),
        R::Main => Some("main"),
        R::Region if role == Role::Landmark => Some("region"),
        R::Status => Some("status"),
        R::Heading => {
            attrs.insert("level", node.heading_level().to_string());
            Some("heading")
        }
        R::TextInput | R::TextArea => Some("textbox"),
        R::Row => Some("row"),
        R::GridCell => Some("gridcell"),
        R::RadioGroup => Some("radiogroup"),
        R::Option => Some("option"),
        _ => None,
    };
    if let Some(xml_role) = xml_role {
        attrs.insert("xml-roles", xml_role.into());
    }
    match node.live_setting() {
        LiveSetting::Assertive => {
            attrs.insert("live", "assertive".into());
        }
        LiveSetting::Polite => {
            attrs.insert("live", "polite".into());
        }
        LiveSetting::Off => {}
    }
    if (node.is_select_only_combo_box() || node.value_text().is_some()) && !node.value().is_empty()
    {
        attrs.insert("valuetext", bus_text(node.value().into()));
    }
    if let Some(range) = node.range_value() {
        attrs.insert("large-change", range.large_change.to_string());
    }
    if let ScrollData::ScrollContainer(scroll) = node.scroll_data() {
        if let Some(percent) = scroll.vertical_percentage {
            attrs.insert("vertical-scroll-percent", percent.to_string());
            attrs.insert("vertical-view-size", scroll.vertical_size.to_string());
        }
        if let Some(percent) = scroll.horizontal_percentage {
            attrs.insert("horizontal-scroll-percent", percent.to_string());
            attrs.insert("horizontal-view-size", scroll.horizontal_size.to_string());
        }
    }
    attrs
}
fn atspi_role(role: crate::Role, named: bool) -> Role {
    use crate::Role as R;

    match role {
        R::Window => Role::Frame,
        R::GenericContainer => Role::Panel,
        R::Group | R::RadioGroup => Role::Grouping,
        R::Region if !named => Role::Section,
        R::Navigation | R::Main | R::Region => Role::Landmark,
        R::Status => Role::StatusBar,
        R::Button => Role::Button,
        R::CheckBox => Role::CheckBox,
        R::ComboBox => Role::ComboBox,
        R::Label => Role::Label,
        R::Heading => Role::Heading,
        R::Link => Role::Link,
        R::Image => Role::Image,
        R::TextInput | R::TextArea => Role::Entry,
        R::Calendar => Role::Calendar,
        R::Row => Role::TableRow,
        R::ColumnHeader => Role::TableColumnHeader,
        R::GridCell => Role::TableCell,
        R::List => Role::List,
        R::ListItem | R::Option => Role::ListItem,
        R::ListBox => Role::ListBox,
        R::Menu => Role::Menu,
        R::MenuItem => Role::MenuItem,
        R::ProgressBar => Role::ProgressBar,
        R::RadioButton => Role::RadioButton,
        R::ScrollBar => Role::ScrollBar,
        R::Slider => Role::Slider,
        R::TabList => Role::PageTabList,
        R::Tab => Role::PageTab,
        R::ToolBar => Role::ToolBar,
        R::Tree => Role::Tree,
        R::TreeItem => Role::TreeItem,
        R::Separator => Role::Separator,
    }
}
