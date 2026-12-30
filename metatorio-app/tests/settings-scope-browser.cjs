// Exercise the actual Svelte controls and generated IPC calls. The fixture
// supplies the next published snapshot separately from the expected command,
// so it doesn't need a second implementation of Rust's settings reducer.
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5388) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1420, height: 880 } });
  page.setDefaultTimeout(9000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await seed(page, 1);
  const local = [
    { field: 'time_scale', value: 'hours' },
    { field: 'all_accessible', value: false },
    { field: 'mining_productivity', value: 0.4 },
    { field: 'quality_limit', value: null },
  ];
  await page.addInitScript(overrides => {
    const document = window.__layoutDocument;
    const project = document.projects[0];
    Object.assign(project.settings, { solver: 'highs', major_quality: 'normal', reactor_neighbours: {} });
    project.planning.alternative_count = null;
    const f = project.factories[0];
    f.name = '铸造';
    project.factories.push({ ...structuredClone(f), id: 3, name: '精炼', mechanics: [] });
    f.overrides = overrides;
    project.universes = [{
      id: 9, name: '星港', targets: [], target_expressions: [], mechanics: [], external_inputs: [],
      overrides: [{ field: 'time_scale', value: 'minutes' }],
    }];
    const probe = window.probe = { reads: [], writes: [], revision: 10, delayed: [],
      limits: [], quality: 'legendary', game: 5 };
    const history = { can_undo: false, can_redo: false };
    const ipc = window.__TAURI_INTERNALS__, base = ipc.invoke;
    window.__catalogSource = () => ({session:probe.session ?? 'scope', installation:probe.game});
    const technologies = [
      ['mining-productivity-3', '采矿产能 III', null],
      ['lab-productivity-3', '实验室产能 III', 5],
      ['single-3', '单次科技', 3],
    ];
    const versions = () => {
      const all = window.__scopeVersions(document);
      // The productivity and accessibility edits reach the refinery and spaceport.
      // The foundry overrides that field. Keep the same stamp as the first reply.
      for (const row of all) {
        if (row[0] === 1 && row[1].factory !== 2) row[2] = probe.inheritedSince ?? 0;
      }
      return all;
    };
    ipc.invoke = async (cmd, args) => {
      if (cmd === 'catalog_index') {
        const index = await base(cmd, args);
        const entries = technologies.map(([name, localized_name, technology_max_level]) => ({
          ...index.entries[0], kind: 'technology', icon_type: 'technology', name, localized_name,
          technology_base_level: 3, technology_max_level,
        }));
        return { ...index, entries: [...index.entries, ...entries] };
      }
      if (cmd === 'sync_document') return {
        ...window.__catalogFrame(), revision: probe.revision, history: { ...history },
        inspection_catalog: probe.controls, context_generations: document.projects.map(p => [p.id, probe.game]),
        dirty_projects: [], project_paths: [], offline_generations: [],
        solve_generations: versions(),
        update: { kind: 'full', document: structuredClone(document) },
      };
      if (cmd === 'effective_quality_limit') {
        probe.limits.push(structuredClone(args));
        const result = probe.quality;
        if (probe.holdLimit) {
          probe.holdLimit = false;
          await new Promise(resolve => { probe.releaseLimit = resolve; });
        }
        return result;
      }
      if (['accessibility', 'milestones_ordered', 'productivity'].includes(cmd)) {
        probe.reads.push({ cmd, ...args });
        const id = args.target?.factory ?? args.target?.universe ?? 0;
        const result = cmd === 'productivity' ? { recipes: [], auto_mining: id / 100, mining: id }
          : cmd === 'milestones_ordered' ? [{ node: { Item: 'mark-' + id }, unlocked: true }]
            : [{ Item: 'scope-' + id }, ...(id ? [] : [{ Item: 'mark-0' }]), { Quality: 'legendary' }, { Quality: 'normal' },
              ...technologies.map(([Tech]) => ({ Tech }))];
        if (probe.hold === id) await new Promise(resolve => probe.delayed.push(resolve));
        return result;
      }
      if (cmd === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:'universe',result:{
        project: 1, universe: 9, revision: probe.revision, report: { context_generation: 5 },
        status: {status: 'solved', cost: 0, mechanics: [], flows: [] },
      }};
      const message = args?.message;
      if (cmd !== 'dispatch') return base(cmd, args);
      const action = message.action?.action;
      const ownership = message.scope === 'edit' && (action['localize-settings'] || action['inherit-settings']);
      if (!ownership && !['settings', 'inspection', 'history'].includes(message.scope)) return base(cmd, args);
      probe.writes.push(structuredClone(args));
      const next = probe.next;
      probe.next = null;
      if (!next) throw Error('unexpected settings write');
      if (next.hold) await new Promise(resolve => { probe.release = resolve; });
      if (next.reject) throw typeof next.reject === 'string' ? Error(next.reject) : next.reject;
      if (next.settings) Object.assign(project.settings, next.settings);
      if (next.planning) Object.assign(project.planning, next.planning);
      if (next.local) f.overrides = next.local;
      if (next.universe) project.universes[0].overrides = next.universe;
      for (const [scope, settings] of Object.entries(next.inspections ?? {})) {
        ({ project, factory: f, universe: project.universes[0] })[scope].inspection_settings = settings;
      }
      Object.assign(history, next.history);
      return { history: { ...history }, changed: true, revision: ++probe.revision, created: {}, commands: [] };
    };
  }, local);
  await page.goto(url, { timeout: 60000 });
  const projectTab = page.getByRole('tab', { name: /^项目/ });
  // Vite compiles the Svelte page after the HTML response on a cold start.
  await projectTab.waitFor({ timeout: 60000 });
  await projectTab.click();
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.probe.runtime = runtime;
  });
  const button = (name, root = page) => root.getByRole('button', { name, exact: true });
  const scale = page.locator('#time-scale');
  const active = () => page.locator('.scale-btn[aria-pressed=true]').innerText();
  const settings = (target, action) => ({ scope: 'settings', action: { project: 1, target, action } });
  const factory = action => settings({ factory: 2 }, action);
  const ownership = (target, action) => ({ scope: 'edit', action: { project: 1, target, action } });
  // Let the composition key bubble through the dialog, backdrop and global shortcuts.
  const compose = async (input, key, modifiers = {}) => {
    const unhandled = await input.evaluate((el, init) => el.dispatchEvent(new KeyboardEvent('keydown', {
      ...init, bubbles: true, cancelable: true, isComposing: true,
    })), { key, ...modifiers });
    assert.ok(unhandled, 'IME must keep its ' + key + ' key');
  };
  const write = async (snapshot, run, message, guard = {}) => {
    const revision = await page.evaluate(next => {
      window.probe.next = next;
      return window.probe.revision;
    }, snapshot);
    await run();
    await page.waitForFunction(() => !window.probe.runtime.busy && !window.probe.next);
    const calls = await page.evaluate(() => window.probe.writes.splice(0));
    const expected = message.scope === 'history' ? { session: 'scope', revision }
      : { session: 'scope', revision, project: 1, context_generation: 5, ...guard };
    assert.deepEqual(calls, [{ message, expected }]);
  };

  // Project mode is independent of what is currently being solved.
  assert.equal(await scale.inputValue(), 'minutes');
  assert.equal(await active(), '/h');
  // A project default changes the sibling and the universe. The selected
  // factory masks this setting, so its physical preview must be reusable.
  const signatures = () => page.evaluate(async () => {
    const r = window.probe.runtime;
    const scopes = [{ project: 1, factory: 2 }, { project: 1, factory: 3 }, { project: 1, factory: 9, kind: 'universe' }];
    const row = r.selectedScope.mechanics[0];
    await r.loadMechanicPreview(scopes[0], row);
    return {
      keys: scopes.map(s => [r.mechanicEnvironmentKey(s), r.analysisVersion(s)?.key]),
      values: scopes.map(s => r.projectFor(s).settings.mining_productivity),
      previews: window.__layoutCalls.filter(c => c.command === 'fixture:expand' && c.args.factory === 2).length,
    };
  });
  const before = await signatures();
  assert.ok(before.previews > 0);
  assert.deepEqual(before.values, [0.4, 0, 0]);
  await page.evaluate(async () => {
    window.__layoutDocument.projects[0].settings.mining_productivity = 0.6;
    window.probe.inheritedSince = ++window.probe.revision;
    await window.probe.runtime.refresh();
  });
  const after = await signatures();
  assert.deepEqual(after.values, [0.4, 0.6, 0.6]);
  assert.equal(after.previews, before.previews);
  assert.deepEqual(after.keys[0], before.keys[0]);
  for (const scope of [1, 2]) {
    assert.notEqual(after.keys[scope][0], before.keys[scope][0]);
    assert.notEqual(after.keys[scope][1], before.keys[scope][1]);
  }
  await write({ settings: { time_scale: 'seconds' } }, () => scale.selectOption('seconds'),
    settings(null, { 'set-value': { field: 'time_scale', value: 'seconds' } }));
  assert.equal(await active(), '/h');
  assert.equal(await scale.inputValue(), 'seconds');
  assert.equal(await page.locator('#quality-limit').inputValue(), 'legendary');
  const qualityHint = page.locator('#quality-limit-hint');
  assert.match(await qualityHint.innerText(), /当前可用全部品质/);
  assert.deepEqual(await page.evaluate(() => window.probe.limits), [], 'all-accessible settings skip the read');
  const badge = async label => {
    await page.locator('.milestone .hover-icon').first().hover();
    await page.locator('.hover-card .badges').getByText(/^(不)?可达$/).waitFor();
    assert.equal(await page.locator('.hover-card .badges').getByText(/^(不)?可达$/).innerText(), label);
    await page.mouse.move(0, 0);
    await page.locator('.hover-card').waitFor({ state: 'hidden' });
  };
  await badge('可达');
  // With filtering enabled the same icon must use the project lookup.
  // Two hover cards can share it without poisoning the factory's cache.
  await page.evaluate(async () => {
    window.__layoutDocument.projects[0].settings.all_accessible = false;
    window.probe.inheritedSince = ++window.probe.revision;
    await window.probe.runtime.refresh();
  });
  await badge('可达');
  await badge('可达');
  assert.equal(await page.evaluate(() =>
    window.probe.reads.filter(read => read.cmd === 'accessibility' && read.target === null).length), 1);
  await button('当前工厂').click();
  assert.equal(await scale.inputValue(), 'hours');
  await qualityHint.filter({ hasText: /已有引用.*传说/ }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.probe.limits.at(-1)), {
    expected: { session: 'scope', project: 1, revision: 13, context_generation: 5 }, target: { factory: 2 },
  });
  assert.equal(await page.locator('#quality-limit').inputValue(), '');
  assert.equal(await page.getByLabel('采矿产能加成百分比').inputValue(), '40');
  await page.waitForFunction(() => window.probe.runtime.productivityInfo?.mining === 2);
  assert.equal(await page.evaluate(() => window.probe.runtime.orderedMilestones[0].node.Item), 'mark-2');
  await badge('不可达');
  await page.locator('summary').filter({ hasText: '管理继承' }).click();
  await page.setViewportSize({ width: 1024, height: 690 });
  const transfer = page.locator('.scope:not(.compact) fieldset');
  const catalog = await page.evaluate(async () => (await import('/src/lib/runtime/bindings.ts')).SETTINGS_CATALOG);
  assert.deepEqual(await transfer.locator('input[type=checkbox]').evaluateAll(fields =>
    fields.map(field => field.getAttribute('aria-label'))), [null, ...catalog.map(entry => '选择' + entry.label)]);
  assert.deepEqual(await transfer.locator('strong').allTextContents(),
    ['品质与求解', '科技与产能', '自动规划', '成本估算']);
  await transfer.locator('label[title="影响可达性、求解与自动规划"]')
    .getByLabel('选择忽略表面条件', { exact: true }).waitFor();
  assert.ok(await transfer.evaluate(element =>
    [element, element.closest('.scope'), element.querySelector('.actions')].every(node =>
      node.clientWidth > 0 && node.scrollWidth <= node.clientWidth + 1)));
  const choose = name => page.getByLabel('选择' + name, { exact: true }).check();
  await choose('线性规划后端');
  await choose('机器偏好');
  const fields = ['solver', 'machine_preferences'];
  const copied = [...local, { field: 'solver', value: 'highs' }, { field: 'machine_preferences', value: [] }];
  await write({ local: copied }, () => button('复制当前值 (2)').click(),
    ownership({ factory: 2 }, { 'localize-settings': { fields } }));
  await choose('线性规划后端');
  await choose('机器偏好');
  await write({ local }, () => button('恢复继承 (2)').click(),
    ownership({ factory: 2 }, { 'inherit-settings': { fields } }));
  await page.setViewportSize({ width: 1420, height: 880 });
  await page.locator('summary').filter({ hasText: '管理继承' }).click();

  const edited = local.map(o => o.field === 'time_scale' ? { ...o, value: 'minutes' } : o);
  await write({ local: edited }, () => scale.selectOption('minutes'),
    factory({ 'set-value': { field: 'time_scale', value: 'minutes' } }));
  assert.equal(await active(), '/m');
  const marks = [...edited, { field: 'milestones', value: [] }];
  await write({ local: marks }, () => button('设置默认里程碑').click(), factory('set-default-milestones'));
  await button('编辑规划偏好…').click();
  const prefs = page.locator('.prefs-modal');
  const preserve = prefs.getByLabel('保留已有机制', { exact: true });
  await write({ reject: '拒绝保存该工厂的偏好' }, () => preserve.click(),
    factory({ 'set-value': { field: 'preserve_existing_mechanics', value: true } }));
  assert.equal(await preserve.isChecked(), false);
  const count = prefs.locator('#alt-count');
  const countLabel = prefs.locator('label[for=alt-count]');
  const summary = page.locator('p.planning-note').filter({ hasText: '每项操作' });
  assert.match(await summary.innerText(), /每项操作不限机型/);
  assert.match(await countLabel.innerText(), /跟随项目/);
  assert.equal(await count.inputValue(), '');
  assert.equal(await count.getAttribute('placeholder'), '不限机型');
  const override = value => [...marks, { field: 'alternative_count', value }];
  const countEdit = value => ({ 'set-value': { field: 'alternative_count', value } });
  const fillCount = async value => {
    await count.fill(String(value ?? ''));
    await count.blur();
  };
  const setCount = async value => {
    const local = override(value);
    await write({ local }, () => fillCount(value), factory(countEdit(value)));
    return local;
  };
  await setCount(2);
  assert.match(await countLabel.innerText(), /本地覆盖/);
  assert.match(await summary.innerText(), /自动补选至 2 种机型/);
  // Invalid input must never clear an existing limit, even if the browser
  // would return an empty string for a malformed native number control.
  for (const raw of ['0', '-1', '1.5', '1e', '9007199254740993']) {
    await fillCount(raw);
    assert.equal(await count.inputValue(), '2');
  }
  assert.deepEqual(await page.evaluate(() => window.probe.writes), []);

  // Another editor publishes 5 while this user is clearing 2. Keep the
  // original focus guard, then restore the new authoritative value.
  await count.fill('');
  const prior = await page.evaluate(async overrides => {
    const probe = window.probe;
    const before = probe.revision++;
    window.__layoutDocument.projects[0].factories[0].overrides = overrides;
    await probe.runtime.refresh();
    return before;
  }, override(5));
  assert.equal(await count.inputValue(), '');
  await write({ reject: { code: 'stale-edit', message: '偏好已更改' } },
    () => count.blur(), factory(countEdit(null)), { revision: prior });
  assert.equal(await count.inputValue(), '5');
  await write({ local: override(null) }, async () => {
    await count.fill('');
    await compose(count, 'Enter');
    assert.deepEqual(await page.evaluate(() => window.probe.writes), []);
    await count.press('Enter');
  }, factory(countEdit(null)));
  assert.match(await summary.innerText(), /每项操作不限机型/);
  assert.match(await countLabel.innerText(), /本地覆盖/);

  await button('项目默认', prefs).click();
  await write({ planning: { alternative_count: 7 } }, () => fillCount(7), settings(null, countEdit(7)));
  assert.match(await summary.innerText(), /自动补选至 7 种机型/);
  await button('当前工厂', prefs).click();
  assert.equal(await count.inputValue(), '');
  assert.match(await summary.innerText(), /每项操作不限机型/);
  await button('完成', prefs).click();
  await page.locator('summary').filter({ hasText: '管理继承' }).click();
  await choose(await page.evaluate(async () =>
    (await import('/src/lib/runtime/project-settings.ts')).settingLabels.alternative_count));
  await write({ local: marks }, () => button('恢复继承 (1)').click(),
    ownership({ factory: 2 }, { 'inherit-settings': { fields: ['alternative_count'] } }));
  assert.match(await summary.innerText(), /自动补选至 7 种机型/);
  await page.locator('summary').filter({ hasText: '管理继承' }).click();
  await button('编辑规划偏好…').click();
  assert.equal(await count.inputValue(), '7');
  assert.match(await countLabel.innerText(), /跟随项目/);
  const prefsLocal = await setCount(4);
  await button('完成', prefs).click();
  await button('项目默认').click();
  assert.equal(await scale.inputValue(), 'seconds');
  // A production shortcut showing an override must never rewrite the default.
  await write({ local: [...local, ...prefsLocal.slice(local.length)] }, () => button('/h').click(),
    factory({ 'set-value': { field: 'time_scale', value: 'hours' } }));
  assert.equal(await scale.inputValue(), 'seconds');

  await button('当前工厂').click();
  await page.locator('#major-quality').click();
  const picker = page.getByRole('dialog', { name: '选择主品质' });
  const search = picker.getByLabel('搜索原型');
  await search.fill('传说');
  const palette = page.getByRole('dialog', { name: '命令面板' });
  await compose(search, 'k', { ctrlKey: true });
  await compose(search, 's', { ctrlKey: true });
  await compose(search, 'Escape');
  assert.ok(await picker.isVisible());
  await compose(search, 'Enter');
  assert.equal(await palette.count(), 0);
  assert.equal(await search.inputValue(), '传说');
  assert.deepEqual(await page.evaluate(() => window.probe.writes), []);
  await page.evaluate(async () => {
    const { runtime } = window.probe;
    await runtime.selectFactory(3);
    await runtime.selectFactory(2);
  });
  await search.press('Enter');
  await picker.waitFor({ state: 'detached' });
  await page.getByText(/工厂或编辑范围已切换/).waitFor();
  assert.deepEqual(await page.evaluate(() => window.probe.writes), []);

  // Hold all three lookups for A, select a universe, then release A.
  await page.evaluate(async () => {
    const probe = window.probe, r = probe.runtime;
    probe.hold = 2;
    r.accessibility = null;
    probe.old = Promise.all([r.ensureAccessibility(), r.refreshOrderedMilestones(), r.refreshProductivity()]);
  });
  await page.waitForFunction(() => window.probe.delayed.length >= 3);
  await page.evaluate(async () => {
    const probe = window.probe, r = probe.runtime;
    probe.hold = null;
    await r.selectUniverse(9);
    await r.ensureAccessibility();
    for (const release of probe.delayed) release();
    await probe.old;
  });
  assert.deepEqual(await page.evaluate(() => {
    const r = window.probe.runtime;
    return [r.accessibility[0].Item, r.orderedMilestones[0].node.Item, r.productivityInfo.mining];
  }), ['scope-9', 'mark-9', 9]);
  assert.equal(await scale.inputValue(), 'minutes');
  await write({ universe: [{ field: 'time_scale', value: 'hours' }] }, () => scale.selectOption('hours'),
    settings({ universe: 9 }, { 'set-value': { field: 'time_scale', value: 'hours' } }));
  assert.equal(await active(), '/h');

  // Selecting a word must not execute the highlighted universe setting.
  await page.keyboard.press('Control+k');
  const query = palette.getByRole('textbox');
  await query.fill('每分钟');
  await palette.getByText('时间刻度：每分钟 (/min)').waitFor();
  await compose(query, 'ArrowDown');
  await compose(query, 'Escape');
  assert.ok(await palette.isVisible());
  await compose(query, 'Enter');
  assert.ok(await palette.isVisible());
  assert.deepEqual(await page.evaluate(() => window.probe.writes), []);
  assert.equal(await active(), '/h');
  await write({ universe: [{ field: 'time_scale', value: 'minutes' }] }, () => query.press('Enter'),
    settings({ universe: 9 }, { 'set-value': { field: 'time_scale', value: 'minutes' } }));
  await palette.waitFor({ state: 'detached' });
  assert.equal(await active(), '/m');
  // An edit creates a local list. Dropping that list is an operation on the
  // universe itself, and must leave the separate time-scale override alone.
  const module = { id: 'speed-module-3', quality: 'rare' };
  const minutes = [{ field: 'time_scale', value: 'minutes' }];
  await write({ universe: [...minutes, { field: 'enumerate_modules', value: [module] }] },
    () => page.evaluate(m => window.probe.runtime.addEnumeratedModule(m.id, m.quality), module),
    settings({ universe: 9 }, { planning: { 'add-enumerated-module': { module } } }));
  const modules = () => page.evaluate(() => window.probe.runtime.selectedProject.planning.enumerate_modules);
  assert.deepEqual(await modules(), [module]);
  await page.locator('summary').filter({ hasText: '管理继承' }).click();
  await choose('枚举插件');
  await write({ universe: minutes }, () => button('恢复继承 (1)').click(),
    ownership({ universe: 9 }, { 'inherit-settings': { fields: ['enumerate_modules'] } }));
  assert.deepEqual(await modules(), []);
  assert.equal(await active(), '/m');
  await button('项目默认').click();
  assert.equal(await scale.inputValue(), 'seconds');
  const reads = await page.evaluate(() => window.probe.reads);
  for (const cmd of ['milestones_ordered', 'productivity']) {
    assert.ok(reads.some(r => r.cmd === cmd && r.target === null));
    assert.ok(reads.some(r => r.cmd === cmd && r.target?.factory === 2));
    assert.ok(reads.some(r => r.cmd === cmd && r.target?.universe === 9));
  }
  await checkResearchCounts(page, button, write, settings, minutes);
  await checkQualityHint(page, button, qualityHint);
  await checkInspectionSettings(page, button, write);
  assert.deepEqual(errors, []);
  console.log('Scoped settings passed: overrides, project edits, inheritance, access, research counts, planning, implicit quality, plugin settings, history and stale replies.');
}).catch(error => { console.error(error); process.exitCode = 1; });

async function checkResearchCounts(page, button, write, settings, minutes) {
  // One research of mining-productivity-3 contributes 10%, not four applications.
  const mining = { tech: 'mining-productivity-3', level: 1 };
  const finite = { tech: 'lab-productivity-3', level: 1 };
  const set = (target, level) => settings(target, { 'set-infinite-tech-level': { level } });
  const pick = name => async () => {
    await page.getByTitle('选择可多次研究的科技并设置研究次数').click();
    const dialog = page.getByRole('dialog').filter({ has: page.getByLabel('搜索原型') });
    await button(name, dialog).waitFor();
    assert.equal(await button('单次科技', dialog).count(), 0);
    await button(name, dialog).click();
    await dialog.waitFor({ state: 'detached' });
  };
  await write({ settings: { infinite_levels: [mining] } }, pick('采矿产能 III'), set(null, mining));
  await write({ settings: { infinite_levels: [mining, finite] } }, pick('实验室产能 III'), set(null, finite));
  const field = name => page.getByRole('spinbutton', { name: '研究次数：' + name, exact: true });
  const number = field('采矿产能 III');
  assert.equal(await number.inputValue(), '1');
  assert.equal(await field('实验室产能 III').inputValue(), '1');
  const range = page.getByText(/原型等级 3–5，共 3 次/);
  assert.doesNotMatch(await range.innerText(), /假设值/);

  // Old saved counts can exceed the prototype's range. Render them verbatim,
  // including after selecting the same tech again through the add control.
  await page.evaluate(async () => {
    const probe = window.probe;
    window.__layoutDocument.projects[0].settings.infinite_levels[1].level = 8;
    probe.inheritedSince = ++probe.revision;
    await probe.runtime.refresh();
  });
  assert.match(await range.innerText(), /超出原型范围的假设值/);
  await pick('实验室产能 III')();
  assert.equal(await field('实验室产能 III').inputValue(), '8');
  const enter = async text => { await number.fill(text); await number.blur(); };
  for (const text of ['-1', '0.5', '']) {
    await enter(text);
    assert.equal(await number.inputValue(), '1');
  }
  assert.deepEqual(await page.evaluate(() => window.probe.writes), []);

  await button('当前工厂').click();
  const zero = { ...mining, level: 0 };
  const universe = [...minutes, { field: 'infinite_levels', value: [zero, { ...finite, level: 8 }] }];
  const history = { can_undo: true, can_redo: false, focus: { project: 1, universe: 9 } };
  await write({ universe, history }, () => enter('0'), set({ universe: 9 }, zero));
  assert.equal(await number.inputValue(), '0');
  await button('项目默认').click();
  assert.equal(await number.inputValue(), '1');
  await button('当前工厂').click();
  await write({ universe: minutes, history: { ...history, can_redo: true } },
    () => page.evaluate(() => window.probe.runtime.undo()), { scope: 'history', action: 'undo' });
  assert.equal(await number.inputValue(), '1');
  await button('项目默认').click();
}

async function checkQualityHint(page, button, hint) {
  const limit = page.locator('#quality-limit');
  const latest = () => page.evaluate(() => window.probe.limits.at(-1));
  const hold = () => page.evaluate(async () => {
    const probe = window.probe;
    delete probe.releaseLimit;
    probe.holdLimit = true;
    ++probe.revision; // Same visible document, but a new guard after a coalesced edit/undo.
    await probe.runtime.refresh();
  });
  const release = () => page.evaluate(async () => {
    window.probe.releaseLimit();
    await new Promise(requestAnimationFrame);
  });
  await button('折叠左栏').click();
  const revision = await page.evaluate(async () => {
    const probe = window.probe, project = window.__layoutDocument.projects[0];
    probe.limits = [];
    project.settings.quality_limit = 'normal';
    project.settings.major_quality = 'rare';
    project.universes[0].overrides.push({ field: 'quality_limit', value: 'rare' });
    project.universes[0].targets.push({ id: 101, amount: 1, flow: { location: { kind: 'space' },
      flow: { Item: { id: 'iron-plate', quality: 'legendary' } } } });
    probe.quality = 'rare';
    ++probe.revision;
    await probe.runtime.refresh();
    return probe.revision;
  });
  assert.deepEqual(await page.evaluate(() => window.probe.limits), [], 'hidden rail does not query');
  await button('展开左栏').click();
  const expected = { session: 'scope', project: 1, revision, context_generation: 5 };
  await hint.filter({ hasText: /已有引用.*稀有/ }).waitFor();
  assert.deepEqual(await latest(), { expected, target: null });
  assert.equal(await limit.inputValue(), 'normal');
  await page.evaluate(() => { window.probe.quality = 'legendary'; });
  await button('当前工厂').click();
  await hint.filter({ hasText: /已有引用.*传说/ }).waitFor();
  assert.deepEqual(await latest(), { expected, target: { universe: 9 } });
  assert.equal(await limit.inputValue(), 'rare');
  assert.equal(await limit.getAttribute('aria-describedby'), 'quality-limit-hint');

  await hold();
  await page.waitForFunction(() => !!window.probe.releaseLimit);
  assert.equal(await hint.count(), 0, 'no previous response while refreshing');
  await page.evaluate(async () => {
    const probe = window.probe;
    window.__layoutDocument.projects[0].universes[0].targets = [];
    probe.quality = 'rare';
    ++probe.revision;
    await probe.runtime.refresh();
  });
  await release();
  assert.equal((await latest()).expected.revision, revision + 2);
  assert.equal(await hint.count(), 0, 'a late reply must not override matching stored and effective limits');
  await hold();
  await page.waitForFunction(() => !!window.probe.releaseLimit);
  await page.evaluate(async () => {
    const probe = window.probe;
    ++probe.game; // Reload the game under the same context ID and revision.
    probe.quality = 'legendary';
    await probe.runtime.refresh();
  });
  await hint.filter({ hasText: /已有引用.*传说/ }).waitFor();
  await release();
  assert.equal((await latest()).expected.context_generation, 6);
  assert.match(await hint.innerText(), /传说/);
  await hold();
  await page.waitForFunction(() => !!window.probe.releaseLimit);
  await page.evaluate(async () => {
    const probe = window.probe, doc = window.__layoutDocument;
    const other = structuredClone(doc.projects[0]);
    other.id = 42;
    other.settings.major_quality = 'normal';
    other.universes = [];
    other.factories = [other.factories[1]];
    doc.projects.push(other);
    ++probe.revision;
    probe.quality = 'normal';
    await probe.runtime.refresh();
    await probe.runtime.selectProject(other.id);
  });
  await release();
  assert.equal((await latest()).expected.project, 42);
  assert.equal(await hint.count(), 0);
  assert.equal(await limit.inputValue(), 'normal');
  await page.evaluate(async () => {
    const probe = window.probe;
    window.__layoutDocument.projects[1].settings.quality_limit = 'removed-quality';
    ++probe.revision;
    await probe.runtime.refresh();
  });
  await hint.filter({ hasText: /当前数据中没有.*普通/ }).waitFor();
  assert.equal(await limit.inputValue(), 'removed-quality');
  assert.deepEqual(await page.evaluate(() => window.probe.writes), [], 'a quality read never edits old documents');
}

async function checkInspectionSettings(page, button, write) {
  const panel = page.locator('details').filter({ has: page.locator('summary', { hasText: '分析插件' }) });
  const open = () => panel.locator('summary').click();
  assert.equal(await panel.count(), 0, 'empty catalog and no saved values');
  const flag = 'demo.groups@1', config = 'sample.layout@3', mode = 'sample.mode@1';
  const unavailable = { 'demo.groups@2': 'false' };
  const initial = '{"key":9007199254740993}', text = '{ "key": 18446744073709551615 }';
  const catalog = [
    { field: flag, label: '显示分组', default_json: 'true', editor: 'toggle' },
    { field: config, label: '分析布局', default_json: initial,
      editor: { json: { presets: [{ label: '最大整数', json: '{"key":18446744073709551615}' }] } } },
    { field: mode, label: '列模式', default_json: 'true', editor: { json: { presets: [
      { label: '自动选择', json: 'null' }, { label: '全部展开', json: 'true' },
    ] } } },
  ];
  await page.evaluate(async ({ catalog, unavailable }) => {
    const p = window.probe;
    p.controls = catalog;
    window.__layoutDocument.projects[0].inspection_settings = unavailable;
    ++p.revision;
    await p.runtime.refresh();
    await p.runtime.selectProject(1);
    await p.runtime.selectUniverse(9);
    p.runtime.editSettingsLocally(false);
  }, { catalog, unavailable });
  const groups = panel.getByRole('group', { name: '显示分组' });
  const layout = panel.getByRole('group', { name: '分析布局' });
  const checkbox = groups.getByRole('checkbox');
  const editor = layout.getByRole('textbox');
  const click = (name, row = groups) => () => button(name, row).click();
  const toggle = () => checkbox.click();
  const set = json => ({ set: { json } });
  const send = (target, field, action, snapshot, run, guard = {}) => write(snapshot, run,
    { scope: 'inspection', action: { project: 1, target, field, action } }, { context_generation: 6, ...guard });
  const off = { ...unavailable, [flag]: 'false' };
  await open();
  await panel.getByText('demo.groups@2').waitFor();
  assert.equal(await panel.getByRole('group').count(), 3, 'a different version stays read-only');
  assert.ok(await checkbox.isChecked());
  await send(null, flag, set('true'), { inspections: { project: { ...unavailable, [flag]: 'true' } } },
    click('固定为项目值'));
  await send(null, flag, set('false'), { reject: '插件拒绝' }, toggle);
  assert.ok(await checkbox.isChecked(), 'no optimistic value after rejection');
  await send(null, flag, set('false'), { inspections: { project: off } }, toggle);
  assert.equal(await checkbox.isChecked(), false);

  // The literal true can be a member of Option<bool>. Explicit null and
  // removing a field have independent meanings, even after a previous choice.
  const modeField = panel.getByRole('group', { name: '列模式' });
  assert.equal(await modeField.getByRole('checkbox').count(), 0);
  assert.equal(await modeField.locator('code').innerText(), 'true');
  await send(null, mode, set('null'), { reject: '暂时不可用' }, click('自动选择', modeField));
  assert.equal(await modeField.locator('code').innerText(), 'true');
  await send(null, mode, set('null'), { inspections: { project: { ...off, [mode]: 'null' } } }, click('自动选择', modeField));
  assert.equal(await modeField.locator('code').innerText(), 'null');
  await send(null, mode, set('true'), { inspections: { project: { ...off, [mode]: 'true' } } }, click('全部展开', modeField));
  await click('编辑 JSON', modeField)();
  assert.equal(await modeField.getByRole('textbox').inputValue(), 'true');
  await click('放弃草稿', modeField)();
  await send(null, mode, 'reset', { inspections: { project: off } }, click('恢复插件默认', modeField));
  const large = '{"key":18446744073709551615}';
  await send(null, config, set(large), { inspections: { project: { ...off, [config]: large } } }, click('最大整数', layout));
  assert.equal(await layout.locator('code').innerText(), large);
  await send(null, config, 'reset', { inspections: { project: off } }, click('恢复插件默认', layout));

  // The server, not the WebView, validates JSON and owns numeric precision.
  const edit = click('编辑 JSON', layout), submit = click('应用', layout);
  await edit();
  assert.equal(await editor.inputValue(), initial);
  await editor.fill('{"invalid":');
  await send(null, config, set('{"invalid":'), { reject: 'JSON 不完整' }, submit);
  await layout.getByRole('alert').filter({ hasText: 'JSON 不完整' }).waitFor();
  assert.equal(await editor.inputValue(), '{"invalid":');
  await editor.fill(text);
  const revision = await page.evaluate(async field => {
    const p = window.probe;
    window.__layoutDocument.projects[0].inspection_settings[field] = '{"key":1}';
    const before = p.revision++;
    await p.runtime.refresh();
    return before;
  }, config);
  await send(null, config, set(text), { reject: { code: 'stale-edit', message: '版本已过期' } }, submit, { revision });
  await layout.getByRole('alert').filter({ hasText: '版本已过期' }).waitFor();
  assert.equal(await editor.inputValue(), text);
  await button('放弃草稿', layout).click();
  await edit();
  assert.equal(await editor.inputValue(), '{"key":1}');
  await editor.fill(text);
  const saved = { ...off, [config]: '{"key":18446744073709551615}' };
  const history = { can_undo: true, can_redo: false, focus: { project: 1 } };
  await send(null, config, set(text), { inspections: { project: saved }, history }, submit);
  assert.equal(await layout.locator('code').innerText(), saved[config]);
  await page.setViewportSize({ width: 1024, height: 690 });
  assert.ok(await panel.evaluate(el => el.clientWidth > 0 && el.scrollWidth <= el.clientWidth + 1));
  await page.setViewportSize({ width: 1420, height: 880 });
  await write({ inspections: { project: { ...off, [config]: '{"key":1}' } }, history: { ...history, can_redo: true } },
    () => page.evaluate(() => window.probe.runtime.undo()), { scope: 'history', action: 'undo' });
  assert.equal(await layout.locator('code').innerText(), '{"key":1}');
  await write({ inspections: { project: saved }, history },
    () => page.evaluate(() => window.probe.runtime.redo()), { scope: 'history', action: 'redo' });
  assert.equal(await layout.locator('code').innerText(), saved[config]);

  await button('当前工厂').click();
  await open();
  assert.equal(await checkbox.isChecked(), false, 'universe inherits false');
  await send({ universe: 9 }, flag, 'localize', { inspections: { universe: { [flag]: 'false' } } }, click('复制到本厂'));
  await button('项目默认').click();
  await open();
  await send(null, flag, 'reset', { inspections: { project: { ...unavailable, [config]: saved[config] } } }, click('恢复插件默认'));
  assert.ok(await checkbox.isChecked());
  await button('当前工厂').click();
  await open();
  assert.equal(await checkbox.isChecked(), false, 'a local copy no longer follows the project');
  await send({ universe: 9 }, flag, 'reset', { inspections: { universe: {} } }, click('恢复继承'));
  assert.ok(await checkbox.isChecked());
  await edit();
  await editor.fill('unsaved');
  await page.evaluate(() => window.probe.runtime.selectFactory(2));
  await open();
  assert.equal(await editor.count(), 0, 'do not transfer a draft from a different target');
  await send({ factory: 2 }, flag, set('false'), { inspections: { factory: { [flag]: 'false' } } }, toggle);

  // Same numeric addresses in a new workspace, but no plugin installed.
  await edit();
  await editor.fill(text);
  await send({ factory: 2 }, config, set(text), { hold: true, reject: 'old response' }, async () => {
    await submit();
    await page.waitForFunction(() => !!window.probe.release);
    assert.ok(await editor.isDisabled());
    await page.evaluate(async () => {
      const p = window.probe;
      p.session = 'another-host';
      p.controls = undefined;
      await p.runtime.refresh();
      p.release();
    });
  });
  await open();
  assert.equal(await panel.locator('button, input, textarea').count(), 0);
  await panel.getByText(config).waitFor();
  assert.equal(await page.getByText('old response').count(), 0);
}
