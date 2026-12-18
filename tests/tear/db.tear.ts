import { assert, choice, expect, host, test } from "@anomaly/tear/mbt";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { resolve } from "node:path";

function open() {
  const target = process.env.CARGO_TARGET_DIR ?? "../../target";
  const exe = process.platform === "win32" ? "tear_db.exe" : "tear_db";
  const child = spawn(resolve(target, "debug/examples", exe), {
    stdio: ["pipe", "pipe", "inherit"],
  });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  return { child, lines };
}

// Db calls run synchronously on one connection, just as in the app's message loop.
const db = host({
  open,
  async act({ child, lines }, action: string | Record<string, unknown>) {
    child.stdin.write(JSON.stringify(action) + "\n");
    const line = await lines.next();
    if (line.done) throw new Error("tear_db exited without a reply");
    return JSON.parse(line.value);
  },
  close({ child }) { child.stdin.end(); },
});

export const watched = test({
  id: "movie-marks",
  hosts: { db },
  maxSteps: 10,
  choices: () => [choice("watch"), choice("unwatch")],
  act(w, action) { w.hosts.db.send(action); },
  reply(_, sent, result) {
    expect(result, "movie-watched").toEqual(sent.action === "watch");
  },
});

const path = "/private/video.mkv";
export const backup = test<"export" | { "finish-file": string }, undefined, { db: typeof db }>({
  id: "local-backup",
  hosts: { db },
  maxSteps: 10,
  choices: () => [choice({ "finish-file": path }), choice("export")],
  act(w, action) { w.hosts.db.send(action); },
  reply(_, sent, result) {
    if (sent.action === "export") {
      assert(!JSON.stringify(result).includes(path), "no-local-paths", JSON.stringify(result));
    }
  },
});

export const lists = test({
  id: "list-names",
  hosts: { db },
  maxSteps: 10,
  choices: () => ["Été", "été", "ÉTÉ"].map(create => choice({ create })),
  act(w, action) { w.hosts.db.send(action); },
  reply(_, _sent, result) {
    const names = (result as string[]).map(name => name.toLowerCase());
    expect(names.length, "unique-ignoring-case").toEqual(new Set(names).size);
  },
});

const earlier = { at: "2025-01-01T00:00:00.100Z", position: 10 };
const later = { at: "2025-01-01T00:00:00.900Z", position: 50 };
export const progress = test({
  id: "progress-import",
  state: () => ({ seenLater: false }),
  hosts: { db },
  maxSteps: 10,
  choices: () => [
    choice({ import: earlier }),
    choice({ import: later }),
  ],
  act(w, action) {
    w.state.seenLater ||= action.import.at === later.at;
    w.hosts.db.send(action);
  },
  reply(w, _sent, result) {
    expect(result, "latest-resume-point").toEqual(w.state.seenLater ? later.position : earlier.position);
  },
});
