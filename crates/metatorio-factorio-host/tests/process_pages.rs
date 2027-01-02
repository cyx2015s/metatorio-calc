//! Exercise the same third-party installation and desktop commands as the editor.
#[path = "support/edit_session.rs"]
mod fixture;
#[path = "../../../tests/support/heap.rs"]
mod heap;

use fixture::plating;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{DualVar, IdWithQuality, Location, ProcessKey, ProcessMechanic, Resource};
use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic, SelectionEdit};
use metatorio_factorio_host::app::{self, CatalogPin, FactorioEditor, ProcessQuery};
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_project::{AppMessage, DocumentUpdate, editor::EditorDocument};
use metatorio_runtime::EditGuard;
use serde_json::json;
use std::{collections::HashSet, sync::Arc};

fn project(racks: u16) -> metatorio_factorio_project::document::ProjectDocument {
    serde_json::from_value(json!({
        "id": 1, "settings": {"all_accessible": true},
        "planning": {"process_filters": [{
            "provider": plating::ID, "revision": plating::REVISION,
            "facets": {"current": "4", "rack": (racks - 1).to_string()}
        }]},
        "scopes": [{"id": 2, "settings": {"planet": "nauvis"}}, {"id": 3}]
    }))
    .unwrap()
}
async fn open(racks: u16) -> (Arc<FactorioEditor>, app::PublishedCatalog, CatalogPin) {
    let host = fixture::session(vec![project(racks)], Some(racks)).unwrap();
    let catalog = app::catalog_index(&host, "test".into(), None)
        .await
        .unwrap();
    let pin = CatalogPin {
        project: catalog.project,
        session: catalog.session.clone(),
        context_id: catalog.index.context_id.clone(),
        stamp: catalog.stamp,
    };
    (host, catalog, pin)
}

fn plating_source(menu: &app::ProcessDirectory) -> usize {
    menu.sources
        .iter()
        .position(|s| s.provider == plating::ID && s.revision == plating::REVISION)
        .unwrap()
}

async fn frame(host: &Arc<FactorioEditor>) -> Result<(EditGuard, EditorDocument), String> {
    let snapshot = app::sync_document(host, None).await?.snapshot;
    let DocumentUpdate::Full { document } = snapshot.update else {
        panic!("a read without a base revision must publish the full document")
    };
    let (project, context_generation) = snapshot.context_generations[0];
    let guard = EditGuard {
        session: snapshot.session,
        revision: snapshot.revision,
        project,
        context_generation,
    };
    Ok((guard, document))
}

fn point(current: u8, rack: u16) -> ProcessKey {
    ProcessKey::new(
        plating::ID,
        plating::REVISION,
        &plating::Setting { current, rack },
    )
    .unwrap()
}

// Both consumers submit the original preset. Read the actual row back before
// asking for its gross ports, since different racks share the same net flow.
async fn add_and_preview_rated(
    host: &Arc<FactorioEditor>,
    guard: EditGuard,
    target: FactoryId,
    location: Option<Location>,
    preset: NewMechanic,
) -> Result<ProcessMechanic, String> {
    let message = AppMessage::Edit {
        project: guard.project,
        target,
        action: metatorio_factorio_project::ScopeAction::place(preset.clone(), location.clone()),
    };
    let result = app::dispatch_desktop(
        host,
        Some(app::DispatchGuard::Project(guard)),
        message,
        None,
    )
    .await
    .unwrap();
    assert!(result.changed);
    let (after, document) = frame(host).await?;
    assert_eq!(after.revision, result.revision);
    let project = &document.projects[0];
    assert_eq!(project.scopes.len(), 2);
    let mut inserted = project
        .scopes
        .iter()
        .flat_map(|table| table.mechanics.iter().map(move |row| (table.id, row)));
    let (id, row) = inserted.next().unwrap();
    assert_eq!(id, target);
    assert!(inserted.next().is_none());
    assert_eq!(result.created.mechanics, [row.id]);
    assert_eq!(row.location, location);
    let row = &row.mechanic;
    let focus = ProcessMechanic {
        process: row.process.clone().unwrap(),
        machine: row.machine.clone(),
        item: row.item.clone(),
        peer: row.peer.clone(),
        ..Default::default()
    };
    assert_eq!(focus.process, point(4, 64));
    assert_eq!(focus.machine, Some(IdWithQuality::from(plating::BATH)));
    let preview = app::preview_template(
        host,
        app::PreviewRequest {
            session: after.session,
            project: after.project,
            scope: target,
            revision: after.revision,
            context_generation: Some(after.context_generation),
        },
        preset,
        location,
    )
    .await?;
    assert_eq!(
        preview.site.unwrap().environment.prototypes(None).0,
        Some("nauvis")
    );
    assert_eq!(preview.configuration.machine, focus.machine);
    let item = |name: &str| Resource::new(Location::planet("nauvis"), DualVar::item(name.into()));
    assert!(
        preview
            .expansion
            .flows
            .unwrap()
            .contains(&(item("plated"), 1.))
    );
    assert_eq!(preview.expansion.returns, [(item("hanger"), -2.25, 2.25)]);
    Ok(focus)
}

#[tokio::test]
async fn the_game_contract_and_desktop_page_the_same_gross_returns() -> Result<(), String> {
    use metatorio_games::Source;
    let (host, _, pin) = open(65).await;
    let state = &host;
    let (guard, document) = frame(&host).await?;
    let target = document.projects[0]
        .scopes
        .iter()
        .find(|s| s.default_location.is_none())
        .unwrap()
        .id;
    let file = metatorio_factorio_project::AppDocument::from_projects(vec![project(65)]);
    let saved = serde_json::to_string(&file).unwrap();
    let games = state.games()?;
    let session = games.open(
        "factorio",
        Source {
            document: &saved,
            data: Some(include_bytes!(
                "../../../example/extensions/plating/dump.json"
            )),
        },
        &json!({"scope": target}).to_string(),
    )?;
    let resource = Resource::from(DualVar::item("hanger".into()));
    let mut offset = 0;
    // Every current and rack requires and returns the hanger. Its zero
    // net balance should not hide it in an independent game workspace.
    while offset < 455 {
        let request = json!({"resource":resource, "search":"hanger", "offset":offset});
        let reply = session.run(Some("recommend"), None, &request.to_string())?;
        let page = app::suggest_page(
            state,
            pin.clone(),
            None,
            resource.clone(),
            None,
            "hanger".into(),
            offset,
        )
        .await?;
        assert_eq!(reply.result["result"], json!(page));
        assert_eq!((page.total, page.matched), (455, 455));
        assert!(!page.entries.is_empty() && page.entries.len() < 455);
        assert_eq!(page.processes.len(), page.entries.len());
        // Both callers use the same pager. A repeated page can agree on
        // every ordinal while offering the wrong settings to both clients.
        let mut options: HashSet<_> = page.processes.into_iter().map(|o| o.process).collect();
        for entry in page.entries {
            let expected = point((offset / 65 + 1) as u8, (offset % 65) as u16);
            assert_eq!(entry.ordinal, offset);
            assert!(options.remove(&expected), "missing {expected} at {offset}");
            assert_eq!(entry.suggestion.role, "return");
            let preset = entry.suggestion.preset;
            assert_eq!(preset.kind, MechanicKind::Process);
            let [MechanicAction::Select(SelectionEdit::Process(selected))] =
                preset.fields.as_slice()
            else {
                panic!("unexpected preset at {offset}: {preset:?}");
            };
            assert_eq!(selected.key, expected);
            offset += 1;
        }
    }
    assert_eq!(offset, 455);
    let request = json!({"resource":resource,"search":"hanger 64","offset":3});
    let tail = session.run(Some("recommend"), None, &request.to_string())?;
    let entries = tail.result["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0]["ordinal"], 3 * 65 + 64);
    let preset = serde_json::from_value(entries[0]["suggestion"]["preset"].clone())
        .map_err(|error| error.to_string())?;
    add_and_preview_rated(
        &host,
        guard,
        target,
        Some(Location::planet("nauvis")),
        preset,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn saved_rack_and_paged_offer_address_the_same_installed_point() -> Result<(), String> {
    let (host, catalog, pin) = open(65).await;
    let state = &host;
    let menu = &catalog.inventory.process_menu;
    let source = plating_source(menu);
    assert_eq!(menu.sources[source].count, 455);
    let axis = |key: &str| menu.axes.iter().position(|a| a.key == key).unwrap();
    let rack = axis("rack");
    let values = &menu.axes[rack].values;
    assert_eq!(values.matched, 65);
    assert!(values.entries.len() < values.matched);
    let last = app::process_values(state, pin.clone(), rack, Some(source), "64".into(), 0).await?;
    assert_eq!(last.matched, 1);
    assert_eq!(last.entries[0].value.as_deref(), Some("64"));

    let (guard, document) = frame(&host).await?;
    let project = &document.projects[0];
    let mut rules = project.planning.process_filters.clone();
    let mut retired = rules[0].clone();
    retired.revision += 1;
    rules.push(retired);
    let coverage = app::process_coverage(state, pin.clone(), rules).await?;
    assert!(coverage[1].is_none());
    let saved = coverage[0].as_ref().unwrap();
    assert_eq!(saved.count, 1);
    assert!(
        saved
            .selected
            .iter()
            .any(|(i, v)| *i == rack && v.value == last.entries[0].value)
    );

    // Hangers have no net flow. Searching by that port must still find every
    // rack of the selected current, including choices beyond page one.
    let mut query = ProcessQuery {
        search: "hanger".into(),
        ..Default::default()
    };
    query.selection.source = Some(source);
    query
        .selection
        .picks
        .push((axis("current"), Some("4".into())));
    let first = app::process_page(state, pin.clone(), query.clone()).await?;
    assert_eq!(first.matched, 65);
    assert!(!first.entries.is_empty() && first.entries.len() < first.matched);
    query.offset = first.entries.len();
    let tail = app::process_page(state, pin.clone(), query).await?;
    assert_eq!(first.entries.len() + tail.entries.len(), first.matched);
    let expected = point(4, 64);
    assert_eq!(tail.entries.last().unwrap().process, expected);

    // The fourth matching recommendation is far from the fourth unfiltered
    // row. Submit its real preset unchanged, including its opaque choice key.
    let plated = DualVar::item("plated".into());
    let offers = app::suggest_page(state, pin.clone(), None, plated, None, "64".into(), 3).await?;
    assert_eq!(
        (offers.total, offers.matched, offers.entries.len()),
        (455, 7, 4)
    );
    assert_eq!(offers.processes.len(), offers.entries.len());
    assert!(offers.processes.iter().any(|o| o.process == expected));
    let offer = offers.entries.into_iter().next().unwrap();
    assert_eq!(offer.ordinal, 3 * 65 + 64);
    assert_eq!(offer.suggestion.role, "producer");
    let target = project
        .scopes
        .iter()
        .find(|s| s.default_location == Some(Location::planet("nauvis")))
        .unwrap()
        .id;
    let focus = add_and_preview_rated(&host, guard, target, None, offer.suggestion.preset).await?;
    let reopened = app::process_page(
        state,
        pin.clone(),
        ProcessQuery {
            focus: Some(focus),
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(reopened.matched, 1);
    assert_eq!(reopened.entries[0].process, expected);

    let mut obsolete = expected.clone();
    obsolete.revision += 1;
    let resolved = app::process_lookup(state, pin, vec![obsolete, expected.clone()]).await?;
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].process, expected);
    Ok(())
}

#[tokio::test]
async fn same_context_name_and_offsets_cannot_reuse_an_old_session() {
    let (_, _, pin) = open(2).await;
    let (other, _, fresh) = open(2).await;
    let state = other.as_ref();
    let flow = DualVar::item("plated".into());
    assert_eq!(pin.context_id, fresh.context_id);
    assert_ne!(pin.session, fresh.session);
    assert!(
        app::process_page(state, pin.clone(), ProcessQuery::default())
            .await
            .is_err()
    );
    assert!(
        app::suggest_page(state, pin, None, flow, None, String::new(), 0)
            .await
            .is_err()
    );
}

#[test]
#[ignore = "manual desktop payload measurement for 57,344 installed points"]
fn plating_ipc_bytes() -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (host, catalog, pin) = rt.block_on(open(8192));
    let state = &host;
    let flow = DualVar::item("plated".into());
    let source = plating_source(&catalog.inventory.process_menu);
    let selection = app::ProcessSelection {
        source: Some(source),
        ..Default::default()
    };
    let page = rt.block_on(app::process_page(
        state,
        pin.clone(),
        ProcessQuery {
            selection: selection.clone(),
            ..Default::default()
        },
    ))?;
    let offers = rt.block_on(app::suggest_page(
        state,
        pin.clone(),
        None,
        flow.clone(),
        None,
        String::new(),
        0,
    ))?;
    assert_eq!(page.matched, 57_344);
    assert_eq!(
        page.matched,
        catalog.inventory.process_menu.sources[source].count
    );
    assert_eq!(offers.total, page.matched);
    assert!(page.entries.len() < page.matched && offers.entries.len() < offers.total);
    eprintln!(
        "points={} catalog_bytes={} page_rows={} page_bytes={} offer_rows={} offer_bytes={}",
        page.matched,
        serde_json::to_vec(&catalog).unwrap().len(),
        page.entries.len(),
        serde_json::to_vec(&page).unwrap().len(),
        offers.entries.len(),
        serde_json::to_vec(&offers).unwrap().len()
    );
    // Run this in isolation. Count only request work, after installation.
    // The same physical port is visible as a gross return and cannot be
    // found by scanning the net coefficients.
    heap::enable(true);
    for term in ["", "hanger 8191", "unlisted"] {
        let query = ProcessQuery {
            selection: selection.clone(),
            search: term.into(),
            ..Default::default()
        };
        let (result, elapsed, bytes) =
            heap::measure(|| rt.block_on(app::process_page(state, pin.clone(), query)));
        let matched = result?.matched;
        eprintln!(
            "points {term:?} {matched} {elapsed:?} {}",
            serde_json::to_value(bytes).unwrap()
        );
        let (result, elapsed, bytes) = heap::measure(|| {
            rt.block_on(app::suggest_page(
                state,
                pin.clone(),
                None,
                flow.clone(),
                None,
                term.into(),
                0,
            ))
        });
        assert_eq!(result?.matched, matched);
        eprintln!(
            "offers {term:?} {matched} {elapsed:?} {}",
            serde_json::to_value(bytes).unwrap()
        );
    }
    heap::enable(false);
    Ok(())
}
