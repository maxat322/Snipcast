//! Local offline spellcheck engines:
//! - Option 1 (`hunspell`): Pure-Rust Hunspell via `spellbook` with embedded UTF-8 `ru_RU` / `en_US` dictionaries.
//! - Option 2 (`symspell`): Pure-Rust O(1) symmetric-delete index (`prefix_length = 7`, edit distance <= 2)
//!   over the frequency lists + dictionary base stems.
//! - Combined (`hybrid`): Hunspell morphological validity + union of Hunspell & SymSpell candidates.

use crate::spellcheck::{
    damerau_levenshtein, detect_language_tag, freq_entries_snapshot, freq_generation, match_case,
    russian_syllable_omission_probes, weighted_edit_distance, SPELLCHECK_ENGINE_HUNSPELL,
    SPELLCHECK_ENGINE_HYBRID, SPELLCHECK_ENGINE_SYMSPELL,
};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

const HUNSPELL_DICTS_ZIP: &[u8] = include_bytes!("../resources/hunspell_dicts.zip");
const HUNSPELL_SUGGEST_LIMIT: usize = 15;
const SYMSPELL_SUGGEST_LIMIT: usize = 25;
const SYMSPELL_PREFIX_LEN: usize = 7;
const SYMSPELL_MAX_DIST: usize = 2;
const MAX_INDEXED_WORD_CHARS: usize = 64;

struct RawDicts {
    ru_aff: String,
    ru_dic: String,
    en_aff: String,
    en_dic: String,
}

fn load_embedded_dicts() -> Result<RawDicts, String> {
    let cursor = Cursor::new(HUNSPELL_DICTS_ZIP);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| format!("Не удалось открыть встроенные словари Hunspell: {e}"))?;

    let mut read_entry = |name: &str| -> Result<String, String> {
        let mut entry = archive
            .by_name(name)
            .map_err(|e| format!("Отсутствует файл словаря {name}: {e}"))?;
        let mut out = String::with_capacity(entry.size() as usize);
        entry
            .read_to_string(&mut out)
            .map_err(|e| format!("Ошибка чтения словаря {name}: {e}"))?;
        Ok(out)
    };

    Ok(RawDicts {
        ru_aff: read_entry("ru_RU.aff")?,
        ru_dic: read_entry("ru_RU.dic")?,
        en_aff: read_entry("en_US.aff")?,
        en_dic: read_entry("en_US.dic")?,
    })
}

fn fnv1a_chars(chars: &[char]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &c in chars {
        let code = c as u32;
        for b in code.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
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

/// Generates unique FNV-1a hashes for the prefix and all 1-delete / 2-delete variants
/// (Wolf Garbe's SymSpell prefix-length symmetric delete set).
fn prefix_delete_hashes(prefix: &[char], max_dist: usize, out: &mut Vec<u64>) {
    out.clear();
    out.push(fnv1a_chars(prefix));
    let n = prefix.len();
    if max_dist == 0 || n <= 1 {
        return;
    }
    let mut buf: Vec<char> = Vec::with_capacity(n);
    // Distance 1 deletes
    for i in 0..n {
        buf.clear();
        buf.extend_from_slice(&prefix[..i]);
        buf.extend_from_slice(&prefix[i + 1..]);
        out.push(fnv1a_chars(&buf));
    }
    // Distance 2 deletes
    if max_dist >= 2 && n >= 3 {
        for i in 0..n {
            for j in (i + 1)..n {
                buf.clear();
                buf.extend_from_slice(&prefix[..i]);
                buf.extend_from_slice(&prefix[i + 1..j]);
                buf.extend_from_slice(&prefix[j + 1..]);
                out.push(fnv1a_chars(&buf));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
}

/// Option 1: Pure-Rust Hunspell engine powered by `spellbook`.
pub struct HunspellEngine {
    ru: spellbook::Dictionary,
    en: spellbook::Dictionary,
}

impl HunspellEngine {
    pub fn load_embedded() -> Result<Self, String> {
        let raw = load_embedded_dicts()?;
        Self::from_raw(&raw)
    }

    fn from_raw(raw: &RawDicts) -> Result<Self, String> {
        let ru = spellbook::Dictionary::new(&raw.ru_aff, &raw.ru_dic)
            .map_err(|e| format!("Ошибка загрузки словаря ru_RU: {e}"))?;
        let en = spellbook::Dictionary::new(&raw.en_aff, &raw.en_dic)
            .map_err(|e| format!("Ошибка загрузки словаря en_US: {e}"))?;
        Ok(Self { ru, en })
    }

    fn dict_for(&self, lang: &str) -> &spellbook::Dictionary {
        if lang.eq_ignore_ascii_case("ru-RU") || lang.eq_ignore_ascii_case("ru") {
            &self.ru
        } else {
            &self.en
        }
    }

    pub fn is_valid(&self, word: &str, lang: &str) -> bool {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return true;
        }
        let dict = self.dict_for(lang);
        if dict.check(trimmed) {
            return true;
        }
        // Standard Russian text frequently writes `е` instead of `ё` (e.g. `еще`, `все`, `черный`).
        // If `ru_RU` only has the `ё` form, check single-`е` -> `ё` substitutions as valid spelling.
        if (lang.eq_ignore_ascii_case("ru-RU") || lang.eq_ignore_ascii_case("ru"))
            && trimmed.chars().any(|c| c == 'е' || c == 'Е')
        {
            let chars: Vec<char> = trimmed.chars().collect();
            for (idx, &ch) in chars.iter().enumerate() {
                if ch == 'е' || ch == 'Е' {
                    let mut alt = chars.clone();
                    alt[idx] = if ch == 'Е' { 'Ё' } else { 'ё' };
                    let cand: String = alt.into_iter().collect();
                    if dict.check(&cand) {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn suggest(&self, word: &str, lang: &str, limit: usize) -> Vec<String> {
        let trimmed = word.trim();
        if trimmed.is_empty() || limit == 0 {
            return Vec::new();
        }
        let dict = self.dict_for(lang);
        let mut suggestions: Vec<String> = Vec::with_capacity(limit);
        let mut seen_lower: HashSet<String> = HashSet::new();

        if lang.eq_ignore_ascii_case("ru-RU") || lang.eq_ignore_ascii_case("ru") {
            for probe in russian_syllable_omission_probes(trimmed) {
                if suggestions.len() >= limit {
                    break;
                }
                if !seen_lower.contains(&probe) && dict.check(&probe) {
                    let cased = match_case(trimmed, &probe);
                    seen_lower.insert(probe);
                    suggestions.push(cased);
                }
            }
        }

        if suggestions.len() < limit {
            let mut raw = Vec::new();
            dict.suggest(trimmed, &mut raw);
            for s in raw {
                if suggestions.len() >= limit {
                    break;
                }
                let s = s.trim();
                if s.is_empty() {
                    continue;
                }
                let low = s.to_lowercase();
                if seen_lower.insert(low) {
                    suggestions.push(s.to_string());
                }
            }
        }

        suggestions
    }

    pub fn check_word(&self, word: &str, preferred_lang: Option<&str>) -> Option<Vec<String>> {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lang = preferred_lang
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| detect_language_tag(trimmed));

        if self.is_valid(trimmed, lang) {
            return None;
        }
        Some(self.suggest(trimmed, lang, HUNSPELL_SUGGEST_LIMIT))
    }
}

/// Compact CSR-backed SymSpell index for a single language.
struct SymSpellIndex {
    words: Vec<String>,
    word_lens: Vec<u16>,
    word_masks: Vec<u64>,
    ranks: Vec<u32>,
    proper_case: HashMap<u32, String>,
    exact: HashSet<String>,
    keys: Vec<u64>,
    offsets: Vec<u32>,
    postings: Vec<u32>,
}

impl SymSpellIndex {
    fn build(freq_entries: &[(String, u32)], dic_text: &str) -> Self {
        let mut word_to_id: HashMap<String, u32> =
            HashMap::with_capacity(freq_entries.len() + 64_000);
        let mut words: Vec<String> = Vec::with_capacity(freq_entries.len() + 64_000);
        let mut word_lens: Vec<u16> = Vec::with_capacity(freq_entries.len() + 64_000);
        let mut word_masks: Vec<u64> = Vec::with_capacity(freq_entries.len() + 64_000);
        let mut ranks: Vec<u32> = Vec::with_capacity(freq_entries.len() + 64_000);
        let mut proper_case: HashMap<u32, String> = HashMap::new();

        let mut push_word = |raw: &str, rank: u32, keep_proper_case: bool| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return;
            }
            let char_len = trimmed.chars().count();
            if !(2..=MAX_INDEXED_WORD_CHARS).contains(&char_len) {
                return;
            }
            if !trimmed.chars().all(|c| c.is_alphabetic() || c == '-' || c == '\'' || c == '’')
                || !trimmed.chars().any(char::is_alphabetic)
            {
                return;
            }
            let lower = trimmed.to_lowercase();
            if let Some(&id) = word_to_id.get(&lower) {
                let idx = id as usize;
                if rank < ranks[idx] {
                    ranks[idx] = rank;
                }
                if keep_proper_case
                    && trimmed.chars().next().is_some_and(char::is_uppercase)
                    && trimmed.chars().skip(1).any(char::is_lowercase)
                {
                    proper_case.entry(id).or_insert_with(|| trimmed.to_string());
                }
                return;
            }
            let Ok(id) = u32::try_from(words.len()) else {
                return;
            };
            let mask = char_mask(&lower);
            word_to_id.insert(lower.clone(), id);
            if keep_proper_case
                && trimmed.chars().next().is_some_and(char::is_uppercase)
                && trimmed.chars().skip(1).any(char::is_lowercase)
            {
                proper_case.insert(id, trimmed.to_string());
            }
            words.push(lower);
            word_lens.push(char_len as u16);
            word_masks.push(mask);
            ranks.push(rank);
        };

        // 1. Index corpus frequency words first (already inflected forms with real ranks).
        for (w, rank) in freq_entries {
            push_word(w, *rank, false);
        }

        // 2. Index dictionary base stems from `.dic` (skip first line which is entry count).
        for line in dic_text.lines().skip(1) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('/') {
                continue;
            }
            let token = line
                .split(['/', '\t', ' '])
                .next()
                .unwrap_or("")
                .trim();
            if token.is_empty() {
                continue;
            }
            push_word(token, u32::MAX, true);
        }

        let exact: HashSet<String> = word_to_id.into_keys().collect();

        // Build flat sorted (hash, word_id) postings for CSR storage.
        let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(words.len() * 18);
        let mut hashes: Vec<u64> = Vec::with_capacity(32);
        let mut prefix_buf: Vec<char> = Vec::with_capacity(SYMSPELL_PREFIX_LEN);

        for (idx, word) in words.iter().enumerate() {
            prefix_buf.clear();
            prefix_buf.extend(word.chars().take(SYMSPELL_PREFIX_LEN));
            prefix_delete_hashes(&prefix_buf, SYMSPELL_MAX_DIST, &mut hashes);
            let id = idx as u32;
            for &h in &hashes {
                pairs.push((h, id));
            }
        }

        pairs.sort_unstable();
        pairs.dedup();

        let mut keys: Vec<u64> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();
        let mut postings: Vec<u32> = Vec::with_capacity(pairs.len());

        let mut i = 0;
        while i < pairs.len() {
            let key = pairs[i].0;
            keys.push(key);
            offsets.push(postings.len() as u32);
            while i < pairs.len() && pairs[i].0 == key {
                postings.push(pairs[i].1);
                i += 1;
            }
        }
        offsets.push(postings.len() as u32);

        Self {
            words,
            word_lens,
            word_masks,
            ranks,
            proper_case,
            exact,
            keys,
            offsets,
            postings,
        }
    }

    fn contains(&self, word: &str) -> bool {
        let lower = word.trim().to_lowercase();
        if lower.is_empty() {
            return true;
        }
        if self.exact.contains(&lower) {
            return true;
        }
        if lower.contains('е') {
            let chars: Vec<char> = lower.chars().collect();
            for (idx, &ch) in chars.iter().enumerate() {
                if ch == 'е' {
                    let mut alt = chars.clone();
                    alt[idx] = 'ё';
                    let cand: String = alt.into_iter().collect();
                    if self.exact.contains(&cand) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn lookup(&self, word: &str, limit: usize) -> Vec<String> {
        let trimmed = word.trim();
        let lower = trimmed.to_lowercase();
        let word_len = lower.chars().count();
        if word_len < 2 || word_len > MAX_INDEXED_WORD_CHARS || limit == 0 {
            return Vec::new();
        }
        let max_dist = if word_len >= 4 { SYMSPELL_MAX_DIST } else { 1 };
        let word_mask = char_mask(&lower);

        let prefix: Vec<char> = lower.chars().take(SYMSPELL_PREFIX_LEN).collect();
        let mut hashes: Vec<u64> = Vec::with_capacity(32);
        prefix_delete_hashes(&prefix, max_dist, &mut hashes);

        let mut visited: HashSet<u32> = HashSet::with_capacity(128);
        // (dist, weighted_edit_score, freq_rank, word_id)
        let mut hits: Vec<(usize, i32, u32, u32)> = Vec::with_capacity(64);

        for h in hashes {
            let Ok(pos) = self.keys.binary_search(&h) else {
                continue;
            };
            let start = self.offsets[pos] as usize;
            let end = self.offsets[pos + 1] as usize;
            for &id in &self.postings[start..end] {
                if !visited.insert(id) {
                    continue;
                }
                let idx = id as usize;
                let cand_len = self.word_lens[idx] as usize;
                if cand_len.abs_diff(word_len) > max_dist {
                    continue;
                }
                let cand_mask = self.word_masks[idx];
                if (word_mask & !cand_mask).count_ones() as usize > max_dist
                    || (cand_mask & !word_mask).count_ones() as usize > max_dist
                {
                    continue;
                }
                let cand = &self.words[idx];
                if cand == &lower {
                    continue;
                }
                let dist = damerau_levenshtein(&lower, cand);
                if dist >= 1 && dist <= max_dist {
                    let edit_score = weighted_edit_distance(&lower, cand);
                    hits.push((dist, edit_score, self.ranks[idx], id));
                }
            }
        }

        hits.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| self.words[a.3 as usize].cmp(&self.words[b.3 as usize]))
        });

        hits.into_iter()
            .take(limit)
            .map(|(_, _, _, id)| {
                if let Some(proper) = self.proper_case.get(&id) {
                    proper.clone()
                } else {
                    self.words[id as usize].clone()
                }
            })
            .collect()
    }
}

/// Option 2: Pure-Rust SymSpell engine (O(1) symmetric-delete index for RU + EN).
pub struct SymSpellEngine {
    ru: SymSpellIndex,
    en: SymSpellIndex,
}

impl SymSpellEngine {
    pub fn load_embedded() -> Result<Self, String> {
        let raw = load_embedded_dicts()?;
        let (ru_freq, en_freq) = freq_entries_snapshot();
        Ok(Self::from_sources(&ru_freq, &en_freq, &raw.ru_dic, &raw.en_dic))
    }

    fn from_sources(
        ru_freq: &[(String, u32)],
        en_freq: &[(String, u32)],
        ru_dic: &str,
        en_dic: &str,
    ) -> Self {
        Self {
            ru: SymSpellIndex::build(ru_freq, ru_dic),
            en: SymSpellIndex::build(en_freq, en_dic),
        }
    }

    fn index_for(&self, lang: &str) -> &SymSpellIndex {
        if lang.eq_ignore_ascii_case("ru-RU") || lang.eq_ignore_ascii_case("ru") {
            &self.ru
        } else {
            &self.en
        }
    }

    pub fn contains(&self, word: &str, lang: &str) -> bool {
        self.index_for(lang).contains(word)
    }

    pub fn lookup(&self, word: &str, lang: &str, limit: usize) -> Vec<String> {
        self.index_for(lang).lookup(word, limit)
    }
}

/// Lazily initialized container for local offline engines (`hunspell`, `symspell`, `hybrid`).
/// Zero memory or startup cost while the user remains on `"windows"`.
#[derive(Default)]
pub struct LocalSpellEngines {
    hunspell: Option<HunspellEngine>,
    symspell: Option<SymSpellEngine>,
    symspell_freq_gen: u64,
}

impl LocalSpellEngines {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_hunspell(&mut self) -> Result<&HunspellEngine, String> {
        if self.hunspell.is_none() {
            self.hunspell = Some(HunspellEngine::load_embedded()?);
        }
        Ok(self.hunspell.as_ref().expect("hunspell initialized"))
    }

    fn ensure_hunspell_and_symspell(&mut self) -> Result<(&HunspellEngine, &SymSpellEngine), String> {
        let cur_gen = freq_generation();
        let need_hunspell = self.hunspell.is_none();
        let need_symspell = self.symspell.is_none() || self.symspell_freq_gen != cur_gen;

        if need_hunspell || need_symspell {
            let raw = load_embedded_dicts()?;
            if need_hunspell {
                self.hunspell = Some(HunspellEngine::from_raw(&raw)?);
            }
            if need_symspell {
                let (ru_freq, en_freq) = freq_entries_snapshot();
                self.symspell = Some(SymSpellEngine::from_sources(
                    &ru_freq,
                    &en_freq,
                    &raw.ru_dic,
                    &raw.en_dic,
                ));
                self.symspell_freq_gen = cur_gen;
            }
        }

        Ok((
            self.hunspell.as_ref().expect("hunspell initialized"),
            self.symspell.as_ref().expect("symspell initialized"),
        ))
    }

    /// Checks a word using `"hunspell"`, `"symspell"`, or `"hybrid"`.
    /// Returns `Ok(None)` if the word is valid, or `Ok(Some(raw_suggestions))` if misspelled.
    pub fn check_word(
        &mut self,
        engine: &str,
        word: &str,
        preferred_lang: Option<&str>,
    ) -> Result<Option<Vec<String>>, String> {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let lang = preferred_lang
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| detect_language_tag(trimmed));

        match engine {
            SPELLCHECK_ENGINE_HUNSPELL => {
                let hunspell = self.ensure_hunspell()?;
                Ok(hunspell.check_word(trimmed, Some(lang)))
            }
            SPELLCHECK_ENGINE_SYMSPELL => {
                let (hunspell, symspell) = self.ensure_hunspell_and_symspell()?;
                // Use SymSpell exact vocabulary + Hunspell morphology for validity so valid
                // Russian case/tense inflections are never falsely flagged as typos, while
                // 100% of candidate generation comes from the SymSpell O(1) delete index.
                if symspell.contains(trimmed, lang) || hunspell.is_valid(trimmed, lang) {
                    return Ok(None);
                }
                Ok(Some(symspell.lookup(trimmed, lang, SYMSPELL_SUGGEST_LIMIT)))
            }
            SPELLCHECK_ENGINE_HYBRID => {
                let (hunspell, symspell) = self.ensure_hunspell_and_symspell()?;
                if hunspell.is_valid(trimmed, lang) {
                    return Ok(None);
                }
                let mut merged: Vec<String> =
                    Vec::with_capacity(HUNSPELL_SUGGEST_LIMIT + SYMSPELL_SUGGEST_LIMIT);
                let mut seen: HashSet<String> = HashSet::new();
                for s in hunspell.suggest(trimmed, lang, HUNSPELL_SUGGEST_LIMIT) {
                    if seen.insert(s.to_lowercase()) {
                        merged.push(s);
                    }
                }
                for s in symspell.lookup(trimmed, lang, SYMSPELL_SUGGEST_LIMIT) {
                    if seen.insert(s.to_lowercase()) {
                        merged.push(s);
                    }
                }
                Ok(Some(merged))
            }
            other => Err(format!("Неизвестный движок проверки правописания: {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spellcheck::{decide_live, CheckDecision};

    #[test]
    fn hunspell_engine_validates_russian_morphology_and_english() {
        let mut engines = LocalSpellEngines::new();

        for valid_ru in [
            "модифицировать",
            "программистами",
            "заказчиками",
            "портреты",
            "привет",
            "еще",
            "ещё",
            "все",
            "всё",
            "черный",
            "чёрный",
        ] {
            assert_eq!(
                engines
                    .check_word(SPELLCHECK_ENGINE_HUNSPELL, valid_ru, Some("ru-RU"))
                    .unwrap(),
                None,
                "expected valid Russian word {valid_ru:?} in hunspell"
            );
        }

        for valid_en in ["hello", "receive", "spelling", "modifying", "developers"] {
            assert_eq!(
                engines
                    .check_word(SPELLCHECK_ENGINE_HUNSPELL, valid_en, Some("en-US"))
                    .unwrap(),
                None,
                "expected valid English word {valid_en:?} in hunspell"
            );
        }
    }

    #[test]
    fn all_local_engines_handle_typos_and_user_dictionary() {
        let mut engines = LocalSpellEngines::new();
        let empty = HashSet::new();

        for engine in [
            SPELLCHECK_ENGINE_HUNSPELL,
            SPELLCHECK_ENGINE_SYMSPELL,
            SPELLCHECK_ENGINE_HYBRID,
        ] {
            // 1. "модифировать" -> must include "модифицировать" and rank it #1 (never auto-correct to "мотивировать")
            let raw_mod = engines
                .check_word(engine, "модифировать", Some("ru-RU"))
                .unwrap()
                .unwrap_or_else(|| panic!("{engine}: expected 'модифировать' to be flagged"));
            assert!(
                raw_mod.iter().any(|s| s.to_lowercase() == "модифицировать"),
                "{engine}: expected 'модифицировать' in {raw_mod:?}"
            );
            let dec_mod = decide_live("модифировать", &raw_mod, &empty, &empty);
            match &dec_mod {
                CheckDecision::AutoCorrect(w) => assert_eq!(w, "модифицировать", "{engine}"),
                CheckDecision::Ambiguous(list) => {
                    assert_eq!(list[0], "модифицировать", "{engine}: {dec_mod:?}");
                }
                other => panic!("{engine}: unexpected decision for 'модифировать': {other:?}"),
            }

            // 2. Classic Russian typos
            for (typo, expected) in [
                ("привте", "привет"),
                ("ошыбка", "ошибка"),
                ("сдлеать", "сделать"),
                ("проврека", "проверка"),
                ("потреты", "портреты"),
            ] {
                let raw = engines
                    .check_word(engine, typo, Some("ru-RU"))
                    .unwrap()
                    .unwrap_or_else(|| panic!("{engine}: expected {typo:?} to be flagged"));
                let dec = decide_live(typo, &raw, &empty, &empty);
                match &dec {
                    CheckDecision::AutoCorrect(w) => assert_eq!(w, expected, "{engine} {typo}"),
                    CheckDecision::Ambiguous(list) => {
                        assert_eq!(list[0], expected, "{engine} {typo}: {dec:?}")
                    }
                    other => panic!("{engine}: unexpected decision for {typo:?}: {other:?}, raw={raw:?}"),
                }
            }

            // 3. Personal dictionary learning ("закомитил" -> "закоммитил")
            let raw_zak = engines
                .check_word(engine, "закомитил", Some("ru-RU"))
                .unwrap()
                .unwrap_or_else(|| panic!("{engine}: expected 'закомитил' to be flagged"));
            let mut user_dict = HashSet::new();
            user_dict.insert("закоммитил".to_string());
            let dec_zak = decide_live("закомитил", &raw_zak, &user_dict, &empty);
            assert_eq!(
                dec_zak,
                CheckDecision::AutoCorrect("закоммитил".into()),
                "{engine}: expected user_dict autocorrect to 'закоммитил', raw={raw_zak:?}"
            );

            // 4. English typos
            for (typo, expected) in [("recieve", "receive"), ("speling", "spelling")] {
                let raw = engines
                    .check_word(engine, typo, Some("en-US"))
                    .unwrap()
                    .unwrap_or_else(|| panic!("{engine}: expected {typo:?} to be flagged"));
                let dec = decide_live(typo, &raw, &empty, &empty);
                assert_eq!(
                    dec,
                    CheckDecision::AutoCorrect(expected.into()),
                    "{engine}: expected AutoCorrect({expected:?}) for {typo:?}, raw={raw:?}"
                );
            }

            // 5. Valid Russian inflected words must NOT be flagged in any mode (including symspell)
            for valid_ru in ["программистами", "заказчиками", "модифицировать", "портреты"] {
                assert_eq!(
                    engines.check_word(engine, valid_ru, Some("ru-RU")).unwrap(),
                    None,
                    "{engine}: false positive on valid Russian word {valid_ru:?}"
                );
            }
        }
    }
}
