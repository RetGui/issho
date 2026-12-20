//! AT-SPI events are separate from D-Bus property notifications.
use super::{component::extents, object::Published};
use alloc::string::String;
use atspi_common::{CacheItem, Politeness, Role, State, events::EventBodyBorrowed};
use std::collections::HashMap;
use zbus::{Connection, object_server::SignalEmitter, zvariant::Value};
pub(super) const OBJECT_EVENT: &str = "org.a11y.atspi.Event.Object";

pub(super) async fn notify_focus(
    connection: &Connection,
    source: &[CacheItem],
    other: &[CacheItem],
    gained: bool,
) -> zbus::Result<()> {
    // Objects are queryable during Embed, but only announce them once the
    // registry has supplied the application's desktop parent.
    fn find(items: &[CacheItem], state: State) -> Option<&CacheItem> {
        if items.first()?.parent.is_null() {
            return None;
        }
        items.iter().find(|item| item.states.contains(state))
    }

    // Leave the old control before its frame. Enter the new frame first.
    let states = if gained {
        [State::Active, State::Focused]
    } else {
        [State::Focused, State::Active]
    };
    for state in states {
        let Some(item) = find(source, state) else {
            continue;
        };
        if find(other, state).is_some_and(|other| other.object == item.object) {
            continue;
        }
        let emitter = SignalEmitter::new(connection, item.object.path())?;
        let mut body = EventBodyBorrowed::default();
        body.kind = state.to_static_str();
        body.detail1 = i32::from(gained);
        emitter.emit(OBJECT_EVENT, "StateChanged", &body).await?;
        if state == State::Active {
            let mut body = EventBodyBorrowed::default();
            body.any_data = Value::new(item.short_name.as_str());
            let event = if gained { "Activate" } else { "Deactivate" };
            emitter
                .emit("org.a11y.atspi.Event.Window", event, &body)
                .await?;
        }
    }
    Ok(())
}

async fn event(
    emitter: &SignalEmitter<'_>,
    member: &str,
    kind: &str,
    detail: i32,
    detail2: i32,
    data: Value<'_>,
) -> zbus::Result<()> {
    let mut body = EventBodyBorrowed::default();
    body.kind = kind;
    body.detail1 = detail;
    body.detail2 = detail2;
    body.any_data = data;
    emitter.emit(OBJECT_EVENT, member, &body).await
}

// Retained proxies may cache even properties which are not in an AT-SPI CacheItem.
async fn invalidate(
    emitter: &SignalEmitter<'_>,
    interface: &str,
    properties: &[&str],
) -> zbus::Result<()> {
    emitter
        .emit(
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(interface, HashMap::<&str, Value<'_>>::new(), properties),
        )
        .await
}

pub(super) async fn child(
    emitter: &SignalEmitter<'_>,
    item: &CacheItem,
    added: bool,
) -> zbus::Result<()> {
    let child = (
        item.object.name_as_str().unwrap_or_default(),
        item.object.path().clone(),
    );
    event(
        emitter,
        "ChildrenChanged",
        if added { "add" } else { "remove" },
        item.index,
        0,
        Value::new(child),
    )
    .await
}

async fn text_change(emitter: &SignalEmitter<'_>, before: &str, after: &str) -> zbus::Result<()> {
    let start = before
        .chars()
        .zip(after.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let old_len = before.chars().count() - start;
    let new_len = after.chars().count() - start;
    let suffix = before
        .chars()
        .rev()
        .zip(after.chars().rev())
        .take(old_len.min(new_len))
        .take_while(|(a, b)| a == b)
        .count();
    for (kind, text, len) in [("delete", before, old_len), ("insert", after, new_len)] {
        let count = len - suffix;
        if count != 0 {
            let content: String = text.chars().skip(start).take(count).collect();
            event(
                emitter,
                "TextChanged",
                kind,
                start as i32,
                count as i32,
                Value::new(content.as_str()),
            )
            .await?;
        }
    }
    Ok(())
}

// libatspi caches attributes independently of Cache.AddAccessible.
// A listener may query the new combo value from its focus or state event.
pub(super) async fn attributes(
    connection: &Connection,
    previous: &Published,
    current: &Published,
) -> zbus::Result<()> {
    for (index, node) in current.snapshot.nodes.iter().enumerate() {
        let Some(old) = previous.snapshot.node(node.key) else {
            continue;
        };
        if node.attributes == old.attributes {
            continue;
        }
        let emitter = SignalEmitter::new(connection, current.items[index + 1].object.path())?;
        for (name, value) in &node.attributes {
            if old.attributes.get(name) != Some(value) {
                event(
                    &emitter,
                    "AttributesChanged",
                    name,
                    0,
                    0,
                    Value::new(value.as_str()),
                )
                .await?;
            }
        }
        for name in old.attributes.keys() {
            if !node.attributes.contains_key(name) {
                event(&emitter, "AttributesChanged", name, 0, 0, Value::new("")).await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn changes(
    connection: &Connection,
    previous: &Published,
    current: &Published,
) -> zbus::Result<()> {
    if previous
        .items
        .first()
        .is_none_or(|app| app.parent.is_null())
    {
        return Ok(());
    }
    for (index, node) in current.snapshot.nodes.iter().enumerate() {
        let Some(old) = previous.snapshot.node(node.key) else {
            continue;
        };
        let item = &current.items[index + 1];
        let emitter = SignalEmitter::new(connection, item.object.path())?;
        let old_parent = old.parent.map(|i| previous.snapshot.nodes[i].key);
        let new_parent = node.parent.map(|i| current.snapshot.nodes[i].key);
        if old_parent != new_parent {
            let parent = (
                item.parent.name_as_str().unwrap_or_default(),
                item.parent.path().clone(),
            );
            event(
                &emitter,
                "PropertyChange",
                "accessible-parent",
                0,
                0,
                Value::new(parent),
            )
            .await?;
        }
        if node.role != old.role {
            event(
                &emitter,
                "PropertyChange",
                "accessible-role",
                0,
                0,
                Value::new(node.role as u32),
            )
            .await?;
        }
        if node.name != old.name {
            event(
                &emitter,
                "PropertyChange",
                "accessible-name",
                0,
                0,
                Value::new(node.name.as_str()),
            )
            .await?;
        }
        // An explicitly named live region can update its message without
        // changing its accessible name. Announce at most once per update.
        if node.live != Politeness::None {
            let message = if node.name != old.name && !node.name.is_empty() {
                Some(node.name.as_str())
            } else if node.text != old.text {
                node.text.as_deref().filter(|text| !text.is_empty())
            } else {
                None
            };
            if let Some(message) = message {
                event(
                    &emitter,
                    "Announcement",
                    "",
                    node.live as i32,
                    0,
                    Value::new(message),
                )
                .await?;
            }
        }
        if node.description != old.description {
            event(
                &emitter,
                "PropertyChange",
                "accessible-description",
                0,
                0,
                Value::new(node.description.as_str()),
            )
            .await?;
        }
        if node.tooltip != old.tooltip {
            invalidate(&emitter, "org.a11y.atspi.Accessible", &["HelpText"]).await?;
            event(
                &emitter,
                "PropertyChange",
                "accessible-help-text",
                0,
                0,
                Value::new(node.tooltip.as_str()),
            )
            .await?;
        }
        if old.states != node.states {
            for (from, to, detail) in [(old.states, node.states, 0), (node.states, old.states, 1)] {
                for state in from
                    .iter()
                    .filter(|s| !to.contains(*s) && !matches!(s, State::Active | State::Focused))
                {
                    event(
                        &emitter,
                        "StateChanged",
                        state.to_static_str(),
                        detail,
                        0,
                        Value::new(0u32),
                    )
                    .await?;
                }
            }
        }
        if node.bounds != old.bounds || node.origin != old.origin {
            let (x, y, w, h) = extents(node.bounds);
            let rect = (
                x.saturating_add(node.origin.0),
                y.saturating_add(node.origin.1),
                w,
                h,
            );
            event(&emitter, "BoundsChanged", "", 0, 0, Value::new(rect)).await?;
        }
        if node.actions != old.actions {
            invalidate(&emitter, "org.a11y.atspi.Action", &["NActions"]).await?;
        }
        if node.scroll != old.scroll {
            event(&emitter, "VisibleDataChanged", "", 0, 0, Value::new(0u32)).await?;
        }

        let value_text = node.attributes.get("valuetext");
        let text_changed = value_text != old.attributes.get("valuetext");
        if let Some(range) = node.range {
            if node.range != old.range || text_changed {
                invalidate(
                    &emitter,
                    "org.a11y.atspi.Value",
                    &[
                        "MinimumValue",
                        "MaximumValue",
                        "MinimumIncrement",
                        "CurrentValue",
                        "Text",
                    ],
                )
                .await?;
            }
            if old.range.is_none_or(|r| r.value != range.value) || text_changed {
                event(
                    &emitter,
                    "PropertyChange",
                    "accessible-value",
                    0,
                    0,
                    Value::new(range.value),
                )
                .await?;
            }
        } else if text_changed {
            let value = value_text.map_or("", String::as_str);
            // Only numeric Value providers send accessible-value. Sending it
            // for a combo makes Orca repeat the expanded-state announcement.
            // A collapsed select-only combo has no exposed child to focus.
            if node.role == Role::ComboBox
                && node.states.contains(State::Collapsed | State::Focused)
                && old.states.contains(State::Focused)
                && !value.is_empty()
            {
                event(
                    &emitter,
                    "Announcement",
                    "",
                    Politeness::Polite as i32,
                    0,
                    Value::new(value),
                )
                .await?;
            }
        }
        if node.members.is_some()
            && !node
                .selected_keys(&current.snapshot)
                .eq(old.selected_keys(&previous.snapshot))
        {
            invalidate(&emitter, "org.a11y.atspi.Selection", &["NSelectedChildren"]).await?;
            event(&emitter, "SelectionChanged", "", 0, 0, Value::new(0u32)).await?;
        }
        if node.grid != old.grid && node.grid.is_some() {
            invalidate(&emitter, "org.a11y.atspi.Table", &["NRows", "NColumns"]).await?;
            event(&emitter, "ModelChanged", "", 0, 0, Value::new(0u32)).await?;
        }
        if node.cell != old.cell && node.cell.is_some() {
            invalidate(&emitter, "org.a11y.atspi.TableCell", &["Position", "Table"]).await?;
        }
        if let (Some(before), Some(after)) = (&old.text, &node.text)
            && before != after
        {
            invalidate(&emitter, "org.a11y.atspi.Text", &["CharacterCount"]).await?;
            text_change(&emitter, before, after).await?;
        }
        if node.text.is_some() && node.caret != old.caret {
            if node.caret.1 != old.caret.1 {
                invalidate(&emitter, "org.a11y.atspi.Text", &["CaretOffset"]).await?;
                event(
                    &emitter,
                    "TextCaretMoved",
                    "",
                    node.caret.1,
                    0,
                    Value::new(0u32),
                )
                .await?;
            }
            if node.caret.0 != node.caret.1 || old.caret.0 != old.caret.1 {
                event(&emitter, "TextSelectionChanged", "", 0, 0, Value::new(0u32)).await?;
            }
        }
    }
    Ok(())
}
