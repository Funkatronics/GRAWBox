//! Runs a game build for a test driven step by step: start it, look at a capture, send a press,
//! repeat. Presses go through the autopilot driver's live file, so they happen when sent, not on a
//! clock. Captures and logs hold game content: use an untracked run folder.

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
    cargo xtask live wait --run-dir <folder> [--pattern <regex>] [--min-draws <n>] [--timeout 120]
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
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut o = Options { resolution: "1280x720".into(), adapter: -1, timeout: 120, ..Default::default() };
    let mut run_dir = None;
    let mut it = arguments.iter();
    while let Some(a) = it.next() {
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
            _ if o.action.is_empty() && !a.starts_with('-') => o.action = a.clone(),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    if !["start", "press", "shot", "wait", "stop"].contains(&o.action.as_str()) {
        return Err(format!("unknown action \"{}\" (start, press, shot, wait or stop)", o.action));
    }
    let run_dir = run_dir.ok_or("--run-dir is needed")?;
    o.run_dir = std::path::absolute(&run_dir).map_err(|e| format!("{run_dir}: {e}"))?;
    match o.action.as_str() {
        "start" if o.exe.is_none() || o.game_root.is_none() || o.entry.is_none() => {
            Err("start needs --exe, --game-root and --entry".into())
        }
        "press" if o.line.is_none() => Err("press needs --line".into()),
        "wait" if o.pattern.is_none() && o.min_draws.is_none() => Err("wait needs --pattern or --min-draws".into()),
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
            _ => stop(&options),
        });
    match result {
        Ok(message) => {
            println!("{message}");
            0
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
            partial =
                f.seek(SeekFrom::Start(offset - 1)).and_then(|_| f.read_exact(&mut last)).is_ok() && last[0] != b'\n';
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
                let complete =
                    if exited { Some(bytes.len()) } else { bytes.iter().rposition(|&b| b == b'\n').map(|i| i + 1) };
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
        let o = parse(&args(&[
            "start",
            "--run-dir",
            "r",
            "--exe",
            "e",
            "--game-root",
            "g",
            "--entry",
            "x",
            "--extra",
            "--a=1",
            "--extra",
            "--b=2",
        ]))
        .unwrap();
        assert_eq!(o.extra, ["--a=1", "--b=2"]);
        assert_eq!((o.resolution.as_str(), o.adapter, o.timeout), ("1280x720", -1, 120));
        assert!(parse(&args(&["start", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["press", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["wait", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["wait", "--run-dir", "r", "--min-draws", "0"])).is_ok());
        assert!(parse(&args(&["wait", "--run-dir", "r", "--timeout", "x", "--pattern", "a"])).is_err());
        assert!(parse(&args(&["jump", "--run-dir", "r"])).is_err());
        assert!(parse(&args(&["stop"])).is_err());
    }

    #[test]
    fn reads_frame_stats() {
        assert_eq!(draws("[12] GRAW native: frames 120 | per frame: draws 812.5, uploads 3"), Some(812.5));
        assert_eq!(draws("GRAW native: frames x | per frame: draws 5"), None);
        assert_eq!(draws("frames 120"), None);
    }
}
