//! Headless tests of the application shell: window shortcuts, the menus, Revert, Save
//! As, the window placement and the view layout.
use crate::editor::Editor;
use eframe::egui;

fn setup() -> (egui::Context, Editor) {
    editor_core::preferences::set_current(Default::default());
    let ctx = egui::Context::default();
    let editor = Editor::open(&ctx, None);
    *editor.document.borrow_mut() = editor_core::document::Document::open(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map"),
        Default::default(),
    )
    .unwrap();
    (ctx, editor)
}

/// The window side of the keyboard commands for a headless editor.
fn keyboard(
    ctx: &egui::Context,
    editor: &Editor,
) -> (
    editor_core::commands::Commands,
    std::rc::Rc<std::cell::RefCell<crate::WindowState>>,
    crate::animation_page::AnimationPage,
) {
    let window = std::rc::Rc::new(std::cell::RefCell::new(crate::WindowState::default()));
    (
        crate::commands_for(editor, ctx, &window),
        window,
        crate::animation_page::AnimationPage::default(),
    )
}

fn press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

/// Ctrl+S, Ctrl+O, Ctrl+N, Ctrl+Shift+S and Ctrl+, reach the window while a text field
/// has the keyboard; everything else is the field's.
#[test]
fn window_shortcuts_work_while_a_field_has_the_keyboard() {
    use crate::app_actions::Action;
    let (ctx, editor) = setup();
    let (commands, window, mut animation) = keyboard(&ctx, &editor);
    let cmd = egui::Modifiers::COMMAND;
    for (event, action) in [
        (press(egui::Key::S, cmd), Action::Save),
        (
            press(egui::Key::S, cmd | egui::Modifiers::SHIFT),
            Action::SaveAs,
        ),
        (press(egui::Key::O, cmd), Action::Open),
        (press(egui::Key::N, cmd), Action::New),
        (press(egui::Key::Comma, cmd), Action::Preferences),
    ] {
        crate::dispatch_keys(
            &commands,
            &window,
            &mut animation,
            &editor,
            vec![event],
            cmd,
            None,
            true,
        );
        assert_eq!(window.borrow_mut().action.take(), Some(action));
    }
    // A plain key while the field has the keyboard is typing, not a command.
    editor.document.borrow_mut().select_all();
    let before = editor.document.borrow().to_map_text();
    let typed = vec![
        press(egui::Key::Delete, egui::Modifiers::NONE),
        egui::Event::Text("#".into()),
    ];
    crate::dispatch_keys(
        &commands,
        &window,
        &mut animation,
        &editor,
        typed,
        egui::Modifiers::NONE,
        None,
        true,
    );
    assert_eq!(editor.document.borrow().to_map_text(), before);
    assert!(editor.grid.borrow().visible());
    assert!(window.borrow().action.is_none());
    // Without a field it is the command.
    crate::dispatch_keys(
        &commands,
        &window,
        &mut animation,
        &editor,
        vec![press(egui::Key::Delete, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
        None,
        false,
    );
    assert_ne!(editor.document.borrow().to_map_text(), before);
}

/// Ctrl+Shift+O opens Join corner; O and Shift+O still choose the Fillet tool.
#[test]
fn ctrl_shift_o_opens_join_corner() {
    use crate::app_actions::Action;
    let (ctx, editor) = setup();
    let (commands, window, mut animation) = keyboard(&ctx, &editor);
    let chord = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    crate::dispatch_keys(
        &commands,
        &window,
        &mut animation,
        &editor,
        vec![press(egui::Key::O, chord)],
        chord,
        None,
        false,
    );
    assert_eq!(window.borrow_mut().action.take(), Some(Action::Corner));
    for modifiers in [egui::Modifiers::NONE, egui::Modifiers::SHIFT] {
        *editor.tool.borrow_mut() = editor_core::tool::Tool::Select;
        crate::dispatch_keys(
            &commands,
            &window,
            &mut animation,
            &editor,
            vec![press(egui::Key::O, modifiers)],
            modifiers,
            None,
            false,
        );
        assert_eq!(*editor.tool.borrow(), editor_core::tool::Tool::Fillet);
        assert!(window.borrow().action.is_none());
    }
}

/// The face-material copy that works when the desktop takes Alt+click: Ctrl+C on the
/// selected source face, then Ctrl+V with the target face selected.
#[test]
fn ctrl_c_and_ctrl_v_copy_a_faces_material_to_another_face() {
    use editor_core::document::FaceRef;
    let (ctx, editor) = setup();
    let (commands, window, mut animation) = keyboard(&ctx, &editor);
    let ids: Vec<_> = editor
        .document
        .borrow()
        .selectable_brushes()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let source = FaceRef {
        node: ids[0],
        face: 0,
    };
    let target = FaceRef {
        node: ids[1],
        face: 1,
    };
    {
        let mut document = editor.document.borrow_mut();
        document.select_face_only(source);
        document.edit_faces(|face| face.material_name = "copied_stone".into());
    }
    let cmd = egui::Modifiers::COMMAND;
    let mut copied = ctx.run_ui(Default::default(), |_| {
        crate::dispatch_keys(
            &commands,
            &window,
            &mut animation,
            &editor,
            vec![egui::Event::Copy],
            cmd,
            None,
            false,
        );
    });
    let text = copied
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("Ctrl+C put the face on the clipboard");
    copied.textures_delta.clear();
    editor.document.borrow_mut().select_face_only(target);
    crate::dispatch_keys(
        &commands,
        &window,
        &mut animation,
        &editor,
        vec![egui::Event::Paste(text)],
        cmd,
        None,
        false,
    );
    let document = editor.document.borrow();
    let brush = document.brush(target.node).unwrap();
    let materials: Vec<&str> = brush
        .faces()
        .iter()
        .map(|f| f.material_name.as_str())
        .collect();
    assert!(materials.contains(&"copied_stone"), "{materials:?}");
}

/// `#` shows and hides the grid, as 0 does.
#[test]
fn number_sign_toggles_the_grid() {
    let (ctx, editor) = setup();
    let (commands, window, mut animation) = keyboard(&ctx, &editor);
    let visible = editor.grid.borrow().visible();
    let hash = || vec![egui::Event::Text("#".into())];
    crate::dispatch_keys(
        &commands,
        &window,
        &mut animation,
        &editor,
        hash(),
        egui::Modifiers::SHIFT,
        None,
        false,
    );
    assert_eq!(editor.grid.borrow().visible(), !visible);
    crate::dispatch_keys(
        &commands,
        &window,
        &mut animation,
        &editor,
        hash(),
        egui::Modifiers::SHIFT,
        None,
        false,
    );
    assert_eq!(editor.grid.borrow().visible(), visible);
}

/// Revert reads the map again, and a map never saved has nothing to go back to. An
/// unmodified map is reverted without a question; a modified one is asked about first,
/// by `may_revert`, before `revert` runs.
#[test]
fn revert_reads_the_map_again() {
    let (_ctx, editor) = setup();
    assert!(crate::app_actions::may_revert(&editor.document.borrow()));
    let saved = editor.document.borrow().to_map_text();
    editor.document.borrow_mut().select_all();
    assert!(editor.document.borrow_mut().delete_selection() > 0);
    assert!(editor.document.borrow().is_modified());
    assert!(crate::app_actions::revert(&editor).is_some());
    assert!(!editor.document.borrow().is_modified());
    assert_eq!(editor.document.borrow().to_map_text(), saved);

    let ctx = egui::Context::default();
    let unsaved = Editor::open(&ctx, None);
    unsaved.document.borrow_mut().path = None;
    let text = unsaved.document.borrow().to_map_text();
    assert!(crate::app_actions::revert(&unsaved).is_none());
    assert_eq!(unsaved.document.borrow().to_map_text(), text);
}

/// The editor takes the document that was read, whatever has happened to its file since.
#[test]
fn an_opened_document_is_not_read_from_its_file_again() {
    let path = std::env::temp_dir().join(format!("heron-open-once-{}.map", std::process::id()));
    std::fs::write(
        &path,
        "{\n\"classname\" \"worldspawn\"\n\"message\" \"kept\"\n}\n",
    )
    .unwrap();
    let document =
        editor_core::document::Document::open(&path, Default::default()).expect("the map reads");
    std::fs::remove_file(&path).unwrap();
    let editor = Editor::open_document(&egui::Context::default(), document);
    assert_eq!(editor.document.borrow().path.as_ref(), Some(&path));
    assert!(editor.document.borrow().to_map_text().contains("kept"));
}

/// Save As adds `.map` to a name without an extension, and leaves one with an extension
/// as it was typed.
#[test]
fn save_as_adds_the_map_extension() {
    use crate::app_actions::with_map_extension;
    use std::path::PathBuf;
    assert_eq!(
        with_map_extension(PathBuf::from("/maps/castle")),
        PathBuf::from("/maps/castle.map")
    );
    assert_eq!(
        with_map_extension(PathBuf::from("/maps/castle.map")),
        PathBuf::from("/maps/castle.map")
    );
    assert_eq!(
        with_map_extension(PathBuf::from("/maps/castle.MAP")),
        PathBuf::from("/maps/castle.MAP")
    );
}

/// The close prompt names the map.
#[test]
fn the_unsaved_changes_prompt_names_the_map() {
    let (_ctx, editor) = setup();
    let message = crate::app_actions::unsaved_message(&editor.document.borrow());
    assert!(
        message.starts_with("crate.map has changes that are not saved."),
        "{message}"
    );
    assert!(message.ends_with("If you discard them they are gone."));
}

/// The menus offer Repeat and the point and portal reloads only when there is something
/// for them to do, and the keyframe item is a check that follows the panel.
#[test]
fn menu_items_are_enabled_only_when_they_apply() {
    use crate::app_actions::Action;
    use crate::menu::Entry;
    let (_ctx, editor) = setup();
    let find = |menus: &[Vec<Entry<Action>>], wanted: Action| -> (bool, Option<bool>) {
        menus
            .iter()
            .flatten()
            .find_map(|entry| match entry {
                Entry::Item {
                    action,
                    enabled,
                    checked,
                    ..
                } if *action == wanted => Some((*enabled, *checked)),
                _ => None,
            })
            .expect("the item is in a menu")
    };
    let grid = editor.grid.borrow();
    let filters = editor.filters.borrow();
    let mut status = crate::chrome::Status::default();
    let menus = crate::chrome::menus(&status, false, &grid, &filters);
    for action in [
        Action::Repeat,
        Action::ClearRepeat,
        Action::ReloadPoint,
        Action::UnloadPoint,
        Action::ReloadPortal,
        Action::UnloadPortal,
    ] {
        assert!(
            !find(&menus, action).0,
            "{action:?} is offered with nothing to do"
        );
    }
    assert!(find(&menus, Action::LoadPoint).0);
    assert_eq!(find(&menus, Action::Animation).1, Some(false));
    status.can_repeat = true;
    status.point_loaded = true;
    status.animation_open = true;
    let menus = crate::chrome::menus(&status, true, &grid, &filters);
    assert!(find(&menus, Action::Repeat).0 && find(&menus, Action::UnloadPoint).0);
    assert_eq!(find(&menus, Action::Animation).1, Some(true));
    assert_eq!(find(&menus, Action::Detach3d).1, Some(true));
}

/// A window is centred on the monitor it is on, not always on the first one.
#[test]
fn the_window_is_centred_on_its_own_monitor() {
    let monitor = egui::vec2(1920.0, 1080.0);
    let size = egui::vec2(1360.0, 760.0);
    let first = egui::Rect::from_min_size(egui::pos2(100.0, 80.0), egui::vec2(800.0, 450.0));
    assert_eq!(
        crate::centred_on_monitor(first, monitor, size),
        egui::pos2(280.0, 160.0)
    );
    let second = first.translate(egui::vec2(1920.0, 0.0));
    assert_eq!(
        crate::centred_on_monitor(second, monitor, size),
        egui::pos2(2200.0, 160.0)
    );
    let left = first.translate(egui::vec2(-1920.0, 0.0));
    assert_eq!(
        crate::centred_on_monitor(left, monitor, size),
        egui::pos2(-1640.0, 160.0)
    );
}

/// A new layout, or the 3D view leaving, drops a maximised view; Space does not cycle
/// the detached 3D view.
#[test]
fn a_layout_change_drops_the_maximised_view() {
    use editor_core::preferences::Layout;
    let ctx = egui::Context::default();
    let mut panes = crate::layout::Panes::default();
    let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let arrange = |panes: &mut crate::layout::Panes, layout| {
        let mut out = Vec::new();
        let raw = egui::RawInput {
            screen_rect: Some(area),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| out = panes.arrange(ui, area, layout));
        output.textures_delta.clear();
        out
    };
    arrange(&mut panes, Layout::One);
    panes.focused = Some(0);
    panes.toggle_maximised();
    for view in [1, 2, 3, 0] {
        panes.cycle(Layout::One);
        assert_eq!(panes.focused, Some(view));
        assert_eq!(arrange(&mut panes, Layout::One), vec![(view, area)]);
    }
    panes.toggle_maximised();
    let before = arrange(&mut panes, Layout::Two);
    panes.cycle(Layout::Two);
    assert_eq!(panes.focused, Some(0), "3D is fixed in the two-pane layout");
    assert_eq!(arrange(&mut panes, Layout::Two), before);
    panes.focused = Some(1);
    panes.toggle_maximised();
    panes.cycle(Layout::Two);
    assert_eq!(arrange(&mut panes, Layout::Two), vec![(2, area)]);
    panes.toggle_maximised();
    assert_eq!(arrange(&mut panes, Layout::Two)[1].0, 2);
    arrange(&mut panes, Layout::Four);
    panes.focused = Some(1);
    panes.toggle_maximised();
    assert_eq!(arrange(&mut panes, Layout::Four), vec![(1, area)]);
    assert_eq!(arrange(&mut panes, Layout::Two).len(), 2);
    assert_eq!(panes.maximised, None);
    panes.focused = Some(2);
    panes.toggle_maximised();
    panes.detached = true;
    arrange(&mut panes, Layout::Two);
    assert_eq!(panes.maximised, None);
    panes.focused = Some(0);
    panes.cycle(Layout::One);
    assert_eq!(
        panes.focused,
        Some(0),
        "the detached 3D view has no pane to cycle"
    );
}

#[test]
fn animation_preview_has_one_menu_bar_home_and_window_actions_have_icons() {
    use crate::app_actions::Action;
    use crate::menu::Entry;
    let (_ctx, editor) = setup();
    editor_core::preferences::edit(|p| p.keyboard_bindings = r#"{"preview":"F9"}"#.to_string());
    let status = crate::chrome::Status::default();
    let menus = crate::chrome::menus(
        &status,
        false,
        &editor.grid.borrow(),
        &editor.filters.borrow(),
    );
    let previews: Vec<_> = menus
        .iter()
        .enumerate()
        .flat_map(|(menu, entries)| {
            entries.iter().filter_map(move |entry| match entry {
                Entry::Item {
                    action: Action::PreviewAnimations,
                    shortcut,
                    icon,
                    ..
                } => Some((menu, shortcut, icon)),
                _ => None,
            })
        })
        .collect();
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].0, 4, "Preview animations belongs in Animation");
    assert_eq!(previews[0].1, "F9", "keep the configured shortcut");
    assert!(!previews[0].2.is_empty());
    for wanted in [Action::Animation, Action::UvEditor, Action::Detach3d] {
        assert!(menus.iter().flatten().any(|entry| matches!(entry, Entry::Item { action, icon, .. } if *action == wanted && !icon.is_empty())));
    }
}

#[test]
fn navigation_previous_view_restores_camera_after_framing_a_face() {
    use editor_core::input::{Key, Modifiers};
    let (ctx, editor) = setup();
    let (commands, _, _) = keyboard(&ctx, &editor);
    editor.document.borrow_mut().select_all();
    let face = editor.document.borrow().face_to_edit().unwrap().0;
    editor.document.borrow_mut().select_face_only(face);
    let before = *editor.camera.borrow();
    assert!(commands.key_pressed_canonical(
        Key::Letter('u'),
        None,
        Modifiers {
            control: true,
            ..Default::default()
        }
    ));
    assert_ne!(editor.camera.borrow().position, before.position);
    // The history belongs to the editor, including after rebuilding keyboard commands.
    let (commands, _, _) = keyboard(&ctx, &editor);
    commands.key_pressed_canonical(
        Key::Letter('u'),
        None,
        Modifiers {
            control: true,
            alt: true,
            shift: false,
        },
    );
    assert_eq!(editor.camera.borrow().position, before.position);
    assert_eq!(editor.camera.borrow().yaw, before.yaw);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_unanswered_paste_does_not_keep_the_window_alive() {
    use editor_core::input::{Key, Modifiers};
    use std::rc::Rc;
    let (ctx, editor) = setup();
    let refs = Rc::strong_count(&editor.document);
    let (commands, window, _) = keyboard(&ctx, &editor);
    let weak = Rc::downgrade(&window);

    assert!(commands.key_pressed_canonical(
        Key::Letter('v'),
        None,
        Modifiers {
            control: true,
            ..Default::default()
        },
    ));
    assert!(window.borrow().waiting.is_some());
    drop(commands);
    drop(window);
    assert!(weak.upgrade().is_none());
    assert_eq!(Rc::strong_count(&editor.document), refs);
}

#[test]
fn y_and_z_mirror_shortcuts_do_not_run_redo() {
    use geometry_math::util::Axis;
    let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    for (key, mods, axis) in [
        (egui::Key::Y, cmd_shift, Axis::Y),
        (egui::Key::Z, cmd_shift | egui::Modifiers::ALT, Axis::Z),
    ] {
        let (ctx, editor) = setup();
        let (commands, window, mut animation) = keyboard(&ctx, &editor);
        editor.document.borrow_mut().select_all();
        let before = editor.document.borrow().history_mark();
        crate::dispatch_keys(
            &commands,
            &window,
            &mut animation,
            &editor,
            vec![press(key, mods)],
            mods,
            None,
            false,
        );
        let mut doc = editor.document.borrow_mut();
        assert_ne!(doc.history_mark(), before);
        let actual = doc.to_map_text();
        doc.undo().unwrap();
        doc.select_all();
        assert!(doc.flip_selection(axis));
        assert_eq!(actual, doc.to_map_text());
    }
}
