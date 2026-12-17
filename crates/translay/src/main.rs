// release 构建没有控制台窗口；debug 构建保留控制台，方便看日志
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! TransLay：Windows 截图翻译工具。架构见 docs/ARCHITECTURE.md。

mod annot;
mod app;
mod board;
mod capture;
mod clipboard;
mod gfx;
mod google;
mod hotkey;
mod layout;
mod mem;
mod overlay;
mod paint;
mod para;
mod pin;
mod toolbar;
mod tray;
mod vocab;
mod worker;

fn main() {
    redirect_log();
    if let Err(e) = app::run() {
        app::fatal(&format!("TransLay 启动失败：{e}"));
        std::process::exit(1);
    }
}

/// 环境变量 TRANSLAY_LOG 指向一个文件时，把日志（stderr）追加写进去。
/// release 版没有控制台，测速和排查问题时靠它。
fn redirect_log() {
    use std::os::windows::io::IntoRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};

    let Some(path) = std::env::var_os("TRANSLAY_LOG") else {
        return;
    };
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        // 句柄交给系统当 stderr 用，进程退出前一直有效
        Ok(file) => unsafe {
            let _ = SetStdHandle(STD_ERROR_HANDLE, HANDLE(file.into_raw_handle()));
        },
        Err(e) => eprintln!("[app] cannot open log file: {e}"),
    }
}
