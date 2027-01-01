// Collects the third-party software that ships inside WireLink.
//
//   node tools/third_party_notices.mjs THIRD_PARTY_NOTICES.txt    write the notices file
//   node tools/third_party_notices.mjs --check                    only test the licences (CI)
//
// Rust crates come from `cargo metadata` for the targets we release (normal and build
// dependencies, not dev-dependencies). npm packages are the production entries of
// package-lock.json, read from node_modules, so run `npm ci` first.
// The check fails on GPL, LGPL, AGPL and SSPL when no other licence can be chosen, and on
// packages that declare no licence. It does not cover system libraries that the Linux AppImage
// bundler copies in, such as WebKitGTK.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const TARGETS = [
  "x86_64-pc-windows-msvc",
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
  "x86_64-unknown-linux-gnu",
  "aarch64-linux-android",
  "armv7-linux-androideabi",
];
// From src-tauri/gen/android/app/build.gradle.kts, with what they bring along.
const ANDROID_LIBRARIES = [
  ["AndroidX (webkit, appcompat, activity, lifecycle and the libraries they use)", "https://github.com/androidx/androidx", "The Android Open Source Project"],
  ["Material Components for Android", "https://github.com/material-components/material-components-android", "Google LLC"],
  ["Kotlin standard library and coroutines", "https://github.com/JetBrains/kotlin", "JetBrains s.r.o. and contributors"],
];
const FORBIDDEN = /^(A?GPL|LGPL|SSPL|UNLICENSED$)/i;
const LICENCE_FILE = /^(licen[cs]e|copying|copyright|notice|unlicense)/i;

const root = fileURLToPath(new URL("..", import.meta.url));
const args = process.argv.slice(2);
const checkOnly = args.includes("--check");
const outPath = args.find((a) => !a.startsWith("--"));
if (!checkOnly && !outPath) {
  console.error("Usage: node tools/third_party_notices.mjs <output file> | --check");
  process.exit(2);
}

/** Licence and notice files next to a package manifest. */
function licenceTexts(dir, extra) {
  const files = readdirSync(dir).filter((f) => LICENCE_FILE.test(f) && !/\.(rs|js|ts|json)$/i.test(f));
  const paths = files.map((f) => join(dir, f));
  if (extra && existsSync(join(dir, extra))) paths.push(join(dir, extra));
  // Some packages keep them in a folder (LICENSES/MIT.txt).
  const all = paths.flatMap((p) => (statSync(p).isDirectory() ? readdirSync(p).map((f) => join(p, f)) : [p]));
  return [...new Set(all)]
    .filter((p) => statSync(p).isFile())
    .map((p) => readFileSync(p, "utf8").replace(/\r\n/g, "\n").trim())
    .filter(Boolean);
}

function rustPackages() {
  const found = new Map();
  for (const target of TARGETS) {
    const meta = JSON.parse(
      execFileSync(
        "cargo",
        ["metadata", "--format-version", "1", "--locked", "--filter-platform", target,
          "--manifest-path", join(root, "src-tauri", "Cargo.toml")],
        { maxBuffer: 1 << 30, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] },
      ),
    );
    const packages = new Map(meta.packages.map((p) => [p.id, p]));
    const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
    const queue = [meta.resolve.root];
    const seen = new Set(queue);
    while (queue.length) {
      for (const dep of nodes.get(queue.pop()).deps) {
        if (seen.has(dep.pkg) || dep.dep_kinds.every((k) => k.kind === "dev")) continue;
        seen.add(dep.pkg);
        queue.push(dep.pkg);
      }
    }
    seen.delete(meta.resolve.root);
    for (const id of seen) found.set(id, packages.get(id));
  }
  return [...found.values()].map((p) => ({
    source: "Rust crate",
    name: p.name,
    version: p.version,
    // Old crates write "MIT/Apache-2.0", which means OR.
    licence: p.license?.replace(/\s*\/\s*/g, " OR ") ?? null,
    url: p.repository || p.homepage || `https://crates.io/crates/${p.name}`,
    sourceUrl: `https://crates.io/api/v1/crates/${p.name}/${p.version}/download`,
    authors: p.authors.map((a) => a.replace(/\s*<[^>]*>/, "")).join(", "),
    texts: licenceTexts(dirname(p.manifest_path), p.license_file),
  }));
}

function npmPackages() {
  const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8")).packages;
  return Object.entries(lock)
    .filter(([path, p]) => path && !p.dev && !p.devOptional)
    .filter(([path, p]) => existsSync(join(root, path)) || !p.optional)
    .map(([path]) => {
      const dir = join(root, path);
      if (!existsSync(dir)) {
        console.error(`${path} is not installed. Run "npm ci" first.`);
        process.exit(1);
      }
      const p = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
      const repo = typeof p.repository === "string" ? p.repository : p.repository?.url;
      return {
        source: "npm package",
        name: p.name,
        version: p.version,
        licence: typeof p.license === "string" ? p.license : (p.license?.type ?? null),
        url: repo?.replace(/^git\+/, "").replace(/^git:/, "https:").replace(/^([\w.-]+\/[\w.-]+)$/, "https://github.com/$1") || p.homepage || `https://www.npmjs.com/package/${p.name}`,
        sourceUrl: `https://www.npmjs.com/package/${p.name}/v/${p.version}`,
        texts: licenceTexts(dir),
      };
    });
}

function androidPackages(rust) {
  const apache = rust.flatMap((p) => p.texts).find((t) => /^\s*Apache License\s+Version 2\.0/.test(t) && /END OF TERMS AND CONDITIONS/.test(t));
  if (!apache) throw new Error("No crate brought the text of the Apache licence.");
  return ANDROID_LIBRARIES.map(([name, url, authors]) => ({
    source: "Android app only", name, version: "", licence: "Apache-2.0", url, authors, texts: [apache],
  }));
}

/** True when the SPDX expression can be satisfied without a forbidden licence. */
function isAllowed(expression) {
  const tokens = expression.match(/\(|\)|[^\s()]+/g) ?? [];
  let i = 0;
  const or = () => {
    let ok = and();
    while (/^or$/i.test(tokens[i] ?? "")) { i++; ok = and() || ok; }
    return ok;
  };
  const and = () => {
    let ok = leaf();
    while (/^and$/i.test(tokens[i] ?? "")) { i++; ok = leaf() && ok; }
    return ok;
  };
  const leaf = () => {
    if (tokens[i] === "(") { i++; const ok = or(); i++; return ok; }
    const id = tokens[i++] ?? "";
    if (/^with$/i.test(tokens[i] ?? "")) i += 2;
    return id !== "" && !FORBIDDEN.test(id);
  };
  const ok = or();
  return ok && i === tokens.length;
}

const rust = rustPackages();
const packages = [...rust, ...androidPackages(rust), ...npmPackages()].sort(
  (a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version),
);
const bad = packages.filter((p) => !p.licence || !isAllowed(p.licence));
const byLicence = {};
for (const p of packages) byLicence[p.licence ?? "NONE"] = (byLicence[p.licence ?? "NONE"] ?? 0) + 1;

console.log(`${packages.length} third-party packages`);
for (const [l, n] of Object.entries(byLicence).sort((a, b) => b[1] - a[1])) console.log(`${String(n).padStart(5)}  ${l}`);

if (outPath) {
  // Hundreds of crates share the same Apache-2.0 text, so each distinct text is printed once.
  const texts = new Map();
  const number = (t) => {
    const key = t.replace(/\s+/g, " ");
    if (!texts.has(key)) texts.set(key, { n: texts.size + 1, text: t });
    return texts.get(key).n;
  };
  const rule = "=".repeat(80);
  const entries = packages.map((p) => {
    const refs = [...new Set(p.texts.map(number))];
    return [
      `${[p.name, p.version].filter(Boolean).join(" ")} (${p.source})`,
      `  Licence: ${p.licence ?? "not declared"}`,
      `  Repository: ${p.url}`,
      ...(/MPL/.test(p.licence ?? "") ? [`  Source code for this version: ${p.sourceUrl}`] : []),
      ...(!refs.length && p.authors ? [`  Authors: ${p.authors}`] : []),
      `  Licence text: ${refs.length ? refs.map((n) => `[${n}]`).join(" ") : "no licence file in the package, see https://spdx.org/licenses/ and the repository"}`,
    ].join("\n");
  });
  const body = [
    "THIRD-PARTY NOTICES FOR WIRELINK",
    "",
    "WireLink includes the open source software listed below. Each package stays under its",
    "own licence. Numbers in square brackets refer to the licence texts at the end.",
    "Packages under MPL-2.0 are used unmodified. Their source code is available at the",
    "address listed with the package.",
    "",
    rule, "PACKAGES", rule, "",
    entries.join("\n\n"),
    "",
    rule, "LICENCE TEXTS", rule,
    ...[...texts.values()].flatMap(({ n, text }) => ["", `[${n}]`, "", text, "", "-".repeat(80)]),
    "",
  ].join("\n");
  writeFileSync(outPath, body);
  const missing = packages.filter((p) => !p.texts.length).length;
  console.log(`Wrote ${outPath}: ${texts.size} distinct licence texts, ${missing} packages without a licence file.`);
}

if (bad.length) {
  for (const p of bad) console.error(`NOT ALLOWED: ${p.name} ${p.version}: ${p.licence ?? "no licence declared"}`);
  process.exitCode = 1;
} else {
  console.log("Licence check passed.");
}
