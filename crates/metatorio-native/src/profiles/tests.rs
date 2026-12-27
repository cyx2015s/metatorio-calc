use super::*;
use egui::{CentralPanel, Context, Event, RawInput, Rect, pos2, vec2};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const RAW: &str =
    r#"{"recipe":{"cold":{"enabled":false},"hot":{"enabled":false},"side":{"enabled":false}}}"#;

// Two independent choices expose edits that accidentally rebuild from only
// the most recent delta, as well as the difference between replay and reset.
fn fixture(root: &Path) {
    fs::write(root.join("base.json"), RAW).unwrap();
    let input = json!({
        "version":1, "base_context":profiles::context_id(RAW.as_bytes()),
        "save":"factory", "force":"workshop", "revision":"7",
        "providers":[{"id":"mill","version":"1","payload":{"process":"cold"}}]
    });
    fs::write(root.join("input.json"), input.to_string()).unwrap();
    fs::write(
        root.join("profile.json"),
        r#"{"api":1,"kind":"factorio-profile","id":"mill","title":"Mill","script":"mill.lua"}"#,
    )
    .unwrap();
    fs::write(
        root.join("mill.lua"),
        r#"
        local input, api = ...
        local function list(...)
            local a = api.array()
            for i, v in ipairs({...}) do a[i] = v end
            return a
        end
        return list(
            {id="method",label="Method",value=input.payload.process,options=list(
                {value="cold",label="Cool"}, {value="hot",label="Warm",detail="Steam"},
                {value="stop",label="Stop"}, {value="missing",label="Missing"})},
            {id="extra",label="Extra",value="off",options=list(
                {value="off",label="Off"}, {value="on",label="On"})}
        ), function(v)
            if v.method == "stop" then
                return {selections=list(), blocked=list("Unsupported")}
            end
            local enabled = list(v.method)
            if v.extra == "on" then enabled[2] = "side" end
            return {selections=list({source="mill",choice=v.method,enabled_recipes=enabled}),
                    notes=list("Conditions apply")}
        end
    "#,
    )
    .unwrap();
}

fn load(root: &Path) -> ProfilePanel {
    let manifest = root.join("profile.json");
    ProfilePanel::load(root.join("base.json"), root.join("input.json"), move || {
        Extensions::profiles([manifest])
    })
}

fn finish(panel: &mut ProfilePanel) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while panel.pending() {
        assert!(Instant::now() < deadline, "profile worker timeout");
        panel.poll();
        thread::sleep(Duration::from_millis(2));
    }
}

fn frame(panel: &mut ProfilePanel, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1024., 650.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        CentralPanel::default().show(ctx, |ui| panel.show(ui, || Ok(None)));
    })
}

fn press(panel: &mut ProfilePanel, ctx: &Context, text: &str) {
    let pos = frame(panel, ctx, vec![])
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                let pos = t.pos + t.galley.size() * 0.5;
                s.clip_rect.contains(pos).then_some(pos)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("not visible: {text}"));
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(panel, ctx, vec![Event::PointerMoved(pos), button(true)]);
    frame(panel, ctx, vec![button(false)]);
}

fn click(panel: &mut ProfilePanel, ctx: &Context, text: &str) {
    press(panel, ctx, text);
    finish(panel);
    assert!(panel.error.is_none(), "{:?}", panel.error);
}

#[test]
fn edit_block_recover_publish_and_replay_in_real_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root);
    let mut p = load(root);
    finish(&mut p);
    let ctx = Context::default();
    assert!(!p.unsaved());
    click(&mut p, &ctx, "Stop");
    assert!(p.current.as_ref().unwrap().preview.rules.is_none());
    p.save(|| panic!("blocked choices may not reach the file picker"));
    assert!(!p.pending());
    p.filter = "extra".into();
    click(&mut p, &ctx, "On");
    p.filter = "STEAM".into();
    click(&mut p, &ctx, "Warm");
    let doc = p.current.as_ref().unwrap();
    assert_eq!(doc.values[1].value, "on");
    assert_eq!(doc.preview.force, "workshop");
    let rules = doc.preview.rules.clone().unwrap();
    click(&mut p, &ctx, "另存游戏数据…"); // Cancel the picker.
    assert!(p.unsaved() && p.saved.is_none());
    let output = root.join("selected.json");
    let path = output.clone();
    p.save(move || Ok(Some(path)));
    finish(&mut p);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert!(!p.unsaved());
    let raw = fs::read(&output).unwrap();
    assert_eq!(
        p.saved.as_ref().unwrap().1,
        profiles::inspect(&raw).unwrap().context_id
    );
    let dump: Value = serde_json::from_slice(&raw).unwrap();
    for recipe in ["hot", "side"] {
        assert_eq!(dump["recipe"][recipe]["enabled"], true);
    }
    fs::write(root.join("input.json"), rules).unwrap();
    let mut replay = load(root);
    finish(&mut replay);
    assert!(!replay.unsaved());
    assert_eq!(
        replay.current.as_ref().unwrap().values,
        p.current.as_ref().unwrap().values
    );
    click(&mut replay, &ctx, "恢复此项");
    assert!(replay.unsaved());
    assert_eq!(replay.current.as_ref().unwrap().values[1].value, "on");
    click(&mut replay, &ctx, "全部恢复采集值");
    let fields = &replay.current.as_ref().unwrap().preview.fields;
    assert!(fields.iter().all(|row| row.field.value == row.captured));
}

#[test]
fn malformed_edits_wrong_base_missing_prototype_and_existing_files_are_safe() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root);
    let mut p = load(root);
    finish(&mut p);
    p.edit(vec![Change {
        id: "not-in-form".into(),
        value: "hot".into(),
    }]);
    finish(&mut p);
    assert!(p.error.is_some());
    assert_eq!(p.current.as_ref().unwrap().values[0].value, "cold");
    let ctx = Context::default();
    click(&mut p, &ctx, "Missing");
    let path = root.join("bad.json");
    p.save(move || Ok(Some(path)));
    finish(&mut p);
    assert!(p.error.is_some() && p.unsaved() && !root.join("bad.json").exists());
    click(&mut p, &ctx, "Warm");
    let path = root.join("base.json");
    p.save(move || Ok(Some(path)));
    finish(&mut p);
    assert!(p.error.is_some() && p.unsaved());
    assert_eq!(fs::read_to_string(root.join("base.json")).unwrap(), RAW);
    fs::write(root.join("base.json"), format!("{RAW}\n")).unwrap();
    let mut wrong = load(root);
    finish(&mut wrong);
    assert!(wrong.current.is_none() && wrong.error.is_some());
}

fn replace_number(panel: &mut ProfilePanel, ctx: &Context, old: &str, new: &str) {
    press(panel, ctx, old);
    frame(
        panel,
        ctx,
        vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            Event::Paste(new.into()),
        ],
    );
    assert!(!panel.pending(), "typing must not submit a partial number");
}

#[test]
fn raw_number_drafts_survive_search_and_failed_previews_but_cannot_be_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root);
    fs::write(
        root.join("mill.lua"),
        r#"
        local _, api = ...
        local function list(...)
            local a = api.array()
            for i, v in ipairs({...}) do a[i] = v end
            return a
        end
        return list(
            {id="speed",label="Speed",unit="rpm",value=25,min=0,max=100},
            {id="power",label="Power",unit="kW",value=30,min=0,max=100},
            {id="method",label="Method",value="cold",options=list(
                {value="cold",label="Cool"}, {value="hot",label="Warm"})}
        ), function(v)
            local enabled = list(v.method)
            if v.speed == 37.5 and v.power == 42 then enabled[2] = "side" end
            return {selections=list({source="mill",choice=v.method,enabled_recipes=enabled})}
        end
    "#,
    )
    .unwrap();
    let mut p = load(root);
    finish(&mut p);
    assert!(p.error.is_none(), "{:?}", p.error);
    let ctx = Context::default();
    let initial = p.current.clone().unwrap();
    let speed = &initial.values[0].value;
    let power = &initial.values[1].value;
    p.filter = "RPM".into();
    replace_number(&mut p, &ctx, speed, "1e-400");
    assert!(p.unsaved());
    p.save(|| panic!("must not write the preview behind a draft"));
    assert!(!p.pending());
    p.filter = "kw".into();
    replace_number(&mut p, &ctx, power, "4.2e1");
    p.filter = "hidden".into();
    press(&mut p, &ctx, "应用并预览");
    finish(&mut p);
    assert!(p.error.is_some());
    assert!(Arc::ptr_eq(p.current.as_ref().unwrap(), &initial));
    p.save(|| panic!("invalid numbers must block the file picker"));
    assert!(!p.pending());
    p.filter = "rpm".into();
    replace_number(&mut p, &ctx, "1e-400", "37.500");
    p.filter = "method".into();
    click(&mut p, &ctx, "Warm");
    let accepted = p.current.clone().unwrap();
    assert_eq!(accepted.values[0].value, "37.5");
    assert_eq!(accepted.values[1].value, "42");
    assert_eq!(accepted.values[2].value, "hot");
    assert!(p.unsaved());
    let output = root.join("copy.json");
    let path = output.clone();
    p.save(move || Ok(Some(path)));
    finish(&mut p);
    assert!(!p.unsaved(), "{:?}", p.error);
    let projected: Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
    assert_eq!(projected["recipe"]["hot"]["enabled"], true);
    assert_eq!(projected["recipe"]["side"]["enabled"], true);

    fs::write(
        root.join("input.json"),
        accepted.preview.rules.as_ref().unwrap(),
    )
    .unwrap();
    let mut reopened = load(root);
    finish(&mut reopened);
    assert_eq!(reopened.current.as_ref().unwrap().values, accepted.values);
    reopened.filter = "rpm".into();
    replace_number(&mut reopened, &ctx, "37.5", "101");
    press(&mut reopened, &ctx, "应用并预览");
    finish(&mut reopened);
    assert!(reopened.error.is_some());
    click(&mut reopened, &ctx, "放弃数字草稿");
    assert!(!reopened.unsaved());
    click(&mut reopened, &ctx, "恢复此项");
    assert!(reopened.unsaved());
    click(&mut reopened, &ctx, "应用并预览");
    let now = &reopened.current.as_ref().unwrap().values;
    assert_eq!(&now[0].value, speed);
    assert_eq!(now[1..], accepted.values[1..]);
    replace_number(&mut reopened, &ctx, speed, "-");
    click(&mut reopened, &ctx, "全部恢复采集值");
    assert_eq!(reopened.current.as_ref().unwrap().values, initial.values);
}
