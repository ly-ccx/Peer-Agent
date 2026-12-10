---
name: release-process
description: Peer Agent RC 集成分支合批与发版流程（版本戳、release notes、CHANGELOG、根 README 漂移检查、CLI 平台矩阵核对、GitHub Pages 文档站、打 tag 触发 CI）。
whenToUse: 用户要求按 RC 列车开发或合批验证、发版、打 beta/RC/正式 tag、写 release notes、更新 CHANGELOG、检查/更新根 README、同步 docs 站点/Pages、询问如何发布 Desktop/CLI，或在正式发版前执行主人实机验收。
version: 0.1.11
---

# Peer Agent 发布流程 Skill

在本仓库执行一次 **beta / RC / 正式发版**。
本 Skill 在既有 tag 驱动 CI 流程之上，**强制纳入文档站与 Changelog 更新**，避免“只发安装包、文档还是旧的”。

修订 0.1.11（2026-12-07）：三端全量 L2 与 ADR 154 五道零泄漏真包门禁全部通过之后、汇总 PR Merge 与附注 Release Tag 之前，必须完成不可绕过的本地真包构建与主人实机验收（Owner Local Build UAT Gate）。CI 全绿或 D6 真包 10/10 不能代替主人的「测试通过」或「批准发布」。

## 范围与事实源

| 项 | 路径 / 事实 |
|---|---|
| 版本权威（发布时） | git tag `v*`（如 `v0.0.4-beta.5` / `v0.1.0-rc.47` / `v0.1.0`） |
| 仓库基线版本文件 | `VERSION` + 各 `package.json` / Cargo 清单（由 `scripts/stamp-version.mjs` 回写） |
| 产品说明（中英） | `release-notes/vX.Y.Z.md`（更新日志唯一内容来源；`<!-- locale:zh-CN -->` / `<!-- locale:en-US -->`） |
| 累积 Changelog | `CHANGELOG.md` |
| 产品入口说明 | 根 `README.md`（定位 / 安装 / 入口面 / 能力 / 仓库结构 / 文档入口；**不是**变更日志） |
| 用户向站点 | `docs/index.html`（落地）、`docs/docs.html`（文档）、`docs/changelog.html`（轻量页面外壳）、`docs/changelog-data/manifest.json` + `v<version>.json`（构建产物；按正式版/Beta 分组并按需加载） |
| Pages | `.github/workflows/pages.yml` 构建 `docs` artifact 并通过 GitHub Actions 部署 |
| 构建/发布 CI | `.github/workflows/release.yml`（推送 `v*` tag 触发） |

**不要**把 `docs/architecture/*` 或 `peer-knowledge` 工程合同文档当成对外发版站点内容提交进产品仓（架构文档默认 local-only）。

## 前置检查

1. 在干净工作区或明确列出的改动集上工作：`git status -sb`。
2. 确认目标分支及合流方式。RC 的日常 PR 和发版准备 PR 指向当前列车，列车汇总 PR 指向受保护的 `PeerAgent/dev/0.1.0`。正式版目标为 `main`。
3. 与用户确认目标版本字符串：
   - Beta — `0.0.4-beta.N` → tag `v0.0.4-beta.N`（预发布更新通道）
   - RC — `0.1.0-rc.N` → tag `v0.1.0-rc.N`（预发布构建与 Desktop beta 更新通道）
   - 正式：`x.y.z` → tag `vX.Y.Z`（latest 通道）
4. 确认本轮用户可见变更摘要（Desktop / CLI / docs / 修复 / 破坏性变更）。

## 流程（必须按序）

### 0) 冻结变更范围

2026-12-02 启用方案 1（RC 集成分支合批）。这是日常研发与 RC 发版的默认路径，沿用 2026-11-30 的固定发版列车制和 Plan A 分层门禁。仓库规则见 [AGENTS.md](../../AGENTS.md#release-pull-request-gate)。

- **创建列车**　每轮 RC 从 `PeerAgent/dev/0.1.0` 建立临时、不受分支保护的 `PeerAgent/rc-<N>-train`（如 `PeerAgent/rc-50-train`）。[CI](../../.github/workflows/ci.yml) 的自动 PR 触发目标为 `main` 和 `PeerAgent/dev/**`，RC 相关的自动 push 触发分支为 `PeerAgent/dev/0.1.0`。另有 `codex/native-rust-cli` 的独立 push 触发。列车分支上的 push 和以列车为目标的 PR 均不触发自动 CI。
- **逐单合入**　日常子需求 PR 一律从当前活跃列车切出并指向该列车。Worker 完成本地 L0，附上 UI 或交互所需的证据并确认与列车无冲突，即可报审，无需等待单 PR 的云端 GitHub Actions。主理人逐单完成代码终审，并对 UI 或交互改动做 1:1 视觉终审，通过后使用 **Squash Merge**。每个需求保留一条独立 squash commit，便于合批 CI 失败时用 `git bisect` 定位。
- **冻结范围**　锁定列车分支和已就绪的 PR 清单，核对清单中的工作均已合入列车。查阅 open PR 核对范围，将未完成需求与无关 Draft 顺延，在回执中记录原因。解决合流冲突和必过检查失败后再推进。
- **汇总验证**　待本轮需求及发版准备齐备，从列车向受保护的 `PeerAgent/dev/0.1.0` 提唯一一个汇总 PR。在合入前对最终组合候选跑完一次完整三端 L2（macOS、Ubuntu L2、Windows MSVC）并确认全绿。自动 CI 已跑完整 L2 时使用该次结果。若只跑了 L1，先同步最新开发分支到 PR 源分支，再对该源分支手动触发完整 L2，例如 `gh workflow run ci.yml --ref PeerAgent/rc-50-train -f mode=l2`。在汇总 PR 上记录运行链接和受测 SHA，核实受测文件树与待合并文件树相同，且 PR 的必过检查通过。三端全量 L2 全绿只完成合入前的自动化门禁之一。合入还须通过第 6 步的五道真包门禁和主人实机验收。开发分支合入后的 push CI 属于后续检查，不能替代合入前的门禁。
- **失败处理**　根据列车中逐单提交定位问题，在列车上修复并推送至同一个汇总 PR 重跑。候选文件树变化后重新验证，并重新绑定三端全量 L2 与五道真包门禁。这两项全绿后仍须完成第 6 步的主人实机验收。只有主人明确回复「测试通过」或「批准发布」之后，才以 merge commit 合入并保留逐单 squash 历史，再清理列车并打附注 tag。
- **独立紧急热修**　不走当前列车的小型紧急热修（如发版后线上止血）可直接向 `PeerAgent/dev/0.1.0` 提 PR，走常规单 PR CI。合入前须确认 macOS、Ubuntu 和 Windows MSVC 全绿。按改动分流的 CI 若未覆盖其中一端，对已同步开发分支的 PR 候选补跑完整 L2 并附上证据。热修一旦要打附注 tag 正式发布，必须先对将要发布的精确树完成主人实机验收。

- **L0**　对受影响的 Rust crate 运行 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings` 和定向 `cargo test`，执行零 `unsafe` 门禁。运行 `pnpm architecture:check`、`pnpm ui:check` 及受影响 TypeScript 包的 `typecheck` 和定向 `node --test`。UI 或交互类 PR 遵循 [Frost v2 等实现规则](../../AGENTS.md#implementation-expectations)，须附使用隔离数据的真实 Electron 浅色和深色主题截图，以及 DOM 和计算样式的量化证据。文档改动检查内容、链接及差异。构建工作区、release `peer-native` 和 debug `vault-fixture` 后可运行 `pnpm --filter @peer-agent/desktop smoke:bots --l1-smoke`。Linux 使用 `xvfb-run -a`。
- **L1**　对启用了自动 CI 的 PR 目标分支，`changes` 按整个 PR 差异分流。纯 Markdown、`skills/**`、`release-notes/**`、`docs/**` 走 `docs-check`。Rust、Cargo、`scripts/native-cli/**` 或协议改动走 `native-verify` 和 `ci-windows-rust`。App、包、脚本、JS 工作区改动走 `desktop-prep` 和 `js-tests`。Desktop 与其共享 Core（含 `peer-cli` 中的 `peer core --stdio` 启动路径）、包、能力改动再走 `desktop-smoke-l1`。纯 Rust CLI/TUI 改动走 Native 检查。
- **L2**　`release/**` 源分支的 PR、CI 或烟测基础设施改动、推送到 `PeerAgent/dev/0.1.0`、Nightly 和默认 `mode=l2` 的手动触发可启用全量门禁。macOS 的 `desktop-e2e-l2` 用两台 runner 分别顺序执行 1、2 片和 3、4 片，Ubuntu 四片并行。每片执行 `pnpm --filter @peer-agent/desktop smoke:bots --l2-shard <index>/4`。第 1 片始终验证 200-Bot 目录正确性并记录列表和搜索 p50，PR 和 push 超过 100 ms 或 150 ms 时记录告警。严格预算由 Nightly 执行，定向核验时也可手动使用 `enforce_catalog_performance: true`。直接调用烟测时默认执行预算，`--enforce-catalog-perf` 或 `--no-enforce-catalog-perf` 优先于 `PEER_ENFORCE_CATALOG_PERF=1|0`。各分片复用本次运行中各平台 `desktop-prep` 产出的 JS 和 Peer Core 构建。复核 `ci-macos-14`、`ci-ubuntu-latest`、`ci-windows-rust` 和各分片均实际运行并通过。
- **Nightly**　`ci-nightly.yml` 每日 18:00 UTC（北京时间 02:00）调用 `PeerAgent/dev/0.1.0` 上的 L2，以 `enforce_catalog_performance: true` 严格执行 100/150 ms 性能预算。调度文件进入默认分支 `main` 后，GitHub 才会启用定时触发。

定向核验发版源、版本、站点与相关恢复路径。L2 的标准产品回归还包含 `qa:product:capture` 和人工证据审阅。记录未采集项以及尚未通过的检查。候选源码变化后，将验证重新绑定到实际发布提交。

打 tag 前复核本班 PR 清单、目标分支的已验证提交，以及主人对当前精确树本地安装包的「测试通过」或「批准发布」。交付回执列出本班实际合入 PR、顺延项及原因、最终候选、L2 回执、五道真包回执和主人验收结论。若 tag 已推送但尚未发布，先停掉旧流水线、保留证据并核对 Release/npm 是否存在。已有正式产物或 npm 版本不得覆盖重发。

- 用 `git log` / `git diff` 汇总自上一 tag 以来的用户可见变更。
- 上一 tag 可参考：`git tag --list 'v*' --sort=-v:refname | head`。
- 分类：新功能 / 优化 / 修复 / 破坏性变更 / 已知问题。
- 明确是否包含 **文档站** 变更（`docs/*`、logo、Pages 文案）。

### 1) 写 `release-notes`（产品向，中英）

创建：

```text
release-notes/v<version>.md
```

结构必须兼容现有解析（站点 `docs/changelog.html` 从该目录生成内容）：

```markdown
<!-- locale:zh-CN -->
## 说明
- …

## 新功能
- …

## 优化
- …

## 修复
- …

## 已知问题
- …

<!-- locale:en-US -->
## Notes
- …

## What's New
- …

## Improvements
- …

## Fixes
- …

## Known Issues
- …
```

要求：

- 中英都写；用户能读懂，避免纯内部模块名堆砌。
- 若本轮有 **文档站 / Changelog / Pages** 更新，在中英各加一条明确说明。
- 不要把未用户可见的纯重构硬写成“新功能”。

### 2) 更新 `CHANGELOG.md`

- 在文件顶部 `## Unreleased` 之下或新增 `## v<version>` 段（与仓库既有风格一致）。
- 与 `release-notes` 保持同版本事实，可更偏工程列表，但仍应可读。
- 若存在 Unreleased 条目，发版时迁入该版本段并清空 Unreleased 占位。

### 3) 更新 GitHub Pages 文档站（`docs/`）

**本 Skill 的增量要求：发版不得跳过文档。**

至少检查并在需要时更新：

| 文件 | 何时必须改 |
|---|---|
| `docs/changelog.html` | **生成门禁**：新版本 notes 已写则运行 `pnpm build:changelog`；禁止手工维护 `ENTRIES` |
| `docs/docs.html` | 用户可见行为/命令/安装/能力（Skill/Plugin/MCP/权限）有变更 |
| `docs/index.html` | 定位文案、下载入口、入口能力（Desktop/CLI）有变更 |
| `docs/docs.html` / `docs/index.html` 中的版本与发布态文案 | 残留旧版本示例（如 `v0.0.1-beta.*`）或未发布态文案（如 `install (when published)`）时**必须**改 |
| `docs/logo*.png` / `favicon*.png` | 品牌资源变更时同步 |

#### `docs/changelog.html` 生成门禁（禁止 stamp / tag 前跳过）

`release-notes/*.md` 是更新日志唯一内容来源。不要手工编辑 `docs/changelog-data/`；生成器会输出轻量 manifest，并为每个版本生成独立 JSON。`docs/changelog.html` 只保留页面与按需加载逻辑，Pages Actions 会在部署前从 notes 重新生成数据。

发版前必须同时满足：

1. `CHANGELOG.md` 含本版标题（如 `## 0.0.4-beta.N`）
2. `pnpm build:changelog` 成功，随后 `pnpm check:changelog` 通过
3. 目标版本的 notes 含非空的 zh-CN 与 en-US 段落
4. `docs/changelog-data/manifest.json` 的 `generatedAt` 为真实时间戳（生成器从 `release-notes/` 最近提交派生；`check:changelog` 会拒绝 epoch 占位 `1970-01-01`）

本地核验（失败则**禁止**进入 stamp / tag）：

```bash
# 把 VERSION 换成目标版本号，如 0.0.4-beta.5
VERSION=0.0.4-beta.5
rg -n "## ${VERSION}" CHANGELOG.md
pnpm build:changelog
pnpm check:changelog
test -f "docs/changelog-data/v${VERSION}.json"
rg -n "\"version\":\"v${VERSION}\"" docs/changelog-data/manifest.json | head
# generatedAt 非 epoch 占位（check:changelog 已含该断言，此处仅显式复核）
node -e "const m=require('./docs/changelog-data/manifest.json'); if (m.generatedAt==='1970-01-01T00:00:00.000Z' || Number.isNaN(Date.parse(m.generatedAt))) { console.error('generatedAt invalid:', m.generatedAt); process.exit(1); } console.log('generatedAt ok:', m.generatedAt)"
```

操作要点：

1. 以 `release-notes/` + 代码真实行为为准，**禁止**文档继续描述已删除命令/别名（例如独立 `/history-earlier`）。
2. **禁止**只写 notes 就 stamp/tag；CHANGELOG + `docs/changelog.html` 未过硬门禁则停。
3. 本地预览（可选但推荐）：

```bash
python3 -m http.server 8777 --directory docs
# 打开 http://127.0.0.1:8777/ 与 /docs.html /changelog.html
```

4. 提交 `docs/*`、`CHANGELOG.md` 与 notes 到将要打 tag 的分支（Pages 从该分支的 `/docs` 构建，确保该分支包含站点提交）。

### 3.5) 根 `README.md` 漂移检查（每次必做，条件更新）

**检查必做；完整重写不默认。** 根 README 是产品入口页，不是 `CHANGELOG` / `release-notes` 的替代品。

#### 每次发版至少扫这些字段

1. **版本表述** — 是否仍写过时 early-development / 旧版本号；**且不得引用尚未发布的版本**：无对应 git tag 与 release note 的版本（如刚 stamp 的 `0.0.5-beta.1` 开发线）只能写作「开发中」，不得写成「当前 beta 通道」。可写当前系列（如 `0.0.4`）或指向 `VERSION` / Release。
2. **安装路径与平台矩阵** — `@peer-agent/cli`、`peer`、Desktop 开发/打包命令是否与本轮一致；README 中的 **CLI** 平台表述必须与 `packages/npm-cli/lib/platform.mjs` 的 `supported` 矩阵一致（当前 `darwin-arm64` 与 `linux-x64` 一等支持，其余平台 `supported: false` 并在 postinstall 明确失败）。**Desktop** 平台矩阵是另一条轨道：macOS + Windows + Linux x64（AppImage / `.deb` + `latest-linux.yml`）为一等 Release 资产；不要把 CLI 矩阵读成「Linux 只有 CLI」。
3. **入口面** — Desktop / TUI / CLI 是否仍与产品一致。
4. **核心能力** — Agent / Plan / Goal / Quick Chat / Browser·Workbench / MCP / Skills 等用户可见能力是否过时或遗漏。
5. **链接存活** — 相对链接与文档入口是否可达；禁止再把已迁出的架构文档写成代码仓内死链。
6. **站点版本与发布态文案** — `docs/docs.html` / `docs/index.html` 中不得残留旧版本示例（如 `v0.0.1-beta.*`）或未发布态文案（如 `install (when published)`、demo 里的旧版本号）。
7. **新用户可见能力闭环** — 本轮 CHANGELOG / release-notes 里新增的用户可见能力（如自动更新、内嵌浏览器、Roundtable），必须显式决策：写进根 README 与落地页，**或**记录为有意暂不写（在发版汇报中说明理由）；不允许无声漏掉。

#### 仅在命中触发条件时更新 README

| 触发条件 | 动作 |
|---|---|
| 纯 bugfix / 内部重构 / 文案微调 | 通常 **no-op**（记录已检查） |
| 安装方式、入口面（Desktop / TUI / CLI）变化 | **更新** |
| 主能力上线/下线或对外叙事变化（模式、Goal、Quick Chat、Browser 等） | **更新** |
| Roadmap 大项完成态变化 | **建议更新** |
| 文档结构迁移导致 README 死链 | **更新** |
| 正式版（非 beta）或重大定位调整 | **更新** |

结果只允许两种，并在发版汇报中写明：

- `README: no-op` — 已检查，无需改
- `README: updated` — 本轮已改并随发版准备提交

**非目标：**

- 不要把每条 bugfix 写进 README
- 不要把 README 当 CHANGELOG 用
- 不要在发版流程里维护 `peer-knowledge` 架构长文

### 3.6) 开启开发线（与「发布」严格区分）

当目标是**开启 `x.y.z` 开发线**（如 stamp `0.0.5-beta.1`）而非发布时，只允许最小动作集：

- `node scripts/stamp-version.mjs x.y.z-beta.1` 回写 `VERSION` / manifests；
- `CHANGELOG.md` 顶部写入 `## x.y.z-beta.1 - <date>` 段，并明确注明「开启开发线」（如 `Open the 0.0.5 development line from the published 0.0.4 / origin/main`）。

**禁止**（否则会造成「CHANGELOG 有、站点无、README 当已发布」的分裂状态）：

- 写 `release-notes/vx.y.z-beta.1.md`（还没有可发布的用户可见变更）；
- 运行 `build:changelog` / 提交 `docs/changelog-data` 变更；
- 把该版本写进根 README / 站点任何「当前 beta 通道 / latest」表述。

README 若必须提及该版本，只能写「`0.0.5` 开发中（尚未发布）」；「当前 beta 通道」只允许引用**已有 tag 且已有 release note** 的版本（当下即 `v0.0.4-beta.4`）。

### 4) 版本戳（工作区）

```bash
node scripts/stamp-version.mjs <version>
# 例：node scripts/stamp-version.mjs 0.0.1-beta.44
node scripts/check-version.mjs
```

- `stamp-version.mjs` 会写 `VERSION`、各 package.json、相关 Cargo 文件。
- **不**自动 commit；由执行者提交。
- `check-version.mjs` 必须通过后再进入 tag。

### 5) 提交发版准备提交

建议拆分或聚合为清晰 commit（示例）：

```text
release: prepare v<version>

- release-notes + CHANGELOG
- docs site sync (changelog/docs/landing as needed)
- README drift check (no-op or update)
- stamp version manifests
```

发版准备提交包含本轮发版资料和版本同步。根 `README.md` 若有更新则一并提交。经用户授权的发版规则更新可纳入同一准备提交。

### 6) 主人实机验收后合流并打附注 tag（触发 CI）

RC 的发版准备 PR 先合入当前列车。终审人确认唯一汇总 PR 上，最终精确候选已同时满足：子 PR 已合齐、版本戳与中英 release notes 就绪、三端全量 L2 全绿、ADR 154 五道真包门禁 10/10。这些条件只允许进入主人实机验收。它们不允许合并汇总 PR、删除列车或推送附注 tag。正式版与紧急热修在推送附注 tag 前，同样必须先通过五道真包门禁，再完成主人实机验收。

在本地真包预验前，先用最终候选编译 `cargo build -p peer-cli --bin peer-native`，并在工作区依赖构建后执行 `pnpm test:live-golden-path`。发版前执行 `PEER_LIVE_GATE_OUT=<报告路径> pnpm test:live-golden-path --live-engines` 实弹复验。八步、至少一个已登录第三方引擎的四项实弹检查、个人数据零污染均须通过。保存与候选 SHA 绑定的 JSON 回执。

最终候选合流前必须通过 ADR 154 D6 的 [五道零泄漏真包门禁](../../AGENTS.md#pre-tag-real-world-release-gate)。在版本已对齐的最终候选上执行：

```bash
pnpm release:precheck:realworld --output "/tmp/peer-release-realworld-$(git rev-parse --short HEAD)"
```

- 五道门禁检查真实 macOS 包及内置 Core、Finder 最小 PATH 与真实外部 CLI、重度历史与 60 秒热空闲、双主题非空多币种明细和执行引擎交互，以及 10 项机审汇总。真实 Codex 对话、审批拒绝与 Stop 从 `--codex-home`、`PEER_GATE_CODEX_HOME` 或本机 Codex 登录状态读取一次性登录副本。副本仅用于隔离验收并在退出时删除。
- 出现 FAIL、缺少截图或回执、使用缩减规模，或候选源码发生变化时，阻断候选合流和 Tag。故障修复后在同一候选树上重跑完整门禁。
- 主理人核对回执的提交、版本和包摘要，确认 10/10 PASS，并按原生像素复核 Paper 与 Obsidian 共六张截图后签收。保存 JSON 和 Markdown 回执、截图和 SHA-256。严禁仅凭 mock 测试或空数据目录截图放行发版。10/10 只表示可以开始下面的主人实机验收。

五道门禁与三端全量 L2 都通过后，必须完成 [本地真包构建与主人实机验收（Owner Local Build UAT Gate）](../../AGENTS.md#owner-local-build-uat-gate)。任何 Agent 或发布主理人不得以「CI 已全绿」或「自动化 D6 真包冒烟已 10/10 通过」跳过这一步。

1. 在与最终发版文件树完全一致的干净精确提交上本地构建最新真包。`pnpm dist:mac` 必须成功（含打包运行时校验），并交付本次写出的 macOS arm64 Desktop 包：`dist-electron/mac*/Peer Agent.app` 与 `dist-electron/Peer-Agent-<version>-arm64.dmg`。同一次构建还须交付原生 CLI：`target/release/peer-native`、`target/release/peer-credential-helper`，以及随后执行 `node scripts/package-cli-archive.mjs darwin-arm64` 得到的 `cli-dist/peer-darwin-arm64.tar.gz`。核对安装包版本与 `VERSION`、目标 tag 一致；对 `.app` 执行 `codesign --verify --deep --strict` 且必须成功，并记录实际签名身份。本地缺少 Apple 公证凭据时，electron-builder 会跳过公证；交付说明必须写明这一点，且不得把该本地包说成 Release CI 的 Developer ID 产物。记录 `git rev-parse HEAD` 与 `git rev-parse 'HEAD^{tree}'`。开发服务器、旧包或其他 SHA 的包一律无效。
2. 把安装包与 CLI 的绝对路径、启动和安装指引，以及本次核心改动自测清单交给主人。由主人亲自实机测试。
3. 主人发现问题后必须修复，并重跑该修复触及的门禁。候选文件树一旦变化，三端全量 L2 与五道真包门禁都要在新树上重跑。然后基于新精确树重新构建并再次交付。禁止复用旧包。
4. 只有主人明确回复「测试通过」或「批准发布」后，才允许以 merge commit 合并汇总 PR、删除临时列车，并推送附注 Release Tag。该 tag 才会触发 `release.yml` 与 `pages.yml`。主理人自己的签收不能代替主人的回复。合流产生的提交若文件树与主人批准的树不一致，批准作废，必须按新树重新构建并请主人复测后才能打 tag。

```bash
# 主人批准且合流后，在隔离工作区查看终审确认的目标分支提交。
# approved_tree 换成主人验收时记录的 git rev-parse 'HEAD^{tree}'。
version=0.1.0-rc.47
release_target=PeerAgent/dev/0.1.0
approved_tree=REPLACE_WITH_OWNER_APPROVED_TREE_SHA
git fetch origin "$release_target" --tags
git switch --detach "origin/$release_target"
git rev-parse HEAD
test "$(git rev-parse 'HEAD^{tree}')" = "$approved_tree"
# 文件树不一致则停止。回执还须含三端 L2、五道 10/10，以及主人「测试通过」或「批准发布」。
RELEASE_TAG="v$version" RELEASE_COMMIT=HEAD pnpm release:source-check
git tag -a "v$version" -m "$version"
git push origin "refs/tags/v$version"
```

`release:source-check` 校验 tag 版本与候选的 `VERSION`。稳定版还要求发布提交在 `origin/main` 中。RC 的目标分支、已合入范围和精确提交由发版回执核对，任何门禁失败均暂停 tag。

CI（`release.yml`）会：

- 在任何构建/发布前运行 `version:check` 与 `release:source-check`
- 从 tag 解析版本/通道
- matrix 构建 Desktop（mac / win / linux x64 AppImage + `.deb`）
- 组装 CLI 归档（含 `peer` + `peer-credential-helper`；当前矩阵 `darwin-arm64` + `linux-x64`，脚本 `scripts/package-cli-archive.mjs`）
- 上传更新清单（`latest-mac.yml` / `latest.yml` / `latest-linux.yml`，或 beta 等价文件）
- 创建/更新 GitHub Release，上传产物与更新清单

**不要**在本地绕过 workflow 手工伪造“已发布”状态，除非用户明确要求且你说明风险。

### 7) 发布后核验

1. GitHub Actions：对应 tag 的 workflow 成功。
2. GitHub Release：安装包 / CLI 归档 / notes 可见。
3. Pages（若本轮改了 `docs/`）：

```bash
curl -sI https://ly-ccx.github.io/Peer-Agent/ | head
curl -sI https://ly-ccx.github.io/Peer-Agent/docs.html | head
curl -sI https://ly-ccx.github.io/Peer-Agent/changelog.html | head
# 内容冒烟：新版本号是否出现在 changelog 页
curl -sL https://ly-ccx.github.io/Peer-Agent/changelog.html | rg -n "<version>" | head
# 数据冒烟：线上 manifest 的 latest 通道与本版一致，且 generatedAt 非 epoch 占位
curl -sL https://ly-ccx.github.io/Peer-Agent/changelog-data/manifest.json | node -e "let s='';process.stdin.on('data',d=>s+=d).on('end',()=>{const m=JSON.parse(s);console.log('latest:',JSON.stringify(m.latest),'generatedAt:',m.generatedAt);if(m.generatedAt==='1970-01-01T00:00:00.000Z'||Number.isNaN(Date.parse(m.generatedAt)))process.exit(1);})"
```

4. 若 Pages 仍显示旧内容：确认已 push 到 Pages source 分支，等待 `built`，必要时硬刷新。

## 文档更新清单（发版 Definition of Done 的一部分）

发版完成前，下列项必须为真：

- [ ] `release-notes/v<version>.md` 存在且含 zh-CN + en-US
- [ ] `CHANGELOG.md` 含该版本条目
- [ ] **生成门禁**：`pnpm build:changelog && pnpm check:changelog` 通过
- [ ] 已用本地核验命令确认 CHANGELOG + 生成后的 changelog 包含本版；失败则未 stamp/tag
- [ ] 用户可见产品变更已反映到 `docs/docs.html`（若有）
- [ ] 相关 release notes、生成器、`docs/*` 与 `CHANGELOG.md` 已提交；Pages workflow 可从该 ref 构建
- [ ] 已完成根 `README.md` 漂移检查（版本口径 / 安装与 CLI 平台矩阵 / 入口 / 能力 / 链接 / 站点版本文案 / 新能力闭环）
- [ ] 若命中 README 触发条件：已更新并随发版提交；否则汇报中记录 `README: no-op`
- [ ] 若有「开启开发线」动作：只做了 3.6 允许的最小动作，未伪造发布态（无 notes / 无站点数据 / README 不写「当前通道」）
- [ ] `stamp-version` + `check-version` 通过
- [ ] 最终精确候选的三端全量 L2 已全绿，回执含受测 SHA 与运行链接，且受测文件树与待发布文件树一致
- [ ] ADR 154 五道零泄漏真包门禁在同一精确树上 10/10 通过，回执、截图与 SHA-256 已保存
- [ ] 同一精确树的 Core 八步和 `--live-engines` 实弹复验通过，JSON 回执已保存
- [ ] 已基于该精确树 SHA 本地构建最新 macOS arm64 Desktop `.app` / `.dmg` 与原生 CLI，并核对版本号、`codesign --verify --deep --strict` 与树 SHA
- [ ] 安装包与 CLI 的绝对路径、启动/安装指引和本轮核心改动自测清单已交付主人亲自实机测试
- [ ] 主人已明确回复「测试通过」或「批准发布」。若测试发现问题，已修复、重跑对应门禁，并基于新精确树重新构建交付复测，未复用旧包
- [ ] 仅在上述批准之后：RC 汇总 PR 已以 merge commit 合入 `PeerAgent/dev/0.1.0`，临时列车已删除；附注 `v<version>` tag 从与主人验收树一致的提交推送，并触发 `release.yml` / `pages.yml`
- [ ] 线上 Pages / Release 冒烟通过

## 权限与安全

- 推送 tag / 发布需要 git remote 写权限与 GitHub 权限。
- 不要在 notes 或 docs 中粘贴密钥、证书、notarization 敏感材料。
- 签名/公证密钥仅存在于 CI secrets；本地不要回写 secrets。

## 常见失败

| 现象 | 处理 |
|---|---|
| `check-version.mjs` 失败 | 先 `stamp-version.mjs` 再检查；勿手改漏文件 |
| Release CI 未触发 | 确认 tag 名 `v*` 且已 `git push origin v…` |
| Pages 无新 changelog / 「最新」仍是上版 | 先运行生成与检查命令，再检查 `Deploy GitHub Pages` workflow；不要手工修改 `ENTRIES` 或切换版本分支 |
| `manifest.json` 的 `generatedAt` 是 `1970-01-01` | 生成器旧版或数据未重建：升级到修复后的 `build-changelog.mjs` 并重跑 `pnpm build:changelog && pnpm check:changelog`；新版从 `release-notes/` 最近提交派生真实时间戳 |
| README 写的 beta 通道与站点 manifest `latest.beta` 不一致 | 核对该版本是否有 git tag + release note；只有已发布版本可写「当前通道」，未发布开发线只能写「开发中」（见 3.6） |
| CLI 归档缺 helper | 以 workflow 为准；文档/notes 写清 `peer` + `peer-credential-helper` 同目录要求 |
| 文档仍写已删命令 | 发版前以代码 registry 为准扫一遍 `docs/docs.html` |
| 根 README 仍写旧入口/死链 | 执行 3.5 漂移检查；命中触发条件则更新，勿用 notes 顶替 |
| 准备在 CI 全绿或 D6 10/10 后直接 Merge / 打 tag | 停。先交付当前精确树的本地最新真包并完成主人实机验收。没有主人的「测试通过」或「批准发布」之前，禁止合并汇总 PR、删除列车和推送 tag |

## Agent 执行协议

1. 先复述将要发布的 **version**、分支、是否含 docs / README 变更，再动版本文件。若只是开启开发线，声明走 3.6 最小动作集而非发布流程。
2. 每完成一个大步骤（notes → CHANGELOG → changelog 生成门禁 → 其他 docs → README 漂移检查 → stamp → 三端全量 L2 → 五道真包门禁 → 主人实机验收 → merge/tag → verify）简短汇报 Evidence（路径/命令结果）。
3. 进入 stamp/tag 前必须贴出 `pnpm check:changelog` 的通过输出；缺失则停。
4. README 步骤必须给出 `README: no-op` 或 `README: updated`，禁止静默跳过检查。
5. 任何一步失败：停止后续 stamp、merge 与 tag，保留已改文件说明，不要强行推 tag。
6. 用户若只要“写 notes 不发版”：只做 0–3.5 步，不 stamp、不 tag。
7. 合并汇总 PR、删除列车、推送附注 tag 之前，必须已经交付当前精确树的本地最新安装包和原生 CLI，并且主人明确回复「测试通过」或「批准发布」。CI 全绿、五道门禁 10/10 和主理人签收都不能代替这句回复。主人指出问题后，修复并重跑相应门禁，基于新精确树重新构建后再交付，禁止复用旧包。

## 最小命令速查

```bash
# 1) 准备说明与文档（编辑器/补丁）
# release-notes/vX.Y.Z.md, CHANGELOG.md, docs/*
# 根 README.md：漂移检查；仅触发时更新

# 2) 版本对齐
node scripts/stamp-version.mjs X.Y.Z
node scripts/check-version.mjs

# 3) 提交并推送分支
git add release-notes CHANGELOG.md docs README.md README.zh-CN.md VERSION package.json apps packages crates Cargo.lock
git commit -m "release: prepare vX.Y.Z"
git push origin HEAD

# 4) 仅在主人对当前精确树回复「测试通过」或「批准发布」之后
#    终审人在合流后的目标分支精确提交上打附注 tag（示例为 RC）
version=0.1.0-rc.47
release_target=PeerAgent/dev/0.1.0
approved_tree=REPLACE_WITH_OWNER_APPROVED_TREE_SHA
git fetch origin "$release_target" --tags
git switch --detach "origin/$release_target"
test "$(git rev-parse 'HEAD^{tree}')" = "$approved_tree"
# 核对文件树、真包 10/10 回执、双主题像素签收与主人批准原文。任一项缺失则停止。
RELEASE_TAG="v$version" RELEASE_COMMIT=HEAD pnpm release:source-check
git tag -a "v$version" -m "$version"
git push origin "refs/tags/v$version"

# 5) 核验 Pages / Release
gh run list --workflow=release.yml --limit 5
gh release view vX.Y.Z
curl -sL https://ly-ccx.github.io/Peer-Agent/changelog.html | rg -n "X.Y.Z" | head
```
