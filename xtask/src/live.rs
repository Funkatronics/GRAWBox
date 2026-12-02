//! Runs a game build for a test driven step by step: start it, look at a capture, send a press,
//! repeat. Presses go through the autopilot driver's live file, so they happen when sent, not on a
//! clock. Captures and logs hold game content: use an untracked run folder.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::pattern::Pattern;
use crate::win::{self, Process};

const USAGE: &str = "\
Run a game build step by step: start it, look at a capture, send a press, repeat.

    cargo xtask live start --run-dir <folder> --exe <program> --game-root <folder> --entry <executable>
                           [--user-root <folder>] [--cache-root <folder>] [--resolution 1280x720]
                           [--adapter -1] [--extra --setting=value]...
    cargo xtask live press --run-dir <folder> --line \"A hold 0.2\"   a pad script line without its time
    cargo xtask live shot --run-dir <folder> [--name <file name>]    prints the capture's path
    cargo xtask live wait --run-dir <folder> [--pattern <regex>] [--min-draws <n>] [--state <regex>] [--timeout 120]
                          --state: a state that ran before counts, said as (already): a block stays
                          converted until its script is loaded again; exit code 3 then. Also --scripts
    cargo xtask live peek --run-dir <folder> --address <guest address> [--length 16] [--out <file>]
                          (--length up to 0x10000, or 0x10000000 with --out)
    cargo xtask live poke --run-dir <folder> --address <guest address> --bytes <hex>
    cargo xtask live scan --run-dir <folder> [--float <value> [--tolerance 0.01]] [--range min:max (not 0)]
                          [--next min:max] [--within <earlier scan> [--compare less|greater|same|changed]]
                          [--out <file>]   --next: the float after each hit must be in that range;
                          relative --within and --out files are in the run folder
    cargo xtask live scan --run-dir <folder> --word min:max [--out <file>]   words in that range
    cargo xtask live states --run-dir <folder> [--pattern <regex>] [--scripts min:max]
                          script states, entered or not (--scripts: where to look, 0x40000000:0x50000000)
    cargo xtask live stop --run-dir <folder>

start: put grawbox-recipes.bin beside the program first, or every shader compiles when first drawn.
The cache defaults to <run folder>\\cache; pass a shared one to keep compiled pipelines between runs.
--user-root is copied into the run folder, so the saves there stay as they were. Frame stats are
logged every 60 frames, unless GRAWBOX_D3D_STATS_FRAMES is already set (0 turns them off).

wait: until a new line of the run's log matches the pattern (case-sensitive; literals, . [ ] \\d \\w \\s,
* + ?, ^ $, | and groups), or a frame has at least n draws on average; with both, whichever comes
first. Fails on timeout or when the game exits. Wait for what the game shows (wait, or shot and look),
never a fixed time.
";

#[derive(Default)]
struct Options {
    action: String,
    run_dir: PathBuf,
    exe: Option<String>,
    game_root: Option<String>,
    entry: Option<String>,
    user_root: Option<String>,
    cache_root: Option<String>,
    resolution: String,
    adapter: i32,
    extra: Vec<String>,
    line: Option<String>,
    name: Option<String>,
    pattern: Option<String>,
    min_draws: Option<f64>,
    timeout: u64,
    address: Option<String>,
    length: Option<String>,
    out: Option<String>,
    bytes: Option<String>,
    float: Option<f64>,
    tolerance: Option<f64>,
    within: Option<String>,
    range: Option<String>,
    compare: Option<String>,
    word: Option<String>,
    next: Option<String>,
    state: Option<String>,
    scripts: Option<String>,
}

/// The options each action takes besides --run-dir; any other is refused, not ignored.
fn allowed(action: &str) -> &'static [&'static str] {
    match action {
        "start" => &["--exe", "--game-root", "--entry", "--user-root", "--cache-root", "--resolution", "--adapter", "--extra"],
        "press" => &["--line"],
        "shot" => &["--name"],
        "wait" => &["--pattern", "--min-draws", "--state", "--timeout", "--scripts"],
        "peek" => &["--address", "--length", "--out"],
        "poke" => &["--address", "--bytes"],
        "scan" => &["--float", "--tolerance", "--range", "--next", "--within", "--compare", "--word", "--out"],
        "states" => &["--pattern", "--scripts"],
        _ => &[],
    }
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut o = Options { resolution: "1280x720".into(), adapter: -1, timeout: 120, ..Default::default() };
    let mut run_dir = None;
    let mut given: Vec<String> = Vec::new();
    let mut it = arguments.iter();
    while let Some(a) = it.next() {
        if a.starts_with("--") && a != "--run-dir" {
            given.push(a.clone());
        }
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
        fn number<T: std::str::FromStr>(a: &str, v: String) -> Result<T, String> {
            v.parse().map_err(|_| format!("{a} needs a number, not {v}"))
        }
        match a.as_str() {
            "--run-dir" => run_dir = Some(value()?),
            "--exe" => o.exe = Some(value()?),
            "--game-root" => o.game_root = Some(value()?),
            "--entry" => o.entry = Some(value()?),
            "--user-root" => o.user_root = Some(value()?),
            "--cache-root" => o.cache_root = Some(value()?),
            "--resolution" => o.resolution = value()?,
            "--adapter" => o.adapter = number(a, value()?)?,
            "--extra" => o.extra.push(value()?),
            "--line" => o.line = Some(value()?),
            "--name" => o.name = Some(value()?),
            "--pattern" => o.pattern = Some(value()?),
            "--min-draws" => o.min_draws = Some(number(a, value()?)?),
            "--timeout" => o.timeout = number(a, value()?)?,
            "--address" => o.address = Some(value()?),
            "--length" => o.length = Some(value()?),
            "--out" => o.out = Some(value()?),
            "--bytes" => o.bytes = Some(value()?),
            "--float" => o.float = Some(number(a, value()?)?),
            "--tolerance" => o.tolerance = Some(number(a, value()?)?),
            "--within" => o.within = Some(value()?),
            "--range" => o.range = Some(value()?),
            "--compare" => o.compare = Some(value()?),
            "--word" => o.word = Some(value()?),
            "--next" => o.next = Some(value()?),
            "--state" => o.state = Some(value()?),
            "--scripts" => o.scripts = Some(value()?),
            _ if o.action.is_empty() && !a.starts_with('-') => o.action = a.clone(),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    if !["start", "press", "shot", "wait", "peek", "poke", "scan", "states", "stop"].contains(&o.action.as_str()) {
        return Err(format!("unknown action \"{}\" (start, press, shot, wait, peek, poke, scan, states or stop)", o.action));
    }
    // --timeout is taken by every action, as before (only wait and the controllers use it).
    if let Some(a) = given.iter().find(|a| a.as_str() != "--timeout" && !allowed(&o.action).contains(&a.as_str())) {
        return Err(format!("{} takes no {a}", o.action));
    }
    if o.tolerance.is_some() && o.float.is_none() {
        return Err("--tolerance goes with --float".into());
    }
    let run_dir = run_dir.ok_or("--run-dir is needed")?;
    o.run_dir = std::path::absolute(&run_dir).map_err(|e| format!("{run_dir}: {e}"))?;
    match o.action.as_str() {
        "start" if o.exe.is_none() || o.game_root.is_none() || o.entry.is_none() => {
            Err("start needs --exe, --game-root and --entry".into())
        }
        "press" if o.line.is_none() => Err("press needs --line".into()),
        "peek" | "poke" if o.address.is_none() => Err(format!("{} needs --address", o.action)),
        "poke" if o.bytes.is_none() => Err("poke needs --bytes".into()),
        "wait" if o.pattern.is_none() && o.min_draws.is_none() && o.state.is_none() => {
            Err("wait needs --pattern, --min-draws or --state".into())
        }
        "wait" if o.scripts.is_some() && o.state.is_none() => Err("--scripts goes with --state".into()),
        "wait" if o.state.is_some() && (o.pattern.is_some() || o.min_draws.is_some()) => {
            Err("wait --state reads the game's memory, not the log: no --pattern or --min-draws with it".into())
        }
        _ => Ok(o),
    }
}

pub fn main(arguments: &[String]) -> i32 {
    if arguments.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return 0;
    }
    let options = match parse(arguments) {
        Ok(o) => o,
        Err(e) => {
            eprint!("error: {e}\n\n{USAGE}");
            return 2;
        }
    };
    let result = fs::create_dir_all(&options.run_dir)
        .map_err(|e| format!("{}: {e}", options.run_dir.display()))
        .and_then(|()| match options.action.as_str() {
            "start" => start(&options),
            "press" => press(&options),
            "shot" => shot(&options),
            "wait" => wait(&options),
            "peek" => peek(&options),
            "poke" => poke(&options),
            "scan" => scan(&options),
            "states" => states(&options),
            _ => stop(&options),
        });
    match result {
        Ok(message) => {
            println!("{message}");
            // A state that was already entered when the wait began is not a fresh entry: a plan
            // that needs one can tell by the exit code.
            if options.action == "wait" && message.contains(ALREADY) {
                3
            } else {
                0
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// pid.txt holds the process id and start time, so a reused id is never taken for the game.
fn game(run_dir: &Path) -> Result<(u32, Process), String> {
    let text = fs::read_to_string(run_dir.join("pid.txt")).map_err(|_| "no game started in this run folder")?;
    let mut parts = text.split_whitespace();
    let id: u32 = parts.next().and_then(|p| p.parse().ok()).ok_or("pid.txt is not readable")?;
    let started: u64 = parts.next().and_then(|p| p.parse().ok()).ok_or("pid.txt is not readable")?;
    match Process::open(id) {
        Some(p) if p.running() && p.start_time() == Some(started) => Ok((id, p)),
        _ => Err("the game is no longer running".into()),
    }
}

/// The game, opened to read its memory (and write it, with `write`). The start time is checked on
/// this same handle, so a process that took over the id after the game exited is never touched.
fn game_memory(run_dir: &Path, write: bool) -> Result<Process, String> {
    let (id, _) = game(run_dir)?;
    let text = fs::read_to_string(run_dir.join("pid.txt")).map_err(|_| "no game started in this run folder")?;
    let started: Option<u64> = text.split_whitespace().nth(1).and_then(|p| p.parse().ok());
    match Process::open_memory(id, write) {
        Some(p) if p.running() && p.start_time() == started && started.is_some() => Ok(p),
        Some(p) if !p.running() => Err("the game is no longer running".into()),
        Some(p) if p.start_time().is_some() => Err("the game is no longer running (its id is another process now)".into()),
        Some(_) => Err("the game's start time could not be checked on its memory handle".into()),
        None => Err("the game's memory cannot be opened (it may have just exited)".into()),
    }
}


/// A file the tools write or read for a run: a relative path is in the run folder, so nothing taken
/// from the game's memory lands in the working directory (the repository, often).
fn in_run(run_dir: &Path, p: &str) -> String {
    let path = Path::new(p);
    if path.is_absolute() { p.to_string() } else { run_dir.join(path).display().to_string() }
}
fn existing(path: &str) -> Result<PathBuf, String> {
    let p = std::path::absolute(path).map_err(|e| format!("{path}: {e}"))?;
    if !p.exists() {
        return Err(format!("{path} does not exist"));
    }
    Ok(p)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let target = to.join(path.file_name().unwrap_or_default());
        if path.is_dir() {
            copy_dir(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn start(o: &Options) -> Result<String, String> {
    if game(&o.run_dir).is_ok() {
        return Err("a game started here is still running: live stop first".into());
    }
    // The game starts in the run folder: relative paths must not reach it.
    let game_root = existing(o.game_root.as_deref().unwrap_or_default())?;
    let exe = existing(o.exe.as_deref().unwrap_or_default())?;
    let user = o.run_dir.join("user");
    if let Some(from) = &o.user_root {
        if !user.exists() {
            copy_dir(&existing(from)?, &user)?;
        }
    }
    let pad = o.run_dir.join("pad-live.txt");
    fs::write(&pad, "").map_err(|e| format!("{}: {e}", pad.display()))?;
    // The SDK adds to an existing log: keep the last run's aside, so this run's lines (its guest
    // memory base above all) are the only ones in run.log.
    let log = o.run_dir.join("run.log");
    if log.exists() {
        let previous = o.run_dir.join("run.previous.log");
        // If the old copy is held open (a viewer), empty the log instead (the old one is lost then).
        if fs::rename(&log, &previous).is_err() {
            eprintln!("note: {} or {} is held open, so the last run's log is not kept", log.display(), previous.display());
            fs::write(&log, "").map_err(|e| {
                // Lines of the new run after an old one could send the memory tools to the old
                // run's memory base (and poke to the wrong place): refuse instead.
                format!("{}: {e}; close what holds the old log open, or use another run folder", log.display())
            })?;
        }
    }
    let cache = match &o.cache_root {
        Some(c) => std::path::absolute(c).map_err(|e| format!("{c}: {e}"))?,
        None => o.run_dir.join("cache"),
    };
    fs::create_dir_all(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;

    let mut command = Command::new(&exe);
    command
        .arg(format!("--title.game_root={}", game_root.display()))
        .arg(format!("--title.entry={}", o.entry.as_deref().unwrap_or_default()))
        .arg(format!("--app.user_root={}", user.display()))
        .arg(format!("--app.cache_root={}", cache.display()))
        .args(["--gpu.driver=d3d12", &format!("--gpu.d3d12.adapter={}", o.adapter), "--ui.fullscreen=false"])
        .arg(format!("--ui.resolution={}", o.resolution))
        .arg(format!("--log.file_name={}", o.run_dir.join("run.log").display()))
        .arg("--hid.drivers=autopilot")
        .args(&o.extra)
        .current_dir(&o.run_dir)
        .env("GRAWBOX_PAD_LIVE", &pad)
        // Nothing of this process's: a caller reading its output would otherwise wait for the game.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Frame stats every 60 frames (about a second), for wait --min-draws; a caller's value stays,
    // even 0, which turns them off.
    if std::env::var_os("GRAWBOX_D3D_STATS_FRAMES").is_none_or(|v| v.is_empty()) {
        command.env("GRAWBOX_D3D_STATS_FRAMES", "60");
    }
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x8;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let child = command.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let id = child.id();
    let started = Process::open(id).and_then(|p| p.start_time()).ok_or("the game exited at once")?;
    fs::write(o.run_dir.join("pid.txt"), format!("{id} {started}")).map_err(|e| e.to_string())?;
    Ok(format!("started, process {id}"))
}

fn press(o: &Options) -> Result<String, String> {
    game(&o.run_dir)?;
    let line = o.line.as_deref().unwrap_or_default();
    let pad = o.run_dir.join("pad-live.txt");
    // The driver reads the file every 50 ms and can have it open: try again for a moment.
    let mut tries = 0;
    loop {
        let written = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&pad)
            .and_then(|mut f| f.write_all(format!("0 {line}\r\n").as_bytes()));
        match written {
            Ok(()) => return Ok(format!("sent: {line}")),
            Err(e) if tries >= 20 => return Err(format!("{}: {e}", pad.display())),
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn shot(o: &Options) -> Result<String, String> {
    let (id, _game) = game(&o.run_dir)?;
    let name = o.name.clone().unwrap_or_else(|| {
        let [y, mo, d, h, mi, s, ms] = win::local_time();
        format!("shot-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{ms:03}.png")
    });
    let window = win::main_window(id).ok_or("the game has no window to capture")?;
    let (width, height, rgb) = win::capture(window)?;
    let path = o.run_dir.join(name);
    fs::write(&path, win::png(width, height, &rgb)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

/// The average draws per frame in a frame stats line.
fn draws(line: &str) -> Option<f64> {
    let (_, rest) = line.split_once("GRAW native: frames ")?;
    let (frames, rest) = rest.split_once(" | per frame: draws ")?;
    if frames.is_empty() || !frames.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    number.parse().ok()
}

fn wait(o: &Options) -> Result<String, String> {
    if let Some(state) = &o.state {
        return wait_state(o, state);
    }
    let (_, game) = game(&o.run_dir)?;
    // Read now, so a bad pattern fails at once instead of looking like a timeout.
    let pattern = o.pattern.as_deref().map(Pattern::new).transpose().map_err(|e| format!("bad --pattern: {e}"))?;
    let log = o.run_dir.join("run.log");
    let open = || OpenOptions::new().read(true).open(&log);

    // Only lines written from now on count: the rest of a line half written now is skipped.
    let mut offset = 0;
    let mut partial = false;
    if let Ok(mut f) = open() {
        offset = f.metadata().map(|m| m.len()).unwrap_or(0);
        if offset > 0 {
            let mut last = [0u8];
            partial = f.seek(SeekFrom::Start(offset - 1)).and_then(|_| f.read_exact(&mut last)).is_ok()
                && last[0] != b'\n';
        }
    }
    let clock = Instant::now();
    loop {
        // Checked before reading, so the last lines of a game that exits are still read.
        let exited = !game.running();
        if let Ok(mut f) = open() {
            let mut bytes = Vec::new();
            if f.seek(SeekFrom::Start(offset)).is_ok() && f.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                // Nothing more comes after an exit, so a last line without its end counts too.
                let complete = if exited {
                    Some(bytes.len())
                } else {
                    bytes.iter().rposition(|&b| b == b'\n').map(|i| i + 1)
                };
                if let Some(end) = complete {
                    offset += end as u64;
                    let text = String::from_utf8_lossy(&bytes[..end]);
                    let mut lines = text.split('\n').collect::<Vec<_>>();
                    if text.ends_with('\n') {
                        lines.pop();
                    }
                    if partial && !lines.is_empty() {
                        lines.remove(0);
                    }
                    partial = false;
                    for line in lines {
                        let line = line.trim_end_matches('\r'); // so a pattern can end in $
                        let hit = pattern.as_ref().is_some_and(|p| p.is_match(line))
                            || o.min_draws.is_some_and(|n| draws(line).is_some_and(|d| d >= n));
                        if hit {
                            return Ok(format!("{:.1} s: {}", clock.elapsed().as_secs_f64(), line.trim()));
                        }
                    }
                }
            }
        }
        if exited {
            return Err("the game exited while waiting".into());
        }
        if clock.elapsed() >= Duration::from_secs(o.timeout) {
            return Err(format!("nothing matched in {} s", o.timeout));
        }
        std::thread::sleep(Duration::from_millis(250)); // polling the log
    }
}

/// The host address of guest address 0, from the SDK's line in the run's log (start
/// keeps run.log to one run, and a log with more than one run is refused).
fn guest_base(run_dir: &Path) -> Result<u64, String> {
    // All of it: a log from an older xtask can hold an earlier run longer than any part read.
    let mut bytes = Vec::new();
    fs::File::open(run_dir.join("run.log"))
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(|_| "the run has no log yet")?;
    let log = String::from_utf8_lossy(&bytes);
    // More than one run in the log (a game started by an older xtask, which kept the old lines):
    // which base is current can't be told for sure, so refuse.
    let lines: Vec<&str> = log.lines().filter(|l| l.contains("Guest memory mapped at virtual base 0x")).collect();
    if lines.len() > 1 {
        return Err("run.log holds more than one run: stop the game and start it again with live start".into());
    }
    let line = lines.first().copied()
        .ok_or("the log has no guest memory line yet")?;
    let rest = line.split("virtual base 0x").nth(1).unwrap_or_default();
    let hex: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    // The line goes on after the number: a line cut where the read stopped has nothing after it.
    if rest.len() == hex.len() {
        return Err("the guest memory line is not complete".into());
    }
    u64::from_str_radix(&hex, 16).map_err(|_| "the guest memory line is not readable".into())
}

/// A number in decimal or 0x hex (also for image-strings).
pub fn number(text: &str) -> Result<u64, String> {
    let t = text.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => t.parse(),
    }
    .map_err(|_| format!("{text} is not a number"))
}

/// The game's memory and the guest address asked for, checked to leave `length` bytes before the
/// end of guest memory.
fn memory(o: &Options, length: u64, write: bool) -> Result<(Process, u64, u64), String> {
    let process = game_memory(&o.run_dir, write)?;
    let address = number(o.address.as_deref().unwrap_or_default())?;
    if address.checked_add(length).is_none_or(|end| end > GUEST_END) {
        return Err("past the end of guest memory (32-bit addresses)".into());
    }
    Ok((process, guest_base(&o.run_dir)?, address))
}

/// Guest memory: to a file, or as hex lines of 16 bytes. Unreadable pages of a file read come out as
/// zeros and are counted.
fn peek(o: &Options) -> Result<String, String> {
    let length = number(o.length.as_deref().unwrap_or("16"))?;
    // Printed as hex, a few pages at most; to a file, up to 256 MB at a time.
    let most: u64 = if o.out.is_some() { 0x1000_0000 } else { 0x1_0000 };
    if length > most {
        return Err(format!("--length is at most 0x{most:X}{}", if o.out.is_some() { "" } else { " without --out" }));
    }
    let (process, base, address) = memory(o, length, false)?;
    let length = length as usize;
    let mut bytes = vec![0u8; length];
    let mut unreadable = 0;
    const PAGE: usize = 4096;
    let mut at = 0;
    while at < length {
        let end = (((address as usize + at) / PAGE + 1) * PAGE - address as usize).min(length);
        if !process.read(base + address + at as u64, &mut bytes[at..end]) {
            unreadable += end - at;
        }
        at = end;
    }
    if let Some(out) = &o.out {
        let out = in_run(&o.run_dir, out);
        fs::write(&out, &bytes).map_err(|e| format!("{out}: {e}"))?;
        return Ok(format!("wrote {length} bytes to {out}, {unreadable} unreadable"));
    }
    if unreadable > 0 {
        return Err(format!("{unreadable} of {length} bytes are not readable"));
    }
    let mut text = String::new();
    for (i, row) in bytes.chunks(16).enumerate() {
        text += &format!("0x{:08X}:", address as usize + i * 16);
        for b in row {
            text += &format!(" {b:02X}");
        }
        text.push('\n');
    }
    Ok(text.trim_end().into())
}

/// Writes hex bytes (big-endian, as the guest stores them) at a guest address.
fn poke(o: &Options) -> Result<String, String> {
    let data = hex_bytes(o.bytes.as_deref().unwrap_or_default())?;
    let (process, base, address) = memory(o, data.len() as u64, true)?;
    if !process.write(base + address, &data) {
        return Err("the game's memory could not be written there".into());
    }
    Ok(format!("wrote {} bytes at 0x{address:08X}", data.len()))
}

/// "0A1B 2c" gives [0x0A, 0x1B, 0x2C]: hex digits only, whole bytes, spaces ignored.
fn hex_bytes(text: &str) -> Result<Vec<u8>, String> {
    let text = text.trim();
    let text = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
    let digits: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    if digits.is_empty() || !digits.len().is_multiple_of(2) || !digits.iter().all(u8::is_ascii_hexdigit) {
        return Err("--bytes needs whole bytes of hex digits".into());
    }
    let value = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
    Ok(digits.chunks(2).map(|p| value(p[0]) << 4 | value(p[1])).collect())
}

/// The end of guest memory (32-bit addresses).
const GUEST_END: u64 = 0x1_0000_0000;

/// Where scans of all memory stop: 0xC0000000 and 0xE0000000 are views of the same physical
/// memory as 0xA0000000 (the SDK's memory.cpp), so each value there would show up three times.
const SCAN_END: u64 = 0xC000_0000;

/// Calls `each` with every readable piece of guest memory in [from, to), in 64 KB reads, and page by
/// page (4 KB, the smallest the SDK uses) where a 64 KB read fails.
fn each_readable(process: &Process, base: u64, from: u64, to: u64, mut each: impl FnMut(u64, &[u8])) {
    const CHUNK: u64 = 0x10000;
    const PAGE: u64 = 0x1000;
    let mut chunk = vec![0u8; CHUNK as usize];
    let mut at = from;
    // Unmapped or unreadable regions (most of the 4 GB) are skipped whole; a region is looked up
    // once, not for each chunk in it.
    let mut known_until = 0u64; // guest address up to which the current region is readable
    while at < to {
        if at >= known_until {
            match process.region(base + at) {
                Some((end, false)) => {
                    at = end.saturating_sub(base).max(at + PAGE) & !(PAGE - 1);
                    continue;
                }
                Some((end, true)) => known_until = end.saturating_sub(base).max(at + PAGE),
                None => known_until = at + CHUNK,
            }
        }
        let size = CHUNK.min(to - at) as usize;
        if process.read(base + at, &mut chunk[..size]) {
            each(at, &chunk[..size]);
        } else {
            // Page by page, from `at` to the end of its page first, so no byte below `at` or read
            // twice, and a readable page beside an unreadable one still counts.
            let end = at + size as u64;
            let mut page = at;
            while page < end {
                let n = (PAGE - page % PAGE).min(end - page) as usize;
                if process.read(base + page, &mut chunk[..n]) {
                    each(page, &chunk[..n]);
                }
                page += n as u64;
            }
        }
        at += size as u64;
    }
}

/// What a scan keeps: floats near a value, in a range, or compared with the earlier scan's value.
struct Filter {
    near: Option<(f32, f32)>,
    range: Option<(f32, f32)>,
    compare: Option<String>,
}

impl Filter {
    fn keeps(&self, now: f32, before: Option<f32>) -> bool {
        // Only finite values are kept: a value that turned NaN or infinite is not "changed".
        if !now.is_finite() {
            return false;
        }
        if self.near.is_some_and(|(v, t)| (now - v).abs() > t) || self.range.is_some_and(|(a, b)| now < a || now > b) {
            return false;
        }
        match (self.compare.as_deref(), before) {
            (Some("less"), Some(b)) => now < b,
            (Some("greater"), Some(b)) => now > b,
            (Some("same"), Some(b)) => now == b,
            (Some("changed"), Some(b)) => now != b,
            _ => true,
        }
    }
}

/// What a file of scan hits starts with, so another file is not read as one.
const HITS_MAGIC: &[u8; 8] = b"GRAWHIT1";

/// A scan's hits as (guest address, value) pairs, 8 bytes each, after HITS_MAGIC, read one at a
/// time (a wide scan's file holds hundreds of millions).
struct HitReader {
    file: std::io::BufReader<fs::File>,
    path: String,
}

impl HitReader {
    fn open(path: &str) -> Result<HitReader, String> {
        let file = fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
        let mut file = std::io::BufReader::with_capacity(1 << 20, file);
        let mut magic = [0u8; 8];
        if file.read_exact(&mut magic).is_err() || &magic != HITS_MAGIC {
            return Err(format!("{path} is not a file of scan hits"));
        }
        Ok(HitReader { file, path: path.into() })
    }

    /// The next hit, None at the end; an error for a last hit cut short.
    fn next(&mut self) -> Result<Option<(u32, f32)>, String> {
        let mut record = [0u8; 8];
        let mut got = 0;
        while got < 8 {
            match self.file.read(&mut record[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) => return Err(format!("{}: {e}", self.path)),
            }
        }
        match got {
            0 => Ok(None),
            8 => Ok(Some((u32::from_le_bytes([record[0], record[1], record[2], record[3]]),
                          f32::from_le_bytes([record[4], record[5], record[6], record[7]])))),
            _ => Err(format!("{} is cut short (its last hit is incomplete)", self.path)),
        }
    }
}

/// Big-endian floats in all guest memory (--float or --range needed), or at the hits of an earlier
/// scan (--within), compared with their values then (--compare). The hits are saved for the next.
fn scan(o: &Options) -> Result<String, String> {
    if let Some(range) = &o.word {
        return find_words(o, range);
    }
    // Checked as the f32 the scan compares with: 1e39 is finite as f64 but not as f32.
    let finite = |v: f64| (v as f32).is_finite();
    if o.float.is_some_and(|v| !finite(v)) || o.tolerance.is_some_and(|t| !finite(t) || t < 0.0) {
        return Err("--float and --tolerance take finite numbers (--tolerance not below 0)".into());
    }
    let pair = |name: &str, r: &str| {
        let (a, b) = r.split_once(':').ok_or(format!("{name} is min:max"))?;
        let (a, b): (f32, f32) = (a.parse().map_err(|_| format!("{name} is min:max"))?, b.parse().map_err(|_| format!("{name} is min:max"))?);
        if !a.is_finite() || !b.is_finite() {
            return Err(format!("{name} takes finite numbers"));
        }
        if a > b {
            return Err(format!("{name}: {a} is more than {b}"));
        }
        Ok::<(f32, f32), String>((a, b))
    };
    let range = o.range.as_deref().map(|r| pair("--range", r)).transpose()?;
    // --next: the float after the hit (the next field, as y after x) must be in that range too.
    let next = o.next.as_deref().map(|r| pair("--next", r)).transpose()?;
    let filter = Filter {
        near: o.float.map(|v| (v as f32, o.tolerance.unwrap_or(0.01) as f32)),
        range,
        compare: o.compare.clone(),
    };
    if let Some(c) = &filter.compare {
        if o.within.is_none() || !["less", "greater", "same", "changed"].contains(&c.as_str()) {
            return Err("--compare is less, greater, same or changed, with --within".into());
        }
    }
    if o.within.is_none() && filter.near.is_none() && filter.range.is_none() {
        return Err("a scan of all memory needs --float or --range".into());
    }
    // The game is opened only once the options are known to be right.
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let next_ok = |address: u32| {
        let mut bytes = [0u8; 4];
        address as u64 + 8 <= GUEST_END
            && next.is_none_or(|(a, b)| process.read(base + address as u64 + 4, &mut bytes) && (a..=b).contains(&f32::from_be_bytes(bytes)))
    };
    // Read before the file is made, as --within and --out may name the same file.
    let run_file = |p: &str| in_run(&o.run_dir, p);
    let within = o.within.as_deref().map(run_file);
    let earlier = within.as_deref().map(HitReader::open).transpose()?;
    let save = o.out.as_deref().map(run_file).unwrap_or_else(|| o.run_dir.join("scan.bin").display().to_string());
    let mut hits = Hits::create(&save)?;
    if let Some(mut earlier) = earlier {
        // Hits come in address order: each page of memory is read once, not once per hit.
        const PAGE: u32 = 0x1000;
        let mut page = [0u8; PAGE as usize + 4];
        let mut page_at: Option<u32> = None;
        let mut page_ok = false;
        loop {
            let (address, before) = match earlier.next() {
                Ok(Some(hit)) => hit,
                Ok(None) => break,
                Err(e) => {
                    drop(hits);
                    let _ = fs::remove_file(format!("{save}.part")); // no partial file left behind
                    return Err(e);
                }
            };
            let start = address & !(PAGE - 1);
            if page_at != Some(start) {
                page_at = Some(start);
                page_ok = process.read(base + start as u64, &mut page[..PAGE as usize]);
            }
            let i = (address - start) as usize;
            let word = if page_ok && i + 4 <= PAGE as usize {
                Some([page[i], page[i + 1], page[i + 2], page[i + 3]])
            } else {
                let mut bytes = [0u8; 4];
                process.read(base + address as u64, &mut bytes).then_some(bytes)
            };
            if let Some(bytes) = word {
                let now = f32::from_be_bytes(bytes);
                let next_here = || match next {
                    None => true,
                    Some((lo, hi)) if page_ok && i + 8 <= PAGE as usize => {
                        (lo..=hi).contains(&f32::from_be_bytes([page[i + 4], page[i + 5], page[i + 6], page[i + 7]]))
                    }
                    Some(_) => next_ok(address),
                };
                if filter.keeps(now, Some(before)) && next_here() {
                    hits.add(address, now);
                }
            }
        }
    } else {
        // Zero words are most of memory: kept only for a --float near 0, never for a --range.
        let zeros = filter.near.is_some_and(|(v, t)| v.abs() <= t);
        each_readable(&process, base, 0, SCAN_END, |at, chunk| {
            for (i, bytes) in chunk.as_chunks::<4>().0.iter().enumerate() {
                let now = f32::from_be_bytes(*bytes);
                if (zeros || now != 0.0) && filter.keeps(now, None) && (next.is_none() || match chunk.get(4 * i + 4..4 * i + 8) {
                    // The next float is usually in this piece; read it on its own only at the end.
                    Some(b) => next.is_some_and(|(lo, hi)| (lo..=hi).contains(&f32::from_be_bytes([b[0], b[1], b[2], b[3]]))),
                    None => next_ok((at + 4 * i as u64) as u32),
                }) {
                    hits.add((at + 4 * i as u64) as u32, now);
                }
            }
        });
    }
    // A game that exited mid-scan left reads that failed quietly: the hits are not all there.
    let (count, shown) = hits.finish(process.running())?;
    Ok(format!("{count} hits, saved to {save}{shown}"))
}

/// A scan's hits, written to its file as they are found (a wide scan finds hundreds of millions),
/// with the first few kept to print.
struct Hits {
    file: std::io::BufWriter<fs::File>,
    path: String,
    count: u64,
    shown: String,
    error: Option<String>,
}

impl Hits {
    /// Writes to `path`.part, renamed to `path` when done: an earlier file there (the --within one,
    /// even) stays whole if the scan fails or is stopped.
    fn create(path: &str) -> Result<Hits, String> {
        let part = format!("{path}.part");
        let file = fs::File::create(&part).map_err(|e| format!("{part}: {e}"))?;
        let mut file = std::io::BufWriter::new(file);
        file.write_all(HITS_MAGIC).map_err(|e| format!("{part}: {e}"))?;
        Ok(Hits { file, path: path.into(), count: 0, shown: String::new(), error: None })
    }

    fn add(&mut self, address: u32, value: f32) {
        if self.count < 30 {
            self.shown += &format!("\n0x{address:08X} {value}");
        }
        self.count += 1;
        let mut record = [0u8; 8];
        record[..4].copy_from_slice(&address.to_le_bytes());
        record[4..].copy_from_slice(&value.to_le_bytes());
        if self.error.is_none() {
            if let Err(e) = self.file.write_all(&record) {
                self.error = Some(format!("{}.part: {e}", self.path));
            }
        }
    }

    /// Renames the part file into place; `complete` false (the game exited) removes it instead.
    fn finish(mut self, complete: bool) -> Result<(u64, String), String> {
        let part = format!("{}.part", self.path);
        let result = match self.error.take() {
            Some(e) => Err(e),
            None if !complete => Err("the game exited during the scan: its hits are not all there".into()),
            None => self.file.flush().map_err(|e| format!("{part}: {e}")),
        };
        drop(self.file);
        if let Err(e) = result {
            // A file with only some of the hits must not pass for a whole one in the next scan.
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        if let Err(e) = fs::rename(&part, &self.path) {
            let _ = fs::remove_file(&part);
            return Err(format!("{}: {e}", self.path));
        }
        Ok((self.count, self.shown))
    }
}

/// Big-endian words between two values (pointers into an object, usually) in all guest memory, as
/// "address -> word" lines; all of them go to --out if given. Not a float scan: no --within.
fn find_words(o: &Options, range: &str) -> Result<String, String> {
    if o.within.is_some() || o.compare.is_some() || o.float.is_some() || o.range.is_some() || o.next.is_some() {
        return Err("--word lists words in all memory; it takes no --within, --compare, --float, --range or --next".into());
    }
    let (a, b) = range.split_once(':').ok_or("--word is min:max")?;
    let bound = |text: &str| u32::try_from(number(text)?).map_err(|_| format!("--word: {text} is more than 32 bits"));
    let (low, high) = (bound(a)?, bound(b)?);
    if low > high {
        return Err(format!("--word: {a} is more than {b}"));
    }
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let out_path = o.out.as_deref().map(|p| in_run(&o.run_dir, p));
    let mut out = out_path.as_deref()
        .map(|path| fs::File::create(format!("{path}.part")).map(std::io::BufWriter::new).map_err(|e| format!("{path}.part: {e}")))
        .transpose()?;
    let (mut count, mut shown, mut error) = (0u64, Vec::new(), None);
    each_readable(&process, base, 0, SCAN_END, |at, chunk| {
        for (i, bytes) in chunk.as_chunks::<4>().0.iter().enumerate() {
            let word = u32::from_be_bytes(*bytes);
            if (low..=high).contains(&word) {
                let line = format!("0x{:08X} -> 0x{word:08X}", at + 4 * i as u64);
                if let Some(file) = out.as_mut() {
                    if let Err(e) = writeln!(file, "{line}") {
                        error.get_or_insert(e.to_string());
                    }
                }
                if shown.len() < 200 {
                    shown.push(line);
                }
                count += 1;
            }
        }
    });
    if let Some(mut file) = out {
        let result = match error {
            Some(e) => Err(e),
            None if !process.running() => Err("the game exited during the scan: the list is not all there".into()),
            None => file.flush().map_err(|e| e.to_string()),
        };
        if let Err(e) = result {
            // A list cut short must not pass for a whole one.
            drop(file);
            let _ = fs::remove_file(format!("{}.part", out_path.as_deref().unwrap_or_default()));
            return Err(format!("--out: {e}"));
        }
        drop(file); // closed before the rename, which Windows refuses on an open file
        // Only a whole list takes the name: an earlier one there stays if this fails.
        let path = out_path.as_deref().unwrap_or_default();
        if let Err(e) = fs::rename(format!("{path}.part"), path) {
            let _ = fs::remove_file(format!("{path}.part"));
            return Err(format!("{path}: {e}"));
        }
    }
    if !process.running() {
        return Err("the game exited during the scan: the list is not all there".into());
    }
    Ok(format!("{count} words\n{}", shown.join("\n")))
}

/// Where the campaign keeps its loaded scripts (Yeti.big's compiled mission scripts).
const SCRIPT_RANGE: (u64, u64) = (0x4000_0000, 0x5000_0000);

/// The script range: --scripts min:max, or SCRIPT_RANGE (found in GRAW 1's training; other missions
/// and GRAW 2 may keep their scripts elsewhere).
fn script_range(o: &Options) -> Result<(u64, u64), String> {
    let Some(text) = &o.scripts else { return Ok(SCRIPT_RANGE) };
    let (a, b) = text.split_once(':').ok_or("--scripts is min:max")?;
    let (a, b) = (number(a)?, number(b)?);
    if a >= b || b > GUEST_END || a % 4 != 0 || b % 4 != 0 {
        return Err("--scripts is min:max within guest memory, min below max, both multiples of 4".into());
    }
    Ok((a, b))
}

/// The trace operation that opens a script block in the campaign's script code, in guest memory.
/// Blocks found so far had it in this order whether run or not; the reversed order (as Yeti.big
/// stores words) is matched too in case a block keeps it.
const TRACE_OP: [u8; 4] = [0xE0, 0x0D, 0x0F, 0x1C];

/// A script block and whether it has run. So far as seen in training, the engine converts a
/// block's operands to big-endian the first time it runs it, so its trace text reads
/// "[Script][State] ..." from then on and has each 4 bytes reversed before.
#[derive(Debug, PartialEq)]
pub struct ScriptState {
    pub address: u32,
    pub name: String,
    pub entered: bool,
}

/// The name in a block's trace text: "[Script][State]", from either byte order.
fn state_name(text: &[u8]) -> Option<(String, bool)> {
    // "[Script][State]": both names non-empty, letters, digits and underscores only.
    let parse = |bytes: &[u8]| {
        let word = |b: &[u8]| !b.is_empty() && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_');
        let rest = bytes.strip_prefix(b"[")?;
        let first = rest.iter().position(|&c| c == b']')?;
        let rest2 = rest[first + 1..].strip_prefix(b"[")?;
        let second = rest2.iter().position(|&c| c == b']')?;
        (word(&rest[..first]) && word(&rest2[..second])).then(|| String::from_utf8_lossy(&bytes[..first + second + 4]).into_owned())
    };
    // Read both ways: as converted (entered) and with each 4 bytes reversed (not yet run).
    let reversed: Vec<u8> = text.chunks(4).flat_map(|c| c.iter().rev().copied()).collect();
    match (parse(text), parse(&reversed)) {
        (Some(name), None) => Some((name, true)),
        (None, Some(name)) => Some((name, false)),
        _ => None,
    }
}

/// Bytes of trace text read for a state's name, by both `states` and `wait --state`.
const NAME_BYTES: usize = 256;

/// Up to NAME_BYTES of a state's trace text (from the block's operation at `address`), page by
/// page: the text may end just before a page that cannot be read.
fn trace_text(process: &Process, base: u64, address: u64) -> Vec<u8> {
    const PAGE: u64 = 0x1000;
    let mut text = Vec::with_capacity(NAME_BYTES);
    let mut at = address + 8;
    while text.len() < NAME_BYTES {
        let n = (PAGE - at % PAGE).min((NAME_BYTES - text.len()) as u64) as usize;
        let mut piece = vec![0u8; n];
        if !process.read(base + at, &mut piece) {
            break;
        }
        text.extend_from_slice(&piece);
        at += n as u64;
    }
    text
}

/// Every script block in guest memory with a trace text, in address order.
/// Also the blocks whose name couldn't be read either way (caught mid-conversion, say), by address.
pub fn script_states(process: &Process, base: u64, range: (u64, u64)) -> (Vec<ScriptState>, Vec<u32>) {
    let mut found = Vec::new();
    let mut unread = Vec::new();
    each_readable(process, base, range.0, range.1, |at, chunk| {
        for (i, op) in chunk.as_chunks::<4>().0.iter().enumerate() {
            if *op != TRACE_OP && *op != [0x1C, 0x0F, 0x0D, 0xE0] {
                continue;
            }
            let address = at + 4 * i as u64;
            // Read again on its own: the text can run past this piece.
            match state_name(&trace_text(process, base, address)) {
                Some((name, entered)) => found.push(ScriptState { address: address as u32, name, entered }),
                None => unread.push(address as u32),
            }
        }
    });
    (found, unread)
}

/// The script states in the game's memory, entered or not.
fn states(o: &Options) -> Result<String, String> {
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let pattern = o.pattern.as_deref().map(Pattern::new).transpose().map_err(|e| format!("bad --pattern: {e}"))?;
    let mut lines = Vec::new();
    let (found, _) = script_states(&process, base, script_range(o)?);
    if !process.running() {
        return Err("the game exited during the read: the list is not all there".into());
    }
    for s in found {
        if pattern.as_ref().is_none_or(|p| p.is_match(&s.name)) {
            lines.push(format!("0x{:08X} {} {}", s.address, if s.entered { "entered" } else { "-      " }, s.name));
        }
    }
    if lines.is_empty() {
        return Err("no script states found (none loaded yet, or none matching --pattern)".into());
    }
    Ok(lines.join("\n"))
}

/// Said by `wait --state` (and exit code 3) when the state was entered at its first scan: before the
/// wait, or a copy left by an earlier load. Memory can't tell those apart.
const ALREADY: &str = " (already: before the wait, or an earlier load's copy)";

/// What `wait --state` makes of its scans. Freed memory can still hold an old load's blocks, already
/// entered, beside the live ones, so a block counts only as it changes: one seen not entered that
/// turns entered, or one that first shows up entered after the first scan (it loaded and ran during
/// the wait). Before anything, a state whose every copy is entered ran before the wait.
#[derive(Default)]
struct StateWait {
    /// Each block seen, by address: its name and whether it was entered then (all scripts, not
    /// only the matching ones, so reloads show). None before the first scan.
    seen: Option<HashMap<u32, (String, bool)>>,
    /// Blocks whose name couldn't be read at the first scan (mid-conversion, say): one of them read
    /// later as entered may have been entered before the wait, so it counts as already.
    unread_at_start: std::collections::HashSet<u32>,
}

/// "[Script]" of "[Script][State]".
fn script_of(name: &str) -> &str {
    name.find(']').map_or(name, |end| &name[..=end])
}

/// How far from a block seen loaded again its script's other blocks are taken to be part of the
/// same load (a script's blocks were within 16 KB of each other in training).
const LOAD_SPAN: u32 = 0x10000;

impl StateWait {
    /// The first scan's unreadable blocks (later calls are ignored).
    fn note_unread(&mut self, unread: &[u32]) {
        if self.seen.is_none() {
            self.unread_at_start = unread.iter().copied().collect();
        }
    }

    /// The blocks to read between full scans: every block of the scripts that have a matching state.
    fn addresses(&self, pattern: &Pattern) -> Vec<u32> {
        let Some(seen) = &self.seen else { return Vec::new() };
        let scripts: std::collections::HashSet<&str> =
            seen.values().filter(|(n, _)| pattern.is_match(n)).map(|(n, _)| script_of(n)).collect();
        seen.iter().filter(|(_, (n, _))| scripts.contains(script_of(n))).map(|(a, _)| *a).collect()
    }

    /// The matching state entered, and whether it was before the wait, or None to keep waiting.
    /// `found` is a full scan's blocks, or a re-read of some already seen.
    fn scan(&mut self, found: &[ScriptState], pattern: &Pattern) -> Option<(String, bool)> {
        let Some(seen) = &mut self.seen else {
            let mut copies: HashMap<&str, (usize, usize)> = HashMap::new(); // name -> (copies, entered)
            for s in found.iter().filter(|s| pattern.is_match(&s.name)) {
                let c = copies.entry(&s.name).or_default();
                c.0 += 1;
                c.1 += s.entered as usize;
            }
            let mut done: Vec<&str> = copies.iter().filter(|(_, c)| c.0 == c.1).map(|(n, _)| *n).collect();
            done.sort_unstable();
            if let Some(name) = done.first() {
                return Some((name.to_string(), true));
            }
            self.seen = Some(found.iter().map(|s| (s.address, (s.name.clone(), s.entered))).collect());
            return None;
        };
        // A block seen entered that reads not entered now was loaded again: its script's other
        // entered blocks nearby are from before that load, and count as not entered.
        let reloads: Vec<(u32, String)> = found.iter()
            .filter(|s| !s.entered && seen.get(&s.address).is_some_and(|(_, e)| *e))
            .map(|s| (s.address, script_of(&s.name).to_string()))
            .collect();
        for (at, script) in &reloads {
            for (address, (name, entered)) in seen.iter_mut() {
                if *entered && script_of(name) == script && address.abs_diff(*at) < LOAD_SPAN {
                    *entered = false;
                }
            }
        }
        for s in found {
            let matching = pattern.is_match(&s.name);
            match seen.get(&s.address).map(|(_, e)| *e) {
                Some(true) if s.entered => {} // entered before the wait
                Some(false) if s.entered && matching => return Some((s.name.clone(), false)),
                None if s.entered && matching => {
                    return Some((s.name.clone(), self.unread_at_start.contains(&s.address)));
                }
                _ => {
                    seen.insert(s.address, (s.name.clone(), s.entered));
                }
            }
        }
        None
    }
}

/// Until a script state matching the pattern has been entered (at once if one already was).
fn wait_state(o: &Options, pattern: &str) -> Result<String, String> {
    let pattern = Pattern::new(pattern).map_err(|e| format!("bad --state: {e}"))?;
    let scripts = script_range(o)?;
    let process = game_memory(&o.run_dir, false)?;
    let game = &process;
    let clock = Instant::now();
    // Straight after start the log may not have the guest memory line yet.
    let base = loop {
        match guest_base(&o.run_dir) {
            Ok(base) => break base,
            // Only a line not written yet can come while waiting; other errors are final.
            Err(e) if !(e.contains("no log yet") || e.contains("no guest memory line") || e.contains("not complete")) => return Err(e),
            Err(_) if game.running() && clock.elapsed() < Duration::from_secs(o.timeout) => {
                std::thread::sleep(Duration::from_millis(250)); // polling the log
            }
            Err(e) if game.running() => return Err(format!("{e} after {} s", o.timeout)),
            Err(_) => return Err("the game exited while waiting".into()),
        }
    };
    // The blocks waited on are read every 100 ms, and memory is scanned again every few seconds:
    // scripts load with their mission, and in one fresh run polling only the blocks found by the
    // first scan never saw a state that `states` showed as entered (why is not known).
    const RESCAN: Duration = Duration::from_secs(3);
    let mut tracker = StateWait::default();
    let mut scanned: Option<Instant> = None; // when the last full scan ended
    loop {
        let found: Vec<ScriptState> = if scanned.is_none_or(|t| t.elapsed() >= RESCAN) {
            let (found, unread) = script_states(&process, base, scripts);
            tracker.note_unread(&unread);
            scanned = Some(Instant::now());
            found // all scripts' blocks: the tracker needs them to see reloads
        } else {
            // Between scans, every block of the matching scripts seen so far, entered or not: one
            // loaded again in the same place shows as not entered, then entered, and counts.
            tracker.addresses(&pattern).into_iter().filter_map(|address| {
                let (name, entered) = state_name(&trace_text(&process, base, address as u64))?;
                Some(ScriptState { address, name, entered })
            }).collect()
        };
        if let Some((name, already)) = tracker.scan(&found, &pattern) {
            // Entered before the wait, or what is left of an earlier load: memory can't tell.
            let already = if already { ALREADY } else { "" };
            return Ok(format!("{:.1} s: {name}{already}", clock.elapsed().as_secs_f64()));
        }
        if !game.running() {
            return Err("the game exited while waiting".into());
        }
        if clock.elapsed() >= Duration::from_secs(o.timeout) {
            return Err(if tracker.seen.as_ref().is_none_or(|s| !s.values().any(|(n, _)| pattern.is_match(n))) {
                format!("no state matched in {} s", o.timeout)
            } else {
                format!("not entered in {} s", o.timeout)
            });
        }
        std::thread::sleep(Duration::from_millis(100)); // polling the game's memory
    }
}

fn stop(o: &Options) -> Result<String, String> {
    let (_, game) = game(&o.run_dir)?;
    if !game.kill() {
        return Err("the game could not be stopped".into());
    }
    fs::remove_file(o.run_dir.join("pid.txt")).map_err(|e| e.to_string())?;
    Ok("stopped".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_actions() {
        let o = parse(&args(&["start", "--run-dir", "r", "--exe", "e", "--game-root", "g", "--entry", "x",
                              "--extra", "--a=1", "--extra", "--b=2"])).unwrap();
        assert_eq!(o.extra, ["--a=1", "--b=2"]);
        assert_eq!((o.resolution.as_str(), o.adapter, o.timeout), ("1280x720", -1, 120));
        assert!(parse(&args(&["start", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["press", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["wait", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["wait", "--run-dir", "r", "--min-draws", "0"])).is_ok());
        assert!(parse(&args(&["wait", "--run-dir", "r", "--timeout", "x", "--pattern", "a"])).is_err());
        assert!(parse(&args(&["jump", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["stop"])).is_err());
        assert!(parse(&args(&["states", "--run-dir", "r", "--state", "x"])).is_err());
        assert!(parse(&args(&["scan", "--run-dir", "r", "--range", "0:1", "--tolerance", "1"])).is_err());
        assert!(parse(&args(&["wait", "--run-dir", "r", "--state", "x", "--pattern", "y"])).is_err());
        assert!(parse(&args(&["peek", "--run-dir", "r", "--address", "0", "--length", "4"])).is_ok());
    }

    #[test]
    fn reads_script_state_names() {
        let entered = b"[Script_A][State_1] a comment\0";
        assert_eq!(state_name(entered), Some(("[Script_A][State_1]".into(), true)));
        // Not run yet: each 4 bytes reversed.
        let loaded: Vec<u8> = entered.chunks(4).flat_map(|c| c.iter().rev().copied()).collect();
        assert_eq!(state_name(&loaded), Some(("[Script_A][State_1]".into(), false)));
        assert_eq!(state_name(b"\x01\x02\x03\x04"), None);
        assert_eq!(state_name(b"[only one]"), None);
        // A one-letter script name: the stored form must still read as not entered.
        let short = b"[A][Go] x\0\0\0";
        let stored: Vec<u8> = short.chunks(4).flat_map(|c| c.iter().rev().copied()).collect();
        assert_eq!(state_name(short), Some(("[A][Go]".into(), true)));
        assert_eq!(state_name(&stored), Some(("[A][Go]".into(), false)));
    }

    #[test]
    fn reads_hex_bytes() {
        assert_eq!(hex_bytes("0A1b 2c"), Ok(vec![0x0A, 0x1B, 0x2C]));
        assert_eq!(hex_bytes("0x3F800000"), Ok(vec![0x3F, 0x80, 0x00, 0x00]));
        assert!(hex_bytes("+F").is_err());
        assert!(hex_bytes("0é0").is_err()); // even length, so the hex-digit check is what refuses it
        assert!(hex_bytes("ABC").is_err());
        assert!(hex_bytes("").is_err());
    }

    #[test]
    fn waits_only_for_changes() {
        let at = |address: u32, name: &str, entered: bool| ScriptState { address, name: name.into(), entered };
        let p = |text: &str| Pattern::new(text).unwrap();
        // Every copy entered at the start: ran before.
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[at(1, "[S][A]", true)], &p("A")), Some(("[S][A]".into(), true)));
        // An entered stale copy beside a live one not entered: keep waiting, then the live one turns.
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[at(1, "[S][A]", true), at(2, "[S][A]", false)], &p("A")), None);
        assert_eq!(w.scan(&[at(1, "[S][A]", true), at(2, "[S][A]", false)], &p("A")), None);
        assert_eq!(w.scan(&[at(1, "[S][A]", true), at(2, "[S][A]", true)], &p("A")), Some(("[S][A]".into(), false)));
        // Not loaded at first; loaded and run between two scans: entered during the wait.
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[], &p("B")), None);
        assert_eq!(w.scan(&[at(5, "[S][B]", true)], &p("B")), Some(("[S][B]".into(), false)));
        // Loaded again at an address where an entered copy was: watched anew, then entered.
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[at(7, "[S][C]", true), at(8, "[S][C]", false)], &p("C")), None);
        assert_eq!(w.scan(&[at(7, "[S][C]", false), at(8, "[S][C]", false)], &p("C")), None);
        assert_eq!(w.scan(&[at(7, "[S][C]", true), at(8, "[S][C]", false)], &p("C")), Some(("[S][C]".into(), false)));
        // Loaded again and entered between two reads, so never seen not entered: another block of
        // the same script reads not entered again, which shows the reload.
        let mut w = StateWait::default();
        let first = [at(0x100, "[T][A]", true), at(0x140, "[T][Z]", true), at(0x9000_0000, "[T][A]", false)];
        assert_eq!(w.scan(&first, &p("A")), None);
        assert_eq!(w.scan(&[at(0x100, "[T][A]", true), at(0x140, "[T][Z]", false)], &p("A")),
                   Some(("[T][A]".into(), false)));
        // A stale copy far from the reload stays stale.
        let mut w = StateWait::default();
        let first = [at(0x100, "[T][A]", true), at(0x8000_0000, "[T][Z]", true), at(0x9000_0000, "[T][A]", false)];
        assert_eq!(w.scan(&first, &p("A")), None);
        assert_eq!(w.scan(&[at(0x8000_0000, "[T][Z]", false), at(0x100, "[T][A]", true)], &p("A")), None);
        // Unreadable at the first scan (mid-conversion), entered later: it may have run before.
        let mut w = StateWait::default();
        w.note_unread(&[9]);
        assert_eq!(w.scan(&[], &p("D")), None);
        assert_eq!(w.scan(&[at(9, "[S][D]", true)], &p("D")), Some(("[S][D]".into(), true)));
    }

    #[test]
    fn reads_frame_stats() {
        assert_eq!(draws("[12] GRAW native: frames 120 | per frame: draws 812.5, uploads 3"), Some(812.5));
        assert_eq!(draws("GRAW native: frames x | per frame: draws 5"), None);
        assert_eq!(draws("frames 120"), None);
    }
}
