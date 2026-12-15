import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";

export const AI_FALLBACK_COUNT = 3;

export type AiFallbackSlot = {
  id: string;
  value: string;
};

export function normalizeAiFallbackModels(raw: readonly string[] | undefined | null): string[] {
  return Array.from({ length: AI_FALLBACK_COUNT }, (_, i) => raw?.[i] ?? "");
}

export function makeAiFallbackSlots(raw: readonly string[] | undefined | null): AiFallbackSlot[] {
  return normalizeAiFallbackModels(raw).map((value, i) => ({
    id: `ai-fallback-${i}`,
    value,
  }));
}

export function reorderList<T>(items: readonly T[], from: number, to: number): T[] {
  if (from === to || from < 0 || to < 0 || from >= items.length || to >= items.length) {
    return [...items];
  }
  const next = [...items];
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  return next;
}

function rubberband(overshoot: number, dimension: number, constant = 0.45): number {
  return (overshoot * dimension * constant) / (dimension + constant * Math.abs(overshoot));
}

function GripIcon() {
  return (
    <svg width="14" height="16" viewBox="0 0 14 16" fill="currentColor" aria-hidden>
      <circle cx="4.5" cy="3.5" r="1.35" />
      <circle cx="9.5" cy="3.5" r="1.35" />
      <circle cx="4.5" cy="8" r="1.35" />
      <circle cx="9.5" cy="8" r="1.35" />
      <circle cx="4.5" cy="12.5" r="1.35" />
      <circle cx="9.5" cy="12.5" r="1.35" />
    </svg>
  );
}

type DragState = {
  from: number;
  to: number;
  pointerId: number;
  startY: number;
  offsetY: number;
  step: number;
};

export function AiFallbackModels({
  slots,
  onChange,
  onReorder,
  onBlur,
}: {
  slots: AiFallbackSlot[];
  onChange: (index: number, value: string) => void;
  onReorder: (fromIndex: number, toIndex: number) => void;
  onBlur: () => void;
}) {
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  const handleRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const dragRef = useRef<DragState | null>(null);
  const [drag, setDrag] = useState<DragState | null>(null);

  const cancelDrag = () => {
    dragRef.current = null;
    setDrag(null);
  };

  useEffect(() => {
    if (!drag) return;
    const onBlurWin = () => cancelDrag();
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.code === "Escape" && dragRef.current) {
        e.preventDefault();
        cancelDrag();
      }
    };
    window.addEventListener("blur", onBlurWin);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("blur", onBlurWin);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [drag]);

  const onHandlePointerDown = (index: number, e: ReactPointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const rects = slots.map((_, i) => rowRefs.current[i]?.getBoundingClientRect() ?? null);
    const cur = rects[index];
    let step = (cur?.height ?? 40) + 8;
    if (rects[0] && rects[1]) {
      const measured = rects[1].top - rects[0].top;
      if (measured > 0) step = measured;
    }
    const next: DragState = {
      from: index,
      to: index,
      pointerId: e.pointerId,
      startY: e.clientY,
      offsetY: 0,
      step,
    };
    dragRef.current = next;
    setDrag(next);
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      /* synthetic pointer events in tests may not support capture */
    }
  };

  const onHandlePointerMove = (e: ReactPointerEvent<HTMLButtonElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    const raw = e.clientY - d.startY;
    const minDelta = -d.from * d.step;
    const maxDelta = (slots.length - 1 - d.from) * d.step;
    let offsetY = raw;
    if (raw < minDelta) {
      offsetY = minDelta + rubberband(raw - minDelta, d.step);
    } else if (raw > maxDelta) {
      offsetY = maxDelta + rubberband(raw - maxDelta, d.step);
    }
    const clamped = Math.max(minDelta, Math.min(maxDelta, raw));
    const deltaSlots = Math.round(clamped / d.step);
    const to = Math.max(0, Math.min(slots.length - 1, d.from + deltaSlots));
    const updated: DragState = { ...d, offsetY, to };
    dragRef.current = updated;
    setDrag(updated);
  };

  const finishDrag = (e: ReactPointerEvent<HTMLButtonElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch {
      /* ignore */
    }
    const { from, to } = d;
    dragRef.current = null;
    setDrag(null);
    if (from !== to) {
      onReorder(from, to);
    }
  };

  const onHandleKeyDown = (index: number, e: ReactKeyboardEvent<HTMLButtonElement>) => {
    if (e.key === "ArrowUp" && index > 0) {
      e.preventDefault();
      const target = index - 1;
      onReorder(index, target);
      window.requestAnimationFrame(() => handleRefs.current[target]?.focus());
    } else if (e.key === "ArrowDown" && index < slots.length - 1) {
      e.preventDefault();
      const target = index + 1;
      onReorder(index, target);
      window.requestAnimationFrame(() => handleRefs.current[target]?.focus());
    }
  };

  return (
    <div
      className={`settings__ai-fallbacks${drag ? " is-dragging" : ""}`}
      role="list"
      aria-label="Запасные модели ИИ в порядке приоритета"
    >
      {slots.map((slot, index) => {
        let shiftY = 0;
        let visualIndex = index;
        const isDragged = drag?.from === index;
        if (drag) {
          if (isDragged) {
            shiftY = drag.offsetY;
            visualIndex = drag.to;
          } else if (drag.from < drag.to && index > drag.from && index <= drag.to) {
            shiftY = -drag.step;
            visualIndex = index - 1;
          } else if (drag.from > drag.to && index >= drag.to && index < drag.from) {
            shiftY = drag.step;
            visualIndex = index + 1;
          }
        }
        const rowStyle: CSSProperties | undefined = drag
          ? {
              transform: `translate3d(0, ${shiftY}px, 0)${isDragged ? " scale(1.008)" : ""}`,
            }
          : undefined;

        return (
          <div
            key={slot.id}
            ref={(el) => {
              rowRefs.current[index] = el;
            }}
            role="listitem"
            data-fallback-index={index}
            className={`settings__ai-fallback-row${isDragged ? " is-dragging" : ""}`}
            style={rowStyle}
          >
            <button
              ref={(el) => {
                handleRefs.current[index] = el;
              }}
              type="button"
              className="settings__ai-fallback-handle"
              aria-label={`Изменить приоритет запасной модели ${index + 1}`}
              title="Потяните за ручку или нажмите ↑ / ↓, чтобы изменить приоритет"
              onPointerDown={(e) => onHandlePointerDown(index, e)}
              onPointerMove={onHandlePointerMove}
              onPointerUp={finishDrag}
              onPointerCancel={cancelDrag}
              onKeyDown={(e) => onHandleKeyDown(index, e)}
            >
              <GripIcon />
            </button>
            <span className="settings__ai-fallback-order" aria-hidden>
              {visualIndex + 1}
            </span>
            <input
              type="text"
              value={slot.value}
              onChange={(e) => onChange(index, e.target.value)}
              onBlur={onBlur}
              placeholder={`Запасная модель ${index + 1} (необязательно)`}
              spellCheck={false}
              aria-label={`Запасная модель ${index + 1}`}
            />
          </div>
        );
      })}
    </div>
  );
}
