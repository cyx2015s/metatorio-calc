//! Native prototype icons from the local Unity installation. Only the
//! verified standalone 80 px textures are supported, not arbitrary sprites.
use super::serialized::{Archive, Cursor, Result, invalid};
use crate::{catalog::Data, report::IconKind};
use metatorio_games::{Assets, DataRoot};
use std::{collections::HashMap, io::ErrorKind, sync::Mutex};

const TEXTURE_2D: i32 = 28;
const ROW: usize = 80 * 4;
const PIXELS: usize = ROW * 80;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Texture {
    Main(i64),
    Shared(i64),
    Missing,
    Ambiguous,
}

/// A temporary ResourceManager lookup. Several records can share a texture.
pub(super) struct Index {
    shared: Option<Archive>,
    paths: HashMap<String, Texture>,
    records: HashMap<(IconKind, i32), Texture>,
}

impl Index {
    pub(super) fn texture(&mut self, path: &str, id: i64, main: Option<&Archive>) -> Result<()> {
        let (archive, texture) = match main {
            Some(a) => (a, Texture::Main(id)),
            None => {
                let Some(a) = &self.shared else { return Ok(()) };
                (a, Texture::Shared(id))
            }
        };
        // The same resource path also names a Sprite (class 213).
        if archive.class(id)? == TEXTURE_2D {
            let entry = self.paths.entry(path.into()).or_insert(texture);
            if *entry != texture {
                *entry = Texture::Ambiguous;
            }
        }
        Ok(())
    }

    pub(super) fn bind(
        &mut self,
        kind: IconKind,
        id: i32,
        path: &str,
        first_product: Option<i32>,
    ) -> Result<()> {
        // RecipeProto.Preload falls back to Results[0] only for an empty
        // IconPath. An explicit, missing image must not change the choice.
        let texture = if path.is_empty() {
            first_product.and_then(|item| self.records.get(&(IconKind::Item, item)))
        } else {
            self.paths.get(&path.to_ascii_lowercase())
        };
        let texture = texture.copied().unwrap_or(Texture::Missing);
        if self.records.insert((kind, id), texture).is_some() {
            return Err(invalid(format!("图标原型编号重复 {kind:?} {id}")));
        }
        Ok(())
    }
}

/// Read-only file handles and texture offsets for one explicitly selected
/// installation. No asset path or image data is embedded in the catalog.
pub struct Icons {
    main: Archive,
    shared: Option<Archive>,
    records: HashMap<(IconKind, i32), Texture>,
}

impl Icons {
    /// Only native table keys can address this installation. Release the
    /// archive lock before encoding the requested texture.
    pub(super) fn assets(self) -> Assets {
        use IconKind::{Item, Recipe, Technology, Vein};
        let reader = Mutex::new(self);
        Assets::new(move |key| {
            let Some(kind) = [Item, Recipe, Vein, Technology]
                .into_iter()
                .find(|k| k.namespace() == key.kind)
            else {
                return Ok(None);
            };
            let Ok(id) = key.id.parse() else {
                return Ok(None);
            };
            let pixels = reader
                .lock()
                .map_err(|_| "图标读取器不可用")?
                .rgba80(kind, id)?;
            pixels
                .as_deref()
                .map(png80)
                .transpose()
                .map_err(|e| e.to_string())
        })
    }

    pub fn open(root: &DataRoot) -> std::result::Result<Self, String> {
        Self::with_data(root)
            .map(|(_, icons)| icons)
            .map_err(|e| format!("无法读取戴森球计划图标目录，{e}"))
    }

    pub(super) fn with_data(root: &DataRoot) -> Result<(Data, Self)> {
        let shared = match Archive::open(root, "DSPGAME_Data/sharedassets0.assets") {
            Ok(archive) => Some(archive),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let mut index = Index {
            shared,
            paths: HashMap::new(),
            records: HashMap::new(),
        };
        let (data, mut main) = super::read(root, Some(&mut index))?;
        let Index {
            mut shared,
            records,
            ..
        } = index;
        main.keep(records.values().filter_map(|t| match t {
            Texture::Main(id) => Some(*id),
            _ => None,
        }));
        if let Some(archive) = &mut shared {
            archive.keep(records.values().filter_map(|t| match t {
                Texture::Shared(id) => Some(*id),
                _ => None,
            }));
        }
        Ok((
            data,
            Self {
                main,
                shared,
                records,
            },
        ))
    }

    /// Unpremultiplied RGBA8, 80 × 80 pixels, top row first. Absent
    /// prototypes and missing images return None. Ambiguous, malformed or
    /// unsupported assets return an error, independently of other reads.
    pub fn rgba80(
        &mut self,
        kind: IconKind,
        id: i32,
    ) -> std::result::Result<Option<Vec<u8>>, String> {
        let (archive, object) = match self.records.get(&(kind, id)) {
            Some(Texture::Main(key)) => (&mut self.main, *key),
            Some(Texture::Shared(key)) => (self.shared.as_mut().ok_or("缺少共享资源")?, *key),
            Some(Texture::Ambiguous) => return Err(format!("图标不唯一 {kind:?} {id}")),
            Some(Texture::Missing) | None => return Ok(None),
        };
        archive
            .bytes(object, TEXTURE_2D)
            .and_then(|bytes| decode(&bytes))
            .map(Some)
            .map_err(|e| format!("无法读取图标 {kind:?} {id}，{e}"))
    }
}

fn png80(rgba: &[u8]) -> std::result::Result<Vec<u8>, png::EncodingError> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, 80, 80);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    Ok(data)
}

fn decode(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut c = Cursor::new(bytes);
    c.string()?; // name
    c.skip(8)?; // fallback format and flags
    let (width, height, size) = (c.i32()?, c.i32()?, c.i32()?);
    let (stripped, format, levels) = (c.i32()?, c.i32()?, c.i32()?);
    // RGBA32, full mip chain: 80, 40, 20, 10, 5, 2, 1.
    if (width, height, size, stripped, format, levels) != (80, 80, 34_120, 0, 4, 7) {
        return Err(invalid(format!(
            "不支持的纹理 {width}×{height}，格式 {format}，层数 {levels}"
        )));
    }
    c.skip(4)?; // flags
    c.string()?; // mipmap limit group
    c.skip(8)?; // streaming settings
    if c.i32()? != 1 || c.i32()? != 2 {
        return Err(invalid("需要单张二维纹理"));
    }
    c.skip(32)?; // sampler, lightmap and color space
    if c.i32()? != 0 || c.i32()? != size {
        return Err(invalid("需要内联的原版纹理"));
    }
    let data = c.take(size as usize)?;
    if c.i64()? != 0 || c.i32()? != 0 || !c.string()?.is_empty() {
        return Err(invalid("不支持外部纹理流"));
    }
    c.finish()?;
    let mut pixels = Vec::with_capacity(PIXELS);
    for row in data[..PIXELS].chunks_exact(ROW).rev() {
        pixels.extend_from_slice(row);
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_rgba_is_top_down_with_straight_alpha_and_no_lower_mipmaps() {
        let header = [
            0i32, 4, 0, 80, 80, 34_120, 0, 4, 7, 1, 0, 0, 0, 1, 2, 1, 1, 0, 1, 1, 0, 6, 1, 0,
            34_120,
        ];
        let mut data: Vec<_> = header.into_iter().flat_map(i32::to_le_bytes).collect();
        let start = data.len();
        data.resize(start + 34_120 + 16, 0);
        data[start..start + 4].copy_from_slice(&[250, 90, 100, 25]);
        let top = start + ROW * 79;
        data[top..top + 4].copy_from_slice(&[1, 2, 3, 255]);
        let pixels = decode(&data).unwrap();
        assert_eq!(pixels.len(), PIXELS);
        assert_eq!(&pixels[..4], &[1, 2, 3, 255]);
        assert_eq!(&pixels[ROW * 79..][..4], &[250, 90, 100, 25]);
        assert!(decode(&data[..data.len() - 1]).is_err());
        data[7 * 4] = 12; // compressed texture
        assert!(decode(&data).is_err());
    }

    #[test]
    fn only_an_empty_recipe_path_can_inherit_a_product_image() {
        let mut index = Index {
            shared: None,
            paths: HashMap::from([("icons/example".into(), Texture::Main(42))]),
            records: HashMap::new(),
        };
        index
            .bind(IconKind::Item, 1, "Icons/Example", None)
            .unwrap();
        index.bind(IconKind::Recipe, 1, "", Some(1)).unwrap();
        index
            .bind(IconKind::Recipe, 2, "icons/missing", Some(1))
            .unwrap();
        assert!(index.records[&(IconKind::Recipe, 1)] == Texture::Main(42));
        assert!(index.records[&(IconKind::Recipe, 2)] == Texture::Missing);
    }
}
