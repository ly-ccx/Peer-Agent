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
const protocol = "crates/peer-protocol/src";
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
assert.equal(rpcs.length, 201, "unexpected RPC inventory");
assert.equal(notices.length, 48, "unexpected notification inventory");
assert(!/\bReceipt\b/.test(source), "generic Receipt response");

// Only internal transport adapters may forward dynamic names. Bound each by file,
// operation, first argument and count, including calls whose argument is a constant.
function checkTransport(files, operations, forwards) {
  const allowed = new Set(forwards);
  for (const [path, raw] of files) {
    // Match the typed inventory's production boundary. Fixture clients may
    // send raw requests to exercise rejection paths.
    const text = production(raw);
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

// Preserve byte positions for checking real match arms. In particular, a
// string, comment or test body must not stand in for a production call.
function rustCode(text) {
  return text.replace(/\/\/[^\n]*|\/\*[\s\S]*?\*\/|\br(#+)"[\s\S]*?"\1|"(?:\\[\s\S]|[^"\\])*"|'(?:\\.|[^'\\\n])'/g,
    literal => literal.replace(/[^\n]/g, " "));
}

function production(text) {
  const code = rustCode(text);
  const tests = /#\s*\[\s*(?:cfg\s*\(\s*test\s*\)|(?:tokio::)?test)\s*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:mod|fn|impl|struct|enum)\b[^{;]*\{/g;
  let next, result = "", start = 0;
  while ((next = tests.exec(code))) {
    let depth = 1, end = tests.lastIndex;
    while (depth && end < code.length) {
      if (code[end] === "{") depth++;
      if (code[end] === "}") depth--;
      end++;
    }
    result += code.slice(start, next.index) + " ".repeat(end - next.index);
    start = tests.lastIndex = end;
  }
  return result + code.slice(start);
}

function typedSites(files, operation, methods) {
  const sites = new Map(methods.map((m) => [m[1], new Set()]));
  const pattern = new RegExp("\\b(?:" + operation + ")\\s*::\\s*<\\s*(?:peer_contract::(?:registry|conversation|delivery_receipt)::)?(\\w+)\\s*,?\\s*>\\s*\\(", "g");
  for (const [path, text] of files) {
    for (const [, marker] of production(text).matchAll(pattern)) {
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

// ADR 182 mixed versions. Remove each row with its registry entry and
// server route when support for the corresponding legacy client ends.
// A read may only project the stored file. A write cannot express both
// the original menu and the operation, so its only allowed route is denial.
const compatibility = new Map([
  ["ClassicLlmProvidersList", ["CLASSIC_LLM_PROVIDERS_LIST", "list", "handle_providers_list"]],
  ["ClassicLlmProvidersGroups", ["CLASSIC_LLM_PROVIDERS_GROUPS", "groups", "handle_providers_groups"]],
  ["ClassicLlmProvidersAdd", ["CLASSIC_LLM_PROVIDERS_ADD", "add"]], // no new-target proof
  ["ClassicLlmProvidersAddModel", ["CLASSIC_LLM_PROVIDERS_ADD_MODEL", "add_model"]], // no member set
  ["ProviderApply", ["PROVIDER_APPLY", "applyChanges"]], // no successor condition
  ["ClassicLlmProvidersRemove", ["CLASSIC_LLM_PROVIDERS_REMOVE", "remove"]], // bare row ID
  ["ClassicLlmProvidersRemoveGroup", ["CLASSIC_LLM_PROVIDERS_REMOVE_GROUP", "remove_group"]], // bare group ID
  ["ClassicLlmProvidersSetDefault", ["CLASSIC_LLM_PROVIDERS_SET_DEFAULT", "set_default"]], // use ProviderSelect
  ["ClassicLlmProvidersUpdate", ["CLASSIC_LLM_PROVIDERS_UPDATE", "update"]], // dynamic patch
]);
const pinnedMethods = new Map([
  ["ReadDirectory", ["READ_DIRECTORY", "readDirectory", "rpc/directory.rs", /\brpc\s*\.inner\(\)\s*\.read_directory\(generation\)\s*\.await\b/]],
  ["MutateDirectory", ["MUTATE_DIRECTORY", "mutateDirectory", "state_wave4/provider_save.rs", /\brpc\s*\.inner\(\)\s*\.mutate_directory\(generation,\s*&request,\s*Default::default\(\)\)\s*\.await\b/]],
]);
const registration = (marker, constant, suffix) => {
  const entry = rpcs.find(r => r[1] === marker);
  assert(entry && entry[2] === constant && entry[3] === "classic.llm.providers." + suffix,
    "missing or changed registration " + marker);
  return entry;
};
const directory = [...pinnedMethods].map(([marker, [constant, suffix]]) => registration(marker, constant, suffix));
const desktopCode = new Map(ui.map(([file, text]) => [file, production(text)]));
const routes = read(core + "/classic_compat/routes.rs");
const routesCode = production(routes);
const arm = /((?:peer_contract::registry::[A-Z_]+(?:\s*\|)+\s*)*peer_contract::registry::[A-Z_]+)\s*=>\s*\{([^{}]*)\}/g;
const arms = [...routesCode.matchAll(arm)];
const productionUi = [...desktopCode.values()].join("\n");
for (const [marker, [constant, suffix, handler]] of compatibility) {
  registration(marker, constant, suffix);
  const token = new RegExp("\\b" + constant + "\\b");
  assert(!token.test(productionUi) && !new RegExp("\\b" + marker + "\\b").test(productionUi),
    "retired production call " + marker);
  const matched = arms.filter(m => token.test(m[1]));
  assert.equal(matched.length, 1, "missing compatibility route " + marker);
  const match = matched[0];
  const body = routes.slice(match.index, match.index + match[0].length).split("=>").at(-1).replace(/\s/g, "");
  const expected = handler ? "{ready_rpc(classic_llm::" + handler + "(self))}"
    : '{ready_rpc(Err(RpcError::invalid_request("CONDITIONAL_EDIT_REQUIRED")))}';
  assert.equal(body, expected, "wrong compatibility route " + marker);
}
assert(/#\[cfg\(test\)\]\s*mod legacy_tests;/.test(read(desktop + "/rpc/mod.rs")), "legacy test module must be isolated");
// Receipt controls use RpcEndpoint directly outside registry.rs. Count
// these wire methods once, and check both typed views of submitInput
// without inflating the method count with a second registration.
const receiptRoutes = production(read(core + "/project_io.rs"));
const extra = [], aliases = [];
for (const [file, raw] of sources(contract)) {
  const code = production(raw);
  function register(marker, key, request, response) {
    if (key === "crate::registry::PROJECT_BOT_SUBMIT_INPUT") {
      aliases.push([null, marker, key, null, request + " => " + response]);
      return;
    }
    const declaration = new RegExp("pub const " + key + ": &str = ").exec(code);
    assert(declaration, "missing method constant " + key);
    const method = /^"([^"]+)";/.exec(raw.slice(declaration.index + declaration[0].length))?.[1];
    assert(method && !entries.concat(extra).some(m => m[3] === method), "invalid or duplicate wire method " + key);
    assert(new RegExp("peer_contract::delivery_receipt::" + key + "\\s*=>").test(receiptRoutes),
      "missing receipt route " + key);
    extra.push([null, marker, key, method, request + " => " + response]);
  }
  for (const [, marker, key, req, res] of code.matchAll(/impl crate::RpcEndpoint for (\w+)\s*\{\s*const METHOD:\s*&'static str\s*=\s*([\w:]+);\s*type Request\s*=\s*([\w:]+);\s*type Response\s*=\s*([\w:]+);/g)) {
    register(marker, key, req, res);
  }
  if (file === "delivery_receipt/queue_control.rs") {
    assert(/impl crate::RpcEndpoint for \$name\s*\{\s*const METHOD:\s*&'static str\s*=\s*\$method;\s*type Request\s*=\s*\$req;\s*type Response\s*=\s*TrayReceipt;/.test(code),
      "unrecognized queue endpoint macro");
    for (const [, marker, key, req] of code.matchAll(/^endpoint!\((\w+),\s*(\w+),\s*(\w+)\);/gm)) {
      register(marker, key, req, "TrayReceipt");
    }
  }
}
assert.equal(extra.length, 12, "unexpected receipt method count");
for (const [marker, request] of [["ContinueMatterWorker", "MatterContinuation"], ["ReadMatterContinuation", "FollowupKey"]]) {
  assert(extra.some(([, name, , , types]) => name === marker && types === request + " => ContinuationReceipt"),
    "missing typed continuation endpoint " + marker);
}
assert.deepEqual(aliases.map(m => m[1]).sort(), ["BoundSubmit", "ScopedInput"]);
const allMethods = rpcs.concat(extra);
assert.equal(new Set(allMethods.concat(aliases).map(m => m[1])).size, allMethods.length + aliases.length);
const calls = typedSites(ui, "call|call_control|checked_request|edit_request",
  allMethods.filter(m => !compatibility.has(m[1]) && !pinnedMethods.has(m[1])).concat(aliases));
for (const [, marker] of aliases) {
  for (const site of calls.get(marker)) calls.get("ProjectBotSubmitInput").add(site);
  calls.delete(marker);
}
const pinned = typedSites(server.filter(([p]) => p === "local_client/directory.rs"), "directory_request", directory);
for (const [marker, [, , file, pattern]] of pinnedMethods) {
  assert(pattern.test(desktopCode.get(file)), "missing pinned consumer " + marker);
  calls.set(marker, new Set([file, ...pinned.get(marker)]));
}
const wire = production(read(protocol + "/directory.rs"));
const adapter = production(read(core + "/local_client/directory.rs"));
assert(/matches!\(method, READ_DIRECTORY \| MUTATE_DIRECTORY\)/.test(wire)
  && /READ_DIRECTORY =>/.test(wire) && /MUTATE_DIRECTORY =>/.test(wire), "missing directory protocol route");
assert(/generation != conn\.generation/.test(adapter) && /send_request_on_connection\(\s*&self\.inner,\s*&conn,\s*E::METHOD,/.test(adapter)
  && /active_connection\(&self\.inner\)\?\.generation != generation/.test(adapter), "missing pinned directory transport");
const dispatch = production(read(core + "/server.rs"));
const service = production(read(core + "/server/directory.rs"));
assert(/return self\.dispatch_classic_llm_rpc\(method, params\)/.test(dispatch), "missing classic dispatch");
assert(/return self\.dispatch_directory_rpc\(method, params, cancel, deadline\)/.test(dispatch)
  && /self\.directory_rpc\(method, params, &cancel, deadline\)\.await/.test(routesCode)
  && /service\.read\(&caller\)/.test(service) && /service\.mutate\(&caller, &req\)/.test(service)
  && /peer_protocol::directory::handles\(method\)/.test(service), "missing directory Core dispatch");
assert.equal(calls.size + compatibility.size, allMethods.length, "unclassified registration");
const emissions = typedSites(server, "emit|emit_caller", notices);
const decodes = typedSites(ui, "decode_notification", notices);
console.log("NSH and local client typed RPC " + calls.size + "/" + allMethods.length + ", server compatibility " + compatibility.size + ", Receipt 0");
console.log("Core typed emit " + emissions.size + "/48, NSH typed decode " + decodes.size + "/48");
if (process.argv.includes("--inventory")) {
  console.log("\n| 方法 | 契约 | 关联类型 | 调用或发射 | 接收 |\n|---|---|---|---|---|");
  for (const [, marker, , method, types] of entries.concat(extra)) {
    console.log("| " + [method, marker, "\x60" + types + "\x60", [...(calls.get(marker) ?? emissions.get(marker) ?? ["server compatibility"])].join(", "),
      compatibility.has(marker) ? (compatibility.get(marker)[2] ?? "CONDITIONAL_EDIT_REQUIRED") : decodes.has(marker) ? [...decodes.get(marker)].join(", ") : "NSH E::Response"].join(" | ") + " |");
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
assert(values <= 16, "NSH RPC Value count rose to " + values);
console.log("NSH RPC Value references " + values);

if (process.env.NODE_TEST_CONTEXT) {
  function rejects(name, file, mutate, expected) {
    test(name, () => {
      const dir = mkdtempSync(join(tmpdir(), "peer-contract-"));
      try {
        for (const root of [contract, desktop, core, protocol]) cpSync(root, join(dir, root), { recursive: true });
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
  rejects("unclassified orphan", desktop + "/rpc/mod.rs", s => s.replaceAll("call::<peer_contract::registry::ClassicLlmProvidersTest>", "missing::<peer_contract::registry::ClassicLlmProvidersTest>"), /orphan registration ClassicLlmProvidersTest/);
  rejects("duplicate registration", registry, s => s + "\n" + s.match(/^ProviderApply .*;/m)[0], /duplicate contract/);
  rejects("retired write returns", desktop + "/rpc/mod.rs", s => s + "\nfn old() { self.call::<ProviderApply>(&params); }", /retired production call ProviderApply/);
  rejects("lost old read route", core + "/classic_compat/routes.rs", s => s.replace("CLASSIC_LLM_PROVIDERS_LIST =>", "GONE =>"), /missing compatibility route ClassicLlmProvidersList/);
  rejects("lost old write denial", core + "/classic_compat/routes.rs", s => s.replace("CONDITIONAL_EDIT_REQUIRED", "OK"), /wrong compatibility route/);
  rejects("missing protocol dispatch", protocol + "/directory.rs", s => s.replace("READ_DIRECTORY | MUTATE_DIRECTORY", "READ_DIRECTORY"), /missing directory protocol route/);
  rejects("missing generation check", core + "/local_client/directory.rs", s => s.replace("generation != conn.generation", "false"), /missing pinned directory transport/);
  rejects("lost new Core dispatch", core + "/server/directory.rs", s => s.replace("service.mutate(&caller", "service.other(&caller"), /missing directory Core dispatch/);
  rejects("missing real read consumer", desktop + "/rpc/directory.rs", s => s.replace(".read_directory(generation)", ".other(generation)") + '\nconst FAKE: &str = "rpc.inner().read_directory(generation).await";', /missing pinned consumer ReadDirectory/);
  rejects("missing real write consumer", desktop + "/state_wave4/provider_save.rs", s => s.replace(".mutate_directory(generation", ".other(generation") + "\n#[cfg(test)] mod fake { fn write(){rpc.inner().mutate_directory(generation, &request, Default::default()).await;} }", /missing pinned consumer MutateDirectory/);
  for (const marker of ["ReadDeliveryReceipt", "SetWorkerEffort"]) {
    rejects("missing desktop consumer " + marker, desktop + "/rpc/worker_delivery.rs",
      s => s.replace("call::<peer_contract::registry::" + marker + ">", "missing::<" + marker + ">"),
      new RegExp("orphan registration " + marker));
  }
  rejects("missing pinned directory call", core + "/local_client/directory.rs", s => s.replace("directory_request::<MutateDirectory>", "missing::<MutateDirectory>"), /orphan registration MutateDirectory/);
  rejects("generic response", registry, s => s.replace("=> Vec<ConversationMeta>;", "=> Receipt;"), /generic Receipt response/);
  rejects("untyped emit", core + "/server.rs", s => "peer.notify(peer_contract::registry::BUS_EVENT, json!({}));\n" + s, /Unregistered call or emission/);
  rejects("raw JSON envelope", core + "/server.rs", s => 'writer.send_value(&json!({"method":peer_contract::registry::BUS_EVENT,"params":{}}));\n' + s, /raw method constant/);
  rejects("missing receipt route", core + "/project_io.rs",
    s => s.replace("QUEUE_REMOVE =>", "MISSING =>"), /missing receipt route QUEUE_REMOVE/);
  rejects("missing continuation read", desktop + "/state/matter_input/worker/continuation.rs",
    s => s.replace("call::<ReadMatterContinuation>", "missing::<ReadMatterContinuation>"), /orphan registration ReadMatterContinuation/);
  rejects("missing receipt call", desktop + "/state/worker_queue/controls.rs",
    s => s.replace("call::<CancelQueued>", "missing::<CancelQueued>"), /orphan registration CancelQueued/);
  rejects("raw call after an inline test", desktop + "/state/workspace_link.rs",
    s => s + '\nfn real() { client.request("bad.rpc", params); }', /Unregistered call or emission/);
  rejects("orphan RPC", desktop + "/rpc/mod.rs", s => 'client.request("orphan.rpc", json!({}));\n' + s, /Unregistered call or emission/);
  rejects("Value ratchet", desktop + "/rpc/mod.rs", s => s + "\ntype Regression = serde_json::Value;", /NSH RPC Value count rose/);
  rejects("missing decoder", desktop + "/state/notifications.rs", s => s.replace("decode_notification::<BusEvent>", "ignore::<BusEvent>"), /orphan registration BusEvent/);
}
