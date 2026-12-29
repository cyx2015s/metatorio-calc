// Exercise the actual menu, command encoder and refresh path. The Rust integration
// tests cover validation and history. This IPC fixture records every attempted write.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5383) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 3);
  await page.addInitScript(() => {
    const project = window.__layoutDocument.projects[0];
    const [source, target, mining] = project.factories[0].mechanics;
    source.mechanic.machine.quality = mining.mechanic.machine.quality = 'rare';
    target.mechanic.machine.id = 'limited-machine';
    target.mechanic.modules = { modules: [], beacons: [] };
    const location = { kind: 'planet', name: 'nauvis' };
    const local = { id: 101, enabled: true, location, mechanic: structuredClone(mining.mechanic) };
    project.universes = [{ id: 7, name: '宇宙工厂', external_inputs: [], strict_source: true, strict_sink: false,
      mechanics: [local], targets: [], target_expressions: [] }];

    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const game = window.game = { revision: 1, generation: 7, attempts: [], pickerReads: [], towerReads: [] };
    // The menu reads the prototype display stats. The selector requests
    // effective slot counts from the pinned World. Both see the same catalog.
    const machineSlots = game.machineSlots = { module_slots: 2, module_slots_by_quality: { rare: 5 } };
    window.__catalogSource = () => ({installation:game.offline ? null : game.generation});
    const towerSlots = { module_slots: 2, module_slots_by_quality: { rare: 3 } };
    ipc.invoke = async (command, args) => {
      if (command === 'sync_document') {
        const stamps = [[1, game.generation]];
        return { ...await invoke(command, args), revision: game.revision,
          context_generations: game.offline ? [] : stamps, offline_generations: game.offline ? stamps : [] };
      }
      if (command === 'catalog_index') {
        const catalog = await invoke(command, args);
        const tower = catalog.entries.find(e => e.kind === 'beacon' && e.name === 'beacon');
        return { ...catalog, entries: [...catalog.entries, { ...tower, name: 'compact', localized_name: '紧凑塔' }] };
      }
      if (command === 'mechanic_options' && args.field?.beacon) {
        game.towerReads.push(structuredClone(args));
        if (game.holdTower) await game.holdTower;
        return { kind: 'beacon', choices: args.mechanic === 2 ? [] : [
          { id: 'beacon', quality: 'rare' }, { id: 'compact', quality: 'legendary' },
        ] };
      }
      if (command === 'mechanic_options' && (args.field === 'module' || args.field?.['beacon-module'])) {
        const options = await invoke(command, args);
        const row = args.request.scope.universe === 7 ? local.mechanic
          : project.factories[0].mechanics.find(m => m.id === args.mechanic).mechanic;
        const tower = args.field === 'module' ? null : row.modules.beacons[args.field['beacon-module'].beacon];
        const slots = tower
          ? (towerSlots.module_slots_by_quality[tower.beacon.quality] ?? towerSlots.module_slots) * tower.count
          : (machineSlots.module_slots_by_quality[row.machine.quality] ?? machineSlots.module_slots);
        game.pickerReads.push([args.mechanic, args.field, slots, options.used]);
        return { ...options, slots };
      }
      if (command === 'editor_facts') {
        if (game.offline) return null;
        const detail = await invoke(command, args);
        if (args.kind === 'beacon') return { ...detail, ...towerSlots };
        if (args.kind.device?.kind === 'recipe' || args.kind.device?.kind === 'mining') {
          if (game.hold) await game.hold;
          return { ...detail, ...machineSlots,
            uses_beacon_effects: args.name !== 'limited-machine' };
        }
        return detail;
      }
      if (command === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:'universe',result:{revision:0,  project: 1, universe: 7, status: { status: 'solved', cost: 0, mechanics: [], flows: [] } }};
      const mutation = args?.message?.action?.action?.mechanic;
      if (command !== 'dispatch' || !mutation) return invoke(command, args);

      const { message, expected } = args;
      if (message.scope !== 'edit') throw Error('expected a scoped module edit');
      const mechanic = message.action.target.universe === 7 ? local.mechanic
        : project.factories[0].mechanics.find(entry => entry.id === mutation.mechanic).mechanic;
      const action = mutation.action.module;
      game.attempts.push(structuredClone({ expected, message, action }));
      if (game.pauseCommit) await game.pauseCommit;
      if (expected?.session !== 'browser' || expected.project !== 1 || expected.revision !== game.revision
          || expected.context_generation !== game.generation) throw { code: 'stale-edit', message: '原配置已更新' };
      if (game.reject) throw { code: 'invalid-config', message: '此设备不支持该插件' };
      const row = mechanic.modules.beacons[0];
      if (action['replace-config']) {
        const {config} = action['replace-config'];
        if (mechanic.machine.id === 'limited-machine') {
          if (config.beacons.length) throw {code: 'invalid-config', message: '此机器不接收插件塔'};
          if (config.modules.length > 2) throw {code: 'invalid-config', message: '此机器最多安装两个插件'};
        }
        mechanic.modules = structuredClone(config);
      }
      else if (action['set-module-slot']) {
        const { slot, module } = action['set-module-slot'];
        const installed = mechanic.modules.modules;
        if (module === null) installed.splice(slot, 1);
        else if (slot < installed.length) installed[slot] = structuredClone(module);
        else while (installed.length <= slot) installed.push(structuredClone(module));
      }
      else if (action['add-beacon']) {
        mechanic.modules.beacons.push({beacon: structuredClone(action['add-beacon'].beacon), count: 1, share: 1, modules: []});
      }
      else if (action['set-beacon']) {
        const {beacon, value} = action['set-beacon'];
        mechanic.modules.beacons[beacon].beacon = structuredClone(value);
      }
      else if (action['set-beacon-count']) row.count = action['set-beacon-count'].count;
      else if (action['set-beacon-share']) row.share = action['set-beacon-share'].share;
      else if (action['set-beacon-module-count']) {
        const { module, count } = action['set-beacon-module-count'];
        row.modules[module][1] = count;
      }
      else throw Error('unexpected module action: ' + JSON.stringify(action));
      const revision = ++game.revision;
      if (game.interleave) game.revision++;
      return { revision, changed: true, created: [], commands: [], history: { can_undo: true, can_redo: false } };
    };
  });
  await page.goto(url);
  const panel = page.getByRole('dialog', { name: '插件与插件塔', exact: true });
  const button = name => panel.getByRole('button', { name, exact: true });
  const open = async id => {
    await page.locator('[data-mechanic-id="' + id + '"] .config-preview').click();
    await panel.waitFor();
  };
  const attempts = () => page.evaluate(() => window.game.attempts);
  const idle = () => page.waitForFunction(() => !window.game.runtime.busy);
  const original = await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.game.runtime = runtime;
    return window.__layoutDocument.projects[0].factories[0].mechanics[0].mechanic.modules;
  });
  // Mining stores a resource name only. Its machine has a separate grade.
  await page.locator('[data-mechanic-id="3"] .primary').click();
  const picker = page.locator('.backdrop [aria-modal="true"]');
  const selected = () => picker.locator('.sg-items > button.active').getAttribute('aria-label');
  const grade = () => picker.locator('.q-chip.active').getAttribute('aria-label');
  assert.equal(await selected(), '铁矿石');
  assert.equal(await picker.locator('.q-chip').count(), 0);
  await page.keyboard.press('Escape');
  await page.locator('[data-mechanic-id="3"] .machine-button').click();
  assert.equal(await grade(), '稀有');
  await page.keyboard.press('Escape');

  await open(1);
  await button('空插件槽 5').waitFor();
  // Both base capacities are already full. The rare variants still have room.
  await button('空插件槽 4').click();
  await picker.getByText('选择插件', { exact: true }).waitFor();
  await page.keyboard.press('Escape');
  await button('+ 塔内插件').click();
  await picker.getByText('选择塔内插件', { exact: true }).waitFor();
  assert.equal(await grade(), '普通', 'a new stack does not inherit its neighbour');
  assert.deepEqual(await page.evaluate(() => window.game.pickerReads),
    [[1, 'module', 5, 3], [1, { 'beacon-module': { beacon: 0 } }, 24, 16]]);
  await page.keyboard.press('Escape');
  // Replacing a tower or a stack must start with that exact stored grade.
  await button('选择插件塔').click();
  assert.equal(await selected(), '插件塔');
  assert.equal(await grade(), '稀有');
  const search = picker.getByLabel('搜索原型');
  const confirm = picker.locator('.foot-actions .primary');
  const choices = () => picker.locator('.sg-items > button').evaluateAll(buttons => buttons.map(b => b.getAttribute('aria-label')));
  assert.deepEqual(await page.evaluate(() => window.game.towerReads), [{
    request: {session: 'browser', project: 1, scope: {factory: 2}, revision: 1, context_generation: 7},
    mechanic: 1, field: {beacon: {beacon: 0}},
  }]);
  assert.deepEqual(await choices(), ['插件塔']);
  assert.ok(await picker.getByRole('button', {name: '普通', exact: true}).isDisabled());
  await search.press('Alt+1');
  assert.equal(await grade(), '稀有', 'a disabled quality is also disabled on the keyboard');
  await search.press('Alt+3');
  assert.equal(await grade(), '传说');
  assert.deepEqual(await choices(), ['紧凑塔']);
  assert.ok(await confirm.isDisabled(), 'the old tower cannot be crossed with an unrelated quality');
  await search.press('Enter');
  await search.fill('beacon');
  await search.press('Enter');
  assert.equal(await picker.locator('.search-list button').count(), 0);
  assert.ok(await picker.isVisible());
  await page.keyboard.press('Escape');
  await button('选择塔内插件').click();
  assert.equal(await selected(), '速度插件 3');
  assert.equal(await grade(), '传说');
  await picker.getByRole('button', { name: '品质插件 3', exact: true }).click();
  assert.equal(await selected(), '品质插件 3');
  assert.equal(await grade(), '传说');
  await page.keyboard.press('Escape');
  assert.equal((await attempts()).length, 0);
  await button('填满剩余槽').click();
  await panel.locator('.me-slot').nth(4).waitFor();
  const filled = { ...original, modules: [...original.modules, original.modules.at(-1), original.modules.at(-1)] };
  const [first] = await attempts();
  assert.equal((await attempts()).length, 1);
  assert.deepEqual(first.action, { 'set-module-slot': { slot: 4, module: original.modules.at(-1) } },
    'fill through one guarded slot edit, without transmitting a copy of every module or tower');
  assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[0].factories[0].mechanics[0].mechanic.modules),
    filled, 'the fill preserves towers and last module quality');
  assert.ok(await button('填满剩余槽').isDisabled());
  assert.deepEqual(first.expected, { session: 'browser', project: 1, revision: 1, context_generation: 7 });
  await button('复制配置').click();

  const total = panel.locator('.me-beacon-module input');
  await total.fill('25');
  await total.press('Tab');
  await panel.getByText(/每塔 3 槽/).waitFor();
  assert.equal(await total.inputValue(), '16');
  await total.fill('24');
  await total.press('Enter');
  await total.press('Tab');
  await idle();
  assert.equal((await attempts()).length, 2, 'Enter followed by blur commits once');
  assert.equal((await attempts()).at(-1).action['set-beacon-module-count'].count, 24);

  const count = panel.locator('.me-num input').first();
  await count.fill('9');
  await count.press('Enter');
  await idle();
  await count.fill('10');
  await count.press('Enter');
  await idle();
  assert.deepEqual((await attempts()).slice(2).map(a => a.expected.revision), [3, 4]);
  assert.equal(await count.inputValue(), '10', 'consecutive changes can advance after a confirmed receipt');

  // A second window changes the document before blur, then between receipt and refresh.
  await count.focus();
  await page.evaluate(async () => { window.game.revision++; await window.game.runtime.refresh(); });
  await count.fill('11');
  await count.press('Tab');
  await panel.getByText('原配置已更新').waitFor();
  assert.equal((await attempts()).at(-1).expected.revision, 5);
  assert.equal(await count.inputValue(), '10');
  await page.evaluate(() => window.game.interleave = true);
  await count.fill('12');
  await count.press('Enter');
  await idle();
  await count.fill('13');
  await count.press('Tab');
  await idle();
  assert.deepEqual((await attempts()).slice(-2).map(a => a.expected.revision), [6, 6]);
  assert.equal(await count.inputValue(), '12', 'an intervening edit cannot be mistaken for our own receipt');
  await page.evaluate(() => window.game.interleave = false);

  // The text alone does not identify a draft. A re-focused control can contain
  // the same value when a previous request eventually fails.
  await page.evaluate(() => {
    const game = window.game;
    game.reject = true;
    game.pauseCommit = new Promise(resolve => game.resume = resolve);
  });
  await count.fill('14');
  await count.press('Tab');
  await page.waitForFunction(() => window.game.runtime.busy);
  await count.focus();
  await count.fill('14');
  await page.evaluate(() => window.game.resume());
  await idle();
  assert.equal(await count.inputValue(), '14', 'a late failure cannot erase a newer draft');
  await count.fill('12');
  await count.press('Tab');

  await page.keyboard.press('Escape');
  await open(2);
  await button('空插件槽 2').waitFor();
  await button('+ 添加插件塔').click();
  await page.getByText('当前配置下没有可添加的插件塔', {exact:true}).waitFor();
  assert.equal(await picker.count(), 0, 'an empty answer never opens a free catalog');
  const before = (await attempts()).length;
  await page.evaluate(() => window.game.reject = true);
  await button('粘贴配置').click();
  await panel.getByText('此设备不支持该插件').waitFor();
  assert.deepEqual((await attempts()).at(-1).action['replace-config'].config, filled,
    'the default paste must reach the World unmodified, even when the menu knows the machine limits');
  assert.equal(await panel.locator('.me-slot').count(), 0, 'rejected replacement cannot partially change the menu');
  await page.evaluate(() => window.game.reject = false);
  const adjust = () => button('调整后粘贴…').click();
  const approve = () => button('确认调整并粘贴').click();
  await adjust();
  await panel.getByText(/舍弃末尾 3 个机器插件.*跳过全部 1 组插件塔.*2 个机器插件和 0 组插件塔/s).waitFor();
  await button('取消').click();
  assert.equal((await attempts()).length, before + 1, 'review and cancellation do not dispatch edits');
  await adjust();
  const reviewed = await page.evaluate(async () => {
    const game = window.game, before = game.revision++;
    await game.runtime.refresh();
    return before;
  });
  await approve();
  await panel.getByText('原配置已更新').waitFor();
  assert.equal((await attempts()).at(-1).expected.revision, reviewed, 'confirmation uses the reviewed guard');
  assert.equal(await panel.locator('.me-slot').count(), 0);
  await adjust();
  await approve();
  await panel.getByText('已按确认的调整粘贴配置').waitFor();
  assert.equal((await attempts()).length, before + 3);
  assert.deepEqual((await attempts()).at(-1).action['replace-config'].config, {
    modules: filled.modules.slice(0, 2), beacons: [],
  });

  // Closing the menu while the next generation of data is loading cancels the paste.
  await adjust();
  await page.evaluate(async () => {
    const game = window.game;
    game.hold = new Promise(resolve => game.release = resolve);
    game.generation++;
    await game.runtime.refresh();
  });
  await button('确认调整并粘贴').waitFor({state:'detached'});
  await button('粘贴配置').click();
  assert.ok(await button('粘贴配置').isDisabled());
  await page.keyboard.press('Escape');
  await panel.waitFor({ state: 'detached' });
  await page.evaluate(() => window.game.release());
  await page.getByRole('button', { name: '宇宙工厂', exact: true }).click();
  await open(101);
  assert.equal((await attempts()).length, before + 3, 'closed menu cannot commit a late lookup');
  await button('粘贴配置').click();
  await panel.getByText('已粘贴插件配置').waitFor();
  const writes = await attempts();
  assert.equal(writes.length, before + 4);
  assert.deepEqual(writes.at(-1).message, { scope: 'edit', action: {
    project: 1, target: { universe: 7 }, action: { mechanic: { mechanic: 101, action: {
      module: { 'replace-config': { config: filled } },
    } } },
  } }, 'original clipboard survives a separately approved adjustment and later edits');

  // Like runtime/tests/module_config.rs, import an overloaded tower.
  // Two normal beacons have four slots. Improving [6, 2] to [4, 2]
  // must be possible without clearing either stack or changing the towers.
  await page.evaluate(async () => {
    const tower = window.__layoutDocument.projects[0].universes[0].mechanics[0].mechanic.modules.beacons[0];
    tower.beacon.quality = 'normal';
    tower.count = 2;
    tower.modules[0][1] = 6;
    tower.modules.push([structuredClone(tower.modules[0][0]), 2]);
    window.game.revision++;
    await window.game.runtime.refresh();
  });
  const firstStack = total.first();
  const quantity = async value => {
    await firstStack.fill(String(value));
    await firstStack.press('Tab');
    await idle();
  };
  await total.nth(1).waitFor();
  assert.equal(await firstStack.inputValue(), '6');
  await quantity(4);
  assert.equal((await attempts()).length, writes.length + 1, 'allow a partial repair');
  await quantity(5);
  await panel.getByText(/超出槽位上限.*2 座塔 × 每塔 2 槽 = 4/).waitFor();
  assert.equal(await firstStack.inputValue(), '4');
  assert.equal((await attempts()).length, writes.length + 1, 'still reject growth above capacity');

  const generation = await page.evaluate(async () => {
    window.game.offline = true;
    window.game.generation++;
    await window.game.runtime.refresh();
    return window.game.generation;
  });
  await quantity(2);
  assert.equal(await firstStack.inputValue(), '2');
  await quantity(3);
  await panel.getByText(/插件塔或游戏数据已变更或不可用/).waitFor();
  assert.equal(await firstStack.inputValue(), '2');
  await quantity(0);
  assert.equal(await total.nth(1).inputValue(), '2');
  const repairs = (await attempts()).slice(writes.length);
  assert.deepEqual(repairs.map(a => a.action['set-beacon-module-count']),
    [4, 2, 0].map(count => ({ beacon: 0, module: 0, count })));
  assert.deepEqual(repairs.slice(1).map(a => a.expected.context_generation), [generation, generation]);

  // The same machine can outlive its prototype or lose its quality bonus.
  // Never inflate its advertised capacity to match an imported configuration.
  const label = panel.locator('.me-slots-row .me-label');
  const installed = i => panel.locator('.me-slot .icon-btn').nth(i - 1);
  const reload = async slots => page.evaluate(async slots => {
    const game = window.game;
    game.offline = false;
    game.machineSlots.module_slots_by_quality.rare = slots;
    game.generation++;
    await game.runtime.refresh();
  }, slots);
  const prior = (await attempts()).length;
  await label.filter({hasText:'设备数据不可用'}).waitFor();
  assert.match(await label.textContent(), /5\/\?/);
  assert.ok(await installed(1).isDisabled());
  await button('移除插件槽 5').click();
  await label.filter({hasText:'4/?'}).waitFor();
  await reload(2);
  await label.filter({hasText:'4/2'}).waitFor();
  assert.match(await label.textContent(), /超出容量的 2 个插件仅可移除/);
  assert.ok(await installed(2).isEnabled());
  assert.ok(await installed(3).isDisabled());
  assert.ok(await button('填满剩余槽').isDisabled());
  await button('移除插件槽 4').click();
  await label.filter({hasText:'3/2'}).waitFor();
  await reload(0);
  await label.filter({hasText:'3/0'}).waitFor();
  assert.match(await label.textContent(), /当前机器无插件槽，已装插件仅可移除/);
  assert.equal(await panel.locator('.me-slot .icon-btn[aria-disabled="true"]').count(), 3);
  assert.equal(await button('填满剩余槽').count(), 0);
  await button('移除插件槽 2').click();
  await label.filter({hasText:'2/0'}).waitFor();
  assert.deepEqual((await attempts()).slice(prior).map(a => a.action['set-module-slot']),
    [4, 3, 1].map(slot => ({ slot, module: null })));

  // Repair an imported invalid pair in the universe. Keep the original
  // tower until a replacement is explicitly confirmed, even on Enter.
  const beforeTowers = (await attempts()).length;
  await button('选择插件塔').click();
  await picker.getByText('当前品质不可用，请重选').waitFor();
  await search.press('Enter');
  assert.ok(await confirm.isDisabled());
  await picker.locator('.q-chip[aria-label="稀有"]').click();
  assert.equal(await selected(), '插件塔');
  assert.equal((await attempts()).length, beforeTowers);
  await confirm.click();
  await idle();

  // A second group may share its tower ID and quality with the first.
  // Different module loads and shares are distinct configurations.
  await button('+ 添加插件塔').click();
  assert.equal(await grade(), '稀有');
  await search.press('Enter');
  await panel.locator('.me-beacon').nth(1).waitFor();
  await button('选择插件塔').nth(1).click();
  await search.press('Alt+3');
  await search.press('ArrowDown');
  await search.press('Enter');
  await idle();
  const same = {id:'beacon', quality:'rare'};
  const towerWrites = (await attempts()).slice(beforeTowers);
  assert.deepEqual(towerWrites.map(w => w.action), [
    {'set-beacon': {beacon:0, value:same}},
    {'add-beacon': {beacon:same}},
    {'set-beacon': {beacon:1, value:{id:'compact',quality:'legendary'}}},
  ]);
  const reads = await page.evaluate(() => window.game.towerReads.slice(-3));
  assert.deepEqual(reads, towerWrites.map(({expected}, i) => ({
    request:{...expected, scope:{universe:7}}, mechanic:101, field:{beacon:{beacon:[0,null,1][i]}},
  })));
  // A lookup is tied to the exact revision and cannot open on a later row.
  await page.evaluate(() => { game.holdTower = new Promise(resolve => game.releaseTower = resolve); });
  await button('+ 添加插件塔').click();
  await page.evaluate(async () => {
    game.revision++;
    await game.runtime.refresh();
    game.releaseTower();
    await new Promise(requestAnimationFrame);
  });
  assert.equal(await picker.count(), 0);

  // Maximum base slots plus maximum quality bonus on a beacon-only source.
  // Keep the final slot addressable without constructing a control per slot.
  await page.keyboard.press('Escape');
  const towerOnly = await page.evaluate(async () => {
    const game = window.game;
    const mining = window.__layoutDocument.projects[0].factories[0].mechanics[2].mechanic;
    mining.modules = {modules: [], beacons: mining.modules.beacons};
    game.machineSlots.module_slots_by_quality.rare = 131070;
    game.generation++;
    game.revision++;
    await game.runtime.refresh();
    await game.runtime.selectFactory(2);
    return mining.modules;
  });
  await open(3);
  await label.filter({hasText:'0/131070'}).waitFor();
  assert.ok(await button('填满剩余槽').isDisabled());
  const pageNumber = panel.getByLabel('插件槽页码');
  assert.ok(await panel.locator('.me-slots .empty').count() <= 8);
  await pageNumber.fill(await pageNumber.getAttribute('max'));
  await pageNumber.press('Tab');
  await button('空插件槽 131070').waitFor();
  assert.ok(await panel.locator('.me-slots .empty').count() <= 8);
  await button('复制配置').click();
  await page.keyboard.press('Escape');
  await open(2);
  await label.filter({hasText:'2/2'}).waitFor();
  const priorPaste = (await attempts()).length;
  assert.equal(await button('调整后粘贴…').count(), 0, 'discarding the entire clipboard is not an adjustment');
  await button('粘贴配置').click();
  await panel.getByText('此机器不接收插件塔').waitFor();
  const rejected = (await attempts()).slice(priorPaste);
  assert.deepEqual(rejected.map(w => w.action), [{'replace-config': {config: towerOnly}}]);
  assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[0].factories[0].mechanics[1].mechanic.modules),
    {modules: filled.modules.slice(0, 2), beacons: []}, 'incompatible towers must never clear installed modules');
  assert.equal(await panel.locator('.me-slot').count(), 2);
  assert.deepEqual(errors, []);
  console.log('Atomic module editor passed: factory and universe, quality slots, focus guards and delayed responses.');
}).catch(error => { console.error(error); process.exitCode = 1; });
