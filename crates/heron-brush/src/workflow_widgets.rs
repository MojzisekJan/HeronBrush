//! Compact controls shared by the material and asset browsers.
use editor_core::i18n::tr;
use eframe::egui;
pub fn star(ui: &mut egui::Ui, cell: egui::Rect, id: &str, favourite: bool) -> egui::Response {
    let rect = egui::Rect::from_min_size(
        cell.right_top() + egui::vec2(-25.0, 3.0),
        egui::vec2(22.0, 22.0),
    );
    // Keep the hit target registered even before hover, including the first
    // press on a touch screen. Only the glyph depends on pointer position.
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("favourite", id)),
        egui::Sense::click(),
    );
    let label = tr(if favourite {
        "Remove from favourites"
    } else {
        "Add to favourites"
    });
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), favourite, label)
    });
    if favourite || ui.rect_contains_pointer(cell) || response.has_focus() {
        let glyph = if favourite { "★" } else { "☆" };
        let colour = if favourite || response.hovered() || response.has_focus() {
            crate::theme::star()
        } else {
            egui::Color32::WHITE
        };
        // Offset the silhouette by one point for contrast on light thumbnails.
        for (dy, tint) in [(1.0, egui::Color32::from_black_alpha(205)), (0.0, colour)] {
            ui.painter().text(
                rect.center() + egui::vec2(0., dy),
                egui::Align2::CENTER_CENTER,
                glyph,
                egui::FontId::proportional(18.0),
                tint,
            );
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

pub fn edit(change: impl FnOnce(&mut editor_core::workflow_library::Library)) {
    editor_core::workflow_library::Library::edit(change);
    save();
}
pub fn save() {
    #[cfg(not(test))]
    if let Err(error) = editor_core::preferences::current()
        .save(&editor_core::preferences::Preferences::default_path())
    {
        editor_core::complain!("Could not save workflow preferences: {error}");
    }
}
