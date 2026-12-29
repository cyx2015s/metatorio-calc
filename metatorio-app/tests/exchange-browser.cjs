// The browser sends real adapter text to the same preview, editor and
// factory solver as the CLI. Only the IPC transport and port picker are mocked.
const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const {mkdtempSync, readFileSync, rmSync, rmdirSync, writeFileSync} = require('node:fs');
const {tmpdir} = require('node:os');
const path = require('node:path');
const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');

const root = path.resolve(__dirname, '../..');
const file = name => path.join(root, 'example/extensions/line-exchange', name);
const read = name => readFileSync(file(name), 'utf8');
const cli = process.env.METATORIO_HEADLESS || path.join(root, 'target/debug',
  process.platform === 'win32' ? 'metatorio-headless.exe' : 'metatorio-headless');
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => key.toUpperCase() !== 'METATORIO_LUA_ADAPTERS'));
env.METATORIO_LUA_ADAPTERS = file('adapter.json');
const loader = 'line-exchange';
const line = read('line.json'), ports = read('ports.json');
const doc = JSON.parse(read('factory.metatorio'));
function invoke(args, input) {
  const result = spawnSync(cli, args, {env, input, windowsHide:true, encoding:'utf8'});
  if (result.error) throw result.error;
  assert.equal(result.status, 0, result.stderr);
  return result.stdout;
}
const run = (args, input) => JSON.parse(invoke(args, input));
const loaders = run(['activities', '--list-loaders']);
assert.equal(loaders.find(l => l.id === loader)?.example?.document, line);
const args = ['activities', '--loader', loader, '-'];
function activity({loader:id, json, changes, request, expectedRevision}) {
  assert.equal(id, loader);
  if (changes) {
    if (!changes.length) return {fields:run([...args, '--fields'], json)};
    const document = invoke([...args, ...changes.flatMap(c => ['--set', c.id + '=' + c.value])], json).trimEnd();
    return {document, fields:run([...args, '--fields'], document), preview:run([...args, '--preview'], document)};
  }
  if (request === 'preview') return run([...args, '--preview'], json);
  return run([...args, '--expect-revision', expectedRevision, '--solver', request.full.solver, '--export=attached'], json);
}
function exchange({input, project, factory}, budgets = []) {
  assert.equal(input.loader, loader);
  assert.deepEqual(input.ports, JSON.parse(ports));
  const solve = source => run(['exchange', source, '--dump', file('dump.json'),
    '--model', '-', '--ports', file('ports.json'), '--loader', input.loader,
    '--project', String(project), '--factory', String(factory),
    '--expect-revision', input.expected_revision,
    ...(input.allow_approximate ? ['--allow-approximate'] : [])], input.json);
  if (!budgets.length) return solve(file('factory.metatorio'));
  // Publish the same budgeted snapshot to the CLI without writing the example.
  const copy = structuredClone(doc);
  copy.projects[0].factories[0].budgets = budgets;
  const dir = mkdtempSync(path.join(tmpdir(), 'metatorio-exchange-'));
  const source = path.join(dir, 'budgeted.metatorio');
  try {
    writeFileSync(source, JSON.stringify(copy), {flag:'wx'});
    return solve(source);
  } finally {
    rmSync(source, {force:true});
    rmdirSync(dir);
  }
}
const first = run([...args, '--preview'], line);
const context = exchange({project:1, factory:2, input:{
  loader, json:line, expected_revision:first.revision, ports:JSON.parse(ports), allow_approximate:false,
}}).context_id;
function near(value, expected) {
  assert.ok(Math.abs(Number(value) - expected) < 1e-6, value + ' != ' + expected);
}

withBrowser({port:Number(process.env.UI_TEST_PORT || 5269)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1340,height:920}});
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await seed(page, 1);
  await page.exposeFunction('activityBridge', activity);
  await page.exposeFunction('exchangeBridge', exchange);
  await page.addInitScript(({doc, context, ports, loaders}) => {
    localStorage.setItem('metatorio.firstRunGuide', 'done');
    // Supply the wire defaults omitted by this minimal on-disk project.
    const project = window.__layoutDocument.projects[0];
    const p = doc.projects[0], f = p.factories[0];
    const factory = {...project.factories[0], ...f, settings:{planet:null, surface:null, major_quality:'normal'},
      mechanics:f.mechanics.map(m => ({...m, mechanic:{modules:{modules:[],beacons:[]}, fuel:null, ...m.mechanic}}))};
    const sibling = {...factory, id:33, name:'另一工厂', targets:[], mechanics:[], external_inputs:[]};
    Object.assign(project, p, {settings:{...project.settings, ...p.settings}, factories:[factory, sibling]});
    window.__layoutDocument.schema_version = doc.schema_version;
    const state = window.exchangeFixture = {
      revision:11, generation:9, game:7, sibling:5, calls:[], canceled:[], parsed:[], dispatches:[],
    };
    const base = window.__TAURI_INTERNALS__.invoke;
    window.__catalogSource = () => ({session:'exchange-ui', active:context, installation:state.game});
    window.__TAURI_INTERNALS__.invoke = async (cmd, a = {}) => {
      if (cmd === 'activity_loaders') return loaders;
      if (cmd === 'list_contexts') return {active:context,
        contexts:(await base(cmd,a)).contexts.map(c => ({...c, id:context}))};
      if (cmd === 'catalog_index') return {...await base(cmd,a), context_id:context};
      if (cmd === 'sync_document') return {
        ...await base(cmd,a), session:'exchange-ui', revision:state.revision,
        context_generations:[[1,state.game]],
        solve_generations:{factories:[[1,2,state.generation],[1,33,state.sibling]], universes:[]},
      };
      if (cmd === 'dispatch') {
        state.dispatches.push(structuredClone(a));
        // The layout fixture treats every dispatch as an edit. A factory
        // cache miss requests a read-only solve with no new revision.
        if (a.message.scope === 'edit' && a.message.action.target.factory != null && a.message.action.action.solve === 'recompute') {
          return {revision:state.revision, changed:false, created:{}, commands:[], history:(await base('sync_document', {base:null})).history};
        }
      }
      if (cmd === 'evaluate_activity_catalog' || cmd === 'configure_activity') return window.activityBridge(a);
      if (cmd === 'parse_exchange_ports') {
        state.parsed.push(a.text);
        if (a.text !== ports) throw Error('交换端口无效');
        return JSON.parse(ports);
      }
      if (cmd === 'cancel_analysis') { state.canceled.push(a.runId); return; }
      if (cmd !== 'analyze_exchange') return base(cmd,a);
      state.calls.push(structuredClone(a));
      const revision = state.revision;
      const result = await window.exchangeBridge(a, factory.budgets ?? []);
      // The CLI loaded an isolated copy. Stamp the fixture's publication
      // number at request time, never at the time of releasing a reply.
      result.report.revision = revision;
      if (state.hold) {
        state.hold = false;
        await new Promise(resolve => state.release = resolve);
      }
      if (state.mismatch) { state.mismatch = false; result.revision = 'wrong-preview'; }
      return result;
    };
  }, {doc,context,ports,loaders});

  const dialog = page.getByRole('dialog', {name:'外部生产模型'});
  const button = name => dialog.getByRole('button', {name, exact:true});
  const summary = dialog.locator('summary').filter({hasText:'工厂联合试算'});
  const standalone = dialog.getByRole('region', {name:'求解结果',exact:true});
  const result = dialog.getByRole('region', {name:'联合试算结果'});
  const mapping = dialog.getByRole('region', {name:'端口对应关系'});
  const portFile = dialog.getByLabel('交换端口文件');
  const start = button('开始联合试算');
  const choosePorts = async () => {
    if (!await portFile.count()) await summary.click();
    await portFile.setInputFiles(file('ports.json'));
    await mapping.waitFor();
  };
  const last = () => page.evaluate(() => window.exchangeFixture.calls.at(-1));
  const dispatches = () => page.evaluate(() => window.exchangeFixture.dispatches);
  const recompute = factory => ({
    expected:null, message:{scope:'edit', action:{project:1, target:{factory}, action:{solve:'recompute'}}},
  });
  const hold = async () => {
    await page.evaluate(() => { Object.assign(window.exchangeFixture, {hold:true, release:null}); });
    await start.click();
    await page.waitForFunction(() => !!window.exchangeFixture.release);
    return (await last()).runId;
  };
  const releaseCanceled = async id => {
    await page.waitForFunction(id => window.exchangeFixture.canceled.includes(id), id);
    await page.evaluate(async () => {
      window.exchangeFixture.release();
      await new Promise(requestAnimationFrame);
    });
    assert.equal(await result.count(), 0);
  };
  const cost = async expected => {
    await result.waitFor();
    near((await result.locator('strong').innerText()).split(' ')[1], expected);
  };
  const cell = (row, label) => result.locator('tbody tr').filter({hasText:row})
    .locator('[data-label="' + label + '"]').innerText();
  const tab = label => result.getByRole('button', {name:new RegExp('^' + label)}).click();
  const setBudgets = budgets => page.evaluate(async budgets => {
    const s = window.exchangeFixture;
    const f = window.__layoutDocument.projects[0].factories[0];
    if (budgets) f.budgets = budgets;
    else delete f.budgets;
    s.generation = ++s.revision;
    await s.runtime.refresh();
  }, budgets);
  try {
    await page.goto(url, {timeout:90000});
    await page.locator('.project-trigger').click({timeout:90000});
    await page.getByRole('button', {name:'外部生产模型…',exact:true}).click();
    await page.evaluate(async () => {
      window.exchangeFixture.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
    });
    const original = await page.evaluate(() => window.__layoutDocument);
    await dialog.getByLabel('模型加载器').selectOption(loader);
    await button('载入应力上限 12 SU').click();
    await button('求解').click();
    await standalone.waitFor();
    near((await standalone.locator('strong').innerText()).split(' ')[1], 0);
    await summary.click();
    assert.ok(await start.isDisabled());
    const bad = ports.replace('"ore"', '"ore","row":"ore"');
    await portFile.setInputFiles({name:'duplicate.json', mimeType:'application/json', buffer:Buffer.from(bad)});
    await dialog.getByRole('alert').filter({hasText:'交换端口无效'}).waitFor();
    assert.ok(await start.isDisabled());
    await choosePorts();
    assert.deepEqual(await page.evaluate(() => window.exchangeFixture.parsed), [bad, ports]);
    assert.match(await mapping.innerText(), /iron-ore @normal/);
    assert.match(await mapping.innerText(), /工厂 → 模型/);
    assert.match(await mapping.innerText(), /模型 → 工厂/);
    assert.equal(await last(), undefined);
    await start.click();
    await cost(58);
    const initial = await last();
    assert.deepEqual(initial.expected, {session:'exchange-ui',project:1,revision:11,context_generation:7});
    assert.deepEqual(initial.input, {loader,json:line,ports:JSON.parse(ports),expected_revision:first.revision,allow_approximate:false});
    near(await cell('ore','交换量'), 6);
    near(await cell('power','交换量'), 48);
    assert.equal(await cell('ore','方向'), '工厂 → 模型');
    assert.equal(await cell('power','方向'), '工厂 → 模型');
    assert.equal(await cell('plate','方向'), '模型 → 工厂');
    assert.equal(await cell('power','行单位'), 'W');
    near(await cell('plate','交换量'), 6);
    await tab('外部活动');
    near(await cell('roll','活动量'), 6);
    assert.equal(await cell('roll','单位'),'machine');
    await tab('工厂机制');
    near(await cell('#3','运行系数'),4);
    await tab('工厂采购');
    near(await cell('W','外供量'),64);
    near(await cell('W','采购成本'),16);
    near(await cell('/s','采购成本'),20);
    await tab('工厂预算');
    await result.getByText('没有工厂预算记录。').waitFor();
    await tab('模型约束');
    assert.equal(await cell('stress','界限'), '≤ 12');
    assert.equal(await cell('stress','单位'), 'SU');
    near(await cell('stress','实际值'),12);
    near(await cell('plate','残差'),0);
    near((await standalone.locator('strong').innerText()).split(' ')[1], 0);
    await page.setViewportSize({width:390,height:800});
    assert.ok(await dialog.locator('.content').evaluate(e => e.scrollWidth <= e.clientWidth + 1));
    await page.setViewportSize({width:1340,height:920});

    // Sibling changes retain this solve. A different factory generation
    // invalidates it even if an unseen edit + undo restored identical bytes.
    await page.evaluate(async () => {
      const s = window.exchangeFixture;
      s.sibling = ++s.revision;
      await s.runtime.refresh();
    });
    await cost(58);
    await page.evaluate(async () => {
      const s = window.exchangeFixture;
      s.revision += 2;
      s.generation = s.revision;
      await s.runtime.refresh();
    });
    await result.waitFor({state:'detached'});
    assert.ok(await start.isDisabled());

    // 4x + 8y <= 56 W and x + y = 10. Only the x machines belong to
    // the factory. The cheapest solution uses x=6, y=4, paying 3 over 5.
    await setBudgets([
      {metric:'power', min:null, max:56e-6, penalty:null},
      {metric:'machines', min:null, max:5, penalty:3},
      {metric:'external-cost', min:null, max:40, penalty:null},
      {metric:'cost', min:null, max:70, penalty:null},
    ]);
    await choosePorts();
    await start.click();
    await cost(65);
    near(await cell('ore','交换量'),4);
    near(await cell('power','交换量'),32);
    near(await cell('plate','交换量'),4);
    await tab('工厂预算');
    near(Number(await cell('总用电 · MW','实际值')) * 1e6,56);
    assert.equal(await cell('总用电','触及边界'),'是');
    near(await cell('设备总数 · 台','实际值'),6);
    near(await cell('设备总数','超限量'),1);
    near(await cell('设备总数','超限费用'),3);
    near(await cell('外部输入成本','实际值'),34);
    near(await cell('总成本','实际值'),65);
    assert.equal(await cell('总成本','触及边界'),'否');
    await setBudgets(null);
    await result.waitFor({state:'detached'});
    assert.ok(await start.isDisabled());
    // An editable candidate can fail the loader's physics checks even if
    // its parameter form is readable. It must never inherit the old ports.
    await dialog.getByLabel('生产模型文件').setInputFiles({
      name:'invalid-line.json', mimeType:'application/json',
      buffer:Buffer.from(JSON.stringify({...JSON.parse(line), capacity:-1})),
    });
    await button('尝试修复参数…').click();
    await dialog.getByRole('region', {name:'候选文件参数'}).waitFor();
    assert.equal(await summary.count(),0);
    assert.equal(await button('下载活动目录').count(),0);
    assert.equal(await button('求解').count(),0);
    await button('取消修复').click();
    await summary.waitFor();
    assert.equal(await portFile.count(),0);
    await choosePorts();
    const oldGame = await hold();
    await page.evaluate(async () => {
      const s = window.exchangeFixture;
      s.game += 2;
      await s.runtime.refresh();
    });
    await releaseCanceled(oldGame);
    assert.ok(await start.isDisabled());
    await choosePorts();
    const oldFactory = await hold();
    // The game replacement cleared both caches. Only explicit selections
    // may trigger restoreSolveForSelection, once per selected factory.
    assert.deepEqual(await dispatches(), []);
    await page.evaluate(() => window.exchangeFixture.runtime.selectFactory(33));
    await summary.filter({hasText:'另一工厂'}).waitFor();
    assert.deepEqual(await dispatches(), [recompute(33)]);
    await page.evaluate(() => window.exchangeFixture.runtime.selectFactory(2));
    assert.deepEqual(await dispatches(), [recompute(33), recompute(2)]);
    await releaseCanceled(oldFactory);
    assert.ok(await start.isDisabled());

    // A result for the previous preview cannot survive parameter editing.
    await choosePorts();
    const oldModel = await hold();
    await button('调整参数…').click();
    await dialog.getByLabel('驱动').selectOption('average');
    await dialog.getByLabel('应力上限', {exact:true}).fill('8');
    await button('应用并预览').click();
    const consent = dialog.getByRole('checkbox');
    await consent.waitFor();
    await releaseCanceled(oldModel);
    await choosePorts();
    assert.ok(await start.isDisabled());
    await consent.check();
    await start.click();
    await cost(62);
    const adjusted = await last();
    assert.equal(adjusted.expected.context_generation,9);
    assert.equal(adjusted.input.allow_approximate,true);
    assert.notEqual(adjusted.input.expected_revision,first.revision);
    assert.deepEqual(JSON.parse(adjusted.input.json), {...JSON.parse(line), capacity:8,mode:'average'});
    assert.match(await result.innerText(), /近似模型/);
    await consent.uncheck();
    await result.waitFor({state:'detached'});
    assert.ok(await start.isDisabled());
    await consent.check();
    const revoked = await hold();
    await consent.uncheck();
    await releaseCanceled(revoked);
    await button('撤销参数').click();
    await consent.waitFor({state:'detached'});
    await choosePorts();
    await page.evaluate(() => { window.exchangeFixture.mismatch = true; });
    await start.click();
    await dialog.getByRole('alert').filter({hasText:'不匹配'}).waitFor();
    assert.equal(await result.count(), 0);
    const closing = await hold();
    await button('关闭外部生产模型').click();
    await page.getByRole('dialog', {name:'确认舍弃更改'}).getByRole('button', {name:'舍弃并关闭'}).click();
    await dialog.waitFor({state:'detached'});
    await releaseCanceled(closing);
    assert.deepEqual(await dispatches(), [recompute(33), recompute(2)]);
    assert.deepEqual(await page.evaluate(() => window.__layoutDocument), original);
    assert.deepEqual(errors, []);
    console.log('ok: real exchange 58/65/62, directions, units, hard/soft budgets, editor, consent, ABA and late replies');
  } catch (error) {
    if (await dialog.count()) console.error((await dialog.innerText()).slice(0, 2300));
    throw error;
  }
}).catch(error => { console.error(error); process.exitCode = 1; });
