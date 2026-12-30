const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5376) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1480, height: 930 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await seed(page, 1);
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    ipc.invoke = async (cmd, args) => {
      if (cmd !== 'analyze_factory') return invoke(cmd, args);
      // 51 configurations of one recipe. Lowest loss wins, but descending
      // loss puts that winner just over the comparison's first page.
      const recipes = Array.from({ length: 51 }, (_, index) => ({
        id: 101 + index, recipe: { id: 'iron-plate', quality: 'normal' }, location: null,
        machine: { id: 'smelter-' + (101 + index), quality: 'normal' },
        modules: { modules: [], beacons: [] }, fuel: null, status: 'loss', amount: 0,
        cost: 100, inputs: 0, outputs: 99 - index, budget_cost: 0, burden: 100,
        reduced_cost: index + 1, loss: (index + 1) / 100, terms: [],
      }));
      return { frontier_ticket: null, report: { revision: 1, solver: 'highs', strict_source: true, strict_sink: false, variables: 51, constraints: 1,
        result: { 'recipe-loss': { recipes, quotes: false, prices: [], target_prices: [], budgets: [],
          cost: 0, dual_cost: 0, max_complementarity: 0, max_dual_violation: 0 } } } };
    };
  });
  await page.goto(url, { timeout: 90000 });
  await page.getByRole('button', { name: '配方亏模度', exact: true }).click({ timeout: 90000 });
  const dialog = page.getByRole('dialog', { name: '工厂优化分析' });
  const active = dialog.locator('button.recipe[aria-pressed=true]');
  const compare = dialog.getByRole('button', { name: '比较同配方的 51 项配置' });
  async function check(id, range) {
    const selected = new RegExp('#' + id + '$');
    assert.match(await active.locator('.truncate small').textContent(), selected);
    await compare.click();
    assert.match(await active.locator('.truncate small').textContent(), selected);
    assert.match(await dialog.locator('article .title small').textContent(), selected);
    assert.equal(await dialog.locator('.pager span').innerText(), range);
    assert.ok(await active.evaluate(row => {
      const list = row.closest('.scroll'), rect = row.getBoundingClientRect();
      return row === document.activeElement && rect.top >= list.querySelector('.heading').getBoundingClientRect().bottom
        && rect.bottom <= list.getBoundingClientRect().bottom;
    }), 'the selected row remains in view and keyboard focus follows it');
  }
  await check(101, '51–51 / 51');
  await dialog.getByRole('button', { name: /^全部配置/ }).click();
  await dialog.getByLabel('搜索定价结果').fill('smelter-124');
  await check(124, '1–50 / 51');
  assert.deepEqual(errors, []);
  console.log('Recipe comparison preserved the sorted page, active details and keyboard focus.');
}).catch(error => { console.error(error); process.exitCode = 1; });
