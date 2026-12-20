//! AT-SPI Action and numeric Value. The UI remains authoritative after a write.
use alloc::string::ToString;
use alloc::{boxed::Box, string::String, vec::Vec};
use smallvec::SmallVec;
use zbus::fdo;

use super::{dispatch::Command, object::Object};
use crate::{
    AccessEvent, AccessNode, AccessNodeContext,
    ExpandCollapseState::ExpandCollapseState as Expansion, RangeValue, Role, ScrollAmount,
    ScrollData, ScrollEvent,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Invoke,
    Toggle,
    Select,
    Expand,
    Collapse,
    Scroll(&'static str, ScrollEvent),
}

impl Action {
    pub fn for_node<U: AccessNodeContext>(
        node: &AccessNode<U>,
        selection_item: bool,
    ) -> SmallVec<[Self; 1]> {
        let mut actions = SmallVec::new();
        match node.role() {
            Role::Button | Role::Link | Role::Option | Role::GridCell => actions.push(Self::Invoke),
            Role::CheckBox => actions.push(Self::Toggle),
            _ => {}
        }
        if selection_item {
            actions.push(Self::Select);
        }
        match node.expanded() {
            Expansion::Collapsed => actions.push(Self::Expand),
            Expansion::Expanded => actions.push(Self::Collapse),
            Expansion::PartiallyExpanded => actions.extend([Self::Expand, Self::Collapse]),
            Expansion::LeafNode => {}
        }
        if let ScrollData::ScrollContainer(scroll) = node.scroll_data() {
            use ScrollAmount::*;
            if scroll.vertical_percentage.is_some() {
                for (name, vertical) in [
                    ("scroll up", SmallDecrement),
                    ("scroll down", SmallIncrement),
                    ("page up", LargeDecrement),
                    ("page down", LargeIncrement),
                    ("scroll to top", GoToPercentage(0.)),
                    ("scroll to bottom", GoToPercentage(100.)),
                ] {
                    actions.push(Self::Scroll(
                        name,
                        ScrollEvent {
                            horizontal: NoChange,
                            vertical,
                        },
                    ));
                }
            }
            if scroll.horizontal_percentage.is_some() {
                for (name, horizontal) in [
                    ("scroll left", SmallDecrement),
                    ("scroll right", SmallIncrement),
                    ("page left", LargeDecrement),
                    ("page right", LargeIncrement),
                    ("scroll to left", GoToPercentage(0.)),
                    ("scroll to right", GoToPercentage(100.)),
                ] {
                    actions.push(Self::Scroll(
                        name,
                        ScrollEvent {
                            horizontal,
                            vertical: NoChange,
                        },
                    ));
                }
            }
        }
        actions
    }

    fn name(self) -> &'static str {
        match self {
            Self::Invoke => "click",
            Self::Toggle => "toggle",
            Self::Select => "select",
            Self::Expand => "expand",
            Self::Collapse => "collapse",
            Self::Scroll(name, _) => name,
        }
    }

    fn event(self) -> AccessEvent {
        match self {
            Self::Invoke => AccessEvent::Invoke,
            Self::Toggle => AccessEvent::Toggle,
            Self::Select => AccessEvent::Select,
            Self::Expand => AccessEvent::Expand,
            Self::Collapse => AccessEvent::Collapse,
            Self::Scroll(_, event) => AccessEvent::Scroll(event),
        }
    }

    pub fn matches(self, event: &AccessEvent) -> bool {
        matches!(
            (self, event),
            (Self::Invoke, AccessEvent::Invoke)
                | (Self::Toggle, AccessEvent::Toggle)
                | (Self::Expand, AccessEvent::Expand)
                | (Self::Collapse, AccessEvent::Collapse)
        )
    }
}

pub(super) struct Actions(pub Object);

impl Actions {
    fn name(&self, index: i32) -> fdo::Result<&'static str> {
        self.0
            .read()?
            .actions
            .get(index as usize)
            .map(|action| action.name())
            .ok_or_else(|| fdo::Error::InvalidArgs("Invalid action index".into()))
    }
}

#[zbus::interface(name = "org.a11y.atspi.Action")]
impl Actions {
    #[zbus(property)]
    fn n_actions(&self) -> fdo::Result<i32> {
        Ok(self.0.read()?.actions.len() as i32)
    }

    fn get_name(&self, index: i32) -> fdo::Result<&'static str> {
        self.name(index)
    }
    fn get_localized_name(&self, index: i32) -> fdo::Result<&'static str> {
        self.name(index)
    }
    fn get_description(&self, index: i32) -> fdo::Result<&'static str> {
        self.name(index)
    }
    fn get_key_binding(&self, index: i32) -> fdo::Result<&'static str> {
        self.name(index).map(|_| "")
    }

    fn get_actions(&self) -> fdo::Result<Vec<(&'static str, &'static str, &'static str)>> {
        Ok(self
            .0
            .read()?
            .actions
            .iter()
            .map(|action| (action.name(), action.name(), ""))
            .collect())
    }

    async fn do_action(&self, index: i32) -> fdo::Result<bool> {
        let node = self.0.read()?;
        let Some(action) = node.actions.get(index as usize) else {
            return Ok(false);
        };
        Ok(self.0.dispatch(&node, Command::Event(action.event())).await)
    }
}

pub(super) struct Value(pub Object);

impl Value {
    fn range(&self) -> fdo::Result<RangeValue> {
        self.0
            .read()?
            .range
            .ok_or_else(|| fdo::Error::UnknownInterface("Control has no range".into()))
    }
}

#[zbus::interface(name = "org.a11y.atspi.Value")]
impl Value {
    #[zbus(property)]
    fn minimum_value(&self) -> fdo::Result<f64> {
        Ok(self.range()?.minimum)
    }
    #[zbus(property)]
    fn maximum_value(&self) -> fdo::Result<f64> {
        Ok(self.range()?.maximum)
    }
    #[zbus(property)]
    fn minimum_increment(&self) -> fdo::Result<f64> {
        Ok(self.range()?.small_change)
    }
    #[zbus(property(emits_changed_signal = "invalidates"))]
    fn current_value(&self) -> fdo::Result<f64> {
        Ok(self.range()?.value)
    }
    #[zbus(property)]
    async fn set_current_value(&self, value: f64) -> fdo::Result<()> {
        let node = self.0.read()?;
        let range = self.range()?;
        if range.read_only || !node.states.contains(atspi_common::State::Enabled) {
            return Err(fdo::Error::PropertyReadOnly(
                "Control is disabled or read-only".into(),
            ));
        }
        if !value.is_finite() || !(range.minimum..=range.maximum).contains(&value) {
            return Err(fdo::Error::InvalidArgs("Value outside range".into()));
        }
        // zbus holds the object-server root read lock during Properties.Set.
        // An action can add/remove interfaces. Wait for the UI acknowledgement
        // only, then let publication acquire that lock and signal the result.
        let Some(dispatcher) = &self.0.dispatcher else {
            return Err(fdo::Error::NotSupported("No UI event loop".into()));
        };
        if !matches!(
            dispatcher
                .request(&node, Command::Event(AccessEvent::SetRangeValue(value)))
                .await,
            Some((true, _))
        ) {
            return Err(fdo::Error::Failed("Value change was not accepted".into()));
        }
        Ok(())
    }

    #[zbus(property)]
    fn text(&self) -> fdo::Result<String> {
        Ok(self
            .0
            .read()?
            .attributes
            .get("valuetext")
            .cloned()
            .unwrap_or_default())
    }
}
