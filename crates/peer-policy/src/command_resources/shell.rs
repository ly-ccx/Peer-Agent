//! Interpret syntax only, with a finite budget and no shell invocation.
//! Every branch, substitution, redirect, and loop value must be accounted for.
use super::{Action, Check, Refusal::Unknown, Resources};
use tree_sitter::{Node, Parser};

pub(super) fn may_have_operands(command: &str) -> bool {
    command.split_ascii_whitespace().next().is_some_and(|name| {
        matches!(
            name,
            "rg" | "grep" | "ls" | "stat" | "cat" | "test" | "[" | "head" | "tail"
        )
    })
}

pub(super) fn inspect(command: &str, resources: &mut Resources<'_>) -> Check {
    if !cfg!(unix) || command.len() > 16 * 1024 || command.contains(['\0', '\r', '\x60']) {
        return Err(Unknown);
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .map_err(|_| Unknown)?;
    let tree = parser.parse(command, None).ok_or(Unknown)?;
    let root = tree.root_node();
    if root.has_error() || root.descendant_count() > 4096 || root.named_child_count() == 0 {
        return Err(Unknown);
    }
    Walk {
        source: command,
        resources,
        budget: 2048,
    }
    .visit(root, None, 0, false)
}

type Binding<'a> = Option<(&'a str, &'a str)>;

struct Walk<'s, 'r, 'c> {
    source: &'s str,
    resources: &'r mut Resources<'c>,
    budget: usize,
}

impl<'s> Walk<'s, '_, '_> {
    fn text(&self, n: Node<'_>) -> &'s str {
        &self.source[n.byte_range()]
    }

    fn visit(&mut self, n: Node<'_>, var: Binding<'_>, depth: usize, piped: bool) -> Check {
        if depth > 32 || self.budget == 0 {
            return Err(Unknown);
        }
        self.budget -= 1;
        let children = || {
            let mut cursor = n.walk();
            n.named_children(&mut cursor).collect::<Vec<_>>()
        };
        match n.kind() {
            "program"
            | "list"
            | "pipeline"
            | "if_statement"
            | "else_clause"
            | "do_group"
            | "command_substitution"
            | "redirected_statement" => {
                for (i, child) in children().into_iter().enumerate() {
                    // The grammar can nest the right side of a pipeline
                    // under a list for a trailing conditional (e.g. || true).
                    let stdin = (i > 0 && n.kind() == "pipeline")
                        || (i == 0
                            && piped
                            && matches!(n.kind(), "list" | "pipeline" | "redirected_statement"));
                    self.visit(child, var, depth + 1, stdin)?;
                }
                Ok(())
            }
            "comment" => Ok(()),
            "file_redirect"
                if matches!(
                    self.text(n).replace([' ', '\t'], "").as_str(),
                    "2>&1" | "1>&2" | "2>/dev/null" | ">/dev/null" | "1>/dev/null"
                ) =>
            {
                Ok(())
            }
            "for_statement" if var.is_none() => {
                let key = self.text(n.child_by_field_name("variable").ok_or(Unknown)?);
                let body = n.child_by_field_name("body").ok_or(Unknown)?;
                let mut cursor = n.walk();
                let values: Vec<_> = n.children_by_field_name("value", &mut cursor).collect();
                if values.is_empty()
                    || values.len() > 64
                    || n.named_child_count() != values.len() + 2
                    || !key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                {
                    return Err(Unknown);
                }
                for value in values {
                    let path = self.operand(value, None, 0)?;
                    self.visit(body, Some((key, &path)), depth + 1, false)?;
                }
                Ok(())
            }
            "test_command" => {
                let [expr] = children()[..] else {
                    return Err(Unknown);
                };
                if expr.kind() != "unary_expression" || expr.named_child_count() != 2 {
                    return Err(Unknown);
                }
                self.test(
                    self.text(expr.named_child(0).ok_or(Unknown)?),
                    expr.named_child(1).ok_or(Unknown)?,
                    var,
                )
            }
            "command" => {
                let name = n.child_by_field_name("name").ok_or(Unknown)?;
                let mut cursor = n.walk();
                let args: Vec<_> = n.children_by_field_name("argument", &mut cursor).collect();
                if n.named_child_count() != args.len() + 1 {
                    return Err(Unknown);
                }
                self.command(self.text(name), &args, var, depth, piped)
            }
            _ => Err(Unknown),
        }
    }

    fn test(&mut self, op: &str, target: Node<'_>, var: Binding<'_>) -> Check {
        if !matches!(op, "-d" | "-e" | "-f" | "-x") {
            return Err(Unknown);
        }
        self.resources
            .check(&self.operand(target, var, 0)?, Action::Metadata)
    }

    fn operand(&self, node: Node<'_>, var: Binding<'_>, depth: usize) -> Check<String> {
        if depth > 4 {
            return Err(Unknown);
        }
        let text = self.text(node);
        match node.kind() {
            "string" | "concatenation" => {
                let mut out = String::new();
                for child in node.named_children(&mut node.walk()) {
                    out.push_str(&self.operand(child, var, depth + 1)?);
                }
                Ok(out)
            }
            "word" if text.starts_with("~/") => Ok(format!("{}/{}", home()?, &text[2..])),
            "word" | "string_content" | "number" => Ok(text.to_owned()),
            "raw_string" => Ok(text[1..text.len() - 1].to_owned()),
            "simple_expansion" | "expansion" => {
                let key = text.strip_prefix('$').ok_or(Unknown)?;
                let key = key
                    .strip_prefix('{')
                    .and_then(|k| k.strip_suffix('}'))
                    .unwrap_or(key);
                match var {
                    _ if key == "HOME" => home(),
                    Some((name, value)) if name == key => Ok(value.to_owned()),
                    _ => Err(Unknown),
                }
            }
            _ => Err(Unknown),
        }
    }

    // Labels are inert. Command substitutions inside them are still operations.
    fn label(&mut self, n: Node<'_>, var: Binding<'_>, depth: usize) -> Check {
        if depth > 32 {
            return Err(Unknown);
        }
        match n.kind() {
            "string" | "concatenation" => {
                for sub in n.named_children(&mut n.walk()) {
                    self.label(sub, var, depth + 1)?;
                }
                Ok(())
            }
            "command_substitution" => self.visit(n, var, depth + 1, false),
            "expansion"
                if n.named_children(&mut n.walk())
                    .all(|child| matches!(child.kind(), "variable_name" | "word" | "number"))
                    && self.text(n).contains(":-") =>
            {
                Ok(())
            }
            "word" if self.text(n).contains(['*', '?', '[', '\\', '$', '{']) => Err(Unknown),
            "string_content" | "raw_string" | "word" | "number" => Ok(()),
            _ => Err(Unknown),
        }
    }

    fn command(
        &mut self,
        name: &str,
        args: &[Node<'_>],
        var: Binding<'_>,
        depth: usize,
        piped: bool,
    ) -> Check {
        let flags = |arg: &Node<'_>, allowed: &str| {
            self.text(*arg)
                .strip_prefix('-')
                .is_some_and(|s| !s.is_empty() && s.chars().all(|c| allowed.contains(c)))
        };
        let action;
        let mut rest = args;
        match name {
            "true" | "false" if args.is_empty() => return Ok(()),
            "echo" => return args.iter().try_for_each(|n| self.label(*n, var, depth + 1)),
            "which" | "command" | "type"
                if !args.is_empty()
                    && args.iter().all(|n| {
                        matches!(self.text(*n), "-a" | "-v" | "-V") || simple_name(self.text(*n))
                    }) =>
            {
                if name == "command" && !matches!(self.text(args[0]), "-v" | "-V") {
                    return Err(Unknown);
                }
                return Ok(());
            }
            "ps" if args
                .iter()
                .all(|n| self.text(*n).chars().all(|c| "-auxA".contains(c))) =>
            {
                return Ok(());
            }
            "awk" if piped && args.len() == 1 && selected_columns(self.text(args[0])) => {
                return Ok(());
            }
            "test" if args.len() == 2 => return self.test(self.text(args[0]), args[1], var),
            "ls" | "stat" | "cat" => {
                let allowed = match name {
                    "ls" => "1laAhdtrGFSpu",
                    "stat" => "xln",
                    _ => "nbs",
                };
                while rest.first().is_some_and(|arg| flags(arg, allowed)) {
                    rest = &rest[1..];
                }
                action = if name == "cat" {
                    Action::Read
                } else {
                    Action::Metadata
                };
            }
            "head" | "tail" => {
                if let [opt, count, tail @ ..] = rest
                    && self.text(*opt) == "-n"
                    && self.text(*count).parse::<u32>().is_ok()
                {
                    rest = tail;
                }
                action = Action::Read;
            }
            "rg" | "grep" => {
                while rest.first().is_some_and(|arg| flags(arg, "niFlHwEv")) {
                    rest = &rest[1..];
                }
                if rest.first().is_some_and(|n| self.text(*n) == "--") {
                    rest = &rest[1..];
                }
                let (pattern, tail) = rest.split_first().ok_or(Unknown)?;
                if !literal_pattern(self.text(*pattern)) {
                    return Err(Unknown);
                }
                rest = tail;
                action = Action::Search;
            }
            _ => return Err(Unknown),
        }
        if rest.first().is_some_and(|n| self.text(*n) == "--") && action != Action::Search {
            rest = &rest[1..];
        }
        if rest.is_empty() && (!piped || action == Action::Metadata) {
            return Err(Unknown);
        }
        for n in rest {
            self.resources.check(&self.operand(*n, var, 0)?, action)?;
        }
        Ok(())
    }
}

fn home() -> Check<String> {
    std::env::home_dir()
        .and_then(|p| p.into_os_string().into_string().ok())
        .ok_or(Unknown)
}
fn simple_name(s: &str) -> bool {
    !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

fn literal_pattern(raw: &str) -> bool {
    let quoted = raw
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')));
    let value = quoted.unwrap_or(raw);
    !value.is_empty()
        && !value.starts_with('-')
        && value.replace("\\.", ".").bytes().all(|b| {
            b.is_ascii_alphanumeric() || b"._-".contains(&b) || (quoted.is_some() && b == b'|')
        })
}

// This filter can select numbered columns from stdin, never execute code or
// open a file. Treat any other awk program as an opaque interpreter.
fn selected_columns(raw: &str) -> bool {
    raw.strip_prefix("'{print ")
        .and_then(|s| s.strip_suffix("}'"))
        .is_some_and(|s| {
            s.split(',').all(|col| {
                col.trim()
                    .strip_prefix('$')
                    .is_some_and(|i| i.parse::<u16>().is_ok())
            })
        })
}
