//! The comparison of one file: line blocks, changed words inside them, and
//! the mapping between the two sides used to scroll them together.

use std::hash::Hash;

use imara_diff::{Algorithm, Diff, InternedInput};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Insert,
    Delete,
    Modify,
}

/// A changed range inside one line, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// One difference: left lines `l1..l2` became right lines `r1..r2`.
#[derive(Clone, Debug)]
pub struct Block {
    pub l1: usize,
    pub l2: usize,
    pub r1: usize,
    pub r2: usize,
    pub kind: BlockKind,
    /// Changed words per line, indexed from `l1` / `r1`; empty when the
    /// block is too large for a word-level comparison.
    pub inline_l: Vec<Vec<Span>>,
    pub inline_r: Vec<Vec<Span>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

fn line_hunks<T: Hash + Eq + AsRef<[u8]> + Default>(
    a: impl Iterator<Item = T>,
    b: impl Iterator<Item = T>,
) -> Vec<(usize, usize, usize, usize)> {
    let mut input: InternedInput<T> = InternedInput::default();
    input.update_before(a);
    input.update_after(b);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    diff.hunks()
        .map(|h| {
            (
                h.before.start as usize,
                h.before.end as usize,
                h.after.start as usize,
                h.after.end as usize,
            )
        })
        .collect()
}

fn squash_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

pub fn compute_blocks(left: &[String], right: &[String], ignore_ws: bool) -> Vec<Block> {
    let hunks = if ignore_ws {
        line_hunks(
            left.iter().map(|l| squash_ws(l)),
            right.iter().map(|l| squash_ws(l)),
        )
    } else {
        line_hunks(
            left.iter().map(String::as_str),
            right.iter().map(String::as_str),
        )
    };
    hunks
        .into_iter()
        .map(|(l1, l2, r1, r2)| {
            let kind = if l1 == l2 {
                BlockKind::Insert
            } else if r1 == r2 {
                BlockKind::Delete
            } else {
                BlockKind::Modify
            };
            let mut b = Block {
                l1,
                l2,
                r1,
                r2,
                kind,
                inline_l: vec![],
                inline_r: vec![],
            };
            if kind == BlockKind::Modify {
                add_inline(&mut b, left, right, ignore_ws);
            }
            b
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Word-level comparison inside a modified block
// ---------------------------------------------------------------------------

const MAX_TOKENS: usize = 40_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Newline,
    Other,
}

fn class(c: char) -> Class {
    if c == '\n' {
        Class::Newline
    } else if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Other
    }
}

struct Tok<'a> {
    s: &'a str,
    at: usize,
    class: Class,
}

/// Words, runs of spaces, newlines and single punctuation characters.
fn tokenize(s: &str) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let cl = class(c);
        let mut end = i + c.len_utf8();
        if matches!(cl, Class::Word | Class::Space) {
            while let Some(&(j, d)) = it.peek() {
                if class(d) != cl {
                    break;
                }
                end = j + d.len_utf8();
                it.next();
            }
        }
        out.push(Tok {
            s: &s[i..end],
            at: i,
            class: cl,
        });
    }
    out
}

fn add_inline(b: &mut Block, left: &[String], right: &[String], ignore_ws: bool) {
    let l_text = left[b.l1..b.l2].join("\n");
    let r_text = right[b.r1..b.r2].join("\n");
    let keep = |t: &Tok| !(ignore_ws && t.class == Class::Space);
    let ta: Vec<Tok> = tokenize(&l_text).into_iter().filter(keep).collect();
    let tb: Vec<Tok> = tokenize(&r_text).into_iter().filter(keep).collect();
    if ta.len() + tb.len() > MAX_TOKENS {
        return;
    }
    let mut input: InternedInput<&str> = InternedInput::default();
    input.update_before(ta.iter().map(|t| t.s));
    input.update_after(tb.iter().map(|t| t.s));
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    diff.postprocess_no_heuristic(&input);
    let mut ca: Vec<bool> = (0..ta.len()).map(|i| diff.is_removed(i as u32)).collect();
    let mut cb: Vec<bool> = (0..tb.len()).map(|i| diff.is_added(i as u32)).collect();
    fold_noise(&ta, &tb, &mut ca, &mut cb);
    b.inline_l = spans_per_line(&l_text, &ta, &ca, b.l2 - b.l1);
    b.inline_r = spans_per_line(&r_text, &tb, &cb, b.r2 - b.r1);
}

/// A short run of punctuation or spaces that happens to match between two
/// changes is noise: `foo(a)` → `bar(b)` should light up as a whole.
fn fold_noise(ta: &[Tok], tb: &[Tok], ca: &mut [bool], cb: &mut [bool]) {
    struct Run {
        ai: usize,
        bi: usize,
        len: usize,
        chars: usize,
        solid: bool,
        changed_before: bool,
    }
    let mut runs: Vec<Run> = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut in_run = false;
    let mut changed_before = false;
    while i < ta.len() || j < tb.len() {
        if i < ta.len() && j < tb.len() && !ca[i] && !cb[j] {
            if !in_run {
                runs.push(Run {
                    ai: i,
                    bi: j,
                    len: 0,
                    chars: 0,
                    solid: false,
                    changed_before,
                });
                in_run = true;
            }
            let r = runs.last_mut().unwrap();
            r.len += 1;
            r.chars += ta[i].s.chars().count();
            if matches!(ta[i].class, Class::Word | Class::Newline) {
                r.solid = true;
            }
            i += 1;
            j += 1;
        } else {
            in_run = false;
            changed_before = true;
            if i < ta.len() && ca[i] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    for r in runs {
        let changed_after = r.ai + r.len < ta.len() || r.bi + r.len < tb.len();
        if r.changed_before && changed_after && !r.solid && r.chars <= 3 {
            ca[r.ai..r.ai + r.len].fill(true);
            cb[r.bi..r.bi + r.len].fill(true);
        }
    }
}

fn spans_per_line(text: &str, toks: &[Tok], changed: &[bool], lines: usize) -> Vec<Vec<Span>> {
    let mut starts = vec![0usize];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let mut out: Vec<Vec<Span>> = vec![Vec::new(); lines];
    let mut line = 0;
    for (t, &ch) in toks.iter().zip(changed) {
        while line + 1 < starts.len() && starts[line + 1] <= t.at {
            line += 1;
        }
        if !ch || t.class == Class::Newline || line >= lines {
            continue;
        }
        let start = t.at - starts[line];
        let end = start + t.s.len();
        let spans = &mut out[line];
        match spans.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => spans.push(Span { start, end }),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Mapping positions between the sides
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Segment {
    l: usize,
    l_len: usize,
    r: usize,
    r_len: usize,
}

/// Splits both files into aligned segments (unchanged runs and blocks) and
/// converts a fractional line position from one side to the other:
/// unchanged lines map one to one, lines inside a block proportionally.
#[derive(Clone, Debug, Default)]
pub struct LineMap {
    segs: Vec<Segment>,
    n_l: usize,
    n_r: usize,
}

impl LineMap {
    pub fn new(blocks: &[Block], n_l: usize, n_r: usize) -> LineMap {
        let mut segs = Vec::with_capacity(blocks.len() * 2 + 1);
        let (mut l, mut r) = (0, 0);
        for b in blocks {
            if b.l1 > l || b.r1 > r {
                segs.push(Segment {
                    l,
                    l_len: b.l1 - l,
                    r,
                    r_len: b.r1 - r,
                });
            }
            segs.push(Segment {
                l: b.l1,
                l_len: b.l2 - b.l1,
                r: b.r1,
                r_len: b.r2 - b.r1,
            });
            l = b.l2;
            r = b.r2;
        }
        if l < n_l || r < n_r {
            segs.push(Segment {
                l,
                l_len: n_l.saturating_sub(l),
                r,
                r_len: n_r.saturating_sub(r),
            });
        }
        LineMap { segs, n_l, n_r }
    }

    pub fn convert(&self, from: Side, pos: f64) -> f64 {
        let (from_n, to_n) = match from {
            Side::Left => (self.n_l, self.n_r),
            Side::Right => (self.n_r, self.n_l),
        };
        if pos < 0.0 {
            return pos;
        }
        if pos >= from_n as f64 {
            return to_n as f64 + (pos - from_n as f64);
        }
        let view = |s: &Segment| match from {
            Side::Left => (s.l, s.l_len, s.r, s.r_len),
            Side::Right => (s.r, s.r_len, s.l, s.l_len),
        };
        // The segment that holds `pos` on this side (empty segments hold nothing).
        let idx = self.segs.partition_point(|s| {
            let (start, len, _, _) = view(s);
            (start + len) as f64 <= pos || len == 0 && start as f64 <= pos
        });
        let Some(s) = self.segs.get(idx) else {
            return pos;
        };
        let (fs, fl, ts, tl) = view(s);
        if fl == 0 {
            return ts as f64;
        }
        ts as f64 + (pos - fs as f64) * tl as f64 / fl as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn blocks_and_kinds() {
        let a = lines("a\nb\nc\nd\ne");
        let b = lines("a\nB\nc\nx\ny\nd");
        let blocks = compute_blocks(&a, &b, false);
        let got: Vec<_> = blocks
            .iter()
            .map(|b| (b.l1, b.l2, b.r1, b.r2, b.kind))
            .collect();
        assert_eq!(
            got,
            vec![
                (1, 2, 1, 2, BlockKind::Modify),
                (3, 3, 3, 5, BlockKind::Insert),
                (4, 5, 6, 6, BlockKind::Delete),
            ]
        );
    }

    #[test]
    fn inline_words() {
        let a = lines("let total = price * count;");
        let b = lines("let total = price * amount;");
        let blocks = compute_blocks(&a, &b, false);
        assert_eq!(blocks[0].inline_l, vec![vec![Span { start: 20, end: 25 }]]);
        assert_eq!(blocks[0].inline_r, vec![vec![Span { start: 20, end: 26 }]]);
    }

    #[test]
    fn noise_is_folded() {
        let a = lines("foo(a)");
        let b = lines("bar(b)");
        let blocks = compute_blocks(&a, &b, false);
        assert_eq!(blocks[0].inline_l, vec![vec![Span { start: 0, end: 5 }]]);
    }

    #[test]
    fn ignore_whitespace() {
        let a = lines("if (x) {\n  y();\n}");
        let b = lines("if (x) {\n    y();\n}");
        assert!(compute_blocks(&a, &b, true).is_empty());
        assert_eq!(compute_blocks(&a, &b, false).len(), 1);
    }

    #[test]
    fn line_map() {
        // 0..3 equal, left 3..5 deleted, right 3..13 inserted (modify), rest equal.
        let blocks = vec![Block {
            l1: 3,
            l2: 5,
            r1: 3,
            r2: 13,
            kind: BlockKind::Modify,
            inline_l: vec![],
            inline_r: vec![],
        }];
        let m = LineMap::new(&blocks, 10, 18);
        assert_eq!(m.convert(Side::Left, 1.5), 1.5);
        assert_eq!(m.convert(Side::Left, 4.0), 8.0);
        assert_eq!(m.convert(Side::Left, 6.5), 14.5);
        assert_eq!(m.convert(Side::Right, 8.0), 4.0);
        assert_eq!(m.convert(Side::Right, 20.0), 12.0);

        // A pure insertion: positions on the left jump over it.
        let blocks = vec![Block {
            l1: 2,
            l2: 2,
            r1: 2,
            r2: 6,
            kind: BlockKind::Insert,
            inline_l: vec![],
            inline_r: vec![],
        }];
        let m = LineMap::new(&blocks, 5, 9);
        assert_eq!(m.convert(Side::Left, 1.5), 1.5);
        assert_eq!(m.convert(Side::Left, 2.5), 6.5);
        assert_eq!(m.convert(Side::Right, 4.0), 2.0);
    }
}
