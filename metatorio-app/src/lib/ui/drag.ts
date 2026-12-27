import { onDestroy } from 'svelte';
import { SOURCES, TRIGGERS, type DndEventInfo } from 'svelte-dnd-action';

/** The pointer action freezes items *before* its drop animation. A newer
 * publication wins even if all IDs still match and no move would be sent.
 * Keep the immutable source table here, not the drag zone's working copy. */
export function dragOrigin<T>(capture: () => T, restore: () => void) {
  let start: { info: DndEventInfo; table: readonly unknown[]; value: T } | undefined;
  let turn = 0;
  onDestroy(() => { turn++; start = undefined; });
  function matches(info: DndEventInfo) {
    return !!start && start.info.id === info.id && start.info.source === info.source;
  }
  return {
    consider(info: DndEventInfo, table: readonly unknown[]) {
      if (info.trigger === TRIGGERS.DRAG_STARTED) {
        turn++;
        start = { info, table, value: capture() };
      }
      if (!matches(info)) return false;
      if (info.trigger === TRIGGERS.DRAG_STOPPED) {
        start = undefined;
        restore();
        return false;
      }
      return start?.table === table;
    },
    async finalize(info: DndEventInfo, table: readonly unknown[], apply: (value: T) => unknown) {
      // Each keyboard arrow finalizes separately. A pointer must have
      // started in this view, and an old drop cannot consume another drag.
      if (start ? !matches(info) : info.source !== SOURCES.KEYBOARD) return;
      const origin = start, ticket = ++turn;
      start = undefined;
      try {
        if (!origin || origin.table === table) await apply(origin ? origin.value : capture());
      } finally {
        // No-op, success and rejection all settle on the latest publication.
        // An older IPC receipt must not reset a subsequent gesture.
        if (ticket === turn) restore();
      }
    },
  };
}
