//! 只提取部分表或校验来源标识时，保留导出文件的原始字节。

use std::path::Path;

pub fn read(file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets")
        .join(file);
    std::fs::read(&path).unwrap_or_else(|error| panic!("读取 {} 失败: {error}", path.display()))
}
