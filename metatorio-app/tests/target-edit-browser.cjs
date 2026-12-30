// Exercise real desktop dispatch and synchronization. Delay an IPC request
// or collect multiple publications before refresh, without reimplementing guards.
const { withBrowser } = require('./browser-harness.cjs');
const { editSession } = require('./edit-session.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5396) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1500, height: 870 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const f = { id:2, name:'铸造', settings:{planet:'nauvis'} }, u = { id:9, name:'星港' };
  const hot = { Fluid: { name: 'steam', temperature: [500, 500] } };
  const warm = { Fluid: { name: 'steam', temperature: [165.25, 330.75] } };
  for (const owner of [f, u]) {
    const local = flow => owner === f ? flow : { flow, location: { kind: 'planet', name: 'nauvis' } };
    owner.overrides = [{ field: 'time_scale', value: 'minutes' }];
    owner.targets = ['iron-plate', 'iron-ore'].map((id, index) => ({
      id: index + 1, amount: 1, flow: local({ Item: { id, quality: 'normal' } }),
    }));
    owner.external_inputs = owner.targets.map(({ id, flow }) => ({ id: 10 + id, flow, penalty: 60 }));
    owner.targets.push({ id: 5, flow: local(hot), amount: 1 });
    owner.external_inputs.push({ id: 15, flow: local(warm), penalty: 60 });
    owner.target_expressions = [{ id: 3, constant: 7, terms: [
      { id: 4, flow: local({ Fluid: { name: 'water', temperature: [15, 100] } }), coefficient: 1 },
    ] }];
  }
  await editSession(page, [{ id:1, name:'时间单位', settings:{time_scale:'seconds', all_accessible:true}, factories:[f], universes:[u] }]);
  await page.addInitScript(() => {
    const base = window.__TAURI_INTERNALS__.invoke;
    const probe = window.probe = {
      writes: [], plans: [],
      get guard() { return this.runtime.captureEdit(1); },
      get rev() { return this.guard.revision; },
      owner(kind) {
        const project = this.runtime.document.projects[0];
        return (kind === 'factory' ? project.factories : project.universes)[0];
      },
      async aba(kind) {
        // Another editor changes and restores the unit between two UI reads.
        const target = kind === 'factory' ? {factory:2} : {universe:9};
        let expected = this.guard;
        for (const value of ['hours','minutes']) {
          const action = {'set-value':{field:'time_scale',value}};
          const result = await base('dispatch', {expected, message:{scope:'settings', action:{project:1,target,action}}});
          if (!result.changed) throw Error('missing intermediate publication');
          expected = {...expected, revision:result.revision};
        }
        await this.runtime.refresh();
      },
    };
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === 'editor_facts' && args.kind === 'fluid') {
        // Failure to fetch selector defaults should not prevent editing a
        // known flow. The backend can still validate its explicit range.
        if (args.name === 'water') return null;
        if (args.name === 'land') {
          await new Promise(resolve => { probe.finishLookup = resolve; });
          return null;
        }
        const detail = await base(cmd, args);
        if (args.name === 'lava') return { ...detail, fluid_temperature_range: null };
        if (args.name === 'steam') return { ...detail, default_temperature: 15.25, maximum_temperature: 15.75,
          fluid_temperature_range: [15.25, 15.75] };
        return detail;
      }
      if (cmd !== 'dispatch') return base(cmd, args);
      const edit = args.message.action.action;
      if (args.message.scope === 'edit' && edit.solve) {
        // Observe when planning would start, independently of the time it takes to solve.
        if (edit.solve === 'auto-plan') probe.plans.push({
          constant: probe.owner('factory').target_expressions[0].constant, expected: args.expected,
        });
        return {changed:false, revision:probe.rev, history:probe.runtime.history, created:{}, commands:[]};
      }
      // The real wire is JSON. A location read from a reactive document
      // may still be a Svelte proxy at the Tauri invoke boundary.
      probe.writes.push(JSON.parse(JSON.stringify(args)));
      if (probe.delay) {
        probe.delay = false;
        await new Promise(resolve => { probe.release = resolve; });
      }
      return base(cmd, args);
    };
  });
  await page.goto(url, { timeout: 60000 });
  const amounts = page.locator('.targets-panel [aria-label="目标数量"]');
  const amount = amounts.first();
  await amount.waitFor({ timeout: 60000 });
  await page.evaluate(async () => { window.probe.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime; });
  const settled = () => page.waitForFunction(() => !window.probe.runtime.busy);
  const delay = () => page.evaluate(() => { window.probe.delay = true; delete window.probe.release; });
  const release = () => page.evaluate(() => window.probe.release());
  const constant = page.getByLabel('目标表达式常数');
  for (const kind of ['factory', 'universe']) {
    if (kind === 'universe') await page.getByTitle('切换到宇宙工厂：星港').click();
    const stale = async (start, submit, action) => {
      await start();
      const expected = await page.evaluate(() => window.probe.guard);
      await page.evaluate(kind => window.probe.aba(kind), kind);
      await submit();
      await page.waitForFunction(() => window.probe.writes.length && !window.probe.runtime.busy,
        null, {timeout:5000}).catch(async error => {
        const state = await page.evaluate(() => ({
          editor:window.probe.runtime.lastDiagnostic,
          picker:document.querySelector('[role="dialog"]')?.textContent?.slice(0,180),
          calls:window.__layoutCalls.slice(-5).map(c => c.command),
        }));
        throw Error(JSON.stringify({state,errors,action}), {cause:error});
      });
      const writes = await page.evaluate(() => window.probe.writes.splice(0));
      assert.deepEqual(writes, [{
        message: { scope: kind, action: { project: 1, [kind]: kind === 'factory' ? 2 : 9, action: { table: action } } },
        expected,
      }]);
      assert.equal(await page.evaluate(() => window.probe.runtime.lastDiagnostic?.code), 'stale-edit');
    };
    const normal = kind === 'factory';
    const at = flow => normal ? flow : { location: { kind: 'planet', name: 'nauvis' }, flow };
    const checkResource = (row, expected, location = {kind:'planet', name:'nauvis'}) => {
      assert.deepEqual(row.flow, expected);
      if (normal) assert.ok(!Object.hasOwn(row, 'location'));
      else assert.deepEqual(row.location, location);
    };
    const change = { target: 1, amount: 2 };
    await stale(() => amount.fill('120'), () => amount.press('Enter'),
      { target: { 'set-amount': change } });
    assert.equal(await amount.inputValue(), '60');
    const item = { Item: { id: 'iron-ore', quality: 'normal' } };
    const search = page.getByRole('dialog', { name: '更改目标流' }).getByLabel('搜索原型');
    await stale(async () => {
      await page.locator('.targets-panel .flow-ref .hover-icon').first().click();
      await search.fill('铁矿石');
    }, () => search.press('Enter'), { target: { 'set-flow': { target: 1, flow: at(item) } } });
    await page.getByRole('button', { name: /目标表达式/ }).click();
    const coefficient = page.getByLabel('表达式系数');
    const term = { expression: 3, term: 4, coefficient: 2 };
    await stale(() => coefficient.fill('2'), () => coefficient.press('Tab'),
      { 'target-expression': { 'set-term-coefficient': term } });
    assert.equal(await coefficient.inputValue(), '1');
    const low = page.locator('.expr-term').getByLabel('期望温度下限（℃）');
    const water = { Fluid: { name: 'water', temperature: [14.9999, 100] } };
    await stale(() => low.fill('14.9999'), () => low.press('Tab'),
      { 'target-expression': { 'set-term-flow': { expression: 3, term: 4, flow: at(water) } } });
    assert.equal(await low.inputValue(), '15');
    if (!normal) await stale(() => page.getByLabel('目标地点').first().click(),
      () => page.locator('.location-choice:not(.selected)').click(),
      { target: { 'set-flow': { target: 1, flow: { location: { kind: 'space' },
        flow: { Item: { id: 'iron-plate', quality: 'normal' } } } } } });

    const prices = page.locator('[data-external-input-id] [aria-label^="外部输入成本"]');
    if (!await prices.first().isVisible()) await page.getByRole('button', { name: /外部输入\s+3/ }).click();
    // A late reply from blur cannot clobber the next focused draft. The
    // second write to that very row still needs an explicit stale error.
    for (const [input, a, b] of [[amount, '120', '180'], [constant, '8', '9'], [prices.first(), '4', '5']]) {
      await delay();
      await input.fill(a);
      await input.press('Tab');
      await page.waitForFunction(() => !!window.probe.release);
      await input.fill(b);
      await release();
      await settled();
      assert.equal(await input.inputValue(), b);
      await input.press('Tab');
      await settled();
      assert.equal(await page.evaluate(() => window.probe.runtime.lastDiagnostic?.code), 'stale-edit');
      assert.equal(await input.inputValue(), a);
      assert.equal(await page.evaluate(() => window.probe.writes.splice(0).length), 2);
    }
    await amount.fill('240');
    await amount.press('Escape');
    assert.equal(await amount.inputValue(), '120');
    for (const tiny of ['1e-400', '1e-200 * 1e-200', '5e-324/min']) {
      await amount.fill(tiny);
      await amount.press('Enter');
      await settled();
      assert.equal(await amount.inputValue(), '120');
      assert.equal(await amount.getAttribute('aria-invalid'), 'true');
      assert.deepEqual(await page.evaluate(() => window.probe.writes.splice(0)), []);
    }
    await amount.fill('3/s');
    await amount.press('Enter');
    await settled();
    assert.equal(await amount.inputValue(), '180');
    assert.equal(await page.evaluate(() => window.probe.writes.splice(0).length), 1);

    // Tab over the intervening buttons to the next row before the first
    // write completes. Both edits must carry exactly the snapshot we saw.
    for (const [fields, a, b] of [[amounts, '120', '180'], [prices, '2', '3']]) {
      const first = fields.nth(0), second = fields.nth(1);
      const expected = await page.evaluate(() => window.probe.guard);
      await delay();
      await first.fill(a);
      const focused = () => second.evaluate(input => document.activeElement === input);
      for (let i = 0; i < 12 && !await focused(); i++) await page.keyboard.press('Tab');
      assert.ok(await focused());
      await page.waitForFunction(() => !!window.probe.release);
      await second.fill(b);
      await release();
      await settled();
      assert.equal(await second.inputValue(), b);
      await second.press('Tab');
      await settled();
      const guards = await page.evaluate(() => window.probe.writes.splice(0).map(w => w.expected));
      assert.deepEqual(guards, [expected, expected]);
      assert.deepEqual([await first.inputValue(), await second.inputValue()], [a, b]);
    }

    if (normal) {
      await delay();
      await constant.fill('42');
      await page.getByRole('button', { name: '自动规划', exact: true }).click();
      await page.waitForFunction(() => !!window.probe.release);
      assert.deepEqual(await page.evaluate(() => window.probe.plans), []);
      await release();
      await page.waitForFunction(() => window.probe.plans.length === 1);
      const expected = await page.evaluate(() => window.probe.guard);
      assert.deepEqual(await page.evaluate(() => window.probe.plans), [{
        constant: 42, expected,
      }]);
      assert.equal(await page.evaluate(() => window.probe.writes.splice(0).length), 1);
    }

    const commitTable = async (click, table) => {
      const expected = await page.evaluate(() => window.probe.guard);
      await click();
      await page.waitForFunction(() => window.probe.writes.length && !window.probe.runtime.busy);
      assert.deepEqual(await page.evaluate(() => window.probe.writes.splice(0)), [{
        message:{scope:kind, action:{project:1, [kind]:normal ? 2 : 9, action:{table}}},
        expected,
      }]);
      return expected;
    };
    const commitExpression = (click, edit) => commitTable(click, {'target-expression':edit});
    // A sub-degree edit must not round into another flow or silently turn
    // an underflow into zero, even without client-side catalog defaults.
    for (const invalid of ['', '1e', '1e-400', '-1e-400', '1e400', '0x10']) {
      await low.fill(invalid);
      await low.press('Tab');
      await settled();
      assert.equal(await low.inputValue(), '15');
      assert.deepEqual(await page.evaluate(() => window.probe.writes.splice(0)), []);
    }
    const high = page.locator('.expr-term').getByLabel('期望温度上限（℃）');
    for (const [input, raw, temperature, rejected] of [
      [low, '-0.25', [-0.25, 100]],
      [high, '14.9999', [-0.25, 14.9999], true],
      [low, '0', [0, 100]],
      [high, '15', [0, 15]],
      [low, '15.0001', [15, 15.0001]],
    ]) {
      // Tab may have focused this endpoint before the previous edit committed.
      await input.blur();
      await commitExpression(async () => { await input.fill(raw); await input.press('Tab'); },
        {'set-term-flow': {expression:3, term:4, flow:at({Fluid:{name:'water', temperature}})}});
      if (rejected) {
        assert.equal(await page.evaluate(() => window.probe.runtime.lastDiagnostic?.code), 'invalid-flow');
        assert.deepEqual([await low.inputValue(), await high.inputValue()], ['-0.25','100']);
      } else assert.deepEqual([await low.inputValue(), await high.inputValue()], temperature.map(String));
    }

    // Enter with an empty search confirms the saved flow. The same steam
    // has different bounds on two rows, and water has no catalog defaults.
    const picker = page.getByRole('dialog', {name:/更改(目标流|目标表达式的流|外部输入流)/});
    const filter = picker.getByLabel('搜索原型');
    const pick = (icon, change) => async () => {
      await icon.click();
      if (change) await change();
      await filter.press('Enter');
    };
    const reselect = async (icon, edit) => {
      const before = await commitTable(pick(icon), edit);
      assert.deepEqual(await page.evaluate(() => window.probe.guard), before);
    };
    const targetIcon = page.locator('.targets-panel .flow-ref .hover-icon').nth(2);
    const publishedTarget = () => page.evaluate(kind => window.probe.owner(kind).targets[2], kind);
    const targetFlow = flow => ({target:{'set-flow':{target:5, flow:at(flow)}}});
    await reselect(targetIcon, targetFlow(hot));
    await reselect(page.locator('[data-external-input-id="15"] .flow-ref .hover-icon'), {
      'external-input':{'set-flow':{input:15, flow:at(warm)}},
    });
    await reselect(page.locator('.expr-term .flow-ref .hover-icon'), {
      'target-expression':{'set-term-flow':{expression:3, term:4,
        flow:at({Fluid:{name:'water', temperature:[15, 15.0001]}})}},
    });

    // An explicit type or quality change still reaches the Rust document.
    const steel = quality => ({Item:{id:'steel-plate', quality}});
    await commitTable(pick(targetIcon, async () => {
      await picker.getByTitle('选择物品类流').click();
      await picker.locator('.q-chip[aria-label="稀有"]').click();
      await filter.fill('钢材');
    }), targetFlow(steel('rare')));
    await reselect(targetIcon, targetFlow(steel('rare')));
    await commitTable(pick(targetIcon, () => picker.locator('.q-chip[aria-label="普通"]').click()),
      targetFlow(steel('normal')));
    checkResource(await publishedTarget(), steel('normal'));

    // Display rounding of the exchanger grade must never reach the row.
    const rated = { HeatAt: { temperature: 5000 + 560 / 60 } };
    const heat = picker.getByRole('spinbutton', {name:'温度（℃）'});
    const confirmHeat = picker.getByRole('button', {name:'确定', exact:true});
    await commitTable(async () => {
      await targetIcon.click();
      await picker.getByTitle('选择热类流').click();
      await heat.fill(String(rated.HeatAt.temperature));
      await confirmHeat.click();
    }, targetFlow(rated));
    const beforeHeat = await commitTable(async () => {
      await targetIcon.click();
      assert.equal(Number(await heat.inputValue()), rated.HeatAt.temperature);
      await confirmHeat.click();
    }, targetFlow(rated));
    assert.deepEqual(await page.evaluate(() => window.probe.guard), beforeHeat);
    checkResource(await publishedTarget(), rated);

    // A blank, a partial number or an underflow must not remove a constraint.
    // Zero is still a valid value when typed explicitly.
    for (const [input, edit] of [
      [constant, {'set-constant': {expression:3, constant:0}}],
      [coefficient, {'set-term-coefficient': {expression:3, term:4, coefficient:0}}],
    ]) {
      const prior = await input.inputValue();
      assert.notEqual(prior, '0');
      for (const bad of ['', '1e-400', '1e']) {
        if (bad === '1e') {
          await input.focus();
          await input.press('Control+a');
          await input.pressSequentially(bad);
        } else await input.fill(bad);
        await input.press('Tab');
        await settled();
        assert.equal(await input.inputValue(), prior);
        assert.deepEqual(await page.evaluate(() => window.probe.writes.splice(0)), []);
      }
      await commitExpression(async () => { await input.fill('0'); await input.press('Tab'); }, edit);
      assert.equal(await input.inputValue(), '0');
    }

    // A new empty constraint is neutral in either scope. Read allocated IDs from the published document.
    await commitExpression(() => page.getByRole('button', {name:'+ 添加表达式', exact:true}).click(),
      {add:{constant:0, terms:[]}});
    const card = page.locator('.expr-card').nth(1);
    assert.equal(await card.getByLabel('目标表达式常数').inputValue(), '0');
    const location = await page.evaluate(() => window.probe.runtime.universeAddLocation);
    const selectItem = async (name, replace = false) => {
      if (replace) await card.locator('.expr-term .flow-ref .hover-icon').last().click();
      else await card.getByRole('button', {name:'+ 添加项', exact:true}).click();
      const title = replace ? '更改目标表达式的流' : '添加目标表达式项';
      const filter = page.getByRole('dialog', {name:title}).getByLabel('搜索原型');
      await filter.fill(name);
      await filter.press('Enter');
    };
    const located = flow => normal ? flow : {location, flow};
    const added = () => page.evaluate(kind => window.probe.owner(kind).target_expressions.at(-1), kind);
    const expression = (await added()).id;
    const ore = {'add-term':{expression, flow:located(item), coefficient:1}};
    await commitExpression(() => selectItem('铁矿石'), ore);
    assert.equal(await card.getByLabel('表达式系数').inputValue(), '1');

    // Rust owns flow identity. A rejected picker edit must stay visible
    // without adding a second row or replacing the last valid choice.
    const rejected = async (click, edit) => {
      const expected = await page.evaluate(() => window.probe.guard);
      const names = card.locator('.expr-term .flow-name');
      const before = await names.allTextContents();
      await commitExpression(click, edit);
      await page.locator('.err-strip').waitFor();
      assert.equal(await page.evaluate(() => window.probe.runtime.lastDiagnostic?.code), 'duplicate-expression-flow');
      assert.deepEqual(await page.evaluate(() => window.probe.guard), expected);
      assert.deepEqual(await names.allTextContents(), before);
    };
    await rejected(() => selectItem('铁矿石'), ore);
    await commitExpression(() => selectItem('铁板'), {
      'add-term':{expression, flow:located({Item:{id:'iron-plate',quality:'normal'}}), coefficient:1},
    });
    assert.equal(await card.locator('.expr-term').count(), 2);
    await rejected(() => selectItem('铁矿石', true), {
      'set-term-flow':{expression, term:(await added()).terms.at(-1).id, flow:located(item)},
    });

    // A failed default must keep the picker open, with no draft written.
    await commitExpression(async () => {
      await card.getByRole('button', {name:'+ 添加项', exact:true}).click();
      const picker = page.getByRole('dialog', { name:'添加目标表达式项' });
      const filter = picker.getByLabel('搜索原型');
      const alert = picker.getByRole('alert');
      await picker.getByTitle('选择流体类流').click();
      if (normal) {
        await filter.fill('land');
        await filter.press('Enter');
        await page.waitForFunction(() => !!window.probe.finishLookup);
        await filter.fill('water');
        await page.evaluate(() => window.probe.finishLookup());
        assert.equal(await alert.count(), 0, 'late detail for the previous search must be ignored');
      } else await filter.fill('water');
      await filter.press('Enter');
      await alert.filter({hasText:/无法读取.*water/}).waitFor();
      await filter.fill('lava');
      await picker.getByRole('button', {name:'岩浆', exact:true}).click();
      await alert.filter({hasText:/lava.*温度范围/}).waitFor();
      assert.deepEqual(await page.evaluate(() => window.probe.writes), []);
      await filter.fill('steam');
      await filter.press('Enter');
    }, {'add-term':{expression, flow:located({Fluid:{name:'steam',temperature:[15.25,15.75]}}), coefficient:1}});
    assert.equal(await card.locator('.expr-term').count(), 3);
    checkResource((await added()).terms.at(-1), {Fluid:{name:'steam',temperature:[15.25,15.75]}}, location);
    assert.equal(await card.getByLabel('期望温度下限（℃）').inputValue(), '15.25');
    assert.equal(await card.getByLabel('期望温度上限（℃）').inputValue(), '15.75');
  }
  assert.deepEqual(errors, []);
  console.log('Target edits passed: local units, stale drafts, flow, location, expressions, refocus, Tab across targets/prices and planning.');
}).catch(error => { console.error(error); process.exitCode = 1; });
