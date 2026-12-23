#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const PID_FILE = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "server.pid",
);

let raw;
try {
  raw = fs.readFileSync(PID_FILE, "utf8").trim();
} catch {
  process.exit(0);
}

const pid = Number.parseInt(raw, 10);
if (!Number.isInteger(pid) || pid <= 0 || String(pid) !== raw) {
  console.error("rin-deepseek-fetch: ignoring malformed PID file.");
  fs.rmSync(PID_FILE, { force: true });
  process.exit(0);
}

try {
  process.kill(pid);
} catch (error) {
  if (error?.code !== "ESRCH") {
    console.error(
      `rin-deepseek-fetch: cannot stop process ${pid}: ${error.message}`,
    );
    process.exitCode = 1;
    process.exit();
  }
}

fs.rmSync(PID_FILE, { force: true });
