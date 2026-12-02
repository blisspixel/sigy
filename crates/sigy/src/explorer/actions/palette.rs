//! Searchable rows derived from the same actions as footers and menus.

use super::{
    Action, Explorer, Key, Show, Workspace, cli_text, home, key_of, shown, workspace_actions,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteItem {
    pub label: String,
    /// `None` is the selection menu's copy-command action.
    pub key: Option<Key>,
    pub command: Option<String>,
    pub reason: Option<String>,
}

pub(crate) fn items(model: &Explorer, all: bool) -> Vec<PaletteItem> {
    let mut rows = Vec::new();
    if all {
        rows.push(PaletteItem {
            label: "Go to Home  0".into(),
            key: Some(Key::Char('0')),
            command: None,
            reason: None,
        });
        for workspace in Workspace::ALL {
            rows.push(PaletteItem {
                label: format!("Go to {}  {}", workspace.task(), workspace.digit()),
                key: Some(Key::Char(workspace.digit())),
                command: None,
                reason: None,
            });
        }
        append(model, &mut rows, &home(), None);
        for workspace in Workspace::ALL {
            append(
                model,
                &mut rows,
                &workspace_actions(workspace),
                Some(workspace),
            );
        }
    } else if model.at_home() {
        append(model, &mut rows, &home(), None);
    } else {
        append(
            model,
            &mut rows,
            &workspace_actions(model.workspace()),
            Some(model.workspace()),
        );
    }
    rows
}

fn append(
    model: &Explorer,
    rows: &mut Vec<PaletteItem>,
    actions: &[Action],
    workspace: Option<Workspace>,
) {
    for action in actions {
        let key = action.keys.first().copied();
        if key.is_none() && action.slot != super::Slot::Copy {
            continue;
        }
        if action.line.is_empty() {
            continue;
        }
        let current = workspace.map_or(model.at_home(), |workspace| {
            !model.at_home() && workspace == model.workspace()
        });
        let mut reason = if current {
            model.menu_reason(action.slot)
        } else {
            Some(format!(
                "Open {} first.",
                workspace.map_or("Home", Workspace::task)
            ))
        };
        if current && !shown(model, action) && !action.reason.is_empty() {
            reason = Some(action.reason.to_owned());
        }
        if current
            && (action.show == Show::Retained
                || action.keys == super::HOLD
                || action.keys == super::SEEK)
            && !model.retained_active()
        {
            reason = Some("No retained listen is active.".to_owned());
        }
        if current
            && action.keys == super::EXPLORE_KEY
            && model
                .directory()
                .is_some_and(|directory| directory.cached_stations == 0)
        {
            reason = Some("No stations are cached. R then y fetches one page.".to_owned());
        }
        let label = format!(
            "{} / {}: {}",
            workspace.map_or("Home", Workspace::task),
            action.group.label(),
            action.line.trim()
        );
        let command = cli_text(model, action.cli).map(|command| {
            sigy_service::guidance::with_data_dir(&command, model.explicit_data_dir())
        });
        rows.push(PaletteItem {
            label,
            key: key.map(key_of),
            command,
            reason,
        });
    }
}
