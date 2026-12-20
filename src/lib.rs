//! Native accessibility integration using a retained API.

#![no_std]
extern crate alloc;
#[cfg(target_os = "linux")]
extern crate std;

mod access_node;
mod access_property;
mod access_rect;
mod access_tree;
mod access_window;
mod live_setting;
mod range_value;
mod roles;

mod access_event;
mod error;
mod scroll_data;
mod selection_data;
mod text;

pub mod platforms;
pub mod ExpandCollapseState;

pub use crate::access_event::AccessEvent;
pub use crate::access_node::AccessNode;
pub use crate::access_property::{AccessProperty, AccessPropertyValue};
pub use crate::access_rect::AccessRect;
pub use crate::access_tree::{AccessEventHandler, AccessTree};
pub use crate::access_window::{AccessNodeContext, AccessWindow};
pub use crate::error::IsshoError;
pub use crate::live_setting::LiveSetting;
pub use crate::range_value::RangeValue;
pub use crate::roles::Role;
pub use crate::scroll_data::{ScrollAmount, ScrollContainerData, ScrollData, ScrollEvent};
pub use crate::selection_data::{SelectionData, SelectionGroup, SelectionGroupItem};
pub use crate::text::SupportedTextSelection;

pub use slotmap::DefaultKey as AccessKey;
