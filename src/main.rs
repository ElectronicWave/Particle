mod app;
mod drivers;
mod i18n;
mod pages;
mod services;
mod theme;
mod widgets;

use anyhow::Result;
use ratail::{App, AppFlow, KeyChord, KeyHint};

use crate::app::hints;
use crate::app::router::AppRouter;
use crate::pages::route::{OnboardingRoute, Route, ShellRoute};
use crate::services::Services;

#[tokio::main]
async fn main() -> Result<()> {
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let (config_store, config) = app::config::load().await?;
    i18n::init(config.language.as_deref())?;

    let initial_route = if config.eula_accepted && config.third_party_acknowledged {
        Route::Shell(ShellRoute::Home)
    } else if config.language.is_none() {
        Route::Onboarding(OnboardingRoute::Language)
    } else {
        Route::Onboarding(OnboardingRoute::Compliance)
    };
    let services = Services::new(config_store, config).await?;
    let mut app = App::new(services, AppRouter, initial_route);
    app.bind_global(
        KeyChord::ctrl('q'),
        KeyHint::new(KeyChord::ctrl('q'), t!("common.quit")),
        |_| AppFlow::Exit,
    );
    app.set_hint_renderer(hints::render);
    app.enable_mouse();

    let mut terminal = ratatui::init();
    let result = app.run(&mut terminal).await;
    ratatui::restore();
    result?;

    Ok(())
}
