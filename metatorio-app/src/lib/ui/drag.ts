import { SOURCES, TRIGGERS, type DndEventInfo } from 'svelte-dnd-action';

/** A pointer drop must have a start in this view. Keyboard arrows finalize
 *  individually, and stopping with Space/Escape only sends a consider event. */
export function dragOrigin<T>(capture: () => T) {
  let start: T | undefined;
  return {
    consider({trigger}: DndEventInfo) {
      if (trigger === TRIGGERS.DRAG_STARTED) start = capture();
      if (trigger === TRIGGERS.DRAG_STOPPED) start = undefined;
    },
    take({source}: DndEventInfo) {
      const origin = start;
      start = undefined;
      return origin ?? (source === SOURCES.KEYBOARD ? capture() : undefined);
    },
  };
}
