use super::Intent;
use super::{ACCENT, fields::routes::Sites, number};
use crate::project::{Scope, View};
use crate::{
    project::{Row, RowText, Rows, resource_name},
    solution::unit,
};
use egui::{Color32, FontId, Response, Sense, Ui, Vec2, pos2, text::LayoutJob};
use metatorio_core::{Processes, Resource, dimensions::Dimensions};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_project::{AppMessage, ExternalInputAction, ScopeAction, TargetAction};
use metatorio_runtime::{EditGuard, InputVersion};

pub(super) struct Quantity {
    label: String,
    input: String,
    base: EditGuard,
    change: Box<dyn Fn(f64) -> ScopeAction>,
}

impl Quantity {
    fn new(
        label: String,
        value: f64,
        guard: &EditGuard,
        change: impl Fn(f64) -> ScopeAction + 'static,
    ) -> Self {
        Self {
            label,
            input: value.to_string(),
            base: guard.clone(),
            change: Box::new(change),
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        state: &View,
        scope: Scope,
        pending: bool,
    ) -> (Option<Intent>, bool) {
        let stale = state.guard(scope.project) != Some(&self.base);
        let mut apply = None;
        let modal = egui::Modal::new(egui::Id::new("order-value")).show(ctx, |ui| {
            ui.set_min_width(280.);
            ui.heading("编辑数值");
            ui.label(&self.label);
            let field = ui.add_enabled(
                !pending && !stale,
                egui::TextEdit::singleline(&mut self.input),
            );
            let value = self
                .input
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite());
            if stale {
                ui.colored_label(ui.visuals().warn_fg_color, "工程已改变，请取消后重新选择。");
            } else if value.is_none() {
                ui.colored_label(ui.visuals().warn_fg_color, "请输入有限数值。");
            }
            ui.horizontal(|ui| {
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if let Some(value) = value
                    && !stale
                    && !pending
                    && (ui.button("应用数值").clicked() || enter)
                {
                    apply = Some(Intent::Adjust {
                        message: AppMessage::edit(
                            scope.project,
                            scope.target,
                            (self.change)(value),
                        ),
                        base: self.base.clone(),
                    });
                }
                ui.add_enabled(!pending, egui::Button::new("取消"))
                    .clicked()
            })
            .inner
        });
        let close = !pending && apply.is_none() && (modal.inner || modal.should_close());
        (apply, close)
    }
}

/// Address selectors leave the material, quality, temperature and numeric value intact.
fn coordinates(
    ui: &mut Ui,
    rows: Rows<'_>,
    store: &PrototypeStore,
    sites: &mut Sites,
    key: &Resource,
) -> Option<Resource> {
    let values = Processes::active(store);
    if !key.dimensions.is_empty() || values.dimensions().len() > 0 {
        let picked = egui::ComboBox::from_id_salt("dimensions")
            .width(74.)
            .selected_text(format!("维度 {}", key.dimensions.iter().len()))
            .show_ui(ui, |ui| {
                ui.weak("再次选择可清除此维度");
                // Keep retired values removable without offering them for new assignments.
                for d in key
                    .dimensions
                    .iter()
                    .filter(|d| !values.knows_dimension(d))
                    .chain(values.dimensions())
                {
                    let active = key.dimensions.iter().any(|v| v == d);
                    if ui
                        .selectable_label(active, format!("{} = {}", d.axis, d.member))
                        .clicked()
                    {
                        let keep = key.dimensions.iter().filter(|v| v.axis != d.axis);
                        return Some(
                            Dimensions::new(keep.chain((!active).then_some(d)).cloned())
                                .expect("one validated member per axis"),
                        );
                    }
                }
                None
            })
            .inner
            .flatten();
        if let Some(dimensions) = picked {
            return Some(Resource {
                dimensions,
                ..key.clone()
            });
        }
    }
    let location = sites.choose(ui, store, rows, key.location.as_ref(), None, true)?;
    Some(Resource {
        location,
        ..key.clone()
    })
}

pub(super) fn summary(
    ui: &mut Ui,
    rows: Rows<'_>,
    store: Option<&PrototypeStore>,
    version: InputVersion,
    opened: &mut Option<(InputVersion, Sites)>,
    guard: &EditGuard,
    edit: &mut Option<Quantity>,
) -> Option<ScopeAction> {
    let count = rows.target_count();
    let external = rows.external_input_count();
    let budgets = rows.budgets().len();
    let target = |(key, amount): (&Resource, f64)| {
        format!(
            "{}  {} {}",
            resource_name(store, key),
            number(amount),
            unit(&key.flow)
        )
    };
    let title = match count {
        0 => "无单项流量目标".to_owned(),
        1 => format!("目标   {}", target(rows.target(0))),
        _ => format!("目标   {}   等 {count} 项", target(rows.target(0))),
    };
    ui.horizontal(|ui| {
        if ui
            .selectable_label(opened.is_some(), "订单与外供")
            .clicked()
        {
            *opened = opened.is_none().then(|| (version, Sites::default()));
        }
        let w = (ui.available_width() - 155.).max(80.);
        ui.add_sized([w, 24.], egui::Label::new(&title).truncate())
            .on_hover_text(title);
        ui.weak(format!("外部输入 {external}    预算 {budgets}"));
    });
    let (last, sites) = opened.as_mut()?;
    if *last != version {
        *last = version;
        *sites = Sites::default();
    }
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.weak(format!(
            "目标表达式 {}    严格供给 {}    严格消耗 {}",
            rows.expression_count(),
            if rows.strict_source() { "开" } else { "关" },
            if rows.strict_sink() { "开" } else { "关" }
        ));
        let mut discover = rows.discover_sites();
        if ui.checkbox(&mut discover, "自动规划探索其他地点").changed() {
            action = Some(ScopeAction::SetDiscoverSites(discover));
        }
    });
    egui::ScrollArea::vertical()
        .id_salt("orders")
        .max_height(172.)
        .show_rows(ui, 24., count + external, |ui, range| {
            for i in range {
                let (key, label) = if i < count {
                    let item = rows.target(i);
                    (item.0, format!("目标 · {}", target(item)))
                } else {
                    let (key, price) = rows.external_input(i - count);
                    (
                        key,
                        format!(
                            "外供 · {}  单价 {}",
                            resource_name(store, key),
                            number(price)
                        ),
                    )
                };
                ui.push_id(
                    (
                        version.workspace_id(),
                        version.revision,
                        version.accessibility_epoch,
                        i,
                    ),
                    |ui| {
                        ui.horizontal(|ui| {
                            let w = ui.available_width();
                            let width = if store.is_some() {
                                (w * 0.5).max(64.)
                            } else {
                                w
                            };
                            if ui
                                .add_sized([width, 24.], egui::Button::new(&label).truncate())
                                .on_hover_text(format!("{label} · 点击编辑数值"))
                                .clicked()
                            {
                                *edit = Some(if i < count {
                                    let target = rows.target_id(i).unwrap();
                                    Quantity::new(label, rows.target(i).1, guard, move |amount| {
                                        ScopeAction::Target(TargetAction::SetAmount {
                                            target,
                                            amount,
                                        })
                                    })
                                } else {
                                    let index = i - count;
                                    let input = rows.external_input_id(index).unwrap();
                                    Quantity::new(
                                        label,
                                        rows.external_input(index).1,
                                        guard,
                                        move |penalty| {
                                            ScopeAction::ExternalInput(
                                                ExternalInputAction::SetPenalty { input, penalty },
                                            )
                                        },
                                    )
                                });
                            }
                            let Some(store) = store else {
                                return;
                            };
                            if let Some(resource) = coordinates(ui, rows, store, sites, key) {
                                action = Some(if i < count {
                                    ScopeAction::Target(TargetAction::SetFlow {
                                        target: rows.target_id(i).unwrap(),
                                        resource,
                                    })
                                } else {
                                    ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
                                        input: rows.external_input_id(i - count).unwrap(),
                                        resource,
                                    })
                                });
                            }
                        })
                    },
                );
            }
        });
    action
}

/// Each line has its own ellipsis. Truncating a two-line button as one
/// paragraph hides the machine, which makes identical recipes ambiguous.
pub(super) fn entry(
    ui: &mut Ui,
    row: Row<'_>,
    store: Option<&metatorio_data::store::PrototypeStore>,
    icons: Option<&mut metatorio_game_native::Icons>,
    selected: bool,
    size: Vec2,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let title = row.title();
    let detail = row.detail(store);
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
    let mut left = 10.;
    if let Some(icons) = icons
        && let Some(key) = row_icon(row)
    {
        let area = egui::Rect::from_center_size(
            pos2(rect.left() + 22., rect.center().y),
            Vec2::splat(24.),
        );
        icons.paint(ui, area, &key);
        left += 30.;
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
        job.wrap.max_width = (size.x - left - 9.).max(1.);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = p.layout_job(job);
        let pos = pos2(
            rect.left() + left,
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

fn row_icon(row: Row<'_>) -> Option<metatorio_games::AssetKey> {
    use metatorio_factorio_project::editor::{Reference, form};
    use metatorio_games::AssetKey;
    let fields = row.content;
    let primary = form(fields.kind)?.selectors.first()?;
    if let Some(reference) = primary.reference(fields) {
        let id = match reference {
            Reference::Name(name, _) => name,
            Reference::Graded(id, _) => &id.id,
        };
        return Some(AssetKey::new(primary.group().key(), id));
    }
    fields
        .machine
        .map(|v| AssetKey::new("entity", &v.id))
        .or_else(|| fields.item.map(|v| AssetKey::new("item", &v.id)))
}
