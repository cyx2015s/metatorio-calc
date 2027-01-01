//! Price the complete candidate LP once. Compare directly with the original
//! eager report, not with quotes made at the customer's installed factory.
use super::*;
use metatorio_core::PlanColumn;
use metatorio_factorio_engine::analysis::{PriceReport, RecipeStatus};
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::ProductionEntry;
use metatorio_runtime::FactorySnapshot;

fn eager(snap: &FactorySnapshot) -> (usize, PriceReport) {
    let r = snap
        .analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {})
        .unwrap();
    assert!(r.strict_source);
    let AnalysisResult::RecipeLoss(p) = r.result else {
        panic!()
    };
    assert!(!p.quotes);
    (r.variables, p)
}

pub(super) fn compare_ordinary_layout(snap: FactorySnapshot) {
    let (n, full) = eager(&snap);
    let indexed = snap.candidate_recipe_prices(|_, _| {}).unwrap();
    let all = full.recipes.len();
    for (filter, start, take) in [
        (None, 0, all),
        (Some("stamp"), 2, 513),
        (Some("second"), 0, 7),
        (None, all, 1),
    ] {
        let p = indexed.page(start, take, filter).unwrap();
        assert_eq!(n, p.variables);
        assert!(p.strict_source);
        let AnalysisResult::RecipeLoss(replay) = p.result else {
            panic!()
        };
        let expected: Vec<_> = full
            .recipes
            .iter()
            .filter(|r| filter.is_none_or(|name| r.recipe.id.contains(name)))
            .collect();
        assert_eq!(replay.quote_window.unwrap().total, expected.len());
        assert!(!replay.quotes);
        assert_eq!(replay.cost, full.cost);
        assert_eq!(replay.dual_cost, full.dual_cost);
        assert_eq!(
            replay.recipes.len(),
            expected.len().saturating_sub(start).min(take)
        );
        // Also compare every term (including spent fuel or an absent price),
        // exact current-model reduced costs and the solver activity amounts.
        for (a, b) in expected.into_iter().skip(start).zip(replay.recipes) {
            assert_eq!(
                serde_json::to_value(a).unwrap(),
                serde_json::to_value(b).unwrap()
            );
        }
    }
}

#[test]
fn a_tight_budget_prices_all_aliases_but_never_duplicates_the_primal() {
    column_generation_session(|| {
        let mut d = make_nauvis_project("sample", "normal", "normal", 131., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = vec!["a".into(), "b".into()];
        p.planning.preserve_existing_mechanics = true;
        let f = p.factories_mut().next().unwrap();
        f.strict_source = false;
        f.external_inputs.clear();
        let mut reversed = saved(74, true, "stamp", 0);
        reversed
            .mechanic
            .activity
            .components_mut()
            .modules
            .unwrap()
            .modules = vec!["b".into(), "a".into()];
        f.mechanics = vec![
            saved(70, true, "stamp", 130),
            saved(71, false, "stamp", 1),
            saved(72, false, "stamp", 2),
            saved(73, true, "stamp", 2),
            // An incomplete editor draft occupies its original ID, but
            // has no activity and therefore no row in the eager price report.
            saved(75, true, "", 0),
            reversed,
        ]
        .into();
        f.budgets = vec![Budget {
            metric: Indicator::Machines,
            min: None,
            max: Some(0.5),
            penalty: Some(0.2),
        }];
        let mut rt = Runtime::from_document(d).unwrap();
        rt.install_context("bench".into(), PrototypeStore::load(&press(130)).unwrap())
            .unwrap();
        let snap = rt.factory_snapshot(ProjectId(1), FactoryId(2)).unwrap();
        let (columns, old) = eager(&snap);
        // Exclude two disabled generator positions, re-append one explicitly
        // enabled twin and one valid, but noncanonical, manual sequence.
        assert_eq!(old.recipes.len(), 8646);
        let book = snap.candidate_recipe_prices(|_, _| {}).unwrap();
        let mut sum = 0.;
        let mut used = 0;
        let mut saturated = 0;
        for offset in (0..old.recipes.len()).step_by(311) {
            let report = book.page(offset, 311, None).unwrap();
            assert!(report.strict_source);
            assert!(report.variables + 8000 < columns);
            let AnalysisResult::RecipeLoss(batch) = report.result else {
                panic!()
            };
            assert_eq!(batch.quote_window.unwrap().total, old.recipes.len());
            assert!(!batch.quotes);
            assert!((batch.cost - 1.1).abs() < 1e-9);
            assert!((batch.cost - old.cost).abs() < 1e-9);
            assert!((batch.target_prices[0].price - 1.2 / 131.).abs() < 1e-9);
            assert!((batch.budgets[0].usage.charge - 0.1).abs() < 1e-9);
            assert_eq!(batch.recipes.len(), (old.recipes.len() - offset).min(311));
            for (i, row) in batch.recipes.iter().enumerate() {
                let original = &old.recipes[i + offset];
                assert_eq!(row.id, original.id);
                assert_eq!(row.modules, original.modules);
                assert_eq!(row.recipe, original.recipe);
                let k = row.modules.modules.len();
                let expected = 1.2 * (130 - k) as f64 / 131.;
                let rc = row.reduced_cost.unwrap();
                assert!((rc - expected).abs() < 1e-9);
                assert!((rc - original.reduced_cost.unwrap()).abs() < 1e-9);
                assert!((row.budget_cost - 0.2).abs() < 1e-9);
                sum += row.amount;
                if k == 130 {
                    saturated += 1;
                }
                if row.amount > 0. {
                    assert_eq!(k, 130);
                    assert_eq!(row.status, RecipeStatus::Used);
                    used += 1;
                } else if k == 130 {
                    assert_eq!(row.status, RecipeStatus::Marginal);
                }
            }
        }
        // The exact witness may differ across degenerate optima. There is
        // exactly one unit of load, even though 131 fills are interchangeable.
        assert_eq!((used, saturated), (1, 131));
        assert!((sum - 1.).abs() < 1e-9);
    });
}

pub(super) fn interior(snap: FactorySnapshot) {
    let book = snap.candidate_recipe_prices(|_, _| {}).unwrap();
    let AnalysisResult::RecipeLoss(p) = book.page(509, 3, None).unwrap().result else {
        panic!()
    };
    assert_eq!(p.quote_window.unwrap().total, 1198);
    let fills: Vec<_> = p.recipes.iter().map(|r| r.modules.modules.len()).collect();
    assert_eq!(fills, [510, 512, 514]);
    let AnalysisResult::RecipeLoss(overlap) = book.page(510, 1, None).unwrap().result else {
        panic!()
    };
    assert_eq!(overlap.recipes[0].id, p.recipes[1].id);
    assert!((p.recipes[1].amount - 1.).abs() < 1e-8);
    assert_eq!(p.recipes[0].amount, 0.);
    assert_eq!(p.recipes[2].amount, 0.);
    let AnalysisResult::RecipeLoss(manual) = book.page(99, 1, None).unwrap().result else {
        panic!()
    };
    assert_eq!(manual.recipes[0].modules.modules.len(), 100);
    assert_eq!(manual.recipes[0].amount, 0.);
}

#[test]
fn deep_mining_and_orbital_gaps_do_not_renumber_manual_recipes() {
    use metatorio_core::MiningMechanic;

    column_generation_session(|| {
        let mut data = press(2);
        data["item"]["powder"] = json!({"stack_size":20,"weight":1});
        data["resource"] = json!({"ore":{"category":"basic-solid","minable":{"mining_time":1,
        "results":[{"type":"item","name":"powder","amount":1}]}}});
        data["mining-drill"] = json!({"drill":{"resource_categories":["basic-solid"],
        "mining_speed":1,"energy_source":{"type":"void"},"module_slots":130,
        "allowed_effects":["speed"],"allowed_module_categories":["alias"]}});
        let mine = |id, enabled, n| ProductionEntry {
            id: MechanicId(id),
            enabled,
            mechanic: LocalActivity::mining(MiningMechanic {
                resource: "ore".into(),
                machine: "drill".into(),
                fuel: None,
                module_config: ModuleConfig {
                    modules: vec!["b".into(); n],
                    beacons: vec![],
                },
            })
            .into(),
        };
        let mut d = make_nauvis_project("sample", "normal", "normal", 1., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = vec!["a".into(), "b".into()];
        p.planning.preserve_existing_mechanics = true;
        let mut manual = saved(31, true, "stamp", 0);
        manual
            .mechanic
            .activity
            .components_mut()
            .modules
            .unwrap()
            .modules = vec!["b".into(), "a".into()];
        let local = p.factories_mut().next().unwrap();
        local.external_inputs.clear();
        local.mechanics = vec![
            mine(21, true, 1),
            mine(22, true, 2),
            mine(23, false, 2),
            mine(24, false, 3),
            manual,
        ]
        .into();
        with_cap_and_universe(&mut d, 10.);
        let p = &mut d.projects[0];
        let (f, u) = crate::planner::paired(p);
        u.mechanics = f
            .mechanics
            .iter()
            .map(|r| ProductionEntry {
                id: r.id,
                enabled: r.enabled,
                mechanic: PlanColumn::placed(
                    r.mechanic.activity.clone(),
                    Some(Location::planet("nauvis")),
                ),
            })
            .collect();
        let mut rt = Runtime::from_document(d).unwrap();
        rt.install_context("bench".into(), PrototypeStore::load(&data).unwrap())
            .unwrap();
        for scope in [FactoryId(2), FactoryId(3)] {
            let snap = rt.factory_snapshot(ProjectId(1), scope).unwrap();
            let (columns, old) = eager(&snap);
            let book = snap.candidate_recipe_prices(|_, _| {}).unwrap();
            let report = book.page(0, usize::MAX, None).unwrap();
            assert!(report.variables + 8000 < columns);
            let AnalysisResult::RecipeLoss(all) = report.result else {
                panic!()
            };
            assert_eq!(all.recipes.len(), old.recipes.len());
            assert!((all.cost - old.cost).abs() < 1e-8);
            assert!(all.recipes.last().unwrap().id.0 > 8600);
            for (row, expected) in all.recipes.iter().zip(&old.recipes) {
                assert_eq!(row.id, expected.id);
                assert_eq!(row.location, expected.location);
                assert_eq!(row.modules, expected.modules);
                assert!((row.reduced_cost.unwrap() - expected.reduced_cost.unwrap()).abs() < 1e-8);
            }
        }
    });
}
