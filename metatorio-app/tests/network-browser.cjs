const { withBrowser } = require('./browser-harness.cjs');
const {installNetworkPngMock}=require('./network-png-mock.cjs');
const { verifyNetworkProviders } = require('./network-provider-browser.cjs');
const {seed, waitFor} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

async function verifyBlueprintEditor(page) {
  const blueprint = page.getByRole('dialog', {name: 'Factorio 2.1 工厂蓝图', exact: true});
  const ready = blueprint.getByText('静态校验通过', {exact: true});
  await ready.waitFor();
  assert.equal(await blueprint.getByLabel('蓝图规划器').locator('option:checked').innerText(), '默认 · 紧凑生产区');
  assert.equal(await page.evaluate(() => window.__layoutRequests[0].planner), undefined);
  await blueprint.getByText('18.0%', {exact: true}).waitFor();
  await blueprint.getByText('含附加设施导出 12 × 10 格', {exact: true}).waitFor();
  await blueprint.getByText('按需溢流', {exact: true}).waitFor();
  const bpCanvas = blueprint.locator('canvas');
  await bpCanvas.waitFor();
  const pixels = () => bpCanvas.evaluate(c => c.toDataURL().slice(-5000));
  const beforePort = await pixels();
  const water = blueprint.getByRole('button', {name: /15 °C/});
  assert.match(await water.innerText(), /0, 7/);
  await water.click();
  assert.equal(await water.getAttribute('aria-pressed'), 'true');
  assert.notEqual(await pixels(), beforePort);
  await blueprint.getByRole('button', {name: '全景', exact: true}).click();
  assert.equal(await water.getAttribute('aria-pressed'), 'false');
  await blueprint.getByRole('button', {name: /查看用量/}).click();
  await blueprint.getByText(/每台燃料槽放 10 个/).waitFor();
  await blueprint.getByText(/× 20$/).waitFor();
  await blueprint.getByRole('button', {name: /布局与接驳/}).click();
  const copy = blueprint.getByRole('button', {name: '复制蓝图字符串', exact: true});
  await copy.click();
  assert.equal(await page.evaluate(() => window.__copied), '0test');
  await blueprint.getByLabel('最大宽度').fill('1');
  assert.equal(await copy.isDisabled(), true);
  await blueprint.getByRole('button', {name: '重新生成', exact: true}).click();
  await blueprint.getByText(/未在限制内/).waitFor();
  assert.equal(await copy.isDisabled(), true);
  await blueprint.getByLabel('最大宽度').fill('12');
  await blueprint.getByLabel('最大高度').fill('10');
  await blueprint.getByLabel('额外机器上限').fill('0');
  await blueprint.getByLabel('摆位尝试次数').fill('0');
  await blueprint.getByLabel('布局种子').fill('123');
  await blueprint.getByLabel('输出侧').selectOption('east');
  const products = blueprint.locator('.product');
  assert.equal(await products.count(), 2);
  const box = index => products.nth(index).getByRole('button', {name:'装箱'});
  assert.equal(await box(1).isDisabled(), true);
  await blueprint.getByLabel('输入侧').selectOption('west');
  assert.equal(await blueprint.getByLabel('机器人指令平台').isDisabled(), true);
  await blueprint.getByLabel('手动指定可用物流设备').check();
  await blueprint.locator('select option[value="modded-belt"]').waitFor({state: 'attached'});
  await blueprint.getByRole('combobox', {name:'传送带', exact:true}).selectOption('modded-belt');
  await blueprint.getByLabel('电杆品质').selectOption('rare');
  await blueprint.getByLabel('机械臂品质').selectOption('epic');
  await blueprint.getByRole('button', {name:'全部装箱'}).click();
  assert.equal(await box(0).getAttribute('aria-pressed'), 'true');
  assert.equal(await box(1).getAttribute('aria-pressed'), 'true');
  await products.nth(0).getByRole('button', {name:'传送带'}).click();
  assert.equal(await box(0).getAttribute('aria-pressed'), 'false');
  await blueprint.getByLabel('机器人指令平台').selectOption('station');
  await blueprint.getByText(/建筑半径 37.5 格/).waitFor();
  await blueprint.getByText('供电半径 4.5 格 · 接线距离 11.5 格').waitFor();
  await blueprint.getByLabel('回收产线定速').uncheck();
  await blueprint.getByRole('button', {name: '生成蓝图', exact: true}).click();
  await ready.waitFor();
  const opts = await page.evaluate(() => window.__layoutRequests.at(-1));
  assert.deepEqual([opts.max_width,opts.max_height,opts.max_extra_machines,opts.placement_trials,opts.layout_seed], [12,10,0,0,123]);
  assert.deepEqual([opts.pole_quality, opts.inserter_quality], ['rare', 'epic']);
  assert.deepEqual([opts.input_side, opts.roboport_name], ['west', 'station']);
  assert.equal(opts.output_side, 'east');
  assert.deepEqual(opts.boxed_outputs, [{id:'iron-gear-wheel', quality:'rare'}]);
  assert.match(await blueprint.innerText(), /西侧进料 · 东侧出带/);
  const bin = blueprint.locator('.port').filter({hasText:'装箱'});
  assert.match(await bin.innerText(), /4, 5/);
  const beforeBin = await pixels();
  await bin.click();
  assert.equal(await bin.getAttribute('aria-pressed'), 'true');
  assert.notEqual(await pixels(), beforeBin);
  await blueprint.getByRole('button', {name:'全景', exact:true}).click();

  const field = blueprint.getByRole('button', {name: '建筑范围'});
  const beforeField = await pixels();
  await field.click();
  assert.equal(await field.getAttribute('aria-pressed'), 'true');
  assert.notEqual(await pixels(), beforeField);
  await field.click();
  assert.deepEqual([opts.belt_name,opts.manual_logistics,opts.pace_recovery], ['modded-belt',true,false]);
  assert.deepEqual(await page.evaluate(() => window.__logisticsCatalogs), [false,true]);
  // A modal opened from the results rail must survive the rail being
  // hidden on a compact display. Keep both the draft and the solved map.
  const wide = page.viewportSize();
  await page.setViewportSize({width: 800, height: 700});
  await page.locator('.rail-right.collapsed').waitFor({state:'attached'});
  await ready.waitFor();
  assert.equal(await box(1).getAttribute('aria-pressed'), 'true');
  assert.equal(await blueprint.getByLabel('输出侧').inputValue(), 'east');
  assert.equal(await copy.isEnabled(), true);
  await page.setViewportSize(wide);
  await page.locator('.rail-right:not(.collapsed)').waitFor({state:'attached'});
  await blueprint.getByRole('button', {name: '恢复默认'}).click();
  await waitFor(async () => (await page.evaluate(() => window.__logisticsCatalogs.length)) === 3);
  assert.equal(await blueprint.getByLabel('机械臂品质').count(), 0);
  assert.equal(await blueprint.getByLabel('输出侧').inputValue(), 'any');
  assert.equal(await box(1).getAttribute('aria-pressed'), 'false');
  assert.equal(await blueprint.getByLabel('输入侧').inputValue(), 'any');
  assert.equal(await blueprint.getByLabel('机器人指令平台').inputValue(), '');
  assert.equal(await copy.isDisabled(), true);
  // Explicit providers are not client-side aliases of the default.
  await blueprint.getByLabel('蓝图规划器').selectOption('test.external-grid');
  await blueprint.getByRole('button',{name:'重新生成',exact:true}).click();
  await blueprint.getByText('部分布置 · 含场外负载',{exact:true}).waitFor();
  assert.equal(await page.evaluate(() => window.__layoutRequests.at(-1).planner),'test.external-grid');
  await blueprint.getByRole('button',{name:/查看边界/}).click();
  await blueprint.getByText('场外负载 · 未布置',{exact:true}).waitFor();
  await blueprint.getByText(/#7 · 太阳能/).waitFor();
  assert.match(await blueprint.innerText(),/场外 \+42 kW/);
  assert.match(await blueprint.innerText(),/原解 1\.6 台 → 布局 1\.6 台/);
  assert.match(await blueprint.innerText(),/−2 kW/);
  await page.keyboard.press('Escape');
  await blueprint.waitFor({state: 'detached'});
}

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5203), preview: !!process.env.NETWORK_PREVIEW }, async (browser, url) => {
    const page = await browser.newPage({viewport: {width: 1600, height: 1100}, deviceScaleFactor: 2, acceptDownloads: true});
    page.setDefaultTimeout(30000);
    const errors = [], requests = [];
    page.on('pageerror', error => errors.push(error.stack ?? String(error)));
    page.on('request', request => requests.push(request.url()));
    await seed(page, 96);
    await page.addInitScript(() => {
      localStorage.setItem('metatorio-ui-font', 'Courier New');
      localStorage.setItem('metatorio-mono-font', 'Consolas');
      const factory = window.__layoutDocument.projects[0].factories[0];
      factory.targets = [{id:1, flow:{Item:{id:'iron-gear-wheel', quality:'normal'}}, amount:1.5}];
      // The rare grade comes from a solved expression. Keep its control
      // visible if a later attempt exceeds the requested footprint.
      factory.target_expressions = [{id:2,constant:1.5,terms:[
        {id:3,flow:{Item:{id:'iron-gear-wheel',quality:'rare'}},coefficient:1},
      ]}];
      const raw = window.__TAURI_INTERNALS__.invoke;
      // Installation owns provider choice. The default is deliberately
      // second, and the logistics catalog only describes equipment.
      const planners = [
        {id:'test.external-grid',label:'场外供电'},
        {id:'test.default',label:'紧凑生产区'},
      ];
      const defaultPlanner = 'test.default';
      window.__pngExports = [];
      window.__layoutRequests = [];
      window.__logisticsCatalogs = [];
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true, value: {writeText: async text => { window.__copied = text; }},
      });
      let failed = false;
      window.__TAURI_INTERNALS__.invoke = async (command, args) => {
        if (command === 'game_capabilities') {
          const games = await raw(command, args);
          const layout = games.find(g => g.id === 'factorio').capabilities.find(c => c.id === 'blueprint');
          layout.default_provider = defaultPlanner;
          layout.providers = planners.map(p => ({...p, description:p.label}));
          return games;
        }
        if (command === 'get_blueprint_logistics_catalog') {
          window.__logisticsCatalogs.push(args.manual);
          const belts = ['transport-belt'];
          if (args.manual) belts.push('modded-belt');
          return {
            output_container: args.manual ? 'mod-bin' : null,
            belts: belts.map(belt_name => ({belt_name, underground_name: 'underground-belt', splitter_name: 'splitter',
              base_items_per_sec: 15, max_underground_gap: 4})),
            undergrounds: [{name: 'underground-belt', base_items_per_sec: 15, max_underground_gap: 4}],
            splitters: [{name: 'splitter', base_items_per_sec: 15}],
            roboports: args.manual ? [{name:'station', footprint:[4,2], construction_radius:37.5, connection_distance:12}] : [],
            qualities: args.manual ? ['rare', 'epic'].map(name => ({name, inserter_speed_multiplier: 1.6,
              supply_distance_bonus: 2, wire_reach_bonus: 4, inserter_rates: {inserter: 1.6}})) : [],
            poles: [{name: 'small-electric-pole', footprint_w: 1, footprint_h: 1, wire_reach: 7.5, supply_radius: 2.5}],
            inserters: [{name: 'inserter', reach: 1, hand_capacity: 1, estimated_items_per_sec: 1}],
            max_achievable_belt_stack_size: 1, tech_max_belt_stack_size: 1,
            default_belt_name: 'transport-belt', default_pole_name: 'small-electric-pole',
            default_inserter_name: 'inserter', default_long_inserter_name: 'long-handed-inserter',
            default_output_inserter_name: null, default_placement_trials: 440, default_layout_seed: 0,
          };
        }
        if (command === 'generate_factory_blueprint') {
          window.__layoutRequests.push(args.options);
          if (args.options.max_width === 1) throw Error('当前搜索未在限制内找到可用布局。');
          const iron = {resource: {kind: 'item', name: 'iron-plate', quality: 'normal'}, rate: 3};
          const water = {resource: {kind: 'fluid', name: 'water'}, rate: 60, temperature: [15, 15]};
          const product = {resource: {kind: 'item', name: 'iron-gear-wheel'}, rate: 1.5};
          const rare = {...product, resource:{...product.resource,quality:'rare'}};
          const boxed = args.options.boxed_outputs.some(p => p.quality === 'rare');
          const relief = {resource: {kind: 'item', name: 'ice'}, rate: 0};
          const bounds = {min_x: -5, min_y: -4, max_x: 4, max_y: 5, width: 10, height: 10, area: 100};
          const planner = planners.find(p => p.id === (args.options.planner ?? defaultPlanner));
          if (!planner) throw Error('Unknown planner: ' + args.options.planner);
          const external = planner.id === 'test.external-grid';
          const roboport = args.options.roboport_name ? {name:'station', footprint:[4,2], construction_radius:37.5, connection_distance:12} : null;
          return {
            planner,
            boundary:{factory:args.factory,planet:'nauvis',onsite:[5],offsite:external ? [7] : [],allocated:[],fuel_assignments:[],
              flows:external ? [{flow:'Electricity',input:42000,output:0,offsite:42000,goal:null,solved:0}] : []},
            effects:{recipes:[{mechanic:5,recipe:{id:'iron-gear-wheel',quality:'normal'},
              machine:{id:'assembling-machine-2',quality:'normal'},groups:1,solved:1.6,duty:1.6}],
              changes:[{flow:'Electricity',rate:-2000}],unverified:[]},
            installations:[],circuits:[],
            offsite:external ? [{mechanic:7,kind:'solar',amount:1,ports:[{flow:'Electricity', rate:42000}],
              devices:[{entity:{id:'solar-panel',quality:'normal'},equivalents:1,placements:[]}]}] : [],
            label: '测试蓝图', machine_area: 18, blueprint_string: '0test',
            additional_machines: 0, routed_candidates: 5, rejected_by_limits: 1,
            production_bounds: bounds, bounding_box: {...bounds, max_x: 6, width: 12, area: 120},
            production_entities: 6, production_poles: 0, production_wires: 0, minimum_belts: 2, actual_belts: 2,
            total_entities: 8, total_machines: 2, total_beacons: 0, total_poles: 0, total_wires: 0,
            total_roboports: roboport ? 1 : 0,
            output_chests: boxed ? [{name:'mod-bin',x:-1,y:1,flow:rare}] : [],
            glyphs: [
              ...(boxed ? [{name:'mod-bin',width:1,height:1,kind:'storage',direction:'north',tiles:[[-1,1]]}] : []),
              ...(roboport ? [{name:'station', width:4, height:2, kind:'roboport', direction:'north', tiles:[[-3,3]]}] : []),
              {name: 'assembling-machine-2', width: 3, height: 3, kind: 'machine', direction: 'north',
                tiles: [[-3, -3], [1, 0]]},
              {name: 'transport-belt', width: 1, height: 1, kind: 'belt', direction: 'east',
                tiles: [[-5, -3], [4, 1], [-5, 4]]},
              {name: 'pipe', width: 1, height: 1, kind: 'pipe', direction: 'west', tiles: [[-5, 3]]},
            ],
            connections: [
              {x: -5, y: -3, side: 'west', output: false, flow: iron},
              {x: -5, y: 3, side: 'west', output: false, flow: water},
              {x: 4, y: 1, side: 'east', output: true, flow: product},
              ...(!boxed ? [{x: 4, y: 2, side: 'east', output: true, flow: rare}] : []),
              {x: 4, y: 4, side: 'east', output: true, flow: relief},
            ],
            cold_start_loops: [{
              recipes: ['bioflux'], loop_items: [{kind: 'item', name: 'nutrients', quality: 'normal'}],
              loop_fluids: [], suggested_seed: {kind: 'item', name: 'nutrients', quality: 'normal'},
              seeds: [{recipe: 'bioflux', recipe_quality: 'normal', machine: 'biochamber',
                machine_quality: 'normal', resource: {kind: 'item', name: 'nutrients', quality: 'normal'},
                fuel: true, per_machine: 10, machines: 2}],
            }],
            ports: {external_items: [iron], external_fluids: [water], target_outputs: [product, rare],
              overflow_items: [relief], overflow_fluids: [], terrain_demand_items: [], terrain_demand_fluids: []},
            verification_passed: true, verification_summary: '', warnings: [],
            verification: {passed: true, power_grid_components: 1, max_pipe_extent: 0,
              pipeline_limit: 320, pipeline_extent_exceeded: null, roundtrip_ok: true,
              tile_collisions: [], unpowered_entities: [], invalid_wires: [],
              invalid_inserters: [], unpaired_undergrounds: [], item_transport_errors: [], fluid_transport_errors: [],
              uncovered_beacons: [], beacon_count_mismatches: []},
            effective_options: {input_side: args.options.input_side, output_side: args.options.output_side, roboport, pace_recovery: args.options.pace_recovery, belt_name: 'transport-belt',
              belt_items_per_sec: 15, stack_size: 1, underground_name: 'underground-belt', splitter_name: 'splitter',
              pole_name: 'small-electric-pole', inserter_name: 'inserter',
              long_inserter_name: 'long-handed-inserter', output_inserter_name: null,
              layout_seed: args.options.layout_seed ?? 0, placement_trials: args.options.placement_trials ?? 440,
              include_port_labels: true, include_sandbox_io: false},
          };
        }
        if (command === 'analyze_factory_clusters') {
          return {provider:args.provider, edit_guard:args.expected, report:{
            zones: [{name: 'iron-plate', anchor: {mechanic: 1}, members: [{mechanic: 1, name: 'iron-plate', machines: 1 / 3, share: 1}]}],
            unassigned: [], inter_zone_links: 0, inter_zone_transport: 0,
            split_mechanics: 0, extra_rounded_machines: 0, cyclic_groups: 0,
          }};
        }
        if (command === 'icon') {
          const canvas = document.createElement('canvas');
          canvas.width = canvas.height = 32;
          const ctx = canvas.getContext('2d');
          ctx.fillStyle = args.ty === 'quality' ? '#237bea' : '#b8b8b8';
          ctx.fillRect(0, 0, 32, 32);
          return Array.from(atob(canvas.toDataURL().split(',')[1]), c => c.charCodeAt(0));
        }
        const value = await raw(command, args);
        if (command === 'dispatch') {
          const edit = args.message.action?.action?.mechanic;
          const entry = window.__layoutDocument.projects[0].factories[0].mechanics.find(entry => entry.id === edit?.mechanic);
          const action = edit?.action;
          if (action?.select?.role === 'recipe') entry.mechanic.recipe = action.select.value;
          if (action?.select?.role === 'machine') entry.mechanic.machine = action.select.value;
        }
        return value;
      };
      window.__expandRow = async args => {
        if (args.mechanic === 95 && !failed) { failed = true; throw Error('retryable expansion failure'); }
        const item = (id, quality = 'normal') => ({Item: {id, quality}});
        if (args.mechanic === 1) return [[item('iron-plate'), 2], [item('iron-ore'), -2], ['Electricity', -24000]];
        if (args.mechanic === 2) return [[item('iron-plate', 'rare'), 0.2], [item('iron-ore'), -2]];
        if (args.mechanic === 3) return [[item('iron-ore'), 4]];
        if (args.mechanic === 4) return [[{Fluid: {name: 'steam', temperature: [165, 165]}}, 3]];
        if (args.mechanic === 7) return [[{Fluid: {name: 'steam', temperature: [100, 500]}}, -3], ['Electricity', 90000]];
        if (args.mechanic === 9) return [[{VirtualScience: 'iron-plate'}, 1]];
        return [[item('coal'), 1], ['Electricity', -1000]];
      };
    });
    await page.addInitScript(installNetworkPngMock,{deferDialog:true});
    await page.goto(url);
    try {
      await page.locator('.mech-card').first().waitFor();
    } catch (error) {
      const text = (await page.locator('body').innerText()).slice(0, 1500);
      throw Error(`Initial mechanism list did not render: ${JSON.stringify({errors, text})}`, {cause: error});
    }
    assert.equal(await page.getByRole('button', {name: '列表', exact: true}).getAttribute('aria-pressed'), 'true');
    assert.ok(!requests.some(request => /cytoscape|elk\.bundled/.test(request)), 'graph engines remain lazy in the default list');
    // 聚类推荐在默认列表视图下即可直接访问，不依赖网络模式。
    const solvePanel = page.locator('.solve-panel');
    await solvePanel.getByRole('tab', {name: /^功能分区/}).click();
    const clusters = solvePanel.getByRole('region', {name: '工厂聚类分析', exact: true});
    await clusters.waitFor();
    assert.equal(await clusters.getByLabel('分区算法').inputValue(), 'fafp-ns');
    await clusters.getByText('铁板', {exact: true}).first().waitFor();
    await clusters.getByRole('button', {name: '聚焦', exact: true}).click();
    await page.getByRole('status', {name: '功能区列表筛选'}).waitFor();
    await waitFor(async () => await page.locator('[data-mechanic-row]').count() === 1);
    assert.equal(await page.locator('[data-mechanic-row]').getAttribute('data-mechanic-row'), '1');
    await page.getByRole('button', {name: '显示全部', exact: true}).click();
    await waitFor(async () => await page.locator('[data-mechanic-row]').count() > 1);
    await page.getByRole('button', {name: '网络', exact: true}).click();
    const graph = page.getByRole('region', {name: '机制网络视图', exact: true});
    await graph.getByText('1 个机制展开失败', {exact: true}).waitFor();
    await graph.getByRole('button', {name: '重试展开', exact: true}).click();
    const ready = async () => {
      try {
        await waitFor(async () => await graph.getAttribute('data-network-ready') === 'true' &&
          !/展开 \d+ \/|展开失败|布局中/.test(await graph.textContent()), 600);
      } catch (error) {
        throw Error(`${error}\n${JSON.stringify({errors, text: await page.locator('.center').textContent()})}`);
      }
    };
    await ready();
    if (process.env.NETWORK_TEST_TRACE) console.log('network ready');
    assert.ok(await graph.locator('canvas').count() > 0, 'Cytoscape rendered a real canvas');
    const nodeIcons = () => graph.locator('.network-canvas').evaluate(node => {
      const cy = node._cyreg.cy;
      const normal = cy.nodes().filter(n => n.data('kind') === 'flow' && n.data('label') === '铁板\n普通').first();
      const rare = cy.nodes().filter(n => n.data('kind') === 'flow' && n.data('label') === '铁板\n稀有').first();
      const merged = cy.nodes().filter(n => n.data('kind') === 'mechanic' && n.data('label').includes('个机制') && n.data('label').startsWith('铁板')).first();
      const layers = n => n.pstyle('background-image').value.length;
      return {normal: layers(normal), rare: layers(rare), merged: layers(merged), width: merged.width(), fontSize: merged.numericStyle('font-size'), edgeFontSize: cy.edges().filter(e=>e.data('kind')!=='compatibility').first().numericStyle('font-size'),
        zoom: cy.zoom(), pan: cy.pan(), positions: cy.nodes().map(n => [n.id(), n.position()])};
    });
    await waitFor(async () => (await nodeIcons()).rare === 2 && (await nodeIcons()).merged === 3);
    const originalIcons = await nodeIcons();
    assert.equal(originalIcons.normal, 1, 'ordinary quality needs no corner badge');
    await graph.getByLabel('网络显示大小', {exact: true}).selectOption('2');
    await waitFor(async () => (await nodeIcons()).width === originalIcons.width * 2);
    const largeIcons = await nodeIcons();
    assert.equal(largeIcons.fontSize, originalIcons.fontSize * 2);
    assert.equal(largeIcons.edgeFontSize, originalIcons.edgeFontSize * 2);
    assert.equal(largeIcons.zoom, originalIcons.zoom, 'icon size is independent of viewport zoom');
    assert.deepEqual(largeIcons.pan, originalIcons.pan);
    assert.deepEqual(largeIcons.positions, originalIcons.positions, 'changing icon size does not rearrange nodes');
    assert.equal(await page.locator('.network-legend').count(), 0, 'legend and attribution are collapsed by default');
    const canvasBeforeLegend = await graph.locator('.network-canvas').boundingBox();
    await graph.getByRole('button', {name: '图例与来源', exact: true}).click();
    const legend = page.getByRole('dialog', {name: '图例与来源', exact: true});
    await legend.waitFor();
    assert.equal(await legend.locator('.network-credit a').getAttribute('href'), 'https://github.com/YoisakiKanade222');
    assert.match(await legend.textContent(), /未显示求解器的降温与提热辅助变量/);
    const canvasWithLegend = await graph.locator('.network-canvas').boundingBox();
    assert.deepEqual([canvasWithLegend.width, canvasWithLegend.height], [canvasBeforeLegend.width, canvasBeforeLegend.height], 'opening help does not squeeze the canvas');
    await legend.getByRole('button', {name: '关闭', exact: true}).click();
    assert.equal(await graph.locator(':scope > .network-legend, :scope > .network-credit').count(), 0, 'there is no footer below the canvas');
    const stageBox = await graph.locator('.network-stage').boundingBox(), graphBox = await graph.boundingBox();
    assert.ok(Math.abs(graphBox.y + graphBox.height - (stageBox.y + stageBox.height)) < 3, 'canvas fills the bottom of the network workspace');
    assert.equal(await graph.getByRole('link', {name: '来源与许可', exact: true}).count(), 0);
    assert.equal(await graph.getByRole('button', {name: '聚类分析', exact: true}).count(), 0, 'clustering no longer crowds the network toolbar');
    // 网络视图中联动右侧功能分区高亮，不挤压画布尺寸。
    await clusters.getByRole('button', {name: '聚焦', exact: true}).click();
    const clusterHud = graph.getByRole('status', {name: '当前高亮功能区'});
    await clusterHud.waitFor();
    await waitFor(async () => await graph.locator('.network-canvas').evaluate(node => node._cyreg.cy.elements('.cluster-highlight').length > 0));
    assert.deepEqual(await graph.locator('.network-canvas').boundingBox(), canvasBeforeLegend, 'cluster highlight HUD does not resize the canvas');
    await clusterHud.getByRole('button', {name: '清除分区高亮', exact: true}).click();
    await clusterHud.waitFor({state: 'detached'});
    await waitFor(async () => await graph.locator('.network-canvas').evaluate(node => node._cyreg.cy.elements('.cluster-highlight').length === 0));
    await page.getByRole('button', {name: '生成蓝图…', exact: true}).click();
    await verifyBlueprintEditor(page);
    assert.equal(await graph.locator('.node-directory').count(), 0, 'search results do not take a separate row');
    const search = graph.getByRole('combobox', {name: '搜索网络节点'});
    const canvasBounds = await graph.locator('.network-canvas').boundingBox();
    await search.fill('找不到的节点');
    await graph.getByText('没有匹配的节点', {exact: true}).waitFor();
    assert.deepEqual(await graph.locator('.network-canvas').boundingBox(), canvasBounds, 'search dropdown does not resize or move the canvas');
    await search.press('Escape');
    assert.equal(await search.getAttribute('aria-expanded'), 'false');
    await search.fill('Electricity');
    // Utilities are hidden at this point, so this is also an empty search.
    await search.press('Escape');
    await search.fill('');
    await search.press('Escape');
    // Inspect the real renderer behind the canvas, rather than only CSS or
    // requested options. _cyreg is test-only access to the pinned Cytoscape API.
    const renderer = async () => graph.locator('.network-canvas').evaluate(node => {
      const cy = node._cyreg.cy;
      const canvas = [...node.querySelectorAll('canvas')].find(canvas => canvas.clientWidth > 0);
      return {zoom: cy.zoom(), ratio: canvas.width / canvas.clientWidth,
        nodeFont: cy.nodes().first().style('font-family'),
        rateFont: cy.edges('[kind="flow"]').first().style('font-family')};
    });
    assert.ok((await renderer()).ratio >= 1.9, 'canvas backing pixels follow the high-DPI screen');
    assert.ok((await renderer()).nodeFont.includes('Courier New'), 'labels use the saved global UI font');
    assert.ok((await renderer()).rateFont.includes('Consolas'), 'quantities use the saved global code font');
    // Focusing a small cluster may leave Cytoscape at its maximum zoom.
    await graph.getByTitle('点击复位为 100%', {exact: true}).click();
    await waitFor(async () => (await renderer()).zoom === 1);
    await graph.locator('.network-canvas').hover({position: {x: 150, y: 150}});
    const zoomBefore = (await renderer()).zoom;
    for (let i = 0; i < 12; i++) {
      await page.mouse.wheel(0, -100);
      await page.waitForTimeout(20);
    }
    await waitFor(async () => (await renderer()).zoom > zoomBefore * 1.25);
    const viewportNodeScans = await graph.locator('.network-canvas').evaluate(node => {
      const cy = node._cyreg.cy, original = cy.nodes;
      let scans = 0;
      cy.nodes = function (...args) { scans++; return original.apply(this, args); };
      try { cy.panBy({x: 3, y: 0}); } finally { cy.nodes = original; }
      return scans;
    });
    assert.equal(viewportNodeScans, 0, 'panning must not scan or copy every node position');
    await page.getByRole('button', {name: '应用菜单', exact: true}).click();
    await page.getByRole('button', {name: '字体设置…', exact: true}).click();
    const fontSettings = page.getByRole('dialog', {name: '字体设置', exact: true});
    await fontSettings.getByLabel('界面字体', {exact: true}).fill('Arial');
    await fontSettings.getByLabel('代码字体', {exact: true}).fill('Courier New');
    await page.keyboard.press('Escape');
    await waitFor(async () => (await renderer()).nodeFont.includes('Arial') && (await renderer()).rateFont.includes('Courier New'));
    assert.equal(await page.evaluate(() => new Set(window.__layoutCalls.filter(c => c.command === 'fixture:expand').map(c => c.args.mechanic)).size), 96);
    await graph.getByRole('checkbox', {name: '能量与污染', exact: true}).check();
    await ready();
    await graph.getByRole('combobox', {name: '搜索网络节点'}).fill('Electricity');
    await graph.locator('.search-results [role=option]').filter({hasText: '电力'}).first().click();
    await graph.getByRole('dialog', {name: '网络对象详情'}).waitFor();
    assert.equal(await graph.getByRole('dialog', {name: '网络对象详情'}).locator('[data-flow-kind="Electricity"]').count(), 1);
    await graph.getByRole('combobox', {name: '搜索网络节点'}).fill('铁板');
    await graph.locator('.search-results [role=option]').filter({hasText: '个机制'}).first().click();
    const card = graph.locator('.network-details [data-mechanic-editor]');
    await card.waitFor();
    assert.equal(await graph.locator('.flow-lanes').count(), 0, 'network editor only renders the shared left half');
    assert.equal(await graph.locator('.network-details').evaluate(node => getComputedStyle(node).position), 'absolute');
    await page.waitForTimeout(200); // finish the selection's short centering animation
    const popupPosition = () => graph.locator('.network-details').evaluate(node => ({left: node.offsetLeft, top: node.offsetTop}));
    const popupBefore = await popupPosition();
    assert.ok(popupBefore.left > 0, 'inspector is docked on the right side of the network stage');
    // Chain highlight: selected node lights up chain-highlight while unrelated elements are dimmed.
    const chainCounts = () => graph.locator('.network-canvas').evaluate(node => {
      const cy = node._cyreg.cy;
      return {
        highlighted: cy.elements('.chain-highlight').length,
        dimmed: cy.elements('.dimmed').length,
      };
    });
    await waitFor(async () => (await chainCounts()).highlighted > 0 && (await chainCounts()).dimmed > 0);
    await graph.getByRole('button', { name: '直接相邻', exact: true }).click();
    await waitFor(async () => (await chainCounts()).highlighted > 0);
    await graph.getByRole('button', { name: '完整上下游', exact: true }).click();
    await graph.locator('.network-canvas').evaluate(node => node._cyreg.cy.panBy({x: 0, y: 15}));
    await page.waitForTimeout(80);
    assert.deepEqual(await popupPosition(), popupBefore, 'docked inspector remains stable when panning the canvas');
    assert.equal(await card.getAttribute('data-mechanic-editor'), '1');
    await card.locator('.config-preview').click();
    const moduleMenu = page.getByRole('dialog', {name: '插件与插件塔', exact: true});
    await moduleMenu.waitFor();
    await moduleMenu.locator('[aria-label^="插件槽 1"]').click();
    await page.locator('.backdrop [aria-modal="true"]').waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await moduleMenu.count(), 1, 'closing the selector keeps the parent configuration menu');
    assert.equal(await card.count(), 1, 'closing the selector keeps the node popup');
    await page.keyboard.press('Escape');
    await moduleMenu.waitFor({state: 'hidden'});
    assert.equal(await card.count(), 1, 'Escape in a child menu does not close the node popup');
    await card.getByRole('switch', {name: '停用机制', exact: true}).click();
    await card.getByRole('switch', {name: '启用机制', exact: true}).waitFor();
    await ready();
    assert.ok((await page.evaluate(() => window.__layoutCalls.filter(c => c.command === 'dispatch')))
      .some(call => call.args.message.scope === 'edit' && call.args.message.action.target.factory === 2 && call.args.message.action.action['mechanic-list']?.['set-enabled']?.mechanic === 1));
    await card.getByRole('switch', {name: '启用机制', exact: true}).click();
    await ready();
    // The second member must remain the editor target when an edit changes
    // its merged graph ID, and when it rejoins an existing group afterwards.
    const variantTwo = graph.locator('.variant-options [data-mechanic-id="2"]');
    assert.match(await variantTwo.textContent(), /稀有/);
    await variantTwo.click();
    const editor = await card.elementHandle();
    const editPrototype = async (button, name) => {
      await card.locator(button).click();
      const modal = page.locator('.backdrop [aria-modal="true"]');
      await modal.getByRole('textbox', {name: '搜索原型'}).fill(name);
      await modal.getByRole('button', {name, exact: true}).dblclick();
      await modal.waitFor({state: 'hidden'});
      await ready();
      assert.equal(await editor.evaluate(node => node.isConnected), true, 'editing does not remount the card');
      assert.equal(await card.getAttribute('data-mechanic-editor'), '2', 'keep the same mechanism, not the first group member');
      assert.equal(await graph.locator('.network-canvas').evaluate(node => {
        const cy = node._cyreg.cy;
        return cy.$(':selected').length === 1 && cy.$(':selected').first().isNode();
      }), true, 'selection follows the changed graph node');
    };
    await editPrototype('.primary', '钢材');
    await editPrototype('.machine-button', '锅炉');
    await editPrototype('.primary', '铁板');
    await editPrototype('.machine-button', '组装机 2 型');
    assert.equal(await graph.locator('.variant-options .active').getAttribute('data-mechanic-id'), '2');
    // Cross-view reveal: network -> list -> network preserves target focus without leaving stale highlight.
    await graph.getByRole('button', {name: '在列表中定位', exact: true}).click();
    await waitFor(async () => await page.locator('[data-mechanic-row="2"].highlighted').count() === 1);
    await page.locator('[data-mechanic-id="2"]').getByRole('button', {name: /^更多机制操作/}).click();
    await page.getByRole('menuitem', {name: '在网络定位'}).click();
    await ready();
    await waitFor(async () => await graph.locator('.network-details [data-mechanic-editor="2"]').count() === 1);
    await page.getByRole('button', {name: '列表', exact: true}).click();
    assert.equal(await graph.count(), 0);
    await page.locator('.center').evaluate(node => { node.scrollTop = 1200; });
    await page.waitForTimeout(100);
    await page.getByRole('button', {name: '网络', exact: true}).click();
    await ready();
    assert.equal(await graph.getByRole('combobox', {name: '搜索网络节点'}).inputValue(), '铁板');
    assert.ok(await graph.getByRole('checkbox', {name: '能量与污染', exact: true}).isChecked());
    assert.equal(await graph.getByLabel('网络显示大小', {exact: true}).inputValue(), '2');
    assert.equal(await graph.locator('.network-details [data-mechanic-editor]').count(), 1, 'selection survives switching views');
    assert.equal(await card.getAttribute('data-mechanic-editor'), '2', 'the edited group member survives switching views');
    await page.getByRole('button', {name: '列表', exact: true}).click();
    await waitFor(async () => Math.abs(await page.locator('.center').evaluate(node => node.scrollTop) - 1200) < 2);
    await page.getByRole('button', {name: '网络', exact: true}).click();
    await ready();
    await graph.getByRole('button', {name: '重排', exact: true}).click();
    await ready();
    if (await graph.getByRole('button', {name:'关闭网络详情', exact:true}).count()) await graph.getByRole('button', {name:'关闭网络详情', exact:true}).click();
    // Keep this repeated save/error test compact; large-size coverage lives in the universe regression.
    await graph.locator('.network-canvas').evaluate(el=>{el._cyreg.cy.nodes().forEach((n,i)=>n.position({x:(i%15)*240,y:Math.floor(i/15)*240}));});
    const exportPng = async (mode = 'success') => {
      if (process.env.NETWORK_TEST_TRACE) console.log(`export start: ${mode}`);
      await graph.getByRole('button', {name: '导出 PNG', exact: true}).click();
      await waitFor(async () => await page.evaluate(() => !!window.__finishPngSave));
      if (process.env.NETWORK_TEST_TRACE) console.log('save dialog pending');
      assert.ok(await graph.getByRole('button', {name: '导出中…', exact: true}).isDisabled());
      assert.match(await graph.locator('.export-status').textContent(), /请选择保存位置/);
      // Signature and dimensions are in the first 24 bytes; avoid serializing
      // the entire image through Playwright just to inspect its header.
      await page.evaluate(mode => window.__finishPngSave(mode), mode);
      await graph.getByRole('button', {name: '导出 PNG', exact: true}).waitFor();
      return Buffer.from(await page.evaluate(() => window.__pngExports.at(-1).bytes));
    };
    const bounds=await graph.locator('.network-canvas').evaluate(el=>{const b=el._cyreg.cy.elements().boundingBox();return {w:Math.ceil(b.w),h:Math.ceil(b.h),dpr:window.devicePixelRatio};});
    const png = await exportPng();
    assert.equal(bounds.dpr,2);
    assert.equal(png.readUInt32BE(16),bounds.w,'device pixel ratio must not double PNG width');
    assert.equal(png.readUInt32BE(20),bounds.h,'device pixel ratio must not double PNG height');
    assert.ok((await graph.locator('.export-status').textContent()).startsWith('PNG 已保存到：C:\\Exports\\metatorio-network-1-2.png'));
    assert.equal(png.subarray(1, 4).toString(), 'PNG');
    assert.ok(png.readUInt32BE(16) > 100 && png.readUInt32BE(20) > 100);
    await graph.locator('.network-canvas').hover({position: {x: 150, y: 150}});
    await page.mouse.wheel(0, -500);
    await page.waitForTimeout(200);
    const secondPng = await exportPng();
    assert.deepEqual([secondPng.readUInt32BE(16), secondPng.readUInt32BE(20)], [png.readUInt32BE(16), png.readUInt32BE(20)], 'whole-network export ignores viewport zoom');
    await exportPng('cancel');
    assert.equal(await graph.locator('.export-status').textContent(), '已取消导出');
    await exportPng('error');
    assert.match(await graph.getByRole('alert').textContent(), /PNG 导出失败.*模拟磁盘写入失败/);
    assert.equal(await graph.getByRole('button', {name: '重试布局', exact: true}).count(), 0, 'export errors do not claim the graph layout failed');
    await exportPng();
    assert.equal(await graph.getByRole('alert').count(), 0, 'export can be retried after a write failure');
    const aborts=await page.evaluate(()=>window.__pngAborts);
    await page.evaluate(()=>window.__holdPngTile=true);
    await graph.getByRole('button',{name:'导出 PNG',exact:true}).click();
    await waitFor(async()=>await page.evaluate(()=>!!window.__finishPngSave));
    await page.evaluate(()=>window.__finishPngSave('success'));
    await waitFor(async()=>await page.evaluate(()=>!!window.__releasePngTile));
    await graph.getByRole('button',{name:'取消导出',exact:true}).click();
    await page.evaluate(()=>{window.__holdPngTile=false;window.__releasePngTile();window.__releasePngTile=null;});
    await graph.getByRole('button',{name:'导出 PNG',exact:true}).waitFor();
    assert.equal(await graph.locator('.export-status').textContent(),'已取消导出');
    assert.equal(await page.evaluate(()=>window.__pngAborts),aborts+1);
    assert.equal(await page.evaluate(()=>window.__pngExports.at(-1).bytes.length),0);
    if (process.env.NETWORK_SCREENSHOT) {
      await graph.getByRole('button', {name: '定位匹配', exact: true}).click();
      await page.waitForTimeout(200);
      await page.screenshot({path: process.env.NETWORK_SCREENSHOT});
    }
    const canvasBeforeFilter = await graph.locator('.network-canvas').boundingBox();
    await page.getByRole('button', {name: '筛选', exact: true}).click();
    const filter = page.getByRole('region', {name: '机制流筛选'});
    await filter.waitFor();
    assert.deepEqual(await graph.locator('.network-canvas').boundingBox(), canvasBeforeFilter, 'floating filters do not squeeze or move the canvas');
    assert.equal(await graph.locator('.network-filter').evaluate(node => getComputedStyle(node).position), 'absolute');
    await filter.getByRole('button', {name: '选择产出对象', exact: true}).click();
    await filter.getByRole('textbox', {name: '搜索筛选对象'}).fill('铁板');
    await filter.locator('.flow-option').filter({has: page.locator('[data-flow-kind="Item"]')}).first().click();
    await filter.getByLabel('产出品质').selectOption('rare');
    await ready();
    await filter.getByLabel('产出品质').selectOption('legendary');
    await ready();
    assert.equal(await graph.locator('.network-canvas').count(), 1, 'zero matches retain the workspace and floating filter');
    await graph.getByText('没有匹配的机制，可更换条件或清除筛选。', {exact: true}).waitFor();
    await filter.getByLabel('产出品质').selectOption('rare');
    await page.getByRole('button', {name: '列表', exact: true}).click();
    await waitFor(async () => await page.locator('[data-mechanic-row]').count() === 1);
    assert.equal(await page.locator('[data-mechanic-row]').getAttribute('data-mechanic-row'), '2');
    await page.getByRole('button', {name: '网络', exact: true}).click();
    await ready();
    assert.equal(await filter.getByLabel('产出品质').inputValue(), 'rare');
    assert.ok((await graph.textContent()).includes('1 个机制节点'));
    await page.setViewportSize({width: 800, height: 700});
    await graph.getByRole('button', {name: '收起机制筛选', exact: true}).click();
    await search.fill('铁板');
    await search.press('Enter');
    const panel = graph.getByRole('dialog', {name: '网络对象详情'});
    await panel.waitFor();
    await waitFor(async () => {
      const stage = await graph.locator('.network-stage').boundingBox(), popup = await panel.boundingBox();
      return popup && popup.x >= stage.x && popup.y >= stage.y && popup.x + popup.width <= stage.x + stage.width + 1 && popup.y + popup.height <= stage.y + stage.height + 1;
    });
    await panel.getByRole('button', {name: '关闭网络详情', exact: true}).click();
    assert.equal(await panel.count(), 0);
    assert.equal(await graph.locator('.network-canvas').evaluate(node => node._cyreg.cy.$(':selected').length), 0, 'closing the editor clears graph selection');
    assert.equal(await graph.locator('.network-canvas').evaluate(node => node._cyreg.cy.elements('.dimmed, .chain-highlight').length), 0, 'closing the editor clears chain highlighting');
    await page.waitForTimeout(200);
    await graph.locator('.network-canvas').evaluate(node => {node.scrollIntoView({block:'center'});const cy=node._cyreg.cy;cy.zoom(Math.max(.65,cy.zoom()));cy.center(cy.nodes('[kind="mechanic"]').first());});
    await page.waitForTimeout(100);
    const nodePoint=await graph.locator('.network-canvas').evaluate(node=>node._cyreg.cy.nodes('[kind="mechanic"]').first().renderedPosition());
    const visibleCanvas=await graph.locator('.network-canvas').boundingBox();
    await page.mouse.click(visibleCanvas.x+nodePoint.x,visibleCanvas.y+nodePoint.y);
    await panel.waitFor();
    assert.equal(await card.getAttribute('data-mechanic-editor'), '2', 'a real canvas node click opens the shared editor');
    await page.keyboard.press('Escape');
    await panel.waitFor({state: 'hidden'});
    assert.equal(await page.evaluate(() => document.body.scrollWidth > innerWidth), false);
    assert.ok(requests.every(request => request.startsWith(url) || request.startsWith('blob:') || request.startsWith('data:')), 'offline dependencies: no CDN requests');
    assert.deepEqual(errors, []);
    await page.close();
    await verifyNetworkProviders(browser, url);
    console.log('Network browser passed: lazy engines, full cached expansion/retry, canvas, shared editing/filter, state restoration, PNG, narrow viewport and offline assets.');
}).catch(error => { console.error(error); process.exitCode = 1; });
