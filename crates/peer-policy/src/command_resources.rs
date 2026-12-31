//! Resolve resources for a bounded, observational subset of shell syntax.
//! This check can distinguish an inert pattern from a target, but never grants
//! authority. The kernel still enforces scope, tier, review and sandbox rules.
mod shell;

use crate::{ApprovalContext, PathAction, approval::best_effort_canonical, engine_files};
use std::path::{Component, Path, PathBuf};

type Context<'a> = Option<(&'a ApprovalContext, &'a Path)>;

pub(super) fn block_reason(command: &str, context: Context<'_>) -> Option<crate::CommandBlock> {
    use crate::CommandBlock;
    let profiled = engine_files::profile_reference(&command.to_ascii_lowercase());
    let marked = crate::needs_resource_check(command)
        || (profiled && context.is_some_and(|(ctx, _)| !ctx.full_local_owner()));
    // Follow ordinary literal targets as well. Unknown syntax keeps the
    // existing decision. Never run the command as part of inspection.
    if !marked && (context.is_none() || !shell::may_have_operands(command)) {
        return None;
    }
    match inspect(command, context, false) {
        Err(Refusal::Protected) => Some(CommandBlock::ProtectedOperand),
        Err(Refusal::Target) => Some(CommandBlock::TargetNotAllowed),
        Err(Refusal::Unknown) if marked => Some(CommandBlock::UnverifiedOperation),
        _ => None,
    }
}

#[derive(Debug)]
enum Refusal {
    Unknown,
    Protected,
    Target,
}
type Check<T = ()> = Result<T, Refusal>;

pub(super) fn profile_observation(command: &str) -> bool {
    inspect(command, None, true).is_ok()
}

fn inspect(command: &str, context: Context<'_>, limited: bool) -> Check {
    if context.is_some_and(|(ctx, _)| !crate::approval::can_inspect_profile(ctx)) {
        return Err(Refusal::Unknown);
    }
    let base = context.map(|(ctx, cwd)| best_effort_canonical(&ctx.workspace_root.join(cwd)));
    let mut resources = Resources {
        context,
        base,
        limited,
        remaining: 64,
    };
    shell::inspect(command, &mut resources)
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Metadata,
    Read,
    Search,
}

struct Resources<'a> {
    context: Context<'a>,
    base: Option<PathBuf>,
    limited: bool,
    remaining: usize,
}

impl Resources<'_> {
    fn check(&mut self, operand: &str, action: Action) -> Check {
        use Refusal::{Protected, Unknown};
        self.remaining = self.remaining.checked_sub(1).ok_or(Unknown)?;
        let metadata = action == Action::Metadata;
        let raw = Path::new(operand);
        if operand.is_empty()
            || operand.starts_with(['-', '~'])
            || operand.starts_with("//")
            || operand.contains(['$', '\\', '\0', '?', '[', '{', '\x60'])
            || raw.components().any(|part| part == Component::ParentDir)
        {
            return Err(Unknown);
        }
        let path = self
            .base
            .as_ref()
            .map_or_else(|| raw.to_owned(), |base| base.join(raw));
        // A versioned bin/*/tool existence probe describes names only. Never
        // use an expanded pattern to authorize content, a profile or a search.
        if operand.contains('*')
            && (!metadata
                || engine_files::has_profile(&path)
                || !operand.contains("/*/")
                || operand.replace("/*/", "/").contains('*'))
        {
            return Err(Unknown);
        }
        // A preliminary check without an action cwd must not resolve
        // relative operands against the host process's working directory.
        let canonical = if path.is_absolute() {
            best_effort_canonical(&path)
        } else {
            path.clone()
        };
        let intent = if metadata {
            PathAction::Metadata
        } else {
            PathAction::Contents
        };
        // Check the literal before resolving aliases (including a symlink
        // placed under a private directory), and the effective target too.
        if !intent.classify(raw).is_allowed()
            || (self.limited && !metadata && engine_files::has_profile(&canonical))
        {
            return Err(Protected);
        }
        match self.context {
            Some((ctx, _)) if !crate::approval::command_target(ctx, &canonical, intent) => {
                return Err(Refusal::Target);
            }
            None if !intent.classify(&canonical).is_allowed() => return Err(Refusal::Target),
            _ => {}
        }
        if action == Action::Search {
            // A source search is proved against actual workspace operands.
            // Do not infer its scope from a label or a matching search term.
            if raw.is_absolute()
                || raw.components().any(|part| match part {
                    Component::Normal(name) => name.as_encoded_bytes().starts_with(b"."),
                    Component::CurDir => false,
                    _ => true,
                })
            {
                return Err(Unknown);
            }
            if let Some((ctx, _)) = self.context
                && (path != canonical
                    || !path.exists()
                    || !crate::approval::workspace_search_target(ctx, &canonical))
            {
                return Err(Unknown);
            }
        }
        Ok(())
    }
}
