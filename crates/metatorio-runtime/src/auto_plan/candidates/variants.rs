//! Additional native equipment families, before the loadout product.

use super::{Capability, Context, EnumerateOptions, IdWithQuality, PrototypeRecord};
use metatorio_data::store::PrototypeId;
use std::{cell::RefCell, collections::HashMap};

/// Contribute additional equipment grades, in order, for one legal
/// operation/device pair. An empty list declines the pair. Invalid grades or
/// a provider error abort the entire search. Duplicate physical identities
/// are coalesced across providers and built-ins.
///
/// Contributions do not override machine-name shortlists, disabled rows,
/// technology or site restrictions. A grade opens the complete family at
/// its actual slot count, including all admissible fuels and beacon plans.
/// The resulting mechanics have no dependency on this provider for replay.
pub struct Variants;

impl Capability for Variants {
    const GAME: &'static str = crate::factorio::ID;
    const ID: &'static str = "equipment-variants";
    const COMPOSE: bool = true;
    type Provider = dyn Fn(Equipment<'_>) -> Result<Vec<String>, String> + Send + Sync;
}

/// Native pairs currently offered: recipe / crafter, resource / drill,
/// fluid tile / pump and cycling solar panel / accumulator. No storage
/// choice is requested under continuous daylight. Implementations should
/// be deterministic and use only the frozen inputs of this job.
#[derive(Clone, Copy)]
pub struct Equipment<'a> {
    pub context: &'a Context<'a>,
    pub operation: PrototypeRecord<'a>,
    pub device: PrototypeRecord<'a>,
    pub options: &'a EnumerateOptions,
    /// Unlocked grades up to the site ceiling in prototype order.
    pub qualities: &'a [String],
}

type Grades = HashMap<(PrototypeId, PrototypeId), Box<[usize]>>;

/// A thermal fixed point can revisit a family as new outlets appear. Cache
/// the submitted grade indices by ECS identity only when a revisit is
/// possible. Fixed devices and single-pass sites require no per-pair table.
pub(in crate::auto_plan) struct AtSite<'a> {
    providers: Vec<(&'a str, &'a <Variants as Capability>::Provider)>,
    qualities: Vec<String>,
    cache: Option<RefCell<Grades>>,
}

impl<'a> AtSite<'a> {
    pub(in crate::auto_plan) fn new(
        qualities: Vec<String>,
        providers: Vec<(&'a str, &'a <Variants as Capability>::Provider)>,
    ) -> Option<Box<Self>> {
        if providers.is_empty() {
            return None;
        }
        Some(Box::new(Self {
            providers,
            qualities,
            cache: None,
        }))
    }

    pub(in crate::auto_plan) fn cache_revisited_pairs(&mut self) {
        self.cache = Some(RefCell::default());
    }

    pub(in crate::auto_plan) fn for_device(
        &self,
        context: &Context,
        options: &EnumerateOptions,
        operation: PrototypeRecord<'_>,
        device: PrototypeRecord<'_>,
    ) -> Result<Vec<IdWithQuality>, String> {
        let key = (operation.id(), device.id());
        let materialize = |grades: &[usize]| {
            grades
                .iter()
                .map(|&q| IdWithQuality::new(&device.name, &self.qualities[q]))
                .collect()
        };
        if let Some(cache) = &self.cache
            && let Some(found) = cache.borrow().get(&key)
        {
            return Ok(materialize(found));
        }
        let request = Equipment {
            context,
            options,
            operation,
            device,
            qualities: &self.qualities,
        };
        let mut additional = Vec::new();
        for &(id, contribute) in &self.providers {
            let error = |message: String| {
                format!(
                    "{}/{}/{} ({} / {}) — {message}",
                    Variants::GAME,
                    Variants::ID,
                    id,
                    operation.name,
                    device.name
                )
            };
            if metatorio_tasks::check_cancelled().is_err() {
                return Ok(Vec::new());
            }
            let proposals = contribute(request);
            if metatorio_tasks::check_cancelled().is_err() {
                return Ok(Vec::new());
            }
            for quality in proposals.map_err(error)? {
                let Some(index) = self.qualities.iter().position(|q| q == &quality) else {
                    return Err(error(format!("不可用的设备品质 {quality:?}")));
                };
                if !additional.contains(&index) {
                    additional.push(index);
                }
            }
        }
        let variants = materialize(&additional);
        if let Some(cache) = &self.cache {
            cache
                .borrow_mut()
                .insert(key, additional.into_boxed_slice());
        }
        Ok(variants)
    }
}
