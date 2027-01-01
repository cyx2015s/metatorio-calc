// Optional METATORIO_WEBVIEW_QUOTES=1 stage of desktop-smoke.cjs.
// Same physical model as metatorio-factorio-host's quote_windows.rs. Seven distinct
// modules plus empty slots in an eight-slot machine give C(15,7) = 6435 rows.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const modules = Array.from({length:7}, (_, i) => ({id:'speed' + i, quality:'normal'}));
const dump = {
  item:{sample:{stack_size:50}}, quality:{normal:{level:0}}, planet:{nauvis:{}},
  module:Object.fromEntries(modules.map(({id}, i) => [id, {
    category:'speed', stack_size:50, tier:i+1, effect:{speed:1},
  }])),
  'assembling-machine':{press:{
    crafting_speed:1, crafting_categories:['pressing'], module_slots:8,
    allowed_effects:['speed'], allowed_module_categories:['speed'],
    energy_usage:'0W', energy_source:{type:'void'},
  }},
  recipe:{stamp:{enabled:true, category:'pressing', energy_required:1,
    ingredients:[], results:[{type:'item', name:'sample', amount:1}]}},
};
const flow = {Item:{id:'sample', quality:'normal'}};
const file = JSON.stringify({schema_version:2, projects:[{
  id:1, name:'脚本外供分析 · 新增报价', context_id:'quoted',
  settings:{all_accessible:true}, planning:{enumerate_modules:modules},
  factories:[{id:2, name:'八槽冲压机', settings:{planet:'nauvis'}, strict_source:true,
    targets:[{id:3, flow, amount:2}], external_inputs:[{id:4, flow, penalty:7}]}],
}]});

module.exports = async function testQuotes({contexts, project, withDesktop, click, attached, button, manifest}) {
  async function quotes(page) {
    // Observe the real run ID without intercepting the application's IPC.
    // This listener lives only for the dedicated hidden WebView's lifetime.
    await page.evaluate(async () => {
      const api = window.__TAURI_INTERNALS__;
      const runs = window.quoteRuns = new Set();
      await api.invoke('plugin:event|listen', {
        event:'analysis-progress', target:{kind:'Any'},
        handler:api.transformCallback(({payload}) => { runs.add(payload.run_id); }),
      });
    });
    await click(button(page, '配方亏模度'));
    const dialog = page.getByRole('dialog', {name:'工厂优化分析'});
    const panel = dialog.getByRole('region', {name:'新增候选报价窗口'});
    await attached(dialog.getByText('八槽冲压机', {exact:true}));
    await dialog.getByLabel('机制范围').selectOption('quotes', {force:true});
    await click(button(dialog, '开始分析'));
    await attached(panel.getByText(/1–4096 \/ 6435/));
    await attached(button(dialog, '本窗配置 4096'));
    await panel.getByLabel('跳转窗口编号').fill('2', {force:true});
    await click(button(panel, '跳转'));
    await attached(panel.getByText(/4097–6435 \/ 6435/));
    assert.ok(await button(panel, '下一窗口').isDisabled());
    await click(button(dialog, '本窗配置 2339'));
    await dialog.getByLabel('搜索本窗定价结果').fill('#6434', {force:true});
    await attached(dialog.locator('button.recipe[aria-pressed=true] small').filter({hasText:/#6434$/}));
    await attached(dialog.locator('.pager span').filter({hasText:'1–1 / 1'}));

    // Confirm this is the live Rust basis (external purchases at 2 x 7).
    // A stale or unrelated progress ID must not make the release check pass.
    const ids = await page.evaluate(() => [...window.quoteRuns]);
    assert.equal(ids.length, 1);
    const request = {runId:ids[0], offset:6434, limit:1, recipe:null};
    const tail = await page.evaluate(args => window.__TAURI_INTERNALS__.invoke('recipe_quote_window', args), request);
    const prices = tail.result['recipe-loss'];
    assert.equal(prices.cost, 14);
    assert.deepEqual(prices.recipes.map(r => [r.id, r.recipe.id, r.machine.id]), [[6434, 'stamp', 'press']]);

    // Start another read and close in the same turn. Either it or cancellation
    // can reach the worker first, but the handle must eventually be unusable.
    await click(button(panel, '读取全部 6435 项'));
    await button(panel, '确认读取全部').evaluate(confirm => {
      const close = confirm.closest('dialog').querySelector('[aria-label="关闭工厂分析"]');
      confirm.click();
      close.click();
    });
    await dialog.waitFor({state:'detached'});
    const released = args => page.waitForFunction(async request => {
      try {
        await window.__TAURI_INTERNALS__.invoke('recipe_quote_window', request);
        return false;
      } catch (error) {
        const message = String(error);
        if (message.includes('报价已释放')) return true;
        if (/分析任务标识重复|分析已取消/.test(message)) return false;
        throw error;
      }
    }, args, {polling:100});
    await released(request);
    console.log('PASS: 6435 real recipe quotes, 4096 + 2339, last physical ID and release on close');

    // Reopen with full candidate optimization. Each speed module adds one
    // unit of output per second. The direct solve assigns 2/9 machines
    // to one of the equivalent eight-slot loads. Do not assume which one.
    await click(button(page, '配方亏模度'));
    await dialog.getByLabel('机制范围').selectOption('all', {force:true});
    await click(button(dialog, '开始分析'));
    const solved = dialog.getByRole('region', {name:'候选配置定价窗口'});
    await attached(solved.getByText(/1–4096 \/ 6435/));
    await attached(dialog.getByText(/求解模型 · \d+ 变量/));
    await attached(dialog.locator('.recipe.heading').getByText('求解用量'));
    await solved.getByLabel('跳转窗口编号').fill('2', {force:true});
    await click(button(solved, '跳转'));
    await attached(solved.getByText(/4097–6435 \/ 6435/));
    await click(button(solved, '读取全部 6435 项'));
    await click(button(solved, '确认读取全部'));
    await click(button(dialog, '全部配置 6435'));
    await click(button(dialog, '已采用 1'));
    await attached(dialog.locator('.pager span').filter({hasText:'1–1 / 1'}));
    const selected = dialog.locator('button.recipe[aria-pressed=true]');
    const label = await selected.locator('.truncate small').textContent();
    const value = await selected.locator(':scope > span').nth(1).textContent();
    assert.ok(Math.abs(Number(value) - 2/9) < 1e-6, value);
    const runs = await page.evaluate(() => [...window.quoteRuns]);
    assert.equal(runs.length, 2, 'each price basis should be computed once');
    // Only this single-recipe fixture has physical IDs equal to offsets.
    const used = { ...request, runId:runs[1], offset:Number(label.match(/#(\d+)$/)[1]) };
    const report = await page.evaluate(args => window.__TAURI_INTERNALS__.invoke('recipe_quote_window', args), used);
    const optimum = report.result['recipe-loss'];
    assert.ok(report.variables >= 6435);
    assert.equal(optimum.quotes, false);
    assert.equal(optimum.quote_window.total, 6435);
    // An omitted collision box uses the same 16 tiles as the Rust test.
    assert.ok(Math.abs(optimum.cost - 16 * 2/9) < 1e-8);
    assert.equal(optimum.recipes[0].modules.modules.length, 8);
    assert.ok(Math.abs(optimum.recipes[0].amount - 2/9) < 1e-8);
    await click(button(dialog, '关闭工厂分析'));
    await dialog.waitFor({state:'detached'});
    await released(used);
    console.log('PASS: candidate pricing, 6435 loadouts, one active, 2/9 machines and release on close');
  }

  // A separate file and context under the smoke test's private UUID.
  const source = path.join(path.dirname(project), '八槽报价.metatorio');
  const folder = path.join(contexts, 'quoted');
  const raw = path.join(folder, 'data-raw-dump.json');
  const meta = path.join(folder, 'context.json');
  fs.writeFileSync(source, file, {flag:'wx'});
  fs.mkdirSync(folder);
  try {
    fs.writeFileSync(raw, JSON.stringify(dump), {flag:'wx'});
    fs.writeFileSync(meta, JSON.stringify({id:'quoted', name:'Press', created_at:0}), {flag:'wx'});
    await withDesktop(manifest, quotes, undefined, source);
    assert.equal(fs.readFileSync(source, 'utf8'), file);
  } finally {
    for (const fixture of [meta, raw]) if (fs.existsSync(fixture)) fs.unlinkSync(fixture);
    fs.rmdirSync(folder);
  }
};
