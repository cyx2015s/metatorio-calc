// A game can supply just its editing and manual solver, or provide optional
// algorithms that only accept explicit selection. Neither case picks a default.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const { mockGameWindow } = require('./game-window.cjs');

// No project seed or workspace event bridge. An independent host opens a native
// document without any of the workspace endpoints, including first-run setup.
async function verifyIndependentGame(browser, url) {
  const page = await browser.newPage();
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await page.addInitScript(() => {
    const calls = window.gameCalls = [];
    const empty = {type: 'object', additionalProperties: false};
    let retry = false;
    let title = '星空';
    let session = 'card';
    const receipt = () => ({session, modified:title !== '星空', can_undo:title !== '星空',
      can_redo:session === 'restored', data_name:null, warnings:title === '北极星' ? ['名称与已有卡片相同'] : []});
    window.__TAURI_INTERNALS__ = {
      async invoke(cmd, args) {
        calls.push(cmd);
        if (cmd === 'workspace_mounted') {
          if (!retry) { retry = true; return undefined; }
          return false;
        }
        if (cmd === 'game_capabilities') return [{
          id:'cards', label:'卡片', description:'独立文档',
          document:{writable:true, data:null, selection_schema:empty, solve_schema:empty},
          capabilities:[{id:'rename', label:'卡片名称', description:'更名', editor:true,
            input_schema:empty, unavailable:null, default_provider:'basic',
            providers:[{id:'basic', label:'名称', description:''}]}],
        }];
        if (cmd === 'open_game_document' && args.game === 'cards' && args.document === '{}')
          return receipt();
        if (cmd === 'query_game_document' && args.session === session && args.capability === 'rename')
          return JSON.stringify({result:{type:'object',properties:{name:{type:'string',title:'名称',default:title}}}});
        if (cmd === 'edit_game_document' && args.session === session) {
          if (args.edit.kind === 'apply') {
            title = JSON.parse(args.edit.input).name;
            session = 'applied';
          } else if (args.edit.kind === 'undo') {
            title = '星空';
            session = 'restored';
          } else throw new Error('Unknown edit');
          return receipt();
        }
        if (cmd === 'close_game_document' && args.session === session) return null;
        throw new Error('Unexpected command ' + cmd);
      },
    };
  });
  await mockGameWindow(page);
  await page.goto(url);
  // An absent or malformed reply must not be mistaken for either mode.
  await page.getByRole('alert').filter({hasText:'工作区状态'}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.gameCalls), ['workspace_mounted']);
  await page.getByRole('button', {name:'重试连接'}).click();
  const dialog = page.getByRole('dialog', {name:'游戏工具'});
  await dialog.waitFor();
  assert.equal(await dialog.getByLabel('游戏加载器').inputValue(), 'cards');
  await dialog.getByLabel('或粘贴游戏文档').fill('{}');
  await dialog.getByRole('button', {name:'打开文档'}).click();
  await dialog.getByLabel('运行功能').selectOption('rename');
  const name = dialog.getByLabel('名称', {exact:true});
  assert.equal(await name.inputValue(), '星空');
  await name.fill('星河');
  await page.evaluate(() => window.gameWindow.request());
  const exit = page.getByRole('dialog', {name:'确认退出'});
  await exit.getByRole('button', {name:'继续编辑'}).click();
  assert.equal(await name.inputValue(), '星河');
  await dialog.getByRole('button', {name:'关闭游戏工具'}).click();
  // A system request cannot turn an existing modal discard into an exit.
  await page.evaluate(() => window.gameWindow.request());
  await page.getByRole('button', {name:'放弃修改', exact:true}).click();
  await dialog.waitFor({state:'detached'});
  await page.waitForFunction(() => window.gameWindow.events.includes('unlisten'));
  await page.getByRole('button', {name:'打开游戏工具'}).click();
  await dialog.waitFor();
  assert.equal(await dialog.getByLabel('或粘贴游戏文档').inputValue(), '');
  assert.equal(await page.locator('.project-trigger').count(), 0);
  assert.equal(await page.evaluate(() => localStorage.getItem('metatorio.firstRunGuide')), null);
  assert.deepEqual(await page.evaluate(() => window.gameCalls), [
    'workspace_mounted', 'workspace_mounted', 'game_capabilities',
    'open_game_document', 'query_game_document', 'close_game_document',
  ]);
  await dialog.getByLabel('或粘贴游戏文档').fill('{}');
  await dialog.getByRole('button', {name:'打开文档'}).click();
  await dialog.getByLabel('运行功能').selectOption('rename');
  await name.fill('北极星');
  await dialog.getByRole('button', {name:'应用修改'}).click();
  const warning = dialog.getByRole('alert').filter({hasText:'名称与已有卡片相同'});
  await warning.waitFor();
  await dialog.getByRole('button', {name:'撤销',exact:true}).click();
  await warning.waitFor({state:'detached'});
  assert.equal(await name.inputValue(), '星空');
  await name.fill('新星');
  await page.evaluate(() => {
    window.gameWindow.failClose = true;
    return window.gameWindow.request();
  });
  await exit.getByRole('button', {name:'放弃并退出'}).click();
  await dialog.getByRole('alert').filter({hasText:'Close rejected'}).waitFor();
  assert.equal(await name.inputValue(), '新星');
  await page.evaluate(() => window.gameWindow.request());
  await exit.getByRole('button', {name:'放弃并退出'}).click();
  await dialog.waitFor({state:'detached'});
  assert.deepEqual(await page.evaluate(() => window.gameWindow.events), [
    'listen', 'unlisten', 'listen', 'unlisten', 'close', 'listen', 'unlisten', 'close',
  ]);
  assert.deepEqual(errors, []);
  await page.close();
}

// Writers belong to a format. Neither an optional editor nor a selected
// query provider is needed to read warnings, solve, or export a repaired copy.
async function verifyDocumentWriters(browser, url) {
  const page = await browser.newPage();
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await page.addInitScript(() => {
    const empty = {type:'object',additionalProperties:false};
    const document = {data:null,writable:true,selection_schema:empty,solve_schema:empty};
    const editor = {id:'edit',label:'改名',description:'修改记录',editor:true,input_schema:empty,
      unavailable:'服务未启用',default_provider:null,providers:[{id:'local',label:'本地',description:''}]};
    const calls = window.gameCalls = [];
    const warnings = id => ['已修复重复编号 · ' + id];
    window.__TAURI_INTERNALS__ = {
      async invoke(cmd, args) {
        if (cmd === 'workspace_mounted') return false;
        if (cmd === 'game_capabilities') return [
          {id:'plain',label:'简表',description:'未装编辑器',document,capabilities:[]},
          {id:'disabled',label:'专表',description:'编辑器已禁用',document,capabilities:[editor]},
        ];
        calls.push([cmd, args.session ?? args.game]);
        if (cmd === 'open_game_document')
          return {session:args.game,modified:false,can_undo:false,can_redo:false,data_name:null,
            warnings:warnings(args.game)};
        if (cmd === 'query_game_document' && args.capability === null && args.provider === null)
          return JSON.stringify({result:{game:args.session,cost:12}});
        if (cmd === 'save_game_document')
          return {document:'repaired ' + args.session + '\r\n', selection:'{}',warnings:warnings(args.session)};
        if (cmd === 'close_game_document') return null;
        throw new Error('Unexpected command ' + cmd);
      },
    };
  });
  await mockGameWindow(page);
  await page.goto(url);
  const dialog = page.getByRole('dialog', {name:'游戏工具'});
  const button = name => dialog.getByRole('button', {name, exact:true});
  const expected = [];
  for (const id of ['plain','disabled']) {
    await dialog.getByLabel('游戏加载器').selectOption(id);
    await dialog.getByLabel('或粘贴游戏文档').fill('unrepaired ' + id);
    await button('打开文档').click();
    const warning = dialog.getByRole('alert');
    await warning.filter({hasText:id}).waitFor();
    assert.equal(await warning.innerText(), '已修复重复编号 · ' + id);
    assert.equal(await button('应用修改').count(), 0);
    await button('运行基础求解').click();
    const result = JSON.parse(await dialog.getByLabel('原始运行结果').inputValue()).result;
    assert.deepEqual(result, {game:id,cost:12});
    if (id === 'disabled') {
      await dialog.getByLabel('运行功能').selectOption('edit');
      await dialog.getByText('服务未启用', {exact:true}).waitFor();
      assert.equal(await button('读取编辑表单').count(), 0);
      assert.equal(await button('应用修改').count(), 0);
    }
    await button('下载文档副本').click();
    const confirm = button('了解变更并下载副本');
    await confirm.waitFor();
    assert.equal(await warning.innerText(), '已修复重复编号 · ' + id);
    const [copy] = await Promise.all([page.waitForEvent('download'),confirm.click()]);
    assert.equal(await fs.readFile(await copy.path(),'utf8'), 'repaired ' + id + '\r\n');
    await button('更换文档或范围').click();
    await warning.waitFor({state:'detached'});
    for (const cmd of ['open_game_document','query_game_document','save_game_document','close_game_document']) {
      expected.push([cmd,id]);
    }
  }
  assert.deepEqual(await page.evaluate(() => window.gameCalls), expected);
  assert.deepEqual(await page.evaluate(() => window.gameWindow.events), []);
  assert.deepEqual(errors, []);
  await page.close();
}

async function verifyGameCapabilities(browser, url) {
  await verifyIndependentGame(browser, url);
  await verifyDocumentWriters(browser, url);
  for (const mode of ['absent', 'disabled', 'explicit-only']) {
    const page = await browser.newPage({ viewport: { width: 1600, height: 950 } });
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on('pageerror', err => errors.push(String(err)));
    await seed(page, 4);
    await page.addInitScript(mode => {
      const raw = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = async (command, args) => {
        if (command !== 'game_capabilities') return raw(command, args);
        const games = await raw(command, args);
        const factorio = games.find(g => g.id === 'factorio');
        if (mode === 'absent') factorio.capabilities = [];
        for (const cap of factorio.capabilities) {
          cap.default_provider = null;
          cap.unavailable = mode === 'disabled' ? '服务未启用' : null;
        }
        return games;
      };
    }, mode);
    await page.goto(url);
    await page.locator('.solve-panel .cost-value').waitFor();
    const button = name => page.getByRole('button', {name});
    assert.equal(await button(/^自动规划$/).count(), 0);
    assert.equal(await button(/^生成蓝图/).count(), mode === 'explicit-only' ? 1 : 0);
    assert.equal(await page.getByRole('tab',{name:/^功能分区/}).count(), mode === 'explicit-only' ? 1 : 0);
    assert.ok(await button(/添加机制/).first().isEnabled());
    // Display inspection can be absent. Editing facts must still be readable.
    const row = page.locator('[data-mechanic-id="1"]');
    await row.locator('.machine-button').hover();
    await row.locator('.config-preview').click();
    const panel = page.getByRole('dialog', {name:'插件与插件塔',exact:true});
    await panel.locator('.me-slot').nth(2).waitFor();
    assert.equal(await panel.locator('.me-slot').count(), 3);
    await page.keyboard.press('Escape');
    await panel.waitFor({state:'hidden'});
    await button(/帕累托前沿/).first().click();
    const scope = page.getByLabel('机制范围', {exact:true});
    await scope.waitFor();
    assert.deepEqual(await scope.locator('option').evaluateAll(nodes=>nodes.map(x=>x.value)), ['current']);
    const calls=await page.evaluate(()=>window.__layoutCalls.map(({command})=>command));
    assert.equal(calls.filter(x=>x==='game_capabilities').length,1);
    assert(calls.includes('editor_facts'));
    assert(!calls.some(c=>['suggest','prototype_detail','analyze_factory_clusters'].includes(c)));
    assert.deepEqual(errors, []);
    await page.close();
  }
}
module.exports={verifyGameCapabilities};
if (require.main===module) {
  withBrowser({port:Number(process.env.UI_TEST_PORT||5347)}, verifyGameCapabilities)
    .then(()=>console.log('Manual editing, analysis scopes and optional game capabilities passed.'))
    .catch(error=>{console.error(error);process.exitCode=1;});
}
