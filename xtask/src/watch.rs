//! Which game functions write a guest address: the tools attach to the running game as a debugger
//! for a while, put a hardware write breakpoint on the host address the guest address is mapped to,
//! and name each writing instruction by the guest function it belongs to. The program has no debug
//! symbols for that, but the generated code's table of guest functions and their host code (the
//! one indirect calls use) is in its image, and the nearest function start before an instruction is
//! its function.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::time::{Duration, Instant};

type HANDLE = *mut c_void;

/// The x64 CONTEXT, as bytes: only the debug registers and Rip are used, at their fixed offsets.
#[repr(C, align(16))]
struct Context([u8; 0x4D0]);

const CONTEXT_FLAGS: usize = 0x30;
const DR0: usize = 0x48;
const DR6: usize = 0x68;
const DR7: usize = 0x70;
const RIP: usize = 0xF8;
const CONTEXT_AMD64: u32 = 0x0010_0000;
const CONTEXT_CONTROL: u32 = CONTEXT_AMD64 | 0x1;
const CONTEXT_DEBUG_REGISTERS: u32 = CONTEXT_AMD64 | 0x10;

/// DEBUG_EVENT on x64: code, process id, thread id, then the event's union at 16 (176 bytes in all).
#[repr(C, align(8))]
struct DebugEvent([u8; 176]);

impl DebugEvent {
    fn u32_at(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.0[at..at + 4].try_into().unwrap_or_default())
    }
    fn u64_at(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.0[at..at + 8].try_into().unwrap_or_default())
    }
}

const EXCEPTION_DEBUG_EVENT: u32 = 1;
const CREATE_THREAD_DEBUG_EVENT: u32 = 2;
const CREATE_PROCESS_DEBUG_EVENT: u32 = 3;
const EXIT_THREAD_DEBUG_EVENT: u32 = 4;
const EXIT_PROCESS_DEBUG_EVENT: u32 = 5;
const LOAD_DLL_DEBUG_EVENT: u32 = 6;
const EXCEPTION_BREAKPOINT: u32 = 0x8000_0003;
const EXCEPTION_SINGLE_STEP: u32 = 0x8000_0004;
const DBG_CONTINUE: u32 = 0x0001_0002;
const DBG_EXCEPTION_NOT_HANDLED: u32 = 0x8001_0001;
const THREAD_ACCESS: u32 = 0x0008 | 0x0010 | 0x0002 | 0x0040; // get/set context, suspend, query
const TH32CS_SNAPTHREAD: u32 = 0x4;

#[repr(C)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_process_id: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn DebugActiveProcess(id: u32) -> i32;
    fn DebugActiveProcessStop(id: u32) -> i32;
    fn DebugSetProcessKillOnExit(kill: i32) -> i32;
    fn WaitForDebugEvent(event: *mut DebugEvent, milliseconds: u32) -> i32;
    fn ContinueDebugEvent(process: u32, thread: u32, status: u32) -> i32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> HANDLE;
    fn GetThreadContext(thread: HANDLE, context: *mut Context) -> i32;
    fn SetThreadContext(thread: HANDLE, context: *const Context) -> i32;
    fn SuspendThread(thread: HANDLE) -> u32;
    fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    fn ResumeThread(thread: HANDLE) -> u32;
    fn CloseHandle(h: HANDLE) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> HANDLE;
    fn Thread32First(snapshot: HANDLE, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snapshot: HANDLE, entry: *mut ThreadEntry) -> i32;
}

/// MODULEENTRY32W, as bytes: the load address is at 24.
#[repr(C, align(8))]
struct ModuleEntry([u8; 1080]);

#[link(name = "kernel32")]
extern "system" {
    fn Module32FirstW(snapshot: HANDLE, entry: *mut ModuleEntry) -> i32;
}

const TH32CS_SNAPMODULE: u32 = 0x8;

/// Where a process's program (its first module) is loaded.
pub fn program_base(process: u32) -> Option<u64> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, process);
        if snapshot.is_null() || snapshot as isize == -1 {
            return None;
        }
        let mut entry = ModuleEntry([0; 1080]);
        entry.0[..4].copy_from_slice(&1080u32.to_le_bytes());
        let found = Module32FirstW(snapshot, &mut entry) != 0;
        CloseHandle(snapshot);
        found.then(|| u64::from_le_bytes(entry.0[24..32].try_into().unwrap_or_default()))
    }
}

/// The ids of a process's threads.
fn threads(process: u32) -> Vec<u32> {
    let mut found = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot.is_null() || snapshot as isize == -1 {
            return found;
        }
        let mut entry = ThreadEntry { size: std::mem::size_of::<ThreadEntry>() as u32, usage: 0, thread_id: 0,
                                      owner_process_id: 0, base_priority: 0, delta_priority: 0, flags: 0 };
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            if entry.owner_process_id == process {
                found.push(entry.thread_id);
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    found
}

/// Sets (or with 0, clears) breakpoint 0 of a thread: a write of `length` bytes (1, 2, 4 or 8) at
/// `address`. Only called while the process is stopped at a debug event.
fn set_breakpoint(thread: u32, address: u64, length: u64) -> bool {
    unsafe {
        let h = OpenThread(THREAD_ACCESS, 0, thread);
        if h.is_null() {
            // A thread that is gone holds no breakpoint: clearing it is done, arming it isn't.
            return address == 0;
        }
        // Suspended around the change, so a running thread (cleanup outside a debug event) is
        // never changed mid-flight; at a debug event it is already stopped and this costs nothing.
        let suspended = SuspendThread(h) != u32::MAX;
        let mut context = Context([0; 0x4D0]);
        context.0[CONTEXT_FLAGS..CONTEXT_FLAGS + 4].copy_from_slice(&CONTEXT_DEBUG_REGISTERS.to_le_bytes());
        let mut ok = GetThreadContext(h, &mut context) != 0;
        if ok {
            let len_bits = match length { 1 => 0, 2 => 1, 8 => 2, _ => 3 };
            let mut dr7 = u64::from_le_bytes(context.0[DR7..DR7 + 8].try_into().unwrap_or_default());
            dr7 &= !(0b11 | 0b1111 << 16); // breakpoint 0: enable, kind and length
            if address != 0 {
                dr7 |= 1 | 0b01 << 16 | len_bits << 18; // local enable, on writes
            }
            context.0[DR0..DR0 + 8].copy_from_slice(&address.to_le_bytes());
            context.0[DR6..DR6 + 8].copy_from_slice(&0u64.to_le_bytes());
            context.0[DR7..DR7 + 8].copy_from_slice(&dr7.to_le_bytes());
            ok = SetThreadContext(h, &context) != 0;
        }
        if suspended {
            ResumeThread(h);
        }
        CloseHandle(h);
        ok && suspended
    }
}

fn rip(thread: u32) -> Option<u64> {
    unsafe {
        let h = OpenThread(THREAD_ACCESS, 0, thread);
        if h.is_null() {
            return None;
        }
        let mut context = Context([0; 0x4D0]);
        context.0[CONTEXT_FLAGS..CONTEXT_FLAGS + 4].copy_from_slice(&CONTEXT_CONTROL.to_le_bytes());
        let ok = GetThreadContext(h, &mut context) != 0;
        CloseHandle(h);
        ok.then(|| u64::from_le_bytes(context.0[RIP..RIP + 8].try_into().unwrap_or_default()))
    }
}

/// Set by Ctrl+C or Ctrl+Break while watching: the watch stops and still clears its breakpoints
/// (left armed after the detach, they would crash the game at its next write there).
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(kind: u32) -> i32 {
    if kind <= 1 {
        STOP.store(true, std::sync::atomic::Ordering::SeqCst);
        return 1; // handled: the cleanup runs
    }
    0
}

/// The host instructions that wrote the host address, with how often, over at most `seconds` or
/// `most` writes; and the program's load address. The game is detached again before returning.
pub fn writers(process: u32, host_address: u64, length: u64, seconds: u64, most: usize)
               -> Result<(BTreeMap<u64, usize>, u64), String> {
    unsafe {
        if DebugActiveProcess(process) == 0 {
            return Err("cannot attach to the game as a debugger".into());
        }
        DebugSetProcessKillOnExit(0);
        SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }
    let stopping = || STOP.load(std::sync::atomic::Ordering::SeqCst);
    let mut hits: BTreeMap<u64, usize> = BTreeMap::new();
    let mut image_base = 0;
    let mut armed = false;
    let mut known: Vec<u32> = Vec::new();
    let mut exited = false;
    let mut uncleared = 0;
    let clock = Instant::now();
    let deadline = Duration::from_secs(seconds);
    let mut event = DebugEvent([0; 176]);
    // Every event stops the whole process until it is continued, so breakpoints are set then.
    while hits.values().sum::<usize>() < most {
        let waited = unsafe { WaitForDebugEvent(&mut event, 100) } != 0;
        if !waited {
            if clock.elapsed() >= deadline || stopping() {
                break;
            }
            continue;
        }
        let (code, thread) = (event.u32_at(0), event.u32_at(8));
        let mut status = DBG_CONTINUE;
        match code {
            CREATE_PROCESS_DEBUG_EVENT => {
                image_base = event.u64_at(16 + 24); // lpBaseOfImage
                let file = event.u64_at(16) as HANDLE;
                if !file.is_null() {
                    unsafe { CloseHandle(file) };
                }
            }
            LOAD_DLL_DEBUG_EVENT => {
                let file = event.u64_at(16) as HANDLE;
                if !file.is_null() {
                    unsafe { CloseHandle(file) };
                }
            }
            CREATE_THREAD_DEBUG_EVENT if armed => {
                set_breakpoint(thread, host_address, length);
                known.push(thread);
            }
            EXIT_PROCESS_DEBUG_EVENT => exited = true,
            EXCEPTION_DEBUG_EVENT => match event.u32_at(16) {
                EXCEPTION_SINGLE_STEP if armed => {
                    if let Some(at) = rip(thread) {
                        *hits.entry(at).or_default() += 1;
                    }
                }
                // The attach's own breakpoint: the process is stopped, so arm every thread now.
                EXCEPTION_BREAKPOINT if !armed => {
                    known = threads(process);
                    for &t in &known {
                        set_breakpoint(t, host_address, length);
                    }
                    armed = true;
                }
                // The game's own exceptions (the SDK uses some) go to the game.
                _ => status = DBG_EXCEPTION_NOT_HANDLED,
            },
            EXIT_THREAD_DEBUG_EVENT => known.retain(|&t| t != thread),
            _ => {}
        }
        unsafe { ContinueDebugEvent(event.u32_at(4), thread, status) };
        if exited || clock.elapsed() >= deadline || stopping() {
            break;
        }
    }
    // Clear the breakpoints at a stop of the process (the next event), then detach.
    if !exited {
        let stopped = unsafe { WaitForDebugEvent(&mut event, 1000) } != 0;
        // Every thread there is now, not only those seen: a breakpoint left armed after the
        // detach would crash the game at the next write.
        known.extend(threads(process));
        known.sort_unstable();
        known.dedup();
        uncleared = known.iter().filter(|&&t| !set_breakpoint(t, 0, length)).count();
        if stopped {
            let status = if event.u32_at(0) == EXCEPTION_DEBUG_EVENT && event.u32_at(16) != EXCEPTION_SINGLE_STEP {
                DBG_EXCEPTION_NOT_HANDLED
            } else {
                DBG_CONTINUE
            };
            unsafe { ContinueDebugEvent(event.u32_at(4), event.u32_at(8), status) };
        }
        // Events other threads queued before the clear: ours are continued here, since after the
        // detach the game would get them as unhandled exceptions.
        while unsafe { WaitForDebugEvent(&mut event, 0) } != 0 {
            let status = if event.u32_at(0) == EXCEPTION_DEBUG_EVENT && event.u32_at(16) != EXCEPTION_SINGLE_STEP {
                DBG_EXCEPTION_NOT_HANDLED
            } else {
                DBG_CONTINUE
            };
            if event.u32_at(0) == EXIT_PROCESS_DEBUG_EVENT {
                exited = true;
            }
            unsafe { ContinueDebugEvent(event.u32_at(4), event.u32_at(8), status) };
        }
        unsafe { DebugActiveProcessStop(process) };
    }
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 0) };
    if stopping() {
        return Err("stopped (the breakpoints were cleared)".into());
    }
    if exited {
        return Err("the game exited while it was watched".into());
    }
    if uncleared > 0 {
        return Err(format!("{uncleared} threads kept the breakpoint (the game may stop at the next write there)"));
    }
    Ok((hits, image_base))
}

/// The generated code's table of guest functions and their host code, read from the program's
/// image in memory: 16-byte entries (guest address, host address), the guest addresses rising.
/// Returned as host address to guest address, for the nearest-start lookup.
pub fn function_table(image: &[u8], image_base: u64) -> BTreeMap<u64, u32> {
    let end = image_base + image.len() as u64;
    let entry = |i: usize| -> Option<(u64, u64)> {
        let bytes = image.get(i..i + 16)?;
        Some((u64::from_le_bytes(bytes[..8].try_into().ok()?), u64::from_le_bytes(bytes[8..].try_into().ok()?)))
    };
    let fits = |(guest, host): (u64, u64)| (0x8200_0000..0x9000_0000).contains(&guest) && (image_base..end).contains(&host);
    let mut at = 0;
    while at + 16 * 64 <= image.len() {
        // A table start: 64 entries in a row that fit, the guest addresses rising.
        let run = (0..64).all(|k| {
            let (a, b) = (entry(at + 16 * k), entry(at + 16 * (k + 1)));
            matches!((a, b), (Some(a), Some(b)) if fits(a) && fits(b) && b.0 > a.0)
        });
        if run {
            let mut table = BTreeMap::new();
            let mut i = at;
            let mut last = 0;
            while let Some(e) = entry(i) {
                if !fits(e) || e.0 <= last {
                    break;
                }
                table.insert(e.1, e.0 as u32);
                last = e.0;
                i += 16;
            }
            return table;
        }
        at += 8;
    }
    BTreeMap::new()
}

/// The guest function a host instruction is in, and how far into its host code.
pub fn guest_function(table: &BTreeMap<u64, u32>, host: u64) -> Option<(u32, u64)> {
    table.range(..=host).next_back().map(|(&start, &guest)| (guest, host - start))
}

/// Writes grouped by guest function, most first. A data breakpoint stops after the write, so `at` is the next
/// instruction: the write is looked up one byte before it (a store at the end of one function's code
/// would otherwise count for the next).
pub fn by_function(table: &BTreeMap<u64, u32>, hits: &BTreeMap<u64, usize>) -> Vec<(Option<u32>, usize)> {
    let mut counts: HashMap<Option<u32>, usize> = HashMap::new();
    for (&at, &n) in hits {
        *counts.entry(guest_function(table, at.saturating_sub(1)).map(|(g, _)| g)).or_default() += n;
    }
    let mut list: Vec<_> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_function_table() {
        let base = 0x1_4000_0000u64;
        let mut image = vec![0u8; 64];
        for k in 0..70u64 {
            image.extend_from_slice(&(0x820C_0000 + 8 * k).to_le_bytes());
            image.extend_from_slice(&(base + 0x1000 + 0x40 * k).to_le_bytes());
        }
        image.resize(0x4000, 0); // the host addresses are inside the image
        let table = function_table(&image, base);
        assert_eq!(table.len(), 70);
        assert_eq!(guest_function(&table, base + 0x1000 + 0x45), Some((0x820C_0008, 5)));
        assert_eq!(guest_function(&table, base + 0x10), None);
        let hits = BTreeMap::from([(base + 0x1001, 3), (base + 0x1002, 1), (base + 0x1041, 2)]);
        assert_eq!(by_function(&table, &hits), [(Some(0x820C_0000), 4), (Some(0x820C_0008), 2)]);
    }
}
