//! Private test packages: `package-test` makes the add-on folder for one game from its current
//! build, `snapshot` builds both games from main as it is on GitHub and packages them. Programs hold
//! translated game code: the output folders must stay untracked and are not for sharing.

use std::fs;
use std::path::{Path, PathBuf};

use crate::build;
use crate::fetch::root;
use crate::release::git;
use crate::win;

const PACKAGE_USAGE: &str = "\
Make a private add-on folder for real-GPU tests of the native renderer.

    cargo xtask package-test <graw1|graw2> --out <folder> [--runtime <folder with the C++ runtime DLLs>]
                             [--recipes <recipe file from cargo xtask make-recipes>]

Copied over an existing test folder it only adds files: bin-native\\ and PLAY-*.bat. Takes the
game's current Release build (cargo xtask build).
";

const SNAPSHOT_USAGE: &str = "\
Make test packages of both games from main as it is on GitHub: a manual snapshot, for testing what
main holds (not run on every merge).

    cargo xtask snapshot --sdk-source <rexglue-sdk clone> --runtime <folder with the C++ runtime DLLs>
                         [--out <folder>] [--recipes1 <file>] [--recipes2 <file>]

Each package is the add-on folder package-test makes, with SNAPSHOT.txt naming the commit it was
built from. --out defaults to private\\test-package, so GRAW1-NATIVE-ADDON and GRAW2-NATIVE-ADDON
there are replaced (their bin-native\\ and PLAY-*.bat; anything else in them is kept).
";

/// Name, renderer at start, native scale, extra arguments, a line run before the program.
const SCRIPTS: &[(&str, &str, u32, &str, &str)] = &[
    ("NATIVE-720P", "native", 1, "", ""),
    ("NATIVE-1440P", "native", 2, "", ""),
    ("NATIVE-4K", "native", 3, "", ""),
    ("NATIVE-4K-AO", "native", 3, "--native.ambient_occlusion=80", ""),
    ("NATIVE-4K-AO-SHARP", "native", 3, "--native.ambient_occlusion=80 --native.sharpness=0.5", ""),
    (
        "NATIVE-4K-HAZE-TUNING",
        "native",
        3,
        "--native.haze_tuning=true --native.ambient_occlusion=80 --native.sharpness=0.5",
        "",
    ),
    (
        "CAPTURE-F12",
        "native",
        3,
        "",
        "set GRAWBOX_NATIVE_CAPTURE_DIR=%~dp0captures& set GRAWBOX_NATIVE_CAPTURE_XENOS=false& \
      set GRAWBOX_NATIVE_CAPTURE_BURST=6& set GRAWBOX_NATIVE_MARK_AUDIT=3& if not exist captures mkdir captures",
    ),
    ("NATIVE-4K-ORIGINAL-HAZE", "native", 3, "--native.haze=original", ""),
    ("EMULATED-THEN-F9", "emulated", 3, "", ""),
    ("NATIVE-4K-KEYBOARD", "native", 3, "--hid.drivers=keyboard,sdl3 --hid.shared_pads=true", ""),
    // Stutter: a row per frame (frame time, pipelines created and waited for, uploads) in frames.csv
    // beside native.log (frames.1.csv and so on in later runs), to tell shader compiles from other
    // hitches.
    ("NATIVE-4K-STUTTER-LOG", "native", 3, "", "set GRAWBOX_NATIVE_CSV=%~dp0frames.csv"),
    // The same, not waiting for new shaders.
    (
        "NATIVE-4K-STUTTER-LOG-NO-SHADER-WAIT",
        "native",
        3,
        "--native.shader_wait=false",
        "set GRAWBOX_NATIVE_CSV=%~dp0frames-nowait.csv",
    ),
    // Field of view and aspect ratio (games/*/src/camera.cpp).
    ("NATIVE-4K-FOV-130", "native", 3, "--native.field_of_view=130", ""),
    ("NATIVE-4K-FOV-85", "native", 3, "--native.field_of_view=85", ""),
    ("NATIVE-4K-WIDE-DISPLAY", "native", 3, "--native.aspect_ratio=display", ""),
    ("NATIVE-4K-WIDE-21x9", "native", 3, "--native.aspect_ratio=21:9", ""),
    (
        "NATIVE-4K-WIDE-DISPLAY-HUD-STRETCHED",
        "native",
        3,
        "--native.aspect_ratio=display --native.hud_layout=stretched",
        "",
    ),
    (
        "NATIVE-4K-WIDE-DISPLAY-HUD-CENTERED",
        "native",
        3,
        "--native.aspect_ratio=display --native.hud_layout=centered",
        "",
    ),
    ("NATIVE-4K-WIDE-DISPLAY-FOV-115", "native", 3, "--native.aspect_ratio=display --native.field_of_view=115", ""),
];

/// The game's entry executable and its title update.
fn game_files(game: &str) -> Option<(&'static str, &'static str)> {
    match game {
        "graw1" => Some(("Yeti_Final_Xenon.exe", "Yeti_Final_Xenon.exep")),
        "graw2" => Some(("Yeti_Final_Xenon.xex", "AI_X360_F.xexp")),
        _ => None,
    }
}

fn absolute(path: &str) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| format!("{path}: {e}"))
}

fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut list: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    list.sort();
    Ok(list)
}

fn lower_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn copy_into(from: &Path, dir: &Path) -> Result<(), String> {
    let name = from.file_name().ok_or_else(|| format!("{}: no file name", from.display()))?;
    fs::copy(from, dir.join(name)).map_err(|e| format!("{}: {e}", from.display()))?;
    Ok(())
}

/// The lines of one PLAY-*.bat.
fn script(game: &str, entry: &str, update: &str, s: &(&str, &str, u32, &str, &str)) -> Vec<String> {
    let (_, renderer, scale, extra, before) = *s;
    let hid = if extra.contains("hid.drivers") { "" } else { "--hid.drivers=sdl3,xinput " };
    let start = format!(
        "start \"\" \"bin-native\\{game}_campaign.exe\" \"--title.game_root=%~dp0game\" --title.entry={entry} \
         \"--app.user_root=%~dp0user\" \"--app.cache_root=%~dp0cache-native\" \"--log.file_name=%~dp0native.log\" \
         --gpu.driver=d3d12 {hid}--kernel.headless=true --ui.video_mode_width=1280 --ui.video_mode_height=720 \
         --ui.fullscreen=true --native.renderer={renderer} --native.resolution_scale={scale} \
         --gpu.resolution_scale_x={scale} --gpu.resolution_scale_y={scale} {extra}"
    );
    vec![
        "@echo off".into(),
        "cd /d \"%~dp0\"".into(),
        format!("if not exist \"game\\{update}\" ("),
        "  echo Game files with the title update are missing from the \"game\" folder.".into(),
        "  pause".into(),
        "  exit /b 1".into(),
        ")".into(),
        before.into(),
        start.trim_end().into(),
    ]
}

fn write_lines(path: &Path, lines: &[String]) -> Result<(), String> {
    let text: String = lines.iter().map(|l| format!("{l}\r\n")).collect();
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn package(game: &str, out: &Path, runtime: Option<&Path>, recipes: Option<&Path>) -> Result<(), String> {
    let root = root();
    let (entry, update) = game_files(game).ok_or_else(|| format!("unknown game {game} (graw1 or graw2)"))?;
    let release = root.join("games").join(format!("{game}-campaign")).join("out").join("build").join("Release");

    let bin = out.join("bin-native");
    if bin.exists() {
        fs::remove_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    }
    fs::create_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    for f in files(&release)? {
        let name = lower_name(&f);
        if (name.ends_with(".exe") || name.ends_with(".dll")) && name != "rexhid-autopilot.dll" {
            copy_into(&f, &bin)?;
        }
    }
    if let Some(runtime) = runtime {
        for f in files(runtime)? {
            let name = lower_name(&f);
            if ["msvcp", "vcruntime", "concrt", "vccorlib"].iter().any(|p| name.starts_with(p)) {
                copy_into(&f, &bin)?;
            }
        }
    }
    for f in files(&root.join("input"))? {
        let name = lower_name(&f);
        if name.starts_with("grawbox-keys") && name.ends_with(".txt") {
            copy_into(&f, &bin)?;
        }
    }
    if let Some(recipes) = recipes {
        fs::copy(recipes, bin.join("grawbox-recipes.bin")).map_err(|e| format!("{}: {e}", recipes.display()))?;
    }
    for needed in [format!("{game}_campaign.exe").as_str(), "grawbox_native.dll", "rexgpu-xenos-d3d12.dll"] {
        if !bin.join(needed).is_file() {
            return Err(format!("{needed} is missing from {}", release.display()));
        }
    }

    for s in SCRIPTS {
        write_lines(&out.join(format!("PLAY-{}.bat", s.0)), &script(game, entry, update, s))?;
    }
    let count = fs::read_dir(&bin).map_err(|e| e.to_string())?.count();
    println!("{game}: {count} files in bin-native, {} scripts", SCRIPTS.len());
    Ok(())
}

/// Reads `--name value` options; `allowed` lists the names. The one argument without a name, if any,
/// comes back first.
type Named = Vec<(String, String)>;

fn options(arguments: &[String], allowed: &[&str]) -> Result<(Option<String>, Named), String> {
    let mut plain = None;
    let mut named = Vec::new();
    let mut it = arguments.iter();
    while let Some(a) = it.next() {
        if allowed.contains(&a.as_str()) {
            let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
            named.push((a.clone(), v.clone()));
        } else if plain.is_none() && !a.starts_with('-') {
            plain = Some(a.clone());
        } else {
            return Err(format!("unknown argument {a}"));
        }
    }
    Ok((plain, named))
}

fn get<'a>(named: &'a [(String, String)], name: &str) -> Option<&'a str> {
    named.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn finish(result: Result<(), String>, usage: &str, parse_error: bool) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) if parse_error => {
            eprint!("error: {e}\n\n{usage}");
            2
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

pub fn package_main(arguments: &[String]) -> i32 {
    if arguments.iter().any(|a| a == "-h" || a == "--help") {
        print!("{PACKAGE_USAGE}");
        return 0;
    }
    let parsed = options(arguments, &["--out", "--runtime", "--recipes"]).and_then(|(game, named)| {
        let game = game.ok_or("no game given")?;
        game_files(&game).ok_or_else(|| format!("unknown game {game} (graw1 or graw2)"))?;
        let out = absolute(get(&named, "--out").ok_or("--out is needed")?)?;
        let runtime = get(&named, "--runtime").map(absolute).transpose()?;
        let recipes = get(&named, "--recipes").map(absolute).transpose()?;
        Ok((game, out, runtime, recipes))
    });
    let (game, out, runtime, recipes) = match parsed {
        Ok(p) => p,
        Err(e) => return finish(Err(e), PACKAGE_USAGE, true),
    };
    finish(package(&game, &out, runtime.as_deref(), recipes.as_deref()), PACKAGE_USAGE, false)
}

pub fn snapshot_main(arguments: &[String]) -> i32 {
    if arguments.iter().any(|a| a == "-h" || a == "--help") {
        print!("{SNAPSHOT_USAGE}");
        return 0;
    }
    let names = ["--sdk-source", "--runtime", "--out", "--recipes1", "--recipes2"];
    let parsed = options(arguments, &names).and_then(|(plain, named)| {
        if let Some(p) = plain {
            return Err(format!("unknown argument {p}"));
        }
        let path = |n: &str| get(&named, n).map(absolute).transpose();
        Ok((
            path("--sdk-source")?.ok_or("--sdk-source is needed")?,
            path("--runtime")?.ok_or("--runtime is needed")?,
            path("--out")?.unwrap_or_else(|| root().join("private").join("test-package")),
            [path("--recipes1")?, path("--recipes2")?],
        ))
    });
    match parsed {
        Ok((sdk_source, runtime, out, recipes)) => {
            finish(snapshot(&sdk_source, &runtime, &out, &recipes), SNAPSHOT_USAGE, false)
        }
        Err(e) => finish(Err(e), SNAPSHOT_USAGE, true),
    }
}

fn snapshot(sdk_source: &Path, runtime: &Path, out: &Path, recipes: &[Option<PathBuf>; 2]) -> Result<(), String> {
    let root = root();
    // The build makes the renderer only with its SDK checkout; without it a package would carry an older one.
    if !root.join(".tools").join("rexglue-bd833a2").exists() {
        return Err(
            ".tools\\rexglue-bd833a2 is missing (cargo xtask fetch-native): the renderer would not be built".into()
        );
    }

    // Only a clean checkout of main, level with GitHub's: a snapshot names exactly one commit.
    git(&root, &["fetch", "-q", "origin", "main"]).map_err(|e| format!("git fetch failed: {e}"))?;
    let branch = git(&root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if branch != "main" {
        return Err(format!("on {branch}: check out main first"));
    }
    if !git(&root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("tracked files are changed: commit or stash them first".into());
    }
    // Untracked sources would be built too (native/ globs src/*.cpp).
    let sources = ["--", "native", "games", "launcher", "input"];
    let untracked = git(&root, &[&["status", "--porcelain", "--untracked-files=all"][..], &sources].concat())?;
    if !untracked.is_empty() {
        return Err("untracked files in the sources: move them out first".into());
    }
    let head = git(&root, &["rev-parse", "HEAD"])?;
    if head != git(&root, &["rev-parse", "origin/main"])? {
        return Err("main differs from origin/main: pull first".into());
    }
    let subject = git(&root, &["log", "-1", "--format=%s"])?;

    // Old stamps go first, so a failed run leaves no folder claiming a commit it was not built from.
    let games = ["graw1", "graw2"];
    let folder = |game: &str| out.join(format!("{}-NATIVE-ADDON", game.to_uppercase()));
    for game in games {
        let stamp = folder(game).join("SNAPSHOT.txt");
        if stamp.exists() {
            fs::remove_file(&stamp).map_err(|e| format!("{}: {e}", stamp.display()))?;
        }
    }
    for (game, recipes) in games.iter().zip(recipes) {
        build::build(&build::Options {
            game: game.to_string(),
            config: "Release".into(),
            sdk: None,
            sdk_source: Some(sdk_source.to_path_buf()),
        })
        .map_err(|e| format!("{game} build failed: {e}"))?;
        let dir = folder(game);
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        package(game, &dir, Some(runtime), recipes.as_deref())?;
        let [y, mo, d, h, mi, ..] = win::local_time();
        write_lines(
            &dir.join("SNAPSHOT.txt"),
            &[format!("main {head}"), subject.clone(), format!("built {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")],
        )?;
    }
    println!("snapshot of main {} in {}", &head[..7], out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_lines() {
        let lines = script("graw1", "Yeti_Final_Xenon.exe", "Yeti_Final_Xenon.exep", &SCRIPTS[9]);
        assert_eq!(lines.len(), 9);
        assert_eq!(lines[2], "if not exist \"game\\Yeti_Final_Xenon.exep\" (");
        assert_eq!(lines[7], "");
        // A script that picks its own input drivers gets no default ones.
        assert!(lines[8].contains("--gpu.driver=d3d12 --kernel.headless=true"));
        assert!(lines[8].ends_with("--hid.drivers=keyboard,sdl3 --hid.shared_pads=true"));
        let plain = script("graw2", "Yeti_Final_Xenon.xex", "AI_X360_F.xexp", &SCRIPTS[0]);
        assert!(plain[8].contains("--hid.drivers=sdl3,xinput --kernel.headless=true"));
        assert!(plain[8].ends_with("--gpu.resolution_scale_y=1"));
    }

    #[test]
    fn reads_options() {
        let a: Vec<String> = ["graw1", "--out", "x"].iter().map(|s| s.to_string()).collect();
        let (plain, named) = options(&a, &["--out"]).unwrap();
        assert_eq!(plain.as_deref(), Some("graw1"));
        assert_eq!(get(&named, "--out"), Some("x"));
        assert!(options(&a[..2], &["--out"]).is_err());
        assert!(options(&a, &[]).is_err());
    }
}
