// addr.js — address helpers shared by the study view's renderers. Addresses
// travel as lowercase `0x…` strings and are compared/offset as BigInt, never as
// JS numbers (a 64-bit address does not fit a double).

/** Normalize a number, BigInt or hex string to lowercase `0x…`; null if unusable. */
export function addrHex(value) {
  try {
    if (typeof value === 'bigint') return '0x' + value.toString(16);
    if (typeof value === 'number') return Number.isSafeInteger(value) && value >= 0 ? '0x' + value.toString(16) : null;
    if (typeof value === 'string' && /^(0x)?[0-9a-f]+$/i.test(value.trim())) {
      const body = value.trim().replace(/^0x/i, '');
      return '0x' + BigInt('0x' + body).toString(16);
    }
  } catch (_) { /* fall through */ }
  return null;
}

/** `0x11ab` → 4523n (null stays null). */
export function addrBig(hex) {
  return hex == null ? null : BigInt(hex);
}

/** `0x11ab` → `11ab`, `mem:0x200` → `mem:200`. */
export function bare(hex) {
  return hex ? hex.replace(/^([\w.]+:)?0x/, '$1') : '';
}

const PLACE = /^(?:([\w.]+):)?0x([0-9a-f]+)(?:\+(\d+))?$/i;

/**
 * The address units of a program, from the engine's `target`. The page counts
 * bytes, and names a location by its place: `0xADDR` in the code space,
 * `SPACE:0xADDR` in another memory, then `+N` for a byte inside the word
 * there. ADDR counts the memory's own words. Even a program with byte-sized
 * code units can have another memory addressed in words.
 */
export class AddressUnits {
  constructor(target = null) {
    this.code = target?.code_unit_bytes || 1;
    this.spaces = new Map(Object.entries(target?.space_unit_bytes || {}));
    this.words = this.code > 1 || [...this.spaces.values()].some((unit) => unit > 1);
    this.codeSpace = target?.code_space || null;
    this.dataSpace = target?.data_space || null;
  }

  /** The bytes of one address of `space` (null: the code space), or null for a memory the program does not have. */
  bytesOf(space) {
    return space === null ? this.code : this.spaces.get(space) ?? null;
  }

  /** `{space, offset}` of a place, its offset in bytes; null when it is not a place of this program. */
  parse(text) {
    const m = PLACE.exec(String(text ?? '').trim());
    if (!m) return null;
    const space = !m[1] || m[1] === this.codeSpace ? null : m[1];
    const unit = this.bytesOf(space);
    if (unit === null) return null;
    const inside = Number(m[3] || 0);
    return inside < unit ? { space, offset: BigInt(`0x${m[2]}`) * BigInt(unit) + BigInt(inside) } : null;
  }

  /** The place of the byte at `offset` of `space`. */
  format(space, offset) {
    const unit = BigInt(this.bytesOf(space) ?? 1);
    const inside = offset % unit;
    return `${space === null ? '' : `${space}:`}0x${(offset / unit).toString(16)}${inside ? `+${inside}` : ''}`;
  }

  /** The place an engine row gives as `<key>`, `<key>_hex` and `<key>_byte_offset`, in the row's space unless `space` is given. */
  place(row, key = 'address', space = row.space ?? null) {
    const hex = addrHex(row[`${key}_hex`] ?? row[key]);
    if (hex === null) return null;
    const inside = row[`${key}_byte_offset`];
    return `${space === null || space === this.codeSpace ? '' : `${space}:`}${hex}${inside ? `+${inside}` : ''}`;
  }

  /** The byte offset an engine row's code address `key` is at. */
  offset(row, key = 'address') {
    return BigInt(row[`${key}_hex`] ?? row[key]) * BigInt(this.code) + BigInt(row[`${key}_byte_offset`] || 0);
  }

  /**
   * ` → word 0x106` for an instruction whose `text` spells the code address
   * `targets` (hex) has as a byte offset (`call 0x20c`), else ''. The
   * decoder's own spelling stays; the word is the address the page uses.
   */
  wordNote(text, targets) {
    if (this.code === 1) return '';
    const spelled = [...String(text || '').matchAll(/\b0x[0-9a-f]+\b/gi)].map((m) => BigInt(m[0]));
    const hex = (targets || []).find((t) => spelled.includes(BigInt(t) * BigInt(this.code)) && !spelled.includes(BigInt(t)));
    return hex ? ` → word ${hex}` : '';
  }

  /** The bytes a hex row shows: 16, or as many whole words of `space` as fit. */
  rowBytes(space = null) {
    return 16 - 16 % (this.bytesOf(space) ?? 1);
  }
}

/** The units of a byte-addressed program. */
export const BYTES = new AddressUnits();

/** A place without its `+N`: the address of the word holding the byte, as requests take it. */
export function wordOf(place) {
  return place.replace(/\+\d+$/, '');
}

/** A signed offset as `+0x13` / `-0x4` (`minus` picks the sign glyph). */
export function signedHex(delta, minus = '-') {
  const d = BigInt(delta);
  return (d < 0n ? `${minus}0x` + (-d).toString(16) : '+0x' + d.toString(16));
}

/** A stack offset from the stack pointer at entry: `entry−0x14`, `entry+0x0`. */
export function entryOffset(n) {
  return `entry${signedHex(n, '−')}`;
}
