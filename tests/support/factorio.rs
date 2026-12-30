//! 从仓库内的游戏导出文件加载原型。每个测试进程只构建一次原版目录。

use metatorio_data::{dump, store::PrototypeStore};
use std::{path::Path, sync::LazyLock};

pub static VANILLA: LazyLock<PrototypeStore> = LazyLock::new(|| load("data-raw-dump.json").store);

pub fn load(file: &str) -> dump::Parsed {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets")
        .join(file);
    let raw = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", path.display()));
    dump::parse(&raw).unwrap_or_else(|error| panic!("加载 {} 失败: {error}", path.display()))
}
