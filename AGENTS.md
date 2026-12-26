# Peer Agent Development Rules

This file governs the entire repository. All future code changes in this repository must follow these rules unless the user explicitly asks to change the architecture decision itself.

## Architecture Baseline

Peer Agent follows the 端云能力代理设计原则:

```text
模型负责认知。
本地负责能力。
界面负责表达。
契约负责边界。
证据负责治理。
```

`模型` names a role, not a deployment location: cognition may come from a cloud provider or from a future on-device runtime. Capability execution, authorization, and Evidence remain local either way.

Architecture knowledge lives in the companion knowledge base `peer-knowledge` (not in this code repo). Product philosophy and value alignment live in `peer-knowledge/design/product/peer-product-alignment.md` — that document is the unique north star for the product chain. The detailed governance baseline is in `peer-knowledge/knowledge/architecture/20-architecture-governance.md`. Existing architecture context is in:

- `peer-knowledge/knowledge/architecture/00-engineering-philosophy.md`
- `peer-knowledge/knowledge/architecture/01-project-structure.md`
- `peer-knowledge/knowledge/decisions/15-plugin-skill-mcp-system.md`
- `peer-knowledge/knowledge/decisions/16-skill-call-lifecycle.md`
- `peer-knowledge/knowledge/architecture/19-system-prompt-context-architecture.md`

These documents are part of the engineering contract, not background reading. Treat them as read-only reference material by default.

Companion knowledge identity (not a machine path):

- Remote: `https://github.com/ly-ccx/Peer-Knowledge`
- Local directory aliases: `Peer-Knowledge`, `peer-knowledge`

Resolve the knowledge root in this order. Never commit a user-specific absolute path.

1. Environment variable `PEER_KNOWLEDGE_ROOT` if it points at an existing directory.
2. Optional gitignored file `.peer-workspace.local.json` in this repo root (`peerKnowledgeRoot`).
3. A sibling directory of this repo that matches a knowledge alias.
4. An already-open multi-root workspace folder that is the knowledge repo.

If none resolve, ask. Do not invent a home-directory path or write one into git.

## Workspace Entry

This code repo is the default daily entry. Open it as the primary workspace root. Mount `peer-knowledge` beside it when review or durable knowledge writes are needed.

- C-level: edit this repo directly.
- B-level: edit this repo and state the architecture impact. Write back to `peer-knowledge` if a boundary actually moved.
- A-level: review and update the architecture document or ADR in `peer-knowledge` first, then implement here.

Starting a session in the knowledge repo does not make the knowledge repo the delivery target. Commits follow the change: code here, decisions there. The short intake playbook is `peer-knowledge/playbook/change-intake.md`.

## User Repository Preference: Architecture Docs Live in peer-knowledge

Do not recreate, stage, or submit architecture / design knowledge under `docs/architecture/*` or other knowledge trees in this code repo unless the user explicitly asks. If a code change would normally require architecture documentation, explain the architecture impact in the response and write durable knowledge into `peer-knowledge` instead.

## Product Experience Standard (2026-10-23)

All future product design and implementation must follow Peer’s own experience standard. Resolve the companion knowledge root above, then read the relevant sections before changing a product surface, copy, input behavior, state feedback, keyboard/focus/scroll behavior, or animation:

- `peer-knowledge/knowledge/specifications/peer-product-experience-standard.md` — the current Peer Native OS Design System baseline (supersedes Frost v2, ADR 174).
- `peer-knowledge/knowledge/specifications/peer-human-agent-interaction-contract.md` — the human/agent interaction contract.
- `peer-knowledge/knowledge/specifications/motion-system.md` — motion semantics, shared primitives, interruption and reduced-motion behavior.
- `peer-knowledge/knowledge/specifications/transition-system.md` — continuity of identity, drafts, focus, reading position and recovery across pages, layers and objects.
- `peer-knowledge/playbook/product-experience-development.md` — implementation and review workflow.

The product north star and architecture governance retain their respective authority. These standards supersede conflicting experience rules in older design documents; historical demos and source research are references, not competing standards. `peer-knowledge/design/product/open-claude-ui-study.md` records the upstream study and adoption decisions.

Implementation rules:

- Preserve six invariants: acknowledged intent, clear action ownership, bounded execution, evidence-backed results, recoverable interruption, and user control of attention.
- Reuse existing Peer Native OS tokens (`apps/desktop-nsh/src/ui/theme.rs`, `surface_effects.rs`), shared components, SVG icons, motion primitives and reducer/kernel seams. Do not import a second design system or copy upstream brand values and physics constants into components.
- Protect IME composition, drafts, focus and reading position. Background progress must not steal focus or resume auto-scroll after the user has chosen to read history.
- Render authorization, execution, verification and acceptance from existing structured facts. A click, timer, animation or assistant sentence must never create permission truth, successful execution or Evidence.
- Treat motion as presentation: short, interruptible, semantically useful, and complete without animation. Preserve static end states and recovery when motion/transparency is reduced or APIs are unavailable.
- Record the user goal, relevant states, fact source, controls and recovery for the changed flow. Migrate touched paths within scope; do not turn a small change into an unsolicited product rewrite.
- Follow Validation Scope below: ordinary code work receives scoped behavioral validation and content/diff review; the complete product regression remains a release gate. Documentation-only changes receive content/diff review.

Current surface/component coverage lives in `peer-knowledge/design/product/peer-interaction-standardization-matrix.md`; UI, motion and transition coverage lives in `peer-knowledge/design/product/peer-ui-motion-transition-matrix.md`. Follow `peer-knowledge/design/product/peer-product-renovation-plan.md` for scoped work packages. Update the relevant matrix entries when adding or changing pages, components or states; static implementation is not release acceptance.

These are development instructions. They do not add runtime capabilities, change permission or acceptance policy, or authorize a new System Context injection path. Any such boundary change still requires A/B-level handling.

## Non-Negotiable Runtime Chain

All local capabilities must flow through:

```text
Capability Provider
  -> Manifest
    -> Runtime Projection
      -> Tool Call
        -> PermissionGrant
          -> Evidence
```

Do not create separate execution paths for Bash, file operations, MCP, Plugin, Skill, attachments, app automation, or future multimodal capabilities.

## Layer Rules

- The pure-Rust desktop client (`apps/desktop-nsh`, built on `longbridge/nsh = "=0.10.1"` without QuickJS) connects to the local Rust Core (`peer-native` via `LocalCoreClient`) and owns presentation, OS shell integration, and user interaction only.
- The local Rust Core (`crates/peer-*`) owns local discovery, local authorization, local execution, storage (`v10/schema.sql`), credentials (`peer-credential-helper`), and Evidence return.
- Protocol (`packages/protocol`, `crates/peer-protocol`) owns cross-layer contracts.
- Evidence owns factual accountability.
- System Context owns context admission, not tool execution.

## System Context Rules

- System prompt construction must be treated as System Context assembly, not ad hoc string concatenation.
- New project instructions, mode reminders, tool prompts, compact summaries, Skill hints, Plugin hints, and MCP capability hints must enter through an explicit Context Source or documented temporary adapter.
- Tool output, file content, webpage content, and attachment content are factual/user context. Do not promote them to system instructions.
- Provider-specific request formatting belongs behind a provider encoder seam. Do not scatter OpenAI / Anthropic message-shape decisions across unrelated modules.
- Compact summaries are continuity context only. They do not replace Tool Result, Evidence, artifact refs, or rerunnable retrieval hints.

## Hard Bans

- Do not let renderer directly use `fs`, `child_process`, MCP lifecycle, or secret storage.
- Do not store permission truth only in renderer state.
- Do not render textual `[Tool call]` or `[Tool result]` claims as real tool execution.
- Do not let assistant text stand in for structured Tool Result or Evidence.
- Do not bypass Runtime Projection when exposing model-visible tools.
- Do not rely on prompt instructions as the only enforcement for permissions or capability limits.
- Do not add ad hoc cross-process payloads when a protocol object should exist.
- Do not keep growing god modules such as chat runtime, tool runtime, prompt assembly, or large UI view modules when a deeper Module seam is needed.
- Never reintroduce Electron, `apps/desktop/`, Playwright, QuickJS (`quickjs`/`rquickjs`/`nsh-js`), or macOS JIT/unsigned-memory/DYLD entitlements (`allow-jit`, `allow-unsigned-executable-memory`, `allow-dyld-environment-variables`) — permanently enforced by `scripts/check-architecture-governance.mjs`.

## Module Design Rules

Use these terms in architecture work:

- Module: anything with an Interface and Implementation.
- Interface: everything a caller must know, including types, invariants, ordering, errors, permissions, and config.
- Implementation: the code inside the Module.
- Depth: high leverage behind a small Interface.
- Seam: where behavior can be replaced.
- Adapter: a concrete implementation at a Seam.
- Leverage: what callers gain.
- Locality: where change and debugging stay concentrated.

New Modules must increase Locality or Leverage. Avoid shallow pass-through wrappers.

## Change Discipline

Before any modification or new feature, pass the existing ADR set, then classify the change. This keeps new work on the decisions already recorded and leaves superseded clauses, revision dates, and unfinished debt in the knowledge repo instead of rediscovering them as rework.

ADR pass, in order:

1. Read `peer-knowledge/knowledge/decisions/00-adr-map.md`. When a number is used twice, open the file name. If the map is not on the current knowledge checkout, search `knowledge/decisions/` by topic.
2. Name the ADR files that already decide the behavior. A header that says Accepted means the decision was accepted. It does not mean the implementation has passed release acceptance. Drafts, unaccepted ADRs, and clauses marked superseded are not current contracts.
3. If an ADR already decides the behavior and this change does not move that boundary, implement against that ADR. Do not open another one.
4. If no ADR covers it, two ADRs conflict, or this change revises a written boundary, update or add the ADR and the map row before writing code. Use an unused number. Record the date and what was added, removed, fixed, or tightened, and which clause was superseded.
5. Documentation, comments, and test-only edits that do not change behavior still require the pass. They do not require a new ADR once the pass shows no decision boundary moved.

Do not start implementation until this pass is done. In the reply, name the ADR files read. Say when the boundary did not move. When it did, point at the ADR revision.

Then classify:

- A-level: changes runtime contracts, capability exposure, permissions, Evidence, System Context ordering, or storage boundaries, or the ADR pass shows a written decision must change. Write or update the ADR and the map first, then implement here.
- B-level: changes chat runtime, tool runtime, prompt assembly, compaction, task-thread event model, or IPC surfaces, and the ADR pass shows the written boundary stays. Explain the architecture impact and name the ADR files. If the boundary moves, upgrade to A.
- C-level: local UI, styles, copy, tests, or small bug fixes after the ADR pass confirms no capability, permission, Evidence, protocol, prompt, or recorded decision boundary is touched. Upgrade to A/B if that confirmation fails.

## Pre-Implementation Top-Down Architecture Review & Global Unification Rule (2026-12-26)

This permanent governance constitution applies to every feature, refactor, and defect fix across Peer Agent (ratified 2026-12-26 alongside ADR 176):

- **Top-down architecture review before coding.** Never jump straight into ad-hoc local patches or bolt workarounds onto symptoms. Before modifying code, perform a full read-only trace of every state source, lifecycle seam, failure/restart/recovery path, and homologous UI/CLI surface; freeze the single-source state machine, invariants, and migration contract in an ADR/design review first.
- **Single source of truth — zero dual-track state or polling band-aids.** All concurrent runtime and UI state must converge onto four unified engineering patterns:
  1. **Single-Writer Actor FSM** (`MatterActor` / `TurnSchedulerActor`): one serialized write owner executes every state transition and follow-up advancement inside an atomic SQLite `BEGIN IMMEDIATE` transaction (never add polling watchdogs or multi-table split flags to mask missing transitions).
  2. **CQRS Lock-Free Reads**: read endpoints and UI hydration query isolated read-only connections / WAL snapshots without blocking active turns or mutating state.
  3. **Versioned Unidirectional Pub-Sub Pure Derived UI**: Core broadcasts monotonic `state_revision` projected snapshots (`ProjectedTurnState`); Desktop/TUI drop stale revisions and derive every interactive control (stop vs send CTA, tray routing, single processing slot, paused-queue controls, error scope) purely from that single projection.
  4. **Hexagonal Engine-Parity Adapters**: Built-in Peer Core, Codex, Claude Code, and ACP engines share identical lifecycle, `CliFirst` control, approval, delivery, and settlement contracts behind uniform adapter ports.
- **Horizontal sweep across all homologous surfaces — zero fragmented maintenance.** Whenever a contract, state machine, queue rule, error boundary, or layout/geometry invariant changes, sweep and unify ALL homologous surfaces in the same change (`MainChat`, `MatterRun` sub-workers, `StandaloneWorker` threads, `GroupChat`, `MatterDetail`, `Settings`, and `CLI/TUI`) and delete superseded legacy bypasses, synthetic rows, or compatibility shims instead of leaving half-migrated paths behind.

## Engineering Delivery Consensus (2026-11-03)

This repository-wide rule applies to every future session, feature, refactor, fix and prototype. Validation and recovery are the implementer's responsibility; the user must not become the first effective tester of a claimed fix. The durable rationale is in `peer-knowledge/knowledge/architecture/00-engineering-philosophy.md`.

- Before a non-trivial change, trace the actual entry, call/data flow, Module responsibilities, Interface invariants, authoritative fact owners and state transitions. Identify relevant denial, failure, timeout, cancellation, interruption, restart and recovery paths. File separation alone does not prove working boundaries.
- Define observable acceptance criteria and proportional validation before implementation. For a defect, preserve the failing source/data identity and establish a reproducible baseline or recorded factual trace. If exact reproduction is unavailable, identify the substitute and its limits; do not claim reproduction.
- Address prevention and existing-state recovery together when persistent state is involved. Cover already-stuck or partially-applied work, late results, stale revisions, idempotency and subsequent task admission as relevant. Never erase unknown effects, permissions, history or Evidence to manufacture recovery. A blocked recovery needs a concrete blocker and a supported reconciliation or recovery path.
- Validate changed behavior through its real Module/host seams and relevant abnormal exits. Added tests, a commit, a PR, a build or green CI do not by themselves prove the original user outcome. Scope daily verification to the change; keep the full release gate separate.
- Investigate and fix relevant validation failures, including patch regressions. Preserve failed attempts and bind later results to the actual candidate. Do not silently weaken assertions, call an unexplained regression a flake or substitute an unrelated passing check.
- Distinguish source implementation, validated behavior, existing-state recovery and installed/release acceptance. Report candidate identity, actual checks/results, blockers, unrun coverage and real-model/platform/installed-build limits. Unverified work remains a candidate; never ask the user to discover whether it works by installing or retrying it.
- This consensus does not authorize publishing, installing, restarting running apps, changing personal task data, bypassing permission/Evidence gates or including unrelated dirty work.

## Git Sync

Once a change is committed locally, push it to the tracked remote branch in the same turn. Multi-device work treats `origin` as the source of truth. Do not leave commits only on this machine.

## Release Pull Request Gate

The 2026-12-02 RC integration branch workflow (Option 1) is the default for daily development and RC releases. It extends the 2026-11-30 Fixed Release Train rule and Plan A validation levels.

- **Open the train.** For each RC, create a temporary, unprotected `PeerAgent/rc-<N>-train` from `PeerAgent/dev/0.1.0` (for example, `PeerAgent/rc-50-train`). [CI](.github/workflows/ci.yml) automatically runs for PRs targeting `main` or `PeerAgent/dev/**` and for pushes to `PeerAgent/dev/0.1.0`. The separate `codex/native-rust-cli` push trigger is outside the RC workflow. PRs targeting the train and pushes to it do not trigger CI automatically.
- **Review each change.** Branch from the active train and target it with each daily PR. The worker completes local L0, attaches the required UI or interaction evidence, checks for conflicts with the train, and submits the PR for review without waiting for cloud Actions. The release owner reviews the code for each PR and performs 1:1 visual sign-off for UI and interaction changes before using **Squash Merge**. Keep one squash commit per change so failures in the combined candidate can be isolated with `git bisect`.
- **Validate one combined candidate.** Freeze the ready PR list and verify that all included PRs and release preparation are on the train. Record unfinished work and unrelated draft PRs as deferred with reasons. Open exactly one aggregate PR from `PeerAgent/rc-<N>-train` into protected `PeerAgent/dev/0.1.0`. Before merging, require a successful full L2 run on the combined candidate covering macOS, Ubuntu L2, and Windows MSVC. Use the aggregate PR's automatic run if it covers full L2. If CI routes it to L1, bring the PR head up to date with the development branch, dispatch `ci.yml` on the PR head with `mode=l2`, and attach the run link and tested SHA to the PR. Confirm that the tested tree matches the merge candidate and that required PR checks pass. Full L2 is required before merging and is not sufficient. Merging also requires the Pre-tag Real-world Release Gate and the Owner Local Build UAT Gate.
- **Fix failures on the train.** Use the per-change commits to isolate failures, push fixes to the train and rerun validation on the same aggregate PR. Revalidate when the candidate tree changes. Preserve uncommitted work and current runtime instances.
- **Merge and tag.** Merge the aggregate PR only after three-platform full L2, the [Pre-tag Real-world Release Gate](#pre-tag-real-world-release-gate), and the [Owner Local Build UAT Gate](#owner-local-build-uat-gate) have all passed on the exact candidate. Use a merge commit to preserve the per-change squash commits, then delete the temporary train. Record the merged PRs, deferrals, exact development-branch commit, matching L2 evidence, the five-gate receipt, and the owner's explicit approval. The post-merge push CI is separate from the pre-merge gate. Tag that development-branch commit as `v0.1.0-rc.<N>` following [the release process](skills/release-process/SKILL.md) only when its file tree is the tree the owner approved. A green CI run or a 10/10 automated receipt does not authorize the merge or the tag.
- **Independent urgent hotfix.** A small urgent fix outside the active train, such as a production fix after release, may target `PeerAgent/dev/0.1.0` directly. Run normal single-PR CI and require macOS, Ubuntu, and Windows MSVC to pass before merging. When scoped CI omits a platform, run full L2 for the up-to-date PR candidate and attach the evidence. Tagging that hotfix still requires the Owner Local Build UAT Gate on the exact tree that will be tagged.

## Pre-tag Real-world Release Gate

Before merging the aggregate RC or stable release candidate, run the pure-Rust NSH real-world packaging and ADR 154 Gate 1–5 verification on macOS from the exact final, version-stamped tree (`node scripts/package-desktop-nsh.mjs --target macos --arch arm64 --version <version> --out-dir <new-directory-outside-the-repo>` plus silent offscreen `Prohibited` 2x Retina capture, `apps/desktop-nsh/lab/contrast.py`, `apps/desktop-nsh/lab/private_api.py`, `apps/desktop-nsh/lab/sbom_audit.py`, and `apps/desktop-nsh/lab/check-nsh-ui-conventions.py`). This is a blocking local gate in addition to the applicable three-platform release CI. Any failure, missing evidence, or later candidate tree change blocks the merge and tag until the exact candidate passes again.

The gate builds the shipping pure-Rust Desktop bundle (`Peer Agent.app`) and its embedded `peer-native` + `peer-credential-helper`, runs `Peer Agent` silently offscreen (`windowVisible == false && windowFocused == false && appActive == false`) against fresh isolated data and a Finder-minimal `env -i` PATH, verifies dirty legacy user-data migration, zero host contamination, zero JIT Hardened Runtime entitlements, zero private macOS APIs, and 4/4 WCAG AA contrast across Paper and Obsidian at 2x Retina (`2560x1720`). The release owner must confirm all gates and review the native-scale screenshots. That confirmation admits the candidate to the Owner Local Build UAT Gate. It does not authorize the merge or the tag. Preserve the measured source and binary identities, signing details, and screenshot hashes. Mock tests, screenshots from empty data directories, a green L2 run, and an automated receipt must never by themselves authorize a release.

## Owner Local Build UAT Gate

Added 2026-12-07 (reaffirmed 2026-12-15). Every formal release must pass this gate. No Agent and no release owner may skip it. It starts only after the final exact candidate is ready: every included change is on that tree, the version stamp and bilingual release notes are ready, three-platform full L2 CI is green, and the Pre-tag Real-world Release Gate passes on that same tree. It ends only when the owner has approved that tree. Until then, do not merge the aggregate PR, delete the temporary train, or push the annotated Release tag. That tag is what starts `release.yml` and `pages.yml`.

- **Build the exact tree locally.** From a clean checkout of the commit whose file tree will be released, build the latest real installers on the owner's arm64 Mac via `node scripts/package-desktop-nsh.mjs --target macos --arch arm64 --version <version> --out-dir <out-dir>` (or `pnpm dist:mac`). Deliver the macOS arm64 Desktop package (`Peer Agent.app`, `Peer-Agent-<version>-arm64.dmg`, `Peer-Agent-<version>-arm64.zip`, `Peer-Agent-<version>-macos-arm64.tar.gz`, `SHA256SUMS.txt`), plus the native CLI from that same build: `target/release/peer-native`, `target/release/peer-credential-helper`, and `peer-darwin-arm64.tar.gz` / `peer-macos-arm64.tar.gz` from `node scripts/package-cli-archive.mjs`. Check the package version against `VERSION` and the intended tag, require `codesign --verify --deep --strict` on the `.app` to succeed, confirm zero JIT entitlements and zero private APIs, and record the actual signing identity. Local packaging may skip notarization (or TSA timestamp only when Apple TSA is unreachable locally) when Apple notarization credentials are unset; record that fact honestly and do not describe the local package as the notarized Release asset. Record `git rev-parse HEAD` and `git rev-parse 'HEAD^{tree}'`. A dev server, an older package, or a package from any other tree does not count.
- **Deliver the package to the owner.** Give the owner the absolute installer and CLI paths, how to install and launch them, and a self-test list of this release's core changes. The owner runs the real-machine test in person.
- **Rebuild after any owner finding.** If the owner reports any problem, fix it and rerun the gates that the fix touches. When the candidate tree changes, rerun three-platform full L2 and the real-world gate on the new tree. Build again from that new exact tree and deliver the new package. Never reuse the previous package.
- **Release only after an explicit owner approval.** Merge the aggregate PR, delete the train, and push the annotated Release tag only after the owner explicitly replies 「测试通过」 or 「批准发布」 for that exact tree. The release owner's own sign-off does not count. Green CI does not count. Automated gate receipts do not count. If the merge commit's file tree differs from the approved tree, the approval does not carry: rebuild from the new tree and ask the owner to test again before tagging. The same gate applies before tagging a stable release or an urgent hotfix.

## Validation Scope

The 2026-11-30 Plan A adds tiered validation and feature integration branches. Every change still needs evidence proportionate to the behavior and boundaries it touches.

- **L0 · local work on a single PR.** Review the diff and run `pnpm architecture:check` and `pnpm ui:check` (`apps/desktop-nsh/lab/check-nsh-ui-conventions.py`). For affected Rust workspace crates, run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and targeted `cargo test --locked`, upholding `#![forbid(unsafe_code)]`. For `apps/desktop-nsh`, run `cargo fmt --manifest-path apps/desktop-nsh/Cargo.toml --all -- --check`, `cargo clippy --manifest-path apps/desktop-nsh/Cargo.toml --all-targets --locked -- -D warnings`, `cargo test --manifest-path apps/desktop-nsh/Cargo.toml --locked`, `apps/desktop-nsh/lab/sbom_audit.py`, and `apps/desktop-nsh/lab/private_api.py`. For affected TypeScript/Node packages and scripts, run `pnpm typecheck` and targeted `node --test`. For UI and interaction PRs, attach silent offscreen 2x Retina screenshots (`PEER_NSH_CAPTURE_DIR`) in both Paper and Obsidian themes plus `apps/desktop-nsh/lab/contrast.py` verification. Ordinary PR work may skip full `scripts/native-cli/verify.mjs`. For documentation and instructions, check content, references, and diff.
- **L1 · scoped CI for PRs on CI-enabled bases.** In `.github/workflows/ci.yml`, `changes` routes the whole PR diff. Markdown, `skills/**`, `release-notes/**` and `docs/**` alone run `docs-check` with changelog, whitespace and relative Markdown links. Native crates, Cargo configuration, `scripts/native-cli/**` and `packages/protocol/**` select the Unix `native-contracts-and-pty` job and `native-rust-tests` matrix, plus the Windows jobs aggregated by `ci-windows-rust`. App, package, script and JS workspace changes select `workspace-prep` and `js-tests`. Pure-Rust desktop (`apps/desktop-nsh/**`), packaging scripts, shared packages, shared native Core (`peer core --stdio`) and capability changes select `nsh-desktop` on macOS/Ubuntu and `windows-nsh-desktop` on Windows. `ci-macos-14`, `ci-ubuntu-latest`, and `ci-windows-rust` are the required platform aggregates.
- **Feature integration branch.** For a multi-phase feature, batch scoped changes on a feature branch with L0 checks, then open one combined feature PR against the active RC train. L1 runs when the target is a CI-enabled base.
- **L2 · release candidate and Nightly.** CI enables three-platform full L2 checks for PRs from `release/**`, changes to CI or packaging infrastructure, pushes to `PeerAgent/dev/0.1.0`, Nightly, and manual dispatch with default `mode=l2`. Apply the aggregate PR gate above even when automatic routing selects only L1. Rust build jobs use `Swatinem/rust-cache`, and tests consume the artifacts from their own run.
- **Nightly schedule.** `.github/workflows/ci-nightly.yml` runs at 18:00 UTC (02:00 Beijing time) and calls the reusable CI on `PeerAgent/dev/0.1.0` with `enforce_catalog_performance: true`. GitHub activates the scheduler when the file is present on the default branch `main`.
- Run the L2 release gate once against the final combined candidate. Keep local release checks focused on source/version alignment (`pnpm version:check`, `pnpm release:readiness-check`, `pnpm release:source-check`, `pnpm check:changelog`), packaging, silent offscreen capture, and targeted recovery. Record coverage outside CI and any failure or pending check.

## Product Regression

Use `peer-knowledge/playbook/product-regression.md` for scoped interaction and screenshot checks during L0 work and for the complete L2 packet.

- Collect silent offscreen 2x Retina screenshots (`PEER_NSH_CAPTURE_DIR`, `windowVisible == false && windowFocused == false && appActive == false`) and `apps/desktop-nsh/lab/contrast.py` contrast verification in both Paper and Obsidian themes.
- Review every required screenshot against the user goal and product north star, recording concrete observations and coverage limits (real-model, installed-build, and accessibility limits).

## Implementation Expectations

- UI icons must use embedded vector SVG assets (`apps/desktop-nsh/src/ui/icons.rs`); do not use text characters, emoji, icon fonts, or hand-drawn ASCII glyphs as icons, including arrows, checks, close buttons, and disclosure indicators.
- Pure-Rust NSH UI surfaces must obey the Peer Native OS Design System four-layer material protocol (supersedes Frost v2, ADR 174; `apps/desktop-nsh/src/ui/theme.rs` & `surface_effects.rs`, enforced by `apps/desktop-nsh/lab/check-nsh-ui-conventions.py`): consume canonical Paper/Obsidian tokens, zero raw hex literals outside `theme.rs`/`cat_avatar.rs`/`icons.rs`, zero blue focus rings, neutral matte obsidian dark surfaces (`RGB spread <= 7`), borderless glass/vibrancy controls (zero 4-side `.border_1()` stacked on glass), WCAG AA `>= 4.5:1` including `graphite_mute` and semantic inks, dual-tier activation, and zero internal engineering terminology in user-visible copy.
- Prefer existing protocol types, reducers, registries, providers, and stores.
- Add a Provider adapter instead of adding `capabilityId` branches to central hosts.
- Add state/kernel modules instead of growing monolithic UI view files.
- Add a prompt/context source instead of concatenating new system prompt strings in multiple places.
- Add attachment or multimodal handling as governed context admission, not as hidden prompt injection.
- Preserve structured cancellation, denial, timeout, failure, and Evidence paths.
- Add focused tests when changing contracts, reducers, permission behavior, compaction, prompt assembly, or tool execution.

## Legacy Code

Some existing code may still violate this governance baseline. When touching legacy code:

- Do not expand the violation.
- Move the touched path toward the governed seam when practical.
- If full cleanup is too large, isolate the change and leave the next seam explicit in docs or tests.

The goal is not abstract purity. The goal is a system where model intent, local execution, user authorization, and factual Evidence stay separate and traceable.

## Cursor Cloud specific instructions

This section captures non-obvious environment/runtime caveats for Cloud Agents. Standard commands live in `README.md` and the `scripts` of the root/`apps/*` `package.json`; this section only adds what is not obvious there. The startup update script only runs `pnpm install --frozen-lockfile`; everything else below is already baked into the VM snapshot or must be run on demand.

### Toolchains (already provisioned in the snapshot)

- Node: use the nvm-managed Node (currently v22.23.2), not the `/exec-daemon/node` (v22.14) that is first on the raw `PATH`. `~/.bashrc` prepends the nvm `node`/`pnpm` (corepack) so a login/interactive shell resolves the right one. Node must be `>= 22.18` because several packages run TypeScript test files directly via `node --test src/*.test.ts` (native type stripping); the exec-daemon Node 22.14 fails these with `ERR_UNKNOWN_FILE_EXTENSION`.
- `pnpm` (10.22.0, pinned by `packageManager`) is provided through corepack on the nvm Node.
- Bun is installed (`~/.bun/bin`, on `PATH` via `~/.bashrc`) and runs cross-language conformance scripts in `scripts/native-cli/`.
- Rust: pinned toolchain `1.100.1` (`apps/desktop-nsh` requires `>= 1.97`, edition `2024`). On Linux, install `libgtk-4-dev`, `libpango1.0-dev`, `libwebkitgtk-6.0-dev`, `libdbus-1-dev`, and `pkg-config`.

### Building and testing

- Automated JS/TS tests import each workspace package's built `dist/`, so run `pnpm build` before `pnpm test`.
- Pure-Rust desktop tests live in `apps/desktop-nsh` (`cargo test --manifest-path apps/desktop-nsh/Cargo.toml --locked`, `python3 apps/desktop-nsh/lab/check-nsh-ui-conventions.py`).

### Running the apps

- Desktop (pure-Rust native primary product): `pnpm dev` (root) runs `cargo run --manifest-path apps/desktop-nsh/Cargo.toml --locked --bin peer-desktop-nsh`. On Linux headless containers use `GSK_RENDERER=cairo GTK_A11Y=none xvfb-run -a`.
- The credential vault relies on the OS Secret Service / keychain; tests isolate with `PEER_AGENT_HOME` and `PEER_CREDENTIAL_HELPER_PATH`.
- App data lives in `~/.peer-agent`. Never mutate the owner's live `~/.peer-agent` during testing.
- TUI/CLI: Run the native host with `cargo run --locked -p peer-cli --bin peer-native`.
