// Writes the updater manifest (latest.json) for a draft release, or checks an existing one.
//
//   node tools/release_manifest.mjs build --assets assets.json --release release.json --sigs DIR --repo owner/name --out latest.json
//   node tools/release_manifest.mjs check latest.json --tag v1.2.3
//
// assets.json and release.json are GitHub API responses. DIR holds the downloaded .sig assets.
// One job writes the manifest after all builds have finished, because parallel build jobs that
// each edit latest.json can overwrite each other. The layout is the one tauri-action v0 wrote:
// "<os>-<arch>" for the default package and "<os>-<arch>-<bundle>" for each package type.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";
import { parseArgs } from "node:util";

const REQUIRED = ["windows-x86_64", "darwin-aarch64", "darwin-x86_64", "linux-x86_64"];

// `primary` marks the package used for "<os>-<arch>" (the .msi on Windows, as before).
const PACKAGES = [
  { match: /_x64_[A-Za-z-]+\.msi$/, target: "windows-x86_64", bundle: "msi", primary: true },
  { match: /_x64-setup\.exe$/, target: "windows-x86_64", bundle: "nsis" },
  { match: /_aarch64\.app\.tar\.gz$/, target: "darwin-aarch64", bundle: "app", primary: true },
  { match: /_x64\.app\.tar\.gz$/, target: "darwin-x86_64", bundle: "app", primary: true },
  { match: /_amd64\.AppImage$/, target: "linux-x86_64", bundle: "appimage", primary: true },
  { match: /_amd64\.deb$/, target: "linux-x86_64", bundle: "deb" },
  { match: /\.x86_64\.rpm$/, target: "linux-x86_64", bundle: "rpm" },
];
// Installers without an updater signature that still have to be in every release.
const OTHER_INSTALLERS = [/_aarch64\.dmg$/, /_x64\.dmg$/];

const { values: opt, positionals } = parseArgs({
  allowPositionals: true,
  options: Object.fromEntries(
    ["assets", "release", "sigs", "repo", "out", "tag"].map((k) => [k, { type: "string" }]),
  ),
});
const json = (p) => JSON.parse(readFileSync(p, "utf8"));
const fail = (problems) => {
  for (const p of problems) console.error(`ERROR: ${p}`);
  process.exit(1);
};

// Minisign files hold "<2 byte algorithm><8 byte key id>..." in base64 on their second line,
// and Tauri wraps the whole file in base64 again.
function keyId(wrapped) {
  const line = Buffer.from(wrapped.trim(), "base64").toString("utf8").split(/\r?\n/)[1] ?? "";
  const raw = Buffer.from(line, "base64");
  return raw.length >= 42 ? raw.subarray(2, 10).toString("hex") : null;
}
const conf = json(join(fileURLToPath(new URL("..", import.meta.url)), "src-tauri/tauri.conf.json"));
const appKey = keyId(conf.plugins.updater.pubkey);
if (!appKey) fail(["could not read the updater public key in src-tauri/tauri.conf.json"]);

function build() {
  const assets = json(opt.assets).map((a) => a.name);
  const release = json(opt.release);
  const problems = [];
  const platforms = {};
  for (const { match, target, bundle, primary } of PACKAGES) {
    const hits = assets.filter((n) => match.test(n));
    if (hits.length !== 1) {
      problems.push(`expected one ${bundle} package for ${target}, found ${hits.length}`);
      continue;
    }
    const [name] = hits;
    if (!assets.includes(`${name}.sig`)) {
      problems.push(`${name}.sig is missing. Is the TAURI_SIGNING_PRIVATE_KEY secret set?`);
      continue;
    }
    const entry = {
      signature: readFileSync(join(opt.sigs, `${name}.sig`), "utf8"),
      url: `https://github.com/${opt.repo}/releases/download/${encodeURIComponent(release.tag_name)}/${encodeURIComponent(name)}`,
    };
    if (primary) platforms[target] = entry;
    platforms[`${target}-${bundle}`] = entry;
  }
  for (const re of OTHER_INSTALLERS) {
    if (!assets.some((n) => re.test(n))) problems.push(`no asset matches ${re}`);
  }
  // Attached by hand, so also check that it is the one for this version. See docs/SIGNING.md.
  const apk = `WireLink_${release.tag_name.replace(/^v/, "")}_android.apk`;
  if (!assets.includes(apk)) problems.push(`${apk} is missing`);
  if (problems.length) fail(problems);
  const manifest = {
    version: release.tag_name.replace(/^v/, ""),
    // Not from the release: its page has Markdown, and the app shows plain text.
    notes: readFileSync(join(fileURLToPath(new URL("..", import.meta.url)), "RELEASE_NOTES.md"), "utf8").replace(/\r\n/g, "\n").trim(),
    pub_date: new Date().toISOString(),
    platforms,
  };
  writeFileSync(opt.out, JSON.stringify(manifest, null, 2));
  console.log(`Wrote ${opt.out} with: ${Object.keys(platforms).join(", ")}`);
}

function check() {
  const manifest = json(positionals[1]);
  const problems = [];
  if (`v${manifest.version}` !== opt.tag) problems.push(`version is ${manifest.version}, tag is ${opt.tag}`);
  for (const target of REQUIRED) {
    if (!manifest.platforms?.[target]) problems.push(`platform ${target} is missing`);
  }
  for (const [target, entry] of Object.entries(manifest.platforms ?? {})) {
    if (!entry.url?.includes(`/releases/download/${opt.tag}/`)) problems.push(`${target}: unexpected URL ${entry.url}`);
    if (keyId(entry.signature ?? "") !== appKey) {
      problems.push(`${target}: not signed with the key that installed copies trust`);
    }
  }
  if (problems.length) fail(problems);
  console.log(`${positionals[1]} covers ${REQUIRED.join(", ")} and matches the app's updater key.`);
}

if (positionals[0] === "build") build();
else if (positionals[0] === "check") check();
else fail(["use 'build' or 'check', see the top of this file"]);
