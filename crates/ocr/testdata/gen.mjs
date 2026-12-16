// 生成 OCR 测试图和标准答案（cases.json）。用 Edge 无头模式截图，渲染方式接近真实网页截图。
// 用法：node crates/ocr/testdata/gen.mjs
// 图片和 cases.json 都已提交，只有改了用例才需要重新生成。

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const edge = ['C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', 'C:/Program Files/Microsoft/Edge/Application/msedge.exe']
  .find(p => fs.existsSync(p));
if (!edge) throw Error('Edge not found');

const SEGOE = "'Segoe UI', 'Microsoft YaHei'";
const YAHEI = "'Microsoft YaHei', 'Segoe UI'";
const YUGO = "'Yu Gothic UI', 'Yu Gothic', 'Microsoft YaHei'";
const ARIAL = "Arial, 'Microsoft YaHei', 'Yu Gothic'";

// 段落：每行一个元素，不自动换行，标准答案逐行对应
const para = (x, y, lh, lines, style = {}) => lines.map((text, i) => ({ x, y: y + i * lh, text, ...style }));
// 和 MiniTranslate 的测速用例一样的摆法：第 i 行的基线在 h*(i+1)/(n+1)
const spread = (h, size, lines) => lines.map((text, i) => ({ x: 36, y: Math.round(h * (i + 1) / (lines.length + 1) - size * 0.9), text }));

const EN = [
  'Desktop duplication returns the most recent frame in under a millisecond.',
  'The overlay window is created at startup and simply shown on demand,',
  'which keeps the popup latency close to two display refresh intervals.',
  'Text detection uses a differentiable binarization network (DBNet).',
  'Each detected line is cropped, resized to a height of 48 pixels, and',
  'passed to the recognizer, which emits one character per time step.',
  'Results are merged into paragraphs before translation; see Section 4.2.',
  'Measured on a Ryzen 7 6800H: 3200 x 2000 at 90 Hz, Windows 11 Pro.',
  'Questions? Email support or open an issue on the project page.',
  'Version 0.1.0 (build 2026-12-16) - all rights reserved.',
];
const ZH = [
  '本地文字识别不需要联网，截图后在几十毫秒内给出结果。',
  '翻译模型同样运行在本机，隐私数据不会离开你的电脑。',
  '如果需要更准确的译文，可以在设置里开启在线翻译。',
  '支持中文、英文和日文混排，也能识别表格里的数字 2026.12。',
  '快捷键是 Win+Shift+A，按 Esc 取消截图。',
  '（注意：管理员权限运行的窗口里，快捷键可能无效）',
];
const JA = [
  '設定を保存しました。',
  'ファイルが見つかりません。もう一度お試しください。',
  '東京都千代田区丸の内一丁目 2-1',
  '次へ進むには「同意する」を押してください。',
];

// w、h 是 CSS 像素，图片实际大小是乘以 scale 之后的物理像素。scale 2 对应 200% 缩放的屏幕。
const cases = [
  // 前 4 张和 MiniTranslate docs/OCR-BENCHMARK.md 的用例相同，方便对比
  { name: 'en-dark-2line', w: 700, h: 240, scale: 1, bg: '#151515', fg: '#fff', font: ARIAL, size: 36,
    items: spread(240, 36, ['Welcome to our website', 'Please choose a language']) },
  { name: 'mixed-4line', w: 820, h: 320, scale: 1, bg: '#fff', fg: '#111', font: ARIAL, size: 28,
    items: spread(320, 28, ['Local OCR 2026', '你好，世界 Hello World', '東京駅から京都へ', 'Read more on page 15']) },
  { name: 'dense-7line', w: 1024, h: 400, scale: 1, bg: '#f8f2df', fg: '#111', font: ARIAL, size: 18,
    items: spread(400, 18, ['Chapter 3. Reading a graph', 'Horizontal axis: time in seconds', 'Vertical axis: distance in metres',
      'Check the labels before comparing values.', 'The line rises between 12 and 14 seconds.', 'What is the average speed?',
      'Select an answer to continue.']) },
  { name: 'short-2line', w: 480, h: 200, scale: 1, bg: '#182b4c', fg: '#fff', font: ARIAL, size: 30,
    items: spread(200, 30, ['Account settings', 'Save changes']) },
  // 200% 缩放下的网页段落
  { name: 'zh-article', w: 760, h: 220, scale: 2, bg: '#fff', fg: '#222', font: YAHEI, size: 16, items: para(24, 20, 28, ZH) },
  { name: 'en-article', w: 800, h: 310, scale: 2, bg: '#fff', fg: '#222', font: SEGOE, size: 16, items: para(24, 20, 26, EN) },
  { name: 'ja-text', w: 560, h: 150, scale: 2, bg: '#fafafa', fg: '#222', font: YUGO, size: 16, items: para(20, 18, 30, JA) },
  // 100% 缩放下的小字界面：菜单、对话框、按钮、灰色说明文字、状态栏
  { name: 'ui-small', w: 520, h: 260, scale: 1, bg: '#f3f3f3', fg: '#1b1b1b', font: SEGOE, size: 12,
    extraCss: '.btn{border:1px solid #b0b0b0;background:#fff;padding:3px 14px;border-radius:3px}' +
      '.bar{position:absolute;left:0;top:224px;width:520px;height:36px;background:#e5e5e5}' +
      '.box{position:absolute;left:20px;top:112px;width:11px;height:11px;border:1px solid #666;background:#fff}',
    extraHtml: '<div class="bar"></div><div class="box"></div>',
    items: [
      { x: 10, y: 8, text: 'File' }, { x: 50, y: 8, text: 'Edit' }, { x: 90, y: 8, text: 'View' }, { x: 134, y: 8, text: 'Help' },
      { x: 20, y: 48, text: 'Save the current document before closing?', size: 14, weight: 600 },
      { x: 20, y: 76, text: "Your changes will be lost if you don't save them." },
      { x: 40, y: 110, text: 'Do not ask me again' },
      { x: 220, y: 150, text: 'Save', cls: 'btn' }, { x: 300, y: 150, text: "Don't Save", cls: 'btn' }, { x: 410, y: 150, text: 'Cancel', cls: 'btn' },
      { x: 20, y: 196, text: 'Last saved 5 minutes ago', color: '#8a8a8a' },
      { x: 10, y: 234, text: 'Ln 12, Col 48', color: '#444' }, { x: 330, y: 234, text: 'UTF-8', color: '#444' }, { x: 440, y: 234, text: '100%', color: '#444' },
    ] },
  // 只有一行：用来测"跳过检测、直接识别"
  { name: 'single-line', w: 620, h: 36, scale: 2, bg: '#fff', fg: '#111', font: SEGOE, size: 18, single: true,
    items: [{ x: 12, y: 6, text: 'The quick brown fox jumps over the lazy dog 0123456789' }] },
  // 整块 200% 屏幕（3200×2000）：最坏情况
  { name: 'fullscreen-doc', w: 1600, h: 1000, scale: 2, bg: '#fff', fg: '#222', font: SEGOE, size: 16,
    items: [
      { x: 80, y: 30, text: 'TransLay Notes', size: 24, weight: 700 },
      ...para(80, 90, 26, EN),
      ...para(80, 380, 28, ZH, { font: YAHEI }),
      ...para(80, 580, 30, JA, { font: YUGO }),
      { x: 1100, y: 850, text: 'Settings', weight: 600 },
      { x: 1100, y: 880, text: 'Language: English → Chinese' },
      { x: 1100, y: 910, text: 'Engine: Local' },
    ] },
  // 整块 100% 屏幕（1920×1080），界面小字：缩小检测输入时最容易漏的情况
  { name: 'fullscreen-ui-1x', w: 1920, h: 1080, scale: 1, bg: '#ffffff', fg: '#1b1b1b', font: SEGOE, size: 12,
    extraCss: '.side{position:absolute;left:0;top:30px;width:220px;height:1030px;background:#f3f3f3}' +
      '.top{position:absolute;left:0;top:0;width:1920px;height:30px;background:#e8e8e8}' +
      '.status{position:absolute;left:0;top:1056px;width:1920px;height:24px;background:#007acc}',
    extraHtml: '<div class="top"></div><div class="side"></div><div class="status"></div>',
    items: [
      { x: 10, y: 8, text: 'File' }, { x: 48, y: 8, text: 'Edit' }, { x: 86, y: 8, text: 'Selection' }, { x: 150, y: 8, text: 'View' },
      { x: 190, y: 8, text: 'Go' }, { x: 222, y: 8, text: 'Run' }, { x: 260, y: 8, text: 'Terminal' }, { x: 324, y: 8, text: 'Help' },
      { x: 16, y: 44, text: 'EXPLORER', size: 11, weight: 600 },
      ...para(28, 70, 22, ['src', 'capture.rs', 'overlay.rs', 'app.rs', 'clipboard.rs', 'Cargo.toml', 'README.md']),
      ...para(250, 50, 20, [
        'pub fn capture_all() -> Result<Vec<Capture>> {',
        '    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };',
        '    let mut out = Vec::new();',
        '    for adapter in adapters(&factory) {',
        '        // Skip outputs that fail and keep the rest',
        '    }',
        '}',
      ], { font: "Consolas, 'Microsoft YaHei'", size: 13 }),
      ...para(250, 230, 20, EN.slice(0, 6), { size: 14 }),
      ...para(250, 370, 22, ZH.slice(0, 4), { font: YAHEI, size: 14 }),
      { x: 250, y: 480, text: 'Problems  Output  Debug Console  Terminal', size: 11, color: '#555' },
      { x: 250, y: 506, text: 'warning: unused variable: `scale` (crates/ocr/src/det.rs:42)', size: 12, color: '#8a6d00' },
      { x: 1500, y: 600, text: 'Ln 42, Col 17', size: 12, color: '#666' },
      { x: 1500, y: 624, text: 'Spaces: 4  UTF-8  CRLF  Rust', size: 12, color: '#666' },
      { x: 10, y: 1060, text: 'main', size: 12, color: '#fff' }, { x: 1700, y: 1060, text: 'Ln 1, Col 1', size: 12, color: '#fff' },
    ] },
];

const esc = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'translay-ocr-'));
const outDir = path.join(here, 'images');
fs.mkdirSync(outDir, { recursive: true });

const out = [];
for (const c of cases) {
  const divs = c.items.map(it => {
    const st = [`left:${it.x}px`, `top:${it.y}px`];
    if (it.size) st.push(`font-size:${it.size}px`);
    if (it.weight) st.push(`font-weight:${it.weight}`);
    if (it.color) st.push(`color:${it.color}`);
    if (it.font) st.push(`font-family:${it.font}`);
    return `<div class="t ${it.cls || ''}" style="${st.join(';')}">${esc(it.text)}</div>`;
  }).join('\n');
  const html = `<!DOCTYPE html><meta charset="utf-8"><style>
html,body{margin:0;width:${c.w}px;height:${c.h}px;overflow:hidden;background:${c.bg}}
.t{position:absolute;white-space:pre;line-height:1.25;color:${c.fg};font-family:${c.font};font-size:${c.size}px}
${c.extraCss || ''}</style><body>${c.extraHtml || ''}
${divs}</body>`;
  const htmlPath = path.join(tmp, c.name + '.html');
  fs.writeFileSync(htmlPath, html);
  const png = path.join(outDir, c.name + '.png');
  execFileSync(edge, ['--headless=new', '--disable-gpu', '--hide-scrollbars', '--no-first-run', `--user-data-dir=${path.join(tmp, 'profile')}`,
    `--force-device-scale-factor=${c.scale}`, `--window-size=${c.w},${c.h}`, `--screenshot=${png}`, pathToFileURL(htmlPath).href], { stdio: 'ignore' });
  const buf = fs.readFileSync(png);
  const width = buf.readUInt32BE(16), height = buf.readUInt32BE(20);
  if (width !== c.w * c.scale || height !== c.h * c.scale) throw Error(`${c.name}: got ${width}x${height}, want ${c.w * c.scale}x${c.h * c.scale}`);
  // 标准答案：同一 y 的元素是一行，行内按 x 排，用空格连接
  const rows = new Map();
  for (const it of c.items) rows.set(it.y, [...(rows.get(it.y) || []), it]);
  const lines = [...rows.keys()].sort((a, b) => a - b).map(y => rows.get(y).sort((a, b) => a.x - b.x).map(it => it.text).join(' '));
  out.push({ name: c.name, image: `images/${c.name}.png`, width, height, scale: c.scale, single: !!c.single, lines });
  console.log(`${c.name}: ${width}x${height}, ${lines.length} line(s), ${buf.length} bytes`);
}
fs.writeFileSync(path.join(here, 'cases.json'), JSON.stringify(out, null, 2) + '\n');
fs.rmSync(tmp, { recursive: true, force: true });
