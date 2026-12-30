// Only the hidden Windows test window installs this script. No direct IPC,
// state mutation, network server, synthetic menu data or application hooks.
window.addEventListener("load", async () => {
  const report = s => { document.title = "workspace:" + s; };
  const find = selector => document.querySelector(selector);
  const all = selector => [...document.querySelectorAll(selector)];
  const wait = (description, test) => new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      const detail = all('[role="alert"],[role="dialog"],[role="status"],.notice').map(node => node.textContent).join(" ");
      observer.disconnect();
      reject(new Error("timeout " + description + " " + detail.slice(0, 200)));
    }, 18000);
    const observer = new MutationObserver(check);
    observer.observe(document.body, {childList:true, subtree:true, attributes:true, characterData:true});
    function check() {
      const result = test();
      if (result) {
        clearTimeout(timer);
        observer.disconnect();
        resolve(result);
      }
    }
    check();
  });
  const click = async selector => (await wait(selector, () => find(selector))).click();
  const choose = async (label, value) => {
    const selector = 'select[aria-label="' + label + '"]';
    const select = await wait(label, () => find(selector));
    select.value = value;
    if (select.value !== value) throw new Error("missing " + value + " for " + label);
    select.dispatchEvent(new Event("change", {bubbles:true}));
  };
  const card = mode => wait(mode, () => {
    const node = find(".mech-card");
    return node?.getAttribute("aria-label")?.includes(mode) &&
      node.querySelector(".flow-strip .flow-chip") && node;
  });
  async function add() {
    await click('[data-guide="manual"]:enabled');
    const option = await wait("3 working points", () => all(".mech-add-menu button")
      .find(b => /生产方式\s*·\s*3/.test(b.textContent)));
    option.click();
    await wait("complete catalog", () => all(".picker .choice").length === 3);
  }
  const single = () => wait("single result", () =>
    all(".picker .choice").length === 1 && find(".picker .choice:enabled"));

  async function replace() {
    await click('.mech-card button[aria-label^="更多机制操作"]');
    (await wait("replace command", () => all(".quick-menu button")
      .find(b => b.textContent.includes("更换类型")))).click();
    return wait("template dialog", () => find('[aria-label="更换机制类型"] .mech-add-menu'));
  }
  async function selectTemplate(name) {
    const menu = await replace();
    const option = [...menu.querySelectorAll("button:enabled")].find(b => b.textContent.trim() === name);
    if (!option) throw new Error("missing template " + name);
    option.click();
    const input = await wait("prototype search", () => find('input[aria-label="搜索原型"]'));
    input.value = "gear";
    input.dispatchEvent(new Event("input", {bubbles:true}));
    const gear = await wait("gear", () => find('.search-list button[aria-label="gear"]'));
    gear.dispatchEvent(new MouseEvent("dblclick", {bubbles:true}));
    const confirm = await wait("confirmation", () => find('[aria-label="确认替换机制"]'));
    if (!confirm.textContent.includes("gear") || !confirm.textContent.includes(name))
      throw new Error("missing concrete selection");
    return confirm;
  }
  const changed = async (name, id) => {
    const row = await wait("replaced " + name, () =>
      find('.mech-card[aria-label^="' + name + '"]'));
    if (row.dataset.mechanicId !== id) throw new Error("row identity changed on replacement");
    return row;
  };
  try {
    report("factory");
    await add();
    await choose("驱动", "fast");
    await choose("筛网", "fine");
    const reset = await wait("known conflict", () => all(".picker button")
      .find(b => b.textContent.includes("保留筛网")));
    if (find(".picker .choice") || find(".mech-card")) throw new Error("partial selection was accepted");
    reset.click();
    const fine = await single();
    if (!fine.textContent.includes("静音") || !fine.textContent.includes("细筛"))
      throw new Error("missing author captions");
    await click(".picker .mode [aria-describedby]");
    await wait("gross returns and net rates", () => {
      const body = find('[aria-label="单台额定工作点"]')?.textContent;
      return body?.includes("-500000 W") && body.includes("+0.75/s") && body.includes("输入 1.5/s · 返还 1.5/s");
    });
    fine.click();
    const sorter = await card("细筛");
    const row = sorter.dataset.mechanicId;
    const ports = [...sorter.querySelectorAll(".flow-strip .flow-chip")].map(chip => chip.getAttribute("aria-label"));
    const has = (id, rate) => ports.some(port => port.includes(id) && port.endsWith(rate));
    // Two dies go out and come back per plate, even though net demand is zero.
    if (!has("ore", "-0.75/s") || !has("fine-plate", "+0.75/s") || !has("", "-500 kW") ||
        !has("die", "-1.5/s") || !has("die", "+1.5/s")) throw new Error("incomplete sorter ports " + ports);
    report("change and history");
    await click('button[aria-label="更换生产方式"]');
    await choose("筛网", "coarse");
    await choose("驱动", "fast");
    (await single()).click();
    await card("高速");
    await click('button[aria-label="撤销"]:enabled');
    await card("细筛");
    await click('button[aria-label="重做"]:enabled');
    if ((await card("高速")).dataset.mechanicId !== row) throw new Error("row identity changed");

    report("replace scripted equipment with a recipe");
    const cancel = await selectTemplate("配方");
    cancel.querySelector(".mini-actions .ghost").click();
    await card("高速");
    const yes = await selectTemplate("配方");
    await wait("trial of inferred device", () => yes.querySelector('[aria-label="试配结果"]')?.textContent.includes("press"));
    yes.querySelector(".mini-actions .primary").click();
    await changed("配方", row);
    await wait("inferred press and modules", () => find('.mech-card .machine-button[aria-label*="press"]') &&
      find(".mech-card .config-preview") && !find('[aria-label="更换生产方式"]'));
    await click(".mech-card .machine-button");
    const press = await wait("qualified machine", () => find('[role="dialog"] button[aria-label="press"]'));
    press.dispatchEvent(new KeyboardEvent("keydown", {key:"Escape",bubbles:true}));
    await wait("machine picker closed", () => !find('input[aria-label="搜索原型"]'));
    await click('button[aria-label="撤销"]:enabled');
    await card("高速");

    report("universe");
    if (find(".factory-picker")) await choose("切换工厂", "universe:3");
    else await click(".ftab.universe");
    await wait("located workspace", () => find(".ftab.universe.active") && !find(".mech-card"));
    await add();
    await choose("驱动", "quiet");
    await choose("筛网", "coarse");
    (await single()).click();
    const other = (await card("静音")).dataset.mechanicId;
    report("replace located equipment with cargo");
    const shipment = await selectTemplate("轨道投送");
    await wait("cargo with two ends", () => shipment.querySelectorAll('[aria-label="试配结果"] .flow-ref').length >= 2);
    shipment.querySelector(".mini-actions .primary").click();
    await changed("轨道投送", other);
    await wait("located payload", () => find('button[aria-label^="更换轨道投送"]') &&
      !find('[aria-label="更换生产方式"]'));
    report("replace cargo with a script");
    const menu = await replace();
    [...menu.querySelectorAll("button")].find(b => b.textContent.includes("生产方式")).click();
    await choose("驱动", "quiet");
    await choose("筛网", "coarse");
    (await single()).click();
    const process = await wait("operating point confirmation", () => find('[aria-label="确认替换机制"]'));
    if (!process.textContent.includes("静音") || !process.textContent.includes("粗筛"))
      throw new Error("lost process facets in confirmation");
    await wait("located script", () => process.querySelector('[aria-label="试配结果"]')?.textContent.includes("输入 2/s · 返还 2/s"));
    process.querySelector(".mini-actions .primary").click();
    if ((await card("静音")).dataset.mechanicId !== other) throw new Error("lost location identity");
    await wait("ready for exit", () => find('button[aria-label="撤销"]:enabled'));
    const question = () => find('dialog[aria-label="确认退出"][open]');
    const confirmExit = async (step, label) => {
      report(step);
      const dialog = await wait("unsaved workspace", question);
      if (!dialog.querySelector("li")?.textContent.includes("矿料分拣"))
        throw new Error("lost unsaved workspace on close");
      const button = [...dialog.querySelectorAll("button")].find(b => b.textContent === label);
      if (!button) throw new Error("no close choice " + label);
      if (step === "confirm close") report("done");
      button.click();
    };
    await confirmExit("cancel close", "继续编辑");
    await wait("still editing", () => !question());
    if ((await card("静音")).dataset.mechanicId !== other) throw new Error("close cancellation lost edit");
    await confirmExit("confirm close", "放弃并退出");
  } catch (error) {
    report("failed " + String(error).slice(0, 380));
  }
}, {once:true});
