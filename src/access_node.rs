use alloc::boxed::Box;
use alloc::string::{String, ToString};

use core::sync::atomic::{AtomicU64, Ordering};

use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::ExpandCollapseState::ExpandCollapseState;
use crate::access_rect::AccessRect;
use crate::access_window::AccessNodeContext;
use crate::live_setting::LiveSetting;
use crate::roles::Role;
use crate::text::{SupportedTextSelection, TextData};
use crate::{AccessKey, RangeValue, ScrollData, SelectionData};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn next_id() -> u64 {
    NEXT_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("access node ID space exhausted")
}

/// A node in an accessibility tree.
pub struct AccessNode<T: AccessNodeContext> {
    pub(crate) parent: Option<AccessKey>,
    pub(crate) children: SmallVec<[AccessKey; 4]>,
    /// A globally unique id for this node.
    pub(crate) id: u64,
    bounding_rect: AccessRect,
    checked: bool,
    description: SmolStr,
    enabled: bool,
    heading_level: u8,
    hidden: bool,
    live_setting: Option<LiveSetting>,
    label: SmolStr,
    role: Role,
    text_content: SmolStr,
    tooltip: SmolStr,
    value: String,
    range_value: Option<Box<RangeValue>>,
    has_value_text: bool,

    text_selection: SupportedTextSelection,
    #[allow(dead_code)]
    text_data: Option<Box<TextData>>,
    context: Option<T>,

    selection_data: Option<SelectionData>,
    scroll_data: ScrollData,

    expanded: ExpandCollapseState,
}

impl<T: AccessNodeContext> Clone for AccessNode<T> {
    fn clone(&self) -> Self {
        Self {
            parent: None,
            children: SmallVec::new(),
            id: next_id(),
            bounding_rect: self.bounding_rect,
            checked: self.checked,
            description: self.description.clone(),
            enabled: self.enabled,
            heading_level: self.heading_level,
            hidden: self.hidden,
            live_setting: self.live_setting,
            label: self.label.clone(),
            role: self.role,
            text_content: self.text_content.clone(),
            tooltip: self.tooltip.clone(),
            value: self.value.clone(),
            range_value: self.range_value.clone(),
            has_value_text: self.has_value_text,
            text_selection: self.text_selection,
            text_data: None,
            context: self.context.clone(),
            selection_data: self.selection_data.clone(),
            scroll_data: self.scroll_data,
            expanded: self.expanded,
        }
    }
}

impl<T: AccessNodeContext> AccessNode<T> {
    /// Creates a node with default accessibility properties.
    pub fn new() -> Self {
        Self {
            parent: None,
            children: SmallVec::new(),
            id: next_id(),
            bounding_rect: AccessRect::default(),
            checked: false,
            description: SmolStr::default(),
            enabled: true,
            heading_level: 2,
            hidden: false,
            live_setting: None,
            label: SmolStr::default(),
            role: Role::GenericContainer,
            text_content: SmolStr::default(),
            tooltip: SmolStr::default(),
            value: String::new(),
            range_value: None,
            has_value_text: false,
            text_selection: SupportedTextSelection::None,
            text_data: None,
            context: None,
            selection_data: None,
            scroll_data: ScrollData::None,
            expanded: ExpandCollapseState::LeafNode,
        }
    }

    /// Returns the globally unique ID of this node.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Returns the node's bounding rectangle relative to its root window's client area.
    pub fn bounding_rect(&self) -> AccessRect {
        self.bounding_rect
    }

    /// Sets the node's bounding rectangle relative to its root window's client area.
    pub const fn set_bounding_rect(&mut self, bounding_rect: AccessRect) {
        self.bounding_rect = bounding_rect;
    }

    /// Returns whether this node represents a checked toggle control.
    pub fn checked(&self) -> bool {
        self.checked
    }

    /// Sets whether this node represents a checked toggle control.
    pub fn set_checked(&mut self, checked: bool) {
        self.checked = checked;
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn set_description(&mut self, description: impl Into<SmolStr>) {
        self.description = description.into();
    }

    /// Returns whether this node is enabled for user interaction.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Sets whether this node is enabled for user interaction.
    pub const fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn hidden(&self) -> bool {
        self.hidden
    }

    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    /// Returns the accessibility label of this node.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Sets the accessibility label of this node.
    pub fn set_label(&mut self, label: impl Into<SmolStr>) {
        self.label = label.into();
    }

    pub fn text_content(&self) -> &str {
        &self.text_content
    }

    pub fn set_text_content(&mut self, text: impl Into<SmolStr>) {
        self.text_content = text.into();
    }

    /// Returns how changes to this live region should be announced.
    pub fn live_setting(&self) -> LiveSetting {
        self.live_setting.unwrap_or(match self.role {
            Role::Status => LiveSetting::Polite,
            _ => LiveSetting::Off,
        })
    }

    /// Sets how changes to this live region should be announced.
    pub const fn set_live_setting(&mut self, live_setting: LiveSetting) {
        self.live_setting = Some(live_setting);
    }

    pub const fn clear_live_setting(&mut self) {
        self.live_setting = None;
    }

    /// Returns the semantic role of this node.
    pub const fn role(&self) -> Role {
        self.role
    }

    /// Sets the semantic role of this node.
    pub fn set_role(&mut self, role: Role) {
        self.role = role;
    }

    pub fn is_keyboard_focusable(&self) -> bool {
        self.role.is_keyboard_focusable() || self.is_option()
    }

    pub const fn heading_level(&self) -> u8 {
        self.heading_level
    }

    pub fn set_heading_level(&mut self, level: u8) {
        self.heading_level = level.clamp(1, 6);
    }

    pub(crate) fn is_select_only_combo_box(&self) -> bool {
        self.role == Role::ComboBox
            && matches!(self.selection_data, Some(SelectionData::SelectionGroup(_)))
    }

    pub(crate) fn is_option(&self) -> bool {
        self.role == Role::Option
            || (self.role == Role::ListItem
                && matches!(
                    self.selection_data,
                    Some(SelectionData::SelectionGroupItem(_))
                ))
    }

    pub(crate) fn name_from_contents(&self) -> bool {
        self.role.name_from_contents() || self.is_option()
    }

    pub fn tooltip(&self) -> &str {
        &self.tooltip
    }

    pub fn set_tooltip(&mut self, tooltip: impl Into<SmolStr>) {
        self.tooltip = tooltip.into();
    }

    /// Returns the current value represented by this node.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Sets the current value represented by this node.
    pub fn set_value(&mut self, value: impl Into<String>) {
        self.value = value.into();
    }

    pub(crate) fn replace_value(&mut self, value: String) -> String {
        core::mem::replace(&mut self.value, value)
    }

    pub fn range_value(&self) -> Option<RangeValue> {
        self.range_value.as_deref().copied()
    }

    pub fn set_range_value(&mut self, range: RangeValue) {
        self.set_range_value_with_text(range, None);
    }

    pub fn value_text(&self) -> Option<&str> {
        self.has_value_text.then_some(self.value.as_str())
    }

    pub fn set_range_value_with_text(&mut self, range: RangeValue, text: Option<String>) {
        if !range.is_valid() {
            return;
        }
        if let Some(text) = text.filter(|s| !s.is_empty()) {
            self.value = text;
            self.has_value_text = true;
        } else if self.has_value_text || self.range_value.as_ref().is_none_or(|old| old.value != range.value) {
            self.value = range.value.to_string();
            self.has_value_text = false;
        }
        **self.range_value.get_or_insert_with(|| Box::new(range)) = range;
    }

    /// Sets the supported text selection mode.
    pub fn set_text_supported_text_selection(
        &mut self,
        text_selection_support: SupportedTextSelection,
    ) {
        self.text_selection = text_selection_support;
    }

    /// Returns the supported text selection of this node.
    pub fn supports_text_selection(&self) -> SupportedTextSelection {
        self.text_selection
    }

    /// Sets the node context. This is likely some id or pointer to your UI tree.
    pub fn set_context(&mut self, context: T) {
        self.context = Some(context);
    }

    /// Gets the node context.
    pub fn context(&self) -> Option<&T> {
        self.context.as_ref()
    }

    /// Sets whether this node is a selection group or a selection group item.
    pub fn set_selection_data(&mut self, selection_data: Option<SelectionData>) {
        self.selection_data = selection_data;
    }

    /// Gets this node's selection data.
    pub fn selection_data(&self) -> Option<&SelectionData> {
        self.selection_data.as_ref()
    }

    pub fn scroll_data(&self) -> &ScrollData {
        &self.scroll_data
    }

    pub fn set_scroll_data(&mut self, scroll_data: ScrollData) {
        self.scroll_data = scroll_data;
    }

    /// Gets whether the node is expanded, collapsed, etc.
    pub fn expanded(&self) -> ExpandCollapseState {
        self.expanded
    }

    /// Sets whether the node is expanded, collapsed, etc.
    pub fn set_expanded(&mut self, expanded: ExpandCollapseState) {
        self.expanded = expanded;
    }
}

impl<T: AccessNodeContext> Default for AccessNode<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::AccessNode;
    #[derive(Clone)]
    struct TestContext;

    #[test]
    fn nodes_and_clones_have_unique_ids() {
        let first = AccessNode::<TestContext>::new();
        let second = AccessNode::<TestContext>::new();
        let clone = first.clone();

        assert_ne!(first.id(), second.id());
        assert_ne!(first.id(), clone.id());
        assert_ne!(second.id(), clone.id());
    }

    #[test]
    fn ids_are_unique_across_threads() {
        let first = AccessNode::<TestContext>::new().id();
        let second = std::thread::spawn(|| AccessNode::<TestContext>::new().id())
            .join()
            .unwrap();

        assert_ne!(first, second);
    }
}
