// Exercise a third-party installation without a default, then a disabled
// service. No graph renderer or blueprint editor required.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

async function verifyNetworkProviders(browser, url) {
  for (const disabled of [false, true]) {
    const page = await browser.newPage({viewport: {width: 1600, height: 950}});
    const errors = [];
    page.on('pageerror', err => errors.push(String(err)));
    await seed(page, 4);
    await page.addInitScript(disabled => {
      const raw = window.__TAURI_INTERNALS__.invoke;
      window.__partitions = [];
      window.__TAURI_INTERNALS__.invoke = async (command, args) => {
        if (command === 'game_capabilities') {
          const games = await raw(command, args);
          const network = games.find(g => g.id === 'factorio').capabilities.find(c => c.id === 'network');
          network.unavailable = disabled ? '已禁用' : null;
          network.default_provider = null;
          network.providers = ['local', 'partner'].map(id => ({id, label:id, description:'plugin: ' + id}));
          return games;
        }
        if (command !== 'analyze_factory_clusters') return raw(command, args);
        window.__partitions.push(args);
        const {provider, expected} = args;
        const local = provider === 'local';
        const mechanic = local ? 1 : 2;
        const name = local ? 'custom zone' : 'target:steel-plate@rare';
        if (window.__hold) {
          window.__hold = false;
          await new Promise(resolve => { window.__release = resolve; });
        }
        return {provider, edit_guard:expected, report:{
          zones:[{name, anchor:local ? {mechanic} : undefined, members:[{mechanic, name, machines:mechanic / 3, share:1}]}],
          unassigned:[], inter_zone_links:0, inter_zone_transport:0,
          split_mechanics:0, extra_rounded_machines:0, cyclic_groups:0,
        }};
      };
    }, disabled);
    await page.goto(url);
    await page.locator('.solve-panel .cost-value').waitFor();
    const tab = page.getByRole('tab', {name:/^功能分区/});
    if (disabled) {
      assert.equal(await tab.count(), 0);
      assert.ok(await page.getByRole('button', {name:'网络', exact:true}).isEnabled());
      assert.deepEqual(await page.evaluate(() => window.__partitions), []);
    } else {
      await tab.click();
      const panel = page.getByRole('region', {name:'工厂聚类分析'});
      const choose = panel.getByLabel('分区算法');
      await choose.waitFor();
      assert.deepEqual(await page.evaluate(() => window.__partitions), [], 'no guessed default');
      await choose.selectOption('local');
      await panel.getByRole('button', {name:'聚焦', exact:true}).click();
      const focus = page.getByRole('status', {name:'功能区列表筛选'});
      await focus.waitFor();
      const [request] = await page.evaluate(() => window.__partitions);
      assert.deepEqual(request, {project:1, factory:2, provider:'local',
        expected:{session:'browser',project:1,revision:0,context_generation:0}});
      await page.evaluate(() => { window.__hold = true; });
      await choose.selectOption('partner');
      await page.waitForFunction(() => !!window.__release);
      await focus.waitFor({state:'detached'});
      assert.equal(await panel.locator('.zone-card').count(), 0, 'previous report cleared during analysis');
      await choose.selectOption('local');
      await panel.locator('.zone-title', {hasText:'铁板'}).waitFor();
      await page.evaluate(async () => {
        window.__release();
        await new Promise(requestAnimationFrame);
      });
      assert.equal(await panel.locator('.zone-title').innerText(), '铁板', 'late result was discarded');
      await choose.selectOption('partner');
      await panel.locator('.zone-title', {hasText:'target:steel-plate@rare'}).waitFor();
      assert.equal(await panel.locator('.zone-title').innerText(), 'target:steel-plate@rare');
      assert.deepEqual(await page.evaluate(() => window.__partitions.map(p => p.provider)),
        ['local', 'partner', 'local', 'partner']);
    }
    assert.deepEqual(errors, []);
    await page.close();
  }
}

module.exports = { verifyNetworkProviders };
if (require.main === module) {
  withBrowser({port:Number(process.env.UI_TEST_PORT || 5349)}, verifyNetworkProviders)
    .then(() => console.log('Network providers passed.'))
    .catch(error => { console.error(error); process.exitCode = 1; });
}
