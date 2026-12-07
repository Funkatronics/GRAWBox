//! Gets what the build needs but the repository does not hold.
//!
//!     cargo xtask fetch-fonts
//!     cargo xtask fetch-native <rexglue-sdk clone>
//!
//! Downloads use the first `curl` on the path (Windows ships one), so the tools take no HTTP crate.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The launcher's font, Rajdhani (SIL Open Font License 1.1, Indian Type Foundry), and its SHA-256s.
const FONTS: &[(&str, &str)] = &[
    ("Rajdhani-SemiBold.ttf", "94bbd25a18ca665999feb05a537de9fd2b860dcfb78bbe9ca00270825bf235da"),
    ("Rajdhani-Bold.ttf", "691470dd3286a14e9677940d0bf75796179841ba5215cbda1a2c8910a3226afd"),
    ("OFL.txt", "f62ef357d3a1c3d27edd35a6e1ba350e8a8d13499797964eeadefbf0b3b15d1f"),
];
/// A fixed google/fonts commit, so the files cannot change under the checksums.
const FONT_URL: &str = "https://github.com/google/fonts/raw/3be84ecb1cb6f259e6766badc72d86fcb28f5232/ofl/rajdhani/";

/// The ReXGlue SDK commit the native renderer is built with, the paths it takes from it, and the
/// patches (in native/patches) applied on top, in order.
const SDK_COMMIT: &str = "bd833a2";
const SDK_PATHS: &[&str] = &["include", "src/graphics", "src/core", "thirdparty/dxbc", "LICENSE"];
const SDK_PATCHES: &[&str] = &["0021-", "0022-", "switch"];

pub(crate) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn finish(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

/// Downloads the launcher's font into launcher/fonts, checking each file against its SHA-256.
/// The files are not in the repository; the build embeds them.
pub fn fonts(arguments: &[String]) -> i32 {
    if !arguments.is_empty() {
        println!("cargo xtask fetch-fonts\n\nDownloads the launcher's font into launcher/fonts.");
        return 2;
    }
    finish(fetch_fonts(&root().join("launcher").join("fonts")))
}

fn fetch_fonts(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (name, hash) in FONTS {
        let path = dir.join(name);
        if file_hash(&path).as_deref() != Some(*hash) {
            run(Command::new("curl")
                .args([
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--location",
                    "--retry",
                    "3",
                    "--connect-timeout",
                    "30",
                    "--output",
                ])
                .arg(&path)
                .arg(format!("{FONT_URL}{name}")))?;
        }
        if file_hash(&path).as_deref() != Some(*hash) {
            let _ = fs::remove_file(&path);
            return Err(format!("{name} does not match its checksum"));
        }
    }
    Ok(())
}

/// Gets the parts of the ReXGlue SDK the native renderer is built with into .tools, and patches them.
pub fn native(arguments: &[String]) -> i32 {
    let [sdk] = arguments else {
        println!("cargo xtask fetch-native <rexglue-sdk clone>\n\nGets the parts of ReXGlue SDK {SDK_COMMIT} the native renderer is built with.");
        return 2;
    };
    finish(fetch_native(Path::new(sdk)))
}

fn fetch_native(sdk: &Path) -> Result<(), String> {
    let root = root();
    let out = root.join(".tools").join(format!("rexglue-{SDK_COMMIT}"));
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let tar = out.with_extension("tar");
    run(Command::new("git")
        .arg("-C")
        .arg(sdk)
        .args(["archive", "--format=tar", "-o"])
        .arg(&tar)
        .arg(SDK_COMMIT)
        .args(SDK_PATHS))?;
    // Windows' own tar: one from another toolset on the path may read C: as a remote host.
    let tar_program = match std::env::var_os("SystemRoot") {
        Some(system) => Path::new(&system).join("System32").join("tar.exe"),
        None => PathBuf::from("tar"),
    };
    let extracted = run(Command::new(tar_program).arg("-xf").arg(&tar).arg("-C").arg(&out));
    let _ = fs::remove_file(&tar);
    extracted?;
    // git apply needs a repository of its own here, or it uses the outer one's paths.
    run(Command::new("git").args(["init", "-q"]).arg(&out))?;
    let patches = root.join("native").join("patches");
    let names: Vec<String> = fs::read_dir(&patches)
        .map_err(|e| format!("{}: {e}", patches.display()))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    for wanted in SDK_PATCHES {
        let matching: Vec<&String> = names
            .iter()
            .filter(|name| if wanted.ends_with('-') { name.starts_with(wanted) } else { name.contains(wanted) })
            .collect();
        let [patch] = matching[..] else {
            return Err(format!("expected one patch for {wanted} in native/patches, found {}", matching.len()));
        };
        run(Command::new("git").arg("-C").arg(&out).args(["apply", "--ignore-whitespace"]).arg(patches.join(patch)))?;
    }
    Ok(())
}

pub(crate) fn run(command: &mut Command) -> Result<(), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command.status().map_err(|e| format!("{program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} failed ({status})"))
    }
}

fn file_hash(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(sha256(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// SHA-256 (FIPS 180-4), small enough to keep here rather than take a crate for three files.
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in message.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *state = state.wrapping_add(value);
        }
    }
    let mut digest = [0u8; 32];
    for (chunk, word) in digest.chunks_exact_mut(4).zip(h) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::sha256;

    fn hex(data: &[u8]) -> String {
        sha256(data).iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha256_known_values() {
        assert_eq!(hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
