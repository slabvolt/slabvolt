//! Export of the scope traces as a SPICE raw file (#160).

use slabvolt_analog::Waveforms;
use slabvolt_analog::results::interpolate;

/// One scope channel as drawn, in its display units.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScopeChannel {
    /// Trace name written to the raw file.
    pub name: String,
    /// Raw unit: voltage or current.
    pub unit: &'static str,
    /// Multiplier from display units to SI (1e-3 for a trace in mA).
    pub scale: f64,
    /// (time in s, value in display units), ascending in time.
    pub points: Vec<(f64, f64)>,
}

/// SPICE raw bytes of the scope channels on one shared time axis (the
/// union of their sample times). Between a channel's own samples the value
/// is linearly interpolated, as the scope draws it; outside its span it is
/// NaN rather than an invented value.
///
/// # Errors
/// Returns a message when there is no channel with samples.
pub(crate) fn scope_raw(title: &str, channels: &[ScopeChannel]) -> Result<Vec<u8>, String> {
    let live: Vec<&ScopeChannel> = channels.iter().filter(|c| !c.points.is_empty()).collect();
    if live.is_empty() {
        return Err("no scope samples to export yet".to_owned());
    }
    let mut times: Vec<f64> = live.iter().flat_map(|c| c.points.iter().map(|p| p.0)).collect();
    times.sort_by(f64::total_cmp);
    times.dedup();
    let mut names = Vec::with_capacity(live.len());
    let mut columns = Vec::with_capacity(live.len());
    for c in &live {
        let xs: Vec<f64> = c.points.iter().map(|p| p.0).collect();
        let ys: Vec<f64> = c.points.iter().map(|p| p.1 * c.scale).collect();
        let (first, last) = (xs[0], xs[xs.len() - 1]);
        let col = times
            .iter()
            .map(|&t| {
                if t < first || t > last {
                    f64::NAN
                } else {
                    interpolate(&xs, &ys, t)
                }
            })
            .collect();
        names.push(c.name.clone());
        columns.push(col);
    }
    let waves = Waveforms::from_columns("time", times, names, columns);
    let mut out = Vec::new();
    // Units come from the caller's signal kinds, not the display names.
    waves
        .write_spice_raw_units(&mut out, title, &live.iter().map(|c| c.unit).collect::<Vec<_>>())
        .map_err(|e| e.to_string())?;
    Ok(out)
}
#[cfg(test)]
mod tests {
    use slabvolt_analog::raw::{RawData, read_spice_raw};

    use crate::scope_export::{ScopeChannel, scope_raw};

    fn ch(name: &str, unit: &'static str, scale: f64, points: Vec<(f64, f64)>) -> ScopeChannel {
        ScopeChannel {
            name: name.into(),
            unit,
            scale,
            points,
        }
    }

    #[test]
    fn led_scope_in_milliamps_exports_as_amps_of_current() {
        let c = ch("i(LED)", "current", 1e-3, vec![(0.0, 0.0), (1e-3, 3.96), (2e-3, 0.01)]);
        let plots = read_spice_raw(&scope_raw("blink", &[c]).unwrap()).unwrap();
        assert_eq!(plots[0].variables[1].name, "i(LED)");
        assert_eq!(plots[0].variables[1].unit, "current");
        let RawData::Real(cols) = &plots[0].data else {
            panic!("real")
        };
        assert_eq!(cols[0], vec![0.0, 1e-3, 2e-3]);
        assert!((cols[1][1] - 3.96e-3).abs() < 1e-15);
    }

    #[test]
    fn channels_on_different_sample_times_share_one_time_axis_without_inventing_values() {
        let a = ch("v(cap)", "voltage", 1.0, vec![(0.0, 0.0), (2.0, 2.0)]);
        let b = ch("v(out)", "voltage", 1.0, vec![(1.0, 5.0), (3.0, 5.0)]);
        let plots = read_spice_raw(&scope_raw("555", &[a, b]).unwrap()).unwrap();
        let RawData::Real(cols) = &plots[0].data else {
            panic!("real")
        };
        assert_eq!(cols[0], vec![0.0, 1.0, 2.0, 3.0]);
        assert_eq!(cols[1][0], 0.0);
        assert_eq!(cols[1][1], 1.0);
        assert_eq!(cols[1][2], 2.0);
        assert!(cols[1][3].is_nan(), "v(cap) has no sample after 2 s");
        assert!(cols[2][0].is_nan(), "v(out) has no sample before 1 s");
        assert_eq!(cols[2][1], 5.0);
        assert_eq!(cols[2][3], 5.0);
    }

    #[test]
    fn an_empty_scope_is_an_error_that_says_so() {
        let e = scope_raw("blink", &[]).unwrap_err();
        assert!(e.contains("no scope samples"), "{e}");
    }
}

#[cfg(feature = "gui")]
pub(crate) use ui::export_row;

#[cfg(feature = "gui")]
mod ui {
    use egui::{Context, Ui};

    use super::ScopeChannel;

    /// Result of the Save dialog: None when cancelled.
    type SaveOutcome = Option<Result<std::path::PathBuf, String>>;

    #[derive(Clone, Default)]
    struct ExportState {
        saving: Option<std::sync::Arc<std::sync::Mutex<Option<SaveOutcome>>>>,
        note: Option<String>,
    }

    fn state_id() -> egui::Id {
        egui::Id::NULL.with("slabvolt-scope-export")
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Default file name for an export made at UNIX seconds.
    pub(crate) fn export_file_name(unix: u64) -> String {
        format!("slabvolt-scope-{unix}.raw")
    }

    /// The scope's "Export .raw" button and the result of the last export.
    /// The Save dialog runs off the UI thread, so the app keeps drawing;
    /// failures are shown under the button and never stop the simulation.
    pub(crate) fn export_row(ui: &mut Ui, title: &str, channels: &[ScopeChannel]) {
        let ctx = ui.ctx().clone();
        let mut st: ExportState = ctx.data(|d| d.get_temp(state_id())).unwrap_or_default();
        poll(&mut st);
        ui.horizontal(|ui| {
            let busy = st.saving.is_some();
            let clicked = ui
                .add_enabled(!busy, egui::Button::new("Export .raw"))
                .on_hover_text("Save the scope traces as a SPICE raw file (ngspice, GTKWave and other viewers)")
                .clicked();
            if clicked {
                match scope_bytes(title, channels).and_then(|b| save_with_dialog(&ctx, b)) {
                    Ok(slot) => st.saving = Some(slot),
                    Err(e) => st.note = Some(format!("Scope export failed: {e}")),
                }
            }
            if let Some(note) = &st.note {
                ui.label(note);
            }
        });
        ctx.data_mut(|d| d.insert_temp(state_id(), st));
    }

    fn scope_bytes(title: &str, channels: &[ScopeChannel]) -> Result<Vec<u8>, String> {
        super::scope_raw(title, channels)
    }

    fn poll(st: &mut ExportState) {
        let Some(slot) = &st.saving else { return };
        let outcome = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(outcome) = outcome {
            st.note = Some(match outcome {
                None => return clear(st),
                Some(Ok(path)) => format!("Saved scope traces to {}", path.display()),
                Some(Err(e)) => format!("Scope export failed: {e}"),
            });
            st.saving = None;
        }
    }

    fn clear(st: &mut ExportState) {
        st.saving = None;
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn save_with_dialog(
        ctx: &Context,
        body: Vec<u8>,
    ) -> Result<std::sync::Arc<std::sync::Mutex<Option<SaveOutcome>>>, String> {
        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
        let out = slot.clone();
        let dir = crate::prefs::config_dir()
            .map(|d| d.join("exports"))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let name = export_file_name(unix);
        let ctx = ctx.clone();
        let run = move || {
            let _ = std::fs::create_dir_all(&dir);
            let picked = rfd::FileDialog::new()
                .set_title("Export scope traces")
                .set_directory(&dir)
                .set_file_name(name)
                .add_filter("SPICE raw", &["raw"])
                .save_file();
            let outcome = picked.map(|path| std::fs::write(&path, body).map(|()| path).map_err(|e| e.to_string()));
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            ctx.request_repaint();
        };
        #[cfg(target_os = "macos")]
        run();
        #[cfg(not(target_os = "macos"))]
        std::thread::Builder::new()
            .name("slabvolt-scope-export".into())
            .spawn(run)
            .map_err(|e| e.to_string())?;
        Ok(slot)
    }

    #[cfg(target_arch = "wasm32")]
    fn save_with_dialog(
        _ctx: &Context,
        _body: Vec<u8>,
    ) -> Result<std::sync::Arc<std::sync::Mutex<Option<SaveOutcome>>>, String> {
        Err("scope export is desktop-only for now".into())
    }
}
