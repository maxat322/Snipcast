//! Windows Spell Checking API (`ISpellCheckerFactory` / `ISpellChecker`) COM wrapper.
//! Intended to run on an initialized COM thread (e.g. the MTA worker) or standalone.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK},
        Globalization::{
            ISpellChecker, ISpellCheckerFactory, ISpellingError, SpellCheckerFactory,
            CORRECTIVE_ACTION_NONE, CORRECTIVE_ACTION_REPLACE,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        },
    },
};

const MAX_SUGGESTIONS: usize = 15;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct ComGuard {
    owns_com: bool,
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owns_com {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn is_valid_in_checker(checker: &ISpellChecker, word: &str) -> bool {
    let word_w = to_wide(word);
    unsafe {
        let Ok(errors) = checker.Check(PCWSTR(word_w.as_ptr())) else {
            return false;
        };
        loop {
            let mut err_opt: Option<ISpellingError> = None;
            if errors.Next(&mut err_opt) != S_OK {
                return true;
            }
            let Some(err) = err_opt else {
                return true;
            };
            let action = err.CorrectiveAction().unwrap_or(CORRECTIVE_ACTION_NONE);
            if action != CORRECTIVE_ACTION_NONE {
                return false;
            }
        }
    }
}

pub struct WinSpellChecker {
    factory: ISpellCheckerFactory,
    checkers: HashMap<String, ISpellChecker>,
    unsupported_langs: HashSet<String>,
    user_words: Vec<String>,
    // Must remain the last field so all COM interfaces are dropped before `CoUninitialize`.
    _com: ComGuard,
}

impl WinSpellChecker {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let owns_com = if hr == S_OK || hr == S_FALSE {
                true
            } else if hr == RPC_E_CHANGED_MODE {
                false
            } else {
                return Err(format!("CoInitializeEx failed: {hr:?}"));
            };
            let com = ComGuard { owns_com };
            let factory: ISpellCheckerFactory =
                CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("CoCreateInstance(SpellCheckerFactory) failed: {e}"))?;
            Ok(Self {
                factory,
                checkers: HashMap::new(),
                unsupported_langs: HashSet::new(),
                user_words: Vec::new(),
                _com: com,
            })
        }
    }

    pub fn sync_user_words(&mut self, words: &[String]) {
        let mut seen = HashSet::new();
        self.user_words.clear();
        for word in words {
            let trimmed = word.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_lowercase();
            if seen.insert(key) {
                self.user_words.push(trimmed.to_string());
            }
        }
        for checker in self.checkers.values() {
            for word in &self.user_words {
                let wide = to_wide(word);
                unsafe {
                    let _ = checker.Ignore(PCWSTR(wide.as_ptr()));
                }
            }
        }
    }

    pub fn add_word(&mut self, word: &str) {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_lowercase();
        if !self.user_words.iter().any(|w| w.to_lowercase() == lower) {
            self.user_words.push(trimmed.to_string());
        }
        let wide = to_wide(trimmed);
        for checker in self.checkers.values() {
            unsafe {
                let _ = checker.Ignore(PCWSTR(wide.as_ptr()));
            }
        }
    }

    pub fn reset_checkers(&mut self) {
        self.checkers.clear();
        self.unsupported_langs.clear();
    }

    fn get_or_create_checker(&mut self, lang: &str) -> Option<&ISpellChecker> {
        if !self.checkers.contains_key(lang) {
            if self.unsupported_langs.contains(lang) {
                return None;
            }
            let lang_w = to_wide(lang);
            let supported = unsafe {
                self.factory
                    .IsSupported(PCWSTR(lang_w.as_ptr()))
                    .map(|b| b.as_bool())
                    .unwrap_or(false)
            };
            if !supported {
                self.unsupported_langs.insert(lang.to_string());
                return None;
            }
            let checker = match unsafe { self.factory.CreateSpellChecker(PCWSTR(lang_w.as_ptr())) }
            {
                Ok(c) => c,
                Err(_) => {
                    self.unsupported_langs.insert(lang.to_string());
                    return None;
                }
            };
            for word in &self.user_words {
                let wide = to_wide(word);
                unsafe {
                    let _ = checker.Ignore(PCWSTR(wide.as_ptr()));
                }
            }
            self.checkers.insert(lang.to_string(), checker);
        }
        self.checkers.get(lang)
    }

    pub fn check_word(
        &mut self,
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
            .unwrap_or_else(|| crate::spellcheck::detect_language_tag(trimmed));

        let Some(checker) = self.get_or_create_checker(lang) else {
            return Ok(None);
        };

        let word_w = to_wide(trimmed);
        unsafe {
            let errors = checker
                .Check(PCWSTR(word_w.as_ptr()))
                .map_err(|e| format!("ISpellChecker::Check failed: {e}"))?;

            let mut has_error = false;
            let mut direct_replacement: Option<String> = None;

            loop {
                let mut err_opt: Option<ISpellingError> = None;
                let hr = errors.Next(&mut err_opt);
                if hr != S_OK {
                    break;
                }
                let Some(err) = err_opt else {
                    break;
                };
                let action = err.CorrectiveAction().unwrap_or(CORRECTIVE_ACTION_NONE);
                if action == CORRECTIVE_ACTION_NONE {
                    continue;
                }
                has_error = true;
                if action == CORRECTIVE_ACTION_REPLACE {
                    if let Ok(pwstr) = err.Replacement() {
                        if !pwstr.is_null() {
                            if let Ok(rep) = pwstr.to_string() {
                                let rep = rep.trim().to_string();
                                if !rep.is_empty() && direct_replacement.is_none() {
                                    direct_replacement = Some(rep);
                                }
                            }
                            CoTaskMemFree(Some(pwstr.0 as *const c_void));
                        }
                    }
                }
            }

            if !has_error {
                return Ok(None);
            }

            let mut suggestions: Vec<String> = Vec::with_capacity(MAX_SUGGESTIONS);
            let mut seen_lower: HashSet<String> = HashSet::new();

            if let Some(rep) = direct_replacement {
                seen_lower.insert(rep.to_lowercase());
                suggestions.push(rep);
            }

            if lang == "ru-RU" && suggestions.len() < MAX_SUGGESTIONS {
                for probe in crate::spellcheck::russian_syllable_omission_probes(trimmed) {
                    if suggestions.len() >= MAX_SUGGESTIONS {
                        break;
                    }
                    if !seen_lower.contains(&probe) && is_valid_in_checker(checker, &probe) {
                        let cased = crate::spellcheck::match_case(trimmed, &probe);
                        seen_lower.insert(probe);
                        suggestions.push(cased);
                    }
                }
            }

            if suggestions.len() < MAX_SUGGESTIONS {
                if let Ok(enum_str) = checker.Suggest(PCWSTR(word_w.as_ptr())) {
                    while suggestions.len() < MAX_SUGGESTIONS {
                        let mut buf = [PWSTR::null(); MAX_SUGGESTIONS];
                        let want = MAX_SUGGESTIONS - suggestions.len();
                        let mut fetched: u32 = 0;
                        let hr = enum_str.Next(&mut buf[..want], Some(&mut fetched));
                        if hr.is_err() || fetched == 0 {
                            break;
                        }
                        for pwstr in &buf[..fetched as usize] {
                            if !pwstr.is_null() {
                                if let Ok(s) = pwstr.to_string() {
                                    let s = s.trim().to_string();
                                    if !s.is_empty() && seen_lower.insert(s.to_lowercase()) {
                                        suggestions.push(s);
                                    }
                                }
                                CoTaskMemFree(Some(pwstr.0 as *const c_void));
                            }
                        }
                        if hr != S_OK {
                            break;
                        }
                    }
                }
            }

            Ok(Some(suggestions))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_spellchecker_initializes_and_handles_missing_lang() {
        let mut checker = WinSpellChecker::new().expect("WinSpellChecker::new should succeed");
        // Non-existent language pack must gracefully return Ok(None)
        assert_eq!(checker.check_word("hello", Some("zz-ZZ")).unwrap(), None);
        // Valid English word should return None (either valid or language pack absent)
        assert_eq!(checker.check_word("hello", Some("en-US")).unwrap(), None);
        // Resetting checkers must remain usable
        checker.reset_checkers();
        assert_eq!(checker.check_word("hello", Some("en-US")).unwrap(), None);
    }

    #[test]
    fn windows_spellchecker_detects_typos_when_language_pack_installed() {
        let mut checker = WinSpellChecker::new().expect("WinSpellChecker::new should succeed");
        if let Some(suggestions) = checker.check_word("helo", Some("en-US")).unwrap() {
            assert!(
                suggestions.len() <= MAX_SUGGESTIONS,
                "too many suggestions: {suggestions:?}"
            );
            assert!(
                suggestions.iter().any(|s| s.eq_ignore_ascii_case("hello")),
                "expected 'hello' in {suggestions:?}"
            );
            // Adding to in-memory Ignore suppresses the error without polluting Windows' global dictionary,
            // and clearing + reset_checkers restores detection cleanly.
            checker.add_word("helo");
            assert_eq!(checker.check_word("helo", Some("en-US")).unwrap(), None);
            checker.sync_user_words(&[]);
            checker.reset_checkers();
            assert!(
                checker.check_word("helo", Some("en-US")).unwrap().is_some(),
                "expected 'helo' to be flagged again after reset_checkers()"
            );
        }
        if let Some(suggestions) = checker.check_word("привте", Some("ru-RU")).unwrap() {
            assert!(
                suggestions.len() <= MAX_SUGGESTIONS,
                "too many suggestions: {suggestions:?}"
            );
            assert!(
                suggestions.iter().any(|s| s.to_lowercase() == "привет"),
                "expected 'привет' in {suggestions:?}"
            );
        }
    }

    #[test]
    fn windows_spellchecker_live_ranking_matches_expectations() {
        use crate::spellcheck::{decide, rank_suggestions, CheckDecision};

        let mut checker = WinSpellChecker::new().expect("WinSpellChecker::new should succeed");
        let empty = HashSet::new();

        // Russian live COM ranking tests (skip gracefully if ru-RU pack is not installed)
        if let Some(raw_potrety) = checker.check_word("потреты", Some("ru-RU")).unwrap() {
            let ranked = rank_suggestions("потреты", &raw_potrety);
            let decision = decide("потреты", &raw_potrety, &empty, &empty);
            assert_eq!(
                ranked[0].text.to_lowercase(),
                "портреты",
                "expected 'портреты' #1 for 'потреты', got {ranked:?}"
            );
            assert!(
                ranked[0].freq_bonus < 0,
                "expected negative freq_bonus for 'портреты', got {ranked:?}"
            );
            match &decision {
                CheckDecision::AutoCorrect(w) => assert_eq!(w, "портреты"),
                CheckDecision::Ambiguous(list) => assert_eq!(list[0], "портреты"),
                other => panic!("unexpected decision for 'потреты': {other:?}"),
            }

            if let Some(raw_title) = checker.check_word("Потреты", Some("ru-RU")).unwrap() {
                let ranked_t = rank_suggestions("Потреты", &raw_title);
                let dec_t = decide("Потреты", &raw_title, &empty, &empty);
                assert_eq!(ranked_t[0].text, "Портреты");
                assert!(ranked_t[0].freq_bonus < 0);
                match &dec_t {
                    CheckDecision::AutoCorrect(w) => assert_eq!(w, "Портреты"),
                    CheckDecision::Ambiguous(list) => assert_eq!(list[0], "Портреты"),
                    other => panic!("unexpected decision for 'Потреты': {other:?}"),
                }
            }

            if let Some(raw_evan) = checker.check_word("Еван", Some("ru-RU")).unwrap() {
                let ranked_e = rank_suggestions("Еван", &raw_evan);
                let dec_e = decide("Еван", &raw_evan, &empty, &empty);
                assert_eq!(ranked_e[0].text, "Иван");
                assert!(ranked_e[0].freq_bonus < 0);
                match &dec_e {
                    CheckDecision::AutoCorrect(w) => assert_eq!(w, "Иван"),
                    CheckDecision::Ambiguous(list) => assert_eq!(list[0], "Иван"),
                    other => panic!("unexpected decision for 'Еван': {other:?}"),
                }
            }

            if let Some(raw_evan_l) = checker.check_word("еван", Some("ru-RU")).unwrap() {
                let ranked_el = rank_suggestions("еван", &raw_evan_l);
                assert_eq!(ranked_el[0].text.to_lowercase(), "иван");
            }

            if let Some(raw_porterty) = checker.check_word("портерты", Some("ru-RU")).unwrap() {
                let ranked_p = rank_suggestions("портерты", &raw_porterty);
                let dec_p = decide("портерты", &raw_porterty, &empty, &empty);
                assert_eq!(ranked_p[0].text.to_lowercase(), "портреты");
                assert_eq!(dec_p, CheckDecision::AutoCorrect("портреты".into()));
            }

            for (typo, expected) in [
                ("ошыбка", "ошибка"),
                ("поплнения", "пополнения"),
                ("привте", "привет"),
                ("сдлеать", "сделать"),
                ("проврека", "проверка"),
            ] {
                if let Some(raw) = checker.check_word(typo, Some("ru-RU")).unwrap() {
                    let ranked_w = rank_suggestions(typo, &raw);
                    let dec_w = decide(typo, &raw, &empty, &empty);
                    assert_eq!(
                        dec_w,
                        CheckDecision::AutoCorrect(expected.into()),
                        "expected AutoCorrect({expected:?}) for {typo:?}, raw={raw:?}, ranked={ranked_w:?}"
                    );
                    let dec_live = crate::spellcheck::decide_live(typo, &raw, &empty, &empty);
                    assert_eq!(
                        dec_live,
                        CheckDecision::AutoCorrect(expected.into()),
                        "expected decide_live AutoCorrect({expected:?}) for {typo:?}, raw={raw:?}"
                    );
                }
            }

            // Live user-dictionary suggestion test: "закомитил" with "закоммитил" in user_dict
            // must suggest/autocorrect to "закоммитил" even though Windows ru-RU COM does not know it.
            if let Some(raw_zakomitil) = checker.check_word("закомитил", Some("ru-RU")).unwrap() {
                let mut user_dict = HashSet::new();
                user_dict.insert("закоммитил".to_string());
                let dec_user =
                    crate::spellcheck::decide_live("закомитил", &raw_zakomitil, &user_dict, &empty);
                assert_eq!(
                    dec_user,
                    CheckDecision::AutoCorrect("закоммитил".into()),
                    "expected 'закоммитил' for 'закомитил', raw={raw_zakomitil:?}"
                );
                assert_eq!(
                    crate::spellcheck::decide_live("закоммитил", &raw_zakomitil, &user_dict, &empty),
                    CheckDecision::Valid
                );
            }

            // Live syllable-omission recovery test: Windows ru-RU COM Suggest() omits "модифицировать"
            // for "модифировать"; our verified probes must recover it and rank it #1 (never auto-correcting
            // to "мотивировать").
            if let Some(raw_mod) = checker.check_word("модифировать", Some("ru-RU")).unwrap() {
                assert!(
                    raw_mod.iter().any(|s| s == "модифицировать"),
                    "expected 'модифицировать' in recovered suggestions: {raw_mod:?}"
                );
                let dec_mod =
                    crate::spellcheck::decide_live("модифировать", &raw_mod, &empty, &empty);
                match &dec_mod {
                    CheckDecision::Ambiguous(list) => {
                        assert_eq!(list[0], "модифицировать", "dec_mod={dec_mod:?}");
                        assert!(list.iter().any(|s| s == "мотивировать"), "dec_mod={dec_mod:?}");
                    }
                    CheckDecision::AutoCorrect(w) => assert_eq!(w, "модифицировать"),
                    other => panic!("unexpected live decision for 'модифировать': {other:?}"),
                }
            }
            for (typo, expected) in [
                ("верифировать", "верифицировать"),
                ("кодифировать", "кодифицировать"),
                ("классифировать", "классифицировать"),
                ("идентифировать", "идентифицировать"),
                ("оптимировать", "оптимизировать"),
            ] {
                if let Some(raw) = checker.check_word(typo, Some("ru-RU")).unwrap() {
                    assert!(
                        raw.iter().any(|s| s == expected),
                        "expected {expected:?} for {typo:?} in {raw:?}"
                    );
                }
            }
        }

        // English live COM ranking tests (skip gracefully if en-US pack is not installed)
        for (typo, expected) in [("recieve", "receive"), ("speling", "spelling")] {
            if let Some(raw) = checker.check_word(typo, Some("en-US")).unwrap() {
                let ranked_w = rank_suggestions(typo, &raw);
                let dec_w = decide(typo, &raw, &empty, &empty);
                assert_eq!(
                    dec_w,
                    CheckDecision::AutoCorrect(expected.into()),
                    "expected AutoCorrect({expected:?}) for {typo:?}, raw={raw:?}, ranked={ranked_w:?}"
                );
                let dec_live = crate::spellcheck::decide_live(typo, &raw, &empty, &empty);
                assert_eq!(
                    dec_live,
                    CheckDecision::AutoCorrect(expected.into()),
                    "expected decide_live AutoCorrect({expected:?}) for {typo:?}, raw={raw:?}"
                );
            }
        }
    }
}
