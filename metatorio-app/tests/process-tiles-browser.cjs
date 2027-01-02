// Exercise both directions against a real installed catalog and document.
const assert = require('node:assert/strict');
const {withBrowser} = require('./browser-harness.cjs');
const {openExample} = require('./edit-session.cjs');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5262)}, async (browser, url) => {
  const {page, solve, idle} = await openExample(browser, url, 'intakes');
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  const pick = page.locator('.picker');
  const tile = pick.getByLabel('抽取地格', {exact:true});
  const preview = pick.getByRole('region', {name:'单台工作点'});
  const button = (parent,name) => parent.getByRole('button', {name,exact:true});
  const rows = () => page.evaluate(() => window.editor.selectedScope.mechanics);
  const card = page.locator('[data-mechanic-id]');
  const edit = () => button(card,'更换生产方式').click();
  const select = async (name, rate) => {
    await tile.selectOption(name);
    await preview.getByText(rate, {exact:true}).waitFor();
    await preview.getByText('-12000 W', {exact:true}).waitFor();
  };

  try {
    await page.locator('[data-guide="manual"]').click();
    const terrain = page.locator('.mech-add-group').filter({hasText:'地格处理'});
    await terrain.getByRole('button',{name:/^地格抽取 · /}).click();
    await pick.getByLabel('搜索生产方式').fill('brine');
    await preview.getByText('+60/s',{exact:true}).waitFor();
    assert.equal(await tile.inputValue(),'marsh');
    await select('lake','+60/s');
    assert.deepEqual(await rows(),[]);
    await button(preview,'添加工作点').click();
    await card.waitFor();
    const [saved] = await rows();
    assert.equal(saved.mechanic.tile,'lake');
    await edit();
    await tile.waitFor();
    assert.equal(await tile.inputValue(),'lake');
    await select('marsh','+60/s');
    await button(preview,'应用工作点').click();
    await idle();
    const [changed] = await rows();
    assert.deepEqual(changed,{...saved,mechanic:{...saved.mechanic,tile:'marsh'}});
    await page.evaluate(() => window.editor.undo());
    assert.deepEqual(await rows(),[saved]);

    await edit();
    await button(pick,'全部组合').click();
    await pick.locator('.choice').filter({hasText:'细筛抽取'}).click();
    await select('deepwater','+30/s');
    await button(preview,'应用工作点').click();
    await idle();
    await page.locator('.targets-panel .target-row .hover-icon').first().click({button:'right'});
    const modal = page.getByRole('dialog',{name:'供需建议'});
    const offer = text => modal.locator('.prefs-item').filter({hasText:text});
    await offer(/细筛抽取.*deepwater/).getByText('已存在',{exact:true}).waitFor();
    await button(offer(/细筛抽取.*lake/),'添加').waitFor();
    assert.equal(await offer(/细筛抽取.*marsh/).count(),0);
    await button(offer('深水采砾'),'添加').click();
    await offer('深水采砾').getByText('✓ 已添加').waitFor();
    await button(modal,'关闭').click();
    const result = await solve();
    assert.equal(result.status.status,'solved');
    assert.ok(Math.abs(result.status.cost - 4.4) < 1e-8);
    assert.equal(result.report.supplies[0].amount, 24000);

    // The planning picker must include declared device variants, independent
    // of the crafting-machine selector and the native pump prototype.
    await button(page,'规划偏好').click();
    const prefs = page.getByRole('dialog',{name:'规划偏好',exact:true});
    await button(prefs,'+ 添加机器').click();
    const devices = page.getByRole('dialog',{name:'添加机器偏好'});
    const lookup = devices.getByLabel('搜索原型',{exact:true});
    await lookup.fill('intake');
    await button(devices,'intake').waitFor();
    await lookup.fill('brine-well');
    await button(devices,'brine-well').dblclick();
    await prefs.getByText('brine-well',{exact:true}).waitFor();
    await button(prefs,'完成').click();
    await idle();
    await button(page,'规划偏好').click();
    await prefs.getByText('brine-well',{exact:true}).waitFor();
    await button(prefs,'完成').click();
    assert.deepEqual(errors,[]);
  } finally {
    await page.close();
  }

  // A real project, not a preinstalled tile × connection × temperature table.
  const second = await openExample(browser,url,'intakes',undefined,undefined,'vapor.metatorio');
  const table = second.page;
  try {
    table.on('pageerror', e => errors.push(String(e)));
    const picker = table.locator('.picker');
    await table.locator('[data-guide="manual"]').click();
    await table.locator('.mech-add-group').filter({hasText:'地格处理'})
      .getByRole('button',{name:/^水泵筛分 · /}).click();
    await picker.getByLabel('搜索生产方式').fill('vapor-lift brine');
    await picker.getByLabel('有向连接').waitFor();
    assert.equal(await picker.getByLabel('抽取地格',{exact:true}).inputValue(), 'marsh');
    const temperature = picker.getByLabel('入口温度',{exact:true});
    await temperature.fill('501');
    await picker.getByText(/入口温度须在/).waitFor();
    assert.equal(await button(picker,'添加工作点').count(),0);
    await temperature.fill('338');
    const candidate = picker.getByRole('region',{name:'单台工作点'});
    for (const rate of ['-12000 W','-1/s','+1/s','+30/s']) {
      await candidate.getByText(rate,{exact:true}).waitFor();
    }
    await button(candidate,'添加工作点').click();
    const confirm = table.getByRole('dialog',{name:'确认运输配置'});
    await confirm.getByText('+30/s',{exact:true}).waitFor();
    await button(confirm,'添加机制').click();
    await table.locator('[data-mechanic-id]').waitFor();
    const read = () => table.evaluate(() => window.editor.selectedScope.mechanics);
    const [entry] = await read();
    assert.equal(entry.mechanic.input,338);
    assert.equal(entry.mechanic.tile,'marsh');
    assert.equal(entry.mechanic.peer.name,'vulcanus');
    const result = await second.solve();
    assert.equal(result.status.status,'solved');
    assert.ok(Math.abs(result.status.cost - 4.2) < 1e-8);
    // A tile edit must not reset the operating point, peer or inlet.
    await button(table,'更换地格：marsh').click();
    const shores = table.getByRole('dialog',{name:'选择抽取地格'});
    await button(shores,'lake').waitFor();
    assert.equal(await button(shores,'dry').count(),0);
    await button(shores,'lake').dblclick();
    await second.idle();
    assert.deepEqual(await read(),[{...entry,mechanic:{...entry.mechanic,tile:'lake'}}]);
    await table.evaluate(() => window.editor.undo());
    assert.deepEqual(await read(),[entry]);
    await table.evaluate(() => window.editor.undo());
    assert.deepEqual(await read(),[]);

    // A remote delivery should lead back to a usable local operating point.
    const delivery = table.locator('.targets-panel .target-row').nth(1);
    await delivery.locator('.flow-ref .hover-icon').first().click({button:'right'});
    const offers = table.getByRole('dialog',{name:'供需建议'});
    const marsh = offers.locator('.prefs-item').filter({hasText:'marsh'}).filter({hasText:'338 ℃'});
    await button(marsh,'试配').click();
    const trial = offers.getByRole('region',{name:'试配结果'});
    for (const rate of ['-1/s','+1/s','+30/s','-12000 W']) {
      await trial.getByText(rate,{exact:true}).waitFor();
    }
    await button(marsh,'添加').click();
    await marsh.getByText('✓ 已添加').waitFor();
    await button(offers,'关闭').click();
    const [recovered] = await read();
    assert.deepEqual(recovered.mechanic,entry.mechanic);
    const worked = await second.solve();
    assert.equal(worked.status.status,'solved');
    assert.ok(Math.abs(worked.status.cost - result.status.cost) < 1e-8);
    assert.deepEqual(errors,[]);
    console.log('Manual and reverse choices delivered the same remote grade and pumped fluid.');
  } finally {
    await table.close();
  }
}).catch(error => { console.error(error); process.exitCode = 1; });
