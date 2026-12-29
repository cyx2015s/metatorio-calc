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
