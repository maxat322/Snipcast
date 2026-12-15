//! Быстрая мультивставка из буфера обмена серией нажатий при удержании модификатора
//! (например, Alt+V+V вставляет 2 последних элемента от старого к новому).
use std::str::FromStr;
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

pub const MOD_CTRL: u8 = 1;
pub const MOD_SHIFT: u8 = 2;
pub const MOD_ALT: u8 = 4;
pub const MOD_SUPER: u8 = 8;
pub const MAX_QUICK_PASTE: u32 = 20;

const VK_BACK: u32 = 0x08;
const VK_ESCAPE: u32 = 0x1b;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChordBinding {
    pub vk: u32,
    pub extended: bool,
    pub mods: u8,
    pub mod_label: String,
}

fn code_to_vk(code: Code) -> Option<(u32, bool)> {
    let name = format!("{code:?}");
    let (vk, extended) = match name.as_str() {
        "Enter" => (0x0d, false),
        "NumpadEnter" => (0x0d, true),
        "Space" => (0x20, false),
        "Escape" => (0x1b, false),
        "Tab" => (0x09, false),
        "Backspace" => (0x08, false),
        "Delete" => (0x2e, true),
        "Insert" => (0x2d, true),
        "ArrowLeft" => (0x25, true),
        "ArrowUp" => (0x26, true),
        "ArrowRight" => (0x27, true),
        "ArrowDown" => (0x28, true),
        "Home" => (0x24, true),
        "End" => (0x23, true),
        "PageUp" => (0x21, true),
        "PageDown" => (0x22, true),
        "Minus" => (0xbd, false),
        "Equal" => (0xbb, false),
        "Backquote" => (0xc0, false),
        "BracketLeft" => (0xdb, false),
        "BracketRight" => (0xdd, false),
        "Backslash" => (0xdc, false),
        "Semicolon" => (0xba, false),
        "Quote" => (0xde, false),
        "Comma" => (0xbc, false),
        "Period" => (0xbe, false),
        "Slash" => (0xbf, false),
        "PrintScreen" => (0x2c, true),
        "NumpadAdd" => (0x6b, false),
        "NumpadSubtract" => (0x6d, false),
        "NumpadMultiply" => (0x6a, false),
        "NumpadDivide" => (0x6f, true),
        "NumpadDecimal" => (0x6e, false),
        _ if name.starts_with("Key") && name.len() == 4 => (name.as_bytes()[3] as u32, false),
        _ if name.starts_with("Digit") && name.len() == 6 => (name.as_bytes()[5] as u32, false),
        _ if name.starts_with("Numpad") && name.len() == 7 => {
            (0x60 + name[6..].parse::<u32>().ok()?, false)
        }
        _ if name.starts_with('F') => {
            let n = name[1..].parse::<u32>().ok()?;
            if !(1..=24).contains(&n) {
                return None;
            }
            (0x70 + n - 1, false)
        }
        _ => return None,
    };
    Some((vk, extended))
}

fn mods_mask(mods: Modifiers) -> u8 {
    u8::from(mods.contains(Modifiers::CONTROL)) * MOD_CTRL
        | u8::from(mods.contains(Modifiers::SHIFT)) * MOD_SHIFT
        | u8::from(mods.contains(Modifiers::ALT)) * MOD_ALT
        | u8::from(mods.contains(Modifiers::SUPER)) * MOD_SUPER
}

fn format_mod_label(mods: u8) -> String {
    let mut parts = Vec::new();
    if mods & MOD_CTRL != 0 {
        parts.push("Ctrl");
    }
    if mods & MOD_ALT != 0 {
        parts.push("Alt");
    }
    if mods & MOD_SHIFT != 0 {
        parts.push("Shift");
    }
    if mods & MOD_SUPER != 0 {
        parts.push("Win");
    }
    parts.join("+")
}

/// Разбирает клавиатурное сочетание буфера обмена, пригодное для серии нажатий:
/// нужен хотя бы один модификатор (Alt, Ctrl, Shift или Win), не кнопка мыши.
pub fn parse_binding(value: &str) -> Option<ChordBinding> {
    let trimmed = value.trim();
    if trimmed.is_empty() || crate::mouse_hotkeys::is_mouse(trimmed) {
        return None;
    }
    let shortcut = Shortcut::from_str(trimmed).ok()?;
    let mods = mods_mask(shortcut.mods);
    if mods == 0 {
        return None;
    }
    let (vk, extended) = code_to_vk(shortcut.key)?;
    Some(ChordBinding {
        vk,
        extended,
        mods,
        mod_label: format_mod_label(mods),
    })
}

pub fn plural_items_ru(n: usize) -> &'static str {
    let rem100 = n % 100;
    let rem10 = n % 10;
    if (11..=14).contains(&rem100) {
        "элементов"
    } else if rem10 == 1 {
        "элемент"
    } else if (2..=4).contains(&rem10) {
        "элемента"
    } else {
        "элементов"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineAction {
    Pass,
    Swallow,
    Start,
    Update(u32),
    BackToOne,
    Cancel { swallow: bool },
    CommitOpen,
    CommitPaste(u32),
    CommitNothing,
}

#[derive(Default, Debug)]
pub struct ChordMachine {
    active: bool,
    cancelled: bool,
    count: u32,
    trigger_down: bool,
    swallow_trigger_up: bool,
    swallow_back_up: bool,
    swallow_esc_up: bool,
}

impl ChordMachine {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Обрабатывает клавишу с уже актуальной маской удерживаемых модификаторов `mods_after`.
    /// Для отпускания модификатора передаётся `is_modifier = true` и `up = true`.
    pub fn on_key(
        &mut self,
        binding: &ChordBinding,
        vk: u32,
        extended: bool,
        up: bool,
        is_modifier: bool,
        mods_after: u8,
    ) -> MachineAction {
        if is_modifier {
            if !self.active {
                return MachineAction::Pass;
            }
            if up && (mods_after & binding.mods) != binding.mods {
                let count = self.count;
                let cancelled = self.cancelled;
                self.active = false;
                self.cancelled = false;
                self.count = 0;
                self.trigger_down = false;
                return if cancelled {
                    MachineAction::CommitNothing
                } else if count >= 2 {
                    MachineAction::CommitPaste(count)
                } else {
                    MachineAction::CommitOpen
                };
            }
            return MachineAction::Pass;
        }

        let is_trigger = vk == binding.vk && extended == binding.extended;

        if up {
            if is_trigger {
                self.trigger_down = false;
                if self.swallow_trigger_up {
                    self.swallow_trigger_up = false;
                    return MachineAction::Swallow;
                }
            }
            if vk == VK_BACK && self.swallow_back_up {
                self.swallow_back_up = false;
                return MachineAction::Swallow;
            }
            if vk == VK_ESCAPE && self.swallow_esc_up {
                self.swallow_esc_up = false;
                return MachineAction::Swallow;
            }
            return MachineAction::Pass;
        }

        // Key down
        if !self.active {
            if is_trigger && mods_after == binding.mods {
                if self.trigger_down {
                    return MachineAction::Swallow;
                }
                self.active = true;
                self.cancelled = false;
                self.count = 1;
                self.trigger_down = true;
                self.swallow_trigger_up = true;
                return MachineAction::Start;
            }
            return MachineAction::Pass;
        }

        // Активная серия (удерживается модификатор)
        if self.cancelled {
            return MachineAction::Pass;
        }

        if is_trigger {
            if self.trigger_down {
                // Игнорируем автоповтор удержанной клавиши, но не пропускаем её в окно.
                return MachineAction::Swallow;
            }
            if mods_after == binding.mods {
                self.trigger_down = true;
                self.swallow_trigger_up = true;
                self.count = self.count.saturating_add(1).min(MAX_QUICK_PASTE);
                return MachineAction::Update(self.count);
            }
        }

        if vk == VK_BACK && self.count >= 2 {
            self.swallow_back_up = true;
            self.count -= 1;
            return if self.count <= 1 {
                MachineAction::BackToOne
            } else {
                MachineAction::Update(self.count)
            };
        }

        if vk == VK_ESCAPE {
            self.swallow_esc_up = true;
            self.cancelled = true;
            return MachineAction::Cancel { swallow: true };
        }

        // Другая клавиша (например, Alt+Tab): отменяем серию и пропускаем клавишу системе.
        self.cancelled = true;
        MachineAction::Cancel { swallow: false }
    }
}

pub fn configure(app: &AppHandle, binding: Option<ChordBinding>) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        win::configure(app, binding)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, binding);
        Ok(false)
    }
}

pub fn pause(paused: bool) {
    #[cfg(target_os = "windows")]
    win::pause(paused);
    #[cfg(not(target_os = "windows"))]
    let _ = paused;
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::SeqCst},
        mpsc::{self, SyncSender},
        Mutex, OnceLock,
    };
    use tauri::Manager;
    use windows_sys::Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::DwmSetWindowAttribute,
            Gdi::{
                BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW,
                EndPaint, FillRect, GetDC, GetDeviceCaps, GetMonitorInfoW, InvalidateRect,
                MonitorFromWindow, ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor,
                CLEARTYPE_QUALITY, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
                DT_VCENTER, FW_NORMAL, FW_SEMIBOLD, LOGPIXELSX, MONITORINFO,
                MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
                KEYEVENTF_KEYUP,
            },
            WindowsAndMessaging::*,
        },
    };

    const WM_APP_HUD_REFRESH: u32 = WM_APP + 0x411;
    const WM_APP_HUD_HIDE: u32 = WM_APP + 0x412;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
    const DWMWA_BORDER_COLOR: u32 = 34;
    /// Безвредная неназначенная клавиша, снимающая режим активации системного меню по Alt.
    const VK_MENU_MASK: u16 = 0xe8;

    #[derive(Clone, Debug)]
    enum WorkerMsg {
        Start,
        Update { count: u32, mod_label: String, foreground: usize },
        HideHud,
        CommitOpen,
        CommitPaste { count: u32 },
    }

    #[derive(Clone, Default)]
    struct HudData {
        visible: bool,
        dark: bool,
        requested: usize,
        total: usize,
        mod_label: String,
        foreground: usize,
        items: Vec<crate::commands::history::RecentClipPreview>,
    }

    struct HookContext {
        sender: SyncSender<WorkerMsg>,
    }

    static CONTEXT: OnceLock<HookContext> = OnceLock::new();
    static WORKER_READY: OnceLock<Result<(), String>> = OnceLock::new();
    static HUD_HWND: AtomicUsize = AtomicUsize::new(0);
    static HUD_DATA: OnceLock<Mutex<HudData>> = OnceLock::new();

    // Атомарная конфигурация для WH_KEYBOARD_LL (без блокировок внутри хука).
    // Биты TARGET_PACK:
    // 0..=8   vk (0..255) + extended (256)
    // 9..=12  mods (4 бита)
    // 13      enabled
    static TARGET_PACK: AtomicU32 = AtomicU32::new(0);
    static PAUSED: AtomicBool = AtomicBool::new(false);
    static MOD_KEYS: AtomicU32 = AtomicU32::new(0);
    static BINDING_LABEL: OnceLock<Mutex<String>> = OnceLock::new();

    // Состояние автомата принадлежит исключительно потоку WH_KEYBOARD_LL.
    thread_local! {
        static MACHINE: std::cell::RefCell<ChordMachine> =
            std::cell::RefCell::new(ChordMachine::default());
    }

    fn pack_binding(b: &ChordBinding) -> u32 {
        let key_index = (b.vk & 0xff) | (u32::from(b.extended) << 8);
        key_index | ((b.mods as u32 & 0x0f) << 9) | (1 << 13)
    }

    fn unpack_binding(pack: u32) -> Option<ChordBinding> {
        if pack & (1 << 13) == 0 {
            return None;
        }
        let vk = pack & 0xff;
        let extended = (pack & (1 << 8)) != 0;
        let mods = ((pack >> 9) & 0x0f) as u8;
        Some(ChordBinding {
            vk,
            extended,
            mods,
            mod_label: String::new(),
        })
    }

    fn modifier_bit(vk: u32) -> Option<u32> {
        match vk {
            0x10 | 0xa0 => Some(0),
            0xa1 => Some(1),
            0x11 | 0xa2 => Some(2),
            0xa3 => Some(3),
            0x12 | 0xa4 => Some(4),
            0xa5 => Some(5),
            0x5b => Some(6),
            0x5c => Some(7),
            _ => None,
        }
    }

    fn mods_from_bits(held: u32) -> u8 {
        u8::from(held & 0x0c != 0) * MOD_CTRL
            | u8::from(held & 0x03 != 0) * MOD_SHIFT
            | u8::from(held & 0x30 != 0) * MOD_ALT
            | u8::from(held & 0xc0 != 0) * MOD_SUPER
    }

    unsafe fn sync_modifiers_from_os(alt_flag: bool) -> u8 {
        let mut held = 0u32;
        for (bit, vk) in [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0x5b, 0x5c]
            .into_iter()
            .enumerate()
        {
            if GetAsyncKeyState(vk) < 0 {
                held |= 1 << bit;
            }
        }
        if alt_flag && (held & 0x30) == 0 {
            held |= 1 << 4;
        }
        MOD_KEYS.store(held, SeqCst);
        mods_from_bits(held)
    }

    unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code < 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }
        let event = &*(lparam as *const KBDLLHOOKSTRUCT);
        // Игнорируем синтетический ввод (Ctrl+V вставки, маску Alt, text_suggestions).
        if event.dwExtraInfo == crate::suggestions_windows::INJECT_TAG
            || (event.flags & LLKHF_INJECTED) != 0
        {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let up = (event.flags & LLKHF_UP) != 0;
        let extended = (event.flags & LLKHF_EXTENDED) != 0;
        let mod_bit = modifier_bit(event.vkCode);

        let is_active = MACHINE.with(|m| m.borrow().is_active());
        let mods_after = if let Some(bit) = mod_bit {
            let held = if up {
                MOD_KEYS.fetch_and(!(1 << bit), SeqCst) & !(1 << bit)
            } else {
                MOD_KEYS.fetch_or(1 << bit, SeqCst) | (1 << bit)
            };
            mods_from_bits(held)
        } else if !is_active {
            sync_modifiers_from_os((event.flags & LLKHF_ALTDOWN) != 0)
        } else {
            let mut m = mods_from_bits(MOD_KEYS.load(SeqCst));
            if (event.flags & LLKHF_ALTDOWN) != 0 {
                m |= MOD_ALT;
            }
            m
        };

        let pack = TARGET_PACK.load(SeqCst);
        let Some(binding) = unpack_binding(pack) else {
            MACHINE.with(|m| m.borrow_mut().reset());
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        };

        let paused = PAUSED.load(SeqCst);
        let foreground = GetForegroundWindow() as usize;
        let blocked_context = paused
            || crate::capture_keyboard::recording_modifiers(foreground).is_some()
            || crate::capture_keyboard::mouse_ready(foreground);

        if blocked_context && !is_active {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let action = MACHINE.with(|m| {
            m.borrow_mut().on_key(
                &binding,
                event.vkCode,
                extended,
                up,
                mod_bit.is_some(),
                mods_after,
            )
        });

        let Some(ctx) = CONTEXT.get() else {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        };

        match action {
            MachineAction::Pass => CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam),
            MachineAction::Swallow => 1,
            MachineAction::Start => {
                let _ = ctx.sender.try_send(WorkerMsg::Start);
                1
            }
            MachineAction::Update(count) => {
                let label = BINDING_LABEL
                    .get()
                    .and_then(|m| m.try_lock().ok().map(|s| s.clone()))
                    .unwrap_or_else(|| format_mod_label(binding.mods));
                let _ = ctx.sender.try_send(WorkerMsg::Update {
                    count,
                    mod_label: label,
                    foreground,
                });
                1
            }
            MachineAction::BackToOne => {
                let _ = ctx.sender.try_send(WorkerMsg::HideHud);
                1
            }
            MachineAction::Cancel { swallow } => {
                let _ = ctx.sender.try_send(WorkerMsg::HideHud);
                if swallow {
                    1
                } else {
                    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
                }
            }
            MachineAction::CommitOpen => {
                let _ = ctx.sender.try_send(WorkerMsg::CommitOpen);
                CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
            }
            MachineAction::CommitPaste(count) => {
                let _ = ctx.sender.try_send(WorkerMsg::CommitPaste { count });
                CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
            }
            MachineAction::CommitNothing => {
                let _ = ctx.sender.try_send(WorkerMsg::HideHud);
                CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
            }
        }
    }

    fn send_menu_mask() {
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU_MASK,
                        wScan: 0,
                        dwFlags: 0,
                        time: 0,
                        dwExtraInfo: crate::suggestions_windows::INJECT_TAG,
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU_MASK,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: crate::suggestions_windows::INJECT_TAG,
                    },
                },
            },
        ];
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
    }

    fn is_dark_theme(app: &AppHandle) -> bool {
        let setting = app
            .state::<Mutex<crate::data::AppConfig>>()
            .lock()
            .map(|c| c.theme.clone())
            .unwrap_or_else(|_| "system".into());
        match setting.as_str() {
            "dark" => true,
            "light" => false,
            _ => app
                .get_webview_window(crate::MAIN_WINDOW_LABEL)
                .and_then(|w| w.theme().ok())
                .map(|t| matches!(t, tauri::Theme::Dark))
                .unwrap_or(true),
        }
    }

    fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn clean_title(s: &str) -> String {
        let cleaned = s
            .replace(['\r', '\n', '\t'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if cleaned.is_empty() {
            "(пусто)".into()
        } else {
            cleaned.chars().take(80).collect()
        }
    }

    struct DisplayRow {
        badge: String,
        text: String,
        muted: bool,
    }

    fn build_display_rows(items: &[crate::commands::history::RecentClipPreview]) -> Vec<DisplayRow> {
        const MAX_ROWS: usize = 6;
        if items.len() <= MAX_ROWS {
            return items
                .iter()
                .enumerate()
                .map(|(i, item)| DisplayRow {
                    badge: (i + 1).to_string(),
                    text: clean_title(&item.title),
                    muted: false,
                })
                .collect();
        }
        let mut out = Vec::with_capacity(MAX_ROWS);
        for (i, item) in items.iter().take(2).enumerate() {
            out.push(DisplayRow {
                badge: (i + 1).to_string(),
                text: clean_title(&item.title),
                muted: false,
            });
        }
        let skipped = items.len() - 5;
        out.push(DisplayRow {
            badge: "·".into(),
            text: format!("ещё {skipped} {}", plural_items_ru(skipped)),
            muted: true,
        });
        for (offset, item) in items[items.len() - 3..].iter().enumerate() {
            let idx = items.len() - 3 + offset + 1;
            out.push(DisplayRow {
                badge: idx.to_string(),
                text: clean_title(&item.title),
                muted: false,
            });
        }
        out
    }

    unsafe fn scale(px: i32, dpi: i32) -> i32 {
        (px * dpi + 48) / 96
    }

    unsafe fn hud_dpi(hwnd: HWND) -> i32 {
        let hdc = GetDC(hwnd);
        let dpi = if !hdc.is_null() {
            let d = GetDeviceCaps(hdc, LOGPIXELSX as i32);
            ReleaseDC(hwnd, hdc);
            d
        } else {
            96
        };
        dpi.max(96)
    }

    unsafe fn layout_and_show_hud(hwnd: HWND, data: &HudData) {
        if !data.visible {
            ShowWindow(hwnd, SW_HIDE);
            return;
        }
        let dpi = hud_dpi(hwnd);
        let rows = build_display_rows(&data.items);
        let width = scale(392, dpi);
        let pad_y = scale(14, dpi);
        let header_h = scale(22, dpi);
        let gap_after_header = if rows.is_empty() { 0 } else { scale(8, dpi) };
        let row_h = scale(24, dpi);
        let rows_h = rows.len() as i32 * row_h;
        let gap_before_footer = scale(10, dpi);
        let footer_h = scale(16, dpi);
        let height = pad_y * 2 + header_h + gap_after_header + rows_h + gap_before_footer + footer_h;

        let target = if data.foreground != 0 {
            data.foreground as HWND
        } else {
            GetForegroundWindow()
        };
        let monitor = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (x, y) = if GetMonitorInfoW(monitor, &mut info) != 0 {
            let work = info.rcWork;
            let cx = work.left + (work.right - work.left - width) / 2;
            let cy = work.bottom - height - scale(36, dpi);
            (cx, cy.max(work.top + scale(16, dpi)))
        } else {
            (scale(100, dpi), scale(100, dpi))
        };

        let border = if data.dark {
            rgb(56, 56, 66)
        } else {
            rgb(218, 218, 226)
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const _,
            std::mem::size_of::<COLORREF>() as u32,
        );

        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }

    unsafe fn paint_hud(hwnd: HWND) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.is_null() {
            return;
        }
        let data = HUD_DATA
            .get()
            .and_then(|m| m.lock().ok().map(|d| d.clone()))
            .unwrap_or_default();

        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let dpi = hud_dpi(hwnd);

        let (bg, fg, muted, pill_bg, accent) = if data.dark {
            (
                rgb(27, 27, 32),
                rgb(242, 242, 246),
                rgb(154, 154, 166),
                rgb(42, 42, 50),
                rgb(118, 169, 255),
            )
        } else {
            (
                rgb(255, 255, 255),
                rgb(24, 24, 27),
                rgb(106, 106, 118),
                rgb(240, 241, 246),
                rgb(37, 99, 235),
            )
        };

        let bg_brush = CreateSolidBrush(bg);
        FillRect(hdc, &rc, bg_brush);
        DeleteObject(bg_brush as _);

        SetBkMode(hdc, TRANSPARENT as i32);
        let face = wide("Segoe UI");
        let font_header = CreateFontW(
            -scale(14, dpi),
            0,
            0,
            0,
            FW_SEMIBOLD as i32,
            0,
            0,
            0,
            1,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        let font_row = CreateFontW(
            -scale(13, dpi),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            1,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        let font_badge = CreateFontW(
            -scale(11, dpi),
            0,
            0,
            0,
            FW_SEMIBOLD as i32,
            0,
            0,
            0,
            1,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        let font_footer = CreateFontW(
            -scale(11, dpi),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            1,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        );

        let pad_x = scale(16, dpi);
        let mut y = scale(14, dpi);
        let header_h = scale(22, dpi);

        // Заголовок
        let actual = data.items.len();
        let title_str = if data.total == 0 || actual == 0 {
            "История буфера пуста".to_string()
        } else if data.requested > data.total {
            format!("Вставить все {actual} {}", plural_items_ru(actual))
        } else {
            format!("Вставить {actual} {}", plural_items_ru(actual))
        };
        let old_font = SelectObject(hdc, font_header as _);
        SetTextColor(hdc, fg);
        let mut title_rc = RECT {
            left: pad_x,
            top: y,
            right: rc.right - pad_x,
            bottom: y + header_h,
        };
        let mut title_w = wide(&title_str);
        DrawTextW(
            hdc,
            title_w.as_mut_ptr(),
            -1,
            &mut title_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        if actual > 1 {
            SelectObject(hdc, font_footer as _);
            SetTextColor(hdc, muted);
            let mut order_rc = RECT {
                left: pad_x,
                top: y,
                right: rc.right - pad_x,
                bottom: y + header_h,
            };
            let mut order_w = wide("от старого к новому");
            DrawTextW(
                hdc,
                order_w.as_mut_ptr(),
                -1,
                &mut order_rc,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        y += header_h;
        let rows = build_display_rows(&data.items);
        if !rows.is_empty() {
            y += scale(8, dpi);
            let row_h = scale(24, dpi);
            let badge_w = scale(20, dpi);
            let badge_h = scale(18, dpi);
            let badge_gap = scale(8, dpi);
            let pill_brush = CreateSolidBrush(pill_bg);
            let pill_pen = CreatePen(PS_SOLID as i32, 1, pill_bg);
            let old_brush = SelectObject(hdc, pill_brush as _);
            let old_pen = SelectObject(hdc, pill_pen as _);

            for row in &rows {
                let by = y + (row_h - badge_h) / 2;
                if !row.muted {
                    RoundRect(
                        hdc,
                        pad_x,
                        by,
                        pad_x + badge_w,
                        by + badge_h,
                        scale(5, dpi),
                        scale(5, dpi),
                    );
                }
                SelectObject(hdc, font_badge as _);
                SetTextColor(hdc, if row.muted { muted } else { accent });
                let mut brc = RECT {
                    left: pad_x,
                    top: by,
                    right: pad_x + badge_w,
                    bottom: by + badge_h,
                };
                let mut badge_w_str = wide(&row.badge);
                DrawTextW(
                    hdc,
                    badge_w_str.as_mut_ptr(),
                    -1,
                    &mut brc,
                    1 /* DT_CENTER */ | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                SelectObject(hdc, font_row as _);
                SetTextColor(hdc, if row.muted { muted } else { fg });
                let mut trc = RECT {
                    left: pad_x + badge_w + badge_gap,
                    top: y,
                    right: rc.right - pad_x,
                    bottom: y + row_h,
                };
                let mut text_w = wide(&row.text);
                DrawTextW(
                    hdc,
                    text_w.as_mut_ptr(),
                    -1,
                    &mut trc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                y += row_h;
            }

            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(pill_brush as _);
            DeleteObject(pill_pen as _);
        }

        // Подсказка внизу
        y += scale(10, dpi);
        let footer_h = scale(16, dpi);
        SelectObject(hdc, font_footer as _);
        SetTextColor(hdc, muted);
        let mod_text = if data.mod_label.is_empty() {
            "Alt"
        } else {
            data.mod_label.as_str()
        };
        let hint = if actual == 0 {
            "Esc — закрыть".to_string()
        } else {
            format!("Отпустите {mod_text} — вставить · Backspace — меньше · Esc — отмена")
        };
        let mut frc = RECT {
            left: pad_x,
            top: y,
            right: rc.right - pad_x,
            bottom: y + footer_h,
        };
        let mut hint_w = wide(&hint);
        DrawTextW(
            hdc,
            hint_w.as_mut_ptr(),
            -1,
            &mut frc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        SelectObject(hdc, old_font);
        DeleteObject(font_header as _);
        DeleteObject(font_row as _);
        DeleteObject(font_badge as _);
        DeleteObject(font_footer as _);
        EndPaint(hwnd, &ps);
    }

    unsafe extern "system" fn hud_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint_hud(hwnd);
                0
            }
            WM_APP_HUD_REFRESH => {
                let data = HUD_DATA
                    .get()
                    .and_then(|m| m.lock().ok().map(|d| d.clone()))
                    .unwrap_or_default();
                layout_and_show_hud(hwnd, &data);
                0
            }
            WM_APP_HUD_HIDE => {
                ShowWindow(hwnd, SW_HIDE);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn spawn_hud_thread() {
        std::thread::spawn(move || unsafe {
            let class_name = wide("SnipcastQuickPasteHud");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
                lpfnWndProc: Some(hud_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: std::ptr::null_mut(),
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                class_name.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                360,
                120,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &DWMWCP_ROUND as *const _ as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            HUD_HWND.store(hwnd as usize, SeqCst);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
    }

    fn post_hud_hide() {
        if let Some(lock) = HUD_DATA.get() {
            if let Ok(mut d) = lock.lock() {
                d.visible = false;
            }
        }
        let hwnd = HUD_HWND.load(SeqCst);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_APP_HUD_HIDE, 0, 0);
            }
        }
    }

    fn post_hud_update(data: HudData) {
        let lock = HUD_DATA.get_or_init(|| Mutex::new(HudData::default()));
        if let Ok(mut guard) = lock.lock() {
            *guard = data;
        }
        let hwnd = HUD_HWND.load(SeqCst);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_APP_HUD_REFRESH, 0, 0);
            }
        }
    }

    fn install(app: &AppHandle) -> Result<(), String> {
        WORKER_READY
            .get_or_init(|| {
                let _ = HUD_DATA.get_or_init(|| Mutex::new(HudData::default()));
                let _ = BINDING_LABEL.get_or_init(|| Mutex::new("Alt".into()));
                spawn_hud_thread();

                let (sender, receiver) = mpsc::sync_channel::<WorkerMsg>(64);
                CONTEXT
                    .set(HookContext { sender })
                    .map_err(|_| "Обработчик быстрой вставки уже запущен".to_string())?;

                let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
                std::thread::spawn(move || unsafe {
                    let hook = SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(keyboard_hook),
                        std::ptr::null_mut(),
                        0,
                    );
                    if hook.is_null() {
                        let _ = ready_tx.send(Err(format!(
                            "Не удалось включить быструю мультивставку: {}",
                            std::io::Error::last_os_error()
                        )));
                        return;
                    }
                    let _ = ready_tx.send(Ok(()));
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    UnhookWindowsHookEx(hook);
                });
                ready_rx
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .map_err(|e| e.to_string())??;

                let app_handle = app.clone();
                std::thread::spawn(move || {
                    while let Ok(msg) = receiver.recv() {
                        match msg {
                            WorkerMsg::Start => {
                                send_menu_mask();
                                crate::refresh_paste_target(&app_handle);
                            }
                            WorkerMsg::Update {
                                count,
                                mod_label,
                                foreground,
                            } => {
                                send_menu_mask();
                                let app_hide = app_handle.clone();
                                let _ = app_handle.run_on_main_thread(move || {
                                    crate::commands::hide(&app_hide);
                                });
                                let requested = count as usize;
                                let (items, total) =
                                    crate::commands::history::recent_clips(&app_handle, requested)
                                        .unwrap_or_default();
                                post_hud_update(HudData {
                                    visible: true,
                                    dark: is_dark_theme(&app_handle),
                                    requested,
                                    total,
                                    mod_label,
                                    foreground,
                                    items,
                                });
                            }
                            WorkerMsg::HideHud => {
                                post_hud_hide();
                            }
                            WorkerMsg::CommitOpen => {
                                post_hud_hide();
                                let app_open = app_handle.clone();
                                let _ = app_handle.run_on_main_thread(move || {
                                    if let Err(e) = crate::commands::execute(&app_open, "clipboard")
                                    {
                                        crate::commands::report(&app_open, e);
                                    }
                                });
                            }
                            WorkerMsg::CommitPaste { count } => {
                                post_hud_hide();
                                let app_paste = app_handle.clone();
                                tauri::async_runtime::spawn(async move {
                                    if let Err(e) = crate::commands::history::paste_recent(
                                        app_paste.clone(),
                                        count as usize,
                                    )
                                    .await
                                    {
                                        crate::commands::report(&app_paste, e);
                                    }
                                });
                            }
                        }
                    }
                });
                Ok(())
            })
            .clone()
    }

    pub fn configure(app: &AppHandle, binding: Option<ChordBinding>) -> Result<bool, String> {
        let Some(binding) = binding else {
            TARGET_PACK.store(0, SeqCst);
            post_hud_hide();
            return Ok(false);
        };
        install(app)?;
        if let Some(lock) = BINDING_LABEL.get() {
            if let Ok(mut label) = lock.lock() {
                *label = binding.mod_label.clone();
            }
        }
        TARGET_PACK.store(pack_binding(&binding), SeqCst);
        PAUSED.store(false, SeqCst);
        Ok(true)
    }

    pub fn pause(paused: bool) {
        PAUSED.store(paused, SeqCst);
        if paused {
            post_hud_hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_clipboard_bindings() {
        let alt_v = parse_binding("Alt+V").unwrap();
        assert_eq!(alt_v.vk, b'V' as u32);
        assert!(!alt_v.extended);
        assert_eq!(alt_v.mods, MOD_ALT);
        assert_eq!(alt_v.mod_label, "Alt");

        let ctrl_shift_v = parse_binding("Control+Shift+V").unwrap();
        assert_eq!(ctrl_shift_v.mods, MOD_CTRL | MOD_SHIFT);
        assert_eq!(ctrl_shift_v.mod_label, "Ctrl+Shift");

        // Без модификатора или с кнопкой мыши — режим серии не включается.
        assert!(parse_binding("F8").is_none());
        assert!(parse_binding("Alt+Mouse4").is_none());
        assert!(parse_binding("").is_none());
    }

    #[test]
    fn single_press_opens_clipboard_window() {
        let b = parse_binding("Alt+V").unwrap();
        let mut m = ChordMachine::default();
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Start);
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);
        // Отпускание Alt при count=1 открывает окно буфера.
        assert_eq!(m.on_key(&b, 0xa4, false, true, true, 0), MachineAction::CommitOpen);
        assert!(!m.is_active());
    }

    #[test]
    fn repeated_v_counts_and_ignores_autorepeat() {
        let b = parse_binding("Alt+V").unwrap();
        let mut m = ChordMachine::default();
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Start);
        // Автоповтор пока V не отпущена не должен увеличивать счётчик.
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Swallow);
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);

        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Update(2));
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Swallow);
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);

        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Update(3));
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);

        assert_eq!(m.on_key(&b, 0xa4, false, true, true, 0), MachineAction::CommitPaste(3));
        assert!(!m.is_active());
    }

    #[test]
    fn backspace_decrements_and_escape_cancels() {
        let b = parse_binding("Alt+V").unwrap();
        let mut m = ChordMachine::default();
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Start);
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Update(2));
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Update(3));
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);

        // Backspace: 3 -> 2
        assert_eq!(m.on_key(&b, VK_BACK, false, false, false, MOD_ALT), MachineAction::Update(2));
        assert_eq!(m.on_key(&b, VK_BACK, false, true, false, MOD_ALT), MachineAction::Swallow);

        // Backspace: 2 -> 1
        assert_eq!(m.on_key(&b, VK_BACK, false, false, false, MOD_ALT), MachineAction::BackToOne);
        assert_eq!(m.on_key(&b, VK_BACK, false, true, false, MOD_ALT), MachineAction::Swallow);

        // Esc отменяет серию полностью
        assert_eq!(m.on_key(&b, VK_ESCAPE, false, false, false, MOD_ALT), MachineAction::Cancel { swallow: true });
        assert_eq!(m.on_key(&b, VK_ESCAPE, false, true, false, MOD_ALT), MachineAction::Swallow);
        assert_eq!(m.on_key(&b, 0xa4, false, true, true, 0), MachineAction::CommitNothing);
    }

    #[test]
    fn unrelated_key_cancels_and_passes_through() {
        let b = parse_binding("Alt+V").unwrap();
        let mut m = ChordMachine::default();
        assert_eq!(m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT), MachineAction::Start);
        assert_eq!(m.on_key(&b, b'V' as u32, false, true, false, MOD_ALT), MachineAction::Swallow);
        // Например, Alt+Tab
        assert_eq!(m.on_key(&b, 0x09, false, false, false, MOD_ALT), MachineAction::Cancel { swallow: false });
        assert_eq!(m.on_key(&b, 0xa4, false, true, true, 0), MachineAction::CommitNothing);
    }

    #[test]
    fn extra_modifier_does_not_trigger() {
        let b = parse_binding("Alt+V").unwrap();
        let mut m = ChordMachine::default();
        assert_eq!(
            m.on_key(&b, b'V' as u32, false, false, false, MOD_ALT | MOD_CTRL),
            MachineAction::Pass
        );
        assert!(!m.is_active());
    }

    #[test]
    fn pluralization_ru() {
        assert_eq!(plural_items_ru(1), "элемент");
        assert_eq!(plural_items_ru(2), "элемента");
        assert_eq!(plural_items_ru(4), "элемента");
        assert_eq!(plural_items_ru(5), "элементов");
        assert_eq!(plural_items_ru(11), "элементов");
        assert_eq!(plural_items_ru(12), "элементов");
        assert_eq!(plural_items_ru(21), "элемент");
        assert_eq!(plural_items_ru(22), "элемента");
    }
}
