import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { applyUiThemeSetting, normalizeUiTheme } from "../uiTheme";
import "./aiagent.css";

type AiMenuState = {
  models: string[];
  selected: string;
  theme: string;
};

/**
 * Отдельное всплывающее окно выбора модели (`aimenu`) для компактного окна ввода:
 * живёт поверх экрана, не растягивает палитру и автоматически раскрывается вверх,
 * если снизу упирается в панель задач.
 */
export function AiModelMenuWindow() {
  const [models, setModels] = useState<string[]>([]);
  const [selected, setSelected] = useState("");
  const [active, setActive] = useState(0);

  const applyState = useCallback((st: AiMenuState) => {
    const list = st.models ?? [];
    setModels(list);
    setSelected(st.selected ?? "");
    const idx = list.indexOf(st.selected ?? "");
    setActive(idx >= 0 ? idx : 0);
    applyUiThemeSetting(normalizeUiTheme(st.theme));
  }, []);

  useEffect(() => {
    let dead = false;
    let unSync: (() => void) | null = null;
    void invoke<AiMenuState>("snipcast_ai_model_menu_state")
      .then((st) => {
        if (!dead) applyState(st);
      })
      .catch(() => {});
    void listen<AiMenuState>("snipcast://ai-menu-sync", (e) => {
      if (!dead) applyState(e.payload);
    }).then((f) => {
      if (dead) f();
      else unSync = f;
    });
    return () => {
      dead = true;
      unSync?.();
    };
  }, [applyState]);

  const choose = useCallback((model: string) => {
    void invoke("snipcast_ai_model_menu_select", { model }).catch(() => {});
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        void invoke("snipcast_ai_model_menu_close").catch(() => {});
        return;
      }
      if (!models.length) return;
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setActive((i) => (i + 1) % models.length);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setActive((i) => (i - 1 + models.length) % models.length);
      } else if (e.key === "Home") {
        e.preventDefault();
        setActive(0);
      } else if (e.key === "End") {
        e.preventDefault();
        setActive(models.length - 1);
      } else if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        const item = models[active];
        if (item) choose(item);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [models, active, choose]);

  return (
    <div className="aimenu" role="listbox" aria-label="Выбрать модель ИИ">
      {models.map((model, i) => {
        const isSelected = model === selected;
        return (
          <button
            key={model}
            type="button"
            role="option"
            aria-selected={isSelected}
            className={`aimenu__option${active === i ? " is-active" : ""}`}
            onPointerMove={() => setActive(i)}
            onClick={() => choose(model)}
          >
            <span className="aimenu__label">{model}</span>
            <span className="aimenu__check" aria-hidden>
              {isSelected ? "✓" : ""}
            </span>
          </button>
        );
      })}
    </div>
  );
}
