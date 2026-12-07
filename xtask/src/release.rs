//! Builds a GRAWBox release from a clean checkout and, with --publish, tags it and uploads it to
//! GitHub. See docs/RELEASING.md. The zip holds GRAWBox.exe and the built programs (with their
//! recompiled code) and never any game file.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::build;
use crate::fetch::{self, root, run};

const USAGE: &str = "\
Build a GRAWBox release from a clean checkout; with --publish, tag it and upload it to GitHub.

    cargo xtask release <X.Y.Z> [--sdk-source <rexglue-sdk clone>] [--notes <file>] [--skip-build]
                        [--publish] [--prerelease]

Needs everything cargo xtask build needs, Rust, and for --publish the GitHub CLI (gh), logged in.
Writes private/release/vX.Y.Z/GRAWBox-vX.Y.Z-windows-x64.zip and its .sha256. See docs/RELEASING.md.
";

struct Options {
    version: String,
    sdk_source: Option<PathBuf>,
    notes: Option<PathBuf>,
    skip_build: bool,
    publish: bool,
    prerelease: bool,
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut o = Options {
        version: String::new(),
        sdk_source: None,
        notes: None,
        skip_build: false,
        publish: false,
        prerelease: false,
    };
    let mut it = arguments.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--sdk-source" => o.sdk_source = Some(std::path::absolute(value()?).map_err(|e| e.to_string())?),
            "--notes" => o.notes = Some(std::path::absolute(value()?).map_err(|e| e.to_string())?),
            "--skip-build" => o.skip_build = true,
            "--publish" => o.publish = true,
            "--prerelease" => o.prerelease = true,
            _ if o.version.is_empty() && !a.starts_with('-') => o.version = a.clone(),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    let parts: Vec<&str> = o.version.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return Err(format!("the version must be X.Y.Z, not \"{}\"", o.version));
    }
    Ok(o)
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
    match release(&options) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("release: {e}");
            1
        }
    }
}

fn step(message: &str) {
    println!("release: {message}");
}

/// A command's standard output, or an error if it fails.
fn output(command: &mut Command) -> Result<String, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let out = command.output().map_err(|e| format!("{program}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    output(Command::new("git").arg("-C").arg(root).args(args))
}

fn gh_path() -> Option<PathBuf> {
    if Command::new("gh").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return Some(PathBuf::from("gh"));
    }
    let installed = Path::new(&std::env::var_os("ProgramFiles")?).join("GitHub CLI\\gh.exe");
    installed.is_file().then_some(installed)
}

fn copy_into(from: &Path, dir: &Path) -> Result<(), String> {
    let name = from.file_name().ok_or_else(|| format!("{}: no file name", from.display()))?;
    fs::copy(from, dir.join(name)).map_err(|e| format!("{}: {e}", from.display()))?;
    Ok(())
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

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Every file under `dir`.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            walk(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Only the kinds of files the layout makes, and nothing of the games' own.
fn check_staged(stage: &Path) -> Result<(), String> {
    let mut all = Vec::new();
    walk(stage, &mut all)?;
    let bad: Vec<String> = all
        .iter()
        .filter(|p| {
            let name = name_of(p);
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            name.starts_with("Yeti")
                || name.starts_with("AI_X360")
                || (!["exe", "dll", "txt", "md"].contains(&ext.as_str())
                    && name != "LICENSE"
                    && name != "grawbox-recipes.bin")
        })
        .map(|p| p.display().to_string())
        .collect();
    if !bad.is_empty() {
        return Err(format!("unexpected files: {}", bad.join(", ")));
    }
    let mut exes: Vec<String> = all
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
        .map(|p| name_of(p))
        .collect();
    exes.sort();
    if exes != ["GRAWBox.exe", "graw1_campaign.exe", "graw2_campaign.exe"] {
        return Err(format!("unexpected programs: {}", exes.join(" ")));
    }
    Ok(())
}

/// The newest Visual C++ runtime folder of the Visual Studio install.
fn crt_folder() -> Result<PathBuf, String> {
    let redist = build::vs_install()?.join("VC\\Redist\\MSVC");
    let mut found = Vec::new();
    for version in fs::read_dir(&redist).map_err(|e| format!("{}: {e}", redist.display()))?.flatten() {
        let x64 = version.path().join("x64");
        if let Ok(dirs) = fs::read_dir(&x64) {
            for d in dirs.flatten() {
                let name = d.file_name().to_string_lossy().into_owned();
                if d.path().is_dir() && name.starts_with("Microsoft.VC14") && name.ends_with(".CRT") {
                    found.push(d.path());
                }
            }
        }
    }
    found.sort();
    found.pop().ok_or_else(|| "no Visual C++ redistributable files found".to_string())
}

fn release(o: &Options) -> Result<(), String> {
    let root = root();
    let tag = format!("v{}", o.version);
    let name = format!("GRAWBox-{tag}-windows-x64");
    let out = root.join("private").join("release").join(&tag);
    let sdk = root.join(".tools").join("rexglue-grawbox");

    // 1. Clean tree: the release is what the tag names.
    if !git(&root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("the working tree has changes; commit them first".into());
    }
    let mut gh = None;
    if o.publish {
        if !o.notes.as_ref().is_some_and(|n| n.is_file()) {
            return Err("--notes <file> is needed to publish".into());
        }
        let path = gh_path().ok_or("the GitHub CLI (gh) is not installed")?;
        if !Command::new(&path).args(["auth", "status"]).output().is_ok_and(|o| o.status.success()) {
            return Err("gh is not logged in (gh auth login)".into());
        }
        if !git(&root, &["tag", "--list", &tag])?.is_empty() {
            return Err(format!("tag {tag} exists"));
        }
        git(&root, &["fetch", "-q", "origin"])?;
        let branch = git(&root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
        if git(&root, &["rev-parse", "HEAD"])? != git(&root, &["rev-parse", &format!("origin/{branch}")])? {
            return Err(format!("push {branch} first"));
        }
        gh = Some(path);
    }

    // 2. Build: both programs with the native renderer, and the launcher (tested first).
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(".tools").join("launcher-target"));
    if !o.skip_build {
        let source = o.sdk_source.clone().ok_or("--sdk-source is needed to build the native renderer")?;
        for game in ["graw1", "graw2"] {
            step(&format!("building {game}"));
            build::build(&build::Options {
                game: game.into(),
                config: "Release".into(),
                sdk: None,
                sdk_source: Some(source.clone()),
            })
            .map_err(|e| format!("{game} build failed: {e}"))?;
        }
        step("building the launcher");
        if fetch::fonts(&[]) != 0 {
            return Err("font download failed".into());
        }
        for verb in ["test", "build"] {
            run(Command::new("cargo").current_dir(&root).env("CARGO_TARGET_DIR", &target).args([
                verb,
                "--release",
                "--locked",
                "-p",
                "grawbox-launcher",
            ]))
            .map_err(|e| format!("launcher {verb} failed: {e}"))?;
        }
    }

    // 3. Stage the portable layout: GRAWBox.exe beside programs\<game>\.
    step(&format!("staging {name}"));
    if out.exists() {
        fs::remove_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    let stage = out.join("GRAWBox");
    fs::create_dir_all(&stage).map_err(|e| format!("{}: {e}", stage.display()))?;
    copy_into(&target.join("release").join("GRAWBox.exe"), &stage)?;
    copy_into(&root.join("LICENSE"), &stage)?;
    copy_into(&root.join("README.md"), &stage)?;
    fs::copy(root.join("launcher").join("fonts").join("OFL.txt"), stage.join("OFL-Rajdhani.txt"))
        .map_err(|e| format!("OFL.txt: {e}"))?;
    let crt = crt_folder()?;
    for game in ["graw1", "graw2"] {
        let dir = stage.join("programs").join(game);
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let built = root.join("games").join(format!("{game}-campaign")).join("out").join("build").join("Release");
        // The program and its own modules from the build; the SDK's runtime straight from the
        // SDK, so a library copied into the build folder by hand never ships.
        let program = format!("{game}_campaign");
        for f in files(&built)? {
            let n = name_of(&f);
            if n == format!("{program}.exe")
                || (n.starts_with(&format!("{program}_")) && n.ends_with(".dll"))
                || n == "grawbox_native.dll"
            {
                copy_into(&f, &dir)?;
            }
        }
        for f in files(&sdk.join("bin"))? {
            let n = name_of(&f);
            if n.ends_with(".dll") && !n.starts_with("rexhid-autopilot") {
                copy_into(&f, &dir)?;
            }
        }
        for f in files(&crt)? {
            if name_of(&f).ends_with(".dll") {
                copy_into(&f, &dir)?;
            }
        }
        for f in files(&root.join("input"))? {
            let n = name_of(&f);
            if n.starts_with("grawbox-keys") && n.ends_with(".txt") {
                copy_into(&f, &dir)?;
            }
        }
        // Recipes gathered in playtests (cargo xtask make-recipes), kept outside the repository;
        // the shaders they name come from the player's own files at start-up.
        let recipes = root.join("private").join("recipes").join(format!("{game}.bin"));
        if recipes.is_file() {
            // Format, key size and key version: the game ignores a file whose differ from its
            // own (PipelineStore::AddRecipes logs it), so check them against a fresh cache.
            let h = fs::read(&recipes).map_err(|e| format!("{}: {e}", recipes.display()))?;
            if h.len() >= 16 {
                let w = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
                step(&format!(
                    "{game} recipes from {} (format {}, key size {}, key version {})",
                    recipes.display(),
                    w(4),
                    w(8),
                    w(12)
                ));
            }
            fs::copy(&recipes, dir.join("grawbox-recipes.bin")).map_err(|e| e.to_string())?;
        }
        for needed in [format!("{program}.exe").as_str(), "grawbox_native.dll", "rexkernel.dll", "vcruntime140.dll"] {
            if !dir.join(needed).is_file() {
                return Err(format!("{needed} is missing from programs\\{game}"));
            }
        }
    }

    // 4. Nothing of the games' own.
    check_staged(&stage)?;

    // 5. Zip (Windows' own tar writes zip files) and checksum.
    let zip = out.join(format!("{name}.zip"));
    let system_root = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    run(Command::new(Path::new(&system_root).join("System32").join("tar.exe"))
        .arg("-a")
        .arg("-c")
        .arg("-f")
        .arg(&zip)
        .arg("-C")
        .arg(&out)
        .arg("GRAWBox"))?;
    let bytes = fs::read(&zip).map_err(|e| format!("{}: {e}", zip.display()))?;
    let hash: String = fetch::sha256(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    fs::write(out.join(format!("{name}.zip.sha256")), format!("{hash}  {name}.zip\r\n")).map_err(|e| e.to_string())?;
    step(&format!("{} ({} MB), sha256 {hash}", zip.display(), (bytes.len() + (1 << 19)) >> 20));

    // 6. Publish: tag the commit and upload the zip to a GitHub release.
    let Some(gh) = gh else {
        step("not published (--publish to tag and upload)");
        return Ok(());
    };
    git(&root, &["tag", "-a", &tag, "-m", &format!("GRAWBox {tag}")]).map_err(|e| format!("tagging failed: {e}"))?;
    git(&root, &["push", "-q", "origin", &tag]).map_err(|e| format!("pushing the tag failed: {e}"))?;
    let mut create = Command::new(&gh);
    create
        .args(["release", "create", &tag])
        .arg(&zip)
        .arg(out.join(format!("{name}.zip.sha256")))
        .args(["--title", &format!("GRAWBox {tag}"), "--notes-file"])
        .arg(o.notes.as_ref().expect("checked above"))
        .arg("--verify-tag");
    if o.prerelease {
        create.arg("--prerelease");
    }
    run(&mut create).map_err(|e| format!("gh release create failed: {e}"))?;
    step(&format!("published {tag}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_versions_and_flags() {
        let o = parse(&args(&["1.2.3", "--skip-build", "--prerelease"])).unwrap();
        assert_eq!(o.version, "1.2.3");
        assert!(o.skip_build && o.prerelease && !o.publish);
        for bad in [&["1.2"][..], &["v1.2.3"], &["1.2.x"], &[], &["1.2.3", "--nope"]] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn staged_files_are_checked() {
        let dir = std::env::temp_dir().join(format!("grawbox-release-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p1 = dir.join("programs").join("graw1");
        let p2 = dir.join("programs").join("graw2");
        fs::create_dir_all(&p1).unwrap();
        fs::create_dir_all(&p2).unwrap();
        for f in [
            dir.join("GRAWBox.exe"),
            dir.join("LICENSE"),
            p1.join("graw1_campaign.exe"),
            p2.join("graw2_campaign.exe"),
            p1.join("grawbox-recipes.bin"),
            p1.join("a.dll"),
        ] {
            fs::write(f, b"x").unwrap();
        }
        assert!(check_staged(&dir).is_ok());
        fs::write(p1.join("Yeti_Final_Xenon.exep"), b"x").unwrap();
        assert!(check_staged(&dir).is_err());
        fs::remove_file(p1.join("Yeti_Final_Xenon.exep")).unwrap();
        fs::write(p2.join("data.pak"), b"x").unwrap();
        assert!(check_staged(&dir).is_err());
        fs::remove_file(p2.join("data.pak")).unwrap();
        fs::write(p2.join("other.exe"), b"x").unwrap();
        assert!(check_staged(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
