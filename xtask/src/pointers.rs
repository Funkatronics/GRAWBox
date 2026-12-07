//! Pointer paths into the game's memory: `[[0x82653E40]+0x10]+0x1DC` reads the big-endian word at
//! 0x82653E40, adds 0x10, reads the word there, and adds 0x1DC. A heap object moves between runs
//! and sometimes within one; a path from the program's fixed data finds it each time. The search
//! goes backwards from an address: words that point a little before it, then words that point a
//! little before those, until one lies in the program's image.

use std::collections::HashMap;

/// The guest range of the program's image (code and data), where a path may start: the SDK's XEX
/// pages, 0x80000000 to 0x8FFFFFFF (memory.cpp's map), whatever the image's size (GRAW 2's may
/// pass 16 MB). Its 0x90000000 mirror is left out of the scan (live.rs, pointers).
pub const IMAGE: (u32, u32) = (0x8000_0000, 0x9000_0000);

/// Evaluates a path, reading guest words with `read`.
pub fn resolve(text: &str, read: &dyn Fn(u32) -> Option<u32>) -> Result<u32, String> {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut at = 0;
    let value = expression(&chars, &mut at, read)?;
    if at != chars.len() {
        return Err(format!("{text}: unexpected {}", chars[at..].iter().collect::<String>()));
    }
    Ok(value)
}

fn expression(chars: &[char], at: &mut usize, read: &dyn Fn(u32) -> Option<u32>) -> Result<u32, String> {
    let mut value = term(chars, at, read)?;
    while *at < chars.len() && (chars[*at] == '+' || chars[*at] == '-') {
        let minus = chars[*at] == '-';
        *at += 1;
        let n = term(chars, at, read)?;
        // Out of the 32-bit guest space is an error, not a wrapped (and unasked for) address.
        value = if minus { value.checked_sub(n) } else { value.checked_add(n) }
            .ok_or("the address runs out of guest memory (below 0 or past 0xFFFFFFFF)")?;
    }
    Ok(value)
}

fn term(chars: &[char], at: &mut usize, read: &dyn Fn(u32) -> Option<u32>) -> Result<u32, String> {
    if chars.get(*at) == Some(&'[') {
        *at += 1;
        let address = expression(chars, at, read)?;
        if chars.get(*at) != Some(&']') {
            return Err("a [ without its ]".into());
        }
        *at += 1;
        return read(address).ok_or(format!("0x{address:08X} is not readable"));
    }
    let start = *at;
    while *at < chars.len() && (chars[*at].is_ascii_alphanumeric()) {
        *at += 1;
    }
    let word: String = chars[start..*at].iter().collect();
    let parsed = match word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => word.parse(),
    };
    parsed.map_err(|_| format!("{word:?} is not a number (decimal, or hex with 0x)"))
}

/// One step of a path: the word at `holder` points `offset` bytes before the next address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub holder: u32,
    pub offset: u32,
}

/// Calls its argument with (address, word) for every readable guest word.
pub type EachWord<'a> = dyn FnMut(&mut dyn FnMut(u32, u32)) + 'a;
/// One holders() pass for some targets.
pub type Pass<'a> = dyn FnMut(&[u32]) -> HashMap<u32, Vec<Link>> + 'a;

/// The holders of pointers to just before the targets, from one pass over all words:
/// `each_word(f)` calls f(address, word) for every readable word. For each target, the words w
/// with target - max_offset <= w <= target count, at most `per_target` of them.
pub fn holders(
    targets: &[u32],
    max_offset: u32,
    per_target: usize,
    each_word: &mut EachWord,
) -> HashMap<u32, Vec<Link>> {
    let mut sorted: Vec<u32> = targets.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut found: HashMap<u32, Vec<Link>> = HashMap::new();
    each_word(&mut |address, word| {
        // Real pointers to objects are 4-byte aligned; other words only make chance paths.
        if word % 4 != 0 || word == 0 {
            return;
        }
        // The targets at or above the word and within max_offset of it.
        let first = sorted.partition_point(|&t| t < word);
        for &t in &sorted[first..] {
            if t - word > max_offset {
                break;
            }
            let list = found.entry(t).or_default();
            let link = Link { holder: address, offset: t - word };
            // Image holders are kept past the limit: a path starts there. Of the others, the
            // per_target nearest (smallest offset), not the first met in address order: a target
            // held by many words far below it keeps the one at offset 0 found late.
            if (IMAGE.0..IMAGE.1).contains(&address) {
                list.push(link);
                continue;
            }
            let others = list.iter().filter(|l| !(IMAGE.0..IMAGE.1).contains(&l.holder)).count();
            if others < per_target {
                list.push(link);
            } else if let Some(far) = list
                .iter_mut()
                .filter(|l| !(IMAGE.0..IMAGE.1).contains(&l.holder))
                .max_by_key(|l| l.offset)
                .filter(|l| l.offset > link.offset)
            {
                *far = link;
            }
        }
    });
    found
}

/// Paths to `target` of up to `depth` links that start in the image but not in `code` (whose words
/// only look like pointers), shortest first, each as
/// "[[0x82..]+0x..]+0x..". `pass` runs one holders() pass for the given targets.
pub fn search(target: u32, depth: usize, code: (u32, u32), pass: &mut Pass) -> Vec<String> {
    // For each address reached, the link to the next address towards the target.
    let mut next: HashMap<u32, (u32, u32)> = HashMap::new(); // holder -> (address it leads to, offset)
    let mut frontier = vec![target];
    let mut paths = Vec::new();
    for _ in 0..depth {
        if frontier.is_empty() {
            break;
        }
        let found = pass(&frontier);
        let mut new_frontier = Vec::new();
        for (to, links) in found {
            for link in links {
                if next.contains_key(&link.holder) || link.holder == target || (code.0..code.1).contains(&link.holder) {
                    continue;
                }
                next.insert(link.holder, (to, link.offset));
                if (IMAGE.0..IMAGE.1).contains(&link.holder) {
                    paths.push(describe(link.holder, target, &next));
                } else {
                    new_frontier.push((link.offset, link.holder));
                }
            }
        }
        // The search grows fast: keep the holders nearest their targets (smallest offsets).
        new_frontier.sort_unstable();
        new_frontier.truncate(4096);
        frontier = new_frontier.into_iter().map(|(_, holder)| holder).collect();
    }
    paths
}

/// "[[holder]+a]+b" from a holder in the image down to the target.
fn describe(holder: u32, target: u32, next: &HashMap<u32, (u32, u32)>) -> String {
    let mut text = format!("0x{holder:08X}");
    let mut at = holder;
    while at != target {
        let Some(&(to, offset)) = next.get(&at) else { break };
        text = format!("[{text}]+0x{offset:X}");
        at = to;
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> HashMap<u32, u32> {
        // 0x82000010 -> 0x40000000; 0x40000020 -> 0x50000100; the target is 0x50000110.
        HashMap::from([(0x8200_0010, 0x4000_0000), (0x4000_0020, 0x5000_0100), (0x4100_0000, 0x7777)])
    }

    #[test]
    fn resolves_paths() {
        let m = memory();
        let read = |a: u32| m.get(&a).copied();
        assert_eq!(resolve("[[0x82000010]+0x20]+0x10", &read), Ok(0x5000_0110));
        assert_eq!(resolve("0x10 + 16 - 0x4", &read), Ok(0x1C));
        assert!(resolve("[0x1234]", &read).is_err());
        assert!(resolve("[0x82000010", &read).is_err());
        assert!(resolve("0x10 junk", &read).is_err());
        assert!(resolve("0xFFFFFFF0+0x20", &read).is_err());
        assert!(resolve("0x10-0x20", &read).is_err());
    }

    #[test]
    fn finds_a_path_back_to_the_image() {
        let m = memory();
        let mut pass = |targets: &[u32]| {
            holders(targets, 0x400, 8, &mut |f| {
                for (&a, &w) in &m {
                    f(a, w);
                }
            })
        };
        let paths = search(0x5000_0110, 3, (0x820C_0000, 0x8210_0000), &mut pass);
        assert_eq!(paths, ["[[0x82000010]+0x20]+0x10"]);
        let m2 = memory();
        let read = |a: u32| m2.get(&a).copied();
        assert_eq!(resolve(&paths[0], &read), Ok(0x5000_0110));
    }

    #[test]
    fn keeps_the_nearest_holders() {
        // Three far holders met first, the one at offset 0 last; room for 2: the nearest two kept.
        let words = [
            (0x4000_0000, 0x5000_0000),
            (0x4000_0004, 0x5000_0010),
            (0x4000_0008, 0x5000_0020),
            (0x7000_0000, 0x5000_0100),
        ];
        let found = holders(&[0x5000_0100], 0x400, 2, &mut |f| {
            for &(a, w) in &words {
                f(a, w);
            }
        });
        let mut kept: Vec<(u32, u32)> = found[&0x5000_0100].iter().map(|l| (l.holder, l.offset)).collect();
        kept.sort_unstable();
        assert_eq!(kept, [(0x4000_0008, 0xE0), (0x7000_0000, 0)]);
    }
}
