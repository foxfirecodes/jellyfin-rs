use std::{fmt::Arguments, sync::OnceLock};

pub fn debug_enabled() -> bool {
    static DEBUG: OnceLock<bool> = OnceLock::new();
    *DEBUG.get_or_init(|| std::env::var("JELLYFIN_RS_LOG").is_ok_and(|value| value == "debug"))
}

pub fn warn(summary: Arguments<'_>, details: Arguments<'_>) {
    if debug_enabled() {
        eprintln!("WARN {summary}: {details}");
    } else {
        eprintln!("WARN {summary}");
    }
}
