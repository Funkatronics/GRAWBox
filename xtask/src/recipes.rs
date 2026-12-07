//! Makes a recipe file from the native renderer's pipeline stores.
//!
//! The stores (cache-native/graw-native/pipelines.bin from playtests) are merged into their
//! pipeline records only, without the shaders and without duplicates. A recipe names its shaders
//! by hash, so the file holds no game code (patch records hold only changed bits, below); the
//! shaders come from the player's own files at start-up (native/src/disc_shaders.h). Format:
//! native/src/pipeline_store.cpp.
//!
//! With --shaders (the game's NewYetiShadersX360.sdf), also patched shader records ('V'): a drawn
//! shader is often a disc one with some fetch instruction fields set when bound (vertex fetches for
//! the vertex layout, texture fetch fields in pixel shaders), so the record names the disc entry
//! (its index in the file) and, per differing dword, the XOR of the drawn and the disc dword: only
//! the bits of the fields the SDK set (layout and binding values), never the instruction itself,
//! which comes from the player's own file. The game rebuilds the drawn shader, checked against its
//! hash, for a complete pipeline. Shaders on the disc as drawn need no record.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;

const USAGE: &str = "\
Make a recipe file from the native renderer's pipeline stores.

    cargo xtask make-recipes --out <grawbox-recipes.bin> [--shaders <NewYetiShadersX360.sdf>]
                             <pipelines.bin>...

Merges the stores' pipeline records, without shaders or duplicates. With --shaders, drawn shaders
that differ from a disc shader of the same length in 1 to 32 dwords become patch records: the disc
entry's index and the XOR of each changed dword, never the instructions themselves.
";

/// Most differing dwords a drawn shader may have from its disc entry to be stored as a patch.
const MAX_DIFF: usize = 32;

fn be(d: &[u8], p: usize) -> u32 {
    u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

fn le(d: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

/// The .sdf's shaders of one type by entry index, as big-endian bytes (disc_shaders.cpp's layout).
fn disc(sdf: &[u8], pixel: bool) -> BTreeMap<u32, Vec<u8>> {
    let mut result = BTreeMap::new();
    if sdf.len() < 24 || &sdf[0..4] != b"SDFX" {
        return result;
    }
    let count = be(sdf, 0x10);
    let len = sdf.len() as u64;
    let mut pos: u64 = 0x18;
    let mut i = 0u32;
    while i < count && pos + 12 <= len {
        let entry = i;
        i += 1;
        let size = be(sdf, pos as usize + 4) as u64;
        let at = pos + 12;
        pos = at + size;
        if pos > len || size < 28 {
            continue;
        }
        let at = at as usize;
        let magic = be(sdf, at);
        if ((magic & 1) == 0) != pixel {
            continue;
        }
        let mut offset = be(sdf, at + 4) as u64;
        let mut bytes = be(sdf, at + 8) as u64;
        if magic & !1 == 0x102A_1100 {
            let record = be(sdf, at + 24) as u64;
            if record > size - 8 {
                continue;
            }
            offset += be(sdf, at + record as usize) as u64;
            bytes = be(sdf, at + record as usize + 4) as u64;
        } else if magic & !1 != 0x102A_0E00 {
            continue;
        }
        if bytes == 0 || bytes % 4 != 0 || offset + bytes > size {
            continue;
        }
        let start = at + offset as usize;
        result.insert(entry, sdf[start..start + bytes as usize].to_vec());
    }
    result
}

/// A V record per drawn shader that pairs with a disc one of the same type and length (the fewest
/// differing dwords, 1 to MAX_DIFF; the lowest entry on a tie): tag, hash, entry index, count, then
/// (dword index, the changed bits as drawn XOR disc in guest byte order). Returns the records, how
/// many shaders were paired and the dwords they changed.
fn patches(drawn: &[(u64, Vec<u8>)], disc: &BTreeMap<u32, Vec<u8>>) -> (Vec<u8>, usize, usize) {
    let mut out = Vec::new();
    let (mut paired, mut dwords) = (0, 0);
    for (hash, code) in drawn {
        let mut best: Option<u32> = None;
        let mut best_diff = usize::MAX;
        for (&index, src) in disc {
            if src.len() != code.len() {
                continue;
            }
            let mut diff = 0;
            for k in (0..code.len()).step_by(4) {
                if diff >= best_diff {
                    break;
                }
                if code[k..k + 4] != src[k..k + 4] {
                    diff += 1;
                }
            }
            if diff < best_diff {
                best_diff = diff;
                best = Some(index);
            }
        }
        let Some(best) = best else { continue };
        if best_diff == 0 || best_diff > MAX_DIFF {
            continue; // 0: on the disc as drawn
        }
        let src = &disc[&best];
        out.extend_from_slice(&(b'V' as u32).to_le_bytes());
        out.extend_from_slice(&hash.to_le_bytes());
        out.extend_from_slice(&best.to_le_bytes());
        out.extend_from_slice(&(best_diff as u32).to_le_bytes());
        for k in (0..code.len()).step_by(4) {
            if code[k..k + 4] == src[k..k + 4] {
                continue;
            }
            out.extend_from_slice(&((k / 4) as u32).to_le_bytes());
            for b in 0..4 {
                out.push(code[k + b] ^ src[k + b]);
            }
        }
        paired += 1;
        dwords += best_diff;
    }
    (out, paired, dwords)
}

/// Drawn shaders by type (xenos::ShaderType: 0 vertex, 1 pixel) in the order first seen.
#[derive(Default)]
struct Drawn {
    list: [Vec<(u64, Vec<u8>)>; 2],
    seen: [HashSet<u64>; 2],
}

struct Merged {
    header: Vec<u8>,
    records: Vec<u8>,
    count: usize,
    drawn: Drawn,
}

fn merge(stores: &[(String, Vec<u8>)]) -> Result<Merged, String> {
    let mut header: Option<Vec<u8>> = None;
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut records = Vec::new();
    let mut count = 0;
    let mut drawn = Drawn::default();
    for (name, data) in stores {
        if data.len() < 16 || &data[0..4] != b"P4PS" {
            return Err(format!("{name} is not a pipeline store"));
        }
        let key_size = le(data, 8) as usize;
        match &header {
            None => header = Some(data[0..16].to_vec()),
            Some(h) if h[4..16] != data[4..16] => {
                return Err(format!("{name} has another format, key size or key version than the first store"));
            }
            Some(_) => {}
        }
        let mut pos = 16;
        while pos + 4 <= data.len() {
            let tag = le(data, pos);
            if tag == b'S' as u32 {
                if pos + 20 > data.len() {
                    break;
                }
                let kind = le(data, pos + 4);
                let hash = u64::from_le_bytes(data[pos + 8..pos + 16].try_into().unwrap());
                let bytes = 4 * le(data, pos + 16) as usize;
                if pos + 20 + bytes > data.len() {
                    break;
                }
                if kind <= 1 && drawn.seen[kind as usize].insert(hash) {
                    drawn.list[kind as usize].push((hash, data[pos + 20..pos + 20 + bytes].to_vec()));
                }
                pos += 20 + bytes;
            } else if tag == b'P' as u32 {
                let size = 4 + 32 + key_size;
                if pos + size > data.len() {
                    break;
                }
                let record = &data[pos..pos + size];
                if seen.insert(record.to_vec()) {
                    records.extend_from_slice(record);
                    count += 1;
                }
                pos += size;
            } else {
                break;
            }
        }
    }
    let header = header.ok_or("no stores given")?;
    Ok(Merged { header, records, count, drawn })
}

pub fn main(arguments: &[String]) -> i32 {
    let mut out: Option<PathBuf> = None;
    let mut shaders: Option<PathBuf> = None;
    let mut stores = Vec::new();
    let mut it = arguments.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = it.next().map(PathBuf::from),
            "--shaders" => shaders = it.next().map(PathBuf::from),
            "-h" | "--help" => {
                print!("{USAGE}");
                return 0;
            }
            _ if a.starts_with('-') => {
                eprint!("error: unknown argument {a}\n\n{USAGE}");
                return 2;
            }
            _ => stores.push(a.clone()),
        }
    }
    let Some(out) = out.filter(|_| !stores.is_empty()) else {
        eprint!("{USAGE}");
        return 2;
    };
    match run(&out, shaders.as_deref(), &stores) {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

fn run(out: &std::path::Path, shaders: Option<&std::path::Path>, stores: &[String]) -> Result<String, String> {
    let mut loaded = Vec::new();
    for store in stores {
        loaded.push((store.clone(), fs::read(store).map_err(|e| format!("{store}: {e}"))?));
    }
    let mut merged = merge(&loaded)?;
    let mut note = String::new();
    if let Some(path) = shaders {
        let sdf = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        for (kind, name) in [(0, "vertex"), (1, "pixel")] {
            let (records, paired, dwords) = patches(&merged.drawn.list[kind], &disc(&sdf, kind == 1));
            merged.records.extend_from_slice(&records);
            note +=
                &format!(", {paired} of {} {name} shaders as patches ({dwords} dwords)", merged.drawn.list[kind].len());
        }
    }
    let mut file = merged.header.clone();
    file.extend_from_slice(&merged.records);
    fs::write(out, file).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(format!("make-recipes: {} recipes from {} store(s){note} in {}", merged.count, stores.len(), out.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(key_size: u32, body: &[u8]) -> Vec<u8> {
        let mut d = b"P4PS".to_vec();
        d.extend_from_slice(&1u32.to_le_bytes());
        d.extend_from_slice(&key_size.to_le_bytes());
        d.extend_from_slice(&7u32.to_le_bytes());
        d.extend_from_slice(body);
        d
    }

    fn pipeline(fill: u8) -> Vec<u8> {
        let mut r = (b'P' as u32).to_le_bytes().to_vec();
        r.extend(std::iter::repeat(fill).take(32 + 4));
        r
    }

    fn shader(kind: u32, hash: u64, code: &[u8]) -> Vec<u8> {
        let mut r = (b'S' as u32).to_le_bytes().to_vec();
        r.extend_from_slice(&kind.to_le_bytes());
        r.extend_from_slice(&hash.to_le_bytes());
        r.extend_from_slice(&((code.len() / 4) as u32).to_le_bytes());
        r.extend_from_slice(code);
        r
    }

    #[test]
    fn merges_without_duplicates() {
        let a = store(4, &[pipeline(1), shader(0, 9, &[0; 8]), pipeline(2)].concat());
        let b = store(4, &[pipeline(2), pipeline(3)].concat());
        let m = merge(&[("a".into(), a), ("b".into(), b)]).unwrap();
        assert_eq!(m.count, 3);
        assert_eq!(m.records, [pipeline(1), pipeline(2), pipeline(3)].concat());
        assert_eq!(m.drawn.list[0].len(), 1);
        let other = store(8, &[]);
        assert!(merge(&[("a".into(), store(4, &[])), ("c".into(), other)]).is_err());
    }

    /// An .sdf with plain (0x102A0E00 / 0x102A0E01) entries holding the given code.
    fn sdf(entries: &[(bool, &[u8])]) -> Vec<u8> {
        let mut d = b"SDFX".to_vec();
        d.resize(0x10, 0);
        d.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        d.resize(0x18, 0);
        for (pixel, code) in entries {
            let mut body = Vec::new();
            body.extend_from_slice(&(if *pixel { 0x102A_0E00u32 } else { 0x102A_0E01 }).to_be_bytes());
            body.extend_from_slice(&28u32.to_be_bytes()); // offset
            body.extend_from_slice(&(code.len() as u32).to_be_bytes());
            body.resize(28, 0);
            body.extend_from_slice(code);
            d.extend_from_slice(&[0; 4]);
            d.extend_from_slice(&(body.len() as u32).to_be_bytes());
            d.extend_from_slice(&[0; 4]);
            d.extend_from_slice(&body);
        }
        d
    }

    #[test]
    fn patches_pick_the_closest_disc_shader() {
        let disc_code_a = [1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 9, 9];
        let disc_code_b = [1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0];
        let file = sdf(&[(true, &disc_code_a), (false, &disc_code_a), (true, &disc_code_b)]);
        let pixel = disc(&file, true);
        assert_eq!(pixel.keys().copied().collect::<Vec<_>>(), vec![0, 2]);
        assert_eq!(disc(&file, false).keys().copied().collect::<Vec<_>>(), vec![1]);
        let drawn = vec![
            (5u64, vec![1, 2, 3, 4, 5, 6, 7, 0, 9, 9, 9, 9]), // one dword off entry 0
            (6u64, disc_code_b.to_vec()),                     // on the disc as drawn
        ];
        let (records, paired, dwords) = patches(&drawn, &pixel);
        assert_eq!((paired, dwords), (1, 1));
        let mut want = (b'V' as u32).to_le_bytes().to_vec();
        want.extend_from_slice(&5u64.to_le_bytes());
        want.extend_from_slice(&0u32.to_le_bytes());
        want.extend_from_slice(&1u32.to_le_bytes());
        want.extend_from_slice(&1u32.to_le_bytes());
        want.extend_from_slice(&[0, 0, 0, 8]);
        assert_eq!(records, want);
    }
}
