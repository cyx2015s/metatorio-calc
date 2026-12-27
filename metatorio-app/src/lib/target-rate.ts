import type { TimeScale } from "./runtime/types";

type Token =
  | { type: "num"; value: number }
  | { type: "op"; op: "+" | "-" | "*" | "/" | "(" | ")" };

const SUFFIX_MULTIPLIERS: Record<string, number> = {
  p: 1e-12,
  P: 1e15,
  "μ": 1e-6,
  u: 1e-6,
  k: 1e3,
  K: 1e3,
  m: 1e6,
  M: 1e6,
  g: 1e9,
  G: 1e9,
  t: 1e12,
  T: 1e12,
  E: 1e18,
  z: 1e21,
  Z: 1e21,
  y: 1e24,
  Y: 1e24,
  r: 1e27,
  R: 1e27,
  q: 1e30,
  Q: 1e30,
};

/** 安全四则算式解析器（禁止 eval / new Function），支持 + - * /、括号与 k/M 等单位后缀。 */
export function parseTargetExpression(raw: string, allowWatt = false): number | null {
  const text = raw.trim();
  if (!text || text.length > 512) return null;

  const tokens: Token[] = [];
  let pos = 0;

  while (pos < text.length) {
    const ch = text[pos];
    if (/\s/.test(ch)) {
      pos += 1;
      continue;
    }
    if (ch === "+" || ch === "-" || ch === "*" || ch === "/" || ch === "(" || ch === ")") {
      tokens.push({ type: "op", op: ch });
      pos += 1;
      continue;
    }

    const slice = text.slice(pos);
    const numMatch = /^(\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?/.exec(slice);
    if (!numMatch) return null;

    const baseValue = Number(numMatch[0]);
    if (!Number.isFinite(baseValue) || (baseValue === 0 && /[1-9]/.test(numMatch[1]))) return null;
    pos += numMatch[0].length;

    while (pos < text.length && /\s/.test(text[pos])) pos += 1;

    let multiplier = 1;
    if (pos < text.length && text[pos] in SUFFIX_MULTIPLIERS) {
      multiplier = SUFFIX_MULTIPLIERS[text[pos]];
      pos += 1;
      while (pos < text.length && /\s/.test(text[pos])) pos += 1;
    }

    if (allowWatt && pos < text.length && (text[pos] === "W" || text[pos] === "w")) {
      pos += 1;
    }

    if (pos < text.length && /[a-zA-Z_]/.test(text[pos])) return null;

    const scaled = baseValue * multiplier;
    if (!Number.isFinite(scaled) || (scaled === 0 && baseValue !== 0)) return null;
    tokens.push({ type: "num", value: scaled });
  }

  if (tokens.length === 0) return null;
  let cursor = 0;

  function parseExpr(): number | null {
    let left = parseTerm();
    if (left === null) return null;
    while (cursor < tokens.length) {
      const tok = tokens[cursor];
      if (tok.type === "op" && (tok.op === "+" || tok.op === "-")) {
        cursor += 1;
        const right = parseTerm();
        if (right === null) return null;
        left = tok.op === "+" ? left + right : left - right;
        if (!Number.isFinite(left)) return null;
      } else {
        break;
      }
    }
    return left;
  }

  function parseTerm(): number | null {
    let left = parseUnary();
    if (left === null) return null;
    while (cursor < tokens.length) {
      const tok = tokens[cursor];
      if (tok.type === "op" && (tok.op === "*" || tok.op === "/")) {
        cursor += 1;
        const right = parseUnary();
        if (right === null) return null;
        const next: number = tok.op === "/" ? left / right : left * right;
        if (!Number.isFinite(next) || (next === 0 && left !== 0 && right !== 0)) return null;
        left = next;
      } else {
        break;
      }
    }
    return left;
  }

  function parseUnary(): number | null {
    const tok = tokens[cursor];
    if (tok?.type === "op" && (tok.op === "+" || tok.op === "-")) {
      cursor += 1;
      const inner = parseUnary();
      if (inner === null) return null;
      return tok.op === "-" ? -inner : inner;
    }
    return parsePrimary();
  }

  function parsePrimary(): number | null {
    const tok = tokens[cursor];
    if (!tok) return null;
    if (tok.type === "num") {
      cursor += 1;
      return tok.value;
    }
    if (tok.type === "op" && tok.op === "(") {
      cursor += 1;
      const inner = parseExpr();
      if (inner === null) return null;
      const close = tokens[cursor];
      if (!close || close.type !== "op" || close.op !== ")") return null;
      cursor += 1;
      return inner;
    }
    return null;
  }

  const result = parseExpr();
  if (result === null || cursor !== tokens.length || !Number.isFinite(result)) return null;
  return result;
}

export function rateUnit(scale: TimeScale) {
  return scale === "hours" ? "/h" : scale === "minutes" ? "/min" : "/s";
}

export function rateFactor(scale: TimeScale) {
  return scale === "hours" ? 3600 : scale === "minutes" ? 60 : 1;
}

/** 可在整个算式末尾注明时间单位。无后缀时按项目刻度，功率始终按瓦。 */
export function parseTargetRate(raw: string, scale: TimeScale, energy: boolean): number | null {
  if (energy) return parseTargetExpression(raw, true);
  const suffix = /\/\s*(min|m|h|s)\s*$/i.exec(raw);
  const value = parseTargetExpression(suffix ? raw.slice(0, suffix.index) : raw);
  if (value === null) return null;
  const unit = suffix?.[1].toLowerCase();
  const rate = value / rateFactor(!unit ? scale : unit === "s" ? "seconds" : unit === "h" ? "hours" : "minutes");
  return rate === 0 && value !== 0 ? null : rate;
}
