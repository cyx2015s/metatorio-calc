//! Bi-objective minimisation on a continuous polyhedron. Between adjacent
//! efficient vertices the image is a line segment. A normal to that segment
//! either certifies it or exposes another efficient face.

use super::{EditSession, Error, LpSolution, Metric, ParsedRow, Study, Variable, cancelled};

#[derive(Clone, Copy, Debug)]
pub struct FrontierOptions {
    /// Maximum LP optimisations including all lexicographic tie-breaks.
    pub budget: usize,
    /// Positive, finite support gap relative to the two endpoint spans.
    /// This controls refinement, never the existence of a tradeoff or
    /// the feasibility tolerance of an equality used for tie-breaking.
    pub tolerance: f64,
}

impl Default for FrontierOptions {
    fn default() -> Self {
        Self {
            budget: 48,
            tolerance: 1e-6,
        }
    }
}

pub struct FrontierPoint {
    pub x: f64,
    pub y: f64,
    pub solution: LpSolution,
}

pub struct Frontier {
    pub points: Vec<FrontierPoint>,
    pub solves: usize,
    /// Intervals not yet certified at the requested tolerance.
    pub pending: usize,
}

impl Study {
    pub fn frontier(
        &self,
        x: &Metric,
        y: &Metric,
        options: FrontierOptions,
        progress: impl FnMut(usize, usize),
    ) -> Result<Frontier, Error> {
        self.supported_frontier(x, y, options, &[], progress)
    }

    /// Weighted support queries over an optional union of faces. Each
    /// query optimizes all permitted directions independently. With pairs,
    /// only returned points are certified feasible, not the segments or
    /// unsupported Pareto points between them. The budget counts support
    /// optimizations (including tie breaks), not internal LP retries/nodes.
    pub fn supported_frontier(
        &self,
        x: &Metric,
        y: &Metric,
        options: FrontierOptions,
        pairs: &[[Variable; 2]],
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Frontier, Error> {
        self.check_pairs(pairs)?;
        self.validate(x)?;
        self.validate(y)?;
        let FrontierOptions { budget, tolerance } = options;
        if !tolerance.is_finite() || tolerance <= 0. {
            return Err(Error::Other(
                "frontier tolerance must be finite and positive",
            ));
        }
        if budget < 4 {
            return Err(Error::Other(
                "a frontier requires four endpoint optimizations",
            ));
        }
        let pinned = |axis: &Metric, value: f64, solution: &LpSolution| {
            let actual = self.activity(&axis.terms, solution);
            actual.excess(value, 1.).is_none() && actual.excess(value, -1.).is_none()
        };
        // If neither axis is the normal objective, an arbitrary solution at a
        // vertex can contain very costly idle cycles. Reserve one optimisation
        // per returned vertex to make the preview agree with the applied caps.
        let price = usize::from(x.terms != self.base.objective && y.terms != self.base.objective);
        if budget < 4 + 2 * price {
            return Err(Error::Other(
                "两轴均非总成本时至少需要 6 次求解（含折点成本复算）",
            ));
        }
        let finish = |mut vertices: Vec<FrontierPoint>,
                      mut solves: usize,
                      pending: usize,
                      progress: &mut dyn FnMut(usize, usize)| {
            if price != 0 {
                let tie_session = EditSession::default();
                for p in &mut vertices {
                    cancelled()?;
                    solves += 1;
                    progress(solves, budget);
                    // Pin the efficient coordinates. Try the original balance
                    // units first, just as when optimising the applied plan.
                    let (sol, _) = self
                        .with_balance_retry(|base, skip| {
                            let mut lp = base.clone();
                            for (axis, value) in [(x, p.x), (y, p.y)] {
                                lp.rows.push(ParsedRow {
                                    is_equality: true,
                                    rhs: value,
                                    terms: axis.terms.clone(),
                                });
                            }
                            let sol =
                                super::exclusive::minimize(lp, Some(&tie_session), skip, pairs)?;
                            self.check_limits(&sol)?;
                            Ok(sol)
                        })
                        .map_err(|e| {
                            Error::Str(format!("折点 ({:.12}, {:.12}) 复算成本失败：{e}", p.x, p.y))
                        })?;
                    cancelled()?;
                    for (axis, value) in [(x, p.x), (y, p.y)] {
                        if !pinned(axis, value, &sol) {
                            return Err(Error::Other("折点的成本复算偏离原指标，请检查求解容差"));
                        }
                    }
                    p.solution = sol;
                }
            }
            for p in &mut vertices {
                p.x /= x.scale;
                p.y /= y.scale;
                if !p.x.is_finite() || !p.y.is_finite() {
                    return Err(Error::Other("前沿指标超出原单位可表示的范围"));
                }
            }
            Ok(Frontier {
                points: vertices,
                solves,
                pending,
            })
        };
        // Keep the union of both supports in column order, even for zero
        // weights. HiGHS can then update costs on the same basis.
        let mut coefficients = vec![(0., 0.); self.base.defs.len()];
        for &(i, c) in &x.terms {
            coefficients[i].0 = c;
        }
        for &(i, c) in &y.terms {
            coefficients[i].1 = c;
        }
        let session = EditSession::default();
        let mut query = |step: usize, wx: f64, wy: f64, lock: Option<(&Metric, f64)>| {
            cancelled()?;
            progress(step, budget);
            let mut lp = self.base.clone();
            lp.constant = 0.;
            lp.objective = coefficients
                .iter()
                .enumerate()
                .filter(|&(_, &(a, b))| a != 0. || b != 0.)
                .map(|(i, &(a, b))| (i, a * wx + b * wy))
                .collect();
            if lp.objective.iter().any(|(_, c)| !c.is_finite()) {
                return Err(Error::Other("支撑线系数超出数值范围"));
            }
            if let Some((metric, value)) = lock {
                lp.rows.push(ParsedRow {
                    is_equality: true,
                    rhs: value,
                    terms: metric.terms.clone(),
                });
            }
            let mut solution =
                super::exclusive::minimize(lp, lock.is_none().then_some(&session), false, pairs)?;
            self.check_limits(&solution)?;
            cancelled()?;
            // Downstream consumers always see the original objective.
            solution.cost = self.base.objective_value(&solution.values)?;
            let (x, y) = (x.internal_value(&solution), y.internal_value(&solution));
            if !x.is_finite() || !y.is_finite() || !solution.cost.is_finite() {
                return Err(Error::Other("前沿指标非有限数"));
            }
            Ok(FrontierPoint { x, y, solution })
        };
        let xmin = query(1, 1., 0., None)?.x;
        let ymin = query(2, 0., 1., None)?.y;
        let left = query(3, 0., 1., Some((x, xmin)))?;
        let right = query(4, 1., 0., Some((y, ymin)))?;
        let mut solves = 4;
        let sx = right.x - left.x;
        let sy = left.y - right.y;
        if !sx.is_finite() || !sy.is_finite() {
            return Err(Error::Other("frontier span outside floating point range"));
        }
        if !pinned(x, xmin, &left.solution)
            || !pinned(y, ymin, &right.solution)
            || (sx < 0. && !pinned(x, xmin, &right.solution))
            || (sy < 0. && !pinned(y, ymin, &left.solution))
        {
            return Err(Error::Other("端点重算偏离原指标，请检查数值尺度"));
        }
        // A common baseline (e.g. an unavoidable cost) cancels from
        // the support gap. It cannot turn two efficient endpoints into
        // one. Collapse only when one measured point dominates the other.
        if sx <= 0. && sy >= 0. {
            return finish(vec![right], solves, 0, &mut progress);
        }
        if sy <= 0. && sx >= 0. {
            return finish(vec![left], solves, 0, &mut progress);
        }
        if sx < 0. || sy < 0. {
            return Err(Error::Other(
                "inconsistent lexicographic frontier endpoints",
            ));
        }
        let mut points = vec![left, right];
        let mut pending = vec![(0usize, 1usize, 1.0f64)];
        while !pending.is_empty() && solves + points.len() * price < budget {
            let largest = pending
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.2.total_cmp(&b.1.2))
                .unwrap()
                .0;
            let (i, j, _) = pending.swap_remove(largest);
            let (a, b) = (&points[i], &points[j]);
            let dx = (b.x - a.x) / sx;
            let dy = (a.y - b.y) / sy;
            // Positive normal in units of the endpoint rectangle, mapped
            // back into the original objective coefficients.
            let wx = (dy / (dx + dy)) / sx;
            let wy = (dx / (dx + dy)) / sy;
            solves += 1;
            let p = query(solves, wx, wy, None)?;
            let gap = wx * (a.x - p.x) + wy * (a.y - p.y);
            if !gap.is_finite() || gap < -tolerance {
                return Err(Error::Other("支撑线最优值劣于已有端点，无法验证该区间"));
            }
            if gap <= tolerance {
                continue;
            }
            if solves + (points.len() + 1) * price > budget {
                pending.push((i, j, dx * dy));
                break;
            }
            if !(p.x > a.x && p.x < b.x && p.y < a.y && p.y > b.y) {
                return Err(Error::Other("支撑线返回了区间外的点，请调整容差"));
            }
            let k = points.len();
            for (l, r, u, v) in [(i, k, a, &p), (k, j, &p, b)] {
                let dx = (v.x - u.x) / sx;
                let dy = (u.y - v.y) / sy;
                if dx.min(dy) > tolerance {
                    pending.push((l, r, dx * dy));
                }
            }
            points.push(p);
        }
        cancelled()?;
        points.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));
        // Interior-point solvers may return a non-vertex on an exposed face.
        // Drop only a numerically collinear sample between efficient neighbours.
        let mut vertices: Vec<FrontierPoint> = Vec::new();
        for p in points {
            if vertices.last().is_some_and(|a| a.y <= p.y) {
                continue;
            }
            while vertices.len() >= 2 {
                let a = &vertices[vertices.len() - 2];
                let b = vertices.last().unwrap();
                let dx = (p.x - a.x) / sx;
                let dy = (a.y - p.y) / sy;
                let gap = dy * ((a.x - b.x) / sx) + dx * ((a.y - b.y) / sy);
                if gap > tolerance.min(1e-11) * (dx + dy) {
                    break;
                }
                vertices.pop();
            }
            vertices.push(p);
        }
        finish(vertices, solves, pending.len(), &mut progress)
    }
}
