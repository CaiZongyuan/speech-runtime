import { execFileSync } from "node:child_process";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { directory, modelFor, revision, verify } from "./tinyasr-assets.mjs";

const [source, models, language = "zh-Hans"] = process.argv.slice(2);
if (!source || !models) {
  throw new Error("Usage: node setup-tinyasr.mjs <tinyasr-git> <uncompressed-models> [zh-Hans|zh-Hant|en]");
}
const model = modelFor(language);
function upstream(name) {
  const bytes = execFileSync("git", ["-C", source, "show", `${revision}:web/${name}`]);
  return verify(name, bytes);
}

// Read the two classic Worker scripts verbatim from the pinned demo. The page,
// service worker, language detector and multithreaded builds stay upstream.
const page = (await upstream("index.html")).toString("utf8");
function script(id) {
  const tag = `<script id="${id}" type="text/plain">`;
  const start = page.indexOf(tag);
  const end = page.indexOf("</script>", start);
  if (start < 0 || end < 0) throw new Error(`Missing upstream script ${id}`);
  return page.slice(start + tag.length, end);
}

const worker = Buffer.from(script("threads-src") + script("worker-src"));
const files = new Map([
  ["worker.js", await verify("worker.js", worker)],
  ["tinyasr.wasm", await upstream("tinyasr.wasm")],
]);
for (const name of ["silero_vad.onnx", model]) {
  files.set(name, await verify(name, await readFile(join(models, name))));
}

await mkdir(directory, { recursive: true });
for (const [name, data] of files) {
  const temporary = new URL(`${name}.${process.pid}.tmp`, directory);
  await writeFile(temporary, data);
  await rename(temporary, new URL(name, directory));
}
console.log(`Prepared TinyASR ${revision} with ${model} in ${directory.pathname}`);
