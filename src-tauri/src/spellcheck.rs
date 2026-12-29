//! Core spellcheck configuration, decision logic, user dictionary, and session memory.
//! Platform COM spellchecker lives in `spellcheck_windows.rs`.

use crate::data::AppConfig;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tauri_plugin_global_shortcut::{Code, Modifiers};

const MAX_WORD_CHARS: usize = 64;
const MAX_REPLACE_CHARS: usize = 256;
const MAX_DICT_WORDS: usize = 50_000;
const MAX_REPLACE_RULES: usize = 50_000;
const DEFAULT_FREQ_RU: &str = include_str!("../resources/spellcheck_freq_ru.txt");
const DEFAULT_FREQ_EN: &str = include_str!("../resources/spellcheck_freq_en.txt");
const FREQ_POLL_INTERVAL: Duration = Duration::from_secs(2);
const DICT_POLL_INTERVAL: Duration = Duration::from_secs(2);

pub const SPELLCHECK_ENGINE_WINDOWS: &str = "windows";
pub const SPELLCHECK_ENGINE_HUNSPELL: &str = "hunspell";
pub const SPELLCHECK_ENGINE_SYMSPELL: &str = "symspell";
pub const SPELLCHECK_ENGINE_HYBRID: &str = "hybrid";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SpellcheckConfig {
    pub enabled: bool,
    pub engine: String,
    pub trigger_space: bool,
    pub trigger_punctuation: bool,
    pub trigger_enter: bool,
    pub show_popup: bool,
    pub toggle_hotkey: String,
    pub excluded_apps: Vec<String>,
}

impl Default for SpellcheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            engine: SPELLCHECK_ENGINE_WINDOWS.into(),
            trigger_space: true,
            trigger_punctuation: true,
            trigger_enter: false,
            show_popup: true,
            toggle_hotkey: String::new(),
            excluded_apps: vec![
                "code.exe".into(),
                "windowsterminal.exe".into(),
                "cmd.exe".into(),
                "powershell.exe".into(),
                "pwsh.exe".into(),
            ],
        }
    }
}

pub fn validate(cfg: &AppConfig) -> Result<(), String> {
    let s = &cfg.spellcheck;
    if !matches!(
        s.engine.as_str(),
        SPELLCHECK_ENGINE_WINDOWS
            | SPELLCHECK_ENGINE_HUNSPELL
            | SPELLCHECK_ENGINE_SYMSPELL
            | SPELLCHECK_ENGINE_HYBRID
    ) {
        return Err(format!("Неизвестный движок проверки правописания: {}", s.engine));
    }
    if s.excluded_apps.len() > 100 || s.excluded_apps.iter().any(|x| x.len() > 260) {
        return Err("Слишком большой список исключений".into());
    }
    if s.enabled && !(s.trigger_space || s.trigger_punctuation || s.trigger_enter) {
        return Err("Выберите хотя бы один триггер проверки".into());
    }

    let command_hotkeys: Vec<String> = crate::commands::bindings(cfg)
        .into_iter()
        .map(|(_, key)| key)
        .collect();
    let other = cfg
        .screenshot_presets
        .iter()
        .map(|p| p.hotkey.as_str())
        .chain([
            cfg.palette_hotkey.as_str(),
            cfg.screenshot_hotkey.as_str(),
            cfg.palette_hotkey_secondary.as_str(),
            cfg.screenshot_hotkey_secondary.as_str(),
            cfg.screenshot_save_hotkey.as_str(),
            cfg.screenshot_pin_hotkey.as_str(),
            cfg.screenshot_copy_hotkey.as_str(),
            cfg.text_suggestions.toggle_hotkey.as_str(),
        ])
        .chain(command_hotkeys.iter().map(|k| k.as_str()));
    let occupied: Vec<_> = other
        .filter(|h| !h.trim().is_empty())
        .filter_map(|h| crate::mouse_hotkeys::parse(h.trim()).ok())
        .collect();

    let label = "Включение проверки правописания";
    let value = s.toggle_hotkey.trim();
    if !value.is_empty() {
        let sc = crate::mouse_hotkeys::parse(value)
            .map_err(|_| format!("{label}: неверная горячая клавиша"))?;
        if let crate::mouse_hotkeys::Shortcut::Keyboard(keyboard) = sc {
            if keyboard.mods.is_empty()
                && !matches!(
                    keyboard.key,
                    Code::F1
                        | Code::F2
                        | Code::F3
                        | Code::F4
                        | Code::F5
                        | Code::F6
                        | Code::F7
                        | Code::F8
                        | Code::F9
                        | Code::F10
                        | Code::F11
                        | Code::F13
                        | Code::F14
                        | Code::F15
                        | Code::F16
                        | Code::F17
                        | Code::F18
                        | Code::F19
                        | Code::F20
                        | Code::F21
                        | Code::F22
                        | Code::F23
                        | Code::F24
                )
            {
                return Err(format!(
                    "{label}: используйте модификатор или функциональную клавишу"
                ));
            }
            if keyboard.key == Code::F12 || keyboard.mods.contains(Modifiers::SUPER) {
                return Err(format!("{label}: комбинация зарезервирована системой"));
            }
        }
        if occupied.contains(&sc) {
            return Err(format!("{label}: сочетание уже используется в Snipcast"));
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpellPopupView {
    /// `"ambiguous"` | `"corrected"` | `"learn"`
    pub mode: String,
    pub original: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrected: Option<String>,
    pub candidates: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckDecision {
    Valid,
    Skip(&'static str),
    AutoCorrect(String),
    Ambiguous(Vec<String>),
}

pub fn is_trigger_char(c: char, cfg: &SpellcheckConfig) -> bool {
    match c {
        ' ' => cfg.trigger_space,
        '.' | ',' | '!' | '?' | ';' | ':' => cfg.trigger_punctuation,
        '\n' | '\r' => cfg.trigger_enter,
        _ => false,
    }
}

fn is_cyrillic(c: char) -> bool {
    matches!(c, '\u{0400}'..='\u{04FF}' | '\u{0500}'..='\u{052F}')
}

fn is_latin(c: char) -> bool {
    matches!(c, 'A'..='Z' | 'a'..='z' | '\u{00C0}'..='\u{024F}')
}

pub fn should_skip_word(word: &str) -> Option<&'static str> {
    let char_len = word.chars().count();
    if char_len < 3 {
        return Some("too_short");
    }
    if char_len > MAX_WORD_CHARS {
        return Some("too_long");
    }

    let mut alpha_count = 0usize;
    let mut all_upper = true;
    let mut prev_lower = false;
    let mut has_latin = false;
    let mut has_cyrillic = false;

    for c in word.chars() {
        if c.is_numeric() || matches!(c, '_' | '@' | ':' | '/' | '\\' | '.') {
            return Some("special_chars");
        }
        if prev_lower && c.is_uppercase() {
            return Some("camel_case");
        }
        if c.is_alphabetic() {
            alpha_count += 1;
            if !c.is_uppercase() {
                all_upper = false;
            }
            if is_latin(c) {
                has_latin = true;
            } else if is_cyrillic(c) {
                has_cyrillic = true;
            }
        }
        prev_lower = c.is_lowercase();
    }

    if alpha_count == 0 {
        return Some("non_alpha");
    }
    if alpha_count >= 2 && all_upper {
        return Some("all_caps");
    }
    if has_latin && has_cyrillic {
        return Some("mixed_script");
    }

    None
}

pub fn detect_language_tag(word: &str) -> &'static str {
    if word.chars().any(is_cyrillic) {
        "ru-RU"
    } else {
        "en-US"
    }
}

/// True Damerau-Levenshtein distance operating on Unicode scalar values (`char`).
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let len_a = a_chars.len();
    let len_b = b_chars.len();
    if len_a == 0 {
        return len_b;
    }
    if len_b == 0 {
        return len_a;
    }

    let max_dist = len_a + len_b;
    let mut d = vec![vec![0usize; len_b + 2]; len_a + 2];
    d[0][0] = max_dist;
    for i in 0..=len_a {
        d[i + 1][0] = max_dist;
        d[i + 1][1] = i;
    }
    for j in 0..=len_b {
        d[0][j + 1] = max_dist;
        d[1][j + 1] = j;
    }

    let mut da: HashMap<char, usize> = HashMap::new();
    for i in 1..=len_a {
        let mut db = 0usize;
        for j in 1..=len_b {
            let i1 = *da.get(&b_chars[j - 1]).unwrap_or(&0);
            let j1 = db;
            let cost = if a_chars[i - 1] == b_chars[j - 1] {
                db = j;
                0
            } else {
                1
            };
            d[i + 1][j + 1] = (d[i][j] + cost)
                .min(d[i + 1][j] + 1)
                .min(d[i][j + 1] + 1)
                .min(d[i1][j1] + (i - i1 - 1) + 1 + (j - j1 - 1));
        }
        da.insert(a_chars[i - 1], i);
    }

    d[len_a + 1][len_b + 1]
}

/// Preserves Title Case, ALL CAPS, or lowercase from `original` when applying `replacement`.
pub fn match_case(original: &str, replacement: &str) -> String {
    if replacement.is_empty() {
        return String::new();
    }
    let alphas: Vec<char> = original.chars().filter(|c| c.is_alphabetic()).collect();
    if alphas.is_empty() {
        return replacement.to_string();
    }
    if alphas.len() >= 2 && alphas.iter().all(|c| c.is_uppercase()) {
        return replacement.to_uppercase();
    }
    if alphas[0].is_uppercase() && alphas[1..].iter().all(|c| c.is_lowercase()) {
        let mut chars = replacement.chars();
        return match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
            None => String::new(),
        };
    }
    if alphas.iter().all(|c| c.is_lowercase()) {
        return replacement.to_lowercase();
    }
    replacement.to_string()
}

const COST_STANDARD: i32 = 100;
const COST_TRANSPOSITION: i32 = 40;
const COST_PHONETIC: i32 = 45;
const COST_CONSONANT_PHONETIC: i32 = 70;
const COST_KEYBOARD_ADJACENT: i32 = 50;
const COST_DOUBLE_LETTER: i32 = 50;
const COST_EDGE_DOUBLE_LETTER: i32 = 55;
const COST_INNER_CLUSTER_INSERT: i32 = 68;
const COST_INNER_INSERT: i32 = 75;
const COST_INNER_DELETE: i32 = 80;
const COST_INNER_SYLLABLE_INSERT: i32 = 105;
const COST_EDGE_INSERT_DELETE: i32 = 105;
const MAX_AMBIGUOUS_CANDIDATES: usize = 5;
const PENALTY_FIRST_CHAR: i32 = 45;
const PENALTY_FINAL_CHAR_SUB: i32 = 35;
const BONUS_NATIVE_TITLE_CASE: i32 = -30;
const BONUS_USER_WORD: i32 = -35;
const PENALTY_WHITESPACE: i32 = 20;
const PENALTY_LENGTH_DELTA: i32 = 15;
const TIEBREAKER_PER_RANK: i32 = 3;
const AUTOCORRECT_MAX_SCORE_SHORT: i32 = 95;
const AUTOCORRECT_MAX_SCORE_LONG: i32 = 130;
const AUTOCORRECT_MIN_MARGIN: i32 = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyboardLayout {
    Ru,
    En,
}

/// Returns `(layout, x, y)` in 100x scaled key units with realistic row stagger
/// (`row 0: +0`, `row 1: +25`, `row 2: +75`) so physical 1.5-key Euclidean adjacency
/// matches `dx*dx + dy*dy <= 22_500`.
fn keyboard_pos(c: char) -> Option<(KeyboardLayout, i32, i32)> {
    use KeyboardLayout::{En, Ru};
    let (layout, row, col) = match c {
        // Russian ЙЦУКЕН
        'ё' => return Some((Ru, -100, -100)),
        'й' => (Ru, 0, 0),
        'ц' => (Ru, 0, 1),
        'у' => (Ru, 0, 2),
        'к' => (Ru, 0, 3),
        'е' => (Ru, 0, 4),
        'н' => (Ru, 0, 5),
        'г' => (Ru, 0, 6),
        'ш' => (Ru, 0, 7),
        'щ' => (Ru, 0, 8),
        'з' => (Ru, 0, 9),
        'х' => (Ru, 0, 10),
        'ъ' => (Ru, 0, 11),
        'ф' => (Ru, 1, 0),
        'ы' => (Ru, 1, 1),
        'в' => (Ru, 1, 2),
        'а' => (Ru, 1, 3),
        'п' => (Ru, 1, 4),
        'р' => (Ru, 1, 5),
        'о' => (Ru, 1, 6),
        'л' => (Ru, 1, 7),
        'д' => (Ru, 1, 8),
        'ж' => (Ru, 1, 9),
        'э' => (Ru, 1, 10),
        'я' => (Ru, 2, 0),
        'ч' => (Ru, 2, 1),
        'с' => (Ru, 2, 2),
        'м' => (Ru, 2, 3),
        'и' => (Ru, 2, 4),
        'т' => (Ru, 2, 5),
        'ь' => (Ru, 2, 6),
        'б' => (Ru, 2, 7),
        'ю' => (Ru, 2, 8),
        // English QWERTY
        'q' => (En, 0, 0),
        'w' => (En, 0, 1),
        'e' => (En, 0, 2),
        'r' => (En, 0, 3),
        't' => (En, 0, 4),
        'y' => (En, 0, 5),
        'u' => (En, 0, 6),
        'i' => (En, 0, 7),
        'o' => (En, 0, 8),
        'p' => (En, 0, 9),
        'a' => (En, 1, 0),
        's' => (En, 1, 1),
        'd' => (En, 1, 2),
        'f' => (En, 1, 3),
        'g' => (En, 1, 4),
        'h' => (En, 1, 5),
        'j' => (En, 1, 6),
        'k' => (En, 1, 7),
        'l' => (En, 1, 8),
        'z' => (En, 2, 0),
        'x' => (En, 2, 1),
        'c' => (En, 2, 2),
        'v' => (En, 2, 3),
        'b' => (En, 2, 4),
        'n' => (En, 2, 5),
        'm' => (En, 2, 6),
        _ => return None,
    };
    let stagger = match row {
        0 => 0,
        1 => 25,
        _ => 75,
    };
    Some((layout, col * 100 + stagger, row * 100))
}

fn is_keyboard_adjacent(a: char, b: char) -> bool {
    if a == b {
        return false;
    }
    let (Some((la, xa, ya)), Some((lb, xb, yb))) = (keyboard_pos(a), keyboard_pos(b)) else {
        return false;
    };
    if la != lb {
        return false;
    }
    let dx = xa - xb;
    let dy = ya - yb;
    // 1.5 keys in 100x scaled units => 150^2 = 22_500
    dx * dx + dy * dy <= 22_500
}

fn is_yo_pair(a: char, b: char) -> bool {
    matches!((a, b), ('е', 'ё') | ('ё', 'е'))
}

fn is_vowel_phonetic_pair(a: char, b: char) -> bool {
    matches!(
        (a, b),
        ('и', 'е')
            | ('е', 'и')
            | ('а', 'о')
            | ('о', 'а')
            | ('ы', 'и')
            | ('и', 'ы')
            | ('е', 'ё')
            | ('ё', 'е')
            | ('э', 'е')
            | ('е', 'э')
            | ('ь', 'ъ')
            | ('ъ', 'ь')
    )
}

fn is_consonant_phonetic_pair(a: char, b: char) -> bool {
    matches!(
        (a, b),
        ('б', 'п')
            | ('п', 'б')
            | ('в', 'ф')
            | ('ф', 'в')
            | ('г', 'к')
            | ('к', 'г')
            | ('д', 'т')
            | ('т', 'д')
            | ('ж', 'ш')
            | ('ш', 'ж')
            | ('з', 'с')
            | ('с', 'з')
            | ('ц', 'с')
            | ('с', 'ц')
            | ('ч', 'щ')
            | ('щ', 'ч')
    )
}

fn is_separator_pair(a: char, b: char) -> bool {
    matches!((a, b), ('-', ' ') | (' ', '-'))
}

fn is_consonant(c: char) -> bool {
    matches!(
        c,
        'б' | 'в'
            | 'г'
            | 'д'
            | 'ж'
            | 'з'
            | 'й'
            | 'к'
            | 'л'
            | 'м'
            | 'н'
            | 'п'
            | 'р'
            | 'с'
            | 'т'
            | 'ф'
            | 'х'
            | 'ц'
            | 'ч'
            | 'ш'
            | 'щ'
            | 'b'
            | 'c'
            | 'd'
            | 'f'
            | 'g'
            | 'h'
            | 'j'
            | 'k'
            | 'l'
            | 'm'
            | 'n'
            | 'p'
            | 'q'
            | 'r'
            | 's'
            | 't'
            | 'v'
            | 'w'
            | 'x'
            | 'z'
    )
}

fn is_double_at(chars: &[char], idx: usize) -> bool {
    let c = chars[idx];
    (idx > 0 && chars[idx - 1] == c) || (idx + 1 < chars.len() && chars[idx + 1] == c)
}

fn is_cluster_or_nearby_repeat(chars: &[char], idx: usize) -> bool {
    if idx == 0 || idx + 1 >= chars.len() {
        return false;
    }
    let c = chars[idx];
    if !is_consonant(c) {
        return false;
    }
    let left_cons = is_consonant(chars[idx - 1]);
    let right_cons = is_consonant(chars[idx + 1]);
    if !left_cons && !right_cons {
        return false;
    }
    let in_triple_cluster = (left_cons && right_cons)
        || (idx >= 2 && left_cons && is_consonant(chars[idx - 2]))
        || (idx + 2 < chars.len() && right_cons && is_consonant(chars[idx + 2]));
    let repeats_nearby =
        (idx >= 2 && chars[idx - 2] == c) || (idx + 2 < chars.len() && chars[idx + 2] == c);
    in_triple_cluster || repeats_nearby
}

fn substitution_cost(ca: char, cb: char, i: usize, j: usize, m: usize, n: usize) -> i32 {
    if ca == cb {
        return 0;
    }
    if is_separator_pair(ca, cb) {
        return COST_INNER_DELETE;
    }
    if is_vowel_phonetic_pair(ca, cb) {
        return COST_PHONETIC;
    }
    if is_consonant_phonetic_pair(ca, cb) {
        return COST_CONSONANT_PHONETIC;
    }
    if is_keyboard_adjacent(ca, cb) {
        return COST_KEYBOARD_ADJACENT;
    }
    let mut cost = COST_STANDARD;
    if i == 1 && j == 1 {
        cost += PENALTY_FIRST_CHAR;
    } else if i == m && j == n {
        cost += PENALTY_FINAL_CHAR_SUB;
    }
    cost
}

fn insertion_cost(b_chars: &[char], i: usize, j: usize, m: usize) -> i32 {
    let idx = j - 1;
    let cb = b_chars[idx];
    if cb.is_whitespace() {
        return COST_STANDARD;
    }
    if i == 0 && j == 1 {
        return COST_STANDARD + PENALTY_FIRST_CHAR;
    }
    if i == 0 {
        return COST_STANDARD;
    }
    if is_double_at(b_chars, idx) {
        return if i == m {
            COST_EDGE_DOUBLE_LETTER
        } else {
            COST_DOUBLE_LETTER
        };
    }
    if i == m {
        return COST_EDGE_INSERT_DELETE;
    }
    if is_cluster_or_nearby_repeat(b_chars, idx) {
        return COST_INNER_CLUSTER_INSERT;
    }
    COST_INNER_INSERT
}

fn deletion_cost(a_chars: &[char], i: usize, j: usize, n: usize) -> i32 {
    let idx = i - 1;
    if i == 1 && j == 0 {
        return COST_STANDARD + PENALTY_FIRST_CHAR;
    }
    if j == 0 {
        return COST_STANDARD;
    }
    if is_double_at(a_chars, idx) {
        return COST_DOUBLE_LETTER;
    }
    if j == n {
        return COST_EDGE_INSERT_DELETE;
    }
    COST_INNER_DELETE
}

/// Typo-weighted Damerau-Levenshtein distance (integer scaled, `100` = standard edit).
/// Models adjacent transpositions, ЙЦУКЕН/QWERTY keyboard proximity, Russian phonetic pairs,
/// double-letter / consonant-cluster omissions, and first/final-character mismatch penalties.
pub fn weighted_edit_distance(a: &str, b: &str) -> i32 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    if m == 0 && n == 0 {
        return 0;
    }

    let cols = n + 1;
    let mut dp = vec![i32::MAX / 4; (m + 1) * cols];
    dp[0] = 0;

    for i in 1..=m {
        dp[i * cols] = dp[(i - 1) * cols] + deletion_cost(&a_chars, i, 0, n);
    }
    for j in 1..=n {
        dp[j] = dp[j - 1] + insertion_cost(&b_chars, 0, j, m);
    }

    for i in 1..=m {
        for j in 1..=n {
            let ca = a_chars[i - 1];
            let cb = b_chars[j - 1];

            let sub = dp[(i - 1) * cols + (j - 1)] + substitution_cost(ca, cb, i, j, m, n);
            let del = dp[(i - 1) * cols + j] + deletion_cost(&a_chars, i, j, n);
            let ins = dp[i * cols + (j - 1)] + insertion_cost(&b_chars, i, j, m);

            let mut best = sub.min(del).min(ins);

            if i >= 2 && j >= 2 {
                let ca_prev = a_chars[i - 2];
                let cb_prev = b_chars[j - 2];
                if ca == cb_prev && ca_prev == cb && ca != ca_prev {
                    best = best.min(dp[(i - 2) * cols + (j - 2)] + COST_TRANSPOSITION);
                } else if (ca == cb_prev || is_yo_pair(ca, cb_prev))
                    && (ca_prev == cb || is_yo_pair(ca_prev, cb))
                    && ca != ca_prev
                {
                    let yo_diffs = i32::from(ca != cb_prev) + i32::from(ca_prev != cb);
                    best = best.min(
                        dp[(i - 2) * cols + (j - 2)]
                            + COST_TRANSPOSITION
                            + yo_diffs * COST_PHONETIC,
                    );
                }
            }

            dp[i * cols + j] = best;
        }
    }

    let mut best = dp[m * cols + n];
    if is_single_inner_syllable_omission(&a_chars, &b_chars) {
        best = best.min(COST_INNER_SYLLABLE_INSERT);
    }
    best
}

/// True when `b` equals `a` with a single contiguous 2-letter alphabetic syllable inserted
/// inside the word (at least 3 preserved chars on both sides), e.g. `модифи|ци|ровать` or
/// `оптими|зи|ровать`.
fn is_single_inner_syllable_omission(a: &[char], b: &[char]) -> bool {
    if b.len() != a.len() + 2 || a.len() < 6 {
        return false;
    }
    let mut prefix = 0;
    while prefix < a.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }
    if prefix + suffix < a.len() {
        return false;
    }
    let lo = a.len().saturating_sub(suffix).max(3);
    let hi = prefix.min(a.len() - 3);
    if lo > hi {
        return false;
    }
    (lo..=hi).any(|k| b[k].is_alphabetic() && b[k + 1].is_alphabetic())
}

fn is_title_case(s: &str) -> bool {
    let mut alphas = s.chars().filter(|c| c.is_alphabetic());
    let Some(first) = alphas.next() else {
        return false;
    };
    first.is_uppercase() && alphas.all(|c| c.is_lowercase())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FreqDictInfo {
    pub dir: String,
    pub ru_path: String,
    pub en_path: String,
    pub ru_count: usize,
    pub en_count: usize,
}

fn parse_freq_text(text: &str) -> (HashMap<String, u32>, HashMap<String, u32>) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut map: HashMap<String, u32> = HashMap::new();
    let mut yo_folded: HashMap<String, u32> = HashMap::new();
    let mut next_rank: u32 = 0;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(token) = trimmed.split_whitespace().next() else {
            continue;
        };
        let word = token.to_lowercase();
        if word.is_empty() {
            continue;
        }
        let rank = match map.entry(word.clone()) {
            std::collections::hash_map::Entry::Occupied(_) => continue,
            std::collections::hash_map::Entry::Vacant(v) => {
                next_rank = next_rank.saturating_add(1);
                *v.insert(next_rank)
            }
        };
        if word.contains('ё') {
            let folded = word.replace('ё', "е");
            yo_folded
                .entry(folded)
                .and_modify(|r| *r = (*r).min(rank))
                .or_insert(rank);
        }
    }

    (map, yo_folded)
}

fn is_common_single_letter_word(token: &str) -> bool {
    matches!(
        token,
        "а" | "в" | "и" | "к" | "о" | "с" | "у" | "я" | "a" | "i"
    )
}

fn char_mask(s: &str) -> u64 {
    let mut mask = 0u64;
    for c in s.chars() {
        let bit = match c {
            'а'..='я' => (c as u32 - 'а' as u32) as u64,
            'ё' => 32,
            'a'..='z' => 33 + (c as u32 - 'a' as u32) as u64,
            '-' => 59,
            '\'' | '’' => 60,
            _ => continue,
        };
        mask |= 1u64 << bit;
    }
    mask
}

fn script_matches(word_has_cyr: bool, word_has_lat: bool, cand: &str) -> bool {
    let mut cand_cyr = false;
    let mut cand_lat = false;
    for c in cand.chars() {
        if is_cyrillic(c) {
            cand_cyr = true;
        } else if is_latin(c) {
            cand_lat = true;
        }
    }
    if word_has_cyr && !word_has_lat {
        cand_cyr && !cand_lat
    } else if word_has_lat && !word_has_cyr {
        cand_lat && !cand_cyr
    } else {
        true
    }
}

fn candidate_max_dist(word_len: usize) -> usize {
    if word_len >= 4 {
        2
    } else {
        1
    }
}

pub fn user_dict_candidates(word: &str, user_dict: &HashSet<String>) -> Vec<String> {
    if user_dict.is_empty() {
        return Vec::new();
    }
    let lower = word.trim().to_lowercase();
    let word_len = lower.chars().count();
    if word_len < 3 {
        return Vec::new();
    }
    let max_dist = candidate_max_dist(word_len);
    let word_mask = char_mask(&lower);
    let word_has_cyr = lower.chars().any(is_cyrillic);
    let word_has_lat = lower.chars().any(is_latin);

    let mut out: Vec<String> = Vec::new();
    for cand in user_dict {
        if cand == &lower {
            continue;
        }
        let cand_len = cand.chars().count();
        if cand_len.abs_diff(word_len) > max_dist {
            continue;
        }
        if !script_matches(word_has_cyr, word_has_lat, cand) {
            continue;
        }
        let cand_mask = char_mask(cand);
        if (word_mask & !cand_mask).count_ones() as usize > max_dist
            || (cand_mask & !word_mask).count_ones() as usize > max_dist
        {
            continue;
        }
        let dist = damerau_levenshtein(&lower, cand);
        if dist >= 1 && dist <= max_dist {
            out.push(cand.clone());
        }
    }
    out.sort_unstable();
    out
}

fn default_freq_ru_set() -> &'static HashSet<String> {
    static SET: OnceLock<HashSet<String>> = OnceLock::new();
    SET.get_or_init(|| parse_freq_text(DEFAULT_FREQ_RU).0.into_keys().collect())
}

fn default_freq_en_set() -> &'static HashSet<String> {
    static SET: OnceLock<HashSet<String>> = OnceLock::new();
    SET.get_or_init(|| parse_freq_text(DEFAULT_FREQ_EN).0.into_keys().collect())
}

fn build_freq_buckets(map: &HashMap<String, u32>) -> Vec<Vec<(String, u64)>> {
    let mut buckets: Vec<Vec<(String, u64)>> = vec![Vec::new(); MAX_WORD_CHARS + 1];
    for word in map.keys() {
        let len = word.chars().count();
        if (2..=MAX_WORD_CHARS).contains(&len) {
            buckets[len].push((word.clone(), char_mask(word)));
        }
    }
    buckets
}

fn extract_custom_words(
    map: &HashMap<String, u32>,
    defaults: &HashSet<String>,
) -> HashSet<String> {
    map.keys()
        .filter(|w| !defaults.contains(w.as_str()))
        .cloned()
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct FrequencyTable {
    ru: HashMap<String, u32>,
    ru_yo_folded: HashMap<String, u32>,
    ru_custom: HashSet<String>,
    ru_buckets: Vec<Vec<(String, u64)>>,
    en: HashMap<String, u32>,
    en_custom: HashSet<String>,
    en_buckets: Vec<Vec<(String, u64)>>,
}

impl FrequencyTable {
    pub fn from_texts(ru_text: &str, en_text: &str) -> Self {
        let (ru, ru_yo_folded) = parse_freq_text(ru_text);
        let (en, _) = parse_freq_text(en_text);
        let ru_custom = extract_custom_words(&ru, default_freq_ru_set());
        let en_custom = extract_custom_words(&en, default_freq_en_set());
        let ru_buckets = build_freq_buckets(&ru);
        let en_buckets = build_freq_buckets(&en);
        Self {
            ru,
            ru_yo_folded,
            ru_custom,
            ru_buckets,
            en,
            en_custom,
            en_buckets,
        }
    }

    pub fn embedded_default() -> Self {
        Self::from_texts(DEFAULT_FREQ_RU, DEFAULT_FREQ_EN)
    }

    pub fn replace_ru(&mut self, ru_text: &str) {
        let (ru, ru_yo_folded) = parse_freq_text(ru_text);
        self.ru_custom = extract_custom_words(&ru, default_freq_ru_set());
        self.ru_buckets = build_freq_buckets(&ru);
        self.ru = ru;
        self.ru_yo_folded = ru_yo_folded;
    }

    pub fn replace_en(&mut self, en_text: &str) {
        let (en, _) = parse_freq_text(en_text);
        self.en_custom = extract_custom_words(&en, default_freq_en_set());
        self.en_buckets = build_freq_buckets(&en);
        self.en = en;
    }

    pub fn is_custom_word(&self, word: &str) -> bool {
        let lower = word.trim().to_lowercase();
        !lower.is_empty() && (self.ru_custom.contains(&lower) || self.en_custom.contains(&lower))
    }

    pub fn custom_candidates(&self, word: &str) -> Vec<String> {
        let lower = word.trim().to_lowercase();
        if lower.chars().any(is_cyrillic) {
            user_dict_candidates(&lower, &self.ru_custom)
        } else if lower.chars().any(is_latin) {
            user_dict_candidates(&lower, &self.en_custom)
        } else {
            Vec::new()
        }
    }

    /// Searches the full frequency table for single-typo (`dist == 1`, `edit_score <= 80`)
    /// candidates that Windows COM `ISpellChecker::Suggest` may have omitted from its top-15 list.
    pub fn close_freq_candidates(&self, word: &str) -> Vec<String> {
        let lower = word.trim().to_lowercase();
        let word_len = lower.chars().count();
        if word_len < 4 || word_len > MAX_WORD_CHARS {
            return Vec::new();
        }
        let buckets = if lower.chars().any(is_cyrillic) {
            &self.ru_buckets
        } else if lower.chars().any(is_latin) {
            &self.en_buckets
        } else {
            return Vec::new();
        };
        if buckets.is_empty() {
            return Vec::new();
        }
        let word_mask = char_mask(&lower);
        let lo = word_len.saturating_sub(1);
        let hi = (word_len + 1).min(buckets.len() - 1);
        let mut out: Vec<String> = Vec::new();
        for bucket in &buckets[lo..=hi] {
            for (cand, cand_mask) in bucket {
                if (word_mask & !cand_mask).count_ones() > 1
                    || (cand_mask & !word_mask).count_ones() > 1
                {
                    continue;
                }
                if cand == &lower {
                    continue;
                }
                if damerau_levenshtein(&lower, cand) == 1
                    && weighted_edit_distance(&lower, cand) <= 80
                {
                    out.push(cand.clone());
                }
            }
        }
        out.sort_unstable();
        out
    }

    pub fn ru_len(&self) -> usize {
        self.ru.len()
    }

    pub fn en_len(&self) -> usize {
        self.en.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ru.is_empty() && self.en.is_empty()
    }

    fn lookup_exact(&self, lower: &str) -> Option<u32> {
        match (self.ru.get(lower).copied(), self.en.get(lower).copied()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Returns 1-based frequency rank for a single word (smaller = more frequent).
    /// Handles `ё` ↔ `е` fallback in both directions when verbatim lookup misses.
    pub fn rank_word(&self, word: &str) -> Option<u32> {
        let lower = word.trim().to_lowercase();
        if lower.is_empty() {
            return None;
        }
        if let Some(rank) = self.lookup_exact(&lower) {
            return Some(rank);
        }
        if lower.contains('ё') {
            let folded = lower.replace('ё', "е");
            return self
                .lookup_exact(&folded)
                .or_else(|| self.ru_yo_folded.get(&folded).copied());
        }
        if lower.contains('е') {
            return self.ru_yo_folded.get(&lower).copied();
        }
        None
    }

    /// Logarithmic frequency bonus (negative = preferred). Capped at `-42` so a common word
    /// with harsher edits never overrides an exact 1-typo rarer word.
    pub fn bonus_for_rank(rank: Option<u32>) -> i32 {
        match rank {
            Some(1..=500) => -42,
            Some(501..=2_000) => -35,
            Some(2_001..=8_000) => -27,
            Some(8_001..=20_000) => -18,
            Some(20_001..=50_000) => -10,
            Some(_) => -5,
            None => 0,
        }
    }

    /// Computes frequency bonus for a single-word or multi-word candidate.
    /// For multi-word candidates, uses the worst (highest/absent) word rank across tokens.
    pub fn bonus_for_candidate(&self, candidate: &str) -> i32 {
        if self.is_empty() {
            return 0;
        }
        let lower = candidate.trim().to_lowercase();
        let mut tokens = lower.split_whitespace();
        let Some(first) = tokens.next() else {
            return 0;
        };
        let Some(second) = tokens.next() else {
            return Self::bonus_for_rank(self.rank_word(first));
        };

        let mut worst_rank: Option<u32> = Some(1);
        for token in [first, second].into_iter().chain(tokens) {
            let r = self
                .rank_word(token)
                .or_else(|| is_common_single_letter_word(token).then_some(1));
            match (worst_rank, r) {
                (Some(w), Some(cur)) => worst_rank = Some(w.max(cur)),
                _ => {
                    worst_rank = None;
                    break;
                }
            }
        }
        Self::bonus_for_rank(worst_rank)
    }
}

type FileStamp = (SystemTime, u64);

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some((mtime, meta.len()))
}

fn ensure_materialized(path: &Path, default_contents: &str) {
    if path.exists() {
        return;
    }
    if let Err(e) = write_atomic_file(path, default_contents) {
        eprintln!(
            "[snipcast] не удалось создать файл частотного словаря {}: {e}",
            path.display()
        );
    }
}

struct FrequencyStore {
    ru_path: PathBuf,
    en_path: PathBuf,
    table: FrequencyTable,
    ru_stamp: Option<FileStamp>,
    en_stamp: Option<FileStamp>,
    last_checked: Option<Instant>,
    poll_interval: Duration,
}

impl FrequencyStore {
    fn new_for_paths(ru_path: PathBuf, en_path: PathBuf, poll_interval: Duration) -> Self {
        ensure_materialized(&ru_path, DEFAULT_FREQ_RU);
        ensure_materialized(&en_path, DEFAULT_FREQ_EN);

        let ru_text = fs::read_to_string(&ru_path).unwrap_or_else(|_| DEFAULT_FREQ_RU.to_string());
        let en_text = fs::read_to_string(&en_path).unwrap_or_else(|_| DEFAULT_FREQ_EN.to_string());
        let ru_stamp = file_stamp(&ru_path);
        let en_stamp = file_stamp(&en_path);

        Self {
            ru_path,
            en_path,
            table: FrequencyTable::from_texts(&ru_text, &en_text),
            ru_stamp,
            en_stamp,
            last_checked: Some(Instant::now()),
            poll_interval,
        }
    }

    fn refresh_if_needed(&mut self, force: bool) {
        if !force {
            if let Some(last) = self.last_checked {
                if last.elapsed() < self.poll_interval {
                    return;
                }
            }
        }
        self.last_checked = Some(Instant::now());

        ensure_materialized(&self.ru_path, DEFAULT_FREQ_RU);
        ensure_materialized(&self.en_path, DEFAULT_FREQ_EN);

        let cur_ru = file_stamp(&self.ru_path);
        if force || cur_ru != self.ru_stamp {
            if let Ok(text) = fs::read_to_string(&self.ru_path) {
                self.table.replace_ru(&text);
                self.ru_stamp = cur_ru;
                FREQ_GENERATION.fetch_add(1, Ordering::Relaxed);
            }
        }

        let cur_en = file_stamp(&self.en_path);
        if force || cur_en != self.en_stamp {
            if let Ok(text) = fs::read_to_string(&self.en_path) {
                self.table.replace_en(&text);
                self.en_stamp = cur_en;
                FREQ_GENERATION.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn info(&self) -> FreqDictInfo {
        let dir = self
            .ru_path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::data::snipcast_base_dir().to_string_lossy().into_owned());
        FreqDictInfo {
            dir,
            ru_path: self.ru_path.to_string_lossy().into_owned(),
            en_path: self.en_path.to_string_lossy().into_owned(),
            ru_count: self.table.ru_len(),
            en_count: self.table.en_len(),
        }
    }
}

static GLOBAL_FREQ: OnceLock<Mutex<FrequencyStore>> = OnceLock::new();
static FREQ_GENERATION: AtomicU64 = AtomicU64::new(1);

pub(crate) fn freq_generation() -> u64 {
    FREQ_GENERATION.load(Ordering::Relaxed)
}

pub(crate) fn freq_entries_snapshot() -> (Vec<(String, u32)>, Vec<(String, u32)>) {
    with_global_frequency(false, |store| {
        let ru: Vec<(String, u32)> = store
            .table
            .ru
            .iter()
            .map(|(w, &r)| (w.clone(), r))
            .collect();
        let en: Vec<(String, u32)> = store
            .table
            .en
            .iter()
            .map(|(w, &r)| (w.clone(), r))
            .collect();
        (ru, en)
    })
}

/// Generates high-signal Russian syllable-omission candidates that spellcheckers
/// commonly miss (e.g. `модифировать` -> `модифицировать`, `оптимировать` -> `оптимизировать`,
/// `конфигуровать` -> `конфигурировать`). Every probe must be verified against a dictionary.
pub(crate) fn russian_syllable_omission_probes(word: &str) -> Vec<String> {
    let lower = word.to_lowercase();
    if lower.chars().count() < 7 {
        return Vec::new();
    }
    const PATTERNS: &[(&str, &[&str])] = &[
        ("фиров", &["фициров"]),
        ("фиру", &["фициру"]),
        ("иров", &["изиров", "ициров", "илиров", "иниров", "ириров"]),
        ("иру", &["изиру", "ициру", "илиру", "иниру", "ириру"]),
        ("уров", &["уриров"]),
        ("уру", &["уриру"]),
        ("гров", &["гриров"]),
        ("гру", &["гриру"]),
        ("тров", &["триров"]),
        ("тру", &["триру"]),
    ];
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for &(needle, replacements) in PATTERNS {
        if let Some(pos) = lower.rfind(needle) {
            if pos == 0 {
                continue;
            }
            let prefix = &lower[..pos];
            let rest = &lower[pos + needle.len()..];
            for &rep in replacements {
                let cand = format!("{prefix}{rep}{rest}");
                if cand != lower && seen.insert(cand.clone()) {
                    out.push(cand);
                }
            }
        }
    }
    out
}

fn with_global_frequency<R>(force_reload: bool, f: impl FnOnce(&FrequencyStore) -> R) -> R {
    let store_mutex = GLOBAL_FREQ.get_or_init(|| {
        Mutex::new(FrequencyStore::new_for_paths(
            crate::data::spellcheck_freq_ru_path(),
            crate::data::spellcheck_freq_en_path(),
            FREQ_POLL_INTERVAL,
        ))
    });
    let mut guard = store_mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.refresh_if_needed(force_reload);
    f(&guard)
}

pub fn freq_info() -> FreqDictInfo {
    with_global_frequency(false, FrequencyStore::info)
}

pub fn reload_frequency() -> FreqDictInfo {
    with_global_frequency(true, FrequencyStore::info)
}

pub fn is_custom_freq_word(word: &str) -> bool {
    with_global_frequency(false, |store| store.table.is_custom_word(word))
}

pub fn close_freq_candidates(word: &str) -> Vec<String> {
    with_global_frequency(false, |store| store.table.close_freq_candidates(word))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedSuggestion {
    pub text: String,
    pub score: i32,
    pub edit_score: i32,
    pub freq_bonus: i32,
    pub dist: usize,
    pub has_ws: bool,
    pub raw_idx: usize,
}

/// Deduplicates and re-ranks raw spellchecker candidates for `word` using typo-weighted
/// edit distance, frequency bonuses, native capitalization signals, and length/splitting penalties.
pub fn rank_suggestions(word: &str, raw_suggestions: &[String]) -> Vec<RankedSuggestion> {
    with_global_frequency(false, |store| {
        rank_suggestions_with_freq(word, raw_suggestions, &store.table)
    })
}

pub fn rank_suggestions_with_freq(
    word: &str,
    raw_suggestions: &[String],
    freq: &FrequencyTable,
) -> Vec<RankedSuggestion> {
    rank_suggestions_with_user_dict(word, raw_suggestions, &HashSet::new(), freq)
}

pub fn rank_suggestions_with_user_dict(
    word: &str,
    raw_suggestions: &[String],
    user_dict: &HashSet<String>,
    freq: &FrequencyTable,
) -> Vec<RankedSuggestion> {
    rank_suggestions_internal(word, raw_suggestions, user_dict, freq, false)
}

fn rank_suggestions_internal(
    word: &str,
    raw_suggestions: &[String],
    user_dict: &HashSet<String>,
    freq: &FrequencyTable,
    include_close_freq: bool,
) -> Vec<RankedSuggestion> {
    let lower = word.to_lowercase();
    let word_len = lower.chars().count();
    let word_is_title = is_title_case(word);
    let word_has_yo = lower.contains('ё');

    // Windows ISpellChecker mirrors Title Case onto every suggestion when the input is Title Case;
    // native Title Case bonus only applies when COM candidates actually preserve lowercase vs Title Case.
    let has_lowercase_cand = raw_suggestions.iter().any(|s| {
        s.trim()
            .chars()
            .find(|c| c.is_alphabetic())
            .is_some_and(|c| c.is_lowercase())
    });

    // Russian ISpellChecker emits both the canonical `ё` lemma (`потёрты`, `потрёте`, `жёван`)
    // and its `е`-stripped clone (`потерты`, `потрете`, `жеван`). When the user did not type `ё`,
    // keep the canonical `ё` form so `е`-clones neither duplicate popup items nor hide the `е↔ё` edit.
    let yo_folded_forms: HashSet<String> = if word_has_yo {
        HashSet::new()
    } else {
        raw_suggestions
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty() && s.contains('ё'))
            .map(|s| s.replace('ё', "е"))
            .collect()
    };

    let extra_user_words = user_dict_candidates(&lower, user_dict);
    let extra_custom_freq = freq.custom_candidates(&lower);
    let extra_close_freq = if include_close_freq {
        freq.close_freq_candidates(&lower)
    } else {
        Vec::new()
    };

    let mut seen = HashSet::new();
    let mut candidates: Vec<RankedSuggestion> = Vec::new();

    let mut consider = |text: &str, com_rank: Option<usize>, force_user_word: bool| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let cand_lower = trimmed.to_lowercase();
        if cand_lower == lower {
            return;
        }
        let is_user_word =
            force_user_word || user_dict.contains(&cand_lower) || freq.is_custom_word(&cand_lower);
        if !is_user_word
            && !word_has_yo
            && !cand_lower.contains('ё')
            && yo_folded_forms.contains(&cand_lower)
        {
            return;
        }
        if !seen.insert(cand_lower.clone()) {
            return;
        }

        let dist = damerau_levenshtein(&lower, &cand_lower);
        let has_ws = trimmed.chars().any(|c| c.is_whitespace());
        let cand_len = cand_lower.chars().count();
        let len_delta = (word_len as i32 - cand_len as i32).abs();

        let edit_score = weighted_edit_distance(&lower, &cand_lower);
        let base_freq_bonus = freq.bonus_for_candidate(&cand_lower);
        let freq_bonus = if is_user_word {
            base_freq_bonus.min(BONUS_USER_WORD)
        } else {
            base_freq_bonus
        };
        let mut score = edit_score + freq_bonus;
        if com_rank.is_some() && word_is_title && has_lowercase_cand && is_title_case(trimmed) {
            score += BONUS_NATIVE_TITLE_CASE;
        }
        if has_ws {
            score += PENALTY_WHITESPACE;
        }
        if len_delta >= 2 {
            score += (len_delta - 1) * PENALTY_LENGTH_DELTA;
        }
        let raw_idx = if is_user_word {
            0
        } else {
            com_rank.unwrap_or(0)
        };
        score += (raw_idx as i32) * TIEBREAKER_PER_RANK;

        candidates.push(RankedSuggestion {
            text: trimmed.to_string(),
            score,
            edit_score,
            freq_bonus,
            dist,
            has_ws,
            raw_idx,
        });
    };

    for (idx, raw) in raw_suggestions.iter().enumerate() {
        consider(raw, Some(idx), false);
    }
    for w in &extra_user_words {
        consider(w, None, true);
    }
    for w in &extra_custom_freq {
        consider(w, None, true);
    }
    for w in &extra_close_freq {
        consider(w, None, false);
    }

    candidates.sort_by_key(|c| (c.score, c.dist, c.raw_idx));
    candidates
}

pub fn decide(
    word: &str,
    raw_suggestions: &[String],
    user_dict: &HashSet<String>,
    session_ignored: &HashSet<String>,
) -> CheckDecision {
    decide_internal(word, raw_suggestions, user_dict, session_ignored, false)
}

/// Live spellcheck decision that also consults single-typo (`dist == 1`, `edit_score <= 80`)
/// frequency-dictionary candidates in addition to Windows COM, `user_dict`, and custom freq words.
pub fn decide_live(
    word: &str,
    raw_suggestions: &[String],
    user_dict: &HashSet<String>,
    session_ignored: &HashSet<String>,
) -> CheckDecision {
    decide_internal(word, raw_suggestions, user_dict, session_ignored, true)
}

fn decide_internal(
    word: &str,
    raw_suggestions: &[String],
    user_dict: &HashSet<String>,
    session_ignored: &HashSet<String>,
    include_close_freq: bool,
) -> CheckDecision {
    let lower = word.to_lowercase();
    if user_dict.contains(&lower) {
        return CheckDecision::Valid;
    }
    if session_ignored.contains(&lower) {
        return CheckDecision::Skip("session_ignored");
    }
    if let Some(reason) = should_skip_word(word) {
        return CheckDecision::Skip(reason);
    }

    with_global_frequency(false, |store| {
        decide_with_freq_internal(
            word,
            raw_suggestions,
            user_dict,
            session_ignored,
            &store.table,
            include_close_freq,
        )
    })
}

pub fn decide_with_freq(
    word: &str,
    raw_suggestions: &[String],
    user_dict: &HashSet<String>,
    session_ignored: &HashSet<String>,
    freq: &FrequencyTable,
) -> CheckDecision {
    decide_with_freq_internal(word, raw_suggestions, user_dict, session_ignored, freq, false)
}

fn decide_with_freq_internal(
    word: &str,
    raw_suggestions: &[String],
    user_dict: &HashSet<String>,
    session_ignored: &HashSet<String>,
    freq: &FrequencyTable,
    include_close_freq: bool,
) -> CheckDecision {
    let lower = word.to_lowercase();
    if user_dict.contains(&lower) || freq.is_custom_word(&lower) {
        return CheckDecision::Valid;
    }
    if session_ignored.contains(&lower) {
        return CheckDecision::Skip("session_ignored");
    }
    if let Some(reason) = should_skip_word(word) {
        return CheckDecision::Skip(reason);
    }

    let candidates =
        rank_suggestions_internal(word, raw_suggestions, user_dict, freq, include_close_freq);
    if candidates.is_empty() {
        return CheckDecision::Valid;
    }

    let word_len = word.chars().count();
    let top = &candidates[0];
    let dist_ok = top.dist == 1 || (top.dist == 2 && word_len >= 6);
    let max_score = if word_len >= 6 {
        AUTOCORRECT_MAX_SCORE_LONG
    } else {
        AUTOCORRECT_MAX_SCORE_SHORT
    };
    // Gate AutoCorrect on raw `weighted_edit_distance` too so a large frequency bonus
    // can never auto-correct a harsh edit mismatch on short or distant words.
    let edit_ok = top.edit_score <= max_score;
    let score_ok = top.score <= max_score;
    let clear_winner = candidates
        .get(1)
        .is_none_or(|second| top.score + AUTOCORRECT_MIN_MARGIN <= second.score);

    if dist_ok && edit_ok && score_ok && clear_winner && !top.has_ws {
        return CheckDecision::AutoCorrect(match_case(word, &top.text));
    }

    let ambiguous = candidates
        .into_iter()
        .take(MAX_AMBIGUOUS_CANDIDATES)
        .map(|c| match_case(word, &c.text))
        .collect();
    CheckDecision::Ambiguous(ambiguous)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyPersistedDictionary {
    words: Vec<String>,
}

fn write_atomic_file(path: &Path, contents: &str) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("нет родительской папки у {}", path.display()))?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;

    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "spellcheck_dict.txt".to_string());
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    {
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(contents.as_bytes())
            .map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }

    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

fn normalize_dict_word(word: &str) -> Result<String, String> {
    let trimmed = word.trim().to_lowercase();
    if trimmed.is_empty() {
        return Err("Введите слово".into());
    }
    if trimmed.chars().count() > MAX_WORD_CHARS {
        return Err("Слово слишком длинное (максимум 64 символа)".into());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Слово не должно содержать пробелы".into());
    }
    Ok(trimmed)
}

fn parse_dict_txt(raw: &str) -> HashSet<String> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut words = HashSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Ok(norm) = normalize_dict_word(trimmed) {
            if words.len() >= MAX_DICT_WORDS && !words.contains(&norm) {
                break;
            }
            words.insert(norm);
        }
    }
    words
}

fn parse_legacy_dict_json(raw: &str) -> Option<HashSet<String>> {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let list = if let Ok(parsed) = serde_json::from_str::<LegacyPersistedDictionary>(raw) {
        parsed.words
    } else if let Ok(list) = serde_json::from_str::<Vec<String>>(raw) {
        list
    } else {
        return None;
    };
    let mut words = HashSet::new();
    for w in list {
        if let Ok(norm) = normalize_dict_word(&w) {
            if words.len() >= MAX_DICT_WORDS && !words.contains(&norm) {
                break;
            }
            words.insert(norm);
        }
    }
    Some(words)
}

fn format_dict_txt(words: &HashSet<String>) -> String {
    let mut list: Vec<&str> = words.iter().map(String::as_str).collect();
    list.sort_unstable();
    if list.is_empty() {
        String::new()
    } else {
        format!("{}\n", list.join("\n"))
    }
}

#[derive(Debug, Clone)]
pub struct UserDictionary {
    path: PathBuf,
    words: HashSet<String>,
    stamp: Option<FileStamp>,
    last_checked: Option<Instant>,
    poll_interval: Duration,
}

impl UserDictionary {
    pub fn load() -> Self {
        Self::load_from_with_legacy(
            crate::data::spellcheck_dict_path(),
            Some(crate::data::spellcheck_legacy_dict_json_path()),
            DICT_POLL_INTERVAL,
        )
    }

    pub fn load_from(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let legacy = if path.file_name().and_then(|n| n.to_str()) == Some("spellcheck_dict.json") {
            None
        } else {
            path.parent().map(|dir| dir.join("spellcheck_dict.json"))
        };
        Self::load_from_with_legacy(path, legacy, DICT_POLL_INTERVAL)
    }

    pub fn load_from_with_interval(path: impl Into<PathBuf>, poll_interval: Duration) -> Self {
        let path = path.into();
        let legacy = if path.file_name().and_then(|n| n.to_str()) == Some("spellcheck_dict.json") {
            None
        } else {
            path.parent().map(|dir| dir.join("spellcheck_dict.json"))
        };
        Self::load_from_with_legacy(path, legacy, poll_interval)
    }

    fn load_from_with_legacy(
        path: PathBuf,
        legacy_json: Option<PathBuf>,
        poll_interval: Duration,
    ) -> Self {
        let mut words = HashSet::new();
        if path.exists() {
            if let Ok(raw) = fs::read_to_string(&path) {
                words = parse_dict_txt(&raw);
            }
        } else if let Some(legacy_path) = legacy_json {
            if legacy_path.exists() {
                if let Ok(raw) = fs::read_to_string(&legacy_path) {
                    if let Some(migrated) = parse_legacy_dict_json(&raw) {
                        words = migrated;
                        let contents = format_dict_txt(&words);
                        if let Err(e) = write_atomic_file(&path, &contents) {
                            eprintln!(
                                "[snipcast] не удалось перенести словарь {} в {}: {e}",
                                legacy_path.display(),
                                path.display()
                            );
                        }
                    }
                }
            }
        }
        let stamp = file_stamp(&path);
        Self {
            path,
            words,
            stamp,
            last_checked: Some(Instant::now()),
            poll_interval,
        }
    }

    pub fn save(&mut self) -> Result<(), String> {
        let contents = format_dict_txt(&self.words);
        write_atomic_file(&self.path, &contents)?;
        self.stamp = file_stamp(&self.path);
        self.last_checked = Some(Instant::now());
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn ensure_file(&mut self) -> Result<&Path, String> {
        if !self.path.exists() {
            self.save()?;
        }
        Ok(&self.path)
    }

    pub fn reload(&mut self) -> (Vec<String>, bool) {
        let fresh_words = if let Ok(raw) = fs::read_to_string(&self.path) {
            parse_dict_txt(&raw)
        } else {
            HashSet::new()
        };
        let changed = self.words != fresh_words;
        if changed {
            self.words = fresh_words;
        }
        self.stamp = file_stamp(&self.path);
        self.last_checked = Some(Instant::now());
        (self.list(), changed)
    }

    pub fn reload_if_changed(&mut self) -> bool {
        if let Some(last) = self.last_checked {
            if last.elapsed() < self.poll_interval {
                return false;
            }
        }
        self.last_checked = Some(Instant::now());
        let cur = file_stamp(&self.path);
        if cur == self.stamp {
            return false;
        }
        let fresh_words = if cur.is_some() {
            match fs::read_to_string(&self.path) {
                Ok(raw) => parse_dict_txt(&raw),
                Err(_) => return false,
            }
        } else {
            HashSet::new()
        };
        let changed = self.words != fresh_words;
        self.words = fresh_words;
        self.stamp = cur;
        changed
    }

    pub fn list(&self) -> Vec<String> {
        let mut out: Vec<String> = self.words.iter().cloned().collect();
        out.sort();
        out
    }

    pub fn contains(&self, word: &str) -> bool {
        let key = word.trim().to_lowercase();
        !key.is_empty() && self.words.contains(&key)
    }

    pub fn words_set(&self) -> &HashSet<String> {
        &self.words
    }

    pub fn add(&mut self, word: &str) -> Result<Vec<String>, String> {
        let norm = normalize_dict_word(word)?;
        if !self.words.contains(&norm) && self.words.len() >= MAX_DICT_WORDS {
            return Err("Достигнут лимит слов в личном словаре".into());
        }
        let inserted = self.words.insert(norm.clone());
        if inserted {
            if let Err(e) = self.save() {
                self.words.remove(&norm);
                return Err(e);
            }
        }
        Ok(self.list())
    }

    pub fn remove(&mut self, word: &str) -> Result<Vec<String>, String> {
        let key = word.trim().to_lowercase();
        if self.words.remove(&key) {
            if let Err(e) = self.save() {
                self.words.insert(key);
                return Err(e);
            }
        }
        Ok(self.list())
    }

    pub fn import_txt(&mut self, path: &Path) -> Result<Vec<String>, String> {
        let content = fs::read_to_string(path).map_err(|e| format!("чтение файла: {e}"))?;
        let text = content.strip_prefix('\u{feff}').unwrap_or(&content);
        let backup = self.words.clone();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Ok(norm) = normalize_dict_word(trimmed) {
                if self.words.len() >= MAX_DICT_WORDS && !self.words.contains(&norm) {
                    break;
                }
                self.words.insert(norm);
            }
        }
        if let Err(e) = self.save() {
            self.words = backup;
            return Err(e);
        }
        Ok(self.list())
    }

    pub fn export_txt(&self, path: &Path) -> Result<usize, String> {
        let count = self.words.len();
        let contents = format_dict_txt(&self.words);
        write_atomic_file(path, &contents)?;
        Ok(count)
    }
}

/// Parses a single line from `spellcheck_replace.txt`.
/// Supports clean space-separated pairs (`потрет портрет`, `можнос можно с`),
/// as well as `=`, `->`, `→`, and tab (`\t`) separators.
pub fn parse_replace_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    let (raw_left, raw_right) = if let Some(pair) = trimmed.split_once("->") {
        pair
    } else if let Some(pair) = trimmed.split_once('→') {
        pair
    } else if let Some(pair) = trimmed.split_once('=') {
        pair
    } else if let Some(pair) = trimmed.split_once('\t') {
        pair
    } else {
        let ws_idx = trimmed.find(char::is_whitespace)?;
        (&trimmed[..ws_idx], &trimmed[ws_idx..])
    };

    let typo = raw_left.trim().to_lowercase();
    let replacement = raw_right.trim();
    if typo.is_empty()
        || replacement.is_empty()
        || typo.chars().count() > MAX_WORD_CHARS
        || replacement.chars().count() > MAX_REPLACE_CHARS
        || typo.chars().any(|c| c.is_whitespace() || c.is_control())
        || replacement.chars().any(char::is_control)
    {
        return None;
    }
    if typo == replacement.to_lowercase() {
        return None;
    }
    Some((typo, replacement.to_string()))
}

fn parse_replace_txt(raw: &str) -> HashMap<String, String> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut rules = HashMap::new();
    for line in text.lines() {
        if let Some((typo, replacement)) = parse_replace_line(line) {
            if rules.len() >= MAX_REPLACE_RULES && !rules.contains_key(&typo) {
                break;
            }
            rules.insert(typo, replacement);
        }
    }
    rules
}

fn format_replace_txt(rules: &HashMap<String, String>) -> String {
    if rules.is_empty() {
        return String::new();
    }
    let mut pairs: Vec<(&str, &str)> = rules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    pairs.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let mut out = String::new();
    for (typo, replacement) in pairs {
        out.push_str(typo);
        out.push(' ');
        out.push_str(replacement);
        out.push('\n');
    }
    out
}

#[derive(Debug, Clone)]
pub struct CommonTypos {
    path: PathBuf,
    rules: HashMap<String, String>,
    stamp: Option<FileStamp>,
    last_checked: Option<Instant>,
    poll_interval: Duration,
}

impl CommonTypos {
    pub fn load() -> Self {
        Self::load_from(crate::data::spellcheck_replace_path())
    }

    pub fn load_from(path: impl Into<PathBuf>) -> Self {
        Self::load_from_with_interval(path, DICT_POLL_INTERVAL)
    }

    pub fn load_from_with_interval(path: impl Into<PathBuf>, poll_interval: Duration) -> Self {
        let path = path.into();
        let rules = if let Ok(raw) = fs::read_to_string(&path) {
            parse_replace_txt(&raw)
        } else {
            HashMap::new()
        };
        let stamp = file_stamp(&path);
        Self {
            path,
            rules,
            stamp,
            last_checked: Some(Instant::now()),
            poll_interval,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&mut self) -> Result<(), String> {
        let contents = format_replace_txt(&self.rules);
        write_atomic_file(&self.path, &contents)?;
        self.stamp = file_stamp(&self.path);
        self.last_checked = Some(Instant::now());
        Ok(())
    }

    pub fn ensure_file(&mut self) -> Result<&Path, String> {
        if !self.path.exists() {
            self.save()?;
        }
        Ok(&self.path)
    }

    pub fn reload(&mut self) -> (usize, bool) {
        let fresh = if let Ok(raw) = fs::read_to_string(&self.path) {
            parse_replace_txt(&raw)
        } else {
            HashMap::new()
        };
        let changed = self.rules != fresh;
        if changed {
            self.rules = fresh;
        }
        self.stamp = file_stamp(&self.path);
        self.last_checked = Some(Instant::now());
        (self.rules.len(), changed)
    }

    pub fn reload_if_changed(&mut self) -> bool {
        if let Some(last) = self.last_checked {
            if last.elapsed() < self.poll_interval {
                return false;
            }
        }
        self.last_checked = Some(Instant::now());
        let cur = file_stamp(&self.path);
        if cur == self.stamp {
            return false;
        }
        let fresh = if cur.is_some() {
            match fs::read_to_string(&self.path) {
                Ok(raw) => parse_replace_txt(&raw),
                Err(_) => return false,
            }
        } else {
            HashMap::new()
        };
        let changed = self.rules != fresh;
        self.rules = fresh;
        self.stamp = cur;
        changed
    }

    pub fn count(&self) -> usize {
        self.rules.len()
    }

    pub fn list(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .rules
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn rules_map(&self) -> &HashMap<String, String> {
        &self.rules
    }

    pub fn lookup(&self, word: &str) -> Option<&str> {
        let key = word.trim().to_lowercase();
        if key.is_empty() {
            return None;
        }
        self.rules.get(&key).map(String::as_str)
    }

    pub fn import_txt(&mut self, path: &Path) -> Result<usize, String> {
        let content = fs::read_to_string(path).map_err(|e| format!("чтение файла: {e}"))?;
        let text = content.strip_prefix('\u{feff}').unwrap_or(&content);
        let backup = self.rules.clone();
        for line in text.lines() {
            if let Some((typo, replacement)) = parse_replace_line(line) {
                if self.rules.len() >= MAX_REPLACE_RULES && !self.rules.contains_key(&typo) {
                    break;
                }
                self.rules.insert(typo, replacement);
            }
        }
        if let Err(e) = self.save() {
            self.rules = backup;
            return Err(e);
        }
        Ok(self.rules.len())
    }

    pub fn export_txt(&self, path: &Path) -> Result<usize, String> {
        let count = self.rules.len();
        let contents = format_replace_txt(&self.rules);
        write_atomic_file(path, &contents)?;
        Ok(count)
    }
}

#[derive(Debug, Default, Clone)]
pub struct SessionMemory {
    ignored: HashSet<String>,
    undo_counts: HashMap<String, u8>,
}

impl SessionMemory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_ignored(&self, word: &str) -> bool {
        let key = word.trim().to_lowercase();
        !key.is_empty() && self.ignored.contains(&key)
    }

    pub fn ignored_set(&self) -> &HashSet<String> {
        &self.ignored
    }

    pub fn ignore(&mut self, word: &str) {
        let key = word.trim().to_lowercase();
        if !key.is_empty() {
            self.ignored.insert(key);
        }
    }

    /// Increments the undo counter for `word`. On the 2nd undo (`count >= 2`),
    /// adds `word` to `ignored` for the rest of the session and returns `true`
    /// so the caller can show the `"learn"` prompt.
    pub fn record_undo(&mut self, word: &str) -> bool {
        let key = word.trim().to_lowercase();
        if key.is_empty() {
            return false;
        }
        let count = self.undo_counts.entry(key.clone()).or_insert(0);
        *count = count.saturating_add(1);
        if *count >= 2 {
            self.ignored.insert(key);
            true
        } else {
            false
        }
    }

    pub fn clear_word(&mut self, word: &str) {
        let key = word.trim().to_lowercase();
        self.ignored.remove(&key);
        self.undo_counts.remove(&key);
    }
}

fn normalize_process_name(name: &str) -> String {
    name.trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_lowercase()
        .trim_end_matches(".exe")
        .to_string()
}

pub fn is_excluded_app(process_name: &str, cfg: &SpellcheckConfig) -> bool {
    let target = normalize_process_name(process_name);
    if target.is_empty() {
        return false;
    }
    cfg.excluded_apps.iter().any(|entry| {
        let norm = normalize_process_name(entry);
        !norm.is_empty() && norm == target
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "snipcast_spellcheck_{name}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn trigger_chars_respect_config() {
        let mut cfg = SpellcheckConfig::default();
        assert!(is_trigger_char(' ', &cfg));
        for p in ['.', ',', '!', '?', ';', ':'] {
            assert!(is_trigger_char(p, &cfg), "expected trigger for {p}");
        }
        assert!(!is_trigger_char('\n', &cfg));
        assert!(!is_trigger_char('\r', &cfg));
        assert!(!is_trigger_char('a', &cfg));

        cfg.trigger_enter = true;
        cfg.trigger_space = false;
        cfg.trigger_punctuation = false;
        assert!(!is_trigger_char(' ', &cfg));
        assert!(!is_trigger_char('.', &cfg));
        assert!(is_trigger_char('\n', &cfg));
        assert!(is_trigger_char('\r', &cfg));
    }

    #[test]
    fn pre_filters_skip_invalid_tokens() {
        assert_eq!(should_skip_word(""), Some("too_short"));
        assert_eq!(should_skip_word("аб"), Some("too_short"));
        assert_eq!(should_skip_word(&"а".repeat(65)), Some("too_long"));

        assert_eq!(should_skip_word("abc123"), Some("special_chars"));
        assert_eq!(should_skip_word("snake_case"), Some("special_chars"));
        assert_eq!(should_skip_word("a@b.ru"), Some("special_chars"));
        assert_eq!(should_skip_word("https://x"), Some("special_chars"));
        assert_eq!(should_skip_word(r"C:\dir"), Some("special_chars"));
        assert_eq!(should_skip_word("file.txt"), Some("special_chars"));

        assert_eq!(should_skip_word("API"), Some("all_caps"));
        assert_eq!(should_skip_word("СССР"), Some("all_caps"));
        assert_eq!(should_skip_word("camelCase"), Some("camel_case"));
        assert_eq!(should_skip_word("iPhone"), Some("camel_case"));
        assert_eq!(should_skip_word("приветWorld"), Some("camel_case"));
        assert_eq!(should_skip_word("приветworld"), Some("mixed_script"));
        assert_eq!(should_skip_word("testтест"), Some("mixed_script"));

        assert_eq!(should_skip_word("привет"), None);
        assert_eq!(should_skip_word("Привет"), None);
        assert_eq!(should_skip_word("hello"), None);
        assert_eq!(should_skip_word("Hello"), None);
        assert_eq!(should_skip_word("что-то"), None);
        assert_eq!(should_skip_word("don't"), None);
    }

    #[test]
    fn language_detection_works() {
        assert_eq!(detect_language_tag("привет"), "ru-RU");
        assert_eq!(detect_language_tag("Ёлка"), "ru-RU");
        assert_eq!(detect_language_tag("hello"), "en-US");
        assert_eq!(detect_language_tag("don't"), "en-US");
    }

    #[test]
    fn damerau_levenshtein_handles_unicode_and_transpositions() {
        assert_eq!(damerau_levenshtein("", ""), 0);
        assert_eq!(damerau_levenshtein("abc", ""), 3);
        assert_eq!(damerau_levenshtein("привет", "привет"), 0);
        assert_eq!(damerau_levenshtein("привте", "привет"), 1);
        assert_eq!(damerau_levenshtein("teh", "the"), 1);
        assert_eq!(damerau_levenshtein("превет", "привет"), 1);
        assert_eq!(damerau_levenshtein("првет", "привет"), 1);
        assert_eq!(damerau_levenshtein("приввет", "привет"), 1);
        assert_eq!(damerau_levenshtein("ca", "abc"), 2);
        assert_eq!(damerau_levenshtein("kitten", "sitting"), 3);
    }

    #[test]
    fn match_case_preserves_casing() {
        assert_eq!(match_case("Привте", "привет"), "Привет");
        assert_eq!(match_case("ПРИВТЕ", "привет"), "ПРИВЕТ");
        assert_eq!(match_case("привте", "Привет"), "привет");
        assert_eq!(match_case("Hello", "world"), "World");
        assert_eq!(match_case("HELLO", "world"), "WORLD");
        assert_eq!(match_case("hello", "WORLD"), "world");
        assert_eq!(match_case("пРивет", "Привет"), "Привет");
    }

    #[test]
    fn decide_autocorrect_ambiguous_and_skips() {
        let mut dict = HashSet::new();
        dict.insert("snipcast".to_string());
        let mut ignored = HashSet::new();
        ignored.insert("очепятка".to_string());

        // User dictionary and session memory short-circuit
        assert_eq!(
            decide("Snipcast", &["snapchat".into()], &dict, &ignored),
            CheckDecision::Valid
        );
        assert_eq!(
            decide("Очепятка", &["опечатка".into()], &dict, &ignored),
            CheckDecision::Skip("session_ignored")
        );
        assert_eq!(
            decide("API", &["apt".into()], &dict, &ignored),
            CheckDecision::Skip("all_caps")
        );

        // Clear dist == 1 winner with Title Case preservation
        assert_eq!(
            decide(
                "Привте",
                &["привет".into(), "приветом".into(), "ПРИВЕТ".into()],
                &dict,
                &ignored
            ),
            CheckDecision::AutoCorrect("Привет".into())
        );

        // dist == 2 allowed for len >= 6 when clear winner
        assert_eq!(
            decide(
                "програма",
                &["программа".into(), "программы".into()],
                &dict,
                &ignored
            ),
            CheckDecision::AutoCorrect("программа".into())
        );
        assert_eq!(
            decide(
                "праграма",
                &["программа".into(), "программирование".into()],
                &dict,
                &ignored
            ),
            CheckDecision::AutoCorrect("программа".into())
        );

        // dist == 2 NOT autocorrected for short words (< 6 chars)
        assert_eq!(
            decide("првт", &["привет".into()], &dict, &ignored),
            CheckDecision::Ambiguous(vec!["привет".into()])
        );

        // Tied dist == 1 candidates -> Ambiguous (capped at 5)
        assert_eq!(
            decide_with_freq(
                "Кют",
                &[
                    "кот".into(),
                    "кит".into(),
                    "кат".into(),
                    "кут".into(),
                    "кэт".into(),
                    "кят".into(),
                ],
                &dict,
                &ignored,
                &FrequencyTable::default()
            ),
            CheckDecision::Ambiguous(vec![
                "Кот".into(),
                "Кит".into(),
                "Кат".into(),
                "Кут".into(),
                "Кэт".into(),
            ])
        );

        // Whitespace candidate vs single-word candidate -> Ambiguous (prefers single-word first)
        assert_eq!(
            decide("in-to", &["in to".into(), "into".into()], &dict, &ignored),
            CheckDecision::Ambiguous(vec!["into".into(), "in to".into()])
        );

        // Single whitespace candidate is NEVER auto-corrected without popup
        assert_eq!(
            decide("можнос", &["можно с".into()], &dict, &ignored),
            CheckDecision::Ambiguous(vec!["можно с".into()])
        );

        // Only identical case-insensitive match -> Valid
        assert_eq!(
            decide("Привет", &["привет".into()], &dict, &ignored),
            CheckDecision::Valid
        );

        // Empty suggestions -> Valid
        assert_eq!(decide("привет", &[], &dict, &ignored), CheckDecision::Valid);
    }

    #[test]
    fn weighted_edit_distance_models_typos_and_penalties() {
        assert_eq!(weighted_edit_distance("привет", "привет"), 0);

        // Adjacent transpositions (40)
        assert_eq!(weighted_edit_distance("привте", "привет"), COST_TRANSPOSITION);
        assert_eq!(weighted_edit_distance("портерты", "портреты"), COST_TRANSPOSITION);
        assert_eq!(weighted_edit_distance("recieve", "receive"), COST_TRANSPOSITION);

        // Russian phonetic pairs (45) — even at index 0 no first-char penalty
        assert_eq!(weighted_edit_distance("еван", "иван"), COST_PHONETIC);
        assert_eq!(weighted_edit_distance("ошыбка", "ошибка"), COST_PHONETIC);
        assert_eq!(weighted_edit_distance("масква", "москва"), COST_PHONETIC);
        assert_eq!(weighted_edit_distance("превет", "привет"), COST_PHONETIC);

        // Keyboard adjacency on ЙЦУКЕН & QWERTY (50) vs distant substitution (100)
        assert_eq!(weighted_edit_distance("привкт", "привет"), COST_KEYBOARD_ADJACENT); // к next to е
        assert_eq!(weighted_edit_distance("helli", "hello"), COST_KEYBOARD_ADJACENT); // i next to o
        assert_eq!(weighted_edit_distance("принте", "привте"), COST_STANDARD); // н far from в

        // Double-letter omission / duplication (50)
        assert_eq!(weighted_edit_distance("програма", "программа"), COST_DOUBLE_LETTER);
        assert_eq!(weighted_edit_distance("speling", "spelling"), COST_DOUBLE_LETTER);
        assert_eq!(weighted_edit_distance("приввет", "привет"), COST_DOUBLE_LETTER);

        // Inner consonant-cluster omission vs final-char non-phonetic substitution
        let portrety = weighted_edit_distance("потреты", "портреты");
        let potrete = weighted_edit_distance("потреты", "потрете");
        assert_eq!(portrety, COST_INNER_CLUSTER_INSERT);
        assert_eq!(potrete, COST_STANDARD + PENALTY_FINAL_CHAR_SUB);
        assert!(portrety < potrete);

        // First-char insertion penalty (145) vs phonetic first-char substitution (45)
        let zhevan = weighted_edit_distance("еван", "жеван");
        let ivan = weighted_edit_distance("еван", "иван");
        assert_eq!(zhevan, COST_STANDARD + PENALTY_FIRST_CHAR);
        assert!(ivan + 80 < zhevan);
    }

    #[test]
    fn reranker_fixes_reported_russian_and_english_rankings() {
        let empty = HashSet::new();

        // 1. "потреты" / "Потреты" with real Windows ISpellChecker suggestions:
        //    "портреты" / "Портреты" MUST rank #1 ahead of "потрете" and "потёрты"/"потерты".
        let potrety_raw: Vec<String> = [
            "потрёте",
            "потрете",
            "потёрты",
            "портреты",
            "потерты",
            "потрите",
            "потрёт",
            "потрет",
            "потребы",
            "подрыты",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let ranked_potrety = rank_suggestions("потреты", &potrety_raw);
        assert_eq!(ranked_potrety[0].text, "портреты", "ranked={ranked_potrety:?}");
        assert!(
            !ranked_potrety.iter().any(|c| c.text == "потерты" || c.text == "потрете"),
            "yo-stripped clones should be deduplicated when canonical ё forms exist: {ranked_potrety:?}"
        );
        match decide("потреты", &potrety_raw, &empty, &empty) {
            CheckDecision::AutoCorrect(top) => assert_eq!(top, "портреты"),
            CheckDecision::Ambiguous(list) => assert_eq!(list[0], "портреты"),
            other => panic!("unexpected decision for потреты: {other:?}"),
        }

        let potrety_title_raw: Vec<String> = potrety_raw
            .iter()
            .map(|s| match_case("Потреты", s))
            .collect();
        match decide("Потреты", &potrety_title_raw, &empty, &empty) {
            CheckDecision::AutoCorrect(top) => assert_eq!(top, "Портреты"),
            CheckDecision::Ambiguous(list) => assert_eq!(list[0], "Портреты"),
            other => panic!("unexpected decision for Потреты: {other:?}"),
        }

        // 2. "Еван" / "еван": "Иван" MUST rank #1 ahead of "жеван"/"жёван"
        let evan_mixed: Vec<String> = ["жёван", "жеван", "Иван", "явен", "вена"]
            .into_iter()
            .map(String::from)
            .collect();
        let ranked_evan_no_freq =
            rank_suggestions_with_freq("Еван", &evan_mixed, &FrequencyTable::default());
        assert_eq!(ranked_evan_no_freq[0].text, "Иван");
        assert_eq!(
            ranked_evan_no_freq[0].score,
            COST_PHONETIC + BONUS_NATIVE_TITLE_CASE + 2 * TIEBREAKER_PER_RANK
        );

        let ranked_evan_title = rank_suggestions("Еван", &evan_mixed);
        assert_eq!(ranked_evan_title[0].text, "Иван");
        assert_eq!(ranked_evan_title[0].edit_score, COST_PHONETIC);
        assert!(ranked_evan_title[0].freq_bonus < 0);
        assert_eq!(
            ranked_evan_title[0].score,
            COST_PHONETIC
                + BONUS_NATIVE_TITLE_CASE
                + 2 * TIEBREAKER_PER_RANK
                + ranked_evan_title[0].freq_bonus
        );
        assert_eq!(
            decide("Еван", &evan_mixed, &empty, &empty),
            CheckDecision::AutoCorrect("Иван".into())
        );

        let evan_lower_ranked = rank_suggestions("еван", &evan_mixed);
        assert_eq!(evan_lower_ranked[0].text, "Иван");

        let evan_win_title: Vec<String> = [
            "Иван", "Ева", "Яван", "Леван", "Севан", "Евин", "Ван", "Жёван", "Жеван",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let ranked_evan_win = rank_suggestions("Еван", &evan_win_title);
        assert_eq!(ranked_evan_win[0].text, "Иван");
        assert_eq!(
            decide("Еван", &evan_win_title, &empty, &empty),
            CheckDecision::AutoCorrect("Иван".into())
        );

        // 3. "портерты" -> AutoCorrect("портреты")
        let porterty_raw: Vec<String> = [
            "портреты",
            "протёрты",
            "протерты",
            "портеры",
            "потёрты",
            "потерты",
            "портер ты",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            decide("портерты", &porterty_raw, &empty, &empty),
            CheckDecision::AutoCorrect("портреты".into())
        );

        // 4. Clear Russian & English typos -> AutoCorrect
        assert_eq!(
            decide(
                "ошыбка",
                &["ошибка".into(), "ошибке".into(), "ошибку".into()],
                &empty,
                &empty
            ),
            CheckDecision::AutoCorrect("ошибка".into())
        );
        assert_eq!(
            decide(
                "поплнения",
                &["пополнения".into(), "пополнение".into(), "пополнению".into()],
                &empty,
                &empty
            ),
            CheckDecision::AutoCorrect("пополнения".into())
        );
        assert_eq!(
            decide(
                "привте",
                &[
                    "привет".into(),
                    "привете".into(),
                    "принте".into(),
                    "приюте".into(),
                ],
                &empty,
                &empty
            ),
            CheckDecision::AutoCorrect("привет".into())
        );
        assert_eq!(
            decide(
                "сдлеать",
                &["сделать".into(), "сделаться".into(), "седлать".into()],
                &empty,
                &empty
            ),
            CheckDecision::AutoCorrect("сделать".into())
        );
        assert_eq!(
            decide(
                "проврека",
                &["проверка".into(), "проверке".into(), "проверку".into()],
                &empty,
                &empty
            ),
            CheckDecision::AutoCorrect("проверка".into())
        );
        assert_eq!(
            decide("recieve", &["receive".into()], &empty, &empty),
            CheckDecision::AutoCorrect("receive".into())
        );
        assert_eq!(
            decide(
                "speling",
                &[
                    "spelling".into(),
                    "spieling".into(),
                    "sperling".into(),
                    "spilling".into(),
                ],
                &empty,
                &empty
            ),
            CheckDecision::AutoCorrect("spelling".into())
        );

        // 5. "можнос" stays Ambiguous rather than silently dropping 'с' when "можно с" is close
        assert_eq!(
            decide(
                "можнос",
                &["можно".into(), "можно с".into(), "монжус".into()],
                &empty,
                &empty
            ),
            CheckDecision::Ambiguous(vec!["можно".into(), "можно с".into(), "монжус".into()])
        );

        // 6. "какоето" prefers hyphenated single word "какое-то" over split "какое то"
        assert_eq!(
            decide(
                "какоето",
                &["какое-то".into(), "какое то".into(), "какие-то".into()],
                &empty,
                &empty
            ),
            CheckDecision::AutoCorrect("какое-то".into())
        );
    }

    #[test]
    fn user_dictionary_crud_and_txt_roundtrip() {
        let dir = unique_temp_dir("dict");
        let dict_path = dir.join("spellcheck_dict.txt");
        let export_path = dir.join("export.txt");
        let import_path = dir.join("import.txt");

        let mut dict = UserDictionary::load_from(&dict_path);
        assert!(dict.list().is_empty());

        let list = dict.add("  Snipcast  ").unwrap();
        assert_eq!(list, vec!["snipcast"]);
        assert!(dict.contains("SNIPCAST"));
        assert!(dict.words_set().contains("snipcast"));
        assert!(dict.add("   ").is_err());
        assert!(dict.add("two words").is_err());

        dict.add("бета").unwrap();
        dict.add("альфа").unwrap();
        assert_eq!(dict.list(), vec!["snipcast", "альфа", "бета"]);

        // Stored on disk as clean plain UTF-8 lines (zero JSON, zero comments)
        let saved = fs::read_to_string(&dict_path).unwrap();
        assert_eq!(saved, "snipcast\nальфа\nбета\n");
        assert!(!saved.contains('{') && !saved.contains('#'));

        // Reload from disk verifies atomic persistence
        let reloaded = UserDictionary::load_from(&dict_path);
        assert_eq!(reloaded.list(), vec!["snipcast", "альфа", "бета"]);

        // Export to txt
        let exported = reloaded.export_txt(&export_path).unwrap();
        assert_eq!(exported, 3);
        let txt = fs::read_to_string(&export_path).unwrap();
        assert_eq!(txt, "snipcast\nальфа\nбета\n");

        // Remove word
        let after_remove = dict.remove("Альфа").unwrap();
        assert_eq!(after_remove, vec!["snipcast", "бета"]);
        assert!(!dict.contains("альфа"));

        // Import txt with BOM, comments, blanks, duplicates, invalid entries
        fs::write(
            &import_path,
            "\u{feff}# comment\n\nГамма\nsnipcast\ninvalid phrase\nДельта\n",
        )
        .unwrap();
        let after_import = dict.import_txt(&import_path).unwrap();
        assert_eq!(after_import, vec!["snipcast", "бета", "гамма", "дельта"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_dictionary_ensure_file_migrates_legacy_json_and_reloads_on_mtime() {
        // 1. Legacy spellcheck_dict.json auto-migrates into plain-text spellcheck_dict.txt
        let dir = unique_temp_dir("dict_migrate");
        let legacy_path = dir.join("spellcheck_dict.json");
        let txt_path = dir.join("spellcheck_dict.txt");
        fs::write(
            &legacy_path,
            r#"{"version":1,"words":["комит","макетикс","  Таб  ","портрет"]}"#,
        )
        .unwrap();

        let dict = UserDictionary::load_from(&txt_path);
        assert_eq!(dict.list(), vec!["комит", "макетикс", "портрет", "таб"]);
        assert!(txt_path.exists());
        assert_eq!(
            fs::read_to_string(&txt_path).unwrap(),
            "комит\nмакетикс\nпортрет\nтаб\n"
        );
        let _ = fs::remove_dir_all(&dir);

        // 2. ensure_file creates an empty plain-text file and reload_if_changed picks up external edits
        let dir2 = unique_temp_dir("dict_reload");
        let dict_path = dir2.join("spellcheck_dict.txt");

        let mut dict = UserDictionary::load_from_with_interval(&dict_path, Duration::ZERO);
        assert!(!dict_path.exists());
        assert_eq!(dict.ensure_file().unwrap(), dict_path.as_path());
        assert!(dict_path.exists());
        assert_eq!(fs::read_to_string(&dict_path).unwrap(), "");
        assert_eq!(dict.reload(), (vec![], false));

        fs::write(&dict_path, "\u{feff}Snipcast\n\n  Омега  \nsnipcast\n").unwrap();
        assert!(dict.reload_if_changed());
        assert_eq!(dict.list(), vec!["snipcast", "омега"]);
        assert!(!dict.reload_if_changed());

        // Throttled dictionary ignores edits until poll_interval elapses
        let mut throttled =
            UserDictionary::load_from_with_interval(&dict_path, Duration::from_secs(60));
        fs::write(&dict_path, "одно\nдва\nтри\n").unwrap();
        assert!(!throttled.reload_if_changed());
        assert_eq!(throttled.list(), vec!["snipcast", "омега"]);
        let (words, changed) = throttled.reload();
        assert!(changed);
        assert_eq!(words, vec!["два", "одно", "три"]);

        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn common_typos_parses_all_separators_matches_case_and_reloads() {
        // Space-separated single and multi-word rules
        assert_eq!(
            parse_replace_line("потрет портрет"),
            Some(("потрет".into(), "портрет".into()))
        );
        assert_eq!(
            parse_replace_line("  Потрет   портрет  "),
            Some(("потрет".into(), "портрет".into()))
        );
        assert_eq!(
            parse_replace_line("можнос можно с"),
            Some(("можнос".into(), "можно с".into()))
        );
        // Explicit separators: =, ->, →, \t
        assert_eq!(
            parse_replace_line("потрет = портрет"),
            Some(("потрет".into(), "портрет".into()))
        );
        assert_eq!(
            parse_replace_line("можнос = можно с"),
            Some(("можнос".into(), "можно с".into()))
        );
        assert_eq!(
            parse_replace_line("потрет -> портрет"),
            Some(("потрет".into(), "портрет".into()))
        );
        assert_eq!(
            parse_replace_line("потрет → портрет"),
            Some(("потрет".into(), "портрет".into()))
        );
        assert_eq!(
            parse_replace_line("потрет\tпортрет"),
            Some(("потрет".into(), "портрет".into()))
        );
        assert_eq!(
            parse_replace_line("можнос\tможно с"),
            Some(("можнос".into(), "можно с".into()))
        );
        // Skips blanks, comments, single tokens, multi-word typos, and self-mappings
        assert_eq!(parse_replace_line(""), None);
        assert_eq!(parse_replace_line("   "), None);
        assert_eq!(parse_replace_line("# потрет портрет"), None);
        assert_eq!(parse_replace_line("однослово"), None);
        assert_eq!(parse_replace_line("два слова = замена"), None);
        assert_eq!(parse_replace_line("портрет портрет"), None);
        assert_eq!(parse_replace_line("Портрет = портрет"), None);

        // Case matching with lookup
        let dir = unique_temp_dir("common_typos");
        let path = dir.join("spellcheck_replace.txt");
        let import_path = dir.join("import_replace.txt");
        let export_path = dir.join("export_replace.txt");

        let mut typos = CommonTypos::load_from_with_interval(&path, Duration::ZERO);
        assert_eq!(typos.count(), 0);
        assert!(!path.exists());
        assert_eq!(typos.ensure_file().unwrap(), path.as_path());
        assert!(path.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "");

        // External edit picked up by reload_if_changed
        fs::write(
            &path,
            "\u{feff}потрет портрет\nможнос = можно с\n# skip\nсамо само\n",
        )
        .unwrap();
        assert!(typos.reload_if_changed());
        assert_eq!(typos.count(), 2);
        assert_eq!(typos.lookup("потрет"), Some("портрет"));
        assert_eq!(typos.lookup("Потрет"), Some("портрет"));
        assert_eq!(match_case("Потрет", typos.lookup("Потрет").unwrap()), "Портрет");
        assert_eq!(match_case("ПОТРЕТ", typos.lookup("ПОТРЕТ").unwrap()), "ПОРТРЕТ");
        assert_eq!(
            match_case("Можнос", typos.lookup("Можнос").unwrap()),
            "Можно с"
        );
        assert!(!typos.reload_if_changed());

        // Import merges rules and writes clean space-separated format
        fs::write(&import_path, "тк -> так\nеван → иван\n").unwrap();
        let total = typos.import_txt(&import_path).unwrap();
        assert_eq!(total, 4);
        assert_eq!(
            typos.list(),
            vec![
                ("еван".into(), "иван".into()),
                ("можнос".into(), "можно с".into()),
                ("потрет".into(), "портрет".into()),
                ("тк".into(), "так".into()),
            ]
        );
        let on_disk = fs::read_to_string(&path).unwrap();
        assert_eq!(
            on_disk,
            "еван иван\nможнос можно с\nпотрет портрет\nтк так\n"
        );
        assert!(!on_disk.contains('#') && !on_disk.contains('=') && !on_disk.contains('{'));

        // Export writes identical clean format
        let exported = typos.export_txt(&export_path).unwrap();
        assert_eq!(exported, 4);
        assert_eq!(fs::read_to_string(&export_path).unwrap(), on_disk);

        // Throttled instance waits for poll_interval until explicit reload
        let mut throttled =
            CommonTypos::load_from_with_interval(&path, Duration::from_secs(60));
        fs::write(&path, "привте привет\n").unwrap();
        assert!(!throttled.reload_if_changed());
        assert_eq!(throttled.count(), 4);
        let (count, changed) = throttled.reload();
        assert!(changed);
        assert_eq!(count, 1);
        assert_eq!(throttled.lookup("привте"), Some("привет"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedded_frequency_resources_have_no_comment_lines() {
        assert!(
            !DEFAULT_FREQ_RU
                .lines()
                .any(|l| l.trim_start().starts_with('#')),
            "spellcheck_freq_ru.txt must not contain '#' comment lines"
        );
        assert!(
            !DEFAULT_FREQ_EN
                .lines()
                .any(|l| l.trim_start().starts_with('#')),
            "spellcheck_freq_en.txt must not contain '#' comment lines"
        );
    }

    #[test]
    fn session_memory_auto_learn_after_two_undos() {
        let mut mem = SessionMemory::new();
        assert!(!mem.is_ignored("Снипкаст"));

        // First undo increments count without ignoring yet so 2nd undo remains reachable
        assert!(!mem.record_undo("Снипкаст"));
        assert!(!mem.is_ignored("снипкаст"));
        assert!(!mem.ignored_set().contains("снипкаст"));

        // Second undo triggers learn prompt and ignores for the rest of the session
        assert!(mem.record_undo("СНИПКАСТ"));
        assert!(mem.is_ignored("снипкаст"));
        assert!(mem.ignored_set().contains("снипкаст"));

        // Clear resets both ignore and counter
        mem.clear_word("снипкаст");
        assert!(!mem.is_ignored("снипкаст"));
        assert!(!mem.record_undo("снипкаст"));

        // Direct ignore works
        mem.ignore("Термин");
        assert!(mem.is_ignored("термин"));
    }

    #[test]
    fn spell_popup_view_omits_none_corrected() {
        let view_none = SpellPopupView {
            mode: "ambiguous".into(),
            original: "привте".into(),
            corrected: None,
            candidates: vec!["привет".into()],
            selected: None,
        };
        let val_none = serde_json::to_value(&view_none).unwrap();
        assert!(val_none.get("corrected").is_none());
        assert!(val_none.get("selected").is_none());
        let roundtrip_none: SpellPopupView = serde_json::from_value(val_none).unwrap();
        assert_eq!(roundtrip_none, view_none);

        let view_some = SpellPopupView {
            selected: Some(0),
            ..view_none
        };
        let val_some = serde_json::to_value(&view_some).unwrap();
        assert!(val_some.get("corrected").is_none());
        assert_eq!(val_some.get("selected"), Some(&serde_json::json!(0)));
        let roundtrip_some: SpellPopupView = serde_json::from_value(val_some).unwrap();
        assert_eq!(roundtrip_some, view_some);
    }

    #[test]
    fn excluded_apps_matching() {
        let cfg = SpellcheckConfig::default();
        assert!(is_excluded_app("code.exe", &cfg));
        assert!(is_excluded_app("C:\\Program Files\\VS Code\\Code.exe", &cfg));
        assert!(is_excluded_app("WindowsTerminal", &cfg));
        assert!(is_excluded_app("PWSH.EXE", &cfg));
        assert!(!is_excluded_app("notepad.exe", &cfg));
        assert!(!is_excluded_app("", &cfg));
    }

    #[test]
    fn config_defaults_serde_and_validation() {
        let mut app = AppConfig::default();
        assert!(app.spellcheck.enabled);
        assert!(app.spellcheck.trigger_space);
        assert!(app.spellcheck.trigger_punctuation);
        assert!(!app.spellcheck.trigger_enter);
        assert!(app.spellcheck.show_popup);
        assert!(app.spellcheck.toggle_hotkey.is_empty());
        assert_eq!(
            app.spellcheck.excluded_apps,
            vec![
                "code.exe",
                "windowsterminal.exe",
                "cmd.exe",
                "powershell.exe",
                "pwsh.exe"
            ]
        );

        let from_empty: SpellcheckConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(from_empty, app.spellcheck);
        assert!(validate(&app).is_ok());

        // No triggers active while enabled
        app.spellcheck.trigger_space = false;
        app.spellcheck.trigger_punctuation = false;
        app.spellcheck.trigger_enter = false;
        assert_eq!(
            validate(&app).unwrap_err(),
            "Выберите хотя бы один триггер проверки"
        );
        // Allowed when disabled
        app.spellcheck.enabled = false;
        assert!(validate(&app).is_ok());
        app.spellcheck.enabled = true;
        app.spellcheck.trigger_space = true;

        // Excluded apps bounds
        app.spellcheck.excluded_apps = vec!["a.exe".into(); 101];
        assert!(validate(&app).is_err());
        app.spellcheck.excluded_apps = vec!["a".repeat(261)];
        assert!(validate(&app).is_err());
        app.spellcheck.excluded_apps = vec!["code.exe".into()];
        assert!(validate(&app).is_ok());

        // Hotkey validation: conflict with text_suggestions, palette, F12, SUPER, bare letter
        app.spellcheck.toggle_hotkey = app.text_suggestions.toggle_hotkey.clone();
        assert!(validate(&app).is_err());
        app.spellcheck.toggle_hotkey = app.palette_hotkey.clone();
        assert!(validate(&app).is_err());
        app.spellcheck.toggle_hotkey = "F12".into();
        assert!(validate(&app).is_err());
        app.spellcheck.toggle_hotkey = "Super+K".into();
        assert!(validate(&app).is_err());
        app.spellcheck.toggle_hotkey = "K".into();
        assert!(validate(&app).is_err());

        // Valid hotkeys
        app.spellcheck.toggle_hotkey = "F10".into();
        assert!(validate(&app).is_ok());
        app.spellcheck.toggle_hotkey = "Control+Alt+S".into();
        assert!(validate(&app).is_ok());
    }

    #[test]
    fn frequency_table_parses_comments_bom_counts_and_duplicates() {
        let ru_src = "\u{feff}# Комментарий\n\n  Привет 12345 \nСДЕЛАТЬ\t9999\nпривет 1\n# ещё комментарий\nпортреты\n";
        let en_src = "# EN header\n\nThe 999999\nhello\nTHE 1\nreceive 5000\n";
        let freq = FrequencyTable::from_texts(ru_src, en_src);

        assert_eq!(freq.ru_len(), 3);
        assert_eq!(freq.en_len(), 3);
        // Duplicates keep the earliest (smallest) 1-based rank
        assert_eq!(freq.rank_word("привет"), Some(1));
        assert_eq!(freq.rank_word("ПРИВЕТ"), Some(1));
        assert_eq!(freq.rank_word("сделать"), Some(2));
        assert_eq!(freq.rank_word("портреты"), Some(3));
        assert_eq!(freq.rank_word("the"), Some(1));
        assert_eq!(freq.rank_word("hello"), Some(2));
        assert_eq!(freq.rank_word("receive"), Some(3));
        assert_eq!(freq.rank_word("неизвестное"), None);

        // Bonus curve check
        assert_eq!(FrequencyTable::bonus_for_rank(Some(1)), -42);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(500)), -42);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(501)), -35);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(2_000)), -35);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(2_001)), -27);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(8_000)), -27);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(8_001)), -18);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(20_000)), -18);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(20_001)), -10);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(50_000)), -10);
        assert_eq!(FrequencyTable::bonus_for_rank(Some(50_001)), -5);
        assert_eq!(FrequencyTable::bonus_for_rank(None), 0);
    }

    #[test]
    fn frequency_table_handles_yo_and_ye_lookup() {
        // Case 1: dictionary stores `е`-forms (`еще`, `черный`) -> `ё`-queries resolve to them.
        // Case 2: dictionary stores `ё`-form (`ёлка`) -> `е`-query (`елка`) resolves to it.
        // Case 3: dictionary stores BOTH `небо` (rank 1) and `нёбо` (rank 5) -> verbatim rank preserved.
        let ru_src = "небо\nеще\nчерный\nёлка\nнёбо\n";
        let freq = FrequencyTable::from_texts(ru_src, "");

        assert_eq!(freq.rank_word("еще"), Some(2));
        assert_eq!(freq.rank_word("ещё"), Some(2));
        assert_eq!(freq.rank_word("чёрный"), Some(3));
        assert_eq!(freq.rank_word("ёлка"), Some(4));
        assert_eq!(freq.rank_word("елка"), Some(4));
        assert_eq!(freq.rank_word("небо"), Some(1));
        assert_eq!(freq.rank_word("нёбо"), Some(5));
        assert_eq!(freq.rank_word("потёрты"), None);
        assert_eq!(freq.rank_word("жёван"), None);
    }

    #[test]
    fn embedded_frequency_tables_contain_expected_ru_and_en_words() {
        let freq = FrequencyTable::embedded_default();
        assert!(freq.ru_len() >= 30_000 && freq.ru_len() <= 40_000, "ru_len={}", freq.ru_len());
        assert!(freq.en_len() >= 15_000 && freq.en_len() <= 20_000, "en_len={}", freq.en_len());

        for w in [
            "портреты",
            "иван",
            "проверка",
            "словарь",
            "сделать",
            "привет",
            "ошибка",
            "пополнения",
            "ещё",
            "всё",
        ] {
            assert!(
                freq.rank_word(w).is_some(),
                "expected Russian word {w:?} in embedded frequency table"
            );
        }
        for w in ["the", "hello", "receive", "spelling", "dictionary"] {
            assert!(
                freq.rank_word(w).is_some(),
                "expected English word {w:?} in embedded frequency table"
            );
        }
        // Rare inflectional noise words from Windows COM should stay absent
        assert_eq!(freq.rank_word("потёрты"), None);
        assert_eq!(freq.rank_word("потрёте"), None);
        assert_eq!(freq.rank_word("жёван"), None);
    }

    #[test]
    fn frequency_store_materializes_and_reloads_on_edit() {
        let dir = unique_temp_dir("freq_store");
        let ru_path = dir.join("spellcheck_freq_ru.txt");
        let en_path = dir.join("spellcheck_freq_en.txt");

        assert!(!ru_path.exists());
        assert!(!en_path.exists());

        // First access materializes defaults atomically to disk
        let mut store = FrequencyStore::new_for_paths(
            ru_path.clone(),
            en_path.clone(),
            Duration::ZERO,
        );
        assert!(ru_path.exists());
        assert!(en_path.exists());
        let initial = store.info();
        assert!(initial.ru_count >= 30_000);
        assert!(initial.en_count >= 15_000);
        assert_eq!(initial.dir, dir.to_string_lossy());

        // Edit RU file on disk -> automatic mtime/size refresh picks up changes
        fs::write(&ru_path, "# custom\nснипкаст 9999\nпривет\n").unwrap();
        store.refresh_if_needed(false);
        assert_eq!(store.info().ru_count, 2);
        assert_eq!(store.table.rank_word("снипкаст"), Some(1));
        assert_eq!(store.table.rank_word("привет"), Some(2));
        assert_eq!(store.table.rank_word("портреты"), None);

        // Existing user file is NOT overwritten on fresh load
        let store2 = FrequencyStore::new_for_paths(
            ru_path.clone(),
            en_path.clone(),
            Duration::from_secs(60),
        );
        assert_eq!(store2.info().ru_count, 2);
        assert_eq!(store2.table.rank_word("снипкаст"), Some(1));

        // Throttled store ignores edits within poll_interval until force-reloaded
        let mut throttled = FrequencyStore::new_for_paths(
            ru_path.clone(),
            en_path.clone(),
            Duration::from_secs(60),
        );
        fs::write(&ru_path, "одно\nдва\nтри\n").unwrap();
        throttled.refresh_if_needed(false);
        assert_eq!(throttled.info().ru_count, 2);
        throttled.refresh_if_needed(true);
        assert_eq!(throttled.info().ru_count, 3);
        assert_eq!(throttled.table.rank_word("три"), Some(3));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn frequency_tiebreaks_equal_edits_but_never_overrides_closer_edit_or_safety_gates() {
        let empty = HashSet::new();
        let freq = FrequencyTable::from_texts(
            "работа\nпривет\nкот\n",
            "world\n",
        );

        // 1. Equal edit distance: common word ("работа", rank 1 -> -42) beats rare/absent word ("работя")
        // even when the rare word appears earlier in raw COM suggestions!
        // Typo "рабато" vs "работа" (a/o phonetic 45 + o/a phonetic 45 = 90) vs "робото" etc.
        // Better: exact equal single-edit cost: "работу" -> wait: "работп" vs "работа" (п->а: adjacent=50) vs "работы" (п->ы: 100).
        // Pure equal standard substitution (100 vs 100): "рабита" -> "работа" (и->о = 100) vs "рабста" (и->с = 100).
        let raw_tie: Vec<String> = vec!["рабста".into(), "работа".into()];
        let ranked_no_freq =
            rank_suggestions_with_freq("рабита", &raw_tie, &FrequencyTable::default());
        assert_eq!(ranked_no_freq[0].text, "рабста");
        assert_eq!(ranked_no_freq[0].edit_score, ranked_no_freq[1].edit_score);

        let ranked_with_freq = rank_suggestions_with_freq("рабита", &raw_tie, &freq);
        assert_eq!(ranked_with_freq[0].text, "работа");
        assert_eq!(ranked_with_freq[0].freq_bonus, -42);
        assert_eq!(ranked_with_freq[1].freq_bonus, 0);
        assert_eq!(
            decide_with_freq("рабита", &raw_tie, &empty, &empty, &freq),
            CheckDecision::AutoCorrect("работа".into())
        );

        // 2. Safety: common rank-1 word with 2 harsh edits ("работа" from "рабыты": 200 - 42 = 158)
        // MUST NOT override a 1-edit rare word ("рабыня" or "рабыту": 100 - 0 = 100).
        let raw_closer_rare: Vec<String> = vec!["работа".into(), "рабыту".into()];
        let ranked_safety = rank_suggestions_with_freq("рабыты", &raw_closer_rare, &freq);
        assert_eq!(ranked_safety[0].text, "рабыту", "ranked={ranked_safety:?}");
        assert!(ranked_safety[0].score < ranked_safety[1].score);

        // 3. Safety: common rank-1 word with 1 harsh substitution (edit_score = 100)
        // MUST NOT override a closer phonetic 1-typo rare word (edit_score = 45): 45 < 100 - 42 = 58.
        let raw_phonetic_vs_common: Vec<String> = vec!["привет".into(), "привек".into()];
        // "привег" -> "привек" (г↔к phonetic = 45) vs "привет" (г->т = 100 + 35 final sub = 135, -42 = 93)
        let ranked_phonetic =
            rank_suggestions_with_freq("привег", &raw_phonetic_vs_common, &freq);
        assert_eq!(ranked_phonetic[0].text, "привек");

        // 4. Safety: edit_score still gates AutoCorrect on short words (< 6 chars)!
        // "кют" -> "кот": edit_score = 100 (> AUTOCORRECT_MAX_SCORE_SHORT = 95).
        // Even with rank-1 bonus (-42 -> score = 58 <= 95), it MUST stay Ambiguous, not AutoCorrect!
        let dec_short_harsh = decide_with_freq("кют", &["кот".into()], &empty, &empty, &freq);
        assert_eq!(dec_short_harsh, CheckDecision::Ambiguous(vec!["кот".into()]));

        // 5. Safety: edit_score gates AutoCorrect on 2-harsh-edit long words too!
        // "рабыты" -> "работа": dist = 2, edit_score = 200 (> 130), even with -42 -> 158, must stay Ambiguous.
        // Also test borderline: 1 standard (100) + 1 phonetic (45) = 145 (> 130), with -42 -> score = 103 (<= 130)!
        // "рабыта" -> "работа": ы->о (100), plus "робыта" -> "работа": о->а (45) + ы->о (100) = 145!
        let dec_long_harsh =
            decide_with_freq("робыта", &["работа".into()], &empty, &empty, &freq);
        assert_eq!(
            dec_long_harsh,
            CheckDecision::Ambiguous(vec!["работа".into()])
        );
    }

    #[test]
    fn freq_dict_info_serializes_camel_case() {
        let info = FreqDictInfo {
            dir: r"C:\Snipcast".into(),
            ru_path: r"C:\Snipcast\spellcheck_freq_ru.txt".into(),
            en_path: r"C:\Snipcast\spellcheck_freq_en.txt".into(),
            ru_count: 36_000,
            en_count: 18_000,
        };
        let val = serde_json::to_value(&info).unwrap();
        assert_eq!(val["ruPath"], r"C:\Snipcast\spellcheck_freq_ru.txt");
        assert_eq!(val["enPath"], r"C:\Snipcast\spellcheck_freq_en.txt");
        assert_eq!(val["ruCount"], 36_000);
        assert_eq!(val["enCount"], 18_000);
        let roundtrip: FreqDictInfo = serde_json::from_value(val).unwrap();
        assert_eq!(roundtrip, info);
    }

    #[test]
    fn user_dictionary_and_custom_freq_words_generate_ranked_suggestions() {
        let empty = HashSet::new();
        let com_raw: Vec<String> = ["закосите", "закормите", "знакомите"]
            .into_iter()
            .map(String::from)
            .collect();

        // 1. Adding "закоммитил" to user dictionary makes "закомитил" suggest/autocorrect to "закоммитил"
        //    instead of Windows COM's unrelated ["закосите", "закормите", "знакомите"].
        let mut dict = HashSet::new();
        dict.insert("закоммитил".to_string());
        dict.insert("снипкаст".to_string());
        dict.insert("snipcast".to_string());

        let ranked = rank_suggestions_with_user_dict(
            "закомитил",
            &com_raw,
            &dict,
            &FrequencyTable::default(),
        );
        assert_eq!(ranked[0].text, "закоммитил", "ranked={ranked:?}");
        assert_eq!(ranked[0].dist, 1);
        assert_eq!(ranked[0].edit_score, COST_DOUBLE_LETTER);
        assert_eq!(ranked[0].freq_bonus, BONUS_USER_WORD);
        assert_eq!(
            decide("закомитил", &com_raw, &dict, &empty),
            CheckDecision::AutoCorrect("закоммитил".into())
        );
        // Preserves Title Case and handles 2-typo variants
        assert_eq!(
            decide("Закомитил", &com_raw, &dict, &empty),
            CheckDecision::AutoCorrect("Закоммитил".into())
        );
        assert_eq!(
            decide("зокомитил", &com_raw, &dict, &empty),
            CheckDecision::AutoCorrect("закоммитил".into())
        );
        // Works even when Windows COM returns zero suggestions for a jargon word
        assert_eq!(
            decide("снипкат", &[], &dict, &empty),
            CheckDecision::AutoCorrect("снипкаст".into())
        );
        assert_eq!(
            decide("snipcat", &[], &dict, &empty),
            CheckDecision::AutoCorrect("snipcast".into())
        );
        // Exact user dictionary word remains Valid
        assert_eq!(
            decide("закоммитил", &com_raw, &dict, &empty),
            CheckDecision::Valid
        );

        // 2. Adding "закоммитил" only to frequency dictionary (custom non-default word) also works:
        //    verbatim is Valid and typos suggest/autocorrect to "закоммитил".
        let custom_freq = FrequencyTable::from_texts("работа\nзакоммитил\n", "hello\nsnipcast\n");
        assert!(custom_freq.is_custom_word("закоммитил"));
        assert!(custom_freq.is_custom_word("snipcast"));
        assert!(!custom_freq.is_custom_word("работа"));
        assert!(!custom_freq.is_custom_word("hello"));

        assert_eq!(
            decide_with_freq("закоммитил", &com_raw, &empty, &empty, &custom_freq),
            CheckDecision::Valid
        );
        assert_eq!(
            decide_with_freq("закомитил", &com_raw, &empty, &empty, &custom_freq),
            CheckDecision::AutoCorrect("закоммитил".into())
        );
        assert_eq!(
            decide_with_freq("snipcat", &[], &empty, &empty, &custom_freq),
            CheckDecision::AutoCorrect("snipcast".into())
        );

        // 3. No duplicate when word is present in BOTH user_dict and custom_freq (and/or COM)
        let both_ranked =
            rank_suggestions_with_user_dict("закомитил", &com_raw, &dict, &custom_freq);
        assert_eq!(
            both_ranked
                .iter()
                .filter(|c| c.text.eq_ignore_ascii_case("закоммитил"))
                .count(),
            1
        );

        // 4. Safety: short harsh edit against user_dict still stays Ambiguous, never blind AutoCorrect
        let mut short_dict = HashSet::new();
        short_dict.insert("бот".to_string());
        assert_eq!(
            decide_with_freq("кют", &[], &short_dict, &empty, &FrequencyTable::default()),
            CheckDecision::Valid // dist("кют", "бот") == 2 > max_dist(3) == 1
        );
        short_dict.insert("кят".to_string());
        assert_eq!(
            decide_with_freq("кют", &[], &short_dict, &empty, &FrequencyTable::default()),
            CheckDecision::Ambiguous(vec!["кят".into()]) // edit_score=100 > AUTOCORRECT_MAX_SCORE_SHORT(95)
        );

        // 5. close_freq_candidates finds close 1-typo standard words from embedded frequency table
        let embedded = FrequencyTable::embedded_default();
        let close = embedded.close_freq_candidates("програма");
        assert!(
            close.iter().any(|w| w == "программа"),
            "expected 'программа' in close_freq_candidates: {close:?}"
        );

        // 6. Syllable omission vs double consonant swap:
        //    "модифировать" -> "модифицировать" (105 + 15 = 120) must beat "мотивировать" (70 + 70 = 140)
        //    and NEVER blindly auto-correct to "мотивировать"!
        assert_eq!(
            weighted_edit_distance("модифировать", "мотивировать"),
            2 * COST_CONSONANT_PHONETIC
        );
        assert_eq!(
            weighted_edit_distance("модифировать", "модифицировать"),
            COST_INNER_SYLLABLE_INSERT
        );
        let mod_raw: Vec<String> = [
            "модифицировать",
            "мотивировать",
            "моделировать",
            "медитировать",
            "модулировать",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        match decide("модифировать", &mod_raw, &empty, &empty) {
            CheckDecision::Ambiguous(list) => {
                assert_eq!(list[0], "модифицировать", "list={list:?}");
                assert!(list.iter().any(|w| w == "мотивировать"), "list={list:?}");
                assert_eq!(list.len(), 5, "expected up to 5 candidates: {list:?}");
            }
            CheckDecision::AutoCorrect(w) => assert_eq!(w, "модифицировать"),
            other => panic!("unexpected decision for 'модифировать': {other:?}"),
        }
        // Even if "модифицировать" were absent, two consonant swaps must stay Ambiguous, never AutoCorrect!
        let mod_only_motiv: Vec<String> = ["мотивировать", "моделировать"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            decide("модифировать", &mod_only_motiv, &empty, &empty),
            CheckDecision::Ambiguous(vec!["мотивировать".into(), "моделировать".into()])
        );
    }

    #[test]
    fn spellcheck_config_engine_defaults_and_validates() {
        let parsed: SpellcheckConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert_eq!(parsed.engine, SPELLCHECK_ENGINE_WINDOWS);

        let mut cfg = AppConfig::default();
        for valid_engine in [
            SPELLCHECK_ENGINE_WINDOWS,
            SPELLCHECK_ENGINE_HUNSPELL,
            SPELLCHECK_ENGINE_SYMSPELL,
            SPELLCHECK_ENGINE_HYBRID,
        ] {
            cfg.spellcheck.engine = valid_engine.into();
            assert!(
                validate(&cfg).is_ok(),
                "expected valid engine {valid_engine:?}"
            );
        }

        cfg.spellcheck.engine = "unknown_engine".into();
        assert!(validate(&cfg).is_err());
    }
}
