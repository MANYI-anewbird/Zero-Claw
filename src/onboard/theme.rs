//! Shared prompt theme for the onboarding surface.
//!
//! Every interactive prompt routes through one [`ColorfulTheme`] so the
//! question text is visually distinct from the surrounding output. Testers
//! reported the default uncolored prompts blending into the overview dump,
//! making it hard to see what the assistant was asking.

use std::sync::OnceLock;

use dialoguer::theme::ColorfulTheme;

/// The process-wide onboarding prompt theme. Built once; every prompt borrows it.
pub fn prompt_theme() -> &'static ColorfulTheme {
    static THEME: OnceLock<ColorfulTheme> = OnceLock::new();
    THEME.get_or_init(ColorfulTheme::default)
}
