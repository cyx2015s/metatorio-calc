//! An installed family need not contain one choice per device and grade.
//! Use real intake physics but let a third party own the legal tuples.
use super::*;
use ecs_app::App;
use metatorio_core::PlanColumn;
use metatorio_core::{Accessible, IdWithQuality, ProcessKey, ProcessMechanic, process::offshore};
use metatorio_data::store::PrototypeCatalog;
use metatorio_factorio_candidates::equipment::{Equipment, Variants};
use metatorio_factorio_catalog::processes;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::ProductionEntry;
use metatorio_factorio_project::document::Milestone;
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::{factorio, solve::factory_candidates};

struct LicensedPump(offshore::Choice);
impl processes::Physical for LicensedPump {
    fn freeze(self, store: &PrototypeCatalog) -> Result<processes::Support, String> {
        let restricted = self.0.machine.quality == "rare";
        let point = self.0.freeze(store)?;
        if restricted {
            point.require_technology(store, "deep-drilling".into())
        } else {
            Ok(point)
        }
    }
}

struct Permits(Vec<offshore::Choice>);
impl processes::Mechanism for Permits {
    type Choice = offshore::Choice;
    type Output = LicensedPump;

    fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<Self::Choice>, String> {
        Ok(self.0.clone())
    }

    fn expand(&self, _: &PrototypeCatalog, c: &Self::Choice) -> Result<Self::Output, String> {
        Ok(LicensedPump(c.clone()))
    }
}

fn permit(name: &str, grade: &str) -> offshore::Choice {
    offshore::Choice {
        machine: IdWithQuality::new(name, grade),
        tile: "deepwater".into(),
    }
}

fn project() -> AppDocument {
    let mut doc = document(true, None);
    let p = &mut doc.projects[0];
    let (local, universe) = crate::planner::paired(p);
    local.mechanics.clear();
    universe.mechanics.clear();
    p.planning.preserve_existing_mechanics = true;
    p.settings.all_accessible = false;
    p.settings.quality_limit = Some("rare".into());
    for node in [
        Accessible::entity("pump".into()),
        Accessible::entity("backup".into()),
        Accessible::quality("fine".into()),
        Accessible::quality("rare".into()),
    ] {
        p.settings.milestones.push(Milestone {
            node,
            unlocked: true,
        });
    }
    doc
}

fn block(doc: &mut AppDocument, grade: &str) {
    let m = permit("pump", grade);
    let row = LocalActivity::process(ProcessMechanic {
        process: ProcessKey::new("permits", 1, &m).unwrap(),
        machine: Some(m.machine),
        ..Default::default()
    });
    let p = &mut doc.projects[0];
    let (local, universe) = crate::planner::paired(p);
    local.mechanics.push(ProductionEntry {
        id: MechanicId(6),
        enabled: false,
        mechanic: row.clone().into(),
    });
    universe.mechanics.push(ProductionEntry {
        id: MechanicId(7),
        enabled: false,
        mechanic: PlanColumn::placed(row, Some(Location::planet("nauvis"))),
    });
}

fn open(doc: AppDocument, grades: &[&str], variants: bool) -> Runtime {
    let mut dump = data();
    dump["technology"] = json!({"deep-drilling":{}});
    dump["quality"] = json!({
        "normal":{"level":0,"next":"fine"},
        "fine":{"level":1,"default_multiplier":1.1,"next":"rare"},
        "rare":{"level":2,"default_multiplier":1.5}
    });
    // Equal footprint and power. Backup gives 1500/s, between the
    // attainable rates of the fine (1320/s) and rare (1800/s) pump.
    dump["offshore-pump"]["backup"] = dump["offshore-pump"]["pump"].clone();
    dump["offshore-pump"]["backup"]["pumping_speed"] = json!(25);
    let mut choices = vec![permit("backup", "normal")];
    choices.extend(grades.iter().map(|q| permit("pump", q)));
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::provider(
        "permits",
        1,
        "Licenses",
        "On-site license",
        Permits(choices),
    ));
    if variants {
        app.provide::<Provider>(Provider::new::<Variants>(
            "extra",
            "Extra",
            "Additional grades",
            std::sync::Arc::new(|req: Equipment<'_>| Ok(req.qualities.to_vec())),
        ));
    }
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(
            "factorio",
            "processes",
            Preference::Contributors(["permits".into()].into()),
        )
        .unwrap();
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_games(games).unwrap();
    let store = PrototypeStore::load_with(&dump, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("se".into(), store).unwrap();
    rt
}

#[test]
fn research_filters_operating_points_before_reserving_a_ranked_slot() {
    let mut doc = project();
    doc.projects[0].settings.milestones.push(Milestone {
        node: Accessible::technology("deep-drilling".into()),
        unlocked: false,
    });
    // The locked rare pump would win at 1800/s. The fine pump is still a
    // valid alternative on that machine but loses to the 1500/s backup.
    check(
        &open(doc.clone(), &["fine", "rare"], true),
        &["backup@normal"],
        true,
    );
    // Even an explicit equipment preference cannot unlock the rare drive
    // or displace the only usable machine from a one-name shortlist.
    doc.projects[0].planning.machine_preferences = vec![IdWithQuality::new("pump", "rare")];
    check(&open(doc, &["rare"], true), &["backup@normal"], false);
}

fn check(rt: &Runtime, expected: &[&str], omitted: bool) {
    let snap = rt.factory_snapshot(P, F).unwrap();
    let set = factory_candidates(&snap).unwrap();
    let mut actual = set
        .iter()
        .filter_map(|row| {
            let fields = row.components();
            assert_eq!(fields.process?.provider, "permits");
            let m = fields.machine.unwrap();
            Some(format!("{}@{}", m.id, m.quality))
        })
        .collect::<Vec<_>>();
    actual.sort();
    assert_eq!(actual, expected);
    if !expected.is_empty() {
        let (rows, report) = snap.plan(|_| {}).unwrap();
        assert!(rows.iter().any(|row| {
            row.components()
                .process
                .is_some_and(|key| key.provider == "permits")
        }));
        assert_eq!(!report.planning_notices.is_empty(), omitted, "{report:?}");
    } else {
        assert!(snap.plan(|_| {}).is_err());
    }
}

#[test]
fn a_rare_only_license_works_with_and_without_a_preference_at_both_sites() {
    for preferred in [false, true] {
        for plan in [PlanMode::Physical, PlanMode::Optimized] {
            let mut doc = project();
            if preferred {
                doc.projects[0].planning.machine_preferences =
                    vec![IdWithQuality::new("pump", "rare")];
            }
            let mut rt = open(doc, &["rare"], false);
            plan.install(&mut rt);
            check(&rt, &["pump@rare"], true);
            let f = rt.auto_plan(P, F).unwrap().into_result();
            let u = rt.auto_plan(P, U).unwrap().into_result();
            for report in [f.report, u.report] {
                // 1200/1800 machines at 4 tiles + 50 kW * 0.0003 each.
                assert!((report.plan.unwrap().objective - 19. * 2. / 3.).abs() < 1e-8);
            }
            for scope in [F, U] {
                let rows = rt.state().read_scope(P, scope).unwrap();
                assert_eq!(rows.len(), 1);
                let fields = rows.row(0).content;
                let m = permit("pump", "rare");
                assert_eq!(
                    fields.process,
                    Some(&ProcessKey::new("permits", 1, &m).unwrap())
                );
                assert_eq!(fields.machine, Some(&m.machine));
            }
            let (SolveStatus::Solved { cost: f, .. }, SolveStatus::Solved { cost: u, .. }) =
                fixed(&mut rt)
            else {
                panic!()
            };
            assert!(
                [f, u]
                    .iter()
                    .all(|cost| (cost - 19. * 2. / 3.).abs() < 1e-8)
            );
        }
    }
}

#[test]
fn rank_only_actual_eligible_grades_and_count_names_not_modes() {
    let grades = ["fine", "rare"];
    let all = ["backup@normal", "pump@fine", "pump@rare"];
    let selected = ["pump@fine", "pump@rare"];
    let mut doc = project();
    check(&open(doc.clone(), &grades, false), &selected, true);
    doc.projects[0].planning.alternative_count = None;
    check(&open(doc.clone(), &grades, false), &all, false);
    doc.projects[0].planning.alternative_count = Some(1);
    doc.projects[0].planning.machine_preferences = vec![IdWithQuality::new("pump", "fine")];
    check(&open(doc.clone(), &grades, false), &["pump@fine"], true);
    // A contributor can add rare, but not the undeclared normal grade.
    check(&open(doc.clone(), &grades, true), &selected, true);
    doc.projects[0].planning.machine_preferences.clear();
    block(&mut doc, "rare");
    check(&open(doc.clone(), &grades, true), &["backup@normal"], true);
    doc.projects[0].planning.alternative_count = None;
    check(
        &open(doc, &grades, false),
        &["backup@normal", "pump@fine"],
        false,
    );
}

#[test]
fn no_fallback_around_an_exclusion_a_locked_default_or_a_quality_ceiling() {
    let expected = ["backup@normal"];
    let mut doc = project();
    block(&mut doc, "normal");
    check(&open(doc, &["normal", "rare"], false), &expected, false);
    let mut doc = project();
    doc.projects[0].settings.milestones.push(Milestone {
        node: Accessible::quality("normal".into()),
        unlocked: false,
    });
    check(&open(doc, &["normal", "rare"], false), &[], false);
    let mut doc = project();
    doc.projects[0].settings.quality_limit = Some("normal".into());
    let limit = |rt: &Runtime| rt.effective_quality_limit(P, Some(F)).unwrap();
    let rt = open(doc.clone(), &["rare"], true);
    assert_eq!(limit(&rt).as_deref(), Some("normal"));
    check(&rt, &expected, false);
    // An authored machine grade raises the project's effective quality
    // floor. This must not, in turn, override an explicit technology ban.
    doc.projects[0].planning.machine_preferences = vec![IdWithQuality::new("pump", "rare")];
    let rt = open(doc.clone(), &["rare"], true);
    assert_eq!(limit(&rt).as_deref(), Some("rare"));
    check(&rt, &["pump@rare"], true);
    doc.projects[0]
        .settings
        .milestones
        .last_mut()
        .unwrap()
        .unlocked = false;
    check(&open(doc, &["rare"], true), &expected, false);
}
