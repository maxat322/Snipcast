//! Единое хранилище данных Snipcast.
//! Шаблоны: каталог `templates/`, по одному JSON на группу (полная `TemplateGroup`) и манифест `groups.json`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_PALETTE_HOTKEY: &str = "CommandOrControl+Shift+Backslash";
pub const DEFAULT_SCREENSHOT_HOTKEY: &str = "PrintScreen";

/// Быстрое место сохранения скриншотов (для удержания кнопки «Сохранить»).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickLocation {
    pub name: String,
    pub path: String,
}

/// Пресет быстрого скриншота: хоткей → папка/имя/действие.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotPreset {
    /// Стабильный идентификатор (заполняется при сохранении, если пуст).
    #[serde(default)]
    pub id: String,
    pub title: String,
    /// "" — хоткей не назначен (пресет доступен через API по id).
    #[serde(default)]
    pub hotkey: String,
    /// "" — использовать общую папку по умолчанию.
    #[serde(default)]
    pub dir: String,
    /// "" — использовать общий шаблон имени.
    #[serde(default)]
    pub file_template: String,
    /// "save" | "ocr" | "pin"
    #[serde(default = "default_preset_action")]
    pub action: String,
    /// true — открыть оверлей выделения (действие сработает сразу после
    /// выделения); false — беззвучно снять весь экран.
    #[serde(default)]
    pub select: bool,
}

fn default_preset_action() -> String {
    "save".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateChild {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub paste_text: String,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub is_separator: bool,
    #[serde(default)]
    pub children: Option<Vec<TemplateChild>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateRow {
    pub id: String,
    pub title: String,
    pub preview: String,
    #[serde(default)]
    pub paste_text: Option<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub group_title: Option<String>,
    #[serde(default)]
    pub group_color: Option<String>,
    #[serde(default)]
    pub children: Option<Vec<TemplateChild>>,
    #[serde(default)]
    pub is_separator: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default)]
    pub commands: crate::commands::Config,
    #[serde(default)]
    pub text_suggestions: crate::text_suggestions::SuggestionsConfig,
    #[serde(default)]
    pub spellcheck: crate::spellcheck::SpellcheckConfig,
    #[serde(default = "default_palette_hotkey")]
    pub palette_hotkey: String,
    #[serde(default)]
    pub palette_hotkey_secondary: String,
    #[serde(default = "default_autostart")]
    pub autostart: bool,
    #[serde(default = "default_ui_theme")]
    pub theme: String,
    #[serde(default = "default_palette_list_density")]
    pub palette_list_density: String,
    // --- скриншоты ---
    #[serde(default = "default_screenshot_hotkey")]
    pub screenshot_hotkey: String,
    #[serde(default)]
    pub screenshot_hotkey_secondary: String,
    #[serde(default="default_save_action_hotkey")]
    pub screenshot_save_hotkey:String,
    #[serde(default="default_pin_action_hotkey")]
    pub screenshot_pin_hotkey:String,
    #[serde(default="default_copy_action_hotkey")]
    pub screenshot_copy_hotkey:String,
    #[serde(default)]
    pub screenshot_preset_defaults_version:u8,
    #[serde(default)]
    pub screenshot_preset_notice:String,
    /// "png" | "jpeg"
    #[serde(default = "default_screenshot_format")]
    pub screenshot_format: String,
    /// 1..=100, используется только для jpeg
    #[serde(default = "default_screenshot_jpeg_quality")]
    pub screenshot_jpeg_quality: u8,
    /// Шаблон имени файла: {date}, {time}, {datetime}, {n}
    #[serde(default = "default_screenshot_file_template")]
    pub screenshot_file_template: String,
    /// Папка по умолчанию для диалога сохранения; "" — системная папка по умолчанию.
    #[serde(default)]
    pub screenshot_save_dir: String,
    #[serde(default = "default_quick_locations")]
    pub screenshot_quick_locations: Vec<QuickLocation>,
    /// "system" | "paddle"
    #[serde(default = "default_screenshot_ocr_engine")]
    pub screenshot_ocr_engine: String,
    /// "auto" или BCP-47 тег ("ru-RU", "en-US")
    #[serde(default)]
    pub screenshot_ocr_language: String,
    /// "mobile" | "server" — лёгкий быстрый пакет моделей или тяжёлый точный
    #[serde(default = "default_screenshot_ocr_quality")]
    pub screenshot_ocr_quality: String,
    /// Пресеты быстрого скриншота (хоткей/папка/действие).
    #[serde(default)]
    pub screenshot_presets: Vec<ScreenshotPreset>,
    /// Внешний HTTP API на 127.0.0.1 (для скриптов).
    #[serde(default)]
    pub api_enabled: bool,
    #[serde(default = "default_api_port")]
    pub api_port: u16,
    // --- ИИ-агент ---
    /// API-ключ Polza (OpenAI-совместимый API); "" — не задан.
    #[serde(default)]
    pub ai_api_key: String,
    /// Модель для чата по скриншотам.
    #[serde(default = "default_ai_model")]
    pub ai_model: String,
    /// Запасные модели ИИ в порядке приоритета (вызываются при ошибке основной, кроме ошибок баланса).
    #[serde(default = "default_ai_fallback_models")]
    pub ai_fallback_models: Vec<String>,
}

fn default_autostart() -> bool {
    true
}

fn default_palette_hotkey() -> String {
    DEFAULT_PALETTE_HOTKEY.to_string()
}

fn default_ui_theme() -> String {
    "dark".to_string()
}

fn default_palette_list_density() -> String {
    "normal".to_string()
}

fn default_screenshot_hotkey() -> String {
    DEFAULT_SCREENSHOT_HOTKEY.to_string()
}

fn default_save_action_hotkey()->String {"Enter".into()}
fn default_pin_action_hotkey()->String {"Space".into()}
fn default_copy_action_hotkey()->String {"C".into()}
fn default_desktop_preset()->ScreenshotPreset {
    ScreenshotPreset{id:"builtin-fullscreen-desktop".into(),title:"Весь экран на рабочий стол".into(),hotkey:"Alt+PrintScreen".into(),
        dir:default_screenshot_save_dir(),file_template:"Snip {datetime}".into(),action:"save".into(),select:false}
}
fn migrate_screenshot_defaults(cfg:&mut AppConfig)->bool {
    if cfg.screenshot_preset_defaults_version>=1{return false;}
    let preset=default_desktop_preset();
    let equivalent=cfg.screenshot_presets.iter().any(|p|p.id==preset.id || (!p.select && p.action=="save" && p.dir==preset.dir && p.file_template==preset.file_template && p.title==preset.title));
    if !equivalent {
        let mut preset=preset;
        use std::str::FromStr;
        use tauri_plugin_global_shortcut::Shortcut;
        let target=Shortcut::from_str("Alt+PrintScreen").ok();
        let occupied=cfg.screenshot_presets.iter().map(|p|p.hotkey.as_str()).chain([cfg.palette_hotkey.as_str(),cfg.screenshot_hotkey.as_str(),cfg.palette_hotkey_secondary.as_str(),cfg.screenshot_hotkey_secondary.as_str()])
            .any(|h|!h.is_empty()&&Shortcut::from_str(h).ok()==target);
        if occupied {preset.hotkey.clear();cfg.screenshot_preset_notice="Alt+PrintScreen уже используется. Стандартный пресет добавлен без горячей клавиши.".into();}
        cfg.screenshot_presets.push(preset);
    }
    cfg.screenshot_preset_defaults_version=1;true
}
fn default_screenshot_format() -> String {
    "png".to_string()
}

fn default_screenshot_jpeg_quality() -> u8 {
    90
}

fn default_screenshot_file_template() -> String {
    "Snip {datetime}".to_string()
}

/// Папка сохранения по умолчанию — рабочий стол.
fn default_screenshot_save_dir() -> String {
    dirs::desktop_dir()
        .or_else(dirs::home_dir)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn default_quick_locations() -> Vec<QuickLocation> {
    let mut out = Vec::new();
    if let Some(desktop) = dirs::desktop_dir() {
        out.push(QuickLocation {
            name: "Рабочий стол".to_string(),
            path: desktop.to_string_lossy().into_owned(),
        });
    }
    out
}

fn default_screenshot_ocr_engine() -> String {
    // Paddle быстрого качества — лучший баланс скорости и точности.
    "paddle".to_string()
}

fn default_screenshot_ocr_quality() -> String {
    "mobile".to_string()
}

fn default_api_port() -> u16 {
    52300
}

fn default_ai_model() -> String {
    "openai/gpt-6-luna-pro".to_string()
}

fn default_ai_fallback_models() -> Vec<String> {
    vec![
        "deepseek/deepseek-v4.1-flash-1017".to_string(),
        "z-ai/glm-5.3-flash".to_string(),
        "anthropic/claude-haiku-5.5".to_string(),
    ]
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            commands: crate::commands::Config::default(),
            text_suggestions: crate::text_suggestions::SuggestionsConfig::default(),
            spellcheck: crate::spellcheck::SpellcheckConfig::default(),
            palette_hotkey: DEFAULT_PALETTE_HOTKEY.to_string(),
            palette_hotkey_secondary: String::new(),
            autostart: true,
            theme: default_ui_theme(),
            palette_list_density: default_palette_list_density(),
            screenshot_hotkey: default_screenshot_hotkey(),
            screenshot_hotkey_secondary: String::new(),
            screenshot_save_hotkey:default_save_action_hotkey(),
            screenshot_pin_hotkey:default_pin_action_hotkey(),
            screenshot_copy_hotkey:default_copy_action_hotkey(),
            screenshot_preset_defaults_version:1,
            screenshot_preset_notice:String::new(),
            screenshot_format: default_screenshot_format(),
            screenshot_jpeg_quality: default_screenshot_jpeg_quality(),
            screenshot_file_template: default_screenshot_file_template(),
            screenshot_save_dir: default_screenshot_save_dir(),
            screenshot_quick_locations: default_quick_locations(),
            screenshot_ocr_engine: default_screenshot_ocr_engine(),
            screenshot_ocr_language: String::new(),
            screenshot_ocr_quality: default_screenshot_ocr_quality(),
            screenshot_presets: vec![default_desktop_preset()],
            api_enabled: false,
            api_port: default_api_port(),
            ai_api_key: String::new(),
            ai_model: default_ai_model(),
            ai_fallback_models: default_ai_fallback_models(),
        }
    }
}

/// Токен внешнего API: файл `api-token` рядом с конфигом.
/// Создаётся при первом включении API; скрипты читают его оттуда.
pub fn api_token_path() -> PathBuf {
    snipcast_base_dir().join("api-token")
}

pub fn ensure_api_token() -> Result<String, String> {
    let path = api_token_path();
    if let Ok(existing) = fs::read_to_string(&path) {
        let t = existing.trim().to_string();
        if !t.is_empty() {
            return Ok(t);
        }
    }
    fs::create_dir_all(snipcast_base_dir()).map_err(|e| e.to_string())?;
    // 32 hex-символа из sha256(время + pid) — достаточно для локального API,
    // отдельный генератор случайности не нужен.
    let seed = format!(
        "{}|{}|{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
        std::process::id(),
        path.display(),
    );
    let hex = format!("{:x}", Sha256::digest(seed.as_bytes()));
    let token = hex[..32].to_string();
    fs::write(&path, &token).map_err(|e| format!("запись {}: {e}", path.display()))?;
    Ok(token)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathsDto {
    pub base_dir: String,
    pub config_path: String,
    pub variables_path: String,
    pub files_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TemplateNode {
    #[serde(rename = "template")]
    Template {
        id: String,
        title: String,
        content: String,
    },
    #[serde(rename = "folder")]
    Folder {
        id: String,
        title: String,
        items: Vec<TemplateNode>,
    },
    #[serde(rename = "separator")]
    Separator { id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateGroup {
    pub id: String,
    pub title: String,
    pub color: String,
    #[serde(default)]
    pub is_master: bool,
    #[serde(default)]
    pub items: Vec<TemplateNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_source_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateStore {
    #[serde(default = "default_template_store_version")]
    pub version: u32,
    #[serde(default)]
    pub groups: Vec<TemplateGroup>,
}

fn default_template_store_version() -> u32 {
    1
}

fn default_template_store() -> TemplateStore {
    TemplateStore {
        version: 1,
        groups: vec![],
    }
}

pub fn snipcast_base_dir() -> PathBuf {
    // Переопределение папки данных: нужно для тестов и удобно для портативного запуска.
    if let Some(dir) = std::env::var_os("SNIPCAST_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }

    #[cfg(windows)]
    {
        PathBuf::from(r"C:\Snipcast")
    }
    #[cfg(target_os = "macos")]
    {
        dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Snipcast")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".snipcast")
    }
}

pub fn config_path() -> PathBuf {
    snipcast_base_dir().join("config.json")
}

pub fn spellcheck_dict_path() -> PathBuf {
    snipcast_base_dir().join("spellcheck_dict.txt")
}

pub fn spellcheck_legacy_dict_json_path() -> PathBuf {
    snipcast_base_dir().join("spellcheck_dict.json")
}

pub fn spellcheck_replace_path() -> PathBuf {
    snipcast_base_dir().join("spellcheck_replace.txt")
}

pub fn spellcheck_freq_ru_path() -> PathBuf {
    snipcast_base_dir().join("spellcheck_freq_ru.txt")
}

pub fn spellcheck_freq_en_path() -> PathBuf {
    snipcast_base_dir().join("spellcheck_freq_en.txt")
}

pub fn variables_path() -> PathBuf {
    snipcast_base_dir().join("variables.json")
}

pub fn templates_path() -> PathBuf {
    snipcast_base_dir().join("templates.json")
}

pub fn template_groups_dir() -> PathBuf {
    snipcast_base_dir().join("templates")
}

pub fn groups_manifest_path() -> PathBuf {
    template_groups_dir().join("groups.json")
}

pub fn backups_dir() -> PathBuf {
    snipcast_base_dir().join("backups")
}

/// Сколько последних копий каждого файла держим в `backups/`.
const BACKUP_KEEP: usize = 5;

/// Атомарная запись файла.
///
/// Пишем во временный файл рядом, принудительно сбрасываем его на диск (`sync_all`)
/// и только потом атомарно подменяем целевой файл. При обрыве питания или краше
/// на месте остаётся либо прежний целый файл, либо новый целиком — но никогда
/// не обрезанный и не забитый нулями.
fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("нет родительской папки у {}", path.display()))?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;

    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data".to_string());
    let tmp = dir.join(format!(".{file_name}.tmp"));

    {
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(contents.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }

    backup_existing(path);

    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Откладывает текущую версию файла в `backups/` перед перезаписью.
/// Защищает от логической порчи (запись валидных, но неверных данных),
/// поэтому ошибки здесь не критичны и не прерывают сохранение.
fn backup_existing(path: &Path) {
    if !path.exists() {
        return;
    }
    let file_name = match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => return,
    };
    let dir = backups_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if fs::copy(path, dir.join(format!("{file_name}.{stamp}.bak"))).is_ok() {
        prune_backups(&dir, &file_name);
    }
}

/// Оставляет только последние `BACKUP_KEEP` копий конкретного файла.
fn prune_backups(dir: &Path, file_name: &str) {
    let prefix = format!("{file_name}.");
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    let mut mine: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_string_lossy().into_owned();
            let rest = name.strip_prefix(&prefix)?.strip_suffix(".bak")?;
            Some((rest.parse::<u64>().unwrap_or(0), p))
        })
        .collect();
    if mine.len() <= BACKUP_KEEP {
        return;
    }
    mine.sort_by_key(|(stamp, _)| *stamp);
    let excess = mine.len() - BACKUP_KEEP;
    for (_, p) in mine.into_iter().take(excess) {
        let _ = fs::remove_file(p);
    }
}

/// Убирает файл в `backups/orphaned/` вместо безвозвратного удаления.
/// Пользовательские данные не удаляем никогда — только переносим.
fn quarantine_file(path: &Path) {
    let file_name = match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => return,
    };
    let dir = backups_dir().join("orphaned");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let target = dir.join(format!("{file_name}.{stamp}"));
    if fs::rename(path, &target).is_err() {
        let _ = fs::copy(path, &target).map(|_| fs::remove_file(path));
    }
}

pub fn init_data_tree() -> Result<(), String> {
    let base = snipcast_base_dir();
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;

    if !config_path().exists() {
        save_config(&AppConfig::default())?;
    }

    if !variables_path().exists() {
        let vars: serde_json::Map<String, serde_json::Value> = serde_json::json!({
            "user": "Алексей",
            "mail": "alex@example.com"
        })
        .as_object()
        .unwrap()
        .clone();
        save_variables_map(&vars)?;
    }

    let manifest = groups_manifest_path();
    let legacy = templates_path();
    if !manifest.exists() && !legacy.exists() {
        save_template_store(&default_template_store())?;
    }

    let _ = crate::template_files::ensure_template_files_dir();

    Ok(())
}

pub(crate) fn migrate_main_palette(cfg: &mut AppConfig) -> bool {
    cfg.commands.items.remove("unified").is_some()
}

pub fn load_config() -> Result<AppConfig, String> {
    let p = config_path();
    if !p.exists() {
        return Ok(AppConfig::default());
    }
    let s = fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let raw:serde_json::Value=serde_json::from_str(&s).map_err(|e|e.to_string())?;
    let command_palette_retired = raw.get("commands").and_then(|v|v.get("hotkey")).is_some();
    let mut cfg:AppConfig=serde_json::from_value(raw).map_err(|e|e.to_string())?;
    let screenshot_migrated = migrate_screenshot_defaults(&mut cfg);
    let palette_migrated = migrate_main_palette(&mut cfg);
    if screenshot_migrated || palette_migrated || command_palette_retired { save_config(&cfg)?; }
    Ok(cfg)
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let s = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    write_atomic(&config_path(), &s)
}

#[cfg(test)]
mod screenshot_defaults_tests {
    use super::*;
    #[test] fn old_config_has_action_defaults(){let cfg:AppConfig=serde_json::from_str("{}").unwrap();assert_eq!(cfg.screenshot_save_hotkey,"Enter");assert_eq!(cfg.screenshot_pin_hotkey,"Space");assert_eq!(cfg.screenshot_copy_hotkey,"C");}
    #[test] fn default_preset_is_fullscreen(){let cfg=AppConfig::default();let p=&cfg.screenshot_presets[0];assert_eq!(p.hotkey,"Alt+PrintScreen");assert_eq!(p.file_template,"Snip {datetime}");assert!(!p.select);assert_eq!(p.dir,default_screenshot_save_dir());}
    #[test] fn migration_is_once_and_preserves_delete(){let mut cfg=AppConfig::default();cfg.screenshot_presets.clear();cfg.screenshot_preset_defaults_version=0;assert!(migrate_screenshot_defaults(&mut cfg));assert_eq!(cfg.screenshot_presets.len(),1);cfg.screenshot_presets.clear();assert!(!migrate_screenshot_defaults(&mut cfg));assert!(cfg.screenshot_presets.is_empty());}
    #[test] fn equivalent_is_not_duplicated(){let mut cfg=AppConfig::default();cfg.screenshot_presets[0].id="user-preset".into();cfg.screenshot_preset_defaults_version=0;migrate_screenshot_defaults(&mut cfg);assert_eq!(cfg.screenshot_presets.len(),1);assert_eq!(cfg.screenshot_presets[0].id,"user-preset");}
    #[test] fn occupied_hotkey_preserves_user_preset(){let mut cfg=AppConfig::default();cfg.screenshot_presets[0].id="custom".into();cfg.screenshot_presets[0].title="My action".into();cfg.screenshot_preset_defaults_version=0;migrate_screenshot_defaults(&mut cfg);assert_eq!(cfg.screenshot_presets[0].hotkey,"Alt+PrintScreen");assert!(cfg.screenshot_presets[1].hotkey.is_empty());assert!(!cfg.screenshot_preset_notice.is_empty());}
}

pub fn load_variables_map() -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let p = variables_path();
    if !p.exists() {
        return Ok(serde_json::Map::new());
    }
    let s = fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&s).map_err(|e| e.to_string())?;
    match v {
        serde_json::Value::Object(m) => Ok(m),
        _ => Err("variables.json must be a JSON object".into()),
    }
}

pub fn save_variables_map(map: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let v = serde_json::Value::Object(map.clone());
    let s = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    write_atomic(&variables_path(), &s)
}

/// Пересобирает список групп, читая `templates/*.json` напрямую.
///
/// Каждый файл группы самодостаточен (внутри свои `id`/`title`/`color`/`items`),
/// поэтому потеря манифеста не должна означать потерю библиотеки шаблонов.
fn rebuild_store_from_group_dir() -> TemplateStore {
    let dir = template_groups_dir();
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(_) => return default_template_store(),
    };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().and_then(|x| x.to_str()) == Some("json")
                && p.file_name().and_then(|n| n.to_str()) != Some("groups.json")
        })
        .collect();
    paths.sort();

    let mut groups: Vec<TemplateGroup> = Vec::new();
    for p in paths {
        match load_group_from_import_path(&p) {
            Ok(mut g) => {
                if g.id.trim().is_empty() {
                    g.id = generated_id("group");
                }
                if g.color.trim().is_empty() {
                    g.color = "#5164f2".to_string();
                }
                g.is_master = false;
                g.master_source_path = None;
                groups.push(g);
            }
            Err(e) => {
                eprintln!("[snipcast] файл группы {} нечитаем: {e}", p.display());
            }
        }
    }

    TemplateStore { version: 1, groups }
}

pub fn load_template_store() -> Result<TemplateStore, String> {
    let manifest_path = groups_manifest_path();
    if manifest_path.exists() {
        match load_template_store_from_group_files() {
            Ok(store) => return Ok(store),
            Err(e) => {
                // Манифест повреждён (обрыв записи, нули после потери питания и т.п.).
                // Восстанавливаем список групп из самих файлов групп.
                eprintln!("[snipcast] манифест групп нечитаем ({e}), пересобираем из файлов групп");
                let rebuilt = rebuild_store_from_group_dir();
                if !rebuilt.groups.is_empty() {
                    save_template_store(&rebuilt)?;
                    return Ok(rebuilt);
                }
                // Ничего прочитать не удалось: возвращаем пустой список, но НИЧЕГО не пишем —
                // иначе перезапись затрёт файлы, которые ещё можно восстановить вручную.
                eprintln!("[snipcast] файлы групп тоже нечитаемы, данные на диске не трогаем");
                return Ok(default_template_store());
            }
        }
    }

    // Миграция со старой схемы `templates.json` (единый файл).
    let legacy = templates_path();
    if legacy.exists() {
        let s = fs::read_to_string(&legacy).map_err(|e| e.to_string())?;
        let mut store: TemplateStore = serde_json::from_str(&s).map_err(|e| e.to_string())?;
        if store.groups.is_empty() {
            store = default_template_store();
        }
        save_template_store(&store)?;
        return Ok(store);
    }

    let store = default_template_store();
    save_template_store(&store)?;
    Ok(store)
}

pub fn save_template_store(store: &TemplateStore) -> Result<(), String> {
    fs::create_dir_all(template_groups_dir()).map_err(|e| e.to_string())?;

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct GroupManifestEntry {
        id: String,
        title: String,
        color: String,
        is_master: bool,
        #[serde(skip_serializing_if = "String::is_empty")]
        file: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        master_source_path: Option<String>,
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct GroupsManifest {
        version: u32,
        groups: Vec<GroupManifestEntry>,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct PersistedGroupFile<'a> {
        id: &'a str,
        title: &'a str,
        color: &'a str,
        items: &'a [TemplateNode],
    }

    fn sanitize_title_for_filename(title: &str) -> String {
        let trimmed = title.trim();
        let mut out = String::with_capacity(trimmed.chars().count().min(200));
        for ch in trimmed.chars() {
            match ch {
                '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\0' => out.push('_'),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        let out = out
            .trim_end_matches(|c: char| c.is_whitespace() || c == '.')
            .to_string();
        const MAX_CHARS: usize = 180;
        let out: String = if out.chars().count() > MAX_CHARS {
            out.chars().take(MAX_CHARS).collect()
        } else {
            out
        };
        if out.is_empty() {
            "group".to_string()
        } else {
            out
        }
    }

    fn unique_group_filename(title: &str, used: &mut std::collections::HashSet<String>) -> String {
        let stem = sanitize_title_for_filename(title);
        let mut n = 0u32;
        loop {
            let file = if n == 0 {
                format!("{stem}.json")
            } else {
                format!("{stem}_{}.json", n + 1)
            };
            if used.insert(file.clone()) {
                return file;
            }
            n += 1;
        }
    }

    let mut manifest_groups: Vec<GroupManifestEntry> = Vec::new();
    let mut keep_files: std::collections::HashSet<String> = std::collections::HashSet::new();
    keep_files.insert("groups.json".to_string());
    let mut used_filenames: std::collections::HashSet<String> = std::collections::HashSet::new();

    for g in &store.groups {
        let linked_master = g.is_master
            && g.master_source_path
                .as_ref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);

        if linked_master {
            let src = g.master_source_path.clone().unwrap();
            manifest_groups.push(GroupManifestEntry {
                id: g.id.clone(),
                title: g.title.clone(),
                color: g.color.clone(),
                is_master: true,
                file: String::new(),
                master_source_path: Some(src),
            });
            continue;
        }

        let file = unique_group_filename(&g.title, &mut used_filenames);
        keep_files.insert(file.clone());
        manifest_groups.push(GroupManifestEntry {
            id: g.id.clone(),
            title: g.title.clone(),
            color: g.color.clone(),
            is_master: false,
            file: file.clone(),
            master_source_path: None,
        });
        let body = PersistedGroupFile {
            id: g.id.as_str(),
            title: g.title.as_str(),
            color: g.color.as_str(),
            items: g.items.as_slice(),
        };
        let s = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
        write_atomic(&template_groups_dir().join(&file), &s)?;
    }

    // Файлы групп, которых больше нет в манифесте, убираем в карантин, а не удаляем:
    // если манифест окажется повреждён, данные всё ещё можно достать.
    if let Ok(rd) = fs::read_dir(template_groups_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if keep_files.contains(&name) {
                continue;
            }
            quarantine_file(&p);
        }
    }

    let manifest = GroupsManifest {
        version: 1,
        groups: manifest_groups,
    };
    let manifest_s = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    write_atomic(&groups_manifest_path(), &manifest_s)?;

    // Поддержка миграции: legacy файл убираем в карантин после успешной записи новой схемы.
    let legacy = templates_path();
    if legacy.exists() {
        quarantine_file(&legacy);
    }

    Ok(())
}

fn load_template_store_from_group_files() -> Result<TemplateStore, String> {
    #[derive(Debug, Clone, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct GroupManifestEntry {
        id: String,
        title: String,
        color: String,
        #[serde(default)]
        is_master: bool,
        #[serde(default)]
        file: String,
        #[serde(default)]
        master_source_path: Option<String>,
    }

    #[derive(Debug, Clone, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct GroupItemsFile {
        #[serde(default)]
        #[allow(dead_code)]
        version: u32,
        #[serde(default)]
        items: Vec<TemplateNode>,
    }

    #[derive(Debug, Clone, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct GroupsManifest {
        #[serde(default)]
        #[allow(dead_code)]
        version: u32,
        #[serde(default)]
        groups: Vec<GroupManifestEntry>,
    }

    fn normalize_group_color(mut g: TemplateGroup) -> TemplateGroup {
        if g.color.trim().is_empty() {
            g.color = "#5164f2".to_string();
        }
        g
    }

    let ms = fs::read_to_string(groups_manifest_path()).map_err(|e| e.to_string())?;
    let manifest: GroupsManifest = serde_json::from_str(&ms).map_err(|e| e.to_string())?;
    let mut groups = Vec::new();
    for g in manifest.groups {
        let ext = g
            .master_source_path
            .clone()
            .filter(|s| !s.trim().is_empty());

        if g.is_master && ext.is_some() {
            let path_str = ext.unwrap();
            let pb = PathBuf::from(&path_str);
            match load_group_from_import_path(&pb) {
                Ok(mut loaded) => {
                    loaded.id = g.id.clone();
                    loaded.is_master = true;
                    loaded.master_source_path = Some(path_str);
                    groups.push(normalize_group_color(loaded));
                }
                Err(_) => {
                    groups.push(normalize_group_color(TemplateGroup {
                        id: g.id,
                        title: g.title,
                        color: g.color,
                        is_master: true,
                        items: vec![],
                        master_source_path: Some(path_str),
                    }));
                }
            }
            continue;
        }

        if g.file.trim().is_empty() {
            groups.push(normalize_group_color(TemplateGroup {
                id: g.id,
                title: g.title,
                color: g.color,
                is_master: false,
                items: vec![],
                master_source_path: None,
            }));
            continue;
        }

        let file_path = template_groups_dir().join(&g.file);
        if !file_path.exists() {
            groups.push(normalize_group_color(TemplateGroup {
                id: g.id,
                title: g.title,
                color: g.color,
                is_master: false,
                items: vec![],
                master_source_path: None,
            }));
            continue;
        }
        let raw = fs::read_to_string(&file_path).map_err(|e| e.to_string())?;
        if let Ok(mut file_group) = serde_json::from_str::<TemplateGroup>(&raw) {
            file_group.id = g.id.clone();
            file_group.is_master = false;
            file_group.master_source_path = None;
            groups.push(normalize_group_color(file_group));
            continue;
        }
        if let Ok(parsed) = serde_json::from_str::<GroupItemsFile>(&raw) {
            groups.push(normalize_group_color(TemplateGroup {
                id: g.id,
                title: g.title,
                color: g.color,
                is_master: false,
                items: parsed.items,
                master_source_path: None,
            }));
            continue;
        }
        if let Ok(arr) = serde_json::from_str::<Vec<TemplateNode>>(&raw) {
            groups.push(normalize_group_color(TemplateGroup {
                id: g.id,
                title: g.title,
                color: g.color,
                is_master: false,
                items: arr,
                master_source_path: None,
            }));
            continue;
        }
        groups.push(normalize_group_color(TemplateGroup {
            id: g.id,
            title: g.title,
            color: g.color,
            is_master: false,
            items: vec![],
            master_source_path: None,
        }));
    }

    if groups.is_empty() {
        return Ok(default_template_store());
    }

    Ok(TemplateStore { version: 1, groups })
}

fn generated_id(prefix: &str) -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{prefix}-{ms}")
}

fn stem_title_or(path: &Path, fallback: &str) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn parse_group_from_json_value(value: &serde_json::Value, path: &Path) -> Result<TemplateGroup, String> {
    if let Ok(mut g) = serde_json::from_value::<TemplateGroup>(value.clone()) {
        g.master_source_path = None;
        return Ok(g);
    }
    if let Ok(store) = serde_json::from_value::<TemplateStore>(value.clone()) {
        let mut g = store
            .groups
            .into_iter()
            .next()
            .ok_or_else(|| "В файле нет групп".to_string())?;
        g.master_source_path = None;
        return Ok(g);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacyItems {
        #[serde(default)]
        items: Vec<TemplateNode>,
    }
    if let Ok(legacy) = serde_json::from_value::<LegacyItems>(value.clone()) {
        return Ok(TemplateGroup {
            id: generated_id("group"),
            title: stem_title_or(path, "group"),
            color: "#5164f2".to_string(),
            is_master: false,
            items: legacy.items,
            master_source_path: None,
        });
    }
    if let Ok(nodes) = serde_json::from_value::<Vec<TemplateNode>>(value.clone()) {
        return Ok(TemplateGroup {
            id: generated_id("group"),
            title: stem_title_or(path, "group"),
            color: "#5164f2".to_string(),
            is_master: false,
            items: nodes,
            master_source_path: None,
        });
    }
    Err("Неподдерживаемый формат JSON группы шаблонов".into())
}

fn load_group_from_import_path(path: &Path) -> Result<TemplateGroup, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    parse_group_from_json_value(&value, path)
}

pub fn import_master_group_from_file(path: &str) -> Result<TemplateGroup, String> {
    let p = PathBuf::from(path);
    let mut parsed = load_group_from_import_path(&p)?;
    let id = {
        let t = parsed.id.trim();
        if t.is_empty() {
            generated_id("group")
        } else {
            parsed.id.clone()
        }
    };
    parsed.id = id;
    parsed.is_master = true;
    if parsed.color.trim().is_empty() {
        parsed.color = "#5164f2".to_string();
    }
    parsed.master_source_path = None;
    Ok(parsed)
}

pub fn import_template_group_from_file(path: &str) -> Result<TemplateGroup, String> {
    let p = PathBuf::from(path);
    let mut parsed = load_group_from_import_path(&p)?;
    let id = {
        let t = parsed.id.trim();
        if t.is_empty() {
            generated_id("group")
        } else {
            parsed.id.clone()
        }
    };
    parsed.id = id;
    parsed.is_master = false;
    if parsed.color.trim().is_empty() {
        parsed.color = "#5164f2".to_string();
    }
    parsed.master_source_path = None;
    Ok(parsed)
}

pub fn export_template_group_to_file(group_id: &str, path: &str) -> Result<(), String> {
    let store = load_template_store()?;
    let group = store
        .groups
        .iter()
        .find(|g| g.id == group_id)
        .ok_or_else(|| "Группа не найдена".to_string())?;
    if group.is_master {
        return Err("Нельзя экспортировать мастер-группу".to_string());
    }
    let mut export_group = group.clone();
    export_group.is_master = false;
    export_group.master_source_path = None;
    let json = serde_json::to_string_pretty(&export_group).map_err(|e| e.to_string())?;
    write_atomic(Path::new(path), &json)
}

fn preview_from_body(body: &str) -> String {
    let line = body.lines().next().unwrap_or("").trim();
    const MAX: usize = 120;
    let count = line.chars().count();
    if count > MAX {
        line.chars().take(MAX).collect::<String>() + "…"
    } else {
        line.to_string()
    }
}

fn first_preview_in_children(children: &[TemplateChild]) -> String {
    for c in children {
        if c.is_separator {
            continue;
        }
        if let Some(ref subs) = c.children {
            let p = first_preview_in_children(subs);
            if !p.is_empty() {
                return p;
            }
        } else if !c.preview.is_empty() {
            return c.preview.clone();
        }
    }
    String::new()
}

fn node_to_child(group: &TemplateGroup, node: &TemplateNode) -> TemplateChild {
    match node {
        TemplateNode::Template { id, title, content } => TemplateChild {
            id: format!("{}:{id}", group.id),
            title: title.clone(),
            preview: preview_from_body(content),
            paste_text: content.clone(),
            group_id: Some(group.id.clone()),
            is_separator: false,
            children: None,
        },
        TemplateNode::Separator { id } => TemplateChild {
            id: format!("{}:sep:{id}", group.id),
            title: String::new(),
            preview: String::new(),
            paste_text: String::new(),
            group_id: Some(group.id.clone()),
            is_separator: true,
            children: None,
        },
        TemplateNode::Folder { id, title, items } => {
            let children: Vec<TemplateChild> = items.iter().map(|n| node_to_child(group, n)).collect();
            TemplateChild {
                id: format!("{}:folder:{id}", group.id),
                title: title.clone(),
                preview: first_preview_in_children(&children),
                paste_text: String::new(),
                group_id: Some(group.id.clone()),
                is_separator: false,
                children: Some(children),
            }
        }
    }
}

fn node_to_row(group: &TemplateGroup, node: &TemplateNode) -> TemplateRow {
    match node {
        TemplateNode::Template { id, title, content } => TemplateRow {
            id: format!("{}:{id}", group.id),
            title: title.clone(),
            preview: preview_from_body(content),
            paste_text: Some(content.clone()),
            group_id: Some(group.id.clone()),
            group_title: Some(group.title.clone()),
            group_color: Some(group.color.clone()),
            children: None,
            is_separator: false,
        },
        TemplateNode::Separator { id } => TemplateRow {
            id: format!("{}:sep:{id}", group.id),
            title: "—".to_string(),
            preview: String::new(),
            paste_text: None,
            group_id: Some(group.id.clone()),
            group_title: Some(group.title.clone()),
            group_color: Some(group.color.clone()),
            children: None,
            is_separator: true,
        },
        TemplateNode::Folder { id, title, items } => {
            let children: Vec<TemplateChild> = items.iter().map(|n| node_to_child(group, n)).collect();
            TemplateRow {
                id: format!("{}:folder:{id}", group.id),
                title: title.clone(),
                preview: first_preview_in_children(&children),
                paste_text: None,
                group_id: Some(group.id.clone()),
                group_title: Some(group.title.clone()),
                group_color: Some(group.color.clone()),
                children: Some(children),
                is_separator: false,
            }
        }
    }
}

pub fn load_all_templates(_config: &AppConfig) -> Result<Vec<TemplateRow>, String> {
    let store = load_template_store()?;
    let mut rows = Vec::new();
    for group in &store.groups {
        for item in &group.items {
            rows.push(node_to_row(group, item));
        }
    }
    Ok(rows)
}

pub fn paths_dto(_config: &AppConfig) -> PathsDto {
    PathsDto {
        base_dir: snipcast_base_dir().to_string_lossy().into(),
        config_path: config_path().to_string_lossy().into(),
        variables_path: variables_path().to_string_lossy().into(),
        files_dir: crate::template_files::template_files_dir()
            .to_string_lossy()
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn main_palette_migration_removes_only_experimental_shortcut() {
        let mut cfg = AppConfig::default();
        cfg.palette_hotkey = "Shift+Backslash".into();
        cfg.commands.items.insert("unified".into(), crate::commands::ItemConfig {
            hotkey: "Control+T".into(), ..Default::default()
        });
        let mut expected = cfg.clone();
        expected.commands.items.remove("unified");
        assert!(migrate_main_palette(&mut cfg));
        assert_eq!(serde_json::to_value(&cfg).unwrap(), serde_json::to_value(&expected).unwrap());
        assert!(!migrate_main_palette(&mut cfg));
    }

    /// Отдельная папка данных на каждый прогон, чтобы тест не трогал реальный `C:\Snipcast`.
    fn setup_temp_data_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("snipcast-test-{tag}-{stamp}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("создать временную папку");
        std::env::set_var("SNIPCAST_DATA_DIR", &dir);
        dir
    }

    fn group_json(id: &str, title: &str, color: &str) -> String {
        serde_json::json!({
            "id": id,
            "title": title,
            "color": color,
            "items": [
                { "type": "template", "id": "t1", "title": "Шаблон", "content": "текст" }
            ]
        })
        .to_string()
    }

    /// Все проверки в одном тесте: переменная окружения общая на процесс,
    /// поэтому параллельные тесты мешали бы друг другу.
    #[test]
    fn data_layer_survives_corruption() {
        // --- 1. Атомарная запись действительно кладёт содержимое на место ---
        let dir = setup_temp_data_dir("atomic");
        let target = dir.join("config.json");
        write_atomic(&target, "{\"a\":1}").expect("атомарная запись");
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"a\":1}");
        // временный файл после себя не оставляем
        assert!(!dir.join(".config.json.tmp").exists(), "временный файл не удалён");

        // --- 2. Перезапись делает резервную копию прежней версии ---
        write_atomic(&target, "{\"a\":2}").expect("вторая запись");
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"a\":2}");
        let backups: Vec<_> = fs::read_dir(backups_dir())
            .expect("папка backups создана")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("config.json."))
            .collect();
        assert_eq!(backups.len(), 1, "должна остаться одна копия прежней версии");
        assert_eq!(
            fs::read_to_string(backups[0].path()).unwrap(),
            "{\"a\":1}",
            "в копии должно лежать прежнее содержимое"
        );

        // --- 3. Обнулённый манифест при целых группах: список восстанавливается ---
        setup_temp_data_dir("heal");
        let tdir = template_groups_dir();
        fs::create_dir_all(&tdir).unwrap();
        fs::write(tdir.join("Мои.json"), group_json("g-1", "Мои", "#5164f2")).unwrap();
        fs::write(tdir.join("Промпты.json"), group_json("g-2", "Промпты", "#20cb2b")).unwrap();
        // ровно та порча, что случилась у пользователя: файл нужной длины из нулей
        fs::write(groups_manifest_path(), vec![0u8; 852]).unwrap();

        let store = load_template_store().expect("загрузка не должна падать");
        let mut titles: Vec<&str> = store.groups.iter().map(|g| g.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, vec!["Мои", "Промпты"], "обе группы должны восстановиться");

        // манифест должен быть перезаписан рабочим
        let manifest = fs::read_to_string(groups_manifest_path()).unwrap();
        assert!(manifest.contains("Промпты"), "манифест пересобран: {manifest}");

        // --- 4. Всё нечитаемо: возвращаем пустой список, но файлы НЕ трогаем ---
        setup_temp_data_dir("nodestroy");
        let tdir = template_groups_dir();
        fs::create_dir_all(&tdir).unwrap();
        fs::write(tdir.join("Выпуски.json"), vec![0u8; 40342]).unwrap();
        fs::write(groups_manifest_path(), vec![0u8; 852]).unwrap();

        let store = load_template_store().expect("загрузка не должна падать");
        assert!(store.groups.is_empty(), "групп быть не должно");
        assert_eq!(
            fs::metadata(tdir.join("Выпуски.json")).unwrap().len(),
            40342,
            "битый файл должен остаться на месте для ручного восстановления"
        );

        std::env::remove_var("SNIPCAST_DATA_DIR");
    }

    #[test]
    fn default_ai_models_match_expected_priority() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.ai_model, "openai/gpt-6-luna-pro");
        assert_eq!(
            cfg.ai_fallback_models,
            vec![
                "deepseek/deepseek-v4.1-flash-1017",
                "z-ai/glm-5.3-flash",
                "anthropic/claude-haiku-5.5",
            ]
        );
        // Legacy JSON without aiFallbackModels should inherit defaults.
        let parsed: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed.ai_model, "openai/gpt-6-luna-pro");
        assert_eq!(parsed.ai_fallback_models, cfg.ai_fallback_models);
    }
}
