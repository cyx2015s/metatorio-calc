//! Render one published net column and the solved upper bounds. All labels
//! and units come from the adapter. Row identity always uses the full key.

use super::{Document, Outcome, Report, Row};
use egui::{Align2, Color32, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use metatorio_factorio_host::activities::{Activity, Term};

pub(super) const TEAL: Color32 = Color32::from_rgb(12, 91, 104);
pub(super) const OCHRE: Color32 = Color32::from_rgb(161, 89, 16);
const INK: Color32 = Color32::from_rgb(23, 52, 65);
const CLOUD: Color32 = Color32::from_rgb(237, 243, 247);
const MINT: Color32 = Color32::from_rgb(226, 244, 241);
const AMBER: Color32 = Color32::from_rgb(253, 239, 218);

pub(super) fn number(x: f64) -> String {
    if x == 0. {
        "0".into()
    } else if !(1e-3..1e6).contains(&x.abs()) {
        format!("{x:.4e}")
    } else {
        format!("{x:.5}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

// IDs are opaque. Prefix compact controls with their preview position so
// keys with an identical visible prefix remain distinguishable after clipping.
fn numbered(index: usize, id: &str) -> String {
    format!("#{}  {id}", index + 1)
}

fn node(ui: &Ui, rect: Rect, index: usize, id: &str, detail: String, fill: Color32, ink: Color32) {
    let paint = ui.painter();
    paint.rect_filled(rect, 6, fill);
    for (dy, text, size) in [(-8., numbered(index, id), 13.), (9., detail.clone(), 12.)] {
        let mut job =
            egui::text::LayoutJob::simple_singleline(text, FontId::proportional(size), ink);
        job.wrap.max_width = rect.width() - 8.;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let text = paint.layout_job(job);
        paint.galley(rect.center() + vec2(0., dy) - text.size() * 0.5, text, ink);
    }
    ui.interact(
        rect,
        ui.id().with(("node", id, rect.left().to_bits())),
        Sense::hover(),
    )
    .on_hover_text(format!("{id}\n{detail}"));
}

fn column_graph(ui: &mut Ui, doc: &Document, selected: usize, col: &Activity) {
    let Outcome::Preview { rows, .. } = doc.preview.outcome() else {
        return;
    };
    // Bounded diagram. The detailed list below can display every term.
    let (canvas, _) = ui.allocate_exact_size(vec2(ui.available_width(), 148.), Sense::hover());
    let width = (canvas.width() * 0.30).floor();
    let center = Rect::from_center_size(canvas.center(), vec2(width, 56.));
    for positive in [false, true] {
        let terms: Vec<&Term> = col
            .terms
            .iter()
            .filter(|t| (t.rate > 0.) == positive)
            .take(3)
            .collect();
        let x = if positive {
            canvas.right() - width / 2.
        } else {
            canvas.left() + width / 2.
        };
        if terms.is_empty() {
            ui.painter().text(
                pos2(x, center.center().y),
                Align2::CENTER_CENTER,
                if positive { "无正项" } else { "无负项" },
                FontId::proportional(12.),
                ui.visuals().weak_text_color(),
            );
        }
        for (i, term) in terms.iter().enumerate() {
            let y = center.center().y + (i as f32 - (terms.len() - 1) as f32 * 0.5) * 50.;
            let rect = Rect::from_center_size(pos2(x, y), vec2(width, 44.));
            let index = doc.row_index[&term.row];
            let row = &rows[index];
            let (fill, ink) = if !positive {
                (CLOUD, INK)
            } else if matches!(row.bound, Row::AtMost(_)) {
                (AMBER, OCHRE)
            } else {
                (MINT, TEAL)
            };
            let (from, to) = if positive {
                (center.right_center(), rect.left_center())
            } else {
                (rect.right_center(), center.left_center())
            };
            let stroke = Stroke::new(1.4_f32, ink.gamma_multiply(0.7));
            let mid = (from.x + to.x) * 0.5;
            let a = pos2(mid, from.y);
            let b = pos2(mid, to.y);
            ui.painter()
                .add(egui::Shape::line(vec![from, a, b], stroke));
            ui.painter().arrow(b, to - b, stroke);
            let sign = if positive { "+" } else { "" };
            node(
                ui,
                rect,
                index,
                &term.row,
                format!("{sign}{} {}", number(term.rate), row.unit),
                fill,
                ink,
            );
        }
    }
    node(
        ui,
        center,
        selected,
        &col.id,
        format!("1 {}", col.unit),
        TEAL,
        Color32::WHITE,
    );
}

pub(super) fn show(ui: &mut Ui, doc: &Document, selected: &mut usize, solution: Option<&Report>) {
    let Outcome::Preview {
        activities, rows, ..
    } = doc.preview.outcome()
    else {
        return;
    };
    ui.horizontal(|ui| {
        ui.strong("单位活动展开");
        ui.weak(format!(
            "{} 项活动  /  {} 条约束",
            activities.len(),
            rows.len()
        ));
        if let Some(activity) = activities.get(*selected) {
            egui::ComboBox::from_id_salt("active-column")
                .width(ui.available_width().min(226.))
                .truncate()
                .selected_text(numbered(*selected, &activity.id))
                .show_ui(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    egui::ScrollArea::vertical().max_height(220.).show_rows(
                        ui,
                        22.,
                        activities.len(),
                        |ui, range| {
                            for i in range {
                                ui.selectable_value(selected, i, numbered(i, &activities[i].id))
                                    .on_hover_text(&activities[i].id);
                            }
                        },
                    );
                })
                .response
                .on_hover_text(&activity.id);
        }
    });
    if let Some(col) = activities.get(*selected) {
        column_graph(ui, doc, *selected, col);
        ui.weak(format!(
            "左负右正，每侧最多 3 项  ·  单位成本 {} {}",
            number(col.cost),
            doc.preview.model().cost_unit
        ));
    }
    if !doc.limits.is_empty() {
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("容量与负荷");
            if solution.is_none() {
                ui.weak("求解后显示用量");
            }
        });
        for &i in doc.limits.iter().take(4) {
            let row = &rows[i];
            let limit = row.bound.rhs();
            let total = match solution.map(Report::outcome) {
                Some(Outcome::Solved { rows, .. }) => rows
                    .get(i)
                    .filter(|b| b.constraint.id == row.id)
                    .or_else(|| rows.iter().find(|b| b.constraint.id == row.id))
                    .filter(|b| b.constraint.unit == row.unit && b.constraint.bound == row.bound)
                    .map(|b| b.total),
                _ => None,
            };
            let active = total.is_some_and(|v| (v - limit).abs() <= 1e-8 * limit.abs());
            let ratio = total
                .filter(|&v| v >= 0. && limit > 0.)
                .map(|v| (v / limit).clamp(0., 1.));
            ui.horizontal(|ui| {
                ui.add_sized(
                    [ui.available_width() * 0.26, 20.],
                    egui::Label::new(numbered(i, &row.id)).truncate(),
                )
                .on_hover_text(&row.id);
                let (bar, _) = ui.allocate_exact_size(
                    vec2((ui.available_width() - 190.).max(24.), 7.),
                    Sense::hover(),
                );
                ui.painter().rect_filled(bar, 3, CLOUD);
                if let Some(ratio) = ratio {
                    let mut part = bar;
                    part.set_width(bar.width() * ratio as f32);
                    ui.painter()
                        .rect_filled(part, 3, if active { OCHRE } else { TEAL });
                }
                let text = match total {
                    Some(v) => format!(
                        "{} / {} {}{}",
                        number(v),
                        number(limit),
                        row.unit,
                        if active { " · 达上限" } else { "" }
                    ),
                    None => format!("上限 {} {}", number(limit), row.unit),
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(&text).color(if active {
                        OCHRE
                    } else {
                        INK
                    }))
                    .truncate(),
                )
                .on_hover_text(text);
            });
        }
        if doc.limits.len() > 4 {
            ui.weak("其余上限见下方约束表");
        }
    }
}
