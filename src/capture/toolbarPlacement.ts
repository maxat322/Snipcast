import type { CaptureRect } from "./captureAssist";
import { overlapArea } from "./CaptureShortcuts";
import type { Pt } from "./shapes";

/** row и column — строка и колонка с подписями; column-icons — узкая колонка без подписей, когда сбоку тесно;
 *  compact — строка без подписей внутри области. */
export type ToolbarLayout = "row" | "column" | "column-icons" | "compact";
export type PanelSide = "above" | "below" | "left" | "right";
export type PanelSize = { w: number; h: number };
export type ToolbarSizes = Record<ToolbarLayout, PanelSize>;

export const PANEL_GAP = 8;
const EDGE = 8;
const INSIDE_GAP = 16;
/** На столько может сжаться отступ до области, чтобы панель не меняла вид из-за пары пикселей. */
const FIT_SLACK = 4;
/** Примерный размер настроек. Учитываем его всегда, а не только при выбранном инструменте:
 *  иначе панель переезжала бы под курсором в момент его выбора. */
const OPTIONS_SIZE: PanelSize = { w: 280, h: 178 };
/** Оценка до первого измерения; ни разу не попадает на экран. */
export const TOOLBAR_SIZE_ESTIMATE: ToolbarSizes = {
  row: { w: 832, h: 82 },
  column: { w: 170, h: 468 },
  "column-icons": { w: 94, h: 468 },
  compact: { w: 540, h: 62 },
};

const OPPOSITE: Record<PanelSide, PanelSide> = { above: "below", below: "above", left: "right", right: "left" };
export const isColumn = (layout: ToolbarLayout) => layout === "column" || layout === "column-icons";
const isVertical = (side: PanelSide) => side === "above" || side === "below";
const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(value, Math.max(min, max)));

/** Свободное место между прямоугольником и краем экрана с учётом обоих отступов. */
function roomAround(rect: CaptureRect, bounds: CaptureRect): Record<PanelSide, number> {
  return {
    below: bounds.y + bounds.h - EDGE - (rect.y + rect.h + PANEL_GAP),
    above: rect.y - PANEL_GAP - (bounds.y + EDGE),
    right: bounds.x + bounds.w - EDGE - (rect.x + rect.w + PANEL_GAP),
    left: rect.x - PANEL_GAP - (bounds.x + EDGE),
  };
}

function inBounds(pos: Pt, size: PanelSize, bounds: CaptureRect): Pt {
  return {
    x: clamp(pos.x, bounds.x + EDGE, bounds.x + bounds.w - size.w - EDGE),
    y: clamp(pos.y, bounds.y + EDGE, bounds.y + bounds.h - size.h - EDGE),
  };
}

function beside(rect: CaptureRect, side: PanelSide, size: PanelSize, cross: Pt): Pt {
  if (side === "below") return { x: cross.x, y: rect.y + rect.h + PANEL_GAP };
  if (side === "above") return { x: cross.x, y: rect.y - PANEL_GAP - size.h };
  if (side === "right") return { x: rect.x + rect.w + PANEL_GAP, y: cross.y };
  return { x: rect.x - PANEL_GAP - size.w, y: cross.y };
}

/** Строка снизу или сверху → колонка сбоку → колонка без подписей → строка внутри области.
 *  Следующий вид берём, только если предыдущий не помещается сам. Из мест одного вида
 *  выбираем первое, где настройки не закроют область, иначе — где закроют меньше.
 *  `side` — направление от области, туда же раскрываются настройки. */
export function placeToolbar({ sel, bounds, sizes, release }: {
  sel: CaptureRect; bounds: CaptureRect; sizes: ToolbarSizes; release: Pt | null;
}): { x: number; y: number; layout: ToolbarLayout; side: PanelSide } {
  const room = roomAround(sel, bounds);
  const center = { x: sel.x + sel.w / 2, y: sel.y + sel.h / 2 };
  const anchor = release ?? center;
  const sides: PanelSide[] = anchor.x >= center.x ? ["right", "left"] : ["left", "right"];
  for (const layout of ["row", "column", "column-icons"] as const) {
    const row = layout === "row", size = sizes[layout];
    if (size.h > bounds.h - EDGE * 2) continue;
    const spots = (row ? ["below", "above"] as const : sides)
      .filter(side => room[side] + FIT_SLACK >= (row ? size.h : size.w))
      .flatMap(side => {
        // Колонка встаёт у того конца области, где отпустили мышь.
        const cross = { x: center.x - size.w / 2, y: anchor.y >= center.y ? sel.y + sel.h - size.h : sel.y };
        const pos = inBounds(beside(sel, side, size, cross), size, bounds);
        // Строку можно сдвинуть вбок ровно настолько, чтобы рядом с ней поместились настройки.
        const reserve = OPTIONS_SIZE.w + PANEL_GAP;
        const shifted = row && size.w + reserve <= bounds.w - EDGE * 2
          ? [Math.max(pos.x, bounds.x + EDGE + reserve), Math.min(pos.x, bounds.x + bounds.w - EDGE - reserve - size.w)]
              .sort((a, b) => Math.abs(a - pos.x) - Math.abs(b - pos.x)).slice(0, 1).map(x => ({ x, y: pos.y }))
          : [];
        return [pos, ...shifted].map(at => {
          const options = placeOptions({ bar: { ...at, ...size }, side, size: OPTIONS_SIZE,
            anchor: { x: at.x + size.w / 2, y: at.y + size.h / 2 }, bounds, avoid: sel });
          return { ...at, layout, side, covered: overlapArea({ ...options, ...OPTIONS_SIZE }, sel) };
        });
      });
    if (!spots.length) continue;
    const { covered: _, ...best } = spots.reduce((a, b) => b.covered < a.covered ? b : a);
    return best;
  }
  const left = Math.max(sel.x, bounds.x), right = Math.min(sel.x + sel.w, bounds.x + bounds.w);
  const bottom = Math.min(sel.y + sel.h, bounds.y + bounds.h);
  const size = sizes.compact;
  const middle = right > left ? (left + right) / 2 : bounds.x + bounds.w / 2;
  return { ...inBounds({ x: middle - size.w / 2, y: bottom - size.h - INSIDE_GAP }, size, bounds), layout: "compact", side: "above" };
}

/** Настройки встают напротив своей кнопки с внешней стороны панели, а если там тесно —
 *  сбоку от неё. Панель при этом не двигается. `avoid` — область снимка: из оставшихся
 *  вариантов берём тот, который закроет её меньше. */
export function placeOptions({ bar, side, size, anchor, bounds, avoid }: {
  bar: CaptureRect; side: PanelSide; size: PanelSize; anchor: Pt; bounds: CaptureRect; avoid: CaptureRect | null;
}): Pt {
  const room = roomAround(bar, bounds);
  const row = isVertical(side);
  const need = row ? size.h : size.w;
  const other = OPPOSITE[side];
  const cross = { x: anchor.x - size.w / 2, y: anchor.y - size.h / 2 };
  const keep = room[side] >= need || (room[other] < need && room[side] >= room[other]);
  const facing = inBounds(beside(bar, keep ? side : other, size, cross), size, bounds);
  if (keep || !avoid) return facing;
  // Рядом с торцом панели: вровень с её внешним краем, а если так заденем область — у края экрана.
  const level = { x: side === "right" ? bar.x + bar.w - size.w : bar.x, y: side === "below" ? bar.y + bar.h - size.h : bar.y };
  const outer = { x: side === "right" ? Infinity : -Infinity, y: side === "below" ? Infinity : -Infinity };
  const ends = (row ? ["left", "right"] as const : ["above", "below"] as const)
    .filter(end => room[end] >= (row ? size.w : size.h))
    .flatMap(end => [level, outer].map(at => inBounds(beside(bar, end, size, at), size, bounds)));
  const covered = (pos: Pt) => overlapArea({ ...pos, ...size }, avoid);
  return [...ends, facing].reduce((best, pos) => covered(pos) < covered(best) ? pos : best);
}
