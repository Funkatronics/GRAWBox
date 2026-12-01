//! The project's tools, run from anywhere in the repository as `cargo xtask <command>`.

mod check_commit;
mod extract;
mod match_functions;

const USAGE: &str = "\
cargo xtask <command>

    check-commit [--all | --message F | --install]
                     refuse commits that would publish game files, generated code, secrets or
                     personal details (see check-commit --help)
    extract list <image or package>
    extract <image or package> <output folder>
                     read a disc image or title update
    match-functions <generated A> <generated B> <address in A> [...]
                     find functions of one generated program in another
";

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let rest = arguments.get(1..).unwrap_or_default().to_vec();
    let code = match arguments.first().map(String::as_str) {
        Some("check-commit") => check_commit::main(&rest),
        Some("extract") => extract::main(&rest),
        Some("match-functions") => match_functions::main(&rest),
        _ => {
            print!("{USAGE}");
            2
        }
    };
    std::process::exit(code);
}
