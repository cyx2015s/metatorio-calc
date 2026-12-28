//! Common admission and export. The implementation hands back its
//! proposed entities; it cannot supply the coverage declaration or verdict.
use super::{Planner, PlannerInfo, Proposal, equipment, utility};
use crate::{
    FluidPortRegistry, GeneratedBlueprint, LayoutOptions, LogisticsCatalog, ProductionDemand,
    encode_blueprint_string, sandbox_io, verify_generated,
};
use metatorio_core::GameState;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::solve::{FactoryFrame, SolveStatus};
use std::{collections::HashSet, sync::Arc};

/// Select a standard planner and validate its proposal subject to the selected site and equipment limits.
pub fn build(
    factory: &FactoryFrame,
    status: &SolveStatus,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, String> {
    build_with_budget(
        factory,
        status,
        store,
        ports,
        game,
        options,
        options.search.placement_trials,
    )
}

/// Limit the number of independent floorplans proposed before route
/// refinement. Zero runs the structured packers alone, useful as a fast
/// baseline and for testing the fallback on small factories.
pub fn build_with_budget(
    factory: &FactoryFrame,
    status: &SolveStatus,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
    placement_trials: usize,
) -> Result<GeneratedBlueprint, String> {
    let source = crate::ProductionDemand::extract(factory, status, store, ports, game)
        .map_err(|e| e.to_string())?;
    if options.search.placement_trials == placement_trials {
        source.build(options)
    } else {
        let mut custom = options.clone();
        custom.search.placement_trials = placement_trials;
        source.build(&custom)
    }
}

impl ProductionDemand<'_> {
    /// Use the crate's standard planners. Hosts with an external registry
    /// pass resolved implementations to [Self::build_with_providers].
    pub fn build(&self, options: &LayoutOptions) -> Result<GeneratedBlueprint, String> {
        build_with_planners(self, options, &crate::standard_planners(), None)
    }

    /// Run a host's resolved providers in order. The host's registration supplies
    /// the reported identity, even when two configurations share an implementation.
    /// Pass one binding for an explicit choice. Only an inapplicable proposal
    /// (`Ok(None)`) advances to another binding. All proposals use the same audit.
    pub fn build_with_providers(
        &self,
        options: &LayoutOptions,
        providers: &[(PlannerInfo, &dyn Planner)],
    ) -> Result<GeneratedBlueprint, String> {
        check_ids(providers)?;
        run(self, options, providers)
    }
}

/// Select one of the *provided* capabilities. An explicit ID can never
/// fall back to the default or to another provider with the same label.
pub fn build_with_planners(
    demand: &ProductionDemand<'_>,
    options: &LayoutOptions,
    planners: &[Arc<dyn Planner>],
    selected: Option<&str>,
) -> Result<GeneratedBlueprint, String> {
    // Standalone callers have no external registry. Bind each object's
    // own metadata once, then resolve a requested ID before execution.
    let providers: Vec<_> = planners
        .iter()
        .map(|p| (PlannerInfo::from(p.as_ref()), p.as_ref()))
        .collect();
    check_ids(&providers)?;
    let chosen = match selected {
        Some(id) => std::slice::from_ref(
            providers
                .iter()
                .find(|(info, _)| info.id == id)
                .ok_or_else(|| format!("未安装或未启用蓝图规划器「{id}」"))?,
        ),
        None => providers.as_slice(),
    };
    run(demand, options, chosen)
}

/// Run a standalone planner with its native ID and label.
/// External registrations use [ProductionDemand::build_with_providers].
pub fn build_with_planner(
    demand: &ProductionDemand<'_>,
    options: &LayoutOptions,
    planner: &dyn Planner,
) -> Result<GeneratedBlueprint, String> {
    demand.build_with_providers(options, &[(planner.into(), planner)])
}

fn check_ids(providers: &[(PlannerInfo, &dyn Planner)]) -> Result<(), String> {
    let mut ids = HashSet::new();
    for (info, _) in providers {
        if info.id.trim().is_empty() || !ids.insert(&info.id) {
            return Err(format!("蓝图规划器标识为空或重复「{}」", info.id));
        }
    }
    Ok(())
}

fn run(
    demand: &ProductionDemand<'_>,
    options: &LayoutOptions,
    providers: &[(PlannerInfo, &dyn Planner)],
) -> Result<GeneratedBlueprint, String> {
    options.check_qualities(demand.store)?;
    if let Some(r) = &options.roboport
        && !demand.registry.roboports.contains(r)
    {
        return Err(format!("无效的机器人指令平台或建筑范围参数「{}」", r.name));
    }
    for (info, planner) in providers {
        let Some(proposal) = planner.propose(demand, options)? else {
            continue;
        };
        if !std::ptr::eq(demand, proposal.source) {
            return Err("蓝图布局与当前求解不属于同一输入快照。".into());
        }
        return accept(demand, options, info.clone(), proposal);
    }
    let subject = match providers {
        [(info, _)] => format!("蓝图规划器「{}」", info.id),
        _ => "已启用的蓝图规划器".into(),
    };
    let kinds = demand
        .activities()
        .map(|r| format!("{:?}", r.mechanic.components().kind))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    Err(format!(
        "{subject}不适用于当前生产需求（{}）。",
        kinds.join("、")
    ))
}

fn accept(
    demand: &ProductionDemand<'_>,
    options: &LayoutOptions,
    planner: PlannerInfo,
    mut c: Proposal<'_>,
) -> Result<GeneratedBlueprint, String> {
    let store = demand.store;
    let ports = demand.registry;
    if c.blueprint.entities.is_empty() {
        return Err("蓝图没有实体。".into());
    }
    if options.search.fixed_beacons && !c.layout.beacon_adjustments.is_empty() {
        return Err("当前要求固定信标覆盖，布局不能更改各台接收机的覆盖数量。".into());
    }
    let mut effects = crate::LayoutEffects::default();
    let boundary = if !c.plan.installations.is_empty() {
        equipment::measure(&mut c, options)?;
        equipment::assess(demand, &mut c)?;
        c.plan.circuits = utility::circuits(&c.blueprint, &c.plan, options, ports)?;
        let mut incoming = HashSet::new();
        for circuit in &c.plan.circuits {
            if circuit.rate < 0. {
                incoming.insert(&circuit.flow);
            }
        }
        if c.plan
            .circuits
            .iter()
            .any(|c| c.rate > 0. && incoming.contains(&c.flow))
        {
            c.plan
                .unverified_production
                .push("同流体的独立回路之间仍需转送，尚未实现跨回路连接。".into());
        }
        demand.boundary(c.plan.installations.iter().map(|a| a.mechanic))
    } else {
        let audit = super::material::audit(demand, &c.plan, &c.layout, &c.blueprint)?;
        effects = audit.effects;
        c.layout.additional_machines = audit.extra;
        c.layout.total_machines = audit.machines;
        c.layout.bounding_box = equipment::bounds(&c.blueprint, &c.plan, options)?;
        demand.boundary(effects.recipes.iter().map(|a| a.mechanic))
    }
    .map_err(|e| e.to_string())?;
    if boundary
        .offsite
        .iter()
        .copied()
        .ne(c.plan.offsite.iter().map(|a| a.mechanic))
    {
        return Err("布局未完整列出场外负载。".into());
    }
    if c.layout.total_entities != c.blueprint.entities.len() {
        return Err("蓝图实体清单与布局不一致。".into());
    }
    let (w, h) = c.layout.dimensions();
    let limits = &options.search;
    if limits.max_width.is_some_and(|limit| w > limit)
        || limits.max_height.is_some_and(|limit| h > limit)
        || limits
            .max_extra_machines
            .is_some_and(|limit| c.layout.additional_machines > limit)
    {
        return Err(format!("蓝图布局 {w} × {h} 超过场地或额外设备限制。"));
    }
    c.plan.record_utilities(demand, Some(&c.blueprint));
    if let Some(surface) = crate::surface::Surface::of(store, &demand.factory.environment) {
        surface.check(&c.blueprint, &mut c.plan);
    }
    let installed = LayoutOptions {
        include_sandbox_io: false,
        include_port_labels: false,
        ..options.clone()
    };
    let verification = verify_generated(&c.blueprint, &installed, &c.plan, &c.layout, store, ports);
    if !verification.routing_passed() {
        return Err(format!("蓝图物理校验失败 {verification:?}"));
    }
    export(c, planner, boundary, effects, verification, options)
}

fn export(
    c: Proposal<'_>,
    planner: crate::PlannerInfo,
    boundary: crate::ProductionBoundary,
    effects: crate::LayoutEffects,
    mut verification: crate::VerificationReport,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, String> {
    let store = c.source.store;
    let ports = c.source.registry;
    let Proposal {
        mut blueprint,
        plan,
        mut layout,
        ..
    } = c;
    if !plan.transfer_inventories.is_empty() {
        let mut notes = std::collections::BTreeSet::new();
        for entity in &blueprint.entities {
            if let Some(transfer) = plan.transfer_inventories.get(&entity.entity_number) {
                let name = &entity.name;
                let streams = transfer.items.len();
                let mut note = format!(
                    "{name} 用作 {streams} 路产物的分拣库存。请从空库存启动，保持各出口畅通。"
                );
                if let Some(recipe) = &entity.recipe {
                    let tier = entity.recipe_quality.as_deref().unwrap_or("normal");
                    note.push_str(&format!(
                        "保留配方 {recipe}@{tier}，关闭自动请求，不要混入计划外的物品或品质。"
                    ));
                }
                notes.insert(note);
            }
        }
        blueprint.description = Some(notes.into_iter().collect::<Vec<_>>().join("\n"));
    }
    if !layout.spoilage_risks.is_empty() {
        let note = format!(
            "{} 的在途库存可能超过保质期，请就近供应新鲜原料并保持出口畅通。",
            layout.spoilage_risks.join("、")
        );
        blueprint.description = Some(match blueprint.description.take() {
            Some(text) if !text.is_empty() => format!("{text}\n{note}"),
            _ => note,
        });
    }
    let production = crate::ProductionFootprint {
        bounds: layout.bounding_box,
        entities: layout.total_entities,
        poles: layout.total_poles,
        wires: layout.total_wires,
    };
    if plan.installations.is_empty() && (options.include_port_labels || options.include_sandbox_io)
    {
        let catalog = LogisticsCatalog::from_store(store, ports, None);
        sandbox_io::attach_port_helpers(
            &mut blueprint,
            &mut layout,
            &plan,
            store,
            Some(&catalog),
            options,
        );
        verification = verify_generated(&blueprint, options, &plan, &layout, store, ports);
        if !verification.routing_passed() {
            return Err(format!("紧凑布局接驳校验失败 {verification:?}"));
        }
    }
    verification.include_plan(&plan);
    if !verification.unverified.is_empty() {
        verification.passed = false;
        let notes = verification.unverified.join("\n");
        blueprint.description = Some(match blueprint.description.take() {
            Some(text) if !text.is_empty() => format!("{text}\n{notes}"),
            _ => notes,
        });
    }
    if !boundary.offsite.is_empty() {
        let mut note = format!(
            "仅布置生产区，{} 项场外负载需另行实现",
            boundary.offsite.len()
        );
        for row in plan.offsite.iter().take(8) {
            note.push_str(&format!(" · #{} {:?}", row.mechanic.0, row.kind));
        }
        blueprint.description = Some(match blueprint.description.take() {
            Some(text) if !text.is_empty() => format!("{text}\n{note}"),
            _ => note,
        });
    }
    if !effects.unverified.is_empty() {
        let note = effects.unverified.join("\n");
        blueprint.description = Some(match blueprint.description.take() {
            Some(text) if !text.is_empty() => format!("{text}\n{note}"),
            _ => note,
        });
    }
    let blueprint_string = encode_blueprint_string(&blueprint).map_err(|e| e.to_string())?;
    Ok(GeneratedBlueprint {
        planner,
        boundary,
        effects,
        production,
        blueprint,
        blueprint_string,
        layout_report: layout,
        plan,
        verification,
    })
}
