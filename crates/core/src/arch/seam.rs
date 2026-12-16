use super::{any, Change, SLASHES};
use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use std::iter::Peekable;
use std::path::Path;
use std::str::Chars;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Seam {
    name: String,
    pattern: String,
    owner: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
    why: Option<String>,
    #[serde(default)]
    ignore_case: bool,
    #[serde(default)]
    shadow: bool,
}

fn source(f: &str) -> bool {
    let ext = Path::new(f).extension().and_then(|x| x.to_str()).unwrap_or_default();
    ["rs", "ts", "tsx"].contains(&ext) || SLASHES.contains(&ext)
}

pub(super) fn tail(shadow: &[String]) -> String {
    if shadow.is_empty() {
        String::new()
    } else {
        format!(", {} shadow", shadow.len())
    }
}

pub(super) fn findings(
    seams: &[Seam],
    files: &[String],
    added: Option<&[Change]>,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut checks = vec![];
    for s in seams {
        let p = Pattern::new(&s.pattern, s.ignore_case)
            .map_err(|e| anyhow!("seam `{}`: bad pattern `{}`: {e}", s.name, s.pattern))?;
        let one = |g: &String| files.iter().any(|f| any(std::slice::from_ref(g), f));
        if let Some(g) = s.owner.iter().find(|g| !one(g)) {
            bail!("seam `{}`: owner `{g}` matches no file", s.name);
        }
        checks.push((s, p));
    }
    let judged = |f: &str| -> Vec<&(&Seam, Pattern)> {
        let on = |s: &Seam| {
            if s.paths.is_empty() {
                source(f)
            } else {
                any(&s.paths, f)
            }
        };
        checks.iter().filter(|(s, _)| on(s) && !any(&s.owner, f)).collect()
    };
    let (mut gate, mut shadow) = (vec![], vec![]);
    let mut scan = |f: &str, n: usize, t: &str, on: &[&(&Seam, Pattern)]| {
        if source(f) && t.trim_start().starts_with("//") {
            return;
        }
        for (s, _) in on.iter().filter(|(_, p)| p.hits(t)) {
            let owner = if s.owner.is_empty() {
                "no module".into()
            } else {
                s.owner.join(", ")
            };
            let why = s.why.as_deref().map(|w| format!(": {w}")).unwrap_or_default();
            let line = format!("seam {}: {f}:{n}: use {owner}{why}", s.name);
            if s.shadow {
                shadow.push(format!("shadow {line}"));
            } else {
                gate.push(line);
            }
        }
    };
    match added {
        Some(d) => d
            .iter()
            .filter(|c| c.added)
            .for_each(|c| scan(&c.file, c.line, &c.text, &judged(&c.file))),
        None => {
            for f in files {
                let on = judged(f);
                if on.is_empty() {
                    continue;
                }
                let src = std::fs::read_to_string(f).unwrap_or_default();
                src.lines().enumerate().for_each(|(i, l)| scan(f, i + 1, l, &on));
            }
        }
    }
    Ok((gate, shadow))
}

#[derive(Clone)]
enum Node {
    Char(char),
    Any,
    Class(Vec<(char, char)>, bool),
    Start,
    End,
    Word,
    Group(Vec<Vec<Node>>),
    Star(Box<Node>),
}

struct Cont<'a> {
    seq: &'a [Node],
    next: Option<&'a Cont<'a>>,
}

pub(super) struct Pattern {
    top: [Node; 1],
    needles: Option<Vec<String>>,
    ci: bool,
}

impl Pattern {
    pub(super) fn new(src: &str, ci: bool) -> std::result::Result<Self, String> {
        let mut top = [Node::Group(alts(&mut src.chars().peekable(), false)?)];
        if ci {
            top = [Node::Group(alts(&mut src.to_lowercase().chars().peekable(), false)?)];
        }
        let needles = needles(&top);
        Ok(Self { top, needles, ci })
    }

    pub(super) fn hits(&self, line: &str) -> bool {
        let line = if self.ci { line.to_lowercase() } else { line.to_string() };
        if self
            .needles
            .as_ref()
            .is_some_and(|n| !n.iter().any(|n| line.contains(n.as_str())))
        {
            return false;
        }
        let s: Vec<char> = line.chars().collect();
        (0..=s.len()).any(|p| Self::go(&self.top, None, &s, p))
    }

    fn go(seq: &[Node], k: Option<&Cont>, s: &[char], p: usize) -> bool {
        let Some((n, rest)) = seq.split_first() else {
            return k.is_none_or(|c| Self::go(c.seq, c.next, s, p));
        };
        match n {
            Node::Group(alts) => {
                let c = Cont { seq: rest, next: k };
                alts.iter().any(|a| Self::go(a, Some(&c), s, p))
            }
            Node::Star(inner) => {
                let again = Cont { seq, next: k };
                Self::go(std::slice::from_ref(inner.as_ref()), Some(&again), s, p) || Self::go(rest, k, s, p)
            }
            n => Self::step(n, s, p).is_some_and(|q| Self::go(rest, k, s, q)),
        }
    }

    fn step(n: &Node, s: &[char], p: usize) -> Option<usize> {
        let at = s.get(p).copied();
        let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric() || *c == '_');
        let ok = match n {
            Node::Char(c) => at == Some(*c),
            Node::Any => at.is_some(),
            Node::Class(r, neg) => at.is_some_and(|a| r.iter().any(|(lo, hi)| (*lo..=*hi).contains(&a)) != *neg),
            Node::Start => return (p == 0).then_some(p),
            Node::End => return (p == s.len()).then_some(p),
            Node::Word => return (word(p.checked_sub(1).and_then(|i| s.get(i))) != word(s.get(p))).then_some(p),
            Node::Group(_) | Node::Star(_) => false,
        };
        ok.then_some(p + 1)
    }
}

fn needles(seq: &[Node]) -> Option<Vec<String>> {
    let lit = |n: &Node| if let Node::Char(c) = n { Some(*c) } else { None };
    match seq.first()? {
        Node::Word | Node::Start => needles(seq.get(1..)?),
        Node::Char(_) => Some(vec![seq.iter().map_while(lit).collect()]),
        Node::Group(alts) => alts
            .iter()
            .map(|a| needles(a))
            .collect::<Option<Vec<_>>>()
            .map(|v| v.concat()),
        _ => None,
    }
}

fn nullable(n: &Node) -> bool {
    match n {
        Node::Char(_) | Node::Any | Node::Class(..) => false,
        Node::Start | Node::End | Node::Word | Node::Star(_) => true,
        Node::Group(alts) => alts.iter().any(|a| a.iter().all(nullable)),
    }
}

fn alts(cs: &mut Peekable<Chars>, inner: bool) -> std::result::Result<Vec<Vec<Node>>, String> {
    let (mut all, mut seq) = (vec![], vec![]);
    loop {
        let Some(c) = cs.next() else {
            all.push(seq);
            return if inner { Err("an unclosed `(`".into()) } else { Ok(all) };
        };
        let node = match c {
            '|' => {
                all.push(std::mem::take(&mut seq));
                continue;
            }
            ')' if inner => {
                all.push(seq);
                return Ok(all);
            }
            ')' => return Err("a `)` with no `(`".into()),
            '(' => {
                if cs.next_if_eq(&'?').is_some() && cs.next() != Some(':') {
                    return Err("only `(?:` groups are supported".into());
                }
                Node::Group(alts(cs, true)?)
            }
            '[' => class(cs)?,
            '\\' => escape(cs.next())?,
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '{' | '}' => return Err("counted repeats `{n}` are not supported".into()),
            '*' | '+' | '?' => {
                let Some(last) = seq.pop() else {
                    return Err(format!("`{c}` repeats nothing"));
                };
                if c != '?' && nullable(&last) {
                    return Err(format!("`{c}` repeats something that can match nothing"));
                }
                match c {
                    '?' => Node::Group(vec![vec![last], vec![]]),
                    '+' => {
                        seq.push(last.clone());
                        Node::Star(Box::new(last))
                    }
                    _ => Node::Star(Box::new(last)),
                }
            }
            c => Node::Char(c),
        };
        seq.push(node);
    }
}

fn ranges(c: char) -> Option<Vec<(char, char)>> {
    match c {
        'd' => Some(vec![('0', '9')]),
        'w' => Some(vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')]),
        's' => Some(vec![(' ', ' '), ('\t', '\r')]),
        _ => None,
    }
}

fn literal(c: Option<char>) -> std::result::Result<char, String> {
    match c {
        Some('n') => Ok('\n'),
        Some('t') => Ok('\t'),
        Some(c) if c.is_ascii_punctuation() => Ok(c),
        Some(c) => Err(format!("`\\{c}` is not supported")),
        None => Err("a trailing `\\`".into()),
    }
}

fn escape(c: Option<char>) -> std::result::Result<Node, String> {
    match c {
        Some('b') => Ok(Node::Word),
        Some(r) if ranges(r).is_some() => Ok(Node::Class(ranges(r).unwrap_or_default(), false)),
        c => literal(c).map(Node::Char),
    }
}

fn class(cs: &mut Peekable<Chars>) -> std::result::Result<Node, String> {
    let neg = cs.next_if_eq(&'^').is_some();
    let mut r = vec![];
    let mut first = true;
    loop {
        let c = match cs.next() {
            None => return Err("an unclosed `[`".into()),
            Some(']') if !first => return Ok(Node::Class(r, neg)),
            Some('\\') => match cs.next() {
                Some(x) if ranges(x).is_some() => {
                    r.extend(ranges(x).unwrap_or_default());
                    first = false;
                    continue;
                }
                x => literal(x)?,
            },
            Some(c) => c,
        };
        first = false;
        let mut ahead = cs.clone();
        if ahead.next() == Some('-') && ahead.peek().is_some_and(|x| *x != ']') {
            cs.next();
            let hi = cs.next().unwrap_or(c);
            if hi < c {
                return Err(format!("the range `{c}-{hi}` runs backwards"));
            }
            r.push((c, hi));
        } else {
            r.push((c, c));
        }
    }
}
