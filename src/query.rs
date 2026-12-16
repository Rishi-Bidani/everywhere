//! Query parsing and matching.
//!
//! `report 2025`, `"two words"`, `*.pdf`, `ext:png,jpg`, `file:`, `folder:`, `src\main`, `!backup`.
//!
//! Names are matched apart from their folders, as each distinct name is only looked at once.
//! See `path_pattern` for how whole paths are matched that way.

use memchr::memmem::Finder;

use crate::glob::Glob;
use crate::index::DirId;
use crate::path_pattern::PathPatterns;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Category {
    #[default]
    All,
    Folders,
    Documents,
    Images,
    Video,
    Audio,
    Code,
    Apps,
}

impl Category {
    pub const ALL: [Category; 8] =
        [Self::All, Self::Folders, Self::Documents, Self::Images, Self::Video, Self::Audio, Self::Code, Self::Apps];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Folders => "Folders",
            Self::Documents => "Documents",
            Self::Images => "Images",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Code => "Code",
            Self::Apps => "Apps",
        }
    }

    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::All | Self::Folders => &[],
            Self::Documents => &[
                "pdf", "doc", "docx", "txt", "md", "rtf", "odt", "xls", "xlsx", "csv", "ods", "ppt", "pptx", "odp",
                "epub",
            ],
            Self::Images => &[
                "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff", "heic", "avif", "psd", "raw",
                "dng",
            ],
            Self::Video => &["mp4", "mkv", "mov", "avi", "webm", "wmv", "m4v", "flv", "mpg", "mpeg", "m2ts"],
            Self::Audio => &["mp3", "wav", "flac", "ogg", "m4a", "aac", "wma", "opus", "aiff", "mid"],
            Self::Code => &[
                "rs", "c", "cc", "cpp", "h", "hpp", "cs", "py", "js", "jsx", "ts", "tsx", "go", "java", "kt", "swift",
                "rb", "php", "lua", "html", "css", "scss", "json", "toml", "yaml", "yml", "xml", "sql", "sh", "ps1",
                "gd", "zig",
            ],
            Self::Apps => &["exe", "lnk", "msi", "appx", "msix", "bat", "cmd", "appref-ms"],
        }
    }

    /// Classifies a lowercase extension.
    pub fn of_extension(ext: &str) -> Self {
        Self::ALL.into_iter().find(|c| c.extensions().contains(&ext)).unwrap_or(Self::All)
    }
}

fn extension(name: &[u8]) -> Option<&[u8]> {
    let dot = memchr::memrchr(b'.', name)?;
    Some(&name[dot + 1..])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Any,
    File,
    Folder,
}

struct NameTerm {
    text: String,
    is_literal: bool,
    pattern: Glob,
    negated: bool,
}

/// How good a name is, independent of the entries using it. Lower is better and zero is no match.
pub(crate) type NameScore = u16;
pub(crate) const NO_MATCH: NameScore = 0;

const RANK_SHIFT: u32 = 9;
const NOT_APP: u16 = 1 << 8;

pub struct Query {
    terms: Vec<NameTerm>,
    paths: PathPatterns,
    extensions: Vec<Vec<u8>>,
    category: Category,
    kind: Kind,
    /// Names must be fully lowercased when the query has non-ASCII letters.
    unicode: bool,
    /// Every matching name contains this, so the search can jump straight between occurrences.
    anchor: Option<Finder<'static>>,
    /// Only entries somewhere inside this folder match.
    within: Option<DirId>,
}

impl Query {
    pub fn parse(text: &str, category: Category) -> Self {
        let text = text.to_lowercase();
        let mut kind = if category == Category::Folders { Kind::Folder } else { Kind::Any };
        let mut extensions = Vec::new();
        let mut terms = Vec::new();
        let mut paths = PathPatterns::default();

        for (word, quoted) in words(&text) {
            let mut word = word.as_str();
            if !quoted {
                if let Some(list) = word.strip_prefix("ext:") {
                    extensions.extend(
                        list.split([',', ';'])
                            .map(|e| e.trim_start_matches('.'))
                            .filter(|e| !e.is_empty())
                            .map(|e| e.as_bytes().to_vec()),
                    );
                    continue;
                }
                if let Some(rest) = word.strip_prefix("file:") {
                    kind = Kind::File;
                    word = rest;
                } else if let Some(rest) = word.strip_prefix("folder:") {
                    kind = Kind::Folder;
                    word = rest;
                }
            }
            let negated = !quoted && word.starts_with('!');
            if negated {
                word = &word[1..];
            }
            if word.is_empty() {
                continue;
            }
            let word = word.replace('/', "\\");
            let has_wildcard = word.contains(['*', '?']);

            if word.contains('\\') {
                // Paths can't contain wildcard characters, so a quoted one matches nothing.
                if quoted && has_wildcard {
                    paths.add_impossible(negated);
                } else {
                    paths.add(&word, negated);
                }
            } else {
                let is_literal = quoted || !has_wildcard;
                let pattern = if is_literal {
                    Glob::Contains(Box::new(Finder::new(word.as_bytes()).into_owned()))
                } else {
                    Glob::new(&word)
                };
                terms.push(NameTerm { text: word, is_literal, pattern, negated });
            }
        }

        let mut candidates: Vec<String> = terms
            .iter()
            .filter(|t| !t.negated)
            .flat_map(|t| match t.is_literal {
                true => vec![t.text.clone()],
                false => t.text.split(['*', '?']).map(str::to_owned).collect(),
            })
            .filter(|s| !s.is_empty() && s.is_ascii())
            .collect();
        if let [ext] = extensions.as_slice()
            && ext.is_ascii()
        {
            candidates.push(format!(".{}", String::from_utf8_lossy(ext)));
        }
        let anchor = candidates.iter().max_by_key(|s| s.len()).map(|s| Finder::new(s.as_bytes()).into_owned());

        Self { terms, paths, extensions, category, kind, unicode: !text.is_ascii(), anchor, within: None }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
            && self.paths.is_empty()
            && self.extensions.is_empty()
            && self.kind == Kind::Any
            && self.category == Category::All
    }

    /// Narrows the search to what is somewhere inside `folder`.
    pub fn within(self, folder: DirId) -> Self {
        Self { within: Some(folder), ..self }
    }

    pub(crate) fn scope(&self) -> Option<DirId> {
        self.within
    }

    /// Plain words to highlight in result names.
    pub fn highlights(&self) -> impl Iterator<Item = &str> {
        self.terms.iter().filter(|t| t.is_literal && !t.negated).map(|t| t.text.as_str())
    }

    pub(crate) fn anchor(&self) -> Option<&Finder<'static>> {
        self.anchor.as_ref()
    }

    pub(crate) fn paths(&self) -> Option<&PathPatterns> {
        (!self.paths.is_empty()).then_some(&self.paths)
    }

    /// Finishes lowercasing something already ASCII-lowercased, if the query needs that.
    fn fold<'a>(&self, text: &'a [u8], storage: &'a mut String) -> &'a [u8] {
        if self.unicode && !text.is_ascii() {
            *storage = String::from_utf8_lossy(text).to_lowercase();
            storage.as_bytes()
        } else {
            text
        }
    }

    /// Which path parts an ASCII-lowercased name matches.
    pub(crate) fn match_parts(&self, name: &[u8]) -> u64 {
        let mut storage = String::new();
        self.paths.match_parts(self.fold(name, &mut storage))
    }

    /// Scores an ASCII-lowercased name.
    pub(crate) fn match_name(&self, name: &[u8]) -> NameScore {
        let mut storage = String::new();
        let name = self.fold(name, &mut storage);
        let ext = extension(name);

        if !self.extensions.is_empty() && !ext.is_some_and(|ext| self.extensions.iter().any(|e| e == ext)) {
            return NO_MATCH;
        }
        let category = self.category.extensions();
        if !category.is_empty() && !ext.is_some_and(|ext| category.iter().any(|e| e.as_bytes() == ext)) {
            return NO_MATCH;
        }
        if self.terms.iter().any(|term| term.pattern.matches(name) == term.negated) {
            return NO_MATCH;
        }

        // Exact name or stem, prefix, word start, substring; then apps and folders; then shorter.
        let mut rank = 4u16;
        if let Some(term) = self.terms.iter().find(|t| !t.negated)
            && let Glob::Contains(finder) = &term.pattern
            && term.is_literal
            && let Some(at) = finder.find(name)
        {
            let end = at + finder.needle().len();
            let stem = end == name.len() || (name[end] == b'.' && !name[end + 1..].contains(&b'.'));
            rank = if at == 0 && stem {
                0
            } else if at == 0 {
                1
            } else if !name[at - 1].is_ascii_alphanumeric() {
                2
            } else {
                3
            };
        }
        let app = if matches!(ext, Some(b"exe" | b"lnk")) { 0 } else { NOT_APP };
        (rank << RANK_SHIFT) | app | name.len().clamp(1, 255) as u16
    }

    /// The final score of an entry whose name matched.
    #[inline]
    pub(crate) fn match_entry(&self, name: NameScore, is_dir: bool) -> Option<u32> {
        let allowed = if is_dir {
            self.kind != Kind::File && self.extensions.is_empty() && self.category.extensions().is_empty()
        } else {
            self.kind != Kind::Folder
        };
        if !allowed {
            return None;
        }
        let kind = if is_dir {
            1
        } else if name & NOT_APP == 0 {
            0
        } else {
            2
        };
        Some(((name >> RANK_SHIFT) as u32) << 10 | kind << 8 | (name & 0xff) as u32)
    }
}

/// Splits on whitespace outside quotes. The flag says whether the word started with a quote.
fn words(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut word = String::new();
    let (mut in_quotes, mut quoted) = (false, false);
    for c in text.chars() {
        if c == '"' {
            quoted |= word.is_empty();
            in_quotes = !in_quotes;
        } else if c.is_whitespace() && !in_quotes {
            if !word.is_empty() {
                out.push((std::mem::take(&mut word), quoted));
            }
            quoted = false;
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push((word, quoted));
    }
    out
}
