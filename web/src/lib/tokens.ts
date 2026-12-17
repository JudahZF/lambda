/**
 * Canonical Quanta interface tokens (1:1 parity with sp-ui::design::tokens & lambda-ui::theme).
 * Every colour used by Canvas renderers and WCAG verification tests resolves through this table.
 */
export const TOKENS = {
  base: "#0A0A0A",
  surface: "#111111",
  text: "#F5F5F5",
  dim: "#818181",
  faint: "#4D4D4D",
  hairline: "#232323",
  segmentOff: "#262626",
  hoverFill: "#1A1A1A",
  accent: "#346BF1",
  accentText: "#FFFFFF",
  success: "#10B981",
  warn: "#FE9A00",
  warnTint: "#312108",
  fault: "#FB414A",
  faultTint: "#301214",
  info: "#3B82F6",
  infoTint: "#111C2D",
} as const;

export type TokenName = keyof typeof TOKENS;

/** 8 calibrated EQ band colours for interactive parametric EQ nodes & curves. */
export const EQ_BAND_COLORS = [
  "#60A5FA", // HPF / Low cut
  "#34D399", // Low shelf
  "#FBBF24", // Low-mid 1
  "#F472B6", // Mid 1
  "#A78BFA", // Mid 2
  "#38BDF8", // High-mid
  "#FB923C", // High shelf
  "#F87171", // LPF / High cut
] as const;

/** Strip scribble colours (matches lambda-model::Colour). */
export const STRIP_COLORS: Record<string, { bar: string; tint: string; label: string }> = {
  slate: { bar: "#64748B", tint: "#141820", label: "Slate" },
  blue: { bar: "#346BF1", tint: "#101A33", label: "Blue" },
  cyan: { bar: "#06B6D4", tint: "#0B2026", label: "Cyan" },
  emerald: { bar: "#10B981", tint: "#0B241B", label: "Emerald" },
  amber: { bar: "#FE9A00", tint: "#312108", label: "Amber" },
  rose: { bar: "#FB414A", tint: "#301214", label: "Crimson" },
  violet: { bar: "#8B5CF6", tint: "#1F1536", label: "Violet" },
  pink: { bar: "#EC4899", tint: "#2E1222", label: "Magenta" },
};

/** Fixed layout constants in rem-equivalent base pixels (at 100% scale = 1920x1080). */
export const LAYOUT = {
  TOP_BAR: 64,
  SOFT_KEY_BAR: 64,
  NAME_BAR: 84,
  LAYER_RAIL: 96,
  MIN_COLUMN: 108,
  PINNED_COLUMN: 132,
  CONTROL: 52,
  ROW: 48,
  TARGET: 48,
  FADER_MIN_SHARE: 0.4,
  CLIP_THRESHOLD_DB: -0.1,
  METER_FAULT_DB: -3.0,
} as const;

export const DISPLAY_SCALES = [0.85, 1.0, 1.2, 1.5, 2.0] as const;
export type DisplayScale = (typeof DISPLAY_SCALES)[number];

/** Contract: only scales leaving at least 1920 layout px of width are selectable. */
export function scaleFits(scale: DisplayScale, windowWidth: number): boolean {
  if (scale <= 1.0) return true;
  return windowWidth / scale >= 1920;
}

/** WCAG 2.1 relative luminance & contrast ratio (replaces sp-ui / lambda-ui theme contrast tests). */
export function hexToRgb(hex: string): [number, number, number] {
  const clean = hex.replace("#", "");
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

function linearSrgb(channel: number): number {
  const srgb = channel / 255;
  return srgb <= 0.04045 ? srgb / 12.92 : Math.pow((srgb + 0.055) / 1.055, 2.4);
}

export function relativeLuminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex);
  return 0.2126 * linearSrgb(r) + 0.7152 * linearSrgb(g) + 0.0722 * linearSrgb(b);
}

export function contrastRatio(hexA: string, hexB: string): number {
  const a = relativeLuminance(hexA);
  const b = relativeLuminance(hexB);
  const lighter = Math.max(a, b);
  const darker = Math.min(a, b);
  return (lighter + 0.05) / (darker + 0.05);
}

/** Standard console fader taper: 0.0 (-inf) .. 0.75 (0 dB) .. 1.0 (+10 dB). */
export function faderDbToPos(db: number): number {
  if (!Number.isFinite(db) || db <= -90) return 0;
  if (db >= 10) return 1;
  if (db >= 0) return 0.75 + (db / 10) * 0.25;
  if (db >= -10) return 0.56 + ((db + 10) / 10) * 0.19;
  if (db >= -20) return 0.4 + ((db + 20) / 10) * 0.16;
  if (db >= -40) return 0.2 + ((db + 40) / 20) * 0.2;
  if (db >= -60) return 0.08 + ((db + 60) / 20) * 0.12;
  return ((db + 90) / 30) * 0.08;
}

export function faderPosToDb(pos: number): number {
  const p = Math.max(0, Math.min(1, pos));
  if (p <= 0.002) return -Infinity;
  if (p >= 0.75) return ((p - 0.75) / 0.25) * 10;
  if (p >= 0.56) return -10 + ((p - 0.56) / 0.19) * 10;
  if (p >= 0.4) return -20 + ((p - 0.4) / 0.16) * 10;
  if (p >= 0.2) return -40 + ((p - 0.2) / 0.2) * 20;
  if (p >= 0.08) return -60 + ((p - 0.08) / 0.12) * 20;
  return -90 + (p / 0.08) * 30;
}

export function formatDb(db: number): string {
  if (!Number.isFinite(db) || db <= -90) return "-∞";
  const rounded = Math.round(db * 10) / 10;
  if (Math.abs(rounded) < 0.05) return "0.0";
  return `${rounded > 0 ? "+" : ""}${rounded.toFixed(1)}`;
}

export function formatPan(pan: number): string {
  const pct = Math.round(pan * 100);
  if (pct === 0) return "C";
  return pct < 0 ? `L${Math.abs(pct)}` : `R${pct}`;
}

/** Parse typed console values strictly ("read as meant or not at all", ui-design.md §2.2). */
export function parseTypedValue(
  raw: string,
  unit: "dB" | "Hz" | "ms" | "pan" | "%" | "Q" | ":1"
): number | null {
  const s = raw.trim();
  if (!s || s.includes(",")) return null;
  if (unit === "dB" && (s === "-inf" || s === "-∞" || s.toLowerCase() === "off")) {
    return -Infinity;
  }
  if (unit === "pan") {
    const up = s.toUpperCase();
    if (up === "C" || up === "0") return 0;
    const m1 = /^([LR])\s*(\d+(?:\.\d+)?)$/.exec(up);
    const m2 = /^(\d+(?:\.\d+)?)\s*([LR])$/.exec(up);
    if (m1) {
      const v = Number(m1[2]);
      if (v > 100) return null;
      return (m1[1] === "L" ? -1 : 1) * (v / 100);
    }
    if (m2) {
      const v = Number(m2[1]);
      if (v > 100) return null;
      return (m2[2] === "L" ? -1 : 1) * (v / 100);
    }
    return null;
  }
  if (unit === "Hz") {
    // Support 1k2, 2k, 2.5 kHz, 800 Hz, 800
    const kShorthand = /^(\d+)[kK](\d+)$/.exec(s);
    if (kShorthand) return Number(`${kShorthand[1]}.${kShorthand[2]}`) * 1000;
    const m = /^([+-]?\d+(?:\.\d+)?)\s*(k|khz|hz)?$/i.exec(s);
    if (!m) return null;
    const val = Number(m[1]);
    const suffix = (m[2] ?? "").toLowerCase();
    return suffix.startsWith("k") ? val * 1000 : val;
  }
  const unitPattern =
    unit === "dB" ? /^([+-]?\d+(?:\.\d+)?)\s*(db)?$/i :
    unit === "ms" ? /^([+-]?\d+(?:\.\d+)?)\s*(ms)?$/i :
    unit === ":1" ? /^(\d+(?:\.\d+)?)\s*(:1)?$/ :
    unit === "Q" ? /^([+-]?\d+(?:\.\d+)?)\s*(q)?$/i :
    /^([+-]?\d+(?:\.\d+)?)\s*(%)?$/i;
  const m = unitPattern.exec(s);
  if (!m) return null;
  const n = Number(m[1]);
  return Number.isFinite(n) ? n : null;
}

/** Deterministic mixer bank pagination calculator (ui-design.md §4). */
export function computeMixerLayout(params: {
  availableWidth: number;
  layerSize: 8 | 12 | 16;
  pinnedCount: number;
}): {
  pinnedVisible: number;
  columnsPerPage: number;
  pageCount: number;
  columnWidth: number;
} {
  const { availableWidth, layerSize, pinnedCount } = params;
  const railW = LAYOUT.LAYER_RAIL;
  const gap = 4;
  const dividerW = 10;
  const pinnedTotal = pinnedCount * LAYOUT.PINNED_COLUMN + Math.max(0, pinnedCount - 1) * gap + dividerW;
  const roomForBank = availableWidth - railW - pinnedTotal - 8;

  const maxFitting = Math.max(1, Math.floor((roomForBank + gap) / (LAYOUT.MIN_COLUMN + gap)));
  if (maxFitting >= layerSize) {
    const colW = Math.floor((roomForBank - gap * (layerSize - 1)) / layerSize);
    return {
      pinnedVisible: pinnedCount,
      columnsPerPage: layerSize,
      pageCount: 1,
      columnWidth: Math.max(LAYOUT.MIN_COLUMN, colW),
    };
  }
  // Equal page splits (e.g. 16 cols fitting 12 -> 2 pages of 8)
  const pageCount = Math.ceil(layerSize / maxFitting);
  const columnsPerPage = Math.ceil(layerSize / pageCount);
  const colW = Math.floor((roomForBank - gap * (columnsPerPage - 1)) / columnsPerPage);
  return {
    pinnedVisible: pinnedCount,
    columnsPerPage,
    pageCount,
    columnWidth: Math.max(LAYOUT.MIN_COLUMN, colW),
  };
}
