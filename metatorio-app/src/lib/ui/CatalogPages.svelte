<script module lang="ts">
  // Learn the stride from a full response. A short last page need not
  // include a copy of the server limit.
  export type Position = { offset: number; stride?: number };
</script>

<script lang="ts">
  let { position, count, matched, turn, label }: {
    position: Position;
    count: number;
    matched: number;
    turn: (next: Position) => void;
    label: string;
  } = $props();
  const offset = $derived(position.offset);
</script>

{#if offset || count < matched}
  <div class="pages" role="group" aria-label={label}>
    <button type="button" class="btn ghost" disabled={!offset}
      onclick={() => turn({ ...position, offset: Math.max(0, offset - (position.stride ?? offset)) })}>上一页</button>
    <span>{offset + 1}–{offset + count} / {matched}</span>
    <button type="button" class="btn ghost" disabled={!count || offset + count >= matched}
      onclick={() => turn({ stride: count, offset: offset + count })}>下一页</button>
  </div>
{/if}

<style>
  .pages { display: flex; gap: 5px; align-items: center; flex-wrap: wrap; font-size: 12px; color: var(--muted); }
  .pages button { padding: 2px 5px; font-size: inherit; }
</style>
