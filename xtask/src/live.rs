//! Runs a game build for a test driven step by step: start it, look at a capture, send a press,
//! repeat. Presses go through the autopilot driver's live file, so they happen when sent, not on a
//! clock. Captures and logs hold game content: use an untracked run folder.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::pattern::Pattern;
use crate::win::{self, Process};

const USAGE: &str = "\
Run a game build step by step: start it, look at a capture, send a press, repeat.

    cargo xtask live start --run-dir <folder> --exe <program> --game-root <folder> --entry <executable>
                           [--user-root <folder>] [--cache-root <folder>] [--resolution 1280x720]
                           [--adapter -1] [--extra --setting=value]...
    cargo xtask live press --run-dir <folder> --line \"A hold 0.2\"   pad lines without their time, as a plan's press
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
    cargo xtask live watch --run-dir <folder> --address <guest address> [--length 4] [--seconds 10] [--most 1000]
                          the game functions that write there (attached as a debugger meanwhile; killed
                          rather than stopped with Ctrl+C, it leaves the breakpoint armed: the game may crash)
    cargo xtask live pointers --run-dir <folder> --address <guest address> [--depth 3] [--offset 0x400]
                          pointer paths from the program's data to there, as [[0x82..]+0x..]+0x..
    cargo xtask live goto --run-dir <folder> --x X --y Y [--radius 1] [--timeout 120] [--object P]
                          walk the player to a point, turning the view towards it (--object: the pointer
                          path to the object with the player and camera; GRAW 1's by default)
    cargo xtask live look --run-dir <folder>   the player's position and where the view looks (degrees)
    cargo xtask live views --run-dir <folder>  camera matrices near the characters (when look fails)
    cargo xtask live characters --run-dir <folder> [--radius 6] [--object <path>]  positions laid out as characters keep theirs near the player
    cargo xtask live menu --run-dir <folder>   GRAW 1's front end from its memory: the menu's title, the picked button
    cargo xtask live texts --run-dir <folder> [--pattern <regex>]   GUI labels' texts (menus, HUD prompts) and their nodes
    cargo xtask live nodes --run-dir <folder>   the GUI nodes the HUD shows, by id
    cargo xtask live buttons --run-dir <folder>   every menu button: its text and state word (+0x50: picked 0x00400001, greyed 0x40000000)
    cargo xtask live turn --run-dir <folder> --yaw DEG [--pitch DEG] [--aim] [--tolerance 1] [--timeout 120]
                          turn the view to a heading; --aim holds the aim while turning and after
    cargo xtask live plan --run-dir <folder> --file <plan> [--from N] [--skip N[,N...]]
                          play a plan: one step a line (walking, turning, cover, shooting, orders),
                          each ending on `until <state> [seconds]` if given (the steps: parse_plan in live.rs);
                          --skip: those steps are not run, as if tried and missed, so the fallback after runs
    cargo xtask live record --run-dir <folder> [--out record.txt] [--timeout 120]
                          while a person plays: position, view and script states, for writing a plan
    cargo xtask live playtest --run-dir <folder> --file <plan> [--from N] [--skip N[,N...]] plus start's options
                          start, wait for drawing, A on the Campaign menu and on the Missions list (each
                          checked on screen first) into training, play the plan, then
                          stop the game whatever happened. GRAW 1 training: tools/plans/graw1-training.txt
    cargo xtask live stop --run-dir <folder>

--address also takes a pointer path: [[0x82653E40]+0x10]+0x1DC reads the word at 0x82653E40 (big-endian),
adds 0x10, reads the word there and adds 0x1DC.

start: put grawbox-recipes.bin beside the program first, or every shader compiles when first drawn.
The cache defaults to <run folder>\\cache; pass a shared one to keep compiled pipelines between runs.
--user-root is copied into the run folder, so the saves there stay as they were. Frame stats are
logged every 60 frames, unless GRAWBOX_D3D_STATS_FRAMES is already set (0 turns them off).

wait: until a new line of the run's log matches the pattern (case-sensitive; literals, . [ ] \\d \\w \\s,
* + ?, ^ $, | and groups), or a frame has at least n draws on average; with both, whichever comes
first. Fails on timeout or when the game exits. Wait for what the game shows (wait, or shot and look),
never a fixed time.
";

#[derive(Default, Clone)]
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
    /// playtest: the whole run's hard limit in seconds; the game is stopped when it passes.
    limit: Option<u64>,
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
    seconds: Option<u64>,
    most: Option<usize>,
    depth: Option<usize>,
    offset: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    radius: Option<f64>,
    object: Option<String>,
    yaw: Option<f64>,
    pitch: Option<f64>,
    aim: bool,
    /// Not an option: turn pushes harder when the view stalls short of the target (aim-at only:
    /// a scoped view needs it, a lean out of cover never settles with it).
    push_harder: bool,
    file: Option<String>,
    from: Option<usize>,
    /// Plan steps not run (their states then not reached): to make a fallback block run.
    skip: Vec<usize>,
    state: Option<String>,
    scripts: Option<String>,
}

/// The options each action takes besides --run-dir; any other is refused, not ignored.
fn allowed(action: &str) -> &'static [&'static str] {
    match action {
        "start" => {
            &["--exe", "--game-root", "--entry", "--user-root", "--cache-root", "--resolution", "--adapter", "--extra"]
        }
        "press" => &["--line"],
        "shot" => &["--name"],
        "wait" => &["--pattern", "--min-draws", "--state", "--timeout", "--scripts"],
        "peek" => &["--address", "--length", "--out"],
        "poke" => &["--address", "--bytes"],
        "scan" => &["--float", "--tolerance", "--range", "--next", "--within", "--compare", "--word", "--out"],
        "states" => &["--pattern", "--scripts"],
        "watch" => &["--address", "--length", "--seconds", "--most"],
        "pointers" => &["--address", "--depth", "--offset"],
        "goto" => &["--x", "--y", "--radius", "--timeout", "--object"],
        "look" => &["--object"],
        "views" => &[],
        "characters" => &["--radius", "--object"],
        "menu" => &[],
        "texts" => &["--pattern"],
        "nodes" => &[],
        "buttons" => &[],
        "turn" => &["--yaw", "--pitch", "--aim", "--tolerance", "--timeout", "--object"],
        "plan" => &["--file", "--from", "--skip", "--object", "--scripts"],
        "playtest" => &[
            "--exe",
            "--game-root",
            "--entry",
            "--user-root",
            "--cache-root",
            "--resolution",
            "--adapter",
            "--extra",
            "--file",
            "--from",
            "--skip",
            "--object",
            "--scripts",
            "--limit",
        ],
        "record" => &["--out", "--timeout", "--object", "--scripts"],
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
        // A finite number (no nan or inf: a position, angle or radius of those steers nowhere).
        fn real(a: &str, v: String) -> Result<f64, String> {
            v.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| format!("{a} needs a number, not {v}"))
        }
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
            "--limit" => o.limit = Some(number(a, value()?)?),
            "--address" => o.address = Some(value()?),
            "--length" => o.length = Some(value()?),
            "--out" => o.out = Some(value()?),
            "--bytes" => o.bytes = Some(value()?),
            "--float" => o.float = Some(real(a, value()?)?),
            "--tolerance" => o.tolerance = Some(real(a, value()?)?),
            "--within" => o.within = Some(value()?),
            "--range" => o.range = Some(value()?),
            "--compare" => o.compare = Some(value()?),
            "--word" => o.word = Some(value()?),
            "--next" => o.next = Some(value()?),
            "--seconds" => o.seconds = Some(number(a, value()?)?),
            "--most" => o.most = Some(number(a, value()?)?),
            "--depth" => o.depth = Some(number(a, value()?)?),
            "--offset" => o.offset = Some(value()?),
            "--x" => o.x = Some(real(a, value()?)?),
            "--y" => o.y = Some(real(a, value()?)?),
            "--radius" => o.radius = Some(real(a, value()?)?),
            "--object" => o.object = Some(value()?),
            "--yaw" => o.yaw = Some(real(a, value()?)?),
            "--pitch" => o.pitch = Some(real(a, value()?)?),
            "--aim" => o.aim = true,
            "--file" => o.file = Some(value()?),
            "--from" => o.from = Some(number(a, value()?)?),
            "--skip" => {
                o.skip = value()?.split(',').map(|n| number(a, n.trim().to_string())).collect::<Result<_, _>>()?
            }
            "--state" => o.state = Some(value()?),
            "--scripts" => o.scripts = Some(value()?),
            _ if o.action.is_empty() && !a.starts_with('-') => o.action = a.clone(),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    if ![
        "start",
        "press",
        "shot",
        "wait",
        "peek",
        "poke",
        "scan",
        "states",
        "watch",
        "pointers",
        "goto",
        "look",
        "views",
        "characters",
        "menu",
        "texts",
        "nodes",
        "buttons",
        "turn",
        "plan",
        "playtest",
        "record",
        "stop",
    ]
    .contains(&o.action.as_str())
    {
        return Err(format!("unknown action \"{}\" (start, press, shot, wait, peek, poke, scan, states, watch, pointers, goto, look, views, characters, menu, texts, nodes, buttons, turn, plan, playtest, record or stop)", o.action));
    }
    // --timeout is taken by every action, as before (only wait and the controllers use it).
    if let Some(a) = given.iter().find(|a| a.as_str() != "--timeout" && !allowed(&o.action).contains(&a.as_str())) {
        return Err(format!("{} takes no {a}", o.action));
    }
    if o.action == "scan" && o.tolerance.is_some() && o.float.is_none() {
        return Err("--tolerance goes with --float".into());
    }
    let run_dir = run_dir.ok_or("--run-dir is needed")?;
    o.run_dir = std::path::absolute(&run_dir).map_err(|e| format!("{run_dir}: {e}"))?;
    match o.action.as_str() {
        "start" | "playtest" if o.exe.is_none() || o.game_root.is_none() || o.entry.is_none() => {
            Err(format!("{} needs --exe, --game-root and --entry", o.action))
        }
        "press" if o.line.is_none() => Err("press needs --line".into()),
        "peek" | "poke" | "watch" | "pointers" if o.address.is_none() => Err(format!("{} needs --address", o.action)),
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
            "watch" => watch(&options),
            "pointers" => pointers(&options),
            "goto" => goto(&options),
            "look" => look(&options),
            "views" => views(&options),
            "characters" => characters(&options),
            "menu" => menu(&options),
            "texts" => texts(&options),
            "nodes" => gui_nodes(&options),
            "buttons" => buttons(&options),
            // As its own command, LT (held by aim_on until let go) is held two seconds more, for a
            // shot, then let go: no later command knows it is held.
            "turn" => {
                let turned = turn(&options);
                // The 2 s held on for a shot only after a turn that worked; after a failed one LT is let go.
                let lines: &[&str] =
                    if turned.is_ok() { &["release triggers", "trigger 1 0 hold 2"] } else { &["release triggers"] };
                let released = if options.aim { send_lines(&options.run_dir, lines).map(|_| ()) } else { Ok(()) };
                match (turned, released) {
                    (turned, Ok(())) => turned,
                    (Ok(said), Err(e)) => Err(format!("{said}; but LT could not be let go: {e}")),
                    (Err(t), Err(e)) => Err(format!("{t}; and LT could not be let go: {e}")),
                }
            }
            "plan" => {
                on_stop(&options.run_dir, false);
                plan(&options)
            }
            // Its console stop (the game too) is set by start, at the launch: not before start has
            // checked that no game of an earlier run is still up here.
            "playtest" => playtest(&options),
            "record" => record(&options),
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
    // "no longer running" only when known: start() starts over it and stop() forgets the game on
    // it. A process that refuses terminate rights is told apart by its start time, read with query
    // rights alone: the same is this run's game, out of reach (started elevated, say), and refused
    // on; another start time, or none (query rights refused), is another process, and pid.txt
    // stale. One opened that gives no start time can't be told apart: refused on.
    match Process::open_or_gone(id) {
        Ok(p) if p.running() && p.start_time() == Some(started) => Ok((id, p)),
        Ok(p) if !p.running() => Err("the game is no longer running".into()),
        Ok(p) if p.start_time().is_some() => Err("the game is no longer running (its id is another process now)".into()),
        Ok(_) => Err(format!("process {id} gives no start time: it can't be told from the game, which may still run")),
        Err(true) => Err("the game is no longer running".into()),
        Err(false) => match Process::open_query(id).and_then(|q| q.start_time()) {
            Some(t) if t == started => Err(format!("the game runs but can't be stopped from here (process {id} refuses terminate rights: started elevated?)")),
            Some(_) => Err("the game is no longer running (its id is another process now)".into()),
            // Query rights are given on every process of the same user, elevated too: one that
            // refuses them (System's, a service's) isn't a game this user started.
            None => Err(format!("the game is no longer running (process {id} refuses even query rights: not a game this user started)")),
        },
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
        Some(p) if p.start_time().is_some() => {
            Err("the game is no longer running (its id is another process now)".into())
        }
        Some(_) => Err("the game's start time could not be checked on its memory handle".into()),
        None => Err("the game's memory cannot be opened (it may have just exited)".into()),
    }
}

/// A file the tools write or read for a run: a relative path is in the run folder, so nothing taken
/// from the game's memory lands in the working directory (the repository, often).
fn in_run(run_dir: &Path, p: &str) -> String {
    let path = Path::new(p);
    if path.is_absolute() {
        p.to_string()
    } else {
        run_dir.join(path).display().to_string()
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
    // Only with no game here, or one known gone (game() says when an id isn't this run's game):
    // pid.txt is the only way to a running one.
    match game(&o.run_dir) {
        Ok(_) => return Err("a game started here is still running: live stop first".into()),
        // An unreadable pid.txt names no game (written whole by start, so not one of ours).
        Err(e)
            if e.starts_with("no game started")
                || e.starts_with("the game is no longer running")
                || e.starts_with("pid.txt is not readable") => {}
        Err(e) => return Err(format!("{e}; not started over it")),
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
            eprintln!(
                "note: {} or {} is held open, so the last run's log is not kept",
                log.display(),
                previous.display()
            );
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

    let mut args = vec![
        format!("--title.game_root={}", game_root.display()),
        format!("--title.entry={}", o.entry.as_deref().unwrap_or_default()),
        format!("--app.user_root={}", user.display()),
        format!("--app.cache_root={}", cache.display()),
        "--gpu.driver=d3d12".into(),
        format!("--gpu.d3d12.adapter={}", o.adapter),
        "--ui.fullscreen=false".into(),
        format!("--ui.resolution={}", o.resolution),
        format!("--log.file_name={}", o.run_dir.join("run.log").display()),
        "--hid.drivers=autopilot".into(),
    ];
    args.extend(o.extra.iter().cloned());
    // The resolution the game takes: the last given (an --extra one comes after ours), for the crop.
    let resolution =
        o.extra.iter().rev().find_map(|a| a.strip_prefix("--ui.resolution=")).unwrap_or(&o.resolution).to_string();
    let mut env = vec![("GRAWBOX_PAD_LIVE".to_string(), pad.clone().into_os_string())];
    // Frame stats every 60 frames (about a second), for wait --min-draws; a caller's value stays,
    // even 0, which turns them off.
    if std::env::var_os("GRAWBOX_D3D_STATS_FRAMES").is_none_or(|v| v.is_empty()) {
        env.push(("GRAWBOX_D3D_STATS_FRAMES".into(), "60".into()));
    }
    // Not std's Command: that hands the game this process's handles, the caller's output pipe among
    // them, and a caller reading the output would wait as long as the game runs.
    // A console stop from here on stops the game (by STARTED, set while it is still suspended, until
    // pid.txt names it), as in a playtest: a Ctrl+C mid-start must not leave a game nothing names.
    // Not before the check above: a game still running here is not this start's to stop.
    on_stop(&o.run_dir, true);
    let started = win::start_detached(&exe, &args, &o.run_dir, &env, |id| STARTED.store(id, Ordering::SeqCst));
    // A failed start forgets its id too (start_detached has stopped that game): a console stop
    // later must not take the id, perhaps reused, for it.
    let (id, game) = started.inspect_err(|_| STARTED.store(0, Ordering::SeqCst))?;
    // Only until pid.txt names the game (or the start failed): later, an id reused by another
    // process must not be what a console stop kills.
    let recorded = (|| {
        // Its own handle (start_detached): it can always be stopped by it, even untimed.
        let started = match game.start_time() {
            Some(t) => {
                STARTED_AT.store(t, Ordering::SeqCst);
                t
            }
            None if !game.running() => return Err("the game exited at once".into()),
            None => {
                let stopped = game.kill();
                let after =
                    if stopped { "it was stopped".to_string() } else { format!("it may still run, process {id}") };
                return Err(format!("the game's start time could not be read; {after}"));
            }
        };
        // pid.txt first, so a console stop from now on finds the game; then the picture's shape, for
        // captures by later commands (frame). A write that fails stops the game it just started.
        // Written whole or not at all (a rename over it): an unreadable pid.txt is never one of
        // start's, and names no game.
        let written = fs::write(o.run_dir.join("pid.txt.new"), format!("{id} {started}"))
            .and_then(|_| fs::rename(o.run_dir.join("pid.txt.new"), o.run_dir.join("pid.txt")))
            .and_then(|_| fs::write(o.run_dir.join("resolution.txt"), &resolution))
            .map_err(|e| e.to_string());
        if let Err(e) = written {
            let stopped = game.kill();
            if stopped {
                let _ = fs::remove_file(o.run_dir.join("pid.txt"));
            }
            return Err(format!("{e} (the game {})", if stopped { "was stopped" } else { "could not be stopped" }));
        }
        Ok(format!("started, process {id}"))
    })();
    STARTED.store(0, Ordering::SeqCst);
    STARTED_AT.store(0, Ordering::SeqCst);
    recorded
}

/// The game's picture in its window, cropped to the shape of the resolution it was started with
/// (resolution.txt; 16:9 when not there).
fn frame(run_dir: &Path, window: win::HWND) -> Result<(u32, u32, Vec<u8>), String> {
    let text = fs::read_to_string(run_dir.join("resolution.txt")).unwrap_or_default();
    let shape = text.trim().split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    win::capture_frame(window, shape.filter(|&(w, h): &(u32, u32)| w > 0 && h > 0).unwrap_or((16, 9)))
}

/// The run folder of a plan or playtest, and whether to stop its game, for stopped().
static STOPPING: std::sync::OnceLock<(PathBuf, bool)> = std::sync::OnceLock::new();

/// The game this process started (0 before): a console stop can come before pid.txt names it.
static STARTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Its start time once read (0 before): an id reused by another process since is not killed.
static STARTED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A plan or playtest stopped from its console (Ctrl+C, the window closed): the pad is let go of
/// (LT can be held 10 minutes, a stick 30 s), and a playtest's game stopped, as it would have been.
unsafe extern "system" fn stopped(_kind: u32) -> i32 {
    if let Some((run_dir, game_too)) = STOPPING.get() {
        // Held and queued alike, as the last write: a write under way finishes first (the lock),
        // and none after it gets through (the flag).
        let _writing = PAD_WRITE.lock().unwrap_or_else(|e| e.into_inner());
        PAD_STOPPED.store(true, Ordering::SeqCst);
        let _ = write_lines(run_dir, &["release all", "cancel"]);
        if *game_too {
            // Started by this process and not yet written down (pid.txt missing, or an old one of
            // a game gone): stopped by its id, whatever pid.txt says.
            let id = STARTED.load(Ordering::SeqCst);
            if id != 0 {
                // Before its start time is read the game is microseconds old: taken as it.
                let at = STARTED_AT.load(Ordering::SeqCst);
                if let Some(p) = Process::open(id).filter(|p| at == 0 || p.start_time() == Some(at)) {
                    // pid.txt may already name it (written, STARTED not yet cleared): removed with it.
                    let names_it = fs::read_to_string(run_dir.join("pid.txt"))
                        .is_ok_and(|t| t.split_whitespace().next() == Some(id.to_string().as_str()));
                    if p.kill() && names_it {
                        let _ = fs::remove_file(run_dir.join("pid.txt"));
                    }
                }
            } else if let Ok((_, game)) = game(run_dir) {
                if game.kill() {
                    let _ = fs::remove_file(run_dir.join("pid.txt"));
                }
            }
        }
    }
    0 // not handled: the process ends as it would have
}

fn on_stop(run_dir: &Path, game_too: bool) {
    if STOPPING.set((run_dir.to_path_buf(), game_too)).is_ok() {
        win::on_console_stop(stopped);
    }
}

fn press(o: &Options) -> Result<String, String> {
    game(&o.run_dir)?;
    // Checked as a plan's press is: the driver drops a line it doesn't take without a word.
    let text = o.line.as_deref().unwrap_or_default();
    if !pad_lines(text) {
        return Err(format!("not a pad line the driver takes: {text}"));
    }
    send_lines(&o.run_dir, &text.split(';').collect::<Vec<_>>())
}

/// A step's failure, and a stick that then could not be let go too: the step's reason first, not
/// lost behind the pad file's error.
fn and_let_go(failed: String, released: Result<String, String>) -> String {
    match released {
        Ok(_) => failed,
        Err(e) => format!("{failed}; and the stick could not be let go: {e}"),
    }
}

/// Lets go of sticks (the driver's release line: left, right or left+right), then waits out its
/// 50 ms read and a frame. Only those the caller held: a hold set by an earlier step stays.
fn stop_stick(run_dir: &Path, sticks: &str) -> Result<String, String> {
    let sent = send(run_dir, &format!("release {sticks}"))?;
    std::thread::sleep(Duration::from_millis(100));
    Ok(sent)
}

/// Holds a stick at (x, y) until it is let go of (`release`) or held elsewhere, as a person holds
/// it: the earlier hold is let go of in the same write, so there is no gap between them. 30 s at
/// most, in case the caller dies holding it.
fn hold_stick(run_dir: &Path, right: bool, x: f64, y: f64) -> Result<String, String> {
    let (part, line) = if right {
        ("right", format!("stick 0 0 {x:.2} {y:.2} hold 30"))
    } else {
        ("left", format!("stick {x:.2} {y:.2} 0 0 hold 30"))
    };
    if x == 0.0 && y == 0.0 {
        return send(run_dir, &format!("release {part}"));
    }
    // Not written: the earlier hold is still on, up to 30 s. A release is tried before saying so.
    send_lines(run_dir, &[&format!("release {part}"), &line]).inspect_err(|_| {
        let _ = send(run_dir, &format!("release {part}"));
    })
}

/// Whether LT is held by aim_on (one held line, let go by aim_off).
static AIM_HELD: AtomicBool = AtomicBool::new(false);

/// Holds LT to aim, as a person holds it: one held line, not sent again while it is held. RT taps
/// go on top of it (the driver takes the stronger trigger of each). True if it was pressed just now,
/// so the caller can wait for the aim (or the lean out of cover) to come up. Held 10 minutes: it
/// must not run out while AIM_HELD says it is held (an order_at can aim for 40 s); aim_off, the
/// plan after a step, or the game stopping lets go of it.
fn aim_on(run_dir: &Path) -> Result<bool, String> {
    if AIM_HELD.load(Ordering::SeqCst) {
        return Ok(false);
    }
    // Held only once the line is written: a failed write leaves the next aim_on to press it.
    send(run_dir, "trigger 1 0 hold 600")?;
    AIM_HELD.store(true, Ordering::SeqCst);
    Ok(true)
}

/// Lets go of LT (and any RT tap still on), if aim_on holds it.
fn aim_off(run_dir: &Path) -> Result<(), String> {
    // The flag is let go by the write itself (write_lines), so a failed one leaves it set.
    if AIM_HELD.load(Ordering::SeqCst) {
        send(run_dir, "release triggers")?;
    }
    Ok(())
}

/// Whether the autopilot driver takes a pad line (without its time): `stick LX LY RX RY`,
/// `trigger L R` or buttons joined by +, then optionally `hold S`; or `release` and the parts it
/// lets go of (left, right, triggers, buttons or all, joined by +); or `cancel`. It drops other
/// lines silently.
pub fn pad_line(line: &str) -> bool {
    const BUTTONS: [&str; 14] =
        ["UP", "DOWN", "LEFT", "RIGHT", "START", "BACK", "LS", "RS", "LB", "RB", "A", "B", "X", "Y"];
    let words: Vec<&str> = line.split_whitespace().collect();
    // Plain finite numbers: the driver reads with >> double, which takes no nan or inf.
    let numbers = |w: &[&str]| w.iter().all(|a| a.parse::<f64>().is_ok_and(f64::is_finite));
    if words == ["cancel"] {
        return true;
    }
    if words.first() == Some(&"release") {
        const PARTS: [&str; 5] = ["left", "right", "triggers", "buttons", "all"];
        return words.len() == 2 && words[1].split('+').all(|p| PARTS.contains(&p));
    }
    let rest = match words.first() {
        Some(&"stick") if words.len() >= 5 && numbers(&words[1..5]) => &words[5..],
        Some(&"trigger") if words.len() >= 3 && numbers(&words[1..3]) => &words[3..],
        Some(b) if b.split('+').all(|n| BUTTONS.contains(&n)) => &words[1..],
        _ => return false,
    };
    rest.is_empty() || (rest.len() == 2 && rest[0] == "hold" && numbers(&rest[1..]) && !rest[1].starts_with('-'))
}

/// Pad lines separated by `;`: each a pad_line, those after the first optionally led by `at T`,
/// T seconds (0 to 30) after the first. A plan's press or repeat of several timed inputs.
pub fn pad_lines(text: &str) -> bool {
    text.split(';').enumerate().all(|(i, part)| {
        let words: Vec<&str> = part.split_whitespace().collect();
        match words.as_slice() {
            ["at", t, rest @ ..] if i > 0 => {
                t.parse::<f64>().is_ok_and(|t| (0.0..=30.0).contains(&t)) && pad_line(&rest.join(" "))
            }
            _ => pad_line(part),
        }
    })
}

/// How long pad lines (as pad_lines takes them) last: the latest `at T` plus `hold S` of any.
fn press_length(text: &str) -> f64 {
    text.split(';')
        .map(|part| {
            let words: Vec<&str> = part.split_whitespace().collect();
            let (at, rest) = match words.as_slice() {
                ["at", t, rest @ ..] => (t.parse().unwrap_or(0.0), rest),
                rest => (0.0, rest),
            };
            let hold = match rest {
                [.., "hold", s] => s.parse().unwrap_or(0.0),
                // The driver holds a line without a time 0.15 s (kDefaultHold); a release or cancel none.
                ["release", ..] | ["cancel"] | [] => 0.0,
                _ => 0.15,
            };
            at + hold
        })
        .fold(0.0, f64::max)
}

/// Hands a pad script line (without its time) to the autopilot driver.
fn send(run_dir: &Path, line: &str) -> Result<String, String> {
    send_lines(run_dir, &[line])
}

/// Held while a write to the pad file is made: the console stop handler takes it too, so its
/// release can't be overtaken by a write already under way.
static PAD_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Set by the console stop handler: no write after its release.
static PAD_STOPPED: AtomicBool = AtomicBool::new(false);

/// Several lines in one write: the driver reads them together, at the same moment, or a line led
/// by `at T` T seconds later.
fn send_lines(run_dir: &Path, lines: &[&str]) -> Result<String, String> {
    // Any command that sends input lets go of it when stopped from the console (a plan or
    // playtest registered first, with its own say on the game).
    on_stop(run_dir, false);
    let _writing = PAD_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    if PAD_STOPPED.load(Ordering::SeqCst) {
        return Err("stopped from the console: nothing more is sent".into());
    }
    write_lines(run_dir, lines)
}

/// The write itself (send_lines; the stop handler calls it holding PAD_WRITE).
fn write_lines(run_dir: &Path, lines: &[&str]) -> Result<String, String> {
    // Words split as pad_lines checks them (any whitespace): `at T rest`, or a line now.
    let text: String = lines
        .iter()
        .map(|l| {
            let words: Vec<&str> = l.split_whitespace().collect();
            match words.as_slice() {
                ["at", t, rest @ ..] if !rest.is_empty() => format!("{t} {}\r\n", rest.join(" ")),
                _ => format!("0 {}\r\n", words.join(" ")),
            }
        })
        .collect();
    // LT let go by any line (a plan's own `press release triggers` too): aim_on presses it again.
    // Marked let go only once written: a failed write leaves it held, and aim_off to try again.
    // A queued one (`at T`) too: the driver never drops a queued release (it runs at its time, or a
    // `cancel` brings it forward, as the plan sends after every step), so LT is taken as let go at
    // most T early, and aim_on presses it again rather than shoot from the hip.
    let lets_go_of_lt = text.lines().any(|l| {
        let mut words = l.split_whitespace().skip(1);
        words.next() == Some("release") && words.any(|w| w.split('+').any(|p| p == "triggers" || p == "all"))
    });
    let line = lines.join("; ");
    let pad = run_dir.join("pad-live.txt");
    // The driver reads the file every 50 ms and can have it open: opening is tried again for a
    // moment. Not the write: one that failed partway has appended lines the driver will run, and
    // writing it all again would run them twice.
    let mut tries = 0;
    loop {
        let opened = OpenOptions::new().append(true).create(true).open(&pad);
        let written = match opened {
            Ok(mut f) => {
                f.write_all(text.as_bytes()).map_err(|e| format!("{}: {e} (some lines may have gone)", pad.display()))
            }
            Err(e) if tries >= 20 => Err(format!("{}: {e}", pad.display())),
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
        };
        match written {
            Ok(()) => {
                if lets_go_of_lt {
                    AIM_HELD.store(false, Ordering::SeqCst);
                }
                return Ok(format!("sent: {line}"));
            }
            Err(e) => return Err(e),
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
    let (width, height, rgb) = frame(&o.run_dir, window)?;
    let path = o.run_dir.join(name);
    fs::write(&path, win::png(width, height, &rgb)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

/// Whether the action box (bottom left, 1280x720) offers leaving cover: an icon and the long label
/// "Exit cover" (320-odd cyan pixels right of x 160 under the box, where heal and picking up a
/// weapon have under 40). Pressed into a teammate, a walk ends in cover.
fn cover_icon(width: u32, height: u32, rgb: &[u8]) -> bool {
    let cyan = |x0: u32, x1: u32, y0: u32, y1: u32| {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((((2 * y + 1) * height / 1440) as usize) * width as usize
                    + ((2 * x + 1) * width / 2560) as usize)
                    * 3;
                if rgb[i] < 140 && rgb[i + 1] > 180 && rgb[i + 2] > 180 {
                    n += 1;
                }
            }
        }
        n
    };
    cyan(158, 228, 568, 632) > 600 && cyan(160, 240, 642, 668) > 200
}

/// Whether the action box (bottom left, 1280x720) shows the heal icon: a thin cyan cross in a ring,
/// with the one word "Heal" under it. Measured against the other icons it showed by bodies: picking
/// up a weapon (a solid arrow over a gun: 341 to 387 cyan in the middle strip, where a heal
/// had 98; Y there swaps the player's weapon) and leaving cover (also a longer label).
fn heal_icon(width: u32, height: u32, rgb: &[u8]) -> bool {
    let cyan = |x0: u32, x1: u32, y0: u32, y1: u32| {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((((2 * y + 1) * height / 1440) as usize) * width as usize
                    + ((2 * x + 1) * width / 2560) as usize)
                    * 3;
                if rgb[i] < 140 && rgb[i + 1] > 180 && rgb[i + 2] > 180 {
                    n += 1;
                }
            }
        }
        n
    };
    cyan(158, 228, 568, 632) > 600 && cyan(186, 197, 578, 628) < 250 && cyan(160, 240, 642, 668) < 100
}

/// The HUD's yellow square for a position to go to (1280x720): a 1 px outline 15 to 60 px across,
/// hollow (29 px at heading 135, 20-odd m off), told from the yellow tops of concrete blocks
/// and the crosshair by its thin edges. Found from its top-left or its bottom-left corner: other HUD
/// marks drawn over it can cut the rest (a vehicle's green outline and a distance label
/// over the top and right edges). Its middle, the largest one if there are several.
fn square_marks(width: u32, height: u32, rgb: &[u8]) -> Option<(f64, f64)> {
    // Outside the 1280x720 frame counts as not yellow: a square near an edge reads past it.
    let yellow = |x: u32, y: u32| {
        if x >= 1280 || y >= 720 {
            return false;
        }
        let i = ((((2 * y + 1) * height / 1440) as usize) * width as usize + ((2 * x + 1) * width / 2560) as usize) * 3;
        let (r, g, b) = (rgb[i], rgb[i + 1], rgb[i + 2]);
        r > 190 && g > 150 && b < 90 && r >= g
    };
    let run = |x0: u32, y0: u32, dx: u32, dy: u32, n: u32| {
        (0..n).filter(|&k| yellow(x0 + k * dx, y0 + k * dy)).count() as u32
    };
    // An edge 1 px wide, maybe a pixel off: the better of two lines.
    let column = |x: u32, top: u32, n: u32| {
        run(x, top, 0, 1, n).max(run(x + 1, top, 0, 1, n)).max(run(x.saturating_sub(1), top, 0, 1, n))
    };
    let row =
        |left: u32, y: u32, n: u32| run(left, y, 1, 0, n).max(run(left, y + 1, 1, 0, n)).max(run(left, y - 1, 1, 0, n));
    let mut best: Option<(u32, (f64, f64))> = None;
    for y in 40..680u32 {
        for x in 40..1180u32 {
            if !yellow(x, y) || yellow(x - 1, y) || !yellow(x + 1, y) {
                continue;
            }
            // The edge along from here, and whether the square goes down (a top corner) or up.
            let across = (1..=60)
                .take_while(|&k| yellow(x + k, y) || yellow(x + k, y + 1) || yellow(x + k, y - 1))
                .count() as u32
                + 1;
            if !(15..=60).contains(&across) || best.is_some_and(|(n, _)| n >= across) {
                continue;
            }
            let n = across;
            for top in [Some(y), (y + 1).checked_sub(n)].into_iter().flatten().filter(|&t| t >= 1) {
                if (top == y && (yellow(x, y - 1) || !yellow(x, y + 1)))
                    || (top != y && (yellow(x, y + 1) || !yellow(x, y - 1)))
                {
                    continue;
                }
                let edges = [column(x, top, n), column(x + n - 1, top, n), row(x, top, n), row(x, top + n - 1, n)];
                let inside = (top + 3..top + n - 3).map(|k| run(x + 3, k, 1, 0, n - 6)).sum::<u32>();
                // Its own edge whole, three of the four mostly there, almost nothing inside.
                let whole = if top == y { edges[2] } else { edges[3] };
                let mostly = edges.iter().filter(|&&e| e * 10 >= n * 7).count();
                if whole * 10 >= n * 9 && mostly >= 3 && inside * 10 < (n - 6) * (n - 6) {
                    best = Some((n, (x as f64 + (n - 1) as f64 / 2.0, top as f64 + (n - 1) as f64 / 2.0)));
                }
            }
        }
    }
    best.map(|(_, at)| at)
}

/// To the HUD's yellow square (square_marks) until the step's until is met: the square turned to
/// the middle across, then a walk along the heading, 5 m at a time while it sits high in the view
/// (far), 2 m when low. Degrees per pixel are learnt from each turn (0.06 to start; leftward is a
/// higher heading). Lost from view, the view turns 60 degrees at a time to find it again.
fn to_square(o: &Options, reached: &AtomicBool) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let (id, _game) = game(&o.run_dir)?;
    let window = win::main_window(id).ok_or("the game has no window to capture")?;
    let read = || {
        (0..100)
            .find_map(|_| {
                view.read().or_else(|| {
                    std::thread::sleep(Duration::from_millis(30));
                    None
                })
            })
            .ok_or("the player cannot be read".to_string())
    };
    // Several frames: once it was in view in the picture taken after seven looks found nothing
    // (whether it blinks is not known).
    let find = || -> Result<Option<(f64, f64)>, String> {
        for _ in 0..6 {
            let (width, height, rgb) = frame(&o.run_dir, window)?;
            if let Some(at) = square_marks(width, height, &rgb) {
                return Ok(Some(at));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Ok(None)
    };
    let turn_to = |heading: f64| {
        let mut t = o.clone();
        (t.yaw, t.pitch, t.tolerance, t.aim, t.timeout) =
            (Some((heading + 540.0).rem_euclid(360.0) - 180.0), None, Some(1.5), false, 8);
        turn(&t)
    };
    let (mut per_px, mut lost, mut said, mut sidestep) = (0.06, 0, Vec::new(), 0);
    for _ in 0..40 {
        if reached.load(Ordering::SeqCst) {
            break;
        }
        let Some((sx, sy)) = find()? else {
            lost += 1;
            if lost > 6 {
                return Err(format!("no square in view all round ({})", said.join("; ")));
            }
            let s = read()?;
            said.push(format!("none at heading {:.0}", s.heading));
            turn_to(s.heading + 60.0).map_err(|e| format!("turning to look for the square: {e}"))?;
            continue;
        };
        lost = 0;
        let s = read()?;
        if (sx - 640.0).abs() > 20.0 {
            let before = (s.heading, sx);
            let _ = turn_to(s.heading - (sx - 640.0) * per_px);
            if let (Some((after_x, _)), Ok(after)) = (find()?, read()) {
                let moved = after_x - before.1;
                let turned = ((after.heading - before.0 + 540.0).rem_euclid(360.0) - 180.0).abs();
                if moved.abs() > 20.0 && turned > 0.5 {
                    per_px = (turned / moved.abs()).clamp(0.02, 0.2);
                }
            }
            continue;
        }
        let far = if sy < 520.0 { 5.0 } else { 2.0 };
        let rad = s.heading.to_radians();
        let mut step = o.clone();
        (step.x, step.y, step.radius, step.timeout) =
            (Some(s.player[0] + far * rad.cos()), Some(s.player[1] + far * rad.sin()), Some(0.6), 15);
        let walked = goto(&step).unwrap_or_else(|e| e);
        said.push(format!("square at ({sx:.0}, {sy:.0}), {far} m: {walked}"));
        // Hardly moved: something in the way (a teammate), maybe in cover against it. Out
        // of cover (Y only with that on offer: by a dropped weapon Y takes it), and 2.5 m aside,
        // left and right in turn.
        let after = read()?;
        if (after.player[0] - s.player[0]).hypot(after.player[1] - s.player[1]) < 1.0 {
            let (width, height, rgb) = frame(&o.run_dir, window)?;
            if cover_icon(width, height, &rgb) {
                send(&o.run_dir, "Y hold 0.2")?;
                std::thread::sleep(Duration::from_millis(800));
            }
            sidestep += 1;
            let side = rad + if sidestep % 2 == 1 { 90f64 } else { -90f64 }.to_radians();
            (step.x, step.y, step.timeout) =
                (Some(after.player[0] + 2.5 * side.cos()), Some(after.player[1] + 2.5 * side.sin()), 8);
            let aside = goto(&step).unwrap_or_else(|e| e);
            said.push(format!("stuck, aside: {aside}"));
        }
    }
    Ok(said.join("; "))
}

/// On the tactical map (GRAW 1, a 1280x720 frame scaled to the capture): the middle of the yellow
/// destination square and of the white cursor X. With the destination's label frame up (over 600
/// yellow pixels: its name above, a distance below) the square is the yellow between them, more
/// than 40 rows from either; once ordered the square is all there is. Measured on five
/// pictures: the square's middle is the same in both (913.5 and 914); the X
/// stays at (896, 363) while the map pans under it.
fn map_marks(width: u32, height: u32, rgb: &[u8]) -> Option<((f64, f64), (f64, f64))> {
    let at = |x: u32, y: u32| {
        let i = ((((2 * y + 1) * height / 1440) as usize) * width as usize + ((2 * x + 1) * width / 2560) as usize) * 3;
        (rgb[i], rgb[i + 1], rgb[i + 2])
    };
    let mut yellow = Vec::new();
    for y in 90..640 {
        for x in 620..1160 {
            let (r, g, b) = at(x, y);
            if r > 200 && g > 150 && b < 90 {
                yellow.push((x, y));
            }
        }
    }
    let (top, bottom) = (yellow.iter().map(|p| p.1).min()?, yellow.iter().map(|p| p.1).max()?);
    let square: Vec<(u32, u32)> = if yellow.len() > 600 {
        yellow.into_iter().filter(|p| p.1 > top + 40 && p.1 + 40 < bottom).collect()
    } else {
        yellow
    };
    let mid = |v: &[(u32, u32)]| -> Option<(f64, f64)> {
        let (x0, x1) = (v.iter().map(|p| p.0).min()?, v.iter().map(|p| p.0).max()?);
        let (y0, y1) = (v.iter().map(|p| p.1).min()?, v.iter().map(|p| p.1).max()?);
        Some(((x0 + x1) as f64 / 2.0, (y0 + y1) as f64 / 2.0))
    };
    let mut white = Vec::new();
    for y in 330..400 {
        for x in 860..930 {
            let (r, g, b) = at(x, y);
            if r > 225 && g > 225 && b > 225 {
                white.push((x, y));
            }
        }
    }
    Some((mid(&square)?, mid(&white).unwrap_or((896.0, 363.0))))
}

/// Pans the tactical map (left stick) until the destination square sits `want` pixels right of and
/// below the cursor, within 3. The order was taken with the square's middle 17.5 and 21.5 px right
/// of the X and not at 22 and 22.5, nor right on it.
/// Each push is on the axis further off, its length from the pixels per second the last push on
/// that axis moved; a push that moved the square away turns that axis's
/// stick round. After each, the map is read until it has stopped moving.
fn map_onto(o: &Options, want: (f64, f64)) -> Result<String, String> {
    let (id, _game) = game(&o.run_dir)?;
    let window = win::main_window(id).ok_or("the game has no window to capture")?;
    let measure = || -> Result<(f64, f64), String> {
        let (width, height, rgb) = frame(&o.run_dir, window)?;
        let ((sx, sy), (cx, cy)) = map_marks(width, height, &rgb).ok_or("no destination square on the map")?;
        Ok((sx - cx - want.0, sy - cy - want.1))
    };
    let mut sign = [1.0f64, -1.0]; // stick x, stick y for a square right of / below the cursor
    let mut speed = [100.0f64, 100.0]; // pixels per second at half stick: a guess, then measured
    let mut err = measure()?;
    let first = err;
    for pushes in 0..20 {
        if err.0.abs() <= 3.0 && err.1.abs() <= 3.0 {
            return Ok(format!(
                "square placed ({:+.1}, {:+.1} px off, from {:+.1}, {:+.1}) after {pushes} pushes",
                err.0, err.1, first.0, first.1
            ));
        }
        let axis = if err.0.abs() >= err.1.abs() { 0 } else { 1 };
        let off = if axis == 0 { err.0 } else { err.1 };
        let hold = (off.abs() / speed[axis]).clamp(0.04, 0.4);
        let push = sign[axis] * off.signum() * 0.5;
        let (sx, sy) = if axis == 0 { (push, 0.0) } else { (0.0, push) };
        send(&o.run_dir, &format!("stick {sx:.2} {sy:.2} 0 0 hold {hold:.2}"))?;
        std::thread::sleep(Duration::from_secs_f64(hold));
        // The map eases on after the stick is let go: measured until two pictures in a row agree
        // (within 0.5 px), 3 s at most. Its pan is not found in memory (two scans), so the
        // picture is the reading.
        let clock = Instant::now();
        let mut now = measure()?;
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let next = measure()?;
            let still = (next.0 - now.0).abs() <= 0.5 && (next.1 - now.1).abs() <= 0.5;
            now = next;
            if still {
                break;
            }
            if clock.elapsed() >= Duration::from_secs(3) {
                return Err(format!(
                    "the map still moving 3 s after push {} ({:+.1}, {:+.1} px off)",
                    pushes + 1,
                    now.0,
                    now.1
                ));
            }
        }
        eprintln!(
            "    push {}: stick {sx:+.2} {sy:+.2} for {hold:.2} s: ({:+.1}, {:+.1}) -> ({:+.1}, {:+.1}) px off",
            pushes + 1,
            err.0,
            err.1,
            now.0,
            now.1
        );
        let (before, after) = if axis == 0 { (err.0, now.0) } else { (err.1, now.1) };
        let moved = (before - after) * off.signum(); // towards the cursor is positive
        if moved < -1.0 {
            sign[axis] = -sign[axis];
        }
        if moved.abs() > 1.0 {
            speed[axis] = (moved.abs() / hold).clamp(10.0, 2000.0);
        }
        err = now;
    }
    Err(format!(
        "square still {:+.1}, {:+.1} px off after 20 pushes (from {:+.1}, {:+.1})",
        err.0, err.1, first.0, first.1
    ))
}

/// The weapon in hand, by the HUD's weapon label ("MR-C", "Frag gren.", "Zeus MPAR").
fn held(o: &Options) -> Result<String, String> {
    let hud = Hud::find(o, &[HUD_WEAPON])?;
    hud.text(HUD_WEAPON).map(|t| t.trim().to_string()).ok_or_else(|| "the HUD's weapon label cannot be read".into())
}

/// The middle slot's icon in an open pick list: its cell in the icon sheet (the floats at +0x20 and
/// +0x24 of the picture), which changes as the list scrolls. None while no list is up.
fn middle_icon(hud: &Hud) -> Option<[u8; 8]> {
    hud.current(HUD_LIST_MIDDLE_ICON)
        .into_iter()
        .find(|n| n.1 & NODE_SHOWN != 0)
        .and_then(|(item, _)| hud.read(item + 0x20, 8)?.try_into().ok())
}

/// Until `done` holds (true) or `seconds` pass (false), read every 100 ms.
fn until(seconds: f64, done: &dyn Fn() -> bool) -> bool {
    let clock = Instant::now();
    while !done() {
        if clock.elapsed().as_secs_f64() >= seconds {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// The Zeus's sight label: the target's name ("M2A2 Bradley", "Gunner") with it in the sights.
/// Shown only with a target there. A lock never built on the gunner ("0.0 %" there at times).
const ZEUS_TARGET: u32 = 0xFF22AB8F;
/// The Zeus's round label: shows "0" from the rocket's firing until it has reloaded.
const ZEUS_EMPTY: u32 = 0x0A054A38;
/// The Zeus's range label: metres to what is in the sights ("38.7").
const ZEUS_RANGE: u32 = 0x9F7D42AC;

/// Until `read` gives a position that has moved under 5 cm over the last half second (read every
/// 100 ms; a failed read starts it over), `seconds` at most: how long that took.
fn settled(seconds: f64, read: &dyn Fn() -> Option<[f64; 3]>) -> Option<f64> {
    let clock = Instant::now();
    let mut seen: Vec<(f64, [f64; 3])> = Vec::new();
    while clock.elapsed().as_secs_f64() < seconds {
        let now = clock.elapsed().as_secs_f64();
        match read() {
            Some(p) => seen.push((now, p)),
            None => seen.clear(),
        }
        if let Some(&(_, p)) = seen.last() {
            let moved = |q: &[f64; 3]| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
            let window: Vec<_> = seen.iter().filter(|(t, _)| now - t <= 0.5).collect();
            if seen[0].0 <= now - 0.5 && window.iter().all(|(_, q)| moved(q) < 0.05) {
                return Some(now);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// One Zeus rocket, each part checked: the Zeus in hand and loaded (HUD); LT, and the view come
/// still (the aim up, 5 s); a target in the sights (HUD, 20 s: the Bradley drives in) and its range
/// on the HUD come still (15 s: the Bradley stopped; the gunner is not in the character list. A
/// rocket fired the moment the gunner showed missed, those fired 6 s on hit); RT until the round
/// label shows the rocket gone (3 s), LT kept until it has reloaded (10 s) or the step ends.
fn rocket(o: &Options, reached: &AtomicBool) -> Result<String, String> {
    let hud = Hud::find(o, &[ZEUS_TARGET, ZEUS_RANGE, ZEUS_EMPTY, HUD_WEAPON])?;
    let weapon = hud.text(HUD_WEAPON).unwrap_or_default();
    if !weapon.to_lowercase().contains("zeus") {
        return Err(format!("no Zeus in hand: the HUD shows {:?}", weapon.trim()));
    }
    let empty = || hud.shown(ZEUS_EMPTY) && hud.text(ZEUS_EMPTY).is_some_and(|t| t.trim() == "0");
    if empty() && !until(10.0, &|| !empty()) {
        return Err("the Zeus is still empty after 10 s".into());
    }
    let target = || hud.shown(ZEUS_TARGET).then(|| hud.text(ZEUS_TARGET)).flatten().map(|t| t.trim().to_string());
    let range =
        || hud.shown(ZEUS_RANGE).then(|| hud.text(ZEUS_RANGE)).flatten().and_then(|t| t.trim().parse::<f64>().ok());
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    aim_on(&o.run_dir)?;
    let clock = Instant::now();
    let at = |clock: &Instant| format!("{:.1} s", clock.elapsed().as_secs_f64());
    let result = (|| {
        let aimed =
            settled(5.0, &|| view.read().map(|s| s.camera)).ok_or("the view did not come still in 5 s with LT held")?;
        if !until(20.0, &|| target().is_some()) {
            return Err(format!("view still at {aimed:.1} s; no target in the Zeus's sights in 20 s"));
        }
        let name = target().unwrap_or_default();
        let sighted = at(&clock);
        let first = range();
        if settled(15.0, &|| target().and(range()).map(|r| [r, 0.0, 0.0])).is_none() {
            return Err(format!(
                "{name} in the sights at {sighted}; its range did not come still in 15 s ({first:?} m, then {:?} m)",
                range()
            ));
        }
        let still = format!("{} at {:.1} m", at(&clock), range().unwrap_or_default());
        send(&o.run_dir, "trigger 1 1 hold 0.4")?;
        if !until(3.0, &empty) {
            return Err(format!("{name}: RT at {still}, but no rocket went (the round label never showed 0)"));
        }
        let fired = clock.elapsed();
        let reloaded = until(10.0, &|| !empty() || reached.load(Ordering::SeqCst));
        let after = if reached.load(Ordering::SeqCst) {
            "the step ended (its state entered or its time ran out) before the reload".to_string()
        } else if reloaded {
            format!("reloaded {:.1} s after", (clock.elapsed() - fired).as_secs_f64())
        } else {
            "not reloaded in 10 s".to_string()
        };
        Ok(format!("view still at {aimed:.1} s, {name} in the sights at {sighted}, still at {still}, fired; {after}"))
    })();
    // A failure to let go of LT said after the rocket's own outcome, not in its place.
    match (result, aim_off(&o.run_dir)) {
        (result, Ok(_)) => result,
        (Ok(said), Err(e)) => Err(format!("{said}; but LT could not be let go: {e}")),
        (Err(r), Err(e)) => Err(format!("{r}; and LT could not be let go: {e}")),
    }
}

/// Lets go of the buttons (a list button is held 30 s), a second time if the first write failed.
fn release_buttons(run_dir: &Path) -> Result<String, String> {
    send(run_dir, "release buttons").or_else(|_| send(run_dir, "release buttons"))
}

/// Picks from the weapon list (hold B) or the grenade list (hold A) as a person does: holds the
/// button until the list is up, presses the direction once (and reads whether the middle slot's
/// icon changed), lets go, and reads the weapon label once the list is gone; again until the
/// label holds `want` (any case), 6 rounds at most. A round whose list doesn't come up in 5 s (a
/// radio video up blocks it) lets go and counts as a round.
fn choose(o: &Options, button: &str, direction: &str, want: &str) -> Result<String, String> {
    let hud = Hud::find(o, &[HUD_WEAPON, HUD_LIST_MIDDLE_ICON])?;
    let weapon = || hud.text(HUD_WEAPON).map(|t| t.trim().to_string()).unwrap_or_else(|| "(no weapon label)".into());
    let wanted = |w: &str| w.to_lowercase().contains(&want.to_lowercase());
    // Each round ends with the weapon label read after the list closes; that alone says what is in
    // hand. The icon only shows the list opened and moved (two items may share one icon).
    let mut seen = vec![weapon()];
    for round in 0..6 {
        if wanted(&weapon()) {
            break;
        }
        // Up for a moment between rounds, as a finger lifts: a release and the next hold read in one
        // of the driver's 50 ms reads leave the button down throughout, and the game sees one long
        // hold, not a new press (6 rounds failed so, the first begun while the list can't open yet).
        if round > 0 {
            std::thread::sleep(Duration::from_millis(300));
        }
        send(&o.run_dir, &format!("{button} hold 30"))?;
        if !until(5.0, &|| middle_icon(&hud).is_some()) {
            release_buttons(&o.run_dir)?;
            // No list because nothing can be read (the game gone) is no "no list".
            if !hud.process.running() {
                return Err(format!("the game exited: {}", seen.join(" > ")));
            }
            seen.push("no list".into());
            until(3.0, &|| middle_icon(&hud).is_none());
            continue;
        }
        let before = weapon();
        let first = middle_icon(&hud);
        // A failed write leaves the list button held 30 s: let go of it (tried) before saying so.
        if let Err(e) = send(&o.run_dir, &format!("{direction} hold 0.2")) {
            let _ = release_buttons(&o.run_dir);
            return Err(e);
        }
        let moved = until(1.5, &|| middle_icon(&hud).is_some_and(|i| Some(i) != first));
        // Let the press end before the release, so the game reads the move with the list open.
        std::thread::sleep(Duration::from_millis(300));
        release_buttons(&o.run_dir)?;
        until(3.0, &|| middle_icon(&hud).is_none() && weapon() != before);
        if !hud.process.running() {
            return Err(format!("the game exited: {}", seen.join(" > "))); // the list read as gone, being unreadable
        }
        let now = weapon();
        seen.push(if moved { now } else { format!("{now} (icon same)") });
    }
    let said = seen.join(" > ");
    if wanted(&weapon()) {
        Ok(said)
    } else {
        Err(format!("no {want} in hand: {said}"))
    }
}

/// Until the tutorial's instruction line shows text matching `pattern`, `seconds` at most.
fn wait_prompt(o: &Options, pattern: &str, seconds: u64) -> Result<String, String> {
    let pattern = Pattern::new(pattern).map_err(|e| format!("bad prompt pattern: {e}"))?;
    let clock = Instant::now();
    let mut hud = Hud::find(o, &[HUD_PROMPT])?;
    let mut found = Instant::now();
    loop {
        let text = hud.shown(HUD_PROMPT).then(|| hud.text(HUD_PROMPT)).flatten();
        if let Some(t) = text.as_ref().filter(|t| pattern.is_match(t)) {
            return Ok(format!("{:.1} s: {}", clock.elapsed().as_secs_f64(), t.trim()));
        }
        if clock.elapsed() >= Duration::from_secs(seconds) {
            return Err(format!("not shown in {seconds} s; the line read {:?}", text.map(|t| t.trim().to_string())));
        }
        // Not matched: the node may have been made (or made again) since the search, as the kit
        // menu's are. Searched again every 5 s while waiting.
        if found.elapsed() >= Duration::from_secs(5) {
            hud = Hud::find(o, &[HUD_PROMPT])?;
            found = Instant::now();
            continue;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The kit menu's "Accept" footer label: its node is made as the menu opens and shown exactly
/// while it is up.
const KIT_ACCEPT: u32 = 0x22750023;
/// The kit menu's page title ("WEAPONS", "SUMMARY"): one label whose text changes in place as the
/// pages do. Its shown bit doesn't follow the page (as the front end's), its text does.
const KIT_TITLE: u32 = 0x9BFB088A;

/// A kit menu (at the drop point, in the Ghost truck), from the game's memory: waits up to 30 s for
/// its Accept to show, then A a page at a time. Each A must show its effect within 5 s: the title
/// changes (the next page) or Accept goes and stays gone 1 s (closed); an A that changed nothing is
/// said and pressed again. 8 at most. An earlier menu's nodes can still be in memory: its Accept
/// no longer shown and its title no longer changing, so neither counts.
fn kit_menu(o: &Options) -> Result<String, String> {
    let clock = Instant::now();
    // The menu's nodes don't exist before it opens: a fresh pass each time (about 4 s).
    let hud = loop {
        let hud = Hud::find(o, &[KIT_ACCEPT, KIT_TITLE])?;
        if hud.shown(KIT_ACCEPT) {
            break hud;
        }
        if clock.elapsed() >= Duration::from_secs(30) {
            return Err("no kit menu (its Accept) in 30 s".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let titles = || hud.texts(KIT_TITLE).iter().map(|t| t.trim().to_string()).collect::<Vec<_>>();
    let mut said =
        vec![format!("menu up {:.1} s after the step began, titles {:?}", clock.elapsed().as_secs_f64(), titles())];
    for _ in 0..8 {
        let before = titles();
        send(&o.run_dir, "A hold 0.2")?;
        let pressed = Instant::now();
        let mut gone: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(100));
            if !hud.shown(KIT_ACCEPT) {
                // Not shown because nothing can be read (the game gone) is no closed menu.
                if !hud.process.running() {
                    return Err(format!("the game exited ({})", said.join(", ")));
                }
                if gone.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(1) {
                    said.push("A: gone".into());
                    return Ok(format!("{}; the HUD shows the {}", said.join(", "), held(o).unwrap_or_else(|e| e)));
                }
                continue;
            }
            gone = None;
            let now = titles();
            if now != before {
                let page =
                    now.iter().enumerate().find(|&(i, t)| before.get(i) != Some(t)).map_or("?", |(_, t)| t.as_str());
                said.push(format!("A: {page}"));
                break;
            }
            if pressed.elapsed() >= Duration::from_secs(5) {
                said.push("A: nothing changed".into());
                break;
            }
        }
    }
    Err(format!("the kit menu is still up after 8 A: {}", said.join(", ")))
}

/// Weapon switches through the weapon list (hold B, UP: one place along it) until the weapon label
/// shows `want`: zeus, grenade or rifle (training's MR-C).
fn switch_to(o: &Options, want: &str) -> Result<String, String> {
    let label = match want {
        "zeus" => "zeus",
        "grenade" => "gren",
        _ => "mr-c",
    };
    choose(o, "B", "UP", label).map(|s| format!("{want} in hand ({s})"))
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
    let line = lines.first().copied().ok_or("the log has no guest memory line yet")?;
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
    let base = guest_base(&o.run_dir)?;
    let address = address(&process, base, o.address.as_deref().unwrap_or_default())?;
    if address.checked_add(length).is_none_or(|end| end > GUEST_END) {
        return Err("past the end of guest memory (32-bit addresses)".into());
    }
    Ok((process, base, address))
}

/// A guest address: a number, or a pointer path such as [[0x82653E40]+0x10]+0x1DC.
fn address(process: &Process, base: u64, text: &str) -> Result<u64, String> {
    // A sum (0x40126358+0x3F4) is a path too, without a read.
    if !text.contains(['[', '+', '-']) {
        return number(text);
    }
    let read = |a: u32| {
        let mut word = [0u8; 4];
        process.read(base + a as u64, &mut word).then(|| u32::from_be_bytes(word))
    };
    crate::pointers::resolve(text, &read).map(u64::from)
}

/// Pointer paths from the program's image to a guest address (see pointers.rs). Each level is a
/// pass over all guest memory.
fn pointers(o: &Options) -> Result<String, String> {
    let (process, base, target) = memory(o, 4, false)?;
    // A path starts in the image's data: in its code, instruction words only look like pointers.
    let (id, _) = game(&o.run_dir)?;
    // The table only tells code from data: without it every word may start a path, and that is
    // said with the paths rather than nothing found.
    let (table, note) = match crate::watch::program_base(id)
        .ok_or("the program's load address was not found".to_string())
        .and_then(|program| function_table(&process, program))
    {
        Ok(table) => (table, String::new()),
        Err(e) => (Default::default(), format!("({e}: code words not left out as path starts)\n")),
    };
    // Where the code ends isn't known: the table has starts only, and the image's headers aren't in
    // guest memory (0x82000000 read all zeros, 2026-12-06). The last function is taken as 4 KB: a
    // longer one's later words can start false paths (a path is checked in another run anyway);
    // a wider guess could take in the data after the code and lose real ones.
    let code = (table.values().min().copied().unwrap_or(0), table.values().max().copied().unwrap_or(0) + 0x1000);
    let depth = o.depth.unwrap_or(3);
    let max_offset =
        u32::try_from(number(o.offset.as_deref().unwrap_or("0x400"))?).map_err(|_| "--offset is at most 0xFFFFFFFF")?;
    let mut pass = |targets: &[u32]| {
        crate::pointers::holders(targets, max_offset, 64, &mut |f| {
            // Each holder once (SCAN_RANGES), and pointers matched in one view of the memory they
            // point to (watch::canonical).
            each_scanned(&process, base, |at, chunk| {
                for (i, bytes) in chunk.as_chunks::<4>().0.iter().enumerate() {
                    f((at + 4 * i as u64) as u32, crate::watch::canonical(u32::from_be_bytes(*bytes)));
                }
            });
        })
    };
    // Searched in one view of the memory (canonical): the paths lead there, said when not the address given.
    let found_as = crate::watch::canonical(target as u32);
    let to = if u64::from(found_as) == target {
        format!("0x{target:08X}")
    } else {
        format!("0x{target:08X} (the paths lead to its view 0x{found_as:08X})")
    };
    let paths = crate::pointers::search(found_as, depth, code, &mut pass);
    if paths.is_empty() {
        return Ok(format!("{note}no path of up to {depth} links from the image to {to}"));
    }
    // A path starting just after the guessed end of code may start on an instruction word of a last
    // function longer than 4 KB: said with it.
    let near_end = |p: &String| -> bool {
        // Written as [[0xHOLDER]+0x10]+0x20 (pointers::describe).
        let start = p.trim_start_matches('[').get(2..10).and_then(|a| u32::from_str_radix(a, 16).ok());
        !table.is_empty() && start.is_some_and(|s| s >= code.1 && s < code.1.saturating_add(0x10000))
    };
    let shown = paths.iter().take(50).map(|p| {
        if near_end(p) {
            format!("{p}  (within 64 KB after the guessed end of code: may be an instruction word)")
        } else {
            p.clone()
        }
    });
    Ok(format!("{note}paths to {to}:\n{}", shown.collect::<Vec<_>>().join("\n")))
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

/// What scans of all memory read: below SCAN_END, but not the GPU writeback view at 0x7F000000 (the
/// first 16 MB of physical memory, read at 0xA0000000) nor the image's mirror at 0x90000000, so no
/// value is found twice.
const SCAN_RANGES: [(u64, u64); 3] = [(0, 0x7F00_0000), (0x8000_0000, 0x9000_0000), (0xA000_0000, SCAN_END)];

/// each_readable over SCAN_RANGES.
fn each_scanned(process: &Process, base: u64, mut each: impl FnMut(u64, &[u8])) {
    for (from, to) in SCAN_RANGES {
        each_readable(process, base, from, to, &mut each);
    }
}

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
            8 => Ok(Some((
                u32::from_le_bytes([record[0], record[1], record[2], record[3]]),
                f32::from_le_bytes([record[4], record[5], record[6], record[7]]),
            ))),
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
        let (a, b): (f32, f32) = (
            a.parse().map_err(|_| format!("{name} is min:max"))?,
            b.parse().map_err(|_| format!("{name} is min:max"))?,
        );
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
            && next.is_none_or(|(a, b)| {
                process.read(base + address as u64 + 4, &mut bytes) && (a..=b).contains(&f32::from_be_bytes(bytes))
            })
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
        each_scanned(&process, base, |at, chunk| {
            for (i, bytes) in chunk.as_chunks::<4>().0.iter().enumerate() {
                let now = f32::from_be_bytes(*bytes);
                if (zeros || now != 0.0)
                    && filter.keeps(now, None)
                    && (next.is_none()
                        || match chunk.get(4 * i + 4..4 * i + 8) {
                            // The next float is usually in this piece; read it on its own only at the end.
                            Some(b) => next.is_some_and(|(lo, hi)| {
                                (lo..=hi).contains(&f32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                            }),
                            None => next_ok((at + 4 * i as u64) as u32),
                        })
                {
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
        return Err(
            "--word lists words in all memory; it takes no --within, --compare, --float, --range or --next".into()
        );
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
    let mut out = out_path
        .as_deref()
        .map(|path| {
            fs::File::create(format!("{path}.part"))
                .map(std::io::BufWriter::new)
                .map_err(|e| format!("{path}.part: {e}"))
        })
        .transpose()?;
    let (mut count, mut shown, mut error) = (0u64, Vec::new(), None);
    each_scanned(&process, base, |at, chunk| {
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
        // Closed before the rename, which Windows refuses on an open file.
        drop(file);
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
        (word(&rest[..first]) && word(&rest2[..second]))
            .then(|| String::from_utf8_lossy(&bytes[..first + second + 4]).into_owned())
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

/// What `wait --state` makes of its scans, kept simple on purpose:
/// - at the first scan, any matching block already entered means "already" (exit 3): entered before
///   the wait, or a copy left by an earlier load; memory can't tell which, so the wait doesn't guess;
/// - after that, a matching block counts as entered during the wait when it turns entered, or shows
///   up entered at an address that held no block or another state before (loaded and run between
///   two reads).
///
/// Not seen: a block loaded again where the same state's entered copy was, and run before any read
/// caught it not entered. A plan that needs such an entry waits for a later state instead.
#[derive(Default)]
struct StateWait {
    /// Each block seen, by address: its name and whether it was entered. None before the first scan.
    seen: Option<HashMap<u32, (String, bool)>>,
    /// Blocks whose name couldn't be read at the first scan (mid-conversion, say): one of them read
    /// later as entered may have been entered before the wait, so it counts as already.
    unread_at_start: std::collections::HashSet<u32>,
}

impl StateWait {
    /// The first scan's unreadable blocks (later calls are ignored).
    fn note_unread(&mut self, unread: &[u32]) {
        if self.seen.is_none() {
            self.unread_at_start = unread.iter().copied().collect();
        }
    }

    /// The matching blocks seen so far, to read between full scans.
    fn addresses(&self) -> Vec<u32> {
        self.seen.as_ref().map(|s| s.keys().copied().collect()).unwrap_or_default()
    }

    /// The matching state entered, and whether it was already, or None to keep waiting. `found`
    /// holds matching blocks only: a full scan's, or a re-read of those already seen.
    fn scan(&mut self, found: &[ScriptState]) -> Option<(String, bool)> {
        let Some(seen) = &mut self.seen else {
            if let Some(s) = found.iter().filter(|s| s.entered).min_by(|a, b| a.name.cmp(&b.name)) {
                return Some((s.name.clone(), true));
            }
            self.seen = Some(found.iter().map(|s| (s.address, (s.name.clone(), s.entered))).collect());
            return None;
        };
        for s in found {
            let before = seen.get(&s.address);
            let same_block = before.is_some_and(|(name, _)| *name == s.name);
            match before {
                Some((_, true)) if same_block && s.entered => {} // entered before, still
                _ if s.entered => {
                    let already = !same_block && self.unread_at_start.contains(&s.address);
                    return Some((s.name.clone(), already));
                }
                _ => {
                    seen.insert(s.address, (s.name.clone(), false));
                }
            }
        }
        None
    }
}

/// Whether a state matching the pattern has entered (one full scan of the scripts, no waiting).
fn state_entered(o: &Options, pattern: &str) -> Result<bool, String> {
    let pattern = Pattern::new(pattern).map_err(|e| format!("bad state: {e}"))?;
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let (found, _) = script_states(&process, base, script_range(o)?);
    Ok(found.iter().any(|s| s.entered && pattern.is_match(&s.name)))
}

/// Until a script state matching the pattern has been entered (at once if one already was).
fn wait_state(o: &Options, pattern: &str) -> Result<String, String> {
    wait_state_with(o, pattern, &AtomicBool::new(false), &AtomicBool::new(false))
}

/// wait_state, setting `scanned` once its first full scan of the scripts is done: a plan step's
/// action starts only then, so a state it enters is not taken as entered before it. `cancel` ends
/// it as its time running out would (a plan's watch, timed by the step that takes it up).
fn wait_state_with(
    o: &Options,
    pattern: &str,
    scanned_once: &AtomicBool,
    cancel: &AtomicBool,
) -> Result<String, String> {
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
            Err(e)
                if !(e.contains("no log yet") || e.contains("no guest memory line") || e.contains("not complete")) =>
            {
                return Err(e)
            }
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
        let full = scanned.is_none_or(|t| t.elapsed() >= RESCAN);
        let found: Vec<ScriptState> = if full {
            let (found, unread) = script_states(&process, base, scripts);
            tracker.note_unread(&unread);
            scanned = Some(Instant::now());
            found.into_iter().filter(|s| pattern.is_match(&s.name)).collect()
        } else {
            // Between scans, the matching blocks seen so far, entered or not.
            tracker
                .addresses()
                .into_iter()
                .filter_map(|address| {
                    let (name, entered) = state_name(&trace_text(&process, base, address as u64))?;
                    pattern.is_match(&name).then_some(ScriptState { address, name, entered })
                })
                .collect()
        };
        if let Some((name, already)) = tracker.scan(&found) {
            // Entered before the wait, or what is left of an earlier load: memory can't tell.
            let already = if already { ALREADY } else { "" };
            return Ok(format!("{:.1} s: {name}{already}", clock.elapsed().as_secs_f64()));
        }
        // Only now: a state found entered by this scan is reported (finished) before the step goes on.
        if full {
            scanned_once.store(true, Ordering::SeqCst);
        }
        if !game.running() {
            return Err("the game exited while waiting".into());
        }
        if cancel.load(Ordering::SeqCst) || clock.elapsed() >= Duration::from_secs(o.timeout) {
            let seconds = clock.elapsed().as_secs().min(o.timeout);
            return Err(if tracker.seen.as_ref().is_none_or(|s| s.is_empty()) {
                format!("no state matched in {seconds} s")
            } else {
                format!("not entered in {seconds} s")
            });
        }
        std::thread::sleep(Duration::from_millis(100)); // polling the game's memory
    }
}

/// The generated code's guest functions by host address (see watch.rs), from the program's image
/// in memory at `image_base`; its size is in its PE header.
fn function_table(process: &Process, image_base: u64) -> Result<std::collections::BTreeMap<u64, u32>, String> {
    let mut header = [0u8; 0x400];
    if !process.read(image_base, &mut header) {
        return Err("the program's image cannot be read".into());
    }
    let pe = u32::from_le_bytes(header[0x3C..0x40].try_into().unwrap_or_default()) as usize;
    if header.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("the program's PE header is not where its DOS header says".into());
    }
    let size = header
        .get(pe + 0x50..pe + 0x54)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap_or_default()))
        .ok_or("the program's PE header is not readable")? as usize;
    // A size read wrongly must not become a 4 GB buffer: the program is far smaller than 1 GB.
    if size == 0 || size > 0x4000_0000 {
        return Err(format!("the program's image size reads 0x{size:X}: not believed"));
    }
    let mut image = vec![0u8; size];
    for (i, page) in image.chunks_mut(0x1000).enumerate() {
        process.read(image_base + 0x1000 * i as u64, page); // pages that can't be read stay zero
    }
    let table = crate::watch::function_table(&image, image_base);
    if table.is_empty() {
        return Err("the program's table of guest functions was not found".into());
    }
    Ok(table)
}

/// Which guest functions write a guest address, for a few seconds (the game is attached as by a
/// debugger meanwhile, then let go).
fn watch(o: &Options) -> Result<String, String> {
    let length = number(o.length.as_deref().unwrap_or("4"))?;
    if ![1, 2, 4, 8].contains(&length) {
        return Err("--length is 1, 2, 4 or 8 to watch".into());
    }
    let (process, base, address) = memory(o, length, false)?;
    if address % length != 0 {
        return Err(format!("a watched address is a multiple of its length ({length})"));
    }
    let (id, _) = game(&o.run_dir)?;
    let seconds = o.seconds.unwrap_or(10);
    if seconds == 0 {
        return Err("--seconds is 1 or more".into());
    }
    if o.most == Some(0) {
        return Err("--most is 1 or more".into());
    }
    // Every view of that memory (a write through another is a write here).
    // Four debug registers: a fifth view (the raw one, in the first 16 MB) is said, not watched.
    let mut views = crate::watch::views(address);
    let unwatched = views.split_off(views.len().min(4));
    let hosts: Vec<u64> = views.iter().map(|v| base + v).collect();
    let (hits, image_base, unarmed, uncleared) =
        crate::watch::writers(id, &hosts, length, seconds, o.most.unwrap_or(1000))?;
    let total: usize = hits.values().sum();
    let also = views[1..].iter().map(|v| format!("0x{v:X}")).collect::<Vec<_>>();
    let also = if also.is_empty() { String::new() } else { format!(" (and its views {})", also.join(", ")) };
    let mut lines = vec![format!("{total} writes to 0x{address:08X}{also} in {seconds} s at most")];
    if unarmed > 0 {
        lines.push(format!("{unarmed} threads could not be armed: their writes are not counted"));
    }
    if uncleared > 0 {
        lines.push(format!(
            "{uncleared} threads may still hold the breakpoint: the game may stop at the next write there"
        ));
    }
    for v in &unwatched {
        lines.push(format!(
            "not watched (no debug register left): 0x{v:X}, the SDK's own view: its writes are not counted"
        ));
    }
    match function_table(&process, image_base) {
        Ok(table) => {
            for (function, n) in crate::watch::by_function(&table, &hits) {
                match function {
                    Some(g) => lines.push(format!("{n:6} sub_{g:08X}")),
                    None => lines.push(format!("{n:6} outside the game's code (the SDK or Windows)")),
                }
            }
        }
        // The writes are kept: by host instruction, with no guest function to put them to.
        Err(e) => {
            lines.push(format!("not put to functions: {e}"));
            lines.extend(hits.iter().map(|(at, n)| format!("{n:6} host 0x{at:X}")));
        }
    }
    Ok(lines.join("\n"))
}

/// The GRAW 1 object that holds the player's position and the camera's matrix, as a pointer path.
/// Found in training: it resolved in fresh runs, at the start and in cover. Read only the copies
/// below: other spots in the object are scratch the game reuses during a frame, and read wrong now
/// and then.
const GRAW1_OBJECT: &str = "[[[0x826671C4]+0x2EC]+0x2F0]";
/// The player's position (x, y, z; z up): read the same in 200 samples standing still.
const PLAYER_OFFSET: u64 = 0x3F4;
/// The camera's matrix: three rotation rows of four floats (the fourth unused), then the position
/// (x, y, z): see View::read for which column is where the view looks. The position read there sat
/// beside the player in cover, as the camera should. Never read wrong in 60 samples.
const CAMERA_MATRIX_OFFSET: u64 = 0x2CC;
/// Another copy of both, for runs where GRAW1_OBJECT leads elsewhere (two of three fresh runs on
/// 2026-12-02: its first word held a different object). Found with `views` and `pointers` in a run
/// where both resolved: this copy's camera followed a turn (heading and position agreed with
/// GRAW1_OBJECT's), and its player matched to the centimetre. Several static words lead to it.
const GRAW1_OBJECT_2: &str = "[[0x82653E40]+0xF0]";
/// Ways to GRAW1_OBJECT's object, tried in turn. In two runs (2026-12-02) it sat at
/// the same address, and in one, where GRAW1_OBJECT led elsewhere after a few minutes, the
/// word at 0x82653E3C held its address. None held through every run: the reads are checked (a
/// rotation, the camera beside the player) and the first that passes is used.
const GRAW1_OBJECT_ALSO: [&str; 3] = [GRAW1_OBJECT, "[0x82653E3C]", "0x40126358"];
const PLAYER_OFFSET_2: u64 = 0x5D0;
const CAMERA_MATRIX_OFFSET_2: u64 = 0x50;

/// GRAW 1: a list the program's data points to, of the characters in the level (the player and the
/// enemies spawned so far, dead ones too): the word at this path is the first of an array of object
/// addresses that ends with a zero. Found in training, with one enemy patrolling 29 m away.
const GRAW1_ACTORS: &str = "[[0x828F1820]]";
/// A character's position in its object (x, y, z, then 1.0): it moved with the patrolling enemy,
/// and the player's entry sat within half a metre of the player's position.
const ACTOR_POSITION: u64 = 0x290;

/// Whether 16 bytes are a position as the characters keep it (x, y, z, then 1.0) within `radius`
/// of `at` across and 3 m of it up or down.
fn position_near(bytes: &[u8], at: [f64; 3], radius: f64) -> Option<[f64; 3]> {
    let f: Vec<f64> = bytes.as_chunks::<4>().0.iter().take(4).map(|b| f32::from_be_bytes(*b) as f64).collect();
    (f.len() == 4 && f[3] == 1.0 && (f[0] - at[0]).hypot(f[1] - at[1]) <= radius && (f[2] - at[2]).abs() <= 3.0)
        .then(|| [f[0], f[1], f[2]])
}

/// Every position in guest memory laid out as the characters keep theirs, near `at` (see
/// position_near).
fn positions_near(process: &Process, base: u64, at: [f64; 3], radius: f64) -> Vec<(u64, [f64; 3])> {
    let mut found = Vec::new();
    each_scanned(process, base, |from, chunk| {
        for (k, slot) in chunk.as_chunks::<16>().0.iter().enumerate() {
            if let Some(p) = position_near(slot, at, radius) {
                found.push((from + (k * 16) as u64, p));
            }
        }
    });
    found
}

/// Where people not in the character list lie, the wounded teammate among them (the squad is not
/// in the list). Once he showed as 17 positions within a metre, 0.0 to 0.35 above `feet`, the
/// ground's height there. Left out: positions within 2 m of anyone in the list (the dead lie there
/// too), within 1.5 m of the player, and the upright (positions 0.6 to 1.65 above the feet within
/// half a metre: a try took the standing squad's feet first). Of the rest, the middle of each
/// densest metre with at least 3 in it, and its count, densest first.
fn lying_clusters(found: &[[f64; 3]], listed: &[[f64; 3]], player: [f64; 3], feet: f64) -> Vec<([f64; 3], usize)> {
    let near = |a: &[f64; 3], b: &[f64; 3]| (a[0] - b[0]).hypot(a[1] - b[1]);
    let upright = |p: &[f64; 3]| found.iter().any(|q| near(p, q) <= 0.5 && q[2] > feet + 0.6 && q[2] < feet + 1.65);
    let mut low: Vec<[f64; 3]> = found
        .iter()
        .filter(|p| p[2] >= feet - 0.1 && p[2] <= feet + 0.5 && listed.iter().all(|l| near(p, l) >= 2.0))
        .filter(|p| near(p, &player) >= 1.5 && !upright(p))
        .copied()
        .collect();
    let mut clusters = Vec::new();
    loop {
        let around = |c: &[f64; 3]| low.iter().filter(|p| near(p, c) <= 1.0).copied().collect::<Vec<_>>();
        let Some(best) = low.iter().map(around).max_by_key(|g| g.len()).filter(|g| g.len() >= 3) else { break };
        let n = best.len() as f64;
        let mid = [0, 1, 2].map(|k| best.iter().map(|p| p[k]).sum::<f64>() / n);
        // Everything within 1.5 m of it is the same body.
        low.retain(|p| near(p, &mid) > 1.5);
        clusters.push((mid, best.len()));
    }
    clusters
}

/// Every position in guest memory laid out as the characters keep theirs (x, y, z, 1.0; 16-byte
/// aligned) within --radius m (6) of the player: the list at GRAW1_ACTORS leaves out the squad,
/// and their objects are not like the player's, so they are looked for by place.
fn characters(o: &Options) -> Result<String, String> {
    let (process, base) = sight(o)?;
    // Read again for up to 3 s: one read caught mid-frame fails.
    let view = View::new(&process, base, o);
    let me = (0..100)
        .find_map(|_| {
            view.read().or_else(|| {
                std::thread::sleep(Duration::from_millis(30));
                None
            })
        })
        .ok_or("the player cannot be read")?
        .player;
    let radius = o.radius.unwrap_or(6.0);
    let found = positions_near(&process, base, me, radius);
    let mut lines =
        vec![format!("player ({:.2}, {:.2}, {:.2}); {} positions within {radius} m", me[0], me[1], me[2], found.len())];
    lines.extend(found.iter().map(|(a, p)| format!("0x{a:08X} ({:.2}, {:.2}, {:.2})", p[0], p[1], p[2])));
    Ok(lines.join("\n"))
}

/// actors(), tried again for up to 3 s when the list can't be read (unmapped for a moment). For
/// steps that need the list itself, where an empty one would mislead.
fn actors_soon(process: &Process, base: u64) -> Result<Vec<(u32, [f64; 3])>, String> {
    let started = Instant::now();
    loop {
        match actors(process, base) {
            Err(_) if started.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

/// How much of each character's object `dump-actors` writes.
const ACTOR_DUMP: usize = 0x1000;

/// Writes every listed character's object to `<run>/NAME.txt`: a line a word (offset, hex, as a
/// float), after a line naming the object and its position. For finding fields such as health by
/// comparing dumps taken alive, hit and dead.
fn dump_actors(o: &Options, name: &str) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let mut text = String::new();
    let all = actors_soon(&process, base)?;
    for (word, p) in &all {
        let mut bytes = vec![0u8; ACTOR_DUMP];
        if !process.read(base + *word as u64, &mut bytes) {
            text.push_str(&format!("actor 0x{word:08X} ({:.2}, {:.2}, {:.2}) unreadable\n", p[0], p[1], p[2]));
            continue;
        }
        text.push_str(&dump_text(*word, *p, &bytes));
    }
    let path = o.run_dir.join(format!("{name}.txt"));
    fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(format!("{} characters to {}", all.len(), path.display()))
}

fn dump_text(word: u32, p: [f64; 3], bytes: &[u8]) -> String {
    let mut text = format!("actor 0x{word:08X} ({:.2}, {:.2}, {:.2})\n", p[0], p[1], p[2]);
    for (k, w) in bytes.as_chunks::<4>().0.iter().enumerate() {
        text.push_str(&format!("{:04X} {:08X} {}\n", k * 4, u32::from_be_bytes(*w), f32::from_be_bytes(*w)));
    }
    text
}

/// The characters' positions, from the list at GRAW1_ACTORS.
fn actors(process: &Process, base: u64) -> Result<Vec<(u32, [f64; 3])>, String> {
    let list = address(process, base, GRAW1_ACTORS)?;
    // Up to its zero word, 64 entries a read: it keeps the dead and everyone spawned so far. 1024
    // at most, so a list read wrongly doesn't run on through memory.
    let mut entries = Vec::new();
    'read: for part in 0..16u64 {
        let at = base + list + part * 4 * 64;
        let mut words = [0u8; 4 * 64];
        // A read that runs past readable memory (the list near the end of its region): word by
        // word, up to the zero word; only a word of the list itself unreadable fails it.
        if !process.read(at, &mut words) {
            for (k, word) in words.chunks_exact_mut(4).enumerate() {
                if !process.read(at + 4 * k as u64, word) {
                    return Err("the character list cannot be read".into());
                }
                if word == [0; 4] {
                    break;
                }
            }
        }
        for word in words.as_chunks::<4>().0.iter().map(|w| u32::from_be_bytes(*w)) {
            if word == 0 {
                break 'read;
            }
            entries.push(word);
        }
        if part == 15 {
            return Err("the character list has no end in 1024 entries".into());
        }
    }
    let mut found = Vec::new();
    for word in entries {
        let mut bytes = [0u8; 16];
        if !process.read(base + word as u64 + ACTOR_POSITION, &mut bytes) {
            continue;
        }
        let f: Vec<f64> = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_be_bytes(*b) as f64).collect();
        if f[3] == 1.0 && f[..3].iter().all(|c| c.is_finite()) {
            found.push((word, [f[0], f[1], f[2]]));
        }
    }
    Ok(found)
}

/// Aims (LT held) from the camera at a world point, to within 0.3 degrees.
fn aim_at(o: &Options, view: &View, target: [f64; 3]) -> Result<String, String> {
    aim_within(o, view, target, 0.3, 15, true)
}

/// `pitch_first` (aim-at): a pitch more than 5 degrees off is also turned unaimed first, and the
/// aimed turn pushes harder when it stalls. Aimed through a
/// scope the view pitches slowly and the smallest pushes don't move it at all (stuck
/// 1.5 degrees low on a crate); but in cover it drops the lean (fire-at goes without it).
fn aim_within(
    o: &Options,
    view: &View,
    target: [f64; 3],
    tolerance: f64,
    seconds: u64,
    pitch_first: bool,
) -> Result<String, String> {
    let read = || {
        (0..100) // 3 s: leaned and aimed the view drops out for a second at times
            .find_map(|_| {
                view.read().or_else(|| {
                    std::thread::sleep(Duration::from_millis(30));
                    None
                })
            })
            .ok_or("the player or the view cannot be read")
    };
    let angles = |s: &Sight| {
        let (dx, dy, dz) = (target[0] - s.camera[0], target[1] - s.camera[1], target[2] - s.camera[2]);
        (dy.atan2(dx).to_degrees(), dz.atan2(dx.hypot(dy)).to_degrees())
    };
    let s = read()?;
    let (yaw, pitch) = angles(&s);
    let mut step = o.clone();
    // Far off in heading, unaimed first: aimed, some weapons (the rocket launcher) turn the view
    // very slowly. Not for pitch alone: in cover that drops the lean, and the aimed turn after it
    // starts while the lean animation still moves the camera.
    let off = (yaw - s.heading + 540.0).rem_euclid(360.0) - 180.0;
    if off.abs() > 15.0 || (pitch_first && (pitch - s.pitch).abs() > 5.0) {
        (step.yaw, step.pitch, step.aim) = (Some(yaw), Some(pitch), false);
        step.tolerance = Some(2.0);
        step.timeout = 8;
        let _ = turn(&step); // the aimed turn below says whether it got there (LT let go for this one)
    }
    step.aim = true;
    // The angles from where the camera is once aimed: leaning out of cover moves it (aimed from
    // the unleaned camera, a run ended a degree off and missed a box 16 m away).
    if aim_on(&o.run_dir)? {
        std::thread::sleep(Duration::from_millis(800));
    }
    let (yaw, pitch) = angles(&read()?);
    (step.yaw, step.pitch, step.aim) = (Some(yaw), Some(pitch), true);
    step.tolerance = Some(tolerance);
    step.timeout = seconds;
    // aim-at (the scoped crate) is where the view stalls short; fire-at in cover goes without.
    step.push_harder = pitch_first;
    let done = turn(&step)?;
    // Turning moves the camera a little too: once more from where it is now, if that is off.
    let (yaw2, pitch2) = angles(&read()?);
    if ((yaw2 - yaw + 540.0).rem_euclid(360.0) - 180.0).abs() > tolerance || (pitch2 - pitch).abs() > tolerance {
        (step.yaw, step.pitch) = (Some(yaw2), Some(pitch2));
        return turn(&step);
    }
    Ok(done)
}

/// A character's death marks in its object: bit 0x20000000 of the word at DEAD_FLAGS and the byte at
/// DEAD_BYTE are both clear on everyone alive and both set on the dead. Read from dumps of objective
/// 2's two enemies alive and dead, the player, and the entries 119 m up (2026-12-06). Height can't
/// tell: hit or nearly hit an enemy flinches, kneels or bends, and the dead ragdoll flat or slumped
/// (a body across objective 2's crates read 0.85 and was shot at 40 times).
const DEAD_FLAGS: u64 = 0x74;
const DEAD_BYTE: u64 = 0x520;

/// Whether the character object at `word` is marked dead (either mark), or can't be read.
fn is_dead(process: &Process, base: u64, word: u32) -> bool {
    let (mut flags, mut byte) = ([0u8; 4], [0u8; 1]);
    if !process.read(base + word as u64 + DEAD_FLAGS, &mut flags)
        || !process.read(base + word as u64 + DEAD_BYTE, &mut byte)
    {
        return true;
    }
    dead_marks(u32::from_be_bytes(flags), byte[0])
}

fn dead_marks(flags: u32, byte: u8) -> bool {
    flags & 0x2000_0000 != 0 || byte != 0
}

/// Where the player is, for leaving them out of a target list: from the view, or when it doesn't
/// read (leaned, aimed, being shot) where it last read.
fn player_now(view: &View) -> Option<[f64; 3]> {
    view.read().map(|s| s.player).or_else(|| LAST_SIGHT.lock().ok().and_then(|l| l.map(|(_, p)| p)))
}

/// The living character nearest (x, y) within the radius (`alive` says who is: is_dead). Not the
/// player (in the list too): none within 2 m of `player`, when it was read.
fn nearest_standing(
    all: Vec<(u32, [f64; 3])>,
    near: (f64, f64),
    radius: f64,
    player: Option<[f64; 3]>,
    alive: impl Fn(u32) -> bool,
) -> Option<(u32, [f64; 3])> {
    let from = |p: &[f64; 3]| (p[0] - near.0).hypot(p[1] - near.1);
    let me = |p: &[f64; 3]| player.is_some_and(|m| (p[0] - m[0]).hypot(p[1] - m[1]) < 2.0);
    // Nor the entries about 117 m up that wander the map (not people on the ground): one inside
    // the circle had order-at aim 66 degrees up.
    let level = |p: &[f64; 3]| player.map_or(p[2] < 50.0, |m| (p[2] - m[2]).abs() < 15.0);
    all.into_iter()
        .filter(|(id, p)| from(p) <= radius && !me(p) && level(p) && alive(*id))
        .min_by(|(_, a), (_, b)| from(a).total_cmp(&from(b)))
}

/// Aims at the character standing nearest (x, y) and orders the squad onto it (UP, aim held), as
/// the tutorial asks at objective 6: shot at from here, an enemy behind a block of pallets took 40
/// rounds and lived.
fn order_at(o: &Options, near: (f64, f64), radius: f64) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    // Looked for again for up to 15 s: 1.6 s after Enemies_Spawn the patrol was not in the list
    // yet.
    let clock = Instant::now();
    let (_, target) = loop {
        // A read of the list that fails (unmapped for a moment) counts as nobody found: tried again.
        if !process.running() {
            return Err("the game exited".into());
        }
        if let Some(found) =
            nearest_standing(actors(&process, base).unwrap_or_default(), near, radius, player_now(&view), |id| {
                !is_dead(&process, base, id)
            })
        {
            break found;
        }
        if clock.elapsed() >= Duration::from_secs(15) {
            // Not a failure: a later order round may find its circle empty; the fire-at after
            // it is what is checked.
            return Ok(format!("nobody standing within {radius} m of ({}, {}) in 15 s: no order", near.0, near.1));
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    if aim_on(&o.run_dir)? {
        std::thread::sleep(Duration::from_millis(500));
    }
    let mut o = o.clone();
    o.aim = true;
    // Tried again after a pause: a radio call's video over the view, or being hit, keeps it unread
    // for seconds at a time.
    let mut aimed = aim_within(&o, &view, [target[0], target[1], target[2] - 0.25], 0.5, 20, false);
    for _ in 0..3 {
        if !aimed.as_ref().is_err_and(|e| e.contains("cannot be read")) {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
        aimed = aim_within(&o, &view, [target[0], target[1], target[2] - 0.25], 0.5, 20, false);
    }
    let aimed = aimed?;
    send(&o.run_dir, "UP hold 0.2")?; // UP with the aim (LT) still held
    std::thread::sleep(Duration::from_millis(1500));
    aim_off(&o.run_dir)?;
    Ok(format!("ordered onto ({:.2}, {:.2}, {:.2}): {aimed}", target[0], target[1], target[2]))
}

/// Objective 6's heal: the bodies lying within the radius of (x, y) that are not in the character
/// list (lying_clusters, the feet 2 m below the player), nearest the player first: the wounded
/// teammate lay 2.5 to 5 m from where the player holds. To 0.7 m of each (at
/// most ten), facing it; then onto it if the heal icon (heal_icon) is not up. Y only with the icon
/// up, 3 times 2.5 s apart, until the step's until is met.
fn heal_near(o: &Options, near: (f64, f64), radius: f64, reached: &AtomicBool) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let (id, _game) = game(&o.run_dir)?;
    let window = win::main_window(id).ok_or("the game has no window to capture")?;
    let read = || {
        (0..100)
            .find_map(|_| {
                view.read().or_else(|| {
                    std::thread::sleep(Duration::from_millis(30));
                    None
                })
            })
            .ok_or("the player cannot be read".to_string())
    };
    let s = read()?;
    let feet = s.player[2] - 2.0;
    let found: Vec<[f64; 3]> =
        positions_near(&process, base, [near.0, near.1, feet], radius).into_iter().map(|(_, p)| p).collect();
    let listed: Vec<[f64; 3]> = actors_soon(&process, base)?.into_iter().map(|(_, p)| p).collect();
    let from = |p: &[f64; 3]| (p[0] - s.player[0]).hypot(p[1] - s.player[1]);
    let mut lying: Vec<[f64; 3]> =
        lying_clusters(&found, &listed, s.player, feet).into_iter().map(|(p, _)| p).collect();
    lying.sort_by(|a, b| from(a).total_cmp(&from(b)));
    lying.truncate(10);
    if lying.is_empty() {
        return Err(format!("nobody lying within {radius} m of ({}, {})", near.0, near.1));
    }
    let at = |v: &[[f64; 3]]| {
        v.iter().map(|p| format!("({:.2}, {:.2}, {:.2})", p[0], p[1], p[2])).collect::<Vec<_>>().join(", ")
    };
    let mut said = vec![format!("lying: {}", at(&lying))];
    // To `short` of it on the line from the player, facing it (a pitch as aim_within reckons one,
    // from the camera); then whether the heal icon is up.
    let visit = |down: &[f64; 3], short: f64| -> Result<(String, bool), String> {
        let s = read()?;
        let (dx, dy) = (down[0] - s.player[0], down[1] - s.player[1]);
        let k = ((dx.hypot(dy) - short) / dx.hypot(dy)).max(0.0);
        let mut step = o.clone();
        (step.x, step.y, step.radius, step.timeout) =
            (Some(s.player[0] + dx * k), Some(s.player[1] + dy * k), Some(0.3), 30);
        let walked = goto(&step).unwrap_or_else(|e| e);
        // Walked into a wall by a body, the player can end in cover, where he neither turns to it nor
        // heals: out of it first (Y only with that on offer).
        let (width, height, rgb) = frame(&o.run_dir, window)?;
        if cover_icon(width, height, &rgb) {
            send(&o.run_dir, "Y hold 0.2")?;
            std::thread::sleep(Duration::from_millis(800));
        }
        let s = read()?;
        let (dx, dy, dz) = (down[0] - s.camera[0], down[1] - s.camera[1], down[2] - s.camera[2]);
        let mut face = o.clone();
        (face.yaw, face.pitch, face.tolerance, face.aim, face.timeout) = (
            Some(dy.atan2(dx).to_degrees()),
            Some(dz.atan2(dx.hypot(dy)).to_degrees().max(-45.0)),
            Some(5.0),
            false,
            8,
        );
        let faced = turn(&face).unwrap_or_else(|e| e);
        std::thread::sleep(Duration::from_millis(300));
        let (width, height, rgb) = frame(&o.run_dir, window)?;
        Ok((format!("{walked}; {faced}"), heal_icon(width, height, &rgb)))
    };
    for (i, down) in lying.iter().enumerate() {
        if reached.load(Ordering::SeqCst) {
            break;
        }
        let (mut how, mut icon) = visit(down, 0.7)?;
        if !icon && !reached.load(Ordering::SeqCst) {
            let (closer, up) = visit(down, 0.0)?;
            (how, icon) = (format!("{how}; onto it: {closer}"), up);
        }
        let mut pic = o.clone();
        pic.name = Some(format!("heal-{}.png", i + 1));
        let _ = shot(&pic);
        let mut presses = 0;
        while icon && !reached.load(Ordering::SeqCst) && presses < 3 {
            send(&o.run_dir, "Y hold 0.3")?;
            presses += 1;
            std::thread::sleep(Duration::from_millis(2500));
        }
        said.push(format!(
            "by ({:.2}, {:.2}): {how}; {}",
            down[0],
            down[1],
            if icon { format!("heal icon, Y {presses}x") } else { "no heal icon".into() }
        ));
    }
    Ok(said.join("; "))
}

/// Objective 6's heal by the squad: the player looks at each body lying within the radius of (x, y)
/// (as heal_near finds them), nearest first, and presses UP, which orders a teammate to heal the
/// one looked at. No walking. Each gets 6 s for the step's until.
fn order_heal(o: &Options, near: (f64, f64), radius: f64, reached: &AtomicBool) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let read = || {
        (0..100)
            .find_map(|_| {
                view.read().or_else(|| {
                    std::thread::sleep(Duration::from_millis(30));
                    None
                })
            })
            .ok_or("the player cannot be read".to_string())
    };
    let s = read()?;
    let feet = s.player[2] - 2.0;
    let found: Vec<[f64; 3]> =
        positions_near(&process, base, [near.0, near.1, feet], radius).into_iter().map(|(_, p)| p).collect();
    let listed: Vec<[f64; 3]> = actors_soon(&process, base)?.into_iter().map(|(_, p)| p).collect();
    let from = |p: &[f64; 3]| (p[0] - s.player[0]).hypot(p[1] - s.player[1]);
    let mut lying: Vec<[f64; 3]> =
        lying_clusters(&found, &listed, s.player, feet).into_iter().map(|(p, _)| p).collect();
    lying.sort_by(|a, b| from(a).total_cmp(&from(b)));
    lying.truncate(10);
    if lying.is_empty() {
        return Err(format!("nobody lying within {radius} m of ({}, {})", near.0, near.1));
    }
    let mut said = Vec::new();
    for (i, down) in lying.iter().enumerate() {
        if reached.load(Ordering::SeqCst) {
            break;
        }
        let s = read()?;
        let (dx, dy, dz) = (down[0] - s.camera[0], down[1] - s.camera[1], down[2] - s.camera[2]);
        let mut face = o.clone();
        (face.yaw, face.pitch, face.tolerance, face.aim, face.timeout) = (
            Some(dy.atan2(dx).to_degrees()),
            Some(dz.atan2(dx.hypot(dy)).to_degrees().max(-45.0)),
            Some(3.0),
            false,
            8,
        );
        let faced = turn(&face).unwrap_or_else(|e| e);
        std::thread::sleep(Duration::from_millis(500));
        let mut pic = o.clone();
        pic.name = Some(format!("order-heal-{}.png", i + 1));
        let _ = shot(&pic);
        send(&o.run_dir, "UP hold 0.2")?;
        let clock = Instant::now();
        while !reached.load(Ordering::SeqCst) && clock.elapsed() < Duration::from_secs(6) {
            std::thread::sleep(Duration::from_millis(200));
        }
        said.push(format!("({:.2}, {:.2}, {:.2}) {:.1} m off: {faced}; UP", down[0], down[1], down[2], from(down)));
    }
    Ok(said.join("; "))
}

/// Shoots `shots` rounds at the living character nearest (x, y) within the radius, from cover at
/// its edge: aimed from cover, leaned out (LT), up to 3 rounds, back into cover, and again (an
/// enemy on patrol moves). The aim is from the camera to the character.
fn fire_at(o: &Options, near: (f64, f64), shots: usize, radius: f64, reached: &AtomicBool) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let read = || {
        (0..100) // 3 s: being shot, the view drops out for a moment at times
            .find_map(|_| {
                view.read().or_else(|| {
                    std::thread::sleep(Duration::from_millis(30));
                    None
                })
            })
            .ok_or("the player or the view cannot be read".to_string())
    };
    // Into cover first: the aim is taken from there. Let go of any trigger, held by aim_on or a
    // plan's press.
    send(&o.run_dir, "release triggers")?;
    std::thread::sleep(Duration::from_millis(700));
    let mut last = String::new();
    let mut fired = 0;
    // The character shot at, kept while it is alive (is_dead); then the living one nearest within
    // the radius (6 m unless given): objective 2 has two enemies, 3.4 m apart; a patrol walks.
    let mut locked: Option<u32> = None;
    // Only shots fired count towards N: a look that finds nobody standing doesn't use one up. Nobody
    // standing for 60 s in a row ends it (a step without an until).
    let mut nobody = Instant::now();
    while fired < shots {
        if reached.load(Ordering::SeqCst) {
            break; // the step's until is met: the target is down
        }
        // An unreadable list is nobody standing for a moment, but not with the game gone.
        if !process.running() {
            return Err(format!("the game exited ({fired} shots)"));
        }
        let all = actors(&process, base).unwrap_or_default();
        let kept = locked.and_then(|id| all.iter().find(|(a, _)| *a == id).copied());
        let alive = |id: u32| !is_dead(&process, base, id);
        let standing =
            kept.filter(|(id, _)| alive(*id)).or_else(|| nearest_standing(all, near, radius, player_now(&view), alive));
        // Nobody standing just now (all hit at once, or getting up): a look again shortly; the
        // step's until bounds it.
        let Some((id, target)) = standing else {
            if nobody.elapsed() >= Duration::from_secs(60) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        nobody = Instant::now();
        locked = Some(id);
        // The head: the position reads about 1.8 standing (the dead lie at about 0.45), and at 29 m
        // it is the head on screen. Aimed 0.1 m below it, the reticle sat on the upper chest and
        // the hit took the enemy to 52%, not down.
        let point = [target[0], target[1], target[2]];
        let angles = |camera: [f64; 3]| {
            let (dx, dy, dz) = (point[0] - camera[0], point[1] - camera[1], point[2] - camera[2]);
            (dy.atan2(dx).to_degrees(), dz.atan2(dx.hypot(dy)).to_degrees())
        };
        // As a person does it: a look at the target from cover (LT up), then LT (the lean out),
        // then the reticle onto the head with LT held, the rounds, back into cover
        // (LT let go), and again for the next.
        let s = read()?;
        let (yaw, pitch) = angles(s.camera);
        let mut step = o.clone();
        (step.yaw, step.pitch, step.tolerance, step.aim, step.timeout) = (Some(yaw), Some(pitch), Some(2.0), false, 3);
        let looked = turn(&step).unwrap_or_else(|e| e);
        aim_on(&o.run_dir)?;
        std::thread::sleep(Duration::from_millis(800)); // the lean coming out
                                                        // Leaned out, LT held: the reticle onto the head, then up to 3 rounds, one tap each (a
                                                        // press fires a single round), then back into cover.
        let mut aim = o.clone();
        aim.aim = true;
        let aimed = aim_within(&aim, &view, point, 0.3, 4, false).unwrap_or_else(|e| e);
        let rounds = (shots - fired).min(3);
        let lines: Vec<String> =
            (0..rounds).map(|i| format!("at {:.2} trigger 1 1 hold 0.1", 0.35 * i as f64)).collect();
        send_lines(&o.run_dir, &lines.iter().map(String::as_str).collect::<Vec<_>>())?;
        fired += rounds;
        // Each lean on its own line: a failed step says nothing of where its rounds went.
        eprintln!(
            "    {rounds} at ({:.2}, {:.2}, {:.2}): looked {looked}; aimed {aimed}",
            target[0], target[1], target[2]
        );
        std::thread::sleep(Duration::from_millis(350 * rounds as u64 + 200));
        // Back into cover.
        aim_off(&o.run_dir)?;
        std::thread::sleep(Duration::from_millis(700));
        last = format!("at ({:.2}, {:.2}, {:.2})", target[0], target[1], target[2]);
    }
    if fired == 0 {
        // Who there was instead: an until never met with nobody standing needs telling apart.
        let list = match actors(&process, base) {
            Ok(all) => all
                .iter()
                .map(|(_, p)| format!("({:.1}, {:.1}, {:.1})", p[0], p[1], p[2]))
                .collect::<Vec<_>>()
                .join(", "),
            Err(e) => format!("not read ({e})"),
        };
        return Ok(format!("0 shots: nobody standing within {radius} m; characters {list}"));
    }
    Ok(format!("{fired} shots, the last {last}"))
}

/// What the tools read of the player and the view.
#[derive(Clone, Copy, Debug)]
pub struct Sight {
    pub player: [f64; 3],
    pub camera: [f64; 3],
    /// Where the view looks, in degrees counter-clockwise from +x, seen from above.
    pub heading: f64,
    /// Up or down, in degrees.
    pub pitch: f64,
    /// Which of the View's layouts it was read from.
    pub source: usize,
}

/// Reads the player and the view through the object's pointer path, each time anew: GRAW 1's two
/// known copies in turn, or the --object given (with GRAW1_OBJECT's offsets).
struct View<'a> {
    process: &'a Process,
    base: u64,
    layouts: Vec<(String, u64, u64)>,
    /// The layouts from here on are the fixed address, read only near `last` (see read).
    fixed_from: usize,
    /// The heading and player of the last reading taken.
    last: std::cell::Cell<Option<(f64, [f64; 3])>>,
}

/// The heading and player of the last view reading in this process, by any View.
static LAST_SIGHT: std::sync::Mutex<Option<(f64, [f64; 3])>> = std::sync::Mutex::new(None);

impl<'a> View<'a> {
    fn new(process: &'a Process, base: u64, o: &Options) -> View<'a> {
        let (layouts, fixed_from) = match &o.object {
            Some(path) => (vec![(path.clone(), PLAYER_OFFSET, CAMERA_MATRIX_OFFSET)], 1),
            None => {
                // The fixed address last: it is the one that can hold some other object that
                // passes the checks (a push read 90 degrees apart from layout 1, and
                // both runs' fire-at swung off the enemy; it showed in neither run that killed
                // it). The pointer paths read the same as each other.
                let (fixed, paths): (Vec<&str>, Vec<&str>) =
                    GRAW1_OBJECT_ALSO.iter().partition(|p| !p.starts_with('['));
                let mut l: Vec<(String, u64, u64)> =
                    paths.iter().map(|p| (p.to_string(), PLAYER_OFFSET, CAMERA_MATRIX_OFFSET)).collect();
                l.push((GRAW1_OBJECT_2.into(), PLAYER_OFFSET_2, CAMERA_MATRIX_OFFSET_2));
                l.extend(fixed.iter().map(|p| (p.to_string(), PLAYER_OFFSET, CAMERA_MATRIX_OFFSET)));
                let fixed_from = l.len() - fixed.len();
                (l, fixed_from)
            }
        };
        View { process, base, layouts, fixed_from, last: std::cell::Cell::new(None) }
    }

    fn floats<const N: usize>(&self, at: u64) -> Option<[f64; N]> {
        let mut bytes = vec![0u8; 4 * N];
        self.process.read(self.base + at, &mut bytes).then_some(())?;
        let mut v = [0.0; N];
        for (i, f) in v.iter_mut().enumerate() {
            *f = f32::from_be_bytes(bytes[4 * i..4 * i + 4].try_into().ok()?) as f64;
        }
        v.iter().all(|c| c.is_finite()).then_some(v)
    }

    /// The layouts in order, the first that reads. The pointer paths read the same view
    /// (side by side at a cover edge); the fixed address, now last, read 90 degrees apart at times.
    /// Kept to the one that read last, one failed read of layout 0 kept a whole
    /// run off it, so layout 0 is tried first every time. `source` says which one read.
    fn read(&self) -> Option<Sight> {
        // The fixed address only while it agrees with the last reading (30 degrees, 1 m): once
        // the paths failed for a moment, the fixed address read heading 84.7 with the enemy at 157,
        // and the turn on it ended with the view on the floor; but in cover the paths can stay
        // unread for seconds (take-cover failed when the fixed address was never read).
        for (i, (path, player, camera)) in self.layouts.iter().enumerate() {
            let Some(mut s) = self.read_at(path, *player, *camera) else { continue };
            // The last reading is kept across Views (each step makes a new one), and with none yet the
            // fixed address is not taken at all: it would only have to agree with itself after.
            let last = self.last.get().or(*LAST_SIGHT.lock().unwrap_or_else(|e| e.into_inner()));
            if i >= self.fixed_from {
                let Some((heading, at)) = last else { continue };
                let off = ((s.heading - heading + 540.0).rem_euclid(360.0) - 180.0).abs();
                if off > 30.0 || (s.player[0] - at[0]).hypot(s.player[1] - at[1]) > 1.0 {
                    continue;
                }
            }
            s.source = i;
            self.last.set(Some((s.heading, s.player)));
            *LAST_SIGHT.lock().unwrap_or_else(|e| e.into_inner()) = Some((s.heading, s.player));
            return Some(s);
        }
        None
    }

    fn read_at(&self, path: &str, player_offset: u64, camera_offset: u64) -> Option<Sight> {
        let object = address(self.process, self.base, path).ok()?;
        let player: [f64; 3] = self.floats(object + player_offset)?;
        // Three rotation rows of four floats (the fourth unused), then the position.
        let m: [f64; 15] = self.floats(object + camera_offset)?;
        // A path that leads to some other object can still hold a rotation by chance: the camera
        // must also sit by the player.
        let apart = (m[12] - player[0]).hypot(m[13] - player[1]).hypot(m[14] - player[2]);
        (apart < 5.0).then_some(())?;
        // The second row is where the view looks, in the world (x, y, z up); the first is the view's
        // side, always level. Measured holding the stick up at headings 0, 90, 180 and -90 in the
        // open: the second row's z rose with the view at every heading. (The first column's z,
        // read before, is the up row's x: its sign turned with the heading past 90 degrees.)
        let forward = [m[4], m[5], m[6]];
        // A matrix caught while the game rewrites that memory mid-frame isn't a rotation: refuse it
        // (two rows of unit length at right angles, within a little).
        let (r0, r1) = ([m[0], m[1], m[2]], forward);
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let unit = |v: [f64; 3]| (dot(v, v) - 1.0).abs() < 0.02;
        (unit(r0) && unit(r1) && dot(r0, r1).abs() < 0.02).then_some(())?;
        let flat = forward[0].hypot(forward[1]);
        (flat > 1e-6 || forward[2].abs() > 1e-6).then_some(())?;
        Some(Sight {
            player,
            camera: [m[12], m[13], m[14]],
            heading: forward[1].atan2(forward[0]).to_degrees(),
            pitch: forward[2].atan2(flat).to_degrees(),
            source: 0,
        })
    }
}

/// The right stick across for turning from `now` to `want` degrees: the error in (-180, 180],
/// and the stick. The right stick to the right turns clockwise (lowers the heading). Measured
/// standing in training, half a second at each strength: below about 0.4 nothing, 0.45 1.3°,
/// 0.55 3.5°, 0.65 4.8°, 0.8 7.7°, full 43° (the game speeds up at full). So steps, not a slope:
/// full when far, slower near the goal so it isn't passed, never below what moves at all.
pub fn turn_stick(now: f64, want: f64, aiming: bool) -> (f64, f64) {
    let error = (want - now + 540.0).rem_euclid(360.0) - 180.0;
    let size = match error.abs() {
        e if e > 25.0 && !aiming => 1.0,
        e if e > 8.0 => 0.8,
        e if e > 3.0 => 0.65,
        _ => 0.5,
    };
    (error, -size * error.signum())
}

/// One step of walking to a point: (left stick across, left stick forward, right stick across,
/// distance left). The left stick moves the player relative to the view, so it points straight at
/// the point whatever the view's heading: the player walks a straight line (slower near the point
/// so it isn't passed). The view follows only when far off, at a steady rate: it doesn't steer, so
/// its lag can't make the walk swing.
pub fn steer(player: (f64, f64), heading: f64, target: (f64, f64)) -> (f64, f64, f64, f64) {
    let (wx, wy) = (target.0 - player.0, target.1 - player.1);
    let distance = wx.hypot(wy);
    if distance < 1e-6 {
        return (0.0, 0.0, 0.0, distance);
    }
    // Counter-clockwise from the view to the point.
    let error = (wy.atan2(wx).to_degrees() - heading + 540.0).rem_euclid(360.0) - 180.0;
    let speed = (distance / 2.0).clamp(0.35, 1.0);
    // The larger of the two is the speed: split evenly, a slow speed would leave both in the
    // stick's dead zone (stuck 0.3 m from a point off to the side).
    let (sin, cos) = (-error.to_radians().sin(), error.to_radians().cos());
    let scale = speed / sin.abs().max(cos.abs());
    let (across, forward) = (sin * scale, cos * scale);
    let turn = if error.abs() > 30.0 { -0.8 * error.signum() } else { 0.0 };
    (across, forward, turn, distance)
}

fn sight(o: &Options) -> Result<(Process, u64), String> {
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    Ok((process, base))
}

/// Walks the player to (x, y) within --radius metres, reading the player and the view every tick.
fn goto(o: &Options) -> Result<String, String> {
    let target = (o.x.ok_or("goto needs --x")?, o.y.ok_or("goto needs --y")?);
    let radius = o.radius.unwrap_or(1.0);
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let clock = Instant::now();
    let mut last_progress = (Instant::now(), f64::MAX);
    let release = || stop_stick(&o.run_dir, "left+right");
    let mut unreadable_since: Option<Instant> = None;
    let mut held = [0.0; 3];
    // When the held line was sent: sent again before its 30 s run out, on a long straight walk.
    let mut sent_at = Instant::now();
    loop {
        if !process.running() {
            return Err("the game exited".into());
        }
        // A read caught mid-frame is refused by View::read: try again shortly, and give up only
        // when the view stays unreadable for 3 s.
        let Some(s) = view.read() else {
            if unreadable_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3) {
                return Err(and_let_go("the player or the view cannot be read".into(), release()));
            }
            std::thread::sleep(Duration::from_millis(30));
            continue;
        };
        unreadable_since = None;
        let p = (s.player[0], s.player[1]);
        let (across, forward, turn, distance) = steer(p, s.heading, target);
        if distance <= radius {
            release()?;
            return Ok(format!(
                "{:.1} s: at ({:.2}, {:.2}), {distance:.2} m from the point",
                clock.elapsed().as_secs_f64(),
                p.0,
                p.1
            ));
        }
        if distance < last_progress.1 - 0.3 {
            last_progress = (Instant::now(), distance);
        } else if last_progress.0.elapsed() >= Duration::from_secs(4) {
            return Err(and_let_go(
                format!("stuck at ({:.2}, {:.2}), {distance:.2} m from the point", p.0, p.1),
                release(),
            ));
        }
        if clock.elapsed() >= Duration::from_secs(o.timeout) {
            return Err(and_let_go(
                format!("not there in {} s: at ({:.2}, {:.2}), {distance:.2} m away", o.timeout, p.0, p.1),
                release(),
            ));
        }
        // Both sticks held, as a person holds them, and moved only when the push changes by a
        // twentieth (rounded, so a walk isn't a stream of new lines).
        let push = [across, forward, turn].map(|v| (v * 20.0).round() / 20.0);
        if held != push || (push != [0.0; 3] && sent_at.elapsed() >= Duration::from_secs(20)) {
            send_lines(
                &o.run_dir,
                &["release left+right", &format!("stick {:.2} {:.2} {:.2} 0 hold 30", push[0], push[1], push[2])],
            )
            .inspect_err(|_| {
                let _ = send(&o.run_dir, "release left+right"); // the earlier hold: tried
            })?;
            sent_at = Instant::now();
            held = push;
        }
        std::thread::sleep(Duration::from_millis(50)); // the next look at the game
    }
}

/// Where the player is and where the view looks.
fn look(o: &Options) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    // Every layout that reads, one line each: they are different cameras (layout 1 aimed
    // 2 degrees off layout 0's aim at the same enemy), so they are compared side by side.
    let lines: Vec<String> = view
        .layouts
        .iter()
        .enumerate()
        .filter_map(|(i, (path, player, camera))| view.read_at(path, *player, *camera).map(|s| (i, s)))
        .map(|(i, s)| {
            format!(
                "player {:.2} {:.2} {:.2}  camera {:.2} {:.2} {:.2}  heading {:.1}  pitch {:.1}  (layout {i})",
                s.player[0], s.player[1], s.player[2], s.camera[0], s.camera[1], s.camera[2], s.heading, s.pitch
            )
        })
        .collect();
    if lines.is_empty() {
        return Err("the player or the view cannot be read".into());
    }
    Ok(lines.join("\n"))
}

/// Camera matrices in memory near a character from the character list: three rotation rows (laid
/// out as at CAMERA_MATRIX_OFFSET) with a position within 4 m of one. For when GRAW1_OBJECT stops
/// resolving: each hit's object would be the hit less CAMERA_MATRIX_OFFSET, and `pointers` on it
/// finds paths to it.
fn views(o: &Options) -> Result<String, String> {
    let (process, base) = sight(o)?;
    // Not a character at the origin (one sits there in training): every identity matrix is near it.
    let people: Vec<_> = actors(&process, base)?.into_iter().filter(|(_, p)| p[0].hypot(p[1]) > 1.0).collect();
    if people.is_empty() {
        return Err("no characters in the list".into());
    }
    let mut lines = vec![format!(
        "{} characters: {}",
        people.len(),
        people
            .iter()
            .map(|(a, p)| format!("0x{a:08X} ({:.1}, {:.1}, {:.1})", p[0], p[1], p[2]))
            .collect::<Vec<_>>()
            .join(", ")
    )];
    let mut hits = 0;
    // The last 14 floats of the read before, and where they end: a matrix across two reads is found
    // when they meet (its starts there had too few floats to be tried before).
    let mut carry: (Vec<f32>, u64) = (Vec::new(), 0);
    each_scanned(&process, base, |from, chunk| {
        let mut f: Vec<f32> = if carry.1 == from { std::mem::take(&mut carry.0) } else { Vec::new() };
        let at = from - 4 * f.len() as u64;
        f.extend(chunk.as_chunks::<4>().0.iter().map(|b| f32::from_be_bytes(*b)));
        carry = (f[f.len().saturating_sub(14)..].to_vec(), from + chunk.len() as u64);
        for i in 0..(f.len() + 1).saturating_sub(15) {
            // the last start that has 15 floats
            // The position first: it rules out nearly everything.
            let (x, y, z) = (f[i + 12] as f64, f[i + 13] as f64, f[i + 14] as f64);
            let Some((who, _)) =
                people.iter().find(|(_, p)| (p[0] - x).hypot(p[1] - y) < 4.0 && (p[2] - z).abs() < 4.0)
            else {
                continue;
            };
            let m: Vec<f64> = f[i..i + 15].iter().map(|&v| v as f64).collect();
            let (c0, c1) = ([m[0], m[1], m[2]], [m[4], m[5], m[6]]); // the side and forward rows (View::read_at)
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            if (dot(c0, c0) - 1.0).abs() < 0.02 && (dot(c1, c1) - 1.0).abs() < 0.02 && dot(c0, c1).abs() < 0.02 {
                hits += 1;
                if hits <= 40 {
                    let heading = m[5].atan2(m[4]).to_degrees();
                    lines.push(format!(
                        "0x{:08X} at ({x:.2}, {y:.2}, {z:.2}) near 0x{who:08X}, heading {heading:.1}",
                        at + 4 * i as u64
                    ));
                }
            }
        }
    });
    lines.push(format!("{hits} matrices"));
    Ok(lines.join("\n"))
}

/// Turns the view to a heading (degrees, as `look` prints it). With --aim the aim is held while
/// turning and for two seconds after, for a shot.
fn turn(o: &Options) -> Result<String, String> {
    let want = o.yaw.ok_or("turn needs --yaw")?;
    let tolerance = o.tolerance.unwrap_or(1.0);
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let clock = Instant::now();
    let mut unreadable_since: Option<Instant> = None;
    // Aimed: LT held from here and still held when this returns (the step after shoots or lets go).
    // Aiming moves the view a little: start it before measuring. Unaimed: LT let go.
    if o.aim {
        if aim_on(&o.run_dir)? {
            std::thread::sleep(Duration::from_millis(600));
        }
    } else {
        aim_off(&o.run_dir)?;
    }
    // When the pitch error last shrank, and to what; and whether the last read was on target.
    let mut pitch_best = (Instant::now(), f64::NAN);
    let mut yaw_best = (Instant::now(), f64::NAN);
    let mut settling = false;
    // The right stick as held now.
    let mut held = (0.0, 0.0);
    let mut sent_at = Instant::now(); // the held line again before its 30 s run out
    loop {
        if !process.running() {
            return Err("the game exited".into());
        }
        // A read caught mid-frame is skipped, not acted on (View::read refuses it).
        let Some(s) = view.read() else {
            // Skipped while mid-frame; given up when it stays unreadable (another game, a loading
            // screen) or the time is out.
            if unreadable_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3)
                || clock.elapsed() >= Duration::from_secs(o.timeout)
            {
                return Err(and_let_go(
                    "the player or the view cannot be read".into(),
                    stop_stick(&o.run_dir, "right"),
                ));
            }
            std::thread::sleep(Duration::from_millis(30));
            continue;
        };
        unreadable_since = None;
        let (error, across) = turn_stick(s.heading, want, o.aim);
        // Across too: scoped, a 0.5 push didn't move it (stuck 1.7 degrees off).
        if !(error.abs() >= yaw_best.1 - 0.2) {
            yaw_best = (Instant::now(), error.abs());
        }
        let stalled = yaw_best.0.elapsed();
        let floor = if !o.push_harder {
            0.0
        } else if stalled >= Duration::from_millis(1400) {
            1.0
        } else if stalled >= Duration::from_millis(700) {
            0.8
        } else {
            0.0
        };
        let across = if across.abs() < floor { floor * across.signum() } else { across };
        let across = if error.abs() <= tolerance { 0.0 } else { across };
        // Pitch: the stick that way moves the reading towards the pitch asked for.
        let (pitch_error, up) = match o.pitch {
            Some(p) => {
                let (e, stick) = turn_stick(s.pitch, p, true);
                // No turning the stick round on a growing error: every time it did, something else was
                // moving the camera (the shake of being shot, a lean starting), and it drove the view
                // into the ground.
                // Through a scope the smallest push doesn't move the view at all (one
                // run stopped 1.5 degrees low on a crate): when the pitch hasn't come closer
                // for 0.7 s, a little more.
                if !(e.abs() >= pitch_best.1 - 0.2) {
                    pitch_best = (Instant::now(), e.abs());
                }
                // Scoped, 0.8 for 0.4 s moved it only 0.4 degrees: 0.8, then full.
                let stalled = pitch_best.0.elapsed();
                let floor = if !o.push_harder {
                    0.0
                } else if stalled >= Duration::from_millis(1400) {
                    1.0
                } else if stalled >= Duration::from_millis(700) {
                    0.8
                } else {
                    0.0
                };
                let stick = if stick.abs() < floor { floor * stick.signum() } else { stick };
                (e, if e.abs() <= tolerance { 0.0 } else { -stick })
            }
            None => (0.0, 0.0),
        };
        if across == 0.0 && up == 0.0 && !settling {
            // On target: hands off, then a look again. A view still moving from a push (it
            // carries on for a moment) would put the shots off target (shots missed so).
            stop_stick(&o.run_dir, "right")?;
            held = (0.0, 0.0);
            settling = true;
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        settling = false;
        if across == 0.0 && up == 0.0 {
            stop_stick(&o.run_dir, "right")?;
            return Ok(format!(
                "{:.1} s: heading {:.1}, pitch {:.1} (layout {})",
                clock.elapsed().as_secs_f64(),
                s.heading,
                s.pitch,
                s.source
            ));
        }
        if clock.elapsed() >= Duration::from_secs(o.timeout) {
            let failed = format!(
                "heading {:.1} (off {error:.1}), pitch {:.1} (off {pitch_error:.1}, layout {}) after {} s",
                s.heading, s.pitch, s.source, o.timeout
            );
            return Err(and_let_go(failed, stop_stick(&o.run_dir, "right")));
        }
        // Held, as a person holds it: a new line only when the push changes.
        if held != (across, up) || (held != (0.0, 0.0) && sent_at.elapsed() >= Duration::from_secs(20)) {
            hold_stick(&o.run_dir, true, across, up)?;
            sent_at = Instant::now();
            held = (across, up);
        }
        std::thread::sleep(Duration::from_millis(50)); // the next look at the view
    }
}

/// One line of a plan: an action and, after `until`, the state that ends it and the seconds to
/// wait for it (60 by default).
#[derive(Debug, PartialEq)]
pub struct Step {
    pub action: Vec<String>,
    pub until: Option<(String, u64)>,
    /// Written `upto`: the time running out ends the action without failing the plan.
    pub may_miss: bool,
    /// Skipped when this state has already entered.
    pub unless: Option<String>,
}

/// A plan file: one step a line, `#` starts a comment, blank lines are skipped.
///   goto X Y [radius]          walk to a point
///   turn HEADING [PITCH]       turn the view (degrees, as `live look` prints them)
///   aim HEADING PITCH          the same, holding the aim
///   press <pad script line>    as `live press`, e.g. press RB hold 0.3; several separated by `;`,
///                              later ones led by `at T` to come T s after the first. Held for its
///                              whole hold even after the step ends (a peek held through the shots
///                              after it): `press release left` (or right, triggers, buttons) ends it
///                              sooner; `at T` lines not begun by the step's end are dropped (a
///                              release among them comes then instead)
///   repeat S <pad lines>       the lines (as press) again every S s (0.2 to 10) until the until is met
///   watch STATE                a later until of exactly STATE counts from here, not from its own step
///                              (for a state entered while earlier steps run); fails if already entered
///   kit-menu                   waits for a kit menu (its Accept label), then A a page (its title
///                              changing) until it is gone
///   rocket                     one Zeus rocket at the target in the sights, each part checked on the
///                              HUD: the view still, a target, its range holding still, the round fired, the reload
///   walk X Y [S]               the left stick held at X Y until the until's state enters, S s at most (3)
///   fire N [HEADING PITCH]     N single shots, aim held; with angles, aimed there before each
///                              (later ones 0.4 or 0.8 degrees higher or lower in turn)
///   fire N at X Y Z            N single shots at a world point, aimed from the camera before each (later
///                              ones 0.15 or 0.3 m higher or lower)
///   fire-at X Y N [R]          N shots at the character nearest (X, Y) within R m (6), aimed anew each shot
///   aim-at X Y Z               aim (LT held) at a world point, from where the camera is
///   order-at X Y [R]           aim at the character nearest (X, Y) within R m (6) and order the squad onto it (UP)
///   heal-near X Y [R]          walk by each body lying within R m (6) of (X, Y); Y where the heal icon shows
///   order-heal X Y [R]         look at each body lying within R m (6) of (X, Y) and press UP: a teammate heals it
///   to-square                  walk to the HUD's yellow square for a position (needs an until)
///   take-cover                 walk into the cover ahead; fails if the height did not drop
///   cover-exit                 leave cover (Y), the movement stick let go first
///   switch-to zeus             the weapon list (hold B, UP) until the HUD's weapon label shows that
///                              weapon (zeus, grenade or rifle)
///   choose B|A UP|DOWN NAME    hold B (weapons) or A (grenades) until the list is up, the direction,
///                              let go; until the weapon label holds NAME (any case), 6 rounds at most
///   prompt PATTERN [S]         until the tutorial line shows text matching PATTERN (no spaces: \s),
///                              S s at most (60)
///   map-onto [DX DY]           the tactical map panned until the destination square is DX, DY px
///                              right of and below the cursor (0 0)
///   lean-toward X Y            in cover: face the side of (x, y) (RB), hold the stick to that edge
///   shot NAME                  a screenshot, NAME.png in the run folder (letters, digits, -)
///   settle S                   let an animation finish (5 s at most)
///   wait                       nothing: only the until
/// Any step can end with `until <state regex> [seconds]`, and before that with `unless <state
/// regex>`: the step is skipped once that state has entered (tries at something that may already
/// be done, such as a second rocket at a vehicle the first may have killed). `upto` in place of
/// `until` stops the action the same way, but the time running out does not fail the plan: a
/// first try, with `unless` steps after it for a second.
pub fn parse_plan(text: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (n, line) in text.lines().enumerate() {
        // A comment starts at a # that begins the line or follows a space: one inside a word (a
        // pattern such as Press#1) is kept.
        let cut = line
            .char_indices()
            .find(|&(i, c)| c == '#' && (i == 0 || line[..i].ends_with(char::is_whitespace)))
            .map_or(line.len(), |(i, _)| i);
        let line = line[..cut].trim();
        if line.is_empty() {
            continue;
        }
        let words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
        let end = words.iter().position(|w| w == "until" || w == "upto");
        let may_miss = end.is_some_and(|i| words[i] == "upto");
        let (action, until) = match end {
            Some(i) => {
                let state = words.get(i + 1).ok_or(format!("line {}: until needs a state", n + 1))?.clone();
                let seconds = match words.get(i + 2) {
                    Some(s) => s.parse().map_err(|_| format!("line {}: {s} is not seconds", n + 1))?,
                    None => 60,
                };
                if words.len() > i + 3 {
                    return Err(format!("line {}: nothing goes after the seconds of until", n + 1));
                }
                Pattern::new(&state).map_err(|e| format!("line {}: {e}", n + 1))?;
                (words[..i].to_vec(), Some((state, seconds)))
            }
            None => (words, None),
        };
        let (action, unless) = match action.iter().position(|w| w == "unless") {
            Some(i) if action.len() == i + 2 => {
                Pattern::new(&action[i + 1]).map_err(|e| format!("line {}: {e}", n + 1))?;
                (action[..i].to_vec(), Some(action[i + 1].clone()))
            }
            Some(_) => return Err(format!("line {}: unless takes one state, before any until", n + 1)),
            None => (action, None),
        };
        // A shot count: a whole number, 1 or more (2.5 would fire 2).
        let count = |a: &String| a.parse::<u32>().is_ok_and(|c| c >= 1);
        let numbers = |least: usize, most: usize| {
            let args = &action[1..];
            (args.len() >= least
                && args.len() <= most
                && args.iter().all(|a| a.parse::<f64>().is_ok_and(f64::is_finite)))
            .then_some(())
            .ok_or(format!("line {}: {} takes {least} to {most} numbers", n + 1, action[0]))
        };
        match action.first().map(String::as_str) {
            Some("goto") => numbers(2, 3)?,
            Some("turn") => numbers(1, 2)?,
            Some("aim") => numbers(2, 2)?,
            Some("lean-toward") => numbers(2, 2)?,
            Some("aim-at") => numbers(3, 3)?,
            Some("fire-at") => numbers(3, 4).and_then(|()| {
                count(&action[3])
                    .then_some(())
                    .ok_or(format!("line {}: fire-at takes X Y, a whole count of 1 or more and a radius", n + 1))
            })?,
            Some("fire")
                if action.len() == 6
                    && action[2] == "at"
                    && count(&action[1])
                    && action[3..].iter().all(|a| a.parse::<f64>().is_ok_and(f64::is_finite)) => {}
            Some("fire") => numbers(1, 3).and_then(|()| {
                (count(&action[1]) && action.len() != 3).then_some(()).ok_or(format!(
                    "line {}: fire takes a whole count of 1 or more, then a heading and pitch, `at X Y Z` or nothing",
                    n + 1
                ))
            })?,
            Some("press") if pad_lines(&action[1..].join(" ")) => {}
            Some("repeat")
                if until.is_some()
                    && action.len() > 2
                    && action[1].parse::<f64>().is_ok_and(|s| (0.2..=10.0).contains(&s))
                    && pad_lines(&action[2..].join(" ")) => {}
            Some("watch") if action.len() == 2 && until.is_none() && unless.is_none() => {
                Pattern::new(&action[1]).map_err(|e| format!("line {}: {e}", n + 1))?;
            }
            Some("kit-menu" | "rocket") if action.len() == 1 => {}
            // The time a push, if given: more than 0 and at most 30 s (the driver drops a negative hold).
            Some("walk") if until.is_some() => numbers(2, 3).and_then(|()| {
                action
                    .get(3)
                    .is_none_or(|s| s.parse::<f64>().is_ok_and(|s| s > 0.0 && s <= 30.0))
                    .then_some(())
                    .ok_or(format!("line {}: walk takes X Y and a time of more than 0 to 30 s", n + 1))
            })?,
            Some("cover-exit" | "take-cover") if action.len() == 1 => {}
            Some("switch-to") if action.len() == 2 && ["zeus", "grenade", "rifle"].contains(&action[1].as_str()) => {}
            Some("choose")
                if action.len() == 4
                    && ["A", "B"].contains(&action[1].as_str())
                    && ["UP", "DOWN"].contains(&action[2].as_str()) => {}
            Some("prompt")
                if (2..=3).contains(&action.len())
                    && action.get(2).is_none_or(|s| s.parse::<u64>().is_ok_and(|s| (1..=300).contains(&s))) =>
            {
                Pattern::new(&action[1]).map_err(|e| format!("line {}: {e}", n + 1))?;
            }
            Some("map-onto")
                if action.len() == 1
                    || (action.len() == 3
                        && action[1..].iter().all(|a| a.parse::<f64>().is_ok_and(f64::is_finite))) => {}
            Some("shot" | "dump-actors")
                if action.len() == 2 && action[1].chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => {}
            Some("order-at") => numbers(2, 3)?,
            Some("heal-near") => numbers(2, 3)?,
            Some("order-heal") => numbers(2, 3)?,
            Some("to-square") if action.len() == 1 && until.is_some() => {}
            Some("settle") => numbers(1, 1).and_then(|()| {
                (0.0..=5.0)
                    .contains(&action[1].parse::<f64>().unwrap_or(9.0))
                    .then_some(())
                    .ok_or(format!("line {}: settle is 0 to 5 s (for animations)", n + 1))
            })?,
            Some("wait") if action.len() == 1 && until.is_some() => {}
            _ => return Err(format!("line {}: not a step: {line}", n + 1)),
        }
        steps.push(Step { action, until, may_miss, unless });
    }
    // A watch no later until takes up would run to the plan's end for nothing: a misspelt state.
    for (i, step) in steps.iter().enumerate() {
        if step.action[0] == "watch"
            && !steps[i + 1..].iter().any(|s| s.until.as_ref().is_some_and(|(state, _)| *state == step.action[1]))
        {
            return Err(format!("watch {}: no later step waits until it", step.action[1]));
        }
    }
    Ok(steps)
}

/// Walks into the cover ahead (the left stick forward for 1.5 s) and checks that the player took
/// it: in cover the player's height drops (2.25 standing in the open, 2.11 in standing cover and
/// 1.85 behind low cover in training).
fn take_cover(o: &Options) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let read = || {
        (0..30)
            .find_map(|_| {
                view.read().or_else(|| {
                    std::thread::sleep(Duration::from_millis(30));
                    None
                })
            })
            .ok_or("the player or the view cannot be read".to_string())
    };
    let before = read()?.player;
    send(&o.run_dir, "stick 0 1 0 0 hold 1.5")?;
    std::thread::sleep(Duration::from_millis(2000)); // the push and the animation into cover
    let after = read()?.player;
    let drop = before[2] - after[2];
    // The HUD's cover icon as well: a height read just before the push once came back 0.00, and
    // the player was in cover.
    let (id, _game) = game(&o.run_dir)?;
    let window = win::main_window(id).ok_or("the game has no window to capture")?;
    let (width, height, rgb) = frame(&o.run_dir, window)?;
    if drop < 0.08 && !cover_icon(width, height, &rgb) {
        return Err(format!(
            "no cover taken: at ({:.2}, {:.2}), height {:.2} (was {:.2})",
            after[0], after[1], after[2], before[2]
        ));
    }
    Ok(format!("in cover at ({:.2}, {:.2}), height {:.2}", after[0], after[1], after[2]))
}

/// In cover, gets to the edge on the side of (x, y), facing it, so that holding LT (a later step)
/// leans out there and aims. Facing in cover is set by RB (switch side), not by moving: RB moves
/// the player about 0.6 m along the cover towards the side it then faces, so RB is pressed and the
/// shift read, and if it went away from (x, y), RB again. Then the movement stick is held towards
/// that side until the player stops moving along the cover (1.5 s: the slide pauses by itself on
/// the way), and let go. Held at the edge, the player leans over sideways (the tutorial's peek).
fn lean_toward(o: &Options, target: (f64, f64)) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let read = || -> Result<Sight, String> {
        for _ in 0..100 {
            // 3 s, as in aim_within
            if let Some(s) = view.read() {
                return Ok(s);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        Err("the player or the view cannot be read".into())
    };
    let dot = |a: (f64, f64), b: (f64, f64)| a.0 * b.0 + a.1 * b.1;
    // Still first: taking cover and switching side are animations; a move read during one would
    // measure it.
    let still = || -> Result<(), String> {
        let settled = Instant::now();
        loop {
            let a = read()?.player;
            std::thread::sleep(Duration::from_millis(300));
            let b = read()?.player;
            if (b[0] - a[0]).hypot(b[1] - a[1]) < 0.02 {
                return Ok(());
            }
            if settled.elapsed() >= Duration::from_secs(5) {
                return Err("the player kept moving for 5 s".into());
            }
        }
    };
    let swap = || -> Result<(f64, f64), String> {
        still()?;
        let before = read()?.player;
        send(&o.run_dir, "RB hold 0.2")?;
        std::thread::sleep(Duration::from_millis(500));
        still()?;
        let after = read()?.player;
        Ok((after[0] - before[0], after[1] - before[1]))
    };
    let shift = swap()?;
    let size = shift.0.hypot(shift.1);
    // Out of cover RB does no side switch and the player stays put: stop rather than go on in the
    // open (in cover the shift was about 0.6 m every time, never over 0.7).
    if !(0.2..=1.2).contains(&size) {
        return Err(format!("not a side switch in cover: RB moved the player {size:.2} m"));
    }
    // The cover's direction, the way the player now faces.
    let mut facing = (shift.0 / size, shift.1 / size);
    let mut swaps = 1;
    let p = read()?.player;
    if dot((target.0 - p[0], target.1 - p[1]), facing) < 0.0 {
        swap()?;
        swaps += 1;
        facing = (-facing.0, -facing.1);
    }
    let s = read()?;
    let start = s.player;
    // The stick across that moves the player that way: the screen's right in the world is a
    // heading 90 degrees lower (headings turn counter-clockwise).
    let right = ((s.heading - 90.0).to_radians().cos(), (s.heading - 90.0).to_radians().sin());
    let stick = if dot(facing, right) >= 0.0 { 1.0 } else { -1.0 };
    hold_stick(&o.run_dir, false, stick, 0.0)?;
    let mut furthest = 0.0_f64;
    let mut since = Instant::now(); // when it last got further
    let clock = Instant::now();
    let result = loop {
        std::thread::sleep(Duration::from_millis(100));
        let Ok(now) = read() else { break Err("the player or the view cannot be read".to_string()) };
        let along = dot((now.player[0] - start[0], now.player[1] - start[1]), facing);
        if along > furthest + 0.03 {
            (furthest, since) = (along, Instant::now());
        } else if since.elapsed() >= Duration::from_millis(1500) {
            break Ok(format!(
                "RB {swaps}x (shift {size:.2} m), at the edge ({:.2}, {:.2}), {furthest:.2} m along",
                now.player[0], now.player[1]
            ));
        }
        if clock.elapsed() >= Duration::from_secs(10) {
            break Err(format!("still moving after 10 s (at {:.2}, {:.2})", now.player[0], now.player[1]));
        }
    };
    // The left stick only, the one it holds. Both told when both fail: the step's reason first.
    match (result, stop_stick(&o.run_dir, "left")) {
        (Ok(said), Err(e)) => Err(format!("{said}; but the stick could not be let go: {e}")),
        (Err(r), Err(e)) => Err(format!("{r}; and the stick could not be let go: {e}")),
        (result, Ok(_)) => result,
    }
}

/// Records a person's play for a plan: the player's position and view every 0.25 s while they
/// change (a line at most every 0.25 s, at least every 2 s), and each script state as the game
/// enters it, with the time. To --out in the run folder (record.txt by default) and the console,
/// until the game exits or --timeout seconds (120 by default) pass.
fn record(o: &Options) -> Result<String, String> {
    let (process, base) = sight(o)?;
    let view = View::new(&process, base, o);
    let scripts = script_range(o)?;
    let path = in_run(&o.run_dir, o.out.as_deref().unwrap_or("record.txt"));
    let mut file = fs::File::create(&path).map_err(|e| format!("{path}: {e}"))?;
    let mut log = |line: String| {
        println!("{line}");
        let _ = writeln!(file, "{line}");
    };
    let mut entered: std::collections::HashSet<(u32, String)> = script_states(&process, base, scripts)
        .0
        .into_iter()
        .filter(|s| s.entered)
        .map(|s| (s.address, s.name))
        .collect();
    log(format!("# {} states entered before the recording", entered.len()));
    let clock = Instant::now();
    // The states on a thread of their own: a full scan can take long, and the player's samples
    // every 0.25 s go on through it. Each comes with the time it was seen.
    let (tx, states) = std::sync::mpsc::channel::<(Duration, String)>();
    let done = Arc::new(AtomicBool::new(false));
    let scanner = {
        // Opened here, not in the thread: a failure is told now, not after the whole recording.
        let (process, base) = sight(o)?;
        let done = done.clone();
        std::thread::spawn(move || -> Result<(), String> {
            while !done.load(Ordering::SeqCst) && process.running() {
                let started = Instant::now();
                for s in script_states(&process, base, scripts).0.into_iter().filter(|s| s.entered) {
                    if entered.insert((s.address, s.name.clone())) && tx.send((clock.elapsed(), s.name)).is_err() {
                        return Ok(());
                    }
                }
                while !done.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(1) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Ok(())
        })
    };
    let (mut last, mut last_at, mut last_scan) =
        (None::<([f64; 3], Option<(f64, f64)>)>, Duration::ZERO, Duration::ZERO);
    let mut last_others: Vec<[f64; 3]> = Vec::new();
    while process.running() && clock.elapsed() < Duration::from_secs(o.timeout) {
        let now = clock.elapsed();
        // The player is the character list's first entry (in every run so far); the view's
        // object path doesn't resolve in every run, so its heading and pitch are added when it does.
        let characters = actors(&process, base).unwrap_or_default();
        if let Some(&(_, player)) = characters.first() {
            let look = view.read().map(|s| (s.heading, s.pitch));
            let changed = last.is_none_or(|(p, l)| {
                (player[0] - p[0]).hypot(player[1] - p[1]) > 0.3
                    || (player[2] - p[2]).abs() > 0.1
                    || match (look, l) {
                        (Some(a), Some(b)) => {
                            ((a.0 - b.0 + 540.0).rem_euclid(360.0) - 180.0).abs() > 5.0 || (a.1 - b.1).abs() > 3.0
                        }
                        (a, b) => a.is_some() != b.is_some(),
                    }
            });
            if changed || now - last_at >= Duration::from_secs(2) {
                let view_text = look.map(|(h, p)| format!("  heading {h:.1} pitch {p:.1}")).unwrap_or_default();
                log(format!(
                    "{:7.2} at {:.2} {:.2} {:.2}{view_text}",
                    now.as_secs_f64(),
                    player[0],
                    player[1],
                    player[2]
                ));
                (last, last_at) = (Some((player, look)), now);
            }
        }
        if now - last_scan >= Duration::from_secs(1) {
            last_scan = now;
            let others: Vec<[f64; 3]> = characters.iter().skip(1).map(|&(_, p)| p).collect();
            let moved = others.len() != last_others.len()
                || others
                    .iter()
                    .zip(&last_others)
                    .any(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) > 0.5 || (a[2] - b[2]).abs() > 0.3);
            if moved {
                let list: Vec<String> =
                    others.iter().map(|p| format!("({:.1} {:.1} {:.1})", p[0], p[1], p[2])).collect();
                log(format!("{:7.2} others {}", now.as_secs_f64(), list.join(" ")));
                last_others = others;
            }
        }
        for (at, name) in states.try_iter() {
            log(format!("{:7.2} state {name}", at.as_secs_f64()));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    done.store(true, Ordering::SeqCst);
    let scanned = scanner.join().map_err(|_| "the state scan failed".to_string()).and_then(|r| r);
    for (at, name) in states.try_iter() {
        log(format!("{:7.2} state {name}", at.as_secs_f64()));
    }
    scanned.map_err(|e| format!("states not recorded: {e}"))?;
    Ok(format!("recorded {:.0} s to {path}", clock.elapsed().as_secs_f64()))
}

/// Runs one step's action (not its until).
/// `reached` is set when the step's until has its answer (met, or its time out): the shooting and
/// repeating steps stop then, and the until decides how the step went.
fn run_action(o: &Options, action: &[String], reached: &AtomicBool) -> Result<String, String> {
    let f = |i: usize| action.get(i).and_then(|a| a.parse::<f64>().ok());
    let mut step = o.clone();
    match action[0].as_str() {
        "goto" => {
            (step.x, step.y, step.radius) = (f(1), f(2), Some(f(3).unwrap_or(1.0)));
            step.timeout = 60;
            goto(&step)
        }
        "turn" | "aim" => {
            (step.yaw, step.pitch, step.aim) = (f(1), f(2), action[0] == "aim");
            step.tolerance = Some(if step.aim { 0.3 } else { 1.0 });
            step.timeout = 20;
            turn(&step)
        }
        "press" => {
            let text = action[1..].join(" ");
            let sent = send_lines(&o.run_dir, &text.split(';').collect::<Vec<_>>())?;
            // As long as the press lasts (or until the step's state enters): the next step's
            // release (a goto's sticks, the trigger let go after a step) would cut it short.
            until(press_length(&text), &|| reached.load(Ordering::SeqCst));
            Ok(sent)
        }
        "fire" => {
            let shots = f(1).unwrap_or(1.0) as usize;
            // Aim first: RT at the same moment as LT fires from the hip. Not through the scope
            // (`at`): there LT steadies, after the aim.
            if action.get(2).map(String::as_str) != Some("at") && aim_on(&o.run_dir)? {
                std::thread::sleep(Duration::from_millis(500));
            }
            let mut fired_ahead = 0; // rounds already fired in the last lean, through the scope
            let mut sent = 0; // rounds actually fired: the until can end it early
            for shot in 0..shots {
                if reached.load(Ordering::SeqCst) {
                    break;
                }
                if fired_ahead > 0 {
                    fired_ahead -= 1;
                    continue;
                }
                // At a world point, aimed anew from where the camera is before each shot: the lean
                // doesn't put the camera at the same height every time, so a fixed angle that hit
                // one run passed over the target in the next.
                // Through the scope (zoomed with RS before): aimed with LT up, then LT held to
                // steady, then 3 rounds, then LT let go; as a person does it.
                if action.get(2).map(String::as_str) == Some("at") {
                    let nudge = [0.0, 0.15, -0.15, 0.3][shot % 4];
                    let (process, base) = sight(o)?;
                    let view = View::new(&process, base, o);
                    let point = [f(3).unwrap_or(0.0), f(4).unwrap_or(0.0), f(5).unwrap_or(0.0) + nudge];
                    aim_off(&o.run_dir)?;
                    std::thread::sleep(Duration::from_millis(300));
                    let s = (0..100)
                        .find_map(|_| {
                            view.read().or_else(|| {
                                std::thread::sleep(Duration::from_millis(30));
                                None
                            })
                        })
                        .ok_or("the player or the view cannot be read")?;
                    let (dx, dy, dz) = (point[0] - s.camera[0], point[1] - s.camera[1], point[2] - s.camera[2]);
                    let mut aim = o.clone();
                    (aim.yaw, aim.pitch, aim.tolerance, aim.aim, aim.timeout) = (
                        Some(dy.atan2(dx).to_degrees()),
                        Some(dz.atan2(dx.hypot(dy)).to_degrees()),
                        Some(0.3),
                        false,
                        20,
                    );
                    let aimed = turn(&aim).unwrap_or_else(|e| e);
                    if reached.load(Ordering::SeqCst) {
                        break;
                    }
                    aim_on(&o.run_dir)?;
                    std::thread::sleep(Duration::from_millis(600)); // steadying
                                                                    // Steadied, the reticle onto the crate exactly (it still moves with LT held).
                    let mut fine = o.clone();
                    fine.aim = true;
                    let steady = aim_within(&fine, &view, point, 0.2, 4, false).unwrap_or_else(|e| e);
                    // 3 rounds a lean, as fire-at, then LT let go.
                    let rounds = (shots - shot).min(3);
                    let lines: Vec<String> =
                        (0..rounds).map(|i| format!("at {:.2} trigger 1 1 hold 0.1", 0.35 * i as f64)).collect();
                    send_lines(&o.run_dir, &lines.iter().map(String::as_str).collect::<Vec<_>>())?;
                    eprintln!("    shots {}-{}: {aimed}; steadied {steady}", shot + 1, shot + rounds);
                    std::thread::sleep(Duration::from_millis(350 * rounds as u64 + 200));
                    aim_off(&o.run_dir)?;
                    std::thread::sleep(Duration::from_millis(300));
                    fired_ahead = rounds - 1;
                    sent += rounds;
                    continue;
                }
                // With angles, aimed anew before each shot: through a scope the recoil throws the
                // view off the target, so only the first of a burst lands.
                else if let (Some(yaw), Some(pitch)) = (f(2), f(3)) {
                    // Later rounds a little higher or lower: at 49 m the crate is under a degree, and the
                    // camera sits a little differently each lean (-1.7 read, just under it).
                    let nudge = [0.0, 0.4, -0.4, 0.8][shot % 4];
                    (step.yaw, step.pitch, step.aim) = (Some(yaw), Some(pitch + nudge), true);
                    step.tolerance = Some(0.3);
                    step.timeout = 20;
                    if let Err(e) = turn(&step) {
                        eprintln!("    shot {}: the aim fell short ({e}); fired anyway", shot + 1);
                    }
                    if reached.load(Ordering::SeqCst) {
                        break;
                    }
                }
                aim_on(&o.run_dir)?; // still held: the aimed turn above leaves it so
                send(&o.run_dir, "trigger 0 1 hold 0.15")?; // RT, on top of the held LT
                sent += 1;
                std::thread::sleep(Duration::from_millis(600)); // the next shot
            }
            aim_off(&o.run_dir)?;
            Ok(format!("{sent} shots of {shots}"))
        }
        // The movement stick let go first: a press of it (the peek) outlives its step, and held on
        // out of cover it would walk the player off.
        "cover-exit" => send_lines(&o.run_dir, &["release left", "Y hold 0.2"]),
        "take-cover" => take_cover(o),
        "switch-to" => switch_to(o, &action[1]),
        "choose" => choose(o, &action[1], &action[2], &action[3]),
        "prompt" => wait_prompt(o, &action[1], action.get(2).and_then(|s| s.parse().ok()).unwrap_or(60)),
        "kit-menu" => kit_menu(o),
        "rocket" => rocket(o, reached),
        "walk" => {
            // The left stick held until the step's state enters (then let go at once), SECS at most.
            let (x, y, secs) = (f(1).unwrap_or(0.0), f(2).unwrap_or(1.0), f(3).unwrap_or(3.0));
            send(&o.run_dir, &format!("stick {x} {y} 0 0 hold {secs}"))?;
            let clock = Instant::now();
            let entered = until(secs, &|| reached.load(Ordering::SeqCst));
            send(&o.run_dir, "release left")?;
            Ok(if entered {
                format!("let go {:.1} s in, as the state entered", clock.elapsed().as_secs_f64())
            } else {
                format!("walked {secs} s")
            })
        }
        "map-onto" => {
            let at = |i: usize| action.get(i).and_then(|a| a.parse::<f64>().ok()).unwrap_or(0.0);
            map_onto(o, (at(1), at(2)))
        }
        "shot" => {
            let mut s = o.clone();
            s.name = Some(format!("{}.png", action[1]));
            shot(&s)
        }
        "dump-actors" => dump_actors(o, &action[1]),
        "order-at" => order_at(o, (f(1).unwrap_or(0.0), f(2).unwrap_or(0.0)), f(3).unwrap_or(6.0)),
        "heal-near" => heal_near(o, (f(1).unwrap_or(0.0), f(2).unwrap_or(0.0)), f(3).unwrap_or(6.0), reached),
        "order-heal" => order_heal(o, (f(1).unwrap_or(0.0), f(2).unwrap_or(0.0)), f(3).unwrap_or(6.0), reached),
        "to-square" => to_square(o, reached),
        "aim-at" => {
            let (process, base) = sight(o)?;
            aim_at(o, &View::new(&process, base, o), [f(1).unwrap_or(0.0), f(2).unwrap_or(0.0), f(3).unwrap_or(0.0)])
        }
        "repeat" => {
            // Again every S seconds until the until is met (or its time is out, which fails the step).
            let every = Duration::from_secs_f64(f(1).unwrap_or(1.0));
            let line = action[2..].join(" ");
            let mut sent = 0;
            while !reached.load(Ordering::SeqCst) {
                send_lines(&o.run_dir, &line.split(';').collect::<Vec<_>>())?;
                sent += 1;
                std::thread::sleep(every);
            }
            Ok(format!("sent {sent}x: {line}"))
        }
        "lean-toward" => lean_toward(o, (f(1).unwrap_or(0.0), f(2).unwrap_or(0.0))),
        "fire-at" => fire_at(
            o,
            (f(1).unwrap_or(0.0), f(2).unwrap_or(0.0)),
            f(3).unwrap_or(1.0) as usize,
            f(4).unwrap_or(6.0),
            reached,
        ),
        "settle" => {
            // A moment for an animation (a side switch in cover), not a stand-in for a state.
            std::thread::sleep(Duration::from_secs_f64(f(1).unwrap_or(0.0)));
            Ok(String::new())
        }
        _ => Ok(String::new()), // wait: only the until
    }
}

/// The plan's steps and where it starts, checked against --from and --skip.
fn plan_steps(o: &Options) -> Result<(Vec<Step>, usize), String> {
    let path = o.file.as_deref().ok_or("plan needs --file")?;
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let steps = parse_plan(&text)?;
    let from = o.from.unwrap_or(1).max(1);
    if from > steps.len() {
        return Err(format!("--from {from}: the plan has {} steps", steps.len()));
    }
    if let Some(n) = o.skip.iter().find(|&&n| n == 0 || n > steps.len()) {
        return Err(format!("--skip {n}: the plan has steps 1 to {}", steps.len()));
    }
    // A watch is not a try that can miss: left out, the wait on its state would find it entered.
    if let Some(n) = o.skip.iter().find(|&&n| steps[n - 1].action[0] == "watch") {
        return Err(format!("--skip {n}: a watch step, which the wait on its state needs"));
    }
    for (i, step) in steps.iter().enumerate().take(from - 1).filter(|(_, s)| s.action[0] == "watch") {
        let state = &step.action[1];
        if steps[from - 1..].iter().any(|s| s.until.as_ref().is_some_and(|(u, _)| u == state)) {
            eprintln!("note: --from {from} leaves out step {} (watch {state}): a wait on it after may find it entered already", i + 1);
        }
    }
    Ok((steps, from))
}

/// A plan step's failure, with the capture every failed step gets (`plan-step-N.png`).
fn step_failed(o: &Options, n: usize, action: &[String], e: &str) -> String {
    let mut s = o.clone();
    s.name = Some(format!("plan-step-{n}.png"));
    let capture = shot(&s).unwrap_or_default();
    format!("step {n} ({}) failed: {e}\n{capture}", action.join(" "))
}

/// Runs a plan file from step --from (1 by default). Each step's until is waited for while its
/// action runs, from the step's start, or from an earlier `watch` of the same state. A state
/// already entered when that wait began fails the step, a wait step too: it says nothing about
/// what came after. The plan stops at the first step that fails, with a capture.
fn plan(o: &Options) -> Result<String, String> {
    let (steps, from) = plan_steps(o)?;
    game(&o.run_dir)?;
    let clock = Instant::now();
    // Watches started by `watch` steps, by state, until a step's until takes them up.
    let mut watches: HashMap<String, StateWatch> = HashMap::new();
    let mut retired: Vec<StateWatch> = Vec::new();
    let result = (|| {
        for (i, step) in steps.iter().enumerate().skip(from - 1) {
            let n = i + 1;
            // As if it had been tried and missed: what its until waits for is left to the steps after.
            if o.skip.contains(&n) {
                println!(
                    "{:6.1} s  step {n}: {}  skipped: --skip",
                    clock.elapsed().as_secs_f64(),
                    step.action.join(" ")
                );
                continue;
            }
            if let Some(state) = &step.unless {
                if state_entered(o, state).map_err(|e| step_failed(o, n, &step.action, &e))? {
                    println!(
                        "{:6.1} s  step {n}: {}  skipped: {state} has entered",
                        clock.elapsed().as_secs_f64(),
                        step.action.join(" ")
                    );
                    continue;
                }
            }
            if step.action[0] == "watch" {
                let state = &step.action[1];
                let w = StateWatch::start(o, state, 3600);
                w.scanned_within(Duration::from_secs(30));
                // Entered already when the watch starts: what it was put there to tell apart. One
                // ended otherwise (entered just after its first scan, or failed) is the until's to
                // take up and tell.
                if w.already.load(Ordering::SeqCst) {
                    let said = w
                        .handle
                        .join()
                        .map_err(|_| "the wait failed".to_string())
                        .and_then(|r| r)
                        .map_err(|e| step_failed(o, n, &step.action, &e))?;
                    return Err(step_failed(
                        o,
                        n,
                        &step.action,
                        &format!("{} was entered before the watch", said.trim()),
                    ));
                }
                if let Some(old) = watches.insert(state.clone(), w) {
                    old.cancel.store(true, Ordering::SeqCst);
                    retired.push(old); // joined at the plan's end, not to hold it up now
                }
                println!("{:6.1} s  step {n}: watch {state}  not entered yet", clock.elapsed().as_secs_f64());
                continue;
            }
            // The until's wait: the watch of that state if one was started (it counts from there),
            // or one started now. Either way its time is the until's, counted from when the action
            // starts (after the first scan, which can take seconds), so both kinds are timed alike.
            let waiter = step.until.as_ref().map(|(state, _)| match watches.remove(state) {
                Some(w) => (w, true),
                None => (StateWatch::start(o, state, 3600), false),
            });
            let never = AtomicBool::new(false);
            let reached: &AtomicBool = waiter.as_ref().map_or(&never, |(w, _)| &w.finished);
            // The action only once the wait has scanned the scripts (or ended): before it, a state the
            // action enters would read as entered before the step. 30 s at most.
            if let (Some((w, _)), Some((_, seconds))) = (&waiter, &step.until) {
                w.scanned_within(Duration::from_secs(30));
                w.deadline(Duration::from_secs(*seconds));
            }
            // A fallback (`unless S ... until S`) whose state entered after the unless looked and
            // before the wait's first scan: done, as if the unless had seen it, not a failure.
            let entered_meanwhile = match (&waiter, &step.unless, &step.until) {
                (Some((w, false)), Some(unless), Some((state, _))) => {
                    unless == state && w.already.load(Ordering::SeqCst)
                }
                _ => false,
            };
            if entered_meanwhile {
                if let Some((w, _)) = waiter {
                    w.cancel.store(true, Ordering::SeqCst);
                    retired.push(w); // waited for at the plan's end with the others
                }
                let state = step.unless.as_deref().unwrap_or_default();
                println!(
                    "{:6.1} s  step {n}: {}  skipped: {state} has entered",
                    clock.elapsed().as_secs_f64(),
                    step.action.join(" ")
                );
                continue;
            }
            let acted = run_action(o, &step.action, reached);
            // LT stays held only from an aim to the step after it (the shot); after any other step
            // it is let go, as a person stops aiming.
            // A failure to let go fails the step as its action would (captured, its wait called off).
            let acted = if matches!(step.action[0].as_str(), "aim" | "aim-at") {
                acted
            } else {
                let released = aim_off(&o.run_dir);
                acted.and_then(|a| released.map(|_| a).map_err(|e| format!("LT not let go: {e}")))
            };
            // Presses the step queued for later (`at T` lines of a press ended early by its until)
            // are dropped: they belonged to this step, not the next.
            let cancelled = send(&o.run_dir, "cancel");
            let acted =
                acted.and_then(|a| cancelled.map(|_| a).map_err(|e| format!("queued presses not dropped: {e}")));
            // A failed action: its wait is called off (it ends at its next look, within 100 ms), not
            // left scanning the game's memory while the failure is captured, and is waited for at
            // the plan's end with the others.
            let waiter = match waiter {
                Some((w, _)) if acted.is_err() => {
                    w.cancel.store(true, Ordering::SeqCst);
                    retired.push(w);
                    None
                }
                waiter => waiter,
            };
            let checked_later = step.until.as_ref().is_some_and(|(state, _)| {
                steps[i + 1..].iter().any(|s| !s.may_miss && s.until.as_ref().is_some_and(|(later, _)| later == state))
            });
            let done = acted.and_then(|a| match waiter {
                // A wait timed out: its time is the until's, from the action, not the thread's.
                Some((w, watched)) => match w.handle.join().map_err(|_| "the wait failed".to_string())?.map_err(|e| match (&step.until, watched) {
                    (Some((_, seconds)), watched) if e.starts_with("not entered in") => format!("not entered in {seconds} s{}", if watched { " (watched)" } else { "" }),
                    (Some((_, seconds)), _) if e.starts_with("no state matched in") => format!("no state matched in {seconds} s"),
                    _ => e,
                }) {
                    // Entered before the watch, or before this step: it says nothing about what came
                    // after. A wait step too: what it waits for is only shown entered from where its
                    // watch began (or this step).
                    Ok(s) if s.contains(ALREADY) => Err(if watched {
                        format!("{} was entered before its watch", s.trim())
                    } else if step.action[0] == "wait" {
                        format!("{} was entered before this wait: a watch earlier in the plan says from where it counts", s.trim())
                    } else {
                        format!("{} was entered before this step: its action is unchecked", s.trim())
                    }),
                    // A state seen and not entered. One never seen (its script not loaded yet, or a
                    // misspelt name) too when a later step's until waits on the same name, as a
                    // fallback's does: that one tells a misspelling.
                    Err(e) if step.may_miss && e.starts_with("not entered") => Ok(format!("{a} | {e}, going on")),
                    Err(e) if step.may_miss && e.starts_with("no state matched") && checked_later => Ok(format!("{a} | {e}, going on")),
                    said => said.map(|s| format!("{a} | {s}{}", if watched { " (watched)" } else { "" })).map_err(|e| format!("{e} ({a})")),
                },
                None => Ok(a),
            });
            match done {
                Ok(said) => println!(
                    "{:6.1} s  step {n}: {}  {}",
                    clock.elapsed().as_secs_f64(),
                    step.action.join(" "),
                    said.trim()
                ),
                Err(e) => return Err(step_failed(o, n, &step.action, &e)),
            }
        }
        Ok(format!("plan done in {:.1} s", clock.elapsed().as_secs_f64()))
    })();
    // Every watch left (the plan ended or failed before its until took it up) called off, then
    // waited for: none goes on scanning the game's memory after the plan.
    retired.extend(watches.into_values());
    for w in &retired {
        w.cancel.store(true, Ordering::SeqCst);
    }
    for w in retired {
        let _ = w.handle.join();
    }
    // An aim step leaves LT held for the step after it; past the plan's end (or a failure) nothing
    // follows to let go of it.
    let released = aim_off(&o.run_dir);
    match (result, released) {
        (Ok(said), Err(e)) => Err(format!("{said}, but LT could not be let go: {e}")),
        (result, _) => result,
    }
}

/// A state wait on its own thread (wait_state_with): `finished` once met, out of time or called off.
struct StateWatch {
    finished: Arc<AtomicBool>,
    /// Set (before `finished`) when it ended on the state entered before the wait began.
    already: Arc<AtomicBool>,
    scanned: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<Result<String, String>>,
}

impl StateWatch {
    fn start(o: &Options, state: &str, seconds: u64) -> StateWatch {
        let flag = || Arc::new(AtomicBool::new(false));
        let (finished, already, scanned, cancel) = (flag(), flag(), flag(), flag());
        let (f, a, s, c) = (finished.clone(), already.clone(), scanned.clone(), cancel.clone());
        let mut w = o.clone();
        w.timeout = seconds;
        let state = state.to_string();
        let handle = std::thread::spawn(move || {
            let r = wait_state_with(&w, &state, &s, &c);
            if matches!(&r, Ok(said) if said.contains(ALREADY)) {
                a.store(true, Ordering::SeqCst);
            }
            f.store(true, Ordering::SeqCst); // met or out of time: either way the action stops
            r
        });
        StateWatch { finished, already, scanned, cancel, handle }
    }

    /// Until its first full scan is done (or it ended), `limit` at most.
    fn scanned_within(&self, limit: Duration) {
        let started = Instant::now();
        while !self.scanned.load(Ordering::SeqCst) && !self.finished.load(Ordering::SeqCst) && started.elapsed() < limit
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Called off `after` from now unless met by then.
    fn deadline(&self, after: Duration) {
        let (finished, cancel) = (self.finished.clone(), self.cancel.clone());
        let end = Instant::now() + after;
        std::thread::spawn(move || {
            while !finished.load(Ordering::SeqCst) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            cancel.store(true, Ordering::SeqCst);
        });
    }
}

/// GRAW 1's GUI classes, by vtable. A label: its text a string at +0x44. A menu button: its text a
/// string at +0x2C, and at +0x50 the bits 0x00400001 while it is the picked one (moved with DOWN on
/// the Campaign menu; greyed out buttons hold 0x40000000 there). Read in the front end, 2026-12-05.
const GUI_LABEL: u32 = 0x8208_DF90;
const GUI_BUTTON: u32 = 0x8200_1428;
const BUTTON_PICKED: u32 = 0x0040_0001;

/// A wide string as the game keeps it, from its 0x18 bytes: the text (big-endian UTF-16) in place
/// while the capacity (at +0x14) is under 8 characters, else a pointer to it there; the length at
/// +0x10. `at` reads `n` bytes at a guest address. None for what can't be such a string: the GUI's
/// layout defaults (little-endian text) still decode, to other characters.
fn wide_string(head: &[u8; 0x18], at: impl Fn(u32, usize) -> Option<Vec<u8>>) -> Option<String> {
    let word = |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let (len, capacity) = (word(0x10) as usize, word(0x14) as usize);
    if len > 512 || capacity < len {
        return None;
    }
    let bytes = if capacity > 7 { at(word(0), 2 * len)? } else { head[..2 * len].to_vec() };
    String::from_utf16(&bytes.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect::<Vec<_>>()).ok()
}

/// What GRAW 1's front end shows, read from its memory (one pass over it, about 4 s): the menu's
/// title and the picked buttons' texts. The title is one label whose text the game changes for
/// each menu ("Campaign menu", "Missions"). A menu left keeps its buttons in memory, picked one and
/// all, so a picked button counts only with its menu's title up.
struct FrontEnd {
    title: Option<String>,
    /// Every title label (address, text).
    titles: Vec<(u64, String)>,
    picked: Vec<String>,
}

const MENU_TITLES: [&str; 2] = ["Campaign menu", "Missions"];

fn front_end(o: &Options) -> Result<FrontEnd, String> {
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let (mut labels, mut buttons) = (Vec::new(), Vec::new());
    each_scanned(&process, base, |from, chunk| {
        for (i, bytes) in chunk.as_chunks::<4>().0.iter().enumerate() {
            match u32::from_be_bytes(*bytes) {
                GUI_LABEL => labels.push(from + 4 * i as u64),
                GUI_BUTTON => buttons.push(from + 4 * i as u64),
                _ => {}
            }
        }
    });
    if !process.running() {
        return Err("the game exited while its menus were read".into());
    }
    let read = |at: u64, n: usize| {
        let mut b = vec![0u8; n];
        process.read(base + at, &mut b).then_some(b)
    };
    let text = |at: u64| {
        let head: [u8; 0x18] = read(at, 0x18)?.try_into().ok()?;
        wide_string(&head, |p, n| read(p as u64, n))
    };
    // One label normally (its text changed for each menu). Labels with different titles at once
    // can't be told apart (the front end's nodes don't show which is on screen): not read, and the
    // caller waits on, rather than a guess. `live menu` lists them all.
    let titles: Vec<(u64, String)> = labels
        .iter()
        .filter_map(|&a| Some((a, text(a + 0x44)?)))
        .filter(|(_, t)| MENU_TITLES.contains(&t.as_str()))
        .collect();
    let title = titles.first().map(|(_, t)| t.clone()).filter(|first| titles.iter().all(|(_, t)| t == first));
    let picked = buttons
        .iter()
        .filter(|&&a| {
            read(a + 0x50, 4)
                .is_some_and(|w| u32::from_be_bytes([w[0], w[1], w[2], w[3]]) & BUTTON_PICKED == BUTTON_PICKED)
        })
        .filter_map(|&a| text(a + 0x2C))
        .collect();
    Ok(FrontEnd { title, titles, picked })
}

/// The start-up screens a run goes through, as front_end tells them.
#[derive(Clone, Copy, PartialEq)]
enum StartScreen {
    /// The Campaign menu with Missions picked: where the game boots without a profile.
    CampaignMissions,
    /// The Missions list. Without a profile Training is the only mission there, so it is picked.
    MissionsList,
}

impl StartScreen {
    fn shown(self, f: &FrontEnd) -> bool {
        match self {
            StartScreen::CampaignMissions => {
                f.title.as_deref() == Some("Campaign menu") && f.picked.iter().any(|p| p == "Missions")
            }
            StartScreen::MissionsList => f.title.as_deref() == Some("Missions"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            StartScreen::CampaignMissions => "Campaign menu, Missions picked",
            StartScreen::MissionsList => "Missions list (Training)",
        }
    }
}

/// GRAW 1's GUI tree nodes (vtable 0x82000CE4), menus and HUD alike: +4 the node's id, +8 what it
/// holds (a label, a picture), +0x14 flags. The ids are the same for like nodes in different places
/// (both pick lists' frames, all their icons): taken as hashes of the nodes' names, so the same every
/// run. In the HUD, 0x00200000 in the flags is set while the node is shown: the weapon and grenade
/// lists' frames and icons (0x00100000 or 0x00140000 closed, with it added open), the tutorial line.
/// The front end's menus don't use it: their nodes kept 0x00100000 on screen.
const GUI_NODE: u32 = 0x8200_0CE4;
const NODE_SHOWN: u32 = 0x0020_0000;
/// HUD node ids, read in training (2026-12-05), the same in two runs: the weapon in hand's name
/// ("MR-C ", "Frag gren.", "Smoke gren.", "Zeus MPAR "), the tutorial's instruction line (white;
/// three shadow copies have other ids), and the middle slot's icon of the weapon list (hold B) and
/// the grenade list (hold A), both made from one layout. That list has three slot frames and three
/// icons, all shown only while a list is up; the middle slot is the one picked on letting go.
const HUD_WEAPON: u32 = 0x7B9E_2DAE;
const HUD_PROMPT: u32 = 0xA4A1_8235;
const HUD_LIST_MIDDLE_ICON: u32 = 0x6DEF_8D86;

/// A label's text as `live texts` prints it, or None if it isn't readable text: a layout default
/// (stored little-endian) reads as other characters. The game draws pad buttons as characters 0x7F
/// and up ("Hold \u{80} , then select the grenades."): printed as [80].
fn printed_text(text: &str) -> Option<String> {
    let readable = !text.is_empty() && text.chars().all(|c| c <= '\u{FF}' && (c >= ' ' || c == '\n' || c == '\r'));
    readable.then(|| {
        text.replace(['\r', '\n'], " | ")
            .chars()
            .map(|c| if ('\u{7F}'..='\u{9F}').contains(&c) { format!("[{:02X}]", c as u32) } else { c.to_string() })
            .collect()
    })
}

/// One pass over guest memory: every GUI node (address, id, item, flags) and every label's address.
/// A node (0x18 bytes) that runs past the end of a read is read on its own.
fn gui_scan(process: &Process, base: u64) -> (Vec<(u64, u32, u64, u32)>, Vec<u64>) {
    let (mut nodes, mut labels) = (Vec::new(), Vec::new());
    each_scanned(process, base, |from, chunk| {
        let words = chunk.as_chunks::<4>().0;
        for (i, bytes) in words.iter().enumerate() {
            let at = from + 4 * i as u64;
            match u32::from_be_bytes(*bytes) {
                GUI_LABEL => labels.push(at),
                GUI_NODE => {
                    let mut node = [0u8; 0x18];
                    let whole = if i + 6 <= words.len() {
                        node.copy_from_slice(&chunk[4 * i..4 * i + 0x18]);
                        true
                    } else {
                        process.read(base + at, &mut node)
                    };
                    if whole {
                        let w = |k: usize| u32::from_be_bytes(node[4 * k..4 * k + 4].try_into().unwrap_or_default());
                        nodes.push((at, w(1), w(2) as u64, w(5)));
                    }
                }
                _ => {}
            }
        }
    });
    (nodes, labels)
}

/// `live texts`: every GUI label's text (one pass over memory), with its node's id and whether the
/// HUD shows it, those matching --pattern if given. Labels of menus and prompts no longer shown stay
/// in memory with their text.
fn texts(o: &Options) -> Result<String, String> {
    let pattern = o.pattern.as_deref().map(Pattern::new).transpose().map_err(|e| format!("bad --pattern: {e}"))?;
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let (nodes, labels) = gui_scan(&process, base);
    let holder: HashMap<u64, (u32, u32)> = nodes.iter().map(|&(_, id, item, flags)| (item, (id, flags))).collect();
    let read = |at: u64, n: usize| {
        let mut b = vec![0u8; n];
        process.read(base + at, &mut b).then_some(b)
    };
    let lines: Vec<String> = labels
        .iter()
        .filter_map(|&a| {
            let head: [u8; 0x18] = read(a + 0x44, 0x18)?.try_into().ok()?;
            let printed = printed_text(&wide_string(&head, |p, n| read(p as u64, n))?)?;
            let node = match holder.get(&a) {
                Some((id, flags)) => format!("node 0x{id:08X} {}", if flags & NODE_SHOWN != 0 { "shown" } else { "-" }),
                None => "no node".into(),
            };
            pattern.as_ref().is_none_or(|p| p.is_match(&printed)).then(|| format!("0x{a:08X} {node}: {printed}"))
        })
        .collect();
    Ok(lines.join("\n"))
}

/// `live nodes`: the GUI nodes the HUD shows (flag 0x00200000): address, id, the item's vtable and
/// a label's text. For finding what to wait on: compare the list before and after.
fn gui_nodes(o: &Options) -> Result<String, String> {
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let (nodes, _) = gui_scan(&process, base);
    let read = |at: u64, n: usize| {
        let mut b = vec![0u8; n];
        process.read(base + at, &mut b).then_some(b)
    };
    let lines: Vec<String> = nodes
        .iter()
        .filter(|n| n.3 & NODE_SHOWN != 0)
        .map(|&(at, id, item, flags)| {
            let vtable = read(item, 4).map_or(0, |w| u32::from_be_bytes([w[0], w[1], w[2], w[3]]));
            let text = (vtable == GUI_LABEL)
                .then(|| {
                    read(item + 0x44, 0x18)
                        .and_then(|h| h.try_into().ok())
                        .and_then(|h: [u8; 0x18]| wide_string(&h, |p, n| read(p as u64, n)))
                })
                .flatten()
                .and_then(|t| printed_text(&t))
                .map(|t| format!(": {t}"))
                .unwrap_or_default();
            format!("0x{at:08X} id 0x{id:08X} flags 0x{flags:08X} item vtable 0x{vtable:08X}{text}")
        })
        .collect();
    Ok(format!("{} shown of {} nodes\n{}", lines.len(), nodes.len(), lines.join("\n")))
}

/// The HUD nodes with some ids, found once (a pass over memory, about 4 s) and then read as they
/// change. A node no longer there (its vtable or id gone) reads as not shown and without text.
struct Hud {
    process: Process,
    base: u64,
    nodes: Vec<(u32, u64)>,
}

impl Hud {
    fn find(o: &Options, ids: &[u32]) -> Result<Hud, String> {
        let process = game_memory(&o.run_dir, false)?;
        let base = guest_base(&o.run_dir)?;
        let (all, _) = gui_scan(&process, base);
        let nodes = all.iter().filter(|n| ids.contains(&n.1)).map(|n| (n.1, n.0)).collect();
        Ok(Hud { process, base, nodes })
    }

    /// The texts of the labels in every node with that id still there.
    fn texts(&self, id: u32) -> Vec<String> {
        self.current(id).iter().filter_map(|&(item, _)| self.label(item)).collect()
    }

    /// A label item's text, as printed_text gives it.
    fn label(&self, item: u64) -> Option<String> {
        (self.word(item)? == GUI_LABEL).then_some(())?;
        let head: [u8; 0x18] = self.read(item + 0x44, 0x18)?.try_into().ok()?;
        printed_text(&wide_string(&head, |p, n| self.read(p as u64, n))?)
    }

    fn read(&self, at: u64, n: usize) -> Option<Vec<u8>> {
        let mut b = vec![0u8; n];
        self.process.read(self.base + at, &mut b).then_some(b)
    }

    fn word(&self, at: u64) -> Option<u32> {
        self.read(at, 4).map(|w| u32::from_be_bytes([w[0], w[1], w[2], w[3]]))
    }

    /// The nodes with that id still there: (item, flags) each.
    fn current(&self, id: u32) -> Vec<(u64, u32)> {
        self.nodes
            .iter()
            .filter(|n| n.0 == id && self.word(n.1) == Some(GUI_NODE) && self.word(n.1 + 4) == Some(id))
            .filter_map(|n| Some((self.word(n.1 + 8)? as u64, self.word(n.1 + 0x14)?)))
            .collect()
    }

    /// Whether a node with that id is shown.
    fn shown(&self, id: u32) -> bool {
        self.current(id).iter().any(|n| n.1 & NODE_SHOWN != 0)
    }

    /// The text of the label in a node with that id (the first one with a label), as printed_text gives it.
    fn text(&self, id: u32) -> Option<String> {
        self.current(id).iter().find_map(|&(item, _)| self.label(item))
    }
}

/// `live buttons`: every menu button object in memory (a menu left stays there, its buttons still
/// marked): address, state word at +0x50, text.
fn buttons(o: &Options) -> Result<String, String> {
    let process = game_memory(&o.run_dir, false)?;
    let base = guest_base(&o.run_dir)?;
    let mut found = Vec::new();
    each_scanned(&process, base, |from, chunk| {
        for (i, bytes) in chunk.as_chunks::<4>().0.iter().enumerate() {
            if u32::from_be_bytes(*bytes) == GUI_BUTTON {
                found.push(from + 4 * i as u64);
            }
        }
    });
    let read = |at: u64, n: usize| {
        let mut b = vec![0u8; n];
        process.read(base + at, &mut b).then_some(b)
    };
    let lines: Vec<String> = found
        .iter()
        .filter_map(|&a| {
            let state = read(a + 0x50, 4).map(|w| u32::from_be_bytes([w[0], w[1], w[2], w[3]]))?;
            let head: [u8; 0x18] = read(a + 0x2C, 0x18)?.try_into().ok()?;
            let text = wide_string(&head, |p, n| read(p as u64, n)).and_then(|t| printed_text(&t))?;
            Some(format!("0x{a:08X} 0x{state:08X} {text}"))
        })
        .collect();
    Ok(lines.join("\n"))
}

/// `live menu`: what front_end reads.
fn menu(o: &Options) -> Result<String, String> {
    let f = front_end(o)?;
    let all = f.titles.iter().map(|(a, t)| format!("0x{a:08X} {t}")).collect::<Vec<_>>().join(", ");
    Ok(format!("title {:?} (labels: {all}); picked {:?}", f.title, f.picked))
}

/// Whether wait_screen's error is its screen not shown in time (and not a failed read).
fn screen_missed(e: &str) -> bool {
    e.starts_with("no ") && e.contains(" s: the title read ")
}

/// Until the front end shows `want`, `seconds` at most (read at least once): what it showed otherwise.
fn wait_screen(o: &Options, want: StartScreen, seconds: u64) -> Result<String, String> {
    let clock = Instant::now();
    loop {
        let f = front_end(o)?;
        if want.shown(&f) {
            return Ok(format!("{} after {:.1} s", want.name(), clock.elapsed().as_secs_f64()));
        }
        if clock.elapsed() >= Duration::from_secs(seconds) {
            return Err(format!(
                "no {} in {seconds} s: the title read {:?}, picked {:?}",
                want.name(),
                f.title,
                f.picked
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// playtest's hard limit unless --limit is given: the training plan takes about 8 minutes.
const PLAYTEST_LIMIT: u64 = 900;

/// A whole run: start, the first frame stats (2 min at most), then into training from the start
/// screens, each read from the game's memory before its A (Campaign menu, Missions picked: A;
/// Missions list: A on Training), the plan; then the game is stopped, whatever happened. No profile
/// or save is needed: the game boots to the Campaign menu without one.
fn playtest(o: &Options) -> Result<String, String> {
    plan_steps(o)?; // a plan that can't run is told before the game is started
    eprintln!("{}", start(o)?);
    let run = || -> Result<String, String> {
        let mut drawing = o.clone();
        (drawing.min_draws, drawing.pattern, drawing.state, drawing.timeout) = (Some(0.0), None, None, 120);
        eprintln!("drawing: {}", wait(&drawing)?);
        eprintln!("start: {}", wait_screen(o, StartScreen::CampaignMissions, 90)?);
        // A, then the list within 10 s (a read takes about 4); an A the menu didn't take yet (still
        // coming up) is pressed again while the menu is still there, 3 times at most.
        for tries in 1..=3 {
            send(&o.run_dir, "A hold 0.2")?;
            match wait_screen(o, StartScreen::MissionsList, 10) {
                Ok(said) => {
                    eprintln!("start: {said} (A {tries}x)");
                    break;
                }
                // Not a screen missed but the reads failing (the game exited): said as it is.
                Err(e) if !screen_missed(&e) => return Err(e),
                Err(e) => match wait_screen(o, StartScreen::CampaignMissions, 1) {
                    // The menu gone: the A was taken and the list is slow to come (slow frames
                    // make the reads slow too). Waited for longer, not pressed again.
                    Err(m) if screen_missed(&m) => {
                        eprintln!(
                            "start: {} (A {tries}x, the menu gone first)",
                            wait_screen(o, StartScreen::MissionsList, 30)?
                        );
                        break;
                    }
                    Err(m) => return Err(m),
                    // The menu still read: one more read for the list before pressing again (it
                    // can come up just after that read, and an A on it would start Training).
                    Ok(_) => match wait_screen(o, StartScreen::MissionsList, 1) {
                        Ok(said) => {
                            eprintln!("start: {said} (A {tries}x, late)");
                            break;
                        }
                        Err(m) if !screen_missed(&m) => return Err(m),
                        Err(_) if tries == 3 => return Err(e),
                        Err(_) => {}
                    },
                },
            }
        }
        // Training: it loads, and the plan's first step waits for it. Only while the list is still
        // up: a retry A above can have landed on it as it came up and started Training already.
        match wait_screen(o, StartScreen::MissionsList, 2) {
            Ok(_) => {
                send(&o.run_dir, "A hold 0.2")?;
            }
            Err(e) if screen_missed(&e) => {
                eprintln!("start: the Missions list gone before its A: Training started by the last retry")
            }
            Err(e) => return Err(e),
        }
        plan(o)
    };
    // The hard limit: the game is stopped when it passes, whatever a step is waiting on.
    let limit = Duration::from_secs(o.limit.unwrap_or(PLAYTEST_LIMIT));
    let finished = std::sync::Arc::new(AtomicBool::new(false));
    let watchdog = {
        let (o, finished) = (o.clone(), finished.clone());
        std::thread::spawn(move || {
            if until(limit.as_secs_f64(), &|| finished.load(Ordering::SeqCst)) {
                return None;
            }
            eprintln!("playtest: the limit of {} s passed; stopping the game", limit.as_secs());
            Some(stop(&o))
        })
    };
    let result = run();
    finished.store(true, Ordering::SeqCst);
    // Stopped at the limit: that stop's outcome is the one to tell, not a second stop's.
    let stopped = match watchdog.join() {
        Ok(Some(said)) => said.map(|s| format!("{s} at the {} s limit", limit.as_secs())),
        _ => stop(o),
    };
    match (result, stopped) {
        (Ok(done), Ok(said)) => Ok(format!("{done}; the game {said}")),
        (Ok(done), Err(e)) => Err(format!("{done}; but the game could not be stopped: {e}")),
        (Err(e), Ok(_)) => Err(format!("{e}; the game stopped")),
        (Err(e), Err(s)) => Err(format!("{e}; and the game could not be stopped: {s}")),
    }
}

/// Stops the game and forgets it (pid.txt). A game that has exited already counts as stopped.
fn stop(o: &Options) -> Result<String, String> {
    let pid = o.run_dir.join("pid.txt");
    let said = match game(&o.run_dir) {
        Ok((_, game)) => {
            if !game.kill() {
                return Err("the game could not be stopped".into());
            }
            "stopped"
        }
        // Only a game known gone, or none named: a pid.txt that can't be read was never written by
        // start (written whole, by a rename), so names no game. Any other failure may be a game still up.
        Err(e) if e.starts_with("the game is no longer running") => "had exited already",
        Err(e) if e.starts_with("pid.txt is not readable") => "was not named (pid.txt not readable)",
        Err(e) => return Err(e),
    };
    // The game is stopped (or gone) whatever the file does: a pid.txt that stays is said, not failed on.
    if let Err(e) = fs::remove_file(&pid) {
        return Ok(format!("{said}; pid.txt not removed: {e}"));
    }
    Ok(said.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn tracked_plans_parse() {
        parse_plan(include_str!("../../tools/plans/graw1-training.txt")).unwrap();
    }

    #[test]
    fn refuses_numbers_a_step_cant_use() {
        assert!(parse_plan("turn nan").is_err() && parse_plan("goto inf 1").is_err());
        assert!(
            parse_plan("fire 2.5").is_err()
                && parse_plan("fire-at 1 2 1.5").is_err()
                && parse_plan("fire 2 at 1 2 inf").is_err()
        );
        assert!(
            parse_plan("fire 3").is_ok()
                && parse_plan("fire-at 1 2 3 6").is_ok()
                && parse_plan("fire 8 at -13.6 9.1 0.6").is_ok()
        );
        assert_eq!(press_length("cancel"), 0.0);
        assert!(parse_plan("map-onto 0 nan").is_err() && parse_plan("map-onto 15 2").is_ok());
        assert!(parse_plan("walk 0 1 -2 until S 6").is_err() && parse_plan("walk 0 1 31 until S 6").is_err());
        assert!(parse_plan("walk 0 1 3 until S 6").is_ok() && parse_plan("walk 0 1 until S 6").is_ok());
    }

    #[test]
    fn keeps_a_hash_inside_a_word() {
        let steps = parse_plan("# a comment\nwait until Press#1 5  # and one after\n").unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].until.as_ref().map(|(s, n)| (s.as_str(), *n)), Some(("Press#1", 5)));
    }

    #[test]
    fn reads_the_games_wide_strings() {
        // As read in the front end: "Tips" in place (capacity 7), "Campaign menu" through a pointer.
        let head = |text: &[u8], len: u32, capacity: u32| {
            let mut h = [0u8; 0x18];
            h[..text.len()].copy_from_slice(text);
            h[0x10..0x14].copy_from_slice(&len.to_be_bytes());
            h[0x14..0x18].copy_from_slice(&capacity.to_be_bytes());
            h
        };
        let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
        let none = |_: u32, _: usize| None;
        assert_eq!(wide_string(&head(&utf16("Tips"), 4, 7), none).as_deref(), Some("Tips"));
        let heap = |p: u32, n: usize| (p == 0x5D40_4B40).then(|| utf16("Campaign menu")[..n].to_vec());
        assert_eq!(wide_string(&head(&0x5D40_4B40u32.to_be_bytes(), 13, 15), heap).as_deref(), Some("Campaign menu"));
        // A layout default, little-endian: other characters, not the title.
        let le: Vec<u8> = "Missions".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let heap_le = |_: u32, n: usize| Some(le[..n].to_vec());
        assert_ne!(wide_string(&head(&[0x5D, 0, 0, 0], 8, 15), heap_le).as_deref(), Some("Missions"));
        // Not a string: a length past the capacity, or past 512.
        assert_eq!(wide_string(&head(&[], 9, 7), none), None);
        assert_eq!(wide_string(&head(&[], 600, 700), none), None);
    }

    #[test]
    fn tells_the_start_screens_from_the_front_end() {
        let f = |title: Option<&str>, picked: &[&str]| FrontEnd {
            title: title.map(String::from),
            titles: Vec::new(),
            picked: picked.iter().map(|s| s.to_string()).collect(),
        };
        assert!(StartScreen::CampaignMissions.shown(&f(Some("Campaign menu"), &["Missions"])));
        // Another button picked, or the Missions list up with the Campaign menu's buttons still in memory.
        assert!(!StartScreen::CampaignMissions.shown(&f(Some("Campaign menu"), &["Credits"])));
        assert!(!StartScreen::CampaignMissions.shown(&f(Some("Missions"), &["Missions"])));
        assert!(StartScreen::MissionsList.shown(&f(Some("Missions"), &["Missions"])));
        assert!(!StartScreen::MissionsList.shown(&f(None, &[])));
    }

    #[test]
    fn tells_how_long_a_press_lasts() {
        assert_eq!(press_length("stick 0 -1 0 0 hold 0.8"), 0.8);
        assert_eq!(press_length("B hold 1.5; at 1 B+DOWN hold 0.3"), 1.5);
        assert_eq!(press_length("A; at 2 A hold 0.2"), 2.2);
        assert_eq!(press_length("release left"), 0.0);
        assert_eq!(press_length("A"), 0.15);
    }

    #[test]
    fn tells_a_position_come_still() {
        let still = settled(2.0, &|| Some([1.0, 2.0, 3.0])).unwrap();
        assert!((0.5..2.0).contains(&still)); // wide: sleeps stretch on a busy machine
        let clock = Instant::now();
        assert_eq!(settled(1.0, &|| Some([clock.elapsed().as_secs_f64(), 0.0, 0.0])), None);
    }

    #[test]
    fn parses_the_hud_steps() {
        assert!(
            parse_plan("switch-to zeus").is_ok()
                && parse_plan("switch-to pistol").is_err()
                && parse_plan("switch-to").is_err()
        );
        assert!(parse_plan("choose B DOWN gren until Smoke 30").is_ok() && parse_plan("choose A UP smoke").is_ok());
        assert!(
            parse_plan("choose X UP smoke").is_err()
                && parse_plan("choose B LEFT smoke").is_err()
                && parse_plan("choose B UP").is_err()
        );
        assert!(parse_plan("prompt then\\sselect 40").is_ok() && parse_plan("prompt Pull").is_ok());
        assert!(
            parse_plan("prompt Pull 0").is_err()
                && parse_plan("prompt Pull x").is_err()
                && parse_plan("prompt a( 5").is_err()
        );
        assert!(
            parse_plan("map-onto").is_ok() && parse_plan("map-onto 15 2").is_ok() && parse_plan("map-onto 3").is_err()
        );
        assert!(parse_plan("rocket upto Obj3_completed 12").is_ok() && parse_plan("rocket 2").is_err());
        assert!(
            parse_plan("walk 0 1 3 until Enter_GT_Obj4 6").is_ok()
                && parse_plan("walk 0 1").is_err()
                && parse_plan("walk 0 until X 5").is_err()
        );
        // A map picture drawn plainly: the label above and the distance below, the square, the X.
        let mut frame = vec![0u8; 1280 * 720 * 3];
        let fill = |f: &mut Vec<u8>, x0: usize, x1: usize, y0: usize, y1: usize, c: [u8; 3]| {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    f[(y * 1280 + x) * 3..(y * 1280 + x) * 3 + 3].copy_from_slice(&c);
                }
            }
        };
        fill(&mut frame, 840, 1030, 289, 300, [240, 200, 40]);
        fill(&mut frame, 940, 995, 455, 463, [240, 200, 40]);
        fill(&mut frame, 903, 924, 355, 376, [240, 200, 40]);
        fill(&mut frame, 888, 904, 355, 371, [250, 250, 250]);
        assert_eq!(map_marks(1280, 720, &frame), Some(((913.5, 365.5), (896.0, 363.0))));
        // The action box: heal (a ring of 3 px and a cross of 2 px, a short label), picking up a
        // weapon (a solid arrow), leaving cover (the heal shape, but a long label).
        let cyan = [60, 230, 240];
        let mut heal = vec![0u8; 1280 * 720 * 3];
        for y in 568..632usize {
            for x in 158..228usize {
                let r = ((x as f64 - 191.0).powi(2) + (y as f64 - 600.0).powi(2)).sqrt();
                if (25.0..28.0).contains(&r) {
                    fill(&mut heal, x, x, y, y, cyan);
                }
            }
        }
        fill(&mut heal, 190, 191, 578, 622, cyan);
        fill(&mut heal, 169, 213, 599, 600, cyan);
        fill(&mut heal, 104, 150, 645, 662, cyan);
        assert!(heal_icon(1280, 720, &heal));
        let mut pick = vec![0u8; 1280 * 720 * 3];
        fill(&mut pick, 170, 212, 580, 625, cyan);
        assert!(!heal_icon(1280, 720, &pick));
        let mut cover = heal.clone();
        fill(&mut cover, 165, 232, 645, 662, cyan);
        assert!(!heal_icon(1280, 720, &cover));
        assert!(cover_icon(1280, 720, &cover) && !cover_icon(1280, 720, &heal) && !cover_icon(1280, 720, &pick));
        assert!(!heal_icon(1280, 720, &vec![0u8; 1280 * 720 * 3]));
        // A picture drawn plainly: the square's 1 px outline from (501, 420) to (529, 448), a block's
        // yellow top, the crosshair's ring.
        let yellow = [240, 200, 40];
        let mut view = vec![0u8; 1280 * 720 * 3];
        fill(&mut view, 501, 529, 420, 420, yellow);
        fill(&mut view, 501, 529, 448, 448, yellow);
        fill(&mut view, 501, 501, 420, 448, yellow);
        fill(&mut view, 529, 529, 420, 448, yellow);
        fill(&mut view, 995, 1180, 380, 400, yellow);
        for a in 0..360 {
            let (x, y) = (640.0 + 45.0 * (a as f64).to_radians().cos(), 360.0 + 45.0 * (a as f64).to_radians().sin());
            fill(&mut view, x as usize, x as usize + 2, y as usize, y as usize + 2, yellow);
        }
        assert_eq!(square_marks(1280, 720, &view), Some((515.0, 434.0)));
        let mut blocks = vec![0u8; 1280 * 720 * 3];
        fill(&mut blocks, 350, 500, 300, 345, yellow);
        assert_eq!(square_marks(1280, 720, &blocks), None);
        // Under a vehicle's outline: bottom and left whole, the top a pixel up and cut by a
        // label, the right mostly gone, green across it.
        let mut covered = vec![0u8; 1280 * 720 * 3];
        fill(&mut covered, 668, 701, 470, 470, yellow);
        fill(&mut covered, 668, 668, 440, 470, yellow);
        fill(&mut covered, 668, 672, 436, 436, yellow);
        fill(&mut covered, 677, 678, 436, 436, yellow);
        fill(&mut covered, 682, 699, 436, 436, yellow);
        fill(&mut covered, 701, 701, 448, 450, yellow);
        fill(&mut covered, 701, 701, 457, 469, yellow);
        fill(&mut covered, 660, 710, 446, 447, [60, 220, 60]);
        let at = square_marks(1280, 720, &covered).expect("the covered square");
        assert!((at.0 - 684.5).abs() < 1.0 && (at.1 - 453.5).abs() < 1.5, "{at:?}");
        assert!(parse_plan("to-square until APC_enters_crosscom 60").is_ok() && parse_plan("to-square").is_err());
        // Ordered: only the square, larger.
        let mut ordered = vec![0u8; 1280 * 720 * 3];
        for (x0, x1, y0, y1) in [(896, 932, 348, 349), (896, 932, 383, 384), (896, 897, 348, 384), (931, 932, 348, 384)]
        {
            fill(&mut ordered, x0, x1, y0, y1, [240, 200, 40]); // an outline, as on screen (190 pixels in m1)
        }
        assert_eq!(map_marks(1280, 720, &ordered), Some(((914.0, 366.0), (896.0, 363.0))));
        assert!(parse_plan("heal-near 46.8 92.6 8").is_ok() && parse_plan("heal-near 1").is_err());
        // The teammate's positions, a dead enemy in the list with his own, and the player's.
        let mut found = vec![
            [49.21, 89.88, 0.50],
            [49.11, 89.27, 0.50],
            [49.38, 89.01, 0.62],
            [49.03, 88.68, 0.68],
            [49.08, 89.15, 0.84],
            [49.56, 89.6, 2.2],
        ];
        found.extend([[46.8, 92.6, 0.6], [46.5, 92.3, 0.5], [46.9, 92.9, 0.7], [46.7, 92.4, 0.55]]);
        let lying = lying_clusters(&found, &[[46.8, 92.6, 0.6], [61.0, 87.9, 2.49]], [61.0, 87.9, 2.49], 0.49);
        let down = lying[0].0;
        assert!(lying.len() == 1 && lying[0].1 == 5, "{lying:?}");
        assert!((down[0] - 49.16).abs() < 0.1 && (down[1] - 89.2).abs() < 0.1, "{down:?}");
        assert!(lying_clusters(&found[6..], &[[46.8, 92.6, 0.6]], [61.0, 87.9, 2.49], 0.49).is_empty());
        // Two bodies apart, both found, the denser first.
        let two = lying_clusters(&[found[..5].to_vec(), found[6..].to_vec()].concat(), &[], [61.0, 87.9, 2.49], 0.49);
        assert!(two.len() == 2 && two[0].1 == 5 && two[1].1 == 4, "{two:?}");
        // A standing teammate (feet and head within half a metre) and the player's own feet: neither.
        let standing = [
            [66.7, 22.0, 0.5],
            [66.75, 22.05, 0.5],
            [66.7, 22.1, 0.52],
            [66.7, 22.05, 2.06],
            [61.0, 88.0, 0.5],
            [61.1, 87.9, 0.5],
            [60.9, 87.9, 0.5],
        ];
        assert!(lying_clusters(&standing, &[], [61.0, 87.9, 2.49], 0.49).is_empty());
        // Lying where the ground is 0.25 (by the squad): found with the feet there, not with
        // the feet taken from the player 0.25 higher (that found nobody).
        let low = [[23.0, 103.5, 0.25], [23.1, 103.6, 0.3], [22.9, 103.4, 0.28], [23.0, 103.7, 0.26]];
        assert_eq!(lying_clusters(&low, &[], [61.0, 87.9, 2.49], 0.25).len(), 1);
        assert!(lying_clusters(&low, &[], [61.0, 87.9, 2.49], 0.49).is_empty());
        let quad = |v: [f32; 4]| v.iter().flat_map(|f| f.to_be_bytes()).collect::<Vec<u8>>();
        assert!(position_near(&quad([66.3, 22.8, 1.8, 1.0]), [69.2, 23.5, 1.8], 6.0)
            .is_some_and(|p| (p[0] - 66.3).abs() < 1e-4 && (p[1] - 22.8).abs() < 1e-4));
        assert!(
            position_near(&quad([66.3, 22.8, 1.8, 0.0]), [69.2, 23.5, 1.8], 6.0).is_none()
                && position_near(&quad([66.3, 22.8, 119.0, 1.0]), [69.2, 23.5, 1.8], 6.0).is_none()
        );
        assert!(parse_plan("shot order-1").is_ok() && parse_plan("shot ../x").is_err() && parse_plan("shot").is_err());
        assert!(parse_plan("dump-actors alive").is_ok() && parse_plan("dump-actors ../x").is_err());
        assert_eq!(
            dump_text(0x40000000, [1.0, 2.0, 0.5], &1.0f32.to_be_bytes()),
            "actor 0x40000000 (1.00, 2.00, 0.50)\n0000 3F800000 1\n"
        );
        assert!(
            parse_plan("order-at 1 2").is_ok()
                && parse_plan("order-at 1 2 30").is_ok()
                && parse_plan("order-at 1").is_err()
        );
        // 2 is dead though it reads tall (slumped across crates); 3 is alive though kneeling low.
        let all = || vec![(1, [5.0, 0.0, 1.8]), (2, [2.0, 0.0, 0.85]), (3, [3.0, 0.0, 0.6]), (4, [40.0, 0.0, 1.8])];
        let alive = |id: u32| id != 2;
        assert_eq!(nearest_standing(all(), (0.0, 0.0), 10.0, None, alive).map(|(id, _)| id), Some(3)); // the dead (2) and the far (4) left out
        assert_eq!(nearest_standing(all(), (0.0, 0.0), 10.0, Some([2.8, -0.5, 1.8]), alive).map(|(id, _)| id), Some(1)); // and the player
        assert_eq!(
            nearest_standing(vec![(5, [1.0, 0.0, 119.0]), (1, [5.0, 0.0, 1.8])], (0.0, 0.0), 10.0, None, alive)
                .map(|(id, _)| id),
            Some(1)
        ); // and those up high
           // The marks as read from the game: alive 0 and 0, dead 0x20000000 and 1.
        assert!(!dead_marks(0, 0) && dead_marks(0x2000_0000, 1) && dead_marks(0x2000_0000, 0) && dead_marks(0, 1));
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
        assert!(parse(&args(&["states", "--run-dir", "r", "--state", "x"])).is_err());
        assert_eq!(
            parse(&args(&["plan", "--run-dir", "r", "--file", "p", "--skip", "53, 134"])).unwrap().skip,
            vec![53, 134]
        );
        assert!(parse(&args(&["plan", "--run-dir", "r", "--file", "p", "--skip", "5,x"])).is_err());
        assert!(parse(&args(&["goto", "--run-dir", "r", "--skip", "5"])).is_err());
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
        // Any copy entered at the first scan: already (before the wait, or an earlier load's copy).
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[at(1, "[S][A]", true), at(2, "[S][A]", false)]), Some(("[S][A]".into(), true)));
        // Not entered at first, then entered: entered during the wait.
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[at(2, "[S][A]", false)]), None);
        assert_eq!(w.scan(&[at(2, "[S][A]", false)]), None);
        assert_eq!(w.scan(&[at(2, "[S][A]", true)]), Some(("[S][A]".into(), false)));
        // Not loaded at first; loaded and run between two scans: entered during the wait.
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[]), None);
        assert_eq!(w.scan(&[at(5, "[S][B]", true)]), Some(("[S][B]".into(), false)));
        // Another state now where a different one was: a new block.
        let mut w = StateWait::default();
        assert_eq!(w.scan(&[at(7, "[S][C]", false)]), None);
        assert_eq!(w.scan(&[at(7, "[T][C]", true)]), Some(("[T][C]".into(), false)));
        // Unreadable at the first scan (mid-conversion), entered later: it may have run before.
        let mut w = StateWait::default();
        w.note_unread(&[9]);
        assert_eq!(w.scan(&[]), None);
        assert_eq!(w.scan(&[at(9, "[S][D]", true)]), Some(("[S][D]".into(), true)));
    }

    #[test]
    fn steers_towards_a_point() {
        // Looking along +x (heading 0) at a point ahead: straight forward, don't turn.
        let (across, forward, turn, distance) = steer((0.0, 0.0), 0.0, (10.0, 0.0));
        assert!(across.abs() < 1e-9 && (forward - 1.0).abs() < 1e-9 && turn == 0.0 && (distance - 10.0).abs() < 1e-9);
        // A point at heading 90 (counter-clockwise): walk left at once, the view follows (stick left).
        let (across, forward, turn, _) = steer((0.0, 0.0), 0.0, (0.0, 10.0));
        assert!((across + 1.0).abs() < 1e-9 && forward.abs() < 1e-9 && turn == -0.8);
        // A little clockwise: walk forward and a little right, no turn.
        let (across, forward, turn, _) = steer((0.0, 0.0), 0.0, (10.0, -1.0));
        assert!(across > 0.0 && forward > 0.9 && turn == 0.0);
        // Close: walk slower.
        let (_, forward, _, _) = steer((0.0, 0.0), 0.0, (0.4, 0.0));
        assert!((forward - 0.35).abs() < 1e-9);
    }

    #[test]
    fn turns_the_short_way() {
        // From 170 to -170 is 20 degrees counter-clockwise: stick left (negative).
        let (error, stick) = turn_stick(170.0, -170.0, false);
        assert!((error - 20.0).abs() < 1e-9 && stick < 0.0);
        // Far off: full stick (0.8 when aiming); nearer, smaller steps, never below 0.5.
        assert_eq!(turn_stick(0.0, -90.0, false).1, 1.0);
        assert_eq!(turn_stick(0.0, -90.0, true).1, 0.8);
        assert_eq!(turn_stick(0.0, 5.0, false).1, -0.65);
        assert_eq!(turn_stick(0.0, 2.0, false).1, -0.5);
    }

    #[test]
    fn reads_plans() {
        let plan = parse_plan("# a plan\ngoto -68.6 10.25 0.3   until Cover_Sequence_1 40\n\npress RB hold 0.3 until Peek\naim -5.4 -4\nwait until Done 5 # a note\n").unwrap();
        assert_eq!(plan.len(), 4);
        assert_eq!(plan[0].action, ["goto", "-68.6", "10.25", "0.3"]);
        assert_eq!(plan[0].until, Some(("Cover_Sequence_1".into(), 40)));
        assert_eq!(plan[1].until, Some(("Peek".into(), 60)));
        assert_eq!(plan[2].until, None);
        assert_eq!(plan[3].action, ["wait"]);
        let p = parse_plan(
            "press trigger 1 1 hold 0.4 unless Obj3_completed until Obj3_completed 8\nturn 137 10 unless Done",
        )
        .unwrap();
        assert_eq!(
            (p[0].unless.as_deref(), p[0].until.clone()),
            (Some("Obj3_completed"), Some(("Obj3_completed".into(), 8)))
        );
        assert_eq!((p[1].action.len(), p[1].unless.as_deref(), p[1].until.clone()), (3, Some("Done"), None));
        assert!(parse_plan("turn 1 unless").is_err() && parse_plan("turn 1 unless A B").is_err());
        let p = parse_plan("fire-at 1 2 3 upto Killed 40\nwait until Killed 5").unwrap();
        assert_eq!((p[0].may_miss, p[0].until.clone(), p[1].may_miss), (true, Some(("Killed".into(), 40)), false));
        assert!(parse_plan("goto 1").is_err());
        assert!(parse_plan("aim 1 x").is_err());
        assert!(parse_plan("wait").is_err());
        assert!(parse_plan("jump").is_err());
        assert!(parse_plan("settle 2").is_ok() && parse_plan("settle 9").is_err() && parse_plan("settle -1").is_err());
        assert!(parse_plan("fire 0").is_err() && parse_plan("fire -2").is_err() && parse_plan("fire 2").is_ok());
        assert!(
            parse_plan("fire 4 -1 -1.7").is_ok()
                && parse_plan("fire 4 -1").is_err()
                && parse_plan("fire 4 -1 -1.7 2").is_err()
        );
        assert!(
            parse_plan("fire-at 1 2 3").is_ok()
                && parse_plan("fire-at 1 2 3 25").is_ok()
                && parse_plan("fire-at 1 2 3 25 1").is_err()
        );
        assert!(parse_plan("press RB hold 0.3").is_ok() && parse_plan("press A+B").is_ok());
        assert!(parse_plan("press RV hold 0.3").is_err() && parse_plan("press stick 0 1 hold 1").is_err());
        assert!(
            parse_plan("fire 8 at -13.6 9.1 0.6").is_ok()
                && parse_plan("fire 8 at -13.6 9.1").is_err()
                && parse_plan("fire 0 at 1 2 3").is_err()
        );
        // The driver's release line: named parts only, joined by +.
        assert!(
            pad_line("release left+right") && pad_line("release all") && parse_plan("press release triggers").is_ok()
        );
        assert!(!pad_line("release") && !pad_line("release legs") && !pad_line("release left right"));
        assert!(
            !pad_line("stick inf 0 0 0 hold 1")
                && !pad_line("trigger 1 0 hold nan")
                && !pad_line("A hold -1")
                && pad_line("cancel")
        );
        // Several timed lines in a press or a repeat; `at` not on the first, nor past 30 s.
        assert!(
            pad_lines("B hold 1.5; at 1 B+DOWN hold 0.3") && pad_lines("trigger 1 0 hold 6; at 2 trigger 1 1 hold 0.4")
        );
        assert!(!pad_lines("at 1 B") && !pad_lines("B; at 31 A") && !pad_lines("B; at x A") && !pad_lines("B;"));
        assert!(parse_plan("repeat 5 B hold 1.5; at 1 B+DOWN hold 0.3 until Smoke 30").is_ok());
        // A watch needs a later until of the same state, and takes no until or unless itself.
        assert!(parse_plan("watch Done\ngoto 1 2\nwait until Done 5").is_ok());
        assert!(
            parse_plan("watch Done\nwait until Other 5").is_err()
                && parse_plan("wait until Done 5\nwatch Done").is_err()
        );
        assert!(parse_plan("watch Done until Done 5").is_err() && parse_plan("watch A B\nwait until A 5").is_err());
        assert!(parse_plan("kit-menu until Obj5_start 40").is_ok() && parse_plan("kit-menu 2").is_err());
        assert!(parse_plan("press stick 0 1 0 0 hold 1.5").is_ok() && parse_plan("press trigger 1 0 hold x").is_err());
        assert!(parse_plan("wait until Obj2_( 5").is_err());
        assert!(parse_plan("press A until").is_err());
        assert!(parse_plan("press A until S 5 extra").is_err());
    }

    #[test]
    fn reads_frame_stats() {
        assert_eq!(draws("[12] GRAW native: frames 120 | per frame: draws 812.5, uploads 3"), Some(812.5));
        assert_eq!(draws("GRAW native: frames x | per frame: draws 5"), None);
        assert_eq!(draws("frames 120"), None);
    }
}
