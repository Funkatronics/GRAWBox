//! The few Windows calls the tools need that the standard library has no wrapper for: local time,
//! a process by id, and a capture of a window's client area.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::c_void;

type HANDLE = *mut c_void;
type HWND = *mut c_void;
type HDC = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct SYSTEMTIME {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[repr(C)]
#[derive(Default)]
struct FILETIME {
    low: u32,
    high: u32,
}

#[repr(C)]
#[derive(Default)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct BITMAPINFO {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
    colors: [u32; 1],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(time: *mut SYSTEMTIME);
    fn OpenProcess(access: u32, inherit: i32, id: u32) -> HANDLE;
    fn GetProcessTimes(
        h: HANDLE,
        created: *mut FILETIME,
        exited: *mut FILETIME,
        kernel: *mut FILETIME,
        user: *mut FILETIME,
    ) -> i32;
    fn GetExitCodeProcess(h: HANDLE, code: *mut u32) -> i32;
    fn TerminateProcess(h: HANDLE, code: u32) -> i32;
    fn CloseHandle(h: HANDLE) -> i32;
    fn ReadProcessMemory(h: HANDLE, address: *const c_void, buffer: *mut c_void, size: usize,
                         read: *mut usize) -> i32;
    fn VirtualQueryEx(h: HANDLE, address: *const c_void, info: *mut c_void, length: usize) -> usize;
    fn WriteProcessMemory(h: HANDLE, address: *mut c_void, buffer: *const c_void, size: usize,
                          written: *mut usize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(callback: extern "system" fn(HWND, isize) -> i32, param: isize) -> i32;
    fn GetWindowThreadProcessId(h: HWND, id: *mut u32) -> u32;
    fn IsWindowVisible(h: HWND) -> i32;
    fn GetWindow(h: HWND, command: u32) -> HWND;
    fn GetClientRect(h: HWND, rect: *mut RECT) -> i32;
    fn PrintWindow(h: HWND, dc: HDC, flags: u32) -> i32;
    fn SetThreadDpiAwarenessContext(context: isize) -> isize;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: HDC) -> HDC;
    fn DeleteDC(dc: HDC) -> i32;
    fn CreateDIBSection(
        dc: HDC,
        info: *const BITMAPINFO,
        usage: u32,
        bits: *mut *mut c_void,
        section: HANDLE,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(dc: HDC, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
}

/// Local time as (year, month, day, hour, minute, second, millisecond).
pub fn local_time() -> [u16; 7] {
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) };
    [t.year, t.month, t.day, t.hour, t.minute, t.second, t.milliseconds]
}

/// A process opened by id, closed when dropped.
pub struct Process(HANDLE);

const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_VM_OPERATION: u32 = 0x0008;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400; // VirtualQueryEx
const PROCESS_VM_WRITE: u32 = 0x0020;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const STILL_ACTIVE: u32 = 259;

impl Process {
    pub fn open(id: u32) -> Option<Process> {
        let h = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        (!h.is_null()).then_some(Process(h))
    }

    /// Opened to read its memory, and to write it too with `write` (a game the tools started, so
    /// the same user's).
    pub fn open_memory(id: u32, write: bool) -> Option<Process> {
        let mut access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_QUERY_INFORMATION | PROCESS_VM_READ;
        if write {
            access |= PROCESS_VM_WRITE | PROCESS_VM_OPERATION;
        }
        let h = unsafe { OpenProcess(access, 0, id) };
        (!h.is_null()).then_some(Process(h))
    }

    /// The region of pages around `address` that share a state: (its end, whether it can be read).
    pub fn region(&self, address: u64) -> Option<(u64, bool)> {
        // MEMORY_BASIC_INFORMATION on x64: base 0, size 24, state 32, protect 36 (48 bytes).
        let mut info = [0u64; 6];
        let got = unsafe { VirtualQueryEx(self.0, address as *const c_void, info.as_mut_ptr().cast(), 48) };
        if got == 0 {
            return None;
        }
        let bytes: Vec<u8> = info.iter().flat_map(|w| w.to_le_bytes()).collect();
        let base = u64::from_le_bytes(bytes[0..8].try_into().unwrap_or_default());
        let size = u64::from_le_bytes(bytes[24..32].try_into().unwrap_or_default());
        let state = u32::from_le_bytes(bytes[32..36].try_into().unwrap_or_default());
        let protect = u32::from_le_bytes(bytes[36..40].try_into().unwrap_or_default());
        const MEM_COMMIT: u32 = 0x1000;
        const PAGE_NOACCESS: u32 = 0x1;
        const PAGE_GUARD: u32 = 0x100;
        let readable = state == MEM_COMMIT && protect & (PAGE_NOACCESS | PAGE_GUARD) == 0 && protect != 0;
        Some((base + size, readable))
    }

    /// Reads `buffer.len()` bytes at `address`; false if any of them is not readable.
    pub fn read(&self, address: u64, buffer: &mut [u8]) -> bool {
        let mut done = 0;
        let ok = unsafe {
            ReadProcessMemory(self.0, address as *const c_void, buffer.as_mut_ptr().cast(), buffer.len(), &mut done)
        };
        ok != 0 && done == buffer.len()
    }

    pub fn write(&self, address: u64, data: &[u8]) -> bool {
        let mut done = 0;
        let ok = unsafe {
            WriteProcessMemory(self.0, address as *mut c_void, data.as_ptr().cast(), data.len(), &mut done)
        };
        ok != 0 && done == data.len()
    }

    /// When it started, in 100 ns units since 1601 (UTC): with the id, names one process.
    pub fn start_time(&self) -> Option<u64> {
        let mut t = [FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default()];
        let [a, b, c, d] = &mut t;
        if unsafe { GetProcessTimes(self.0, a, b, c, d) } == 0 {
            return None;
        }
        Some((t[0].high as u64) << 32 | t[0].low as u64)
    }

    pub fn running(&self) -> bool {
        let mut code = 0;
        unsafe { GetExitCodeProcess(self.0, &mut code) != 0 && code == STILL_ACTIVE }
    }

    pub fn kill(&self) -> bool {
        unsafe { TerminateProcess(self.0, 1) != 0 }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// The process's main window as .NET finds it: the first visible window it owns with no owner.
pub fn main_window(id: u32) -> Option<HWND> {
    struct Search {
        id: u32,
        found: HWND,
    }
    extern "system" fn each(h: HWND, param: isize) -> i32 {
        let search = unsafe { &mut *(param as *mut Search) };
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(h, &mut owner) };
        const GW_OWNER: u32 = 4;
        if owner == search.id && unsafe { IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() } {
            search.found = h;
            return 0;
        }
        1
    }
    let mut search = Search { id, found: std::ptr::null_mut() };
    unsafe { EnumWindows(each, &mut search as *mut Search as isize) };
    (!search.found.is_null()).then_some(search.found)
}

/// The window's client area as width, height and RGB rows, drawn by the window itself
/// (PrintWindow), so it works behind other windows.
pub fn capture(h: HWND) -> Result<(u32, u32, Vec<u8>), String> {
    // Per monitor v2: otherwise sizes come back divided by the display scale.
    unsafe { SetThreadDpiAwarenessContext(-4) };
    let mut r = RECT::default();
    if unsafe { GetClientRect(h, &mut r) } == 0 || r.right <= 0 || r.bottom <= 0 {
        return Err("the game has no window to capture".into());
    }
    let (w, ht) = (r.right, r.bottom);
    let info = BITMAPINFO {
        size: 40,
        width: w,
        height: -ht, // top-down rows
        planes: 1,
        bit_count: 32,
        compression: 0,
        size_image: 0,
        x_pels_per_meter: 0,
        y_pels_per_meter: 0,
        clr_used: 0,
        clr_important: 0,
        colors: [0],
    };
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return Err("CreateCompatibleDC failed".into());
        }
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(dc);
            return Err("CreateDIBSection failed".into());
        }
        let old = SelectObject(dc, bitmap);
        // PW_CLIENTONLY | PW_RENDERFULLCONTENT: the client area, including what the GPU drew.
        let drawn = PrintWindow(h, dc, 3) != 0;
        let count = (w * ht) as usize;
        let bgra = std::slice::from_raw_parts(bits as *const u8, count * 4);
        let mut rgb = Vec::with_capacity(count * 3);
        for p in bgra.chunks_exact(4) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
        if !drawn {
            return Err("PrintWindow failed".into());
        }
        Ok((w as u32, ht as u32, rgb))
    }
}

/// An RGB image as a PNG file. Deflate's stored blocks: no compression, but nothing to get wrong.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        c
    })
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    b << 16 | a
}

pub fn png(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]); // 8 bits, RGB
    chunk(b"IHDR", &header);

    // Each row starts with its filter type, 0 (none).
    let row = width as usize * 3;
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgb.chunks_exact(row) {
        raw.push(0);
        raw.extend_from_slice(line);
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, block) in blocks.iter().enumerate() {
        zlib.push((i + 1 == blocks.len()) as u8);
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    chunk(b"IDAT", &zlib);
    chunk(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums() {
        // The standard check values.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn png_layout() {
        let file = png(2, 1, &[255, 0, 0, 0, 0, 255]);
        assert_eq!(&file[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&file[12..16], b"IHDR");
        // Every PNG ends in the same empty IEND chunk.
        assert_eq!(&file[file.len() - 12..], b"\0\0\0\0IEND\xae\x42\x60\x82");
        // One final stored block of 7 bytes: the row's filter byte and its six colour bytes.
        let idat = 8 + 25;
        assert_eq!(&file[idat + 4..idat + 8], b"IDAT");
        assert_eq!(&file[idat + 8..idat + 15], &[0x78, 0x01, 1, 7, 0, 0xF8, 0xFF]);
    }
}
