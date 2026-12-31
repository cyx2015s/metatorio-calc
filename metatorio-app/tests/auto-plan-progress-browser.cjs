const { withBrowser } = require('./browser-harness.cjs');
// Actual Svelte page with mocked IPC: progress lifetime, scope and stale events.
const { seed, waitFor } = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5204) }, async (browser, url) => {
    const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
    const errors = [];
    page.on('pageerror', error => errors.push(String(error)));
    await seed(page, 2);
    await page.addInitScript(() => {
      const callbacks = new Map(), listeners = new Map();
      const rawCallback = window.__TAURI_INTERNALS__.transformCallback;
      const invoke = window.__TAURI_INTERNALS__.invoke;
      // This scenario completes a job without changing any production rows.
      window.__layoutEdits.plan = () => false;
      const other = structuredClone(window.__layoutDocument.projects[0]);
      other.id = 9;
      other.name = '补给站';
      window.__layoutDocument.projects.push(other);
      window.__TAURI_INTERNALS__.transformCallback = callback => {
        const id = rawCallback(callback); callbacks.set(id, callback); return id;
      };
      window.__TAURI_INTERNALS__.invoke = async (command, args) => {
        if (command === 'pick_project_save_path') {
          window.__savedAmount = other.scopes[0].targets[0].amount;
          return null;
        }
        if (command === 'cancel_analysis') {
          window.__cancelled = args.runId;
          return;
        }
        if (command === 'dispatch' && args.message?.action?.action?.solve === 'auto-plan') {
          window.__planArgs = JSON.parse(JSON.stringify(args));
          await new Promise((resolve, reject) => {
            window.__completePlan = resolve;
            window.__stopPlan = () => reject({code:'cancelled', message:'已取消自动规划'});
            window.__failPlan = () => reject({code: 'auto-plan-not-solved', message: '规划失败测试', no_provider: [], no_consumer: [], flows: []});
          });
        }
        const result = await invoke(command, args);
        if (command === 'plugin:event|listen') listeners.set(args.event, callbacks.get(args.handler));
        return result;
      };
      window.__emitPlanProgress = payload => listeners.get('auto-plan-progress')?.({payload});
    });
    await page.goto(url);
    await page.locator('.mech-card').first().waitFor();
    const status = page.locator('.auto-plan-progress');
    const button = page.getByRole('button', {name: '自动规划', exact: true});
    const cancel = page.getByRole('button', {name: '取消自动规划', exact: true});
    const emit = payload => page.evaluate(payload => window.__emitPlanProgress(payload), payload);
    const progress = (run_id, extra = {}) => ({session: 'browser', project: 1, target: {factory: 2}, run_id, running: true, stage: 'solving', variables: 1_000_000, constraints: 10_000, ...extra});

    await button.click();
    await waitFor(async () => (await status.textContent()).includes('待构建'));
    const {runId, ...submitted} = await page.evaluate(() => window.__planArgs);
    assert.ok(runId);
    assert.deepEqual(submitted, {
      message: {scope: 'edit', action: {project: 1, target: {factory: 2}, action: {solve: 'auto-plan'}}},
      expected: {session: 'browser', project: 1, revision: 0, context_generation: 0},
    });
    await emit(progress(11, {stage: 'enumerating', variables: null, constraints: null}));
    await waitFor(async () => (await status.textContent()).includes('枚举候选'));
    await emit(progress(11));
    await waitFor(async () => (await status.textContent()).includes('1,000,000 个变量'));
    assert.ok((await status.textContent()).includes('10,000 条约束'));
    await page.waitForTimeout(250);
    assert.ok((await status.textContent()).includes('1,000,000'));
    await emit(progress(12, {target: {universe: 2}, variables: 41}));
    assert.ok((await status.textContent()).includes('1,000,000'), 'the same universe ID is a different owner');
    await emit(progress(12, {target: {universe: 2}, running: false}));
    await emit(progress(12, {target: {factory: 3}, variables: 300, constraints: 20}));
    assert.ok((await status.textContent()).includes('1,000,000'), 'another factory cannot overwrite current counts');
    if (process.env.AUTO_PLAN_PROGRESS_SCREENSHOT) await page.screenshot({path: process.env.AUTO_PLAN_PROGRESS_SCREENSHOT});
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      const other = structuredClone(window.__layoutDocument.projects[0].scopes[0]); other.id = {factory:3};
      window.__layoutDocument.projects[0].scopes.push(other);
      await runtime.refresh();
      await runtime.selectScope({project:1,target:{factory:3}});
    });
    await waitFor(async () => (await status.textContent()).includes('300 个变量'));
    await page.evaluate(async () => { const {runtime} = await import('/src/lib/runtime/store.svelte.ts'); await runtime.selectScope({project:1,target:{factory:2}}); });
    await waitFor(async () => (await status.textContent()).includes('1,000,000'));
    await emit(progress(11, {stage: 'solving', variables: 37, constraints: 22}));
    await waitFor(async () => (await status.textContent()).includes('37 个变量'));
    assert.ok((await status.textContent()).includes('求解中'));
    await emit(progress(11, {running: false}));
    await page.evaluate(() => window.__completePlan());
    await button.waitFor();
    await waitFor(async () => await status.count() === 0);
    await emit(progress(11));
    assert.equal(await status.count(), 0, 'a closed run cannot restart itself');

    // MCP-originated runs appear without invoking the frontend autoPlan method.
    await emit(progress(13));
    await waitFor(async () => (await status.textContent()).includes('1,000,000'));
    assert.equal(await cancel.count(), 0, 'background progress does not authorize cancellation');
    await emit(progress(14, {variables: 500}));
    await emit(progress(13, {variables: 1}));
    await waitFor(async () => (await status.textContent()).includes('500 个变量'));
    await emit(progress(14, {running: false}));
    await waitFor(async () => await status.count() === 0);

    await button.click();
    await emit(progress(15));
    await emit(progress(15, {running: false}));
    await page.evaluate(() => window.__failPlan());
    await waitFor(async () => await status.count() === 0);
    await button.waitFor();
    assert.equal(await button.isEnabled(), true);
    await emit(progress(15));
    assert.equal(await status.count(), 0);

    // Both projects use factory 2. A pending plan in the first must not
    // prevent editing and saving the second, or cancel the wrong request.
    await button.click();
    await emit(progress(16));
    await cancel.waitFor();
    const latest = await page.evaluate(() => window.__planArgs.runId);
    assert.notEqual(latest, runId);
    const tabs = page.getByRole('navigation', {name:'已打开的文档'});
    const amount = page.locator('.targets-panel').getByLabel('目标数量');
    await tabs.getByRole('button', {name:/补给站/}).click();
    assert.equal(await cancel.count(), 0);
    await amount.fill('120/min');
    await page.keyboard.press('Control+s');
    await page.waitForFunction(() => window.__savedAmount === 2);
    await tabs.getByRole('button', {name:/布局验证/}).click();
    await cancel.click();
    assert.equal(await page.evaluate(() => window.__cancelled), latest);
    await emit(progress(16, {running:false}));
    await page.evaluate(() => window.__stopPlan());
    await button.waitFor();
    assert.equal(await amount.inputValue(), '60');
    await tabs.getByRole('button', {name:/补给站/}).click();
    assert.equal(await amount.inputValue(), '120');
    assert.deepEqual(errors, []);
    console.log('PASS: pending dimensions, persistent counts, solver updates, factory scope, MCP runs, stale events, success and failure cleanup');
}).catch(error => { console.error(error); process.exitCode = 1; });
