//! A machine can be available while only one of its drives is researched.
//! No work-specific condition belongs in the identity of a factory row.
use super::*;
use metatorio_core::Accessible;
use metatorio_runtime::settings::fields::{AllAccessible, PreserveExistingMechanics};
use processes::WithTechnology;

struct Drives(Sorter);

impl Mechanism for Drives {
    type Choice = Drive;
    type Output = WithTechnology;

    fn generate(&self, catalog: &PrototypeCatalog) -> Result<Vec<Drive>, String> {
        self.0.generate(catalog)
    }

    fn expand(&self, catalog: &PrototypeCatalog, drive: &Drive) -> Result<Self::Output, String> {
        Ok(WithTechnology {
            required_technology: (*drive == Drive::Fast).then(|| "precision".into()),
            physical: self.0.expand(catalog, drive)?,
        })
    }
}

fn milestones(unlocked: bool) -> Value {
    json!([
        {"node":Accessible::Planet("nauvis".into()),"unlocked":true},
        {"node":Accessible::Entity("sorter".into()),"unlocked":true},
        {"node":Accessible::Entity("press".into()),"unlocked":true},
        {"node":Accessible::Item("fast".into()),"unlocked":true},
        {"node":Accessible::Item("ore".into()),"unlocked":true},
        {"node":Accessible::Item("die".into()),"unlocked":true},
        {"node":Accessible::Electricity,"unlocked":true},
        {"node":Accessible::Tech("precision".into()),"unlocked":unlocked}
    ])
}

#[test]
fn one_catalog_two_milestone_scopes_and_no_script_calls_during_repricing() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let sorter = Sorter::default();
        let calls = sorter.calls.clone();
        let mut app = App::new().add(factorio::install);
        app.provide::<Provider>(processes::provider(
            "drives",
            1,
            "Drives",
            "Two speeds",
            Drives(sorter),
        ));
        let mut dump = raw();
        dump["technology"] = json!({"precision":{}});
        let mut doc = document();
        let p = &mut doc["projects"][0];
        p["settings"]["all_accessible"] = json!(false);
        p["settings"]["milestones"] = milestones(false);
        p["universes"][0]["overrides"] = json!([{"field":"milestones","value":milestones(true)}]);
        let mut rt = setup(doc, app.try_finish(Games::assemble).unwrap(), dump);
        mode.install(&mut rt);
        // F inherits the ban. Six quiet sorters + three presses + ore = 12.
        // U can use one fast and three quiet sorters within the 4.5 MW cap.
        let local = rt.auto_plan(P, F).unwrap().report.plan.unwrap();
        let joint = rt.auto_plan_universe(P, U).unwrap().report.plan.unwrap();
        close(local.objective, 12.);
        close(joint.objective, 10.);
        for plan in [local, joint] {
            match mode {
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                PlanMode::Optimized => assert!(
                    matches!(plan.method, PlanMethod::ColumnGeneration { added_columns, .. } if added_columns > 0)
                ),
            }
        }
        let setting = |action| AppMessage::Settings {
            project: P,
            target: None,
            action,
        };
        let bypass = |on| setting(SettingAction::replace::<AllAccessible>(on));
        rt.dispatch(bypass(true)).unwrap();
        close(
            rt.auto_plan(P, F).unwrap().report.plan.unwrap().objective,
            10.,
        );
        rt.dispatch(bypass(false)).unwrap();
        // A saved working point still has its physics. As with a native
        // recipe, only an explicit preserve policy may bring it back.
        check_replay(&mut rt);
        for (preserve, expected) in [(true, 10.), (false, 12.)] {
            rt.dispatch(setting(
                SettingAction::replace::<PreserveExistingMechanics>(preserve),
            ))
            .unwrap();
            close(
                rt.auto_plan(P, F).unwrap().report.plan.unwrap().objective,
                expected,
            );
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
}
