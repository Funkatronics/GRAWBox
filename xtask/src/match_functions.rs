//! Finds functions of one generated program in another by their instruction shape.
//!
//! Each function is reduced to its instruction sequence with branch targets and address halves
//! removed. Exact matches are listed first, then the closest ones by shared runs of four opcodes.
//! Reads only locally generated code, which stays untracked.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

const USAGE: &str = "\
Find functions of one generated program in another by their instruction shape.

    cargo xtask match-functions <generated A> <generated B> <address in A> [...]

Each function is reduced to its instruction sequence with branch targets and address halves removed.
Exact matches are listed first, then the closest ones by shared runs of four opcodes. Reads only
locally generated code, which stays untracked.
";

/// Functions in the order they first appear, each a list of (opcode, operands).
struct Program {
    names: Vec<String>,
    bodies: Vec<Vec<(String, String)>>,
    index: HashMap<String, usize>,
}

impl Program {
    fn get(&self, name: &str) -> Option<&Vec<(String, String)>> {
        self.index.get(name).map(|&i| &self.bodies[i])
    }
}

pub fn main(arguments: &[String]) -> i32 {
    if arguments.len() < 3 {
        eprint!("{USAGE}");
        return 1;
    }
    let (a, b) = match (load(&arguments[0]), load(&arguments[1])) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let mut exact: HashMap<Vec<String>, Vec<&str>> = HashMap::new();
    let mut loose: HashMap<Vec<String>, Vec<&str>> = HashMap::new();
    let mut grams = Vec::new();
    for (name, body) in b.names.iter().zip(&b.bodies) {
        exact.entry(shape(body, true)).or_default().push(name);
        loose.entry(shape(body, false)).or_default().push(name);
        grams.push(four_grams(body));
    }
    for address in &arguments[2..] {
        let name = format!("sub_{}", address.to_uppercase().replace("0X", ""));
        let Some(body) = a.get(&name) else {
            println!("{address} not in A");
            continue;
        };
        let none = Vec::new();
        let e = exact.get(&shape(body, true)).unwrap_or(&none);
        let l = loose.get(&shape(body, false)).unwrap_or(&none);
        let mut text = format!("{name} ({} insns): exact={} shape={}", body.len(), first_four(e), first_four(l));
        if e.is_empty() && l.is_empty() {
            let mine = four_grams(body);
            let mut scored: Vec<(f64, &str, usize)> = Vec::new();
            for ((other, other_body), g) in b.names.iter().zip(&b.bodies).zip(&grams) {
                let ratio = (other_body.len() + 1) as f64 / (body.len() + 1) as f64;
                if 0.5 < ratio && ratio < 2.0 && !mine.is_empty() && !g.is_empty() {
                    let shared = mine.intersection(g).count();
                    let all = mine.len() + g.len() - shared;
                    scored.push((shared as f64 / all as f64, other, other_body.len()));
                }
            }
            // Best first; ties by name, then length, both descending.
            scored.sort_by(|x, y| y.partial_cmp(x).unwrap());
            let close: Vec<String> = scored.iter().take(3).map(|(r, o, n)| format!("{o} {r:.2} ({n})")).collect();
            text += &format!(" close={}", close.join(", "));
        }
        println!("{text}");
    }
    0
}

fn first_four(names: &[&str]) -> String {
    if names.is_empty() {
        "-".into()
    } else {
        names[..names.len().min(4)].join(",")
    }
}

fn four_grams(body: &[(String, String)]) -> HashSet<[&str; 4]> {
    body.windows(4).map(|w| [&*w[0].0, &*w[1].0, &*w[2].0, &*w[3].0]).collect()
}

/// The functions of every `*recomp*.cpp` in `folder`, read in name order.
fn load(folder: &str) -> Result<Program, String> {
    let mut paths: Vec<String> = Vec::new();
    // A folder that cannot be read has no files, as with a glob.
    if let Ok(entries) = fs::read_dir(folder) {
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let lowered = file.to_lowercase();
            let matches = !file.starts_with('.')
                && lowered.ends_with(".cpp")
                && lowered[..lowered.len() - 4].contains("recomp");
            if matches && entry.file_type().is_ok_and(|t| t.is_file()) {
                paths.push(format!("{folder}/{file}"));
            }
        }
    }
    paths.sort();
    let mut program = Program { names: Vec::new(), bodies: Vec::new(), index: HashMap::new() };
    let mut current: Option<usize> = None;
    for path in &paths {
        let bytes = fs::read(Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
        let text = String::from_utf8_lossy(&bytes);
        for line in text.split('\n').flat_map(|l| l.split('\r')) {
            if let Some(name) = function_name(line) {
                // A name seen again starts over in its first place.
                let i = match program.index.get(name) {
                    Some(&i) => {
                        program.bodies[i] = Vec::new();
                        i
                    }
                    None => {
                        program.names.push(name.to_string());
                        program.bodies.push(Vec::new());
                        program.index.insert(name.to_string(), program.bodies.len() - 1);
                        program.bodies.len() - 1
                    }
                };
                current = Some(i);
            } else if let Some(i) = current {
                if let Some(instruction) = instruction(line) {
                    program.bodies[i].push(instruction);
                }
            }
        }
    }
    Ok(program)
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The macro that starts each function: its name and an opening parenthesis.
const FUNC: &str = concat!("DEFINE_REX_FUNC", "(");

/// The function's name, where `line` starts one (the macro, the name, a closing parenthesis).
fn function_name(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(FUNC)?;
    let end = rest.find(|c: char| !word_char(c)).unwrap_or(rest.len());
    (end > 0 && rest[end..].starts_with(')')).then(|| &rest[..end])
}

/// `// <opcode> <operands>` after any leading space; the opcode starts with a lowercase letter.
fn instruction(line: &str) -> Option<(String, String)> {
    let rest = line.trim_start_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c));
    let rest = rest.strip_prefix("// ")?;
    if !rest.starts_with(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    let end = rest.find(|c: char| !(word_char(c) || c == '.')).unwrap_or(rest.len());
    let operands = &rest[end..];
    let operands = operands.strip_prefix(' ').unwrap_or(operands);
    Some((rest[..end].to_string(), operands.trim().to_string()))
}

/// The body with branch targets made `T`, and offsets made `N` (always for `lis`, all of them
/// when `offsets` is false).
fn shape(body: &[(String, String)], offsets: bool) -> Vec<String> {
    body.iter()
        .map(|(op, args)| {
            let args = if is_branch(op) && args.contains("0x") {
                replace_hex(args)
            } else if op == "lis" || !offsets {
                replace_offsets(args)
            } else {
                args.clone()
            };
            format!("{op} {args}")
        })
        .collect()
}

/// b[a-z]*[.+-]?
fn is_branch(op: &str) -> bool {
    let Some(rest) = op.strip_prefix('b') else { return false };
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_lowercase());
    rest.is_empty() || (rest.len() == 1 && ".+-".contains(rest))
}

/// Each 0x[0-9a-f]+ made T.
fn replace_hex(args: &str) -> String {
    let chars: Vec<char> = args.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let digits = chars[at..].iter().skip(2).take_while(|c| c.is_ascii_digit() || ('a'..='f').contains(c)).count();
        if chars[at] == '0' && chars.get(at + 1) == Some(&'x') && digits > 0 {
            out.push('T');
            at += 2 + digits;
        } else {
            out.push(chars[at]);
            at += 1;
        }
    }
    out
}

/// Each -?\d+ that is followed by '(' or ends the operands made N.
fn replace_offsets(args: &str) -> String {
    let chars: Vec<char> = args.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let sign = usize::from(chars[at] == '-');
        let digits = chars[at + sign..].iter().take_while(|c| c.is_ascii_digit()).count();
        let end = at + sign + digits;
        if digits > 0 && (end == chars.len() || chars[end] == '(') {
            out.push('N');
            at = end;
        } else {
            out.push(chars[at]);
            at += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        assert_eq!(function_name(&format!("{FUNC}sub_82001000) {{")), Some("sub_82001000"));
        assert_eq!(function_name(&format!(" {FUNC}sub_1)")), None);
        assert_eq!(function_name(&format!("{FUNC}sub_1 )")), None);
        assert_eq!(instruction("\t// lwz r3,8(r31)"), Some(("lwz".into(), "r3,8(r31)".into())));
        assert_eq!(instruction("  // bne cr6,0x82001010 "), Some(("bne".into(), "cr6,0x82001010".into())));
        assert_eq!(instruction("// stw.x  r1"), Some(("stw.x".into(), "r1".into())));
        assert_eq!(instruction("// Not code"), None);
        assert_eq!(instruction("//lwz r3"), None);
    }

    #[test]
    fn shapes() {
        assert!(is_branch("b") && is_branch("bne+") && is_branch("blr") && is_branch("bdnz."));
        assert!(!is_branch("addi") && !is_branch("bne++") && !is_branch("b1"));
        assert_eq!(replace_hex("cr6,0x8200aB10 0x"), "cr6,TB10 0x");
        assert_eq!(replace_offsets("r3,-16(r1)"), "r3,N(r1)");
        assert_eq!(replace_offsets("r11,-32126"), "r11,N");
        assert_eq!(replace_offsets("r3,r4,12"), "r3,r4,N");
        assert_eq!(replace_offsets("r12,r1"), "r12,rN");
        assert_eq!(replace_offsets("r12,cr1,x"), "r12,cr1,x");
        assert_eq!(replace_offsets("12x 3"), "12x N");
    }
}
