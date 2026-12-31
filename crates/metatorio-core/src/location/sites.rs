//! One site per observed address. A ground facility shares its environment
//! with other facilities on that body, never its inventory. A platform has
//! no ground surface, even when there is an OrbitOf edge to the same body.
use super::Location;
use crate::{AIndexMap, PrototypeWorld};
use metatorio_data::store::PrototypeGroup;
use metatorio_ecs::Entity;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SiteId(Entity);
impl SiteId {
    pub fn entity(self) -> Entity {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceOf(pub Entity);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrbitOf(pub Entity);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Platform;

#[derive(Default, Clone)]
struct Sites(AIndexMap<Location, SiteId>);

impl PrototypeWorld {
    pub fn bind_site(&mut self, location: &Location) -> Result<SiteId, String> {
        let owner = self.services();
        if let Some(sites) = self.world().get::<Sites>(owner) {
            if let Some(id) = sites.0.get(location) {
                return Ok(*id);
            }
        } else {
            self.world_mut().insert(owner, Sites::default());
        }
        location.check()?;
        let id = SiteId(self.world_mut().spawn());
        if let Some(surface) = location.planet_name() {
            let planet = self.subject_id(PrototypeGroup::Planet, surface);
            self.world_mut().insert(id.0, SurfaceOf(planet));
        } else {
            self.world_mut().insert(id.0, Platform);
            if let Some(name) = location.orbit_name() {
                let body = self
                    .prototype(PrototypeGroup::Planet, name)
                    .unwrap_or_else(|| self.subject_id(PrototypeGroup::SpaceLocation, name));
                self.world_mut().insert(id.0, OrbitOf(body));
            }
        }
        let world = self.world_mut();
        world.insert(id.0, location.clone());
        world
            .get_mut::<Sites>(owner)
            .unwrap()
            .0
            .insert(location.clone(), id);
        Ok(id)
    }

    pub fn location(&self, id: SiteId) -> Option<&Location> {
        self.world().get(id.0)
    }
}
