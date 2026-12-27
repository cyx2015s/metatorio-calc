//! Reproduce a saved factory without modifying the document or re-planning it.
//! cargo run --release -p metatorio-blueprint --example replay_blueprint -- \
//!     FILE.metatorio CONTEXT_DIRECTORY [STACK_SIZE] [PROJECT_INDEX] [FACTORY_INDEX] [--allow-overflow]
//! Indices start at zero. CONTEXT_DIRECTORY contains <context_id>/data-raw-dump.json;
//! a specific data-raw-dump.json can also be supplied directly. In both
//! cases a content-addressed project must match the exact dump bytes.
use metatorio_blueprint::{
    FluidPortRegistry, LayoutOptions, LogisticsCatalog, build_factory_blueprint,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    ProjectImport,
    solve::{self, Runtime, SolveStatus},
};
use serde_json::json;
use std::{env, fs, path::PathBuf, process::ExitCode};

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
    let doc = ProjectImport::read(document.as_ref())?.into_document()?;
    let p = doc.projects.get(project).ok_or("missing project")?;
    let f = p.factories.get(factory).ok_or("missing factory")?;
    let (pid, fid) = (p.id, f.id);
    let follows_default = p.context_id.is_none();
    let context = p.context_id.as_deref().unwrap_or("replay");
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
    if let Some(expected) = &p.context_id {
        metatorio_data::profile::check_binding(expected, &raw)?;
    }
    let data: serde_json::Value = serde_json::from_slice(&raw)?;
    drop(raw);
    let store = PrototypeStore::load(&data)?;
    let mut ports = FluidPortRegistry::from_raw_dump(&data);
    let p_context = context.to_owned();
    let mut runtime = Runtime::from_document(doc)?;
    runtime.install_context(p_context.clone(), store);
    if follows_default {
        // An unbound project follows the active context, even when the
        // caller supplies the raw dump directly. Leave its stored IDs alone.
        runtime.set_active_context(Some(p_context.clone()));
    }
    let mut snapshot = runtime.solve_snapshot_inputs(pid, fid)?;
    if overflow {
        snapshot.factory_doc.strict_sink = false;
    }
    let access = snapshot.resolve_accessibility();
    let store = &snapshot.store;
    ports.retain_available_inserters(store, &access);
    let catalog = LogisticsCatalog::from_store_with_equipment(store, &ports, Some(&access), false);
    let (mut options, warnings) = LayoutOptions::from_catalog(&catalog, None, stack, None);
    options.include_port_labels = true;
    let f = &snapshot.factory_doc;
    let solved = solve::solve_snapshot(&snapshot)?;
    let SolveStatus::Solved { mechanics, .. } = &solved.status else {
        return Err(format!("factory did not solve: {:?}", solved.status).into());
    };
    let mut game = solve::make_game_state_with_accessibility(store, &snapshot.project_doc, &access);
    solve::apply_environment_to_game_state(
        store,
        &mut game,
        f.settings.planet.as_deref(),
        f.settings.surface.as_deref(),
    );
    let mut report = json!({"targets":f.targets,"mechanics":f.mechanics.len(),"solution":mechanics,
                          "belt":options.effective_belt_spec(),"stack":options.belt_stack_size,
                          "pole":options.pole_name,"warnings":warnings,"context":p_context});
    report["strict_sink"] = json!(f.strict_sink);
    if let Ok(plan) = metatorio_blueprint::extract::production_plan(
        f,
        &solved.status,
        store,
        &ports,
        &game,
        &options,
    ) {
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
    let ok = match build_factory_blueprint(f, &solved.status, store, &ports, &game, &options) {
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
