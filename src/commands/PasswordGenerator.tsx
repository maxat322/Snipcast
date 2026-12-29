import {useMemo} from 'react';
import {
  classifyChar,
  evaluatePasswordStrength,
  formatCharCount,
  MAX_PASSWORD_LENGTH,
  MIN_PASSWORD_LENGTH,
  type PasswordOptions,
} from './password';

const OPTION_CHIPS: Array<{key: keyof PasswordOptions; short: string; label: string}> = [
  {key: 'uppercase', short: 'A–Z', label: 'Заглавные буквы'},
  {key: 'lowercase', short: 'a–z', label: 'Строчные буквы'},
  {key: 'digits', short: '0–9', label: 'Цифры'},
  {key: 'symbols', short: '!@#', label: 'Спецсимволы'},
];

// Tabler Icons, IconRefresh (MIT)
function IconRefresh() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      <path d="M20 11a8.1 8.1 0 0 0 -15.5 -2m-.5 -4v4h4" />
      <path d="M4 13a8.1 8.1 0 0 0 15.5 2m.5 4v-4h-4" />
    </svg>
  );
}

export function PasswordGenerator({
  password,
  length,
  options,
  regenCount,
  onStepLength,
  onToggleOption,
  onRegenerate,
}: {
  password: string;
  length: number;
  options: PasswordOptions;
  regenCount: number;
  onStepLength: (delta: number) => void;
  onToggleOption: (key: keyof PasswordOptions) => void;
  onRegenerate: () => void;
}) {
  const strength = useMemo(() => evaluatePasswordStrength(length, options), [length, options]);
  const activeCount = Number(options.uppercase) + Number(options.lowercase) + Number(options.digits) + Number(options.symbols);
  const sizeClass = length <= 14 ? 'is-lg' : length <= 26 ? 'is-md' : 'is-sm';
  const keepFocus = (e: React.MouseEvent) => e.preventDefault();

  return (
    <div className="commands__password" tabIndex={-1} data-tauri-drag-region="false">
      <div className="commands__password-card">
        <div
          className={`commands__password-value ${sizeClass}`}
          data-testid="password-value"
          aria-live="polite"
          aria-label={`Пароль: ${password}`}
        >
          {[...password].map((ch, idx) => (
            <span key={idx} className={`commands__password-char commands__password-char--${classifyChar(ch)}`}>
              {ch}
            </span>
          ))}
        </div>
        <button
          type="button"
          className="commands__password-refresh"
          aria-label="Сгенерировать новый пароль"
          title="Сгенерировать новый (Tab)"
          onMouseDown={keepFocus}
          onClick={onRegenerate}
        >
          <span
            className="commands__password-refresh-icon"
            style={{transform: `rotate(${regenCount * 180}deg)`}}
          >
            <IconRefresh />
          </span>
        </button>
      </div>

      <div className="commands__password-bar">
        <div className="commands__password-meta">
          <div className={`commands__password-meter commands__password-meter--${strength.level}`} aria-hidden="true">
            {[1, 2, 3, 4].map(seg => (
              <span key={seg} className={seg <= strength.segments ? 'is-filled' : ''} />
            ))}
          </div>
          <span className="commands__password-strength" data-testid="password-strength">
            {strength.label}
          </span>
        </div>

        <div className="commands__password-group">
          <span className="commands__password-label">Длина</span>
          <div className="commands__password-stepper" role="group" aria-label={`Длина пароля: ${formatCharCount(length)}`}>
            <button
              type="button"
              className="commands__password-step"
              aria-label="Уменьшить длину"
              title="Уменьшить длину (↓)"
              disabled={length <= MIN_PASSWORD_LENGTH}
              onMouseDown={keepFocus}
              onClick={() => onStepLength(-1)}
            >
              −
            </button>
            <span className="commands__password-length-num" data-testid="password-length">
              {length}
            </span>
            <button
              type="button"
              className="commands__password-step"
              aria-label="Увеличить длину"
              title="Увеличить длину (↑)"
              disabled={length >= MAX_PASSWORD_LENGTH}
              onMouseDown={keepFocus}
              onClick={() => onStepLength(1)}
            >
              +
            </button>
          </div>
        </div>

        <div className="commands__password-chips" role="group" aria-label="Наборы символов">
          {OPTION_CHIPS.map(chip => {
            const active = options[chip.key];
            const locked = active && activeCount <= 1;
            return (
              <button
                key={chip.key}
                type="button"
                role="switch"
                aria-checked={active}
                aria-label={chip.label}
                title={locked ? 'Нужен хотя бы один набор символов' : chip.label}
                disabled={locked}
                className={`palette__group-tab commands__password-chip${active ? ' is-active' : ''}`}
                onMouseDown={keepFocus}
                onClick={() => onToggleOption(chip.key)}
              >
                {chip.short}
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}
