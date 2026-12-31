//! Waveform export from the desktop scope and logic analyser (SPICE raw, VCD, and FST).

use slabvolt_analog::Waveforms;
use slabvolt_analog::results::interpolate;
use slabvolt_instruments::LogicAnalyser;

/// Waveform file format written by desktop instrument export actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaveformFormat {
    /// ASCII SPICE raw file (`.raw`).
    Raw,
    /// IEEE 1364 Value Change Dump (`.vcd`).
    Vcd,
    /// GTKWave / Surfer Fast Signal Trace binary (`.fst`).
    Fst,
}

impl WaveformFormat {
    #[cfg(all(feature = "gui", not(target_arch = "wasm32")))]
    fn extension(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Vcd => "vcd",
            Self::Fst => "fst",
        }
    }

    #[cfg(all(feature = "gui", not(target_arch = "wasm32")))]
    fn filter_name(self) -> &'static str {
        match self {
            Self::Raw => "SPICE raw",
            Self::Vcd => "Value Change Dump",
            Self::Fst => "Fast Signal Trace",
        }
    }
}

/// Capture range to export: the full buffer or the currently visible window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ExportSpan {
    /// Export every captured sample.
    Full,
    /// Export samples within `[start_s, end_s]` (seconds).
    Window(f64, f64),
}

/// One scope channel as drawn, in its display units.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScopeChannel {
    /// Trace name written to the waveform file.
    pub name: String,
    /// Raw unit: voltage or current.
    pub unit: &'static str,
    /// Multiplier from display units to SI (1e-3 for a trace in mA).
    pub scale: f64,
    /// (time in s, value in display units), ascending in time.
    pub points: Vec<(f64, f64)>,
}

/// Slice scope channels to `[start, end]` (seconds), linearly interpolating
/// boundary endpoints when a channel spans across `start` or `end`.
pub(crate) fn slice_scope_channels(channels: &[ScopeChannel], start: f64, end: f64) -> Vec<ScopeChannel> {
    channels
        .iter()
        .map(|c| {
            let mut pts = Vec::new();
            if !c.points.is_empty() && start <= end {
                let xs: Vec<f64> = c.points.iter().map(|p| p.0).collect();
                let ys: Vec<f64> = c.points.iter().map(|p| p.1).collect();
                let (first, last) = (xs[0], xs[xs.len() - 1]);
                if start > first && start <= last && !xs.iter().any(|&t| (t - start).abs() <= 1e-15) {
                    pts.push((start, interpolate(&xs, &ys, start)));
                }
                for &(t, y) in &c.points {
                    if t >= start && t <= end {
                        pts.push((t, y));
                    }
                }
                if end >= first && end < last && !xs.iter().any(|&t| (t - end).abs() <= 1e-15) {
                    pts.push((end, interpolate(&xs, &ys, end)));
                }
            }
            ScopeChannel {
                name: c.name.clone(),
                unit: c.unit,
                scale: c.scale,
                points: pts,
            }
        })
        .collect()
}

fn scope_waveforms(channels: &[ScopeChannel], span: ExportSpan) -> Result<(Waveforms, Vec<&'static str>), String> {
    let sliced;
    let src = match span {
        ExportSpan::Full => channels,
        ExportSpan::Window(start, end) => {
            sliced = slice_scope_channels(channels, start, end);
            &sliced
        }
    };
    let live: Vec<&ScopeChannel> = src.iter().filter(|c| !c.points.is_empty()).collect();
    if live.is_empty() {
        return Err("no scope samples to export yet".to_owned());
    }
    let mut times: Vec<f64> = live.iter().flat_map(|c| c.points.iter().map(|p| p.0)).collect();
    times.sort_by(f64::total_cmp);
    times.dedup();
    let mut names = Vec::with_capacity(live.len());
    let mut columns = Vec::with_capacity(live.len());
    let mut units = Vec::with_capacity(live.len());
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
        units.push(c.unit);
    }
    Ok((Waveforms::from_columns("time", times, names, columns), units))
}

/// SPICE raw bytes of the scope channels on one shared time axis.
///
/// # Errors
/// Returns a message when there is no channel with samples.
#[cfg(test)]
pub(crate) fn scope_raw(title: &str, channels: &[ScopeChannel]) -> Result<Vec<u8>, String> {
    scope_export_bytes(title, channels, WaveformFormat::Raw, ExportSpan::Full)
}

/// Encode scope channels as SPICE raw, VCD, or FST bytes for the chosen span.
///
/// # Errors
/// Returns a message when there are no samples in the selected span or writing fails.
pub(crate) fn scope_export_bytes(
    title: &str,
    channels: &[ScopeChannel],
    format: WaveformFormat,
    span: ExportSpan,
) -> Result<Vec<u8>, String> {
    let (waves, units) = scope_waveforms(channels, span)?;
    let mut out = Vec::new();
    match format {
        WaveformFormat::Raw => waves
            .write_spice_raw_units(&mut out, title, &units)
            .map_err(|e| e.to_string())?,
        WaveformFormat::Vcd => waves.write_vcd(&mut out).map_err(|e| e.to_string())?,
        WaveformFormat::Fst => waves.write_fst(&mut out).map_err(|e| e.to_string())?,
    }
    Ok(out)
}

/// Encode a logic analyser capture as VCD or FST bytes for the chosen span.
///
/// # Errors
/// Returns a message when the capture has no samples in the selected span or
/// an unsupported format is requested.
pub(crate) fn logic_export_bytes(
    la: &LogicAnalyser,
    format: WaveformFormat,
    span: ExportSpan,
) -> Result<Vec<u8>, String> {
    let sliced;
    let src = match span {
        ExportSpan::Full => la,
        ExportSpan::Window(start, end) => {
            sliced = la.slice_window(start, end);
            &sliced
        }
    };
    if src.channels.iter().all(|c| c.initial.is_none()) {
        return Err("no logic analyser samples to export yet".to_owned());
    }
    let mut out = Vec::new();
    match format {
        WaveformFormat::Vcd => src.write_vcd(&mut out).map_err(|e| e.to_string())?,
        WaveformFormat::Fst => src.write_fst(&mut out).map_err(|e| e.to_string())?,
        WaveformFormat::Raw => return Err("SPICE raw is not supported for logic analyser captures".to_owned()),
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use fst_reader::{FstFilter, FstReader, FstSignalValue};
    use slabvolt_analog::raw::{RawData, read_spice_raw};
    use slabvolt_instruments::LogicAnalyser;

    use crate::scope_export::{
        ExportSpan, ScopeChannel, WaveformFormat, logic_export_bytes, scope_export_bytes, scope_raw,
    };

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
    }

    #[test]
    fn an_empty_scope_is_an_error_that_says_so() {
        let e = scope_raw("blink", &[]).unwrap_err();
        assert!(e.contains("no scope samples"), "{e}");
    }

    #[test]
    fn scope_vcd_and_fst_export_full_and_windowed_captures() {
        let c = ch(
            "i(LED)",
            "current",
            1e-3,
            vec![(0.0, 0.0), (1e-3, 10.0), (2e-3, 20.0), (3e-3, 30.0)],
        );

        let vcd = String::from_utf8(
            scope_export_bytes("blink", std::slice::from_ref(&c), WaveformFormat::Vcd, ExportSpan::Full).unwrap(),
        )
        .unwrap();
        assert!(vcd.contains("$enddefinitions"));
        assert!(vcd.contains("i_LED"));

        let fst = scope_export_bytes("blink", std::slice::from_ref(&c), WaveformFormat::Fst, ExportSpan::Full).unwrap();
        let mut reader = FstReader::open(Cursor::new(&fst)).unwrap();
        let mut pts = Vec::new();
        reader
            .read_signals(&FstFilter::all(), |t, _h, v| {
                if let FstSignalValue::Real(val) = v {
                    pts.push((t, val));
                }
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(pts.len(), 4);
        assert!((pts[2].1 - 20e-3).abs() < 1e-12);

        let win_fst =
            scope_export_bytes("blink", &[c], WaveformFormat::Fst, ExportSpan::Window(0.5e-3, 2.5e-3)).unwrap();
        let mut reader = FstReader::open(Cursor::new(&win_fst)).unwrap();
        let mut wpts = Vec::new();
        reader
            .read_signals(&FstFilter::all(), |t, _h, v| {
                if let FstSignalValue::Real(val) = v {
                    wpts.push((t, val));
                }
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(wpts.first().unwrap().0, 500_000_000_000);
        assert!((wpts.first().unwrap().1 - 5e-3).abs() < 1e-12);
        assert_eq!(wpts.last().unwrap().0, 2_500_000_000_000);
        assert!((wpts.last().unwrap().1 - 25e-3).abs() < 1e-12);
    }

    #[test]
    fn logic_analyser_vcd_and_fst_export_full_and_windowed_captures() {
        let mut la = LogicAnalyser::ideal(vec!["d(U1.TX)".parse().unwrap()]).unwrap();
        let err = logic_export_bytes(&la, WaveformFormat::Fst, ExportSpan::Full).unwrap_err();
        assert!(err.contains("no logic"), "{err}");

        la.channels[0].initial = Some((0.0, true));
        la.channels[0].edges = vec![(1e-6, false), (2e-6, true), (4e-6, false)];

        let vcd = String::from_utf8(
            logic_export_bytes(&la, WaveformFormat::Vcd, ExportSpan::Window(1.5e-6, 3.0e-6)).unwrap(),
        )
        .unwrap();
        assert!(vcd.contains("#1500000"));
        assert!(vcd.contains("#2000000"));
        assert!(!vcd.contains("#4000000"));

        let fst = logic_export_bytes(&la, WaveformFormat::Fst, ExportSpan::Window(1.5e-6, 3.0e-6)).unwrap();
        let mut reader = FstReader::open(Cursor::new(&fst)).unwrap();
        let mut evs = Vec::new();
        reader
            .read_signals(&FstFilter::all(), |t, _h, v| {
                if let FstSignalValue::String(b) = v {
                    evs.push((t, String::from_utf8_lossy(b).into_owned()));
                }
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(evs, vec![(1_500_000, "0".to_owned()), (2_000_000, "1".to_owned())]);
    }
}

#[cfg(feature = "gui")]
pub(crate) use ui::{export_row, logic_export_row};

#[cfg(feature = "gui")]
mod ui {
    use egui::{Context, RichText, Ui};
    use slabvolt_instruments::LogicAnalyser;

    use super::{ExportSpan, ScopeChannel, WaveformFormat, logic_export_bytes, scope_export_bytes};

    /// Result of the Save dialog: None when cancelled.
    type SaveOutcome = Option<Result<std::path::PathBuf, String>>;

    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    enum SpanChoice {
        #[default]
        All,
        Window,
    }

    #[derive(Clone, Default)]
    struct ExportState {
        saving: Option<std::sync::Arc<std::sync::Mutex<Option<SaveOutcome>>>>,
        note: Option<String>,
        span: SpanChoice,
    }

    fn scope_state_id() -> egui::Id {
        egui::Id::NULL.with("slabvolt-scope-export")
    }

    fn logic_state_id(title: &str) -> egui::Id {
        egui::Id::NULL.with(("slabvolt-logic-export", title))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn export_file_name(prefix: &str, unix: u64, format: WaveformFormat) -> String {
        format!("slabvolt-{prefix}-{unix}.{}", format.extension())
    }

    /// Scope export actions (`EXPORT RAW`, `EXPORT VCD`, `EXPORT FST`) with an
    /// optional `ALL` / `WINDOW` span selector when a zoomed window is active.
    pub(crate) fn export_row(ui: &mut Ui, title: &str, channels: &[ScopeChannel], window: Option<(f64, f64)>) {
        let ctx = ui.ctx().clone();
        let id = scope_state_id();
        let mut st: ExportState = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
        poll(&mut st, "Scope");
        ui.horizontal_wrapped(|ui| {
            let busy = st.saving.is_some();
            if window.is_some() {
                ui.selectable_value(&mut st.span, SpanChoice::All, RichText::new("ALL").monospace());
                ui.selectable_value(&mut st.span, SpanChoice::Window, RichText::new("WINDOW").monospace());
            }
            let span = match (st.span, window) {
                (SpanChoice::Window, Some((s, e))) => ExportSpan::Window(s, e),
                _ => ExportSpan::Full,
            };
            for (format, label, tip) in [
                (
                    WaveformFormat::Raw,
                    "EXPORT RAW",
                    "Save scope traces as a SPICE raw file (ngspice, GTKWave)",
                ),
                (
                    WaveformFormat::Vcd,
                    "EXPORT VCD",
                    "Save scope traces as an IEEE 1364 VCD file (GTKWave, Surfer)",
                ),
                (
                    WaveformFormat::Fst,
                    "EXPORT FST",
                    "Save scope traces as a compressed FST binary file (GTKWave, Surfer)",
                ),
            ] {
                let clicked = ui
                    .add_enabled(!busy, egui::Button::new(RichText::new(label).monospace()))
                    .on_hover_text(tip)
                    .clicked();
                if clicked {
                    match scope_export_bytes(title, channels, format, span)
                        .and_then(|b| save_with_dialog(&ctx, "Export scope traces", "scope", format, b))
                    {
                        Ok(slot) => st.saving = Some(slot),
                        Err(e) => st.note = Some(format!("Scope export failed: {e}")),
                    }
                }
            }
            if let Some(note) = &st.note {
                ui.label(RichText::new(note).monospace());
            }
        });
        ctx.data_mut(|d| d.insert_temp(id, st));
    }

    /// Logic analyser export actions (`EXPORT VCD`, `EXPORT FST`) with an
    /// `ALL` / `WINDOW` span selector.
    pub(crate) fn logic_export_row(ui: &mut Ui, title: &str, la: &LogicAnalyser, window: Option<(f64, f64)>) {
        let ctx = ui.ctx().clone();
        let id = logic_state_id(title);
        let mut st: ExportState = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
        poll(&mut st, "Logic");
        ui.horizontal_wrapped(|ui| {
            let busy = st.saving.is_some();
            if window.is_some() {
                ui.selectable_value(&mut st.span, SpanChoice::All, RichText::new("ALL").monospace());
                ui.selectable_value(&mut st.span, SpanChoice::Window, RichText::new("WINDOW").monospace());
            }
            let span = match (st.span, window) {
                (SpanChoice::Window, Some((s, e))) => ExportSpan::Window(s, e),
                _ => ExportSpan::Full,
            };
            for (format, label, tip) in [
                (
                    WaveformFormat::Vcd,
                    "EXPORT VCD",
                    "Save logic capture as an IEEE 1364 VCD file (GTKWave, Surfer, PulseView)",
                ),
                (
                    WaveformFormat::Fst,
                    "EXPORT FST",
                    "Save logic capture as a compressed FST binary file (GTKWave, Surfer)",
                ),
            ] {
                let clicked = ui
                    .add_enabled(!busy, egui::Button::new(RichText::new(label).monospace()))
                    .on_hover_text(tip)
                    .clicked();
                if clicked {
                    match logic_export_bytes(la, format, span)
                        .and_then(|b| save_with_dialog(&ctx, "Export logic capture", "logic", format, b))
                    {
                        Ok(slot) => st.saving = Some(slot),
                        Err(e) => st.note = Some(format!("Logic export failed: {e}")),
                    }
                }
            }
            if let Some(note) = &st.note {
                ui.label(RichText::new(note).monospace());
            }
        });
        ctx.data_mut(|d| d.insert_temp(id, st));
    }

    fn poll(st: &mut ExportState, what: &str) {
        let Some(slot) = &st.saving else { return };
        let outcome = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(outcome) = outcome {
            st.note = Some(match outcome {
                None => return clear(st),
                Some(Ok(path)) => format!("Saved {what} traces to {}", path.display()),
                Some(Err(e)) => format!("{what} export failed: {e}"),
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
        dialog_title: &'static str,
        prefix: &'static str,
        format: WaveformFormat,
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
        let name = export_file_name(prefix, unix, format);
        let ctx = ctx.clone();
        let run = move || {
            let _ = std::fs::create_dir_all(&dir);
            let picked = rfd::FileDialog::new()
                .set_title(dialog_title)
                .set_directory(&dir)
                .set_file_name(name)
                .add_filter(format.filter_name(), &[format.extension()])
                .save_file();
            let outcome = picked.map(|path| std::fs::write(&path, body).map(|()| path).map_err(|e| e.to_string()));
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            ctx.request_repaint();
        };
        #[cfg(target_os = "macos")]
        run();
        #[cfg(not(target_os = "macos"))]
        std::thread::Builder::new()
            .name(format!("slabvolt-{prefix}-export"))
            .spawn(run)
            .map_err(|e| e.to_string())?;
        Ok(slot)
    }

    #[cfg(target_arch = "wasm32")]
    fn save_with_dialog(
        _ctx: &Context,
        _dialog_title: &'static str,
        _prefix: &'static str,
        _format: WaveformFormat,
        _body: Vec<u8>,
    ) -> Result<std::sync::Arc<std::sync::Mutex<Option<SaveOutcome>>>, String> {
        Err("waveform export is desktop-only for now".into())
    }
}
