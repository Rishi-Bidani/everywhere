//! Path matching without ever spelling out a path.
//!
//! A pattern like `*src\*.rs*` can only be at a few positions when one folder name ends and the next
//! begins: at a star, or just after a backslash or `?`. Those positions are the states. Getting
//! between two states across one name is a small glob on that name alone, a part.
//!
//! So each distinct name is tested against the parts once, each folder's states follow from its
//! parent's in a few bit operations, and an entry matches if a state of its folder plus its own name
//! finishes the pattern. States and parts are bits in a u64.

use crate::glob::Glob;

const MAX_BITS: usize = 64;

struct Step {
    from: u64,
    to: u64,
    /// Zero if any name will do.
    part: u64,
}

struct Term {
    /// Finishing steps, as (state, part).
    accept: Vec<(u64, u64)>,
    negated: bool,
}

#[derive(Default)]
pub struct PathPatterns {
    terms: Vec<Term>,
    steps: Vec<Step>,
    parts: Vec<Glob>,
    part_text: Vec<String>,
    state_count: usize,
    start: u64,
}

impl PathPatterns {
    /// Adds `*word*`. A word too complex to track matches nothing.
    pub fn add(&mut self, word: &str, negated: bool) {
        let mut accept = Vec::new();
        self.compile(word, &mut accept);
        self.terms.push(Term { accept, negated });
    }

    /// Adds a term that nothing matches.
    pub fn add_impossible(&mut self, negated: bool) {
        self.terms.push(Term { accept: Vec::new(), negated });
    }

    fn compile(&mut self, word: &str, accept: &mut Vec<(u64, u64)>) {
        let mut pattern: Vec<char> = format!("*{word}*").chars().collect();
        pattern.dedup_by(|a, b| *a == '*' && *b == '*');
        let after_separator = |at: usize| at > 0 && matches!(pattern[at - 1], '\\' | '?');
        let positions: Vec<usize> =
            (0..pattern.len()).filter(|&at| pattern[at] == '*' || after_separator(at)).collect();
        if self.state_count + positions.len() > MAX_BITS {
            return;
        }
        let first_state = self.state_count;
        self.state_count += positions.len();
        self.start |= 1 << first_state;
        let state = |index: usize| 1u64 << (first_state + index);

        for (i, &from) in positions.iter().enumerate() {
            for (j, &to) in positions.iter().enumerate().skip(i) {
                // A star can swallow the backslash after the name. Otherwise the pattern has to spell it.
                let through_star = (pattern[to] == '*').then_some(to + 1);
                let through_separator = (after_separator(to) && from < to - 1).then(|| to - 1);
                for end in [through_star, through_separator].into_iter().flatten() {
                    if let Some(part) = self.part(&pattern[from..end]) {
                        self.steps.push(Step { from: state(i), to: state(j), part });
                    }
                }
            }
            if let Some(part) = self.part(&pattern[from..]) {
                accept.push((state(i), part));
            }
        }
    }

    /// The bit for a part, or `None` if no name can match it.
    fn part(&mut self, pattern: &[char]) -> Option<u64> {
        if pattern.contains(&'\\') {
            return None;
        }
        if pattern == ['*'] {
            return Some(0);
        }
        let text: String = pattern.iter().collect();
        let at = match self.part_text.iter().position(|known| *known == text) {
            Some(at) => at,
            None if self.parts.len() < MAX_BITS => {
                self.parts.push(Glob::new(&text));
                self.part_text.push(text);
                self.parts.len() - 1
            }
            None => return None,
        };
        Some(1 << at)
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn part_bits(&self) -> usize {
        self.parts.len()
    }

    pub fn state_bits(&self) -> usize {
        self.state_count
    }

    /// The states before the first name of a path.
    pub fn start(&self) -> u64 {
        self.start
    }

    /// Which parts a lowercased name matches.
    pub fn match_parts(&self, name: &[u8]) -> u64 {
        self.parts.iter().enumerate().fold(0, |bits, (i, part)| bits | ((part.matches(name) as u64) << i))
    }

    /// The states after descending into a folder whose name matched `parts`.
    #[inline]
    pub fn descend(&self, states: u64, parts: u64) -> u64 {
        self.steps.iter().fold(0, |next, step| {
            if states & step.from != 0 && parts & step.part == step.part { next | step.to } else { next }
        })
    }

    /// Whether an entry whose name matched `parts`, in a folder with `states`, satisfies every term.
    #[inline]
    pub fn matches(&self, states: u64, parts: u64) -> bool {
        self.terms.iter().all(|term| {
            let found = term.accept.iter().any(|&(state, part)| states & state != 0 && parts & part == part);
            found != term.negated
        })
    }
}
