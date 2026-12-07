//! The few Windows calls the tools need that the standard library has no wrapper for: local time,
//! a process by id, and a capture of a window's client area.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::c_void;

type HANDLE = *mut c_void;
pub type HWND = *mut c_void;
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
    fn GetLastError() -> u32;
    fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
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
    fn ReadProcessMemory(h: HANDLE, address: *const c_void, buffer: *mut c_void, size: usize, read: *mut usize) -> i32;
    fn VirtualQueryEx(h: HANDLE, address: *const c_void, info: *mut c_void, length: usize) -> usize;
    fn WriteProcessMemory(
        h: HANDLE,
        address: *mut c_void,
        buffer: *const c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
    fn ResumeThread(h: HANDLE) -> u32;
    fn CreateProcessW(
        application: *const u16,
        command_line: *mut u16,
        process_attributes: *const c_void,
        thread_attributes: *const c_void,
        inherit_handles: i32,
        flags: u32,
        environment: *const c_void,
        current_directory: *const u16,
        startup: *const STARTUPINFOW,
        info: *mut PROCESS_INFORMATION,
    ) -> i32;
}

#[repr(C)]
struct STARTUPINFOW {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    x_size: u32,
    y_size: u32,
    x_count_chars: u32,
    y_count_chars: u32,
    fill_attribute: u32,
    flags: u32,
    show_window: u16,
    reserved2_size: u16,
    reserved2: *mut u8,
    std_input: HANDLE,
    std_output: HANDLE,
    std_error: HANDLE,
}

#[repr(C)]
struct PROCESS_INFORMATION {
    process: HANDLE,
    thread: HANDLE,
    process_id: u32,
    thread_id: u32,
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain([0]).collect()
}

/// One argument quoted the way the C runtime splits a command line.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0B', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// Starts `exe` on its own: no console, and no handle of this process. The standard library starts
/// a child with every inheritable handle, and the ones this process holds include the output pipe
/// of whoever ran it (through cargo, which makes inheritable copies): a game started so keeps that
/// pipe open, and the caller reading it waits until the game exits. `env` is added to this
/// process's environment. `before_run` gets the id while the game is still suspended. Returns the
/// process id and the game, by the handle CreateProcessW gave (full access): nothing to open
/// again, so nothing that can fail to.
pub fn start_detached(
    exe: &std::path::Path,
    args: &[String],
    dir: &std::path::Path,
    env: &[(String, std::ffi::OsString)],
    before_run: impl FnOnce(u32),
) -> Result<(u32, Process), String> {
    const CREATE_SUSPENDED: u32 = 0x4;
    const DETACHED_PROCESS: u32 = 0x8;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x400;
    let mut line: Vec<u16> = {
        let mut s = quote_arg(&exe.to_string_lossy());
        for a in args {
            s.push(' ');
            s.push_str(&quote_arg(a));
        }
        wide(s.as_ref())
    };
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(k, _)| !env.iter().any(|(e, _)| k.to_string_lossy().eq_ignore_ascii_case(e)))
        .chain(env.iter().map(|(k, v)| (k.into(), v.clone())))
        .collect();
    // The block is sorted by name, case aside.
    vars.sort_by_key(|(k, _)| k.to_string_lossy().to_uppercase());
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in &vars {
        let mut entry = k.clone();
        entry.push("=");
        entry.push(v);
        block.extend(wide(&entry));
    }
    block.push(0);
    if vars.is_empty() {
        block.push(0); // an empty block still ends with two nulls
    }
    let application = wide(exe.as_os_str());
    let directory = wide(dir.as_os_str());
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        reserved: std::ptr::null_mut(),
        desktop: std::ptr::null_mut(),
        title: std::ptr::null_mut(),
        x: 0,
        y: 0,
        x_size: 0,
        y_size: 0,
        x_count_chars: 0,
        y_count_chars: 0,
        fill_attribute: 0,
        flags: 0,
        show_window: 0,
        reserved2_size: 0,
        reserved2: std::ptr::null_mut(),
        std_input: std::ptr::null_mut(),
        std_output: std::ptr::null_mut(),
        std_error: std::ptr::null_mut(),
    };
    let mut info = PROCESS_INFORMATION {
        process: std::ptr::null_mut(),
        thread: std::ptr::null_mut(),
        process_id: 0,
        thread_id: 0,
    };
    let ok = unsafe {
        CreateProcessW(
            application.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_SUSPENDED | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT,
            block.as_ptr().cast(),
            directory.as_ptr(),
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(format!("{}: {}", exe.display(), std::io::Error::last_os_error()));
    }
    let game = Process(info.process);
    unsafe {
        // Created suspended: the caller records it (a console stop can then find it) before it runs.
        before_run(info.process_id);
        let resumed = ResumeThread(info.thread) != u32::MAX;
        CloseHandle(info.thread);
        // A game that never runs is no start: stopped, not left suspended.
        if !resumed {
            let stopped = game.kill();
            return Err(format!(
                "the game could not be resumed after its start ({})",
                if stopped { "it was stopped" } else { "it may still be there, suspended" }
            ));
        }
    }
    Ok((info.process_id, game))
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

// A process handle may be used from any thread (Windows keys it by process, not thread), and every
// use is a query, a memory read or write or a kill, none of which needs the opening thread.
unsafe impl Send for Process {}

const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_VM_OPERATION: u32 = 0x0008;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400; // VirtualQueryEx
const PROCESS_VM_WRITE: u32 = 0x0020;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const STILL_ACTIVE: u32 = 259;

impl Process {
    /// Opened as open() does; or why not: true when no process has that id
    /// (ERROR_INVALID_PARAMETER), false when one may (access refused).
    pub fn open_or_gone(id: u32) -> Result<Process, bool> {
        let h = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        if h.is_null() {
            return Err(unsafe { GetLastError() } == 87);
        }
        Ok(Process(h))
    }

    /// Opened only to read its times: allowed on processes that refuse terminate rights (one
    /// started elevated, from a normal shell).
    pub fn open_query(id: u32) -> Option<Process> {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        (!h.is_null()).then_some(Process(h))
    }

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
        let ok =
            unsafe { WriteProcessMemory(self.0, address as *mut c_void, data.as_ptr().cast(), data.len(), &mut done) };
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

/// The game's picture in its window: the client area cropped to the centred rectangle of the
/// picture's shape (`shape`, its resolution's width and height). A window of another shape
/// (maximized on another display) shows the picture with black bars, and the screen checks read
/// positions in the picture, not in the window.
pub fn capture_frame(h: HWND, shape: (u32, u32)) -> Result<(u32, u32, Vec<u8>), String> {
    let (w, ht, rgb) = capture(h)?;
    if w == 0 || ht == 0 {
        return Ok((w, ht, rgb));
    }
    let (sw, sh) = (shape.0 as u64, shape.1 as u64);
    let (w64, h64) = (w as u64, ht as u64);
    let (fw, fh) = if w64 * sh > h64 * sw {
        (((h64 * sw + sh / 2) / sh) as u32, ht)
    } else {
        (w, ((w64 * sh + sw / 2) / sw) as u32)
    };
    let (fw, fh) = (fw.clamp(1, w), fh.clamp(1, ht));
    if (fw, fh) == (w, ht) {
        return Ok((w, ht, rgb));
    }
    let (x0, y0) = ((w - fw) / 2, (ht - fh) / 2);
    let mut out = Vec::with_capacity((fw * fh * 3) as usize);
    for y in y0..y0 + fh {
        let row = ((y * w + x0) * 3) as usize;
        out.extend_from_slice(&rgb[row..row + (fw * 3) as usize]);
    }
    Ok((fw, fh, out))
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

    #[test]
    fn quotes_arguments_as_the_c_runtime_splits_them() {
        assert_eq!(quote_arg("--hid.drivers=autopilot"), "--hid.drivers=autopilot");
        assert_eq!(quote_arg(r"--title.game_root=C:\a b\game"), r#""--title.game_root=C:\a b\game""#);
        assert_eq!(quote_arg(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(""), r#""""#);
    }
}

/// Calls `handler` when the console is stopped (Ctrl+C, Ctrl+Break, closed, logoff, shutdown). It
/// runs on a thread of its own; its return value says whether the stop is handled.
pub fn on_console_stop(handler: unsafe extern "system" fn(u32) -> i32) -> bool {
    unsafe { SetConsoleCtrlHandler(Some(handler), 1) != 0 }
}
