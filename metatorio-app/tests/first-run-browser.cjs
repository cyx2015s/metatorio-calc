const assert = require('node:assert/strict');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5257) }, async (browser, url) => {
  await Promise.all([
    exercise(await browser.newPage({ viewport: { width: 1280, height: 800 } }), url),
    // 主窗口最小尺寸 800 × 600，放大到 150% 后的可用区域。
    exercise(await browser.newPage({ viewport: { width: 534, height: 400 } }), url),
  ]);
}).catch(error => { console.error(error); process.exitCode = 1; });

async function exercise(page, url) {
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 4);
  await page.addInitScript(() => {
    window.__layoutDocument.projects.length = 0;
    const api = window.__TAURI_INTERNALS__;
    api.metadata = { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } };
    const raw = api.invoke;
    let loaded = false;
    window.__catalogSource = () => ({active:loaded ? 'test' : null});
    api.invoke = async (command, args) => {
      if (command === 'plugin:webview|set_webview_zoom') {
        window.testZoom = args.value;
        return;
      }
      if (command === 'list_contexts' && !loaded) return { active: null, contexts: [] };
      if (command === 'load_game_context') {
        loaded = true;
        return (await raw('list_contexts')).contexts[0];
      }
      return raw(command, args);
    };
  });
  const guide = page.getByRole('complementary', { name: '新手引导' });
  const button = name => page.getByRole('button', { name, exact: true });
  async function highlight(key) {
    const target = page.locator(`[data-guide="${key}"]`);
    await target.waitFor();
    await waitFor(async () => {
      const r = await target.boundingBox(), s = await page.locator('.spotlight').boundingBox();
      const card = await guide.boundingBox();
      if (!r || !s || !card) return false;
      const separate = card.x + card.width <= r.x || card.x >= r.x + r.width ||
        card.y + card.height <= r.y || card.y >= r.y + r.height;
      return separate && Math.abs(r.x - s.x) < 1 && Math.abs(r.y - s.y) < 1 && Math.abs(r.width - s.width) < 1;
    }).catch(async () => { throw Error(key + ' ' + await guide.textContent() + errors); });
    return target;
  }
  await page.goto(url, {timeout:60_000});
  await page.locator('.appbar').waitFor({ timeout: 20000 }).catch(async e => {
    console.error('startup', errors, (await page.locator('body').innerText()).slice(0,500)); throw e;
  });
  await highlight('data');
  await button('应用菜单').click();
  await guide.waitFor({ state: 'hidden' });
  await page.keyboard.press('Escape');
  await (await highlight('data')).click();
  await highlight('load');
  await button('关闭游戏数据').click();
  await (await highlight('data')).click();
  await (await highlight('load')).click();
  await highlight('path');
  await page.getByPlaceholder('游戏可执行文件路径').fill('factorio.exe');
  await (await highlight('submit')).click();
  await (await highlight('project')).click();
  await (await highlight('new')).click();
  await highlight('create');
  await button('创建').click();
  for (const key of ['targets', 'energy', 'custom']) {
    const target = await highlight(key);
    assert.ok(await target.evaluate(el => {
      const rect = el.getBoundingClientRect();
      const at = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
      return el.contains(at);
    }), '引导应露出可操作的控件 ' + key);
    await guide.getByText('下一步').click();
  }
  const narrow = await page.locator('[data-guide="more"]').count();
  if (narrow) await (await highlight('more')).click();
  await (await highlight('milestones')).click();
  const milestones = page.getByRole('dialog', { name: '科技里程碑' });
  await milestones.getByText('无视可达性（全部可用）').waitFor();
  await guide.waitFor({ state: 'hidden' });
  await milestones.getByText('完成').click();
  await highlight(narrow ? 'more' : 'milestones');
  await guide.getByText('下一步').click();
  await highlight('plan');
  await guide.getByText('完成').click();
  await button('应用菜单').click();
  await button('深色').click();
  const ratio = await page.evaluate(() => {
    const tokens = getComputedStyle(document.documentElement);
    function brightness(name) {
      const rgb = tokens.getPropertyValue(name).trim().slice(1).match(/../g)
        .map(hex => parseInt(hex, 16) / 255)
        .map(c => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
      return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    }
    return (brightness('--faint') + 0.05) / (brightness('--accent-dim') + 0.05);
  });
  assert.ok(ratio >= 4.5, '深色模式辅助文字对比度 ' + ratio);
  await button('放大界面').click();
  await button('110%').waitFor();
  await page.reload();
  await waitFor(() => page.evaluate(() => window.testZoom === 1.1));
  await button('应用菜单').click();
  await button('110%').click();
  await button('100%').waitFor();
  assert.equal(await guide.count(), 0);
  await button('新手引导').click();
  await highlight('data');
  await guide.getByText('跳过引导').click();
  assert.equal(await guide.count(), 0);
  assert.deepEqual(errors, []);
}
