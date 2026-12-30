// The standalone UI has no prior knowledge of the game. Only native window
// events and the tray picker are simulated. Rust owns the document and history.
const assert = require('node:assert/strict');
const {execFileSync} = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const {withBrowser} = require('./browser-harness.cjs');
const {mockGameWindow} = require('./game-window.cjs');
const {lineSession} = require('./line-session.cjs');

const binary = require('./rust-hosts.cjs').kiln();
const env = {...process.env};
delete env.METATORIO_PROVIDERS;
const timeout = 15000;
const tray = Buffer.from([0xff, 4]);

async function connectMcp(page) {
  const {write, read} = lineSession(page, binary, ['game-stdio'], {env, timeout});
  let id = 0;
  async function request(method, params) {
    write(JSON.stringify({jsonrpc:'2.0', id:++id, method, params}));
    let response;
    do { response = await read(); } while (response.id === undefined);
    assert.equal(response.id, id);
    assert.equal(response.error, undefined);
    return response.result;
  }
  await request('initialize', {
    protocolVersion:'2025-06-18', capabilities:{}, clientInfo:{name:'kiln', version:'1'},
  });
  write(JSON.stringify({jsonrpc:'2.0', method:'notifications/initialized', params:{}}));
  return async (document, action) => {
    const reply = await request('tools/call', {name:action ? 'edit_game_copy' : 'evaluate_game', arguments:{
      run_id:'order', request:{game:'kiln', ...action}, document, data:{base64:tray.toString('base64')},
    }});
    assert.notEqual(reply.isError, true, JSON.stringify(reply.content));
    return reply.structuredContent;
  };
}

async function verify(page, url, file) {
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  let downloads = 0;
  page.on('download', () => { downloads++; });
  const evaluate = await connectMcp(page);
  const {invoke} = lineSession(page, binary, ['session', file], {env, timeout});
  await page.exposeFunction('kilnInvoke', invoke);
  await page.addInitScript(() => {
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args = {}) {
        if (command === 'take_initial_game') return null;
        const reply = await window.kilnInvoke(JSON.stringify([command, args]));
        if ('Err' in reply) throw reply.Err;
        return reply.Ok;
      },
    };
  });
  await mockGameWindow(page);
  await page.goto(url);
  const panel = page.getByRole('region', {name:'游戏文档'});
  const button = name => panel.getByRole('button', {name, exact:true});
  const warning = panel.getByRole('alert').filter({hasText:'normalized order'});
  async function solve() {
    await button('运行基础求解').click();
    return JSON.parse(await panel.getByLabel('原始运行结果').inputValue());
  }
  async function compare(document, loads, warnings) {
    const cli = JSON.parse(execFileSync(binary, ['game', 'kiln', '-', '--data', file],
      {input:document, encoding:'utf8', windowsHide:true, env, timeout}));
    assert.equal(cli.result.loads, loads);
    assert.deepEqual(cli.warnings ?? [], warnings);
    assert.deepEqual(await evaluate(document), cli);
    assert.deepEqual(await solve(), cli);
  }
  async function download(name) {
    const [copy] = await Promise.all([
      page.waitForEvent('download'),
      button(name).click(),
    ]);
    return fs.readFile(await copy.path(), 'utf8');
  }

  const original = '0009';
  assert.equal(await panel.getByLabel('游戏加载器').inputValue(), 'kiln');
  await panel.getByLabel('或粘贴游戏文档').fill(original);
  await button('选择配套数据并打开…').click();
  await warning.waitFor();
  await compare(original, 3, ['normalized order']);

  const operation = panel.getByLabel('运行功能');
  const adopt = button('Fill last tray');
  // The first write must wait for native close protection. Cancelling here
  // must leave the original nine pieces, warning and empty history intact.
  await operation.selectOption('fill');
  await button('运行Full trays').click();
  await page.evaluate(() => {
    const guard = window.gameWindow;
    guard.pauseListen = new Promise(resolve => { guard.resumeListen = resolve; });
  });
  await adopt.click();
  await page.waitForFunction(() => window.gameWindow.events.includes('listen'));
  await button('取消任务').click();
  await page.evaluate(() => window.gameWindow.resumeListen());
  await operation.selectOption('');
  assert.ok(await button('撤销').isDisabled());
  assert.ok(await warning.isVisible());

  await operation.selectOption('resize');
  const pieces = panel.getByLabel('Resize JSON');
  await pieces.fill('9');
  await button('应用修改').click();
  await panel.getByText('参数没有变化', {exact:true}).waitFor();
  await warning.waitFor();
  await button('下载文档副本').click();
  await button('了解变更并下载副本').waitFor();
  assert.equal(downloads, 0);
  assert.equal(await download('了解变更并下载副本'), '9');
  assert.ok(await button('撤销').isDisabled());

  // Rounding the input through Number would lose one piece and one whole tray.
  const large = '9007199254740993';
  await pieces.fill(large);
  await button('应用修改').click();
  await panel.getByText('已应用修改', {exact:true}).waitFor();
  await warning.waitFor({state:'detached'});
  await operation.selectOption('');

  // Leave the large edit undownloaded. Opening another order must preserve
  // the first tab's live history, even though both use the same loader.
  const tabs = page.getByRole('navigation', {name:'已打开的文档'});
  const other = path.join(path.dirname(file), 'second.txt');
  await fs.writeFile(other, '8');
  await tabs.getByRole('button', {name:/打开文档/}).click();
  await panel.getByLabel('选择原生文档').setInputFiles(other);
  await button('选择配套数据并打开…').click();
  await operation.waitFor();
  assert.ok(await button('撤销').isDisabled());

  await tabs.getByRole('button').first().click();
  await button('撤销').click();
  await panel.getByRole('alert').first().waitFor();
  assert.ok(await button('重做').isEnabled(), (await panel.getByRole('alert').allTextContents()).join('\n'));
  assert.equal((await solve()).result.loads, 3);
  await button('重做').click();
  await warning.waitFor({state:'detached'});
  const saved = await download('下载文档副本');
  assert.equal(saved, large);
  await compare(saved, 2_251_799_813_685_249, []);

  // Completing the last tray changes only the piece count. The host keeps
  // the exact proposal while another tab runs a different command.
  await operation.selectOption('fill');
  await button('运行Full trays').click();
  await adopt.waitFor();
  // Run this tab's first query only after the other tab has changed twice.
  await tabs.getByRole('button', {name:path.basename(other)}).click();
  assert.equal((await solve()).result.loads, 2);
  await tabs.getByRole('button').first().click();
  await adopt.click();
  await panel.getByText('已应用修改', {exact:true}).waitFor();
  const filled = await download('下载文档副本');
  assert.equal(filled, '9007199254740996');
  const completed = await evaluate(saved, {capability:'fill', input:'{}'});
  assert.equal(completed.saved.document, filled);
  assert.deepEqual(completed, JSON.parse(execFileSync(binary, ['game-edit', 'kiln', '-', '--data', file,
    '--capability', 'fill', '--input', '{}'], {input:saved, encoding:'utf8', windowsHide:true, env, timeout})));
  await button('撤销').click();
  await panel.getByText('已撤销', {exact:true}).waitFor();
  assert.equal(await download('下载文档副本'), large);
  assert.equal(downloads, 4);
  assert.deepEqual(errors, []);
}

withBrowser({
  port:Number(process.env.UI_TEST_PORT || 5498), preview:true, config:'vite.games.config.js',
}, async (browser, url) => {
  const page = await browser.newPage();
  page.setDefaultTimeout(timeout);
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'metatorio-kiln-'));
  try {
    const file = path.join(dir, 'tray.bin');
    await fs.writeFile(file, tray);
    await verify(page, url, file);
    console.log('Kiln document, history and downloaded copy passed across Rust UI, CLI and MCP stdio.');
  } finally {
    await page.close();
    await fs.rm(dir, {recursive:true, force:true});
  }
}).catch(error => { console.error(error); process.exitCode = 1; });
