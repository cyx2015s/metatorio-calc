//! Resolve exported resource names, prefab references and script identities
//! through the archive indices. No game-specific path IDs or byte offsets.
use super::{
    icons::Index,
    serialized::{Archive, Cursor, Pointer, Result, invalid},
};
use metatorio_games::DataRoot;
use std::collections::HashMap;

pub struct Resources {
    pub(super) assets: Archive,
    ids: HashMap<String, Option<i64>>,
    scripts: HashMap<i64, String>,
    script_file: i32,
}

fn paths(
    root: &DataRoot,
    assets: &Archive,
    mut icons: Option<&mut Index>,
) -> Result<HashMap<String, Option<i64>>> {
    let manager = 147;
    let mut global = Archive::open(root, "DSPGAME_Data/globalgamemanagers")?;
    let file = global.external_id("resources.assets")?;
    let shared = global.external_id("sharedassets0.assets").ok();
    let &[id] = global.ids(manager).as_slice() else {
        return Err(invalid("资源目录不唯一"));
    };
    let bytes = global.bytes(id, manager)?;
    let mut cursor = Cursor::new(&bytes);
    let mut ids = HashMap::new();
    for _ in 0..cursor.count(16)? {
        let path = cursor.string()?;
        let target = cursor.pointer()?;
        if path.starts_with("icons/") {
            if let Some(index) = icons.as_deref_mut() {
                if target.file == file {
                    index.texture(path, target.id, Some(assets))?;
                } else if Some(target.file) == shared {
                    index.texture(path, target.id, None)?;
                }
            }
            continue;
        }
        if target.file == file && matches!(assets.class(target.id)?, 1 | 114) {
            // Resource names are not unique across unrelated models. Only
            // require an unambiguous reference for the assets we follow.
            let slot = ids.entry(path.to_owned()).or_insert(Some(target.id));
            if *slot != Some(target.id) {
                *slot = None;
            }
        }
    }
    // The rest of ResourceManager is a separate dependency table.
    Ok(ids)
}

fn scripts(root: &DataRoot) -> Result<HashMap<i64, String>> {
    let mut source = Archive::open(root, "DSPGAME_Data/globalgamemanagers.assets")?;
    let mut scripts = HashMap::new();
    for id in source.ids(115) {
        let bytes = source.bytes(id, 115)?;
        let mut c = Cursor::new(&bytes);
        let name = c.string()?;
        scripts.insert(id, name.into());
    }
    Ok(scripts)
}

impl Resources {
    pub fn load(root: &DataRoot, icons: Option<&mut Index>) -> Result<Self> {
        let assets = Archive::open(root, "DSPGAME_Data/resources.assets")?;
        Ok(Self {
            ids: paths(root, &assets, icons)?,
            scripts: scripts(root)?,
            script_file: assets.external_id("globalgamemanagers.assets")?,
            assets,
        })
    }
    fn id(&self, path: &str) -> Result<i64> {
        self.ids
            .get(&path.to_ascii_lowercase())
            .ok_or_else(|| invalid(format!("缺少资源 {path}")))?
            .ok_or_else(|| invalid(format!("资源名不唯一 {path}")))
    }

    fn header<'a>(&self, c: &mut Cursor<'a>, owner: i64) -> Result<(&str, &'a str)> {
        let object = c.pointer()?;
        if object != (Pointer { file: 0, id: owner }) || !c.flag()? {
            return Err(invalid("对象组件已禁用或归属不符"));
        }
        let script = c.pointer()?;
        if script.file != self.script_file {
            return Err(invalid("未知脚本来源"));
        }
        let class = self
            .scripts
            .get(&script.id)
            .ok_or_else(|| invalid("未知脚本类型"))?;
        Ok((class, c.string()?))
    }

    /// The game stores a shared (name, ID, SID) prefix before each record.
    pub fn table(
        &mut self,
        kind: &str,
        mut entry: impl FnMut(&mut Cursor<'_>, &str, i32) -> Result<()>,
    ) -> Result<()> {
        let table = format!("{kind}ProtoSet");
        let id = self.id(&format!("prototypes/{table}"))?;
        let bytes = self.assets.bytes(id, 114)?;
        let mut c = Cursor::new(&bytes);
        let (class, name) = self.header(&mut c, 0)?;
        if name != table || class != table || c.string()? != kind {
            return Err(invalid(format!("{table} 类型不符")));
        }
        c.string()?; // editor mark
        for _ in 0..c.count(12)? {
            let name = c.string()?;
            let id = c.i32()?;
            c.string()?; // SID
            entry(&mut c, name, id).map_err(|e| invalid(format!("{kind} #{id}，{e}")))?;
        }
        c.finish().map_err(|e| invalid(format!("{kind}，{e}")))
    }

    pub fn components(
        &mut self,
        path: &str,
        mut component: impl FnMut(&str, Cursor<'_>, &Archive) -> Result<()>,
    ) -> Result<()> {
        let id = self.id(path)?;
        let bytes = self.assets.bytes(id, 1)?;
        let mut c = Cursor::new(&bytes);
        for _ in 0..c.count(12)? {
            let target = c.pointer()?;
            if target.file != 0 {
                return Err(invalid("设备组件跨文件引用"));
            }
            if self.assets.class(target.id)? != 114 {
                continue;
            }
            let bytes = self.assets.bytes(target.id, 114)?;
            let mut c = Cursor::new(&bytes);
            let (class, _) = self.header(&mut c, id)?;
            component(class, c, &self.assets)
                .map_err(|e| invalid(format!("{path} {class}，{e}")))?;
        }
        Ok(())
    }
}
