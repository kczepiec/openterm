use std::sync::atomic::{AtomicBool, Ordering};

static PL: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub fn app_set_lang(lang: String) {
    PL.store(lang == "pl", Ordering::Relaxed);
}

pub fn is_pl() -> bool {
    PL.load(Ordering::Relaxed)
}

pub fn tr(en: &'static str, pl: &'static str) -> &'static str {
    if is_pl() { pl } else { en }
}

/// Formatted message: `t!("en {x}", "pl {x}")` or with explicit args after both formats.
#[macro_export]
macro_rules! t {
    ($en:literal, $pl:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_pl() { format!($pl $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}
