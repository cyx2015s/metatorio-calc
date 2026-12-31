use ecs_app::App;
use metatorio_games::{Capability, Game, Games, Preference, Provider, Service};
use std::sync::Arc;

struct Catalogue;
impl Capability for Catalogue {
    const GAME: &'static str = "studio";
    const ID: &'static str = "catalogue";
    type Provider = dyn for<'a> Fn(&'a [String]) -> Option<&'a str> + Send + Sync;
}

struct Impostor;
impl Capability for Impostor {
    const GAME: &'static str = Catalogue::GAME;
    const ID: &'static str = Catalogue::ID;
    // Even the exact same signature cannot impersonate another SDK.
    type Provider = <Catalogue as Capability>::Provider;
}

fn game(app: &mut App) {
    app.provide::<Game>(Game::new("studio", "Studio", "Making pottery"));
}

fn service() -> Service {
    Service::new::<Catalogue>("Catalogue", "Browse the clays")
}

fn provider(id: &str) -> Provider {
    Provider::new::<Catalogue>(
        id,
        "Artisan",
        "First available",
        Arc::new(|list| list.first().map(String::as_str)),
    )
}

fn base(app: &mut App) {
    app.provide::<Service>(service());
    app.provide::<Provider>(provider("basic").preferred());
    game(app);
}

#[test]
fn games_can_share_public_service_and_provider_names_without_sharing_types() {
    struct Colours;
    impl Capability for Colours {
        const GAME: &'static str = "dye";
        const ID: &'static str = Catalogue::ID;
        type Provider = dyn Fn(u8) -> [u8; 3] + Send + Sync;
    }
    let mut extension = App::new();
    extension.provide::<Game>(Game::new("dye", "Dye", "Colour selection"));
    extension.provide::<Service>(Service::new::<Colours>("Colours", "Look up RGB"));
    extension.provide::<Provider>(
        Provider::new::<Colours>("basic", "Grey", "Equal channels", Arc::new(|v| [v; 3]))
            .preferred(),
    );
    let mut games = extension.add(base).try_finish(Games::assemble).unwrap();
    games
        .set_preference("studio", "catalogue", Preference::Disabled)
        .unwrap();
    assert!(games.select::<Catalogue>(None).is_err());
    let colours = games.select::<Colours>(None).unwrap();
    assert_eq!(colours.id(), "basic");
    assert_eq!((colours.provider)(42), [42; 3]);

    // A disabled host preference cannot hide conflicting registrations.
    let mut competing = App::new();
    competing.provide::<Provider>(provider("other").preferred());
    assert!(competing.try_finish(|s| games.extend(s)).is_err());
    assert_eq!((colours.provider)(0), [0; 3]);
}

#[test]
fn selection_is_host_local_and_explicit_overrides_are_checked() {
    let mut app = App::new();
    app.provide::<Provider>(Provider::new::<Catalogue>(
        "last",
        "Reverse",
        "Last available",
        Arc::new(|list| list.last().map(String::as_str)),
    ));
    let before = app.add(base).try_finish(Games::assemble).unwrap();
    assert_eq!(
        before.optional::<Catalogue>().unwrap().unwrap().id(),
        "basic"
    );
    let mut host = before.clone();
    let choose = |host: &mut Games, value| host.set_preference("studio", "catalogue", value);
    choose(&mut host, Preference::Default).unwrap();
    assert!(choose(&mut host, Preference::Provider("unknown".into())).is_err());
    assert!(host.same_instance(&before));

    choose(&mut host, Preference::Provider("last".into())).unwrap();
    assert!(!host.same_instance(&before));
    assert_eq!(
        before.resolve("studio", "catalogue", None).unwrap(),
        "basic"
    );
    let names = vec!["kaolin".into(), "iron".into()];
    let choice = host.select::<Catalogue>(None).unwrap();
    assert_eq!(host.optional::<Catalogue>().unwrap().unwrap().id(), "last");
    assert_eq!(choice.id(), "last");
    assert_eq!((choice.provider)(&names), Some("iron"));
    let worker = choice.shared();
    let explicit = host.select::<Catalogue>(Some("basic")).unwrap();
    assert!(choice.is_implementation(&worker));
    assert!(!explicit.is_implementation(&worker));
    assert_eq!((explicit.provider)(&names), Some("kaolin"));
    assert!(host.select::<Catalogue>(Some("")).is_err());
    assert!(host.resolve("studio", "catalogue", Some("stale")).is_err());
    let menu = host.descriptors();
    let tab = &menu[0].capabilities[0];
    assert_eq!(tab.default_provider.as_deref(), Some("last"));
    assert_eq!(tab.providers[0].label, "Reverse");
    assert_eq!(tab.providers[1].id, "basic");
    assert!(tab.unavailable.is_none());

    choose(&mut host, Preference::Disabled).unwrap();
    assert!(host.optional::<Catalogue>().unwrap().is_none());
    assert!(host.optional::<Impostor>().is_err());
    assert!(
        host.resolve("studio", "catalogue", None)
            .unwrap_err()
            .contains("禁用")
    );
    assert!(host.select::<Catalogue>(Some("basic")).is_err());
    let disabled = &host.descriptors()[0].capabilities[0];
    assert!(disabled.unavailable.as_deref().unwrap().contains("已禁用"));
    assert!(disabled.default_provider.is_none());
    // Previously dispatched workers keep the borrowed implementation alive.
    std::thread::spawn(move || assert_eq!(worker(&names), Some("iron")))
        .join()
        .unwrap();

    choose(&mut host, Preference::Default).unwrap();
    assert_eq!(host.resolve("studio", "catalogue", None).unwrap(), "basic");
    assert!(!host.same_instance(&before));
    let other = App::new().add(base).try_finish(Games::assemble).unwrap();
    assert_eq!(host.descriptors()[0].id, other.descriptors()[0].id);
    assert!(!host.same_instance(&other));
}

#[test]
fn optional_and_explicit_only_services_can_be_extended_atomically() {
    assert!(Games::default().optional::<Catalogue>().unwrap().is_none());
    assert!(
        App::new()
            .add(game)
            .try_finish(Games::assemble)
            .unwrap()
            .optional::<Catalogue>()
            .unwrap()
            .is_none()
    );
    let mut app = App::new().add(game);
    app.provide::<Service>(service());
    let headless = app.try_finish(Games::assemble).unwrap();
    assert!(headless.optional::<Catalogue>().unwrap().is_none());
    assert!(
        headless
            .select::<Catalogue>(None)
            .unwrap_err()
            .contains("未安装")
    );

    let mut desktop = App::new();
    desktop.provide::<Provider>(provider("desk"));
    let installed = desktop.try_finish(|s| headless.extend(s)).unwrap();
    assert!(installed.optional::<Catalogue>().unwrap().is_none());
    assert!(headless.select::<Catalogue>(Some("desk")).is_err());
    assert!(
        installed
            .select::<Catalogue>(None)
            .unwrap_err()
            .contains("明确选择")
    );
    assert_eq!(
        installed.select::<Catalogue>(Some("desk")).unwrap().id(),
        "desk"
    );

    let mut duplicate = App::new();
    duplicate.provide::<Provider>(provider("new"));
    duplicate.provide::<Provider>(provider("desk"));
    assert!(
        duplicate
            .try_finish(|s| installed.extend(s))
            .unwrap_err()
            .contains("desk")
    );
    assert!(installed.select::<Catalogue>(Some("new")).is_err());
    assert!(
        App::new()
            .try_finish(|s| installed.extend(s))
            .unwrap()
            .same_instance(&installed)
    );
}

#[test]
fn marker_and_registration_faults_fail_closed() {
    let fail = |app: App| app.try_finish(Games::assemble).unwrap_err();
    let base = || App::new().add(base);
    assert!(fail(base().add(game)).contains("studio"));
    let mut duplicate = base();
    duplicate.provide::<Service>(service());
    assert!(fail(duplicate).contains("catalogue"));
    let mut conflicting = base();
    conflicting.provide::<Provider>(provider("competing").preferred());
    let message = fail(conflicting);
    assert!(message.contains("basic") && message.contains("competing"));
    let mut absent = App::new();
    absent.provide::<Service>(service());
    assert!(fail(absent).contains("studio"));
    let mut orphan = App::new().add(game);
    orphan.provide::<Provider>(provider("stray"));
    assert!(fail(orphan).contains("catalogue"));
    let mut wrong = base();
    wrong.provide::<Provider>(Provider::new::<Impostor>(
        "fake",
        "Fake",
        "Old interface",
        Arc::new(|_| None),
    ));
    assert!(fail(wrong).contains("类型"));
    let games = base().try_finish(Games::assemble).unwrap();
    assert!(
        games
            .select::<Impostor>(Some("basic"))
            .unwrap_err()
            .contains("类型")
    );
    assert!(
        games
            .resolve("unknown", "catalogue", Some("basic"))
            .is_err()
    );
    assert!(games.resolve("studio", "unknown", Some("basic")).is_err());
    for malformed in ["", "with spaces", "name/field", "-flag"] {
        let mut app = base();
        app.provide::<Provider>(provider(malformed));
        assert!(fail(app).contains("ID"));
    }
    let mut app = App::new();
    app.provide::<Game>(Game::new("typo", " ", "Unlabelled"));
    assert!(fail(app).contains("标题"));
}

struct Printing;
impl Capability for Printing {
    const GAME: &'static str = "studio";
    const ID: &'static str = "print";
    type Provider = dyn Fn() + Send + Sync;
}

fn printer(app: &mut App) {
    app.provide::<Service>(
        Service::new::<Printing>("Print", "Print the clay list").requires::<Catalogue>(),
    );
    app.provide::<Provider>(
        Provider::new::<Printing>("poster", "Poster", "Poster", Arc::new(|| {})).preferred(),
    );
}

#[test]
fn discovery_and_dispatch_agree_on_required_default_providers() {
    let absent = App::new()
        .add(game)
        .add(printer)
        .try_finish(Games::assemble)
        .unwrap();
    let assert_blocked = |g: &Games| {
        let discovered = &g.descriptors()[0].capabilities[0];
        assert_eq!(discovered.id, "print");
        let reason = discovered.unavailable.as_deref().unwrap();
        assert!(reason.contains("studio/catalogue"));
        assert_eq!(g.select::<Printing>(Some("poster")).unwrap_err(), reason);
        assert_eq!(g.alternatives::<Printing>().unwrap_err(), reason);
        assert!(discovered.default_provider.is_none());
        assert!(g.optional::<Printing>().unwrap().is_none());
    };
    assert_blocked(&absent);
    let mut later = App::new();
    later.provide::<Service>(service());
    later.provide::<Provider>(provider("later"));
    let mut host = later.try_finish(|slots| absent.extend(slots)).unwrap();
    assert_blocked(&host);
    host.set_preference("studio", "catalogue", Preference::Provider("later".into()))
        .unwrap();
    assert_eq!(host.select::<Printing>(None).unwrap().id(), "poster");
    assert!(host.descriptors()[0].capabilities[0].unavailable.is_none());
    assert_blocked(&absent);
    host.set_preference("studio", "catalogue", Preference::Disabled)
        .unwrap();
    assert_blocked(&host);
}

struct Studio;
impl metatorio_games::Document for Studio {
    const GAME: &'static str = "studio";
    type Solve = metatorio_games::Empty;
    type Selection = metatorio_games::Empty;
    fn open(
        _: &Games,
        _: &mut metatorio_games::Slots<'_>,
        _: metatorio_games::Source<'_>,
        _: Self::Selection,
    ) -> Result<Self, String> {
        unreachable!("embedded workspace handles its own import")
    }
    fn solve(&self, _: Self::Solve) -> Result<impl metatorio_games::Response, String> {
        Ok(())
    }
}
fn embedded(app: &mut App) {
    app.provide::<Game>(Game::document::<Studio>("Studio", "Making pottery"));
}

#[test]
fn preparation_obeys_dependencies_without_reordering_discovery() {
    struct Clays;
    impl ecs_app::Slot for Clays {
        type Item = String;
    }
    struct Printed;
    impl ecs_app::Slot for Printed {
        type Item = String;
    }

    let prepare = |games: &Games| {
        let mut printed = Vec::new();
        games
            .prepare::<Studio>(|slots| {
                printed = slots.take::<Printed>();
                Ok(())
            })
            .unwrap();
        printed
    };
    // The consumer is installed first. Taking an empty slot seals it,
    // so the producer must run first even after a late extension.
    let mut app = App::new().add(embedded);
    app.provide::<Service>(
        Service::new::<Printing>("Print", "Print the clay list")
            .requires::<Catalogue>()
            .prepare(|slots| {
                let clays = slots.take::<Clays>();
                slots.provide::<Printed>(clays.join(","))
            }),
    );
    app.provide::<Provider>(
        Provider::new::<Printing>("poster", "Poster", "Poster", Arc::new(|| {}))
            .prepare(|slots| slots.provide::<Printed>("poster".into())),
    );
    let blocked = app.try_finish(Games::assemble).unwrap();
    assert!(prepare(&blocked).is_empty());

    let mut later = App::new();
    let name = "kaolin".to_owned();
    later.provide::<Service>(service().prepare(move |slots| slots.provide::<Clays>(name.clone())));
    later.provide::<Provider>(
        provider("basic")
            .preferred()
            .prepare(|slots| slots.provide::<Clays>("red".into())),
    );
    later.provide::<Provider>(
        provider("extra").prepare(|slots| slots.provide::<Clays>("grey".into())),
    );
    let enabled = later.try_finish(|slots| blocked.extend(slots)).unwrap();
    assert_eq!(enabled.descriptors()[0].capabilities[0].id, "print");
    assert!(enabled.select::<Printing>(None).is_err());
    assert!(enabled.select::<Printing>(Some("poster")).is_ok());
    assert_eq!(prepare(&enabled), ["kaolin,red,grey", "poster"]);

    let mut disabled = enabled.clone();
    disabled
        .set_preference("studio", "catalogue", Preference::Disabled)
        .unwrap();
    assert!(prepare(&disabled).is_empty());
    assert_eq!(prepare(&enabled), ["kaolin,red,grey", "poster"]);
}

#[test]
fn an_import_setup_error_identifies_the_non_default_provider() {
    let mut app = App::new().add(embedded);
    app.provide::<Service>(service());
    app.provide::<Provider>(provider("basic").preferred());
    app.provide::<Provider>(provider("extra").prepare(|_| Err("invalid registration".into())));
    let games = app.try_finish(Games::assemble).unwrap();
    let error = games.prepare::<Studio>(|_| Ok(())).unwrap_err();
    assert!(error.contains("studio/catalogue/extra"), "{error}");
    assert!(error.contains("invalid registration"), "{error}");
}

#[test]
fn broken_capability_graph_is_rejected_even_if_no_providers_are_ready() {
    let mut cycle = App::new().add(game).add(printer);
    cycle.provide::<Service>(service().requires::<Printing>());
    assert!(
        cycle
            .try_finish(Games::assemble)
            .unwrap_err()
            .contains("cyclic order")
    );
    let mut forged = App::new().add(base);
    forged.provide::<Service>(Service::new::<Printing>("Print", "Print").requires::<Impostor>());
    assert!(
        forged
            .try_finish(Games::assemble)
            .unwrap_err()
            .contains("类型不匹配")
    );
}

#[test]
fn required_borrows_only_declared_direct_dependencies_of_this_installation() {
    struct SendPoster;
    impl Capability for SendPoster {
        const GAME: &'static str = "studio";
        const ID: &'static str = "send";
        type Provider = ();
    }
    struct OtherCatalogue;
    impl Capability for OtherCatalogue {
        const GAME: &'static str = "gallery";
        const ID: &'static str = Catalogue::ID;
        type Provider = <Catalogue as Capability>::Provider;
    }
    let mut app = App::new().add(base).add(printer);
    app.provide::<Service>(
        Service::new::<SendPoster>("Send", "Share poster").requires::<Printing>(),
    );
    app.provide::<Provider>(
        Provider::new::<SendPoster>("mail", "Mail", "Post", Arc::new(())).preferred(),
    );
    app.provide::<Provider>(provider("second"));
    let mut g = app.try_finish(Games::assemble).unwrap();
    let saved = g.clone();
    let poster = saved.optional::<SendPoster>().unwrap().unwrap();
    let chosen = poster.required::<Printing>().unwrap();
    assert!(
        poster
            .required::<Catalogue>()
            .unwrap_err()
            .contains("未声明")
    );
    assert!(chosen.required::<Impostor>().unwrap_err().contains("类型"));
    assert!(
        chosen
            .required::<OtherCatalogue>()
            .unwrap_err()
            .contains("未声明")
    );
    g.set_preference("studio", "catalogue", Preference::Provider("second".into()))
        .unwrap();
    assert_eq!(chosen.required::<Catalogue>().unwrap().id(), "basic");
    for selected in g.alternatives::<Printing>().unwrap() {
        assert_eq!(selected.required::<Catalogue>().unwrap().id(), "second");
    }
    g.set_preference("studio", "catalogue", Preference::Disabled)
        .unwrap();
    assert!(g.select::<SendPoster>(Some("mail")).is_err());
    assert_eq!(chosen.required::<Catalogue>().unwrap().id(), "basic");
}

#[test]
fn each_adapter_gets_its_own_import_slots_even_when_the_host_uses_the_same_type() {
    struct Width;
    impl ecs_app::Slot for Width {
        type Item = u8;
    }
    struct Yarn;
    impl Capability for Yarn {
        const GAME: &'static str = "loom";
        const ID: &'static str = "yarn";
        type Provider = ();
    }
    let mut app = App::new();
    for (id, w) in [("studio", 5), ("loom", 9)] {
        app.provide::<Game>(
            Game::new(id, id, id).with_adapters(move |_, imports, host| {
                assert_eq!(imports.take::<Width>(), [w]);
                host.provide::<Width>(w)
            }),
        );
    }
    app.provide::<Service>(service().prepare(|s| s.provide::<Width>(5)));
    app.provide::<Provider>(provider("basic").preferred());
    app.provide::<Service>(Service::new::<Yarn>("Skein", "Yarn width"));
    app.provide::<Provider>(
        Provider::new::<Yarn>("wool", "Wool", "Thickness", Arc::new(()))
            .prepare(|s| s.provide::<Width>(9)),
    );
    let host = app.try_finish(Games::assemble).unwrap();
    let mut app = App::new();
    app.provide::<Width>(1);
    let widths = metatorio_games::finish(app, |s| {
        host.bind_adapters(s)?;
        Ok(s.take::<Width>())
    })
    .unwrap();
    assert_eq!(widths, [1, 5, 9]);
}
