// release 构建没有控制台窗口；debug 构建保留控制台，方便看日志
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! TransLay：Windows 截图翻译工具。架构见 docs/ARCHITECTURE.md。

mod app;
mod capture;
mod clipboard;
mod hotkey;
mod overlay;
mod tray;

fn main() {
    if let Err(e) = app::run() {
        app::fatal(&format!("TransLay 启动失败：{e}"));
        std::process::exit(1);
    }
}
