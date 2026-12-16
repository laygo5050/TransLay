// 从 PP-OCRv5 识别模型的 inference.yml 里取出字典，写成每行一个字符的 dict.txt。
// 用法：node crates/ocr/scripts/dict.mjs <inference.yml> <dict.txt>
import fs from 'node:fs';
const [src, dst] = process.argv.slice(2);
const lines = fs.readFileSync(src, 'utf8').split(/\r?\n/);
let i = lines.findIndex(l => /^\s*character_dict:\s*$/.test(l));
if (i < 0) throw Error('no character_dict');
const out = [];
for (i++; i < lines.length; i++) {
  const m = /^  - (.*)$/.exec(lines[i]);
  if (!m) break;
  let v = m[1];
  if (v.startsWith("'")) v = v.slice(1, -1).replace(/''/g, "'");
  else if (v.startsWith('"')) v = JSON.parse(v);
  if ([...v].length !== 1) console.log('multi-char entry', out.length, JSON.stringify(v));
  out.push(v);
}
console.log('entries', out.length, 'stopped at line', i + 1, JSON.stringify(lines[i] ?? '<eof>'));
console.log('has space', out.includes(' '), 'first', JSON.stringify(out.slice(0, 5)), 'last', JSON.stringify(out.slice(-5)));
fs.writeFileSync(dst, out.join('\n') + '\n');
