import { isolated } from "./isolate.mjs";
import { seed } from "./seed.mjs";
import { createInterface } from "node:readline";
import { once } from "node:events";
import { spawnSync,execFileSync } from "node:child_process";
import { setTimeout as wait } from "node:timers/promises";
import { copyFileSync, writeFileSync, mkdirSync } from "node:fs";
import { resolve } from "node:path";
import assert from "node:assert/strict";

const [suite, output = "artifacts", core] = process.argv.slice(2);
const binary = resolve(process.env.UI || "target/release/peer-nsh");
mkdirSync(output, { recursive: true });
const save = (name, value) =>
  writeFileSync(
    resolve(output, name + ".json"),
    JSON.stringify(value, null, 2) + "\n",
  );
const patch = Array.from({ length: 5 }, (_, i) => {
  const file = ["index", "config", "test", "state", "ui"][i] + ".rs";
  const n = i === 0 ? 6 : 66;
  const lines = Array.from(
    { length: n },
    (_, j) =>
      "pub fn value_" +
      j +
      "() { let count = " +
      (j + 10) +
      '; let tag = "sample"; } // audit',
  );
  return (
    [
      `diff --git a/${file} b/${file}`,
      `--- a/${file}`,
      `+++ b/${file}`,
      `@@ -1,${n} +1,${n} @@`,
      ...lines.map((v) => "-" + v.replace("sample", "old")),
      ...lines.map((v) => "+" + v),
    ].join("\n") + "\n"
  );
}).join("");
async function run(fn) {
  return isolated(async (box) => {
    const { root, launch } = box;
    writeFileSync(root + "/forbidden.html", "<title>Changed</title>");
    const extra = {
      NSH_LAB_DIFF: patch,
      NSH_TEST_FILE: "file://" + root + "/forbidden.html",
    };
    if (core) {
      extra.PEER_NATIVE = root + "/peer-native";
      copyFileSync(core, extra.PEER_NATIVE);
      await seed(box, extra.PEER_NATIVE);
      extra.PEER_CORE_DAEMON = "1";
    }
    const start = performance.now();
    const child = launch(binary, core ? ["--lab", "--real-core"] : ["--lab"], extra);
    const done = once(child, "exit");
    const events = [];
    child.stderr?.on("data", (b) => process.stderr.write(b));
    const elapsed = () => performance.now() - start;
    createInterface({ input: child.stdout }).on("line", (line) => {
      let row;
      try {
        row = JSON.parse(line);
      } catch {
        row = { line };
      }
      events.push({ ...row, ms: elapsed() });
      if (process.env.DEBUG) console.log(line);
    });
    const send = (cmd) => child.stdin.write(cmd + "\n");
    async function until(check, cmd, timeout = 7000) {
      let n = cmd ? events.length : 0;
      if (cmd) send(cmd);
      const end = elapsed() + timeout;
      while (elapsed() < end && child.exitCode === null && !child.signalCode) {
        while (n < events.length) {
          const row = events[n++];
          if (check(row)) return row;
        }
        await wait(2);
      }
      throw Error(
        "timeout " + cmd + " " + check + " " + JSON.stringify(events.slice(-6)),
      );
    }
    const shot = async (name) => {
      const row = await until((v) => v.shot === name, name);
      assert.equal(row.width, 2560);
      assert.equal(row.height, 1720);
      copyFileSync(root + "/" + name + ".png", resolve(output, name + ".png"));
    };
    let result, quit, exit;
    try {
      const ready = await until((v) => v.ready);
      assert.equal(ready.windowFocused, false);
      assert.equal(ready.windowVisible, false);
      result = await fn({ ready, shot, send, until, events, elapsed, root, hostPid:child.pid });
      const stats = await until(
        (v) => v.windowFocused === false && v.windowVisible === false,
        "stats",
      );
      assert(stats.nodes > 0);
    } finally {
      quit = elapsed();
      if (child.exitCode === null && !child.signalCode)
        child.stdin.end("quit\n");
      exit = await done;
    }
    assert.equal(exit[0], 0);
    const quitMs = elapsed() - quit;
    for (const { corePid } of events.filter((v) => v.corePid)) {
      assert.equal(spawnSync("/bin/ps", ["-p", String(corePid)]).status, 1);
    }
    assert.equal(box.posts(), 0);
    return { result, quitMs, events };
  });
}
if (suite === "shots")
  await run(async ({ shot, send, until, events }) => {
    for (const theme of ["paper", "obsidian"]) {
      if (theme === "obsidian") send("theme");
      send("diff");
      const deadline = performance.now() + 8000;
      for (;;) {
        await wait(250);
        await shot("shot-" + theme + "-diff-fixed");
        const check = spawnSync(
          "python3",
          ["lab/contrast.py", output, "--ready", theme],
          { stdio: "inherit", timeout: 7000 },
        );
        if (check.error) throw check.error;
        if (check.status === 0) break;
        assert.equal(check.status, 3, "Diff frame check failed");
        assert(performance.now() < deadline, theme + " highlighting timed out");
      }
      send("home");
      await wait(180);
      await until((v) => v.line === "usage focus 0", "usage");
      await until((v) => v.line === "usage focus 1", "tab");
      await wait(180);
      await shot("shot-" + theme + "-focus");
      await until((v) => v.line === "usage focus 0", "backtab");
      await until((v) => v.line === "usage trigger focused", "esc");
      await wait(160);
    }
    for (const k of ["mark", "enter", "commit", "shift", "enter"]) {
      await until((v) => v.ime === k, k);
      await wait(100);
      if (k !== "enter" || !events.some((v) => v.ime === "shift"))
        assert(!events.some((v) => v.rpc === "project.bot.submitInput"));
    }
    assert.equal(
      events.filter((v) => v.rpc === "project.bot.submitInput" && v.ok).length,
      1,
    );
    assert(events.some((v) => v.ime === "mark" && v.marked));
    assert(events.some((v) => v.ime === "shift" && v.text.endsWith("你好\n")));
    assert.deepEqual(
      events.filter((v) => v.line?.startsWith("usage")).map((v) => v.line),
      Array(2)
        .fill([
          "usage focus 0",
          "usage focus 1",
          "usage focus 0",
          "usage trigger focused",
        ])
        .flat(),
    );
    save("ime-focus", events);
  });
if (suite === "chaos") {
  assert(core, "seeded signed Core copy required");
  const cycles = [];
  for (let i = 0; i < 10; i++) {
    const { quitMs, events } = await run(async () => {});
    cycles.push({
      quitMs,
      ready: events.find((v) => v.ready),
      corePid: events.find(v=>v.corePid).corePid,
      reaped: true,
    });
  }
  const chaos = await run(async ({ send, until, events, hostPid }) => {
    const {corePid:pid,ownership}=events.find((v)=>v.corePid);
    assert.equal(ownership,"owned_spawned");
    const ping = await until((v) => v.rpc === "core.ping", "saturate");
    const cancel = await until((v) => v.rpc === "project.bot.cancelSession");
    await wait(350);
    const overload = events.filter((v) => v.reason === "Overloaded").length;
    await until((v) => v.line === "monitor started", "monitor");
    // The child is ours. Hold a known invalid card write in flight without racing its reply.
    assert.equal(Number(execFileSync('/bin/ps',['-p',String(pid),'-o','ppid='])),hostPid);
    process.kill(pid, "SIGSTOP");
    try {
      await until((v) => v.line === "queued stale write", "hold-write");
    } finally {
      process.kill(pid, "SIGKILL");
    }
    await until(
      (v) =>
        v.rpc === "project.bot.actHandoffCard" && v.reason === "OutcomeUnknown",
    );
    const reconnected = await until((v) => v.generation === 2);
    await until(
      (v) => v.rpc === "routine.list" && v.ok && v.ms > reconnected.ms,
    );
    const again = await until((v) => v.rpc === "core.ping" && v.ok, "ping");
    const gap = await until((v) => v.maxGapMs !== undefined, "gap");
    const writes = events.filter((v) => v.rpc === "project.bot.actHandoffCard");
    return { pid, overload, ping, cancel, again, gap, writes };
  });
  save("rpc-resilience", { cycles, chaos });
  console.log(
    chaos.result,
    cycles.map((v) => v.quitMs),
  );
  const { overload, ping, cancel, gap, writes } = chaos.result;
  assert(cycles.every((c) => c.quitMs < 500));
  assert(
    overload > 0 &&
      ping.ok &&
      ping.elapsedMs < 50 &&
      cancel.reason !== "Overloaded" &&
      cancel.elapsedMs < 50,
  );
  assert(gap.maxGapMs < 16 && writes.length === 1);
}
if (suite === "latency") {
  const rounds = Number(process.env.ROUNDS || 30);
  for (const group of ["clean", "coloaded"]) {
    const rows = [];
    for (let i = 0; i < rounds; i++) {
      const { result, events, quitMs } = await run(
        async ({ ready, until, send, elapsed }) => {
          if (group === "coloaded") {
            await until((v) => v.content > 9000, "diff");
            await until((v) => v.line === "usage focus 0", "usage");
            await until((v) => v.frameWidth > 0, "frame");
          }
          const begin = elapsed();
          const state = await until(
            (v) => v.line === "history state committed",
            "variable",
          );
          const layout = await until(
            (v) => v.viewport > 0 && v.height > 100000,
          );
          async function anchored() {
            for (let j = 0; j < 80; j++) {
              const row = await until(
                (v) => v.position === "inspect-position",
                "inspect-position",
              );
              if (row.id === 5012 && row.within === 9) return row;
              await wait(8);
            }
            throw Error("anchor mismatch");
          }
          send("up");
          await until((v) => v.height > 900000 && v.offset < 10000);
          const up = await anchored();
          const prepend = await until(
            (v) => v.position === "prepend",
            "prepend",
          );
          assert.equal(prepend.id, 5012);
          assert.equal(prepend.within, 9);
          await until((v) => v.line === "restore issued");
          await until((v) => v.height > 1900000 && v.offset > 1000000);
          const restored = await anchored();
          const frame = await until((v) => v.frameWidth === 2560, "frame");
          const end = await until((v) => v.position === "save", "save");
          assert.equal(end.id, 5012);
          assert.equal(end.within, 9);
          return {
            id: end.id,
            within: end.within,
            t_spawn_to_rpc_ready: ready.ms,
            t_state_commit: state.ms - begin,
            t_first_layout: layout.ms - state.ms,
            t_scroll_up_settled: up.ms - layout.ms,
            t_prepend_to_anchor_restored: restored.ms - prepend.ms,
            t_first_visible_frame: frame.ms - restored.ms,
            t_total: frame.ms,
            t_preload: begin - ready.ms,
          };
        },
      );
      rows.push({ ...result, quitMs, events });
      console.log(group, i, result.t_total);
    }
    const stats = {};
    for (const key of Object.keys(rows[0]).filter((k) => k.startsWith("t_"))) {
      const values = rows.map((v) => v[key]).sort((a, b) => a - b);
      stats[key] = Object.fromEntries(
        [50, 95, 99, 100].map((q) => [
          q === 100 ? "max" : "p" + q,
          values[Math.ceil((rounds * q) / 100) - 1],
        ]),
      );
    }
    save("latency-" + rounds + "-" + group, {
      stats,
      rows,
      core: core ? "real" : "mock",
      clock: "monotonic ms at stdout observation",
      frame: "offscreen AppKit backing bitmap",
    });
    assert(stats.t_total.max < 2000);
  }
}
if (suite === "web") {
  const web = await run(async ({ send, until, events }) => {
    await until((v) => v.webMessage === "Ready", "web");
    await until((v) => v.webLoaded);
    await until((v) => v.webMessage === "DownloadDenied", "web-attacks");
    for (const name of ["PopupDenied", "FetchDenied", "ImageDenied"])
      await until((v) => v.webMessage === name);
    for (const [cmd, url] of [
      ["external", "https://example.com"],
      ["local-file", "file://"],
    ]) {
      await until((v) => v.webError?.includes(url), cmd);
      await until((v) => v.webMessage === "Intact", "verify-page");
    }
    await until((v) => v.line === "web unmounted", "home");
    await until((v) => v.webMessage === "Ready", "web");
    await until((v) => v.line === "web unmounted", "home");
    assert.equal(
      events.filter((v) => v.line === "web message rejected").length,
      2,
    );
  });
  save("webview-security", web);
}
