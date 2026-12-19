use crate::{
    AccessEvent, AccessKey, RangeValue, Role, ScrollAmount, ScrollData, ScrollEvent,
    SupportedTextSelection,
};

pub(super) struct NodeState {
    pub(super) id: u64,
    pub(super) role: Role,
    pub(super) heading_level: u8,
    pub(super) expanded: Option<bool>,
    pub(super) enabled: bool,
    pub(super) keyboard_focusable: bool,
    pub(super) selected: Option<bool>,
    pub(super) selection_group: Option<crate::SelectionGroup>,
    pub(super) checked: bool,
    pub(super) range_value: Option<RangeValue>,
    pub(super) has_value_text: bool,
    pub(super) text_selection: SupportedTextSelection,
    pub(super) scroll: ScrollData,
}

impl NodeState {
    pub(super) fn writable_range(&self) -> Option<RangeValue> {
        self.range_value
            .filter(|range| self.enabled && !range.read_only && range.minimum < range.maximum)
    }

    pub(super) fn set_range_event(&self, value: f64) -> Option<AccessEvent> {
        let range = self.writable_range()?;
        (value.is_finite()
            && (range.minimum..=range.maximum).contains(&value)
            && value != range.value)
            .then_some(AccessEvent::SetRangeValue(value))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Axis {
    Horizontal,
    Vertical,
}

impl Axis {
    pub(super) fn position(self, data: crate::ScrollContainerData) -> Option<f64> {
        match self {
            Self::Horizontal => data.horizontal_percentage,
            Self::Vertical => data.vertical_percentage,
        }
    }

    pub(super) fn preferred(data: crate::ScrollContainerData) -> Option<Self> {
        [Self::Vertical, Self::Horizontal]
            .into_iter()
            .find(|axis| axis.position(data).is_some())
    }

    pub(super) fn event(self, amount: ScrollAmount) -> AccessEvent {
        AccessEvent::Scroll(ScrollEvent {
            horizontal: if self == Self::Horizontal {
                amount
            } else {
                ScrollAmount::NoChange
            },
            vertical: if self == Self::Vertical {
                amount
            } else {
                ScrollAmount::NoChange
            },
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum ElementKind {
    Node,
    ScrollBar(Axis),
}

impl ElementKind {
    pub(super) fn axis(self) -> Option<Axis> {
        match self {
            Self::Node => None,
            Self::ScrollBar(axis) => Some(axis),
        }
    }

    pub(super) fn is_node(self) -> bool {
        matches!(self, Self::Node)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct ElementId {
    pub(super) key: AccessKey,
    pub(super) kind: ElementKind,
}
