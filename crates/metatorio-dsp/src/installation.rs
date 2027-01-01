//! Offline reader for the Windows vanilla installation. Importing the
//! production catalog never opens the optional icon service.
mod equipment;
mod icons;
mod resources;
mod serialized;

use crate::catalog::*;
pub use crate::report::IconKind;
use equipment::equipment_for;
pub use icons::Icons;
use metatorio_games::{DataRoot, DirectoryImport};
use resources::Resources;
use serialized::{Cursor, MAX_RECORD, Result, invalid};
use std::{
    collections::HashMap,
    io::{ErrorKind, Read},
};

pub const DIRECTORY: DirectoryImport = DirectoryImport::new("戴森球计划游戏根目录", import);

fn import(root: &DataRoot) -> std::result::Result<Vec<u8>, String> {
    let data = data_only(root)?;
    let bytes = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
    Catalog::from_data(data)?;
    Ok(bytes)
}

fn data_only(root: &DataRoot) -> std::result::Result<Data, String> {
    read(root, None)
        .map(|(data, _)| data)
        .map_err(|e| format!("无法读取原版戴森球计划数据，{e}"))
}

/// Read the prototype tables once, binding the images to the same archives.
/// A broken optional image index must not prevent importing a usable catalog.
pub(crate) fn interactive(
    root: &DataRoot,
) -> std::result::Result<(Catalog, crate::report::Images), String> {
    let (data, images) = match Icons::with_data(root) {
        Ok((data, icons)) => (data, crate::report::Images::Local(icons.assets())),
        Err(reason) => (
            data_only(root)?,
            crate::report::Images::Unavailable(format!("图标目录不可用，{reason}").into()),
        ),
    };
    Ok((Catalog::from_data(data)?, images))
}

fn names(root: &DataRoot) -> Result<HashMap<String, String>> {
    // These two vanilla pages contain the prototype names. Header.txt
    // orders prototype (-1) before base (0). The first translation wins.
    let mut labels = HashMap::new();
    for page in ["Locale/2052/prototype.txt", "Locale/2052/base.txt"] {
        match root.open(page) {
            Ok(file) => read_names(file, &mut labels)?,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(labels)
}

fn read_names(file: impl Read, labels: &mut HashMap<String, String>) -> Result<()> {
    let mut bytes = Vec::new();
    file.take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD || bytes.len() % 2 != 0 || !bytes.starts_with(&[0xff, 0xfe])
    {
        return Err(invalid("无法识别简体中文原型名称文件"));
    }
    let words: Vec<_> = bytes[2..]
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    let text = String::from_utf16(&words).map_err(|_| invalid("原型名称文件编码无效"))?;
    for line in text.lines() {
        // Localization.LoadLanguage skips both metadata fields, including
        // the varying numeric third column. Preserve display whitespace.
        let mut fields = line.splitn(4, '\t');
        if let (Some(key), Some(value)) = (fields.next(), fields.nth(2))
            && !key.is_empty()
            && !value.trim().is_empty()
        {
            labels.entry(key.into()).or_insert_with(|| value.into());
        }
    }
    Ok(())
}

fn department(id: i32) -> Result<Department> {
    match id {
        1 => Ok(Department::Smelt),
        2 => Ok(Department::Chemical),
        3 => Ok(Department::Refine),
        4 => Ok(Department::Assemble),
        5 => Ok(Department::Particle),
        15 => Ok(Department::Matrix),
        _ => Err(invalid(format!("不支持的工艺类别 {id}"))),
    }
}

fn stacks(c: &mut Cursor<'_>) -> Result<Vec<Stack>> {
    let items = c.integers()?;
    let units = c.integers()?;
    if items.len() != units.len() {
        return Err(invalid("物品和数量数组长度不同"));
    }
    Ok(items
        .into_iter()
        .zip(units)
        .map(|(item, units)| Stack { item, units })
        .collect())
}

fn read(
    root: &DataRoot,
    mut icons: Option<&mut icons::Index>,
) -> Result<(Data, serialized::Archive)> {
    let mut info = String::new();
    root.open("DSPGAME_Data/app.info")?
        .take(512)
        .read_to_string(&mut info)?;
    if info.lines().nth(1) != Some("Dyson Sphere Program") {
        return Err(invalid("请选择包含 DSPGAME_Data 的游戏根目录"));
    }
    let mut assets = Resources::load(root, icons.as_deref_mut())?;
    let labels = names(root)?;
    let label = |n: &str| labels.get(n).cloned().unwrap_or_else(|| n.into());
    let mut items = Vec::new();
    let mut prefabs = Vec::new();
    let mut ability = HashMap::new();
    assets.table("Item", |c, name, id| {
        c.skip(8)?; // type and sub-ID
        c.string()?;
        c.string()?;
        let stack = c.i32()?;
        c.skip(4)?;
        c.skip_integers()?;
        let fluid = c.flag()?;
        let entity = c.flag()?;
        let can_build = c.flag()?;
        let build_in_gas = c.flag()?;
        let icon = c.string()?;
        if let Some(index) = icons.as_deref_mut() {
            index.bind(IconKind::Item, id, icon, None)?;
        }
        c.string()?;
        let model = c.i32()?;
        c.skip(4)?; // model count
        let hp = c.i32()?;
        let effect = c.i32()?;
        ability.insert(id, (hp, effect));
        c.skip(8 + 8 + 4 + 5 * 4)?; // heat, potential, reactor, fuel through craft type
        c.skip(4)?; // BuildIndex is a menu position. A full accumulator has none.
        let mode = c.i32()?;
        c.skip(3 * 4)?; // grid index, unlock key and tech override
        // Ships are entities but cannot be placed. Foundation is buildable
        // but does not place an entity. Neither has a building's interfaces.
        if entity && can_build {
            prefabs.push((id, model, Placement { mode, build_in_gas }));
        }
        let productive = c.flag()?;
        c.skip(8 * 4)?;
        c.skip_integers()?;
        c.string()?;
        c.string()?;
        c.string()?;
        items.push(Item {
            id,
            name: label(name),
            stack,
            fluid,
            productive,
        });
        Ok(())
    })?;
    let mut models = HashMap::new();
    assets.table("Model", |c, _, id| {
        c.string()?;
        c.skip(11 * 4)?;
        if models.insert(id, c.string()?.to_string()).is_some() {
            return Err(invalid("模型编号重复"));
        }
        Ok(())
    })?;
    let mut equipment = Vec::new();
    for (item, model, placement) in prefabs {
        let path = models
            .get(&model)
            .ok_or_else(|| invalid(format!("物品 {item} 缺少模型 {model}")))?;
        equipment.push(equipment_for(&mut assets, item, path, placement)?);
    }
    // Resolve references only after reading the coater descriptors. Values
    // like the 60 charges of Mk.III are neither belt speeds nor recipe data.
    let agents = equipment
        .iter()
        .filter_map(|m| m.coater.as_ref())
        .flat_map(|c| c.agents.iter().copied())
        .collect::<std::collections::BTreeSet<_>>();
    let mut proliferators = Vec::new();
    for item in agents {
        let &(charges, value) = ability
            .get(&item)
            .ok_or_else(|| invalid(format!("喷涂机引用未知物品 {item}")))?;
        let points = u8::try_from(value).map_err(|_| invalid("增产能力无效"))?;
        proliferators.push(Proliferator {
            item,
            charges,
            points,
        });
    }
    let mut recipes = Vec::new();
    let mut fractionation = Vec::new();
    assets.table("Recipe", |c, name, id| {
        let name = label(name);
        let kind = c.i32()?;
        c.skip(8)?; // handcraft and UI visibility
        let ticks = c.i32()?;
        let inputs = stacks(c)?;
        let outputs = stacks(c)?;
        c.skip(4)?;
        let icon = c.string()?;
        if let Some(index) = icons.as_deref_mut() {
            index.bind(IconKind::Recipe, id, icon, outputs.first().map(|s| s.item))?;
        }
        c.string()?;
        c.string()?;
        let non_productive = c.flag()?;
        c.string()?;
        c.string()?;
        if kind == 8 {
            let ([feed], [product]) = (inputs.as_slice(), outputs.as_slice()) else {
                return Err(invalid("不支持的多物料分馏"));
            };
            if ticks != 1 || non_productive {
                return Err(invalid("不支持的分馏参数"));
            }
            fractionation.push(Fractionation {
                id,
                name,
                feed: feed.item,
                product: product.item,
                successes: product.units,
                trials: feed.units,
            });
        } else {
            recipes.push(Recipe {
                id,
                name,
                department: department(kind)?,
                ticks,
                inputs,
                outputs,
                non_productive,
            });
        }
        Ok(())
    })?;
    let mut veins = Vec::new();
    assets.table("Vein", |c, name, id| {
        let icon = c.string()?;
        if let Some(index) = icons.as_deref_mut() {
            index.bind(IconKind::Vein, id, &format!("{icon}-80px"), None)?;
        }
        c.string()?;
        c.string()?;
        c.skip(12)?;
        let product = c.i32()?;
        let mining_ticks = c.i32()?;
        c.skip(16)?;
        c.string()?;
        c.string()?;
        veins.push(Vein {
            id,
            name: label(name),
            product,
            mining_ticks,
        });
        Ok(())
    })?;
    let mut technologies = Vec::new();
    assets.table("Tech", |c, name, id| {
        c.string()?;
        c.string()?; // description, conclusion
        let published = c.flag()?;
        let hidden = c.flag()?;
        let obsolete = c.flag()?;
        let discovery_items = c.integers()?;
        let level = c.i32()?;
        let max_level = c.i32()?;
        c.skip(8)?; // level coefficients
        let icon = c.string()?;
        if let Some(index) = icons.as_deref_mut() {
            index.bind(IconKind::Technology, id, icon, None)?;
        }
        c.string()?;
        c.flag()?; // lab research
        let prerequisites = c.integers()?;
        let implicit = c.integers()?;
        c.flag()?; // require maximum prerequisite level
        for _ in 0..4 {
            c.skip_integers()?;
        } // costs and property overrides
        c.skip(8)?; // hashes
        let unlocks = c.integers()?;
        c.skip_integers()?; // other effects, not recipe IDs
        let values = c.count(8)?;
        c.skip(8 * values)?;
        c.skip_integers()?;
        c.skip_integers()?; // one-time grants
        c.skip(8)?; // position
        c.string()?;
        c.string()?;
        technologies.push(Technology {
            id,
            name: label(name),
            published,
            hidden,
            obsolete,
            level,
            max_level,
            prerequisites,
            implicit,
            discovery_items,
            unlocks,
        });
        Ok(())
    })?;
    let data = Data {
        format: FORMAT.into(),
        items,
        equipment,
        proliferators,
        recipes,
        fractionation,
        veins,
        technologies,
    };
    Ok((data, assets.assets))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_names_use_the_first_nonempty_translation_across_pages() {
        let mut labels = HashMap::new();
        for text in [
            "device\t\t2\t新设备\r\nore\t\t5\t\r\ntech\t?\t0\t新科技",
            "device\t\t5\t旧设备\nore\t\t3\t\u{a0}矿石",
        ] {
            let bytes: Vec<_> = std::iter::once(0xfeff)
                .chain(text.encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect();
            read_names(&bytes[..], &mut labels).unwrap();
        }
        assert_eq!(labels["device"], "新设备");
        assert_eq!(labels["tech"], "新科技");
        assert_eq!(labels["ore"], "\u{a0}矿石");
    }
}
