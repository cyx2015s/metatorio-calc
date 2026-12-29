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
  await page.close();
  await checkDropRaces(browser, url);
  console.log('Reorder passed: ordinary input scope survives awaits, single-mechanism drag uses one write and unchanged order uses none.');
}).catch(error => {console.error(error); process.exitCode = 1;});

// pointerAction freezes the drop payload before its animation. Reproduce
// that interval deterministically, including a no-op with unchanged IDs.
async function checkDropRaces(browser, url) {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}}), errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 5);
  await page.addInitScript(() => {
    const project = window.__layoutDocument.projects[0], factory = project.factories[0];
    project.settings.time_scale = 'seconds';
    factory.mechanics = factory.mechanics.slice(2); // 3 ungrouped rows
    const tables = id => {
      const flow = {Custom: {name: 'stock'}};
      const at = id === 2 ? flow : {location: {kind: 'planet', name: 'nauvis'}, flow};
      return {
        targets: [{id: id * 10, flow: at, amount: 1}],
        external_inputs: [{id: id * 10 + 1, flow: at, penalty: 2}],
        target_expressions: [{id: id * 10 + 2, constant: 3, terms: [{id: id * 10 + 3, flow: at, coefficient: 4}]}],
      };
    };
    Object.assign(factory, tables(2));
    project.universes = [{id: 9, name: 'Late drops', ...tables(9), mechanics: [], strict_source: true, strict_sink: false}];
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__drops = {revision: 0, pending: []};
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      if (command === 'sync_document') {
        const snapshot = await invoke(command, args);
        snapshot.revision = window.__drops.revision;
        snapshot.solve_generations = window.__scopeVersions(snapshot.update.document, snapshot.revision);
        return snapshot;
      }
      if (command === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:'universe',result:{revision:0, project: 1, universe: 9, status: {status: 'solved', cost: 0, mechanics: [], flows: []}}};
      if (command === 'dispatch') return new Promise((_, reject) => window.__drops.pending.push(reject));
      return invoke(command, args);
    };
    window.__drop = (zone, type, items, id = items[0].id) => zone.dispatchEvent(new CustomEvent(type, {
      detail: {items, info: {source: 'pointer', id, trigger: type === 'consider' ? 'dragStarted' : 'droppedIntoZone'}},
    }));
    window.__paint = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  });
  await page.goto(url);
  await page.locator('.mech-card').first().waitFor();
  await page.getByRole('button', {name: '列表', exact: true}).click();

  await page.locator('.mech-list').waitFor();
  // Two complete drops, both receipts still pending. Rejecting the first
  // may not revert the second. Rejecting the second restores the World order.
  const order = await page.evaluate(async () => {
    const zone = document.querySelector('.mech-list');
    const rows = () => [...zone.querySelectorAll('[data-mechanic-row]')].map(e => Number(e.dataset.mechanicRow));
    const drop = async (before, after) => {
      const items = ids => ids.map(id => ({id: 'single:' + id, key: 'single:' + id}));
      window.__drop(zone, 'consider', items(before), 'single:3');
      window.__drop(zone, 'finalize', items(after), 'single:3');
      await window.__paint();
    };
    await drop([3, 4, 5], [4, 3, 5]);
    await drop([4, 3, 5], [4, 5, 3]);
    const views = [rows()];
    for (const reject of window.__drops.pending.splice(0)) {
      reject(new Error('rejected reorder'));
      await window.__paint();
      views.push(rows());
    }
    return views;
  });
  const tables = [];

  for (const universe of [false, true]) {
    if (universe) await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.selectUniverse(9);
    });
    await page.locator('.expression-panel .panel-toggle[aria-expanded=false]').click();
    await page.locator('.expr-term').waitFor();
    const seen = await page.evaluate(async universe => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      const project = window.__layoutDocument.projects[0];
      const doc = universe ? project.universes[0] : project.factories[0];
      const scope = {project: 1, factory: doc.id, kind: universe ? 'universe' : 'factory'};
      const check = async (selector, field, items, row, key) => {
        const zone = document.querySelector(selector).parentElement;
        const read = () => Number(document.querySelector(selector).querySelector(field).value);
        const frozen = JSON.parse(JSON.stringify(items(runtime.mechanicFactory(scope))));
        window.__drop(zone, 'consider', frozen);
        row[key] += 10;
        window.__drops.revision++;
        await runtime.refresh();
        await window.__paint();
        const published = read();
        if (!zone.isConnected) throw new Error('drop zone unexpectedly remounted: ' + selector);
        window.__drop(zone, 'finalize', frozen);
        await window.__paint();
        return [published, read()];
      };
      const expression = doc.target_expressions[0];
      return [
        await check('.target-row', 'input.num', f => f.targets, doc.targets[0], 'amount'),
        await check('[data-external-input-id]', 'input.num', () => doc.external_inputs, doc.external_inputs[0], 'penalty'),
        await check('.expr-card', '.expr-const input', f => f.target_expressions, expression, 'constant'),
        await check('.expr-term', 'input.num', f => f.target_expressions[0].terms, expression.terms[0], 'coefficient'),
        window.__drops.pending.length,
      ];
    }, universe);
    tables.push(seen);
  }
  const current = [[11, 11], [12, 12], [13, 13], [14, 14], 0];
  assert.deepEqual({order, tables, errors}, {
    order: [[4, 5, 3], [4, 5, 3], [3, 4, 5]], tables: [current, current], errors: [],
  });
  await page.close();
}
