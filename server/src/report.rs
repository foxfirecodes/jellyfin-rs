use std::{fmt::Arguments, sync::OnceLock};

pub fn warn(summary: Arguments<'_>, details: Arguments<'_>) {
    static DEBUG: OnceLock<bool> = OnceLock::new();
    if *DEBUG.get_or_init(|| std::env::var("JELLYFIN_RS_LOG").is_ok_and(|value| value == "debug")) {
        eprintln!("WARN {summary}: {details}");
    } else {
        eprintln!("WARN {summary}");
    }
}
