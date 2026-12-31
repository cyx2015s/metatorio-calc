// Both scopes use the installed Rust provider, its catalog, previews and
// guarded document. The browser gets no private copy of the plating choices.
const assert = require('node:assert/strict');
const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {editSession} = require('./edit-session.cjs');
const {selectRoute, confirmRoute} = require('./route-fixture.cjs');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5444)}, async (browser, url) => {
  const page = await browser.newPage({viewport: {width: 1560, height: 980}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const item = id => ({Item:{id,quality:'normal'}});
  const nauvis = {kind:'planet',name:'nauvis'};
  function order(id, amount, location) {
    const at = flow => location ? {location,flow} : flow;
    return {
      strict_source:true, strict_sink:true,
      targets:[{id,flow:at(item('plated')),amount}],
      external_inputs:[
        {id:id+1,flow:at(item('blank')),penalty:0.5},
        {id:id+2,flow:at('Electricity'),penalty:0},
      ],
    };
  }
  await editSession(page, [{
    id:1, name:'校准', settings:{all_accessible:true,orbital_transport_costs:{item_flow_penalty_per_sec:0.25}},
    factories:[{id:2, name:'水槽', settings:{planet:'nauvis'}, ...order(4,1)}],
    universes:[{id:3, name:'轨道与地面', ...order(7,2,nauvis)}],
  }], {platingRacks:65,solve:true});
  await page.goto(url);
  const button = (el, name) => el.getByRole('button',{name,exact:true});
  const picker = page.locator('.picker');
  const choices = picker.locator('.choice');
  const current = el => el.getByLabel('电流',{exact:true});
  const rack = el => el.getByLabel('挂架',{exact:true});
  const card = page.locator('[data-mechanic-id]');
  const open = async () => {
    await page.locator('[data-guide="manual"]').click();
    await page.getByRole('button',{name:/^生产方式 · /}).click();
    await picker.getByLabel('来源',{exact:true}).selectOption({label:'plating @1'});
    await picker.getByText('455 项',{exact:true}).waitFor();
  };
  const next = async (el, group) =>
    button(el.getByRole('group',{name:group}), '下一页').click();
  const rated = /电镀槽 · 电流 4 档 · 挂架 64/;
  const verify = async el => {
    await el.getByText('输入 2.25/s · 返还 2.25/s',{exact:true}).waitFor();
    await el.getByText('-1000000 W',{exact:true}).waitFor();
    await el.getByText('+1/s',{exact:true}).waitFor();
  };
  const view = async () => page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    return runtime.selectedScope?.mechanics;
  });
  async function checkDelivery(row, amount, factory) {
    const location = nauvis;
    const {scope, status, report} = await page.evaluate(async () => {
      const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.recompute();
      return runtime.solve;
    });
    assert.equal(scope, factory);
    assert.equal(status.status,'solved');
    const load = status.mechanics.find(m => m.mechanic === row.id);
    assert.equal(load.amount,amount);
    assert.deepEqual(load.location ?? null,location);
    // One tile, one purchased blank and 6.5 item movements per bath.
    // Rack 0 has the same net flow but would cost only 3 per bath.
    assert.equal(status.cost,amount * 3.125);
    assert.equal(report.supplies.length,2);
    const blank = {location,flow:item('blank')};
    assert.deepEqual(report.supplies.find(s => s.resource.flow.Item?.id === 'blank'),
      {resource:blank,amount,cost:amount * 0.5});
    assert.deepEqual(status.flows.find(s => s.resource.flow.Item?.id === 'blank'),
      {resource:blank,amount:-amount});
    assert.deepEqual(status.flows.find(s => s.resource.flow.Item?.id === 'plated'),
      {resource:{location,flow:item('plated')},amount});
    assert.deepEqual(report.supplies.find(s => s.resource.flow === 'Electricity'),
      {resource:{location,flow:'Electricity'},amount:amount * 1e6,cost:0});
    const charge = page.locator('.solve-panel .transaction').filter({has:page.getByText(`${amount}/s`,{exact:true})});
    await charge.getByText(`费用 ${amount * 0.5}`,{exact:true}).waitFor();
  }
  try {
    await open();
    await current(picker).selectOption('4');
    await picker.getByText('65 项',{exact:true}).waitFor();
    await next(picker, '生产方式分页');
    const point = choices.filter({hasText:rated});
    await point.waitFor();
    await button(point.locator('..'), '查看').click();
    await verify(picker.getByRole('region',{name:'单台额定工作点'}));
    // Interrupt the first label read *after* the edit. A retry must use
    // the same installation and must not submit a second edit.
    await page.evaluate(() => {
      const api = window.__TAURI_INTERNALS__, read = api.invoke;
      api.invoke = async (command, args) => {
        if (command !== 'process_lookup') return read(command, args);
        api.invoke = read;
        throw Error('模拟目录读取中断');
      };
    });
    await point.click();
    await card.waitFor();
    const [saved] = await view();
    assert.equal(saved.mechanic.machine.id, 'plating-bath');

    // A saved rack beyond page one remains selected after reopening.
    await button(card,'更换生产方式').click();
    await waitFor(async () => await rack(picker).inputValue() === '64');
    await waitFor(async () => (await card.getAttribute('aria-label'))?.includes('挂架 64'));
    assert.deepEqual(await view(), [saved]);
    assert.equal(await current(picker).inputValue(),'4');
    assert.equal(await choices.count(),1);
    assert.ok(await point.isDisabled());
    await page.keyboard.press('Escape');
    await page.keyboard.press('Control+z');
    await card.waitFor({state:'detached'});

    // Search a gross-only input. The winner keeps its original provider
    // identity through preview, insertion and a round trip to a different page.
    await page.locator('.targets-panel .target-row .hover-icon').first().click({button:'right'});
    const modal = page.getByRole('dialog',{name:'供需建议'});
    const search = modal.getByLabel('搜索建议');
    const offer = modal.locator('.prefs-item').filter({hasText:rated});
    await search.fill('hanger 64');
    await button(offer,'试配').click();
    await verify(modal.getByRole('region',{name:'试配结果'}));
    await button(offer,'添加').click();
    await offer.getByText('✓ 已添加').waitFor();
    await search.fill('hanger');
    await modal.getByText('1–40 / 455').waitFor();
    await next(modal, '供需建议分页');
    await modal.getByText('41–80 / 455').waitFor();
    await search.fill('掛け具');
    await modal.getByText('没有匹配的机制').waitFor();
    await search.fill('hanger 64');
    await offer.getByText('✓ 已添加').waitFor();
    await button(modal, '关闭').click();
    const [added] = await view();
    assert.deepEqual(added.mechanic,saved.mechanic);
    assert.equal(added.location,undefined);
    await checkDelivery(added,1,2);

    await button(page,'规划偏好').click();
    const limits = page.getByRole('region',{name:'工作点限制'});
    await current(limits).selectOption('4');
    await limits.getByText('符合 65 / 455 个工作点').waitFor();
    await limits.getByLabel('搜索挂架').fill('64');
    await rack(limits).selectOption('64');
    await limits.getByText('符合 1 / 455 个工作点').waitFor();
    const apply = button(limits,'应用工作点限制');
    await apply.click();
    await apply.waitFor({state:'detached'});
    await page.keyboard.press('Escape');
    await button(page,'规划偏好').click();
    await limits.getByText('符合 1 / 455 个工作点').waitFor();
    assert.equal(await rack(limits).inputValue(),'64');
    await page.keyboard.press('Escape');

    await button(page,'轨道与地面').click();
    await button(page,'新增机制与目标地点').click();
    const sites = page.getByRole('dialog',{name:'新增机制与目标地点',exact:true});
    await button(sites,'nauvis').click();
    // Replace an incoming shipment with local production at the same site.
    // Its item and remote endpoint belong only to the original process.
    const cargo=(await selectRoute(page,'轨道投送','nauvis')).getByLabel('搜索原型');
    await cargo.fill('plated');
    await cargo.press('Enter');
    await confirmRoute(page);
    await button(card,'更换生产方式').click();
    await choices.filter({hasText:'轨道投送'}).getByText(/当前/).waitFor();
    const [receipt]=await view();
    assert.deepEqual(receipt.mechanic.peer,{kind:'space'});
    await picker.getByLabel('来源',{exact:true}).selectOption({label:'plating @1'});
    await picker.getByText('455 项',{exact:true}).waitFor();
    await picker.getByLabel('搜索生产方式').fill('电镀 挂架 64');
    await current(picker).selectOption('4');
    await point.click();
    const confirm=page.getByRole('dialog',{name:'确认替换机制'});
    await verify(confirm.getByRole('region',{name:'试配结果'}));
    assert.deepEqual(await view(),[receipt]);
    await button(confirm,'确认替换').click();
    await card.getByText(rated).first().waitFor();
    const [placed] = await view();
    assert.deepEqual(placed.mechanic,saved.mechanic);
    assert.deepEqual(placed.location,nauvis);
    assert.equal(placed.id,receipt.id);
    await checkDelivery(placed,2,3);
    await page.keyboard.press('Control+z');
    await waitFor(async()=>!!(await view())[0].mechanic.peer);
    assert.deepEqual(await view(),[receipt]);
    assert.deepEqual(errors,[]);
    console.log('Inherited and explicit plating sites passed with previews, recommendations, undo, planning filters and priced hanger returns.');
  } catch (error) {
    console.error(errors, (await page.locator('body').innerText()).slice(-1400));
    throw error;
  } finally {
    await page.close();
  }
});
