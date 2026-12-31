//! Wire and PCB trace simulation components and BOM roll-up (W1, #142).
//!
//! Each `[[wire]]` or `[[trace]]` entry on a non-ideal circuit becomes a
//! [`ConductorComponent`] implementing [`slabvolt_component_api::Component`].
//! It stamps a series [`slabvolt_analog::devices::Resistor`] into the MNA
//! solver, tracks I²R heating and steady-state temperature, updates `R(T)` in
//! `thermal` mode, and reports overload or excessive voltage drop through
//! [`Health`].

use std::collections::BTreeMap;

use slabvolt_analog::devices::Resistor;
use slabvolt_component_api::{
    Component, ComponentInfo, DeviceRef, ElabCtx, ElabError, EventCtx, Health, PinKind, PinSpec, SolutionView,
};
use slabvolt_core::SimTime;

use crate::{
    CircuitFile, ConductorMaterial, ConductorRating, InsulationMaterial, InterconnectModel, InterconnectSettings,
    RatingMethod, TraceEntry, TraceLayer, ViaSpec, WireClass, WireEntry, nearest_awg, resistance_at_temp,
    steady_state_trace_temp_c, steady_state_wire_temp_c, trace_ampacity_ipc2221_a, via_resistance_at_temp,
    wire_ampacity_a,
};

/// Solver node name for a pin split off `net` by a wire or trace.
#[must_use]
pub fn split_net_node(net: &str, refdes: &str, pin: &str) -> String {
    format!("{net}~{refdes}.{pin}").to_ascii_lowercase()
}

/// Geometry and rating parameters of a simulated conductor.
#[derive(Debug, Clone)]
enum ConductorGeom {
    Wire {
        size_mm2: f64,
        material: ConductorMaterial,
        length_mm: f64,
    },
    Trace {
        width_mm: f64,
        copper_um: f64,
        material: ConductorMaterial,
        layer: TraceLayer,
        length_mm: f64,
        vias: Option<ViaSpec>,
    },
}

impl ConductorGeom {
    fn kind_label(&self) -> &'static str {
        match self {
            Self::Wire { .. } => "wire",
            Self::Trace { .. } => "trace",
        }
    }

    fn resistance_at(&self, temp_c: f64) -> f64 {
        match self {
            Self::Wire {
                size_mm2,
                material,
                length_mm,
            } => resistance_at_temp(*material, *length_mm, *size_mm2, temp_c),
            Self::Trace {
                width_mm,
                copper_um,
                material,
                length_mm,
                vias,
                ..
            } => {
                let area_mm2 = width_mm * (copper_um * 1e-3);
                let trace_r = resistance_at_temp(*material, *length_mm, area_mm2, temp_c);
                let via_r = vias
                    .as_ref()
                    .map_or(0.0, |v| via_resistance_at_temp(*material, v, temp_c));
                trace_r + via_r
            }
        }
    }

    fn steady_state_temp(&self, ambient_c: f64, current_a: f64) -> f64 {
        match self {
            Self::Wire { size_mm2, material, .. } => {
                steady_state_wire_temp_c(*size_mm2, *material, ambient_c, current_a)
            }
            Self::Trace {
                width_mm,
                copper_um,
                layer,
                ..
            } => steady_state_trace_temp_c(*width_mm, *copper_um, *layer, ambient_c, current_a),
        }
    }
}

/// A physical wire or PCB trace modelled as a two-pin [`Component`].
#[derive(Debug, Clone)]
pub struct ConductorComponent {
    info: ComponentInfo,
    net: String,
    from_pin: String,
    to_pin: String,
    from_node: String,
    to_node: String,
    geom: ConductorGeom,
    model: InterconnectModel,
    ambient_c: f64,
    rating: ConductorRating,
    drop_warn_v: Option<f64>,
    current_r: f64,
    dev: Option<DeviceRef>,
}

impl ConductorComponent {
    /// Build a [`ConductorComponent`] from a `[[wire]]` entry.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn from_wire(
        index: usize,
        wire: &WireEntry,
        settings: &InterconnectSettings,
        ambient_c: f64,
        model: InterconnectModel,
        from_node: String,
        to_node: String,
        drop_warn_v: Option<f64>,
    ) -> Self {
        let defaults = &settings.defaults.wire;
        let name = wire.display_name(index);
        let size_mm2 = wire.effective_size_mm2(defaults);
        let material = wire.material.unwrap_or(defaults.material);
        let length_mm = wire.length_mm.unwrap_or(defaults.length_mm);
        let rated_c = wire
            .insulation
            .as_ref()
            .map_or(defaults.insulation.rated_c, |ins| ins.rated_c);

        let mut rating = wire_ampacity_a(size_mm2, material, ambient_c, rated_c);
        if let Some(user_amp) = wire.ampacity_a {
            rating = ConductorRating {
                ampacity_a: user_amp,
                method: RatingMethod::UserValue,
                max_temp_c: rated_c,
            };
        }

        let geom = ConductorGeom::Wire {
            size_mm2,
            material,
            length_mm,
        };
        let current_r = geom.resistance_at(ambient_c);

        Self {
            info: ComponentInfo {
                part_id: "interconnect.wire".to_owned(),
                refdes: name,
                pins: vec![
                    PinSpec {
                        name: "from".to_owned(),
                        kind: PinKind::Passive,
                    },
                    PinSpec {
                        name: "to".to_owned(),
                        kind: PinKind::Passive,
                    },
                ],
            },
            net: wire.net.get_ref().clone(),
            from_pin: wire.from.get_ref().clone(),
            to_pin: wire.to.get_ref().clone(),
            from_node,
            to_node,
            geom,
            model,
            ambient_c,
            rating,
            drop_warn_v,
            current_r,
            dev: None,
        }
    }

    /// Build a [`ConductorComponent`] from a `[[trace]]` entry.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn from_trace(
        index: usize,
        trace: &TraceEntry,
        settings: &InterconnectSettings,
        ambient_c: f64,
        model: InterconnectModel,
        from_node: String,
        to_node: String,
        drop_warn_v: Option<f64>,
    ) -> Self {
        let defaults = &settings.defaults.trace;
        let name = trace.display_name(index);
        let width_mm = trace.width_mm.unwrap_or(defaults.width_mm);
        let copper_um = trace.effective_copper_um(defaults);
        let material = trace.material.unwrap_or(defaults.material);
        let layer = trace.layer.unwrap_or(defaults.layer);
        let length_mm = trace.length_mm.unwrap_or(defaults.length_mm);
        let max_temp_rise_c = trace.max_temp_rise_c.unwrap_or(defaults.max_temp_rise_c);

        let mut rating = trace_ampacity_ipc2221_a(width_mm, copper_um, layer, ambient_c, max_temp_rise_c);
        if let Some(user_amp) = trace.ampacity_a {
            rating = ConductorRating {
                ampacity_a: user_amp,
                method: RatingMethod::UserValue,
                max_temp_c: ambient_c + max_temp_rise_c,
            };
        }

        let geom = ConductorGeom::Trace {
            width_mm,
            copper_um,
            material,
            layer,
            length_mm,
            vias: trace.vias.clone(),
        };
        let current_r = geom.resistance_at(ambient_c);

        Self {
            info: ComponentInfo {
                part_id: "interconnect.trace".to_owned(),
                refdes: name,
                pins: vec![
                    PinSpec {
                        name: "from".to_owned(),
                        kind: PinKind::Passive,
                    },
                    PinSpec {
                        name: "to".to_owned(),
                        kind: PinKind::Passive,
                    },
                ],
            },
            net: trace.net.get_ref().clone(),
            from_pin: trace.from.get_ref().clone(),
            to_pin: trace.to.get_ref().clone(),
            from_node,
            to_node,
            geom,
            model,
            ambient_c,
            rating,
            drop_warn_v,
            current_r,
            dev: None,
        }
    }

    fn node_volts(view: &dyn SolutionView, node: &str) -> f64 {
        if node.eq_ignore_ascii_case("gnd") || node == "0" {
            0.0
        } else {
            view.value(&format!("v({node})")).unwrap_or(0.0)
        }
    }

    fn current_and_drop(&self, view: &dyn SolutionView) -> (f64, f64) {
        let v_from = Self::node_volts(view, &self.from_node);
        let v_to = Self::node_volts(view, &self.to_node);
        let v_diff = v_from - v_to;
        (v_diff / self.current_r, v_diff.abs())
    }
}

impl Component for ConductorComponent {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let p = cx.pin_node("from")?;
        let n = cx.pin_node("to")?;
        let dev_name = format!("r_{}", self.info.refdes.to_ascii_lowercase());
        let dev = cx.add_device(Box::new(Resistor::new(&dev_name, p, n, self.current_r)))?;
        self.dev = Some(dev);
        Ok(())
    }

    fn terminal_currents(&self, view: &dyn SolutionView, out: &mut [f64]) {
        let (i, _) = self.current_and_drop(view);
        if out.len() >= 2 {
            out[0] = i;
            out[1] = -i;
        }
    }

    fn commit_with(&mut self, view: &dyn SolutionView, _t: SimTime, cx: &mut dyn EventCtx) -> Health {
        let (i, v_drop) = self.current_and_drop(view);
        let i_abs = i.abs();
        let temp_c = self.geom.steady_state_temp(self.ambient_c, i_abs);

        if self.model == InterconnectModel::Thermal
            && let Some(dev) = self.dev
        {
            let new_r = self.geom.resistance_at(temp_c);
            if (new_r - self.current_r).abs() / self.current_r.max(1e-12) > 1e-4 {
                self.current_r = new_r;
                let _ = cx.set(dev, "r", new_r);
            }
        }

        let kind = self.geom.kind_label();
        let name = &self.info.refdes;
        if i_abs > self.rating.ampacity_a {
            let msg = format!(
                "{kind} {name} on net '{}' ({} -> {}): current {:.3} A exceeds ampacity {:.3} A ({}; est. {:.1} °C vs {:.1} °C limit)",
                self.net,
                self.from_pin,
                self.to_pin,
                i_abs,
                self.rating.ampacity_a,
                self.rating.method.label(),
                temp_c,
                self.rating.max_temp_c
            );
            if i_abs > self.rating.ampacity_a * 1.5 || temp_c >= 300.0 {
                return Health::Damaged(msg);
            }
            return Health::Warning(msg);
        }

        if let Some(limit_v) = self.drop_warn_v
            && v_drop > limit_v
        {
            return Health::Warning(format!(
                "{kind} {name} on net '{}' ({} -> {}): voltage drop {:.3} V exceeds {:.3} V warning threshold",
                self.net, self.from_pin, self.to_pin, v_drop, limit_v
            ));
        }

        Health::Ok
    }
}

/// Aggregated BOM line for physical wires of the same specification.
#[derive(Debug, Clone, PartialEq)]
pub struct WireBomLine {
    /// Cross-sectional area (mm²).
    pub size_mm2: f64,
    /// Nearest ASTM B258 AWG gauge.
    pub nearest_awg: i32,
    /// Conductor material.
    pub material: ConductorMaterial,
    /// IEC 60228 conductor class.
    pub class: WireClass,
    /// Insulation material.
    pub insulation: InsulationMaterial,
    /// Insulation rated temperature (°C).
    pub rated_c: f64,
    /// Wire colour, if specified.
    pub colour: Option<String>,
    /// Number of wire segments rolled up into this line.
    pub count: usize,
    /// Total physical length (mm) across all matching segments.
    pub total_length_mm: f64,
    /// Human-readable BOM description.
    pub description: String,
}

/// Roll up all `[[wire]]` entries in `file` into deterministic BOM lines
/// grouped by size, material, class, insulation, and colour.
#[must_use]
pub fn wire_bom_lines(file: &CircuitFile) -> Vec<WireBomLine> {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct Key {
        size_um2: u64,
        material: &'static str,
        class_code: u8,
        insulation: &'static str,
        rated_c_tenths: i64,
        colour: Option<String>,
    }

    let defaults = &file.interconnect.defaults.wire;
    let mut grouped: BTreeMap<Key, WireBomLine> = BTreeMap::new();

    for w in &file.wires {
        let size_mm2 = w.effective_size_mm2(defaults);
        let material = w.material.unwrap_or(defaults.material);
        let class = w.class.unwrap_or(defaults.class);
        let ins = w.insulation.as_ref().unwrap_or(&defaults.insulation);
        let length_mm = w.length_mm.unwrap_or(defaults.length_mm);
        let colour = w.colour.as_ref().map(|c| c.to_ascii_lowercase());

        let key = Key {
            size_um2: (size_mm2 * 1_000_000.0).round() as u64,
            material: material.as_str(),
            class_code: class.code(),
            insulation: ins.material.as_str(),
            rated_c_tenths: (ins.rated_c * 10.0).round() as i64,
            colour: colour.clone(),
        };

        let entry = grouped.entry(key).or_insert_with(|| WireBomLine {
            size_mm2,
            nearest_awg: nearest_awg(size_mm2),
            material,
            class,
            insulation: ins.material,
            rated_c: ins.rated_c,
            colour,
            count: 0,
            total_length_mm: 0.0,
            description: String::new(),
        });
        entry.count += 1;
        entry.total_length_mm += length_mm;
    }

    grouped
        .into_values()
        .map(|mut line| {
            let col_part = line.colour.as_deref().map(|c| format!(", {c}")).unwrap_or_default();
            line.description = format!(
                "{:.2} mm² ({} AWG) {} {} {}{col_part}, {:.2} m",
                line.size_mm2,
                line.nearest_awg,
                line.class.label(),
                line.material.as_str(),
                line.insulation.as_str().to_ascii_uppercase(),
                line.total_length_mm / 1000.0
            );
            line
        })
        .collect()
}
