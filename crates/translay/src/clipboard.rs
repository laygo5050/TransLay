//! 把图像以 CF_DIB 放上剪贴板，替换原有内容。

use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_SUCCESS, GetLastError, GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::core::{Error, Result};

use crate::capture::Image;

/// 把图像放上剪贴板。`owner` 是打开剪贴板时用的窗口。
pub fn copy_image(owner: HWND, img: &Image) -> Result<()> {
    let dib = build_dib(img);
    let mut clip = ClipboardLock::open(owner)?;
    let result = set_clipboard_bytes(u32::from(CF_DIB.0), &dib);
    result.and(clip.close())
}

/// 把文字以 CF_UNICODETEXT 放上剪贴板。换行统一成 `\r\n`，以 0 结尾。
pub fn copy_text(owner: HWND, text: &str) -> Result<()> {
    let bytes = encode_cf_unicodetext(text);
    let mut clip = ClipboardLock::open(owner)?;
    let result = set_clipboard_bytes(u32::from(CF_UNICODETEXT.0), &bytes);
    result.and(clip.close())
}

/// `Image`（自上而下 BGRA）转成自下而上的 CF_DIB 字节。不碰剪贴板。
fn build_dib(img: &Image) -> Vec<u8> {
    let header_len = size_of::<BITMAPINFOHEADER>();
    let row_bytes = img.width as usize * 4;
    let image_bytes = row_bytes * img.height as usize;
    debug_assert!(img.data.len() >= image_bytes);
    let mut buf = vec![0u8; header_len + image_bytes];
    // biHeight 用正数：DIB 第一行是图像的最后一行。负高度很多程序处理不好。
    let header = BITMAPINFOHEADER {
        biSize: header_len as u32,
        biWidth: img.width as i32,
        biHeight: img.height as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: image_bytes as u32,
        ..Default::default()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            std::ptr::from_ref(&header).cast::<u8>(),
            buf.as_mut_ptr(),
            header_len,
        );
    }
    let height = img.height as usize;
    for y in 0..height {
        let src = (height - 1 - y) * row_bytes;
        let dst = header_len + y * row_bytes;
        buf[dst..dst + row_bytes].copy_from_slice(&img.data[src..src + row_bytes]);
    }
    buf
}

/// 打开成功后，Drop 或 close 都会 CloseClipboard，避免把剪贴板一直占着。
struct ClipboardLock {
    open: bool,
}

impl ClipboardLock {
    fn open(owner: HWND) -> Result<Self> {
        // 别的程序可能正占着剪贴板，最多试 10 次，两次之间隔 10ms。
        let mut last = None;
        for attempt in 0..10 {
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(Self { open: true }),
                Err(e) => {
                    last = Some(e);
                    if attempt + 1 < 10 {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        }
        Err(last.unwrap_or_else(Error::from_thread))
    }

    fn close(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.open = false;
        unsafe { CloseClipboard() }
    }
}

impl Drop for ClipboardLock {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// `&str` 转成剪贴板用的 UTF-16 字节：换行是 `\r\n`，末尾一个 0。
fn encode_cf_unicodetext(text: &str) -> Vec<u8> {
    let mut units = Vec::with_capacity(text.len() + 1);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                units.push(u16::from(b'\r'));
                units.push(u16::from(b'\n'));
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' => {
                units.push(u16::from(b'\r'));
                units.push(u16::from(b'\n'));
            }
            other => {
                let mut buf = [0u16; 2];
                for unit in other.encode_utf16(&mut buf) {
                    units.push(*unit);
                }
            }
        }
    }
    units.push(0);
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<()> {
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let ptr = GlobalLock(mem);
        if ptr.is_null() {
            return free_err(mem, Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        // 锁计数回到 0 时 GlobalUnlock 返回 FALSE，并把 LastError 设成 0，这是成功。
        // windows crate 把 FALSE 当成 Err，所以成功与否要再看 LastError。
        if GlobalUnlock(mem).is_err() && GetLastError() != ERROR_SUCCESS {
            return free_err(mem, Error::from_thread());
        }
        if let Err(e) = EmptyClipboard() {
            return free_err(mem, e);
        }
        // 成功后内存归系统，不能再 GlobalFree。
        if let Err(e) = SetClipboardData(format, Some(HANDLE(mem.0))) {
            return free_err(mem, e);
        }
        Ok(())
    }
}

fn free_err(mem: HGLOBAL, err: Error) -> Result<()> {
    unsafe {
        let _ = GlobalFree(Some(mem));
    }
    Err(err)
}

#[cfg(test)]
mod tests {
    use super::build_dib;
    use crate::capture::Image;
    use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER};

    #[test]
    fn build_dib_bottom_up_32bpp() {
        // 2×2，四个像素颜色各不相同。第一行红/绿，第二行蓝/白。
        let img = Image {
            width: 2,
            height: 2,
            data: vec![
                1, 0, 0, 255, // 第 1 行左
                0, 2, 0, 255, // 第 1 行右
                0, 0, 3, 255, // 第 2 行左
                4, 5, 6, 255, // 第 2 行右
            ],
        };
        let dib = build_dib(&img);
        assert_eq!(dib.len(), 56);
        let header: BITMAPINFOHEADER = unsafe { std::ptr::read_unaligned(dib.as_ptr().cast()) };
        assert_eq!(header.biSize, 40);
        assert_eq!(header.biWidth, 2);
        assert_eq!(header.biHeight, 2);
        assert_eq!(header.biPlanes, 1);
        assert_eq!(header.biBitCount, 32);
        assert_eq!(header.biCompression, BI_RGB.0);
        assert_eq!(header.biSizeImage, 16);
        // 正高度是自下而上：DIB 的第一行是图像的第二行。
        assert_eq!(&dib[40..48], &[0, 0, 3, 255, 4, 5, 6, 255]);
        assert_eq!(&dib[48..56], &[1, 0, 0, 255, 0, 2, 0, 255]);
    }

    #[test]
    fn unicode_text_uses_crlf_and_nul() {
        let bytes = super::encode_cf_unicodetext("A\nB\r\nC\rD");
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        assert_eq!(
            units,
            vec![
                u16::from(b'A'),
                u16::from(b'\r'),
                u16::from(b'\n'),
                u16::from(b'B'),
                u16::from(b'\r'),
                u16::from(b'\n'),
                u16::from(b'C'),
                u16::from(b'\r'),
                u16::from(b'\n'),
                u16::from(b'D'),
                0,
            ]
        );
        let zh = super::encode_cf_unicodetext("你好");
        let units: Vec<u16> = zh
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        assert_eq!(units, vec!['你' as u16, '好' as u16, 0]);
    }
}
