import { commands } from "./game-bindings.ts";

// Preserve Tauri Specta's inferred arguments and return types. Both desktop
// entries need the same error when opened outside a desktop webview.
export function desktopCommands<T extends object>(generated: T): T {
  return new Proxy(generated, {
    get(target, key, receiver) {
      const command = Reflect.get(target, key, receiver);
      if (typeof command !== "function") return command;
      return (...args: unknown[]) => {
        if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
          return Promise.reject(new Error("不在 Tauri 环境中，请通过桌面程序打开。"));
        }
        return Reflect.apply(command, undefined, args);
      };
    },
  });
}

export const documents = desktopCommands(commands);
