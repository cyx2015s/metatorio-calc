import type { AssetKey } from "./game-bindings";

type AssetLoader = (game: string, scope: string, asset: AssetKey) => Promise<string | null>;

/** One cache per view. Never reuse a same-named key in another game's catalog. */
export class IconCache {
  readonly game: string;
  private load: AssetLoader;
  private entries = new Map<string, Promise<string | null>>();
  private resolved = new Map<string, string>();

  constructor(game: string, load: AssetLoader) {
    this.game = game;
    this.load = load;
  }

  peek(scope: string, { kind, id }: AssetKey): string | null {
    if (!scope || !kind || !id) return null;
    return this.resolved.get(JSON.stringify([scope, kind, id])) ?? null;
  }

  get(scope: string, asset: AssetKey): Promise<string | null> {
    if (!scope || !asset.kind || !asset.id) return Promise.resolve(null);
    const key = JSON.stringify([scope, asset.kind, asset.id]);
    const cached = this.entries.get(key);
    if (cached) return cached;
    const pending = Promise.resolve()
      .then(() => this.load(this.game, scope, asset))
      .then(bytes => {
        if (this.entries.get(key) !== pending) return null;
        if (!bytes) {
          this.entries.delete(key);
          return null;
        }
        const url = "data:image/png;base64," + bytes;
        this.resolved.set(key, url);
        return url;
      })
      .catch(() => {
        if (this.entries.get(key) === pending) this.entries.delete(key);
        return null;
      });
    this.entries.set(key, pending);
    return pending;
  }

  clear(): void {
    this.entries.clear();
    this.resolved.clear();
  }
}
