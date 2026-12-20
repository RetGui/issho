//! Geometry is retained in physical, client-relative coordinates.
use super::{
    dispatch::Command,
    model::{Node, Snapshot},
    object::{Object, View},
};
use crate::{AccessEvent, AccessRect, ScrollAmount, ScrollData, ScrollEvent};
use alloc::boxed::Box;
use atspi_common::{CoordType, Layer, ObjectRefOwned, Role, ScrollType, State};
use zbus::fdo;

pub(super) type Rect = (i32, i32, i32, i32);

pub(super) fn extents(rect: AccessRect) -> Rect {
    // Round outwards, so a fractional edge never clips part of the control.
    let x = rect.x.floor() as i32;
    let y = rect.y.floor() as i32;
    let width = if rect.width > 0.0 {
        ((rect.x + rect.width).ceil() as i32).saturating_sub(x)
    } else {
        0
    };
    let height = if rect.height > 0.0 {
        ((rect.y + rect.height).ceil() as i32).saturating_sub(y)
    } else {
        0
    };
    (x, y, width, height)
}

impl Node {
    fn translation(&self, snapshot: &Snapshot, coord: CoordType) -> (f64, f64) {
        match coord {
            CoordType::Screen => (self.origin.0.into(), self.origin.1.into()),
            CoordType::Window => (0., 0.),
            CoordType::Parent => self.parent.map_or((0., 0.), |parent| {
                let bounds = snapshot.nodes[parent].bounds;
                (-bounds.x, -bounds.y)
            }),
        }
    }
}
impl View {
    pub fn offset(&self, coord: CoordType) -> (f64, f64) {
        self.translation(&self.tree.snapshot, coord)
    }

    pub fn rect(&self, coord: CoordType) -> AccessRect {
        let (dx, dy) = self.offset(coord);
        AccessRect::new(
            self.bounds.x + dx,
            self.bounds.y + dy,
            self.bounds.width,
            self.bounds.height,
        )
    }

    pub fn point(&self, coord: CoordType, x: i32, y: i32) -> (f64, f64) {
        let (dx, dy) = self.offset(coord);
        (f64::from(x) - dx, f64::from(y) - dy)
    }
}

impl Snapshot {
    fn hit(&self, index: usize, x: f64, y: f64) -> Option<&Node> {
        let node = &self.nodes[index];
        if !node.bounds.contains(x, y) {
            return None;
        }
        node.children
            .iter()
            .rev()
            .find_map(|&child| self.hit(child, x, y))
            .or(Some(node))
    }

    pub fn at_point(&self, index: usize, x: f64, y: f64) -> Option<&Node> {
        let node = &self.nodes[index];
        // Match AccessTree::element_from_point: an expanded dropdown can
        // paint above its siblings and outside the bounds of the owner.
        if node.parent.is_none()
            && node.bounds.contains(x, y)
            && let Some(focus) = self
                .nodes
                .iter()
                .find(|n| n.root == node.key && n.states.contains(State::Focused))
        {
            let combo = if focus.role == Role::ComboBox {
                Some(focus)
            } else if focus.role == Role::ListItem {
                focus.parent.map(|i| &self.nodes[i])
            } else {
                None
            };
            if let Some(combo) = combo
                && combo.role == Role::ComboBox
                && combo.members.is_some()
                && combo.states.contains(State::Expanded)
                && let Some(hit) = combo
                    .children
                    .iter()
                    .rev()
                    .find_map(|&child| self.hit(child, x, y))
            {
                return Some(hit);
            }
        }
        self.hit(index, x, y)
    }
}

// Return the movement after clamping so an outer viewport can reveal the
// same range without waiting for a layout pass between scrolls.
fn scroll_axis(percent: Option<f64>, size: f64, viewport: f64, delta: f64) -> (ScrollAmount, f64) {
    let Some(percent) = percent else {
        return (ScrollAmount::NoChange, 0.);
    };
    if !(0.0..100.0).contains(&size) || size == 0.0 || viewport <= 0.0 || delta == 0.0 {
        return (ScrollAmount::NoChange, 0.);
    }
    let distance = viewport * (100.0 - size) / size;
    let target = percent + 100.0 * delta / distance;
    // Layout engines often retain f32 percentages. A tiny residual at either
    // endpoint can move a floor-rounded character rectangle by a full pixel.
    let tolerance = (100.0 * f64::from(f32::EPSILON)).min(50.0 / distance);
    let target = if target <= tolerance {
        0.0
    } else if target >= 100.0 - tolerance {
        100.0
    } else {
        target
    };
    (
        ScrollAmount::GoToPercentage(target),
        (target - percent) * distance / 100.,
    )
}

/// An object scrolls in its parent. A text range may also scroll in the
/// text widget itself. All targets are in physical window coordinates.
pub(super) enum Destination {
    Align(ScrollType),
    Point(CoordType, i32, i32),
}

impl Destination {
    fn position(
        &self,
        rect: AccessRect,
        viewport: AccessRect,
        source: &Node,
        snapshot: &Snapshot,
    ) -> (f64, f64) {
        use ScrollType::*;
        let kind = match *self {
            Self::Point(coord, x, y) => {
                let (dx, dy) = source.translation(snapshot, coord);
                return (f64::from(x) - dx, f64::from(y) - dy);
            }
            Self::Align(kind) => kind,
        };
        let right = viewport.x + viewport.width - rect.width;
        let bottom = viewport.y + viewport.height - rect.height;
        let x = match kind {
            TopLeft | LeftEdge => viewport.x,
            BottomRight | RightEdge => right,
            Anywhere => rect.x.clamp(viewport.x.min(right), viewport.x.max(right)),
            _ => rect.x,
        };
        let y = match kind {
            TopLeft | TopEdge => viewport.y,
            BottomRight | BottomEdge => bottom,
            Anywhere => rect.y.clamp(viewport.y.min(bottom), viewport.y.max(bottom)),
            _ => rect.y,
        };
        (x, y)
    }
}

impl Node {
    // Recompute the scroll container and percentages on the UI thread. The
    // original widget may have moved since the AT-SPI client queried it.
    pub fn scroll_to(
        &self,
        snapshot: &Snapshot,
        dest: Destination,
        range: Option<(i32, i32)>,
        mut send: impl FnMut(&Node, AccessEvent) -> bool,
    ) -> bool {
        let mut rect = match range {
            Some((start, end)) => {
                let Some(rect) = self.range_rect(start, end, (0., 0.)) else {
                    return false;
                };
                rect
            }
            None => self.bounds,
        };
        let measured = range.is_some() && self.layout.is_some();
        let anywhere = matches!(dest, Destination::Align(ScrollType::Anywhere));
        if !measured && anywhere {
            return send(self, AccessEvent::ScrollIntoView);
        }
        let containers = core::iter::successors(Some(self), |node| {
            node.parent.map(|index| &snapshot.nodes[index])
        })
        .skip(usize::from(!measured))
        .filter_map(|node| {
            let ScrollData::ScrollContainer(scroll) = node.scroll else {
                return None;
            };
            let viewport = if node.key == self.key {
                node.text_viewport()
            } else {
                node.bounds
            };
            Some((node, scroll, viewport))
        });
        // Orca can request the whole suffix of a document. Keep its first
        // character visible through every viewport if the range will not fit.
        if anywhere
            && let Some((start, _)) = range
            && containers
                .clone()
                .any(|(_, _, v)| rect.height > v.height || rect.width > v.width)
        {
            rect = self.range_rect(start, start, (0., 0.)).unwrap_or(rect);
        }
        for (node, scroll, viewport) in containers {
            // Scroll percentages are relative to the full widget, even when
            // the text is clipped to a smaller area inside its padding.
            let (x, y) = dest.position(rect, viewport, self, snapshot);
            let (horizontal, dx) = scroll_axis(
                scroll.horizontal_percentage,
                scroll.horizontal_size,
                node.bounds.width,
                rect.x - x,
            );
            let (vertical, dy) = scroll_axis(
                scroll.vertical_percentage,
                scroll.vertical_size,
                node.bounds.height,
                rect.y - y,
            );
            if horizontal == ScrollAmount::NoChange && vertical == ScrollAmount::NoChange {
                continue;
            }
            if !send(
                node,
                AccessEvent::Scroll(ScrollEvent {
                    horizontal,
                    vertical,
                }),
            ) {
                return false;
            }
            if !anywhere {
                return true;
            }
            rect.x -= dx;
            rect.y -= dy;
        }
        match dest {
            // Scrolling the whole widget can hide an already visible substring.
            Destination::Align(_) if measured => true,
            Destination::Align(_) => send(self, AccessEvent::ScrollIntoView),
            Destination::Point(..) => {
                dest.position(rect, self.bounds, self, snapshot) == (rect.x, rect.y)
            }
        }
    }
}

pub(super) struct Component(pub Object);

#[zbus::interface(name = "org.a11y.atspi.Component")]
impl Component {
    fn contains(&self, x: i32, y: i32, coord: CoordType) -> fdo::Result<bool> {
        Ok(self.0.read()?.rect(coord).contains(x.into(), y.into()))
    }

    fn get_accessible_at_point(
        &self,
        x: i32,
        y: i32,
        coord: CoordType,
    ) -> fdo::Result<(ObjectRefOwned,)> {
        let node = self.0.read()?;
        let (x, y) = node.point(coord, x, y);
        Ok((node
            .tree
            .snapshot
            .at_point(node.index, x, y)
            .map(|hit| node.tree.object(hit.key))
            .unwrap_or_default(),))
    }

    fn get_extents(&self, coord: CoordType) -> fdo::Result<(Rect,)> {
        Ok((extents(self.0.read()?.rect(coord)),))
    }

    fn get_position(&self, coord: CoordType) -> fdo::Result<(i32, i32)> {
        let (x, y, _, _) = extents(self.0.read()?.rect(coord));
        Ok((x, y))
    }

    fn get_size(&self) -> fdo::Result<(i32, i32)> {
        let (_, _, w, h) = extents(self.0.read()?.bounds);
        Ok((w, h))
    }

    fn get_layer(&self) -> fdo::Result<Layer> {
        let node = self.0.read()?;
        Ok(if node.parent.is_none() {
            Layer::Window
        } else if node
            .parent
            .is_some_and(|p| node.tree.snapshot.nodes[p].role == Role::ComboBox)
        {
            Layer::Popup
        } else {
            Layer::Widget
        })
    }

    #[zbus(name = "GetMDIZOrder")]
    fn get_mdi_z_order(&self) -> i16 {
        -1
    }
    fn get_alpha(&self) -> f64 {
        1.0
    }

    async fn grab_focus(&self) -> fdo::Result<bool> {
        let view = self.0.read()?;
        Ok(self
            .0
            .dispatch(&view, Command::Event(AccessEvent::Focus))
            .await)
    }

    // Issho's layout is owned by the host.
    fn set_extents(&self, _x: i32, _y: i32, _width: i32, _height: i32, _coord: CoordType) -> bool {
        false
    }
    fn set_position(&self, _x: i32, _y: i32, _coord: CoordType) -> bool {
        false
    }
    fn set_size(&self, _width: i32, _height: i32) -> bool {
        false
    }

    async fn scroll_to(&self, kind: ScrollType) -> fdo::Result<bool> {
        let view = self.0.read()?;
        Ok(self
            .0
            .dispatch(&view, Command::ScrollTo(Destination::Align(kind), None))
            .await)
    }

    async fn scroll_to_point(&self, coord: CoordType, x: i32, y: i32) -> fdo::Result<bool> {
        let view = self.0.read()?;
        Ok(self
            .0
            .dispatch(
                &view,
                Command::ScrollTo(Destination::Point(coord, x, y), None),
            )
            .await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_position_round_trips_to_the_viewport_edge() {
        let size = 61.58599_f32 as f64;
        let percent = 98.12331_f32 as f64;
        assert_eq!(
            scroll_axis(Some(percent), size, 598., -365.99994_f32 as f64).0,
            ScrollAmount::GoToPercentage(0.)
        );
        assert_eq!(
            scroll_axis(None, size, 598., 10.),
            (ScrollAmount::NoChange, 0.)
        );
    }
}
