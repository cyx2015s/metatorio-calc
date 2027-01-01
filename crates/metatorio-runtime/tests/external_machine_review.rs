//! Real SE regression with archived prices and a pinned set of invalid
//! configurations. Input files never become save destinations.
use metatorio_data::dump;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::MechanicId;
use metatorio_factorio_project::{AppMessage, HistoryAction, ProjectImport};
use metatorio_runtime::*;
use std::{fs, path::PathBuf, time::Instant};

#[test]
#[ignore = "requires the archived SE projects and their game dump"]
fn disable_only_the_known_fixed_recipe_conflicts() {
    let path =
        PathBuf::from(std::env::var_os("METATORIO_SE_EXAMPLES").expect("METATORIO_SE_EXAMPLES"));
    let source = std::env::var_os("METATORIO_CONTEXT_DUMP").expect("METATORIO_CONTEXT_DUMP");
    let store = dump::parse(&fs::read(source).unwrap()).unwrap().store;
    let out = std::env::var_os("METATORIO_REVIEW_COPIES").map(PathBuf::from);
    if let Some(dir) = &out {
        fs::create_dir(dir).unwrap(); // Always a new directory
    }
    for (name, ids, expected_cost) in [
        (
            "current-factory",
            &[1004, 1005, 1356, 1842, 1844, 1848, 1849, 1881, 1882, 2210][..],
            1_340_023.545_919_775_3,
        ),
        ("default", &[3273, 3274], 1_776.567_825_604_563_3),
        ("default-relaxed", &[4718, 4719], 1_776.567_825_604_563_3),
    ] {
        let filename = format!("{name}.metatorio");
        let input = path.join(&filename);
        let raw = fs::read(&input).unwrap();
        let mut runtime = Runtime::new();
        runtime.load_document_file(&input).unwrap();
        let before = runtime.state().read_snapshot();
        let owner = before.project_rows().next().unwrap();
        let p = owner.id();
        let (f, original) = owner.factories().next().unwrap();
        runtime
            .install_context(owner.context_id().unwrap().to_owned(), store.clone())
            .unwrap();
        assert!(
            runtime
                .solve(p, f)
                .unwrap_err()
                .to_string()
                .contains("固定使用配方")
        );
        let target = f;
        let time = Instant::now();
        let review = runtime
            .machine_review_snapshot(p, target)
            .unwrap()
            .inspect()
            .unwrap();
        let check = time.elapsed();
        let selected = review
            .issues
            .iter()
            .map(|issue| issue.mechanic.0)
            .collect::<Vec<_>>();
        assert_eq!(selected, ids);
        let edit = AppMessage::DisableIncompatible {
            project: p,
            target,
            mechanics: ids.iter().copied().map(MechanicId).collect(),
        };
        let time = Instant::now();
        runtime.dispatch_checked(&review.guard, edit).unwrap();
        let commit = time.elapsed();
        let edited = runtime.state().read_scope(p, target).unwrap();
        assert_eq!(edited.len(), original.len());
        for (old, new) in original.rows().zip(edited.rows()) {
            assert_eq!(old.id, new.id);
            assert_eq!(new.enabled, old.enabled && !ids.contains(&old.id.0));
        }
        // Preserve file equivalence, including inactive rows and all other projects.
        let mut expected = before.export_document();
        for row in &mut expected.projects[0]
            .factories_mut()
            .next()
            .unwrap()
            .mechanics
        {
            if ids.contains(&row.id.0) {
                row.enabled = false;
            }
        }
        assert_eq!(expected, runtime.state().read_snapshot().export_document());
        runtime
            .dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
            .unwrap();
        assert_eq!(
            runtime.state().read_snapshot().export_document(),
            before.export_document()
        );
        runtime
            .dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            })
            .unwrap();
        assert_eq!(runtime.state().read_snapshot().export_document(), expected);
        let SolveStatus::Solved {
            cost,
            mechanics,
            flows,
        } = runtime.solve(p, f).unwrap().into_result().status
        else {
            panic!("{name} infeasible")
        };
        println!(
            "{name}: check {check:?}, commit {commit:?}, disabled {selected:?}, cost {cost:.13}, active {}, flows {}",
            mechanics.iter().filter(|m| m.amount > 0.).count(),
            flows.len()
        );
        assert!((cost - expected_cost).abs() < 1e-8);
        assert!(mechanics.iter().all(|m| !ids.contains(&m.mechanic.0)));
        if let Some(dir) = &out {
            let file = dir.join(&filename);
            runtime.save_document_file(p, &file).unwrap();
            let saved = ProjectImport::read(&file).unwrap().into_document().unwrap();
            assert_eq!(saved.projects, expected.projects);
        }
        assert_eq!(raw, fs::read(&input).unwrap());
    }
}
