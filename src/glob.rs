//! Wildcard patterns, with fast paths for the shapes searches usually have.

use memchr::memmem::Finder;

pub enum Glob {
    Any,
    Exact(Box<[u8]>),
    Starts(Box<[u8]>),
    Ends(Box<[u8]>),
    Contains(Box<Finder<'static>>),
    General(Box<[char]>),
}

impl Glob {
    /// `*` is any run of characters and `?` is any one character.
    pub fn new(pattern: &str) -> Self {
        let inner = pattern.trim_start_matches('*');
        let open_start = inner.len() < pattern.len();
        let core = inner.trim_end_matches('*');
        let open_end = core.len() < inner.len();

        if core.is_empty() && (open_start || open_end) {
            return Self::Any;
        }
        if core.contains(['*', '?']) {
            return Self::General(pattern.chars().collect());
        }
        let text = core.as_bytes();
        match (open_start, open_end) {
            (false, false) => Self::Exact(text.into()),
            (false, true) => Self::Starts(text.into()),
            (true, false) => Self::Ends(text.into()),
            (true, true) => Self::Contains(Box::new(Finder::new(text).into_owned())),
        }
    }

    #[inline]
    pub fn matches(&self, text: &[u8]) -> bool {
        match self {
            Self::Any => true,
            Self::Exact(want) => text == &**want,
            Self::Starts(want) => text.starts_with(want),
            Self::Ends(want) => text.ends_with(want),
            Self::Contains(finder) => finder.find(text).is_some(),
            Self::General(pattern) => backtrack(pattern, &String::from_utf8_lossy(text)),
        }
    }
}

fn backtrack(pattern: &[char], text: &str) -> bool {
    let (mut p, mut t) = (0, text.chars());
    let mut retry: Option<(usize, std::str::Chars)> = None;
    loop {
        if pattern.get(p) == Some(&'*') {
            p += 1;
            retry = Some((p, t.clone()));
            continue;
        }
        let mut next = t.clone();
        match next.next() {
            None => return p == pattern.len(),
            Some(c) if pattern.get(p).is_some_and(|&x| x == '?' || x == c) => {
                p += 1;
                t = next;
            }
            Some(_) => {
                let Some((after_star, from)) = retry.as_mut() else { return false };
                from.next();
                p = *after_star;
                t = from.clone();
            }
        }
    }
}
