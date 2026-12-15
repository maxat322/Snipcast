//! ИИ-агент: чат по скриншотам через OpenAI-совместимый API Polza.
//!
//! Оверлей захвата присылает выделенную область (base64 PNG) командой
//! `ai_attach`, открывается окно чата `aiagent`. Промпт с историей и
//! картинками уходит в `POST /chat/completions` со стримингом (SSE),
//! дельты прилетают в окно чата событием `snipcast://ai-delta`.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::StreamExt as _;
use serde::Serialize;
use serde_json::json;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindowBuilder,
};

use crate::data::AppConfig;
use crate::screenshot;

/// Метка окна чата агента.
pub const AI_WINDOW_LABEL: &str = "aiagent";
/// Метка отдельного всплывающего окна выбора модели (для компактного окна ввода —
/// не растягивает палитру и не обрезается краями компактного окна).
pub const AI_MENU_LABEL: &str = "aimenu";
/// Grace-период после показа `aimenu`, чтобы ложная потеря фокуса при создании не закрыла меню.
pub const AI_MENU_FOCUS_GRACE: Duration = Duration::from_millis(350);

const POLZA_CHAT_URL: &str = "https://polza.ai/api/v1/chat/completions";
const POLZA_MODELS_URL: &str = "https://polza.ai/api/v1/models";

/// Логические размеры окна: сначала открываем компактное поле ввода,
/// после первого ответа фронтенд разворачивает окно до полного чата.
const WIN_W: f64 = 420.0;
const WIN_FULL_H: f64 = 560.0;
const WIN_COMPACT_H: f64 = 98.0;
const WIN_MIN_W: f64 = 360.0;
const WIN_MIN_H: f64 = 64.0;

/// Кап картинок в памяти: старые (за пределами капа) удаляем. Действует,
/// пока окно чата открыто — при закрытии чат стирается целиком.
const MAX_IMAGES: usize = 48;
/// Максимальная длинная сторона картинки для отправки в модель.
const MAX_IMAGE_SIDE: u32 = 1568;

const SYSTEM_PROMPT: &str = "Ты — встроенный ИИ-ассистент приложения Snipcast. Пользователь присылает скриншоты выделенных областей экрана и вопросы к ним. Отвечай кратко и по делу, на языке пользователя. Код оформляй в markdown-блоках кода.";

pub struct AiAgentState(Mutex<Inner>);

impl AiAgentState {
    /// Полный сброс: история, картинки, pending.
    pub fn reset(&self) {
        if let Ok(mut inner) = self.0.lock() {
            *inner = Inner::default();
        }
    }
}

impl Default for AiAgentState {
    fn default() -> Self {
        Self(Mutex::new(Inner::default()))
    }
}

#[derive(Default)]
struct Inner {
    /// Счётчик id картинок с 1; id монотонны, меньший id = более старая.
    next_image_id: i64,
    /// PNG-байты картинок (уже нормализованные до MAX_IMAGE_SIDE).
    images: HashMap<i64, Vec<u8>>,
    /// История диалога.
    messages: Vec<StoredMessage>,
    /// Картинки, ждущие отправки со следующим сообщением пользователя.
    pending: Vec<i64>,
    /// Активная модель текущего чата (если менялась вручную или через фоллбэк).
    active_model: Option<String>,
    /// Состояние всплывающего меню моделей `aimenu`.
    menu_models: Vec<String>,
    menu_selected: String,
    menu_shown_at: Option<Instant>,
    menu_hidden_at: Option<Instant>,
}

#[derive(Clone)]
struct StoredMessage {
    /// "user" | "assistant"
    role: String,
    text: String,
    image_ids: Vec<i64>,
}

/// Сохранить картинку под новым id; при переполнении капа удаляем самые
/// старые (минимальные id) вместе со ссылками из истории и pending.
fn add_image(inner: &mut Inner, png: Vec<u8>) -> i64 {
    inner.next_image_id += 1;
    let id = inner.next_image_id;
    inner.images.insert(id, png);
    while inner.images.len() > MAX_IMAGES {
        let Some(oldest) = inner.images.keys().copied().min() else {
            break;
        };
        inner.images.remove(&oldest);
        for m in &mut inner.messages {
            m.image_ids.retain(|i| *i != oldest);
        }
        inner.pending.retain(|i| *i != oldest);
    }
    id
}

/// Позиция окна ввода ПОД панелью инструментов оверлея: (x, y, w, h) —
/// физический прямоугольник тулбара. Окно центрируем по тулбару и ставим
/// ниже на 12 px; если снизу не влезает в рабочую область — над тулбаром;
/// края и панель задач не пересекаем.
fn fit_window_position(app: &AppHandle, bx: i32, by: i32, bw: u32, bh: u32) -> PhysicalPosition<i32> {
    const GAP: i32 = 12;
    let mon = app
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .find(|m| {
            let p = m.position();
            let s = m.size();
            bx >= p.x && by >= p.y && bx < p.x + s.width as i32 && by < p.y + s.height as i32
        })
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(mon) = mon else {
        // Мониторы недоступны — просто под прямоугольником.
        return PhysicalPosition::new(bx, by + bh as i32 + GAP);
    };
    let scale = mon.scale_factor();
    let w = (WIN_W * scale).round() as i32;
    let h = (WIN_COMPACT_H * scale).round() as i32;
    let wa = mon.work_area();
    let ax = wa.position.x;
    let ay = wa.position.y;
    let aw = wa.size.width as i32;
    let ah = wa.size.height as i32;
    // По центру тулбара, но не дальше краёв рабочей области.
    let cx = bx + bw as i32 / 2;
    let px = (cx - w / 2).min(ax + aw - w).max(ax);
    // Под тулбаром; не влезает вниз — над ним; совсем тесно — прижать к низу.
    let below = by + bh as i32 + GAP;
    let above = by - GAP - h;
    let py = if below + h <= ay + ah {
        below
    } else if above >= ay {
        above
    } else {
        (ay + ah - h).max(ay)
    };
    PhysicalPosition::new(px, py)
}

/// Показать окно чата: существующее — просто показать (позицию не трогаем),
/// новое — создать без рамки, скрытым и сразу в нужной позиции под кнопкой
/// «ИИ Агент», чтобы окно не мигало и не «переезжало» после появления.
pub(crate) fn create_or_show_ai_window(app: &AppHandle, bx: i32, by: i32, bw: u32, bh: u32) {
    if let Some(w) = app.get_webview_window(AI_WINDOW_LABEL) {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let pos = fit_window_position(app, bx, by, bw, bh);
    let win = match WebviewWindowBuilder::new(
        app,
        AI_WINDOW_LABEL,
        WebviewUrl::App("index.html".into()),
    )
    .title("ИИ Агент — Snipcast")
    .inner_size(WIN_W, WIN_COMPACT_H)
    .min_inner_size(WIN_MIN_W, WIN_MIN_H)
    .resizable(true)
    // Компактное поле ввода — без рамки и заголовка окна; перетаскивание
    // и закрытие делает фронтенд окна чата.
    .decorations(false)
    // Открывается поверх полноэкранного оверлея захвата.
    .always_on_top(true)
    // Позиция задаётся до показа — физические пиксели, как в fit_window_position.
    .position(pos.x as f64, pos.y as f64)
    .visible(false)
    .background_color(tauri::utils::config::Color(27, 27, 31, 255))
    .build()
    {
        Ok(w) => w,
        Err(e) => {
            eprintln!("[snipcast] окно ИИ-агента: {e}");
            return;
        }
    };
    screenshot::disable_window_animations(&win);
    let _ = win.show();
    let _ = win.set_focus();
    // WebView2 при загрузке контента сбивает фокус окна — добираем его
    // повторно с задержкой, чтобы поле ввода было активно сразу.
    {
        let w2 = win.clone();
        std::thread::spawn(move || {
            for delay in [200u64, 600, 1200] {
                std::thread::sleep(Duration::from_millis(delay));
                let _ = w2.set_focus();
            }
        });
    }
}

/// Нормализация картинки для модели: длинная сторона больше MAX_IMAGE_SIDE —
/// уменьшаем (Lanczos3, пропорции сохраняются) и кодируем обратно в PNG;
/// мелкие проходят как есть.
fn normalize_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("картинка не декодируется: {e}"))?;
    let (w, h) = (img.width(), img.height());
    let long = w.max(h);
    if long <= MAX_IMAGE_SIDE {
        return Ok(bytes.to_vec());
    }
    let scale = MAX_IMAGE_SIDE as f64 / long as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    let resized = img.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    let mut out = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|e| format!("кодирование PNG: {e}"))?;
    Ok(out)
}

// --- SSE-парсер (чистые функции, покрыты юнит-тестами) ---

/// Достаёт из буфера все полные `data:`-строки (разделитель `\n`);
/// неполная строка остаётся в буфере до следующего чанка. Пустые строки и
/// комментарии (`: ping` — keep-alive) игнорируются.
fn sse_extract_data_lines(buf: &mut String) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(nl) = buf.find('\n') {
        let line: String = buf.drain(..=nl).collect();
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(data) = line.strip_prefix("data:") {
            // после двоеточия может стоять пробел — по спецификации SSE
            out.push(data.strip_prefix(' ').unwrap_or(data).to_string());
        }
    }
    out
}

/// Маркер конца стрима OpenAI.
fn is_sse_done(data: &str) -> bool {
    data.trim() == "[DONE]"
}

/// `choices[0].delta.content` из data-строки; None — контента нет
/// (role-порция, `"content": null`, битый JSON).
fn parse_delta_content(data: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(data).ok()?;
    v.get("choices")?
        .get(0)?
        .get("delta")?
        .get("content")?
        .as_str()
        .map(str::to_string)
}

/// Ошибка внутри SSE-события (`{"error": ...}`), если провайдер прислал её при HTTP 200.
fn parse_sse_error(data: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(data).ok()?;
    let err = v.get("error")?;
    if err.is_null() {
        return None;
    }
    if let Some(s) = err.as_str() {
        return (!s.trim().is_empty()).then(|| s.trim().to_string());
    }
    if let Some(obj) = err.as_object() {
        let code = obj
            .get("code")
            .or_else(|| obj.get("type"))
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let msg = obj
            .get("message")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        return match (code, msg) {
            (Some(c), Some(m)) if !m.contains(c) => Some(format!("{c}: {m}")),
            (_, Some(m)) => Some(m.to_string()),
            (Some(c), None) => Some(c.to_string()),
            (None, None) => Some(err.to_string()),
        };
    }
    Some(err.to_string())
}

/// Определяет ошибку баланса/средств/квоты оплаты: при ней запасные модели не вызываются.
fn is_balance_error(status: Option<u16>, body: &str) -> bool {
    if status == Some(402) {
        return true;
    }
    let lower = body.to_lowercase();
    const DIRECT_MARKERS: &[&str] = &[
        "insufficient_balance",
        "insufficient balance",
        "insufficient_quota",
        "insufficient quota",
        "insufficient_funds",
        "insufficient funds",
        "insufficient_credits",
        "insufficient credits",
        "not enough balance",
        "not enough credits",
        "not enough funds",
        "low balance",
        "zero balance",
        "negative balance",
        "out of credits",
        "no credits",
        "payment_required",
        "payment required",
        "billing_hard_limit",
        "billing_not_active",
        "exceeded your current quota",
        "недостаточно средств",
        "не хватает средств",
        "пополните баланс",
        "нулевой баланс",
        "отрицательный баланс",
        "недостаточный баланс",
        "баланс исчерпан",
    ];
    if DIRECT_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }
    if lower.contains("баланс")
        && ["пополн", "недостат", "нулев", "исчерп", "законч", "не хват"]
            .iter()
            .any(|k| lower.contains(k))
    {
        return true;
    }
    if lower.contains("balance")
        && ["top up", "top-up", "replenish", "deposit", "exhausted", "depleted"]
            .iter()
            .any(|k| lower.contains(k))
    {
        return true;
    }
    false
}

/// Упорядоченный список моделей-кандидатов: при явном выборе в чате она идёт первой,
/// далее основная и непустые уникальные запасные модели в порядке приоритета.
fn build_model_candidates(
    override_model: Option<&str>,
    primary: &str,
    fallbacks: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push_unique = |out: &mut Vec<String>, raw: &str| {
        let m = raw.trim();
        if !m.is_empty() && !out.iter().any(|existing| existing == m) {
            out.push(m.to_string());
        }
    };
    if let Some(chosen) = override_model {
        push_unique(&mut out, chosen);
    }
    let primary_trimmed = primary.trim();
    if out.is_empty() && primary_trimmed.is_empty() {
        return Vec::new();
    }
    push_unique(&mut out, primary_trimmed);
    for fb in fallbacks {
        push_unique(&mut out, fb);
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
enum AttemptError {
    /// Ошибка баланса — сразу прерываем цепочку, запасные модели не пробуем.
    Balance(String),
    /// Любая другая ошибка до начала стрима — пробуем следующую модель.
    Retryable(String),
    /// Ошибка уже после начала вывода токенов — не смешиваем ответы разных моделей.
    MidStream(String),
}

async fn run_with_fallback<F, Fut>(
    models: &[String],
    mut attempt: F,
) -> Result<(String, String), String>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<String, AttemptError>>,
{
    let mut failures: Vec<(String, String)> = Vec::new();
    for model in models {
        match attempt(model.clone()).await {
            Ok(full) => return Ok((model.clone(), full)),
            Err(AttemptError::Balance(msg)) => return Err(msg),
            Err(AttemptError::MidStream(msg)) => return Err(msg),
            Err(AttemptError::Retryable(msg)) => {
                failures.push((model.clone(), msg));
            }
        }
    }
    if failures.len() == 1 {
        return Err(failures.remove(0).1);
    }
    let details = failures
        .into_iter()
        .map(|(m, e)| format!("• {m}: {}", truncate_chars(&e, 180)))
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!(
        "Не удалось получить ответ от основной и запасных моделей:\n{details}"
    ))
}

/// Обрезать строку до ~n символов (кусок тела ответа для текста ошибки).
fn truncate_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Массив сообщений для chat/completions: system-промпт + вся история.
/// Сообщения с картинками идут массивом частей (text + image_url).
fn build_request_messages(inner: &Inner) -> serde_json::Value {
    let mut messages = vec![json!({ "role": "system", "content": SYSTEM_PROMPT })];
    for m in &inner.messages {
        let content = if m.image_ids.is_empty() {
            json!(m.text)
        } else {
            let mut parts = vec![json!({ "type": "text", "text": m.text })];
            for id in &m.image_ids {
                // Кап мог уже удалить картинку — просто пропускаем её.
                if let Some(bytes) = inner.images.get(id) {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:image/png;base64,{b64}") },
                    }));
                }
            }
            json!(parts)
        };
        messages.push(json!({ "role": m.role, "content": content }));
    }
    json!(messages)
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct AttachPayload {
    image_id: i64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct DeltaPayload {
    text: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ModelPayload {
    model: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiHistoryDto {
    pub messages: Vec<AiMessageDto>,
    pub pending_image_ids: Vec<i64>,
    pub active_model: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiMessageDto {
    pub role: String,
    pub text: String,
    pub image_ids: Vec<i64>,
}

/// Прикрепить выделенную область (base64 PNG) к следующему сообщению и
/// открыть окно чата под панелью инструментов оверлея, по её центру
/// (x, y, width, height — физ. прямоугольник тулбара). Оверлей захвата
/// НЕ закрываем — это произойдёт при отправке промпта.
#[tauri::command]
pub async fn snipcast_ai_attach(
    app: AppHandle,
    png: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png.as_bytes())
        .map_err(|e| format!("base64 картинки: {e}"))?;
    // Декодирование/ресайз PNG — CPU-работа, выносим с потока рантайма.
    let normalized = tauri::async_runtime::spawn_blocking(move || normalize_png(&bytes))
        .await
        .map_err(|e| format!("join: {e}"))??;

    let image_id = {
        let state = app.state::<AiAgentState>();
        let mut inner = state.0.lock().map_err(|e| e.to_string())?;
        let id = add_image(&mut inner, normalized);
        // Картинка уйдёт в модель со следующим сообщением пользователя.
        inner.pending.push(id);
        id
    };

    create_or_show_ai_window(&app, x, y, width, height);
    let _ = app.emit_to(
        AI_WINDOW_LABEL,
        "snipcast://ai-attach",
        AttachPayload { image_id },
    );
    Ok(())
}

/// История диалога + картинки, ждущие отправки.
#[tauri::command]
pub async fn snipcast_ai_history(state: State<'_, AiAgentState>) -> Result<AiHistoryDto, String> {
    let inner = state.0.lock().map_err(|e| e.to_string())?;
    Ok(AiHistoryDto {
        messages: inner
            .messages
            .iter()
            .map(|m| AiMessageDto {
                role: m.role.clone(),
                text: m.text.clone(),
                image_ids: m.image_ids.clone(),
            })
            .collect(),
        pending_image_ids: inner.pending.clone(),
        active_model: inner.active_model.clone(),
    })
}

/// PNG-байты картинки по id сырым ответом (как capture_image_data).
#[tauri::command]
pub async fn snipcast_ai_image(
    id: i64,
    state: State<'_, AiAgentState>,
) -> Result<tauri::ipc::Response, String> {
    let bytes = {
        let inner = state.0.lock().map_err(|e| e.to_string())?;
        inner
            .images
            .get(&id)
            .cloned()
            .ok_or_else(|| "Изображение не найдено".to_string())?
    };
    Ok(tauri::ipc::Response::new(bytes))
}

/// Целевая позиция (физ. px) окна чата при развороте в полный размер.
/// Вертикальный центр полного окна совпадает с центром текущего (компактного
/// «Думаю») окна — разворот идёт вверх и вниз одновременно. Если так окно
/// выходит за рабочую область — сдвигаем внутрь, под панель задач не заходим.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandOriginDto {
    pub x: i32,
    pub y: i32,
}

/// Зажать прямоугольник окна (x, y, w, h) в пределы рабочей области монитора
/// (ax, ay, aw, ah), чтобы окно не вылезало за края экрана и под панель задач.
fn clamp_rect_to_work_area(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    ax: i32,
    ay: i32,
    aw: i32,
    ah: i32,
) -> (i32, i32) {
    (
        x.min(ax + aw - w).max(ax),
        y.min(ay + ah - h).max(ay),
    )
}

#[tauri::command]
pub async fn snipcast_ai_expand_origin(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<ExpandOriginDto, String> {
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().unwrap_or(1.0);
    let w = (WIN_W * scale).round() as i32;
    let h = (WIN_FULL_H * scale).round() as i32;
    let mon = app
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .find(|m| {
            let p = m.position();
            let s = m.size();
            pos.x >= p.x && pos.y >= p.y && pos.x < p.x + s.width as i32 && pos.y < p.y + s.height as i32
        })
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(mon) = mon else {
        return Ok(ExpandOriginDto { x: pos.x, y: pos.y });
    };
    let wa = mon.work_area();
    let ax = wa.position.x;
    let ay = wa.position.y;
    let aw = wa.size.width as i32;
    let ah = wa.size.height as i32;
    // Верх полного окна с тем же вертикальным центром, что у текущего.
    let cy = pos.y + size.height as i32 / 2;
    let (x, y) = clamp_rect_to_work_area(pos.x, cy - h / 2, w, h, ax, ay, aw, ah);
    Ok(ExpandOriginDto { x, y })
}

/// Позиция всплывающего меню (mw × mh) относительно экранного прямоугольника кнопки
/// (btn_x, btn_top..btn_bottom) внутри рабочей области монитора (ax, ay, aw, ah).
/// По умолчанию открывается под кнопкой; если снизу не влезает (край экрана / панель задач),
/// раскрывается НАД кнопкой, не сдвигая саму палитру.
fn fit_popup_menu_position(
    btn_x: i32,
    btn_top: i32,
    btn_bottom: i32,
    gap: i32,
    mw: i32,
    mh: i32,
    ax: i32,
    ay: i32,
    aw: i32,
    ah: i32,
) -> (i32, i32) {
    let x = btn_x.min(ax + aw - mw).max(ax);
    let below = btn_bottom + gap;
    let above = btn_top - gap - mh;
    let y = if below + mh <= ay + ah {
        below
    } else if above >= ay {
        above
    } else {
        (ay + ah - mh).max(ay)
    };
    (x, y)
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AiMenuStateDto {
    pub models: Vec<String>,
    pub selected: String,
    pub theme: String,
}

pub fn hide_ai_menu(app: &AppHandle, refocus_chat: bool) {
    if let Ok(mut inner) = app.state::<AiAgentState>().0.lock() {
        inner.menu_shown_at = None;
        inner.menu_hidden_at = Some(Instant::now());
    }
    if let Some(w) = app.get_webview_window(AI_MENU_LABEL) {
        let _ = w.hide();
    }
    let _ = app.emit_to(AI_WINDOW_LABEL, "snipcast://ai-menu-closed", ());
    if refocus_chat {
        if let Some(chat) = app.get_webview_window(AI_WINDOW_LABEL) {
            let _ = chat.set_focus();
        }
    }
}

pub fn close_ai_menu(app: &AppHandle) {
    if let Ok(mut inner) = app.state::<AiAgentState>().0.lock() {
        inner.menu_shown_at = None;
        inner.menu_hidden_at = None;
    }
    if let Some(w) = app.get_webview_window(AI_MENU_LABEL) {
        let _ = w.close();
    }
}

pub fn is_ai_menu_in_focus_grace(app: &AppHandle) -> bool {
    app.state::<AiAgentState>()
        .0
        .lock()
        .ok()
        .and_then(|inner| inner.menu_shown_at)
        .map(|t| t.elapsed() < AI_MENU_FOCUS_GRACE)
        .unwrap_or(false)
}

/// Открыть всплывающее меню выбора модели как отдельное окно поверх экрана
/// (не растягивает и не двигает компактную палитру ввода).
#[tauri::command]
pub async fn snipcast_ai_model_menu_open(
    app: AppHandle,
    window: tauri::WebviewWindow,
    left: f64,
    top: f64,
    bottom: f64,
    models: Vec<String>,
    selected: String,
    state: State<'_, AiAgentState>,
    cfg: State<'_, Mutex<AppConfig>>,
) -> Result<bool, String> {
    if models.is_empty() {
        return Ok(false);
    }

    // Если меню только что закрылось потерей фокуса от клика по этой же кнопке —
    // считаем это toggle-закрытием и не открываем его повторно.
    {
        let mut inner = state.0.lock().map_err(|e| e.to_string())?;
        if let Some(hidden_at) = inner.menu_hidden_at {
            if hidden_at.elapsed() < Duration::from_millis(200) {
                inner.menu_hidden_at = None;
                return Ok(false);
            }
        }
        inner.menu_hidden_at = None;
        inner.menu_models = models.clone();
        inner.menu_selected = selected.clone();
    }

    let theme = {
        let c = cfg.lock().map_err(|e| e.to_string())?;
        c.theme.clone()
    };

    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().unwrap_or(1.0);
    let max_chars = models.iter().map(|m| m.chars().count()).max().unwrap_or(20) as f64;
    let mw_logical = (max_chars * 7.4 + 54.0).clamp(240.0, 360.0);
    let mh_logical = (models.len() as f64) * 32.0 + 10.0;
    let mw = (mw_logical * scale).round() as i32;
    let mh = (mh_logical * scale).round() as i32;
    let btn_x = pos.x + (left * scale).round() as i32;
    let btn_top = pos.y + (top * scale).round() as i32;
    let btn_bottom = pos.y + (bottom * scale).round() as i32;
    let gap = (6.0 * scale).round() as i32;

    let mon = app
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .find(|m| {
            let p = m.position();
            let s = m.size();
            pos.x >= p.x && pos.y >= p.y && pos.x < p.x + s.width as i32 && pos.y < p.y + s.height as i32
        })
        .or_else(|| app.primary_monitor().ok().flatten());

    let (x, y) = if let Some(mon) = mon {
        let wa = mon.work_area();
        fit_popup_menu_position(
            btn_x,
            btn_top,
            btn_bottom,
            gap,
            mw,
            mh,
            wa.position.x,
            wa.position.y,
            wa.size.width as i32,
            wa.size.height as i32,
        )
    } else {
        (btn_x, btn_bottom + gap)
    };

    let payload = AiMenuStateDto {
        models,
        selected,
        theme: theme.clone(),
    };

    if let Some(w) = app.get_webview_window(AI_MENU_LABEL) {
        let _ = app.emit_to(AI_MENU_LABEL, "snipcast://ai-menu-sync", payload);
        let _ = w.set_position(PhysicalPosition::new(x, y));
        let _ = w.set_size(PhysicalSize::new(mw as u32, mh as u32));
        if let Ok(mut inner) = state.0.lock() {
            inner.menu_shown_at = Some(Instant::now());
        }
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(true);
    }

    let bg = if theme == "light" {
        tauri::utils::config::Color(255, 255, 255, 255)
    } else {
        tauri::utils::config::Color(28, 28, 36, 255)
    };
    let app2 = app.clone();
    app.run_on_main_thread(move || {
        let win = match WebviewWindowBuilder::new(
            &app2,
            AI_MENU_LABEL,
            WebviewUrl::App("index.html".into()),
        )
        .title("Выбор модели — Snipcast")
        .decorations(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .shadow(true)
        .visible(false)
        .background_color(bg)
        .build()
        {
            Ok(w) => w,
            Err(e) => {
                eprintln!("[snipcast] aimenu window: {e}");
                return;
            }
        };
        screenshot::disable_window_animations(&win);
        let _ = win.set_position(PhysicalPosition::new(x, y));
        let _ = win.set_size(PhysicalSize::new(mw as u32, mh as u32));
        if let Ok(mut inner) = app2.state::<AiAgentState>().0.lock() {
            inner.menu_shown_at = Some(Instant::now());
        }
        let _ = win.show();
        let _ = win.set_focus();
    })
    .map_err(|e| e.to_string())?;

    Ok(true)
}

#[tauri::command]
pub async fn snipcast_ai_model_menu_state(
    state: State<'_, AiAgentState>,
    cfg: State<'_, Mutex<AppConfig>>,
) -> Result<AiMenuStateDto, String> {
    let theme = {
        let c = cfg.lock().map_err(|e| e.to_string())?;
        c.theme.clone()
    };
    let inner = state.0.lock().map_err(|e| e.to_string())?;
    Ok(AiMenuStateDto {
        models: inner.menu_models.clone(),
        selected: inner.menu_selected.clone(),
        theme,
    })
}

#[tauri::command]
pub async fn snipcast_ai_model_menu_select(
    app: AppHandle,
    model: String,
    state: State<'_, AiAgentState>,
) -> Result<(), String> {
    let trimmed = model.trim().to_string();
    if !trimmed.is_empty() {
        if let Ok(mut inner) = state.0.lock() {
            inner.active_model = Some(trimmed.clone());
            inner.menu_selected = trimmed.clone();
        }
        let _ = app.emit_to(
            AI_WINDOW_LABEL,
            "snipcast://ai-model",
            ModelPayload { model: trimmed },
        );
    }
    hide_ai_menu(&app, true);
    Ok(())
}

#[tauri::command]
pub async fn snipcast_ai_model_menu_close(app: AppHandle) -> Result<(), String> {
    hide_ai_menu(&app, true);
    Ok(())
}

/// Отправить промпт с историей в Polza и проследить стрим дельт.
/// Если `model` задана (смена модели в шапке чата), начинаем с неё, сохраняя контекст;
/// при ошибке (кроме ошибки баланса) пробуем остальные настроенные модели по приоритету.
#[tauri::command]
pub async fn snipcast_ai_send(
    app: AppHandle,
    window: tauri::WebviewWindow,
    text: String,
    model: Option<String>,
    state: State<'_, AiAgentState>,
    cfg: State<'_, Mutex<AppConfig>>,
) -> Result<String, String> {
    let (api_key, models) = {
        let c = cfg.lock().map_err(|e| e.to_string())?;
        (
            c.ai_api_key.trim().to_string(),
            build_model_candidates(model.as_deref(), &c.ai_model, &c.ai_fallback_models),
        )
    };
    if api_key.is_empty() {
        return Err("Не задан API-ключ Polza (Настройки → ИИ)".to_string());
    }
    if models.is_empty() {
        return Err("Не задана модель ИИ (Настройки → ИИ)".to_string());
    }

    // pending-картинки уходят вместе с этим сообщением пользователя.
    let messages_json = {
        let mut inner = state.0.lock().map_err(|e| e.to_string())?;
        if let Some(chosen) = model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            inner.active_model = Some(chosen.to_string());
        }
        let image_ids = std::mem::take(&mut inner.pending);
        inner.messages.push(StoredMessage {
            role: "user".to_string(),
            text: text.clone(),
            image_ids,
        });
        build_request_messages(&inner)
    };

    // Скриншот обсудили — область захвата закрываем, чат уходит из-под оверлея.
    screenshot::close_capture(&app);
    let _ = window.set_always_on_top(false);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| format!("не удалось создать HTTP-клиент: {e}"))?;

    let (used_model, full) = run_with_fallback(&models, |model| {
        let client = client.clone();
        let api_key = api_key.clone();
        let body = json!({
            "model": model,
            "stream": true,
            "messages": &messages_json,
        });
        let app = app.clone();
        async move {
            let resp = client
                .post(POLZA_CHAT_URL)
                .bearer_auth(&api_key)
                .json(&body)
                .send()
                .await
                .map_err(|e| AttemptError::Retryable(format!("не удалось связаться с Polza: {e}")))?;

            if !resp.status().is_success() {
                let code = resp.status().as_u16();
                let text = resp.text().await.unwrap_or_default();
                let msg = format!("Polza HTTP {code}: {}", truncate_chars(&text, 300));
                if is_balance_error(Some(code), &text) {
                    return Err(AttemptError::Balance(msg));
                }
                return Err(AttemptError::Retryable(msg));
            }

            // SSE-стрим: каждую дельту отдаём в окно чата сразу по поступлению.
            let mut stream = resp.bytes_stream();
            let mut sse_buf = String::new();
            let mut full = String::new();
            let mut done = false;
            while let Some(chunk) = stream.next().await {
                let chunk = match chunk {
                    Ok(c) => c,
                    Err(e) => {
                        let msg = format!("обрыв ответа Polza: {e}");
                        return Err(if full.is_empty() {
                            AttemptError::Retryable(msg)
                        } else {
                            AttemptError::MidStream(msg)
                        });
                    }
                };
                sse_buf.push_str(&String::from_utf8_lossy(&chunk));
                for data in sse_extract_data_lines(&mut sse_buf) {
                    if is_sse_done(&data) {
                        done = true;
                        break;
                    }
                    if let Some(err_str) = parse_sse_error(&data) {
                        let msg = format!("Polza: {}", truncate_chars(&err_str, 300));
                        if is_balance_error(None, &err_str) {
                            return Err(AttemptError::Balance(msg));
                        }
                        return Err(if full.is_empty() {
                            AttemptError::Retryable(msg)
                        } else {
                            AttemptError::MidStream(msg)
                        });
                    }
                    if let Some(delta) = parse_delta_content(&data) {
                        if full.is_empty() {
                            let _ = app.emit_to(
                                AI_WINDOW_LABEL,
                                "snipcast://ai-model",
                                ModelPayload {
                                    model: model.clone(),
                                },
                            );
                        }
                        full.push_str(&delta);
                        let _ = app.emit_to(
                            AI_WINDOW_LABEL,
                            "snipcast://ai-delta",
                            DeltaPayload { text: delta },
                        );
                    }
                }
                if done {
                    break;
                }
            }

            if full.is_empty() {
                return Err(AttemptError::Retryable("Пустой ответ модели".to_string()));
            }
            Ok(full)
        }
    })
    .await?;

    // Окно чата могли закрыть прямо во время стрима: ответ показывать некому,
    // а закрытие чата стирает диалог — не оставляем хвост истории.
    if app.get_webview_window(AI_WINDOW_LABEL).is_none() {
        state.reset();
        return Ok(full);
    }

    {
        let mut inner = state.0.lock().map_err(|e| e.to_string())?;
        inner.active_model = Some(used_model);
        inner.messages.push(StoredMessage {
            role: "assistant".to_string(),
            text: full.clone(),
            image_ids: Vec::new(),
        });
    }

    Ok(full)
}

/// Полный сброс агента: история, картинки, pending.
#[tauri::command]
pub async fn snipcast_ai_clear(state: State<'_, AiAgentState>) -> Result<(), String> {
    state.reset();
    Ok(())
}

/// Проверка ключа: GET /models с Bearer.
#[tauri::command]
pub async fn snipcast_ai_test(cfg: State<'_, Mutex<AppConfig>>) -> Result<String, String> {
    let api_key = {
        let c = cfg.lock().map_err(|e| e.to_string())?;
        c.ai_api_key.trim().to_string()
    };
    if api_key.is_empty() {
        return Err("Не задан API-ключ Polza (Настройки → ИИ)".to_string());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("не удалось создать HTTP-клиент: {e}"))?;
    let resp = client
        .get(POLZA_MODELS_URL)
        .bearer_auth(&api_key)
        .send()
        .await
        .map_err(|e| format!("не удалось связаться с Polza: {e}"))?;
    if resp.status().is_success() {
        return Ok("Подключение работает".to_string());
    }
    let code = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    Err(format!(
        "Polza HTTP {code}: {}",
        truncate_chars(&text, 200)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_plain_delta() {
        let mut buf = String::new();
        buf.push_str("data: {\"choices\":[{\"delta\":{\"content\":\"При\"}}]}\n\n");
        let lines = sse_extract_data_lines(&mut buf);
        assert_eq!(
            lines,
            vec!["{\"choices\":[{\"delta\":{\"content\":\"При\"}}]}".to_string()]
        );
        assert_eq!(parse_delta_content(&lines[0]).as_deref(), Some("При"));
        assert!(buf.is_empty());
    }

    #[test]
    fn sse_done_marker() {
        let mut buf = String::new();
        buf.push_str("data: [DONE]\n");
        let lines = sse_extract_data_lines(&mut buf);
        assert_eq!(lines, vec!["[DONE]".to_string()]);
        assert!(is_sse_done(&lines[0]));
        assert!(buf.is_empty());
    }

    #[test]
    fn sse_multiple_lines_in_one_chunk() {
        let mut buf = String::new();
        buf.push_str(
            "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n",
        );
        let lines = sse_extract_data_lines(&mut buf);
        assert_eq!(lines.len(), 2);
        assert_eq!(parse_delta_content(&lines[0]).as_deref(), Some("a"));
        assert_eq!(parse_delta_content(&lines[1]).as_deref(), Some("b"));
    }

    #[test]
    fn sse_chunk_splits_json_in_half() {
        let mut buf = String::new();
        buf.push_str("data: {\"choices\":[{\"delta\":{\"content\":\"hel");
        // неполная строка остаётся в буфере
        assert!(sse_extract_data_lines(&mut buf).is_empty());
        assert!(!buf.is_empty());
        buf.push_str("lo\"}}]}\n");
        let lines = sse_extract_data_lines(&mut buf);
        assert_eq!(lines.len(), 1);
        assert_eq!(parse_delta_content(&lines[0]).as_deref(), Some("hello"));
    }

    #[test]
    fn sse_skip_empty_lines_and_comments() {
        let mut buf = String::new();
        buf.push_str(": ping\n\ndata: {\"choices\":[{\"delta\":{}}]}\n");
        let lines = sse_extract_data_lines(&mut buf);
        assert_eq!(lines.len(), 1);
        // контента в порции нет — пропускаем
        assert_eq!(parse_delta_content(&lines[0]), None);
        assert!(!is_sse_done(&lines[0]));
    }

    #[test]
    fn candidates_preserve_priority_skip_empty_and_duplicates() {
        let list = build_model_candidates(
            None,
            " primary/model ",
            &[
                "  ".into(),
                "fallback/one".into(),
                "primary/model".into(),
                "fallback/two".into(),
                "fallback/one".into(),
                "fallback/three".into(),
            ],
        );
        assert_eq!(
            list,
            vec!["primary/model", "fallback/one", "fallback/two", "fallback/three"]
        );
        assert!(build_model_candidates(None, "  ", &["fallback/one".into()]).is_empty());
    }

    #[test]
    fn candidates_promote_selected_model_first_and_keep_others_as_fallbacks() {
        let list = build_model_candidates(
            Some(" z-ai/glm-5.3-flash "),
            "openai/gpt-6-luna-pro",
            &[
                "deepseek/deepseek-v4.1-flash-1017".into(),
                "z-ai/glm-5.3-flash".into(),
                "anthropic/claude-haiku-5.5".into(),
            ],
        );
        assert_eq!(
            list,
            vec![
                "z-ai/glm-5.3-flash",
                "openai/gpt-6-luna-pro",
                "deepseek/deepseek-v4.1-flash-1017",
                "anthropic/claude-haiku-5.5",
            ]
        );
    }

    #[test]
    fn detects_balance_errors_without_false_positives() {
        assert!(is_balance_error(Some(402), "Payment Required"));
        assert!(is_balance_error(
            Some(400),
            r#"{"error":{"code":"insufficient_balance","message":"Not enough balance"}}"#
        ));
        assert!(is_balance_error(
            Some(429),
            r#"{"error":{"type":"insufficient_quota","message":"You exceeded your current quota"}}"#
        ));
        assert!(is_balance_error(
            Some(403),
            r#"{"error":{"message":"Недостаточно средств на счете, пополните баланс"}}"#
        ));
        assert!(is_balance_error(None, "Insufficient credits to complete request"));

        // Non-balance errors must trigger fallback
        assert!(!is_balance_error(Some(429), r#"{"error":{"message":"Rate limit exceeded"}}"#));
        assert!(!is_balance_error(Some(503), "Upstream load balancer unavailable"));
        assert!(!is_balance_error(Some(500), "Internal server error"));
        assert!(!is_balance_error(Some(404), "Model not found"));
        assert!(!is_balance_error(Some(400), "Model does not support image input"));
    }

    #[test]
    fn sse_error_parses_object_and_string() {
        assert_eq!(
            parse_sse_error(r#"{"error":{"code":"insufficient_balance","message":"Low balance"}}"#)
                .as_deref(),
            Some("insufficient_balance: Low balance")
        );
        assert_eq!(
            parse_sse_error(r#"{"error":"upstream failed"}"#).as_deref(),
            Some("upstream failed")
        );
        assert_eq!(parse_sse_error(r#"{"choices":[{"delta":{"content":"hi"}}]}"#), None);
    }

    #[test]
    fn fallback_skips_failed_primary_and_respects_priority() {
        let models = vec![
            "primary".to_string(),
            "fb-1".to_string(),
            "fb-2".to_string(),
            "fb-3".to_string(),
        ];
        let mut called = Vec::new();
        let res = tauri::async_runtime::block_on(run_with_fallback(&models, |m| {
            called.push(m.clone());
            async move {
                match m.as_str() {
                    "primary" => Err(AttemptError::Retryable("HTTP 503".into())),
                    "fb-1" => Err(AttemptError::Retryable("HTTP 429 rate limit".into())),
                    "fb-2" => Ok("ok from fb-2".into()),
                    _ => unreachable!(),
                }
            }
        }));
        assert_eq!(res, Ok(("fb-2".to_string(), "ok from fb-2".to_string())));
        assert_eq!(called, vec!["primary", "fb-1", "fb-2"]);
    }

    #[test]
    fn fallback_stops_immediately_on_balance_error() {
        let models = vec!["primary".to_string(), "fb-1".to_string(), "fb-2".to_string()];
        let mut called = Vec::new();
        let res = tauri::async_runtime::block_on(run_with_fallback(&models, |m| {
            called.push(m.clone());
            async move { Err(AttemptError::Balance("Polza HTTP 402: Недостаточно средств".into())) }
        }));
        assert_eq!(res, Err("Polza HTTP 402: Недостаточно средств".to_string()));
        assert_eq!(called, vec!["primary"]);
    }

    #[test]
    fn fallback_reports_all_models_when_every_model_fails() {
        let models = vec!["primary".to_string(), "fb-1".to_string()];
        let res = tauri::async_runtime::block_on(run_with_fallback(&models, |m| async move {
            Err(AttemptError::Retryable(format!("fail {m}")))
        }));
        let err = res.unwrap_err();
        assert!(err.contains("primary: fail primary"));
        assert!(err.contains("fb-1: fail fb-1"));
    }

    #[test]
    fn popup_menu_opens_above_when_near_bottom_and_below_otherwise() {
        // У нижнего края экрана (панель задач на y=1040): кнопка на y=990..1016, меню h=138 ->
        // снизу не влезает (1016+6+138=1160 > 1040), открывается НАД кнопкой: 990-6-138 = 846.
        assert_eq!(
            fit_popup_menu_position(750, 990, 1016, 6, 280, 138, 0, 0, 1920, 1040),
            (750, 846)
        );
        // В середине экрана: спокойно открывается ПОД кнопкой: 426+6 = 432.
        assert_eq!(
            fit_popup_menu_position(750, 400, 426, 6, 280, 138, 0, 0, 1920, 1040),
            (750, 432)
        );
        // У правого края экрана: X прижимается к 1920-280 = 1640.
        assert_eq!(
            fit_popup_menu_position(1750, 400, 426, 6, 280, 138, 0, 0, 1920, 1040),
            (1640, 432)
        );
    }
}
