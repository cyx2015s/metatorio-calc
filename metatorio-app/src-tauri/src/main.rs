#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 游戏文档窗口可独立构建。完整产品还提供工程编辑器和 MCP 服务。
use clap::Parser;

use metatorio_app_lib::{
    launch::{Cli, validate},
    run,
};

fn main() {
    let cli = Cli::parse();
    if let Err(message) = validate(&cli) {
        eprintln!("参数错误：{message}");
        std::process::exit(2);
    }
    if let Err(message) = run(cli) {
        eprintln!("无法打开游戏文档窗口：{message}");
        std::process::exit(2);
    }
}
