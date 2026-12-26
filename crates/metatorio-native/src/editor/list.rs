use super::{ACCENT, number};
use crate::{
    project::{Row, Rows},
    solution::{label, unit},
};
use egui::{Color32, FontId, Response, Sense, Ui, Vec2, pos2, text::LayoutJob};

/// Display the primary output(s) without materializing all objectives on
/// every frame. Additional targets are still visible in the dropdown.
pub(super) fn summary(ui: &mut Ui, rows: Rows<'_>) {
    let (count, external, expressions, budgets, strict_source, strict_sink) = match rows {
        Rows::Factory(f) => (
            f.targets.len(),
            f.external_inputs.len(),
            f.target_expressions.len(),
            f.budgets.len(),
            f.strict_source,
            f.strict_sink,
        ),
        Rows::Universe(u) => (
            u.targets.len(),
            u.external_inputs.len(),
            u.target_expressions.len(),
            u.budgets.len(),
            u.strict_source,
            u.strict_sink,
        ),
    };
    let target = |i: usize| {
        let (location, flow, amount) = match rows {
            Rows::Factory(f) => {
                let t = &f.targets[i];
                (String::new(), &t.flow, t.amount)
            }
            Rows::Universe(u) => {
                let t = &u.targets[i];
                (format!("{} · ", t.flow.location), &t.flow.flow, t.amount)
            }
        };
        format!(
            "{location}{}  {} {}",
            label(flow),
            number(amount),
            unit(flow)
        )
    };
    let title = match count {
        0 => "无单项流量目标".to_owned(),
        1 => format!("目标   {}", target(0)),
        _ => format!("目标   {}   等 {count} 项", target(0)),
    };
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 165.).max(135.);
        egui::ComboBox::from_id_salt("targets")
            .width(w)
            .truncate()
            .selected_text(title)
            .show_ui(ui, |ui| {
                ui.set_max_width(w);
                ui.strong("目标流量");
                egui::ScrollArea::vertical().max_height(200.).show_rows(
                    ui,
                    24.,
                    count,
                    |ui, range| {
                        for i in range {
                            let t = target(i);
                            ui.add_sized([w, 24.], egui::Label::new(&t).truncate())
                                .on_hover_text(t);
                        }
                    },
                );
                ui.separator();
                ui.label(format!("目标表达式 {expressions}    预算 {budgets}"));
                ui.label(format!(
                    "严格供给 {}    严格消耗 {}",
                    if strict_source { "开" } else { "关" },
                    if strict_sink { "开" } else { "关" }
                ));
            });
        ui.weak(format!("外部输入 {external}    预算 {budgets}"));
    });
}

/// Each line has its own ellipsis. Truncating a two-line button as one
/// paragraph hides the machine, which makes identical recipes ambiguous.
pub(super) fn entry(ui: &mut Ui, row: Row<'_>, selected: bool, size: Vec2) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let title = row.title();
    let detail = row.detail();
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            format!("{title} · {detail}"),
        )
    });
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 4., Color32::from_rgb(222, 241, 238));
        p.rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(3., rect.height())),
            1.,
            ACCENT,
        );
    } else if response.hovered() || response.has_focus() {
        p.rect_filled(rect, 4., Color32::from_rgb(229, 237, 241));
    }
    let foreground = if !row.enabled {
        ui.visuals().weak_text_color()
    } else if selected {
        ACCENT
    } else {
        ui.visuals().text_color()
    };
    for (text, font, dy, color) in [
        (title, 14., -9., foreground),
        (&detail, 12., 9., Color32::from_rgb(78, 100, 110)),
    ] {
        let mut job =
            LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(font), color);
        job.wrap.max_width = (size.x - 19.).max(1.);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = p.layout_job(job);
        let pos = pos2(
            rect.left() + 10.,
            rect.center().y + dy - galley.size().y / 2.,
        );
        p.galley(pos, galley, color);
    }
    response.on_hover_ui(|ui| {
        ui.strong(title);
        ui.label(detail);
        ui.weak(format!("机制 #{}", row.id.0));
    })
}
