// One window and one Rust document host. Only native pickers, window events
// and the delivery time of one reply are simulated. Requires the local DSP game.
const assert = require('node:assert/strict');
const {execFileSync} = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const {withBrowser} = require('./browser-harness.cjs');
const {editSession, fileDialogs} = require('./edit-session.cjs');
const {mockGameWindow} = require('./game-window.cjs');
const {product} = require('./rust-hosts.cjs');

async function mixed(browser, url) {
  assert.ok(process.env.METATORIO_DSP_ROOT, 'Set METATORIO_DSP_ROOT to the local game directory');
  const root = path.resolve(process.env.METATORIO_DSP_ROOT);
  const sample = path.resolve(__dirname, '../../example/extensions/line-exchange');
  const dump = path.join(sample, 'dump.json');
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'metatorio-mixed-'));
  const files = ['orders.json', 'original.metatorio', 'saved.metatorio'].map(name => path.join(dir,name));
  const [orders, source, copy] = files;
  const page = await browser.newPage({viewport:{width:1440, height:930}});
  const errors = [];
  page.setDefaultTimeout(18000);
  page.on('pageerror', error => errors.push(String(error)));
  const button = name => page.getByRole('button',{name,exact:true});
  const strip = page.getByRole('navigation',{name:'已打开的文档'});
  const current = strip.locator('[aria-current="page"]');
  const sheet = page.getByRole('region',{name:'游戏文档'});
  const pick = file => page.evaluate(file => {window.__pickedFile = file;}, file);
  async function iron(amount) {
    await sheet.getByRole('button',{name:'原始 JSON',exact:true}).click();
    const result = JSON.parse(await sheet.getByLabel('原始运行结果').inputValue()).result;
    const item = result.balances.find(b => b.item === 1101);
    assert.deepEqual([item.target, item.product, item.purchase], [amount,amount,0]);
  }
  const delivered = rate => page.getByText(new RegExp('^实交 ' + rate + '\\b')).first().waitFor();
  const saved = () => current.getByLabel('有修改').waitFor({state:'detached'});
  const close = async () => {
    await button('关闭文档').click();
    await button('不保存关闭').click();
  };
  try {
    const cli = product();
    const reopen = (...args) => JSON.parse(execFileSync(cli,['game',...args],{encoding:'utf8',windowsHide:true,timeout:60000})).result;
    const originalProject = path.join(sample,'factory.metatorio');
    const baseline = reopen('factorio',originalProject,'--data',dump,'--selection','{"project":1,"scope":2}');
    const legacy = JSON.parse(await fs.readFile(originalProject,'utf8'));
    legacy.projects[0].context_id = baseline.context_id;
    legacy.projects[0].settings.time_scale = 'seconds';
    const original = JSON.stringify(legacy);
    await fs.writeFile(source, original);
    await editSession(page, [], {
      projectFiles:files, prototypes:null, companion:root, solve:true,
      contexts:{[baseline.context_id]:JSON.parse(await fs.readFile(dump,'utf8'))},
    });
    await mockGameWindow(page);
    await page.addInitScript(fileDialogs, {files, pending:[{game:'dsp'}]});
    await page.addInitScript(() => {
      const api = window.__TAURI_INTERNALS__, {invoke} = api;
      api.invoke = async (cmd, args) => {
        const reply = await invoke(cmd, args);
        if (window.holdPlan && cmd === 'query_game_document' && JSON.parse(args.input).preset) {
          window.holdPlan = false;
          await new Promise(resolve => {window.releasePlan = resolve;});
        }
        return reply;
      };
    });
    await page.goto(url);
    await button('选择目录并新建规划…').click();
    await iron(3);
    const rate = sheet.locator('[data-group="targets"]').getByLabel('交付量');
    await rate.fill('5');
    await iron(5);
    await button('撤销').click();
    await iron(3);
    await button('重做').click();
    await iron(5);
    assert.equal(await page.evaluate(() => window.__layoutCalls.some(c => c.command === 'sync_document' || c.command === 'catalog_index')),false);

    await button('打开游戏文档').click();
    await sheet.getByLabel('游戏加载器').selectOption('factorio');
    await pick(source);
    await button('打开文档…').click();
    await delivered(10);
    const amount = page.locator('.targets-panel').getByLabel('目标数量');
    await amount.fill('12/s');
    await amount.press('Enter');
    await delivered(12);
    await button('撤销').click();
    await delivered(10);
    await button('重做').click();
    await delivered(12);
    await page.evaluate(() => window.gameWindow.request());
    const pending = page.getByRole('dialog',{name:'确认退出'}).getByRole('listitem');
    await pending.nth(1).waitFor();
    assert.equal(await pending.count(), 2);
    await button('继续编辑').click();

    const dsp = strip.getByRole('button',{name:/戴森球/});
    const project = strip.getByTitle('铁板联合生产');
    await dsp.click();
    await page.evaluate(() => { window.holdPlan = true; });
    await button('自动规划').click();
    await page.waitForFunction(() => !!window.releasePlan);
    await button('取消任务').click();
    await project.click();
    await delivered(12);
    await pick(copy);
    await page.keyboard.press('Control+s');
    await saved();
    assert.equal(await fs.readFile(source,'utf8'),original);
    await page.evaluate(() => window.releasePlan());
    await dsp.click();
    await pick(orders);
    await page.keyboard.press('Control+Shift+s');
    await saved();
    await close();
    await delivered(12);
    await close();
    await strip.getByTitle('铁板联合生产').waitFor({state:'detached'});

    await button('打开游戏文档').click();
    await sheet.getByLabel('游戏加载器').selectOption('dsp');
    await pick(orders);
    await button('选择文件…').click();
    await button('选择目录并打开…').click();
    await iron(5);
    await button('打开游戏文档').click();
    await sheet.getByLabel('游戏加载器').selectOption('factorio');
    await pick(copy);
    await button('打开文档…').click();
    await delivered(12);
    assert.equal(await strip.getByLabel('有修改').count(),0);
    assert.deepEqual(errors,[]);

    const dspPlan = reopen('dsp', orders,'--data',root,'--input','{"automatic":true}');
    const bar = dspPlan.balances.find(row => row.item === 1101);
    assert.deepEqual([bar.target,bar.product,bar.purchase],[5,5,0]);
    const {projects:[savedProject]} = JSON.parse(await fs.readFile(copy,'utf8'));
    const scope = savedProject.scopes[0].id;
    const {report} = reopen('factorio',copy,'--data',dump,'--selection',
      JSON.stringify({project:savedProject.id,scope})).result;
    assert.equal(report.boundary.find(row => row.role === 'order').amount,12);
    assert.equal(report.supplies.find(row => row.resource.flow.Item?.id === 'iron-ore').amount,12);
    assert.equal(report.supplies.find(row => row.resource.flow === 'Electricity').amount,48);
    console.log('Mixed workspace passed. Both native files reopened in the UI and CLI with matching deliveries and purchases.');
  } catch (e) {
    console.error(errors, (await page.locator('body').innerText()).slice(0,950));
    throw e;
  } finally {
    await page.close();
    await fs.rm(dir, {recursive:true, force:true});
  }
}
withBrowser({port:Number(process.env.UI_TEST_PORT || 5498)},mixed).catch(e=>{ console.error(e);process.exitCode=1; });
