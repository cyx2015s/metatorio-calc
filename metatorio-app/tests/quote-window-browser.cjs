// Real Svelte + generated IPC wrappers. Mock only the desktop commands.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

// The quick fixture crosses the local 50-row page boundary. Use
// QUOTE_WINDOW_SIZE=4096 to exercise the desktop's full first response.
const size = Number(process.env.QUOTE_WINDOW_SIZE || 51);
assert.ok(Number.isSafeInteger(size) && size > 50);
const matches = 2 * size, total = matches + 3;

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5377) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1420, height: 920 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.setDefaultTimeout(10000);
  await seed(page, 1);
  await page.addInitScript(size => {
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const p = window.quotes = { runs: [], reads: [], cancelled: [], revision: 7, generation: 7 };
    const snapshots = new Map();
    const item = id => ({ id, quality: 'normal' });
    // Iron plate straddles two windows. The lowest ratio is in the
    // second, but the most negative reduced cost is in the first.
    const rows = Array.from({ length: 2 * size + 3 }, (_, i) => {
      const iron = [0, size - 1, size].includes(i);
      const rc = i === 0 ? -20 : i === size - 1 ? -100 : i === size ? -0.8 : 10;
      const burden = i === size - 1 ? 1000 : i === size ? 1 : 100;
      return {
        id: 100 + i, recipe: item(iron ? 'iron-plate' : 'mold-' + i), location: null,
        machine: item('smelter-' + i), modules: { modules: [], beacons: [] }, fuel: null,
        status: i === 1 ? 'missing-price' : iron ? 'opportunity' : 'loss',
        amount: 0, cost: burden, inputs: 0, outputs: burden - rc, budget_cost: 0, burden,
        reduced_cost: i === 1 ? null : rc, loss: i === 1 ? null : rc / burden,
        terms: i === 1 ? [{ resource: { location: null, flow: { Item: item('ore') } },
          price: null, amount: -1, missing: true }] : [],
      };
    });
    // Under the expanded optimum only the second window uses iron plate.
    const optimized = rows.map((row, i) => ({
      ...row, status: i === size ? 'used' : 'loss', amount: i === size ? 2.5 : 0,
      cost: 2, burden: 2, outputs: i === size ? 2 : 1,
      reduced_cost: i === size ? 0 : 1, loss: i === size ? 0 : 0.5, terms: [],
    }));
    function report(runId, offset = 0, limit = size, recipe = null) {
      const snapshot = snapshots.get(runId);
      if (!snapshot) throw Error('unknown quote handle');
      const { revision, quotes, candidates, small } = snapshot;
      const model = quotes ? rows : !candidates ? rows.slice(2, 3) : small ? optimized.slice(size, size + 1) : optimized;
      const all = recipe ? model.filter(r => r.recipe.id.includes(recipe)) : model;
      return { revision, solver: 'highs', strict_source: true, strict_sink: false, variables: 3, constraints: 1,
        result: { 'recipe-loss': {
          quotes, cost: 1, dual_cost: 1, max_complementarity: 0, max_dual_violation: 0,
          prices: [], budgets: [], target_prices: [],
          recipes: limit == null ? all : all.slice(offset, offset + limit),
          ...((quotes || candidates) && !small && { quote_window: { offset, limit: limit ?? size, total: all.length } }),
        } } };
    }
    ipc.invoke = async (cmd, args) => {
      if (cmd === 'sync_document') return { ...await invoke(cmd, args), revision: p.revision,
        solve_generations: window.__scopeVersions(window.__layoutDocument, p.generation) };
      if (cmd === 'analyze_factory') {
        p.runs.push(structuredClone(args));
        snapshots.set(args.runId, {
          revision: p.revision, quotes: args.request.query === 'recipe-quotes',
          candidates: args.request.candidates, small: args.request.candidates && p.small,
        });
        return { report: report(args.runId), frontier_ticket: null };
      }
      if (cmd === 'cancel_analysis') {
        p.cancelled.push(args.runId);
        snapshots.delete(args.runId);
        return;
      }
      if (cmd !== 'recipe_quote_window') return invoke(cmd, args);
      p.reads.push(structuredClone(args));
      const reply = report(args.runId, args.offset, args.limit, args.recipe);
      if (p.fail) { const message = p.fail; p.fail = null; throw Error(message); }
      if (p.hold) {
        p.hold = false;
        await new Promise(resolve => { p.release = resolve; });
      }
      if (p.wrongRevision) { p.wrongRevision = false; reply.revision++; }
      if (p.wrongMode) { p.wrongMode = false; reply.result['recipe-loss'].quotes = true; }
      if (p.badOffset) { p.badOffset = false; reply.result['recipe-loss'].quote_window.offset = 0; }
      return reply;
    };
  }, size);
  await page.goto(url, { timeout: 90000 });
  await page.getByRole('button', { name: '配方亏模度', exact: true }).click({ timeout: 90000 });
  const dialog = page.getByRole('dialog', { name: '工厂优化分析' });
  const panel = dialog.getByRole('region', { name: '新增候选报价窗口' });
  const button = name => dialog.getByRole('button', { name, exact: true });
  const active = dialog.locator('button.recipe[aria-pressed=true] .truncate small');
  const local = dialog.getByLabel('搜索本窗定价结果');
  const global = panel.getByLabel('全局配方 ID 子串');
  const next = button('下一窗口'), prev = button('上一窗口');
  const range = value => panel.getByText(value, { exact: false }).waitFor();
  const first = () => range(`1–${size} / ${total}`);
  const second = () => range(`${size + 1}–${matches} / ${total}`);
  const last = () => range(`${matches + 1}–${total} / ${total}`);
  const start = async () => {
    await button('开始分析').click();
    await first();
    return page.evaluate(() => window.quotes.runs.at(-1).runId);
  };
  const request = async (offset, limit = size, recipe = null) => {
    assert.deepEqual(await page.evaluate(() => window.quotes.reads.at(-1)), { runId, offset, limit, recipe });
  };
  const release = () => page.evaluate(async () => {
    window.quotes.release();
    delete window.quotes.release;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  await active.waitFor();
  assert.equal(await panel.count(), 0);
  await dialog.getByLabel('机制范围').selectOption('quotes');
  let runId = await start();
  assert.equal(await page.evaluate(() => window.quotes.runs.at(-1).request.candidates), false);
  assert.equal(await page.evaluate(() => window.quotes.reads.length), 0, 'one initial analysis, no second read');
  await panel.getByText(/仅限本窗/).waitFor();
  await button('本窗代表 ' + (size - 1)).waitFor();
  assert.equal(await dialog.getByRole('button', { name: /^每配方最优/ }).count(), 0);
  assert.match(await active.textContent(), /#100$/);
  await button('比较本窗同配方的 2 项配置').click();
  assert.equal(await dialog.locator('button.recipe').count(), 2);
  await button('本窗配置 ' + size).click();
  await button('下一页').click();
  assert.equal(await dialog.locator('.pager span').innerText(), `51–${Math.min(100, size)} / ${size}`);
  assert.ok(await prev.isDisabled());
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    ++window.quotes.revision;
    window.__layoutDocument.projects[0].name = '改名不改变旧报价的价格基础';
    await runtime.refresh();
  });
  await next.click();
  await second();
  await request(size);
  await dialog.getByText('版本 7', { exact: true }).waitFor();
  assert.equal(await dialog.locator('.pager span').innerText(), '1–50 / ' + size);
  await local.fill('铁板');
  await dialog.getByLabel('配方排序').selectOption('name');
  await prev.click();
  await first();
  await request(0);
  assert.equal(await local.inputValue(), '铁板');
  assert.equal(await dialog.getByLabel('配方排序').inputValue(), 'name');
  await local.clear();
  await button('缺少影子价 1').click();
  await next.click();
  await button('缺少影子价 0').click();
  const jump = panel.getByLabel('跳转窗口编号');
  await jump.fill('4');
  assert.ok(await button('跳转').isDisabled());
  await jump.fill('3');
  await jump.press('Enter');
  await last();
  await request(matches);
  assert.ok(await next.isDisabled());
  await page.evaluate(() => window.quotes.fail = '暂时无法读取报价');
  await prev.click();
  await dialog.getByRole('alert').filter({ hasText: '暂时无法读取报价' }).waitFor();
  await last();
  await prev.click();
  await second();
  assert.equal(await dialog.getByRole('alert').count(), 0);

  // Global matching is on case-sensitive raw IDs. The local text box
  // understands localized names and never changes that server filter.
  await local.fill('smelter-' + size);
  await global.fill('IRON');
  assert.ok(await next.isDisabled());
  await global.press('Enter');
  await range('0–0 / 0');
  await request(0, size, 'IRON');
  await dialog.getByText('没有匹配的结果。').waitFor();
  await global.fill('iron');
  await button('应用筛选').click();
  await range('1–3 / 3');
  await request(0, size, 'iron');
  await button('每配方最优 1').waitFor();
  assert.equal(await dialog.getByLabel('搜索定价结果').inputValue(), '');
  assert.ok((await active.textContent()).endsWith('#' + (100 + size)));
  await button('全部配置 3').click();
  assert.ok((await active.textContent()).endsWith('#' + (99 + size)));
  await global.fill('mold');
  await global.press('Enter');
  await range(`1–${size} / ${matches}`);
  const list = dialog.locator('.data .scroll');
  await list.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await next.click();
  await range(`${size + 1}–${matches} / ${matches}`);
  await request(size, size, 'mold');
  assert.equal(await list.evaluate(el => el.scrollTop), 0, 'the new window starts at its active row');
  await button(`读取全部 ${matches} 项`).click();
  await panel.getByText(/大量内存/).waitFor();
  await button('暂不读取').click();
  assert.equal(await page.evaluate(() => window.quotes.reads.some(r => r.limit === null)), false);
  await button(`读取全部 ${matches} 项`).click();
  await button('确认读取全部').click();
  await range(`1–${matches} / ${matches}`);
  await request(0, null, 'mold');
  await button('每配方最优 ' + matches).waitFor();
  await button('清除筛选').click();
  await first();
  await request(0);
  assert.equal(await page.evaluate(() => window.quotes.runs.length), 2, 'changing windows never resolves the LP');

  await page.evaluate(() => window.quotes.fail = '完整报价超过传输上限，请先缩小范围');
  await button(`读取全部 ${total} 项`).click();
  await button('确认读取全部').click();
  await dialog.getByRole('alert').filter({ hasText: '超过传输上限' }).waitFor();
  await request(0, null);
  await first();
  await next.click();
  await second();
  await request(size);

  // Cancel the full read, recompute, then deliver the cancelled reply.
  await page.setViewportSize({ width: 395, height: 810 });
  await button(`读取全部 ${total} 项`).click();
  assert.ok(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  await page.evaluate(() => window.quotes.hold = true);
  await button('确认读取全部').click();
  await page.waitForFunction(() => !!window.quotes.release);
  await request(0, null);
  assert.ok(await next.isDisabled());
  await button('中止读取').click();
  assert.equal(await panel.count(), 0);
  assert.ok(await page.evaluate(id => window.quotes.cancelled.includes(id), runId));
  runId = await start();
  await release();
  await first();
  await page.setViewportSize({ width: 1420, height: 920 });

  // An external edit and a mismatched report both invalidate the handle.
  await page.evaluate(() => window.quotes.hold = true);
  await next.click();
  await page.waitForFunction(() => !!window.quotes.release);
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.quotes.generation = ++window.quotes.revision;
    window.__layoutDocument.projects[0].factories[0].targets[0].amount++;
    await runtime.refresh();
  });
  await release();
  assert.equal(await panel.count(), 0);
  assert.ok(await page.evaluate(id => window.quotes.cancelled.includes(id), runId));
  runId = await start();
  await page.evaluate(() => window.quotes.wrongRevision = true);
  await next.click();
  await dialog.getByText(/分析结果已过期/).waitFor();
  assert.equal(await panel.count(), 0);
  runId = await start();
  await page.evaluate(() => window.quotes.badOffset = true);
  await next.click();
  await dialog.getByText(/报价窗口范围无效/).waitFor();
  assert.equal(await panel.count(), 0);
  runId = await start();
  await button('关闭工厂分析').click();
  await dialog.waitFor({ state: 'detached' });
  assert.ok(await page.evaluate(id => window.quotes.cancelled.includes(id), runId));

  // Candidate optimization uses the same cursor, with a different price
  // basis, real usage and no link to the project's mechanism IDs.
  const scope = dialog.getByLabel('机制范围');
  const solved = dialog.getByRole('region', { name: '候选配置定价窗口' });
  const startAll = async () => {
    await button('开始分析').click();
    await solved.getByText(`1–${size} / ${total}`).waitFor();
    const latest = await page.evaluate(() => window.quotes.runs.at(-1));
    assert.equal(latest.request.query, 'recipe-loss');
    assert.equal(latest.request.candidates, true);
    return latest.runId;
  };
  await page.getByRole('button', { name: '配方亏模度', exact: true }).click();
  await active.waitFor();
  await scope.selectOption('all');
  runId = await startAll();
  const runs = await page.evaluate(() => window.quotes.runs.length);
  assert.equal(await panel.count(), 0);
  await dialog.getByText('求解模型 · 3 变量 · 1 约束').waitFor();
  await solved.getByText(/等效满载台数.*显示范围之外/).waitFor();
  await dialog.locator('.recipe.heading').getByText('求解用量').waitFor();
  await dialog.getByLabel('配方排序').selectOption('amount');
  await button('本窗已采用 0').click();
  await dialog.getByText('没有匹配的结果。').waitFor();
  await next.click();
  await button('本窗已采用 1').waitFor();
  await request(size);
  assert.ok((await active.textContent()).endsWith('#' + (100 + size)));
  await dialog.locator('button.recipe').getByText('2.5', { exact: true }).waitFor();
  assert.equal(await button('定位机制').count(), 0);
  await solved.getByLabel('全局配方 ID 子串').fill('iron');
  await button('应用筛选').click();
  await solved.getByText('1–3 / 3').waitFor();
  await request(0, size, 'iron');
  await button('每配方最优 1').waitFor();
  assert.ok((await active.textContent()).endsWith('#' + (100 + size)));
  await button('清除筛选').click();
  await button(`读取全部 ${total} 项`).click();
  await button('确认读取全部').click();
  await button('每配方最优 ' + (total - 2)).waitFor();
  await request(0, null);
  assert.equal(await page.evaluate(() => window.quotes.runs.length), runs);

  // Switching pricing modes must invalidate even a delayed response whose
  // revision and physical cursor are otherwise correct.
  await scope.selectOption('quotes');
  const extra = await start();
  await page.evaluate(() => window.quotes.hold = true);
  await next.click();
  await page.waitForFunction(() => !!window.quotes.release);
  await scope.selectOption('all');
  runId = await startAll();
  await release();
  assert.ok(await page.evaluate(id => window.quotes.cancelled.includes(id), extra));
  await button('本窗已采用 0').waitFor();
  await page.evaluate(() => window.quotes.wrongMode = true);
  await next.click();
  await dialog.getByText(/分析结果已过期/).waitFor();
  assert.ok(await page.evaluate(id => window.quotes.cancelled.includes(id), runId));
  await page.evaluate(() => window.quotes.small = true);
  await button('开始分析').click();
  await button('全部配置 1').waitFor();
  await dialog.locator('.recipe.heading').getByText('活动量').waitFor();
  assert.equal(await solved.count(), 0);
  await button('关闭工厂分析').click();
  await dialog.waitFor({ state: 'detached' });
  assert.deepEqual(errors, []);
  console.log('Quote windows passed: paging, global ID filter, local comparison, confirmation, cancellation and stale handles.');
}).catch(error => { console.error(error); process.exitCode = 1; });
