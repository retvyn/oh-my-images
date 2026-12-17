import * as React from 'react';

interface QrVersionSpec {
  version: number;
  size: number;
  blocks: number;
  dataPerBlock: number;
  ecPerBlock: number;
}

// ISO/IEC 18004 Table 9 — Versions 1..6, ECC Level L (Byte mode up to 134 UTF-8 bytes)
const QR_VERSIONS: readonly QrVersionSpec[] = [
  { version: 1, size: 21, blocks: 1, dataPerBlock: 19, ecPerBlock: 7 },
  { version: 2, size: 25, blocks: 1, dataPerBlock: 34, ecPerBlock: 10 },
  { version: 3, size: 29, blocks: 1, dataPerBlock: 55, ecPerBlock: 15 },
  { version: 4, size: 33, blocks: 1, dataPerBlock: 80, ecPerBlock: 20 },
  { version: 5, size: 37, blocks: 1, dataPerBlock: 108, ecPerBlock: 26 },
  { version: 6, size: 41, blocks: 2, dataPerBlock: 68, ecPerBlock: 18 },
];

const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
(() => {
  let x = 1;
  for (let i = 0; i < 255; i++) {
    GF_EXP[i] = x;
    GF_EXP[i + 255] = x;
    GF_LOG[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
})();

function gfMul(a: number, b: number): number {
  if (a === 0 || b === 0) return 0;
  return GF_EXP[(GF_LOG[a] ?? 0) + (GF_LOG[b] ?? 0)] ?? 0;
}

function rsRemainder(data: Uint8Array, ecCount: number): Uint8Array {
  let poly = new Uint8Array([1]);
  for (let i = 0; i < ecCount; i++) {
    const next = new Uint8Array(poly.length + 1);
    const factor = GF_EXP[i] ?? 1;
    for (let j = 0; j < poly.length; j++) {
      const coeff = poly[j] ?? 0;
      next[j] = (next[j] ?? 0) ^ coeff;
      next[j + 1] = (next[j + 1] ?? 0) ^ gfMul(coeff, factor);
    }
    poly = next;
  }
  const rem = new Uint8Array(ecCount);
  for (let i = 0; i < data.length; i++) {
    const lead = (data[i] ?? 0) ^ (rem[0] ?? 0);
    rem.copyWithin(0, 1);
    rem[ecCount - 1] = 0;
    if (lead !== 0) {
      for (let j = 0; j < ecCount; j++) {
        rem[j] = (rem[j] ?? 0) ^ gfMul(poly[j + 1] ?? 0, lead);
      }
    }
  }
  return rem;
}

const MASK_FNS: ReadonlyArray<(r: number, c: number) => boolean> = [
  (r, c) => (r + c) % 2 === 0,
  (r) => r % 2 === 0,
  (_r, c) => c % 3 === 0,
  (r, c) => (r + c) % 3 === 0,
  (r, c) => (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0,
  (r, c) => ((r * c) % 2) + ((r * c) % 3) === 0,
  (r, c) => (((r * c) % 2) + ((r * c) % 3)) % 2 === 0,
  (r, c) => (((r + c) % 2) + ((r * c) % 3)) % 2 === 0,
];

function computeFormatBits(mask: number): number {
  const data = (0b01 << 3) | (mask & 0b111); // ECC Level L = 01
  let rem = data << 10;
  for (let i = 14; i >= 10; i--) {
    if ((rem >> i) & 1) rem ^= 0x537 << (i - 10);
  }
  return ((data << 10) | rem) ^ 0x5412;
}

function writeFormatBits(modules: boolean[][], size: number, mask: number) {
  const bits = computeFormatBits(mask);
  const bitAt = (idx: number) => ((bits >> (14 - idx)) & 1) === 1;
  const tlCoords: ReadonlyArray<readonly [number, number]> = [
    [8, 0],
    [8, 1],
    [8, 2],
    [8, 3],
    [8, 4],
    [8, 5],
    [8, 7],
    [8, 8],
    [7, 8],
    [5, 8],
    [4, 8],
    [3, 8],
    [2, 8],
    [1, 8],
    [0, 8],
  ];
  for (let i = 0; i < 15; i++) {
    const coord = tlCoords[i];
    const row = coord ? modules[coord[0]] : undefined;
    if (coord && row) {
      row[coord[1]] = bitAt(i);
    }
  }
  for (let i = 0; i < 7; i++) {
    const r = size - 1 - i;
    if (modules[r]) modules[r][8] = bitAt(i);
  }
  for (let i = 0; i < 8; i++) {
    const c = size - 8 + i;
    if (modules[8]) modules[8][c] = bitAt(7 + i);
  }
}

function evaluatePenalty(modules: boolean[][], size: number): number {
  let score = 0;
  for (let r = 0; r < size; r++) {
    let runRow = 1;
    let runCol = 1;
    for (let c = 1; c < size; c++) {
      if (modules[r]?.[c] === modules[r]?.[c - 1]) {
        runRow += 1;
        if (runRow === 5) score += 3;
        else if (runRow > 5) score += 1;
      } else {
        runRow = 1;
      }
      if (modules[c]?.[r] === modules[c - 1]?.[r]) {
        runCol += 1;
        if (runCol === 5) score += 3;
        else if (runCol > 5) score += 1;
      } else {
        runCol = 1;
      }
    }
  }
  for (let r = 0; r < size - 1; r++) {
    for (let c = 0; c < size - 1; c++) {
      const v = modules[r]?.[c];
      if (v === modules[r]?.[c + 1] && v === modules[r + 1]?.[c] && v === modules[r + 1]?.[c + 1]) {
        score += 3;
      }
    }
  }
  let dark = 0;
  for (let r = 0; r < size; r++) {
    for (let c = 0; c < size; c++) {
      if (modules[r]?.[c]) dark += 1;
    }
  }
  const pct = (dark * 100) / (size * size);
  score += Math.floor(Math.abs(pct - 50) / 5) * 10;
  return score;
}

const UTF8 = new TextEncoder();

export function encodeQrMatrix(text: string): boolean[][] | null {
  const trimmed = text.trim();
  if (!trimmed) return null;
  const payload = UTF8.encode(trimmed);
  const spec = QR_VERSIONS.find((v) => payload.length <= v.blocks * v.dataPerBlock - 2);
  if (!spec) return null;

  const totalData = spec.blocks * spec.dataPerBlock;
  const bitBuf: number[] = [];
  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bitBuf.push((val >> i) & 1);
  };
  pushBits(0b0100, 4);
  pushBits(payload.length, 8);
  for (const byte of payload) pushBits(byte, 8);
  const term = Math.min(4, totalData * 8 - bitBuf.length);
  for (let i = 0; i < term; i++) bitBuf.push(0);
  while (bitBuf.length % 8 !== 0) bitBuf.push(0);

  const dataBytes = new Uint8Array(totalData);
  let byteIdx = 0;
  for (let i = 0; i < bitBuf.length; i += 8) {
    let b = 0;
    for (let k = 0; k < 8; k++) b = (b << 1) | (bitBuf[i + k] ?? 0);
    dataBytes[byteIdx++] = b;
  }
  for (let padIdx = 0; byteIdx < totalData; padIdx++) {
    dataBytes[byteIdx++] = padIdx % 2 === 0 ? 0xec : 0x11;
  }

  const dataBlocks: Uint8Array[] = [];
  const ecBlocks: Uint8Array[] = [];
  for (let b = 0; b < spec.blocks; b++) {
    const start = b * spec.dataPerBlock;
    const slice = dataBytes.subarray(start, start + spec.dataPerBlock);
    dataBlocks.push(slice);
    ecBlocks.push(rsRemainder(slice, spec.ecPerBlock));
  }

  const codewords: number[] = [];
  for (let i = 0; i < spec.dataPerBlock; i++) {
    for (const blk of dataBlocks) codewords.push(blk[i] ?? 0);
  }
  for (let i = 0; i < spec.ecPerBlock; i++) {
    for (const blk of ecBlocks) codewords.push(blk[i] ?? 0);
  }

  const { size, version } = spec;
  const base: boolean[][] = Array.from({ length: size }, () => Array<boolean>(size).fill(false));
  const isFn: boolean[][] = Array.from({ length: size }, () => Array<boolean>(size).fill(false));

  const setFn = (r: number, c: number, dark: boolean) => {
    if (r < 0 || c < 0 || r >= size || c >= size) return;
    if (base[r] && isFn[r]) {
      base[r][c] = dark;
      isFn[r][c] = true;
    }
  };

  for (const [fr, fc] of [
    [0, 0],
    [0, size - 7],
    [size - 7, 0],
  ] as const) {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const inSquare = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6;
        const dark =
          inSquare &&
          (dr === 0 ||
            dr === 6 ||
            dc === 0 ||
            dc === 6 ||
            (dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4));
        setFn(fr + dr, fc + dc, dark);
      }
    }
  }

  if (version >= 2) {
    const center = size - 7;
    for (let dr = -2; dr <= 2; dr++) {
      for (let dc = -2; dc <= 2; dc++) {
        const dist = Math.max(Math.abs(dr), Math.abs(dc));
        setFn(center + dr, center + dc, dist !== 1);
      }
    }
  }

  for (let i = 8; i <= size - 9; i++) {
    setFn(6, i, i % 2 === 0);
    setFn(i, 6, i % 2 === 0);
  }

  for (let i = 0; i <= 8; i++) {
    if (i !== 6) {
      setFn(8, i, false);
      setFn(i, 8, false);
    }
  }
  for (let i = 0; i < 8; i++) {
    setFn(8, size - 8 + i, false);
    if (i < 7) setFn(size - 1 - i, 8, false);
  }
  setFn(size - 8, 8, true);

  const totalBits = codewords.length * 8;
  let bitPos = 0;
  let upward = true;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let step = 0; step < size; step++) {
      const r = upward ? size - 1 - step : step;
      for (const c of [right, right - 1]) {
        if (isFn[r]?.[c]) continue;
        let dark = false;
        if (bitPos < totalBits) {
          const cw = codewords[bitPos >> 3] ?? 0;
          dark = ((cw >> (7 - (bitPos & 7))) & 1) === 1;
          bitPos += 1;
        }
        if (base[r]) base[r][c] = dark;
      }
    }
    upward = !upward;
  }

  let bestMask = 0;
  let bestScore = Number.POSITIVE_INFINITY;
  let bestMatrix = base;
  for (let m = 0; m < 8; m++) {
    const maskFn = MASK_FNS[m];
    if (!maskFn) continue;
    const cand = base.map((row, r) =>
      row.map((val, c) => (!isFn[r]?.[c] && maskFn(r, c) ? !val : val)),
    );
    writeFormatBits(cand, size, m);
    const sc = evaluatePenalty(cand, size);
    if (sc < bestScore) {
      bestScore = sc;
      bestMask = m;
      bestMatrix = cand;
    }
  }
  writeFormatBits(bestMatrix, size, bestMask);
  return bestMatrix;
}

const QR_QUIET_MODULES = 2;
const QR_MODULE_PX = 8;

export function QrCodeCanvas(p: { value: string; label?: string; className?: string }) {
  const canvasRef = React.useRef<HTMLCanvasElement>(null);
  const matrix = React.useMemo(() => encodeQrMatrix(p.value), [p.value]);
  const totalMods = matrix ? matrix.length + QR_QUIET_MODULES * 2 : 0;
  const dim = totalMods * QR_MODULE_PX;

  React.useLayoutEffect(() => {
    if (!matrix || !dim) return;
    const isJsdom = typeof navigator !== 'undefined' && /jsdom/i.test(navigator.userAgent);
    if (isJsdom) return;
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext('2d');
    if (!ctx) return;
    ctx.fillStyle = '#ffffff';
    ctx.fillRect(0, 0, dim, dim);
    ctx.fillStyle = '#171717';
    for (let r = 0; r < matrix.length; r++) {
      const row = matrix[r];
      if (!row) continue;
      const y = (r + QR_QUIET_MODULES) * QR_MODULE_PX;
      for (let c = 0; c < row.length; c++) {
        if (row[c]) {
          ctx.fillRect((c + QR_QUIET_MODULES) * QR_MODULE_PX, y, QR_MODULE_PX, QR_MODULE_PX);
        }
      }
    }
  }, [matrix, dim]);

  if (!matrix || !dim) return null;

  return (
    <canvas
      ref={canvasRef}
      width={dim}
      height={dim}
      role="img"
      aria-label={p.label || p.value}
      className={p.className}
      style={{ imageRendering: 'pixelated' }}
    />
  );
}
