//! 注册到 ORT Environment 的 CPU 内存池，按请求的大小扩容（kSameAsRequested）。
//!
//! 会话自己建的 CPU 内存池按 2 的幂扩容：整屏检测要放下几个很大的中间张量，池子一路翻倍，
//! 最后比实际要用的多出将近一倍。ort 没给 CPU 执行器暴露扩容策略，只能用 C API 建一个池子
//! 注册到 Environment，再让会话打开 `session.use_env_allocators` 用它。
//!
//! 池子挂在 Environment 上，而 Environment 建了就一直留在进程里，所以要自己管池子的生死：
//! 第一个用它的 [`crate::Engine`] 建时注册，最后一个释放时注销。会话各自也持有池子的引用，
//! 注销后等会话都释放了池子才析构，里面的内存这时还给系统。

use std::ffi::CStr;
use std::sync::{Mutex, PoisonError};

use ort::AsPointer;
use ort::environment::Environment;
use ort::memory::{AllocationDevice, AllocatorType, MemoryInfo, MemoryType};

use crate::error::lift;
use crate::{Error, Result};

/// 正在用池子的 Engine 个数
static USERS: Mutex<usize> = Mutex::new(0);

/// 持有期间 Environment 上注册着按需扩容的 CPU 内存池。
pub(crate) struct EnvArena {
    env: Environment,
}

impl EnvArena {
    pub(crate) fn acquire(env: &Environment) -> Result<EnvArena> {
        let mut users = USERS.lock().unwrap_or_else(PoisonError::into_inner);
        if *users == 0 {
            register(env)?;
        }
        *users += 1;
        Ok(EnvArena { env: env.clone() })
    }
}

impl Drop for EnvArena {
    fn drop(&mut self) {
        let mut users = USERS.lock().unwrap_or_else(PoisonError::into_inner);
        *users -= 1;
        if *users == 0
            && let Err(e) = unregister(&self.env)
        {
            eprintln!("ocr: 注销 CPU 内存池失败：{e}");
        }
    }
}

fn cpu_arena_info() -> Result<MemoryInfo<'static>> {
    lift(MemoryInfo::new(
        AllocationDevice::CPU,
        0,
        AllocatorType::Arena,
        MemoryType::Default,
    ))
}

fn register(env: &Environment) -> Result<()> {
    let api = ort::api();
    // 1 = kSameAsRequested。其余各项用默认值（首块 1MB）。
    let keys = [c"arena_extend_strategy".as_ptr()];
    let values = [1usize];
    let mut cfg = std::ptr::null_mut();
    // SAFETY: keys 和 values 长度一致、在调用期间有效；cfg 由 ORT 写入。
    unsafe {
        check((api.CreateArenaCfgV2)(
            keys.as_ptr(),
            values.as_ptr(),
            keys.len(),
            &mut cfg,
        ))?;
    }
    let info = cpu_arena_info();
    let result = info.and_then(|info| {
        // SAFETY: env 和 info 是有效的 ORT 对象，cfg 是上面刚建好的；
        // ORT 只读 cfg 里的设置，不接管它。
        unsafe {
            check((api.CreateAndRegisterAllocator)(
                env.ptr().cast_mut(),
                info.ptr(),
                cfg,
            ))
        }
    });
    // SAFETY: cfg 是 CreateArenaCfgV2 建的，只释放这一次。
    unsafe { (api.ReleaseArenaCfg)(cfg) };
    result
}

fn unregister(env: &Environment) -> Result<()> {
    let info = cpu_arena_info()?;
    // SAFETY: env 和 info 是有效的 ORT 对象；info 和注册时用的是同一种内存。
    unsafe {
        check((ort::api().UnregisterAllocator)(
            env.ptr().cast_mut(),
            info.ptr(),
        ))
    }
}

/// 把 ORT 的状态转成错误并释放它。
///
/// # Safety
/// `status` 必须是 ORT C API 刚返回的状态，之后不再使用。
unsafe fn check(status: ort::sys::OrtStatusPtr) -> Result<()> {
    if status.0.is_null() {
        return Ok(());
    }
    let api = ort::api();
    // SAFETY: status 非空，GetErrorMessage 返回的字符串在 ReleaseStatus 之前有效。
    let message = unsafe {
        let text = CStr::from_ptr((api.GetErrorMessage)(status.0))
            .to_string_lossy()
            .into_owned();
        (api.ReleaseStatus)(status.0);
        text
    };
    Err(Error(message))
}
