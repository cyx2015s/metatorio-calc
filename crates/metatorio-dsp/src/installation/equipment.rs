//! Read only the numerical descriptors of the supported equipment. Transform
//! references validate that two advertised connections are actually distinct.
//! Layout, mesh geometry and localized object names are not part of this model.
use super::{
    department,
    resources::Resources,
    serialized::{Cursor, Result, invalid},
};
use crate::catalog::*;
use std::collections::HashSet;

fn miner_ticks(seconds: f32) -> Result<i32> {
    // MinerDesc stores a single-precision period. Convert in that precision:
    // the pump's 1.2f * 60f is exactly 72. Widening first invents a fractional
    // tick that can make an installation of one pump appear to require two.
    let ticks = seconds * (TICKS_PER_SECOND as f32);
    if !(ticks > 0. && ticks.fract() == 0. && f64::from(ticks) <= f64::from(i32::MAX)) {
        return Err(invalid(format!(
            "不支持的采集周期 {seconds} 秒，必须为正整数帧"
        )));
    }
    Ok(ticks as i32)
}

fn power(c: &mut Cursor<'_>, spec: &mut Equipment) -> Result<()> {
    c.skip(84)?; // network, generation, fuel, catalyst and product
    let accumulator = c.flag()?;
    c.skip(16)?; // input/output of a placed accumulator
    let joules = c.i64()?;
    let exchanger = c.flag()?;
    let joules_per_tick = c.i64()?;
    let empty = c.i32()?;
    let full = c.i32()?;
    if exchanger {
        if accumulator {
            return Err(invalid("能量枢纽与原地蓄电器标记冲突"));
        }
        set(
            &mut spec.exchanger,
            Exchanger {
                empty,
                full,
                joules,
                joules_per_tick,
            },
        )?;
    }
    set(
        &mut spec.power,
        Power {
            consumer: c.flag()?,
            charger: c.flag()?,
            work_j_per_tick: c.i64()?,
            idle_j_per_tick: c.i64()?,
        },
    )
}

/// The first array contains direct belt anchors (e.g. a pump's single outlet).
/// The second contains inserter attachments (e.g. the twelve on a smelter).
/// Other entities also have add-on transforms and matching local offsets.
fn slots(c: &mut Cursor<'_>, class: impl Fn(i64) -> Result<i32>) -> Result<(u32, u32, u32)> {
    c.skip(48)?;
    let mut seen = HashSet::new();
    let mut group = || -> Result<u32> {
        let n = c.count(12)?;
        for _ in 0..n {
            let ptr = c.pointer()?;
            if ptr.file != 0 || ptr.id == 0 || class(ptr.id)? != 4 || !seen.insert(ptr.id) {
                return Err(invalid("设备接口引用无效或重复"));
            }
        }
        Ok(n as u32) // count is a validated nonnegative i32
    };
    let direct = group()?;
    let inserters = group()?;
    let extra = group()?;
    let offsets = c.count(12)?;
    if offsets != extra as usize {
        return Err(invalid("设备附加接口与偏移数量不一致"));
    }
    c.skip(offsets * 12)?;
    Ok((direct, inserters, extra))
}

fn set<T>(slot: &mut Option<T>, value: T) -> Result<()> {
    if slot.replace(value).is_some() {
        return Err(invalid("设备组件重复"));
    }
    Ok(())
}

pub(super) fn equipment_for(
    assets: &mut Resources,
    item: i32,
    path: &str,
    placement: Placement,
) -> Result<Equipment> {
    let mut spec = Equipment {
        item,
        placement: Some(placement),
        ..Default::default()
    };
    let mut anchors = None;
    assets.components(path, |name, mut c, archive| {
        match name {
            "AssemblerDesc" => set(
                &mut spec.assembler,
                Assembler {
                    department: department(c.i32()?)?,
                    speed: f64::from(c.f32()?),
                },
            )?,
            "LabDesc" => {
                set(
                    &mut spec.assembler,
                    Assembler {
                        department: Department::Matrix,
                        speed: f64::from(c.f32()?),
                    },
                )?;
                c.skip(4)?; // research mode is distinct from matrix production
            }
            "MinerDesc" => {
                let source = match c.i32()? {
                    1 => Extraction::Water,
                    2 => Extraction::Vein,
                    3 => Extraction::Oil,
                    _ => return Err(invalid("未知采集方式")),
                };
                set(
                    &mut spec.miner,
                    Miner {
                        source,
                        period_ticks: miner_ticks(c.f32()?)?,
                    },
                )?;
            }
            "BeltDesc" => {
                if c.i32()? != item {
                    return Err(invalid("传送带原型不符"));
                }
                set(
                    &mut spec.belt,
                    Belt {
                        cargo_per_second: 6.0 * f64::from(c.i32()?),
                    },
                )?;
            }
            "FractionatorDesc" => {
                if c.i32()? != 8 {
                    return Err(invalid("未知分馏工艺"));
                }
                set(
                    &mut spec.fractionator,
                    Fractionator {
                        feed_buffer: c.i32()?,
                        product_buffer: c.i32()?,
                        return_buffer: c.i32()?,
                    },
                )?;
            }
            "SpraycoaterDesc" => set(
                &mut spec.coater,
                Coater {
                    buffer: c.i32()?,
                    agents: c.integers()?,
                },
            )?,
            "PowerDesc" => power(&mut c, &mut spec)?,
            "SlotConfig" => set(&mut anchors, slots(&mut c, |id| archive.class(id))?)?,
            "InserterDesc" => set(
                &mut spec.inserter,
                Inserter {
                    grade: c.i32()?,
                    sttf: c.f32()?,
                    delayf: c.f32()?,
                    can_stack: c.flag()?,
                    stack_size: c.i32()?,
                },
            )?,
            "SplitterDesc" => set(&mut spec.splitter, Splitter {})?,
            "PilerDesc" => set(&mut spec.piler, Piler {})?,
            "TankDesc" => set(
                &mut spec.tank,
                Tank {
                    fluid_storage_count: c.i32()?,
                },
            )?,
            "StationDesc" => {
                let stellar = c.flag()?;
                let max_item_count = c.i32()?;
                let max_item_kinds = c.i32()?;
                let max_drone_count = c.i32()?;
                let max_ship_count = c.i32()?;
                let max_energy_acc = c.i64()?;
                c.skip(24)?; // drone and ship transform offsets
                set(
                    &mut spec.station,
                    Station {
                        stellar,
                        max_item_count,
                        max_item_kinds,
                        max_drone_count,
                        max_ship_count,
                        max_energy_acc,
                        collector: c.flag()?,
                        collect_speed: c.i32()?,
                        vein_collector: c.flag()?,
                    },
                )?;
            }
            _ => return Ok(()),
        }
        c.finish()
    })?;
    let (direct, inserters, attachments) =
        anchors.ok_or_else(|| invalid(format!("设备 {item} 缺少接口定义")))?;
    spec.connections = Some(Connections {
        direct,
        inserters,
        attachments,
    });
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn miner_periods_are_never_rounded_to_supported_ticks() {
        assert_eq!(miner_ticks(1.2).unwrap(), 72);
        for value in [
            0.,
            -1.,
            1.234,
            1.2_f32.next_up(),
            f32::NAN,
            f32::INFINITY,
            50_000_000.,
        ] {
            assert!(miner_ticks(value).is_err(), "{value}");
        }
    }

    #[test]
    fn direct_and_inserter_groups_are_disjoint_local_transforms() {
        let mut data = vec![0; 48];
        // One direct attachment, one inserter, one additional anchor with
        // a local offset. The latter must not inflate inserter capacity.
        for words in [[1_i32, 0, 7, 0], [1, 0, 8, 0], [1, 0, 9, 0], [1, 0, 0, 0]] {
            data.extend(words.into_iter().flat_map(i32::to_le_bytes));
        }
        let parse = |bytes: &[u8]| -> Result<_> {
            let mut c = Cursor::new(bytes);
            let pair = slots(&mut c, |id| Ok(if (7..=9).contains(&id) { 4 } else { 1 }))?;
            c.finish()?;
            Ok(pair)
        };
        assert_eq!(parse(&data).unwrap(), (1, 1, 1));
        for (offset, bad) in [(48, 255), (52, 1), (56, 0), (56, 3), (72, 7), (96, 0)] {
            let mut corrupt = data.clone();
            corrupt[offset] = bad;
            assert!(parse(&corrupt).is_err(), "offset {offset}");
        }
        assert!(parse(&data[..data.len() - 1]).is_err());
    }
}
