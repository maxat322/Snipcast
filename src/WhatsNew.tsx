import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AppConfig, WhatsNewInfo } from "./types";
import { applyUiThemeSetting, normalizeUiTheme, resolveUiTheme } from "./uiTheme";
import "./theme-overrides.css";
import "./update-notice.css";

function formatReleaseDate(raw: string): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(raw.trim());
  if (!m) return raw.trim();
  const date = new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])));
  if (Number.isNaN(date.getTime())) return raw.trim();
  try {
    return new Intl.DateTimeFormat("ru-RU", {
      day: "numeric",
      month: "long",
      year: "numeric",
      timeZone: "UTC",
    }).format(date);
  } catch {
    return raw.trim();
  }
}

function renderInline(text: string, keyPrefix: string): ReactNode[] {
  return text.split(/(`[^`\n]+`)/g).map((seg, idx) => {
    if (seg.length > 2 && seg.startsWith("`") && seg.endsWith("`")) {
      return (
        <code key={`${keyPrefix}-c${idx}`} className="whats-new__code">
          {seg.slice(1, -1)}
        </code>
      );
    }
    return <span key={`${keyPrefix}-t${idx}`}>{seg}</span>;
  });
}

function renderBulletContent(text: string, keyPrefix: string): ReactNode {
  const colon = text.indexOf(":");
  if (colon > 0 && colon <= 84 && !text.slice(0, colon).includes("`")) {
    const lead = text.slice(0, colon + 1);
    const rest = text.slice(colon + 1);
    return (
      <>
        <strong className="whats-new__lead">{lead}</strong>
        {renderInline(rest, keyPrefix)}
      </>
    );
  }
  return renderInline(text, keyPrefix);
}

function renderReleaseNotes(notes: string): ReactNode {
  const lines = notes
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  if (!lines.length) {
    return <p className="whats-new__para">Описание изменений отсутствует.</p>;
  }

  const blocks: ReactNode[] = [];
  let bullets: string[] = [];

  const flushBullets = () => {
    if (!bullets.length) return;
    const idx = blocks.length;
    blocks.push(
      <ul key={`ul-${idx}`} className="whats-new__list">
        {bullets.map((item, j) => (
          <li key={`li-${idx}-${j}`}>{renderBulletContent(item, `li-${idx}-${j}`)}</li>
        ))}
      </ul>,
    );
    bullets = [];
  };

  for (const line of lines) {
    if (line.startsWith("- ") || line.startsWith("* ")) {
      bullets.push(line.slice(2).trim());
    } else {
      flushBullets();
      const idx = blocks.length;
      blocks.push(
        <p key={`p-${idx}`} className="whats-new__para">
          {renderInline(line, `p-${idx}`)}
        </p>,
      );
    }
  }
  flushBullets();
  return blocks;
}

export function WhatsNew() {
  const [info, setInfo] = useState<WhatsNewInfo | null>(null);
  const [theme, setTheme] = useState<"light" | "dark">("dark");
  const [closing, setClosing] = useState(false);
  const primaryRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    let dead = false;
    void invoke<AppConfig>("snipcast_get_config")
      .then((c) => {
        if (dead) return;
        const setting = normalizeUiTheme(c.theme);
        applyUiThemeSetting(setting);
        setTheme(resolveUiTheme(setting));
      })
      .catch(() => {});
    void invoke<WhatsNewInfo>("snipcast_whats_new_info")
      .then((data) => {
        if (!dead) setInfo(data);
      })
      .catch(() => {});
    return () => {
      dead = true;
    };
  }, []);

  const dismiss = useCallback(async () => {
    if (closing) return;
    setClosing(true);
    try {
      await invoke("snipcast_dismiss_whats_new");
    } catch {
      setClosing(false);
    }
  }, [closing]);

  useEffect(() => {
    primaryRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        void dismiss();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [dismiss]);

  const dateLabel = info?.releaseDate ? formatReleaseDate(info.releaseDate) : "";

  return (
    <main className="update-notice whats-new" data-theme={theme}>
      <header className="whats-new__header" data-tauri-drag-region>
        <div className="whats-new__brand" data-tauri-drag-region>
          <img
            className="whats-new__logo"
            src="/Snipcast-icon-square.svg"
            alt=""
            aria-hidden
            draggable={false}
            data-tauri-drag-region
          />
          <span data-tauri-drag-region>Что нового</span>
        </div>
        <button
          type="button"
          className="whats-new__close"
          aria-label="Закрыть"
          title="Закрыть (Esc)"
          disabled={closing}
          onClick={() => void dismiss()}
        >
          ×
        </button>
      </header>

      <div className="whats-new__hero" data-tauri-drag-region>
        <h1 data-tauri-drag-region>Snipcast {info?.version ?? "…"}</h1>
        {dateLabel ? (
          <p className="update-notice__version" data-tauri-drag-region>
            Релиз от {dateLabel}
          </p>
        ) : null}
      </div>

      <section className="update-notice__notes whats-new__notes" aria-label="Что добавлено">
        {info ? renderReleaseNotes(info.notes) : <p className="whats-new__para">Загрузка…</p>}
      </section>

      <footer>
        <button
          ref={primaryRef}
          type="button"
          className="update-notice__primary"
          disabled={closing}
          onClick={() => void dismiss()}
        >
          Понятно
        </button>
      </footer>
    </main>
  );
}
