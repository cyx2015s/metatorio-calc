// Opt-in local smoke test. Only the native window and picker are simulated.
// A single Rust session owns the imported catalog, proposals and document history.
const assert = require('node:assert/strict');
const {execFileSync} = require('node:child_process');
const fs = require('node:fs/promises');
const path = require('node:path');
const {withBrowser} = require('./browser-harness.cjs');
const {gameSession, installGameSession} = require('./game-session.cjs');
const {dsp, dspSession} = require('./rust-hosts.cjs');

async function verifyStarter(browser, url, {standalone = false} = {}) {
  assert.ok(process.env.METATORIO_DSP_ROOT, 'Set METATORIO_DSP_ROOT to a local game installation');
  const root = path.resolve(process.env.METATORIO_DSP_ROOT);
  const cli = dsp();
  const env = {...process.env};
  delete env.METATORIO_PROVIDERS;
  const timeout = 60000;
  const page = await browser.newPage({viewport:{width:1120,height:820}});
  page.setDefaultTimeout(timeout);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const invoke = gameSession(page, dspSession(), [root], {env, timeout});
  const queries = [];
  let game, opened;
  await installGameSession(page, async (cmd, args) => {
    const result = await invoke(cmd, args);
    if (cmd === 'game_capabilities') game = result.find(game => game.id === 'dsp');
    if (cmd === 'open_game_document') opened = args;
    if (cmd === 'query_game_document' && !args.capability) queries.push(JSON.parse(args.input));
    return result;
  }, {standalone});
  await page.goto(url);
  const dialog = page.getByRole('region', {name:'游戏文档'});
  const button = name => page.getByRole('button', {name, exact:true});
  const operation = dialog.getByLabel('运行功能');
  const loaders = dialog.getByLabel('游戏加载器');
  await loaders.waitFor();
  const reader = game?.document;
  assert.ok(reader?.has_example && reader.data_directory, 'The session must include the DSP plugin');
  assert.ok(!('example' in reader));
  await loaders.selectOption('dsp');
  await dialog.getByRole('radio',{name:'目录 · ' + reader.data_directory}).check();
  await button('选择目录并新建规划…').click();
  await operation.waitFor();
  assert.deepEqual(Object.keys(opened).sort(), ['directory','document','game','runId','selection']);
  assert.equal(opened.directory,true);
  assert.equal(opened.game,'dsp');
  assert.equal(opened.document, null);
  const method = dialog.locator('[data-field="method"] select');
  const reply = dialog.getByLabel('原始运行结果');
  const report = dialog.getByRole('region',{name:'结果概览'});
  async function result() {
    await button('原始 JSON').click();
    if (await dialog.getByText(/这里只显示开头部分/).count()) {
      const [file] = await Promise.all([page.waitForEvent("download"),button('下载完整 JSON').click()]);
      return JSON.parse(await fs.readFile(await file.path(),'utf8')).result;
    }
    return JSON.parse(await reply.inputValue()).result;
  }
  async function download() {
    await button('下载文档副本').click();
    const [copy] = await Promise.all([
      page.waitForEvent('download'), button('了解变更并下载副本').click(),
    ]);
    assert.equal(copy.suggestedFilename(),opened.document === null ? 'dsp-copy.txt' : 'iron-copy.json');
    return fs.readFile(await copy.path(),'utf8');
  }
  async function imageOf(table, label) {
    const row = table.getByRole('row').filter({has:page.getByRole('cell',{name:label,exact:true})});
    return row.locator('canvas').evaluate(canvas => {
      const {width,height} = canvas;
      const bytes = canvas.getContext('2d').getImageData(0,0,width,height).data;
      if (!bytes.some((v,i) => i % 4 === 3 && v) || !bytes.some((v,i) => i % 4 === 3 && !v))
        throw new Error('Expected a visible item on a transparent background');
      return canvas.toDataURL();
    });
  }
  let ironIcon;
  async function solve() {
    await button('运行基础求解').click();
    await report.getByText('等效设备',{exact:true}).waitFor();
    const lines = report.getByRole('table',{name:'生产线',exact:true});
    assert.equal(await lines.locator('tbody tr').count(),2);
    assert.equal(await lines.getByRole('cell',{name:'电弧熔炉'}).count(),1);
    const balances = report.getByRole('table',{name:'物料平衡 · 每秒'});
    const iron = await imageOf(balances,'铁块');
    assert.notEqual(iron, await imageOf(lines,'电弧熔炉'));
    ironIcon ??= iron;
    assert.equal(iron,ironIcon);
    return result();
  }
  // Exercise the actual new-project path without adding hidden purchases.
  const targets = dialog.locator('[data-group="targets"]');
  const oneRate = targets.getByLabel('交付量');
  const targetItems = report.getByRole('table',{name:'物料平衡 · 每秒'});
  async function chooseItem(container, id) {
    await container.getByRole('button',{name:/^物品 · /}).click();
    const search = container.getByRole('combobox',{name:'搜索物品'});
    await search.fill(String(id));
    await search.press('Enter');
  }
  async function demand(item, rate) {
    const plan = await result();
    assert.ok(plan.automatic && plan.column_generation);
    const orders = plan.balances.filter(b=>b.target>0).map(({item,target})=>[item,target]);
    assert.deepEqual(orders,[[item,rate]]);
    return plan;
  }
  await demand(1101,3);
  await chooseItem(targets,1104);
  await demand(1104,3);
  await chooseItem(targets,6001);
  await demand(6001,3);
  await oneRate.fill("5");
  await demand(6001,5);
  await button('撤销').click();
  await demand(6001,3);
  await button('重做').click();
  await demand(6001,5);
  await chooseItem(targets,6006);
  await dialog.getByRole("alert").filter({hasText:"临界光子"}).first().waitFor();
  assert.equal(await targetItems.count(),0);
  const supply = dialog.locator('[data-group="supplies"]');
  await dialog.getByRole('group',{name:'查看相关设置'}).getByRole('button',{name:/临界光子/}).click();
  await supply.getByRole('button',{name:/物品 · .*临界光子/}).waitFor();
  await button("确认添加").click();
  const white = await demand(6006,5);
  assert.ok(Math.abs(white.balances.find(b=>b.item===1208).purchase-5)<1e-9);
  const currentOrder = JSON.parse(await download());
  assert.deepEqual(currentOrder.targets,[{item:6006,per_second:5}]);
  assert.equal(currentOrder.supplies[0].item,1208);
  assert.ok(currentOrder.sites.every(s=>s.positions===null));
  // The energy plugin contributes its own settings on this same page.
  // Each collector uses 20 charged batteries. One every 200 s consumes
  // 0.1 batteries per second, i.e. 54 MW of external charging capacity.
  await button("一起修改").click();
  await chooseItem(targets,2105);
  await oneRate.fill("0.005");
  const grid = dialog.locator('[data-group="mechanism:exchange"]');
  await grid.getByRole("button",{name:/能量枢纽/}).click();
  await grid.getByLabel("工作方式").selectOption("charge");
  const commit = dialog.getByRole("button",{name:/应用全部修改/});
  await commit.click();
  await dialog.getByRole("alert").filter({hasText:"外网可用功率"}).first().waitFor();
  assert.equal(await oneRate.inputValue(),"0.005");
  assert.equal(await grid.getByLabel("工作方式").inputValue(),"charge");
  await grid.getByLabel("外网可用功率").fill("54000");
  await commit.click();
  const collector = await demand(2105,0.005);
  assert.equal(collector.capacities.find(c=>c.key==="grid.surplus").used,54000);
  assert.ok(Math.abs(collector.balances.find(b=>b.item===2207).feed-0.1)<1e-10);
  await button("撤销").click();
  await demand(6006,5);
  await button("重做").click();
  await demand(2105,0.005);
  await grid.getByLabel("外网可用功率").fill("53999");
  await button("查看可用额度").click();
  assert.equal(await grid.getByLabel("外网可用功率").inputValue(),"53999");
  await button("更换文档或范围").click();
  await button("放弃修改").click();

  // An imported single-site order still has its original hard limit, costs
  // and configured smelter. Compare manual, full and column solves on it.
  await dialog.getByLabel('选择原生文档').setInputFiles(path.resolve(__dirname,'../../crates/metatorio-dsp/examples/iron.json'));
  await dialog.getByText('iron.json',{exact:true}).waitFor();
  await button('选择目录并打开…').click();
  await demand(1101,3);
  await operation.selectOption('');
  queries.length=0;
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
  await method.selectOption({index:0});
  assert.deepEqual(await solve(),baseline);
  assert.deepEqual(queries,[{}, {method:'full'}, {method:'columns'}, {}]);
  const transport = game.capabilities.find(c => c.id === 'transport');
  assert.ok(transport && !transport.unavailable, 'The session must include DSP logistics');
  await operation.selectOption(transport.id);
  await dialog.getByLabel('传送带编号',{exact:false}).fill('2003');
  await button('运行' + transport.label).click();
  await report.getByText('30 /s',{exact:true}).waitFor();
  assert.equal(await report.getByRole('table',{name:'设备输送截面'}).locator('tbody tr').count(),3);
  const delivery = await result();
  assert.equal(delivery.capacity,30);
  assert.equal(delivery.cuts.length,3);
  assert.ok(delivery.cuts.every(cut => cut.per_second === 3 && cut.minimum_lanes === 1));
  assert.deepEqual(delivery.plan,baseline);

  await operation.selectOption('');
  await dialog.locator('[data-field="automatic"] input').check();
  await button('运行基础求解').click();
  const plan = await result();
  assert.ok(plan.automatic && plan.column_generation);
  const additions = plan.lines.filter(row => !row.candidate.configured).map(row => row.candidate.line);
  assert.equal(additions.length,2);
  await button('采纳方案 · 追加 2 条产线').click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.equal(queries.filter(q=>q.automatic).length,1);
  await page.evaluate(() => window.gameWindow.request());
  await page.getByRole('dialog',{name:'确认退出'}).getByRole('button',{name:'继续编辑'}).click();
  await button('撤销').click();
  await dialog.getByText('已撤销',{exact:true}).waitFor();
  const original = JSON.parse(await download());
  assert.deepEqual(original.lines,baseline.lines.map(row => row.candidate.line));
  assert.equal(original.targets[0].per_second,3);
  await button('重做').click();
  await dialog.getByText('已重做',{exact:true}).waitFor();
  await operation.selectOption('trade');
  const choose = dialog.locator('[data-field="item"] select');
  await choose.selectOption('1101');
  assert.match(await choose.locator('option:checked').innerText(), /铁块.*3\/s/);
  await dialog.locator('[data-field="per_second"] input').fill('2');
  await button('应用修改').click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  const saved = await download();
  const changed = JSON.parse(saved);
  assert.equal(changed.targets[0].per_second,2);
  assert.deepEqual(changed.lines,[...original.lines,...additions]);
  // Reopen the actual downloaded bytes. Success in the editor alone does not
  // prove that the retained plan and target still agree in a fresh host.
  const reopened = JSON.parse(execFileSync(cli, ['game','dsp','-','--selection',opened.selection,'--data',root],
    {input:saved, encoding:'utf8', windowsHide:true, env, timeout})).result;
  const iron = reopened.balances.find(row => row.item === 1101);
  assert.equal(iron.product,2);
  assert.equal(iron.target,2);
  assert.deepEqual(reopened.lines.map(row => row.candidate.line),additions);
  await operation.selectOption('catalog');
  const search = dialog.locator('[data-field="query"] input');
  await search.fill('铁块');
  await button('运行原型查询').click();
  assert.equal(await imageOf(report.getByRole('table',{name:'物品与设备'}),'铁块'),ironIcon);
  await search.fill('重氢');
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
