use super::*;
use metatorio_blueprint::{Dense, SolarArray};
use metatorio_games::Preference;
use metatorio_runtime::factorio;

fn installation() -> Games {
    let mut app = App::new()
        .add(factorio::install_game)
        .add(install_service)
        .add(install_automatic);
    // Two registrations can share an implementation. No native planner has
    // any of these IDs or labels. Keep a non-applicable provider first.
    app.provide::<Provider>(Provider::new::<Layout>(
        "material",
        "Production",
        "Material area",
        Arc::new(Policy::Planner(Arc::new(Dense))),
    ));
    let panels = Arc::new(Policy::Planner(Arc::new(SolarArray)));
    for (id, label) in [("field", "Solar field"), ("roof", "Rooftop")] {
        app.provide::<Provider>(Provider::new::<Layout>(
            id,
            label,
            "Solar array",
            panels.clone(),
        ));
    }
    app.try_finish(Games::assemble).unwrap()
}

#[test]
fn registry_names_order_and_pins_are_authoritative() {
    let mut games = installation();
    let menu = available(&games).unwrap();
    let choices = |games: &Games, requested: Option<&str>| {
        choose(games, requested)
            .unwrap()
            .into_iter()
            .map(|(info, _)| info)
            .collect::<Vec<_>>()
    };
    assert_eq!(menu, choices(&games, None));
    assert_eq!(
        menu.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["material", "field", "roof"]
    );
    assert_eq!(menu[2].label, "Rooftop");
    assert_eq!(
        games.select::<Layout>(None).unwrap().id(),
        "factorio.automatic"
    );
    assert_eq!(choices(&games, Some("factorio.automatic")), menu);
    assert!(choose(&games, Some("factorio.solar-array")).is_err());

    games
        .set_preference(
            factorio::ID,
            Layout::ID,
            Preference::Provider("roof".into()),
        )
        .unwrap();
    assert_eq!(choices(&games, None), [menu[2].clone()]);
    assert_eq!(choices(&games, Some("field")), [menu[1].clone()]);
    assert_eq!(available(&games).unwrap(), menu);
    games
        .set_preference(factorio::ID, Layout::ID, Preference::Disabled)
        .unwrap();
    assert!(available(&games).is_err());
    assert!(choose(&games, None).is_err());
    assert!(choose(&games, Some("roof")).is_err());

    let empty = App::new()
        .add(factorio::install_game)
        .add(install_service)
        .try_finish(Games::assemble)
        .unwrap();
    assert!(choose(&empty, None).is_err());
}

#[test]
fn explicit_only_contracts_and_automatic_choices_use_the_same_frozen_registration() {
    let mut app = App::new().add(factorio::install_game).add(install_service);
    register(&mut app, Arc::new(Dense));
    let explicit = app.try_finish(Games::assemble).unwrap();
    assert!(explicit.select::<Layout>(None).is_err());
    assert!(choose(&explicit, None).is_err());
    let automatic = App::new()
        .add(install_automatic)
        .try_finish(|slots| explicit.extend(slots))
        .unwrap();
    let mut extension = App::new();
    register(&mut extension, Arc::new(SolarArray));
    let expanded = extension
        .try_finish(|slots| automatic.extend(slots))
        .unwrap();
    assert_eq!(choose(&automatic, None).unwrap().len(), 1);
    assert_eq!(choose(&expanded, None).unwrap().len(), 2);
    assert_eq!(
        choose(&expanded, Some("factorio.solar-array"))
            .unwrap()
            .len(),
        1
    );
    let command = expand(&expanded, expanded.select::<Layout>(None).unwrap()).unwrap();
    let physical = available(&expanded).unwrap();
    assert_eq!(
        command.into_iter().map(|(p, _)| p).collect::<Vec<_>>(),
        physical
    );
}

#[cfg(feature = "highs")]
#[test]
fn workspace_and_game_report_the_invoked_registration_on_the_same_solve() {
    use metatorio_games::Source;
    let games = installation();
    let document = super::tests::mixed();
    let dump = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json"),
    )
    .unwrap();
    let session = games
        .open(
            factorio::ID,
            Source {
                document: &document,
                data: Some(&dump),
            },
            "{}",
        )
        .unwrap();
    // The transport records the selection policy. The generated layout
    // identifies the actual registration that supplied the verified result.
    let implicit = session.run(Some(Layout::ID), None, "{}").unwrap();
    assert_eq!(implicit.provider.as_deref(), Some("factorio.automatic"));
    assert_eq!(implicit.result["result"]["planner"]["id"], "field");
    let project = session.read::<Project>().unwrap();
    let AnalysisScope::Factory(factory) = project.scope() else {
        panic!("expected a local factory")
    };
    let snapshot = project
        .runtime()
        .solve_snapshot_inputs(project.id(), factory)
        .unwrap();
    let ports = metatorio_blueprint::FluidPortRegistry::for_store(project.store());
    let workspace = |requested: Option<&str>| {
        BlueprintGenerateOptions {
            planner: requested.map(str::to_owned),
            ..Default::default()
        }
        .generate_for(&snapshot, ports.clone())
    };
    let error = workspace(Some("material")).unwrap_err();
    assert!(
        error.contains("material") && error.contains("不适用"),
        "{error}"
    );
    let automatic = workspace(None).unwrap();
    assert_eq!(automatic.planner.id, "field");
    assert!(automatic.verification_passed);
    assert_eq!(
        implicit.result["result"]["boundary"],
        serde_json::to_value(&automatic.boundary).unwrap()
    );
    let direct = session.run(Some(Layout::ID), Some("roof"), "{}").unwrap();
    let result = &direct.result["result"];
    assert_eq!(direct.provider.as_deref(), Some("roof"));
    assert_eq!(result["planner"]["id"], "roof");
    assert_eq!(result["planner"]["label"], "Rooftop");
    assert_eq!(result["verification_passed"], true);
    assert_eq!(
        result["boundary"],
        serde_json::to_value(&automatic.boundary).unwrap()
    );
}
