const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5227)}, async (browser, url) => {
  const page = await browser.newPage(); const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 5);
  await page.addInitScript(() => {
    const project = window.__layoutDocument.projects[0], first = project.factories[0];
    first.external_inputs = ['Electricity', 'Heat', {HeatAt: {temperature: 165}}, {HeatAt: {temperature: 500}}]
      .map((flow, i) => ({id: 11 + i, flow, penalty: 11 + i}));
    project.factories.push({...structuredClone(first), id: 3, name: 'Other factory'});
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__reorderWrites = [];
    window.__reorderRevision = 0;
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      if (command === 'sync_document') {
        const snapshot = await invoke(command, args);
        snapshot.revision = window.__reorderRevision;
        if (snapshot.revision === 3 && !window.__publishDrag) {
          await new Promise(resolve => {window.__publishDrag = resolve;});
        }
        return snapshot;
      }
      const edit = command === 'dispatch' && args.message.action?.action?.table?.['external-input'];
      if (!edit?.reorder && !edit?.['set-order']) return invoke(command, args);
      window.__reorderWrites.push(JSON.parse(JSON.stringify(args)));
      if (window.__reorderWrites.length === 1) await new Promise(resolve => window.__releaseReorder = resolve);
      const factory = project.factories.find(f => f.id === args.message.action.factory);
      const entries = factory.external_inputs;
      if (args.expected?.revision !== window.__reorderRevision) throw Error('stale reorder');
      if (edit.reorder) {
        const move = edit.reorder;
        entries.splice(move.position, 0, ...entries.splice(entries.findIndex(e => e.id === move.input), 1));
      } else factory.external_inputs = edit['set-order'].inputs.map(id => entries.find(e => e.id === id));
      return {revision: ++window.__reorderRevision, changed: true, commands: [], created: {}, history: {can_undo: true, can_redo: false}};
    };
  });
  await page.goto(url); await page.locator('.mech-card').first().waitFor();
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    window.__reordering = runtime.reorderExternalInputs([14, 13, 12, 11]);
  });
  await waitFor(() => page.evaluate(() => typeof window.__releaseReorder === 'function'));
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    await runtime.selectFactory(3);
    window.__releaseReorder();
    await window.__reordering;
  });
  const reordered = await page.evaluate(() => ({writes: window.__reorderWrites,
    lists: window.__layoutDocument.projects[0].factories.map(f => f.external_inputs.map(i => i.id))}));
  assert.deepEqual(reordered.lists, [[14, 13, 12, 11], [11, 12, 13, 14]]);
  assert.equal(reordered.writes.length, 1);
  assert.deepEqual(reordered.writes[0].message, {scope: 'factory', action: {project: 1, factory: 2,
    action: {table: {'external-input': {'set-order': {inputs: [14, 13, 12, 11]}}}}}});
  assert.equal(reordered.writes[0].expected.revision, 0);

  // Keyboard stop is itself a consider event. A cancelled drag must not
  // leave a stale guard attached to the next drag after another edit.
  const rows = page.getByRole('region', {name: '外部输入', exact: true}).locator('[data-external-input-id]');
  await rows.first().focus(); await page.keyboard.press('Space'); await page.keyboard.press('Space');
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    window.__layoutDocument.projects[0].factories[1].external_inputs[0].penalty = 99;
    window.__reorderRevision++;
    await runtime.refresh();
  });
  await rows.first().focus(); await page.keyboard.press('Space'); await page.keyboard.press('ArrowDown');
  await waitFor(() => page.evaluate(() => typeof window.__publishDrag === 'function'));
  // The first move has a receipt but no publication yet. A second arrow
  // pressed now must not borrow the newer revision to overwrite the list.
  await page.keyboard.press('ArrowDown'); await page.keyboard.press('Space');
  await waitFor(() => page.evaluate(() => window.__reorderWrites.length >= 3));
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    window.__publishDrag();
    await runtime.refresh();
  });
  const fresh = await page.evaluate(() => ({writes: window.__reorderWrites,
    list: window.__layoutDocument.projects[0].factories[1].external_inputs.map(i => [i.id, i.penalty])}));
  assert.equal(fresh.writes.length, 3);
  assert.deepEqual(fresh.writes.slice(1).map(w => w.expected.revision), [2, 2]);
  assert.equal(fresh.writes[1].message.action.factory, 3);
  assert.deepEqual(fresh.writes[1].message.action.action.table, {'external-input': {reorder: {input: 11, position: 1}}});
  assert.deepEqual(fresh.list, [[12, 12], [11, 99], [13, 13], [14, 14]]);
  assert.deepEqual(await rows.evaluateAll(items => items.map(e => Number(e.dataset.externalInputId))), [12, 11, 13, 14]);
  const count = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const commands = runtime.mechanicCommands({project: 1, factory: 2});
    const before = window.__layoutCalls.filter(c => c.command === 'dispatch').length;
    await commands.reorderMechanics([5, 1, 2, 3, 4]);
    await commands.reorderMechanics([5, 1, 2, 3, 4]);
    return {writes: window.__layoutCalls.filter(c => c.command === 'dispatch').length - before,
      ids: window.__layoutDocument.projects[0].factories[0].mechanics.map(m => m.id)};
  });
  assert.deepEqual(count, {writes: 1, ids: [5, 1, 2, 3, 4]});
  assert.deepEqual(errors, []);
  console.log('Reorder passed: ordinary input scope survives awaits, single-mechanism drag uses one write and unchanged order uses none.');
}).catch(error => {console.error(error); process.exitCode = 1;});
