//! Checks a HUD trace (`--graw_native_hud_trace`) from the edges layout against the game's own
//! placement.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;

const USAGE: &str = "\
Check a HUD trace (--graw_native_hud_trace) from the edges layout against the game's own placement.

    cargo xtask check-hud <trace file> [--aspect 2.333]

Each line: q <frame> <quad> <x0> <x1> <y0> <y1> <shift> <stretched> [<group x0 x1 y0 y1>], the box as
the game placed it in 1280x720 pixels, how far it was moved and what it moved with. Empty quads
(spaces) are left out. The aspect defaults to 21:9.

Reports:
- unstable: a quad at the same place in two frames in a row but moved differently (the HUD jumps);
- off the map: a quad not moved as the layout's rule moves the piece it went with (its group box in
  the trace), within 3 pixels (it moved with something else; strips are left out);
- apart: an icon inside a box in the game's placement whose move differs from the box's.
";

type Box4 = [i64; 4];

struct Quad {
    bounds: Box4,
    shift: f64,
    stretched: bool,
    group: Box4,
}

/// Counts in first-seen order, listed most common first (ties in first-seen order).
struct Counter<K> {
    order: Vec<K>,
    counts: HashMap<K, u64>,
}

impl<K: std::hash::Hash + Eq + Clone> Counter<K> {
    fn new() -> Self {
        Self { order: Vec::new(), counts: HashMap::new() }
    }

    fn add(&mut self, key: &K) {
        match self.counts.get_mut(key) {
            Some(n) => *n += 1,
            None => {
                self.order.push(key.clone());
                self.counts.insert(key.clone(), 1);
            }
        }
    }

    fn len(&self) -> usize {
        self.order.len()
    }

    fn total(&self) -> u64 {
        self.counts.values().sum()
    }

    fn most_common(&self, n: usize) -> Vec<(&K, u64)> {
        let mut all: Vec<(&K, u64)> = self.order.iter().map(|k| (k, self.counts[k])).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1)); // stable: ties keep first-seen order
        all.truncate(n);
        all
    }
}

fn parse(text: &str) -> BTreeMap<i64, Vec<Quad>> {
    let mut frames: BTreeMap<i64, Vec<Quad>> = BTreeMap::new();
    for line in text.lines() {
        let p: Vec<&str> = line.split_whitespace().collect();
        if p.len() < 9 || p[0] != "q" {
            continue;
        }
        let int = |s: &str| s.parse::<i64>().ok();
        let (Some(frame), Some(x0), Some(x1), Some(y0), Some(y1), Ok(shift)) =
            (int(p[1]), int(p[3]), int(p[4]), int(p[5]), int(p[6]), p[7].parse::<f64>())
        else {
            continue;
        };
        if x1 <= x0 || y1 <= y0 {
            continue; // empty (a space): nothing drawn
        }
        let bounds = [x0, x1, y0, y1];
        let group = if p.len() >= 13 {
            match (int(p[9]), int(p[10]), int(p[11]), int(p[12])) {
                (Some(a), Some(b), Some(c), Some(d)) => [a, b, c, d],
                _ => continue,
            }
        } else {
            bounds
        };
        frames.entry(frame).or_default().push(Quad { bounds, shift, stretched: p[8] == "1", group });
    }
    frames
}

/// Rounds half to even, as the trace's moves were compared before.
fn round(v: f64) -> i64 {
    v.round_ties_even() as i64
}

/// A bar drawn as one quad across the whole picture (HudEdges::Bar), stretched as a whole.
fn bar(b: &Box4) -> bool {
    (-2..=0).contains(&b[0]) && (1279..=1281).contains(&b[1]) && b[3] > b[2] && b[3] - b[2] <= 64
}

/// The layout's move for a piece with this box (HudEdges::Shift), or for one hanging from a bar
/// on the left, where the bar's stretch takes its middle (HudEdges::Hanging).
fn expected(group: &Box4, k: f64, bars: &[Box4]) -> i64 {
    let middle = (group[0] + group[1]) as f64 / 2.0;
    if group[0] + group[1] < 1280 && bars.iter().any(|b| b[2] <= group[2] && group[2] < b[3]) {
        let side = round(640.0 / k - 640.0) as f64;
        return round((middle - 640.0) * side / 640.0);
    }
    if group[0] < 640 && 640 < group[1] && (middle - 640.0).abs() < 64.0 {
        return 0;
    }
    let side = round(640.0 / k - 640.0);
    if middle < 640.0 {
        -side
    } else {
        side
    }
}

fn sorted(set: &HashSet<i64>) -> Vec<i64> {
    let mut v: Vec<i64> = set.iter().copied().collect();
    v.sort();
    v
}

fn area(b: &Box4) -> String {
    format!("x {}..{} y {}..{}", b[0], b[1], b[2], b[3])
}

pub fn main(arguments: &[String]) -> i32 {
    let mut path = None;
    let mut aspect = 21.0 / 9.0;
    let mut i = 0;
    while i < arguments.len() {
        match arguments[i].as_str() {
            "--aspect" => {
                let Some(v) = arguments.get(i + 1).and_then(|s| s.parse::<f64>().ok()) else {
                    eprint!("{USAGE}");
                    return 1;
                };
                aspect = v;
                i += 1;
            }
            "-h" | "--help" => {
                print!("{USAGE}");
                return 0;
            }
            a if path.is_none() => path = Some(a.to_string()),
            _ => {
                eprint!("{USAGE}");
                return 1;
            }
        }
        i += 1;
    }
    let Some(path) = path else {
        eprint!("{USAGE}");
        return 1;
    };
    let text = match fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            eprintln!("error: {path}: {e}");
            return 1;
        }
    };
    let frames = parse(&text);
    if frames.is_empty() {
        println!("no HUD quads in the trace");
        return 1;
    }
    print!("{}", report(&frames, aspect));
    0
}

fn report(frames: &BTreeMap<i64, Vec<Quad>>, aspect: f64) -> String {
    use std::fmt::Write;
    let order: Vec<i64> = frames.keys().copied().collect();

    let mut unstable = Counter::<Box4>::new();
    let mut examples: HashMap<Box4, (i64, Vec<i64>, i64)> = HashMap::new();
    for pair in order.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b != a + 1 {
            continue;
        }
        let mut before: HashMap<Box4, HashSet<i64>> = HashMap::new();
        for q in &frames[&a] {
            before.entry(q.bounds).or_default().insert(round(q.shift));
        }
        for q in &frames[&b] {
            if let Some(was) = before.get(&q.bounds) {
                if !was.contains(&round(q.shift)) {
                    unstable.add(&q.bounds);
                    examples.entry(q.bounds).or_insert((a, sorted(was), round(q.shift)));
                }
            }
        }
    }

    let k = (16.0 / 9.0) / aspect;
    let mut off = Counter::<Box4>::new();
    let mut apart = Counter::<(Box4, Box4)>::new();
    let mut last_bars: Vec<Box4> = Vec::new();
    let mut last_frame = None;
    for (&frame, quads) in frames {
        let mut bars: Vec<Box4> = quads.iter().filter(|q| q.stretched && bar(&q.bounds)).map(|q| q.bounds).collect();
        // The last frame's bars only when it is the one just before (HudEdges::Hanging).
        if last_frame == Some(frame - 1) {
            bars.extend(last_bars.iter().copied());
        }
        last_frame = Some(frame);
        last_bars = quads.iter().filter(|q| q.stretched && bar(&q.bounds)).map(|q| q.bounds).collect();
        for q in quads {
            // Strips (two or more tiles 400 pixels or wider) stay; a placed node may keep last
            // frame's move within 3 pixels.
            let strip = q.group[1] - q.group[0] >= 400 && q.shift == 0.0;
            if !q.stretched && !strip && (q.shift - expected(&q.group, k, &bars) as f64).abs() > 3.0 {
                off.add(&q.bounds);
            }
        }
        // Containment: a small quad inside a bigger, unstretched one moves with it.
        let boxes: Vec<(Box4, f64)> = quads.iter().filter(|q| !q.stretched).map(|q| (q.bounds, q.shift)).collect();
        for (inner, si) in &boxes {
            for (outer, so) in &boxes {
                if outer == inner {
                    continue;
                }
                if outer[0] <= inner[0]
                    && inner[1] <= outer[1]
                    && outer[2] <= inner[2]
                    && inner[3] <= outer[3]
                    && (si - so).abs() >= 1.0
                {
                    apart.add(&(*inner, *outer));
                    break;
                }
            }
        }
    }

    let mut out = String::new();
    let quads: usize = frames.values().map(Vec::len).sum();
    let _ = writeln!(out, "{} frames, {quads} quads", order.len());
    let _ = writeln!(out, "unstable: {} quads ({} times)", unstable.len(), unstable.total());
    for (b, n) in unstable.most_common(10) {
        let (a, was, now) = &examples[b];
        let was: Vec<String> = was.iter().map(i64::to_string).collect();
        let _ = writeln!(out, "  {}: {n} times, e.g. frame {a} moved [{}] then {now}", area(b), was.join(", "));
    }
    let _ = writeln!(out, "off the map: {} quads", off.len());
    for (b, n) in off.most_common(10) {
        let _ = writeln!(out, "  {}: {n} frames", area(b));
    }
    let _ = writeln!(out, "icons apart from their box: {}", apart.len());
    for ((inner, outer), n) in apart.most_common(10) {
        let _ = writeln!(out, "  {} in {}: {n} frames", area(inner), area(outer));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_moves_by_side() {
        let k = (16.0 / 9.0) / (21.0 / 9.0);
        let side = round(640.0 / k - 640.0);
        assert_eq!(side, 200);
        assert_eq!(expected(&[10, 100, 0, 10], k, &[]), -200);
        assert_eq!(expected(&[1100, 1200, 0, 10], k, &[]), 200);
        assert_eq!(expected(&[600, 700, 0, 10], k, &[]), 0);
    }

    #[test]
    fn hanging_from_a_bar_follows_its_stretch() {
        let k = (16.0 / 9.0) / (21.0 / 9.0);
        let bars = [[-1, 1279, 37, 69]];
        // GRAW 2's Cross-Com: its middle (191) where the bar's stretch takes it.
        assert_eq!(expected(&[92, 290, 48, 227], k, &bars), -140);
        // Below the bar, or on the right (the video feed): with its side.
        assert_eq!(expected(&[92, 290, 70, 227], k, &bars), -200);
        assert_eq!(expected(&[910, 1194, 55, 267], k, &bars), 200);
        let frames = parse(
            "q 1 0 -1 1279 37 69 -200 1
q 1 0 112 269 53 124 -140 0 92 290 48 227
",
        );
        assert!(report(&frames, 21.0 / 9.0).contains("off the map: 0 quads"));
        // A bar from the frame before counts; one from further back does not.
        let next = parse("q 1 0 -1 1279 37 69 -200 1\nq 2 0 112 269 53 124 -140 0 92 290 48 227\n");
        assert!(report(&next, 21.0 / 9.0).contains("off the map: 0 quads"));
        let gap = parse("q 1 0 -1 1279 37 69 -200 1\nq 5 0 112 269 53 124 -200 0 92 290 48 227\n");
        assert!(report(&gap, 21.0 / 9.0).contains("off the map: 0 quads"));
    }

    #[test]
    fn reports_unstable_off_and_apart() {
        let trace = "\
q 1 0 10 100 10 50 -200 0
q 1 1 20 30 20 30 -200 0
q 2 0 10 100 10 50 -190 0
q 2 1 20 30 20 30 -200 0
q 2 2 5 5 0 10 0 0
x ignored line
";
        let frames = parse(trace);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[&2].len(), 2); // the empty quad is left out
        let out = report(&frames, 21.0 / 9.0);
        assert!(out.contains("2 frames, 4 quads"));
        assert!(out.contains("unstable: 1 quads (1 times)"));
        assert!(out.contains("x 10..100 y 10..50: 1 times, e.g. frame 1 moved [-200] then -190"));
        assert!(out.contains("off the map: 1 quads"));
        assert!(out.contains("icons apart from their box: 1"));
        assert!(out.contains("x 20..30 y 20..30 in x 10..100 y 10..50: 1 frames"));
    }

    #[test]
    fn group_box_decides_the_move() {
        // A quad on the left that moved with a group on the right is on the map.
        let frames = parse("q 1 0 10 20 0 10 200 0 1000 1200 0 10\n");
        assert!(report(&frames, 21.0 / 9.0).contains("off the map: 0 quads"));
    }
}
