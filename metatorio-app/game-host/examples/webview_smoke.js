// Only the example window installs this script. Drive the shipped UI through
// ordinary controls. The title lets the native harness request a real close.
window.addEventListener("load", async () => {
  const find = selector => document.querySelector(selector);
  const button = name => [...document.querySelectorAll("button:enabled")]
    .find(node => (node.getAttribute("aria-label") || node.textContent.trim()) === name);
  const fail = message => { throw new Error(message); };
  const phase = message => { document.title = "smoke:" + message; };
  const wait = (label, test) => new Promise((resolve, reject) => {
    const observer = new MutationObserver(check);
    const timer = setTimeout(() => done(null, "timeout: " + label), 20000);
    function done(value, error) {
      observer.disconnect();
      clearTimeout(timer);
      if (error) reject(new Error(error));
      else resolve(value);
    }
    function check() {
      const value = test();
      if (value) return done(value);
      const error = find('[role="alert"]:not(.notice)');
      if (error) done(null, label + ": " + error.textContent.slice(0, 180));
    }
    observer.observe(document.body, {subtree:true, attributes:true, childList:true, characterData:true});
    check();
  });
  const click = async name => (await wait(name, () => button(name))).click();
  const status = text => wait(text, () => [...document.querySelectorAll('[role="status"]')]
    .some(node => node.textContent === text));
  const field = key => find('[data-field="' + key + '"] :is(input,select):enabled');
  function change(element, value) {
    element.value = value;
    if (element.value !== value) fail("no such choice: " + value);
    element.dispatchEvent(new Event(element.tagName === "SELECT" ? "change" : "input", {bubbles:true}));
  }
  async function operation(id) {
    const menu = await wait("operation menu", () => [...document.querySelectorAll(".setup > label")]
      .find(label => label.textContent.trim().startsWith("运行功能"))?.querySelector("select:enabled"));
    change(menu, id);
  }
  async function solve(target, machines, automatic = false) {
    await click("运行基础求解");
    await checkResult(target, machines, automatic);
  }
  async function checkResult(target, machines, automatic) {
    await click("原始 JSON");
    const area = await wait("solve result", () => find('textarea[aria-label="原始运行结果"]'));
    const {result} = JSON.parse(area.value);
    const iron = result.balances.find(line => line.item === 1101);
    if (iron.target !== target || Math.abs(iron.product - target) > 1e-8 ||
        Math.abs(result.active_machines - machines) > 1e-8 || result.automatic !== automatic ||
        (automatic && !result.column_generation)) fail("unexpected balance, deployment or solve mode");
  }
  async function editTarget() {
    await operation("trade");
    change(await wait("trade form", () => field("item")), "1101");
    change(field("per_second"), "2");
  }
  try {
    phase("open launch document");
    await wait("launch file", () => find(".setup strong")?.textContent === "iron.json");
    const fileData = [...document.querySelectorAll("fieldset label")]
      .find(label => label.textContent.trim().startsWith("文件 ·"))?.querySelector("input");
    if (!fileData) fail("missing local catalog option");
    fileData.click();
    // A host selection failure and a user cancellation must both leave the
    // example available, without installing a partial session.
    await click("新建规划");
    await wait("picker error", () => find('[role="alert"]')?.textContent.includes("Test catalog unavailable"));
    await click("新建规划");
    await wait("picker pending", () => button("取消任务"));
    await click("选择配套数据并打开…");
    await checkResult(3, 1.5, true);
    await operation("");
    await wait("opened", () => button("运行基础求解"));

    phase("cancel and solve");
    await click("运行基础求解");
    await click("取消任务");
    await solve(3, 4);
    phase("plan and adopt");
    change(field("method"), "columns");
    field("automatic").click();
    await solve(3, 1.5, true);
    await click("采纳方案 · 追加 2 条产线");
    await status("已应用修改");
    (await wait("return to configured lines", () => field("automatic"))).click();
    await solve(3, 1.5);
    await click("撤销");
    await status("已撤销");
    await solve(3, 4);
    await click("重做");
    await status("已重做");
    await solve(3, 1.5);

    phase("edit and save");
    await editTarget();
    await click("应用修改");
    await status("已应用修改");
    await wait("editor ready", () => field("item"));
    await operation("");
    await solve(2, 1);
    await click("另存为…");
    await status("已保存 edited.json");
    phase("reopen saved order");
    await click("更换文档或范围");
    await click("选择文件…");
    await wait("saved file", () => find(".setup strong")?.textContent === "edited.json");
    await click("选择配套数据并打开…");
    await checkResult(2, 1, true);
    await operation("");
    await solve(2, 1);
    await click("更换文档或范围");
    await click("新建规划");
    await checkResult(3, 1.5, true);
    const rate = await wait("target rate", () => find('[data-group="targets"] [data-cell="rate"] input:enabled'));
    change(rate, "2");
    await status("已应用修改");
    await checkResult(2, 1, true);
    await click("撤销");
    await status("已撤销");
    await checkResult(3, 1.5, true);
    await editTarget();
    await wait("draft", () => button("应用修改") && !button("下载文档副本"));
    phase("close draft");
    await wait("exit confirmation", () => button("放弃并退出")
      && find("dialog.confirm")?.textContent.includes("未应用的草稿"));
    // Hand off to the native harness before closing the last window.
    phase("confirm exit");
    await wait("window close", () => false);
  } catch (error) {
    phase("failed " + error.message + " · " + document.body.innerText.slice(0, 360));
  }
}, {once:true});
