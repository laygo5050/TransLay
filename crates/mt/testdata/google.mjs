// 给 en.json 拉 Google 的简体中文参考译文。不装 npm 包。
// 逐条请求，每条之间等 1.5 秒。429 或网络错误等 10 秒再试，最多 3 次。
// 还是失败就跳过这条并打印。

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const dir = dirname(fileURLToPath(import.meta.url));
const cases = JSON.parse(readFileSync(join(dir, "en.json"), "utf8"));

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function translateOne(text) {
  const url =
    "https://translate.googleapis.com/translate_a/single?client=gtx&sl=en&tl=zh-CN&dt=t&q=" +
    encodeURIComponent(text);
  let last = "";
  for (let attempt = 1; attempt <= 3; attempt++) {
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(20000) });
      if (res.status === 429 || !res.ok) {
        last = "HTTP " + res.status;
        console.log("retry " + attempt + " " + last);
        if (attempt < 3) await sleep(10000);
        continue;
      }
      const data = await res.json();
      const parts = data[0];
      if (!Array.isArray(parts)) throw new Error("unexpected payload");
      let out = "";
      for (const part of parts) {
        if (Array.isArray(part) && typeof part[0] === "string") out += part[0];
      }
      return out;
    } catch (err) {
      last = err instanceof Error ? err.message : String(err);
      console.log("retry " + attempt + " " + last);
      if (attempt < 3) await sleep(10000);
    }
  }
  console.log("give up: " + last);
  return null;
}

const result = {};
for (let i = 0; i < cases.length; i++) {
  const item = cases[i];
  if (i > 0) await sleep(1500);
  const text = await translateOne(item.text);
  if (text == null) {
    console.log("skip " + item.id);
    continue;
  }
  result[item.id] = text;
  console.log("ok " + item.id);
}

writeFileSync(join(dir, "google-zh.json"), JSON.stringify(result, null, 2) + "\n");
console.log("wrote " + Object.keys(result).length + " / " + cases.length);
