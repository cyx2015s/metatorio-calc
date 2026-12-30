//! The subset of the Unity 2022 Windows serialized-file format needed to
//! locate the game's own tables and prefab components. No asset paths from
//! a file are used as filesystem paths. No game code is loaded.
use metatorio_games::DataRoot;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom},
};

pub type Result<T> = io::Result<T>;

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointer {
    pub file: i32,
    pub id: i64,
}

pub struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }
    pub fn finish(self) -> Result<()> {
        if !self.0.is_empty() {
            return Err(invalid(format!("记录有 {} 个未识别字节", self.0.len())));
        }
        Ok(())
    }
    pub(super) fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let (head, tail) = self
            .0
            .split_at_checked(size)
            .ok_or_else(|| invalid("记录被截断"))?;
        self.0 = tail;
        Ok(head)
    }
    pub fn skip(&mut self, size: usize) -> Result<()> {
        self.take(size).map(drop)
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn flag(&mut self) -> Result<bool> {
        match self.i32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("无效布尔值")),
        }
    }
    pub fn pointer(&mut self) -> Result<Pointer> {
        Ok(Pointer {
            file: self.i32()?,
            id: self.i64()?,
        })
    }
    fn cstring(&mut self) -> Result<&'a str> {
        let n = self
            .0
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| invalid("字符串未终止"))?;
        let buf = self.take(n)?;
        self.skip(1)?;
        std::str::from_utf8(buf).map_err(|_| invalid("无效 UTF-8 字符串"))
    }
    /// Each record occupies at least 'stride' bytes; validate before
    /// iterating or reserving memory, even for a skipped array.
    pub fn count(&mut self, stride: usize) -> Result<usize> {
        let count = self.i32()? as usize;
        if count > self.0.len() / stride {
            return Err(invalid("数组超出记录范围"));
        }
        Ok(count)
    }
    pub fn string(&mut self) -> Result<&'a str> {
        let size = self.count(1)?;
        let buf = self.take(size)?;
        self.skip((4 - size % 4) % 4)?;
        std::str::from_utf8(buf).map_err(|_| invalid("无效 UTF-8 字符串"))
    }
    pub fn integers(&mut self) -> Result<Vec<i32>> {
        (0..self.count(4)?).map(|_| self.i32()).collect()
    }
    pub fn skip_integers(&mut self) -> Result<()> {
        let n = self.count(4)?;
        self.skip(n * 4)
    }
}

struct Object {
    class: i32,
    start: u64,
    size: u32,
}

pub struct Archive {
    input: BufReader<File>,
    objects: HashMap<i64, Object>,
    external: Vec<String>,
}

const HEADER: u64 = 48;
// Fail before allocating from a corrupt length field. This applies to a
// single index or a single table only, never to the resources file itself.
pub const MAX_RECORD: u64 = 64 * 1024 * 1024;

fn read(input: &mut impl Read, size: u32) -> Result<Vec<u8>> {
    if u64::from(size) > MAX_RECORD {
        return Err(invalid("单个资源索引或记录超过 64 MiB"));
    }
    let mut bytes = vec![0; size as usize];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

impl Archive {
    pub fn open(root: &DataRoot, name: &'static str) -> Result<Self> {
        Self::index(root.open(name)?).map_err(|e| invalid(format!("{name}，{e}")))
    }

    fn index(file: File) -> Result<Self> {
        let size = file.metadata()?.len();
        let mut input = BufReader::new(file);
        let mut header = [0; HEADER as usize];
        input.read_exact(&mut header)?;
        let version = u32::from_be_bytes(header[8..12].try_into().unwrap());
        let length = u32::from_be_bytes(header[20..24].try_into().unwrap());
        let end = u64::from_be_bytes(header[24..32].try_into().unwrap());
        let start = u64::from_be_bytes(header[32..40].try_into().unwrap());
        if version != 22
            || header[16] != 0
            || end != size
            || start > end
            || start < HEADER + u64::from(length)
        {
            return Err(invalid("不支持的资源文件头或文件不完整，需要 v22 小端格式"));
        }
        let index = read(&mut input, length)?;
        let mut c = Cursor::new(&index);
        let engine = c.cstring()?;
        if !engine.starts_with("2022.3.") || c.i32()? != 19 || c.take(1)? != [0] {
            return Err(invalid(format!("不支持的游戏资源结构，Unity {engine}")));
        }
        let mut classes = Vec::new();
        for _ in 0..c.count(23)? {
            let class = c.i32()?;
            // stripped flag, script type index, optional script ID, type hash
            c.skip(3 + if class == 114 { 32 } else { 16 })?;
            classes.push(class);
        }
        let count = c.count(24)?;
        c.skip((4 - (index.len() - c.0.len()) % 4) % 4)?;
        let mut objects = HashMap::with_capacity(count);
        for _ in 0..count {
            let id = c.i64()?;
            let offset = c.i64()? as u64;
            let size = c.i32()? as u32;
            let class = *classes
                .get(c.i32()? as usize)
                .ok_or_else(|| invalid("对象类型索引越界"))?;
            if offset > end - start || u64::from(size) > end - start - offset {
                return Err(invalid("对象超出资源范围"));
            }
            if objects
                .insert(
                    id,
                    Object {
                        class,
                        start: start + offset,
                        size,
                    },
                )
                .is_some()
            {
                return Err(invalid("对象编号重复"));
            }
        }
        let scripts = c.count(12)?;
        c.skip(scripts * 12)?;
        let mut external = Vec::new();
        for _ in 0..c.count(22)? {
            c.cstring()?;
            c.skip(20)?;
            external.push(c.cstring()?.to_owned());
        }
        Ok(Self {
            input,
            objects,
            external,
        })
    }

    pub fn external_id(&self, file: &str) -> Result<i32> {
        self.external
            .iter()
            .position(|f| f == file)
            .map(|i| i as i32 + 1)
            .ok_or_else(|| invalid(format!("资源索引缺少 {file}")))
    }

    pub fn ids(&self, class: i32) -> Vec<i64> {
        let mut ids: Vec<_> = self
            .objects
            .iter()
            .filter(|(_, o)| o.class == class)
            .map(|(&id, o)| (o.start, id))
            .collect();
        ids.sort_unstable();
        ids.into_iter().map(|(_, id)| id).collect()
    }

    fn object(&self, id: i64) -> Result<&Object> {
        self.objects
            .get(&id)
            .ok_or_else(|| invalid(format!("无效的对象引用 {id}")))
    }
    pub fn class(&self, id: i64) -> Result<i32> {
        Ok(self.object(id)?.class)
    }
    /// After binding the requested objects, release the full archive index.
    pub(super) fn keep(&mut self, ids: impl Iterator<Item = i64>) {
        self.objects = ids
            .filter_map(|id| self.objects.remove(&id).map(|obj| (id, obj)))
            .collect();
        self.external.clear();
    }
    pub fn bytes(&mut self, id: i64, expected: i32) -> Result<Vec<u8>> {
        let &Object { class, start, size } = self.object(id)?;
        if class != expected {
            return Err(invalid(format!(
                "对象 {id} 类型不符，应为 {expected}，得到 {class}"
            )));
        }
        self.input.seek(SeekFrom::Start(start))?;
        read(&mut self.input, size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrupt_arrays_are_rejected_before_allocation() {
        for n in [-1, i32::MAX, 1] {
            assert!(Cursor::new(&n.to_le_bytes()).integers().is_err());
        }
        assert!(Cursor::new(&[1, 0, 0, 0, b'x']).string().is_err()); // missing padding
        assert!(Cursor::new(&[1, 0, 0, 0, 0xff, 0, 0, 0]).string().is_err());
        assert!(Cursor::new(&[1, 0, 0, 0, b'x', 0, 0, 0]).string().is_ok());
    }
}
