//! Real game capture -> Lua choices -> frozen catalog -> World settings.
//! This is intentionally an external client. There is no Py-specific host API.
use metatorio_activity_io::editor::Change;
use metatorio_core::Accessible;
use metatorio_data::profile;
use metatorio_extensions::{Extensions, profiles::ProfileSource};
use metatorio_factorio_project::{AppMessage, ApplicationAction, SettingAction, settings::fields};
use metatorio_runtime::Runtime;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[test]
#[ignore = "set METATORIO_TURD_BASE to the data-raw-dump.json next to turd/unresearched.json"]
fn a_project_can_research_an_independent_route_but_cannot_reopen_a_retired_grant() {
    let path = PathBuf::from(std::env::var_os("METATORIO_TURD_BASE").expect("METATORIO_TURD_BASE"));
    let source = ProfileSource::new(fs::read(&path).unwrap());
    let capture =
        fs::read_to_string(path.parent().unwrap().join("turd/unresearched.json")).unwrap();
    let compiler = Extensions::profiles([Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/py-turd/profile.json")
        .canonicalize()
        .unwrap()])
    .unwrap();
    let build = |fields: &[(&str, &str)]| {
        let edits = fields
            .iter()
            .map(|&(id, value)| Change {
                id: format!("metatorio-py-turd/{id}"),
                value: value.into(),
            })
            .collect();
        let rules = compiler
            .preview(&source, &capture, edits)
            .unwrap()
            .into_rules()
            .unwrap();
        profile::prepare(source.bytes(), &rules).unwrap().store
    };
    let mut runtime = Runtime::new();
    let context = "py".to_owned();
    runtime
        .install_context(context.clone(), build(&[]))
        .unwrap();
    runtime.set_active_context(Some(context.clone()));
    runtime
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "Science".into(),
        }))
        .unwrap();
    let project = runtime.state().project_rows().last().unwrap().id();
    let edit = |r: &mut Runtime, action| {
        r.dispatch(AppMessage::Settings {
            project,
            target: None,
            action,
        })
        .unwrap();
    };
    let unlocked = |r: &Runtime, recipe: &str| {
        r.project_accessibility(project)
            .unwrap()
            .is_accessible(&Accessible::recipe(recipe.into()))
    };
    const SHARED: &str = "xeno-codex";
    const EXCLUSIVE: &str = "acid-gas-fawogae";
    const UNFLAGGED: &str = "desulfurizator-unit";
    let xeno = Accessible::technology("xeno".into());

    // The observed force does not have this recipe. A user setting cannot
    // reintroduce an excluded production route into the frozen catalog.
    edit(
        &mut runtime,
        SettingAction::replace::<fields::AllAccessible>(true),
    );
    assert!(!unlocked(&runtime, SHARED));
    edit(
        &mut runtime,
        SettingAction::replace::<fields::AllAccessible>(false),
    );
    edit(
        &mut runtime,
        SettingAction::AddMilestone {
            node: xeno.clone(),
            unlocked: true,
        },
    );
    assert!(!unlocked(&runtime, SHARED));
    let observed = runtime.project_settings_snapshot(project).unwrap();

    let plan = ("@scope", "research");
    runtime
        .install_context(context.clone(), build(&[plan]))
        .unwrap();
    assert!(unlocked(&runtime, SHARED));
    assert!(!unlocked(&runtime, EXCLUSIVE));
    observed.resolve_accessibility();
    assert!(!runtime.cache_accessibility_if_current(&observed));
    edit(
        &mut runtime,
        SettingAction::SetMilestoneUnlocked {
            node: xeno,
            unlocked: false,
        },
    );
    edit(
        &mut runtime,
        SettingAction::AddMilestone {
            node: Accessible::technology("desulfurization".into()),
            unlocked: false,
        },
    );
    assert!(!unlocked(&runtime, SHARED));
    assert!(!unlocked(&runtime, UNFLAGGED));

    // A positive grant does not require the two unrelated technologies.
    runtime
        .install_context(context, build(&[plan, ("fawogae-upgrade", "acidosis")]))
        .unwrap();
    for name in [SHARED, UNFLAGGED, EXCLUSIVE] {
        assert!(unlocked(&runtime, name), "{name}");
    }
}
