// A game can supply just its editing and manual solver, or provide optional
// algorithms that only accept explicit selection. Neither case picks a default.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

async function verifyGameCapabilities(browser, url) {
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
