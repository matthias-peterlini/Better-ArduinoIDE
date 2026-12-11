//! Custom painted widgets (round toolbar buttons with vector icons).

use super::app::{TEAL, TEAL_DARK};
use egui::{Color32, Pos2, Response, Sense, Shape, Stroke, Ui, pos2, vec2};

#[derive(Clone, Copy, Debug)]
pub enum Icon {
    Verify,
    Upload,
    Stop,
    Monitor,
    Plotter,
}

pub fn round_button(ui: &mut Ui, icon: Icon, tooltip: &str, enabled: bool) -> Response {
    let size = 32.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), if enabled { Sense::click() } else { Sense::hover() });
    let resp = resp.on_hover_text(tooltip);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let c = rect.center();
        let fill = if !enabled {
            Color32::from_gray(150)
        } else if resp.is_pointer_button_down_on() {
            TEAL_DARK
        } else if resp.hovered() {
            Color32::from_rgb(0x00, 0x97, 0x9d)
        } else {
            TEAL
        };
        let (fill, fg) = match icon {
            Icon::Monitor | Icon::Plotter => (
                if resp.hovered() {
                    ui.visuals().widgets.hovered.bg_fill
                } else {
                    Color32::TRANSPARENT
                },
                TEAL,
            ),
            Icon::Stop => (Color32::from_rgb(0xda, 0x5b, 0x4a), Color32::WHITE),
            _ => (fill, Color32::WHITE),
        };
        p.circle_filled(c, size / 2.0, fill);
        if matches!(icon, Icon::Monitor | Icon::Plotter) {
            p.circle_stroke(c, size / 2.0 - 1.0, Stroke::new(1.5, TEAL));
        }
        let s = Stroke::new(2.2, fg);
        let at = |x: f32, y: f32| -> Pos2 { pos2(c.x + x, c.y + y) };
        match icon {
            Icon::Verify => {
                p.add(Shape::line(vec![at(-7.0, 0.5), at(-2.5, 5.0), at(7.5, -5.5)], s));
            }
            Icon::Upload => {
                p.line_segment([at(-7.0, 0.0), at(7.0, 0.0)], s);
                p.add(Shape::line(vec![at(1.5, -6.0), at(7.5, 0.0), at(1.5, 6.0)], s));
            }
            Icon::Stop => {
                p.rect_filled(egui::Rect::from_center_size(c, vec2(10.0, 10.0)), 1.5, fg);
            }
            Icon::Monitor => {
                p.circle_stroke(at(-2.0, -2.0), 5.5, Stroke::new(2.0, fg));
                p.line_segment([at(2.0, 2.0), at(7.0, 7.0)], Stroke::new(2.4, fg));
            }
            Icon::Plotter => {
                let pts: Vec<Pos2> = (0..=16)
                    .map(|i| {
                        let x = -8.0 + i as f32;
                        at(x, -(x * 0.7).sin() * 5.0)
                    })
                    .collect();
                p.add(Shape::line(pts, Stroke::new(2.0, fg)));
            }
        }
    }
    resp
}

#[derive(Clone, Copy, Debug)]
pub enum SideIcon {
    Folder,
    Board,
    Library,
}

/// Activity-bar button (left edge), VS Code / Arduino IDE 2 style.
pub fn side_button(ui: &mut Ui, icon: SideIcon, selected: bool, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
    let resp = resp.on_hover_text(tooltip);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fg = if selected || resp.hovered() {
            TEAL
        } else {
            ui.visuals().weak_text_color()
        };
        if selected {
            p.rect_filled(egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height())), 0.0, TEAL);
        }
        let c = rect.center();
        let s = Stroke::new(1.8, fg);
        let at = |x: f32, y: f32| -> Pos2 { pos2(c.x + x, c.y + y) };
        match icon {
            SideIcon::Folder => {
                p.add(Shape::closed_line(
                    vec![
                        at(-9.0, -7.0),
                        at(-3.0, -7.0),
                        at(-1.0, -4.5),
                        at(9.0, -4.5),
                        at(9.0, 7.0),
                        at(-9.0, 7.0),
                    ],
                    s,
                ));
                p.line_segment([at(-9.0, -2.0), at(9.0, -2.0)], s);
            }
            SideIcon::Board => {
                p.rect_stroke(
                    egui::Rect::from_center_size(c, vec2(13.0, 13.0)),
                    2.0,
                    s,
                    egui::StrokeKind::Middle,
                );
                p.rect_filled(egui::Rect::from_center_size(c, vec2(5.0, 5.0)), 1.0, fg);
                for i in [-4.0, 0.0, 4.0] {
                    p.line_segment([at(i, -6.5), at(i, -10.0)], s);
                    p.line_segment([at(i, 6.5), at(i, 10.0)], s);
                    p.line_segment([at(-6.5, i), at(-10.0, i)], s);
                    p.line_segment([at(6.5, i), at(10.0, i)], s);
                }
            }
            SideIcon::Library => {
                p.rect_stroke(
                    egui::Rect::from_min_max(at(-9.0, -8.0), at(-4.0, 8.0)),
                    1.0,
                    s,
                    egui::StrokeKind::Middle,
                );
                p.rect_stroke(
                    egui::Rect::from_min_max(at(-3.0, -8.0), at(2.0, 8.0)),
                    1.0,
                    s,
                    egui::StrokeKind::Middle,
                );
                p.add(Shape::closed_line(
                    vec![at(3.5, -6.5), at(7.5, -7.5), at(10.5, 7.0), at(6.5, 8.0)],
                    s,
                ));
            }
        }
    }
    resp
}
