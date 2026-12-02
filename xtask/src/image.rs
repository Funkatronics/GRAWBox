//! The strings of a game's loaded image (dumped with `cargo xtask live peek --out`) by guest address.
//! The image holds game content: keep what this prints in untracked folders.

use std::fs;

use crate::live::number;
use crate::pattern::Pattern;

const STRINGS_USAGE: &str = "\
List the strings of a dumped image with their guest addresses: printable runs ended by a zero.
A string cut short by any other byte is left out, with the rest up to the next zero.

    cargo xtask image-strings <image> [--base 0x82000000] [--min 5] [--pattern <regex>]
";

/// Runs of printable ASCII (tabs and line ends too) of at least `min` bytes, ended by a zero or the
/// end, with their offsets.
pub fn strings(image: &[u8], min: usize) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut start = None;
    // A run cut by a byte that is neither printable nor zero is broken: nothing counts until the
    // next zero, so its printable rest is not a string of its own. Such a byte before a run (a
    // length, say) is fine.
    let mut broken = false;
    for (i, &b) in image.iter().chain(std::iter::once(&0)).enumerate() {
        let printable = (0x20..0x7F).contains(&b) || matches!(b, b'\t' | b'\n' | b'\r');
        if b == 0 {
            if let Some(s) = start.take() {
                if !broken && i - s >= min {
                    found.push((s, String::from_utf8_lossy(&image[s..i]).into_owned()));
                }
            }
            broken = false;
        } else if !printable {
            // Only a run long enough to be a string is broken; a few printable bytes before a
            // length or flag byte are not, and the string after it still counts.
            if start.take().is_some_and(|s| i - s >= min) {
                broken = true;
            }
        } else if start.is_none() && !broken {
            start = Some(i);
        }
    }
    found
}

pub fn strings_main(arguments: &[String]) -> i32 {
    if arguments.iter().any(|a| a == "-h" || a == "--help") {
        print!("{STRINGS_USAGE}");
        return 0;
    }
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
        if base.checked_add(image.len() as u64).is_none_or(|end| end > 0x1_0000_0000) {
            return Err("--base plus the image's length passes the end of guest memory".into());
        }
        for (offset, text) in strings(&image, min) {
            if pattern.as_ref().is_none_or(|p| p.is_match(&text)) {
                println!("0x{:08X} {}", base + offset as u64, text.escape_debug());
            }
        }
        Ok(())
    };
    finish(run(), STRINGS_USAGE)
}

fn finish(result: Result<(), String>, usage: &str) -> i32 {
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
        assert_eq!(strings(b"\x01load %s\n\0", 5), [(1, "load %s\n".into())]);
        // A string cut by a stray byte is skipped whole, not listed from the middle.
        assert_eq!(strings(b"abcdefg\x80hijkl\0mnopq\0", 5), [(14, "mnopq".into())]);
        // A short run before a length or flag byte is not a string: the one after it counts.
        assert_eq!(strings(b"\0A\x07hello world\0", 5), [(3, "hello world".into())]);
        assert_eq!(strings(b"abc\x80defgh\0", 5), [(4, "defgh".into())]);
    }
}
