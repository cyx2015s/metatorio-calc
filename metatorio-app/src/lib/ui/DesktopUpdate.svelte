<script lang="ts">
  import { check as available } from "@tauri-apps/plugin-updater";
  import { relaunch } from "@tauri-apps/plugin-process";
  import { windowExit } from "$lib/documents/exit.svelte";

  const exit = windowExit();
  let busy = $state(false);
  let notice = $state("");
  let version = $state("");
  let prompt: HTMLDialogElement;

  export function checking() { return busy; }
  export async function check() {
    if (busy) return;
    busy = true;
    notice = "";
    try {
      const update = await available();
      if (!update) {
        notice = "当前已是最新版本";
        return;
      }
      try {
        version = update.version;
        prompt.returnValue = "";
        const answer = new Promise<boolean>(resolve => {
          prompt.addEventListener("close", () => resolve(prompt.returnValue === "download"), { once: true });
        });
        prompt.showModal();
        if (!await answer) return;
        notice = "正在下载更新…";
        await update.download();
        notice = "";
        await exit.request(async () => {
          await update.install();
          await relaunch();
        });
      } finally {
        await update.close().catch(() => {});
      }
    } catch (error) {
      notice = "更新失败，" + String(error);
    } finally {
      busy = false;
    }
  }
</script>

{#if notice}
  <div role="status">{notice} <button class="btn" onclick={() => (notice = "")}>知道了</button></div>
{/if}

<dialog bind:this={prompt} aria-label="发现新版本">
  <form method="dialog">
    <p>发现新版本 {version}。下载完成后会检查未保存的修改，再安装并重启。</p>
    <footer>
      <button class="btn" value="cancel">取消</button>
      <button class="btn primary" value="download">下载并更新</button>
    </footer>
  </form>
</dialog>

<style>
  [role="status"] { padding: 6px 12px; }
  dialog { width: min(410px, 84vw); padding: 20px; color: var(--text); background: var(--panel);
    border: 1px solid var(--line-strong); border-radius: 12px; }
  dialog::backdrop { background: var(--backdrop); }
  p { margin: 0 0 1em; }
  footer { display: flex; gap: 8px; justify-content: end; }
</style>
