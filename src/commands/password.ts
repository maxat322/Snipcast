export const MIN_PASSWORD_LENGTH = 4;
export const MAX_PASSWORD_LENGTH = 64;
export const DEFAULT_PASSWORD_LENGTH = 8;

export type PasswordOptions = {
  uppercase: boolean;
  lowercase: boolean;
  digits: boolean;
  symbols: boolean;
};

export const DEFAULT_PASSWORD_OPTIONS: PasswordOptions = {
  uppercase: true,
  lowercase: true,
  digits: true,
  symbols: true,
};

const POOLS: Array<[keyof PasswordOptions, string]> = [
  ['uppercase', 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'],
  ['lowercase', 'abcdefghijklmnopqrstuvwxyz'],
  ['digits', '0123456789'],
  ['symbols', '!@#$%^&*-_=+?'],
];

export function clampPasswordLength(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_PASSWORD_LENGTH;
  return Math.max(MIN_PASSWORD_LENGTH, Math.min(MAX_PASSWORD_LENGTH, Math.round(value)));
}

export function normalizePasswordOptions(options?: Partial<PasswordOptions>): PasswordOptions {
  const normalized: PasswordOptions = {
    uppercase: options?.uppercase ?? true,
    lowercase: options?.lowercase ?? true,
    digits: options?.digits ?? true,
    symbols: options?.symbols ?? true,
  };
  if (!normalized.uppercase && !normalized.lowercase && !normalized.digits && !normalized.symbols) {
    return { ...DEFAULT_PASSWORD_OPTIONS };
  }
  return normalized;
}

function randomInt(max: number): number {
  if (max <= 1) return 0;
  const limit = Math.floor(0x100000000 / max) * max;
  const buf = new Uint32Array(1);
  let value = 0;
  do {
    crypto.getRandomValues(buf);
    value = buf[0]!;
  } while (value >= limit);
  return value % max;
}

export function generatePassword(length: number, options?: Partial<PasswordOptions>): string {
  const size = clampPasswordLength(length);
  const opts = normalizePasswordOptions(options);
  const activePools = POOLS.filter(([key]) => opts[key]).map(([, chars]) => chars);
  const combined = activePools.join('');
  const chars: string[] = [];

  // Ensure every selected character class appears at least once when length allows.
  for (const pool of activePools) {
    if (chars.length >= size) break;
    chars.push(pool[randomInt(pool.length)]!);
  }
  while (chars.length < size) {
    chars.push(combined[randomInt(combined.length)]!);
  }

  // Fisher–Yates shuffle with unbiased cryptographic randomness.
  for (let i = chars.length - 1; i > 0; i--) {
    const j = randomInt(i + 1);
    const tmp = chars[i]!;
    chars[i] = chars[j]!;
    chars[j] = tmp;
  }
  return chars.join('');
}

export type PasswordStrength = {
  level: 'weak' | 'fair' | 'strong' | 'very-strong';
  label: string;
  segments: 1 | 2 | 3 | 4;
};

export function evaluatePasswordStrength(length: number, options?: Partial<PasswordOptions>): PasswordStrength {
  const size = clampPasswordLength(length);
  const opts = normalizePasswordOptions(options);
  const alphabetSize = POOLS.reduce((sum, [key, chars]) => sum + (opts[key] ? chars.length : 0), 0);
  const entropy = size * Math.log2(Math.max(2, alphabetSize));
  if (entropy < 36) return { level: 'weak', label: 'Слабый', segments: 1 };
  if (entropy < 56) return { level: 'fair', label: 'Средний', segments: 2 };
  if (entropy < 80) return { level: 'strong', label: 'Надёжный', segments: 3 };
  return { level: 'very-strong', label: 'Очень надёжный', segments: 4 };
}

export function formatCharCount(n: number): string {
  const mod100 = n % 100;
  const mod10 = n % 10;
  if (mod100 >= 11 && mod100 <= 14) return `${n} символов`;
  if (mod10 === 1) return `${n} символ`;
  if (mod10 >= 2 && mod10 <= 4) return `${n} символа`;
  return `${n} символов`;
}

export function classifyChar(ch: string): 'digit' | 'symbol' | 'letter' {
  if (ch >= '0' && ch <= '9') return 'digit';
  if ((ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z')) return 'letter';
  return 'symbol';
}
