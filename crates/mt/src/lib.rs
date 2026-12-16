//! Bergamot 英译中。按需 `LoadLibrary` 加载 `translay_bergamot.dll`。
//!
//! 只在 64 位上和 DLL 的 `size_t` 对齐。

mod postprocess;

pub use postprocess::fix_zh_punct;

use std::ffi::{CString, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCSTR, PCWSTR};

const TB_ABI_VERSION: u32 = 2;
const TB_FLAG_HTML: u32 = 1;
const DLL_NAME: &str = "translay_bergamot.dll";

const _: () = assert!(cfg!(target_pointer_width = "64"));

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type EngineNewFn = unsafe extern "C" fn(
    config_path: *const u8,
    overrides: *const u8,
    workers: usize,
    err: *mut u8,
    err_cap: usize,
) -> *mut c_void;
type EngineFreeFn = unsafe extern "C" fn(engine: *mut c_void);
type TranslateFn = unsafe extern "C" fn(
    engine: *mut c_void,
    texts: *const *const u8,
    lens: *const usize,
    n: usize,
    flags: u32,
    err: *mut u8,
    err_cap: usize,
) -> *mut c_void;
type ResultCountFn = unsafe extern "C" fn(result: *const c_void) -> usize;
type ResultTextFn =
    unsafe extern "C" fn(result: *const c_void, index: usize, len: *mut usize) -> *const u8;
type ResultFreeFn = unsafe extern "C" fn(result: *mut c_void);

/// 错误：包一层字符串，能从 `std::io::Error` 转换。
#[derive(Debug)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Error(value.to_string())
    }
}

impl From<windows::core::Error> for Error {
    fn from(value: windows::core::Error) -> Self {
        Error(value.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// 加载好的 `translay_bergamot.dll`。`Drop` 时 `FreeLibrary`。
pub struct Library {
    module: HMODULE,
    path: PathBuf,
    engine_new: EngineNewFn,
    engine_free: EngineFreeFn,
    translate: TranslateFn,
    result_count: ResultCountFn,
    result_text: ResultTextFn,
    result_free: ResultFreeFn,
}

// SAFETY: 句柄和函数指针在 FreeLibrary 之前不变，这些函数可以从任意线程调用。
// FreeLibrary 只发生在 Drop，那时已经没有 Translator 还拿着这个 DLL。
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Drop for Library {
    fn drop(&mut self) {
        if self.module.is_invalid() {
            return;
        }
        unsafe {
            // SAFETY: module 来自 LoadLibraryW，这里是唯一一次释放。
            let _ = FreeLibrary(self.module);
        }
        self.module = HMODULE::default();
    }
}

impl Library {
    /// `path` 为 `Some` 时只加载它；为 `None` 时依次找当前 exe 所在目录、
    /// 编译时的 `concat!(CARGO_MANIFEST_DIR, "/../../deps/bin")`。
    /// 加载前先确认 CPU 有 AVX2，加载后核对 `tb_abi_version()`。
    pub fn load(path: Option<&Path>) -> Result<Arc<Library>> {
        if !std::is_x86_feature_detected!("avx2") {
            return Err(Error(
                "CPU 不支持 AVX2，不能加载 translay_bergamot.dll".into(),
            ));
        }
        let path = match path {
            Some(p) => full_path(p)?,
            None => find_dll()?,
        };
        let module = load_module(&path)?;
        // 符号没找齐或 ABI 不对时释放 DLL。成功则把所有权交给 Library。
        let guard = ModuleGuard(module);
        let engine_new = symbol::<EngineNewFn>(guard.0, "tb_engine_new")?;
        let engine_free = symbol::<EngineFreeFn>(guard.0, "tb_engine_free")?;
        let translate = symbol::<TranslateFn>(guard.0, "tb_translate")?;
        let result_count = symbol::<ResultCountFn>(guard.0, "tb_result_count")?;
        let result_text = symbol::<ResultTextFn>(guard.0, "tb_result_text")?;
        let result_free = symbol::<ResultFreeFn>(guard.0, "tb_result_free")?;
        let abi_version = symbol::<AbiVersionFn>(guard.0, "tb_abi_version")?;
        let version = unsafe {
            // SAFETY: tb_abi_version 没有参数。
            (abi_version)()
        };
        if version != TB_ABI_VERSION {
            return Err(Error(format!(
                "translay_bergamot.dll 的 ABI 版本是 {version}，需要 {TB_ABI_VERSION}"
            )));
        }
        let module = guard.into_inner();
        Ok(Arc::new(Library {
            module,
            path,
            engine_new,
            engine_free,
            translate,
            result_count,
            result_text,
            result_free,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 一个翻译引擎（一个模型 + 若干 worker）。`Drop` 时 `tb_engine_free`。
pub struct Translator {
    lib: Arc<Library>,
    engine: *mut c_void,
}

// SAFETY: 头文件保证 tb_translate 可以从任意线程调用，多个调用可以同时进行。
// 引擎指针在 tb_engine_free 之前不变；DLL 由 Arc<Library> 保活到引擎释放之后。
unsafe impl Send for Translator {}
unsafe impl Sync for Translator {}

impl Drop for Translator {
    fn drop(&mut self) {
        if self.engine.is_null() {
            return;
        }
        unsafe {
            // SAFETY: 调用方保证此时没有进行中的 tb_translate。engine 只释放这一次。
            (self.lib.engine_free)(self.engine);
        }
        self.engine = std::ptr::null_mut();
    }
}

impl Translator {
    /// `config` 是模型目录里的 `config.yml`。`overrides` 覆盖其中的键，例如
    /// `"mini-batch-words: 256"`。`workers` 至少为 1。
    ///
    /// 会读入模型并按顺序为每个 worker 建好计算图：i5-13400 的大核上约 100ms 加每个 worker 约 80ms，
    /// 每个 worker 约占 130MB 物理内存。
    ///
    /// 一个进程同一时刻只能有一个 `Translator`（上游的日志器是全局的），前一个 drop 之前再创建会返回错误。
    ///
    /// 配置路径转成 UTF-8 交给 DLL，路径里可以有中文。
    pub fn new(
        lib: &Arc<Library>,
        config: &Path,
        overrides: Option<&str>,
        workers: usize,
    ) -> Result<Translator> {
        if workers == 0 {
            return Err(Error("workers 至少为 1".into()));
        }
        let config = utf8_z(
            config
                .to_str()
                .ok_or_else(|| Error("配置路径不是 UTF-8".into()))?,
        )?;
        let overrides_buf = match overrides {
            Some(text) => Some(utf8_z(text)?),
            None => None,
        };
        let overrides_ptr = overrides_buf
            .as_ref()
            .map_or(std::ptr::null(), |buf| buf.as_ptr());
        let mut err = [0u8; 1024];
        let engine = unsafe {
            // SAFETY: config、overrides 以 0 结尾且在调用期间有效；err 有 1024 字节。
            (lib.engine_new)(
                config.as_ptr(),
                overrides_ptr,
                workers,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if engine.is_null() {
            return Err(Error(decode_err(&err)));
        }
        Ok(Translator {
            lib: Arc::clone(lib),
            engine,
        })
    }

    /// 每段一个结果，顺序和输入一致。`html` 为 true 时传 `TB_FLAG_HTML`。
    pub fn translate(&self, texts: &[&str], html: bool) -> Result<Vec<String>> {
        let ptrs: Vec<*const u8> = texts.iter().map(|s| s.as_ptr()).collect();
        let lens: Vec<usize> = texts.iter().map(|s| s.len()).collect();
        let mut err = [0u8; 1024];
        let flags = if html { TB_FLAG_HTML } else { 0 };
        let texts_ptr = if texts.is_empty() {
            std::ptr::null()
        } else {
            ptrs.as_ptr()
        };
        let lens_ptr = if lens.is_empty() {
            std::ptr::null()
        } else {
            lens.as_ptr()
        };
        let raw = unsafe {
            // SAFETY: engine 有效。texts_ptr / lens_ptr 在 n 为 0 时是空指针，
            // 否则指向与 texts 等长、且在调用期间有效的数组。err 有 1024 字节。
            (self.lib.translate)(
                self.engine,
                texts_ptr,
                lens_ptr,
                texts.len(),
                flags,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if raw.is_null() {
            return Err(Error(decode_err(&err)));
        }
        let guard = ResultGuard {
            free: self.lib.result_free,
            ptr: raw,
        };
        let n = unsafe {
            // SAFETY: raw 是 tb_translate 刚返回的结果，还没释放。
            (self.lib.result_count)(guard.ptr)
        };
        if n != texts.len() {
            return Err(Error(format!("结果段数 {n} 和输入 {} 不一致", texts.len())));
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let mut len = 0usize;
            let p = unsafe {
                // SAFETY: i < 段数。len 可写。返回的指针在释放前有效。
                (self.lib.result_text)(guard.ptr, i, &mut len)
            };
            if p.is_null() {
                return Err(Error(format!("第 {i} 段译文指针是空的")));
            }
            let bytes = unsafe {
                // SAFETY: p 指向 len 个字节，释放前一直有效。空串时 len 为 0。
                std::slice::from_raw_parts(p, len)
            }
            .to_vec();
            let text = String::from_utf8(bytes)
                .map_err(|e| Error(format!("第 {i} 段译文不是 UTF-8: {e}")))?;
            out.push(text);
        }
        drop(guard);
        Ok(out)
    }
}

struct ModuleGuard(HMODULE);

impl Drop for ModuleGuard {
    fn drop(&mut self) {
        if self.0.is_invalid() {
            return;
        }
        unsafe {
            // SAFETY: 句柄来自 LoadLibraryW，还没交给 Library。
            let _ = FreeLibrary(self.0);
        }
    }
}

impl ModuleGuard {
    fn into_inner(self) -> HMODULE {
        let module = self.0;
        std::mem::forget(self);
        module
    }
}

struct ResultGuard {
    free: ResultFreeFn,
    ptr: *mut c_void,
}

impl Drop for ResultGuard {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        unsafe {
            // SAFETY: ptr 由 tb_translate 返回，这里是唯一一次 tb_result_free。
            (self.free)(self.ptr);
        }
        self.ptr = std::ptr::null_mut();
    }
}

fn find_dll() -> Result<PathBuf> {
    let mut tried = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(DLL_NAME);
        if candidate.is_file() {
            return full_path(&candidate);
        }
        tried.push(candidate);
    }
    let dev = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deps/bin/translay_bergamot.dll"
    ));
    if dev.is_file() {
        return full_path(&dev);
    }
    tried.push(dev);
    let list = tried
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("；");
    Err(Error(format!("找不到 {DLL_NAME}，试过 {list}")))
}

fn full_path(path: &Path) -> Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if abs.exists() {
        Ok(abs.canonicalize()?)
    } else {
        Ok(abs)
    }
}

fn load_module(path: &Path) -> Result<HMODULE> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        // SAFETY: wide 以 0 结尾，内容是路径的 UTF-16。
        LoadLibraryW(PCWSTR(wide.as_ptr())).map_err(Error::from)
    }
}

fn symbol<T>(module: HMODULE, name: &str) -> Result<T> {
    const {
        assert!(std::mem::size_of::<T>() == std::mem::size_of::<usize>());
    }
    let c_name = CString::new(name).map_err(|e| Error(e.to_string()))?;
    let found = unsafe {
        // SAFETY: module 是已加载的 DLL，name 以 0 结尾。
        GetProcAddress(module, PCSTR(c_name.as_ptr().cast()))
    };
    let Some(found) = found else {
        return Err(Error(format!("DLL 里没有 {name}")));
    };
    Ok(unsafe {
        // SAFETY: x64 上 extern "system" 和 extern "C" 的调用约定相同。
        // T 是该导出函数的真实签名，宽度和函数指针一致。
        std::mem::transmute_copy(&found)
    })
}

fn utf8_z(text: &str) -> Result<Vec<u8>> {
    if text.as_bytes().contains(&0) {
        return Err(Error("字符串含有空字节".into()));
    }
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    Ok(bytes)
}

fn decode_err(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}
