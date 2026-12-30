// A game can supply just its editing and manual solver, or provide optional
// algorithms that only accept explicit selection. Neither case picks a default.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const { mockGameWindow } = require('./game-window.cjs');

// No project seed or workspace event bridge. An independent host opens a native
// document without any of the workspace endpoints, including first-run setup.
async function verifyIndependentGame(browser, url, standalone) {
  const page = await browser.newPage();
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await page.addInitScript(standalone => {
    const calls = window.gameCalls = [];
    const empty = {type: 'object', additionalProperties: false};
    let retry = false;
    let title = '星空';
    let opened = 0;
    let session = 'card';
    const receipt = () => ({session, modified:title !== '星空', can_undo:title !== '星空',
      can_redo:session === 'restored', data_name:null, warnings:title === '北极星' ? ['名称与已有卡片相同'] : []});
    window.__TAURI_INTERNALS__ = {
      async invoke(cmd, args) {
        calls.push(cmd);
        if (cmd === 'workspace_mounted' && !standalone) {
          if (!retry) { retry = true; return undefined; }
          return false;
        }
        if (cmd === 'take_initial_game') return {
          game:'cards', source:{name:'原始 卡片.json',document:'{"id":9007199254740993}\r\n'},
        };
        if (cmd === 'game_capabilities' && standalone && !retry) {
          retry = true;
          throw new Error('Discovery failed');
        }
        if (cmd === 'game_capabilities') return [{
          id:'other', label:'另一个文档', description:'',
          document:{writable:false, has_example:false, data:null, selection_schema:empty, solve_schema:empty}, capabilities:[],
        }, {
          id:'cards', label:'卡片', description:'独立文档',
          document:{writable:true, has_example:false, data:null, selection_schema:empty, solve_schema:empty},
          capabilities:[{id:'rename', label:'卡片名称', description:'更名', write:'editor',
            input_schema:empty, unavailable:null, default_provider:'basic',contributors:['basic'],
            providers:[{id:'other',label:'别名',description:''},{id:'basic', label:'名称', description:''}]}],
        }];
        if (cmd === 'open_game_document' && args.game === 'cards' &&
            args.document === (opened++ ? '{}' : '{"id":9007199254740993}\r\n'))
          return receipt();
        if (cmd === 'query_game_document' && args.session === session && args.capability === 'rename' && args.provider === null)
          return {raw:JSON.stringify({result:{type:'object',properties:{name:{type:'string',title:'名称',default:title}}}}),view:null};
        if (cmd === 'edit_game_document' && args.session === session) {
          if (args.edit.kind === 'apply') {
            if (args.edit.provider !== null) throw Error('The editor draft lost its default binding');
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
  }, standalone);
  await mockGameWindow(page);
  await page.goto(url);
  // Cold Vite transforms can outlast the interaction timeout under load.
  // Start measuring the UI once it has actually asked its host to mount.
  await page.waitForFunction(() => window.gameCalls?.length, undefined, {timeout:60000});
  // A malformed mount reply cannot choose a mode. A standalone host doesn't
  // have that command at all and can retry discovery directly.
  await page.getByRole('alert').filter({hasText:standalone ? 'Discovery failed' : '工作区状态'}).waitFor();
  const first = standalone ? 'game_capabilities' : 'workspace_mounted';
  assert.deepEqual(await page.evaluate(() => window.gameCalls), [first]);
  await page.getByRole('button', {name:'重试连接'}).click();
  const dialog = page.getByRole('region', {name:'游戏文档'});
  await dialog.waitFor();
  assert.equal(await dialog.getByLabel('游戏加载器').inputValue(), 'cards');
  await dialog.getByText('原始 卡片.json', {exact:true}).waitFor();
  await dialog.getByRole('button', {name:'打开文档'}).click();
  await dialog.getByLabel('运行功能').selectOption('rename');
  const name = dialog.getByLabel('名称', {exact:true});
  assert.equal(await name.inputValue(), '星空');
  const provider = dialog.getByLabel('功能实现');
  assert.deepEqual(await provider.evaluate(el => Array.from(el.options,o => o.value)), ['', 'basic']);
  assert.equal(await provider.inputValue(), '');
  await name.fill('星河');
  // A hidden editor still owns an unapplied draft and must be consulted
  // on native close. Opening another loader does not re-open the first.
  const tabs = page.getByRole('navigation', {name:'已打开的文档'});
  await tabs.getByRole('button', {name:/打开文档/}).click();
  assert.equal(await dialog.getByLabel('游戏加载器').inputValue(), 'other');
  await dialog.getByLabel('或粘贴游戏文档').fill('second document');
  await page.evaluate(() => window.gameWindow.request());
  const exit = page.getByRole('dialog', {name:'确认退出'});
  await exit.getByText('原始 卡片.json', {exact:true}).waitFor();
  await exit.getByText('另一个文档', {exact:true}).waitFor();
  await exit.getByRole('button', {name:'继续编辑'}).click();
  assert.equal(await dialog.getByLabel('或粘贴游戏文档').inputValue(), 'second document');
  await dialog.getByRole('button', {name:'关闭文档'}).click();
  await dialog.getByRole('button', {name:'放弃修改', exact:true}).click();
  assert.equal(await name.inputValue(), '星河');
  await dialog.getByRole('button', {name:'关闭文档'}).click();
  // A system request cannot turn an existing modal discard into an exit.
  await page.evaluate(() => window.gameWindow.request());
  await page.getByRole('button', {name:'放弃修改', exact:true}).click();
  await dialog.waitFor({state:'detached'});
  await page.getByRole('button', {name:'打开游戏文档'}).click();
  await dialog.waitFor();
  assert.equal(await dialog.getByLabel('或粘贴游戏文档').inputValue(), '');
  assert.equal(await dialog.getByLabel('游戏加载器').inputValue(), 'other');
  await dialog.getByLabel('游戏加载器').selectOption('cards');
  assert.equal(await page.locator('.project-trigger').count(), 0);
  assert.equal(await page.evaluate(() => localStorage.getItem('metatorio.firstRunGuide')), null);
  assert.deepEqual(await page.evaluate(() => window.gameCalls), [
    first, ...(standalone ? [] : ['workspace_mounted']), 'game_capabilities', 'take_initial_game',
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
  await page.getByRole('alert').filter({hasText:'Close rejected'}).waitFor();
  assert.equal(await name.inputValue(), '新星');
  await page.evaluate(() => window.gameWindow.request());
  await exit.getByRole('button', {name:'放弃并退出'}).click();
  await page.waitForFunction(() => window.gameWindow.closed);
  assert.equal(await page.evaluate(() => window.gameWindow.destroyed), false);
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
    const document = {data:null,writable:true,has_example:false,selection_schema:empty,solve_schema:empty};
    const editor = {id:'edit',label:'改名',description:'修改记录',write:'editor',input_schema:empty,
      unavailable:'服务未启用',default_provider:null,contributors:[],providers:[{id:'local',label:'本地',description:''}]};
    const calls = window.gameCalls = [];
    const warnings = id => ['已修复重复编号 · ' + id];
    window.__TAURI_INTERNALS__ = {
      async invoke(cmd, args) {
        if (cmd === 'workspace_mounted') return false;
        if (cmd === 'take_initial_game') return null;
        if (cmd === 'game_capabilities') return [
          {id:'plain',label:'简表',description:'未装编辑器',document,capabilities:[]},
          {id:'disabled',label:'专表',description:'编辑器已禁用',document,capabilities:[editor]},
        ];
        calls.push([cmd, args.session ?? args.game]);
        if (cmd === 'open_game_document')
          return {session:args.game,modified:false,can_undo:false,can_redo:false,data_name:null,
            warnings:warnings(args.game)};
        if (cmd === 'query_game_document' && args.capability === null && args.provider === null)
          return {raw:JSON.stringify({result:{game:args.session,cost:12}}),view:null};
        if (cmd === 'save_game_document')
          return {document:'repaired ' + args.session + '\r\n', selection:'{}',warnings:warnings(args.session)};
        if (cmd === 'close_game_document') return null;
        throw new Error('Unexpected command ' + cmd);
      },
    };
  });
  await mockGameWindow(page);
  await page.goto(url);
  const dialog = page.getByRole('region', {name:'游戏文档'});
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
    assert.equal(await button('概览').count(),0);
    if (id === 'disabled') {
      await dialog.getByLabel('运行功能').selectOption('edit');
      await dialog.getByText('服务未启用', {exact:true}).waitFor();
      assert.equal(await dialog.getByLabel('功能实现').count(), 0);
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
  // Browsing and downloading a clean document must not prompt on exit.
  await page.evaluate(() => window.gameWindow.request());
  await page.waitForFunction(() => window.gameWindow.closed);
  assert.deepEqual(errors, []);
  await page.close();
}

// A summary is optional presentation only. Exercise an independent game with
// a lossless raw result, literal markup, a wide table and a late IPC reply.
async function verifyGameReport(browser, url) {
  const page = await browser.newPage({viewport:{width:432,height:738}});
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  const raw = '{"id":18446744073709551615,"text":"'.padEnd(79999,'温') + '🌡'.repeat(28000) + '"}';
  const literal = '<img src="x" onerror="throw 1">';
  await page.addInitScript(({raw, literal}) => {
    const schema = {type:'object',additionalProperties:false};
    const calls = window.reportCalls = {parsed:0, copied:false, cancelled:[]};
    const parse = JSON.parse;
    JSON.parse = (text,...args) => {
      if (text === raw) calls.parsed++;
      return parse(text,...args);
    };
    Object.defineProperty(navigator, 'clipboard', {
      value:{writeText:async text => { calls.copied = text === raw; }},
    });
    let serial = 0;
    const columns = Array.from({length:12}, (_,i) => '列' + i);
    window.__TAURI_INTERNALS__ = {
      async invoke(cmd,args) {
        if (cmd === 'workspace_mounted') return false;
        if (cmd === 'take_initial_game') return null;
        if (cmd === 'game_capabilities') return [{
          id:'metrics', label:'读数', description:'原文与预览', capabilities:[],
          document:{has_example:true,writable:false,selection_schema:schema,solve_schema:schema},
        }];
        if (cmd === 'open_game_document')
          return {session:'readings', warnings:[], data_name:null, modified:false, can_undo:false, can_redo:false};
        if (cmd === 'query_game_document') {
          const index = ++serial;
          if (index === 2) await new Promise(resolve => { window.releaseOldView = resolve; });
          const view = {facts:[], notes:[], tables:[]};
          if (index < 4) view.facts = [{label:'结果',value:'第 ' + index + ' 次'}];
          if (index === 1) {
            view.notes = [literal];
            view.tables = [{title:'读数',columns,total:90,
              rows:Array.from({length:20},() => ({cells:columns.map(() => literal)}))}];
          }
          return {raw,view};
        }
        if (cmd === 'cancel_analysis') { calls.cancelled.push(args.runId); return null; }
        if (cmd === 'close_game_document') return null;
        throw new Error('Unexpected command ' + cmd);
      },
    };
  }, {raw,literal});
  await mockGameWindow(page);
  await page.goto(url);
  const dialog = page.getByRole('region', {name:'游戏文档'});
  const button = name => dialog.getByRole('button',{name,exact:true});
  const report = dialog.getByRole('region',{name:'结果概览'});
  const textarea = dialog.getByLabel('原始运行结果');
  const run = button('运行基础求解');
  await button('打开示例').click();
  await run.click();
  await report.getByText('第 1 次').waitFor();
  assert.equal(await report.locator('img').count(),0);
  assert.equal(await report.locator('li').innerText(),literal);
  assert.equal(await report.getByRole('cell').first().innerText(),literal);
  assert.equal(await report.getByText('显示 20 / 90 行').count(),1);
  assert.equal(await textarea.count(),0);
  assert.ok(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth + 1));
  await page.setViewportSize({width:1160,height:790});
  const scroll = () => report.evaluate(node => {
    node.scrollTop = node.scrollHeight;
    return node.scrollTop;
  });
  assert.ok(await scroll() > 0);
  assert.equal(await dialog.locator('.output').evaluate(node => node.scrollTop),0);
  await button('复制全文').click();
  await dialog.getByText('已复制完整 JSON').waitFor();
  const [file] = await Promise.all([page.waitForEvent('download'),button('下载完整 JSON').click()]);
  assert.equal(file.suggestedFilename(),'metrics-solve.json');
  assert.equal(await fs.readFile(await file.path(),'utf8'),raw);
  await button('原始 JSON').click();
  const prefix = await textarea.inputValue();
  assert.equal(prefix,raw.slice(0,79999));
  await button('概览').click();
  await report.waitFor();
  assert.equal(await report.evaluate(node => node.scrollTop),0);
  await button('原始 JSON').click();
  await run.click();
  await page.waitForFunction(() => !!window.releaseOldView);
  assert.equal(await textarea.count(),0);
  await button('取消任务').click();
  await run.click();
  await report.getByText('第 3 次').waitFor();
  await page.evaluate(async () => { window.releaseOldView(); await new Promise(requestAnimationFrame); });
  assert.equal(await report.getByText('第 2 次').count(),0);
  assert.equal(await report.getByText('第 3 次').count(),1);
  assert.equal(await dialog.getByText('已复制完整 JSON').count(),0);
  await run.click();
  await textarea.waitFor();
  assert.equal(await button('概览').count(),0);
  await button('更换文档或范围').click();
  assert.equal(await button('下载完整 JSON').count(),0);
  const calls = await page.evaluate(() => window.reportCalls);
  assert.ok(calls.copied);
  assert.equal(calls.parsed,0);
  assert.equal(calls.cancelled.length,1);
  assert.deepEqual(errors,[]);
  await page.close();
}

async function verifyDocumentSources(browser, url) {
  const page = await browser.newPage({viewport:{width:1024,height:720}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const example = '  示例文档\r\n9007199254740993\n';
  const userText = 'source text\r\n';
  await page.addInitScript(example => {
    const schema = {type:'object',additionalProperties:false};
    const reader = {writable:true,has_example:false,data:'二进制表',selection_schema:schema,solve_schema:schema};
    const opened = window.opened = [];
    window.__TAURI_INTERNALS__ = {
      async invoke(cmd,args) {
        if (cmd === 'workspace_mounted') return false;
        if (cmd === 'take_initial_game') return null;
        if (cmd === 'game_capabilities') return [
          {id:'notes', label:'文档', description:'独立加载器', capabilities:[],
            document:{...reader,data_directory:'本机数据目录',has_example:true}},
          {id:'legacy', label:'文件', description:'只支持文件', capabilities:[],document:reader},
        ];
        if (cmd === 'open_game_document') {
          opened.push(args);
          if (opened.length === 1) return null;
          return {session:String(opened.length),modified:false,can_undo:false,can_redo:false,
            warnings:[],data_name:args.directory ? '本机数据' : 'table.bin'};
        }
        if (cmd === 'save_game_document') return {document:opened.at(-1).document ?? example,selection:'{}',warnings:[]};
        if (cmd === 'close_game_document') return null;
        throw new Error('Unexpected command ' + cmd);
      },
    };
  },example);
  await mockGameWindow(page);
  await page.goto(url);
  const dialog = page.getByRole('region', {name:'游戏文档'});
  const button = name => dialog.getByRole('button',{name,exact:true});
  const folder = dialog.getByRole('radio',{name:'目录 · 本机数据目录'});
  await dialog.getByLabel('选择原生文档').setInputFiles({
    name:'personal.txt',mimeType:'text/plain',buffer:Buffer.from(userText),
  });
  await dialog.getByText('personal.txt',{exact:true}).waitFor();
  await folder.check();
  await button('打开示例').click();
  await page.waitForFunction(() => window.opened.length === 1);
  assert.ok(await folder.isChecked(), 'a cancelled picker preserves the draft');
  await button('打开示例').click();
  await dialog.getByText('示例文档 + 本机数据',{exact:true}).waitFor();
  const [copy] = await Promise.all([page.waitForEvent('download'),button('下载文档副本').click()]);
  assert.equal(copy.suggestedFilename(), 'notes-copy.txt');
  assert.equal(await fs.readFile(await copy.path(),'utf8'),example);
  await button('更换文档或范围').click();
  await dialog.getByText('personal.txt',{exact:true}).waitFor();
  await button('选择目录并打开…').click();
  await dialog.getByText('personal.txt + 本机数据',{exact:true}).waitFor();
  await button('更换文档或范围').click();
  await dialog.getByLabel('游戏加载器').selectOption('legacy');
  assert.equal(await folder.count(),0);
  assert.equal(await button('打开示例').count(),0);
  await button('选择配套数据并打开…').click();
  await dialog.getByText('personal.txt + table.bin',{exact:true}).waitFor();
  await button('更换文档或范围').click();
  await dialog.getByLabel('游戏加载器').selectOption('notes');
  await dialog.getByLabel('选择原生文档').setInputFiles({
    name:'empty.txt',mimeType:'text/plain',buffer:Buffer.alloc(0),
  });
  await dialog.getByText('empty.txt',{exact:true}).waitFor();
  await dialog.getByRole('radio',{name:/^文件 · /}).check();
  await button('选择配套数据并打开…').click();
  await dialog.getByText('empty.txt + table.bin',{exact:true}).waitFor();
  const calls = await page.evaluate(() => window.opened.map(({runId,...args}) => args));
  assert.deepEqual(calls, [
    {game:'notes',document:null,selection:'{}',directory:true},
    {game:'notes',document:null,selection:'{}',directory:true},
    {game:'notes',document:userText,selection:'{}',directory:true},
    {game:'legacy',document:userText,selection:'{}',directory:false},
    {game:'notes',document:'',selection:'{}',directory:false},
  ]);
  assert.deepEqual(errors, []);
  await page.close();
}

// Test the actual workspace paths. An explicit-only plugin remains reachable,
// and the configured default never overrides a choice made in this window.
async function verifyReferenceProviders(browser, url, useDefault) {
  const page = await browser.newPage({viewport:{width:1280,height:850}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 3);
  await page.addInitScript(useDefault => {
    const raw = window.__TAURI_INTERNALS__.invoke;
    const reads = window.referenceReads = {browse: [], recommend: []};
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === 'game_capabilities') {
        const games = await raw(cmd, args);
        for (const service of games.find(g => g.id === 'factorio').capabilities) {
          if (!['browse','recommend'].includes(service.id)) continue;
          service.providers = ['local','alternate'].map(id => ({id, label:id, description:id}));
          service.default_provider = useDefault ? 'local' : null;
        }
        return games;
      }
      if (cmd === 'prototype_detail' && args.kind === 'item' && args.name === 'iron-plate') {
        reads.browse.push(args.provider);
        const detail = await raw(cmd, args);
        detail.calculation.item_weight = {source:args.provider === 'local' ? 'explicit' : 'cursor'};
        return detail;
      }
      if (cmd === 'suggest') {
        const index = reads.recommend.push(args.provider);
        if (index === 1) await new Promise(resolve => { window.finishOld = resolve; });
        return window.__suggestions([{name:'iron-plate', role:'producer', note:args.provider + ' #' + index,
          preset:{kind:'recipe',fields:[{select:{role:'recipe',value:{id:'iron-plate',quality:'normal'}}}]}}]);
      }
      return raw(cmd,args);
    };
  }, useDefault);
  await page.goto(url);
  const target = page.locator('.targets-panel .target-row .hover-icon').first();
  const menu = page.getByRole('button',{name:'应用菜单'});
  const browserSource = page.getByLabel('原型详情来源',{exact:true});
  const card = page.getByRole('tooltip');
  const choose = async (name, text) => {
    await menu.click();
    await browserSource.selectOption(name);
    await page.keyboard.press('Escape');
    await target.hover();
    await card.getByText(text,{exact:true}).waitFor();
  };
  await target.hover();
  await card.waitFor();
  if (useDefault) await card.getByText('原型指定',{exact:true}).waitFor();
  else {
    assert.deepEqual(await page.evaluate(() => window.referenceReads.browse), []);
    await choose('local', '原型指定');
  }
  await choose('alternate', '光标生成物品（零重量）');
  await choose('local', '原型指定');
  assert.deepEqual(await page.evaluate(() => window.referenceReads.browse), ['local','alternate']);

  const modal = page.getByRole('dialog',{name:'供需建议'});
  const source = modal.getByLabel('推荐来源',{exact:true});
  await target.click({button:'right'});
  await source.waitFor();
  if (!useDefault) {
    assert.equal(await source.inputValue(), '');
    assert.deepEqual(await page.evaluate(() => window.referenceReads.recommend), []);
    await source.selectOption('local');
  }
  await page.waitForFunction(() => !!window.finishOld);
  await source.selectOption('alternate');
  await modal.getByText('alternate #2').waitFor();
  await source.selectOption('local');
  await modal.getByText('local #3').waitFor();
  await page.evaluate(async () => {
    window.finishOld();
    await new Promise(requestAnimationFrame);
  });
  assert.equal(await modal.getByText('local #1').count(), 0);
  assert.equal(await modal.getByText('local #3').count(), 1);
  assert.deepEqual(await page.evaluate(() => window.referenceReads.recommend), ['local','alternate','local']);
  assert.deepEqual(errors, []);
  await page.close();
}

// A document-only service remains selectable alongside the project workspace.
async function verifyDocumentServiceInWorkspace(browser, url) {
  const page = await browser.newPage({viewport:{width:1600,height:950}});
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on('pageerror', err => errors.push(String(err)));
  await seed(page, 4);
  await page.addInitScript(() => {
    const raw = window.__TAURI_INTERNALS__.invoke;
    const empty = {type:'object',additionalProperties:false};
    window.__TAURI_INTERNALS__.invoke = async (cmd,args) => {
      if (cmd === 'game_capabilities') return [{
        id:'factorio',label:'Factorio',description:'test',
        document:{writable:false,has_example:false,data:null,selection_schema:empty,solve_schema:empty},
        capabilities:[{
          id:'pigments',label:'色料',description:'test',input_schema:empty,
          default_provider:null,unavailable:null,contributors:['red','blue'],
          providers:['red','green','blue'].map(id=>({id,label:id,description:id})),
        },{
          id:'summary',label:'文档摘要',description:'test',input_schema:empty,
          default_provider:null,unavailable:null,providers:[{id:'third',label:'Third',description:''}],
        }],
      }];
      if (cmd === 'open_game_document') return {session:'test',warnings:[],data_name:null,
        modified:false,can_undo:false,can_redo:false};
      if (cmd === 'query_game_document' && args.session === 'test' && args.capability === 'pigments'
        && args.provider === 'blue') return {raw:'{"result":"blue"}',view:null};
      if (cmd === 'query_game_document' && args.session === 'test' && args.capability === 'summary'
        && args.provider === 'third') return {raw:'{"result":"standalone"}',view:null};
      if (cmd === 'close_game_document') return null;
      return raw(cmd,args);
    };
  });
  await mockGameWindow(page);
  await page.goto(url);
  await page.locator('.solve-panel .cost-value').waitFor();
  await page.locator('.project-trigger').click();
  await page.getByRole('button',{name:'游戏文档…'}).click();
  const tools = page.getByRole('region', {name:'游戏文档'});
  await tools.getByLabel('或粘贴游戏文档').fill('{}');
  await tools.getByRole('button',{name:'打开文档'}).click();
  const operation = tools.getByLabel('运行功能');
  const provider = tools.getByLabel('功能实现');
  await operation.selectOption('pigments');
  assert.deepEqual(await provider.evaluate(el => Array.from(el.options,o => o.value)), ['', 'red', 'blue']);
  const run = tools.getByRole('button',{name:'运行色料'});
  assert.ok(await run.isDisabled());
  await provider.selectOption('blue');
  await run.click();
  assert.equal(JSON.parse(await tools.getByLabel('原始运行结果').inputValue()).result,'blue');
  // A single-choice capability with no default still permits explicit selection.
  await operation.selectOption('summary');
  assert.equal(await provider.inputValue(), '');
  assert.equal(await tools.getByLabel('原始运行结果').count(),0);
  await provider.selectOption('third');
  await tools.getByRole('button',{name:'运行文档摘要'}).click();
  const answer = await tools.getByLabel('原始运行结果').inputValue();
  assert.equal(JSON.parse(answer).result,'standalone');
  const tabs = page.getByRole('navigation', {name:'已打开的文档'});
  await tabs.getByRole('button', {name:'项目工作区'}).click();
  await page.locator('.solve-panel .cost-value').waitFor();
  await tabs.getByRole('button', {name:'Factorio'}).click();
  assert.equal(await tools.getByLabel('原始运行结果').inputValue(), answer);
  assert.deepEqual(errors,[]);
  await page.close();
}

async function verifyDocumentTools(browser, url, {standalone = false} = {}) {
  await verifyIndependentGame(browser, url, standalone);
  await verifyGameReport(browser, url);
  await verifyDocumentSources(browser, url);
  await verifyDocumentWriters(browser, url);
}

async function verifyGameCapabilities(browser, url) {
  await verifyDocumentServiceInWorkspace(browser, url);
  await verifyDocumentTools(browser, url);
  await verifyReferenceProviders(browser, url, false);
  await verifyReferenceProviders(browser, url, true);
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
    await page.waitForFunction(() => window.__layoutCalls.some(c => c.command === 'workspace_mounted'), undefined, {timeout:60000});
    await page.locator('.solve-panel .cost-value').waitFor();
    const button = name => page.getByRole('button', {name});
    assert.equal(await button(/^自动规划$/).count(), 0);
    assert.equal(await page.getByRole('tab',{name:/^功能分区/}).count(), mode === 'explicit-only' ? 1 : 0);
    assert.ok(await button(/添加机制/).first().isEnabled());
    await button('应用菜单').click();
    assert.equal(await page.getByLabel('原型详情来源',{exact:true}).count(), mode === 'explicit-only' ? 1 : 0);
    await page.keyboard.press('Escape');
    await page.locator('.targets-panel .target-row .hover-icon').first().click({button:'right'});
    const suggestions = page.getByRole('dialog',{name:'供需建议'});
    if (mode === 'explicit-only') {
      // Even a single provider must wait for an explicit user choice.
      assert.equal(await suggestions.getByLabel('推荐来源',{exact:true}).inputValue(), '');
      await suggestions.getByRole('button',{name:'关闭'}).click();
    }
    assert.equal(await suggestions.count(), 0);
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
module.exports={verifyGameCapabilities, verifyDocumentTools};
if (require.main===module) {
  withBrowser({port:Number(process.env.UI_TEST_PORT||5347)}, verifyGameCapabilities)
    .then(()=>console.log('Manual editing, analysis scopes and optional game capabilities passed.'))
    .catch(error=>{console.error(error);process.exitCode=1;});
}
