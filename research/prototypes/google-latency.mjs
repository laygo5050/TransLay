// Latency of the free Google endpoint the extension uses (client=gtx), cold vs reused connection.
import https from 'node:https';

const samples = {
  'UI 短句 (4 词)': 'Save changes before closing?',
  '推文段落 (~45 词)': 'We just shipped a new version of the app. It starts twice as fast, uses less memory, and finally supports offline mode. Thanks to everyone who reported bugs and sent feedback over the last few months — this release would not exist without you.',
  '长段落 (~130 词)': 'Large language models are increasingly used as general-purpose assistants, but deploying them on personal devices remains difficult. Memory bandwidth, not raw compute, is usually the bottleneck: every generated token requires reading most of the model weights. Quantization reduces the number of bits per weight and therefore the amount of data that must be moved, which is why 4-bit and even 2-bit formats have become popular. However, aggressive quantization can hurt accuracy, especially for smaller models whose weights carry more information per parameter. In this paper we study how different quantization schemes affect translation quality, latency, and energy use on laptops and phones, and we propose a simple calibration method that recovers most of the lost accuracy without increasing model size.'
};

function translate(text, agent) {
  const url = new URL('https://translate.googleapis.com/translate_a/single');
  for (const [k, v] of Object.entries({ client: 'gtx', sl: 'auto', tl: 'zh-CN', dt: 't', q: text })) url.searchParams.set(k, v);
  return new Promise((resolve, reject) => {
    const t0 = performance.now();
    const req = https.get(url, { agent }, res => {
      let body = '';
      res.on('data', c => (body += c));
      res.on('end', () => {
        const ms = performance.now() - t0;
        if (res.statusCode !== 200) return resolve({ ms, status: res.statusCode, out: "" });
        const out = JSON.parse(body)[0].map(s => s[0]).join('');
        resolve({ ms, out });
      });
    });
    req.on('error', reject);
    req.setTimeout(10000, () => req.destroy(new Error('timeout')));
  });
}

const stats = a => {
  if (!a.length) return "无成功样本";
  const s = [...a].sort((x, y) => x - y);
  const q = p => s[Math.min(s.length - 1, Math.round(p * (s.length - 1)))];
  return `中位数 ${q(0.5).toFixed(0)}  p90 ${q(0.9).toFixed(0)}  最快 ${s[0].toFixed(0)}  最慢 ${s.at(-1).toFixed(0)} ms`;
};

const sleep = ms => new Promise(r => setTimeout(r, ms));
let limited = 0;
const ok = r => (r.status ? (limited++, false) : true);
const warmAgent = new https.Agent({ keepAlive: true, maxSockets: 1 });
for (const [name, text] of Object.entries(samples)) {
  const cold = [], warm = [];
  let sample = '';
  for (let i = 0; i < 5; i++) {
    await sleep(1000);
    const agent = new https.Agent({ keepAlive: false });   // new DNS + TCP + TLS every time
    const r = await translate(text, agent); if (ok(r)) cold.push(r.ms);
  }
  await translate(text, warmAgent);                          // open the reused connection
  for (let i = 0; i < 8; i++) {
    await sleep(1000);
    const r = await translate(text, warmAgent);
    if (ok(r)) { warm.push(r.ms); sample = r.out; }
  }
  console.log(`\n[${name}]`);
  console.log('  新建连接:', stats(cold));
  console.log('  复用连接:', stats(warm));
  console.log('  译文:', sample.length > 120 ? sample.slice(0, 120) + '…' : sample);
}
warmAgent.destroy();
console.log("\n被限流 (429) 次数:", limited);
