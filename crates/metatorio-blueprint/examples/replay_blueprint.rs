//! Reproduce a saved factory without modifying the document or re-planning it.
//! cargo run --release -p metatorio-blueprint --example replay_blueprint -- \
//!     FILE.metatorio CONTEXT_DIRECTORY [STACK_SIZE] [PROJECT_INDEX] [FACTORY_INDEX] [--allow-overflow]
//! Indices start at zero. CONTEXT_DIRECTORY contains <context_id>/data-raw-dump.json;
//! a specific data-raw-dump.json can also be supplied directly. In both
//! cases a content-addressed project must match the exact dump bytes.
use metatorio_blueprint::{FluidPortRegistry, LayoutOptions, LogisticsCatalog, ProductionDemand};
use metatorio_runtime::{
    AppMessage, FactoryId, ProjectId, ProjectImport, ScopeAction,
    solve::{Runtime, SolveStatus},
};
use serde_json::json;
use std::{env, fs, path::PathBuf, process::ExitCode};

fn mount(
    file: ProjectImport,
    project: usize,
    factory: usize,
    overflow: bool,
) -> Result<(Runtime, ProjectId, FactoryId), Box<dyn std::error::Error>> {
    // Old files can repeat IDs. Resolve both positions after World assigns
    // unambiguous identities, including for the optional private override.
    let mut runtime = Runtime::from_document(file.into_document()?)?;
    let p = runtime
        .state()
        .project_rows()
        .nth(project)
        .ok_or("missing project")?;
    let (fid, _) = p.factories().nth(factory).ok_or("missing factory")?;
    let pid = p.id();
    if overflow {
        runtime.dispatch(AppMessage::edit(
            pid,
            fid,
            ScopeAction::SetStrictSink { strict: false },
        ))?;
    }
    Ok((runtime, pid, fid))
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let overflow = env::args_os().skip(1).any(|arg| arg == "--allow-overflow");
    let mut args = env::args_os()
        .skip(1)
        .filter(|arg| arg != "--allow-overflow");
    let document = args.next().ok_or("expected FILE.metatorio")?;
    let mut path = PathBuf::from(
        args.next()
            .ok_or("expected a contexts directory or dump file")?,
    );
    let mut number = |default| -> Result<usize, Box<dyn std::error::Error>> {
        Ok(match args.next() {
            Some(v) => v.to_str().ok_or("expected integer")?.parse()?,
            None => default,
        })
    };
    let stack = u32::try_from(number(1)?)?;
    let project = number(0)?;
    let factory = number(0)?;
    if args.next().is_some() || stack == 0 {
        return Err("invalid arguments".into());
    }
    let file = ProjectImport::read(document.as_ref())?;
    let (mut runtime, pid, fid) = mount(file, project, factory, overflow)?;
    let p = runtime.state().read_project(pid).ok_or("missing project")?;
    let follows_default = p.context_id().is_none();
    let context = p.context_id().unwrap_or("replay");
    if path.is_dir() {
        if context.is_empty()
            || !context
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        {
            return Err("supply the dump directly for this context".into());
        }
        path = path.join(context).join("data-raw-dump.json");
    }
    let raw = fs::read(path)?;
    let source = metatorio_data::dump::Source::new(&raw);
    if let Some(expected) = p.context_id()
        && expected != source.id()
    {
        metatorio_data::profile::check_binding(expected, &raw)?;
    }
    let store = source
        .parse_with(|builder| runtime.catalog_passes().attach(builder))?
        .store;
    drop(raw);
    let p_context = context.to_owned();
    runtime.install_context(p_context.clone(), store)?;
    if follows_default {
        // An unbound project follows the active context, even when the
        // caller supplies the raw dump directly. Leave its stored IDs alone.
        runtime.set_active_context(Some(p_context.clone()));
    }
    let snapshot = runtime.solve_snapshot_inputs(pid, fid)?;
    let mut ports = FluidPortRegistry::for_store(&snapshot.store);
    let catalog = LogisticsCatalog::for_site(
        &snapshot.store,
        snapshot.resolve_accessibility(),
        (!snapshot.selected.planning.ignore_surface_conditions)
            .then_some(&snapshot.frame().environment),
        &mut ports,
        false,
    );
    let (mut options, warnings) = LayoutOptions::from_catalog(&catalog, None, stack, None);
    options.include_port_labels = true;
    let f = snapshot.frame();
    let (solved, game) = snapshot.solve_with_environment()?;
    let SolveStatus::Solved { mechanics, .. } = &solved.status else {
        return Err(format!("factory did not solve: {:?}", solved.status).into());
    };
    let mut report = json!({"targets":f.targets,"mechanics":f.mechanics.len(),"solution":mechanics,
                          "belt":options.effective_belt_spec(),"stack":options.belt_stack_size,
                          "pole":options.pole.as_ref().map(|p| &p.name),"warnings":warnings,"context":p_context});
    report["strict_sink"] = json!(f.strict_sink);
    let demand = ProductionDemand::from_solution(snapshot.delivery(&solved, &game)?, &ports);
    if let Ok(source) = &demand
        && let Ok(plan) = source.production_plan(&options)
    {
        let cycles = plan.item_cycles();
        let physical = plan.branches.iter().map(|b| b.machine_count).sum::<usize>();
        let surplus = plan.overflow_items.iter().filter(|(_, r)| *r > 0.).count();
        let drops: Vec<_> = plan
            .branches
            .iter()
            .enumerate()
            .filter(|(_, b)| b.is_direct_drop)
            .map(|(i, b)| {
                let output = b.item_outputs.iter().map(|(_, r)| r).sum::<f64>();
                // Results placed directly by crafting machines don't inherit
                // the stack size of an upstream or downstream belt.
                let base = options.effective_belt_spec().items_per_sec
                    / f64::from(options.belt_stack_size.max(1));
                json!({"branch":i,"recipe":b.recipe,"items_per_second":output,
               "unstacked_lanes":metatorio_blueprint::boundary::minimum(output,0.5*base)})
            })
            .collect();
        report["pressure"] = json!({
            "steps":plan.branches.len(),"machines":physical,
            "surplus_items":surplus,"relief_items":plan.overflow_items.len()-surplus,
            "return_groups":cycles, "direct_drops":drops,
        });
        report["plan"] = json!(plan);
    }
    let ok = match demand
        .map_err(|e| e.to_string())
        .and_then(|d| d.build(&options))
    {
        Ok(bp) => {
            let budget =
                metatorio_blueprint::boundary::measure(&bp.plan, &bp.layout_report, &options);
            report["budget"] = json!(&budget);
            report["dimensions"] = json!(bp.layout_report.dimensions());
            report["verified"] = json!(bp.verification.passed);
            bp.verification.passed && budget.is_minimal()
        }
        Err(e) => {
            report["error"] = json!(e.to_string());
            false
        }
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[test]
fn replay_selects_positions_after_repairing_duplicate_owner_ids() {
    use metatorio_runtime::{AppDocument, FactoryDocument, ProjectDocument};
    let factory = |name: &str| FactoryDocument {
        id: FactoryId(2),
        name: name.into(),
        strict_sink: true,
        ..Default::default()
    };
    let project = |context: &str| ProjectDocument {
        id: ProjectId(1),
        context_id: Some(context.into()),
        factories: vec![factory("first"), factory("second")],
        ..Default::default()
    };
    let text = serde_json::to_string(&AppDocument {
        projects: vec![project("source"), project("selected")],
        ..Default::default()
    })
    .unwrap();
    for overflow in [false, true] {
        let file = ProjectImport::parse(&text).unwrap();
        let (rt, pid, fid) = mount(file, 1, 1, overflow).unwrap();
        let p = rt.state().read_project(pid).unwrap();
        assert_eq!(p.context_id(), Some("selected"));
        let selected = p.scope(fid.into()).unwrap();
        assert_eq!(selected.name(), "second");
        assert_eq!(selected.strict_sink(), !overflow);
        assert!(p.factories().next().unwrap().1.strict_sink());
        assert!(
            rt.state()
                .project_rows()
                .next()
                .unwrap()
                .factories()
                .all(|(_, f)| f.strict_sink())
        );
    }
}
