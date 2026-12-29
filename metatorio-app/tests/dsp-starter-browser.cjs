// Opt-in local smoke test. Requires a DSP-enabled CLI and an installation.
// The native picker is replaced with an explicit local test directory.
// The browser never receives a path, resource archive or derived catalog.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { mockGameWindow } = require('./game-window.cjs');
const { runGameCli: run } = require('./game-tools-browser.cjs');

async function verifyStarter(browser, url) {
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
  let request;
  await page.exposeFunction('starterBridge', (cmd, args) => {
    if (cmd === 'workspace_mounted') return {workspace:false,blueprint:false};
    if (cmd === 'game_capabilities') return games;
    if (cmd === 'open_game_document') {
      assert.deepEqual(Object.keys(args).sort(), ['directory','document','game','runId','selection']);
      assert.equal(args.directory,true);
      assert.equal(args.game,'dsp');
      assert.equal(args.document, reader.example);
      request = [args.game, '-', '--selection', args.selection, '--data', root];
      const { warnings } = JSON.parse(run(['game-copy',...request],args.document));
      return {session:'starter',warnings:warnings ?? [],data_name:'本机数据',
        modified:false,can_undo:false,can_redo:false};
    }
    if (cmd === 'query_game_document') {
      assert.equal(args.session,'starter');
      queries.push(JSON.parse(args.input));
      return JSON.parse(run(['game',...request,'--view','--input',args.input,
        ...(args.capability ? ['--capability',args.capability] : []),
        ...(args.provider ? ['--provider',args.provider] : [])], reader.example));
    }
    if (cmd === 'close_game_document') return null;
    throw new Error('Unexpected command ' + cmd);
  });
  await page.addInitScript(() => {
    window.__TAURI_INTERNALS__ = {invoke:(cmd,args) => window.starterBridge(cmd,args)};
  });
  await mockGameWindow(page);
  await page.goto(url);
  const dialog = page.getByRole('dialog',{name:'游戏工具'});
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
  assert.deepEqual(errors,[]);
  await page.close();
}

withBrowser({port:Number(process.env.UI_TEST_PORT || 5499)},verifyStarter)
  .then(() => console.log('Installed DSP starter, full LP, columns and default selection passed.'))
  .catch(error => {console.error(error);process.exitCode = 1;});
