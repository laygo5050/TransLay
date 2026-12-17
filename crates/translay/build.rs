//! 链接参数。
//!
//! ort 的 Windows 预编译库无条件链接 DirectML.dll 和 d3d12.dll（DirectML 后端用），
//! 但程序只用 CPU 后端。改成延迟加载：只有真的调用到它们时才加载，平时进程里没有这两个 DLL，
//! 启动少加载约 20MB 的映像，便携包也不依赖系统里的 DirectML.dll 版本。

fn main() {
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:DirectML.dll");
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:d3d12.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
}
