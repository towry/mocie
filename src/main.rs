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

fn mocie_window_options(cx: &App) -> WindowOptions {
    let mut options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(1160.), px(780.)), cx)),
        window_min_size: Some(size(px(760.), px(560.))),
        ..TitleBar::window_options()
    };
    if let Some(titlebar) = options.titlebar.as_mut() {
        titlebar.title = Some("Mocie".into());
    }
    options
}

struct MainWindow(Option<(AnyWindowHandle, WeakEntity<app::MocieApp>)>);

impl Global for MainWindow {}

fn open_mocie_window(cx: &mut App, show_about: bool) {
    let config_path = store::config_path();
    let loaded = store::load(&config_path);
    let task = open_window(mocie_window_options(cx), cx, move |window, cx| {
        cx.new(|cx| {
            app::MocieApp::new(
                loaded.config,
                config_path.clone(),
                loaded.warning,
                window,
                cx,
            )
        })
    });
    cx.spawn(async move |cx| {
        let Ok((handle, view)) = task.await else {
            return;
        };
        cx.update(|cx| {
            // Keep only a weak handle so closing the window drops `MocieApp`
            // and cancels any in-flight background polling tasks immediately.
            cx.set_global(MainWindow(Some((handle, view.downgrade()))));
            if show_about {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |this, cx| this.open_about(window, cx));
                });
            }
        });
    })
    .detach();
}

fn main() {
    let application = application().with_assets(Assets);

    // Closing the only window leaves the app resident (the default
    // quit mode is explicit on macOS); clicking the Dock icon then
    // fires reopen, which opens a fresh window from the saved
    // config instead of doing nothing.
    application.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_mocie_window(cx, false);
        }
    });

    application.run(move |cx| {
        init(cx);
        apply_ui_font(cx);

        // Register app-menu actions globally so macOS menu validation
        // (`is_action_available`) keeps them enabled regardless of
        // which element — or whether any window — is focused.
        cx.on_action(|_: &app::QuitAppAction, cx| {
            cx.quit();
        });
        cx.on_action(|_: &app::ShowAboutAction, cx| {
            let existing = cx.try_global::<MainWindow>().and_then(|w| w.0.clone());
            if let Some((handle, weak_view)) = existing
                && let Some(view) = weak_view.upgrade()
                && handle
                    .update(cx, |_, window, cx| {
                        window.activate_window();
                        view.update(cx, |this, cx| this.open_about(window, cx));
                    })
                    .is_ok()
            {
                return;
            }
            open_mocie_window(cx, true);
        });
        #[cfg(target_os = "macos")]
        cx.bind_keys([KeyBinding::new("cmd-q", app::QuitAppAction, None)]);

        cx.set_menus(vec![Menu::new("Mocie").items(vec![
            MenuItem::action("关于 Mocie", app::ShowAboutAction),
            MenuItem::separator(),
            MenuItem::action("退出 Mocie", app::QuitAppAction),
        ])]);

        open_mocie_window(cx, false);
    });
}
