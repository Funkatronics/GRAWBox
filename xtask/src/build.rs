//! Translates and builds a game program from the owner's extracted files.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fetch::{root, run};

const USAGE: &str = "\
Translate and build a game program from the owner's extracted files.

    cargo xtask build <graw1|graw2> [--config Release|RelWithDebInfo|Debug] [--sdk <folder>]
                      [--sdk-source <rexglue-sdk clone>]

--sdk-source also builds the native renderer (after cargo xtask fetch-native). Needs Visual Studio
C++ tools (full or Build Tools), the portable tools in .tools/, and the disc and title update
extracted with cargo xtask extract to private/<game>/disc and private/<game>/update. The default
SDK is .tools/rexglue-grawbox: v0.11.0 with patches/ applied (see patches/README.md), Release only.
";

/// The game's executables, and the extra codegen arguments for its modules.
fn game_files(game: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    match game {
        "graw1" => Some((&["Yeti_Final_Xenon.exe"], &[])),
        "graw2" => Some((&["Yeti_Final_Xenon.xex", "AI_X360_F.xex"], &["--target", "AI_X360_F"])),
        _ => None,
    }
}

pub struct Options {
    pub game: String,
    pub config: String,
    pub sdk: Option<PathBuf>,
    pub sdk_source: Option<PathBuf>,
}

fn absolute(path: &str) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| format!("{path}: {e}"))
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut game = None;
    let mut config = "Release".to_string();
    let mut sdk = None;
    let mut sdk_source = None;
    let mut it = arguments.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--config" => config = value()?,
            // Absolute, as they end up in CMake's cache and would be read against its build folder.
            "--sdk" => sdk = Some(absolute(&value()?)?),
            "--sdk-source" => sdk_source = Some(absolute(&value()?)?),
            _ if game.is_none() && !a.starts_with('-') => game = Some(a.clone()),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    let game = game.ok_or("no game given")?;
    if game_files(&game).is_none() {
        return Err(format!("unknown game {game} (graw1 or graw2)"));
    }
    if !["Release", "RelWithDebInfo", "Debug"].contains(&config.as_str()) {
        return Err(format!("unknown config {config}"));
    }
    Ok(Options { game, config, sdk, sdk_source })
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
    match build(&options) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// The Visual Studio C++ environment (vcvarsall x64), as variables to give each tool.
/// The newest Visual Studio or Build Tools install with the C++ tools.
pub(crate) fn vs_install() -> Result<PathBuf, String> {
    let program_files = std::env::var_os("ProgramFiles(x86)").ok_or("ProgramFiles(x86) is not set")?;
    let vswhere = Path::new(&program_files).join("Microsoft Visual Studio\\Installer\\vswhere.exe");
    // Build Tools count too; -requires skips installs without the C++ tools.
    let out = Command::new(&vswhere)
        .args(["-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64"])
        .args(["-property", "installationPath"])
        .output()
        .map_err(|e| format!("{}: {e}", vswhere.display()))?;
    let install = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string();
    if install.is_empty() {
        return Err("no Visual Studio or Build Tools install with the C++ tools found".into());
    }
    Ok(PathBuf::from(install))
}

fn vs_environment() -> Result<HashMap<OsString, OsString>, String> {
    let vcvars = vs_install()?.join("VC\\Auxiliary\\Build\\vcvarsall.bat");
    const MARK: &str = "--- environment ---";
    // cmd's own quoting: /s strips the outer quotes and keeps the rest as written.
    let script = format!("\"\"{}\" x64 >nul && echo {MARK} && set\"", vcvars.display());
    let out = {
        use std::os::windows::process::CommandExt;
        Command::new("cmd").args(["/d", "/s", "/c"]).raw_arg(&script).output()
    }
    .map_err(|e| format!("cmd: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let Some((_, vars)) = text.split_once(MARK) else {
        return Err(format!("vcvarsall failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    };
    Ok(vars
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| (OsString::from(k.trim()), OsString::from(v)))
        .collect())
}

fn copy(from: &Path, to_dir: &Path) -> Result<(), String> {
    let name = from.file_name().ok_or_else(|| format!("{}: no file name", from.display()))?;
    fs::copy(from, to_dir.join(name)).map_err(|e| format!("{}: {e}", from.display()))?;
    Ok(())
}

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

pub fn build(options: &Options) -> Result<(), String> {
    let root = root();
    let tools = root.join(".tools");
    let game = options.game.as_str();
    let name = format!("{game}_campaign");
    let project = root.join("games").join(format!("{game}-campaign"));
    let stage = root.join("private").join(game).join("campaign");
    let sdk = options.sdk.clone().unwrap_or_else(|| tools.join("rexglue-grawbox"));
    let (files, modules) = game_files(game).ok_or_else(|| format!("unknown game {game}"))?;

    // Codegen applies the update when it sits beside the executable.
    fs::create_dir_all(&stage).map_err(|e| format!("{}: {e}", stage.display()))?;
    for file in files {
        copy(&root.join("private").join(game).join("disc").join(file), &stage)?;
        copy(&root.join("private").join(game).join("update").join(format!("{file}p")), &stage)?;
    }

    let llvm = tools.join("llvm-22.1.8").join("bin");
    let mut env = vs_environment()?;
    let path_key = env.keys().find(|k| k.eq_ignore_ascii_case("PATH")).cloned().unwrap_or_else(|| "PATH".into());
    let mut path = OsString::new();
    for dir in [llvm.clone(), tools.join("cmake").join("bin"), tools.join("ninja"), sdk.join("bin")] {
        path.push(dir.as_os_str());
        path.push(";");
    }
    path.push(env.get(&path_key).cloned().unwrap_or_default());
    env.insert(path_key, path);
    let tool = |program: &str| {
        let mut c = Command::new(program);
        c.env_clear().envs(&env);
        c
    };
    // Programs are looked up on this process's path, so name the ones from .tools in full.
    let cmake = tools.join("cmake").join("bin").join("cmake.exe");
    let clang = format!("-DCMAKE_CXX_COMPILER={}", slashes(&llvm.join("clang++.exe")));

    // The generated sources must exist before CMake configures, or they are left out of the program.
    run(tool(&sdk.join("bin").join("rexglue.exe").to_string_lossy())
        .arg("codegen")
        .arg(project.join(format!("{name}_manifest.toml")))
        .args(modules))?;

    let build = project.join("out").join("build");
    run(tool(&cmake.to_string_lossy())
        .arg("-S")
        .arg(&project)
        .arg("-B")
        .arg(&build)
        .args(["-G", "Ninja Multi-Config", &clang])
        .arg(format!("-DCMAKE_PREFIX_PATH={}", slashes(&sdk)))
        .arg(format!("-Drexglue_DIR={}", slashes(&sdk.join("lib").join("cmake").join("rexglue")))))?;
    run(tool(&cmake.to_string_lossy()).arg("--build").arg(&build).args(["--config", &options.config]))?;

    // The native renderer, beside the program. Without its sources (cargo xtask fetch-native) the
    // program still runs, on the emulated renderer.
    if let Some(source) = &options.sdk_source {
        if tools.join("rexglue-bd833a2").exists() {
            let native = root.join("native");
            let native_build = native.join("out").join("build");
            run(tool(&cmake.to_string_lossy())
                .arg("-S")
                .arg(&native)
                .arg("-B")
                .arg(&native_build)
                .args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release", &clang])
                .arg(format!("-DGRAWBOX_THIRDPARTY={}/thirdparty", slashes(source))))?;
            run(tool(&cmake.to_string_lossy()).arg("--build").arg(&native_build))?;
            copy(&native_build.join("grawbox_native.dll"), &build.join(&options.config))?;
        } else {
            println!("no .tools/rexglue-bd833a2 (cargo xtask fetch-native): the native renderer is not built");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_options() {
        let o = parse(&args(&["graw2", "--config", "Debug", "--sdk-source", "x"])).unwrap();
        assert_eq!(o.game, "graw2");
        assert_eq!(o.config, "Debug");
        assert_eq!(o.sdk_source, Some(std::env::current_dir().unwrap().join("x")));
        assert_eq!(parse(&args(&["graw1"])).unwrap().config, "Release");
        assert!(parse(&args(&["graw3"])).is_err());
        assert!(parse(&args(&["graw1", "--config", "Fast"])).is_err());
        assert!(parse(&args(&["graw1", "--sdk"])).is_err());
        assert!(parse(&args(&[])).is_err());
    }
}
