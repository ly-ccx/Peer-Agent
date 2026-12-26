// ADR 167 D6.1. Count typed call sites in both directions, never references to a name.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const desktop = "apps/desktop-nsh/src";
const core = "crates/peer-core-rpc/src";
const contract = "crates/peer-contract/src";
const read = (path) => readFileSync(path, "utf8");
const registry = contract + "/registry.rs";
const source = read(registry);
const entries = [...source.matchAll(/^([A-Za-z0-9]+)\s+([A-Z0-9_]+)\s+"([^"]+)"\s+([^;]+);/gm)];
for (const col of [1, 2, 3]) {
  assert.equal(new Set(entries.map((m) => m[col])).size, entries.length, "duplicate contract");
}

function sources(root) {
  return readdirSync(root, { recursive: true })
    .map((p) => p.replaceAll("\\", "/"))
    .filter((p) => p.endsWith(".rs") && !/(?:^|[/_])tests?[./]/.test(p))
    .map((p) => [
      p,
      read(root + "/" + p).replace(/^\s*\/\/.*$/gm, ""),
    ]);
}

const ui = sources(desktop);
const server = sources(core);
const rpcs = entries.filter((m) => m[4].includes("=>"));
const notices = entries.filter((m) => !m[4].includes("=>"));
assert.equal(rpcs.length, 199, "unexpected RPC inventory");
assert.equal(notices.length, 48, "unexpected notification inventory");
assert(!/\bReceipt\b/.test(source), "generic Receipt response");

// Only internal transport adapters may forward dynamic names. Bound each by file,
// operation, first argument and count, including calls whose argument is a constant.
function checkTransport(files, operations, forwards) {
  const allowed = new Set(forwards);
  for (const [path, text] of files) {
    for (const [, operation, expression] of text.matchAll(operations)) {
      const key = [path, operation, expression.trim()].join(" ");
      assert(allowed.delete(key), "Unregistered call or emission in " + key);
    }
    assert(!/\b(?:emit|emit_caller)\s*::\s*<[^>]+>\s*\(\s*(?:serde_json::)?json\s*!/.test(text), "raw JSON emission in " + path);
  }
  assert.equal(allowed.size, 0, "transport adapter changed");
}
checkTransport(ui, /\.(request|request_with_timeout|send_request|call_control|call_typed|edit_request|call)\s*\(\s*([^,]+),/g,
  ["rpc/mod.rs request E::METHOD", "rpc/mod.rs request_with_timeout E::METHOD"]);
checkTransport(server, /\.(notify|notify_caller|notify_stream|broadcast_notification)\s*\(\s*([^,]+),/g,
  ["server.rs notify N::METHOD", "server.rs notify_caller N::METHOD", "server.rs broadcast_notification N::METHOD", "server.rs broadcast_notification method"]);

// A direct JSON-RPC envelope must not bypass the typed emitter either.
for (const [path, text] of server) {
  assert(!/"method"\s*:\s*(?!N::METHOD\b)(?:[A-Za-z_]\w*::)*[A-Z][A-Z0-9_]*\b/.test(text), "raw method constant in " + path);
  for (const [, method] of text.matchAll(/"method"\s*:\s*"([^"]+)"/g)) {
    assert(!notices.some(m => m[3] === method), "raw notification envelope in " + path);
  }
}

function typedSites(files, operation, methods) {
  const sites = new Map(methods.map((m) => [m[1], new Set()]));
  const pattern = new RegExp("\\b(?:" + operation + ")\\s*::\\s*<\\s*(?:peer_contract::registry::)?(\\w+)\\s*,?\\s*>\\s*\\(", "g");
  for (const [path, text] of files) {
    // Inline test calls must not satisfy the production inventory. An external
    // "mod tests;" declaration does not end a production source file.
    const production = text.split(/#\[cfg\(test\)\]\s*mod tests\s*\{/)[0];
    for (const [, marker] of production.matchAll(pattern)) {
      if (marker === "E" && path === "rpc/mod.rs" && text.includes("self.call::<E>(&request)")) continue;
      assert(sites.has(marker), "unregistered typed site " + path + " " + marker);
      sites.get(marker).add(path);
    }
  }
  for (const [marker, paths] of sites) {
    assert(paths.size, "orphan registration " + marker + " missing " + operation);
  }
  return sites;
}
// The connection-pinned directory adapter owns these two typed calls.
// Keep every existing NSH call mandatory during the staged client migration.
const directory = rpcs.filter(m => ["ReadDirectory","MutateDirectory"].includes(m[1]));
assert.equal(directory.length, 2);
const calls = typedSites(ui, "call|call_control|checked_request|edit_request", rpcs.filter(m => !directory.includes(m)));
const pinned = typedSites(server.filter(([p]) => p === "local_client/directory.rs"), "directory_request", directory);
assert.equal(calls.size, 197);
for (const [marker, paths] of pinned) calls.set(marker, paths);
const emissions = typedSites(server, "emit|emit_caller", notices);
const decodes = typedSites(ui, "decode_notification", notices);
console.log("NSH and local client typed RPC " + calls.size + "/199, Receipt 0");
console.log("Core typed emit " + emissions.size + "/48, NSH typed decode " + decodes.size + "/48");
if (process.argv.includes("--inventory")) {
  console.log("\n| 方法 | 契约 | 关联类型 | 调用或发射 | 接收 |\n|---|---|---|---|---|");
  for (const [, marker, , method, types] of entries) {
    console.log("| " + [method, marker, "\x60" + types + "\x60", [...(calls.get(marker) ?? emissions.get(marker))].join(", "),
      decodes.has(marker) ? [...decodes.get(marker)].join(", ") : "NSH E::Response"].join(" | ") + " |");
  }
}

// External schemas, provider arguments and the sanitized error object of a
// third-party engine are the only open wire fields. Bind exceptions to fields.
const open = new Set(["ToolIdentity.arguments", "ToolIdentity.arguments_preview", "ToolCall.args",
  "ToolPreview.error", "McpTool.input_schema", "McpCapability.input_schema"]);
for (const [file, text] of sources(contract)) {
  let dto = text;
  if (file === "driver_ir.rs") {
    for (const [variant, field] of [["ToolCallRequested", "arguments_preview"], ["ToolCallCompleted", "error"]]) {
      const slot = new RegExp(variant + "\\s*\\{[^{}]*?"+field+": Option<crate::RawVendorPayload>");
      assert(slot.test(dto), "missing driver payload slot " + field);
      dto = dto.replace(slot, match => match.replace("crate::RawVendorPayload", "()"));
    }
  }
  if (file === "lib.rs") dto = dto.replace("params: serde_json::Value,", "");
  if (file === "responses.rs") dto = dto.replace("type Value = InstalledServers;", "");
  if (file === "vocabulary.rs") dto = dto.replace("pub struct RawVendorPayload(pub Box<serde_json::value::RawValue>);", "");
  dto = dto.replace(/^\s*(\w+) \{.*$/gm, (line, type) => line.replace(/(\w+):crate::RawVendorPayload/g, (_, field) => {
    assert(open.delete(type + "." + field), "undocumented open field " + type + "." + field);
    return "";
  }));
  assert(!/\b(Value|RawValue|RawVendorPayload|Receipt)\b/.test(dto), "untyped DTO in " + file);
}
assert.equal(open.size, 0, "stale open field exceptions");
const values = readdirSync(desktop + "/rpc", { recursive: true })
  .filter((p) => p.endsWith(".rs"))
  .reduce((n, p) => n + (read(desktop + "/rpc/" + p).match(/\bValue\b/g)?.length ?? 0), 0);
assert(values <= 17, "NSH RPC Value count rose to " + values);
console.log("NSH RPC Value references " + values);

if (process.env.NODE_TEST_CONTEXT) {
  function rejects(name, file, mutate, expected) {
    test(name, () => {
      const dir = mkdtempSync(join(tmpdir(), "peer-contract-"));
      try {
        for (const root of [contract, desktop, core]) cpSync(root, join(dir, root), { recursive: true });
        const original = read(file);
        const changed = mutate(original);
        assert.notEqual(original, changed);
        writeFileSync(join(dir, file), changed);
        const child = spawnSync(process.execPath, [fileURLToPath(import.meta.url)], {
          cwd: dir, encoding: "utf8", env: { ...process.env, NODE_TEST_CONTEXT: "" },
        });
        assert.equal(child.status, 1, child.stderr);
        assert.match(child.stderr, expected);
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    });
  }
  rejects("missing pinned directory call", core + "/local_client/directory.rs", s => s.replace("directory_request::<MutateDirectory>", "missing::<MutateDirectory>"), /orphan registration MutateDirectory/);
  rejects("generic response", registry, s => s.replace("=> Vec<ConversationMeta>;", "=> Receipt;"), /generic Receipt response/);
  rejects("untyped emit", core + "/server.rs", s => "peer.notify(peer_contract::registry::BUS_EVENT, json!({}));\n" + s, /Unregistered call or emission/);
  rejects("raw JSON envelope", core + "/server.rs", s => 'writer.send_value(&json!({"method":peer_contract::registry::BUS_EVENT,"params":{}}));\n' + s, /raw method constant/);
  rejects("orphan RPC", desktop + "/rpc/mod.rs", s => 'client.request("orphan.rpc", json!({}));\n' + s, /Unregistered call or emission/);
  rejects("Value ratchet", desktop + "/rpc/mod.rs", s => s + "\ntype Regression = serde_json::Value;", /NSH RPC Value count rose/);
  rejects("missing decoder", desktop + "/state/notifications.rs", s => s.replace("decode_notification::<BusEvent>", "ignore::<BusEvent>"), /orphan registration BusEvent/);
}
