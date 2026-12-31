// Exercise the real picker and project dispatch. The IPC fixture supplies
// receipts and a second catalog, without reimplementing the rule compiler.
const {readFileSync} = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');

const rules = readFileSync(path.join(__dirname, '../../example/extensions/oil-profile.json'), 'utf8');
const profile = JSON.parse(rules);
const base = profile.base_context, derived = '1111222233334444';
const dump = path.resolve(__dirname, '../../example/extensions/line-exchange/dump.json');
const line = '3333444455556666'; // ID assigned by the mock registry
const recipeName = Object.keys(JSON.parse(readFileSync(dump, 'utf8')).recipe)[0];

withBrowser({port:Number(process.env.UI_TEST_PORT || 5268)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1480, height:930}});
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await seed(page, 1);
  await page.addInitScript(({rules, profile, base, derived, dump, line, recipeName}) => {
    const project = window.__layoutDocument.projects[0];
    project.context_id = location.search === '?follow' ? null : base;
    const state = window.profileFixture = {
      imports:[], writes:[], revision:11, active:base, picked:null, picks:0, dumps:[],
    };
    window.__catalogSource = () => ({session:'profile-ui', active:state.active, installation:project.context_id === base ? 7 : 9});
    const source = {
      id:base, name:'原始炼油上下文', active:true, loaded:true, created_at:0,
      game_version:'2.1.22', mods:[], groups:[], icon_root:null,
    };
    const contexts = [source];
    const history = () => window.__layoutEdits.projectHistory(project.id,
      project.context_id === derived ? '切换上下文' : null,
      state.revision > 11 && project.context_id === base ? '切换上下文' : null);
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (cmd, args = {}) => {
      if (cmd === 'list_contexts') return {active:state.active, contexts:structuredClone(contexts)};
      if (cmd === 'pick_dump_file') {
        state.picks++;
        return state.picked;
      }
      if (cmd === 'load_dump') {
        state.dumps.push(structuredClone(args));
        if (args.path === 'projection.json') return structuredClone(contexts.find(c => c.id === derived));
        if (args.path !== dump) throw Error('文件不含 Factorio 原型');
        await new Promise(resolve => state.releaseDump = resolve);
        source.active = false;
        const imported = {...source, id:line, name:'轧机原型', active:true};
        contexts.push(imported);
        state.active = line;
        return structuredClone(imported);
      }
      if (cmd === 'catalog_index') {
        const index = await invoke(cmd, args);
        const recipe = index.entries.find(e => e.kind === 'recipe');
        const name = args.contextId === line ? recipeName
          : args.contextId === derived ? 'advanced-oil-processing' : 'basic-oil-processing';
        return {...index, context_id:args.contextId, entries:[...index.entries, {...recipe, name}]};
      }
      if (cmd === 'sync_document') return {
        ...await invoke(cmd, args), session:'profile-ui', revision:state.revision, history:history(),
        context_generations:[[1, project.context_id === base ? 7 : 9]],
        solve_generations:[[1,{factory:2},state.revision]],
      };
      if (cmd === 'install_profile') {
        state.imports.push(structuredClone(args));
        if (args.rules !== rules) throw Error('重复字段 version');
        await new Promise(resolve => state.release = resolve);
        const copy = {
          ...source, id:derived, name:'炼油规则副本', active:false,
          profile:{
            base_context:base, save:profile.save, force:profile.force, revision:profile.revision,
            replacements:1, machine_effects:1, choices:profile.selections.map(s => [s.source, s.choice]),
          },
        };
        contexts.push(copy);
        return structuredClone(copy);
      }
      if (cmd === 'dispatch') {
        state.writes.push(structuredClone({message:args.message, expected:args.expected}));
        const message = args.message;
        if (message.scope === 'project' && message.action.action['set-context']) {
          project.context_id = message.action.action['set-context'].context;
        } else if (message.scope === 'history' && message.action.project === project.id && message.action.action === 'undo') {
          project.context_id = base;
        } else throw Error('unexpected edit');
        return {revision:++state.revision, changed:true, history:history(), created:{}, commands:[]};
      }
      return invoke(cmd, args);
    };
  }, {rules, profile, base, derived, dump, line, recipeName});
  await page.goto(url, {timeout:60000});
  const data = page.locator('[data-guide="data"]');
  const dialog = page.getByRole('dialog', {name:'游戏数据与上下文'});
  const button = (root, name) => root.getByRole('button', {name, exact:true});
  const row = name => dialog.locator('.ctx-row').filter({hasText:name});
  const original = row('原始炼油上下文'), copy = row('炼油规则副本');
  const picker = button(original, '导入规则…');
  const upload = async content => {
    const [chooser] = await Promise.all([page.waitForEvent('filechooser'), picker.click()]);
    await chooser.setFiles({name:'oil-profile.json', mimeType:'application/json', buffer:Buffer.from(content)});
  };
  const checkCatalog = async (id, recipe, pinned = id) => {
    await page.waitForFunction(([id, recipe, pinned]) => {
      const {runtime} = window.profileFixture;
      const index = runtime.catalogIndex;
      const recipes = index?.entries.filter(e => e.kind === 'recipe' &&
        (e.name.endsWith('-oil-processing') || e.name === recipe));
      return runtime.selectedProject?.context_id === pinned && runtime.effectiveContextId === id && index?.context_id === id
        && recipes.length === 1 && recipes[0].name === recipe;
    }, [id, recipe, pinned]);
  };

  await data.waitFor({timeout:60000});
  await page.evaluate(async () => {
    window.profileFixture.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  await checkCatalog(base, 'basic-oil-processing');
  await data.click();
  await picker.waitFor();
  await upload([0x7b, 0x80, 0x7d]);
  await dialog.getByRole('alert').filter({hasText:'UTF-8'}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.profileFixture.imports), []);

  // Duplicate keys and numeric spellings (0.30) must reach Rust untouched.
  const duplicate = rules.replace('{', '{"version":1,');
  await upload(duplicate);
  await dialog.getByRole('alert').filter({hasText:'重复字段 version'}).waitFor();
  assert.equal(await copy.count(), 0);
  await upload(rules);
  await page.waitForFunction(() => !!window.profileFixture.release);
  assert.ok(await picker.isDisabled());
  assert.deepEqual(await page.evaluate(() => window.profileFixture.imports), [{base,rules:duplicate}, {base,rules}]);
  await page.evaluate(() => window.profileFixture.release());
  await dialog.getByRole('status').filter({hasText:/规则副本已就绪/}).waitFor();
  assert.equal(await dialog.getByRole('alert').count(), 0);
  assert.equal(await button(copy, '导入规则…').count(), 0);
  assert.equal(await button(copy, '下载规则 JSON').count(), 0, 'legacy profiles have no replay data');
  assert.equal(await copy.locator('input[type=file]').count(), 0);
  await copy.getByText(/1 条配方替换.*1 项设备效果/).click();
  const details = await copy.innerText();
  for (const value of [base, derived, profile.save, profile.force, profile.revision,
    ...profile.selections.map(s => s.source + ' → ' + s.choice)]) assert.ok(details.includes(value), value);
  await original.getByText('项目使用中').waitFor();
  await original.getByText('全局激活').waitFor();
  assert.ok(await button(original, '应用').isDisabled());
  assert.deepEqual(await page.evaluate(() => window.profileFixture.writes), []);
  await checkCatalog(base, 'basic-oil-processing');

  await button(copy, '应用').click();
  await copy.getByText('项目使用中').waitFor();
  await original.getByText('全局激活').waitFor();
  assert.ok(await button(copy, '应用').isDisabled());
  assert.ok(await button(original, '应用').isEnabled());
  assert.deepEqual(await page.evaluate(() => window.profileFixture.writes), [{
    message:{scope:'project', action:{project:1, action:{'set-context':{context:derived}}}},
    expected:{session:'profile-ui', project:1, revision:11, context_generation:7},
  }]);
  await checkCatalog(derived, 'advanced-oil-processing');
  await button(dialog, '关闭游戏数据').click();
  await button(page, '撤销').click();
  await checkCatalog(base, 'basic-oil-processing');
  await data.click();
  await original.getByText('项目使用中').waitFor();
  assert.ok(await button(copy, '应用').isEnabled(), 'undo keeps the independent copy available');

  // Local dumps use the native picker and path, not a second JavaScript
  // parser. Cancel and failure leave the project and active context alone.
  const importButton = button(dialog, '导入原型 JSON…');
  const sample = row('轧机原型');
  const select = async path => {
    await page.evaluate(path => { window.profileFixture.picked = path; }, path);
    await importButton.click();
  };
  await select(null);
  assert.equal(await page.evaluate(() => window.profileFixture.picks), 1);
  assert.deepEqual(await page.evaluate(() => window.profileFixture.dumps), []);
  assert.equal(await dialog.getByRole('alert').count(), 0);
  await select('line.json');
  await dialog.getByRole('alert').filter({hasText:'文件不含 Factorio 原型'}).waitFor();
  await original.getByText('全局激活').waitFor();
  assert.equal(await sample.count(), 0);
  const load = async hasCopy => {
    await select(dump);
    await page.waitForFunction(() => !!window.profileFixture.releaseDump);
    await dialog.getByRole('status').filter({hasText:'正在载入原型数据'}).waitFor();
    assert.ok(await importButton.isDisabled());
    assert.ok(await picker.isDisabled());
    assert.ok(await button(dialog,'加载游戏数据…').isDisabled());
    if (hasCopy) assert.ok(await button(copy,'应用').isDisabled());
    await page.evaluate(() => window.profileFixture.releaseDump());
    await dialog.getByRole('status').filter({hasText:'原型数据已载入'}).waitFor();
    await sample.getByText('全局激活').waitFor();
    assert.equal(await dialog.getByRole('alert').count(), 0);
  };
  await load(true);
  await original.getByText('项目使用中').waitFor();
  await checkCatalog(base, 'basic-oil-processing');
  await select('projection.json');
  await dialog.getByRole('status').filter({hasText:'原型数据已载入'}).waitFor();
  assert.equal(await copy.count(), 1);
  await sample.getByText('全局激活').waitFor();
  await checkCatalog(base, 'basic-oil-processing');
  assert.deepEqual(await page.evaluate(() => window.profileFixture.dumps), [
    {path:'line.json'}, {path:dump}, {path:'projection.json'},
  ]);
  assert.equal(await page.evaluate(() => window.profileFixture.writes.length), 2);
  await button(sample, '应用').click();
  await checkCatalog(line, recipeName);
  assert.deepEqual(await page.evaluate(() => window.profileFixture.writes[2]), {
    message:{scope:'project', action:{project:1, action:{'set-context':{context:line}}}},
    expected:{session:'profile-ui', project:1, revision:13, context_generation:7},
  });

  // The demo project follows the active game. Importing the demo dump
  // must make it usable without creating an undoable project edit.
  await page.goto(url + '?follow', {timeout:60000});
  await data.click();
  await original.getByText('项目跟随全局').waitFor();
  await page.evaluate(async () => {
    window.profileFixture.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  await checkCatalog(base, 'basic-oil-processing', null);
  await load(false);
  await sample.getByText('项目跟随全局').waitFor();
  await checkCatalog(line, recipeName, null);
  assert.deepEqual(await page.evaluate(() => window.profileFixture.writes), []);
  assert.equal(await page.evaluate(() => window.__layoutDocument.projects[0].context_id), null);
  assert.deepEqual(errors, []);
  console.log('Profile browser passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });
