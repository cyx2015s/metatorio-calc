"""Run with python -m unittest scripts.test_blueprint_patterns."""

import base64
import json
from pathlib import Path
import tempfile
import unittest
import zlib

if __package__:
    from . import blueprint_patterns as patterns
else:
    import blueprint_patterns as patterns


def entity(name, x, y, direction=0, **fields):
    return dict(name=name, position=dict(x=x, y=y), direction=direction, **fields)


class BookPatterns(unittest.TestCase):
    def test_two_sided_loading_requires_two_real_approaches(self):
        # A northbound belt between two inward feeds. The right approach
        # ends in an underground belt. Do not infer the tunnel's contents.
        belts = {(0, 0): ("line", 0), (-1, 0): ("line", 1), (-2, 0): ("line", 1)}
        hoods = {((1, 0), 3, "output"): "under"}
        owner = {(-2, 2): 1, (1, 2): 2}
        arms = [((-2, 2), (-2, 0)), ((1, 2), (1, 0))]
        recipes = {1: "sheet", 2: "sheet"}

        def measure():
            return patterns.belt_confluences(arms, owner, recipes, belts, hoods)

        self.assertEqual(measure(), dict(opposed_joins=1, fed_joins=1, like_recipe_joins=1))
        recipes[2] = "powder"
        self.assertEqual(measure(), dict(opposed_joins=1, fed_joins=1))
        recipes[2] = "sheet"
        owner[1, 2] = 1
        self.assertNotIn("like_recipe_joins", measure())
        belts[-2, 0] = "line", 2
        self.assertEqual(measure(), dict(opposed_joins=1))
        belts[0, 1] = "line", 0
        self.assertFalse(measure())
        del belts[0, 1]
        hoods.clear()
        hoods[((1, 0), 3, "input")] = "under"
        self.assertFalse(measure())

    def setUp(self):
        self.proto = patterns.prototypes({
            "assembling-machine": {"press": dict(tile_width=3, tile_height=2)},
            "transport-belt": {"line": dict(tile_width=1, tile_height=1)},
            "inserter": {"reach": dict(collision_box=[[-.48, -.48], [.48, .48]],
                                       pickup_position=dict(x=0, y=-2), insert_position=[0, 1.235])},
        })
        # Turn the 3x2 presses sideways. Both rows draw from opposite ends
        # of one eastbound belt. Four other arms transfer between presses.
        self.entities = [entity("line", x + .5, -1.5, 4) for x in range(-8, 0)]
        for y in (-5.5, 2.5):
            for x, recipe in [(-7, "a"), (-4, "b"), (-1, "a")]:
                self.entities.append(entity("press", x, y, 4, recipe=recipe))
            for x in (-5.5, -2.5):
                self.entities.append(entity("reach", x, y, 12))
        self.entities.extend([entity("reach", -7.5, -3.5, 8), entity("reach", -1.5, .5)])
        self.bp = {"entities": self.entities}

    def test_rotated_footprints_and_asymmetric_arms(self):
        row = patterns.measure(self.bp, self.proto)
        self.assertEqual(row["area"], 8 * 11)
        self.assertEqual(row["gaps"], {1: 4})
        self.assertEqual(row["counts"]["direct"], 4)
        self.assertEqual(row["counts"]["both_inputs"], 1)
        self.entities[-1]["drop_position"] = [0, 1]
        self.assertEqual(patterns.measure(self.bp, self.proto)["counts"]["both_inputs"], 0)

    def test_separate_runs_do_not_share_a_contact(self):
        arm = self.proto["reach"]
        self.proto["reach"] = arm._replace(pickup=arm.drop, drop=arm.pickup)
        self.assertEqual(patterns.measure(self.bp, self.proto)["counts"]["both_outputs"], 1)
        self.entities[3]["direction"] = 0
        counts = patterns.measure(self.bp, self.proto)["counts"]
        self.assertEqual(counts["outputs"], 2)
        self.assertEqual(counts["both_outputs"], 0)

    def test_handoffs_separate_sender_and_receiver_roles(self):
        # Three presses supply two receivers. One receiver then feeds
        # two other presses, with a further arm to a belt.
        a, b, c, d, e, f, g, belt = [(x, 0) for x in range(8)]
        owner = {tile: i for i, tile in enumerate([a, b, c, d, e, f, g])}
        arms = [(a, d), (a, d), (b, d), (b, e), (c, e),
                (e, f), (e, g), (e, belt), (e, belt), (belt, d)]
        self.assertEqual(patterns.handoffs(arms, owner, {belt}),
                         ({"3:2": 1, "1:2": 1}, 1))
        self.assertEqual(patterns.handoffs(arms + [(b, belt)], owner, {belt}),
                         ({"3:2": 1, "1:2": 1}, 2))

    def test_handoffs_ignore_self_and_unknown_endpoints(self):
        a, b, unknown, tile = [(x, 0) for x in range(4)]
        arms = [(a, b), (b, unknown), (unknown, a), (a, tile)]
        self.assertEqual(patterns.handoffs(arms, {a: 0, b: 0}, {tile}), ({}, 0))

    def test_relay_spacing_uses_machine_edges_across_the_transfer_axis(self):
        for transpose, gap in [(False, 1), (True, 0), (True, 2)]:
            rects = [(0, 0, 3, 4), (0, 4 + gap, 3, 2), (4, 3, 2, 4),
                     (7, 3, 2, 2), (7, 5, 2, 2)]
            arms = [((2, 3), (4, 3)), ((2, 4 + gap), (4, 4 + gap)),
                    ((5, 3), (7, 3)), ((5, 5), (7, 5))]
            if transpose:
                rects = [(y, x, h, w) for x, y, w, h in rects]
                arms = [(a[::-1], b[::-1]) for a, b in arms]
            owner = {(x + u, y + v): i for i, (x, y, w, h) in enumerate(rects)
                     for u in range(w) for v in range(h)}
            stats = patterns.contact_faces(arms * 2, owner, set(), rects)
            self.assertEqual(stats["paired_relays"], 1)
            self.assertFalse(stats["paired_relays_with_discharge"])
            belt = (20, 20)
            extra = [(arms[-1][0], belt)]
            self.assertEqual(patterns.contact_faces(arms + extra, owner, {belt}, rects)
                             ["paired_relays_with_discharge"], 1)
            self.assertEqual(stats["paired_forks_touching"], int(gap == 0))
            self.assertEqual(stats["paired_forks_one_gap"], int(gap == 1))
            landing = (8, 5) if transpose else (5, 8)
            owner[landing] = len(rects)
            turn = arms[:2] + [(arms[3][0], landing)]
            self.assertFalse(patterns.contact_faces(turn, owner, set(), rects)["paired_relays"])

    def test_facing_contacts_compose_without_counting_parallel_arms_twice(self):
        a, b, c, d, e, f, belt = [(0, 0), (0, 3), (0, 6), (3, 0), (3, 3), (6, 3), (0, 8)]
        owner = {p: i for i, p in enumerate([a, b, c, d, e, f])}
        owner[0, 2] = owner[0, 4] = owner[b]
        owner[3, 2] = owner[d]
        owner[3, 4] = owner[3, 6] = owner[e]
        shared = [((0, 2), (3, 2)), ((0, 4), (3, 4))]
        zigzag = [(a, d), *shared, (c, (3, 6))]
        stats = patterns.contact_faces(zigzag * 2 + [(c, belt), (e, f), (b, d)], owner, {belt})
        self.assertEqual(+stats, {"staggered_senders": 1, "direct_and_belt_senders": 1, "relays": 1})
        # Two senders feeding both receivers make a rectangle, without a third sender.
        owner[c] = owner[a]
        self.assertEqual(patterns.contact_faces(zigzag, owner, set())["staggered_senders"], 0)

    def test_four_senders_must_reach_two_opposite_faces(self):
        for dx, dy in [(0, 3), (3, 0)]:
            arms, owner = [], {}
            for side in (-1, 1):
                for n in range(2):
                    q = (n * int(dy != 0), n * int(dx != 0))
                    p = (q[0] + side * dx, q[1] + side * dy)
                    owner[q], owner[p] = 0, 1 + len(arms)
                    arms.append((p, q))
            counts = patterns.contact_faces(arms * 2, owner, set())
            self.assertEqual(counts["four_senders_opposite"], 1)
            feeds = [(q, p) for p, q in arms]
            pickups = [((x + (dx if x > 0 else -dx), y + (dy if y > 0 else -dy)), (x, y))
                       for (x, y), _ in arms]
            tiles = {p for p, _ in pickups}
            counts = patterns.contact_faces(feeds * 2 + pickups[:-1], owner, tiles)
            self.assertEqual(counts["four_receivers_opposite"], 1)
            self.assertFalse(counts["belt_fed_receivers_opposite"])
            counts = patterns.contact_faces(feeds + pickups, owner, tiles)
            self.assertEqual(counts["belt_fed_receivers_opposite"], 1)
            for i in (0, 2):
                other = dict(owner)
                other[arms[-1][0]] = owner[arms[i][0]]
                self.assertFalse(patterns.contact_faces(arms, other, set())["four_senders_opposite"])

    def test_more_than_two_receivers_per_face(self):
        arms = [((0, n), (x, n)) for x in (-2, 2) for n in range(3)]
        owner = {p: 0 for p, _ in arms}
        owner.update({q: i + 1 for i, (_, q) in enumerate(arms)})
        stats = patterns.contact_faces(arms * 2, owner, set())
        self.assertEqual(stats["more_receivers_opposite"], 1)
        self.assertFalse(stats["four_receivers_opposite"])
        owner[2, 1] = owner[-2, 1]
        self.assertFalse(patterns.contact_faces(arms, owner, set())["more_receivers_opposite"])

    def test_perpendicular_contacts_are_not_a_staggered_row(self):
        a, b, c, d = [(3, 0), (3, 3), (0, 3), (0, 0)]
        owner = {p: i for i, p in enumerate([a, b, c, d])}
        arms = [(a, b), (c, b), (c, d), (a, d)]
        self.assertEqual(+patterns.contact_faces(arms, owner, set()),
                         {"corner_senders": 2, "corner_receivers": 2})

    def test_large_pole_pockets_need_matched_mouths(self):
        poles = {5: (0, 0, 3, 2)}
        north = {((2, 2), 0, "input"): "a", ((2, -1), 0, "output"): "a"}
        east = {((-1, 0), 1, "input"): "b", ((3, 0), 1, "output"): "b"}
        arms = [((2, -1), (2, -3))]
        self.assertEqual(patterns.pole_pockets(arms, north | east, poles), (1, 1))
        self.assertEqual(patterns.pole_pockets(arms, east, poles), (1, 0))
        north[(2, -1), 0, "output"] = "b"
        self.assertEqual(patterns.pole_pockets(arms, north, poles), (0, 0))

    def test_uniform_rows_are_opt_in(self):
        for e in self.entities:
            e.pop("recipe", None)
        self.assertIsNone(patterns.measure(self.bp, self.proto))
        self.assertEqual(patterns.measure(self.bp, self.proto, True)["counts"]["machines"], 6)

    def test_tunnels_follow_direction_tier_and_reach(self):
        proto = patterns.prototypes({
            "transport-belt": {"line": dict(tile_width=1, tile_height=1, related_underground_belt="t")},
            "underground-belt": {n: dict(tile_width=1, tile_height=1, max_distance=5)
                                 for n in ("t", "u")},
        })
        owner = {(0, 2): 0, (0, 3): 1}
        for d, (dx, dy) in enumerate(patterns.DIRECTIONS):
            def p(i):
                return (10 + i * dx, 10 + i * dy)
            belts = {p(i): ("line", d) for i in [-1, 6]}
            pairs = {(p(0), d, "input"): "t", (p(5), d, "output"): "t",
                     (p(2), d, "input"): "u", (p(7), d, "output"): "u"}
            arms = [((0, 2), p(-1)), ((0, 3), p(0)), (p(5), (0, 2)), (p(6), (0, 3))]
            stats = patterns.through_tracks(arms, owner, belts, pairs, proto)
            self.assertEqual(stats["repeated_take_and_drop"], 1)
            self.assertEqual(stats["interleaved_tunnels"], 1)
            # A tunnel that is too long cannot bridge the two groups.
            pairs[p(8), d, "output"] = pairs.pop((p(5), d, "output"))
            self.assertEqual(patterns.through_tracks(arms, owner, belts, pairs, proto)["take_and_drop"], 0)
            pairs[p(5), d, "output"] = "u"
            self.assertEqual(patterns.through_tracks(arms, owner, belts, pairs, proto)["take_and_drop"], 0)

    def test_nested_book_keeps_indices_and_skips_unknown_footprints(self):
        other = {"entities": self.entities + [entity("missing", 1.5, 2.5)]}
        inner = [{"index": 0, "blueprint": other}, {"index": 7, "blueprint": self.bp}]
        outer = [{"index": 3, "blueprint_book": {"blueprints": inner}}]
        raw = json.dumps({"blueprint_book": {"blueprints": outer}}).encode()
        with tempfile.TemporaryDirectory() as temp:
            book = Path(temp) / "book.txt"
            book.write_bytes(b"0" + base64.b64encode(zlib.compress(raw)))
            result = patterns.sample([book], self.proto, details=True)
        self.assertEqual(result["pages"], 2)
        self.assertEqual(result["selected"]["pages"], 1)
        self.assertEqual(result["examples"][0]["index"], "3/7")


if __name__ == "__main__":
    unittest.main()
