//! The project's tools, run from anywhere in the repository as `cargo xtask <command>`.

mod build;
mod check_commit;
mod check_hud;
mod extract;
mod fetch;
mod image;
mod live;
mod match_functions;
mod package;
mod pattern;
mod pointers;
mod recipes;
mod release;
mod watch;
mod win;

const USAGE: &str = "\
cargo xtask <command>

    build <graw1|graw2> [--config C] [--sdk F] [--sdk-source <rexglue-sdk clone>]
                     translate and build a game program (see build --help)
    check-commit [--all | --message F | --install]
                     refuse commits that would publish game files, generated code, secrets or
                     personal details (see check-commit --help)
    check-hud <trace file> [--aspect 2.333]
                     check a HUD trace from the edges layout (--graw_native_hud_trace)
    extract list <image or package>
    extract <image or package> <output folder>
                     read a disc image or title update
    fetch-fonts      download the launcher's font into launcher/fonts
    fetch-native <rexglue-sdk clone>
                     get the SDK sources the native renderer is built with into .tools
    live <start|press|shot|wait|peek|poke|scan|states|watch|pointers|views|characters|menu|texts|nodes|buttons|goto|look|turn|plan|playtest|record|stop>
                     --run-dir F [...]
                     run a game build step by step: presses, captures, its memory and script
                     states (see live --help)
    image-strings <image> [--base A] [--min N] [--pattern R]
                     the strings of an image dumped with live peek, by guest address
    make-recipes --out <file> [--shaders <.sdf>] <pipelines.bin>...
                     merge playtest pipeline stores into a recipe file
    match-functions <generated A> <generated B> <address in A> [...]
                     find functions of one generated program in another
    package-test <graw1|graw2> --out F [--runtime F] [--recipes F]
                     make a private test folder from the game's current build
    release <X.Y.Z> [--sdk-source F] [--notes F] [--skip-build] [--publish] [--prerelease]
                     build the release zip; --publish tags and uploads it (docs/RELEASING.md)
    snapshot --sdk-source F --runtime F [--out F] [--recipes1 F] [--recipes2 F]
                     build both games from main as on GitHub and package them for testing
";

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let rest = arguments.get(1..).unwrap_or_default().to_vec();
    let code = match arguments.first().map(String::as_str) {
        Some("build") => build::main(&rest),
        Some("check-commit") => check_commit::main(&rest),
        Some("check-hud") => check_hud::main(&rest),
        Some("extract") => extract::main(&rest),
        Some("fetch-fonts") => fetch::fonts(&rest),
        Some("fetch-native") => fetch::native(&rest),
        Some("live") => live::main(&rest),
        Some("make-recipes") => recipes::main(&rest),
        Some("package-test") => package::package_main(&rest),
        Some("snapshot") => package::snapshot_main(&rest),
        Some("release") => release::main(&rest),
        Some("match-functions") => match_functions::main(&rest),
        Some("image-strings") => image::strings_main(&rest),
        _ => {
            print!("{USAGE}");
            2
        }
    };
    std::process::exit(code);
}
