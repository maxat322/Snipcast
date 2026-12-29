import { memo, useLayoutEffect, useRef, type RefObject } from "react";
import { monitorRect, type ScreenMonitor } from "./captureAssist";
import type { Pt, ShapeKind } from "./shapes";

export type Rect={x:number;y:number;w:number;h:number};
export type HintPlacementInput={
  positions:Pt[];
  size:{w:number;h:number};
  current:number;
  cursor:Pt|null;
  selection:Rect|null;
  panels:Rect[];
};
type Geometry={x:number;y:number;width:number;height:number;monitors?:ScreenMonitor[]};
export type HintMotion={move:((point:Pt|null)=>void)|null};
type Props={actionKeys?:{save:string;pin:string;copy:string};info:Geometry|null;viewport:{w:number;h:number};session:number;
  cursor:RefObject<Pt|null>;selection:RefObject<Rect|null>;motion:RefObject<HintMotion>;selected:boolean;
  gesture?:string;editing:boolean;selectedShape:boolean;tool:ShapeKind|null;mode:"element"|"window";
  cursorAvailable:boolean;cursorEnabled:boolean;panelsHidden:boolean};

const CURSOR_PAD=12;
const HOME_CURSOR_RETURN_PAD=16;
const PANEL_PAD=8;
const SELECTION_PAD=8;
const AREA_HYSTERESIS=0.75;

function expand(r:Rect,pad:number):Rect {
  return {x:r.x-pad,y:r.y-pad,w:r.w+pad*2,h:r.h+pad*2};
}

export function overlapArea(a:Rect,b:Rect):number {
  const x=Math.min(a.x+a.w,b.x+b.w)-Math.max(a.x,b.x);
  const y=Math.min(a.y+a.h,b.y+b.h)-Math.max(a.y,b.y);
  return x>0&&y>0?x*y:0;
}

function pointInRect(pt:Pt,r:Rect,pad:number):boolean {
  return pt.x>=r.x-pad&&pt.x<=r.x+r.w+pad&&pt.y>=r.y-pad&&pt.y<=r.y+r.h+pad;
}

export function chooseHintCorner({positions,size,current,cursor,selection,panels}:HintPlacementInput):number {
  if(positions.length===0)return 0;
  const paddedPanels=panels.filter(r=>r.w>0&&r.h>0).map(r=>expand(r,PANEL_PAD));
  const paddedSelection=selection&&selection.w>0&&selection.h>0?expand(selection,SELECTION_PAD):null;
  const reference:Pt|null=cursor??(selection&&selection.w>0&&selection.h>0
    ?{x:selection.x+selection.w/2,y:selection.y+selection.h/2}
    :null);
  const metrics=positions.map((pos,i)=>{
    const rect:Rect={x:pos.x,y:pos.y,w:size.w,h:size.h};
    const cursorPad=i===0&&current!==0?HOME_CURSOR_RETURN_PAD:CURSOR_PAD;
    const cursorInside=cursor!=null&&pointInRect(cursor,rect,0);
    const cursorNear=cursor!=null&&(cursorInside||pointInRect(cursor,rect,cursorPad));
    let panelArea=0;
    for(const obstacle of paddedPanels)panelArea+=overlapArea(rect,obstacle);
    const selArea=paddedSelection?overlapArea(rect,paddedSelection):0;
    const tier=(cursorInside?8:0)+(panelArea>0?4:0)+(selArea>0?2:0)+(cursorNear?1:0);
    const distance=reference?Math.hypot(reference.x-pos.x-size.w/2,reference.y-pos.y-size.h/2):0;
    return {i,pos,panelArea,selArea,tier,distance};
  });
  if(metrics[0]!.tier===0)return 0;
  const minTier=Math.min(...metrics.map(m=>m.tier));
  let best=metrics.find(m=>m.tier===minTier)!;
  for(const m of metrics){
    if(m.tier!==minTier)continue;
    if(
      m.panelArea<best.panelArea||
      (m.panelArea===best.panelArea&&(
        m.selArea<best.selArea||
        (m.selArea===best.selArea&&m.distance>best.distance)
      ))
    )best=m;
  }
  const cur=metrics[current];
  if(cur&&cur.tier===minTier){
    if(minTier===0)return cur.i;
    const cutsPanel=best.panelArea<cur.panelArea*AREA_HYSTERESIS;
    const cutsSel=cur.panelArea===best.panelArea&&best.selArea<cur.selArea*AREA_HYSTERESIS;
    if(!cutsPanel&&!cutsSel)return cur.i;
  }
  return best.i;
}

export const CaptureShortcuts=memo(function CaptureShortcuts(p:Props) {
  const panel=useRef<HTMLDivElement>(null);
  const corner=useRef(0),monitorKey=useRef("");
  useLayoutEffect(()=>{corner.current=0;monitorKey.current="";},[p.session]);
  useLayoutEffect(()=>{
    const el=panel.current;if(!el)return;
    let cached:{key:string;width:number;height:number;positions:Pt[]}|null=null;
    const move=(point:Pt|null)=>{
      const sel=p.selection.current;
      const monitorAnchor:Pt=point??(sel&&sel.w>0&&sel.h>0?{x:sel.x+sel.w/2,y:sel.y+sel.h/2}:{x:0,y:0});
      const bounds=p.info?monitorRect(p.info.monitors??[],monitorAnchor,p.info,p.viewport):{x:0,y:0,...p.viewport};
      const key=`${bounds.x},${bounds.y},${bounds.w},${bounds.h}`;
      if(!cached||cached.key!==key){
        el.style.maxWidth=`${Math.max(1,bounds.w-32)}px`;
        el.style.maxHeight=`${Math.max(1,bounds.h-32)}px`;
        el.style.setProperty("--hint-row-height",bounds.h<650?"20px":"24px");
        el.style.fontSize=bounds.h<650?"11px":"12px";
        const width=el.offsetWidth,height=el.offsetHeight;
        const left=bounds.x+16,right=Math.max(left,bounds.x+bounds.w-width-16);
        const top=bounds.y+16,bottom=Math.max(top,bounds.y+bounds.h-height-16);
        cached={key,width,height,positions:[{x:left,y:bottom},{x:left,y:top},{x:right,y:top},{x:right,y:bottom}]};
      }
      const {width,height,positions}=cached;
      if(monitorKey.current!==key){monitorKey.current=key;corner.current=0;}
      const scope=el.closest(".capture")??document;
      const selector=sel
        ?".capture__loupe,.capture__toolbar,.capture__opts,.capture__quick,.capture__text-edit-wrap,.capture__dimchip"
        :".capture__loupe,.capture__toolbar,.capture__opts,.capture__quick,.capture__text-edit-wrap";
      const panels=Array.from(scope.querySelectorAll<HTMLElement>(selector))
        .map(node=>{const r=node.getBoundingClientRect();return {x:r.x,y:r.y,w:r.width,h:r.height};})
        .filter(r=>r.w>0&&r.h>0);
      corner.current=chooseHintCorner({
        positions,
        size:{w:width,h:height},
        current:corner.current,
        cursor:point,
        selection:sel,
        panels,
      });
      const pos=positions[corner.current]!;
      const nextLeft=`${pos.x}px`,nextTop=`${pos.y}px`;
      if(el.style.left!==nextLeft)el.style.left=nextLeft;
      if(el.style.top!==nextTop)el.style.top=nextTop;
      if(el.style.bottom!=="auto")el.style.bottom="auto";
      if(el.dataset.corner!==String(corner.current))el.dataset.corner=String(corner.current);
    };
    p.motion.current.move=move;
    move(p.cursor.current);
    const observer=new ResizeObserver(()=>{cached=null;move(p.cursor.current);});observer.observe(el);
    return()=>{observer.disconnect();p.motion.current.move=null;};
  },[p.info,p.viewport,p.motion,p.cursor,p.selection,p.session,p.selected,p.gesture,p.editing,p.selectedShape,p.tool,p.mode,p.cursorAvailable,p.cursorEnabled]);
  const row=(keys:string,label:string)=><div key={keys}><kbd>{keys}</kbd><span>{label}</span></div>;
  const dragging=!!p.gesture;
  const escape=p.editing?"отменить редактирование":p.selectedShape?"снять выбор аннотации":p.tool?"выйти из инструмента":"отменить захват";
  return <div ref={panel} className="capture__shortcuts" data-mode={dragging?"drag":p.selected?"selected":p.mode}>
    {p.editing?<>{row("Enter","новая строка")}{row("Ctrl+Enter","завершить текст")}{row("Ctrl+Z","отменить ввод")}{row("Ctrl+Shift+Z","повторить ввод")}</>
    :dragging?<><div>Отпустите кнопку — завершить</div>
      {p.gesture==="draw"&&["line","arrow","freehand"].includes(p.tool??"")?row("Shift","рисовать горизонтально / вертикально"):null}
      {row("← ↑ ↓ →","курсор на 1 пиксель")}</>
    :p.selected?<>
      {row(p.actionKeys?.copy??"C","копировать и закрыть")}{row(p.actionKeys?.save??"Enter","сохранить в файл")}{row(p.actionKeys?.pin??"Пробел","закрепить область")}
      {row("1 2 ... 8","выбрать инструмент")}{row("Tab",p.panelsHidden?"показать панель":"скрыть панель")}
      {row("Ctrl+Z","отменить действие")}{row("Ctrl+Shift+Z","повторить действие")}
      {p.selectedShape?row("Delete / Backspace","удалить аннотацию"):null}
      {["line","arrow","freehand"].includes(p.tool??"")?row("Shift","рисовать горизонтально / вертикально"):null}</>
    :<><div>Клик — выбрать предложенную область</div><div>Перетаскивание — выделить вручную</div>
      <div><kbd>Tab</kbd> элементы / окна <strong>{p.mode==="element"?"Элементы":"Окна"}</strong></div></>}
    {!p.editing&&(p.selected||!dragging)?row("Alt","центральные направляющие области"):null}
    {!p.editing&&p.selected?row("Alt + действие","оставить направляющие на снимке"):null}
    {!p.editing&&!dragging?<>{row("− / +","Истории скриншотов: старее / новее")}{row("A","весь экран")}
      {p.cursorAvailable?row("P",p.cursorEnabled?"Выключить курсор":"Включить курсор"):null}
      {row("← ↑ ↓ →","курсор на 1 пиксель")}</>:null}
    {row("Esc",dragging?(p.gesture==="draw"?"отменить рисование":"отменить выделение"):escape)}
  </div>;
});
