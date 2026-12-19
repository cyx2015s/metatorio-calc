// 宽屏与窄屏均由中栏滚动。按容器共享观察器，换栏或缩放时无需逐行重新绑定。
type RowCallback = (visible: boolean) => void;
type RowObserver = { observer: IntersectionObserver; rows: Map<Element, RowCallback> };
const roots = new Map<Element | null, RowObserver>();

export function observeRow(node: HTMLElement, callback: RowCallback) {
  if (typeof IntersectionObserver === "undefined") { callback(true); return () => {}; }
  const root = node.closest(".center");
  let shared = roots.get(root);
  if (!shared) {
    const rows = new Map<Element, RowCallback>();
    const observer = new IntersectionObserver((entries) => {
      for (const entry of entries) rows.get(entry.target)?.(entry.isIntersecting);
    }, { root, rootMargin: "288px 0px" });
    shared = { observer, rows };
    roots.set(root, shared);
  }
  const { observer, rows } = shared;
  rows.set(node, callback);
  observer.observe(node);
  return () => {
    observer.unobserve(node);
    rows.delete(node);
    if (!rows.size) {
      observer.disconnect();
      roots.delete(root);
    }
  };
}
