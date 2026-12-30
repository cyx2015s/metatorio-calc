// Build metatorio-headless first or point METATORIO_HEADLESS at an existing
// executable. Only the asynchronous Tauri transport is simulated here.
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const { displayedCost, numericValue } = require('./activity-result.cjs');

const root = path.resolve(__dirname, '../..');
const cli = process.env.METATORIO_HEADLESS || path.join(root, 'target/debug',
  process.platform === 'win32' ? 'metatorio-headless.exe' : 'metatorio-headless');
const read = name => fs.readFileSync(path.join(root, name), 'utf8');
const washing = '\uFEFF \r\n' + read('example/extensions/ore-washing/washing.json');
const brass = read('crates/metatorio-foundry/fixtures/brass.activities.json');
const orientedBrass = read('crates/metatorio-foundry/fixtures/brass-oriented.json');
const nativeBrass = read('crates/metatorio-foundry/fixtures/brass.json');
// Configure only these CLI children, including discovery, form reads and replay.
// Windows can expose a case variant of an inherited environment variable.
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => key.toUpperCase() !== 'METATORIO_LUA_ADAPTERS'));
env.METATORIO_LUA_ADAPTERS = ['twin-mill', 'etching-lab']
  .map(name => path.resolve(root, 'example/extensions', name, 'adapter.json'))
  .join(path.delimiter);
const activities = (args, input) =>
  spawnSync(cli, ['activities', ...args], { env, input, encoding: 'utf8', windowsHide: true });
const list = activities(['--list-loaders']);
if (list.error) throw list.error;
assert.equal(list.status, 0, list.stderr);
const loaders = JSON.parse(list.stdout);
assert.equal(loaders[0].id, 'catalog');
assert.ok(loaders.some(l => l.id === 'foundry'));
const catalogExample = loaders[0].example;
const nativeExample = loaders.find(l => l.id === 'foundry').example;
const mill = loaders.find(l => l.id === 'twin-mill');
assert.ok(mill?.editable && mill.example, 'expected the configured Lua adapter');
assert.equal(mill.example.document, read('example/extensions/twin-mill/order.json'));
assert.equal(catalogExample.document, read('example/extensions/ore-washing/washing.json'));
assert.equal(nativeExample.document, nativeBrass);

// Exercise the native editor with real command outputs. Keep the rewritten
// source as text, exactly as it would cross the Tauri boundary.
function configure({ json, changes, loader }) {
  const args = ['--loader', loader, '-'];
  if (!changes.length) args.push('--fields');
  else for (const {id, value} of changes) args.push('--set', id + '=' + value);
  const run = activities(args, json);
  if (run.error) throw run.error;
  if (run.status !== 0) {
    const {code,message} = JSON.parse(run.stderr.trim().split('\n').at(-1));
    return {error:'[' + code + '] ' + message};
  }
  if (!changes.length) return {report:{fields:JSON.parse(run.stdout), document:null, preview:null}};
  const document = run.stdout.trimEnd();
  const preview = evaluate({json:document, request:'preview', loader});
  const next = configure({json:document, changes:[], loader});
  assert.ok(preview.report && next.report);
  return {report:{...next.report,document,preview:preview.report}};
}

function evaluate({ json, request, loader, changes, expectedRevision, document, output }) {
  if (output) {
    assert.equal(output, 'catalog');
    assert.match(expectedRevision, /^[a-f0-9]{32}$/);
    const run = activities(['--loader', loader, '-', '--freeze', '--expect-revision', expectedRevision], document);
    return run.status === 0 ? {report:run.stdout} : {error:run.stderr};
  }
  if (changes) return configure({json,changes,loader});
  const args = ['--loader', loader, '-'];
  if (expectedRevision) args.push('--expect-revision', expectedRevision);
  if (request === 'preview') args.push('--preview');
  else {
    args.push('--export=attached');
    const full = request.full;
    if (full?.solver) args.push('--solver', full.solver);
    if (!full) args.push('--column-generation');
    if ((full ?? request['column-generation']).allow_approximate) args.push('--allow-approximate');
  }
  const run = activities(args, json);
  if (run.error) throw run.error;
  if (run.status === 0) return { report: JSON.parse(run.stdout) };
  const { code, message, model } = JSON.parse(run.stderr.trim().split('\n').at(-1));
  const reasons = model?.fidelity === 'unsupported' ? model.assumptions : [];
  return { error: ['[' + code + '] ' + message, ...reasons].join('\n') };
}

const backends = evaluate({ json: washing, request: 'preview', loader: 'catalog' }).report.available_solvers;
assert.ok(backends?.length, 'build a current headless binary with at least one LP backend');
const closeTo = (actual, expected) =>
  assert.ok(Math.abs(numericValue(actual) - expected) < 1e-5, actual + ' != ' + expected);

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5260) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1350, height: 940 } });
  page.setDefaultTimeout(12_000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await seed(page, 1);
  await page.exposeFunction('evaluateFile', evaluate);
  await page.addInitScript(loaders => {
    localStorage.setItem('metatorio.firstRunGuide', 'done');
    const active = location.search === '?active';
    window.__catalogSource = () => ({active:active ? 'test' : null});
    // Set up before the app mounts, even if Vite reloads a cold dev page.
    window.holdLoaders = !active;
    if (!active) window.__layoutDocument.projects = [];
    window.activityCalls = [];
    window.cancellations = [];
    const ipc = window.__TAURI_INTERNALS__;
    const base = ipc.invoke.bind(ipc);
    ipc.invoke = async (cmd, args = {}) => {
      if (!active && cmd === 'list_contexts') return { active: null, contexts: [] };
      if (cmd === 'activity_loaders') {
        if (window.holdLoaders) {
          window.holdLoaders = false;
          await new Promise(resolve => window.releaseLoaders = resolve);
          throw '已过期的加载器错误';
        }
        if (window.failLoaders) {
          window.failLoaders = false;
          throw '加载器暂不可用';
        }
        if (window.noExamples) return loaders.map(({example, ...loader}) => loader);
        return loaders;
      }
      if (cmd === 'cancel_analysis') {
        window.cancellations.push(args.runId);
        return;
      }
      if (!['evaluate_activity_catalog', 'configure_activity', 'prepare_activity_file'].includes(cmd)) return base(cmd, args);
      if (args.request && args.request !== 'preview' && !/^[a-f0-9]{32}$/.test(args.expectedRevision)) {
        throw new Error("Missing compiled model revision");
      }
      window.activityCalls.push(args);
      const result = await window.evaluateFile(args);
      if (window.holdNext) {
        window.holdNext = false;
        await new Promise(resolve => window.releaseReply = resolve);
      }
      if (result.error) throw result.error;
      // Simulate a reduced backend list on the wire for a separate UI check.
      // Solves still go through the actual requested backend in the CLI.
      if (args.request === 'preview' && window.onlySolver) {
        result.report.available_solvers = [window.onlySolver];
        window.onlySolver = null;
      }
      return result.report;
    };
    const read = File.prototype.arrayBuffer;
    File.prototype.arrayBuffer = async function () {
      const bytes = await read.call(this);
      if (window.holdRead) {
        window.holdRead = false;
        await new Promise(resolve => window.releaseRead = resolve);
      }
      return bytes;
    };
  }, loaders);

  const dialog = page.getByRole('dialog', { name: '外部生产模型' });
  const warning = page.getByRole('dialog', {name:'确认舍弃更改'});
  const decide = async name => {
    await warning.getByRole('button', {name, exact:true}).click();
    await warning.waitFor({state:'detached'});
  };
  const button = name => dialog.getByRole('button', { name, exact: true });
  const downloadText = async (name, expected) => {
    const pending = page.waitForEvent('download');
    await button(name).click();
    const file = await pending;
    assert.equal(file.suggestedFilename(), expected);
    return fs.readFileSync(await file.path(), 'utf8');
  };
  const download = async (name, expected) => JSON.parse(await downloadText(name, expected));
  const loader = dialog.getByLabel('模型加载器');
  const open = async (wait = true) => {
    await page.locator('.project-trigger').click({ timeout: 90_000 });
    await page.getByRole('button', { name: '外部生产模型…', exact: true }).click();
    await dialog.waitFor();
    if (wait) await loader.waitFor();
  };
  const upload = (data, name = 'model.json') => dialog.getByLabel('生产模型文件').setInputFiles({
    name, mimeType: 'application/json', buffer: Buffer.from(data),
  });
  const screenshot = async name => {
    if (process.env.ACTIVITY_SCREENSHOTS) {
      await page.screenshot({ path: path.join(process.env.ACTIVITY_SCREENSHOTS, name + '.png') });
    }
  };
  const lastCall = () => page.evaluate(() => window.activityCalls.at(-1));
  const hold = () => page.evaluate(() => { window.holdNext = true; window.releaseReply = null; });
  const holdRead = () => page.evaluate(() => { window.holdRead = true; window.releaseRead = null; });
  const pending = () => page.waitForFunction(() => !!window.releaseReply);
  const release = () => page.evaluate(() => window.releaseReply());
  const canceled = async id => assert.ok(await page.evaluate(id => window.cancellations.includes(id), id));
  const table = dialog.locator('tbody tr');
  const row = text => table.filter({ hasText: text });
  const cell = (text, label) => row(text).locator('[data-label="' + label + '"]').innerText();
  const result = dialog.getByRole('region', { name: '求解结果' });
  const amount = () => displayedCost(dialog, result);
  const method = dialog.getByLabel('求解方式');
  const checkbox = dialog.getByRole('checkbox');
  const alert = dialog.getByRole('alert');
  const ready = async () => dialog.getByRole('heading', { name: 'ore-washing' }).waitFor();

  try {
    await page.goto(url, { timeout: 90_000 });
    await open(false);
    await page.waitForFunction(() => !!window.releaseLoaders);
    assert.ok(await button('选择模型…').isDisabled());
    await button('关闭外部生产模型').click();
    await page.evaluate(() => window.failLoaders = true);
    await open(false);
    await alert.filter({ hasText: '加载器暂不可用' }).waitFor();
    assert.ok(await button('选择模型…').isDisabled());
    await button('重试获取加载器').click();
    await loader.waitFor();
    await page.evaluate(() => window.releaseLoaders());
    assert.equal(await alert.count(), 0);
    assert.equal(await loader.inputValue(), loaders[0].id);
    assert.deepEqual(await loader.locator('option').evaluateAll(options => options.map(o => o.value)),
      loaders.map(l => l.id));
    assert.equal(await loader.locator('option').first().innerText(), loaders[0].label + '（默认）');
    await dialog.getByText(loaders[0].description).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects), []);
    // Discovery is read-only. Loading an example requires an explicit click
    // and sends the loader's original text through the ordinary IPC.
    assert.equal(await page.evaluate(() => window.activityCalls.length), 0);
    const sample = button('载入' + catalogExample.label);
    await sample.click();
    await ready();
    assert.equal((await lastCall()).json, catalogExample.document);
    assert.equal((await lastCall()).request, 'preview');
    assert.equal(await sample.count(), 0);
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 35);
    await upload(washing);
    await ready();
    assert.equal(await button('调整参数…').count(),0);
    assert.equal((await lastCall()).json, washing, 'the Rust parser receives the exact source');
    assert.equal((await lastCall()).loader, 'catalog');
    assert.equal((await lastCall()).request, 'preview');
    assert.equal(await method.inputValue(), backends[0]);
    assert.deepEqual(await method.locator('option').evaluateAll(options => options.map(o => o.value)),
      backends.includes('highs') ? [...backends, 'column-generation'] : backends);
    await dialog.getByText('格式 v1').waitFor();
    await dialog.getByText('5 条约束').waitFor();
    await dialog.getByText('5 项活动').waitFor();
    await dialog.getByText(/Recovery fraction 0.75/).waitFor();
    const terms = await cell('process/wet', '净系数');
    assert.match(terms, /-2\s+water\/clean\s+m3\/h/);
    assert.equal(terms.match(/water\/clean/g).length, 1);
    assert.match(terms, /\+2\s+drive\s+kW/);
    await screenshot('washing-preview');
    await button('约束行').click();
    assert.equal(await cell('drive', '界限'), '≤ 9');
    assert.equal(await cell('concentrate', '界限'), '≥ 6');
    await button('求解').click();
    await result.waitFor();
    assert.deepEqual((await lastCall()).request, { full: { solver: backends[0], allow_approximate: false } });
    assert.equal((await lastCall()).json, washing);
    closeTo(await amount(), 35);
    closeTo(await cell('process/wet', '活动量'), 2);
    closeTo(await cell('process/dry', '活动量'), 4);
    await screenshot('washing-solved');
    for (const solver of backends.slice(1)) {
      await method.selectOption(solver);
      assert.equal(await result.count(), 0);
      await button('求解').click();
      await result.waitFor();
      assert.equal((await lastCall()).request.full.solver, solver);
      closeTo(await amount(), 35);
    }
    if (backends.includes('highs')) {
      await method.selectOption('column-generation');
      assert.equal(await result.count(), 0);
      await button('求解').click();
      await result.getByText(/定价/).waitFor();
      assert.deepEqual((await lastCall()).request, { 'column-generation': { allow_approximate: false } });
      closeTo(await amount(), 35);
    }
    await upload(washing.replace(/"at-most":\s*9/, '"at-most":16'));
    await ready();
    await button('求解').click();
    await button('约束校验').click();
    closeTo(await cell('drive', '实际值'), 15);
    closeTo(await cell('drive', '残差'), -1);
    closeTo(await cell('drive', '违例'), 0);
    if (backends.includes('microlp')) {
      await page.evaluate(() => window.onlySolver = 'microlp');
      await upload(washing);
      await ready();
      assert.equal(await method.locator('option').count(), 1);
      assert.equal(await method.inputValue(), 'microlp');
      await button('求解').click();
      await result.waitFor();
      closeTo(await amount(), 35);
    }

    // Switching loaders during preview must invalidate the original IPC
    // even if both codecs could compile to the very same catalog.
    await hold();
    await upload(washing);
    await pending();
    const oldPreview = (await lastCall()).runId;
    await loader.selectOption('foundry');
    await canceled(oldPreview);
    await dialog.getByText(loaders.find(l => l.id === 'foundry').description).waitFor();
    assert.equal(await table.count(), 0);
    assert.ok(await button('选择模型…').isEnabled());
    await upload(brass);
    await alert.filter({ hasText: 'invalid-json' }).waitFor();
    await upload(nativeBrass, 'brass.json');
    await checkbox.waitFor();
    await release();
    assert.equal((await lastCall()).loader, 'foundry');
    assert.equal((await lastCall()).json, nativeBrass);
    await dialog.getByText('brass.json').waitFor();
    await dialog.getByText(/300 ticks per craft/).waitFor();
    assert.ok(await button('求解').isDisabled());
    await checkbox.check();
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 625);
    assert.equal((await lastCall()).loader, 'foundry');
    assert.equal((await lastCall()).json, nativeBrass);
    assert.equal((await lastCall()).request.full.allow_approximate, true);
    await page.setViewportSize({ width: 395, height: 840 });
    await screenshot('brass-narrow');
    const exportedPlan = dialog.getByLabel('原生结果 JSON');
    await dialog.getByText('混料设备与端口清单', {exact:true}).click();
    const plan = JSON.parse(await exportedPlan.inputValue());
    closeTo(plan.cost, 625);
    assert.equal(plan.equipment.length, 2);
    assert.deepEqual(plan.equipment[0].exterior_tiles, [[0,-1],[4,-1],[0,3]]);
    assert.deepEqual(await download('下载结果 JSON','metatorio-plan.json'), plan);
    await screenshot('native-export');
    for (const view of ['约束校验', '活动净列']) {
      await button(view).click();
      assert.ok(await dialog.locator('.content').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    }
    const field = id => dialog.locator('[data-parameter="' + id + '"]');
    const apply = button('应用并预览');
    await button('调整参数…').click();
    await apply.waitFor();
    assert.equal(await result.count(),0);
    assert.ok(await apply.isDisabled());
    assert.equal(await field('machine').inputValue(),'');
    assert.equal(Number(await field('capacity/mill').inputValue()),1000);
    await field('capacity/mill').fill('750');
    await field('machine').selectOption('mixer@1');
    await field('target').fill('1e-400');
    await apply.click();
    await alert.filter({hasText:/invalid-change/}).waitFor();
    assert.equal(await field('target').inputValue(),'1e-400');
    assert.equal(await field('machine').inputValue(),'mixer@1');
    assert.equal(await field('capacity/mill').inputValue(),'750');
    assert.ok(await dialog.locator('.content').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await screenshot('parameters-narrow');
    await field('target').fill('100');
    await apply.click();
    await checkbox.waitFor();
    assert.equal(await checkbox.isChecked(),false);
    assert.equal(await result.count(),0);
    assert.ok(await button('求解').isDisabled());
    await button('查看原生副本').click();
    const source = dialog.getByLabel('原生模型副本');
    const edited = JSON.parse(await source.inputValue());
    assert.equal(edited.selected_machine,'mixer@1');
    assert.equal(edited.networks[0].capacity,750);
    assert.deepEqual(edited.machines,JSON.parse(nativeBrass).machines);
    assert.deepEqual(await download('下载副本','metatorio-model.json'), edited);
    await button('收起副本').click();
    await checkbox.check();
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(),750);
    const newPlan = JSON.parse(await exportedPlan.inputValue());
    assert.equal(newPlan.selected_machine,'mixer@1');
    assert.equal(newPlan.equipment.length, 1);
    closeTo(newPlan.stress[0].used, 750);
    await button('撤销参数').click();
    await result.waitFor({state:'detached'});
    assert.equal(await exportedPlan.count(), 0);
    assert.equal(await checkbox.isChecked(),false);
    await button('查看原生副本').click();
    assert.equal(await source.inputValue(),nativeBrass);
    await button('重做参数').click();
    await source.waitFor({state:'detached'});
    await button('调整参数…').click();
    await apply.waitFor();
    assert.equal(await field('machine').inputValue(),'mixer@1');
    await field('target').fill('11');
    await hold();
    await apply.click();
    await pending();
    const oldChange = (await lastCall()).runId;
    await button('取消').click();
    await canceled(oldChange);
    await button('放弃修改').click();
    await decide('取消');
    assert.equal(await field('target').inputValue(),'11');
    await button('放弃修改').click();
    await decide('舍弃草稿');
    await button('撤销参数').click();
    await page.waitForFunction(()=>window.activityCalls.at(-1).request==='preview');
    await button('重做参数').focus();
    await release();
    await checkbox.check();
    await button('求解').click();
    await result.waitFor();
    assert.equal((await lastCall()).json,nativeBrass);
    closeTo(await amount(),625);
    await page.setViewportSize({ width: 1350, height: 940 });

    // Approximation permission belongs to this exact loader and file,
    // even if the next preview has the same model id and assumptions.
    await hold();
    await button('重新求解').click();
    await pending();
    const oldNative = (await lastCall()).runId;
    await loader.selectOption('catalog');
    await decide('舍弃并切换');
    await canceled(oldNative);
    assert.equal(await checkbox.count(), 0);
    assert.equal(await button('求解').count(), 0);
    assert.equal(await dialog.getByText('brass.json').count(), 0);
    await upload(brass, 'brass.json');
    await checkbox.waitFor();
    await release();
    assert.equal(await checkbox.isChecked(), false);
    assert.ok(await button('求解').isDisabled());
    assert.equal(await result.count(), 0);
    await checkbox.check();
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 625);
    assert.equal((await lastCall()).loader, 'catalog');
    assert.equal((await lastCall()).json, brass);
    await upload(brass + '\n');
    await checkbox.waitFor();
    assert.equal(await checkbox.isChecked(), false);
    assert.equal(await result.count(), 0);
    assert.ok(await button('求解').isDisabled());
    await checkbox.check();
    await hold();
    await button('求解').click();
    await pending();
    const old = (await lastCall()).runId;
    await button('取消').click();
    await canceled(old);
    await release();
    await dialog.getByText(/已取消/).waitFor();
    assert.equal(await checkbox.isChecked(), false);
    assert.equal(await result.count(), 0);

    // A switch away and back must invalidate a local read even though
    // the same loader ID is selected when the pending bytes arrive.
    const beforeRead = await page.evaluate(() => window.activityCalls.length);
    await holdRead();
    await upload(brass);
    await page.waitForFunction(() => !!window.releaseRead);
    await loader.selectOption('foundry');
    await loader.selectOption('catalog');
    await page.evaluate(() => window.releaseRead());
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
    assert.equal(await page.evaluate(() => window.activityCalls.length), beforeRead);
    assert.equal(await checkbox.count(), 0);

    // Old reads, errors and solutions must not replace a newly picked file.
    await holdRead();
    await upload(brass);
    await page.waitForFunction(() => !!window.releaseRead);
    await upload(washing);
    await ready();
    await page.evaluate(() => window.releaseRead());
    await hold();
    await upload('not a model');
    await pending();
    const malformed = (await lastCall()).runId;
    await upload(washing);
    await ready();
    await canceled(malformed);
    await release();
    await hold();
    await button('求解').click();
    await pending();
    const replaced = (await lastCall()).runId;
    await upload(brass);
    await checkbox.waitFor();
    await canceled(replaced);
    await release();
    assert.equal(await alert.count(), 0);
    assert.equal(await result.count(), 0);
    assert.ok(await button('求解').isDisabled());

    const calls = await page.evaluate(() => window.activityCalls.length);
    await upload(Buffer.from([0xff, 0xfe, 0x7b]));
    await alert.filter({ hasText: 'UTF-8' }).waitFor();
    assert.equal(await page.evaluate(() => window.activityCalls.length), calls);
    for (const data of [
      washing.replace('"version"', '"version": 1, "version"'),
      washing.replace(/"rate":\s*1/, '"rate":1e-400'),
    ]) {
      await upload(data);
      await alert.filter({ hasText: 'invalid-json' }).waitFor();
      assert.equal((await lastCall()).json, data);
      assert.equal(await button('求解').count(), 0);
    }
    await upload(JSON.stringify({
      version: 1, model: { id: 'batch', cost_unit: 'u', fidelity: 'unsupported',
        assumptions: ['需要批次库存'] }, rows: [], activities: [],
    }));
    await alert.filter({ hasText: '需要批次库存' }).waitFor();
    await upload(washing.replace(/"at-most":\s*9/, '"at-most":5'));
    await ready();
    await button('求解').click();
    await alert.filter({ hasText: 'infeasible' }).waitFor();
    assert.equal(await result.count(), 0);
    assert.ok(await button('求解').isEnabled());

    const rows = Array.from({ length: 47 }, (_, i) => ({ id: 'row-' + i, unit: 't/s', bound: { equal: 1 } }));
    await upload(JSON.stringify({
      version: 1, model: { id: 'large', cost_unit: 'u', fidelity: 'exact', assumptions: [] }, rows,
      activities: rows.map((row, i) => ({ id: 'make-' + i, unit: 't/s', cost: 1, terms: [{ row: row.id, rate: 1 }] })),
    }));
    await dialog.getByRole('heading', { name: 'large' }).waitFor();
    assert.equal(await table.count(), 20);
    await button('下一页').click();
    const pageNumber = dialog.getByLabel('定位页码');
    assert.equal(await pageNumber.inputValue(), '2');
    await button('上一页').click();
    assert.equal(await pageNumber.inputValue(), '1');
    await pageNumber.fill('3');
    await pageNumber.press('Tab');
    assert.equal(await table.count(), 7);
    await dialog.getByLabel('筛选模型数据').fill('make-13');
    assert.equal(await table.count(), 1);
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 47);
    await dialog.getByLabel('筛选模型数据').fill('make-46');
    closeTo(await cell('make-46', '活动量'), 1);
    await button('约束校验').click();
    await dialog.getByLabel('筛选模型数据').fill('ROW-46');
    closeTo(await cell('row-46', '实际值'), 1);
    await hold();
    await button('重新求解').click();
    await pending();
    const closed = (await lastCall()).runId;
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'detached' });
    await canceled(closed);
    await open();
    await release();
    assert.equal(await result.count(), 0);
    // A late example preview cannot replace a newly selected loader.
    await hold();
    await sample.click();
    await pending();
    const oldExample = (await lastCall()).runId;
    await loader.selectOption('foundry');
    await canceled(oldExample);
    await button('载入' + nativeExample.label).click();
    await checkbox.waitFor();
    await release();
    assert.equal((await lastCall()).json, nativeExample.document);
    assert.equal((await lastCall()).loader, 'foundry');
    assert.ok(await button('求解').isDisabled());
    await checkbox.check();
    await button('调整参数…').click();
    await field('capacity/mill').fill('750');
    await field('machine').selectOption('mixer@1');
    await apply.click();
    await checkbox.waitFor();
    assert.equal(await checkbox.isChecked(), false);
    assert.ok(await button('求解').isDisabled());
    assert.equal((await download('下载副本','metatorio-model.json')).selected_machine, 'mixer@1');
    await checkbox.check();
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 750);
    await dialog.getByText('混料设备与端口清单', {exact:true}).click();
    closeTo((await download('下载结果 JSON','metatorio-plan.json')).cost, 750);
    await button('撤销参数').click();
    await result.waitFor({state:'detached'});
    assert.equal(await checkbox.isChecked(), false);
    assert.equal((await lastCall()).json, nativeExample.document);

    await upload(orientedBrass, 'brass-oriented.json');
    await decide('舍弃并替换');
    // The new rotation belongs exclusively to the adapter. It changes a native
    // artifact without changing the mathematical certificate or the GUI schema.
    await checkbox.waitFor();
    await button('调整参数…').click();
    const orientation = field('orientation/mixer@1');
    assert.equal(await orientation.inputValue(), 'north');
    assert.equal(await field('orientation/mixer@2').inputValue(), 'east');
    assert.equal(await field('orientation/mixer@3').count(), 0);
    await orientation.selectOption({ label: '镜像后朝东' });
    await apply.click();
    await orientation.waitFor({state: 'detached'});
    await checkbox.waitFor();
    assert.equal(await checkbox.isChecked(), false);
    await checkbox.check();
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 625);
    await dialog.getByText('混料设备与端口清单', {exact:true}).click();
    const rotated = await download('下载结果 JSON','metatorio-plan.json');
    const { width, height, ports } = rotated.equipment[0].layout;
    assert.deepEqual([width, height], [3, 5]);
    assert.deepEqual(ports.map(p => p.exterior), [[3,4],[3,0],[-1,4],[-1,2],[-1,0]]);
    await button('撤销参数').click();
    await result.waitFor({state:'detached'});
    assert.equal((await lastCall()).json, orientedBrass);

    // The external Lua loader uses the same discovery, field and export UI.
    // For dry x and wet y, x+2y=12 and cost=12+2(x+y). Red permits y<=3,
    // blue leaves water as the limit (y<=5), recovery permits all wet.
    await loader.selectOption(mill.id);
    await decide('舍弃并切换');
    await button('载入' + mill.example.label).click();
    await dialog.getByRole('heading', {name: mill.id, exact: true}).waitFor();
    assert.equal((await lastCall()).json, mill.example.document);
    assert.equal(await checkbox.count(), 0);
    assert.match(await cell('wet', '净系数'), /\+4\s+grid\/red\s+FE\/t/);
    const changeMill = async (id, previous, value) => {
      await button('调整参数…').click();
      assert.equal(await field(id).inputValue(), previous);
      await field(id).selectOption(value);
      await apply.click();
      await field(id).waitFor({state: 'detached'});
      const edit = await lastCall();
      assert.equal(edit.loader, mill.id);
      assert.deepEqual(edit.changes, [{id, value}]);
      assert.equal(await result.count(), 0);
      assert.equal(await exportedPlan.count(), 0);
    };
    const solveMill = async (grid, cost, wet, water, treatment = 'once') => {
      await button('求解').click();
      await result.waitFor();
      const solve = await lastCall();
      assert.equal(solve.loader, mill.id);
      assert.equal(solve.request.full.allow_approximate, treatment === 'recover');
      closeTo(await amount(), cost);
      closeTo(await cell('wet', '活动量'), wet);
      await dialog.getByText('twin-mill · 导出结果', {exact: true}).click();
      const plan = await download('下载结果 JSON', 'metatorio-plan.json');
      assert.deepEqual(plan, JSON.parse(await exportedPlan.inputValue()));
      assert.equal(plan.treatment, treatment);
      assert.deepEqual(plan.notes, {region:'north', batches:[], owner:null});
      closeTo(plan.points, cost);
      closeTo(plan.water_mB_s, water);
      const machine = plan.machines.find(m => m.variant === 'wet');
      assert.equal(machine.grid, grid);
      closeTo(machine.equivalent, wet);
    };
    await solveMill('red', 30, 3, 30);
    await changeMill('/mills/wet/grid', 'red', 'blue');
    assert.match(await cell('wet', '净系数'), /\+4\s+grid\/blue\s+FE\/t/);
    const rewired = JSON.parse(mill.example.document);
    rewired.mills.wet.grid = 'blue';
    assert.deepEqual(await download('下载副本', 'metatorio-model.json'), rewired);
    await solveMill('blue', 26, 5, 50);
    await changeMill('/treatment', 'once', 'recover');
    assert.match(await cell('wet', '净系数'), /\+5\s+water\s+mB\/s/);
    assert.ok(!await checkbox.isChecked() && await button('求解').isDisabled());
    await checkbox.check();
    await solveMill('blue', 24, 6, 30, 'recover');
    const frozen = await download('下载活动目录', 'metatorio-catalog.json');
    assert.deepEqual(Object.keys(frozen).sort(), ['activities', 'model', 'rows', 'version']);
    assert.equal(frozen.activities.length, 3);
    const replay = {json:JSON.stringify(frozen), request:{full:{}}, loader:'catalog'};
    assert.match(evaluate(replay).error, /approximation-not-authorized/);
    replay.request.full.allow_approximate = true;
    closeTo(evaluate(replay).report.cost, 24);

    // A cancelled approximate solve finishes after undo. Neither its report
    // nor the old consent may follow this exact order, or a later redo.
    await hold();
    await button('重新求解').click();
    await pending();
    const oldMill = (await lastCall()).runId;
    await button('取消').click();
    await canceled(oldMill);
    await button('撤销参数').click();
    await checkbox.waitFor({state: 'detached'});
    await release();
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
    assert.deepEqual(JSON.parse((await lastCall()).json), rewired);
    assert.equal(await result.count(), 0);
    assert.equal(await exportedPlan.count(), 0);
    await button('重做参数').click();
    await checkbox.waitFor();
    assert.ok(!await checkbox.isChecked() && await button('求解').isDisabled());
    await button('撤销参数').click();
    await checkbox.waitFor({state: 'detached'});
    await button('撤销参数').click();
    await button('求解').click();
    await result.waitFor();
    assert.equal((await lastCall()).json, mill.example.document);
    closeTo(await amount(), 30);

    // A draft, an applied edit, and a redo entry all belong to this source.
    // Failed reads and a declined replacement must retain all three.
    await button('重做参数').click();
    await button('调整参数…').click();
    const order = field('/target/per_second'), treatment = field('/treatment');
    await order.fill('17.50');
    const draftIntact = async () => {
      assert.equal(await order.inputValue(), '17.50');
      assert.equal(await field('/mills/wet/grid').inputValue(), 'blue');
      assert.equal(await loader.inputValue(), mill.id);
    };
    await page.keyboard.press('Escape');
    await warning.waitFor();
    await page.keyboard.press('Escape');
    await warning.waitFor({state:'detached'});
    await draftIntact();
    await page.mouse.click(2, 2); // Native dialog backdrop
    await decide('取消');
    await draftIntact();
    await loader.selectOption('catalog');
    await decide('取消');
    await draftIntact();
    await upload(mill.example.document, 'another.json');
    await decide('取消');
    await draftIntact();
    await upload(Buffer.from([0xff, 0x7b]), 'bad-encoding.json');
    await alert.filter({hasText:'UTF-8'}).waitFor();
    await draftIntact();
    await hold();
    await upload(mill.example.document, 'slow.json');
    await pending();
    const slow = (await lastCall()).runId;
    await button('取消').click();
    await canceled(slow);
    await release();
    await draftIntact();
    await upload('{', 'bad.json');
    await button('尝试修复参数…').click();
    await button('返回原副本').click();
    await draftIntact();

    // The installed Lua adapter cannot compile startup batches. It can
    // still read the parameters, without guessing or coercing the mode.
    const batch = '\uFEFF \r\n' + mill.example.document.replace(/"treatment":\s*"once"/, '"treatment":"batch"');
    const tryBatch = async () => {
      await upload(batch, 'batch.json');
      await alert.filter({hasText:'分批启动'}).waitFor();
      assert.equal((await lastCall()).request, 'preview');
      assert.equal((await lastCall()).json, batch);
      assert.equal(await button('求解').count(), 0);
      assert.equal(await button('下载活动目录').count(), 0);
      assert.equal(await result.count(), 0);
      await button('尝试修复参数…').click();
      await dialog.getByRole('region', {name:'候选文件参数'}).waitFor();
      assert.deepEqual((await lastCall()).changes, []);
      assert.equal((await lastCall()).json, batch);
      assert.equal(await treatment.inputValue(), 'batch');
      assert.equal(Number(await order.inputValue()), 12);
    };
    await tryBatch();
    await order.fill('13');
    await apply.click(); // Still unsupported, no partial publication.
    await dialog.locator('.content > .error').filter({hasText:'unsupported-model'}).waitFor();
    assert.equal(await order.inputValue(), '13');
    await treatment.selectOption('once');
    await apply.click();
    await decide('取消');
    assert.equal(await order.inputValue(), '13');
    await button('取消修复').click();
    await decide('舍弃草稿');
    await draftIntact();
    await button('放弃修改').click();
    await decide('舍弃草稿');
    assert.ok(await button('撤销参数').isEnabled());
    assert.ok(await button('重做参数').isEnabled());
    assert.deepEqual(await download('下载副本', 'metatorio-model.json'), rewired);

    // The first valid repair is the new history root. Never present an
    // undo into the rejected model. Keep the original bytes separately.
    await tryBatch();
    await treatment.selectOption('once');
    await apply.click();
    await decide('舍弃并替换');
    assert.ok(await button('撤销参数').isDisabled());
    assert.ok(await button('重做参数').isDisabled());
    assert.equal(await downloadText('下载修复前原文','metatorio-original.json'), batch);
    assert.deepEqual(await download('下载副本','metatorio-model.json'), JSON.parse(mill.example.document));
    await button('从原文重新修复…').click();
    assert.equal(await treatment.inputValue(), 'batch');
    await button('取消修复').click();
    await solveMill('red', 30, 3, 30);
    await button('关闭外部生产模型').click();
    await decide('取消');
    closeTo(await amount(), 30);
    await changeMill('/mills/wet/grid', 'red', 'blue');
    await button('撤销参数').click();
    await button('求解').click();
    await result.waitFor();
    assert.equal(JSON.parse((await lastCall()).json).treatment, 'once');
    assert.ok(await button('撤销参数').isDisabled());
    closeTo(await amount(),30);
    await button('关闭外部生产模型').click();
    await decide('舍弃并关闭');

    // A retired choice, even the empty string, is not the first option.
    await open();
    await loader.selectOption(mill.id);
    const retired = '\uFEFF \r\n' + mill.example.document.replace(/"treatment":\s*"once"/, '"treatment":""');
    await upload(retired, 'old-mill.json');
    await alert.filter({hasText:'不可用'}).waitFor();
    await button('尝试修复参数…').click();
    await dialog.getByRole('region', {name:'候选文件参数'}).waitFor();
    const unavailable = treatment.locator('option:checked');
    assert.equal(await treatment.inputValue(), '');
    assert.equal(await unavailable.textContent(), '已不可用，请重选 · 旧值 ""');
    // Playwright's isDisabled() retargets a nested option to the label's
    // control. The select must stay enabled, the retired option must not.
    const retiredDisabled = () => unavailable.evaluate(o => o.disabled && o.matches(':disabled'));
    assert.ok(await retiredDisabled());
    assert.ok(await treatment.isEnabled());
    assert.ok(await apply.isDisabled());
    await order.fill('13');
    await apply.click();
    await dialog.locator('.content > .error').filter({hasText:'不可用'}).waitFor();
    assert.deepEqual((await lastCall()).changes, [{id:'/target/per_second', value:'13'}]);
    assert.equal((await lastCall()).json, retired);
    assert.equal(await treatment.inputValue(), '');
    assert.ok(await retiredDisabled());
    await treatment.selectOption('once');
    await apply.click();
    await button('下载修复前原文').waitFor();
    assert.equal(await downloadText('下载修复前原文','metatorio-original.json'), retired);
    const repaired = await download('下载副本','metatorio-model.json');
    assert.equal(repaired.treatment, 'once');
    assert.equal(repaired.target.per_second, 13);
    assert.ok(await button('撤销参数').isDisabled());
    await button('关闭外部生产模型').click();
    await decide('舍弃并关闭');

    // Compile one input whose supplier names can only be discovered at
    // read time. Similar-looking pointer escape sequences stay distinct.
    await open();
    const lab = loaders.find(l => l.id === 'etching-lab');
    await loader.selectOption(lab.id);
    const quotes = JSON.parse(lab.example.document);
    quotes['Fe/Cl'].offers = {'a~1b~0c':3,'a/b~c':0.5};
    await upload(JSON.stringify(quotes), 'quotes.json');
    await dialog.getByRole('heading', {name:lab.id, exact:true}).waitFor();
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 51);
    await button('调整参数…').click();
    const offer = field('/Fe~1Cl/offers/a~1b~0c');
    assert.equal(await offer.inputValue(), '0.5');
    assert.equal(await field('/Fe~1Cl/offers/a~01b~00c').inputValue(), '3');
    await offer.fill('1');
    await apply.click();
    await offer.waitFor({state:'detached'});
    assert.deepEqual((await lastCall()).changes, [{id:'/Fe~1Cl/offers/a~1b~0c',value:'1'}]);
    const repriced = await download('下载副本', 'metatorio-model.json');
    assert.deepEqual(repriced['Fe/Cl'].offers, {'a~1b~0c':3,'a/b~c':1});
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 53);
    await button('撤销参数').click();
    await button('求解').click();
    await result.waitFor();
    closeTo(await amount(), 51);
    await button('关闭外部生产模型').click();
    await decide('舍弃并关闭');

    // Browser JSON.stringify loses the sign of zero and would invalidate
    // a pinned catalog. Freeze through Rust and replay the downloaded bytes.
    await open();
    await loader.selectOption('catalog');
    const signed = '{"version":1,"model":{"id":"signed-zero","fidelity":"exact","cost_unit":"pt","assumptions":[]},'
      + '"rows":[{"id":"r","unit":"t","bound":{"equal":-0.0}}],'
      + '"activities":[{"id":"a","unit":"t","cost":-0.0,"terms":[{"row":"r","rate":1}]}]}';
    await upload(signed, 'signed.json');
    await dialog.getByRole('heading', {name:'signed-zero'}).waitFor();
    const exactText = await downloadText('下载活动目录', 'metatorio-catalog.json');
    const copy = await lastCall();
    assert.equal(copy.output, 'catalog');
    assert.equal(copy.document, signed);
    assert.ok(Object.is(JSON.parse(exactText).rows[0].bound.equal, -0));
    assert.ok(Object.is(JSON.parse(exactText).activities[0].cost, -0));
    const checkRevision = json => evaluate({loader:'catalog',request:'preview',json,expectedRevision:copy.expectedRevision});
    assert.equal(checkRevision(exactText).report.revision, copy.expectedRevision);
    assert.match(checkRevision(JSON.stringify(JSON.parse(exactText))).error, /stale-preview/);
    await button('关闭外部生产模型').click();

    // A third-party descriptor may omit the capability entirely.
    await page.evaluate(() => window.noExamples = true);
    await open();
    assert.equal(await dialog.getByRole('button', {name:/^载入/}).count(), 0);
    await upload(washing);
    await ready();
    await button('关闭外部生产模型').click();

    // Keyboard shortcuts in the standalone modal cannot save or edit the
    // background project. The same menu entry also works with a project.
    await page.goto(url + '?active');
    await page.locator('.mech-card').first().waitFor();
    await open();
    const before = await page.evaluate(() => {
      window.__layoutCalls.length = 0;
      return window.__layoutDocument;
    });
    await upload(washing);
    await ready();
    await button('求解').click();
    await result.waitFor();
    for (const key of ['Control+z', 'Control+y', 'Control+s', 'Control+k']) await page.keyboard.press(key);
    await button('关闭外部生产模型').click();
    assert.deepEqual(await page.evaluate(() => window.__layoutDocument), before);
    assert.deepEqual(await page.evaluate(() => window.__layoutCalls.filter(c => c.command === 'dispatch')), []);
    assert.deepEqual(errors, []);
    console.log('Standalone production models passed with ' + loaders.map(l => l.id).join(', ') + ' / ' + backends.join(', '));
  } catch (e) {
    await screenshot('failure');
    console.error((await page.locator('body').innerText()).slice(-750));
    throw e;
  }
}).catch(error => { console.error(error); process.exitCode = 1; });
