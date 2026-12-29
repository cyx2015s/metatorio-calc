// Build metatorio-headless first or set METATORIO_HEADLESS. Optionally point
// METATORIO_TURD_OUTPUT at a matching Factorio script-output/ directory.
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');

const root = path.resolve(__dirname, '../..');
const cli = process.env.METATORIO_HEADLESS || path.join(root, 'target/debug',
  process.platform === 'win32' ? 'metatorio-headless.exe' : 'metatorio-headless');
const read = file => fs.readFileSync(file, 'utf8');
// Distinct formatting makes an accidental JS parse/stringify cycle observable.
const savedRules = rules => JSON.stringify(rules, null, 2) + '\r\n';
function profile(dump, args = [], input) {
  const run = spawnSync(cli, ['profile', dump, ...args], {
    input, encoding:'utf8', maxBuffer:32 * 1024 * 1024, windowsHide:true,
  });
  if (run.error) throw run.error;
  if (run.status !== 0) {
    const error = JSON.parse(run.stderr.trim().split('\n').at(-1));
    throw Error(error.message);
  }
  return JSON.parse(run.stdout);
}

async function editor(browser, url, work, dump, base, plugin, previewOnly) {
  const compiler = path.join(root, 'example/extensions', plugin, 'profile.json');
  const page = await browser.newPage({viewport:{width:1350, height:900}});
  page.setDefaultTimeout(30000);
  const errors = [], previews = [], installs = [], reopens = [];
  const copies = new Map();
  page.on('pageerror', error => errors.push(error.message));

  // The raw-input probe can supply an isolated validation failure. All
  // integration cases use the CLI on every edit, including saved replays.
  await page.exposeFunction('profileCommand', (command, args) => {
    if (previewOnly) {
      assert.equal(command, 'preview_profile');
      return previewOnly(args);
    }
    if (command === 'profile_rules') {
      reopens.push(args.context);
      const saved = profile(copies.get(args.context));
      assert.equal(saved.context_id, args.context);
      return savedRules(saved.profile);
    }
    assert.equal(args.base, base);
    if (command === 'preview_profile') {
      const edits = args.changes.flatMap(({id, value}) => ['--set', id + '=' + value]);
      const view = profile(dump, ['--compiler', compiler, '--capture', '-', ...edits], args.input);
      previews.push({args, view});
      return view;
    }
    assert.equal(command, 'install_profile');
    assert.ok(['recipe-permit', 'refinery-lab'].includes(plugin), 'the optional game capture is preview-only');
    assert.equal(args.rules, previews.at(-1).view.rules, 'install exactly the successful preview');
    installs.push(args.rules);
    const file = path.join(work, 'rules-' + installs.length + '.json');
    const output = path.join(work, 'copy-' + installs.length + '.json');
    fs.writeFileSync(file, args.rules, {flag:'wx'});
    const {context_id:id, profile:p} = profile(dump, ['--rules', file, '--output', output]);
    copies.set(id, output);
    const [choice] = p.selections;
    return {id, name:(plugin === 'recipe-permit' ? '许可副本 ' : '炼油副本 ') + id, profile:{
      base_context:p.base_context, save:p.save, force:p.force, revision:p.revision,
      replacements:choice.recipe_substitutions?.length ?? 0, machine_effects:choice.machine_base_effects?.length ?? 0, machine_replacements:0,
      choices:[[choice.source, choice.choice]], replayable:!!p.authoring, notes:p.authoring.notes,
      enabled_recipes:choice.enabled_recipes?.length ?? 0, disabled_recipes:choice.disabled_recipes?.length ?? 0,
    }};
  });
  await seed(page, 1);
  await page.addInitScript(({base, id, title}) => {
    window.__layoutDocument.projects[0].context_id = base;
    const source = {
      id:base, name:'原始数据', active:true, loaded:true, created_at:0,
      game_version:'2.1', mods:[], groups:[], icon_root:null,
    };
    const contexts = [source];
    const state = window.profileEditor = {writes:[], hold:null, release:null};
    Object.defineProperty(navigator, 'clipboard', {configurable:true, value:{
      async writeText(text) { state.copied = text; },
    }});
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__catalogSource = () => ({active:base});
    window.__TAURI_INTERNALS__.invoke = async (command, args = {}) => {
      if (command === 'list_contexts') return {active:base, contexts:structuredClone(contexts),
        profile_compilers:state.offline ? [] : [[id, title], ['test-extra','附加扩展']]};
      if (state.offline && command === 'preview_profile') throw Error('未安装规则扩展');
      if (command === 'catalog_index') return {...await invoke(command, args), context_id:base};
      if (command === 'dispatch') {
        state.writes.push(args);
        throw Error('unexpected project edit');
      }
      if (!['preview_profile','profile_rules','install_profile'].includes(command)) return invoke(command, args);
      if (state.failNext === command) {
        state.failNext = null;
        throw Error('模拟通信中断');
      }
      const result = await window.profileCommand(command, args);
      if (state.hold === command) {
        state.hold = null;
        await new Promise(resolve => state.release = resolve);
        state.release = null;
      }
      if (command !== 'install_profile') return result;
      const copy = {...source, ...result, active:false};
      contexts.push(copy);
      return structuredClone(copy);
    };
  }, {base, ...JSON.parse(read(compiler))});
  await page.goto(url, {timeout:60000});
  const open = page.locator('[data-guide="data"]');
  const dialog = page.getByRole('dialog', {name:'游戏数据与上下文'});
  const button = (name, parent = dialog) => parent.getByRole('button', {name, exact:true});
  const row = text => dialog.locator('.ctx-row').filter({hasText:text});
  const original = row('原始数据');
  const picker = button('读取采集…', original);
  const upload = async text => {
    const [chooser] = await Promise.all([page.waitForEvent('filechooser'), picker.click()]);
    await chooser.setFiles({name:'capture.json', mimeType:'application/json', buffer:Buffer.from(text)});
  };
  const hold = command => page.evaluate(command => { window.profileEditor.hold = command; }, command);
  const waiting = () => page.waitForFunction(() => !!window.profileEditor.release);
  const release = async () => {
    await page.evaluate(() => window.profileEditor.release());
    await page.waitForFunction(() => !window.profileEditor.release);
  };
  const unchanged = async () => {
    await original.getByText('项目使用中').waitFor();
    await original.getByText('全局激活').waitFor();
    assert.deepEqual(await page.evaluate(() => window.profileEditor.writes), []);
    assert.equal(await page.evaluate(() => window.__layoutDocument.projects[0].context_id), base);
    assert.deepEqual(errors, []);
  };
  await open.click({timeout:60000});
  await picker.waitFor();
  return {page, dialog, button, row, open, picker, previews, installs, copies, reopens,
    hold, waiting, release, upload, unchanged,
    publish:button('生成规则副本'), restore:button('恢复全部采集值'),
    choice:text => dialog.locator('.choice').getByRole('button').filter({hasText:text}),
    selected:text => dialog.locator('.choice button[aria-pressed=true]').filter({hasText:text}).waitFor(),
  };
}

const draftPrompt = page => page.getByRole('dialog', {name:'放弃规则改动？'});
async function discardProfile(page) {
  const prompt = draftPrompt(page);
  await prompt.getByRole('button', {name:'放弃改动'}).click({timeout:5000});
  await prompt.waitFor({state:'detached'});
}

async function permit(browser, url, work) {
  const dump = path.join(work, 'base.json');
  const raw = '{"recipe":{"gear":{"enabled":true},"wire":{"enabled":true}}}';
  fs.writeFileSync(dump, raw);
  const base = profile(dump).context_id;
  const capture = JSON.stringify({
    version:1, base_context:base, save:'测试存档', force:'工程队', revision:'42',
    providers:[{id:'metatorio-permit', version:'0.1.0', payload:{recipe:'gear', enabled:true}}],
  }, null, 2) + '\r\n';
  const {page, dialog, button, row, open, picker, hold, waiting, release, upload, unchanged,
    choice, selected, publish, restore, previews, copies, reopens} =
    await editor(browser, url, work, dump, base, 'recipe-permit');
  const close = button('关闭游戏数据');
  const counter = n => dialog.getByText('已改选 ' + n + ' / 1', {exact:true}).waitFor();
  const ready = () => dialog.getByRole('status').filter({hasText:'规则副本已就绪'}).waitFor();

  await dialog.getByText('生成游戏采集命令').click();
  const tag = dialog.getByLabel('存档标签');
  await tag.fill('invalid tag');
  assert.equal(await button('复制采集命令').count(), 0);
  await tag.fill('测试存档');
  await dialog.getByRole('checkbox', {name:/附加扩展/}).uncheck();
  await button('复制采集命令').click();
  await dialog.getByRole('status').filter({hasText:'已复制'}).waitFor();
  assert.equal(await page.evaluate(() => window.profileEditor.copied),
    '/metatorio-capture ' + base + ' 测试存档 metatorio-permit');
  await dialog.getByText('生成游戏采集命令').click();

  // A late successful first read must not open an editor in a new session.
  await hold('preview_profile');
  await upload(capture);
  await waiting();
  assert.ok(await picker.isDisabled());
  await close.click();
  await open.click();
  await release();
  await dialog.getByRole('status').filter({hasText:'正在读取势力'}).waitFor({state:'hidden'});
  assert.ok(await picker.isEnabled());
  assert.equal(await publish.count(), 0);
  assert.equal(previews[0].args.input, capture, 'preserve the original UTF-8 text through IPC');

  await upload(capture.replace(base, '0000000000000000'));
  await dialog.getByRole('alert').filter({hasText:'0000000000000000'}).waitFor();
  assert.equal(await publish.count(), 0);
  // The form is valid, but the final projection must still check the dump.
  await upload(capture.replace('gear', 'missing-gear'));
  await selected('允许生产');
  await publish.click();
  await dialog.getByRole('alert').filter({hasText:'missing-gear'}).waitFor();
  assert.ok(await publish.isEnabled(), 'projection errors permit retry');
  assert.equal(copies.size, 0);
  await button('返回').click();
  await unchanged();

  // The user can close from the title bar while a field is compiling.
  // A successful result for gear must not replace a new wire editor.
  await upload(capture);
  await selected('允许生产');
  await hold('preview_profile');
  await choice('禁止生产').click();
  await waiting();
  await close.click();
  await discardProfile(page);
  await open.click();
  await upload(capture.replace('gear', 'wire'));
  await selected('允许生产');
  await release();
  await dialog.locator('.options strong').filter({hasText:'wire'}).waitFor();
  await counter(0);
  await button('返回').click();

  await upload(capture);
  await selected('允许生产');
  await dialog.getByText('测试存档 / 工程队 · 42').waitFor();
  await counter(0);
  assert.ok(await restore.isDisabled());
  await page.evaluate(() => window.profileEditor.failNext = 'preview_profile');
  await choice('禁止生产').click();
  await dialog.getByRole('alert').filter({hasText:'模拟通信中断'}).waitFor();
  await selected('允许生产');
  assert.ok(await publish.isDisabled(), 'do not publish a stale successful preview');
  await button('保留上次预览').click();
  assert.ok(await publish.isEnabled());
  await hold('preview_profile');
  await choice('禁止生产').click();
  await waiting();
  assert.ok(await publish.isDisabled() && await button('返回').isDisabled());
  await release();
  await selected('禁止生产');
  await counter(1);
  assert.deepEqual(previews.at(-1).args.changes, [{id:'metatorio-permit/permission', value:'no'}]);
  await page.evaluate(() => window.profileEditor.failNext = 'preview_profile');
  await restore.click();
  await dialog.getByRole('alert').filter({hasText:'模拟通信中断'}).waitFor();
  assert.ok(await publish.isDisabled());
  await restore.click();
  await selected('允许生产');
  assert.ok(await publish.isEnabled());
  await counter(0);
  await choice('禁止生产').click();
  await selected('禁止生产');
  assert.equal(copies.size, 0);
  await hold('install_profile');
  await publish.click();
  await waiting();
  assert.ok(await publish.isDisabled() && await restore.isDisabled() && await choice('允许生产').isDisabled());
  assert.ok(await close.isDisabled(), 'a publication already accepted by the host cannot be dismissed');
  await page.keyboard.press('Escape');
  await page.mouse.click(2, 2);
  assert.ok(await dialog.isVisible() && await publish.isVisible());
  assert.equal(await draftPrompt(page).count(), 0);
  await release();
  await ready();
  await unchanged();
  assert.equal(copies.size, 1);
  const [[first, file]] = copies;
  const original = read(file);
  assert.equal(JSON.parse(original).recipe.gear, undefined);
  const copy = row('许可副本 ' + first);
  await copy.locator('summary').click();
  await copy.getByText('启用 0 · 禁用 1 · 替换设备 0').waitFor();
  await button('改选…', copy).click();
  await selected('禁止生产');
  await counter(1);
  assert.deepEqual(reopens, [first]);
  assert.equal(previews.at(-1).view.fields[0].captured, 'yes');
  // A reopened copy already differs from capture. It starts clean.
  await button('返回').click();
  await unchanged();
  await button('改选…', copy).click();
  await selected('禁止生产');
  await restore.click();
  await selected('允许生产');
  // The context refresh after installation no longer offers any compiler.
  await page.evaluate(() => window.profileEditor.offline = true);
  await publish.click();
  await ready();
  await unchanged();
  assert.equal(copies.size, 2);
  assert.equal(await row('许可副本').count(), 2);
  assert.equal(JSON.parse(read([...copies.values()][1])).recipe.gear.enabled, true);
  assert.equal(read(file), original);
  assert.equal(read(dump), raw);
  assert.equal(await dialog.getByText('生成游戏采集命令').count(), 0);
  const download = button('下载规则 JSON', copy);
  const downloads = [];
  page.on('download', event => downloads.push(event));
  const previousCount = previews.length;

  await page.evaluate(() => window.profileEditor.failNext = 'profile_rules');
  await download.click();
  await dialog.getByRole('alert').filter({hasText:'模拟通信中断'}).waitFor();
  await hold('profile_rules');
  await download.click();
  await waiting();
  assert.ok(await download.isDisabled());
  await close.click();
  await open.click();
  await release();
  await dialog.getByRole('status').filter({hasText:'正在读取已保存的规则'}).waitFor({state:'hidden'});

  const [exported] = await Promise.all([page.waitForEvent('download'), download.click()]);
  assert.equal(exported.suggestedFilename(), 'metatorio-rules-' + first + '.json');
  const saved = await exported.path();
  assert.equal(read(saved), savedRules(profile(file).profile), 'exact UTF-8 host reply');
  assert.equal(downloads.length, 1, 'a failed or closed request must not download');
  assert.equal(previews.length, previousCount, 'export never recompiles the capture');
  const restored = path.join(work, 'restored.json');
  assert.equal(profile(dump, ['--rules', saved, '--output', restored]).context_id, first);
  assert.equal(read(restored), original);

  const warning = page.locator('.mini-modal').filter({has:page.locator('.confirm-text')});
  for (const [target, name, text] of [
    [copy, '删除规则副本', '建议先下载规则 JSON'],
    [row('原始数据'), '删除上下文缓存', '已有规则副本仍可使用'],
  ]) {
    await button(name, target).click();
    await warning.getByText(text, {exact:false}).waitFor();
    assert.match(await warning.innerText(), /撤销记录只保存上下文 ID/);
    await button('取消', warning).click();
    await warning.waitFor({state:'detached'});
  }
  await unchanged();
  await page.close();
}

// No headless binary needed here. An invalid literal must reach the host
// unchanged, even if search/filtering unmounted its input before submission.
async function numberDraft(browser, url, work) {
  const base = 'abcd112233445566', calls = [];
  const {page, dialog, button, publish, upload, unchanged} =
    await editor(browser, url, work, null, base, 'recipe-permit', args => {
      calls.push(args.changes);
      if (args.changes.length) throw Error('请校验原始速率');
      return {base_context:base, save:'实验', force:'A', revision:'1', providers:{demo:'Demo'},
        fields:[{field:{id:'demo/rate', label:'速率', value:'25', kind:{number:{unit:'kW'}}},
          captured:'25', help:'', details:{}}], rules:'previous preview', blocked:[], notes:[]};
    });
  await upload('{}');
  const box = dialog.getByRole('textbox', {name:'速率'});
  const search = dialog.getByRole('searchbox', {name:'搜索规则'});
  await box.waitFor();
  await page.setViewportSize({width:480,height:720});
  for (const literal of ['1e-400', '', '9007199254740993']) {
    await box.fill(literal);
    await search.fill('hidden');
    assert.equal(await box.count(), 0);
    assert.ok(await publish.isDisabled());
    await button('应用并预览').click();
    await dialog.getByRole('alert').filter({hasText:'请校验原始速率'}).waitFor();
    assert.deepEqual(calls.at(-1), [{id:'demo/rate', value:literal}]);
    assert.ok(await publish.isDisabled());
    await search.fill('KW');
    assert.equal(await box.inputValue(), literal);
    await button('保留上次预览').click();
    assert.equal(await box.inputValue(), '25');
    assert.ok(await publish.isEnabled());
  }
  assert.equal(calls.length, 4);
  await box.fill('1e-');
  await search.fill('hidden');
  await page.mouse.click(2, 2);
  const prompt = draftPrompt(page);
  await prompt.waitFor({timeout:5000});
  assert.equal(await page.evaluate(() => document.activeElement.textContent), '取消');
  await page.keyboard.press('Escape');
  await prompt.waitFor({state:'detached'});
  await search.clear();
  assert.equal(await box.inputValue(), '1e-');
  await box.fill('25');
  await button('返回').click();
  await unchanged();
  await page.close();
}

async function refinery(browser, url, work) {
  const dump = path.join(work, 'refinery.json');
  const raw = JSON.stringify({
    recipe:{'basic-oil-processing':{}, 'advanced-oil-processing':{enabled:false}},
    'assembling-machine':{'oil-refinery':{effect_receiver:{base_effect:{productivity:0.1}}}},
  });
  fs.writeFileSync(dump, raw, {flag:'wx'});
  const base = profile(dump).context_id;
  const capture = JSON.parse(read(path.join(root, 'example/extensions/refinery-lab/capture.json')));
  capture.base_context = base;
  const {page, dialog, button, publish, restore, hold, waiting, release, upload, unchanged,
    row, previews, copies, installs} = await editor(browser, url, work, dump, base, 'refinery-lab');
  const search = dialog.getByRole('searchbox', {name:'搜索规则'});
  const field = label => dialog.getByRole('textbox', {name:label});
  const pick = label => dialog.locator('.list button').filter({hasText:label}).click();
  const count = n => dialog.getByText('已改选 ' + n + ' / 3', {exact:true}).waitFor();
  await upload(JSON.stringify(capture));
  await count(0);
  await search.fill('%');
  assert.equal(await dialog.locator('.list button').count(), 2);
  const speed = field('速度加成'), power = field('能耗加成');
  await speed.fill('101');
  await speed.press('Enter');
  await dialog.getByRole('alert').filter({hasText:'改选失败'}).waitFor();
  assert.equal(await speed.inputValue(), '101');
  assert.ok(await publish.isDisabled());
  await speed.fill('37.500');
  await pick('能耗加成');
  await power.fill('4.2e1');
  const filter = dialog.getByRole('checkbox', {name:'仅看改选'});
  await filter.check();
  assert.equal(await dialog.locator('.list button').count(), 2);
  await filter.uncheck();
  await search.clear();
  await pick('炼油配方');
  await hold('preview_profile');
  await dialog.locator('.choice button').nth(1).click();
  await waiting();
  await pick('速度加成');
  assert.ok(await speed.isDisabled() && await publish.isDisabled() && await restore.isDisabled());
  assert.deepEqual(previews.at(-1).args.changes, [
    {id:'refinery-lab/recipe', value:'advanced'},
    {id:'refinery-lab/speed', value:'37.500'},
    {id:'refinery-lab/consumption', value:'4.2e1'},
  ]);
  await release();
  await count(3);
  assert.equal(await speed.inputValue(), '37.5');
  await hold('install_profile');
  await publish.click();
  await waiting();
  assert.ok(await speed.isDisabled() && await publish.isDisabled());
  await release();
  await dialog.getByRole('status').filter({hasText:'规则副本已就绪'}).waitFor();
  await unchanged();
  assert.equal(installs.length, 1);
  const [[id,file]] = copies;
  const written = JSON.parse(read(file));
  assert.equal(written.recipe['basic-oil-processing'], undefined);
  assert.equal(written.recipe['advanced-oil-processing'].enabled, true);
  assert.deepEqual(written['assembling-machine']['oil-refinery'].effect_receiver.base_effect,
    {speed:0.375, consumption:0.42, productivity:0.1});
  assert.equal(read(dump), raw);
  const copy = row('炼油副本 ' + id);
  await copy.locator('summary').click();
  await button('改选…', copy).click();
  await count(3);
  await pick('能耗加成');
  assert.equal(await power.inputValue(), '42');
  await button('恢复此项').click();
  assert.ok(await publish.isDisabled());
  await button('应用并预览').click();
  await count(2);
  assert.equal(await power.inputValue(), '30');
  await pick('速度加成');
  assert.equal(await speed.inputValue(), '37.5');
  await speed.fill('-');
  await restore.click();
  await count(0);
  assert.equal(await speed.inputValue(), '25');
  assert.ok(await publish.isEnabled());
  // Restoring the capture *is* a change relative to this reopened copy.
  await button('返回').click();
  await discardProfile(page);
  await unchanged();
  await page.close();
}

async function turd(browser, url, work, output) {
  const capture = read(path.join(output, 'turd/unselected.json'));
  const base = JSON.parse(capture).base_context;
  const {page, dialog, button, choice, selected, publish, restore, upload, unchanged, previews, installs} =
    await editor(browser, url, work, path.join(output, 'data-raw-dump.json'), base, 'py-turd');
  await upload(capture);
  const search = dialog.getByRole('searchbox', {name:'搜索规则'});
  await search.fill('extra-drones');
  await dialog.locator('.list button').filter({hasText:'bhoddos-upgrade'}).click();
  await selected('未选择');
  await choice('extra-drones').click();
  await dialog.getByRole('alert').filter({hasText:/extra-drones.*近似/}).waitFor();
  assert.ok(await publish.isDisabled());
  assert.equal(previews.at(-1).view.rules, null);
  await button('关闭游戏数据').click();
  await button('取消', draftPrompt(page)).click();
  await selected('extra-drones');
  assert.ok(await publish.isDisabled());
  await search.fill('脚本事件');
  await choice('仅估算存活设备').click();
  await selected('仅估算存活设备');
  await dialog.locator('.feedback').getByText(/近似.*extra-drones/).waitFor();
  assert.ok(await publish.isEnabled());
  const saved = JSON.parse(previews.at(-1).view.rules).authoring.values;
  assert.equal(saved['metatorio-py-turd/bhoddos-upgrade'], 'extra-drones');
  assert.equal(saved['metatorio-py-turd/@risk'], 'survival');
  await search.focus();
  await page.keyboard.press('Escape');
  await button('取消', draftPrompt(page)).click();
  await selected('仅估算存活设备');
  assert.deepEqual(installs, []);
  await search.clear();
  const filter = dialog.getByRole('checkbox', {name:'仅看改选'});
  await filter.check();
  assert.equal(await dialog.locator('.list button').count(), 2);
  await restore.click();
  await dialog.getByText(/^已改选 0 \//).waitFor();
  assert.ok(!await filter.isChecked() && await publish.isEnabled());
  await button('返回').click();
  await unchanged();
  assert.deepEqual(installs, []);
  await page.close();
}

withBrowser({port:Number(process.env.UI_TEST_PORT || 5274)}, async (browser, url) => {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'metatorio-profile-ui-'));
  try {
    await numberDraft(browser, url, work);
    await permit(browser, url, work);
    await refinery(browser, url, fs.mkdtempSync(path.join(work, 'refinery-')));
    const output = process.env.METATORIO_TURD_OUTPUT;
    if (output) await turd(browser, url, work, output);
    console.log('Profile editor browser passed' + (output ? ' with Py TURD.' : ' (permit + refinery).'));
  } finally {
    fs.rmSync(work, {recursive:true, force:true});
  }
}).catch(error => { console.error(error); process.exitCode = 1; });
