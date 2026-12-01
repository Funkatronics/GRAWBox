//! Reads a player's own Xbox 360 disc image (XDVDFS) or title update (STFS LIVE/PIRS/CON).
//!
//!     cargo xtask extract list <image or package>
//!     cargo xtask extract <image or package> <output folder>
//!
//! The input is only ever read. Output must go to an untracked folder.

use std::path::Path;
use x360::Source;

const USAGE: &str = "\
cargo xtask extract list <image or package>
cargo xtask extract <image or package> <output folder>

The input is only ever read. Output must go to an untracked folder.
";

pub fn main(arguments: &[String]) -> i32 {
    let (image, out) = match arguments {
        [list, image] if list == "list" => (image, None),
        [image, out] if image != "list" => (image, Some(Path::new(out))),
        _ => {
            print!("{USAGE}");
            return 2;
        }
    };
    match run(Path::new(image), out) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

fn run(image: &Path, out: Option<&Path>) -> Result<(), String> {
    let mut source = Source::open(image)?;
    let files: Vec<(String, u64)> = source.files().iter().map(|(n, e)| (n.clone(), e.length)).collect();
    let total: u64 = files.iter().map(|(_, length)| length).sum();
    match out {
        None => {
            for (name, length) in &files {
                println!("{length:>12}  {name}");
            }
        }
        Some(out) => {
            // In the order they lie in the image.
            let mut names: Vec<&String> = files.iter().map(|(name, _)| name).collect();
            names.sort_by_key(|name| source.files()[*name].start);
            for name in names {
                source.write(name, out, &mut |_| true).map_err(|e| format!("{name}: {e}"))?;
            }
        }
    }
    println!("{} files, {total} bytes", files.len());
    Ok(())
}
