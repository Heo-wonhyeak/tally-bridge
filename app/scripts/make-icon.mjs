// 앱 아이콘과 트레이 아이콘의 원본 PNG를 만든다(외부 도구 없이 Node 기본 모듈만 쓴다).
//
//   npm run icons
//
// - src-tauri/icons/source.png : 1024×1024 앱 아이콘 원본(tauri icon 이 여러 크기로 나눈다)
// - src-tauri/icons/tray.png   : 44×44 트레이 아이콘(맥 메뉴 막대용 템플릿, 검정+투명)
import { deflateSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, "..", "src-tauri", "icons");
mkdirSync(out, { recursive: true });

const crcTable = new Uint32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([len, body, crc]);
}
/** pixel(x, y) → [r, g, b, a] (0~255) */
function png(size, pixel) {
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y++) {
    const row = y * (size * 4 + 1);
    raw[row] = 0;
    for (let x = 0; x < size; x++) {
      const [r, g, b, a] = pixel(x + 0.5, y + 0.5);
      raw.set([r, g, b, a], row + 1 + x * 4);
    }
  }
  const head = Buffer.alloc(13);
  head.writeUInt32BE(size, 0);
  head.writeUInt32BE(size, 4);
  head.set([8, 6, 0, 0, 0], 8);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", head),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const clamp = (v) => Math.max(0, Math.min(1, v));
/** 둥근 사각형 안쪽이면 1, 가장자리 1픽셀은 부드럽게. */
function roundedRect(x, y, size, inset, radius) {
  const half = size / 2 - inset;
  const dx = Math.abs(x - size / 2) - (half - radius);
  const dy = Math.abs(y - size / 2) - (half - radius);
  const dist = Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) + Math.min(Math.max(dx, dy), 0) - radius;
  return clamp(0.5 - dist);
}
const disc = (x, y, cx, cy, r) => clamp(0.5 - (Math.hypot(x - cx, y - cy) - r));
const mix = (a, b, t) => a.map((v, i) => Math.round(v + (b[i] - v) * t));

// 앱 아이콘: 어두운 판 위의 빨간 탈리 등.
const S = 1024;
const body = [24, 26, 31];
const lamp = [232, 48, 42];
const ring = [58, 62, 72];
writeFileSync(
  join(out, "source.png"),
  png(S, (x, y) => {
    const plate = roundedRect(x, y, S, 80, 190);
    if (plate <= 0) return [0, 0, 0, 0];
    let color = body;
    color = mix(color, ring, disc(x, y, S / 2, S / 2, 300));
    color = mix(color, body, disc(x, y, S / 2, S / 2, 268));
    color = mix(color, lamp, disc(x, y, S / 2, S / 2, 214));
    // 등 위쪽의 옅은 반사.
    const shine = disc(x, y, S / 2 - 70, S / 2 - 80, 60) * 0.28;
    color = mix(color, [255, 214, 208], shine);
    return [...color, Math.round(plate * 255)];
  }),
);

// 트레이 아이콘: 고리 + 가운데 점(템플릿 이미지라 색은 OS가 정한다).
const T = 44;
writeFileSync(
  join(out, "tray.png"),
  png(T, (x, y) => {
    const outer = disc(x, y, T / 2, T / 2, 17) - disc(x, y, T / 2, T / 2, 13.5);
    const dot = disc(x, y, T / 2, T / 2, 8.5);
    return [0, 0, 0, Math.round(clamp(Math.max(outer, dot)) * 255)];
  }),
);
console.log("아이콘 원본을 만들었습니다:", out);
