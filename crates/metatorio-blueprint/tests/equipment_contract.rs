//! An independently installed checker and a separately selected planner.
//! Only public APIs are available here, just as in a host extension.
#![cfg(feature = "highs")]

use std::{path::Path, sync::LazyLock};

use metatorio_blueprint::{
    Blueprint, DevicePlacement, EquipmentCheck, EquipmentContract, FluidPortRegistry,
    GeneratedBlueprint, InstalledDevice, LayoutOptions, Planner, ProductionDemand, ProductionRow,
    Proposal, build_with_planner, decode_blueprint_string,
    schema::{BlueprintEntity, Direction},
    verify_generated,
};
use metatorio_core::{
    Context, DualVar, IdWithQuality, LocalActivity,
    mechanic::{Fuel, MechanicKind, ReactorMechanic, SolarMechanic},
};
use metatorio_data::{ReactorComponent, store::PrototypeStore};
use metatorio_runtime::{
    AppDocument, ExternalInput, ExternalInputId, FactoryDocument, FactoryId, FlowTarget,
    MechanicEntry, MechanicId, ProjectDocument, ProjectId, Runtime, TargetId,
};

/// This contract accepts only an isolated, continuously operating, solid-fuel
/// heat source. It makes no assertion about exchanging heat with another site.
struct Isolated;

impl EquipmentCheck for Isolated {
    fn source(&self, row: &ProductionRow<'_>, ctx: &Context<'_>) -> Result<(), String> {
        let fields = row.mechanic;
        let (MechanicKind::Reactor, Some(machine), Some(neighbours)) =
            (fields.kind, fields.machine, fields.neighbours)
        else {
            return Err("需要供热设备".into());
        };
        if !matches!(fields.fuel, Some(Some(Fuel::Item { .. }))) {
            return Err("需指定固体燃料".into());
        }
        let proto = ctx
            .prototype
            .entity(&machine.id)
            .and_then(|r| r.component::<ReactorComponent>())
            .ok_or("缺少反应堆原型")?;
        let n = neighbours.unwrap_or_else(|| {
            metatorio_data::fusion::reactor_neighbours(&ctx.game.reactor_neighbours, &machine.id)
        });
        if n != 0 && proto.neighbour_bonus != 0. {
            return Err("求解使用了邻接加成".into());
        }
        Ok(())
    }

    fn placement(&self, d: &InstalledDevice<'_>) -> Result<(), String> {
        if (d.load - 1.).abs() > 1e-9 {
            return Err("只允许满载".into());
        }
        let reactor = d
            .prototype
            .component::<ReactorComponent>()
            .ok_or("缺少反应堆原型")?;
        let ports = &reactor.heat_buffer.connections;
        if ports.is_empty() {
            return Err("缺少热口".into());
        }
        for port in ports {
            let facing = port
                .direction
                .as_u64()
                .and_then(|v| u8::try_from(v).ok())
                .and_then(Direction::from_u8)
                .ok_or("无效的热口方向")?;
            let tile = d.outside((port.position.0, port.position.1), facing)?;
            if let Some(other) = d.at(tile) {
                return Err(format!("热口 {tile:?} 与 #{} 相接", other.entity_number));
            }
        }
        // Also exclude a shifted neighbour whose body touches a blank edge.
        let (x, y, w, h) = d.rect;
        let mut edges = (x..x + w)
            .flat_map(|i| [(i, y - 1), (i, y + h)])
            .chain((y..y + h).flat_map(|j| [(x - 1, j), (x + w, j)]));
        if edges.any(|t| d.at(t).is_some()) {
            return Err("设备不独立".into());
        }
        Ok(())
    }
}

/// Select just one activity. This policy may propose a bad spacing, but it
/// cannot change the equipment check, solved rates or assignment verdict.
struct Strip {
    row: MechanicId,
    gap: i32,
}
impl Planner for Strip {
    fn id(&self) -> &str {
        "example.strip"
    }
    fn label(&self) -> &str {
        "单排"
    }

    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        _: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        let Some(row) = d.activities().find(|r| r.sol.mechanic == self.row) else {
            return Ok(None);
        };
        let Some(unit) = row.mechanic.machine else {
            return Ok(None);
        };
        let (w, h) = metatorio_blueprint::catalog::entity_footprint_from_store(
            d.context().prototype,
            &unit.id,
        )
        .ok_or("未知尺寸")?;
        let count = row.remaining().ceil() as usize;
        if !(1..=256).contains(&count) {
            return Err("本实现只布置 1 至 256 台".into());
        }
        let mut bp = Blueprint::new("独立设备", None, vec![]);
        let mut assignments = Vec::new();
        for i in 0..count {
            let number = i as u32 + 1;
            // East-facing machines use the rotated dimensions.
            let x = f64::from(i as i32 * (h + self.gap)) + f64::from(h) / 2.;
            let mut e = BlueprintEntity::new(number, &unit.id, x, f64::from(w) / 2.);
            e.direction = Some(Direction::East.as_u8());
            if unit.quality != "normal" {
                e.quality = Some(unit.quality.clone());
            }
            bp.entities.push(e);
            assignments.push((
                self.row,
                DevicePlacement {
                    entity: number,
                    load: row.remaining() / count as f64,
                },
            ));
        }
        Proposal::assigned(d, None, [self.row], bp, assignments).map(Some)
    }
}

const CHECK: &str = "example.isolated.v1";
const REACTOR: &str = "nuclear-reactor";
const CELL: &str = "uranium-fuel-cell";
const HEATER: MechanicId = MechanicId(3);

static DATA: LazyLock<(serde_json::Value, FluidPortRegistry)> = LazyLock::new(|| {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    raw.as_object_mut().unwrap().retain(|k, _| {
        matches!(
            k.as_str(),
            "quality"
                | "reactor"
                | "item"
                | "solar-panel"
                | "accumulator"
                | "planet"
                | "surface-property"
                | "fuel-category"
                | "electric-pole"
        )
    });
    raw["item"]
        .as_object_mut()
        .unwrap()
        .retain(|k, _| matches!(k.as_str(), CELL | "depleted-uranium-fuel-cell" | "coal"));
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    (raw, ports)
});

fn store(contract: Option<&'static str>) -> PrototypeStore {
    PrototypeStore::load_with(&DATA.0, |builder| {
        if let Some(id) = contract {
            let reactors = builder
                .catalog()
                .query::<ReactorComponent>()
                .map(|(proto, _)| proto.id())
                .collect::<Vec<_>>();
            for entity in reactors {
                builder.attach(entity, EquipmentContract::new(id, Isolated)?)?;
            }
        }
        Ok(())
    })
    .unwrap()
}

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn build(
    store: &PrototypeStore,
    machine: &str,
    fuel: &str,
    neighbours: Option<u8>,
    default: Option<u8>,
    mw: f64,
    gap: i32,
) -> Result<GeneratedBlueprint, String> {
    let mut f = FactoryDocument {
        id: FactoryId(2),
        strict_source: true,
        strict_sink: false,
        external_inputs: vec![ExternalInput {
            id: ExternalInputId(7),
            flow: DualVar::Item(id(fuel)),
            penalty: 1.,
        }],
        targets: vec![
            FlowTarget {
                id: TargetId(5),
                flow: DualVar::Heat,
                amount: mw * 1e6,
            },
            FlowTarget {
                id: TargetId(6),
                flow: DualVar::Electricity,
                amount: 42000.,
            },
        ],
        ..Default::default()
    };
    f.settings.planet = Some("nauvis".into());
    f.mechanics.push(MechanicEntry {
        id: HEATER,
        enabled: true,
        mechanic: LocalActivity::reactor(ReactorMechanic {
            reactor: id(machine),
            neighbours,
            fuel: Some(Fuel::Item { item: id(fuel) }),
        }),
    });
    f.mechanics.push(MechanicEntry {
        id: MechanicId(4),
        enabled: true,
        mechanic: LocalActivity::solar(SolarMechanic {
            solar_panel: id("solar-panel"),
            accumulator: id("accumulator"),
        }),
    });
    let mut project = ProjectDocument {
        id: ProjectId(1),
        context_id: Some("ctx".into()),
        factories: vec![f],
        ..Default::default()
    };
    project.settings.solver = metatorio_solver::LpSolver::Highs;
    project.settings.all_accessible = true;
    if let Some(n) = default {
        project
            .settings
            .reactor_neighbours
            .insert(machine.into(), n);
    }
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    runtime
        .install_context("ctx".into(), store.clone())
        .unwrap();
    let snapshot = runtime
        .solve_snapshot_inputs(ProjectId(1), FactoryId(2))
        .unwrap();
    let (result, game) = snapshot.solve_with_environment().unwrap();
    let ports = FluidPortRegistry::for_store(&snapshot.store);
    let demand =
        ProductionDemand::from_solution(snapshot.delivery(&result, &game).unwrap(), &ports)
            .unwrap();
    build_with_planner(
        &demand,
        &LayoutOptions::default(),
        &Strip { row: HEATER, gap },
    )
}

#[test]
fn original_heat_source_preserves_spent_fuel_and_unplaced_load() {
    let catalog = store(Some(CHECK));
    let out = build(&catalog, REACTOR, CELL, Some(0), Some(3), 80., 1).unwrap();
    assert_eq!(out.boundary.onsite, [HEATER]);
    assert_eq!(out.boundary.offsite, [MechanicId(4)]);
    let Some([transfer]) = out.boundary.transfers.as_deref() else {
        panic!()
    };
    assert_eq!(transfer.from, DualVar::heat_at(1000.));
    assert_eq!(transfer.to, DualVar::Heat);
    assert!((transfer.amount - 80e6).abs() < 1e-6);
    assert_eq!(out.plan.offsite[0].ports[0].flow, DualVar::Electricity);
    assert!(out.plan.branches.is_empty());
    assert_eq!(out.production.entities, 2);
    assert_eq!(out.layout_report.dimensions(), (11, 5));
    let activity = &out.plan.installations[0];
    assert_eq!(activity.contract.as_deref(), Some(CHECK));
    assert_eq!(activity.devices[0].footprint, Some((5, 5)));
    let rate = |flow: DualVar| activity.ports.iter().find(|p| p.flow == flow).unwrap().rate;
    assert!((rate(DualVar::heat_at(1000.)) - 80e6).abs() < 1e-6);
    assert!((rate(DualVar::Item(id(CELL))) + 0.01).abs() < 1e-10);
    assert!((rate(DualVar::Item(id("depleted-uranium-fuel-cell"))) - 0.01).abs() < 1e-10);
    assert!(out.verification.routing_passed());
    assert!(!out.verification.passed && !out.covers_all_activities());
    assert!(
        out.verification
            .unverified
            .iter()
            .any(|s| s.contains("热网"))
    );
}

#[test]
fn neighbour_defaults_full_load_and_heat_contacts_are_independent_obligations() {
    let catalog = store(Some(CHECK));
    let bad = |n, mw, gap, expected: &str| {
        let err = build(&catalog, REACTOR, CELL, n, None, mw, gap).unwrap_err();
        assert!(err.contains(expected), "{err}");
    };
    bad(None, 160., 1, "邻接加成");
    bad(Some(1), 80., 1, "邻接加成");
    bad(Some(0), 20., 1, "只允许满载");
    bad(Some(0), 80., 0, "热口");
    build(&catalog, REACTOR, CELL, None, Some(0), 40., 1).unwrap();
    // This real reactor prototype has no neighbour bonus, 250% burner
    // efficiency and a different footprint. No special machine list.
    let tower = build(&catalog, "heating-tower", "coal", None, None, 40., 1).unwrap();
    assert_eq!(tower.layout_report.dimensions(), (3, 3));
    let a = &tower.plan.installations[0];
    assert!(
        a.ports
            .iter()
            .any(|p| p.flow == DualVar::Item(id("coal")) && (p.rate + 4.).abs() < 1e-10)
    );
}

#[test]
fn codec_recheck_needs_the_original_checker_and_actual_tiles() {
    for id in ["", "invalid id", "ok\n", "/example"] {
        assert!(EquipmentContract::new(id, Isolated).is_err());
    }
    let missing = store(None);
    assert!(
        build(&missing, REACTOR, CELL, Some(0), None, 80., 1)
            .unwrap_err()
            .contains("缺少设备契约")
    );
    let catalog = store(Some(CHECK));
    let mut out = build(&catalog, REACTOR, CELL, Some(0), None, 80., 1).unwrap();
    let mut bp = decode_blueprint_string(&out.blueprint_string).unwrap();
    let verify = |bp: &Blueprint, plan: &_, store: &_| {
        verify_generated(
            bp,
            &LayoutOptions::default(),
            plan,
            &out.layout_report,
            store,
            &DATA.1,
        )
    };
    assert!(verify(&bp, &out.plan, &catalog).routing_passed());
    for other in [&missing, &store(Some("example.isolated.v2"))] {
        assert!(!verify(&bp, &out.plan, other).routing_passed());
    }
    let contract = out.plan.installations[0].contract.take();
    assert!(!verify(&bp, &out.plan, &catalog).routing_passed());
    let kind = out.plan.installations[0].kind;
    out.plan.installations[0].kind = metatorio_core::mechanic::MechanicKind::Solar;
    for store in [&catalog, &missing] {
        assert!(!verify(&bp, &out.plan, store).routing_passed());
    }
    out.plan.installations[0].kind = kind;
    out.plan.installations[0].contract = contract;
    bp.entities[1].position.x -= 1.;
    let report = verify(&bp, &out.plan, &catalog);
    assert!(
        report.site_errors.iter().any(|e| e.contains("热口")),
        "{report:?}"
    );
}
