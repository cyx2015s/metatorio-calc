import test from "node:test";
import assert from "node:assert/strict";
import { assignedCapacity, beaconFocus, receiverCenter, receiverFocus } from "../src/lib/ui/blueprint-map.ts";

const machines = { kind: "machine", width: 3, height: 3, tiles: [[-5, 0], [5, 5], [6, -3]] };
const tower = { kind: "beacon", width: 3, height: 3, tiles: [[0, 0]], beacon_radius: 3 };
const wide = { kind: "beacon", width: 4, height: 2, tiles: [[10, 0]], beacon_radius: 4 };
const glyphs = [machines, tower, wide, {kind:"pole", width:1, height:1, tiles:[[4,0]]}];

test("a partial witness never appears as a zero load or a receiver at the origin", () => {
  const a = { center: [0, 1.5], relative_capacity: 0.5, utilization: 0.75 };
  assert.deepEqual(receiverCenter(a), [0, 1.5]);
  assert.equal(receiverCenter({center: [null, 1.5]}), null);
  assert.equal(receiverCenter(null), null);
  assert.equal(assignedCapacity([a, a]), 0.75);
  assert.equal(assignedCapacity([a, {...a, utilization: null}]), null);
});

test("coverage uses physical rectangles, including corners but excluding edge contact", () => {
  const hit = beaconFocus(glyphs, tower, tower.tiles[0]);
  assert.deepEqual(hit.footprint, {x:-3,y:-3,w:9,h:9});
  assert.deepEqual(hit.targets, [{x:-5,y:0,w:3,h:3},{x:5,y:5,w:3,h:3}]);
  assert.equal(beaconFocus(glyphs, glyphs[3], [4,0]), null);
});

test("hovering a machine finds the same links using each transmitter's own reach", () => {
  const counts = machines.tiles.map(tile => beaconFocus(glyphs, machines, tile).targets.length);
  assert.deepEqual(counts, [1,2,1]);
  assert.deepEqual(beaconFocus(glyphs, wide, wide.tiles[0]).footprint, {x:6,y:-4,w:12,h:10});
  assert.equal(beaconFocus([machines], machines, machines.tiles[0]).targets.length, 0);
});

test("a report row focuses its exact receiver, even among repeated glyphs", () => {
  const hit = receiverFocus(glyphs, [6.5, 6.5]);
  assert.deepEqual(hit, beaconFocus(glyphs, machines, machines.tiles[1]));
  assert.equal(receiverFocus(glyphs, [6, 6]), null);
  const even = {kind:"machine", width:4, height:2, tiles:[[-5, 0]]};
  assert.deepEqual(receiverFocus([even, tower], [-3,1]).targets, [{x:0,y:0,w:3,h:3}]);
  assert.equal(receiverFocus([even], [-3,1]).targets.length, 0);
});
