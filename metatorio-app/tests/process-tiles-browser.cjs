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
  const preview = pick.getByRole('region', {name:'单台额定工作点'});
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
    await page.getByRole('button',{name:/^生产方式 · /}).click();
    await pick.getByLabel('搜索生产方式').fill('offshore brine');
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
    assert.deepEqual(errors,[]);
  } finally {
    await page.close();
  }
}).catch(error => { console.error(error); process.exitCode = 1; });
