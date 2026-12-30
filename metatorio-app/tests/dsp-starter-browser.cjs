// Opt-in local smoke test. Requires a DSP-enabled CLI and an installation.
// The native picker is replaced with an explicit local test directory.
// The browser never receives a path, resource archive or derived catalog.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const { withBrowser } = require('./browser-harness.cjs');
const { mockGameWindow } = require('./game-window.cjs');
const { runGameCli: run } = require('./game-tools-browser.cjs');

async function verifyStarter(browser, url, {standalone = false} = {}) {
  const root = process.env.METATORIO_DSP_ROOT;
  assert.ok(root, 'Set METATORIO_DSP_ROOT to a local game installation');
  const games = JSON.parse(run(['games'])).games;
  const game = games.find(game => game.id === 'dsp');
  const reader = game?.document;
  assert.ok(reader?.example && reader.data_directory, 'The CLI must include the DSP plugin');
  const page = await browser.newPage({viewport:{width:1120,height:820}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const queries = [];
  let request, offered, cursor = 0, serial = 0;
  const versions = [reader.example];
  function ticket(warnings = []) {
    return {session:'starter-' + (++serial),warnings,data_name:'本机数据',
      modified:cursor > 0,can_undo:cursor > 0,can_redo:cursor+1 < versions.length};
  }
  await page.exposeFunction('starterBridge', (cmd, args) => {
    if (cmd === 'workspace_mounted' && !standalone) return {workspace:false,blueprint:false};
    if (cmd === 'game_capabilities') return games;
    if (cmd === 'take_initial_game') return null;
    if (cmd === 'open_game_document') {
      assert.deepEqual(Object.keys(args).sort(), ['directory','document','game','runId','selection']);
      assert.equal(args.directory,true);
      assert.equal(args.game,'dsp');
      assert.equal(args.document, reader.example);
      request = [args.game, '-', '--selection', args.selection, '--data', root];
      const { warnings } = JSON.parse(run(['game-copy',...request],args.document));
      return ticket(warnings);
    }
    if (cmd === 'edit_game_document') {
      assert.equal(args.session,'starter-'+serial);
      const e = args.edit;
      if (e.kind === 'undo') cursor--;
      else if (e.kind === 'redo') cursor++;
      else {
        if (e.capability === 'adopt') {
          const {capability, provider, input} = offered;
          assert.deepEqual(e,{kind:'apply',capability,provider,input});
        }
        const {changed,saved} = JSON.parse(run(['game-edit',...request,'--capability',e.capability,
          '--input',e.input,...(e.provider ? ['--provider',e.provider]:[])],versions[cursor]));
        assert.equal(changed,true);
        versions.splice(++cursor,versions.length,saved.document);
      }
      return ticket();
    }
    if (cmd === 'save_game_document') {
      assert.equal(args.session,'starter-'+serial);
      return JSON.parse(run(['game-copy', ...request],versions[cursor]));
    }
    if (cmd === 'query_game_document') {
      assert.equal(args.session,'starter-'+serial);
      queries.push(JSON.parse(args.input));
      const reply = JSON.parse(run(['game',...request,'--view','--input',args.input,
        ...(args.capability ? ['--capability',args.capability] : []),
        ...(args.provider ? ['--provider',args.provider] : [])], versions[cursor]));
      if (!args.capability && queries.at(-1).automatic) {
        assert.equal(reply.view.edits.length,1);
        [offered] = reply.view.edits;
        assert.equal(offered.capability,'adopt');
        assert.equal(offered.provider,'append');
      }
      return reply;
    }
    if (cmd === 'close_game_document') return null;
    throw new Error('Unexpected command ' + cmd);
  });
  await page.addInitScript(() => {
    window.__TAURI_INTERNALS__ = {invoke:(cmd,args) => window.starterBridge(cmd,args)};
  });
  await mockGameWindow(page);
  await page.goto(url);
  const dialog = page.getByRole('region', {name:'游戏文档'});
  await dialog.getByLabel('游戏加载器').selectOption('dsp',{timeout:60000});
  await dialog.getByRole('radio',{name:'目录 · ' + reader.data_directory}).check();
  await dialog.getByRole('button',{name:'打开示例',exact:true}).click();
  const method = dialog.locator('[data-field="method"] select');
  const reply = dialog.getByLabel('原始运行结果');
  const report = dialog.getByRole('region',{name:'结果概览'});
  const raw = dialog.getByRole('button',{name:'原始 JSON',exact:true});
  async function solve() {
    await dialog.getByRole('button',{name:'运行基础求解',exact:true}).click();
    await report.getByText('等效设备',{exact:true}).waitFor();
    const lines = report.getByRole('table',{name:'生产线',exact:true});
    assert.equal(await lines.locator('tbody tr').count(),2);
    assert.equal(await lines.getByRole('cell',{name:'电弧熔炉'}).count(),1);
    await raw.click();
    await reply.waitFor();
    return JSON.parse(await reply.inputValue()).result;
  }
  const baseline = await solve();
  assert.equal(baseline.active_machines,4);
  assert.equal(baseline.balances.find(row => row.item === 1101).product,3);
  const backends = dialog.locator('[data-field="solver"] option');
  assert.deepEqual(await backends.allTextContents(), [
    '默认 · ' + reader.solve_schema.properties.solver.default,
    ...reader.solve_schema.properties.solver.enum,
  ]);
  await method.selectOption('full');
  assert.equal((await solve()).column_generation,false);
  await method.selectOption('columns');
  assert.equal((await solve()).column_generation,true);
  await method.selectOption({label:'未指定'});
  assert.deepEqual(await solve(),baseline);
  assert.deepEqual(queries,[{}, {method:'full'}, {method:'columns'}, {}]);
  const transport = game.capabilities.find(c => c.id === 'transport');
  if (transport && !transport.unavailable) {
    await dialog.getByLabel('运行功能').selectOption(transport.id);
    await dialog.locator('[data-field="transport"] input').fill('{"belt":2003}');
    await dialog.getByRole('button',{name:'运行' + transport.label,exact:true}).click();
    await report.getByText('30 /s',{exact:true}).waitFor();
    assert.equal(await report.getByRole('table',{name:'设备输送截面'}).locator('tbody tr').count(),3);
    await raw.click();
    await reply.waitFor();
    const {result} = JSON.parse(await reply.inputValue());
    assert.equal(result.capacity,30);
    assert.equal(result.cuts.length,3);
    assert.ok(result.cuts.every(cut => cut.per_second === 3 && cut.minimum_lanes === 1));
    assert.deepEqual(result.plan,baseline);
  }
  const operation = dialog.getByLabel('运行功能');
  const button = name => dialog.getByRole('button',{name,exact:true});
  await operation.selectOption('');
  await dialog.locator('[data-field="automatic"] input').check();
  await button('运行基础求解').click();
  await button('采纳方案 · 追加 2 条产线').click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.equal(JSON.parse(versions[cursor]).lines.length,4);
  assert.equal(queries.filter(q=>q.automatic).length,1);
  await page.evaluate(() => window.gameWindow.request());
  await button('继续编辑').click();
  await button('撤销').click();
  await dialog.getByText('已撤销',{exact:true}).waitFor();
  assert.equal(cursor,0);
  await button('重做').click();
  await dialog.getByText('已重做',{exact:true}).waitFor();
  assert.equal(cursor,1);
  await operation.selectOption('trade');
  const choose = dialog.locator('[data-field="item"] select');
  await choose.selectOption('1101');
  assert.match(await choose.locator('option:checked').innerText(), /铁块.*3\/s/);
  await dialog.locator('[data-field="per_second"] input').fill('2');
  await button('应用修改').click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  const changed = JSON.parse(versions[cursor]);
  assert.equal(changed.targets[0].per_second,2);
  assert.equal(changed.lines.length,4);
  await button('下载文档副本').click();
  const [copy] = await Promise.all([
    page.waitForEvent('download'), button('了解变更并下载副本').click(),
  ]);
  assert.equal(copy.suggestedFilename(),'dsp-copy.txt');
  const saved = await fs.readFile(await copy.path(),'utf8');
  assert.deepEqual(JSON.parse(saved),changed);
  // Reopen the actual downloaded bytes. Success in the editor alone does not
  // prove that the retained plan and target still agree in a fresh host.
  const {raw:reopened} = JSON.parse(run(['game',...request,'--view','--input','{}'],saved));
  const iron = JSON.parse(reopened).result.balances.find(row => row.item === 1101);
  assert.equal(iron.product,2);
  assert.equal(iron.target,2);
  await operation.selectOption('catalog');
  await dialog.locator('[data-field="query"] input').fill('重氢');
  await button('运行原型查询').click();
  await report.getByRole('cell',{name:/微型粒子对撞机 · 1142/}).first().waitFor();
  await report.getByRole('cell',{name:/重氢分馏 · 1134/}).first().waitFor();
  assert.deepEqual(errors,[]);
  await page.close();
}

module.exports = {verifyStarter};
if (require.main === module) {
  withBrowser({port:Number(process.env.UI_TEST_PORT || 5499)},verifyStarter)
    .then(() => console.log('Installed DSP starter, solve, adoption, history and saved copy passed.'))
    .catch(error => {console.error(error);process.exitCode = 1;});
}
