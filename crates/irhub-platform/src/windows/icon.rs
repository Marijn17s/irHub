use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW,
    HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    SHDefExtractIconW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

use super::wide;
use crate::RgbaImage;

/// COM for the current thread, released when the thread ends. The shell's icon calls need it: some file types get their icon from a shell extension, which is a COM object
struct ComApartment {
    initialized: bool,
}

impl ComApartment {
    fn new() -> Self {
        // SAFETY: no reserved pointer is passed; a successful call is paired with CoUninitialize in Drop on the same thread
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        // S_FALSE (already initialized) also needs a CoUninitialize; RPC_E_CHANGED_MODE (a multithreaded apartment) doesn't
        Self {
            initialized: hr.is_ok(),
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: balances the successful CoInitializeEx made on this thread
            unsafe { CoUninitialize() };
        }
    }
}

thread_local! {
    static COM: ComApartment = ComApartment::new();
}

/// The icon Windows shows for `path` at `size` px
pub fn file_icon(path: &str, size: u32) -> Option<RgbaImage> {
    COM.with(|_| ());
    let path_w = wide(path);
    let mut icon = HICON::default();
    // SAFETY: `path_w` is a NUL-terminated buffer that outlives the calls, the out-pointers are locals and `icon` is destroyed once after its last use
    unsafe {
        let hr = SHDefExtractIconW(PCWSTR(path_w.as_ptr()), 0, 0, Some(&mut icon), None, size);
        if hr.is_err() || icon.is_invalid() {
            let mut info = SHFILEINFOW::default();
            let ok = SHGetFileInfoW(
                PCWSTR(path_w.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut info),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            );
            if ok == 0 || info.hIcon.is_invalid() {
                return None;
            }
            icon = info.hIcon;
        }
        let image = icon_to_rgba(icon);
        let _ = DestroyIcon(icon);
        image
    }
}

/// Convert a bitmap to a vector of 32 bit BGRA pixels
unsafe fn bitmap_bits(bitmap: HBITMAP, width: i32, height: i32) -> Option<Vec<u8>> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = vec![0u8; (width * height * 4) as usize];
    // SAFETY: `bits` holds exactly the `height` rows of 32-bit pixels that `info` asks GetDIBits to write and the screen DC is released after use
    unsafe {
        let dc = GetDC(None);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            Some(bits.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        (lines == height).then_some(bits)
    }
}

/// Convert an icon to an RGBA image
unsafe fn icon_to_rgba(icon: HICON) -> Option<RgbaImage> {
    let mut info = ICONINFO::default();
    // SAFETY: callers pass a valid icon and `info` is a local
    unsafe { GetIconInfo(icon, &mut info).ok()? };
    let color = info.hbmColor;
    let mask = info.hbmMask;
    let result = (|| {
        let mut bm = BITMAP::default();
        // SAFETY: `color` is the bitmap GetIconInfo returned and `bm` is a local of the size passed
        let got = unsafe {
            GetObjectW(
                HGDIOBJ(color.0),
                size_of::<BITMAP>() as i32,
                Some((&mut bm as *mut BITMAP).cast()),
            )
        };
        if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        // SAFETY: `color` is a valid bitmap of `w` by `h` pixels
        let mut pixels = unsafe { bitmap_bits(color, w, h)? };
        // Icons without an alpha channel use the AND mask for transparency
        if pixels.chunks_exact(4).all(|p| p[3] == 0) {
            // SAFETY: a color icon's mask is a valid bitmap of the same size
            let mask_bits = unsafe { bitmap_bits(mask, w, h) };
            for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
                let transparent = mask_bits.as_ref().is_some_and(|m| m[i * 4] != 0);
                p[3] = if transparent { 0 } else { 255 };
            }
        }
        for p in pixels.chunks_exact_mut(4) {
            p.swap(0, 2); // BGRA to RGBA
        }
        Some(RgbaImage {
            width: w as u32,
            height: h as u32,
            pixels,
        })
    })();
    // SAFETY: GetIconInfo hands both bitmaps to the caller; they're deleted once, after their last use
    unsafe {
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_an_icon_from_an_exe() {
        let exe = std::env::var("WINDIR")
            .map(|w| format!(r"{w}\explorer.exe"))
            .unwrap();
        let icon = file_icon(&exe, 48).expect("explorer has an icon");
        assert!(icon.width >= 32 && icon.height >= 32);
        assert_eq!(icon.pixels.len(), (icon.width * icon.height * 4) as usize);
        assert!(
            icon.pixels.chunks_exact(4).any(|p| p[3] > 0),
            "not fully transparent"
        );
    }
}
