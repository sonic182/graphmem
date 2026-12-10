import { spawnSync } from "node:child_process";
import { guidance, subagentGuidance } from "../guidance.js";

const eventName = process.argv[2];

function gmemResolves() {
  const probe = spawnSync("gmem", ["version"], {
    stdio: "ignore", timeout: 3000, windowsHide: true, shell: process.platform === "win32",
  });
  return !probe.error && probe.status === 0;
}

if (!gmemResolves()) {
  if (eventName === "SessionStart") {
    process.stdout.write(JSON.stringify({ systemMessage: "GRAPHMEM: gmem not found on PATH; memory guidance is off" }));
  }
} else {
  const output = {
    hookSpecificOutput: {
      hookEventName: eventName,
      additionalContext: eventName === "SubagentStart" ? subagentGuidance() : guidance(),
    },
  };
  if (eventName !== "SubagentStart") output.systemMessage = "GRAPHMEM: memory guidance active";
  process.stdout.write(JSON.stringify(output));
}
