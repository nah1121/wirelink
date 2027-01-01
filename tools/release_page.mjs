// Writes what people see on the GitHub page of a release: the downloads by platform, then the
// notes from RELEASE_NOTES.md. It also gives the files readable names. The app shows
// RELEASE_NOTES.md as it is, so that file stays plain text.
//
//   node tools/release_page.mjs --assets assets.json --tag v1.2.3 --repo owner/name --out DIR
//
// assets.json is the answer of the GitHub API. DIR gets page.md and labels.tsv (asset id, file
// name, label). Fails if a download is missing.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";
import { parseArgs } from "node:util";

const { values: opt } = parseArgs({
  options: Object.fromEntries(["assets", "tag", "repo", "out"].map((k) => [k, { type: "string" }])),
});
const version = opt.tag.replace(/^v/, "");

const PLATFORMS = [
  ["Windows 10/11", [
    [`WireLink_${version}_x64-setup.exe`, "Installer (.exe)", "recommended"],
    [`WireLink_${version}_x64_en-US.msi`, "Installer (.msi)"],
  ]],
  ["Mac (Intel)", [[`WireLink_${version}_x64.dmg`, "Disk image (.dmg)"]]],
  ["Mac (Apple silicon)", [[`WireLink_${version}_aarch64.dmg`, "Disk image (.dmg)", "M1 or newer"]]],
  ["Linux", [
    [`WireLink_${version}_amd64.AppImage`, "AppImage (.AppImage)", "most systems"],
    [`WireLink_${version}_amd64.deb`, "Package (.deb)", "Ubuntu, Debian"],
    [`WireLink-${version}-1.x86_64.rpm`, "Package (.rpm)", "Fedora, openSUSE"],
  ]],
  ["Android 11 or newer", [[`WireLink_${version}_android.apk`, "App (.apk)"]]],
];

const assets = JSON.parse(readFileSync(opt.assets, "utf8"));
const missing = PLATFORMS.flatMap(([, files]) => files.map(([name]) => name)).filter((n) => !assets.some((a) => a.name === n));
if (missing.length) {
  for (const n of missing) console.error(`ERROR: ${n} is not in the release`);
  process.exit(1);
}

const url = (name) => `https://github.com/${opt.repo}/releases/download/${encodeURIComponent(opt.tag)}/${encodeURIComponent(name)}`;
const downloads = PLATFORMS.map(([platform, files]) =>
  [`### ${platform}`, ...files.map(([name, text, hint]) => `- [${text}](${url(name)})${hint ? ` - ${hint}` : ""}`)].join("\n"));

// Parts are separated by empty lines. One that has a list starts with its title.
const notes = readFileSync(join(fileURLToPath(new URL("..", import.meta.url)), "RELEASE_NOTES.md"), "utf8")
  .replace(/\r\n/g, "\n").trim().split(/\n{2,}/)
  .filter((part) => !/^Downloads\n/.test(part))
  .map((part) => (/^[^-\n].*\n- /.test(part) ? `## ${part}` : part));

writeFileSync(join(opt.out, "page.md"), [
  "## Downloads",
  ...downloads,
  "---",
  ...notes,
  'The files below marked "Automatic updates" are used by the app itself. You do not need to download them.',
].join("\n\n") + "\n");

const labels = new Map(PLATFORMS.flatMap(([platform, files]) => files.map(([name, text]) => [name, `${platform} - ${text}`])));
writeFileSync(join(opt.out, "labels.tsv"),
  assets.map((a) => `${a.id}\t${a.name}\t${labels.get(a.name) ?? `Automatic updates - ${a.name}`}\n`).join(""));
console.log(`Wrote page.md and labels.tsv for ${opt.tag}.`);
