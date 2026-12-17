//! 进程内存：写日志用的读数，以及深度休眠时把堆里空出来的页还给系统。

use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapCompact};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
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

/// 合并进程堆里的空闲块，把整页空着的部分还给系统。释放了大量小对象之后调用。
pub fn compact_heap() {
    // SAFETY: GetProcessHeap 返回本进程的默认堆，HeapCompact 对它是安全的，失败只是返回 0。
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            HeapCompact(heap, HEAP_FLAGS(0));
        }
    }
}
