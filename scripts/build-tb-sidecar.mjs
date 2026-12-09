import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const targetTriple = process.env.TAURI_ENV_TARGET_TRIPLE || hostTriple();
const isWindows = targetTriple.includes("windows");
const debug = process.env.TAURI_ENV_DEBUG === "true";

const args = ["build", "-p", "lighthouse-task-board-tb"];
if (!debug) {
  args.push("--release");
}
if (process.env.TAURI_ENV_TARGET_TRIPLE) {
  args.push("--target", targetTriple);
}
execFileSync(process.platform === "win32" ? "cargo.exe" : "cargo", args, {
  cwd: root,
  stdio: "inherit",
});

const targetDir = process.env.CARGO_TARGET_DIR
  ? resolve(root, process.env.CARGO_TARGET_DIR)
  : join(root, "target");
const profileDir = debug ? "debug" : "release";
const binaryName = isWindows ? "tb.exe" : "tb";
const built = join(
  targetDir,
  ...(process.env.TAURI_ENV_TARGET_TRIPLE ? [targetTriple] : []),
  profileDir,
  binaryName,
);
if (!existsSync(built)) {
  throw new Error(`built CLI not found at ${built}`);
}

const outputDir = join(root, "src-tauri", "binaries");
mkdirSync(outputDir, { recursive: true });
const destination = join(outputDir, `tb-${targetTriple}${isWindows ? ".exe" : ""}`);
copyFileSync(built, destination);
console.log(`[tb] sidecar ready: ${destination}`);

function hostTriple() {
  const version = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  const match = version.match(/^host:\s*(\S+)/m);
  if (!match) {
    throw new Error("could not determine the Rust host triple");
  }
  return match[1];
}
