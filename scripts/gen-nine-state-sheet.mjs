/* 生成 3×3 九态单图示例素材（assets/examples/nine-state-3x3.png），
   并按 settings.html 的切割算法复算列段 / 行段 / 统一画布，供规范文档填写验收数据。
   运行：node scripts/gen-nine-state-sheet.mjs
   九格按行读取：idle / happy / sleep / work / click / drag / error / talk / walk。 */
import zlib from 'node:zlib';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const W = 1536, H = 1536, CELL = 512;
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const out = path.join(root, 'assets', 'examples', 'nine-state-3x3.png');

/* ---- 画布：RGBA，全透明底 ---- */
const px = Buffer.alloc(W * H * 4, 0);
const put = (x, y, c) => {
  if (x < 0 || y < 0 || x >= W || y >= H) return;
  const o = (y * W + x) * 4;
  px[o] = c[0]; px[o + 1] = c[1]; px[o + 2] = c[2]; px[o + 3] = 255;
};
const disc = (cx, cy, r, c) => {
  for (let y = Math.floor(cy - r); y <= Math.ceil(cy + r); y++) {
    for (let x = Math.floor(cx - r); x <= Math.ceil(cx + r); x++) {
      if ((x - cx) ** 2 + (y - cy) ** 2 <= r * r) put(x, y, c);
    }
  }
};
const rect = (x0, y0, x1, y1, c) => {
  for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) put(x, y, c);
};

const colors = [
  [92, 154, 232],  // idle 蓝
  [244, 178, 88],  // happy 橙
  [150, 132, 214], // sleep 紫
  [96, 190, 168],  // work 青
  [238, 132, 128], // click 红
  [128, 196, 112], // drag 绿
  [214, 122, 168], // error 粉
  [108, 176, 226], // talk 浅蓝
  [236, 158, 96],  // walk 橘
];
const ink = [56, 68, 92];
const shapes = [
  (cx, cy, c) => disc(cx, cy, 150, c),
  (cx, cy, c) => { disc(cx, cy, 150, c); disc(cx - 55, cy - 120, 18, ink); disc(cx + 55, cy - 120, 18, ink); },
  (cx, cy, c) => { disc(cx, cy + 12, 150, c); rect(cx - 92, cy - 38, cx + 92, cy - 26, ink); },
  (cx, cy, c) => { disc(cx, cy, 150, c); rect(cx - 110, cy + 108, cx + 110, cy + 138, ink); },
  (cx, cy, c) => { disc(cx, cy, 138, c); rect(cx - 12, cy - 172, cx + 12, cy - 140, ink); },
  (cx, cy, c) => { disc(cx, cy, 150, c); rect(cx - 176, cy - 18, cx - 134, cy + 18, ink); rect(cx + 134, cy - 18, cx + 176, cy + 18, ink); },
  (cx, cy, c) => { disc(cx, cy, 150, c); rect(cx - 14, cy - 176, cx + 14, cy - 138, ink); },
  (cx, cy, c) => { disc(cx, cy, 150, c); disc(cx + 168, cy - 116, 38, c); },
  (cx, cy, c) => { disc(cx, cy, 150, c); rect(cx - 82, cy + 138, cx - 30, cy + 166, ink); rect(cx + 30, cy + 138, cx + 82, cy + 166, ink); },
];
for (let i = 0; i < 9; i++) {
  const cx = 256 + (i % 3) * CELL;
  const cy = 256 + Math.floor(i / 3) * CELL;
  shapes[i](cx, cy, colors[i]);
}

/* ---- 手写 PNG（RGBA8 + zlib） ---- */
const crcTable = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();
const crc32 = buf => {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = crcTable[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
const chunk = (type, data) => {
  const len = Buffer.alloc(4); len.writeUInt32BE(data.length, 0);
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([len, body, crc]);
};
const ihdr = Buffer.alloc(13);
ihdr.writeUInt32BE(W, 0); ihdr.writeUInt32BE(H, 4);
ihdr[8] = 8; ihdr[9] = 6; // 8-bit RGBA
const raw = Buffer.alloc((W * 4 + 1) * H);
for (let y = 0; y < H; y++) {
  raw[y * (W * 4 + 1)] = 0; // filter: none
  px.copy(raw, y * (W * 4 + 1) + 1, y * W * 4, (y + 1) * W * 4);
}
const png = Buffer.concat([
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
  chunk('IHDR', ihdr),
  chunk('IDAT', zlib.deflateSync(raw, { level: 9 })),
  chunk('IEND', Buffer.alloc(0)),
]);
fs.mkdirSync(path.dirname(out), { recursive: true });
fs.writeFileSync(out, png);

/* ---- 按前端切割算法复算验收数据 ---- */
const mask = new Uint8Array(W * H);
for (let i = 0; i < W * H; i++) mask[i] = px[i * 4 + 3] > 12 ? 1 : 0;
const colCnt = new Int32Array(W), rowCnt = new Int32Array(H);
for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
  if (mask[y * W + x]) { colCnt[x]++; rowCnt[y]++; }
}
const thrCol = Math.max(2, Math.round(H * 0.015));
const thrRow = Math.max(2, Math.round(W * 0.06));
const split = (arr, thr) => {
  const out = []; let start = null;
  for (let i = 0; i < arr.length; i++) {
    if (arr[i] > thr) { if (start === null) start = i; }
    else if (start !== null) { out.push([start, i - 1]); start = null; }
  }
  if (start !== null) out.push([start, arr.length - 1]);
  return out;
};
const rank = (runs, counts, need) => runs.map(([a, b]) => {
  let n = 0; for (let i = a; i <= b; i++) n += counts[i];
  return { a, b, n };
}).sort((p, q) => q.n - p.n).slice(0, need).sort((p, q) => p.a - q.a);
const cols = rank(split(colCnt, thrCol), colCnt, 3);
const rows = rank(split(rowCnt, thrRow), rowCnt, 3);
const box = (x0, x1, y0, y1) => {
  let minX = x1 + 1, minY = y1 + 1, maxX = -1, maxY = -1, n = 0;
  for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) {
    if (!mask[y * W + x]) continue;
    n++;
    if (x < minX) minX = x;
    if (y < minY) minY = y;
    if (x > maxX) maxX = x;
    if (y > maxY) maxY = y;
  }
  return n ? { w: maxX - minX + 1, h: maxY - minY + 1, n } : null;
};
const minArea = Math.max(64, Math.round(W * H / 1500));
const boxes = [];
for (const r of rows) for (const c of cols) {
  const b = box(c.a, c.b, r.a, r.b);
  if (!b || b.n < minArea) throw new Error('示例素材有空格，无法按九态切割');
  boxes.push(b);
}
const maxW = Math.max(...boxes.map(b => b.w));
const maxH = Math.max(...boxes.map(b => b.h));
const fmt = runs => runs.map(r => `[${r.a},${r.b}]`).join(' ');
let gx0 = W, gy0 = H, gx1 = -1, gy1 = -1, covered = 0;
for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
  if (!mask[y * W + x]) continue;
  covered++;
  if (x < gx0) gx0 = x;
  if (y < gy0) gy0 = y;
  if (x > gx1) gx1 = x;
  if (y > gy1) gy1 = y;
}
console.log('已生成：assets/examples/nine-state-3x3.png（' + png.length + ' 字节）');
console.log('列段：' + fmt(cols));
console.log('行段：' + fmt(rows));
console.log('九态切割统一画布：' + (maxW + 8) + '×' + (maxH + 8));
console.log('自动裁剪整体裁框：box=[' + gx0 + ',' + gy0 + ',' + gx1 + ',' + gy1 + ']，输出 '
  + (gx1 - gx0 + 1 + 8) + '×' + (gy1 - gy0 + 1 + 8)
  + '，覆盖率 ' + (covered / (W * H) * 100).toFixed(1) + '%');
