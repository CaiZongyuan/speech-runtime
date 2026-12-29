export const revision = "8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0";
export const directory = new URL("./build/tinyasr/", import.meta.url);

const pins = {
  "index.html": [55024, "ed6e450e398b54a6d4623009594462b55dc7c5877a68630feaeb83892aff1929"],
  "worker.js": [7396, "b89df1261299ca918aac5ce5508ca372e5e6b935356198a537ad7ff1828d7889"],
  "tinyasr.wasm": [885977, "feaf674f85b66ff80243397f3c10f103d5eef92ffae277490601ea45af2eb0e7"],
  "silero_vad.onnx": [2204103, "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"],
  "zh.tzf": [49852403, "77e634e6b16298862169df056b9f279dc9d4fd13f982eccc4f690c86a35e1bdd"],
  "en-ru-uk.tzf": [38257705, "78ab8bfdf294829dcc804ec9403283bb9ce4e69483ea59812c49ea5934b7ee69"],
};

export function modelFor(language) {
  if (language === "zh-Hans" || language === "zh-Hant") return "zh.tzf";
  if (language === "en") return "en-ru-uk.tzf";
  throw new RangeError("Expected zh-Hans, zh-Hant or en");
}

export async function verify(name, bytes) {
  const [length, hash] = pins[name];
  if (bytes.byteLength !== length) throw new Error(`Unexpected size for ${name}`);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  const actual = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
  if (actual !== hash) throw new Error(`SHA-256 mismatch for ${name}`);
  return bytes;
}
