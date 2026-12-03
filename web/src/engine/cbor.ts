/**
 * Deterministic RFC 8949 CBOR encoder & decoder matching lambda/spec/protocol.cddl:
 * - Definite lengths only, shortest integer encodings
 * - Maps with small unsigned integer keys in ascending order
 * - Floats in shortest exact IEEE-754 half/single/double form
 */

export type CborValue =
  | null
  | boolean
  | number
  | string
  | Uint8Array
  | CborValue[]
  | Map<number | string, CborValue>;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

function pushHead(out: number[], major: number, val: number): void {
  const m = major << 5;
  if (val < 24) {
    out.push(m | val);
  } else if (val <= 0xff) {
    out.push(m | 24, val);
  } else if (val <= 0xffff) {
    out.push(m | 25, (val >>> 8) & 0xff, val & 0xff);
  } else if (val <= 0xffffffff) {
    out.push(m | 26, (val >>> 24) & 0xff, (val >>> 16) & 0xff, (val >>> 8) & 0xff, val & 0xff);
  } else {
    const hi = Math.floor(val / 0x100000000);
    const lo = val >>> 0;
    out.push(
      m | 27,
      (hi >>> 24) & 0xff,
      (hi >>> 16) & 0xff,
      (hi >>> 8) & 0xff,
      hi & 0xff,
      (lo >>> 24) & 0xff,
      (lo >>> 16) & 0xff,
      (lo >>> 8) & 0xff,
      lo & 0xff
    );
  }
}

const f32Buf = new ArrayBuffer(4);
const f32View = new DataView(f32Buf);
const f32Bytes = new Uint8Array(f32Buf);

function encodeFloat32(out: number[], value: number): void {
  if (Number.isNaN(value)) {
    out.push(0xf9, 0x7e, 0x00);
    return;
  }
  f32View.setFloat32(0, value, false);
  out.push(0xfa, f32Bytes[0], f32Bytes[1], f32Bytes[2], f32Bytes[3]);
}

function encodeInto(out: number[], value: CborValue): void {
  if (value === null) {
    out.push(0xf6);
    return;
  }
  if (typeof value === "boolean") {
    out.push(value ? 0xf5 : 0xf4);
    return;
  }
  if (typeof value === "number") {
    if (Number.isInteger(value) && Number.isSafeInteger(value) && !Object.is(value, -0)) {
      if (value >= 0) {
        pushHead(out, 0, value);
      } else {
        pushHead(out, 1, -1 - value);
      }
    } else {
      encodeFloat32(out, value);
    }
    return;
  }
  if (typeof value === "string") {
    const bytes = textEncoder.encode(value);
    pushHead(out, 3, bytes.length);
    for (let i = 0; i < bytes.length; i++) out.push(bytes[i]);
    return;
  }
  if (value instanceof Uint8Array) {
    pushHead(out, 2, value.length);
    for (let i = 0; i < value.length; i++) out.push(value[i]);
    return;
  }
  if (Array.isArray(value)) {
    pushHead(out, 4, value.length);
    for (let i = 0; i < value.length; i++) encodeInto(out, value[i]);
    return;
  }
  if (value instanceof Map) {
    const entries = [...value.entries()].sort(([a], [b]) => {
      if (typeof a === "number" && typeof b === "number") return a - b;
      return String(a).localeCompare(String(b));
    });
    pushHead(out, 5, entries.length);
    for (const [k, v] of entries) {
      encodeInto(out, k);
      encodeInto(out, v);
    }
    return;
  }
  throw new Error("Unsupported CBOR value");
}

export function encodeCbor(value: CborValue): Uint8Array {
  const out: number[] = [];
  encodeInto(out, value);
  return new Uint8Array(out);
}

function decodeHalf(bits: number): number {
  const sign = (bits & 0x8000) !== 0 ? -1 : 1;
  const exp = (bits >>> 10) & 0x1f;
  const frac = bits & 0x03ff;
  if (exp === 0) return sign * Math.pow(2, -14) * (frac / 1024);
  if (exp === 31) return frac === 0 ? sign * Infinity : NaN;
  return sign * Math.pow(2, exp - 15) * (1 + frac / 1024);
}

export function decodeCbor(bytes: Uint8Array): CborValue {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let pos = 0;

  function readArg(addl: number): number {
    if (addl < 24) return addl;
    if (addl === 24) return bytes[pos++];
    if (addl === 25) {
      const v = view.getUint16(pos, false);
      pos += 2;
      return v;
    }
    if (addl === 26) {
      const v = view.getUint32(pos, false);
      pos += 4;
      return v;
    }
    if (addl === 27) {
      const hi = view.getUint32(pos, false);
      const lo = view.getUint32(pos + 4, false);
      pos += 8;
      return hi * 0x100000000 + lo;
    }
    throw new Error(`Unsupported CBOR additional info ${addl}`);
  }

  function next(): CborValue {
    if (pos >= bytes.length) throw new Error("Unexpected end of CBOR input");
    const head = bytes[pos++];
    const major = head >>> 5;
    const addl = head & 0x1f;
    switch (major) {
      case 0:
        return readArg(addl);
      case 1:
        return -1 - readArg(addl);
      case 2: {
        const len = readArg(addl);
        const slice = bytes.slice(pos, pos + len);
        pos += len;
        return slice;
      }
      case 3: {
        const len = readArg(addl);
        const text = textDecoder.decode(bytes.subarray(pos, pos + len));
        pos += len;
        return text;
      }
      case 4: {
        const len = readArg(addl);
        const arr: CborValue[] = new Array(len);
        for (let i = 0; i < len; i++) arr[i] = next();
        return arr;
      }
      case 5: {
        const len = readArg(addl);
        const map = new Map<number | string, CborValue>();
        for (let i = 0; i < len; i++) {
          const k = next();
          const v = next();
          if (typeof k === "number" || typeof k === "string") {
            map.set(k, v);
          }
        }
        return map;
      }
      case 6: {
        readArg(addl);
        return next();
      }
      case 7: {
        if (addl === 20) return false;
        if (addl === 21) return true;
        if (addl === 22 || addl === 23) return null;
        if (addl === 25) {
          const half = view.getUint16(pos, false);
          pos += 2;
          return decodeHalf(half);
        }
        if (addl === 26) {
          const v = view.getFloat32(pos, false);
          pos += 4;
          return v;
        }
        if (addl === 27) {
          const v = view.getFloat64(pos, false);
          pos += 8;
          return v;
        }
        throw new Error(`Unsupported CBOR simple value ${addl}`);
      }
      default:
        throw new Error(`Invalid CBOR major type ${major}`);
    }
  }

  return next();
}
