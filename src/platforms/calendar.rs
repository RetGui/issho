use smallvec::SmallVec;

use crate::{AccessKey, AccessNodeContext, AccessTree, AccessWindow, Role};

type CalendarRow = SmallVec<[AccessKey; 7]>;

#[derive(Default, PartialEq)]
pub(crate) struct CalendarGrid {
    pub(crate) headers: CalendarRow,
    pub(crate) rows: SmallVec<[CalendarRow; 6]>,
}

pub(crate) fn calendar_for<T: AccessWindow, U: AccessNodeContext>(
    tree: &AccessTree<T, U>,
    key: AccessKey,
) -> Option<AccessKey> {
    core::iter::successors(Some(key), |&id| tree.get_parent(id)).find(|&id| {
        tree.get_node(id)
            .is_some_and(|node| node.role() == Role::Calendar)
    })
}

impl CalendarGrid {
    pub(crate) fn read<T: AccessWindow, U: AccessNodeContext>(
        tree: &AccessTree<T, U>,
        calendar: AccessKey,
    ) -> Option<Self> {
        let root = tree.get_node(calendar)?;
        if root.role() != Role::Calendar || tree.is_hidden(calendar) {
            return None;
        }
        let mut grid = Self::default();
        let mut pending = SmallVec::<[AccessKey; 8]>::new();
        pending.extend(root.children.iter().rev().copied());
        while let Some(id) = pending.pop() {
            let node = tree.get_node(id)?;
            if node.hidden() {
                continue;
            }
            match node.role() {
                Role::GenericContainer | Role::Group => {
                    pending.extend(node.children.iter().rev().copied());
                }
                Role::Row => {
                    let mut row = CalendarRow::new();
                    for &key in &node.children {
                        let cell = tree.get_node(key)?;
                        if cell.hidden() {
                            continue;
                        }
                        match cell.role() {
                            Role::ColumnHeader => grid.headers.push(key),
                            Role::GridCell => row.push(key),
                            _ => {}
                        }
                    }
                    if !row.is_empty() {
                        grid.rows.push(row);
                    }
                }
                // Other widgets, including nested calendars, own their children.
                _ => {}
            }
        }
        Some(grid)
    }

    pub(crate) fn position(&self, key: AccessKey) -> Option<(usize, usize)> {
        self.rows.iter().enumerate().find_map(|(row, cells)| {
            let column = cells.iter().position(|&cell| cell == key)?;
            Some((row, column))
        })
    }

    pub(crate) fn column_count(&self) -> usize {
        self.rows.iter().map(CalendarRow::len).max().unwrap_or(0)
    }
}
