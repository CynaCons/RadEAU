/**
 * TR-027 display filter expressions (SRS_trace_view §2a): the UI's parser
 * and evaluator for the ring. The core has its own
 * (`crates/radeau-engine/src/filter_expr.rs`) for file mode and
 * `trace_query {filter}`; both pass `fixtures/filter-corpus.json` — the same
 * rows match, and a bad expression gives the same message at the same
 * position (characters from 0). Keep the two in step: a change here is a
 * change there and a corpus case.
 *
 * Grammar, loosest first:
 *   expr  := and (("||" | "or") and)*
 *   and   := unary (("&&" | "and") unary)*
 *   unary := ("!" | "not") unary | "(" expr ")" | test
 *   test  := name [op value | "in" "{" value ([","] value)* "}"]
 *   op    := == != < <= > >= eq ne lt le gt ge contains matches
 * A bare protocol name tests the Protocol class; a bare field tests that the
 * row has it. A comparison on a field the row lacks is false (`!=` too).
 * Text comparisons ignore case.
 */

import type { TraceFrame } from "./frameModel";
import {
  DOIP_TY_ALIVE_RES,
  DOIP_TY_DIAG,
  DOIP_TY_DIAG_ACK,
  DOIP_TY_DIAG_NACK,
  DOIP_TY_ROUTING_ACT_REQ,
  DOIP_TY_VEHICLE_ANNOUNCE,
  PROTO_DHCP,
  PROTO_DNS,
  PROTO_DOIP,
  PROTO_HTTP,
  PROTO_LABELS,
  CAN_SV_EXTENDED,
  CAN_TY_ERROR,
  CAN_TY_FLAG_FD,
  CAN_TY_KIND_MASK,
  PROTO_CAN,
  PROTO_LIN,
  rowProtocol,
  PROTO_NTP,
  PROTO_SCTP,
  PROTO_SD,
  PROTO_SNMP,
  PROTO_SOMEIP,
  PROTO_SSDP,
  PROTO_SSH,
  PROTO_TCP,
  PROTO_TFTP,
  PROTO_TLS,
  PROTO_UDP,
  SOMEIP_TY_BASE_MASK,
  SOMEIP_TY_ERROR,
  SOMEIP_TY_NOTIFICATION,
  SOMEIP_TY_OTHER,
  SOMEIP_TY_REQUEST,
  SOMEIP_TY_REQUEST_NO_RETURN,
  SOMEIP_TY_RESPONSE,
} from "./wireCodes";

/** A rejected expression: what is wrong and where (character offset from 0). */
export interface FilterError {
  message: string;
  pos: number;
}

/** The fields a filter reads: a Trace row. */
export type FilterRow = Pick<
  TraceFrame,
  "proto" | "dir" | "length" | "sv" | "m" | "ty" | "se" | "sa" | "da" | "sm" | "vl" | "rc" | "ch" | "name" | "type" | "payload"
>;

export type FilterPredicate = (row: FilterRow) => boolean;

export type ParseResult =
  | { ok: true; test: FilterPredicate; source: string }
  | { ok: false; error: FilterError };

class ParseError extends Error {
  constructor(
    message: string,
    readonly pos: number,
  ) {
    super(message);
  }
}

/** "message at column N" — the core's wording (`trace_query` refusals). */
export function formatFilterError(e: FilterError): string {
  return `${e.message} at column ${e.pos + 1}`;
}

type Field =
  | "proto"
  | "dir"
  | "len"
  | "name"
  | "info"
  | "src"
  | "dst"
  | "addr"
  | "sport"
  | "dport"
  | "port"
  | "vlan"
  | "someip.service"
  | "someip.method"
  | "someip.session"
  | "someip.type"
  | "someip.rc"
  | "doip.type"
  | "doip.sa"
  | "doip.ta"
  | "uds.sid"
  | "uds.nrc"
  | "can.id"
  | "can.channel"
  | "can.fd"
  | "can.dlc"
  | "can.error"
  | "can.name";

type Kind = "num" | "numEnum" | "strEnum" | "text" | "addr";

const KIND: Readonly<Record<Field, Kind>> = {
  proto: "strEnum",
  dir: "strEnum",
  len: "num",
  name: "text",
  info: "text",
  src: "addr",
  dst: "addr",
  addr: "addr",
  sport: "num",
  dport: "num",
  port: "num",
  vlan: "num",
  "someip.service": "num",
  "someip.method": "num",
  "someip.session": "num",
  "someip.type": "numEnum",
  "someip.rc": "num",
  "doip.type": "num",
  "doip.sa": "num",
  "doip.ta": "num",
  "uds.sid": "num",
  "uds.nrc": "num",
  "can.id": "num",
  "can.channel": "num",
  "can.fd": "num",
  "can.dlc": "num",
  "can.error": "num",
  "can.name": "text",
};

function kindOf(f: Field): Kind {
  return KIND[f];
}

const FIELD_NAMES: Readonly<Record<string, Field>> = {
  proto: "proto",
  protocol: "proto",
  dir: "dir",
  direction: "dir",
  len: "len",
  "frame.len": "len",
  name: "name",
  info: "info",
  src: "src",
  "ip.src": "src",
  dst: "dst",
  "ip.dst": "dst",
  addr: "addr",
  "ip.addr": "addr",
  sport: "sport",
  "udp.srcport": "sport",
  "tcp.srcport": "sport",
  dport: "dport",
  "udp.dstport": "dport",
  "tcp.dstport": "dport",
  port: "port",
  "udp.port": "port",
  "tcp.port": "port",
  vlan: "vlan",
  "vlan.id": "vlan",
  "someip.service": "someip.service",
  "someip.serviceid": "someip.service",
  "someip.method": "someip.method",
  "someip.methodid": "someip.method",
  "someip.session": "someip.session",
  "someip.sessionid": "someip.session",
  "someip.type": "someip.type",
  "someip.messagetype": "someip.type",
  "someip.rc": "someip.rc",
  "someip.returncode": "someip.rc",
  "doip.type": "doip.type",
  "doip.payload_type": "doip.type",
  "doip.sa": "doip.sa",
  "doip.source_address": "doip.sa",
  "doip.ta": "doip.ta",
  "doip.target_address": "doip.ta",
  "uds.sid": "uds.sid",
  "uds.nrc": "uds.nrc",
  "can.id": "can.id",
  "can.channel": "can.channel",
  "can.fd": "can.fd",
  canfd: "can.fd",
  "can.dlc": "can.dlc",
  "can.len": "can.dlc",
  "can.error": "can.error",
  "can.name": "can.name",
};

/** `SOME/IP` → `someip`, `gPTP` → `gptp`: how protocol names compare. */
function normalizeProto(s: string): string {
  return s.replace(/[/\- ]/g, "").toLowerCase();
}

const PROTO_BY_NAME = new Map<string, number>(PROTO_LABELS.map((l, i) => [normalizeProto(l), i]));

type Lookup =
  | { kind: "field"; field: Field }
  | { kind: "proto"; proto: number }
  | { kind: "ip" }
  | { kind: "uds" };

function lookup(word: string): Lookup | null {
  const f = FIELD_NAMES[word];
  if (f !== undefined && Object.prototype.hasOwnProperty.call(FIELD_NAMES, word)) return { kind: "field", field: f };
  if (word === "ip") return { kind: "ip" };
  if (word === "uds") return { kind: "uds" };
  const p = PROTO_BY_NAME.get(word);
  return p === undefined ? null : { kind: "proto", proto: p };
}

type Cmp = "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "contains" | "matches";

const WORD_OPS: Readonly<Record<string, Cmp>> = {
  eq: "eq",
  ne: "ne",
  lt: "lt",
  le: "le",
  gt: "gt",
  ge: "ge",
  contains: "contains",
  matches: "matches",
};

const KEYWORDS = new Set(["and", "or", "not", "in", "eq", "ne", "lt", "le", "gt", "ge", "contains", "matches"]);

type Tok =
  | { t: "(" | ")" | "{" | "}" | "," | "not" | "and" | "or" | "end" }
  | { t: "op"; op: Cmp }
  | { t: "word"; w: string }
  | { t: "str"; s: string };

interface Token {
  tok: Tok;
  pos: number;
  text: string;
}

function isWordChar(c: string): boolean {
  return /^[A-Za-z0-9_.:/-]$/.test(c);
}

function lex(chars: readonly string[]): Token[] {
  const out: Token[] = [];
  let i = 0;
  const sym = (t: Token["tok"], text: string, width: number): void => {
    out.push({ tok: t, pos: i, text });
    i += width;
  };
  while (i < chars.length) {
    const c = chars[i]!;
    // Rust's `char::is_whitespace` (Unicode White_Space): not JS `\s`,
    // which adds U+FEFF and lacks U+0085.
    if (/^\p{White_Space}$/u.test(c)) {
      i += 1;
      continue;
    }
    const next = chars[i + 1];
    if (c === "(" || c === ")" || c === "{" || c === "}" || c === ",") sym({ t: c }, c, 1);
    else if (c === "=" && next === "=") sym({ t: "op", op: "eq" }, "==", 2);
    else if (c === "!" && next === "=") sym({ t: "op", op: "ne" }, "!=", 2);
    else if (c === "<" && next === "=") sym({ t: "op", op: "le" }, "<=", 2);
    else if (c === ">" && next === "=") sym({ t: "op", op: "ge" }, ">=", 2);
    else if (c === "<") sym({ t: "op", op: "lt" }, "<", 1);
    else if (c === ">") sym({ t: "op", op: "gt" }, ">", 1);
    else if (c === "!") sym({ t: "not" }, "!", 1);
    else if (c === "&" && next === "&") sym({ t: "and" }, "&&", 2);
    else if (c === "|" && next === "|") sym({ t: "or" }, "||", 2);
    else if (c === "=") throw new ParseError("unexpected '=', use '=='", i);
    else if (c === "&") throw new ParseError("unexpected '&', use '&&'", i);
    else if (c === "|") throw new ParseError("unexpected '|', use '||'", i);
    else if (c === '"') {
      let j = i + 1;
      let s = "";
      for (;;) {
        const ch = chars[j];
        if (ch === undefined) throw new ParseError("unterminated text", i);
        if (ch === '"') break;
        if (ch === "\\" && j + 1 < chars.length) {
          s += chars[j + 1]!;
          j += 2;
        } else {
          s += ch;
          j += 1;
        }
      }
      out.push({ tok: { t: "str", s }, pos: i, text: chars.slice(i, j + 1).join("") });
      i = j + 1;
    } else if (isWordChar(c)) {
      let j = i;
      while (j < chars.length && isWordChar(chars[j]!)) j += 1;
      const text = chars.slice(i, j).join("");
      const lower = text.toLowerCase();
      let tok: Tok;
      if (lower === "and" || lower === "or" || lower === "not") tok = { t: lower };
      else if (Object.prototype.hasOwnProperty.call(WORD_OPS, lower)) tok = { t: "op", op: WORD_OPS[lower]! };
      else tok = { t: "word", w: text };
      out.push({ tok, pos: i, text });
      i = j;
    } else {
      throw new ParseError(`unexpected character '${c}'`, i);
    }
  }
  out.push({ tok: { t: "end" }, pos: chars.length, text: "" });
  return out;
}

type Lit =
  | { k: "num"; n: number }
  | { k: "text"; s: string }
  | { k: "ip"; addr: number; prefix: number }
  | { k: "mac"; mac: number };

const MAX_NUMBER = 0xffff_ffff;

function parseIpv4(w: string): { addr: number; prefix: number } | null {
  let addrPart = w;
  let prefix = 32;
  const slash = w.indexOf("/");
  if (slash >= 0) {
    const p = w.slice(slash + 1);
    if (!/^[0-9]{1,2}$/.test(p)) return null;
    prefix = Number(p);
    if (prefix > 32) return null;
    addrPart = w.slice(0, slash);
  }
  const parts = addrPart.split(".");
  if (parts.length !== 4) return null;
  let v = 0;
  for (const part of parts) {
    if (!/^[0-9]{1,3}$/.test(part)) return null;
    const octet = Number(part);
    if (octet > 255) return null;
    v = v * 256 + octet;
  }
  return { addr: v, prefix };
}

function parseMac(w: string): number | null {
  const parts = w.split(/[:-]/);
  if (parts.length !== 6) return null;
  let v = 0;
  for (const part of parts) {
    if (!/^[0-9a-fA-F]{2}$/.test(part)) return null;
    v = v * 256 + parseInt(part, 16);
  }
  return v;
}

function classifyWord(w: string, pos: number): Lit {
  const lower = w.toLowerCase();
  const number = (n: number): Lit => {
    if (!(n <= MAX_NUMBER)) throw new ParseError("number out of range", pos);
    return { k: "num", n };
  };
  if (/^0x[0-9a-f]+$/.test(lower)) return number(parseInt(lower.slice(2), 16));
  if (/^[0-9]+$/.test(lower)) return number(Number(lower));
  const ip = parseIpv4(lower);
  if (ip !== null) return { k: "ip", ...ip };
  const mac = parseMac(lower);
  if (mac !== null) return { k: "mac", mac };
  if (/^[A-Za-z_][A-Za-z0-9_.-]*$/.test(w)) return { k: "text", s: w };
  throw new ParseError(`invalid value '${w}'`, pos);
}

/** A checked value to compare with. */
type Val =
  | { k: "num"; n: number }
  | { k: "text"; s: string }
  | { k: "proto"; s: string }
  | { k: "ip"; addr: number; mask: number }
  | { k: "mac"; mac: number };

/** Why a `matches` pattern is refused (both parsers, the same words). */
const REGEX_INVALID = "invalid regular expression";
const REGEX_NESTED = "nested repetition in regular expression";
const REGEX_COSTLY = "too many repetitions in regular expression";
/** Open-ended repetitions (`*`, `+`, `{n,}`, `{n,m}` with m > n + 1) per pattern: k overlapping ones cost ~len^(k+1) steps here. */
const REGEX_MAX_OPEN = 2;
/** Repetitions of any kind (`?` and `{n,n+1}` too) per pattern, at most. */
const REGEX_MAX_VARIABLE = 4;
/** Groups deeper than this are refused (the core's engine stops at 250). */
const REGEX_MAX_DEPTH = 32;
/** The sum of the `{n,m}` counts of a pattern, at most. */
const REGEX_MAX_COUNTS = 1000;

class RegexRefusal extends Error {}

const isHex = (c: string | undefined): boolean => c !== undefined && /^[0-9A-Fa-f]$/.test(c);
const isDigit = (c: string | undefined): boolean => c !== undefined && c >= "0" && c <= "9";

/**
 * TR-027: the one regular expression dialect both parsers accept, checked
 * and written out as ECMAScript (`iu`) — a mirror of `portable_regex` in
 * filter_expr.rs, which writes the same pattern for the `regex` crate.
 * Literals, `.` `^` `$` `|`, `(…)` and `(?:…)`, classes with ranges, `\d \w
 * \s` (ASCII; `\D \W \S` outside classes), `\b \B`, `\t \n \r \f \v`, `\xHH`,
 * `\uHHHH`, escaped metacharacters and `* + ? {n} {n,} {n,m}` (optionally
 * lazy); everything else is refused, as is a repeated group that holds a
 * repetition or an alternation (`(a+)+`, `(a|ab)*`) and a pattern with more
 * than two open-ended or four variable repetitions: this engine backtracks
 * and would take exponential or high polynomial time on them, on the UI
 * thread (the ring filter's frame budget).
 */
export function portableRegex(pattern: string): string {
  const chars = Array.from(pattern);
  const fail = (why: string = REGEX_INVALID): never => {
    throw new RegexRefusal(why);
  };
  const hex = (at: number, n: number): number | null => {
    for (let k = at; k < at + n; k++) if (!isHex(chars[k])) return null;
    return parseInt(chars.slice(at, at + n).join(""), 16);
  };
  let i = 0;
  const digits = (): number => {
    const start = i;
    while (isDigit(chars[i])) i += 1;
    if (i === start || i - start > 4) fail();
    return Number(chars.slice(start, i).join(""));
  };
  const code = (cp: number): string => `\\u{${cp.toString(16).toUpperCase()}}`;
  /** An escape that stands for one character (after the `\`): its code point. */
  const charEscape = (inClass: boolean): number => {
    const e = chars[i];
    if (e === undefined) return fail();
    i += 1;
    switch (e) {
      case "t":
        return 0x09;
      case "n":
        return 0x0a;
      case "v":
        return 0x0b;
      case "f":
        return 0x0c;
      case "r":
        return 0x0d;
      case "x": {
        const v = hex(i, 2);
        if (v === null) return fail();
        i += 2;
        return v;
      }
      case "u": {
        const v = hex(i, 4);
        if (v === null || (v >= 0xd800 && v <= 0xdfff)) return fail();
        i += 4;
        return v;
      }
      default:
        if ("\\.^$|?*+()[]{}/".includes(e) || (inClass && e === "-")) return e.codePointAt(0)!;
        return fail();
    }
  };
  const DIGIT = "0-9";
  const WORD = "0-9A-Za-z_";
  const SPACE = "\\t\\n\\x0B\\x0C\\r ";

  let out = "";
  // Per open group: holds a quantifier or '|'.
  const risky: boolean[] = [false];
  let atom = false;
  // The last thing written is a group (true: holding a repetition or alternation).
  let group: boolean | null = null;
  let counts = 0;
  let open = 0;
  let variable = 0;
  while (i < chars.length) {
    const c = chars[i]!;
    i += 1;
    switch (c) {
      case "\\": {
        group = null;
        atom = true;
        const e = chars[i];
        if (e === "d") out += "[0-9]";
        else if (e === "D") out += "[^0-9]";
        else if (e === "w") out += "[0-9A-Za-z_]";
        else if (e === "W") out += "[^0-9A-Za-z_]";
        else if (e === "s") out += `[${SPACE}]`;
        else if (e === "S") out += `[^${SPACE}]`;
        else if (e === "b" || e === "B") {
          out += `\\${e}`;
          atom = false;
        } else {
          out += code(charEscape(false));
          break;
        }
        i += 1;
        break;
      }
      case "[": {
        out += "[";
        if (chars[i] === "^") {
          out += "^";
          i += 1;
        }
        let items = 0;
        for (;;) {
          const k = chars[i];
          if (k === undefined) fail();
          i += 1;
          let single: number;
          if (k === "]" && items > 0) break;
          if (k === "]" || k === "[") fail();
          if ((k === "&" || k === "-" || k === "~") && chars[i] === k) fail();
          if (k === "-" && items > 0 && chars[i] !== "]") fail();
          if (k === "\\") {
            const e = chars[i];
            if (e === "d" || e === "w" || e === "s") {
              i += 1;
              out += e === "d" ? DIGIT : e === "w" ? WORD : SPACE;
              items += 1;
              if (chars[i] === "-" && chars[i + 1] !== "]") fail();
              continue;
            }
            single = charEscape(true);
          } else {
            single = k!.codePointAt(0)!;
          }
          items += 1;
          out += code(single);
          // A range `a-z` (a `-` before `]` is literal).
          if (chars[i] === "-" && chars[i + 1] !== undefined && chars[i + 1] !== "]") {
            i += 1;
            const e = chars[i]!;
            let end: number;
            if (e === "\\") {
              i += 1;
              end = charEscape(true);
            } else if (e === "[" || e === "]") {
              return fail();
            } else if ((e === "-" || e === "&" || e === "~") && chars[i + 1] === e) {
              return fail();
            } else {
              i += 1;
              end = e.codePointAt(0)!;
            }
            if (end < single) fail();
            out += "-" + code(end);
          }
        }
        out += "]";
        atom = true;
        group = null;
        break;
      }
      case "(": {
        if (chars[i] === "?") {
          if (chars[i + 1] !== ":") fail();
          i += 2;
          out += "(?:";
        } else {
          out += "(";
        }
        risky.push(false);
        if (risky.length > REGEX_MAX_DEPTH + 1) fail();
        atom = false;
        group = null;
        break;
      }
      case ")": {
        if (risky.length < 2) fail();
        const r = risky.pop()!;
        risky[risky.length - 1] = risky[risky.length - 1]! || r;
        out += ")";
        atom = true;
        group = r;
        break;
      }
      case "|":
        risky[risky.length - 1] = true;
        out += "|";
        atom = false;
        group = null;
        break;
      case "*":
      case "+":
      case "?":
      case "{": {
        if (!atom) fail();
        let repeats: boolean;
        let openEnded: boolean;
        let varies: boolean;
        if (c === "{") {
          const n = digits();
          let m: number | null = n;
          if (chars[i] === ",") {
            i += 1;
            m = chars[i] === "}" ? null : digits();
          }
          if (chars[i] !== "}" || (m !== null && m < n)) fail();
          i += 1;
          counts += Math.max(m ?? n, n);
          if (counts > REGEX_MAX_COUNTS) fail();
          out += m === n ? `{${n}}` : m === null ? `{${n},}` : `{${n},${m}}`;
          repeats = m === null || m > 1;
          openEnded = m === null || m > n + 1;
          varies = m !== n;
        } else {
          out += c;
          repeats = c !== "?";
          openEnded = c !== "?";
          varies = true;
        }
        if (chars[i] === "?") {
          out += "?";
          i += 1;
        }
        if (repeats && group === true) fail(REGEX_NESTED);
        open += openEnded ? 1 : 0;
        variable += varies ? 1 : 0;
        if (open > REGEX_MAX_OPEN || variable > REGEX_MAX_VARIABLE) fail(REGEX_COSTLY);
        risky[risky.length - 1] = true;
        atom = false;
        group = null;
        break;
      }
      case "}":
      case "]":
        fail();
        break;
      case ".":
        out += ".";
        atom = true;
        group = null;
        break;
      case "^":
      case "$":
        out += c;
        atom = false;
        group = null;
        break;
      default:
        out += code(c.codePointAt(0)!);
        atom = true;
        group = null;
    }
  }
  if (risky.length !== 1) fail();
  return out;
}

/** A `matches` pattern compiled for this engine, or why it is refused. */
function compileRegex(pattern: string): RegExp | string {
  let portable: string;
  try {
    portable = portableRegex(pattern);
  } catch (e) {
    if (e instanceof RegexRefusal) return e.message;
    throw e;
  }
  try {
    return new RegExp(portable, "iu");
  } catch {
    return REGEX_INVALID;
  }
}

function maskOf(prefix: number): number {
  return prefix === 0 ? 0 : (0xffff_ffff << (32 - prefix)) >>> 0;
}

function equalityVal(field: Field, word: string, lit: Lit, pos: number): Val {
  const k = kindOf(field);
  switch (k) {
    case "num":
      if (lit.k === "num") return lit;
      throw new ParseError(`'${word}' compares with numbers`, pos);
    case "numEnum":
      if (lit.k === "num") return lit;
      if (lit.k === "text") return { k: "text", s: lit.s.toLowerCase() };
      throw new ParseError(`'${word}' compares with numbers or names`, pos);
    case "strEnum":
    case "text":
      if (lit.k !== "text") throw new ParseError(`'${word}' compares with text`, pos);
      return field === "proto" ? { k: "proto", s: normalizeProto(lit.s) } : { k: "text", s: lit.s.toLowerCase() };
    case "addr":
      if (lit.k === "ip") {
        const mask = maskOf(lit.prefix);
        return { k: "ip", addr: (lit.addr & mask) >>> 0, mask };
      }
      if (lit.k === "mac") return lit;
      if (lit.k === "text") return { k: "text", s: lit.s.toLowerCase() };
      throw new ParseError(`'${word}' compares with addresses or text`, pos);
  }
}

// --- Row access (mirrors filter_expr.rs) ---------------------------------

const PORT_CLASSES = new Set([
  PROTO_UDP,
  PROTO_TCP,
  PROTO_DHCP,
  PROTO_DNS,
  PROTO_NTP,
  PROTO_SSDP,
  PROTO_HTTP,
  PROTO_TLS,
  PROTO_SSH,
  PROTO_SCTP,
  PROTO_TFTP,
  PROTO_SNMP,
]);

const DOIP_SA_TYPES = new Set([
  DOIP_TY_VEHICLE_ANNOUNCE,
  DOIP_TY_ROUTING_ACT_REQ,
  DOIP_TY_ALIVE_RES,
  DOIP_TY_DIAG,
  DOIP_TY_DIAG_ACK,
  DOIP_TY_DIAG_NACK,
]);
const DOIP_TA_TYPES = new Set([DOIP_TY_DIAG, DOIP_TY_DIAG_ACK, DOIP_TY_DIAG_NACK]);

const SOMEIP_WIRE: Readonly<Record<number, readonly [number, string]>> = {
  [SOMEIP_TY_REQUEST]: [0x00, "request"],
  [SOMEIP_TY_REQUEST_NO_RETURN]: [0x01, "requestnoreturn"],
  [SOMEIP_TY_NOTIFICATION]: [0x02, "notification"],
  [SOMEIP_TY_RESPONSE]: [0x80, "response"],
  [SOMEIP_TY_ERROR]: [0x81, "error"],
};

function someipWire(r: FilterRow): readonly [number, string] | undefined {
  if (r.proto !== PROTO_SOMEIP || r.ty === SOMEIP_TY_OTHER) return undefined;
  return SOMEIP_WIRE[r.ty & SOMEIP_TY_BASE_MASK];
}

function doipPayloadType(ty: number): number | null {
  if (ty >= 0 && ty <= 8) return ty;
  if (ty >= 9 && ty <= 12) return 0x4001 + ty - 9;
  if (ty >= 13 && ty <= 15) return 0x8001 + ty - 13;
  return null;
}

function udsSid(r: FilterRow): number | null {
  return r.proto === PROTO_DOIP && r.ty === DOIP_TY_DIAG && r.se >= 0 ? r.se : null;
}

/** Byte 6 of the payload preview (the NRC of a `7F sid nrc` reply after SA/TA). */
function previewByte6(payload: string): number | null {
  // "10 01 0E 80 7F 22 31 …": byte k starts at 3k.
  if (payload.length < 20) return null;
  const v = parseInt(payload.slice(18, 20), 16);
  return Number.isNaN(v) ? null : v;
}

const NONE: readonly number[] = [];

/** The value of a single-valued integer field, null when the row lacks it. */
function num1(field: Field, r: FilterRow): number | null {
  switch (field) {
    case "len":
      return Number(r.length);
    case "sport":
      return PORT_CLASSES.has(r.proto) ? r.sv : null;
    case "dport":
      return PORT_CLASSES.has(r.proto) ? r.m : null;
    case "vlan":
      return r.vl >= 0 ? r.vl : null;
    case "someip.service":
      return r.proto === PROTO_SOMEIP || r.proto === PROTO_SD ? r.sv : null;
    case "someip.method":
      return r.proto === PROTO_SOMEIP || r.proto === PROTO_SD ? r.m : null;
    case "someip.session":
      return (r.proto === PROTO_SOMEIP || r.proto === PROTO_SD) && r.se >= 0 ? r.se : null;
    case "someip.type":
      return someipWire(r)?.[0] ?? null;
    case "someip.rc":
      // TR-027: the header return code the core carries in the batch `rc` column.
      return (r.proto === PROTO_SOMEIP || r.proto === PROTO_SD) && r.rc >= 0 ? r.rc : null;
    case "doip.type":
      return r.proto === PROTO_DOIP ? doipPayloadType(r.ty) : null;
    case "doip.sa":
      return r.proto === PROTO_DOIP && DOIP_SA_TYPES.has(r.ty) ? r.sv : null;
    case "doip.ta":
      return r.proto === PROTO_DOIP && DOIP_TA_TYPES.has(r.ty) ? r.m : null;
    case "uds.sid":
      return udsSid(r);
    case "uds.nrc":
      return udsSid(r) === 0x7f ? previewByte6(r.payload) : null;
    case "can.id":
      return r.proto === PROTO_CAN ? (r.sv & ~CAN_SV_EXTENDED) * 0x10000 + r.m : null;
    case "can.channel":
      return r.proto === PROTO_CAN ? (r.ch ?? 0) : null;
    case "can.fd":
      return r.proto === PROTO_CAN ? Number((r.ty & CAN_TY_FLAG_FD) !== 0) : null;
    case "can.dlc":
      return r.proto === PROTO_CAN ? Number(r.length) : null;
    case "can.error":
      return r.proto === PROTO_CAN ? Number((r.ty & CAN_TY_KIND_MASK) === CAN_TY_ERROR) : null;
    case "can.name":
    case "port": // two values: see nums / someNum
    case "proto":
    case "dir":
    case "name":
    case "info":
    case "src":
    case "dst":
    case "addr":
      return null;
  }
}

/** Integer values of a field (two for `port`); empty when the row lacks it. */
function nums(field: Field, r: FilterRow): readonly number[] {
  if (field === "port") return PORT_CLASSES.has(r.proto) ? [r.sv, r.m] : NONE;
  const v = num1(field, r);
  return v === null ? NONE : [v];
}

/** True when some integer value of `field` satisfies `pred`. */
function someNum(field: Field, r: FilterRow, pred: (x: number) => boolean): boolean {
  if (field === "port") return PORT_CLASSES.has(r.proto) && (pred(r.sv) || pred(r.m));
  const v = num1(field, r);
  return v !== null && pred(v);
}

function ipv4Text(v: number): string {
  return `${(v >>> 24) & 255}.${(v >>> 16) & 255}.${(v >>> 8) & 255}.${v & 255}`;
}

function macText(v: number): string {
  let out = "";
  for (let n = 5; n >= 0; n -= 1) {
    const byte = Math.floor(v / 2 ** (n * 8)) % 256;
    out += byte.toString(16).padStart(2, "0") + (n > 0 ? ":" : "");
  }
  return out;
}

function srcText(r: FilterRow): string {
  return r.sa !== 0 ? ipv4Text(r.sa >>> 0) : macText(r.sm);
}

function isEthernetRow(r: FilterRow): boolean {
  return r.proto !== PROTO_CAN && r.proto !== PROTO_LIN;
}

function ips(field: Field, r: FilterRow): readonly number[] {
  const out: number[] = [];
  if ((field === "src" || field === "addr") && r.sa !== 0) out.push(r.sa >>> 0);
  if ((field === "dst" || field === "addr") && r.da !== 0) out.push(r.da >>> 0);
  return out;
}

function macs(field: Field, r: FilterRow): readonly number[] {
  if (!isEthernetRow(r)) return NONE;
  return field === "src" || field === "addr" ? [r.sm] : NONE;
}

function texts(field: Field, r: FilterRow): readonly string[] {
  switch (field) {
    case "proto":
      return [rowProtocol(r.proto, r.ty)];
    case "dir":
      return [r.dir];
    case "name":
      return [r.name];
    case "info":
      return [r.type];
    case "can.name":
      return r.proto === PROTO_CAN && r.name !== "" ? [r.name] : [];
    case "src":
      return isEthernetRow(r) ? [srcText(r)] : [];
    case "dst":
      return r.da !== 0 ? [ipv4Text(r.da >>> 0)] : [];
    case "addr":
      if (!isEthernetRow(r)) return [];
      return r.da !== 0 ? [srcText(r), ipv4Text(r.da >>> 0)] : [srcText(r)];
    case "someip.type": {
      const w = someipWire(r);
      return w === undefined ? [] : [w[1]];
    }
    case "len":
    case "sport":
    case "dport":
    case "port":
    case "vlan":
    case "someip.service":
    case "someip.method":
    case "someip.session":
    case "someip.rc":
    case "doip.type":
    case "doip.sa":
    case "doip.ta":
    case "uds.sid":
    case "uds.nrc":
    case "can.id":
    case "can.channel":
    case "can.fd":
    case "can.dlc":
    case "can.error":
      return [];
  }
}

function present(field: Field, r: FilterRow): boolean {
  // CN-012: `can.fd` and `can.error` alone are flags.
  if (field === "can.fd" || field === "can.error") return nums(field, r)[0] === 1;
  const k = kindOf(field);
  return k === "num" || k === "numEnum" ? nums(field, r).length > 0 : texts(field, r).length > 0;
}

function equalsFn(field: Field, v: Val): FilterPredicate {
  switch (v.k) {
    case "num":
      return (r) => someNum(field, r, (x) => x === v.n);
    case "text":
      return (r) => texts(field, r).some((x) => x.toLowerCase() === v.s);
    case "proto":
      return (r) => normalizeProto(rowProtocol(r.proto, r.ty)) === v.s;
    case "ip":
      return (r) => ips(field, r).some((ip) => ((ip & v.mask) >>> 0) === v.addr);
    case "mac":
      return (r) => macs(field, r).includes(v.mac);
  }
}

// --- Parser ---------------------------------------------------------------

/** Longest expression, in characters (the bar holds as many). */
const MAX_EXPR_CHARS = 2000;
/** Deepest `!` / `(` nesting (mirrors filter_expr.rs, whose parser recurses on it). */
const MAX_NESTING = 64;

class Parser {
  private at = 0;
  private depth = 0;
  constructor(private readonly toks: Token[]) {}

  peek(): Token {
    return this.toks[this.at]!;
  }

  bump(): Token {
    const t = this.toks[this.at]!;
    if (this.at + 1 < this.toks.length) this.at += 1;
    return t;
  }

  or(): FilterPredicate {
    let left = this.and();
    while (this.peek().tok.t === "or") {
      this.bump();
      const l = left;
      const right = this.and();
      left = (r) => l(r) || right(r);
    }
    return left;
  }

  and(): FilterPredicate {
    let left = this.unary();
    while (this.peek().tok.t === "and") {
      this.bump();
      const l = left;
      const right = this.unary();
      left = (r) => l(r) && right(r);
    }
    return left;
  }

  unary(): FilterPredicate {
    const t = this.bump();
    if (t.tok.t === "not" || t.tok.t === "(") {
      this.depth += 1;
      if (this.depth > MAX_NESTING) throw new ParseError("expression nested too deeply", t.pos);
    }
    if (t.tok.t === "not") {
      const inner = this.unary();
      this.depth -= 1;
      return (r) => !inner(r);
    }
    if (t.tok.t === "(") {
      const inner = this.or();
      const close = this.peek();
      if (close.tok.t !== ")") throw new ParseError("expected ')'", close.pos);
      this.bump();
      this.depth -= 1;
      return inner;
    }
    if (t.tok.t === "word") return this.test(t.tok.w, t.pos);
    throw new ParseError("expected a field, protocol or '('", t.pos);
  }

  test(word: string, pos: number): FilterPredicate {
    const lower = word.toLowerCase();
    if (KEYWORDS.has(lower)) throw new ParseError("expected a field, protocol or '('", pos);
    const found = lookup(lower);
    if (found === null) throw new ParseError(`unknown field or protocol '${word}'`, pos);
    const next = this.peek();
    const isIn = next.tok.t === "word" && next.tok.w.toLowerCase() === "in";
    const op = next.tok.t === "op" ? next.tok.op : null;
    if (found.kind !== "field") {
      if (op !== null || isIn) throw new ParseError(`'${word}' takes no comparison`, next.pos);
      if (found.kind === "proto") {
        const p = found.proto;
        return (r) => r.proto === p;
      }
      if (found.kind === "ip") return (r) => r.sa !== 0;
      return (r) => udsSid(r) !== null;
    }
    const field = found.field;
    if (isIn) {
      this.bump();
      return this.set(field, word);
    }
    if (op === null) return (r) => present(field, r);
    this.bump();
    const v = this.bump();
    let lit: Lit;
    if (v.tok.t === "str") lit = { k: "text", s: v.tok.s };
    else if (v.tok.t === "word") lit = classifyWord(v.tok.w, v.pos);
    else throw new ParseError(`expected a value after '${next.text}'`, v.pos);
    return this.check(field, word, op, next, lit, v.pos);
  }

  set(field: Field, word: string): FilterPredicate {
    const open = this.bump();
    if (open.tok.t !== "{") throw new ParseError("expected '{' after 'in'", open.pos);
    const tests: FilterPredicate[] = [];
    for (;;) {
      const t = this.bump();
      let lit: Lit;
      if (t.tok.t === "}") {
        if (tests.length === 0) throw new ParseError("empty set", t.pos);
        break;
      }
      if (t.tok.t === "," && tests.length > 0) continue;
      if (t.tok.t === "str") lit = { k: "text", s: t.tok.s };
      else if (t.tok.t === "word") lit = classifyWord(t.tok.w, t.pos);
      else if (t.tok.t === "end") throw new ParseError("expected '}'", t.pos);
      else throw new ParseError("expected a value or '}'", t.pos);
      tests.push(equalsFn(field, equalityVal(field, word, lit, t.pos)));
    }
    return (r) => tests.some((f) => f(r));
  }

  check(field: Field, word: string, op: Cmp, opTok: Token, lit: Lit, vpos: number): FilterPredicate {
    const k = kindOf(field);
    const opText = opTok.text;
    switch (op) {
      case "eq":
        return equalsFn(field, equalityVal(field, word, lit, vpos));
      case "ne": {
        const eq = equalsFn(field, equalityVal(field, word, lit, vpos));
        return (r) => present(field, r) && !eq(r);
      }
      case "lt":
      case "le":
      case "gt":
      case "ge": {
        const cmp =
          op === "lt"
            ? (x: number, y: number) => x < y
            : op === "le"
              ? (x: number, y: number) => x <= y
              : op === "gt"
                ? (x: number, y: number) => x > y
                : (x: number, y: number) => x >= y;
        if (k === "num" || k === "numEnum") {
          if (lit.k !== "num") throw new ParseError(`'${opText}' needs a number`, vpos);
          const n = lit.n;
          return (r) => someNum(field, r, (x) => cmp(x, n));
        }
        if (k === "addr") {
          if (lit.k !== "ip" || lit.prefix !== 32) throw new ParseError(`'${opText}' needs a single IPv4 address`, vpos);
          const a = lit.addr;
          return (r) => ips(field, r).some((x) => cmp(x, a));
        }
        throw new ParseError(`'${opText}' does not apply to '${word}'`, opTok.pos);
      }
      case "contains":
      case "matches": {
        if (k === "num") throw new ParseError(`'${opText}' does not apply to '${word}'`, opTok.pos);
        if (lit.k !== "text") throw new ParseError(`'${opText}' needs text`, vpos);
        if (op === "contains") {
          const needle = lit.s.toLowerCase();
          return (r) => texts(field, r).some((x) => x.toLowerCase().includes(needle));
        }
        const re = compileRegex(lit.s);
        if (typeof re === "string") throw new ParseError(re, vpos);
        return (r) => texts(field, r).some((x) => re.test(x));
      }
    }
  }
}

/** Parses `source` into a row test, or names what is wrong and where. */
export function parseFilterExpr(source: string): ParseResult {
  try {
    const chars = Array.from(source);
    if (chars.length > MAX_EXPR_CHARS)
      throw new ParseError(`expression longer than ${MAX_EXPR_CHARS} characters`, MAX_EXPR_CHARS);
    const toks = lex(chars);
    const p = new Parser(toks);
    const test = p.or();
    const rest = p.peek();
    if (rest.tok.t !== "end") throw new ParseError(`unexpected '${rest.text}'`, rest.pos);
    return { ok: true, test, source };
  } catch (e) {
    if (e instanceof ParseError) return { ok: false, error: { message: e.message, pos: e.pos } };
    throw e;
  }
}

let cachedSource: string | null = null;
let cachedTest: FilterPredicate | null = null;

/**
 * The row test of an applied expression, compiled once per source (the
 * filter stage calls it per row). An invalid source matches every row:
 * only valid expressions are ever applied (TR-027).
 */
export function compiledFilterExpr(source: string): FilterPredicate {
  if (source === cachedSource && cachedTest !== null) return cachedTest;
  const parsed = parseFilterExpr(source);
  cachedSource = source;
  cachedTest = parsed.ok ? parsed.test : () => true;
  return cachedTest;
}
