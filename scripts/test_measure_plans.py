"""Offline numerical counterexamples. No catalog, Cargo or solver required."""
import math
import runpy
import unittest
from pathlib import Path


audit = runpy.run_path(str(Path(__file__).with_name("measure-plans.py")))["audit"]


def point(*balances):
    return {"balances": balances, "objective": 0, "machines": [], "purchases": [],
            "disposals": [], "equations": [], "budgets": []}


class PlanChecks(unittest.TestCase):
    def test_only_evidenced_circulation_earns_roundoff(self):
        supply = 2.0**34
        draw = -math.nextafter(supply, math.inf)
        residue = supply + draw
        self.assertGreater(abs(residue), 1e-7)
        p = point(["power", "equal", residue, 0, 0, []])
        with self.assertRaisesRegex(ValueError, "equal row"):
            audit(p)  # A historical net-only log has no turnover evidence.
        p["observed_terms"] = [[supply, draw]]
        check, = audit(p)["rows"]
        self.assertEqual(check["residual"], residue)
        self.assertEqual(check["gross_lower_bound"], supply - draw)
        self.assertLess(check["violation"], check["allowance"])
        p["balances"][0][2] = -1
        with self.assertRaisesRegex(ValueError, "gross lower bound"):
            audit(p)

    def test_large_purchase_does_not_cover_a_missing_unit(self):
        p = point(["grid", "equal", -(2.0**40), 2.0**40 - 1, 0, []])
        p["observed_terms"] = [[-(2.0**40)]]
        with self.assertRaises(ValueError):
            audit(p)

    def test_tiny_order_cannot_disappear_into_absolute_tolerance(self):
        p = point(["signal", "target", 0, 0, 0, [1e-12]])
        p["observed_terms"] = [[]]
        with self.assertRaises(ValueError):
            audit(p)

    def test_expression_does_not_double_count_a_shared_activity(self):
        # One activity with two opposite ports cancels inside this equation.
        p = point(["a", "expression", 1e18, 0, 0, []],
                  ["b", "expression", -1e18, 0, 0, []])
        p["observed_terms"] = [[1e18], [-1e18]]
        p["equations"] = [([(0, 1), (1, 1)], 1)]
        with self.assertRaisesRegex(ValueError, "expression-0"):
            audit(p)


if __name__ == "__main__":
    unittest.main()
