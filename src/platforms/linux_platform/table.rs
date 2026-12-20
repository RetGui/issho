//! Calendar rows and column headers use the same grid as UI Automation.
use super::{
    model::Node,
    object::{Object, View},
};
use crate::{AccessKey, platforms::calendar::CalendarGrid};
use alloc::string::ToString;
use alloc::{boxed::Box, string::String, vec::Vec};
use atspi_common::ObjectRefOwned;
use zbus::fdo;

pub(super) struct Table(pub Object);

impl View {
    fn calendar(&self) -> fdo::Result<&CalendarGrid> {
        self.grid
            .as_deref()
            .ok_or_else(|| fdo::Error::UnknownInterface("No calendar grid".into()))
    }
    pub fn at(&self, row: i32, col: i32) -> Option<AccessKey> {
        self.grid
            .as_ref()?
            .rows
            .get(row as usize)?
            .get(col as usize)
            .copied()
    }
    pub fn position(&self, index: i32) -> Option<(i32, i32)> {
        let columns = self.grid.as_ref()?.column_count() as i32;
        if index < 0 || columns == 0 {
            return None;
        }
        let (row, col) = (index / columns, index % columns);
        self.at(row, col).map(|_| (row, col))
    }
    fn header(&self, col: i32) -> Option<AccessKey> {
        self.grid.as_ref()?.headers.get(col as usize).copied()
    }
    fn cell_selected(&self, row: i32, col: i32) -> bool {
        self.at(row, col)
            .and_then(|key| self.tree.snapshot.node(key))
            .is_some_and(Node::selected)
    }
}

#[zbus::interface(name = "org.a11y.atspi.Table")]
impl Table {
    #[zbus(property)]
    fn n_rows(&self) -> fdo::Result<i32> {
        Ok(self.0.read()?.calendar()?.rows.len() as i32)
    }
    #[zbus(property)]
    fn n_columns(&self) -> fdo::Result<i32> {
        Ok(self.0.read()?.calendar()?.column_count() as i32)
    }
    #[zbus(property)]
    fn caption(&self) -> ObjectRefOwned {
        ObjectRefOwned::default()
    }
    #[zbus(property)]
    fn summary(&self) -> ObjectRefOwned {
        ObjectRefOwned::default()
    }

    fn get_accessible_at(&self, row: i32, column: i32) -> fdo::Result<(ObjectRefOwned,)> {
        let view = self.0.read()?;
        Ok((view
            .at(row, column)
            .map(|key| view.tree.object(key))
            .unwrap_or_default(),))
    }
    fn get_index_at(&self, row: i32, column: i32) -> fdo::Result<i32> {
        let view = self.0.read()?;
        if view.at(row, column).is_none() {
            return Ok(-1);
        }
        Ok(row * (view.calendar()?.column_count() as i32) + column)
    }
    fn get_row_at_index(&self, index: i32) -> fdo::Result<i32> {
        Ok(self.0.read()?.position(index).map_or(-1, |p| p.0))
    }
    fn get_column_at_index(&self, index: i32) -> fdo::Result<i32> {
        Ok(self.0.read()?.position(index).map_or(-1, |p| p.1))
    }
    fn get_row_description(&self, _row: i32) -> &str {
        ""
    }
    fn get_column_description(&self, column: i32) -> fdo::Result<String> {
        let view = self.0.read()?;
        Ok(view
            .header(column)
            .and_then(|key| view.tree.snapshot.node(key))
            .map(|n| n.name.clone())
            .unwrap_or_default())
    }
    fn get_row_extent_at(&self, row: i32, column: i32) -> fdo::Result<i32> {
        Ok(i32::from(self.0.read()?.at(row, column).is_some()))
    }
    fn get_column_extent_at(&self, row: i32, column: i32) -> fdo::Result<i32> {
        self.get_row_extent_at(row, column)
    }
    fn get_row_header(&self, _row: i32) -> (ObjectRefOwned,) {
        (ObjectRefOwned::default(),)
    }
    fn get_column_header(&self, column: i32) -> fdo::Result<(ObjectRefOwned,)> {
        let view = self.0.read()?;
        Ok((view
            .header(column)
            .map(|key| view.tree.object(key))
            .unwrap_or_default(),))
    }

    fn is_selected(&self, row: i32, column: i32) -> fdo::Result<bool> {
        Ok(self.0.read()?.cell_selected(row, column))
    }

    fn get_row_column_extents_at_index(
        &self,
        index: i32,
    ) -> fdo::Result<(bool, i32, i32, i32, i32, bool)> {
        let view = self.0.read()?;
        let Some((row, col)) = view.position(index) else {
            return Ok((false, -1, -1, 0, 0, false));
        };
        Ok((true, row, col, 1, 1, view.cell_selected(row, col)))
    }

    // Calendar selection operates on days, never on entire rows or columns.
    #[zbus(property)]
    fn n_selected_rows(&self) -> i32 {
        0
    }
    #[zbus(property)]
    fn n_selected_columns(&self) -> i32 {
        0
    }
    fn get_selected_rows(&self) -> Vec<i32> {
        Vec::new()
    }
    fn get_selected_columns(&self) -> Vec<i32> {
        Vec::new()
    }
    fn is_row_selected(&self, _row: i32) -> bool {
        false
    }
    fn is_column_selected(&self, _column: i32) -> bool {
        false
    }
    fn add_row_selection(&self, _row: i32) -> bool {
        false
    }
    fn add_column_selection(&self, _column: i32) -> bool {
        false
    }
    fn remove_row_selection(&self, _row: i32) -> bool {
        false
    }
    fn remove_column_selection(&self, _column: i32) -> bool {
        false
    }
}

pub(super) struct TableCell(pub Object);

impl TableCell {
    fn data(&self) -> fdo::Result<(View, AccessKey, i32, i32)> {
        let view = self.0.read()?;
        let (table, row, col) = view
            .cell
            .ok_or_else(|| fdo::Error::UnknownInterface("No table cell".into()))?;
        Ok((view, table, row as i32, col as i32))
    }
}

#[zbus::interface(name = "org.a11y.atspi.TableCell")]
impl TableCell {
    #[zbus(property)]
    fn column_span(&self) -> i32 {
        1
    }
    #[zbus(property)]
    fn row_span(&self) -> i32 {
        1
    }
    #[zbus(property)]
    fn position(&self) -> fdo::Result<(i32, i32)> {
        let (_, _, row, col) = self.data()?;
        Ok((row, col))
    }
    #[zbus(property)]
    fn table(&self) -> fdo::Result<ObjectRefOwned> {
        let (view, key, _, _) = self.data()?;
        Ok(view.tree.object(key))
    }

    // libatspi expects four integers, despite the extra boolean in older XML.
    fn get_row_column_span(&self) -> fdo::Result<(i32, i32, i32, i32)> {
        let (_, _, row, col) = self.data()?;
        Ok((row, col, 1, 1))
    }

    fn get_column_header_cells(&self) -> fdo::Result<Vec<ObjectRefOwned>> {
        let (view, key, _, column) = self.data()?;
        let header = view
            .tree
            .snapshot
            .node(key)
            .and_then(|n| n.grid.as_ref())
            .and_then(|grid| grid.headers.get(column as usize));
        Ok(header.into_iter().map(|&id| view.tree.object(id)).collect())
    }
    fn get_row_header_cells(&self) -> Vec<ObjectRefOwned> {
        Vec::new()
    }
}
