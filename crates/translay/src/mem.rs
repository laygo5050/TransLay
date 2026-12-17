//! 进程内存：写日志用的读数，以及深度休眠时把堆里空出来的页还给系统。

use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapCompact};
use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;

/// 把当前私有提交、工作集和历史峰值写进日志，`tag` 说明是在哪一步。
pub fn log(tag: &str) {
    let mut c = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: c 是按 cb 声明的大小初始化好的 PROCESS_MEMORY_COUNTERS_EX，
    // 它以 PROCESS_MEMORY_COUNTERS 开头，按 cb 传给系统是文档允许的用法。
    let ok = unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), c.cb).as_bool()
    };
    if !ok {
        return;
    }
    let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
    eprintln!(
        "[mem] {tag}: private {:.1} MB, working set {:.1} MB (peak private {:.1}, peak ws {:.1})",
        mb(c.PrivateUsage),
        mb(c.WorkingSetSize),
        mb(c.PeakPagefileUsage),
        mb(c.PeakWorkingSetSize)
    );
}

/// 把工作集整个交还给系统：页面移到系统的备用列表，物理内存可以给别的程序用，
/// 再用到时软缺页取回（页还在备用列表里时是微秒级）。
///
/// 遮罩休眠、模型也释放之后调用。这时还占着的私有内存主要是 ONNX Runtime 第一次建会话时
/// 生成的全局表（算子定义、内核注册表，约 9MB，进程内释放不掉）和夹在它们中间的堆碎片，
/// 之后基本不会再碰，换出去不影响什么。正在用的时候不要调，会让下一次弹出和翻译变慢。
pub fn trim_working_set() {
    // SAFETY: 对本进程的伪句柄调用，失败只是返回 FALSE。
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// 合并进程堆里的空闲块，把整页空着的部分还给系统。释放了大量小对象之后调用。
pub fn compact_heap() {
    // SAFETY: GetProcessHeap 返回本进程的默认堆，HeapCompact 对它是安全的，失败只是返回 0。
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            HeapCompact(heap, HEAP_FLAGS(0));
        }
    }
}
