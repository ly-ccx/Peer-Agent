# External host example (open runtime only)

This sample shows how to consume Peer Agent **open runtime** packages without installing Desktop or CLI.

## What you install

```bash
npm install @peer-agent/protocol @peer-agent/runtime-core @peer-agent/runtime-sdk
```

To install the preview SDK and its matching dependencies, use the npm `rc` tag:

```bash
npm install @peer-agent/runtime-sdk@rc
```

## What you do **not** need

- Electron / Desktop App
- `@peer-agent/cli` / `peer` binary
- `@peer-agent/runtime-node` (private host adapter; not public product surface)

## Run from this monorepo

```bash
# from repo root
pnpm --filter @peer-agent/protocol build
pnpm --filter @peer-agent/runtime-core build
pnpm --filter @peer-agent/runtime-sdk build

cd examples/external-host
npm install
npm start
```

Expected: JSON with `"ok": true`, `replacedProviderSummary`, an evidence export kind, and completed session/pipeline statuses.

## What this proves

| Package | Role in the sample |
|---------|--------------------|
| `@peer-agent/protocol` | Shared contracts (types; often transitive via sdk) |
| `@peer-agent/runtime-core` | Capability registry `replace()`, Evidence export packing |
| `@peer-agent/runtime-sdk` | `createRuntimeSdk` / session / pipeline orchestration |

Your host only implements environment ports (provider execution, blocking, optional hooks).  
The open runtime owns ordering, turn lifecycle, and event sequencing.

## Product vs library install

| Want | Install |
|------|---------|
| Terminal product (`peer`) | `npm i -g @peer-agent/cli@rc` for the Project Bot preview |
| Embed runtime in your host | `npm i @peer-agent/runtime-sdk` (+ protocol/core as resolved) |
| Desktop GUI | Desktop release artifacts |

These are **parallel product surfaces**, not nested dependencies.
