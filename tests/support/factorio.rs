//! 从仓库内的游戏导出文件加载原型。每个测试进程只构建一次原版目录。

use metatorio_data::{dump, store::PrototypeStore};
use std::sync::LazyLock;

#[path = "dump_bytes.rs"]
mod dump_bytes;
pub use dump_bytes::read;

pub static VANILLA: LazyLock<PrototypeStore> = LazyLock::new(|| load("data-raw-dump.json").store);

pub fn load(file: &str) -> dump::Parsed {
    dump::parse(&read(file)).unwrap_or_else(|error| panic!("加载 {file} 失败: {error}"))
}
