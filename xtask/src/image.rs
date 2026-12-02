//! The strings of a game's loaded image (dumped with `cargo xtask live peek --out`) by guest address.
//! The image holds game content: keep what this prints in untracked folders.

use std::fs;

use crate::pattern::Pattern;

const STRINGS_USAGE: &str = "\
List the strings of a dumped image with their guest addresses.

    cargo xtask image-strings <image> [--base 0x82000000] [--min 5] [--pattern <regex>]
";


fn number(text: &str) -> Result<u64, String> {
    let t = text.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => t.parse(),
    }
    .map_err(|_| format!("{text} is not a number"))
}

/// Runs of printable ASCII of at least `min` bytes, ended by a zero or the end, with their offsets.
pub fn strings(image: &[u8], min: usize) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut start = None;
    for (i, &b) in image.iter().chain(std::iter::once(&0)).enumerate() {
        let printable = (0x20..0x7F).contains(&b) || b == b'\t';
        match (printable, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= min && b == 0 {
                    found.push((s, String::from_utf8_lossy(&image[s..i]).into_owned()));
                }
                start = None;
            }
            _ => {}
        }
    }
    found
}

pub fn strings_main(arguments: &[String]) -> i32 {
    let run = || -> Result<(), String> {
        let mut path = None;
        let (mut base, mut min, mut pattern) = (0x8200_0000u64, 5usize, None);
        let mut it = arguments.iter();
        while let Some(a) = it.next() {
            let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
            match a.as_str() {
                "--base" => base = number(&value()?)?,
                "--min" => min = number(&value()?)? as usize,
                "--pattern" => pattern = Some(Pattern::new(&value()?).map_err(|e| format!("bad --pattern: {e}"))?),
                _ if path.is_none() && !a.starts_with('-') => path = Some(a.clone()),
                _ => return Err(format!("unknown argument {a}")),
            }
        }
        let path = path.ok_or("no image given")?;
        let image = fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
        for (offset, text) in strings(&image, min) {
            if pattern.as_ref().is_none_or(|p| p.is_match(&text)) {
                println!("{:08X} {text}", base + offset as u64);
            }
        }
        Ok(())
    };
    finish(run(), STRINGS_USAGE, arguments)
}

fn finish(result: Result<(), String>, usage: &str, arguments: &[String]) -> i32 {
    if arguments.iter().any(|a| a == "-h" || a == "--help") {
        print!("{usage}");
        return 0;
    }
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprint!("error: {e}\n\n{usage}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_strings() {
        let image = b"\x01abcdef\0xy\0hello world\0\x02\x03abcde";
        let found = strings(image, 5);
        assert_eq!(found, [(1, "abcdef".into()), (11, "hello world".into()), (25, "abcde".into())]);
    }
}
