//! The colour swatch: a dot a user picks a colour by, with a ring on the
//! current pick. One for the playlist look editor and the accent choice in
//! Settings → Appearance, so a colour is chosen the same way everywhere.

use eframe::egui;

use super::hover::HoverNoteExt;
use super::tokens::color;

/// The swatch's cell; the dot fills a little over a third of it.
const D: f32 = 22.0;

/// One swatch: `fill` as the dot, `None` as an empty ring with a slash
/// ("no colour"). `name` is the hover note.
pub fn swatch(ui: &mut egui::Ui, fill: Option<egui::Color32>, name: &str, chosen: bool) -> egui::Response {
    let d = D;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(d, d), egui::Sense::click());
    let c = rect.center();
    match fill {
        Some(f) => {
            ui.painter().circle_filled(c, d * 0.36, f);
        }
        None => {
            // "No colour": an empty ring with a slash.
            ui.painter().circle_stroke(c, d * 0.36, egui::Stroke::new(1.5, color::LABEL_3));
            let k = d * 0.26;
            ui.painter().line_segment(
                [c + egui::vec2(-k, k), c + egui::vec2(k, -k)],
                egui::Stroke::new(1.5, color::LABEL_3),
            );
        }
    }
    ring(ui, c, chosen, resp.hovered());
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_note(name)
}

/// Swatches `(fill, name, chosen)` in rows of `per_row` across `width`,
/// spread so the first dot's edge sits on the left edge and the last dot's
/// on the right: under a column of controls `width` wide, the dots line up
/// with them. Hands back the index of the swatch clicked, if any.
pub fn swatch_rows(ui: &mut egui::Ui, width: f32, per_row: usize, items: &[(egui::Color32, &str, bool)]) -> Option<usize> {
    let r = D * 0.36;
    let step = (width - 2.0 * r) / (per_row.max(2) - 1) as f32;
    let rows = items.len().div_ceil(per_row);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, rows as f32 * D), egui::Sense::hover());
    let mut clicked = None;
    for (i, (fill, name, chosen)) in items.iter().enumerate() {
        let c = egui::pos2(
            rect.left() + r + (i % per_row) as f32 * step,
            rect.top() + D * (0.5 + (i / per_row) as f32),
        );
        let cell = egui::Rect::from_center_size(c, egui::Vec2::splat(D));
        let mut at = ui.new_child(egui::UiBuilder::new().id_salt(i).max_rect(cell));
        if swatch(&mut at, Some(*fill), name, *chosen).clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// The swatch that keeps a colour: an empty ring with a plus, at the end
/// of a row of presets. `name` is the hover note.
pub fn swatch_add(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let d = D;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(d, d), egui::Sense::click());
    let c = rect.center();
    ui.painter().circle_stroke(c, d * 0.36, egui::Stroke::new(1.5, color::LABEL_3));
    let k = d * 0.18;
    let stroke = egui::Stroke::new(1.5, color::LABEL_3);
    ui.painter().line_segment([c - egui::vec2(k, 0.0), c + egui::vec2(k, 0.0)], stroke);
    ui.painter().line_segment([c - egui::vec2(0.0, k), c + egui::vec2(0.0, k)], stroke);
    ring(ui, c, false, resp.hovered());
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_note(name)
}

/// The ring round the current pick, or a fainter one under the pointer.
fn ring(ui: &egui::Ui, c: egui::Pos2, chosen: bool, hovered: bool) {
    if chosen || hovered {
        ui.painter().circle_stroke(
            c,
            D * 0.5,
            egui::Stroke::new(
                if chosen { 2.0 } else { 1.0 },
                if chosen { color::LABEL } else { color::LABEL_3 },
            ),
        );
    }
}
