//! Non-evaluating POSIX subset. A list consists of conditional pipelines.
//! Only literal arguments and the two null sinks / stderr merge are accepted.
use super::{Denial, Join};
#[derive(Clone, Copy)]
pub(super) enum Redirect {
    DiscardOut,
    DiscardErr,
    MergeErr,
}
pub(super) struct Command {
    pub join: Join,
    pub argv: Vec<String>,
    pub redirects: Vec<Redirect>,
}
impl Command {
    fn new(join: Join) -> Self {
        Self {
            join,
            argv: vec![],
            redirects: vec![],
        }
    }
}
pub(super) fn parse(input: &str) -> Result<Vec<Command>, Denial> {
    if input.len() > 8192 {
        return Err((1, "input_limit"));
    }
    let mut result = vec![];
    let mut current = Command::new(Join::Always);
    let mut it = input.char_indices().peekable();
    let mut word = String::new();
    let mut started = false;
    let mut quoted = None;
    let mut literal = false;
    while let Some((offset, c)) = it.next() {
        let stage = result.len() + 1;
        let invalid = (stage, "unsupported_syntax");
        if c.is_control() && c != '\t' {
            return Err(invalid);
        }
        if quoted == Some(c) {
            quoted = None;
            continue;
        }
        if c == '\\' && quoted != Some('\'') {
            let (_, next) = it.next().ok_or(invalid)?;
            if next.is_control() || next == '*' {
                return Err(invalid);
            }
            word.push(next);
            started = true;
            literal = true;
            continue;
        }
        if quoted != Some('\'') && matches!(c, '$' | '\x60') {
            return Err(invalid);
        }
        if quoted.is_some() {
            if c == '*'
                && current
                    .argv
                    .first()
                    .is_none_or(|n| n != "find" && n != "grep" && n != "rg")
            {
                return Err(invalid);
            }
            word.push(c);
            continue;
        }
        if matches!(c, '\'' | '"') {
            quoted = Some(c);
            literal = true;
            started = true;
            continue;
        }
        if c == '>' {
            let err = word == "2" && !literal;
            if !err && !word.is_empty() && word.chars().all(|c| c.is_ascii_digit()) {
                return Err(invalid);
            }
            if started && !err {
                current.argv.push(std::mem::take(&mut word))
            }
            word.clear();
            started = false;
            literal = false;
            let rest = &input[offset + 1..];
            let (target, redirect) = if err && rest.starts_with("&1") {
                ("&1", Redirect::MergeErr)
            } else if rest.starts_with("/dev/null") {
                (
                    "/dev/null",
                    if err {
                        Redirect::DiscardErr
                    } else {
                        Redirect::DiscardOut
                    },
                )
            } else {
                return Err((stage, "write_denied"));
            };
            for _ in target.chars() {
                it.next();
            }
            if it.peek().is_some_and(|(_, c)| !" \t;&|".contains(*c)) {
                return Err(invalid);
            }
            current.redirects.push(redirect);
            continue;
        }
        if " \t;&|".contains(c) {
            if started {
                current.argv.push(std::mem::take(&mut word));
                started = false;
                literal = false
            }
            if c.is_whitespace() {
                continue;
            }
            if current.argv.is_empty() || current.argv.len() > 64 || stage >= 32 {
                return Err(invalid);
            }
            result.push(current);
            let join = match c {
                ';' => Join::Always,
                '&' if it.next().is_some_and(|(_, x)| x == '&') => Join::Success,
                '|' if it.peek().is_some_and(|(_, x)| *x == '|') => {
                    it.next();
                    Join::Failure
                }
                '|' => Join::Pipe,
                _ => return Err(invalid),
            };
            current = Command::new(join);
        } else {
            if "<()!#?[]{}".contains(c) {
                return Err(invalid);
            }
            word.push(c);
            started = true;
        }
    }
    if started {
        current.argv.push(word)
    }
    if quoted.is_some() || current.argv.len() > 64 {
        return Err((result.len() + 1, "invalid_stage"));
    }
    if current.argv.is_empty() {
        if current.join != Join::Always || result.is_empty() || !current.redirects.is_empty() {
            return Err((result.len() + 1, "invalid_stage"));
        }
    } else {
        result.push(current)
    }
    Ok(result)
}
