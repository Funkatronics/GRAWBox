//! A small regular expression matcher for `cargo xtask live wait --pattern`: literals, `.`,
//! classes (`[a-z]`, `[^0-9]`), `\d \w \s` and their capitals, `* + ?` (lazy with a further `?`),
//! `^ $`, `|` and groups. Anything else (`{n}`, look-arounds, back-references, `\b`) is refused when
//! the pattern is read, rather than matched differently. Case-sensitive.

#[derive(Debug)]
enum Node {
    Char(char),
    Any,
    Class { negated: bool, items: Vec<(char, char)> },
    Start,
    End,
    Group(Vec<Vec<Node>>),
    Repeat { node: Box<Node>, min: usize, max: Option<usize> },
}

pub struct Pattern(Node);

fn shorthand(c: char) -> Option<(bool, Vec<(char, char)>)> {
    let digits = vec![('0', '9')];
    let word = vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')];
    let space = vec![(' ', ' '), ('\t', '\r')];
    Some(match c {
        'd' => (false, digits),
        'D' => (true, digits),
        'w' => (false, word),
        'W' => (true, word),
        's' => (false, space),
        'S' => (true, space),
        _ => return None,
    })
}

/// A character after a backslash that stands for itself.
fn literal_escape(c: char) -> Result<char, String> {
    match c {
        't' => Ok('\t'),
        'n' => Ok('\n'),
        'r' => Ok('\r'),
        c if c.is_ascii_punctuation() || c == ' ' => Ok(c),
        c => Err(format!("\\{c} is not supported")),
    }
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.at += 1;
        c
    }

    fn alternatives(&mut self) -> Result<Vec<Vec<Node>>, String> {
        let mut all = vec![self.sequence()?];
        while self.peek() == Some('|') {
            self.at += 1;
            all.push(self.sequence()?);
        }
        Ok(all)
    }

    fn sequence(&mut self) -> Result<Vec<Node>, String> {
        let mut nodes = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            self.at += 1;
            let atom = match c {
                '.' => Node::Any,
                '^' => Node::Start,
                '$' => Node::End,
                '(' => {
                    if self.peek() == Some('?') {
                        if self.chars.get(self.at + 1) != Some(&':') {
                            return Err("only (?: ) groups are supported".into());
                        }
                        self.at += 2;
                    }
                    let inner = self.alternatives()?;
                    if self.next() != Some(')') {
                        return Err("a ( is not closed".into());
                    }
                    Node::Group(inner)
                }
                '[' => self.class()?,
                '\\' => {
                    let e = self.next().ok_or("the pattern ends in \\")?;
                    match shorthand(e) {
                        Some((negated, items)) => Node::Class { negated, items },
                        None => Node::Char(literal_escape(e)?),
                    }
                }
                '*' | '+' | '?' => return Err(format!("{c} has nothing to repeat")),
                '{' => return Err("{n} repeats are not supported".into()),
                c => Node::Char(c),
            };
            let (min, max) = match self.peek() {
                Some('*') => (0, None),
                Some('+') => (1, None),
                Some('?') => (0, Some(1)),
                Some('{') => return Err("{n} repeats are not supported".into()),
                _ => {
                    nodes.push(atom);
                    continue;
                }
            };
            if matches!(atom, Node::Start | Node::End) {
                return Err("^ and $ cannot repeat".into());
            }
            self.at += 1;
            // A lazy repeat (a further ?) finds the same lines: nothing is captured.
            if self.peek() == Some('?') {
                self.at += 1;
            }
            nodes.push(Node::Repeat { node: Box::new(atom), min, max });
        }
        Ok(nodes)
    }

    fn class(&mut self) -> Result<Node, String> {
        let negated = self.peek() == Some('^');
        if negated {
            self.at += 1;
        }
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.next().ok_or("a [ is not closed")?;
            if c == ']' && !first {
                break;
            }
            first = false;
            let low = if c == '\\' {
                let e = self.next().ok_or("a [ is not closed")?;
                if let Some((neg, set)) = shorthand(e) {
                    if neg {
                        return Err(format!("\\{e} inside [ ] is not supported"));
                    }
                    items.extend(set);
                    continue;
                }
                literal_escape(e)?
            } else {
                c
            };
            if self.peek() == Some('-') && self.chars.get(self.at + 1).is_some_and(|&n| n != ']') {
                self.at += 1;
                let mut high = self.next().ok_or("a [ is not closed")?;
                if high == '\\' {
                    high = literal_escape(self.next().ok_or("a [ is not closed")?)?;
                }
                if high < low {
                    return Err(format!("the range {low}-{high} is backwards"));
                }
                items.push((low, high));
            } else {
                items.push((low, low));
            }
        }
        Ok(Node::Class { negated, items })
    }
}

impl Pattern {
    pub fn new(text: &str) -> Result<Pattern, String> {
        let mut p = Parser { chars: text.chars().collect(), at: 0 };
        let all = p.alternatives()?;
        if p.at < p.chars.len() {
            return Err("a ) has no (".into());
        }
        Ok(Pattern(Node::Group(all)))
    }

    /// Whether the pattern matches anywhere in the line.
    pub fn is_match(&self, line: &str) -> bool {
        let text: Vec<char> = line.chars().collect();
        // The matcher recurses a few frames for each character a repeat takes, so a long log line
        // would overflow the main thread's 1 MB stack (debug builds, which cargo xtask runs, use
        // about 2 KB a character). It runs on a thread with room for the whole line; the stack is
        // reserved, not used, until needed.
        let stack = (1 << 20) + text.len() * (16 << 10);
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(stack)
                .spawn_scoped(scope, || {
                    let m = Matcher { text: &text };
                    (0..=text.len()).any(|start| m.node(&self.0, start, &|_| true))
                })
                .expect("a thread for the pattern")
                .join()
                .expect("the pattern thread")
        })
    }
}

struct Matcher<'a> {
    text: &'a [char],
}

impl Matcher<'_> {
    fn sequence(&self, nodes: &[Node], at: usize, then: &dyn Fn(usize) -> bool) -> bool {
        match nodes.split_first() {
            None => then(at),
            Some((first, rest)) => self.node(first, at, &|next| self.sequence(rest, next, then)),
        }
    }

    fn node(&self, node: &Node, at: usize, then: &dyn Fn(usize) -> bool) -> bool {
        let one = |test: &dyn Fn(char) -> bool| self.text.get(at).is_some_and(|&c| test(c)) && then(at + 1);
        match node {
            Node::Char(want) => one(&|c| c == *want),
            Node::Any => one(&|c| c != '\n'),
            Node::Class { negated, items } => one(&|c| items.iter().any(|&(lo, hi)| lo <= c && c <= hi) != *negated),
            Node::Start => at == 0 && then(at),
            Node::End => at == self.text.len() && then(at),
            Node::Group(all) => all.iter().any(|seq| self.sequence(seq, at, then)),
            Node::Repeat { node, min, max } => self.repeat(node, *min, *max, 0, at, then),
        }
    }

    fn repeat(
        &self,
        node: &Node,
        min: usize,
        max: Option<usize>,
        count: usize,
        at: usize,
        then: &dyn Fn(usize) -> bool,
    ) -> bool {
        let again = |next: usize| self.repeat(node, min, max, count + 1, next, then);
        if count < min {
            return self.node(node, at, &again);
        }
        // Once the minimum is met, a repeat must move on, or an empty match would loop forever.
        (max.is_none_or(|m| count < m) && self.node(node, at, &|next| next != at && again(next))) || then(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pattern: &str, line: &str) -> bool {
        Pattern::new(pattern).unwrap().is_match(line)
    }

    #[test]
    fn matches() {
        assert!(m("frames", "GRAW native: frames 120 | per frame: draws 812.5"));
        assert!(!m("frames", "loading"));
        assert!(m("^GRAW", "GRAW native"));
        assert!(!m("^native", "GRAW native"));
        assert!(m(r"draws \d+\.\d$", "per frame: draws 812.5"));
        assert!(!m(r"draws \d+$", "per frame: draws 812.5"));
        assert!(m("GUILIST|menu", "open menu"));
        assert!(m("a(bc)+d", "xabcbcd"));
        assert!(!m("a(bc)+d", "xad"));
        assert!(m("colou?r", "color"));
        assert!(m("[A-Z_0-9]+ loaded", "MISSION_01 loaded"));
        assert!(!m("[^a-z]x", "ax"));
        assert!(m("a.*?b", "a--b"));
        assert!(m("(a*)*b", "aaab"));
        assert!(!m("(a*)*c", "aaaaaaaab"));
        assert!(m(r"\(1\)", "f(1)"));
        assert!(m("[-.]", "x-y"));
        assert!(m(r"\w+\s\S", "word x"));
    }

    #[test]
    fn long_lines() {
        // Log lines run past 500 characters; these overflowed a 1 MB stack at 533 and 1000.
        let line = "a".repeat(3000);
        for pattern in ["a.*b", "(.)*b", "(?:a|c)+b"] {
            assert!(!m(pattern, &line), "{pattern}");
        }
        assert!(m("^(?:a|c)+$", &line));
    }

    #[test]
    fn refuses_what_it_cannot_match() {
        for bad in ["a{2}", r"\b", r"\1", "(?=a)", "(a", "a)", "*a", "[a", r"x\", "^*", "[z-a]"] {
            assert!(Pattern::new(bad).is_err(), "{bad}");
        }
    }
}
