//! AT-SPI indexes Unicode scalar values. Issho's text selection events use
//! UTF-16 code units, and Rust string slicing uses byte offsets.
use alloc::{
    boxed::Box,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use atspi_common::{ClipType, CoordType, Granularity, ScrollType};
use std::collections::HashMap;
use unicode_segmentation::UnicodeSegmentation;
use zbus::{fdo, zvariant::OwnedValue};

use super::{
    component::{Destination, extents},
    dispatch::Command,
    model::Node,
    object::{Object, View},
};
use crate::AccessRect;
use core::ops::Range;

/// Optional layout data for an AT-SPI text node. The host can reuse the
/// cluster array across caret moves, scrolling and window movement.
#[derive(Clone, Default, Debug)]
pub struct LinuxTextLayout {
    /// Anchor and caret, in UTF-8 bytes. A collapsed selection is a caret.
    pub selection: (usize, usize),
    /// Physical client coordinates of the text origin, including scrolling.
    pub origin: (f64, f64),
    /// Text clipping rectangle in physical client coordinates. Defaults to
    /// the widget bounds. Scrolling changes the origin, not this rectangle.
    pub viewport: Option<AccessRect>,
    /// Shaped clusters in logical text order. Empty for unmeasured text.
    pub clusters: Arc<[LinuxTextCluster]>,
    /// End-of-document caret relative to the origin. Useful for a trailing
    /// newline or a final run in right-to-left text.
    pub end_caret: Option<AccessRect>,
}

/// One shaped cluster may cover multiple Unicode characters.
#[derive(Clone, Debug, PartialEq)]
pub struct LinuxTextCluster {
    pub bytes: Range<usize>,
    pub line: usize,
    /// Physical coordinates relative to the text origin.
    pub bounds: AccessRect,
}

impl PartialEq for LinuxTextLayout {
    fn eq(&self, other: &Self) -> bool {
        self.selection == other.selection
            && self.origin == other.origin
            && self.viewport == other.viewport
            && self.end_caret == other.end_caret
            && (Arc::ptr_eq(&self.clusters, &other.clusters) || self.clusters == other.clusters)
    }
}

type Segment = (String, i32, i32);
type Attributes = HashMap<String, String>;
type BoundedRange = (i32, i32, String, OwnedValue);

fn slice(text: &str, start: i32, end: i32) -> String {
    let start = start.max(0) as usize;
    let end = if end == -1 {
        usize::MAX
    } else {
        end.max(0) as usize
    };
    text.chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

// Both modern granularities and the older At/Before/After methods partition
// a string into contiguous runs. End boundaries attach separators to the next
// run, start boundaries attach them to the previous run.
fn segment(
    text: &str,
    offset: i32,
    boundary: u32,
    direction: i32,
    layout: Option<&LinuxTextLayout>,
) -> Segment {
    if offset < 0 {
        return (String::new(), 0, 0);
    }
    let len = text.chars().count() as i32;
    let empty_end = (String::new(), len, len);
    if offset > len {
        return empty_end;
    }
    if boundary == 0 {
        let start = offset + direction;
        if start < 0 {
            return (String::new(), 0, 0);
        }
        if start >= len {
            return empty_end;
        }
        return (slice(text, start, start + 1), start, start + 1);
    }
    let mut breaks = Vec::new();
    breaks.push(0);
    match boundary {
        1 | 2 => {
            for (byte, word) in text.unicode_word_indices() {
                breaks.push(if boundary == 1 {
                    byte
                } else {
                    byte + word.len()
                });
            }
        }
        3 | 4 => {
            for (byte, sentence) in text.split_sentence_bound_indices() {
                breaks.push(if boundary == 3 {
                    byte
                } else {
                    byte + sentence.trim_end().len()
                });
            }
        }
        5 | 6 => {
            if let Some(layout) = layout {
                for pair in layout.clusters.windows(2) {
                    let byte = pair[1].bytes.start;
                    if pair[0].line != pair[1].line
                        && let Some(prefix) = text.get(..byte)
                        && !prefix.ends_with(['\r', '\n', '\u{2028}', '\u{2029}'])
                    {
                        breaks.push(byte);
                    }
                }
            }
            for (byte, newline) in text.match_indices(['\r', '\n', '\u{2028}', '\u{2029}']) {
                let next = byte + newline.len();
                if newline == "\r" && text[next..].starts_with('\n') {
                    continue;
                }
                breaks.push(if boundary == 5 {
                    next
                } else if newline == "\n" && text[..byte].ends_with('\r') {
                    byte - 1
                } else {
                    byte
                });
            }
            breaks.sort_unstable();
        }
        _ => return (String::new(), 0, 0),
    }
    breaks.push(text.len());
    breaks.dedup();
    let pos = text
        .char_indices()
        .nth(offset as usize)
        .map_or(text.len(), |(i, _)| i);
    let mut index = breaks.partition_point(|&b| b <= pos) as i32 - 1 + direction;
    if pos == text.len()
        && direction == 0
        && boundary == 5
        && !text.ends_with(['\r', '\n', '\u{2028}', '\u{2029}'])
    {
        index -= 1;
    }
    if index < 0 {
        return (String::new(), 0, 0);
    }
    let Some(&end) = breaks.get(index as usize + 1) else {
        return empty_end;
    };
    let start = breaks[index as usize];
    let part = &text[start..end];
    let first = text[..start].chars().count() as i32;
    (part.into(), first, first + part.chars().count() as i32)
}

impl Node {
    pub fn update_text_layout(
        &mut self,
        layout: Option<LinuxTextLayout>,
        previous: Option<&Node>,
        accepted: Option<(i32, i32)>,
    ) {
        let previous = previous
            .filter(|old| old.text == self.text && old.text_selection == self.text_selection);
        let Some(layout) = layout else {
            // Without a host selection reader, keep only accepted selections
            // on unchanged text.
            if let Some(old) = previous {
                self.caret = accepted.unwrap_or(old.caret);
            }
            return;
        };
        let text = self.content();
        let (anchor, focus) = layout.selection;
        let (Some(start), Some(end)) = (text.get(..anchor), text.get(..focus)) else {
            return;
        };
        let measured = (text.is_empty() && layout.end_caret.is_some())
            || layout
                .clusters
                .last()
                .is_some_and(|cluster| cluster.bytes.end == text.len());
        self.caret = if let Some(old) = previous
            && old
                .layout
                .as_ref()
                .is_some_and(|old| old.selection == layout.selection)
        {
            old.caret
        } else {
            (start.chars().count() as i32, end.chars().count() as i32)
        };
        if measured {
            self.layout = Some(Box::new(layout));
        }
    }

    pub fn text_viewport(&self) -> AccessRect {
        self.layout
            .as_ref()
            .and_then(|layout| layout.viewport)
            .unwrap_or(self.bounds)
    }

    fn content(&self) -> &str {
        self.text.as_deref().unwrap_or_default()
    }

    fn segment(&self, offset: i32, boundary: u32, direction: i32) -> Segment {
        segment(
            self.content(),
            offset,
            boundary,
            direction,
            self.layout.as_deref(),
        )
    }

    fn clusters(
        &self,
        (dx, dy): (f64, f64),
        start: usize,
    ) -> impl Iterator<Item = (Range<usize>, AccessRect)> + '_ {
        self.layout.iter().flat_map(move |layout| {
            let first = layout.clusters.partition_point(|c| c.bytes.end <= start);
            layout.clusters[first..].iter().map(move |c| {
                let mut bounds = c.bounds;
                bounds.x += layout.origin.0 + dx;
                bounds.y += layout.origin.1 + dy;
                (c.bytes.clone(), bounds)
            })
        })
    }

    pub fn range_rect(&self, start: i32, end: i32, offset: (f64, f64)) -> Option<AccessRect> {
        if !self.valid_range(start, end) {
            return None;
        }
        let Some(layout) = self.layout.as_ref() else {
            return Some(AccessRect::new(
                self.bounds.x + offset.0,
                self.bounds.y + offset.1,
                self.bounds.width,
                self.bounds.height,
            ));
        };
        let text = self.content();
        let byte = |pos: i32| {
            text.char_indices()
                .nth(pos as usize)
                .map_or(text.len(), |(n, _)| n)
        };
        // Orca may use a degenerate range for the final character.
        let (start, end) = (byte(start), byte(end.max(start.saturating_add(1))));
        if start == text.len() {
            if let Some(mut caret) = layout.end_caret {
                caret.x += layout.origin.0 + offset.0;
                caret.y += layout.origin.1 + offset.1;
                return Some(caret);
            }
            let (_, mut caret) = self.clusters(offset, text.len().saturating_sub(1)).next()?;
            caret.x += caret.width;
            caret.width = 1.;
            return Some(caret);
        }
        self.clusters(offset, start)
            .take_while(|(bytes, _)| bytes.start < end)
            .map(|(_, rect)| rect)
            .reduce(|a, b| {
                let x = a.x.min(b.x);
                let y = a.y.min(b.y);
                AccessRect::new(
                    x,
                    y,
                    (a.x + a.width).max(b.x + b.width) - x,
                    (a.y + a.height).max(b.y + b.height) - y,
                )
            })
    }

    pub fn utf16_range(&self, start: i32, end: i32) -> Option<Range<u64>> {
        if !self.valid_range(start, end) {
            return None;
        }
        let mut chars = self.content().chars();
        let first = chars
            .by_ref()
            .take(start as usize)
            .map(char::len_utf16)
            .sum::<usize>();
        let len = chars
            .take((end - start) as usize)
            .map(char::len_utf16)
            .sum::<usize>();
        Some(first as u64..(first + len) as u64)
    }

    fn valid_range(&self, start: i32, end: i32) -> bool {
        start >= 0 && start <= end && end as usize <= self.content().chars().count()
    }
}

pub(super) struct Text(pub Object);

impl Text {
    async fn select(&self, view: &View, start: i32, end: i32) -> bool {
        view.valid_range(start, end) && self.0.dispatch(view, Command::SelectText(start, end)).await
    }
}

#[zbus::interface(name = "org.a11y.atspi.Text")]
impl Text {
    #[zbus(property)]
    fn character_count(&self) -> fdo::Result<i32> {
        Ok(self.0.read()?.content().chars().count() as i32)
    }

    #[zbus(property)]
    fn caret_offset(&self) -> fdo::Result<i32> {
        Ok(self.0.read()?.caret.1)
    }

    fn get_text(&self, start: i32, end: i32) -> fdo::Result<String> {
        Ok(slice(self.0.read()?.content(), start, end))
    }

    fn get_character_at_offset(&self, offset: i32) -> fdo::Result<i32> {
        Ok(self
            .0
            .read()?
            .content()
            .chars()
            .nth(offset as usize)
            .map_or(0, |c| c as i32))
    }

    fn get_string_at_offset(
        &self,
        offset: i32,
        granularity: Granularity,
    ) -> fdo::Result<(String, i32, i32)> {
        let boundary = match granularity {
            Granularity::Char => 0,
            Granularity::Word => 1,
            Granularity::Sentence => 3,
            Granularity::Line => 5,
            Granularity::Paragraph => {
                return Ok(segment(self.0.read()?.content(), offset, 5, 0, None));
            }
        };
        self.get_text_at_offset(offset, boundary)
    }

    fn get_text_at_offset(&self, offset: i32, boundary: u32) -> fdo::Result<(String, i32, i32)> {
        Ok(self.0.read()?.segment(offset, boundary, 0))
    }

    fn get_text_before_offset(
        &self,
        offset: i32,
        boundary: u32,
    ) -> fdo::Result<(String, i32, i32)> {
        Ok(self.0.read()?.segment(offset, boundary, -1))
    }

    fn get_text_after_offset(&self, offset: i32, boundary: u32) -> fdo::Result<(String, i32, i32)> {
        Ok(self.0.read()?.segment(offset, boundary, 1))
    }

    // Issho currently exposes plain text without style runs.
    fn get_attribute_value(&self, _offset: i32, _name: &str) -> &'static str {
        ""
    }

    fn get_attributes(&self, _offset: i32) -> fdo::Result<(Attributes, i32, i32)> {
        Ok((Attributes::new(), 0, self.character_count()?))
    }

    fn get_attribute_run(
        &self,
        offset: i32,
        _defaults: bool,
    ) -> fdo::Result<(Attributes, i32, i32)> {
        self.get_attributes(offset)
    }

    fn get_default_attributes(&self) -> Attributes {
        Attributes::new()
    }

    fn get_default_attribute_set(&self) -> Attributes {
        Attributes::new()
    }

    fn get_character_extents(
        &self,
        offset: i32,
        coord: CoordType,
    ) -> fdo::Result<(i32, i32, i32, i32)> {
        self.get_range_extents(offset, offset, coord)
    }

    fn get_range_extents(
        &self,
        start: i32,
        end: i32,
        coord: CoordType,
    ) -> fdo::Result<(i32, i32, i32, i32)> {
        let view = self.0.read()?;
        Ok(view
            .range_rect(start, end, view.offset(coord))
            .map(extents)
            .unwrap_or_default())
    }

    fn get_offset_at_point(&self, x: i32, y: i32, coord: CoordType) -> fdo::Result<i32> {
        let view = self.0.read()?;
        let (x, y) = view.point(coord, x, y);
        if view.content().is_empty() || !view.text_viewport().contains(x, y) {
            return Ok(-1);
        }
        if view.layout.is_none() {
            return Ok(0);
        }
        Ok(view
            .clusters((0., 0.), 0)
            .find(|(_, rect)| rect.contains(x, y))
            .and_then(|(bytes, _)| view.content().get(..bytes.start))
            .map_or(-1, |prefix| prefix.chars().count() as i32))
    }

    #[allow(clippy::too_many_arguments)]
    fn get_bounded_ranges(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        coord: CoordType,
        x_clip: ClipType,
        y_clip: ClipType,
    ) -> fdo::Result<Vec<BoundedRange>> {
        let view = self.0.read()?;
        let inside = |pos: i32, size: i32, start: i32, span: i32, clip: ClipType| {
            let end = start.saturating_add(span);
            let far = pos.saturating_add(size);
            size > 0
                && span > 0
                && pos < end
                && far > start
                && (pos >= start || !matches!(clip, ClipType::Min | ClipType::Both))
                && (far <= end || !matches!(clip, ClipType::Max | ClipType::Both))
        };
        let in_bounds = |rect| {
            let (left, top, w, h) = extents(rect);
            inside(left, w, x, width, x_clip) && inside(top, h, y, height, y_clip)
        };
        let text = view.content();
        let mut ranges: Vec<Range<usize>> = Vec::new();
        if view.layout.is_none() && !text.is_empty() && in_bounds(view.rect(coord)) {
            ranges.push(0..text.len());
        }
        for (bytes, _) in view
            .clusters(view.offset(coord), 0)
            .filter(|(_, rect)| in_bounds(*rect))
        {
            if let Some(previous) = ranges.last_mut()
                && previous.end == bytes.start
            {
                previous.end = bytes.end;
            } else {
                ranges.push(bytes);
            }
        }
        let mut result = Vec::new();
        for bytes in ranges {
            if let Some(part) = text.get(bytes.clone()) {
                let start = text[..bytes.start].chars().count() as i32;
                result.push((
                    start,
                    start + part.chars().count() as i32,
                    part.into(),
                    0u32.into(),
                ));
            }
        }
        Ok(result)
    }

    fn get_n_selections(&self) -> fdo::Result<i32> {
        let (anchor, focus) = self.0.read()?.caret;
        Ok(i32::from(anchor != focus))
    }

    fn get_selection(&self, index: i32) -> fdo::Result<(i32, i32)> {
        let (anchor, focus) = self.0.read()?.caret;
        Ok(if index == 0 && anchor != focus {
            (anchor.min(focus), anchor.max(focus))
        } else {
            (-1, -1)
        })
    }

    async fn set_caret_offset(&self, offset: i32) -> fdo::Result<bool> {
        Ok(self.select(&self.0.read()?, offset, offset).await)
    }

    async fn add_selection(&self, start: i32, end: i32) -> fdo::Result<bool> {
        let view = self.0.read()?;
        Ok(view.caret.0 == view.caret.1 && self.select(&view, start, end).await)
    }

    async fn set_selection(&self, index: i32, start: i32, end: i32) -> fdo::Result<bool> {
        Ok(index == 0 && self.select(&self.0.read()?, start, end).await)
    }

    async fn remove_selection(&self, index: i32) -> fdo::Result<bool> {
        let view = self.0.read()?;
        let (anchor, focus) = view.caret;
        Ok(index == 0 && anchor != focus && self.select(&view, focus, focus).await)
    }

    async fn scroll_substring_to(
        &self,
        start: i32,
        end: i32,
        kind: ScrollType,
    ) -> fdo::Result<bool> {
        let view = self.0.read()?;
        Ok(self
            .0
            .dispatch(
                &view,
                Command::ScrollTo(Destination::Align(kind), Some((start, end))),
            )
            .await)
    }

    async fn scroll_substring_to_point(
        &self,
        start: i32,
        end: i32,
        coord: CoordType,
        x: i32,
        y: i32,
    ) -> fdo::Result<bool> {
        let view = self.0.read()?;
        Ok(self
            .0
            .dispatch(
                &view,
                Command::ScrollTo(Destination::Point(coord, x, y), Some((start, end))),
            )
            .await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_and_sentence_boundaries_use_character_offsets() {
        let text = "a\u{301} cat. Dog!";
        assert_eq!(segment(text, 1, 1, 0, None), ("a\u{301} ".into(), 0, 3));
        assert_eq!(segment(text, 0, 1, 1, None), ("cat. ".into(), 3, 8));
        assert_eq!(
            segment(text, 9, 3, -1, None),
            ("a\u{301} cat. ".into(), 0, 8)
        );
        assert_eq!(slice(text, 3, -1), "cat. Dog!");
        assert_eq!(slice(text, 3, 1), "");
    }

    #[test]
    fn crlf_is_one_break_and_final_newline_has_a_blank_line() {
        let text = "猫\r\n😀\n";
        assert_eq!(segment(text, 1, 5, 0, None), ("猫\r\n".into(), 0, 3));
        assert_eq!(segment(text, 3, 6, 0, None), ("\r\n😀".into(), 1, 4));
        assert_eq!(segment(text, 5, 5, 0, None), ("".into(), 5, 5));
        assert_eq!(segment(text, 5, 5, -1, None), ("😀\n".into(), 3, 5));
        assert_eq!(segment("end", 3, 5, 0, None), ("end".into(), 0, 3));
    }
}
