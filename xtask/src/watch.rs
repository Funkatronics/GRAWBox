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
const EXIT_PROCESS_DEBUG_EVENT: u32 = 5;
const LOAD_DLL_DEBUG_EVENT: u32 = 6;
const EXCEPTION_BREAKPOINT: u32 = 0x8000_0003;
const EXCEPTION_SINGLE_STEP: u32 = 0x8000_0004;
const DBG_CONTINUE: u32 = 0x0001_0002;
const DBG_EXCEPTION_NOT_HANDLED: u32 = 0x8001_0001;
const THREAD_ACCESS: u32 = 0x0008 | 0x0010 | 0x0002 | 0x0040; // get/set context, suspend, query
const TH32CS_SNAPTHREAD: u32 = 0x4;
const STILL_ACTIVE: u32 = 259;

/// Continues an event met while clearing up: an exception not ours goes to the game, file handles
/// the event carries are closed. True if it was the game exiting.
fn pass_on(event: &DebugEvent, armed: bool, attach_pending: &mut bool) -> bool {
    let code = event.u32_at(0);
    if code == CREATE_PROCESS_DEBUG_EVENT || code == LOAD_DLL_DEBUG_EVENT {
        let file = event.u64_at(16) as HANDLE;
        if !file.is_null() {
            unsafe { CloseHandle(file) };
        }
    }
    // Once armed, every single-step is ours unless DR6 shows the game's own trap flag: a hit waiting
    // as an event when its thread was cleared can't be told by DR6, which Windows reads as 0 once
    // DR7 has nothing enabled (2026-12-06: such a hit passed to the game as its own ended it, first
    // and second chance). A trap flag of the game's read so is the lesser harm.
    // The attach's own breakpoint, not met before the watch ended: the first breakpoint exception
    // only (the debugger's); any after it is the game's.
    let ours = (code == EXCEPTION_DEBUG_EVENT
        && event.u32_at(16) == EXCEPTION_SINGLE_STEP
        && armed
        && !matches!(breakpoint_hit(event.u32_at(8)), Step::GameTrap))
        || (code == EXCEPTION_DEBUG_EVENT
            && event.u32_at(16) == EXCEPTION_BREAKPOINT
            && std::mem::take(attach_pending));
    let status = if code == EXCEPTION_DEBUG_EVENT && !ours { DBG_EXCEPTION_NOT_HANDLED } else { DBG_CONTINUE };
    unsafe { ContinueDebugEvent(event.u32_at(4), event.u32_at(8), status) };
    code == EXIT_PROCESS_DEBUG_EVENT
}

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
    fn GetLastError() -> u32;
    fn GetThreadContext(thread: HANDLE, context: *mut Context) -> i32;
    fn SetThreadContext(thread: HANDLE, context: *const Context) -> i32;
    fn SuspendThread(thread: HANDLE) -> u32;
    fn GetExitCodeThread(thread: HANDLE, code: *mut u32) -> i32;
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

/// The ids of a process's threads; None when they can't be listed (never taken as none).
fn threads(process: u32) -> Option<Vec<u32>> {
    let mut found = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot.is_null() || snapshot as isize == -1 {
            return None;
        }
        let mut entry = ThreadEntry {
            size: std::mem::size_of::<ThreadEntry>() as u32,
            usage: 0,
            thread_id: 0,
            owner_process_id: 0,
            base_priority: 0,
            delta_priority: 0,
            flags: 0,
        };
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            if entry.owner_process_id == process {
                found.push(entry.thread_id);
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    Some(found)
}

/// The one view a pointer to `guest` is matched in (see views): the image at 0x80000000 for its
/// 0x90000000 mirror, the 0xA0000000 view for physical memory. Others as they are.
pub fn canonical(guest: u32) -> u32 {
    match guest {
        // The GPU writeback view: the first 16 MB of physical memory.
        0x7F00_0000..0x8000_0000 => guest - 0x7F00_0000 + 0xA000_0000,
        0x9000_0000..0xA000_0000 => guest - 0x1000_0000,
        0xC000_0000..0xE000_0000 => guest - 0x2000_0000,
        // 0xE view: physical (guest - 0xE0000000 + 0x1000), unless past physical memory.
        0xE000_0000..0xFFFF_F000 => guest - 0x4000_0000 + 0x1000,
        _ => guest,
    }
}

/// Every guest address that is a view of the same memory as `guest` (itself first; the debug
/// registers take 4, the rest is the caller's to say): the SDK maps the physical ranges 0xA0000000,
/// 0xC0000000, 0xE0000000 (shifted by 0x1000), the GPU writeback view 0x7F000000 (the first 16 MB)
/// and a raw view at 0x1_0000_0000 onto one memory, and 0x90000000 onto the image at 0x80000000 (memory.cpp, kViewRanges). A write
/// through any of them is a write here. Guest code reaches only the 32-bit views, so the raw one,
/// the SDK's own (GPU resolves and the like), comes last.
pub fn views(guest: u64) -> Vec<u64> {
    let physical = match guest {
        0x7F00_0000..0x8000_0000 => guest - 0x7F00_0000,
        0x8000_0000..0x9000_0000 => return vec![guest, guest + 0x1000_0000],
        0x9000_0000..0xA000_0000 => return vec![guest, guest - 0x1000_0000],
        0xA000_0000..0xC000_0000 => guest - 0xA000_0000,
        0xC000_0000..0xE000_0000 => guest - 0xC000_0000,
        0xE000_0000..0x1_0000_0000 => guest - 0xE000_0000 + 0x1000,
        0x1_0000_0000..0x1_2000_0000 => guest - 0x1_0000_0000,
        _ => return vec![guest],
    };
    // The 0xE view's last 4 KB lie past the 512 MB of physical memory: no other view of it.
    if physical >= 0x2000_0000 {
        return vec![guest];
    }
    let mut all = vec![guest, 0xA000_0000 + physical, 0xC000_0000 + physical];
    if physical >= 0x1000 {
        all.push(0xE000_0000 + physical - 0x1000);
    }
    if physical < 0x0100_0000 {
        all.push(0x7F00_0000 + physical);
    }
    all.push(0x1_0000_0000 + physical);
    let mut seen = Vec::new();
    all.retain(|a| {
        !seen.contains(a) && {
            seen.push(*a);
            true
        }
    });
    all
}

/// Sets breakpoints 0 to 3 of a thread (or with none, clears them): a write of `length` bytes (1,
/// 2, 4 or 8) at each address. Only called while the process is stopped at a debug event.
fn set_breakpoint(thread: u32, addresses: &[u64], length: u64) -> bool {
    unsafe {
        let h = OpenThread(THREAD_ACCESS, 0, thread);
        if h.is_null() {
            // A thread that is gone (no such id, error 87) holds no breakpoint: clearing it is done.
            // Any other failure may leave a live thread armed, so it counts as not done, and arming
            // never is.
            return addresses.is_empty() && GetLastError() == 87;
        }
        // Nor does one that has exited with its handle still open (it can't be suspended).
        let mut code = 0u32;
        if addresses.is_empty() && GetExitCodeThread(h, &mut code) != 0 && code != STILL_ACTIVE {
            CloseHandle(h);
            return true;
        }
        // Suspended around the change, so a running thread (cleanup outside a debug event) is
        // never changed mid-flight; at a debug event it is already stopped and this costs nothing.
        let suspended = SuspendThread(h) != u32::MAX;
        let mut context = Context([0; 0x4D0]);
        context.0[CONTEXT_FLAGS..CONTEXT_FLAGS + 4].copy_from_slice(&CONTEXT_DEBUG_REGISTERS.to_le_bytes());
        let mut ok = GetThreadContext(h, &mut context) != 0;
        if ok {
            let len_bits = match length {
                1 => 0,
                2 => 1,
                8 => 2,
                _ => 3,
            };
            let mut dr7 = u64::from_le_bytes(context.0[DR7..DR7 + 8].try_into().unwrap_or_default());
            dr7 &= !(0xFF | 0xFFFF << 16); // breakpoints 0 to 3: enables, kinds and lengths
            for i in 0..4 {
                let address = addresses.get(i).copied().unwrap_or(0);
                if i < addresses.len() {
                    dr7 |= 1 << (2 * i) | 0b01 << (16 + 4 * i) | len_bits << (18 + 4 * i);
                    // local enable, on writes
                }
                context.0[DR0 + 8 * i..DR0 + 8 * i + 8].copy_from_slice(&address.to_le_bytes());
            }
            // DR6 is left as it is when clearing: a hit still waiting as an event is told ours by it
            // (breakpoint_hit), and passed to the game otherwise. Armed afresh, it starts clean.
            if !addresses.is_empty() {
                context.0[DR6..DR6 + 8].copy_from_slice(&0u64.to_le_bytes());
            }
            context.0[DR7..DR7 + 8].copy_from_slice(&dr7.to_le_bytes());
            ok = SetThreadContext(h, &context) != 0;
        }
        if suspended {
            ResumeThread(h);
        }
        CloseHandle(h);
        // Armed only at a debug event (the game stopped whole): set registers are armed, suspended or
        // not. Cleared outside one too: done only when the thread was held still for it.
        ok && (suspended || !addresses.is_empty())
    }
}

/// What a single-step a thread stopped on was, while the watch was armed (DR6).
enum Step {
    /// One of the watch's breakpoints (DR6 bits 0 to 3, all four the watch's while it runs; cleared
    /// again here, as the processor leaves them set), at the thread's place.
    Hit(u64),
    /// The game's own trap flag (DR6's BS bit, no breakpoint bit): its handler's, passed to it.
    GameTrap,
    /// DR6 empty (a hit whose thread lost DR7 before it was read: Windows then reads DR6 as 0, most
    /// likely), or the thread not readable. Continued as the watch's, not counted as a write: passed
    /// to the game, a hit ends it.
    Unknown,
}

fn breakpoint_hit(thread: u32) -> Step {
    unsafe {
        let h = OpenThread(THREAD_ACCESS, 0, thread);
        if h.is_null() {
            return Step::Unknown;
        }
        let mut context = Context([0; 0x4D0]);
        let flags = CONTEXT_CONTROL | CONTEXT_DEBUG_REGISTERS;
        context.0[CONTEXT_FLAGS..CONTEXT_FLAGS + 4].copy_from_slice(&flags.to_le_bytes());
        if GetThreadContext(h, &mut context) == 0 {
            CloseHandle(h);
            return Step::Unknown;
        }
        let dr6 = u64::from_le_bytes(context.0[DR6..DR6 + 8].try_into().unwrap_or_default());
        let step = if dr6 & 0xF != 0 {
            context.0[DR6..DR6 + 8].copy_from_slice(&0u64.to_le_bytes());
            SetThreadContext(h, &context);
            Step::Hit(u64::from_le_bytes(context.0[RIP..RIP + 8].try_into().unwrap_or_default()))
        } else if dr6 & 0x4000 != 0 {
            Step::GameTrap
        } else {
            Step::Unknown
        };
        CloseHandle(h);
        step
    }
}

/// Set by Ctrl+C, Ctrl+Break or the console closing (or logoff, shutdown) while watching: the
/// watch stops and still clears its breakpoints (left armed after the detach, they would crash the
/// game at its next write there). A kill of the process (TerminateProcess) can't be caught: then
/// they stay armed.
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set once the breakpoints are cleared and the game detached.
static CLEARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set with STOP when the process ends soon after (the console closed, logoff, shutdown): the
/// clean-up is cut to fit in the 4.5 s on_ctrl waits.
static HURRY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(kind: u32) -> i32 {
    use std::sync::atomic::Ordering::SeqCst;
    match kind {
        0 | 1 => {
            STOP.store(true, SeqCst);
            1 // handled: the cleanup runs
        }
        // Close, logoff, shutdown: the process ends when this returns, so it waits for the
        // cleanup (Windows allows about 5 s).
        2 | 5 | 6 => {
            HURRY.store(true, SeqCst); // a clean-up that fits the time left (see writers)
            STOP.store(true, SeqCst);
            let started = Instant::now();
            while !CLEARED.load(SeqCst) && started.elapsed() < Duration::from_millis(4500) {
                std::thread::sleep(Duration::from_millis(20));
            }
            1
        }
        _ => 0,
    }
}

/// The host instructions that wrote the host addresses (4 at most: views of one place), with how
/// often, over at most `seconds` or `most` writes; the program's load address; and how many threads
/// could not be armed and how many may still hold the breakpoint after the clean-up (armed or
/// unreadable). The game is detached again before returning.
pub fn writers(
    process: u32,
    host_addresses: &[u64],
    length: u64,
    seconds: u64,
    most: usize,
) -> Result<(BTreeMap<u64, usize>, u64, usize, usize), String> {
    unsafe {
        // The handler first: a Ctrl+C or close from the attach on waits for the clean-up instead
        // of ending this process while the game would still be killed with it (kill-on-exit is on
        // until the line after the attach).
        CLEARED.store(false, std::sync::atomic::Ordering::SeqCst);
        STOP.store(false, std::sync::atomic::Ordering::SeqCst); // a Ctrl+C of an earlier watch is done with
        HURRY.store(false, std::sync::atomic::Ordering::SeqCst);
        SetConsoleCtrlHandler(Some(on_ctrl), 1);
        if DebugActiveProcess(process) == 0 {
            CLEARED.store(true, std::sync::atomic::Ordering::SeqCst);
            SetConsoleCtrlHandler(Some(on_ctrl), 0);
            return Err("cannot attach to the game as a debugger".into());
        }
        DebugSetProcessKillOnExit(0);
    }
    let stopping = || STOP.load(std::sync::atomic::Ordering::SeqCst);
    let mut hits: BTreeMap<u64, usize> = BTreeMap::new();
    let mut image_base = 0;
    let mut armed = false;
    // Threads whose breakpoints could not be set: their writes are not seen.
    let mut unarmed = 0usize;
    let mut armed_threads = 0usize;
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
                if set_breakpoint(thread, host_addresses, length) {
                    armed_threads += 1;
                } else {
                    unarmed += 1;
                }
            }
            EXIT_PROCESS_DEBUG_EVENT => exited = true,
            EXCEPTION_DEBUG_EVENT => match event.u32_at(16) {
                EXCEPTION_SINGLE_STEP if armed => match breakpoint_hit(thread) {
                    Step::Hit(at) => *hits.entry(at).or_default() += 1,
                    Step::GameTrap => status = DBG_EXCEPTION_NOT_HANDLED,
                    // (an SDK handler resuming a context saved before the arm clears DR7)
                    Step::Unknown => {}
                },
                // The attach's own breakpoint: the process is stopped, so arm every thread now.
                EXCEPTION_BREAKPOINT if !armed => {
                    // Every thread there now; none listed (the snapshot failed) or none taken is
                    // no watch at all, told as such, not as "0 writes" (threads armed as they start
                    // later count).
                    for t in threads(process).unwrap_or_default() {
                        if set_breakpoint(t, host_addresses, length) {
                            armed_threads += 1;
                        } else {
                            unarmed += 1;
                        }
                    }
                    armed = true;
                }
                // The game's own exceptions (the SDK uses some) go to the game.
                _ => status = DBG_EXCEPTION_NOT_HANDLED,
            },
            _ => {}
        }
        unsafe { ContinueDebugEvent(event.u32_at(4), thread, status) };
        if exited || clock.elapsed() >= deadline || stopping() {
            break;
        }
    }
    // Stopped before the watch ended: its writes are cut short. A stop during the clean-up only
    // hurries it (the watch was whole).
    let stopped_early = stopping();
    // Clear the breakpoints at a stop of the process (the next event), then detach.
    if !exited {
        // In a hurry (the process ends 4.5 s after a close): everything cut to fit in about 3 s.
        let hurry = HURRY.load(std::sync::atomic::Ordering::SeqCst);
        let stopped = unsafe { WaitForDebugEvent(&mut event, if hurry { 200 } else { 1000 }) } != 0;
        // Every thread there is now, not only those seen: a breakpoint left armed after the
        // detach would crash the game at the next write.
        // (Not listed now: the loop below lists them again, and never reads that as all clear.)
        for t in threads(process).unwrap_or_default() {
            set_breakpoint(t, &[], length);
        }
        let mut attach_pending = !armed;
        if stopped && pass_on(&event, armed, &mut attach_pending) {
            exited = true;
        }
        // A clear doesn't always hold: the SDK raises access violations all the time (an SDK
        // thread, constantly), and its handler resumes a thread from the context saved when the
        // exception was raised, debug registers and all, arming it again (DR7 read armed after
        // the clear, 2026-12-06). Hits and exceptions on their way are continued here too (after
        // the detach the game would get a hit as an unhandled exception: it crashed once so). So:
        // events continued in short slices, every thread read and cleared again between them,
        // and the detach only once all have read clear for 500 ms (10 s at most).
        let began = Instant::now();
        let mut clear_since = Instant::now();
        let mut refused: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        loop {
            let slice = Instant::now();
            while !exited
                && slice.elapsed() < Duration::from_millis(50)
                && unsafe { WaitForDebugEvent(&mut event, 20) } != 0
            {
                if pass_on(&event, armed, &mut attach_pending) {
                    exited = true;
                }
            }
            if exited {
                break;
            }
            // A list that can't be taken is not clear. A thread that can't be read (refused, not
            // gone) is cleared 3 times at most, then left out of the wait (a clear can't reach it
            // either) and told at the end.
            let listed = threads(process);
            let mut all_clear = listed.is_some();
            for t in listed.unwrap_or_default() {
                match armed_now(t) {
                    Some(false) => {}
                    None if refused.get(&t).copied().unwrap_or(0) >= 3 => {}
                    seen => {
                        if seen.is_none() {
                            *refused.entry(t).or_default() += 1;
                        }
                        all_clear = false;
                        set_breakpoint(t, &[], length);
                    }
                }
            }
            if !all_clear {
                clear_since = Instant::now();
            }
            // Read again each time: a close can come while a clean-up is under way.
            let (window, most) =
                if HURRY.load(std::sync::atomic::Ordering::SeqCst) { (300, 2500) } else { (500, 10_000) };
            if clear_since.elapsed() >= Duration::from_millis(window) || began.elapsed() >= Duration::from_millis(most)
            {
                break;
            }
        }
        // Still armed now, or not readable (a gone thread reads as not armed): told, not hidden.
        // Not listed at the end: as many as were armed may still be.
        uncleared = match threads(process) {
            Some(list) => list.into_iter().filter(|&t| armed_now(t) != Some(false)).count(),
            None => armed_threads.max(1),
        };
        if !exited {
            unsafe { DebugActiveProcessStop(process) };
        }
    }
    CLEARED.store(true, std::sync::atomic::Ordering::SeqCst);
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 0) };
    if stopped_early {
        return Err(if uncleared > 0 {
            format!("stopped; {uncleared} threads may still hold the breakpoint (the game may stop at the next write there)")
        } else {
            "stopped (the breakpoints were cleared)".into()
        });
    }
    if exited {
        return Err("the game exited while it was watched".into());
    }
    // Never armed (the attach's breakpoint not met in time): nothing was watched, which is not "no
    // writes".
    if !armed || armed_threads == 0 {
        return Err(if armed {
            "no thread could be armed (none listed, or every one refused): nothing was watched".into()
        } else {
            "the watch was never armed: the game didn't stop for the debugger in time".into()
        });
    }
    // Threads still armed or unreadable at the end: the writes seen are kept, the risk told.
    Ok((hits, image_base, unarmed, uncleared))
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
    let fits =
        |(guest, host): (u64, u64)| (0x8200_0000..0x9000_0000).contains(&guest) && (image_base..end).contains(&host);
    let mut at = 0;
    while at + 16 * 64 <= image.len() {
        // A table start: 64 entries in a row that fit, the guest addresses rising (63 pairs).
        let run = (0..63).all(|k| {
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

/// How far past its start a host address can be and still be in a function: the largest gap
/// between two functions next to each other in both guest and host order (the generated code). The
/// table also has imports (thunks among the functions) whose host code is elsewhere, the SDK's: gaps
/// to those are not counted. Not told apart: an import after the last function whose host code
/// comes straight after the generated code.
pub fn code_limit(table: &BTreeMap<u64, u32>) -> u64 {
    let mut by_guest: Vec<(u32, u64)> = table.iter().map(|(&host, &guest)| (guest, host)).collect();
    by_guest.sort_unstable();
    by_guest
        .windows(2)
        .filter(|w| w[1].1 > w[0].1 && table.range(w[0].1 + 1..).next().map(|(&h, _)| h) == Some(w[1].1))
        .map(|w| w[1].1 - w[0].1)
        .max()
        .unwrap_or(0)
}

/// The guest function a host instruction is in, and how far into its host code. The table has no
/// sizes: an address further past a start than `limit` (code_limit) is taken as outside the
/// generated code (the SDK's own code, a system DLL), not charged to the function before it.
pub fn guest_function(table: &BTreeMap<u64, u32>, host: u64, limit: u64) -> Option<(u32, u64)> {
    table.range(..=host).next_back().map(|(&start, &guest)| (guest, host - start)).filter(|&(_, into)| into < limit)
}

/// Writes grouped by guest function, most first. A data breakpoint stops after the write, so `at` is the next
/// instruction: the write is looked up one byte before it (a store at the end of one function's code
/// would otherwise count for the next).
pub fn by_function(table: &BTreeMap<u64, u32>, hits: &BTreeMap<u64, usize>) -> Vec<(Option<u32>, usize)> {
    let limit = code_limit(table);
    let mut counts: HashMap<Option<u32>, usize> = HashMap::new();
    for (&at, &n) in hits {
        *counts.entry(guest_function(table, at.saturating_sub(1), limit).map(|(g, _)| g)).or_default() += n;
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
        assert_eq!(guest_function(&table, base + 0x1000 + 0x45, code_limit(&table)), Some((0x820C_0008, 5)));
        assert_eq!(guest_function(&table, base + 0x10, code_limit(&table)), None);
        assert_eq!(
            guest_function(&table, base + 0x1000 + 0x40 * 69 + 0x3F, code_limit(&table)),
            Some((0x820C_0000 + 8 * 69, 0x3F))
        );
        assert_eq!(guest_function(&table, 0x7FF8_0000_0000, code_limit(&table)), None); // a system DLL, far above
                                                                                        // An import: its host code is the SDK's, far past the generated code. The gap to it is not
                                                                                        // counted, so SDK code between them is outside.
        let mut with_import = table.clone();
        with_import.insert(base + 0x3000, 0x820C_0000 + 8 * 35 + 4); // a thunk among the functions
        assert_eq!(code_limit(&with_import), 0x40);
        assert_eq!(guest_function(&with_import, base + 0x2800, code_limit(&with_import)), None);
        let hits = BTreeMap::from([(base + 0x1001, 3), (base + 0x1002, 1), (base + 0x1041, 2)]);
        assert_eq!(by_function(&table, &hits), [(Some(0x820C_0000), 4), (Some(0x820C_0008), 2)]);
    }

    #[test]
    fn finds_every_view_of_a_place() {
        // In the first 16 MB: the 0x7F view too, five in all (the raw one last).
        assert_eq!(views(0xA012_3450), [0xA012_3450, 0xC012_3450, 0xE012_2450, 0x7F12_3450, 0x1_0012_3450]);
        assert_eq!(views(0xE012_2450), [0xE012_2450, 0xA012_3450, 0xC012_3450, 0x7F12_3450, 0x1_0012_3450]);
        assert_eq!(views(0x7F00_1000), [0x7F00_1000, 0xA000_1000, 0xC000_1000, 0xE000_0000, 0x1_0000_1000]);
        assert_eq!(views(0xA000_0010), [0xA000_0010, 0xC000_0010, 0x7F00_0010, 0x1_0000_0010]); // below the 0xE view's start
        assert_eq!(views(0xA200_0000), [0xA200_0000, 0xC200_0000, 0xE1FF_F000, 0x1_0200_0000]); // past 16 MB: the raw view
        assert_eq!(views(0x8265_3E40), [0x8265_3E40, 0x9265_3E40]);
        assert_eq!(views(0x4012_6358), [0x4012_6358]);
        assert_eq!(views(0xFFFF_F100), [0xFFFF_F100]); // past physical memory
        assert_eq!(canonical(0xE012_2450), 0xA012_3450);
        assert_eq!(canonical(0xC012_3450), 0xA012_3450);
        assert_eq!(canonical(0x9265_3E40), 0x8265_3E40);
        assert_eq!(canonical(0xFFFF_F100), 0xFFFF_F100);
        assert_eq!(canonical(0x7F12_3450), 0xA012_3450);
    }
}

/// Whether a thread has any of breakpoints 0 to 3 enabled (DR7), read without changing it. A thread
/// that is gone reads Some(false); one that can't be read, None.
fn armed_now(thread: u32) -> Option<bool> {
    unsafe {
        let h = OpenThread(THREAD_ACCESS, 0, thread);
        if h.is_null() {
            return (GetLastError() == 87).then_some(false);
        }
        let mut context = Context([0; 0x4D0]);
        context.0[CONTEXT_FLAGS..CONTEXT_FLAGS + 4].copy_from_slice(&CONTEXT_DEBUG_REGISTERS.to_le_bytes());
        let ok = GetThreadContext(h, &mut context) != 0;
        let mut code = 0u32;
        let gone = GetExitCodeThread(h, &mut code) != 0 && code != STILL_ACTIVE;
        CloseHandle(h);
        if gone {
            return Some(false);
        }
        ok.then(|| u64::from_le_bytes(context.0[DR7..DR7 + 8].try_into().unwrap_or_default()) & 0xFF != 0)
    }
}
