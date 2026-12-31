// Windows-only release smoke. Run after pnpm build. Tests the packaged UI,
// Rust command handlers and persistence; only the OS download is intercepted.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { execFileSync, spawn } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const { once } = require('node:events');
const { setTimeout: pause } = require('node:timers/promises');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

assert.equal(process.platform, 'win32', 'this check requires WebView2');
const app = path.resolve(__dirname, '..');
const fixtures = path.resolve(app, '../example/extensions');
const target = path.resolve(app, '../target/webview-smoke');
const id = 'com.mirac.metatorio-test-' + randomUUID();
const project = path.join(target, id, '隔离副本 1.metatorio');
const bin = path.join(target, id, 'release/metatorio-app.exe');
const title = 'Metatorio smoke ' + id;

function build() {
  assert.ok(fs.existsSync(path.join(app, 'build/index.html')), 'build the frontend first');
  const config = { identifier: id, app: { windows: [{
    label: 'main', title, width: 1280, height: 800, visible: false, focus: false,
  }] } };
  execFileSync('cargo', ['build', '--locked', '--release', '--bins', '--features', 'tauri/custom-protocol'], {
    cwd: path.join(app, 'src-tauri'), windowsHide: true, stdio: 'inherit',
    env: {
      ...process.env, TAURI_CONFIG: JSON.stringify(config),
      CARGO_TARGET_DIR: path.dirname(project),
      CARGO_BUILD_BUILD_DIR: process.env.CARGO_BUILD_BUILD_DIR || path.join(target, 'build'),
    },
  });
  // Refuse to run the ordinary app even if the build ignored TAURI_CONFIG.
  assert.ok(fs.readFileSync(bin).includes(title), 'missing private test identity');
  fs.copyFileSync(path.join(fixtures, 'purchases/sample.metatorio'), project, fs.constants.COPYFILE_EXCL);
}

const attached = locator => locator.waitFor({ state: 'attached' });
const button = (root, name) => root.getByRole('button', { name, exact: true });
async function click(control) {
  // In a hidden window there is no compositor frame for Playwright's pointer checks.
  // A new snapshot (including its changed unit) can be visible while the
  // previous command is still busy. Do not race that command's finally block.
  await attached(control.and(control.page().locator(':not(:disabled):not([aria-disabled=true])')));
  assert.ok(await control.isEnabled(), String(control));
  await control.evaluate(node => node.click());
}

async function withDesktop(manifest, test, compiler, source = project) {
  const profile = fs.mkdtempSync(path.join(path.dirname(project), 'profile-'));
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    !/^(?:METATORIO_|WEBVIEW2_)/i.test(key)));
  env.METATORIO_LUA_ADAPTERS = manifest;
  if (compiler) env.METATORIO_LUA_PROFILES = compiler;
  env.METATORIO_LUA_INSPECTORS = path.join(fixtures, 'se-exposure.json');
  env.WEBVIEW2_USER_DATA_FOLDER = profile;
  env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-address=127.0.0.1 --remote-debugging-port=0 ' +
    '--disable-background-timer-throttling --disable-renderer-backgrounding --disable-backgrounding-occluded-windows';
  const child = spawn(bin, ['--no-mcp', source], {
    env, cwd: path.dirname(project), windowsHide: true, stdio: 'ignore',
  });
  let client, page;
  try {
    await once(child, 'spawn');
    const probe = path.join(profile, 'EBWebView', 'DevToolsActivePort');
    for (let i = 0; i < 300 && !fs.existsSync(probe); i++) {
      assert.equal(child.exitCode, null, 'exited before opening WebView2');
      await pause(100);
    }
    const [port, route] = fs.readFileSync(probe, 'utf8').trim().split(/\r?\n/);
    assert.match(port, /^\d{1,5}$/);
    assert.match(route, /^\/devtools\/browser\/[0-9a-f-]+$/i);
    client = await chromium.connectOverCDP('ws://127.0.0.1:' + port + route, { timeout: 15000 });
    console.log('Private WebView2', client.version());
    for (let i = 0; i < 150 && !page; i++) {
      page = client.contexts().flatMap(c => c.pages()).find(p => /^https?:\/\/tauri\.localhost\//.test(p.url()));
      if (!page) await pause(100);
    }
    assert.ok(page, 'app did not open');
    const errors = [];
    page.on('pageerror', e => errors.push(String(e)));
    page.setDefaultTimeout(15000);
    await attached(page.getByRole('tab', { name: /^项目.*脚本外供分析/ }));
    const skip = button(page, '跳过引导');
    if (await skip.count()) await click(skip);
    const result = await test(page);
    assert.deepEqual(errors, []);
    return result;
  } catch (error) {
    if (page) console.error((await page.locator('body').innerText({ timeout: 1500 }).catch(() => '')).slice(-800));
    throw error;
  } finally {
    if (client) await client.close().catch(() => {});
    if (child.pid && child.exitCode === null && child.signalCode === null) {
      const exited = once(child, 'exit');
      child.kill();
      await exited;
    }
  }
}

const hasUnit = (page, text) => attached(page.locator('.scale-btn[aria-pressed=true]').filter({ hasText: text }));
const copiedFields = {
  quality_limit: '品质上限', milestones: '科技里程碑', machine_preferences: '机器偏好', infinite_levels: '无限科技等级',
};
const copied = Object.keys(copiedFields).length;
const fields = (page, count) => page.locator('summary').filter({ hasText: '已覆盖 ' + count + ' /' });
async function chooseFields(page, count) {
  await click(page.getByRole('tab', { name: /^项目.*脚本外供分析/ }));
  await click(button(page, '当前工厂'));
  await click(fields(page, count));
  for (const field of Object.values(copiedFields)) {
    await click(page.getByLabel('选择' + field, { exact: true }));
  }
}

async function editScopes(page) {
  await chooseFields(page, 0);
  await click(button(page, `复制当前值 (${copied})`));
  await attached(fields(page, copied));
  const scale = page.locator('#time-scale');
  await scale.selectOption('hours', { force: true });
  await hasUnit(page, '/h');
  await click(button(page, '项目默认'));
  assert.equal(await scale.inputValue(), 'seconds');
  await scale.selectOption('minutes', { force: true });
  // The project edit does not change this factory's local unit.
  // Wait for the project receipt before choosing the next edit target.
  await attached(page.locator('button[aria-label="撤销"][title*="项目设置"]'));
  await click(button(page, '当前工厂'));
  await click(fields(page, copied + 1));
  assert.equal(await scale.inputValue(), 'hours');
  await hasUnit(page, '/h');
  await click(page.getByLabel('选择时间刻度', { exact: true }));
  await click(button(page, '恢复继承 (1)'));
  await hasUnit(page, '/m');
  await click(button(page, '撤销'));
  await hasUnit(page, '/h');
  await click(button(page, '重做'));
  await hasUnit(page, '/m');
  await attached(fields(page, copied));
  const dirty = page.locator('.project-trigger .unsaved-dot');
  await click(page.locator('.project-trigger'));
  const save = page.getByRole('button', { name: /^保存项目/ });
  await attached(save.and(page.locator(':not(:disabled)')));
  assert.ok((await save.getAttribute('title'))?.includes(project));
  await dirty.waitFor({ state: 'detached' });
  const automatic = fs.readFileSync(project);
  assert.equal(JSON.parse(automatic).projects[0].settings.time_scale, 'minutes');

  // Only touch this run's private copy. A clean project whose backing file
  // changed needs attention again, even at the same document revision.
  const outside = Buffer.concat([automatic, Buffer.from(' ')]);
  fs.writeFileSync(project, outside);
  await click(save);
  await attached(dirty);
  assert.deepEqual(fs.readFileSync(project), outside);
  fs.writeFileSync(project, automatic);
  await click(page.locator('.project-trigger'));
  await click(save);
  await dirty.waitFor({ state: 'detached' });
  const [saved] = JSON.parse(fs.readFileSync(project, 'utf8')).projects;
  assert.equal(saved.settings.time_scale, 'minutes');
  assert.deepEqual(saved.scopes[0].factory.overrides.map(o => o.field).sort(), Object.keys(copiedFields).sort());
  console.log('PASS: local settings, inherited units, undo/redo and save');
}

async function models(page) {
  await click(page.locator('.project-trigger'));
  await click(button(page, '外部生产模型…'));
  return page.getByRole('dialog', { name: '外部生产模型' });
}

async function solve(dialog, expected) {
  await click(button(dialog, '求解'));
  const result = dialog.getByRole('region', { name: '求解结果' });
  await attached(result);
  const cost = Number((await result.locator('strong').innerText()).split(' ')[1]);
  assert.equal(cost, expected);
}

async function checkPurchases(page) {
  await click(button(page, '帕累托前沿'));
  const dialog = page.getByRole('dialog', { name: '工厂优化分析' });
  // No machine is needed for the two external items. Explicitly select
  // the current factory instead of enumerating production candidates.
  const scope = dialog.getByLabel('机制范围', { exact: true });
  await scope.selectOption('current', { force: true });
  await click(button(dialog, '开始分析'));
  const checks = dialog.getByRole('region', { name: '折点 1 的扩展检查' });
  const script = checks.locator('article').filter({ hasText: 'se:supply-exposure' });
  await attached(script);
  const values = await script.locator('dd').allTextContents();
  assert.deepEqual(values.map(v => parseFloat(v)), [2, 14, 1, 100]);
  assert.match(values[0], /件\/s/);
  assert.match(await script.innerText(), /se-arcosphere · normal · 本厂/);
  console.log('PASS: current frontier and Lua SE purchase statistics', values);
  await click(button(dialog, '关闭工厂分析'));
  await dialog.waitFor({ state: 'detached' });
}

// Intercept only the download click. Native handlers still own the checked
// output and WebView2 creates the actual Blob that would go to disk.
async function capture(page, dialog, action, name) {
  await page.evaluate(expected => {
    window.captured = undefined;
    HTMLAnchorElement.prototype.click = function () {
      if (this.download !== expected) throw new Error(this.download);
      window.captured = fetch(this.href).then(r => r.arrayBuffer()).then(b => [...new Uint8Array(b)]);
    };
  }, name);
  await click(button(dialog, action));
  await page.waitForFunction(() => !!window.captured, undefined, { polling: 50 });
  return Buffer.from(await page.evaluate(() => window.captured));
}

async function checkDynamicFields(page) {
  const dialog = await models(page);
  const list = dialog.getByLabel('模型加载器');
  const picker = dialog.getByLabel('生产模型文件');
  await attached(list);
  await list.selectOption('catalog', { force: true });
  const signed = '{"version":1,"model":{"id":"signed-zero","fidelity":"exact","cost_unit":"pt","assumptions":[]},'
    + '"rows":[{"id":"r","unit":"t","bound":{"equal":-0.0}}],'
    + '"activities":[{"id":"a","unit":"t","cost":-0.0,"terms":[{"row":"r","rate":1}]}]}';
  await picker.setInputFiles({ name:'signed.json', mimeType:'application/json', buffer:Buffer.from(signed) });
  await attached(dialog.getByRole('heading', {name:'signed-zero'}));
  const catalog = await capture(page, dialog, '下载活动目录', 'metatorio-catalog.json');
  const parsed = JSON.parse(catalog.toString('utf8'));
  assert.ok(Object.is(parsed.rows[0].bound.equal, -0));
  assert.ok(Object.is(parsed.activities[0].cost, -0));
  await list.selectOption('etching-lab', { force: true });
  await picker.setInputFiles(path.join(fixtures, 'etching-lab/order-quotes.json'));
  await attached(dialog.getByRole('heading', { name: 'etching-lab' }));
  await solve(dialog, 51);
  await click(button(dialog, '调整参数…'));
  const offer = dialog.locator('[data-parameter="/Fe~1Cl/offers/a~1b~0c"]');
  assert.equal(await offer.inputValue(), '0.5');
  await offer.fill('1', { force: true });
  await click(button(dialog, '应用并预览'));
  await offer.waitFor({ state: 'detached' });
  await solve(dialog, 53);
  const copy = await capture(page, dialog, '下载副本', 'metatorio-model.json');
  assert.deepEqual(JSON.parse(copy.toString('utf8'))['Fe/Cl'].offers, {'a/b~c': 1, 'a~1b~0c': 3});
  await click(button(dialog, '撤销参数'));
  await attached(button(dialog, '重做参数'));
  await solve(dialog, 51);
  await click(button(dialog, '关闭外部生产模型'));
  await click(button(page, '舍弃并关闭'));
  await dialog.waitFor({ state: 'detached' });
  console.log('PASS: signed zero catalog, dynamic Lua offers 51 -> 53 -> 51');
}

async function order(page) {
  await checkPurchases(page);
  await editScopes(page);
  await checkDynamicFields(page);
  const dialog = await models(page);
  const list = dialog.getByLabel('模型加载器');
  await attached(list);
  const ids = await list.locator('option').evaluateAll(options => options.map(o => o.value));
  for (const id of ['catalog', 'foundry', 'twin-mill']) assert.ok(ids.includes(id));
  await list.selectOption('twin-mill', { force: true });
  await click(button(dialog, '载入每秒 12 份铁粉'));
  await solve(dialog, 30);
  await click(button(dialog, '调整参数…'));
  const grid = dialog.locator('[data-parameter="/mills/wet/grid"]');
  assert.equal(await grid.inputValue(), 'red');
  await grid.selectOption('blue', { force: true });
  await click(button(dialog, '应用并预览'));
  await grid.waitFor({ state: 'detached' });
  await solve(dialog, 26);
  await click(button(dialog, '撤销参数'));
  await attached(button(dialog, '重做参数'));
  await solve(dialog, 30);

  const data = await capture(page, dialog, '下载工程包', 'metatorio-project.mactivity');
  console.log('PASS: Lua order 30 -> 26 -> 30, packed', data.length, 'bytes');
  return data;
}

async function reopen(page, data) {
  // Selecting the same fields must now offer to restore every one of them.
  await chooseFields(page, copied);
  await attached(button(page, `恢复继承 (${copied})`));
  await hasUnit(page, '/m');
  const dialog = await models(page);
  await attached(dialog.getByText(/扩展列表不可用/));
  await dialog.getByLabel('产线工程包文件').setInputFiles({
    name: 'order.mactivity', mimeType: 'application/octet-stream', buffer: data,
  });
  const review = dialog.getByRole('region', { name: '核对产线工程包' });
  await attached(review.getByText('未安装原加载器', { exact: true }));
  assert.equal(await button(review, '载入原文').count(), 0);
  await click(button(review, '载入冻结目录'));
  await review.waitFor({ state: 'detached' });
  await solve(dialog, 30);
  console.log('PASS: reopened project, broken adapter manifest, frozen replay 30');
}

// Seed the temporary application's ordinary context cache before boot.
// mkdir without recursive mode fails if anything already exists. Only
// remove these two known fixture files and empty directories afterwards.
async function main() {
  build();
  const root = path.join(process.env.APPDATA, id);
  const contexts = path.join(root, 'contexts');
  const dir = path.join(contexts, 'smoke');
  const dump = path.join(dir, 'data-raw-dump.json');
  const meta = path.join(dir, 'context.json');
  fs.mkdirSync(root);
  fs.mkdirSync(contexts);
  fs.mkdirSync(dir);
  fs.copyFileSync(path.join(fixtures, 'purchases/dump.json'), dump, fs.constants.COPYFILE_EXCL);
  fs.writeFileSync(meta, JSON.stringify({ id: 'smoke', name: 'Smoke test', created_at: 1 }), { flag: 'wx' });
  try {
    const manifests = ['twin-mill','etching-lab'].map(name => path.join(fixtures, name, 'adapter.json'));
    const data = await withDesktop(manifests.join(path.delimiter), order);
    await withDesktop(path.join(path.dirname(project), 'missing.json'), page => reopen(page, data));
    if (process.env.METATORIO_WEBVIEW_QUOTES === '1') {
      await require('./desktop-quotes.cjs')({contexts, project, withDesktop, click, attached, button, manifest:manifests[0]});
    }
    if (process.env.METATORIO_TURD_OUTPUT) {
      await require('./desktop-turd.cjs')({contexts, project, fixtures, withDesktop, click, attached, button});
    }
  } finally {
    fs.unlinkSync(meta);
    fs.unlinkSync(dump);
    for (const empty of [dir, contexts, root]) fs.rmdirSync(empty);
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
