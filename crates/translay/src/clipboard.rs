//! 剪贴板。待任务 0002 实现。

use windows::Win32::Foundation::{E_NOTIMPL, HWND};
use windows::core::Result;

use crate::capture::Image;

/// 把图像放上剪贴板，替换剪贴板原有内容。`owner` 是打开剪贴板时用的窗口。
pub fn copy_image(_owner: HWND, _img: &Image) -> Result<()> {
    Err(E_NOTIMPL.into())
}
