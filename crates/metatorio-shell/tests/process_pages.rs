//! Exercise the same third-party installation and desktop commands as the editor.
#[path = "support/edit_session.rs"]
mod fixture;
#[path = "../../../tests/support/heap.rs"]
mod heap;
pub mod support;

use fixture::plating;
use metatorio_core::{DualVar, ProcessKey, ProcessMechanic};
use metatorio_runtime::{
    AppMessage, DocumentUpdate, EditGuard, ScopeAction, analysis::AnalysisScope,
    editor::EditorDocument,
};
use metatorio_shell::{
    Host,
    app::{self, AppState, CatalogPin, ProcessQuery},
};
use serde_json::json;
use std::sync::Arc;

fn project(racks: u16) -> metatorio_runtime::document::ProjectDocument {
    serde_json::from_value(json!({
        "id": 1, "settings": {"all_accessible": true},
        "planning": {"process_filters": [{
            "provider": plating::ID, "revision": plating::REVISION,
            "facets": {"current": "4", "rack": (racks - 1).to_string()}
        }]},
        "factories": [{"id": 2, "settings": {"planet": "nauvis"}}]
    }))
    .unwrap()
}
async fn open(racks: u16) -> (Arc<dyn Host>, app::PublishedCatalog, CatalogPin) {
    let host = fixture::session(vec![project(racks)], Some(racks)).unwrap();
    let catalog = app::catalog_index(&host, "test".into()).await.unwrap();
    let pin = CatalogPin {
        session: catalog.session.clone(),
        context_id: catalog.index.context_id.clone(),
        stamp: catalog.stamp,
    };
    (host, catalog, pin)
}

async fn frame(host: &Arc<dyn Host>) -> Result<(EditGuard, EditorDocument), String> {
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

#[tokio::test]
async fn the_game_contract_and_desktop_page_the_same_gross_returns() -> Result<(), String> {
    use metatorio_games::Source;
    let (host, _, pin) = open(65).await;
    let state = host.state();
    let file = metatorio_runtime::AppDocument::from_projects(vec![project(65)]);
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
        "{}",
    )?;
    let flow = DualVar::Item("hanger".into());
    let mut offset = 0;
    let mut ordinals = Vec::new();
    // Every current and rack requires and returns the hanger. Its zero
    // net balance should not hide it in an independent game workspace.
    while offset < 455 {
        let request = json!({"flow": flow, "search":"hanger", "offset":offset});
        let reply = session.run(Some("recommend"), None, &request.to_string())?;
        let page = app::suggest_page(
            state,
            pin.clone(),
            flow.clone(),
            None,
            "hanger".into(),
            offset,
        )
        .await?;
        assert_eq!(reply.result["result"], json!(page));
        assert_eq!((page.total, page.matched), (455, 455));
        assert!(!page.entries.is_empty() && page.entries.len() < 455);
        assert_eq!(page.processes.len(), page.entries.len());
        for entry in page.entries {
            assert_eq!(entry.suggestion.role, "return");
            ordinals.push(entry.ordinal);
        }
        offset = ordinals.len();
    }
    assert!(ordinals.into_iter().eq(0..455));
    let request = json!({"flow":flow,"search":"hanger 64","offset":3});
    let tail = session.run(Some("recommend"), None, &request.to_string())?;
    let entries = tail.result["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0]["ordinal"], 3 * 65 + 64);
    Ok(())
}

#[tokio::test]
async fn saved_rack_and_paged_offer_address_the_same_installed_point() -> Result<(), String> {
    let (host, catalog, pin) = open(65).await;
    let state = host.state();
    let menu = &catalog.process_menu;
    assert_eq!(menu.count, 455);
    let axis = |key: &str| menu.axes.iter().position(|a| a.key == key).unwrap();
    let rack = axis("rack");
    let values = &menu.axes[rack].values;
    assert_eq!(values.matched, 65);
    assert!(values.entries.len() < values.matched);
    let last = app::process_values(state, pin.clone(), rack, "64".into(), 0).await?;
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
    let expected = ProcessKey::new(
        plating::ID,
        plating::REVISION,
        &plating::Setting {
            current: 4,
            rack: 64,
        },
    )?;
    assert_eq!(tail.entries.last().unwrap().process, expected);

    // The fourth matching recommendation is far from the fourth unfiltered
    // row. Submit its real preset unchanged, including its opaque choice key.
    let plated = DualVar::Item("plated".into());
    let offers =
        app::suggest_page(state, pin.clone(), plated.clone(), None, "64".into(), 3).await?;
    assert_eq!(
        (offers.total, offers.matched, offers.entries.len()),
        (455, 7, 4)
    );
    assert_eq!(offers.processes.len(), offers.entries.len());
    assert_eq!(offers.processes[0].process, expected);
    let offer = offers.entries.into_iter().next().unwrap();
    assert_eq!(offer.ordinal, 3 * 65 + 64);
    assert_eq!(offer.suggestion.role, "producer");
    let target = AnalysisScope::Factory(project.factories[0].id);
    let result = app::dispatch_desktop(
        &host,
        Some(app::DispatchGuard::Project(guard)),
        AppMessage::Edit {
            project: project.id,
            target,
            action: ScopeAction::AddMechanic {
                location: None,
                mechanic: offer.suggestion.preset,
            },
        },
    )
    .await
    .unwrap();
    assert!(result.changed);
    let (after, document) = frame(&host).await?;
    assert_eq!(after.revision, result.revision);
    let rows = &document.projects[0].factories[0].mechanics;
    assert_eq!(rows.len(), 1);
    assert_eq!(result.created.mechanics, [rows[0].id]);
    let row = &rows[0].mechanic;
    assert_eq!(row.process.as_ref(), Some(&expected));
    let focus = ProcessMechanic {
        process: row.process.clone().unwrap(),
        machine: row.machine.clone().unwrap(),
    };
    let preview = app::process_preview(
        &host,
        app::PreviewRequest {
            session: after.session,
            project: after.project,
            scope: target,
            revision: after.revision,
            context_generation: Some(after.context_generation),
        },
        focus.process.clone(),
        None,
    )
    .await?;
    assert_eq!(preview.machine, focus.machine);
    assert!(preview.net.contains(&(plated, 1.)));
    assert_eq!(
        preview.returns,
        [(DualVar::Item("hanger".into()), -2.25, 2.25)]
    );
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
    let state = other.state();
    let flow = DualVar::Item("plated".into());
    assert_eq!(pin.context_id, fresh.context_id);
    assert_ne!(pin.session, fresh.session);
    assert!(
        app::process_page(state, pin.clone(), ProcessQuery::default())
            .await
            .is_err()
    );
    assert!(
        app::suggest_page(state, pin, flow, None, String::new(), 0)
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
    let state = host.state();
    let flow = DualVar::Item("plated".into());
    let page = rt.block_on(app::process_page(
        state,
        pin.clone(),
        ProcessQuery::default(),
    ))?;
    let offers = rt.block_on(app::suggest_page(
        state,
        pin.clone(),
        flow.clone(),
        None,
        String::new(),
        0,
    ))?;
    assert_eq!(catalog.process_menu.count, 57_344);
    assert_eq!(page.matched, catalog.process_menu.count);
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
