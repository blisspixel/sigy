use super::*;

fn filter(model: &mut Explorer, opener: char, text: &str) {
    assert_eq!(model.handle(Key::Char(opener)), Effect::None);
    assert_eq!(model.handle(Key::Paste(text.into())), Effect::None);
}

#[test]
fn palette_filters_all_actions_and_replays_the_direct_favorite() {
    let mut model = sample();
    let mut direct = model.clone();
    let expected = direct.handle(Key::Char('f'));
    filter(&mut model, ':', "FAV");
    let rows = model.palette_rows();
    assert!(rows.iter().any(|row| row.label.contains("favorite")));
    assert!(rows.iter().any(|row| row.label.contains("favorites")));
    assert!(
        rows.iter()
            .any(|row| row.reason.as_deref() == Some("Open Globe first."))
    );
    assert_eq!(model.handle(Key::Enter), expected);
    assert!(!model.keys_open());
}

#[test]
fn palette_refuses_empty_listen_selection_even_when_find_stations_has_a_row() {
    let mut model = sample();
    assert!(model.selected().is_some());
    model.handle(Key::Char('2'));
    filter(&mut model, '?', "P play");
    let rows = model.palette_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].reason.as_deref(),
        Some("No selected station to play.")
    );
    assert_eq!(model.handle(Key::Enter), Effect::None);
    assert!(model.keys_open());
    assert!(!model.confirming());
}

#[test]
fn palette_typing_is_modal_and_play_keeps_the_confirmation() {
    let mut model = sample();
    filter(&mut model, '?', "P then");
    assert!(!model.confirming());
    assert_eq!(model.handle(Key::Char('q')), Effect::None);
    assert!(model.keys_open());
    model.handle(Key::ClearInput);
    model.handle(Key::Paste("P then".into()));
    assert_ne!(model.palette_rows(), []);
    assert_eq!(model.handle(Key::Enter), Effect::None);
    assert!(model.confirming());
    assert_eq!(model.handle(Key::Escape), Effect::None);
    assert!(!model.confirming());
}

#[test]
fn palette_navigation_refusal_and_bounded_input_preserve_state() {
    let mut model = sample();
    filter(&mut model, ':', "Go to Jobs");
    assert_eq!(model.palette_rows().len(), 1);
    let mut direct = sample();
    assert_eq!(model.handle(Key::Enter), direct.handle(Key::Char('8')));
    assert_eq!(model.workspace(), Workspace::Jobs);
    filter(&mut model, ':', "Globe / Find: f favorite");
    assert_eq!(model.handle(Key::Enter), Effect::None);
    assert!(model.keys_open());
    assert_eq!(model.workspace(), Workspace::Jobs);
    model.handle(Key::ClearInput);
    model.handle(Key::Paste(format!("\u{1b}{}", "界".repeat(200))));
    assert_eq!(
        model
            .palette_heading()
            .chars()
            .filter(|ch| *ch == '界')
            .count(),
        128
    );
    assert!(!model.palette_heading().contains('\u{1b}'));
    assert_eq!(model.handle(Key::Enter), Effect::None);
    model.handle(Key::Backspace);
    assert_eq!(
        model
            .palette_heading()
            .chars()
            .filter(|ch| *ch == '界')
            .count(),
        127
    );
    model.handle(Key::Escape);
    assert!(!model.keys_open());
}

#[test]
fn searchable_overlay_preserves_the_workspace_and_cli_commands() {
    let mut model = sample();
    filter(&mut model, '?', "fetch");
    let commands: Vec<_> = model
        .palette_rows()
        .into_iter()
        .filter_map(|row| row.command)
        .collect();
    assert_ne!(commands, [] as [String; 0]);
    assert!(commands.iter().all(|command| command.starts_with("sigy ")));
    for (width, height) in [(80, 24), (132, 40)] {
        let text = frame(&model, width, height).0;
        assert!(text.contains("Sigy"), "{text}");
        assert!(text.contains("Enter runs"), "{text}");
        assert!(text.contains("sigy radio search"), "{text}");
        if width == 80 {
            assert!(text.contains("Selected station:"), "{text}");
        }
    }
    let text = frame(&model, 59, 20).0;
    assert!(!text.contains("Sigy |"), "{text}");
    assert!(text.contains("Enter runs"), "{text}");
    model.modes_for_context_fixture(true);
    let linear = frame(&model, 80, 24).0;
    assert!(
        linear.contains("> Find stations") && linear.contains("Enter runs"),
        "{linear}"
    );
    assert!(!linear.contains('┌'), "{linear}");
}

#[test]
fn palette_copy_matches_the_selection_menu_and_scrolling_keeps_selection_visible() {
    use crate::explorer::actions::{Slot, menu_items};
    let mut direct = sample();
    direct.note_window(80, 24);
    direct.handle(Key::Char(' '));
    let index = menu_items(&direct)
        .iter()
        .position(|item| item.slot == Slot::Copy);
    assert!(index.is_some());
    for _ in 0..index.unwrap_or(0) {
        direct.handle(Key::Down);
    }
    direct.handle(Key::Enter);
    let mut model = sample();
    filter(&mut model, '?', "Copy CLI");
    assert_eq!(model.handle(Key::Enter), Effect::None);
    assert_eq!(model.status(), direct.status());
    model.handle(Key::Char(':'));
    for _ in 0..400 {
        model.handle(Key::Down);
    }
    let rows = model.palette_rows();
    assert_eq!(model.palette_cursor(), rows.len().saturating_sub(1));
    let selected = rows.last().map_or_default(|row| format!("> {}", row.label));
    assert!(frame(&model, 200, 40).0.contains(&selected));
    model.handle(Key::Up);
    assert_eq!(model.palette_cursor(), rows.len().saturating_sub(2));
}
