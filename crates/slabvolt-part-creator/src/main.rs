//! Desktop part creator window (slice C2).
//!
//! ```text
//! slabvolt-part-creator [<pack-dir|part.toml>]
//! ```

mod app;
mod model_check;
mod session;

fn main() -> eframe::Result<()> {
    let path = std::env::args().nth(1).map(std::path::PathBuf::from);
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1100.0, 760.0])
        .with_min_inner_size([720.0, 520.0]);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Slabvolt",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_theme(eframe::egui::ThemePreference::Dark);
            // Classic unless the user picked the Cyber-brutalist theme.
            let theme = slabvolt_ui::prefs::load().appearance.theme();
            slabvolt_ui::theme::apply(&cc.egui_ctx, theme);
            cc.egui_ctx.set_fonts(fonts());
            Ok(Box::new(app::CreatorApp::new(path)))
        }),
    )
}

/// JetBrains Mono NL for every text family. The window builds eframe
/// without egui's default_fonts (see Cargo.toml), so the Classic theme's
/// default font set is empty here and the bundled face is the only one.
fn fonts() -> eframe::egui::FontDefinitions {
    use eframe::egui::{FontData, FontDefinitions, FontFamily};
    const NAME: &str = "JetBrainsMonoNL-Regular";
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        NAME.to_owned(),
        std::sync::Arc::new(FontData::from_static(include_bytes!(
            "../../../assets/fonts/JetBrainsMonoNL-Regular.ttf"
        ))),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        list.retain(|f| f != NAME);
        list.insert(0, NAME.to_owned());
    }
    fonts
}
