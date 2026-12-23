#[derive(Clone, Copy)]
pub(super) enum Count {
    Bytes,
    Words,
    Lines,
}
pub(super) enum Filter {
    Sort {
        reverse: bool,
        numeric: bool,
    },
    Limit {
        tail: bool,
        count: usize,
    },
    Count(Count),
    Match {
        pattern: regex::Regex,
        number: bool,
        invert: bool,
    },
}
fn short(flags: &str, valid: &str) -> bool {
    flags
        .strip_prefix('-')
        .is_some_and(|s| !s.is_empty() && s.chars().all(|c| valid.contains(c)))
}
pub(super) fn filters(args: &[&str]) -> Option<(Filter, usize)> {
    let flags = args.get(1).copied().unwrap_or_default();
    match args[0] {
        "sort" => {
            let mut n = 1;
            let mut reverse = false;
            let mut numeric = false;
            while n < args.len() && short(args[n], "rnh") {
                reverse |= args[n].contains('r');
                numeric |= args[n].contains(['n', 'h']);
                n += 1
            }
            Some((Filter::Sort { reverse, numeric }, n))
        }
        "wc" => Some((
            Filter::Count(match flags {
                "-c" => Count::Bytes,
                "-w" => Count::Words,
                "-l" => Count::Lines,
                _ => return None,
            }),
            2,
        )),
        "head" | "tail" => {
            let (n, offset) = if flags == "-n" {
                (args.get(2)?.parse().ok()?, 3)
            } else if let Some(s) = flags.strip_prefix('-') {
                (s.trim_start_matches('n').parse().ok()?, 2)
            } else {
                (10, 1)
            };
            (n <= 2048).then_some((
                Filter::Limit {
                    tail: args[0] == "tail",
                    count: n,
                },
                offset,
            ))
        }
        "grep" | "rg" => {
            let mut n = 1;
            let mut flags = String::new();
            while n < args.len() && short(args[n], "invEFrR") {
                flags.push_str(args[n]);
                n += 1
            }
            if args.get(n) == Some(&"--") {
                n += 1
            }
            let pat = *args.get(n)?;
            if pat.starts_with('-') || pat.len() > 1024 {
                return None;
            }
            let p = if flags.contains('F') {
                regex::escape(pat)
            } else {
                pat.to_string()
            };
            let pattern = regex::RegexBuilder::new(&p)
                .size_limit(1_000_000)
                .case_insensitive(flags.contains('i'))
                .build()
                .ok()?;
            Some((
                Filter::Match {
                    pattern,
                    number: flags.contains('n'),
                    invert: flags.contains('v'),
                },
                n + 1,
            ))
        }
        _ => None,
    }
}
pub(super) fn measure(args: &[&str]) -> Option<(Vec<String>, usize, bool)> {
    let mut human = false;
    let mut depth = None;
    let mut end = false;
    let mut paths = vec![];
    let mut it = args.iter().copied();
    while let Some(arg) = it.next() {
        if end || !arg.starts_with('-') {
            paths.push(arg.to_owned());
            continue;
        }
        if arg == "--" {
            end = true;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--max-depth=") {
            depth = Some(bounded(value)?);
            continue;
        }
        if arg == "-" {
            return None;
        }
        for (idx, flag) in arg[1..].char_indices() {
            match flag {
                'k' => human = false,
                'h' => human = true,
                's' => depth = Some(0),
                'd' => {
                    let rest = &arg[idx + 2..];
                    depth = Some(bounded(if rest.is_empty() { it.next()? } else { rest })?);
                    break;
                }
                _ => return None,
            }
        }
    }
    if paths.is_empty() {
        paths.push(".".into())
    }
    (paths.len() <= 16).then_some((paths, depth.unwrap_or(4), human))
}
fn bounded(s: &str) -> Option<usize> {
    s.parse().ok().filter(|v| (1..=4).contains(v))
}
#[derive(Default)]
pub(super) struct Listing {
    pub hidden: bool,
    pub long: bool,
    pub recursive: bool,
    pub pattern: Option<regex::Regex>,
    pub directory: Option<bool>,
}
pub(super) fn listing<'a>(args: &[&'a str]) -> Option<(&'a str, usize, Listing)> {
    let mut item = Listing::default();
    let mut dir = None;
    let mut depth = 1;
    let mut it = args[1..].iter().copied();
    if args[0] == "ls" {
        while let Some(a) = it.next() {
            if short(a, "alA1h") {
                item.hidden |= a.contains(['a', 'A']);
                item.long |= a.contains('l')
            } else if a == "--" {
                dir = Some(it.next()?);
                if it.next().is_some() {
                    return None;
                }
                break;
            } else if a.starts_with('-') || dir.replace(a).is_some() {
                return None;
            }
        }
    } else {
        item.hidden = true;
        item.recursive = true;
        depth = 8;
        while let Some(a) = it.next() {
            match a {
                "-maxdepth" => depth = it.next()?.parse().ok().filter(|n| (1..=8).contains(n))?,
                "-type" => {
                    item.directory = Some(match it.next()? {
                        "d" => true,
                        "f" => false,
                        _ => return None,
                    })
                }
                "-name" | "-iname" => {
                    let p = regex::escape(it.next()?)
                        .replace("\\*", ".*")
                        .replace("\\?", ".");
                    item.pattern = Some(
                        regex::RegexBuilder::new(&format!("^{p}$"))
                            .case_insensitive(a == "-iname")
                            .size_limit(500_000)
                            .build()
                            .ok()?,
                    );
                }
                "-print" => (),
                _ if !a.starts_with('-') && !a.contains('*') && dir.is_none() => dir = Some(a),
                _ => return None,
            }
        }
    }
    Some((dir.unwrap_or("."), depth, item))
}
impl Filter {
    pub(super) fn apply(&self, data: &str, unknown: bool) -> String {
        let mut lines = data.lines().collect::<Vec<_>>();
        match self {
            Self::Count(mode) => {
                if unknown {
                    return "无法确认占用\n".into();
                }
                let n = match mode {
                    Count::Bytes => data.len(),
                    Count::Words => data.split_whitespace().count(),
                    Count::Lines => data.bytes().filter(|b| *b == b'\n').count(),
                };
                return format!("{n}\n");
            }
            Self::Match {
                pattern,
                number,
                invert,
            } => {
                let mut out = String::new();
                for (i, line) in lines.iter().enumerate() {
                    if pattern.is_match(line) != *invert {
                        if *number {
                            out.push_str(&format!("{}:", i + 1))
                        }
                        out.push_str(line);
                        out.push('\n')
                    }
                }
                return out;
            }
            Self::Sort { numeric, reverse } => {
                if *numeric {
                    lines.sort_by_key(|l| {
                        l.split_whitespace()
                            .next()
                            .and_then(|s| s.parse::<i64>().ok())
                            .unwrap_or(0)
                    })
                } else {
                    lines.sort()
                }
                if *reverse {
                    lines.reverse()
                }
            }
            Self::Limit { count, tail } => {
                if *tail {
                    lines.drain(..lines.len().saturating_sub(*count));
                } else {
                    lines.truncate(*count)
                }
            }
        }
        lines.into_iter().map(|l| format!("{l}\n")).collect()
    }
}
#[cfg(target_os = "macos")]
impl Filter {
    pub(super) fn stage(&self) -> Option<peer_sandbox::sandbox::read_only::Prepared> {
        use peer_sandbox::sandbox::read_only::Stage;
        match self {
            Self::Count(Count::Lines) => Stage::Lines,
            Self::Count(Count::Bytes) => Stage::Bytes,
            Self::Count(Count::Words) => Stage::Words,
            Self::Limit { tail, count } => {
                if *tail {
                    Stage::Tail(*count as u16)
                } else {
                    Stage::Head(*count as u16)
                }
            }
            Self::Sort { numeric, reverse } => Stage::Sort {
                numeric: *numeric,
                reverse: *reverse,
            },
            Self::Match { .. } => return None,
        }
        .prepare()
    }
}
