/** A drag is at most one edit. Prefer the small move message when possible.
 *  Legacy repeated IDs are addressed at their first occurrence only. */
export async function reorderIds(
  requested: readonly number[],
  read: () => readonly {id: number}[],
  move: (id: number, position: number) => Promise<unknown>,
  replace?: (ids: number[]) => Promise<unknown>,
): Promise<void> {
  const order = [...requested];
  const current = read().map(entry => entry.id);
  if (current.length === order.length) {
    const first = current.findIndex((id, index) => id !== order[index]);
    if (first < 0) return;
    let last = current.length - 1;
    while (current[last] === order[last]) last--;
    if (current[first] === order[last] && current.indexOf(current[first]) === first
      && current.slice(first + 1, last + 1).every((id, offset) => id === order[first + offset])) {
      await move(current[first], last);
      return;
    }
    if (current[last] === order[first] && current.indexOf(current[last]) === last
      && current.slice(first, last).every((id, offset) => id === order[first + offset + 1])) {
      await move(current[last], first);
      return;
    }
  }
  // A single-row-only table cannot safely replay a stale or multi-row gesture.
  if (!replace) throw new Error("列表已变化，请重新拖动");
  await replace(order);
}
