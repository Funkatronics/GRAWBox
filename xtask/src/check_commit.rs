//! Refuses commits that would publish game files, generated code, secrets or personal details.
//! The patterns are matched by hand (the project takes no regex crate); each says what it stands for.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const USAGE: &str = "\
Refuse commits that would publish game files, generated code, secrets or personal details.

    cargo xtask check-commit              check what is staged
    cargo xtask check-commit --all        check every tracked file
    cargo xtask check-commit --message F  check a commit message file
    cargo xtask check-commit --install    install the Git hooks for this clone

Private words (names, host names) go one per line in .git/private-words, and phrases a commit message must not carry
(attribution lines) one per line in .git/blocked-attribution. Git never tracks either file; both must exist.
Rust files must also be formatted as `cargo fmt` leaves them; use the latest stable rustfmt, as CI does.
";

const MAX_BYTES: usize = 512 * 1024;
const ALLOWED_SUFFIXES: &[&str] = &[
    ".md",
    ".txt",
    ".ps1",
    ".sh",
    ".bat",
    ".toml",
    ".json",
    ".cmake",
    ".yml",
    ".yaml",
    ".cpp",
    ".cc",
    ".c",
    ".h",
    ".hpp",
    ".inl",
    ".java",
    ".kt",
    ".kts",
    ".gradle",
    ".xml",
    ".hlsl",
    ".glsl",
    ".rc",
    ".in",
    ".diff",
    ".patch",
    ".svg",
    ".properties",
    ".rs",
    ".lock",
];
const ALLOWED_NAMES: &[&str] = &["LICENSE", "NOTICE", ".gitignore", ".gitattributes", "CMakeLists.txt"];
const BLOCKED_PARTS: &[&str] =
    &["private", "generated", "assets", "game", "out", "build", ".tools", "captures", "title-updates", "logs"];
const BLOCKED_MAGIC: &[(&[u8], &str)] = &[
    (b"XEX1", "Xbox 360 executable"),
    (b"XEX2", "Xbox 360 executable"),
    (b"XBEH", "Xbox executable"),
    (b"LIVE", "Xbox 360 package"),
    (b"PIRS", "Xbox 360 package"),
    (b"CON ", "Xbox 360 package"),
    (b"MZ", "Windows program"),
    (b"\x7fELF", "Linux or Android program"),
    (b"BIK", "game video"),
    (b"RIFF", "media file"),
    (b"PK\x03\x04", "archive"),
    (b"7z\xbc\xaf", "archive"),
];
/// Guest device names such as D:\Dummy are game facts, not paths on anyone's computer. Removed from
/// a line (ignoring case) before the patterns are searched.
const ALLOWED_TEXT: &[&str] = &["d:\\dummy", "dame:\\", "game:\\", "update:\\"];
/// This file holds the patterns it searches for.
const SELF: &str = "xtask/src/check_commit.rs";

type Pattern = fn(&[char]) -> bool;
const PATTERNS: &[(Pattern, &str)] = &[
    (windows_path, "absolute Windows path"),
    (home_path, "home folder path"),
    (email, "e-mail address"),
    (github_token, "GitHub token"),
    (private_key, "private key"),
    (game_code, "translated game code"),
    (raw_bytes, "large block of raw bytes"),
];

pub fn main(arguments: &[String]) -> i32 {
    // Git runs from the top of the work tree: staged paths are relative to it.
    let arguments = match to_top(arguments) {
        Ok(arguments) => arguments,
        Err(error) => return finish(Err(error)),
    };
    let result = match arguments.as_slice() {
        [install] if install == "--install" => return finish(self::install().map(|()| None)),
        [message, path] if message == "--message" => check_message(Path::new(path)),
        [] => check_files(false),
        [all] if all == "--all" => check_files(true),
        _ => {
            print!("{USAGE}");
            return 2;
        }
    };
    finish(result.map(Some))
}

fn finish(result: Result<Option<Vec<String>>, String>) -> i32 {
    match result {
        Err(error) => {
            eprintln!("{error}");
            1
        }
        Ok(None) => 0,
        Ok(Some(problems)) => {
            for problem in &problems {
                eprintln!("BLOCKED {problem}");
            }
            if problems.is_empty() {
                println!("check_commit: ok");
            }
            i32::from(!problems.is_empty())
        }
    }
}

/// Moves to the top of the work tree, keeping a message file's path pointing at the same file.
fn to_top(arguments: &[String]) -> Result<Vec<String>, String> {
    let mut arguments = arguments.to_vec();
    if let [message, path] = arguments.as_mut_slice() {
        if message == "--message" {
            let here = std::env::current_dir().map_err(|e| e.to_string())?;
            *path = here.join(&*path).to_string_lossy().into_owned();
        }
    }
    let top = git(&["rev-parse", "--show-toplevel"])?;
    std::env::set_current_dir(top.trim()).map_err(|e| format!("{}: {e}", top.trim()))?;
    Ok(arguments)
}

fn git_bytes(arguments: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git").args(arguments).output().map_err(|e| format!("git: {e}"))?;
    if !output.status.success() {
        return Err(format!("git {} failed: {}", arguments.join(" "), String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(output.stdout)
}

fn git(arguments: &[&str]) -> Result<String, String> {
    git_bytes(arguments).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Lowercase forms of the private words.
fn private_words() -> Result<Vec<Vec<char>>, String> {
    local_list("private-words", "private word")
}

/// Lowercase lines of an untracked list in the repository's own .git (also from a worktree), which must exist.
fn local_list(name: &str, what: &str) -> Result<Vec<Vec<char>>, String> {
    let path = PathBuf::from(git(&["rev-parse", "--git-common-dir"])?.trim()).join(name);
    if !path.is_file() {
        return Err(format!("check_commit: .git/{name} is missing; add one {what} per line"));
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("check_commit: {e}"))?;
    let words: Vec<Vec<char>> =
        split_lines(&text).iter().map(|line| line.trim()).filter(|line| !line.is_empty()).map(lower).collect();
    if words.is_empty() {
        return Err(format!("check_commit: .git/{name} is empty"));
    }
    Ok(words)
}

fn check_text(text: &str, words: &[Vec<char>], place: &str, problems: &mut Vec<String>, skip_patterns: bool) {
    for (number, line) in split_lines(text).iter().enumerate() {
        let number = number + 1;
        if !skip_patterns {
            let cleaned = remove_allowed(line);
            for (pattern, name) in PATTERNS {
                if pattern(&cleaned) {
                    problems.push(format!("{place}:{number}: {name}"));
                }
            }
        }
        // The word itself is never printed.
        let line = lower(line);
        if words.iter().any(|word| has_word(&line, word)) {
            problems.push(format!("{place}:{number}: private word"));
        }
    }
}

fn check_file(path: &str, data: &[u8], words: &[Vec<char>], problems: &mut Vec<String>) {
    let parts: Vec<&str> = path.split('/').collect();
    let (name, folders) = parts.split_last().unwrap();
    let mut blocked: Vec<&str> =
        BLOCKED_PARTS.iter().copied().filter(|b| folders.iter().any(|part| part.to_lowercase() == *b)).collect();
    blocked.sort();
    if let Some(first) = blocked.first() {
        problems.push(format!("{path}: folder '{first}' must not be committed"));
    }
    if !ALLOWED_NAMES.contains(name) && !ALLOWED_SUFFIXES.contains(&suffix(name).to_lowercase().as_str()) {
        problems.push(format!("{path}: file type is not on the allowed list"));
    }
    if data.len() > MAX_BYTES {
        problems.push(format!("{path}: larger than {} KB", MAX_BYTES / 1024));
    }
    let head = &data[..data.len().min(512)];
    for (magic, kind) in BLOCKED_MAGIC {
        if data.starts_with(magic) && (magic.len() > 2 || head.contains(&0)) {
            problems.push(format!("{path}: {kind}"));
        }
    }
    if data.contains(&0) {
        problems.push(format!("{path}: binary file"));
        return;
    }
    check_text(path, words, path, problems, true);
    check_text(&String::from_utf8_lossy(data), words, path, problems, path == SELF);
}

fn check_files(everything: bool) -> Result<Vec<String>, String> {
    let words = private_words()?;
    let mut problems = Vec::new();
    let names = if everything {
        git(&["ls-files", "-z"])?
    } else {
        for kind in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
            let identity = Command::new("git")
                .args(["var", kind])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            if !noreply_identity(&identity) {
                problems.push(format!("{kind}: e-mail is not a GitHub no-reply address"));
            }
        }
        git(&["diff", "--cached", "--name-only", "--diff-filter=ACMRT", "-z"])?
    };
    // The staged rustfmt.toml, copied out so rustfmt can read it. Older branches have none and were never formatted.
    let rustfmt_config = if git(&["ls-files", "--", "rustfmt.toml"])?.trim().is_empty() {
        None
    } else {
        let config = git_bytes(&["show", ":rustfmt.toml"])?;
        let path = std::env::temp_dir().join(format!("grawbox-check-commit-{}.toml", std::process::id()));
        fs::write(&path, config).map_err(|e| format!("{}: {e}", path.display()))?;
        Some(TempFile(path))
    };
    for path in names.split('\0').filter(|p| !p.is_empty()) {
        let listing = git(&["ls-files", "-s", "--", path])?;
        let mode = listing.split(' ').next().unwrap_or("");
        if mode != "100644" && mode != "100755" {
            problems.push(format!("{path}: links and submodules are not allowed"));
            continue;
        }
        let data = git_bytes(&["show", &format!(":{path}")])?;
        check_file(path, &data, &words, &mut problems);
        if let (true, Some(config)) = (path.ends_with(".rs"), &rustfmt_config) {
            match edition(path).and_then(|edition| formatted(&data, &edition, &config.0)) {
                Ok(formatted) if formatted != data => problems.push(format!("{path}: not formatted; run cargo fmt")),
                Ok(_) => {}
                Err(error) => problems.push(format!("{path}: {error}")),
            }
        }
    }
    Ok(problems)
}

/// A file removed when it goes out of scope, early returns included.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The staged copy as rustfmt would write it, so unstaged edits neither hide nor cause a problem. The local rustfmt
/// should be the latest stable one, which CI uses.
fn formatted(data: &[u8], edition: &str, config: &Path) -> Result<Vec<u8>, String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("rustfmt")
        .args(["--edition", edition, "--emit", "stdout", "--config-path"])
        .arg(config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("rustfmt: {e} (rustup component add rustfmt)"))?;
    // rustfmt reads all of its input before writing, so this cannot fill both pipes at once. A rustfmt that stops
    // early closes its input; its own message then says more than the failed write.
    let written = child.stdin.take().unwrap().write_all(data);
    let output = child.wait_with_output().map_err(|e| format!("rustfmt: {e}"))?;
    if !output.status.success() {
        return Err(format!("rustfmt failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    written.map_err(|e| format!("rustfmt: {e}"))?;
    Ok(output.stdout)
}

/// The edition `cargo fmt` uses for `path`: from the staged Cargo.toml nearest above it (the workspace's when that
/// says `edition.workspace = true`), or 2015, Cargo's default, where none names one.
fn edition(path: &str) -> Result<String, String> {
    let mut folder = path;
    while let Some(at) = folder.rfind('/').or((!folder.is_empty()).then_some(0)) {
        folder = &folder[..at];
        let manifest_path = if folder.is_empty() { "Cargo.toml".to_string() } else { format!("{folder}/Cargo.toml") };
        if git(&["ls-files", "--", &manifest_path])?.trim().is_empty() {
            continue;
        }
        let manifest = git(&["show", &format!(":{manifest_path}")])?;
        return match manifest_value(&manifest, "edition") {
            Some(edition) => Ok(edition),
            None if manifest_value(&manifest, "edition.workspace").as_deref() == Some("true") => {
                manifest_value(&git(&["show", ":Cargo.toml"])?, "edition")
                    .ok_or_else(|| "Cargo.toml: workspace names no edition".to_string())
            }
            None => Ok("2015".into()),
        };
    }
    Ok("2015".into())
}

/// The value of the first `key = value` line in a manifest, without quotes or a trailing comment. The project's
/// manifests keep `edition` on a line of its own, so no TOML parser is needed.
fn manifest_value(manifest: &str, key: &str) -> Option<String> {
    split_lines(manifest).into_iter().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        let value = value.trim();
        Some(match value.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or_default().to_string(),
            None => value.split('#').next().unwrap_or_default().trim().to_string(),
        })
    })
}

fn check_message(path: &Path) -> Result<Vec<String>, String> {
    let words = private_words()?;
    let mut problems = Vec::new();
    let text = fs::read_to_string(path).map_err(|e| format!("check_commit: {e}"))?;
    let lines: Vec<&str> =
        split_lines(&text).into_iter().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).collect();
    if lines.len() != 1 {
        problems.push("message: must be one line".into());
    }
    if lines.first().is_some_and(|l| l.chars().count() > 72) {
        problems.push("message: longer than 72 characters".into());
    }
    let blocked = local_list("blocked-attribution", "phrase")?;
    let lowered = lower(&text);
    if blocked.iter().any(|phrase| lowered.windows(phrase.len()).any(|w| w == phrase.as_slice())) {
        problems.push("message: no attribution lines".into());
    }
    check_text(&lines.join("\n"), &words, "message", &mut problems, false);
    Ok(problems)
}

/// Writes the pre-commit and commit-msg hooks. Where a hook already in place hands over to
/// `<hook>.chained`, that file is written instead, so the hook in place keeps running.
fn install() -> Result<(), String> {
    let hooks = PathBuf::from(git(&["rev-parse", "--git-path", "hooks"])?.trim());
    fs::create_dir_all(&hooks).map_err(|e| e.to_string())?;
    for (hook, arguments) in [("pre-commit", ""), ("commit-msg", " --message \"$1\"")] {
        let chained = format!("{hook}.chained");
        let existing = fs::read_to_string(hooks.join(hook)).unwrap_or_default();
        let target = hooks.join(if existing.contains(&chained) { chained.as_str() } else { hook });
        // The hooks are shared by every worktree of the clone, including ones on older branches.
        let script = format!(
            "#!/bin/sh\n\
             if [ -f xtask/Cargo.toml ]; then exec cargo xtask check-commit{arguments}; fi\n\
             echo 'check-commit: this checkout predates cargo xtask; rebase on main' >&2\n\
             exit 1\n"
        );
        fs::write(&target, script).map_err(|e| format!("{}: {e}", target.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
    }
    println!("hooks installed");
    Ok(())
}

/// Lines, split at every line break Unicode defines (`\r\n` is one).
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let breaks = matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e');
        if breaks || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}') {
            lines.push(&text[start..at]);
            let mut end = at + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|&(_, n)| n == '\n') {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

fn lower(text: &str) -> Vec<char> {
    text.chars().map(fold).collect()
}

/// One character in lower case (its first lowercase character where that is several).
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// `word` in `line` (both lowercased) with no letter or digit right before or after it.
fn has_word(line: &[char], word: &[char]) -> bool {
    if word.is_empty() || word.len() > line.len() {
        return false;
    }
    (0..=line.len() - word.len()).any(|at| {
        line[at..at + word.len()] == *word
            && (at == 0 || !line[at - 1].is_ascii_alphanumeric())
            && line.get(at + word.len()).is_none_or(|c| !c.is_ascii_alphanumeric())
    })
}

/// The extension: from the last dot, ignoring leading dots (`.gitignore` has none).
fn suffix(name: &str) -> &str {
    let rest = name.trim_start_matches('.');
    match rest.rfind('.') {
        Some(at) => &rest[at..],
        None => "",
    }
}

/// `<...@users.noreply.github.com>` somewhere in a Git identity.
fn noreply_identity(identity: &str) -> bool {
    let suffix = "@users.noreply.github.com>";
    identity.match_indices('<').any(|(at, _)| {
        let rest = &identity[at + 1..];
        let Some(close) = rest.find('>') else { return false };
        let inside = &rest[..close + 1];
        // [^>]+ before the address: at least one character, and no '>' up to the closing one.
        inside.ends_with(suffix) && inside.len() > suffix.len()
    })
}

fn remove_allowed(line: &str) -> Vec<char> {
    let chars: Vec<char> = line.chars().collect();
    let allowed: Vec<Vec<char>> = ALLOWED_TEXT.iter().map(|t| t.chars().collect()).collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut at = 0;
    'next: while at < chars.len() {
        for text in &allowed {
            let end = at + text.len();
            if end <= chars.len() && chars[at..end].iter().zip(text).all(|(&c, &t)| c.to_ascii_lowercase() == t) {
                at = end;
                continue 'next;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A word boundary before `at`, where `line[at]` is a word character.
fn starts_word(line: &[char], at: usize) -> bool {
    at == 0 || !word_char(line[at - 1])
}

fn is_at(line: &[char], at: usize, text: &str) -> bool {
    (at..).zip(text.chars()).all(|(i, t)| line.get(i) == Some(&t))
}

/// How many characters from `at` on satisfy `test`.
fn run(line: &[char], at: usize, test: impl Fn(char) -> bool) -> usize {
    line.get(at..).map_or(0, |rest| rest.iter().take_while(|&&c| test(c)).count())
}

/// \b[A-Za-z]:[\\/][A-Za-z0-9_.$ -]
fn windows_path(line: &[char]) -> bool {
    (0..line.len()).any(|at| {
        line[at].is_ascii_alphabetic()
            && starts_word(line, at)
            && line.get(at + 1) == Some(&':')
            && matches!(line.get(at + 2), Some('\\' | '/'))
            && line.get(at + 3).is_some_and(|&c| c.is_ascii_alphanumeric() || "_.$ -".contains(c))
    })
}

/// A slash, `home` or `Users`, a slash and a name; the first slash not after a word character or a dot.
fn home_path(line: &[char]) -> bool {
    (0..line.len()).any(|at| {
        line[at] == '/'
            && (at == 0 || !(word_char(line[at - 1]) || line[at - 1] == '.'))
            && ["home", "Users"].iter().any(|folder| {
                let name = at + 2 + folder.len();
                is_at(line, at + 1, folder)
                    && line.get(name - 1) == Some(&'/')
                    && run(line, name, |c| c.is_ascii_alphanumeric() || "_.-".contains(c)) > 0
            })
    })
}

/// <name>@<label>.<letters or dots, two or more>, except GitHub no-reply addresses.
fn email(line: &[char]) -> bool {
    (1..line.len()).any(|at| {
        if line[at] != '@' || !(line[at - 1].is_ascii_alphanumeric() || "._%+-".contains(line[at - 1])) {
            return false;
        }
        if is_at(line, at + 1, "users.noreply.github.com") {
            return false;
        }
        let label = run(line, at + 1, |c| c.is_ascii_alphanumeric() || c == '-');
        let dot = at + 1 + label;
        label > 0 && line.get(dot) == Some(&'.') && run(line, dot + 1, |c| c.is_ascii_alphabetic() || c == '.') >= 2
    })
}

/// gh[pousr]_ and 20 or more letters or digits, or github_pat_ and 20 or more word characters.
fn github_token(line: &[char]) -> bool {
    (0..line.len()).any(|at| {
        if !starts_word(line, at) {
            return false;
        }
        let short = is_at(line, at, "gh")
            && line.get(at + 2).is_some_and(|c| "pousr".contains(*c))
            && line.get(at + 3) == Some(&'_')
            && run(line, at + 4, |c| c.is_ascii_alphanumeric()) >= 20;
        let long =
            is_at(line, at, "github_pat_") && run(line, at + 11, |c| c.is_ascii_alphanumeric() || c == '_') >= 20;
        short || long
    })
}

/// -----BEGIN [A-Z ]*PRIVATE KEY-----
fn private_key(line: &[char]) -> bool {
    let begin = "-----BEGIN ";
    (0..line.len()).any(|at| {
        if !is_at(line, at, begin) {
            return false;
        }
        let from = at + begin.len();
        let end = from + run(line, from, |c| c.is_ascii_uppercase() || c == ' ');
        let key: Vec<char> = "PRIVATE KEY".chars().collect();
        end >= from + key.len() && line[end - key.len()..end] == key[..] && is_at(line, end, "-----")
    })
}

/// \b(DEFINE_REX_FUNC|REX_LOAD_U32|REX_STORE_U32)\(
fn game_code(line: &[char]) -> bool {
    (0..line.len()).any(|at| {
        starts_word(line, at)
            && ["DEFINE_REX_FUNC(", "REX_LOAD_U32(", "REX_STORE_U32("].iter().any(|t| is_at(line, at, t))
    })
}

/// 64 of 0x<two hex digits>, each followed by a comma and any space.
fn raw_bytes(line: &[char]) -> bool {
    (0..line.len()).any(|start| {
        let mut at = start;
        for _ in 0..64 {
            let byte = is_at(line, at, "0x")
                && line.get(at + 2).is_some_and(|c| c.is_ascii_hexdigit())
                && line.get(at + 3).is_some_and(|c| c.is_ascii_hexdigit())
                && line.get(at + 4) == Some(&',');
            if !byte {
                return false;
            }
            at += 5;
            at += run(line, at, |c| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c));
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        let mut problems = Vec::new();
        check_text(text, &[lower("secretname")], "f", &mut problems, false);
        problems
    }

    #[test]
    fn patterns() {
        let hex = "0x00, ".repeat(64);
        // Folder names joined here so this file passes other checks.
        let (home, users) = (format!("in /{}/someone/x", "home"), format!("/{}/me", "Users"));
        let near = format!("x.git/{}/a and ~/home", "home");
        let cases = [
            ("see C:\\work\\x", "absolute Windows path"),
            ("(d:/games)", "absolute Windows path"),
            (home.as_str(), "home folder path"),
            (users.as_str(), "home folder path"),
            ("a@example.com", "e-mail address"),
            ("ghp_abcdefghijklmnopqrstuvwxyz", "GitHub token"),
            ("x github_pat_abcdefghij_klmnopqrstu", "GitHub token"),
            ("-----BEGIN RSA PRIVATE KEY-----", "private key"),
            ("DEFINE_REX_FUNC(sub_1)", "translated game code"),
            (hex.as_str(), "large block of raw bytes"),
            ("Hi SecretName.", "private word"),
        ];
        for (text, name) in cases {
            assert_eq!(found(text), [format!("f:1: {name}")], "{text}");
        }
        let fine = [
            "D:\\Dummy\\x and game:\\a and GAME:\\b and update:\\c",
            "https://x and C:// and a:b",
            near.as_str(),
            "1+noreply@users.noreply.github.com",
            "a@b.c",
            "ghp_short",
            "XDEFINE_REX_FUNC(a)",
            "secretnames and secretname1",
            "-----BEGIN PUBLIC KEY-----",
        ];
        for text in fine {
            assert!(found(text).is_empty(), "{text}: {:?}", found(text));
        }
        assert!(found(&"0x00, ".repeat(63)).is_empty());
    }

    #[test]
    fn manifest_values() {
        let manifest = "[package]\nname = \"x\"\nedition = \"2021\" # comment\n";
        assert_eq!(manifest_value(manifest, "edition").as_deref(), Some("2021"));
        assert_eq!(manifest_value("edition.workspace = true # x\n", "edition.workspace").as_deref(), Some("true"));
        assert_eq!(manifest_value("edition.workspace = true\n", "edition"), None);
        assert_eq!(manifest_value("[workspace]\nmembers = []\n", "edition"), None);
    }

    #[test]
    fn lines_and_names() {
        assert_eq!(split_lines("a\r\nb\rc\n\nd\n"), ["a", "b", "c", "", "d"]);
        assert_eq!(suffix("a.b.RS"), ".RS");
        assert_eq!(suffix(".gitignore"), "");
        assert_eq!(suffix("..x.toml"), ".toml");
        assert_eq!(suffix("Makefile"), "");
        assert!(noreply_identity("A <1+a@users.noreply.github.com> 1 +0000"));
        assert!(!noreply_identity("A <a@example.com> 1 +0000"));
        assert!(!noreply_identity("A <@users.noreply.github.com> 1 +0000"));
    }
}
