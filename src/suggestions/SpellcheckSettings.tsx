import {useEffect,useRef,useState} from "react";
import {invoke} from "@tauri-apps/api/core";
import {listen} from "@tauri-apps/api/event";
import {open,save} from "@tauri-apps/plugin-dialog";
import {DEFAULT_SPELLCHECK,type SpellcheckConfig,type SpellcheckEngine} from "../types";
import "./suggestions.css";

const ENGINES:{value:SpellcheckEngine;label:string;hint:string}[]=[
  {value:"windows",label:"Windows",hint:"Встроенная служба проверки правописания Windows."},
  {value:"hunspell",label:"Hunspell",hint:"Офлайн-словари Hunspell (RU + EN) с морфологией и суффиксами."},
  {value:"symspell",label:"SymSpell",hint:"Быстрый индекс SymSpell по частотному словарю и основам (до 2 опечаток)."},
  {value:"hybrid",label:"Гибрид",hint:"Морфология Hunspell плюс объединение вариантов Hunspell и SymSpell."},
];

const TRIGGERS=[
  {key:"triggerSpace",label:"Пробел"},
  {key:"triggerPunctuation",label:"Знаки препинания (. , ! ? ; :)"},
  {key:"triggerEnter",label:"Enter"},
] as const;

type TriggerKey=(typeof TRIGGERS)[number]["key"];

type FreqDictInfo={
  dir:string;
  ruPath:string;
  enPath:string;
  ruCount:number;
  enCount:number;
};

function formatWordCount(count:number):string{
  const mod100=count%100;
  const mod10=count%10;
  if(mod100>=11&&mod100<=14)return `${count} слов`;
  if(mod10===1)return `${count} слово`;
  if(mod10>=2&&mod10<=4)return `${count} слова`;
  return `${count} слов`;
}

function formatRuleCount(count:number):string{
  const mod100=count%100;
  const mod10=count%10;
  if(mod100>=11&&mod100<=14)return `${count} правил`;
  if(mod10===1)return `${count} правило`;
  if(mod10>=2&&mod10<=4)return `${count} правила`;
  return `${count} правил`;
}

export function SpellcheckSettings({value,onSave}:{value?:SpellcheckConfig;onSave:(value:SpellcheckConfig)=>Promise<void>}){
  const cfg={...DEFAULT_SPELLCHECK,...value};
  const [excluded,setExcluded]=useState(cfg.excludedApps.join("\n"));
  const [error,setError]=useState("");
  const [triggerError,setTriggerError]=useState("");
  const [saving,setSaving]=useState(false);
  const [status,setStatus]=useState("");

  const [words,setWords]=useState<string[]>([]);
  const [dictLoaded,setDictLoaded]=useState(false);
  const [dictBusy,setDictBusy]=useState(false);
  const [dictError,setDictError]=useState("");
  const [dictNotice,setDictNotice]=useState("");

  const [replaceCount,setReplaceCount]=useState(0);
  const [replaceLoaded,setReplaceLoaded]=useState(false);
  const [replaceBusy,setReplaceBusy]=useState(false);
  const [replaceError,setReplaceError]=useState("");
  const [replaceNotice,setReplaceNotice]=useState("");

  const [freqInfo,setFreqInfo]=useState<FreqDictInfo|null>(null);
  const [freqBusy,setFreqBusy]=useState(false);
  const [freqError,setFreqError]=useState("");
  const [freqNotice,setFreqNotice]=useState("");

  const latest=useRef(cfg);
  latest.current=cfg;
  const isMac=navigator.userAgent.includes("Mac");

  useEffect(()=>{setExcluded(cfg.excludedApps.join("\n"));},[JSON.stringify(cfg.excludedApps)]);

  useEffect(()=>{
    let live=true,offStatus:(()=>void)|undefined,offDict:(()=>void)|undefined,offReplace:(()=>void)|undefined;
    void listen<{message:string}>("snipcast://spellcheck-status",e=>{if(live)setStatus(e.payload.message);}).then(fn=>{if(live)offStatus=fn;else fn();}).catch(()=>{});
    void invoke<{message:string}|null>("snipcast_spellcheck_status").then(s=>{if(live)setStatus(s?.message??"");}).catch(()=>{});
    void listen<string[]>("snipcast://spellcheck-dict",e=>{if(live&&Array.isArray(e.payload)){setWords(e.payload);setDictLoaded(true);}}).then(fn=>{if(live)offDict=fn;else fn();}).catch(()=>{});
    void listen<number>("snipcast://spellcheck-replace",e=>{if(live&&typeof e.payload==="number"){setReplaceCount(e.payload);setReplaceLoaded(true);}}).then(fn=>{if(live)offReplace=fn;else fn();}).catch(()=>{});
    return()=>{live=false;offStatus?.();offDict?.();offReplace?.();};
  },[]);

  useEffect(()=>{
    if(!cfg.enabled||isMac)return;
    let live=true;
    void invoke<string[]>("snipcast_spellcheck_dict_list")
      .then(list=>{if(live){setWords(Array.isArray(list)?list:[]);setDictLoaded(true);setDictError("");}})
      .catch(e=>{if(live){setDictLoaded(true);setDictError(String(e));}});
    void invoke<number>("snipcast_spellcheck_replace_count")
      .then(count=>{if(live){setReplaceCount(typeof count==="number"?count:0);setReplaceLoaded(true);setReplaceError("");}})
      .catch(e=>{if(live){setReplaceLoaded(true);setReplaceError(String(e));}});
    void invoke<FreqDictInfo>("snipcast_spellcheck_freq_info")
      .then(info=>{if(live){setFreqInfo(info);setFreqError("");}})
      .catch(e=>{if(live){setFreqError(String(e));}});
    return()=>{live=false;};
  },[cfg.enabled,isMac]);

  const patch=async(nextPatch:Partial<SpellcheckConfig>)=>{
    setSaving(true);
    setError("");
    try{
      await onSave({...latest.current,...nextPatch});
    }catch(e){
      setError(String(e));
    }finally{
      setSaving(false);
    }
  };

  const toggleTrigger=(key:TriggerKey)=>{
    const current=latest.current;
    const nextValue=!current[key];
    const nextTriggers={
      triggerSpace:key==="triggerSpace"?nextValue:current.triggerSpace,
      triggerPunctuation:key==="triggerPunctuation"?nextValue:current.triggerPunctuation,
      triggerEnter:key==="triggerEnter"?nextValue:current.triggerEnter,
    };
    if(!nextTriggers.triggerSpace&&!nextTriggers.triggerPunctuation&&!nextTriggers.triggerEnter){
      setTriggerError("Оставьте активным хотя бы один триггер проверки.");
      return;
    }
    setTriggerError("");
    void patch({[key]:nextValue});
  };

  const syncDictList=async(maybeList:unknown)=>{
    if(Array.isArray(maybeList)){
      setWords(maybeList as string[]);
      setDictLoaded(true);
      return maybeList as string[];
    }
    const fresh=await invoke<string[]>("snipcast_spellcheck_dict_list");
    const list=Array.isArray(fresh)?fresh:[];
    setWords(list);
    setDictLoaded(true);
    return list;
  };

  const onOpenDict=async()=>{
    setDictBusy(true);
    setDictError("");
    setDictNotice("");
    try{
      await invoke<string>("snipcast_spellcheck_open_dict");
    }catch(err){
      setDictError(String(err));
    }finally{
      setDictBusy(false);
    }
  };

  const onImportDict=async()=>{
    setDictError("");
    setDictNotice("");
    try{
      const selected=await open({
        multiple:false,
        directory:false,
        title:"Импорт личного словаря",
        filters:[{name:"Текстовые файлы",extensions:["txt"]}],
      });
      if(!selected)return;
      const path=Array.isArray(selected)?selected[0]:selected;
      if(!path)return;
      setDictBusy(true);
      const result=await invoke<string[]>("snipcast_spellcheck_dict_import",{path});
      const updated=await syncDictList(result);
      setDictNotice(`Словарь обновлён: ${formatWordCount(updated.length)}.`);
    }catch(err){
      setDictError(String(err));
    }finally{
      setDictBusy(false);
    }
  };

  const onExportDict=async()=>{
    setDictError("");
    setDictNotice("");
    try{
      const path=await save({
        title:"Экспорт личного словаря",
        filters:[{name:"Текстовые файлы",extensions:["txt"]}],
        defaultPath:"snipcast-dictionary.txt",
      });
      if(!path)return;
      setDictBusy(true);
      const count=await invoke<number>("snipcast_spellcheck_dict_export",{path});
      const exported=typeof count==="number"?count:words.length;
      setDictNotice(`Экспортировано: ${formatWordCount(exported)}.`);
    }catch(err){
      setDictError(String(err));
    }finally{
      setDictBusy(false);
    }
  };

  const onOpenReplace=async()=>{
    setReplaceBusy(true);
    setReplaceError("");
    setReplaceNotice("");
    try{
      const count=await invoke<number>("snipcast_spellcheck_open_replace");
      if(typeof count==="number"){
        setReplaceCount(count);
        setReplaceLoaded(true);
      }
    }catch(err){
      setReplaceError(String(err));
    }finally{
      setReplaceBusy(false);
    }
  };

  const onImportReplace=async()=>{
    setReplaceError("");
    setReplaceNotice("");
    try{
      const selected=await open({
        multiple:false,
        directory:false,
        title:"Импорт частых ошибок",
        filters:[{name:"Текстовые файлы",extensions:["txt"]}],
      });
      if(!selected)return;
      const path=Array.isArray(selected)?selected[0]:selected;
      if(!path)return;
      setReplaceBusy(true);
      const count=await invoke<number>("snipcast_spellcheck_replace_import",{path});
      const updated=typeof count==="number"?count:replaceCount;
      setReplaceCount(updated);
      setReplaceLoaded(true);
      setReplaceNotice(`Список обновлён: ${formatRuleCount(updated)}.`);
    }catch(err){
      setReplaceError(String(err));
    }finally{
      setReplaceBusy(false);
    }
  };

  const onExportReplace=async()=>{
    setReplaceError("");
    setReplaceNotice("");
    try{
      const path=await save({
        title:"Экспорт частых ошибок",
        filters:[{name:"Текстовые файлы",extensions:["txt"]}],
        defaultPath:"snipcast-replace.txt",
      });
      if(!path)return;
      setReplaceBusy(true);
      const count=await invoke<number>("snipcast_spellcheck_replace_export",{path});
      const exported=typeof count==="number"?count:replaceCount;
      setReplaceNotice(`Экспортировано: ${formatRuleCount(exported)}.`);
    }catch(err){
      setReplaceError(String(err));
    }finally{
      setReplaceBusy(false);
    }
  };

  const onOpenFreqDir=async()=>{
    setFreqBusy(true);
    setFreqError("");
    setFreqNotice("");
    try{
      const info=await invoke<FreqDictInfo>("snipcast_spellcheck_open_freq_dir");
      setFreqInfo(info);
    }catch(err){
      setFreqError(String(err));
    }finally{
      setFreqBusy(false);
    }
  };

  const onReloadFreq=async()=>{
    setFreqBusy(true);
    setFreqError("");
    setFreqNotice("");
    try{
      const info=await invoke<FreqDictInfo>("snipcast_spellcheck_freq_reload");
      setFreqInfo(info);
      setFreqNotice(`Обновлено: RU ${info.ruCount.toLocaleString("ru-RU")} · EN ${info.enCount.toLocaleString("ru-RU")}.`);
    }catch(err){
      setFreqError(String(err));
    }finally{
      setFreqBusy(false);
    }
  };

  return <div className="suggestions-settings spellcheck-settings" role="group" aria-label="Проверка правописания">
    <div className="settings__option">
      <span className="settings__option-label">Проверка правописания</span>
      <button type="button" role="switch" aria-label="Проверка правописания" aria-checked={cfg.enabled}
        className={`settings__toggle${cfg.enabled?" is-on":""}`} disabled={saving||isMac}
        onClick={()=>void patch({enabled:!cfg.enabled})}><span className="settings__toggle-knob"/></button>
    </div>
    {isMac?<p className="settings__screenshot-muted">Доступно в Windows.</p>:null}
    {cfg.enabled?<div className="suggestions-settings__details">
      <div className="settings__option settings__option--stack spellcheck-settings__engine">
        <span className="settings__option-label" id="spellcheck-engine-label">Движок проверки</span>
        <div className="settings__segment-row" role="radiogroup" aria-labelledby="spellcheck-engine-label">
          {ENGINES.map(({value,label})=>{
            const active=(cfg.engine??"windows")===value;
            return <button key={value} type="button" role="radio" aria-checked={active}
              className={`settings__seg${active?" is-active":""}`}
              disabled={saving||isMac}
              onClick={()=>{if(!active)void patch({engine:value});}}>{label}</button>;
          })}
        </div>
        <p className="settings__screenshot-muted">
          {(ENGINES.find(e=>e.value===(cfg.engine??"windows"))??ENGINES[0]).hint}
        </p>
      </div>

      <div className="settings__option settings__option--stack spellcheck-settings__triggers">
        <span className="settings__option-label" id="spellcheck-triggers-label">Триггеры проверки</span>
        <div className="settings__segment-row" role="group" aria-labelledby="spellcheck-triggers-label">
          {TRIGGERS.map(({key,label})=>{
            const active=cfg[key];
            return <button key={key} type="button" aria-pressed={active}
              className={`settings__seg${active?" is-active":""}`}
              disabled={saving||isMac}
              onClick={()=>toggleTrigger(key)}>{label}</button>;
          })}
        </div>
        <p className="settings__screenshot-muted">Слово проверяется после выбранных символов. Оставьте активным хотя бы один триггер.</p>
        {triggerError?<p className="suggestions-settings__error" role="alert">{triggerError}</p>:null}
      </div>

      <div className="suggestions-settings__description">
        <div className="settings__option">
          <span className="settings__option-label">Попап для спорных слов и отмены</span>
          <button type="button" role="switch" aria-label="Попап для спорных слов и отмены" aria-checked={cfg.showPopup}
            className={`settings__toggle${cfg.showPopup?" is-on":""}`} disabled={saving||isMac}
            onClick={()=>void patch({showPopup:!cfg.showPopup})}><span className="settings__toggle-knob"/></button>
        </div>
        <p className="settings__screenshot-muted">Показывает варианты замены для спорных опечаток и быструю отмену после автозамены.</p>
      </div>

      <div className="settings__option settings__option--stack spellcheck-dict" role="group" aria-labelledby="spellcheck-dict-heading">
        <div className="spellcheck-dict__header">
          <div className="spellcheck-dict__title-wrap">
            <span className="settings__option-label" id="spellcheck-dict-heading">Личный словарь</span>
            {dictLoaded?<span className="spellcheck-dict__count">{formatWordCount(words.length)}</span>:null}
          </div>
          <div className="spellcheck-dict__io">
            <button type="button" className="settings__ghost" aria-label="Открыть файл личного словаря" disabled={dictBusy||isMac} onClick={()=>void onOpenDict()}>Открыть</button>
            <button type="button" className="settings__ghost" aria-label="Импортировать слова из .txt" disabled={dictBusy||isMac} onClick={()=>void onImportDict()}>Импорт</button>
            <button type="button" className="settings__ghost" aria-label="Экспортировать словарь в .txt" disabled={dictBusy||isMac||words.length===0} onClick={()=>void onExportDict()}>Экспорт</button>
          </div>
        </div>
        {dictError?<p className="suggestions-settings__error" role="alert">{dictError}</p>:null}
        {dictNotice?<p className="settings__screenshot-muted" role="status">{dictNotice}</p>:null}
      </div>

      <div className="settings__option settings__option--stack spellcheck-dict" role="group" aria-labelledby="spellcheck-replace-heading">
        <div className="spellcheck-dict__header">
          <div className="spellcheck-dict__title-wrap">
            <span className="settings__option-label" id="spellcheck-replace-heading">Частые ошибки</span>
            {replaceLoaded?<span className="spellcheck-dict__count">{formatRuleCount(replaceCount)}</span>:null}
          </div>
          <div className="spellcheck-dict__io">
            <button type="button" className="settings__ghost" title="Формат строки: ошибка замена" aria-label="Открыть файл частых ошибок (формат строки: ошибка замена)" disabled={replaceBusy||isMac} onClick={()=>void onOpenReplace()}>Открыть</button>
            <button type="button" className="settings__ghost" aria-label="Импортировать частые ошибки из .txt" disabled={replaceBusy||isMac} onClick={()=>void onImportReplace()}>Импорт</button>
            <button type="button" className="settings__ghost" aria-label="Экспортировать частые ошибки в .txt" disabled={replaceBusy||isMac||replaceCount===0} onClick={()=>void onExportReplace()}>Экспорт</button>
          </div>
        </div>
        {replaceError?<p className="suggestions-settings__error" role="alert">{replaceError}</p>:null}
        {replaceNotice?<p className="settings__screenshot-muted" role="status">{replaceNotice}</p>:null}
      </div>

      <div className="settings__option settings__option--stack spellcheck-freq" role="group" aria-labelledby="spellcheck-freq-heading">
        <div className="spellcheck-dict__header">
          <div className="spellcheck-dict__title-wrap">
            <span className="settings__option-label" id="spellcheck-freq-heading">Частотный словарь</span>
            {freqInfo?<span className="spellcheck-dict__count">RU: {freqInfo.ruCount.toLocaleString("ru-RU")} · EN: {freqInfo.enCount.toLocaleString("ru-RU")}</span>:null}
          </div>
          <div className="spellcheck-dict__io">
            <button type="button" className="settings__ghost" aria-label="Открыть папку частотного словаря" disabled={freqBusy||isMac} onClick={()=>void onOpenFreqDir()}>Открыть</button>
            <button type="button" className="settings__ghost" aria-label="Обновить словари" disabled={freqBusy||isMac} onClick={()=>void onReloadFreq()}>Обновить</button>
          </div>
        </div>
        {freqError?<p className="suggestions-settings__error" role="alert">{freqError}</p>:null}
        {freqNotice?<p className="settings__screenshot-muted" role="status">{freqNotice}</p>:null}
      </div>

      <div className="settings__option settings__option--stack">
        <label className="settings__option-label" htmlFor="spellcheck-excluded">Приложения без проверки</label>
        <textarea id="spellcheck-excluded" value={excluded} placeholder={"code.exe\nwindowsterminal.exe"} spellCheck={false}
          disabled={saving||isMac} onChange={e=>setExcluded(e.target.value)}
          onBlur={()=>{
            const excludedApps=[...new Set(excluded.split(/[\n,;]+/).map(x=>x.trim()).filter(Boolean))];
            if(JSON.stringify(excludedApps)!==JSON.stringify(latest.current.excludedApps))void patch({excludedApps});
          }}/>
        <p className="settings__screenshot-muted">Имена исполняемых файлов, каждое с новой строки. В полях паролей проверка отключена автоматически.</p>
      </div>
    </div>:null}
    {error?<p className="suggestions-settings__error" role="alert">{error}</p>:null}
    {status?<p className="settings__screenshot-muted" role="status">{status}</p>:null}
  </div>;
}
