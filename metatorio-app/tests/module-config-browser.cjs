// Every edit, picker capacity and history step goes through the desktop session.
// Only delivery order, display names and two deliberately sparse tower choices
// are controlled here.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { editSession, peerEdit } = require('./edit-session.cjs');

const q = (id, quality = 'normal') => ({ id, quality });
const nauvis = { kind: 'planet', name: 'nauvis' };
const local = mechanic => ({type:'local', location:nauvis, mechanic});
const recipe = (machine, module_config) => ({type:'recipe', recipe:q('iron-gear-wheel'), machine, module_config});

function editor(page) {
  const panel = page.getByRole('dialog', { name: '插件与插件塔', exact: true });
  const button = name => panel.getByRole('button', { name, exact: true });
  const open = async id => {
    await page.locator('[data-mechanic-id="' + id + '"] .config-preview').click();
    await panel.waitFor();
  };
  return {panel, button, open};
}

// Use the unmodified game data to check both effects of a single paste.
// Productivity changes the iron bill. The tower also changes machine load.
async function vanilla(browser, url) {
  const page = await browser.newPage({viewport:{width:1600,height:1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const machine = q('assembling-machine-2');
  const source = recipe(machine, {
    modules:[q('productivity-module')],
    beacons:[{beacon:q('beacon'),count:1,share:1.5,modules:[[q('speed-module'),2]]}],
  });
  const at = flow => ({location:nauvis,flow});
  await editSession(page, [{
    id:1, settings:{all_accessible:true,ignore_productivity:false},
    factories:[{id:2,name:'装配',settings:{planet:'nauvis'},mechanics:[{id:4,enabled:true,mechanic:source}]}],
    universes:[{id:3,name:'交付',strict_source:true,strict_sink:false,
      mechanics:[{id:5,enabled:true,mechanic:local(recipe(machine))}],
      targets:[{id:6,flow:at({Item:q('iron-gear-wheel')}),amount:27}],
      external_inputs:[{id:7,flow:at({Item:q('iron-plate')}),penalty:1},
        {id:8,flow:at('Electricity'),penalty:0}]}],
  }], {catalog:true,solve:true});
  await page.goto(url, {timeout:60000});
  const {panel,button,open} = editor(page);
  await open(4);
  await button('填满剩余槽').click();
  await panel.locator('.me-slot').nth(1).waitFor();
  await button('复制配置').click();
  await page.keyboard.press('Escape');
  await page.getByRole('button',{name:'交付',exact:true}).click();
  await page.locator('[data-mechanic-id="5"]').waitFor();
  async function delivery(plates, machines) {
    const {status, report} = await page.evaluate(async () => {
      const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.recompute();
      return runtime.solve;
    });
    assert.equal(status.status,'solved');
    const purchase = report.supplies.find(t => t.resource.flow.Item?.id === 'iron-plate');
    const load = status.mechanics.find(row => row.mechanic === 5);
    assert.deepEqual(purchase.resource.location,nauvis);
    assert.deepEqual(load.location,nauvis);
    assert.ok(Math.abs(purchase.amount - plates) < 1e-7, JSON.stringify(purchase));
    assert.ok(Math.abs(load.amount - machines) < 1e-7, JSON.stringify(load));
  }
  // 0.75 speed / 0.5 s per gear. Two productivity modules give +8% yield.
  // Their -10% speed and the beacon's +60% make 2.43 gears/s per machine.
  await delivery(54,18);
  await open(5);
  await button('粘贴配置').click();
  await panel.getByText('已粘贴插件配置').waitFor();
  await page.keyboard.press('Escape');
  await delivery(50,27 / 2.43);
  await page.keyboard.press('Control+z');
  await page.locator('[data-mechanic-id="5"] .tower-module').waitFor({state:'detached'});
  await delivery(54,18);
  await page.keyboard.press('Control+y');
  await page.locator('[data-mechanic-id="5"] .tower-module').waitFor({state:'attached'});
  await delivery(50,27 / 2.43);
  assert.deepEqual(errors,[]);
  await page.close();
}

function prototypes(slots = 2, bonus = 3) {
  const powered = {energy_source:{type:'void'},allowed_effects:['speed','quality']};
  const assembler = {...powered,crafting_categories:['crafting'],crafting_speed:1,module_slots:2};
  const tower = {...powered,module_slots:2,quality_affects_module_slots:true,distribution_effectivity:1};
  return {
    planet:{nauvis:{}},
    quality:{normal:{level:0,next:'rare'},rare:{level:1,next:'legendary',beacon_module_slots_bonus:1,
      mining_drill_module_slots_bonus:bonus,crafting_machine_module_slots_bonus:3},legendary:{level:2}},
    item:{'iron-ore':{},'iron-gear-wheel':{}},
    module:{'speed-module-3':{category:'speed',effect:{speed:0.5}},
      'quality-module-3':{category:'quality',effect:{quality:0.1}}},
    recipe:{'iron-gear-wheel':{enabled:true,allow_speed:true,allow_quality:true,
      results:[{type:'item',name:'iron-gear-wheel',amount:1}]}},
    'assembling-machine':{press:{...assembler,quality_affects_module_slots:true},
      'limited-machine':{...assembler,effect_receiver:{uses_beacon_effects:false}}},
    'mining-drill':{drill:{...powered,resource_categories:['basic-solid'],mining_speed:1,
      module_slots:slots,quality_affects_module_slots:true}},
    resource:{'iron-ore':{category:'basic-solid',minable:{mining_time:1,result:'iron-ore'}}},
    beacon:{beacon:tower,compact:{...tower,module_slots:1}},
  };
}

async function variants(browser, url) {
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const speed = q('speed-module-3','legendary'), quality = q('quality-module-3','rare');
  const original = {modules:[quality,quality,speed],beacons:[
    {beacon:q('beacon','rare'),count:8,share:8,modules:[[speed,16]]},
  ]};
  const mining = module_config => ({type:'mining',resource:'iron-ore',machine:q('drill','rare'),module_config});
  const towerOnly = {modules:[],beacons:original.beacons};
  const overloaded = {modules:[...original.modules,speed,speed],
    beacons:[{beacon:q('beacon'),count:2,share:8,modules:[[speed,6],[speed,2]]}]};
  await editSession(page,[{
    id:1, settings:{all_accessible:true,quality_limit:'legendary'},
    factories:[{id:2,name:'装配',settings:{planet:'nauvis'},mechanics:[
      {id:1,enabled:true,mechanic:recipe(q('press','rare'),original)},
      {id:2,enabled:true,mechanic:recipe(q('limited-machine'))},
      {id:3,enabled:true,mechanic:mining(towerOnly)},
    ]}],
    universes:[{id:7,name:'宇宙工厂',mechanics:[
      {id:101,enabled:true,mechanic:local(mining())},
      {id:102,enabled:true,mechanic:local(mining(overloaded))},
    ]}],
  }], {prototypes:prototypes(),contexts:{
    next:prototypes(),smaller:prototypes(2,0),sealed:prototypes(0,0),maximum:prototypes(65535,65535),
  },solve:true});
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const game = window.game = { attempts: [], pickerReads: [], towerReads: [] };
    const labels = {'iron-ore':'铁矿石',normal:'普通',rare:'稀有',legendary:'传说',
      beacon:'插件塔',compact:'紧凑塔','speed-module-3':'速度插件 3','quality-module-3':'品质插件 3'};
    ipc.invoke = async (command, args) => {
      if (command === 'catalog_index') {
        const catalog = await invoke(command,args);
        for (const row of catalog.entries) if (labels[row.name]) row.localized_name = labels[row.name];
        return catalog;
      }
      if (command === 'mechanic_options') {
        const options = await invoke(command,args);
        if (options?.kind === 'module') game.pickerReads.push([args.mechanic,args.field,options.slots,options.used]);
        if (options?.kind === 'beacon') {
          game.towerReads.push(structuredClone(args));
          // Restrict the real options to two non-interchangeable pairs.
          options.choices = options.choices.filter(({id,quality}) =>
            (id === 'beacon' && quality === 'rare') || (id === 'compact' && quality === 'legendary'));
          if (game.holdTower) {
            game.waiting = true;
            await game.holdTower;
          }
        }
        return options;
      }
      if (command === 'editor_facts' && args.name === 'limited-machine' && game.hold) await game.hold;
      const mutation = args?.message?.action?.action?.mechanic;
      if (command !== 'dispatch' || !mutation) return invoke(command, args);
      const { message, expected } = args;
      const attempt = structuredClone({ expected, message, action:mutation.action.module });
      game.attempts.push(attempt);
      if (game.pauseCommit) {
        await game.pauseCommit;
        game.pauseCommit = null;
        await invoke(command,{expected,message:game.interrupt});
      }
      try {
        const result = await invoke(command,args);
        if (game.interleave) {
          const intervening = await invoke(command,{
            expected:{...expected,revision:result.revision},message:game.interleave,
          });
          if (!intervening.changed) throw Error('The intervening edit had no effect');
        }
        return result;
      } catch (error) {
        attempt.error = error;
        throw error;
      }
    };
  });
  await page.goto(url);
  const {panel,button,open} = editor(page);
  const attempts = () => page.evaluate(() => window.game.attempts);
  const idle = () => page.waitForFunction(() => !window.game.runtime.busy);
  const guard = () => page.evaluate(() => window.game.runtime.captureEdit(1));
  const saved = id => page.evaluate(id => window.game.runtime.selectedScope.mechanics
    .find(row => row.id === id).mechanic.modules,id);
  const other = (mechanic,module,target = {factory:2}) => ({scope:'edit',action:{project:1,
    target,action:{mechanic:{mechanic,action:{module}}}}});
  const share = value => other(1,{'set-beacon-share':{beacon:0,share:value}});
  const reload = context => peerEdit(page,{scope:'project',action:{project:1,action:{'set-context':{context}}}});
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.game.runtime = runtime;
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
  const initial = await guard();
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
    request: {...initial, scope:{factory:2}},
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
  assert.deepEqual(await saved(1), filled, 'the fill preserves towers and last module quality');
  assert.ok(await button('填满剩余槽').isDisabled());
  assert.deepEqual(first.expected,initial);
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
  const firstCount = await guard();
  await count.fill('9');
  await count.press('Enter');
  await idle();
  const secondCount = await guard();
  assert.notEqual(firstCount.revision,secondCount.revision);
  await count.fill('10');
  await count.press('Enter');
  await idle();
  assert.deepEqual((await attempts()).slice(2).map(a => a.expected), [firstCount,secondCount]);
  assert.equal(await count.inputValue(), '10', 'consecutive changes can advance after a confirmed receipt');
  assert.equal((await saved(1)).beacons[0].count,10);

  // A second window changes the document before blur, then between receipt and refresh.
  await count.focus();
  const focused = await peerEdit(page,share(7));
  await count.fill('11');
  await count.press('Tab');
  await idle();
  const stale = (await attempts()).at(-1);
  assert.equal(stale.error.code,'stale-edit');
  await panel.getByText(stale.error.message).waitFor();
  assert.deepEqual(stale.expected,focused);
  assert.equal(await count.inputValue(), '10');
  const latest = await guard();
  await page.evaluate(message => window.game.interleave = message,share(6));
  await count.fill('12');
  await count.press('Enter');
  await idle();
  await count.fill('13');
  await count.press('Tab');
  await idle();
  assert.deepEqual((await attempts()).slice(-2).map(a => a.expected), [latest,latest]);
  assert.equal((await attempts()).at(-1).error.code,'stale-edit');
  assert.equal(await count.inputValue(), '12', 'an intervening edit cannot be mistaken for our own receipt');
  assert.equal((await saved(1)).beacons[0].share,6);

  // The text alone does not identify a draft. A re-focused control can contain
  // the same value when a previous request eventually fails.
  await page.evaluate(message => {
    const game = window.game;
    game.interleave = null;
    game.interrupt = message;
    game.pauseCommit = new Promise(resolve => game.resume = resolve);
  },share(5));
  await count.fill('14');
  await count.press('Tab');
  await page.waitForFunction(() => window.game.runtime.busy);
  await count.focus();
  await count.fill('14');
  await page.evaluate(() => window.game.resume());
  await idle();
  assert.equal((await attempts()).at(-1).error.code,'stale-edit');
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
  const unchanged = await guard();
  await button('粘贴配置').click();
  await panel.getByRole('status').waitFor();
  assert.equal(await panel.getByRole('status').innerText(),(await attempts()).at(-1).error.message);
  assert.deepEqual(await guard(),unchanged);
  assert.deepEqual((await attempts()).at(-1).action['replace-config'].config, filled,
    'the default paste must reach the World unmodified, even when the menu knows the machine limits');
  assert.equal(await panel.locator('.me-slot').count(), 0, 'rejected replacement cannot partially change the menu');
  const adjust = () => button('调整后粘贴…').click();
  const approve = () => button('确认调整并粘贴').click();
  await adjust();
  await panel.getByText(/舍弃末尾 3 个机器插件.*跳过全部 1 组插件塔.*2 个机器插件和 0 组插件塔/s).waitFor();
  await button('取消').click();
  assert.equal((await attempts()).length, before + 1, 'review and cancellation do not dispatch edits');
  await adjust();
  const reviewed = await peerEdit(page,other(2,{'set-module-slot':{slot:0,module:speed}}));
  await approve();
  await panel.getByRole('status').waitFor();
  const conflict = (await attempts()).at(-1);
  assert.equal(conflict.error.code,'stale-edit');
  assert.deepEqual(conflict.expected,reviewed,'confirmation uses the reviewed guard');
  assert.deepEqual((await saved(2)).modules,[speed]);
  await adjust();
  await approve();
  await panel.getByText('已按确认的调整粘贴配置').waitFor();
  assert.equal((await attempts()).length, before + 3);
  assert.deepEqual((await attempts()).at(-1).action['replace-config'].config, {
    modules: filled.modules.slice(0, 2), beacons: [],
  });
  assert.deepEqual(await saved(2),{modules:[quality,quality],beacons:[]});

  // Closing the menu while the next generation of data is loading cancels the paste.
  await adjust();
  await page.evaluate(() => {
    const game = window.game;
    game.hold = new Promise(resolve => game.release = resolve);
  });
  await reload('next');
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
  assert.deepEqual(await saved(101),filled);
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
  await page.keyboard.press('Escape');
  await open(102);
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
  assert.deepEqual((await saved(102)).beacons[0].modules,[[speed,4],[speed,2]]);
  await quantity(5);
  await panel.getByText(/超出槽位上限.*2 座塔 × 每塔 2 槽 = 4/).waitFor();
  assert.equal(await firstStack.inputValue(), '4');
  assert.equal((await attempts()).length, writes.length + 1, 'still reject growth above capacity');

  const online = await reload(null);
  const generation = (await guard()).context_generation;
  assert.notEqual(generation,online.context_generation);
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
  assert.deepEqual((await saved(102)).beacons[0].modules,[[speed,0],[speed,2]]);

  // The same machine can outlive its prototype or lose its quality bonus.
  // Never inflate its advertised capacity to match an imported configuration.
  const label = panel.locator('.me-slots-row .me-label');
  const installed = i => panel.locator('.me-slot .icon-btn').nth(i - 1);
  const prior = (await attempts()).length;
  await label.filter({hasText:'设备数据不可用'}).waitFor();
  assert.match(await label.textContent(), /5\/\?/);
  assert.ok(await installed(1).isDisabled());
  await button('移除插件槽 5').click();
  await label.filter({hasText:'4/?'}).waitFor();
  await reload('smaller');
  await label.filter({hasText:'4/2'}).waitFor();
  assert.match(await label.textContent(), /超出容量的 2 个插件仅可移除/);
  assert.ok(await installed(2).isEnabled());
  assert.ok(await installed(3).isDisabled());
  assert.ok(await button('填满剩余槽').isDisabled());
  await button('移除插件槽 4').click();
  await label.filter({hasText:'3/2'}).waitFor();
  await reload('sealed');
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
    request:{...expected, scope:{universe:7}}, mechanic:102, field:{beacon:{beacon:[0,null,1][i]}},
  })));
  const kept = await saved(102);
  assert.deepEqual(kept.beacons.map(b => b.beacon),[same,q('compact','legendary')]);
  assert.deepEqual(kept.beacons[0].modules,[[speed,0],[speed,2]]);
  assert.deepEqual(kept.beacons[1].modules,[]);
  assert.deepEqual(await saved(101),filled);
  // A lookup is tied to the exact revision and cannot open on a later row.
  await page.evaluate(() => { game.holdTower = new Promise(resolve => game.releaseTower = resolve); });
  await button('+ 添加插件塔').click();
  await page.waitForFunction(() => window.game.waiting);
  await peerEdit(page,other(102,{'set-beacon-share':{beacon:0,share:6}},{universe:7}));
  await page.evaluate(async () => {
    game.releaseTower();
    await new Promise(requestAnimationFrame);
  });
  assert.equal(await picker.count(), 0);

  // Maximum base slots plus maximum quality bonus on a beacon-only source.
  // Keep the final slot addressable without constructing a control per slot.
  await page.keyboard.press('Escape');
  await reload('maximum');
  await page.evaluate(() => window.game.runtime.selectScope({project:1,target:{factory:2}}));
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
  const priorGuard = await guard();
  await button('粘贴配置').click();
  await panel.getByRole('status').waitFor();
  const rejected = (await attempts()).slice(priorPaste);
  assert.deepEqual(rejected.map(w => w.action), [{'replace-config': {config: towerOnly}}]);
  assert.equal(await panel.getByRole('status').innerText(),rejected[0].error.message);
  assert.deepEqual(await guard(),priorGuard);
  assert.deepEqual(await saved(2),
    {modules: filled.modules.slice(0, 2), beacons: []}, 'incompatible towers must never clear installed modules');
  assert.equal(await panel.locator('.me-slot').count(), 2);
  assert.deepEqual(errors, []);
  await page.close();
}

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5383) }, async (browser, url) => {
  await vanilla(browser,url);
  await variants(browser,url);
  console.log('Atomic module editor passed: factory and universe, quality slots, focus guards and delayed responses.');
}).catch(error => { console.error(error); process.exitCode = 1; });
