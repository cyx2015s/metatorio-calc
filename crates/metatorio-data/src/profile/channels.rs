//! Receiver-local interference. A channel is scoped to a contribution,
//! so two independent mods can both call a channel "1" without conflict.
use super::{BeaconChannels, Restrictions, named};
use serde_json::Value;
use std::collections::BTreeMap;

impl BeaconChannels {
    pub(super) fn validate(&self) -> Result<(), String> {
        fn check(kind: &str, values: &[String]) -> Result<(), String> {
            for (i, name) in values.iter().enumerate() {
                named(kind, name)?;
                if i > 0 && values[i - 1] >= *name {
                    return Err(format!("{kind} {name} 重复或乱序"));
                }
            }
            Ok(())
        }
        if self.channels.is_empty() {
            return Err("插件塔频道表为空".into());
        }
        for (name, channels) in &self.channels {
            named("插件塔", name)?;
            if channels.is_empty() {
                return Err(format!("插件塔 {name} 缺少频道"));
            }
            check("互斥频道", channels)?;
        }
        check("豁免设备", &self.exempt)
    }

    pub(super) fn verify_prototypes(&self, dump: &Value, archive: &Value) -> Result<(), String> {
        for name in self.channels.keys() {
            if !dump["beacon"][name].is_object() {
                return Err(format!("频道表中的插件塔 {name} 未启用或不存在"));
            }
        }
        for name in &self.exempt {
            if super::projection::receiver_type(dump, name).is_err()
                && super::projection::receiver_type(archive, name).is_err()
            {
                return Err(format!("频道表中的豁免设备 {name} 不存在"));
            }
        }
        Ok(())
    }
}

impl Restrictions {
    pub fn has_beacon_channels(&self) -> bool {
        !self.channels.is_empty()
    }

    pub fn has_channel_beacon(&self, name: &str) -> bool {
        self.channels.iter().any(|p| p.channels.contains_key(name))
    }

    /// Check a compact planner configuration or the actual individual towers
    /// intersecting one machine. Ignore unoccupied rows, count empty towers,
    /// and never use amortized build shares in place of physical counts.
    pub fn check_beacon_channels<'a>(
        &self,
        receiver: &str,
        beacons: impl IntoIterator<Item = (&'a str, usize)>,
    ) -> Result<(), String> {
        if !self.has_beacon_channels() {
            return Ok(());
        }
        check_channels(receiver, beacons, |name| {
            self.channels
                .iter()
                .enumerate()
                .filter_map(move |(i, policy)| {
                    let channels = policy.channels.get(name)?;
                    policy
                        .exempt
                        .binary_search_by(|s| s.as_str().cmp(receiver))
                        .is_err()
                        .then_some((i, channels.as_slice()))
                })
        })
    }
}

/// The blueprint verifier reads the frozen dump directly. The planner
/// queries the sealed catalog. Both must reject exactly the same conflicts.
pub(crate) fn check_channels<'a, 'c, I>(
    receiver: &str,
    beacons: impl IntoIterator<Item = (&'a str, usize)>,
    lookup: impl Fn(&'a str) -> I,
) -> Result<(), String>
where
    I: IntoIterator<Item = (usize, &'c [String])>,
{
    let mut used = BTreeMap::new();
    for (name, count) in beacons {
        if count == 0 {
            continue;
        }
        for (i, channels) in lookup(name) {
            for channel in channels {
                let prior = if count > 1 {
                    Some(name)
                } else {
                    used.insert((i, channel), name)
                };
                if let Some(other) = prior {
                    return Err(format!(
                        "{receiver} 的插件塔 {other} 和 {name} 发生频道冲突（{channel}），设备会停机"
                    ));
                }
            }
        }
    }
    Ok(())
}
