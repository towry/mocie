mod app;
mod jenkins;
mod model;
mod store;

use gpui_kit::assets::Assets;
use gpui_kit::component::{Theme, TitleBar};
use gpui_kit::*;

fn apply_system_font(cx: &mut App) {
    // GPUI's system UI font resolves to San Francisco on macOS, Segoe UI on
    // Windows and the desktop's system font on Linux. It is the native
    // equivalent of the CSS stack: -apple-system, BlinkMacSystemFont,
    // "Segoe UI", system-ui, sans-serif.
    Theme::update(cx, |theme| {
        theme.font_family = ".SystemUIFont".into();
    });
}

fn main() {
    let application = application().with_assets(Assets);

    application.run(move |cx| {
        init(cx);
        apply_system_font(cx);

        let config_path = store::config_path();
        let loaded = store::load(&config_path);

        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1160.), px(780.)), cx)),
            window_min_size: Some(size(px(760.), px(560.))),
            ..TitleBar::window_options()
        };
        if let Some(titlebar) = options.titlebar.as_mut() {
            titlebar.title = Some("Mocie".into());
        }

        open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                app::MocieApp::new(
                    loaded.config,
                    config_path.clone(),
                    loaded.warning,
                    window,
                    cx,
                )
            })
        })
        .detach_and_log_err(cx);
    });
}
