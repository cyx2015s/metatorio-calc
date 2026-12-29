use ecs_app::{App, Slot};
use metatorio_games::{Capability, Game, Games, Preference, Provider, Service, finish};
use std::sync::Arc;

struct Pigments;
impl Capability for Pigments {
    const GAME: &'static str = "paint";
    const ID: &'static str = "pigments";
    const COMPOSE: bool = true;
    type Provider = dyn Fn() -> &'static str + Send + Sync;
}

struct Canvas;
impl Capability for Canvas {
    const GAME: &'static str = Pigments::GAME;
    const ID: &'static str = "canvas";
    type Provider = ();
}

struct Prepared;
impl Slot for Prepared {
    type Item = &'static str;
}

fn installation(service: Service) -> App {
    let mut app = App::new();
    app.provide::<Game>(Game::new("paint", "Paint", "Oil painting").with_adapters(
        |_, imports, host| {
            for name in imports.take::<Prepared>() {
                host.provide::<Prepared>(name)?;
            }
            Ok(())
        },
    ));
    app.provide::<Service>(service);
    app
}

fn pigments() -> Service {
    Service::new::<Pigments>("Pigments", "Mix paints")
}

fn colour(id: &'static str) -> Provider {
    Provider::new::<Pigments>(id, id, id, Arc::new(move || id))
        .prepare(move |slots| slots.provide::<Prepared>(id))
}

fn check(host: &Games, expected: &[&str]) {
    let prepared = finish(App::new(), |slots| {
        host.bind_adapters(slots)?;
        Ok(slots.take::<Prepared>())
    })
    .unwrap();
    assert_eq!(prepared, expected);
    let applied = host
        .contributors::<Pigments>()
        .unwrap()
        .into_iter()
        .map(|selected| (selected.provider)())
        .collect::<Vec<_>>();
    assert_eq!(applied, expected);
}

#[test]
fn import_and_execution_agree_on_composition_selection_and_disabling() {
    check(&Games::default(), &[]);
    let mut app = installation(pigments());
    check(
        &installation(pigments())
            .try_finish(Games::assemble)
            .unwrap(),
        &[],
    );
    app.provide::<Provider>(colour("red"));
    app.provide::<Provider>(colour("blue"));
    let initial = app.try_finish(Games::assemble).unwrap();
    let mut host = initial.clone();
    check(&host, &["red", "blue"]);
    assert!(host.optional::<Pigments>().unwrap().is_none());
    host.set_preference("paint", "pigments", Preference::Provider("blue".into()))
        .unwrap();
    check(&host, &["blue"]);
    assert!(host.select::<Pigments>(Some("red")).is_err());
    assert_eq!(host.alternatives::<Pigments>().unwrap().len(), 1);
    host.set_preference("paint", "pigments", Preference::Disabled)
        .unwrap();
    check(&host, &[]);
    assert!(host.select::<Pigments>(Some("blue")).is_err());
    check(&initial, &["red", "blue"]);
}

#[test]
fn composition_is_a_contract_and_never_hides_a_broken_extension() {
    struct Impostor;
    impl Capability for Impostor {
        const GAME: &'static str = Pigments::GAME;
        const ID: &'static str = Pigments::ID;
        const COMPOSE: bool = true;
        type Provider = <Pigments as Capability>::Provider;
    }
    let mut app = installation(pigments().requires::<Canvas>());
    app.provide::<Provider>(colour("red"));
    let host = app.try_finish(Games::assemble).unwrap();
    assert!(
        host.contributors::<Pigments>()
            .unwrap_err()
            .contains("canvas")
    );
    assert!(host.contributors::<Canvas>().is_err());
    assert!(host.contributors::<Impostor>().is_err());
    let mut ambiguous = installation(pigments());
    ambiguous.provide::<Provider>(colour("red").preferred());
    assert!(ambiguous.try_finish(Games::assemble).is_err());
}

#[test]
fn a_host_can_disable_one_mechanism_and_keep_the_others() {
    let mut app = installation(pigments());
    for id in ["red", "green", "blue"] {
        app.provide::<Provider>(colour(id));
    }
    let host = app.try_finish(Games::assemble).unwrap();
    let partial =
        metatorio_games::select_providers(host.clone(), "paint/pigments=blue+red").unwrap();
    check(&partial, &["red", "blue"]);
    assert_eq!(
        partial.descriptors()[0].capabilities[0]
            .contributors
            .as_ref()
            .unwrap(),
        &["red", "blue"]
    );
    assert!(partial.select::<Pigments>(Some("green")).is_err());
    for input in ["red+red", "red+", "red+purple"] {
        assert!(
            metatorio_games::select_providers(host.clone(), &format!("paint/pigments={input}"))
                .is_err()
        );
    }
    check(&host, &["red", "green", "blue"]);
}

#[test]
fn a_tool_requiring_an_exact_contributor_tracks_selection_imports_and_late_installation() {
    let mut app = installation(
        Service::new::<Canvas>("Canvas", "Canvas prepared with red and blue")
            .requires_provider::<Pigments>("red")
            .requires_provider::<Pigments>("blue")
            .prepare(|slots| slots.provide::<Prepared>("canvas")),
    );
    app.provide::<Provider>(
        Provider::new::<Canvas>("pair", "Pair", "Pair", Arc::new(())).preferred(),
    );
    app.provide::<Service>(pigments());
    for id in ["blue", "green"] {
        app.provide::<Provider>(colour(id));
    }
    let missing = app.try_finish(Games::assemble).unwrap();
    // The absent red contributor only blocks Canvas. Other pigments remain
    // usable and initial preparation must not run the unavailable tool.
    check(&missing, &["blue", "green"]);
    assert!(
        missing.descriptors()[0].capabilities[0]
            .unavailable
            .as_deref()
            .unwrap()
            .contains("red")
    );
    assert!(missing.select::<Canvas>(Some("pair")).is_err());

    let mut extension = App::new();
    extension.provide::<Provider>(colour("red"));
    let host = finish(extension, |slots| missing.extend(slots)).unwrap();
    let selected = host.select::<Canvas>(None).unwrap();
    assert_eq!(
        (selected
            .required_provider::<Pigments>("red")
            .unwrap()
            .provider)(),
        "red"
    );
    assert_eq!(
        (selected
            .required_provider::<Pigments>("blue")
            .unwrap()
            .provider)(),
        "blue"
    );
    assert!(selected.required_provider::<Pigments>("green").is_err());
    assert!(selected.required::<Pigments>().is_err());
    let prepared = finish(App::new(), |slots| {
        host.bind_adapters(slots)?;
        Ok(slots.take::<Prepared>())
    })
    .unwrap();
    assert_eq!(prepared, ["blue", "green", "red", "canvas"]);
    let limited =
        metatorio_games::select_providers(host.clone(), "paint/pigments=blue+green").unwrap();
    check(&limited, &["blue", "green"]);
    assert!(
        limited
            .resolve("paint", "canvas", Some("pair"))
            .unwrap_err()
            .contains("red")
    );
    assert!(limited.preferred::<Canvas>().unwrap().is_none());
    assert_eq!(
        selected.required_provider::<Pigments>("red").unwrap().id(),
        "red"
    );
}

#[test]
fn a_named_dependency_never_falls_back_to_a_different_default() {
    let mut app = installation(Service::new::<Canvas>("Canvas", "Canvas"));
    app.provide::<Service>(pigments().requires_provider::<Canvas>("paper"));
    app.provide::<Provider>(colour("blue"));
    app.provide::<Provider>(
        Provider::new::<Canvas>("canvas", "Canvas", "Canvas", Arc::new(())).preferred(),
    );
    let games = app.try_finish(Games::assemble).unwrap();
    assert!(games.select::<Canvas>(None).is_ok());
    assert!(
        games
            .contributors::<Pigments>()
            .unwrap_err()
            .contains("paper")
    );
    assert!(
        installation(pigments().requires_provider::<Canvas>("bad/id"))
            .try_finish(Games::assemble)
            .is_err()
    );
}

#[test]
fn appending_import_steps_preserves_service_and_provider_setup_in_order() {
    let mut app = installation(
        pigments()
            .prepare(|s| s.provide::<Prepared>("base"))
            .prepare(|s| s.provide::<Prepared>("palette")),
    );
    app.provide::<Provider>(colour("red").prepare(|s| s.provide::<Prepared>("oxide")));
    app.provide::<Provider>(colour("blue").prepare(|s| s.provide::<Prepared>("lapis")));
    let mut games = app.try_finish(Games::assemble).unwrap();
    let imports = |host: &Games| {
        finish(App::new(), |slots| {
            host.bind_adapters(slots)?;
            Ok(slots.take::<Prepared>())
        })
        .unwrap()
    };
    assert_eq!(
        imports(&games),
        ["base", "palette", "red", "oxide", "blue", "lapis"]
    );
    games
        .set_preference("paint", "pigments", Preference::Provider("blue".into()))
        .unwrap();
    assert_eq!(imports(&games), ["base", "palette", "blue", "lapis"]);
    games
        .set_preference("paint", "pigments", Preference::Disabled)
        .unwrap();
    assert!(imports(&games).is_empty());
}

#[test]
fn failing_hook_cannot_be_replaced_by_another_or_allow_partial_imports() {
    let mut app = installation(pigments());
    app.provide::<Provider>(
        colour("red")
            .prepare(|_| Err("missing red".into()))
            .prepare(|_| panic!("a later hook ran after failure")),
    );
    let games = app.try_finish(Games::assemble).unwrap();
    let failure = finish(App::new(), |slots| games.bind_adapters(slots))
        .unwrap_err()
        .to_string();
    assert!(
        failure.contains("paint/pigments/red") && failure.contains("missing red"),
        "{failure}"
    );
}

#[test]
fn multiple_adapters_receive_one_set_of_imports_in_order() {
    struct CanvasInput;
    impl Slot for CanvasInput {
        type Item = &'static str;
    }
    let mut app = App::new();
    app.provide::<Game>(
        Game::new("paint", "Paint", "Oil painting")
            .with_adapters(|_, imports, out| {
                assert_eq!(imports.take::<Prepared>(), ["red"]);
                imports.provide::<CanvasInput>("dry pigment")?;
                out.provide::<Prepared>("first")
            })
            .with_adapters(|_, imports, out| {
                assert!(imports.provide::<Prepared>("cannot reopen").is_err());
                assert_eq!(imports.take::<CanvasInput>(), ["dry pigment"]);
                out.provide::<Prepared>("second")
            }),
    );
    app.provide::<Service>(pigments());
    app.provide::<Provider>(colour("red"));
    let games = app.try_finish(Games::assemble).unwrap();
    let result = finish(App::new(), |slots| {
        games.bind_adapters(slots)?;
        Ok(slots.take::<Prepared>())
    })
    .unwrap();
    assert_eq!(result, ["first", "second"]);
}
