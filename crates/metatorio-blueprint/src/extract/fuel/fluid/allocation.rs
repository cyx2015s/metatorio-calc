use super::*;

impl FluidSupply {
    pub fn share(&self, inlet: &DualVar) -> f64 {
        if inlet == &self.energy {
            self.named_watts
        } else if accepts(inlet, &self.energy) {
            self.wildcard_watts
        } else {
            0.
        }
    }
}

/// Physical liquid is limited per grade. The allocation between a named
/// and an anonymous energy account is limited per energy type, across
/// grades. Neither check subsumes the other.
#[derive(Default)]
struct Used {
    physical: HashMap<MechanicId, CompensatedSum>,
    transfers: HashMap<DualVar, Shares>,
}

impl Used {
    fn fits(&self, id: MechanicId, source: &FluidSupply, inlet: &FluidInlet, watts: f64) -> bool {
        let physical = self.physical.get(&id).map_or(0., |q| q.value());
        let shared = self.transfers.get(&source.energy).map_or(0., |s| {
            if source.energy == inlet.energy {
                s.named.value()
            } else {
                s.wildcard.value()
            }
        });
        watts > 0.
            && within(physical + watts, source.rate * source.joules)
            && within(shared + watts, source.share(&inlet.energy))
    }

    fn debit(&mut self, id: MechanicId, source: &FluidSupply, inlet: &FluidInlet, watts: f64) {
        self.physical.entry(id).or_default().add(watts);
        let split = self.transfers.entry(source.energy.clone()).or_default();
        if source.energy == inlet.energy {
            split.named.add(watts);
        } else {
            split.wildcard.add(watts);
        }
    }
}

impl FluidInlet {
    fn check(&self, id: MechanicId) -> Result<(), ExtractError> {
        if !self.sources.is_empty() {
            return Ok(());
        }
        let reason = if self.incompatible {
            "转换记录与实际燃料展开不一致，无法确认速率、温区或副产物。较窄的燃烧温区需要覆盖转换量的单一、无放热的定温转移凭据"
        } else if self.has_abstract_supply {
            "只有无物料凭据的外部功率或降温热量"
        } else {
            "没有可用的实际燃料转换量"
        };
        Err(ExtractError::Fuel(format!(
            "机制 #{} 的流体供能{reason}。请指定实际燃料和温度后重新求解。",
            id.0
        )))
    }
}

impl FluidFuelGroup {
    /// A policy for planners that can only place one grade per activity.
    /// Perform forced elimination only, with no search or tie breaking.
    pub(crate) fn whole_rows(&self) -> Result<FluidDraws, ExtractError> {
        let mut used = Used::default();
        let mut chosen = FluidDraws::new();
        let mut pending: Vec<_> = self.inlets.keys().copied().collect();
        while !pending.is_empty() {
            let before = pending.len();
            let mut deferred = Vec::new();
            for consumer in pending {
                let inlet = &self.inlets[&consumer];
                inlet.check(consumer)?;
                let mut candidates = inlet
                    .sources
                    .iter()
                    .copied()
                    .filter(|id| used.fits(*id, &self.supplies[id], inlet, inlet.watts));
                let source = candidates.next().ok_or_else(|| {
                    ExtractError::Fuel(format!(
                        "机制 #{} 的已解转换量无法证明可由单一来源覆盖整行入口。",
                        consumer.0
                    ))
                })?;
                if candidates.next().is_some() {
                    deferred.push(consumer);
                    continue;
                }
                used.debit(source, &self.supplies[&source], inlet, inlet.watts);
                chosen.insert(consumer, BTreeMap::from([(source, 1.)]));
            }
            if deferred.len() == before {
                return Err(ExtractError::Fuel(format!(
                    "机制 #{} 存在多个流体来源或供给温区，当前布局策略无法确认唯一归属。请提供分配方案或指定实际燃料。",
                    deferred[0].0
                )));
            }
            pending = deferred;
        }
        Ok(chosen)
    }

    /// Shares describe continuous loads, not pipes. Validate the entire
    /// connected component, including any share reserved outside the site.
    pub(crate) fn validate(&self, draws: &FluidDraws) -> Result<(), ExtractError> {
        let mut used = Used::default();
        for (&consumer, inlet) in &self.inlets {
            inlet.check(consumer)?;
            let problem =
                |reason| ExtractError::Fuel(format!("机制 #{} 的流体供能{reason}。", consumer.0));
            let split = draws
                .get(&consumer)
                .ok_or_else(|| problem("缺少同组分配（含场外负载）"))?;
            let mut total = CompensatedSum::default();
            for (&id, &fraction) in split {
                if !(fraction > 0. && fraction <= 1.) {
                    return Err(problem("的份额必须大于零且不超过一"));
                }
                if inlet.sources.binary_search(&id).is_err() {
                    return Err(problem("的来源不兼容"));
                }
                let source = &self.supplies[&id];
                let watts = fraction * inlet.watts;
                if !used.fits(id, source, inlet, watts) {
                    return Err(problem("的来源超出已解转换量或共享转移份额"));
                }
                total.add(fraction);
                used.debit(id, source, inlet, watts);
            }
            if !within(1., total.value()) || !within(total.value(), 1.) {
                return Err(problem("的分配份额之和必须为一"));
            }
        }
        Ok(())
    }

    /// Re-expand at full duty before weighting each receipt. Replay
    /// proves the working flows and emissions are independent of the
    /// selected fuel. Only the physical inlets differ between shares.
    pub(crate) fn apply(
        &self,
        rows: &mut [ActiveRow<'_>],
        ctx: &Context<'_>,
        draws: &FluidDraws,
        assignments: &mut Vec<FuelAssignment>,
    ) -> Result<(), ExtractError> {
        let mut cursors = HashMap::<MechanicId, Cursor>::new();
        for (&consumer, inlet) in &self.inlets {
            let power = rows[inlet.row].flows.working[0][&inlet.energy];
            let mut fuel = Vec::with_capacity(draws[&consumer].len());
            for (&source_id, &fraction) in &draws[&consumer] {
                let source = &self.supplies[&source_id];
                let actual = replay(&rows[inlet.row], ctx, &inlet.energy, power, source)
                    .ok_or_else(|| ExtractError::Fuel("无法重放流体供能的物理入口。".into()))?;
                let amount = (inlet.watts * fraction) / source.joules;
                let rate = actual.fuel[0].1 * fraction;
                if !(amount > 0. && amount.is_finite() && rate < 0. && rate.is_finite()) {
                    return Err(ExtractError::Fuel("流体供能转换量无效。".into()));
                }
                fuel.push((source.liquid.clone(), rate));
                cursors.entry(source_id).or_default().take(
                    rows,
                    source,
                    consumer,
                    amount,
                    assignments,
                )?;
            }
            let row = &mut rows[inlet.row];
            row.flows.working[0].shift_remove(&inlet.energy);
            row.flows.fuel.extend(fuel);
        }
        Ok(())
    }
}

/// Preserve the exact debit on the receipt even when the remaining
/// amount loses precision (e.g. 100000000.05 minus 100000000).
#[derive(Default)]
struct Cursor {
    member: usize,
    used: CompensatedSum,
}

impl Cursor {
    fn take(
        &mut self,
        rows: &mut [ActiveRow<'_>],
        source: &FluidSupply,
        consumer: MechanicId,
        mut need: f64,
        assignments: &mut Vec<FuelAssignment>,
    ) -> Result<(), ExtractError> {
        while need > 0. {
            let index = *source
                .rows
                .get(self.member)
                .ok_or_else(|| ExtractError::Fuel("流体供能的已解转换量不足。".into()))?;
            let row = &mut rows[index];
            let fits = within(self.used.value() + need, row.sol.amount);
            let rate = if fits { need } else { row.remaining };
            if rate > 0. {
                assignments.push(FuelAssignment {
                    source: Some(row.sol.mechanic),
                    consumer,
                    fuel: source.liquid.clone(),
                    rate,
                    watts: rate * source.joules,
                });
                self.used.add(rate);
                need -= rate;
            }
            if fits {
                row.remaining = if within(row.sol.amount, self.used.value()) {
                    0.
                } else {
                    row.sol.amount - self.used.value()
                };
            } else {
                row.remaining = 0.;
                self.member += 1;
                self.used = CompensatedSum::default();
            }
        }
        Ok(())
    }
}

// Two individually sufficient temperatures draw from the same named
// transfer. Checking only the physical rows would sell that edge twice.
#[test]
fn different_grades_share_the_solved_wildcard_allowance() {
    use metatorio_core::Temperature;
    let heat = |name: &str| DualVar::FluidHeat {
        filter: name.into(),
    };
    let supply = |name: &str, t: i32, joules: f64| FluidSupply {
        energy: heat(name),
        liquid: DualVar::Fluid {
            name: name.into(),
            temperature: Temperature::from(t).point(),
        },
        transfer: None,
        rate: 2.,
        joules,
        named_watts: if name == "steam" { 450. } else { 0. },
        wildcard_watts: 150.,
        rows: vec![],
    };
    let a = MechanicId(6);
    let b = MechanicId(7);
    let c = MechanicId(8);
    let x = MechanicId(9);
    let y = MechanicId(10);
    let inlet = FluidInlet {
        energy: heat(""),
        watts: 150.,
        sources: [a, b, c].into(),
        has_abstract_supply: false,
        incompatible: false,
        row: 0,
    };
    let group = FluidFuelGroup {
        inlets: BTreeMap::from([(x, inlet.clone()), (y, inlet)]),
        supplies: BTreeMap::from([
            (a, supply("steam", 165, 75.)),
            (b, supply("steam", 465, 225.)),
            (c, supply("gas", 165, 75.)),
        ]),
    };
    let share = |id| BTreeMap::from([(id, 1.)]);
    assert!(
        group
            .validate(&BTreeMap::from([(x, share(a)), (y, share(b))]))
            .is_err()
    );
    assert!(
        group
            .validate(&BTreeMap::from([(x, share(b)), (y, share(c))]))
            .is_ok()
    );
}

#[test]
fn physical_cover_uses_cumulative_amounts_without_hiding_a_small_overdraw() {
    use metatorio_core::Temperature;
    let id = MechanicId(6);
    let energy = DualVar::FluidFuel {
        filter: "oil".into(),
    };
    let total = 100_000_000.05;
    let supply = FluidSupply {
        energy: energy.clone(),
        liquid: DualVar::Fluid {
            name: "oil".into(),
            temperature: Temperature::from(15).point(),
        },
        transfer: None,
        joules: 1.,
        rate: total,
        named_watts: total,
        wildcard_watts: 0.,
        rows: vec![],
    };
    let inlet = |watts| FluidInlet {
        energy: energy.clone(),
        watts,
        sources: [id].into(),
        has_abstract_supply: false,
        incompatible: false,
        row: 0,
    };
    for (big, small) in [
        (MechanicId(5), MechanicId(8)),
        (MechanicId(8), MechanicId(5)),
    ] {
        let mut group = FluidFuelGroup {
            inlets: BTreeMap::from([(big, inlet(1e8)), (small, inlet(0.05))]),
            supplies: BTreeMap::from([(id, supply.clone())]),
        };
        let draws = group.whole_rows().unwrap();
        group.validate(&draws).unwrap();
        group.inlets.get_mut(&small).unwrap().watts += 1e-4;
        assert!(group.whole_rows().is_err());
        assert!(group.validate(&draws).is_err());
    }
}
