import {useEffect,useLayoutEffect,useRef,useState,type FormEvent,type KeyboardEvent} from "react";
import {invoke} from "@tauri-apps/api/core";
import {listen} from "@tauri-apps/api/event";
import type {TextSuggestionsView} from "../types";
import {applyUiThemeSetting,normalizeUiTheme} from "../uiTheme";
import {applyBracketReplacements,extractOrderedBracketLabels} from "../bracketPlaceholders";
import {extractFileLinkRefs,stripFileLinkPlaceholders} from "../fileLinkPlaceholders";
import "./suggestions.css";

const EMPTY:TextSuggestionsView={session:0,query:"",hits:[],selected:0,theme:"dark",placement:"center"};
export function TextSuggestions(){
  const [view,setView]=useState(EMPTY),latest=useRef(0),theme=useRef("dark");
  const [values,setValues]=useState<Record<string,string>>({}),[error,setError]=useState(""),[busy,setBusy]=useState(false);
  const busyRef=useRef(false),formRef=useRef<HTMLFormElement>(null),enterIntent=useRef<{clipboard:boolean}|null>(null);
  const [page,setPage]=useState(0);
  const pending=view.form;
  const body=pending?stripFileLinkPlaceholders(pending.text):"";
  const labels=extractOrderedBracketLabels(body),files=pending?extractFileLinkRefs(pending.text):[];
  const pageSize=Math.max(1,Math.min(6,pending?.pageSize??6)),pages=Math.max(1,Math.ceil(labels.length/pageSize));
  const visibleLabels=labels.slice(page*pageSize,(page+1)*pageSize);
  useEffect(()=>{
    let live=true,unlisten:(()=>void)|undefined;
    const accept=(next:TextSuggestionsView|null)=>{if(!live||!next||next.session<latest.current)return;latest.current=next.session;theme.current=next.theme;applyUiThemeSetting(normalizeUiTheme(next.theme));setView(next);};
    void listen<TextSuggestionsView>("snipcast://suggestions-view",e=>accept(e.payload)).then(async fn=>{if(!live){fn();return;}unlisten=fn;accept(await invoke<TextSuggestionsView>("snipcast_suggestions_view"));}).catch(()=>{});
    const mq=matchMedia("(prefers-color-scheme: dark)");const changed=()=>applyUiThemeSetting(normalizeUiTheme(theme.current));mq.addEventListener("change",changed);
    return()=>{live=false;unlisten?.();mq.removeEventListener("change",changed);};
  },[]);
  useEffect(()=>{
    if((!view.hits.length&&!view.spell)||pending)return;
    let frame=0;const first=requestAnimationFrame(()=>{frame=requestAnimationFrame(()=>{void invoke("snipcast_suggestions_action",{session:view.session,action:"ready"}).catch(()=>{});});});
    return()=>{cancelAnimationFrame(first);cancelAnimationFrame(frame);};
  },[view,pending]);
  useLayoutEffect(()=>{
    if(!pending)return;
    setValues({});setError("");setPage(0);enterIntent.current=null;
    const focus=()=>{if(!formRef.current?.contains(document.activeElement))formRef.current?.querySelector<HTMLElement>("input,button[type=submit]")?.focus();};
    const frame=requestAnimationFrame(()=>{focus();void invoke("snipcast_suggestions_action",{session:pending.session,action:"form-ready"}).catch(e=>setError(String(e)));});
    const blur=()=>{enterIntent.current=null;};
    window.addEventListener("focus",focus);window.addEventListener("blur",blur);
    return()=>{cancelAnimationFrame(frame);window.removeEventListener("focus",focus);window.removeEventListener("blur",blur);};
  },[pending?.session]);
  useLayoutEffect(()=>{
    if(!pending||!formRef.current)return;
    let lastHeight=0;
    const measure=()=>{
      const form=formRef.current;if(!form)return;
      const panel=form.closest(".text-suggestions");if(!panel)return;
      const fields=form.querySelector<HTMLElement>(".text-suggestions__fields");
      const actions=form.querySelector<HTMLElement>(".text-suggestions__form-actions");
      const paging=form.querySelector<HTMLElement>(".text-suggestions__pages");
      const height=Math.ceil((panel.querySelector("header")?.getBoundingClientRect().height??0)+(panel.querySelector("footer")?.getBoundingClientRect().height??0)+(fields?.scrollHeight??0)+(actions?.getBoundingClientRect().height??0)+(paging?.getBoundingClientRect().height??0)+2);
      if(height!==lastHeight){lastHeight=height;void invoke("snipcast_suggestions_action",{session:pending.session,action:"form-size",index:height}).catch(()=>{});}
    };
    measure();const observer=new ResizeObserver(measure);observer.observe(formRef.current.querySelector(".text-suggestions__fields")!);
    return()=>observer.disconnect();
  },[pending?.session,page,error]);
  const action=(name:string,index?:number)=>void invoke("snipcast_suggestions_action",{session:pending?.session??view.session,action:name,index}).catch(()=>{});
  const complete=async(fromClipboard=false)=>{
    if(!pending||busyRef.current)return;
    busyRef.current=true;setBusy(true);setError("");
    try {
      const resolved={...values};
      for(const input of formRef.current?.querySelectorAll<HTMLInputElement>("[data-bracket-label]")??[]){
        const label=input.dataset.bracketLabel;if(label)resolved[label]=input.value;
      }
      if(fromClipboard&&document.activeElement instanceof HTMLInputElement){
        const label=document.activeElement.dataset.bracketLabel;
        if(label){resolved[label]=await invoke<string>("snipcast_clipboard_read_text");setValues(resolved);}
      }
      await invoke("snipcast_suggestions_complete",{session:pending.session,text:applyBracketReplacements(body,labels,resolved).trim(),fileRefs:files});
    } catch(e){setError(String(e));}
    finally{busyRef.current=false;setBusy(false);}
  };
  const submit=(e:FormEvent)=>{e.preventDefault();void complete();};
  const keys=(e:KeyboardEvent)=>{
    if(e.nativeEvent.isComposing)return;
    if(e.key==="Escape"){e.preventDefault();e.stopPropagation();enterIntent.current=null;if(!busyRef.current)action("cancel-pending");}
    else if(e.key==="Enter"){
      if(e.target instanceof HTMLButtonElement&&e.target.type==="button")return;
      e.preventDefault();e.stopPropagation();
      if(!e.repeat&&!busyRef.current)enterIntent.current={clipboard:e.ctrlKey||e.metaKey};
    }
  };
  const keyUp=(e:KeyboardEvent)=>{
    if(e.key!=="Enter"||!enterIntent.current)return;
    e.preventDefault();e.stopPropagation();const intent=enterIntent.current;enterIntent.current=null;
    if(!e.nativeEvent.isComposing)void complete(intent.clipboard);
  };
  const spell=!pending?view.spell??null:null;
  const spellCandidates=spell?spell.candidates.slice(0,5):[];
  const spellSelected=typeof spell?.selected==="number"?spell.selected:null;
  const spellAltHint=spellCandidates.length>1?`Alt+1–${spellCandidates.length}`:"Alt+1";
  const spellHeaderTitle=spell?(spell.mode==="corrected"?"Автозамена":spell.mode==="learn"?"Личный словарь":"Правописание"):(pending?"Поля шаблона":"Шаблоны");
  const spellHeaderQuery=spell?(spell.mode==="corrected"&&spell.corrected?`${spell.original} → ${spell.corrected}`:spell.original):(pending?.title??view.query);
  const keepFocus=(e:{preventDefault:()=>void})=>e.preventDefault();
  if(!pending&&!view.hits.length&&!spell)return null;
  return <section className={`text-suggestions${pending?" text-suggestions--form":""}${spell?` text-suggestions--spell text-suggestions--spell-${spell.mode}`:""}`} aria-label={spell?"Проверка правописания":"Быстрая палитра"} data-session={view.session} data-placement={view.placement}>
    <header><span>{spellHeaderTitle}</span><span className="text-suggestions__query" title={spellHeaderQuery}>{spellHeaderQuery}</span><button type="button" aria-label={spell?"Закрыть подсказку правописания":"Закрыть быструю палитру"} disabled={busy} onMouseDown={keepFocus} onClick={()=>action(pending?"cancel-pending":"dismiss")}>×</button></header>
    {pending?<form ref={formRef} className="text-suggestions__form" aria-label="Поля шаблона" onSubmit={submit} onKeyDown={keys} onKeyUp={keyUp}>
      <div className="text-suggestions__fields">
        {visibleLabels.map((label,i)=><label key={label} title={label}><span className="text-suggestions__field-label">{label}</span><input autoFocus={i===0} data-bracket-label={label} value={values[label]??""} onChange={e=>setValues(prev=>({...prev,[label]:e.target.value}))} autoComplete="off" spellCheck={false} disabled={busy}/></label>)}
        {files.length?<p className="text-suggestions__attachments">Вложения: {files.map(file=>file.split(/[\\/]/).pop()).join(", ")}</p>:null}
        {error?<p role="alert" title={error} className="suggestions-settings__error">{error}</p>:null}
      </div>
      {pages>1?<div className="text-suggestions__pages"><button type="button" aria-label="Предыдущие поля" disabled={busy||page===0} onClick={()=>setPage(p=>p-1)}>←</button><span>Поля {page*pageSize+1}–{Math.min((page+1)*pageSize,labels.length)} из {labels.length}</span><button type="button" aria-label="Следующие поля" disabled={busy||page>=pages-1} onClick={()=>setPage(p=>p+1)}>→</button></div>:null}
      <div className="text-suggestions__form-actions"><button type="button" disabled={busy} onClick={()=>action("cancel-pending")}>Отмена</button><button type="submit" autoFocus={!labels.length} disabled={busy}>{busy?"Вставка…":"Вставить"}</button></div>
    </form>:spell?(spell.mode==="ambiguous"?<div className="text-suggestions__spell-list" role="listbox" aria-label="Варианты исправления" aria-activedescendant={spellSelected!==null?`spell-option-${spellSelected}`:undefined}>
      {spellCandidates.map((candidate,i)=><button type="button" role="option" id={`spell-option-${i}`} aria-selected={spellSelected===i} key={`${candidate}-${i}`} className={`text-suggestions__spell-row${spellSelected===i?" is-selected":""}`}
        onMouseDown={keepFocus} onClick={()=>action("spell-choose",i)} title={candidate}>
        <span className="text-suggestions__spell-word">{candidate}</span>
        <kbd className="text-suggestions__spell-kbd">Alt+{i+1}</kbd>
      </button>)}
      <button type="button" role="option" id={`spell-option-${spellCandidates.length}`} aria-selected={spellSelected===spellCandidates.length}
        className={`text-suggestions__spell-row text-suggestions__spell-row--dict${spellSelected===spellCandidates.length?" is-selected":""}`}
        onMouseDown={keepFocus} onClick={()=>action("spell-add-dict")} title={`Добавить «${spell.original}» в словарь`}>
        <span className="text-suggestions__spell-word">+ Добавить «{spell.original}» в словарь</span>
        <kbd className="text-suggestions__spell-kbd">Alt+D</kbd>
      </button>
    </div>:spell.mode==="corrected"?<div className="text-suggestions__spell-body text-suggestions__spell-body--corrected">
      <div className="text-suggestions__spell-actions">
        <button type="button" className="text-suggestions__spell-btn" onMouseDown={keepFocus} onClick={()=>action("spell-undo")}><span>Отменить</span><kbd>⌫</kbd></button>
        <button type="button" className="text-suggestions__spell-btn" onMouseDown={keepFocus} onClick={()=>action("spell-add-dict")}><span>Добавить в словарь</span><kbd>Alt+D</kbd></button>
      </div>
    </div>:<div className="text-suggestions__spell-body text-suggestions__spell-body--learn">
      <p className="text-suggestions__spell-prompt" title={`Добавить «${spell.original}» в личный словарь?`}>Добавить «{spell.original}» в личный словарь?</p>
      <div className="text-suggestions__spell-actions">
        <button type="button" className="text-suggestions__spell-btn text-suggestions__spell-btn--primary" onMouseDown={keepFocus} onClick={()=>action("spell-add-dict")}><span>Добавить в словарь</span><kbd>Alt+D</kbd></button>
        <button type="button" className="text-suggestions__spell-btn" onMouseDown={keepFocus} onClick={()=>action("dismiss")}><span>Пропустить</span><kbd>Esc</kbd></button>
      </div>
    </div>):<div role="listbox" aria-label="Найденные шаблоны" aria-activedescendant={view.hits.length?`suggestion-${view.selected}`:undefined}>
      {view.hits.map((hit,i)=><button type="button" role="option" id={`suggestion-${i}`} aria-selected={i===view.selected} key={hit.id} className={i===view.selected?"is-selected":""}
        onMouseDown={keepFocus} onClick={()=>action("choose",i)} title={[hit.path,hit.preview].filter(Boolean).join("\n")}>
        <span className="text-suggestions__title">{hit.title||"Без названия"}</span><span className="text-suggestions__preview">{hit.preview}</span>
      </button>)}
    </div>}
    <footer>{pending?<><span><kbd>Enter</kbd> вставить</span><span><kbd>Esc</kbd> отменить</span></>:spell?(spell.mode==="ambiguous"?(spellSelected!==null?<><span><kbd>↑</kbd><kbd>↓</kbd> выбор</span><span><kbd>Enter</kbd> {spellSelected<spellCandidates.length?"вставить":"добавить"}</span><span><kbd>Esc</kbd> закрыть</span></>:<><span><kbd>{spellAltHint}</kbd> вставить</span><span><kbd>↑</kbd><kbd>↓</kbd> выбор</span><span><kbd>Esc</kbd> закрыть</span></>):spell.mode==="corrected"?<><span><kbd>⌫</kbd> отменить с пробелом</span><span><kbd>Alt+D</kbd> в словарь</span><span><kbd>Esc</kbd> скрыть</span></>:<><span><kbd>Alt+D</kbd> добавить</span><span><kbd>Esc</kbd> пропустить</span></>):<><span><kbd>↑</kbd><kbd>↓</kbd> выбор</span><span><kbd>Enter</kbd> вставить</span><span><kbd>Esc</kbd> закрыть</span></>}</footer>
  </section>;
}
