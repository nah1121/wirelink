// Checks that a release tag (v1.2.3) matches the version in every file that carries one.
// Usage: node tools/check_version.mjs v1.2.3
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const root = fileURLToPath(new URL("..", import.meta.url));
const read = (p) => readFileSync(join(root, p), "utf8");
const tag = process.argv[2] ?? "";

if (!/^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(tag)) {
  console.error(`Expected a tag like v1.2.3, got "${tag}".`);
  process.exit(1);
}

const cargoPackage = read("src-tauri/Cargo.toml").split(/^\[/m).find((s) => s.startsWith("package]")) ?? "";
const found = {
  "src-tauri/tauri.conf.json": JSON.parse(read("src-tauri/tauri.conf.json")).version,
  "package.json": JSON.parse(read("package.json")).version,
  "src-tauri/Cargo.toml": cargoPackage.match(/^version\s*=\s*"([^"]+)"/m)?.[1],
};

let ok = true;
for (const [file, version] of Object.entries(found)) {
  const match = `v${version}` === tag;
  ok &&= match;
  console.log(`${match ? "ok      " : "MISMATCH"} ${file}: ${version}`);
}
if (!ok) {
  console.error(`The tag ${tag} does not match. Fix the versions, commit, then create the tag again.`);
  process.exit(1);
}
