//! One independent author installation for in-process tools, stdio, CLI and the browser.
use ecs_app::App;
use metatorio_games::{
    Capability, Document, Editable, Editor, Empty, Game, Games, Operation, Proposal, Provider,
    Response, Selected, Service, Slots, Source, Writable,
};
use serde_json::json;
use std::sync::Arc;

pub struct Order {
    pieces: u64,
    capacity: u64,
    migrated: bool,
}

impl Document for Order {
    const GAME: &'static str = "kiln";
    const EXAMPLE: Option<&'static str> = Some("0009");
    const DATA: Option<&'static str> = Some("Tray size");
    type Selection = Empty;
    type Solve = Empty;

    fn open(_: &Games, _: &mut Slots<'_>, source: Source<'_>, _: Empty) -> Result<Self, String> {
        // Binary companion. A UTF-8 round trip would destroy the signature.
        let Some(&[0xff, size @ 1..=255]) = source.data else {
            return Err("bad tray".into());
        };
        let pieces = source.document.parse::<u64>().map_err(|e| e.to_string())?;
        Ok(Self {
            pieces,
            capacity: u64::from(size),
            migrated: pieces.to_string() != source.document,
        })
    }

    fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
        Ok(json!({"loads":self.pieces.div_ceil(self.capacity)}))
    }

    fn warnings(&self) -> Vec<String> {
        if self.migrated {
            vec!["normalized order".into()]
        } else {
            vec![]
        }
    }
}

impl Writable for Order {
    fn save(&self) -> Result<String, String> {
        Ok(self.pieces.to_string())
    }
    fn selection(&self) -> Empty {
        Empty {}
    }
}

impl Editable for Order {
    type Draft<'a> = u64;
    fn propose(
        &self,
        edit: impl FnOnce(&mut u64) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut pieces = self.pieces;
        edit(&mut pieces)?;
        Ok((pieces != self.pieces).then_some(Self {
            pieces,
            capacity: self.capacity,
            migrated: false,
        }))
    }
}

pub struct Resize;
impl Capability for Resize {
    const GAME: &'static str = Order::GAME;
    const ID: &'static str = "resize";
    type Provider = dyn Fn(u64) -> u64 + Send + Sync;
}
impl Editor for Resize {
    type Document = Order;
    type Change = u64;
    fn edit(
        _: &Order,
        draft: &mut u64,
        selected: Selected<'_, Self>,
        pieces: u64,
    ) -> Result<(), String> {
        *draft = (selected.provider)(pieces);
        Ok(())
    }
}

// A native proposal has no dependency on Resize. The UI handles even the
// largest piece counts without parsing the provider's answer into a Number.
pub struct Fill;
impl Capability for Fill {
    const GAME: &'static str = Order::GAME;
    const ID: &'static str = "fill";
    type Provider = dyn Fn(&Order) -> Result<u64, String> + Send + Sync;
}

impl Operation for Fill {
    type Document = Order;
    type Input = Empty;
    fn invoke<'a>(
        order: &'a Order,
        selected: Selected<'a, Self>,
        _: Empty,
    ) -> Result<impl Response + 'a, String> {
        (selected.provider)(order)
    }
}

impl Proposal for Fill {
    const LABEL: &'static str = "Fill last tray";
    fn prepare<'a>(
        order: &'a Order,
        draft: &mut <Self::Document as Editable>::Draft<'_>,
        selected: Selected<'a, Self>,
        _: Empty,
    ) -> Result<impl Response + 'a, String> {
        *draft = (selected.provider)(order)?;
        Ok(*draft)
    }
}

pub fn app(resize: impl Fn(u64) -> u64 + Send + Sync + 'static) -> App {
    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Order>("Kiln", "Fire whole trays"));
    app.provide::<Service>(Service::editor::<Resize>("Resize", "Change the order"));
    app.provide::<Provider>(
        Provider::new::<Resize>("exact", "Exact", "Set pieces", Arc::new(resize)).preferred(),
    );
    app.provide::<Service>(Service::proposal::<Fill>(
        "Full trays",
        "Preview a full last tray",
    ));
    app.provide::<Provider>(
        Provider::new::<Fill>(
            "whole",
            "Round up",
            "Keep the same number of trays",
            Arc::new(|order| {
                order
                    .pieces
                    .div_ceil(order.capacity)
                    .checked_mul(order.capacity)
                    .ok_or_else(|| "too many pieces".into())
            }),
        )
        .preferred(),
    );
    app
}
