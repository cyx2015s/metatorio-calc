import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { IconCache } from "../src/lib/runtime/icon-cache.ts";
import { iconTypeForKind, syntheticIconUrls } from "../src/lib/ui/icon-types.ts";

test("rejected and empty icon requests can recover", async () => {
  let calls = 0;
  const cache = new IconCache("factorio", async (game, scope, asset) => {
    assert.equal(game, "factorio");
    assert.equal(scope, "ctx");
    assert.deepEqual(asset, { kind: "item", id: "iron" });
    calls++;
    if (calls === 1) throw new Error("IPC unavailable");
    return calls === 2 ? null : "AQID";
  });
  assert.equal(await cache.get("ctx", { kind: "item", id: "iron" }), null);
  assert.equal(await cache.get("ctx", { kind: "item", id: "iron" }), null);
  assert.equal(await cache.get("ctx", { kind: "item", id: "iron" }), "data:image/png;base64,AQID");
  assert.equal(calls, 3);
  cache.clear();
});

test("synchronous loader throws are isolated and retriable", async () => {
  let calls = 0;
  const cache = new IconCache("factorio", () => {
    calls++;
    if (calls === 1) throw new Error("sync boom");
    return Promise.resolve("AAAA");
  });
  assert.equal(await cache.get("ctx", { kind: "item", id: "iron" }), null);
  assert.equal(await cache.get("ctx", { kind: "item", id: "iron" }), "data:image/png;base64,AAAA");
  assert.equal(calls, 2);
});

test("requests are deduplicated and isolated by game, scope and asset kind", async () => {
  const seen = [];
  const cache = new IconCache("dsp", async (game, scope, asset) => {
    seen.push(`${game}:${scope}:${asset.kind}:${asset.id}`);
    return "AA==";
  });
  const a = cache.get("ctx", { kind: "item", id: "same" });
  assert.equal(cache.get("ctx", { kind: "item", id: "same" }), a);
  await a;
  await cache.get("other", { kind: "item", id: "same" });
  await cache.get("ctx", { kind: "entity", id: "same" });
  assert.equal(await cache.get("", { kind: "item", id: "same" }), null);
  assert.equal(await cache.get("ctx", { kind: "", id: "same" }), null);
  assert.equal(await cache.get("ctx", { kind: "item", id: "" }), null);
  assert.deepEqual(seen, [
    "dsp:ctx:item:same",
    "dsp:other:item:same",
    "dsp:ctx:entity:same",
  ]);
  cache.clear();
});

test("an old request cannot delete or populate a newer cache generation", async () => {
  const pending = [];
  const cache = new IconCache("factorio", () => new Promise((resolve) => pending.push(resolve)));
  const old = cache.get("ctx", { kind: "tile", id: "water" });
  await Promise.resolve();
  cache.clear();
  const fresh = cache.get("ctx", { kind: "tile", id: "water" });
  await Promise.resolve();
  pending[0]("OLD=");
  assert.equal(await old, null);
  assert.equal(cache.get("ctx", { kind: "tile", id: "water" }), fresh);
  assert.equal(cache.peek("ctx", { kind: "tile", id: "water" }), null);
  pending[1]("NEW=");
  const url = await fresh;
  assert.equal(url, "data:image/png;base64,NEW=");
  assert.equal(cache.peek("ctx", { kind: "tile", id: "water" }), url);
  cache.clear();
  assert.equal(cache.peek("ctx", { kind: "tile", id: "water" }), null);
});

test("prototype kinds map to their generated folders", () => {
  for (const kind of ["tile", "technology", "planet", "surface", "quality", "recipe", "fluid", "asteroid-chunk", "space-location"]) {
    assert.equal(iconTypeForKind(kind), kind);
  }
  assert.equal(iconTypeForKind("module"), "item");
  for (const kind of ["machine", "resource", "offshore-pump"]) assert.equal(iconTypeForKind(kind), "entity");
});

test("all synthetic icons have an existing static asset, including fluid fuel", () => {
  assert.equal(syntheticIconUrls.FluidFuel, "/icons/fluid-fuel.png");
  for (const path of Object.values(syntheticIconUrls)) {
    assert.ok(existsSync(new URL(`../static${path}`, import.meta.url)), path);
  }
});

test("peek returns null before resolution, data URL synchronously after resolution, and null after clear", async () => {
  let resolveLoad;
  const cache = new IconCache("factorio", () => new Promise((resolve) => { resolveLoad = resolve; }));
  assert.equal(cache.peek("", { kind: "item", id: "iron-plate" }), null);
  assert.equal(cache.peek("ctx", { kind: "", id: "iron-plate" }), null);
  assert.equal(cache.peek("ctx", { kind: "item", id: "" }), null);
  assert.equal(cache.peek("ctx", { kind: "item", id: "iron-plate" }), null);

  const pending = cache.get("ctx", { kind: "item", id: "iron-plate" });
  assert.equal(cache.peek("ctx", { kind: "item", id: "iron-plate" }), null);
  await Promise.resolve();

  resolveLoad("AQID");
  const url = await pending;
  assert.equal(url, "data:image/png;base64,AQID");
  assert.equal(cache.peek("ctx", { kind: "item", id: "iron-plate" }), url);

  cache.clear();
  assert.equal(cache.peek("ctx", { kind: "item", id: "iron-plate" }), null);
});

