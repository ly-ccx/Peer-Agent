#[derive(Clone, Copy)]
pub(super) enum Count {
    Bytes,
    Words,
    Lines,
}

#[derive(Clone, Copy)]
pub(super) enum LineRange {
    Single(usize),
    Last,
    Range(usize, Option<usize>),
}

#[derive(Clone, Copy, Default)]
pub(super) struct MatchOpts {
    pub number: bool,
    pub invert: bool,
    pub list_files: bool,
    pub count_only: bool,
    pub word_match: bool,
    pub only_matching: bool,
    pub quiet: bool,
    pub with_filename: bool,
    pub no_filename: bool,
    pub before: usize,
    pub after: usize,
    pub max_count: Option<usize>,
    pub files_only: bool,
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
    NumberLines {
        all: bool,
    },
    SedPrint(Vec<LineRange>),
    Cut {
        delim: char,
        fields: Vec<(usize, Option<usize>)>,
        by_chars: bool,
    },
    Uniq {
        count: bool,
        dup_only: bool,
        unique_only: bool,
    },
    Match {
        pattern: regex::Regex,
        opts: MatchOpts,
        globs: Vec<String>,
    },
}

fn short(flags: &str, valid: &str) -> bool {
    flags
        .strip_prefix('-')
        .is_some_and(|s| !s.is_empty() && s.chars().all(|c| valid.contains(c)))
}

fn parse_bounded_usize(raw: &str, max: usize) -> Option<usize> {
    raw.parse::<usize>().ok().filter(|v| *v <= max)
}

fn parse_sed_ranges(expr: &str) -> Option<Vec<LineRange>> {
    let mut out = Vec::new();
    for part in expr.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let body = part.strip_suffix('p')?.trim();
        if body == "$" {
            out.push(LineRange::Last);
        } else if let Some((start_s, end_s)) = body.split_once(',') {
            let start = start_s.trim().parse::<usize>().ok().filter(|n| *n >= 1)?;
            let end_s = end_s.trim();
            let end = if end_s == "$" {
                None
            } else {
                let e = end_s.parse::<usize>().ok().filter(|n| *n >= start)?;
                Some(e)
            };
            out.push(LineRange::Range(start, end));
        } else {
            let n = body.parse::<usize>().ok().filter(|n| *n >= 1)?;
            out.push(LineRange::Single(n));
        }
    }
    (!out.is_empty()).then_some(out)
}

fn parse_cut_spec(spec: &str) -> Option<Vec<(usize, Option<usize>)>> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if let Some((a, b)) = part.split_once('-') {
            let start = if a.is_empty() {
                1
            } else {
                a.parse::<usize>().ok().filter(|n| *n >= 1)?
            };
            let end = if b.is_empty() {
                None
            } else {
                Some(b.parse::<usize>().ok().filter(|n| *n >= start)?)
            };
            out.push((start, end));
        } else {
            let n = part.parse::<usize>().ok().filter(|n| *n >= 1)?;
            out.push((n, Some(n)));
        }
    }
    (!out.is_empty()).then_some(out)
}

pub(super) fn glob_matches(glob: &str, path: &str) -> bool {
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    let candidate = if glob.contains('/') { path } else { name };
    let mut re = String::from("^");
    for ch in glob.chars() {
        match ch {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            '.' | '+' | '(' | ')' | '|' | '^' | '$' | '{' | '}' | '[' | ']' | '\\' => {
                re.push('\\');
                re.push(ch);
            }
            c => re.push(c),
        }
    }
    re.push('$');
    regex::RegexBuilder::new(&re)
        .size_limit(200_000)
        .build()
        .is_ok_and(|r| r.is_match(candidate))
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
        "nl" => {
            let mut n = 1;
            let mut all = false;
            while n < args.len() && args[n].starts_with('-') {
                match args[n] {
                    "-ba" => {
                        all = true;
                        n += 1;
                    }
                    "-bt" | "-nln" | "-nrz" | "-nrn" => n += 1,
                    "-b" => {
                        let mode = *args.get(n + 1)?;
                        match mode {
                            "a" => all = true,
                            "t" => {}
                            _ => return None,
                        }
                        n += 2;
                    }
                    "-w" | "-s" => {
                        let _ = args.get(n + 1)?;
                        n += 2;
                    }
                    "--" => {
                        n += 1;
                        break;
                    }
                    _ => return None,
                }
            }
            Some((Filter::NumberLines { all }, n))
        }
        "sed" => {
            // Print-only `sed -n '<range>p'`. Strictly deny `-i`, `e`, `w`, `s`, etc.
            if args.get(1) != Some(&"-n") {
                return None;
            }
            let script = *args.get(2)?;
            if script.len() > 256 {
                return None;
            }
            let ranges = parse_sed_ranges(script)?;
            Some((Filter::SedPrint(ranges), 3))
        }
        "cut" => {
            let mut n = 1;
            let mut delim = '\t';
            let mut fields = None;
            let mut by_chars = false;
            while n < args.len() && args[n].starts_with('-') {
                let a = args[n];
                if a == "-d" {
                    let s = *args.get(n + 1)?;
                    let mut chars = s.chars();
                    delim = chars.next()?;
                    if chars.next().is_some() {
                        return None;
                    }
                    n += 2;
                } else if let Some(rest) = a.strip_prefix("-d") {
                    let mut chars = rest.chars();
                    delim = chars.next()?;
                    if chars.next().is_some() {
                        return None;
                    }
                    n += 1;
                } else if a == "-f" || a == "-c" {
                    by_chars = a == "-c";
                    fields = Some(parse_cut_spec(args.get(n + 1)?)?);
                    n += 2;
                } else if let Some(rest) = a.strip_prefix("-f") {
                    by_chars = false;
                    fields = Some(parse_cut_spec(rest)?);
                    n += 1;
                } else if let Some(rest) = a.strip_prefix("-c") {
                    by_chars = true;
                    fields = Some(parse_cut_spec(rest)?);
                    n += 1;
                } else if a == "--" {
                    n += 1;
                    break;
                } else {
                    return None;
                }
            }
            Some((
                Filter::Cut {
                    delim,
                    fields: fields?,
                    by_chars,
                },
                n,
            ))
        }
        "uniq" => {
            let mut n = 1;
            let mut count = false;
            let mut dup_only = false;
            let mut unique_only = false;
            while n < args.len() && short(args[n], "cdu") {
                count |= args[n].contains('c');
                dup_only |= args[n].contains('d');
                unique_only |= args[n].contains('u');
                n += 1;
            }
            if args.get(n) == Some(&"--") {
                n += 1;
            }
            Some((
                Filter::Uniq {
                    count,
                    dup_only,
                    unique_only,
                },
                n,
            ))
        }
        "grep" | "rg" => {
            let mut n = 1;
            let mut opts = MatchOpts::default();
            let mut insensitive = false;
            let mut fixed = false;
            let mut patterns: Vec<String> = Vec::new();
            let mut globs: Vec<String> = Vec::new();
            while n < args.len() {
                let a = args[n];
                if a == "--" {
                    n += 1;
                    break;
                }
                if a == "--pre"
                    || a.starts_with("--pre=")
                    || a == "--pre-glob"
                    || a.starts_with("--pre-glob=")
                {
                    return None;
                }
                match a {
                    "--files" if args[0] == "rg" => {
                        opts.files_only = true;
                        n += 1;
                    }
                    "--fixed-strings" => {
                        fixed = true;
                        n += 1;
                    }
                    "--ignore-case" => {
                        insensitive = true;
                        n += 1;
                    }
                    "--line-number" => {
                        opts.number = true;
                        n += 1;
                    }
                    "--invert-match" => {
                        opts.invert = true;
                        n += 1;
                    }
                    "--files-with-matches" => {
                        opts.list_files = true;
                        n += 1;
                    }
                    "--count" => {
                        opts.count_only = true;
                        n += 1;
                    }
                    "--word-regexp" => {
                        opts.word_match = true;
                        n += 1;
                    }
                    "--only-matching" => {
                        opts.only_matching = true;
                        n += 1;
                    }
                    "--quiet" => {
                        opts.quiet = true;
                        n += 1;
                    }
                    "--with-filename" => {
                        opts.with_filename = true;
                        n += 1;
                    }
                    "--no-filename" => {
                        opts.no_filename = true;
                        n += 1;
                    }
                    "--no-messages" => {
                        n += 1;
                    }
                    "-e" | "--regexp" => {
                        let p = *args.get(n + 1)?;
                        if p.len() > 1024 {
                            return None;
                        }
                        patterns.push(p.to_owned());
                        n += 2;
                    }
                    "-g" | "--glob" => {
                        let g = *args.get(n + 1)?;
                        if g.is_empty() || g.len() > 256 {
                            return None;
                        }
                        globs.push(g.to_owned());
                        n += 2;
                    }
                    "-C" | "--context" => {
                        let v = parse_bounded_usize(args.get(n + 1)?, 50)?;
                        opts.before = v;
                        opts.after = v;
                        n += 2;
                    }
                    "-A" | "--after-context" => {
                        opts.after = parse_bounded_usize(args.get(n + 1)?, 50)?;
                        n += 2;
                    }
                    "-B" | "--before-context" => {
                        opts.before = parse_bounded_usize(args.get(n + 1)?, 50)?;
                        n += 2;
                    }
                    "-m" | "--max-count" => {
                        opts.max_count = Some(parse_bounded_usize(args.get(n + 1)?, 5000)?);
                        n += 2;
                    }
                    _ if a.starts_with("--regexp=") => {
                        let p = a.strip_prefix("--regexp=")?;
                        if p.len() > 1024 {
                            return None;
                        }
                        patterns.push(p.to_owned());
                        n += 1;
                    }
                    _ if a.starts_with("--glob=") => {
                        let g = a.strip_prefix("--glob=")?;
                        if g.is_empty() || g.len() > 256 {
                            return None;
                        }
                        globs.push(g.to_owned());
                        n += 1;
                    }
                    _ if a.starts_with("--context=") => {
                        let v = parse_bounded_usize(a.strip_prefix("--context=")?, 50)?;
                        opts.before = v;
                        opts.after = v;
                        n += 1;
                    }
                    _ if a.starts_with("--after-context=") => {
                        opts.after = parse_bounded_usize(a.strip_prefix("--after-context=")?, 50)?;
                        n += 1;
                    }
                    _ if a.starts_with("--before-context=") => {
                        opts.before =
                            parse_bounded_usize(a.strip_prefix("--before-context=")?, 50)?;
                        n += 1;
                    }
                    _ if a.starts_with("--max-count=") => {
                        opts.max_count =
                            Some(parse_bounded_usize(a.strip_prefix("--max-count=")?, 5000)?);
                        n += 1;
                    }
                    _ if short(a, "invEFrRlcwoqHhS") || short(a, "s") => {
                        opts.number |= a.contains('n');
                        opts.invert |= a.contains('v');
                        opts.list_files |= a.contains('l');
                        opts.count_only |= a.contains('c');
                        opts.word_match |= a.contains('w');
                        opts.only_matching |= a.contains('o');
                        opts.quiet |= a.contains('q');
                        opts.with_filename |= a.contains('H');
                        opts.no_filename |= a.contains('h');
                        insensitive |= a.contains('i');
                        fixed |= a.contains('F');
                        n += 1;
                    }
                    _ if a.starts_with('-') => return None,
                    _ => break,
                }
            }
            if opts.files_only {
                let pattern = regex::Regex::new(".*").ok()?;
                return Some((
                    Filter::Match {
                        pattern,
                        opts,
                        globs,
                    },
                    n,
                ));
            }
            if patterns.is_empty() {
                let pat = *args.get(n)?;
                if pat.starts_with('-') || pat.len() > 1024 {
                    return None;
                }
                patterns.push(pat.to_owned());
                n += 1;
            }
            let combined = patterns
                .into_iter()
                .map(|p| {
                    let base = if fixed { regex::escape(&p) } else { p };
                    if opts.word_match {
                        format!(r"\b(?:{base})\b")
                    } else {
                        base
                    }
                })
                .collect::<Vec<_>>()
                .join("|");
            let pattern = regex::RegexBuilder::new(&combined)
                .size_limit(1_000_000)
                .case_insensitive(insensitive)
                .build()
                .ok()?;
            Some((
                Filter::Match {
                    pattern,
                    opts,
                    globs,
                },
                n,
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
    pub dir_only: bool,
    pub sort_by_size: bool,
    pub sort_by_mtime: bool,
}
pub(super) fn listing<'a>(args: &[&'a str]) -> Option<(&'a str, usize, Listing)> {
    let mut item = Listing::default();
    let mut dir = None;
    let mut depth = 1;
    let mut it = args[1..].iter().copied();
    if args[0] == "ls" {
        while let Some(a) = it.next() {
            if short(a, "alA1htSRd") {
                item.hidden |= a.contains(['a', 'A']);
                item.long |= a.contains('l');
                item.sort_by_size |= a.contains('S');
                item.sort_by_mtime |= a.contains('t');
                if a.contains('R') {
                    item.recursive = true;
                    depth = 8;
                }
                if a.contains('d') {
                    item.dir_only = true;
                    depth = 0;
                }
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
            Self::NumberLines { all } => {
                let mut out = String::new();
                let mut seq = 0usize;
                for line in &lines {
                    if *all || !line.is_empty() {
                        seq += 1;
                        out.push_str(&format!("{seq:>6}\t{line}\n"));
                    } else {
                        out.push('\n');
                    }
                }
                return out;
            }
            Self::SedPrint(ranges) => {
                let last = lines.len();
                let mut out = String::new();
                for (i, line) in lines.iter().enumerate() {
                    let lineno = i + 1;
                    let matched = ranges.iter().any(|r| match *r {
                        LineRange::Single(n) => lineno == n,
                        LineRange::Last => lineno == last,
                        LineRange::Range(start, None) => lineno >= start,
                        LineRange::Range(start, Some(end)) => lineno >= start && lineno <= end,
                    });
                    if matched {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
                return out;
            }
            Self::Cut {
                delim,
                fields,
                by_chars,
            } => {
                let mut out = String::new();
                for line in &lines {
                    if *by_chars {
                        let chars: Vec<char> = line.chars().collect();
                        let mut piece = String::new();
                        for (ci, ch) in chars.iter().enumerate() {
                            let pos = ci + 1;
                            if fields
                                .iter()
                                .any(|&(s, e)| pos >= s && e.is_none_or(|end| pos <= end))
                            {
                                piece.push(*ch);
                            }
                        }
                        out.push_str(&piece);
                        out.push('\n');
                    } else {
                        let parts: Vec<&str> = line.split(*delim).collect();
                        if parts.len() == 1 {
                            out.push_str(line);
                            out.push('\n');
                            continue;
                        }
                        let selected: Vec<&str> = parts
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| {
                                let pos = idx + 1;
                                fields
                                    .iter()
                                    .any(|&(s, e)| pos >= s && e.is_none_or(|end| pos <= end))
                            })
                            .map(|(_, s)| *s)
                            .collect();
                        let sep = delim.to_string();
                        out.push_str(&selected.join(&sep));
                        out.push('\n');
                    }
                }
                return out;
            }
            Self::Uniq {
                count,
                dup_only,
                unique_only,
            } => {
                let mut out = String::new();
                let mut i = 0;
                while i < lines.len() {
                    let mut j = i + 1;
                    while j < lines.len() && lines[j] == lines[i] {
                        j += 1;
                    }
                    let n = j - i;
                    let emit = if *dup_only {
                        n > 1
                    } else if *unique_only {
                        n == 1
                    } else {
                        true
                    };
                    if emit {
                        if *count {
                            out.push_str(&format!("{n:>7} {}\n", lines[i]));
                        } else {
                            out.push_str(lines[i]);
                            out.push('\n');
                        }
                    }
                    i = j;
                }
                return out;
            }
            Self::Match { pattern, opts, .. } => {
                let mut out = String::new();
                let mut matched_lines = Vec::<usize>::new();
                for (i, line) in lines.iter().enumerate() {
                    if pattern.is_match(line) != opts.invert {
                        matched_lines.push(i);
                        if opts.max_count.is_some_and(|max| matched_lines.len() >= max) {
                            break;
                        }
                    }
                }
                if opts.quiet {
                    return String::new();
                }
                if opts.count_only {
                    return format!("{}\n", matched_lines.len());
                }
                if opts.list_files {
                    return if matched_lines.is_empty() {
                        String::new()
                    } else {
                        "(stdin)\n".into()
                    };
                }
                if opts.only_matching && !opts.invert {
                    for i in matched_lines {
                        for m in pattern.find_iter(lines[i]) {
                            if opts.number {
                                out.push_str(&format!("{}:", i + 1));
                            }
                            out.push_str(m.as_str());
                            out.push('\n');
                        }
                    }
                    return out;
                }
                if opts.before == 0 && opts.after == 0 {
                    for i in matched_lines {
                        if opts.number {
                            out.push_str(&format!("{}:", i + 1));
                        }
                        out.push_str(lines[i]);
                        out.push('\n');
                    }
                } else {
                    let matched_set: std::collections::HashSet<usize> =
                        matched_lines.iter().copied().collect();
                    let mut included = vec![false; lines.len()];
                    for &i in &matched_lines {
                        let lo = i.saturating_sub(opts.before);
                        let hi = (i + opts.after + 1).min(lines.len());
                        for slot in &mut included[lo..hi] {
                            *slot = true;
                        }
                    }
                    for (i, line) in lines.iter().enumerate() {
                        if !included[i] {
                            continue;
                        }
                        if opts.number {
                            let sep = if matched_set.contains(&i) { ':' } else { '-' };
                            out.push_str(&format!("{}{sep}", i + 1));
                        }
                        out.push_str(line);
                        out.push('\n');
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
            Self::Match { .. }
            | Self::NumberLines { .. }
            | Self::SedPrint(_)
            | Self::Cut { .. }
            | Self::Uniq { .. } => return None,
        }
        .prepare()
    }
}
