//! 搜索语句只解析一次。先按名称中的字节集合排除不可能的项，再做精确匹配。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    All,
    File,
    Folder,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Column {
    Name,
    Path,
    Size,
    Modified,
}

#[derive(Default, Clone)]
pub(super) struct Input {
    pub text: String,
    pub kind: Kind,
    pub paths: bool,
    pub order: Option<(Column, bool)>,
}

struct Term {
    value: String,
    negative: bool,
    path: bool,
    glob: bool,
    suffix: bool,
}
#[derive(Default)]
pub(super) struct Query {
    file: bool,
    folder: bool,
    extensions: Vec<String>,
    terms: Vec<Term>,
    mask: u64,
    use_path: bool,
}

pub(super) fn mask(bytes: &str) -> u64 {
    let mut bits = 0;
    for b in bytes.bytes() {
        bits |= 1u64 << (b & 63)
    }
    bits
}

impl Input {
    pub fn parse(&self) -> Query {
        let mut q = Query {
            file: self.kind == Kind::File,
            folder: self.kind == Kind::Folder,
            ..Default::default()
        };
        let mut quoted = false;
        let mut word = String::new();
        for c in self.text.to_lowercase().chars().chain(['\0']) {
            match c {
                '"' => quoted = !quoted,
                c if c == '\0' || (!quoted && c.is_whitespace()) => {
                    let mut v = word.as_str();
                    if let Some(rest) = v.strip_prefix("file:") {
                        q.file = true;
                        v = rest
                    } else if let Some(rest) = v.strip_prefix("folder:") {
                        q.folder = true;
                        v = rest
                    }
                    if let Some(list) = v.strip_prefix("ext:") {
                        q.file = true;
                        q.extensions.extend(
                            list.split([';', ','])
                                .map(|e| e.trim_start_matches('.'))
                                .filter(|e| !e.is_empty())
                                .map(str::to_owned),
                        );
                    } else if !v.is_empty() {
                        let negative = v.starts_with('!') && v.len() > 1;
                        if negative {
                            v = &v[1..]
                        }
                        let path = self.paths || v.starts_with("path:") || v.contains(['\\', '/']);
                        let value = v.strip_prefix("path:").unwrap_or(v).replace('/', "\\");
                        let glob = value.contains(['*', '?']);
                        let suffix = value
                            .strip_prefix('*')
                            .is_some_and(|s| !s.contains(['*', '?']));
                        if !negative && !path {
                            for part in value.split(['*', '?']) {
                                q.mask |= mask(part);
                            }
                        }
                        q.use_path |= path;
                        q.terms.push(Term {
                            value,
                            negative,
                            path,
                            glob,
                            suffix,
                        });
                    }
                    word.clear();
                }
                _ => word.push(c),
            }
        }
        q
    }
}

impl Query {
    pub fn matches(
        &self,
        parent: &str,
        name: &str,
        folder: bool,
        bits: u64,
        scratch: &mut String,
    ) -> bool {
        if self.file && folder || self.folder && !folder || self.mask & bits != self.mask {
            return false;
        }
        if !self.extensions.is_empty()
            && !name
                .rsplit_once('.')
                .is_some_and(|(_, ext)| self.extensions.iter().any(|e| e == ext))
        {
            return false;
        }
        if self.use_path {
            scratch.clear();
            scratch.push_str(parent);
            if !parent.ends_with('\\') {
                scratch.push('\\')
            }
            scratch.push_str(name);
        }
        for term in &self.terms {
            let text = if term.path { scratch.as_str() } else { name };
            let found = if term.suffix {
                text.ends_with(&term.value[1..])
            } else if term.glob {
                wildcard(text, &term.value)
            } else {
                text.contains(&term.value)
            };
            if term.negative == found {
                return false;
            }
        }
        true
    }
}

// 只回退到最近的星号。问号跳过一个 Unicode 字符，不按 UTF-8 字节计数。
fn wildcard(mut text: &str, mut pattern: &str) -> bool {
    let mut star = None;
    while !text.is_empty() {
        if let Some(rest) = pattern.strip_prefix('*') {
            pattern = rest;
            if rest.is_empty() {
                return true;
            }
            star = Some((text, rest));
        } else if pattern.starts_with('?') || pattern.chars().next() == text.chars().next() {
            pattern = &pattern[pattern.chars().next().unwrap().len_utf8()..];
            text = &text[text.chars().next().unwrap().len_utf8()..];
        } else if let Some((retry, rest)) = star {
            text = &retry[retry.chars().next().unwrap().len_utf8()..];
            pattern = rest;
            star = Some((text, rest));
        } else {
            return false;
        }
    }
    pattern.trim_matches('*').is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_and_paths_are_independent() {
        let check = |q: &str, file: bool, paths: bool| {
            Input {
                text: q.into(),
                paths,
                ..Default::default()
            }
            .parse()
            .matches(
                r"c:\work\my docs",
                "报告 v2.pdf",
                !file,
                mask("报告 v2.pdf"),
                &mut String::new(),
            )
        };
        for s in [
            "报告 V2",
            r#""my docs" 报告"#,
            r"c:/work/ 报告 ext:doc;PDF",
            r#"path:"my docs" !草稿"#,
            "file:报告 ext:pdf",
            "??*.pdf",
        ] {
            assert!(check(s, true, s.starts_with('"')), "{s}");
        }
        for s in [
            "folder:",
            "ext:png",
            "报告 !v2",
            "work",
            "?.pdf",
            r#""报告 v3""#,
        ] {
            assert!(!check(s, true, false), "{s}")
        }
        assert!(check("folder:报告", false, false));
        assert!(!check("file:", false, false));
        assert!(wildcard("一二三.txt", "?*三.*"));
        assert!(!wildcard("xyz", "*x*y*a"));
    }
}
