//! cargo run -p metatorio-native --no-default-features --features desktop,workshop --example workshop
use ecs_app::App;
use metatorio_games::Games;
use metatorio_native::desktop;

fn installation() -> Result<Games, String> {
    App::new()
        .add(metatorio_foundry::install)
        .try_finish(Games::assemble)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    desktop::run_games("Metatorio · 黄铜混料", installation()?)
}

#[test]
fn standalone_panel_and_native_orders_share_one_installation() {
    use metatorio_games::Source;
    use metatorio_native::games::GamesPanel;

    let games = installation().unwrap();
    let registered = games.descriptors();
    assert_eq!(registered.len(), 1);
    let game = &registered[0];
    assert_eq!(game.id, "foundry");
    let runtime = desktop::workers().unwrap();
    let mut panel = GamesPanel::new(games.clone(), runtime.handle().clone(), |_| {
        panic!("rendering a frame must not open a dialog")
    })
    .unwrap();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1024., 650.),
        )),
        ..Default::default()
    };
    let out = egui::Context::default().run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| panel.show(ui));
    });
    assert!(out.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(text) if text.galley.text() == game.label.as_str())));
    assert!(!panel.pending() && !panel.unsaved());

    let source = Source {
        document: include_str!("../../metatorio-foundry/fixtures/brass-oriented.json"),
        data: None,
    };
    let order = games.open(&game.id, source, "{}").unwrap();
    let edited = order
        .edited(
            "parameters",
            None,
            r#"{"orientation/mixer@1":"mirror-east"}"#,
        )
        .unwrap()
        .unwrap();
    let result = edited
        .run(
            None,
            None,
            r#"{"allow_approximate":true,"solver":"microlp"}"#,
        )
        .unwrap()
        .result;
    assert!((result["answer"]["cost"].as_f64().unwrap() - 625.).abs() < 1e-5);
    assert_eq!(
        result["answer"]["equipment"][0]["layout"]["orientation"],
        "mirror-east"
    );
}
