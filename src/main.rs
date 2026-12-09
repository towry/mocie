mod app;
mod jenkins;
mod model;
mod store;

use std::borrow::Cow;

use gpui_kit::assets::Assets;
use gpui_kit::component::{Theme, TitleBar};
use gpui_kit::*;

/// Bundled IBM Plex Sans (Regular/Medium/SemiBold/Bold, SIL Open Font
/// License — see fonts/OFL.txt), registered before the first window so
/// Latin text renders in the same clean sans on every platform instead of
/// depending on the platform's `.SystemUIFont` mapping being installed —
/// where that name misses (notably Linux desktops without the mapped
/// family), text falls through GPUI's fallback stack to whatever face
/// happens to be first, which reads like a terminal font. Glyphs the
/// bundled faces lack (CJK) fall back to the system font per glyph.
fn apply_ui_font(cx: &mut App) {
    cx.text_system()
        .add_fonts(vec![
            Cow::Borrowed(include_bytes!("../fonts/IBMPlexSans-Regular.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../fonts/IBMPlexSans-Medium.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../fonts/IBMPlexSans-SemiBold.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../fonts/IBMPlexSans-Bold.ttf").as_slice()),
        ])
        .expect("bundled IBM Plex Sans fonts must register");
    Theme::update(cx, |theme| {
        theme.font_family = "IBM Plex Sans".into();
    });
}

fn main() {
    let application = application().with_assets(Assets);

    application.run(move |cx| {
        init(cx);
        apply_ui_font(cx);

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
