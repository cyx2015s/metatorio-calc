// A single desktop window, a real project host and the installed game list.
// Only picker, installer and OS window events are simulated.
const assert = require('node:assert/strict');
const {withBrowser} = require('./browser-harness.cjs');
const {editSession, peerEdit} = require('./edit-session.cjs');
const {mockGameWindow} = require('./game-window.cjs');
const {execFileSync} = require('node:child_process');
const {product} = require('./rust-hosts.cjs');

async function verifyWindowExit(browser, url) {
  const page = await browser.newPage({viewport:{width:1340, height:920}});
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  const {games} = JSON.parse(execFileSync(product(), ['games'], {windowsHide:true, maxBuffer:8*1024*1024}));
  await editSession(page, [
    {id:1, name:'未命名甲', factories:[{id:2,name:'一厂', targets:[
      {id:1, flow:{Item:{id:'iron-plate',quality:'normal'}}, amount:1},
    ]}]},
    {id:3, name:'项目乙', factories:[{id:4,name:'二厂'}]},
  ]);
  await page.addInitScript(games => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    window.installs = 0;
    api.invoke = async (cmd, args) => {
      if (cmd === 'game_capabilities') return games;
      if (cmd === 'persist_tab' && args.saveAs) {
        window.quantityAtSave = window.editor.selectedScope.targets[0].amount;
        return new Promise(done => {window.cancelSave = () => done(null);});
      }
      if (cmd === 'plugin:updater|check') return {rid:40001,version:'3.0-test'};
      if (cmd === 'plugin:updater|download') return new Promise(done => {window.downloaded = () => done(40002);});
      if (cmd === 'plugin:updater|install') {
        window.installs++;
        // A second client could otherwise change the project between
        // confirmation and the installer's unconditional process exit.
        window.competitor = JSON.stringify({command:'dispatch', args:{
          expected:window.editor.captureEdit(3),
          message:{scope:'edit',action:{project:3,target:4, action:{'set-name':{name:'同行修改'}}}},
        }});
        window.duringInstall = await window.editSessionInvoke(window.competitor);
        throw Error('Installation declined');
      }
      if (cmd === 'plugin:resources|close' && args.rid >= 40001) return;
      return invoke(cmd, args);
    };
  }, games);
  await mockGameWindow(page);
  const button = name => page.getByRole('button',{name,exact:true});
  const close = () => page.evaluate(() => window.gameWindow.request());
  const confirm = page.getByRole('dialog',{name:'确认退出'});
  const update = page.getByRole('dialog',{name:'确认更新'});
  const tabs = page.getByRole('navigation',{name:'已打开的文档'});
  const workspace = tabs.getByRole('button',{name:/项目乙/});
  const dialog = page.getByRole('region',{name:'游戏文档'});
  const input = dialog.getByLabel('或粘贴游戏文档');
  const tag = '手工录入，尚未打开';
  const menu = page.locator('.project-trigger');
  try {
    await page.goto(url);
    await menu.waitFor();
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      window.editor = runtime;
      await runtime.selectProject(1);
    });
    // Opening the native dialog blurs the control. That alone must neither
    // write a draft nor lose it when the user decides to keep editing.
    const amount = page.locator('.targets-panel').getByLabel('目标数量');
    await amount.fill('120/min');
    await close();
    await confirm.getByRole('listitem').filter({hasText:'未命名甲'}).waitFor();
    await button('继续编辑').click();
    assert.equal(await amount.inputValue(),'120/min');
    assert.equal(await page.evaluate(() => window.editor.selectedScope.targets[0].amount),1);
    await amount.fill('1/0');
    await page.keyboard.press('Control+Shift+s');
    await page.locator('.targets-panel [aria-invalid="true"]').waitFor();
    assert.equal(await page.evaluate(() => !!window.cancelSave),false);
    await amount.fill('180/min');
    await page.keyboard.press('Control+s');
    await page.waitForFunction(() => !!window.cancelSave);
    assert.equal(await page.evaluate(() => window.quantityAtSave),3);
    await close();
    await page.getByRole('alert').filter({hasText:'正在处理'}).waitFor();
    assert.equal(await confirm.count(),0);
    await page.evaluate(() => window.cancelSave());
    await page.waitForFunction(() => !window.editor.busy);
    await page.evaluate(() => window.editor.selectProject(3));

    // The selected project and the current game are both clean. The
    // unbound edit belongs to a different project in the hidden workspace.
    await button('打开游戏文档').click();
    await dialog.getByLabel('游戏加载器').selectOption('foundry');
    await close();
    await confirm.getByRole('listitem').filter({hasText:'未命名甲'}).waitFor();
    assert.equal(await confirm.getByRole('listitem').count(),1);
    await button('继续编辑').click();
    await workspace.click();

    // The installer starts downloading when no game form has been edited.
    // Capture a new draft on the other tab during download.
    await button('应用菜单').click();
    await button('检查更新…').click();
    await button('下载并更新').click();
    await page.waitForFunction(() => !!window.downloaded);
    const game = tabs.getByRole('button',{name:/打开文档|粘贴的文档/});
    await game.click();
    if (!await input.isVisible()) await dialog.getByText('粘贴游戏文档',{exact:true}).click();
  await input.fill(tag);
    await workspace.click();
    await page.evaluate(() => window.downloaded());
    await update.getByRole('listitem').filter({hasText:'未命名甲'}).waitFor();
    assert.equal(await update.getByRole('listitem').count(),2);
    assert.equal(await page.evaluate(() => window.installs),0);
    await button('放弃并更新').click();
    await page.getByRole('alert').filter({hasText:'Installation declined'}).waitFor();
    assert.ok(await page.evaluate(() => !!window.duringInstall.Err));
    await game.click();
    assert.equal(await input.inputValue(),tag);

    // Retry the identical competing edit after the failed update. It can
    // now commit, but a previously opened exit prompt cannot discard it.
    await close();
    await confirm.waitFor();
    const after = await page.evaluate(async () => {
      const result = await window.editSessionInvoke(window.competitor);
      await window.editor.refresh();
      return result.Ok?.changed;
    });
    assert.equal(after,true);
    await button('放弃并退出').click();
    await page.getByRole('alert').filter({hasText:'无法关闭窗口'}).waitFor();
    assert.equal(await page.evaluate(() => window.gameWindow.closed),false);
    assert.equal(await input.inputValue(),tag);
    await dialog.getByRole('button',{name:'关闭文档'}).click();
    await dialog.getByRole('button',{name:'放弃修改'}).click();
    await dialog.waitFor({state:'detached'});

    // The last native tab going away must not disable window protection.
    await close();
    await confirm.getByRole('listitem').filter({hasText:'项目乙'}).waitFor();
    assert.equal(await confirm.getByRole('listitem').count(),2);
    await button('继续编辑').click();
    await peerEdit(page,{scope:'edit',action:{project:3,target:4,action:{'set-name':{name:'继续编辑后'}}}});
    await close();
    await button('放弃并退出').click();
    await page.waitForFunction(() => window.gameWindow.closed);
    assert.deepEqual(errors,[]);
  } finally {
    await page.close();
  }
}

module.exports = {verifyWindowExit};
if (require.main === module) {
  withBrowser({port: Number(process.env.UI_TEST_PORT || 5242)}, verifyWindowExit)
    .then(() => console.log('Workspace, draft, competing edit and restart protection passed.'))
    .catch(e => {console.error(e); process.exitCode = 1;});
}
