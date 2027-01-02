// An independent installation for timing and layout tests. The ids carry
// no directional meaning. The real workshop uses editSession's catalog.
const routes = ['火箭发运', '轨道投送'].map((title, i) => ({
  title, tile:null,
  process:{provider:'test/fleet',revision:7,id:['a:b','a/b'][i]},
  route:{rate:1,input:{end:i ? 'peer' : 'host'},output:{end:i ? 'host' : 'peer'},
    charges:{fixed:1,kilograms:0,stacks:0,spoilage:0}},
}));

async function selectRoute(page, title, ground, platform) {
  await page.locator('[data-guide="manual"]').click();
  const menu=page.getByRole('dialog',{name:'选择要添加的机制'});
  const shortcut=menu.getByRole('button',{name:/^轨道货运 · /});
  // A synthetic catalog can omit the installed provider descriptions.
  await menu.getByRole('button',{name:/生产方式.*项/}).waitFor();
  if(await shortcut.count())await shortcut.click();
  else await menu.getByRole('button',{name:/生产方式.*项/}).click();
  await menu.getByLabel('搜索生产方式').fill(title);
  await menu.getByText('1 项',{exact:true}).waitFor();
  await menu.locator('.choice').filter({hasText:title}).click();
  if(ground)await menu.getByLabel('货运地面').selectOption({label:ground});
  if(platform)await menu.getByLabel('货运平台').selectOption({label:platform});
  await menu.getByRole('button',{name:'选择物品并试配'}).click();
  const picker=page.getByRole('dialog',{name:'选择'+title+'物品',exact:true});
  await picker.waitFor();
  return picker;
}

async function confirmRoute(page){
  const dialog=page.getByRole('dialog',{name:'确认运输配置'});
  await dialog.getByRole('button',{name:'添加机制',exact:true}).click();
  await dialog.waitFor({state:'detached'});
}

module.exports={routes, selectRoute, confirmRoute};
