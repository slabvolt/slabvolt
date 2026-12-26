//! Built-in component models implemented in Rust, and the bridge from
//! placed parts to the analog solver ([`analog`]).

pub mod analog;
pub mod bounce;
pub mod hc595;
pub mod i2c;
pub mod library_component;
pub mod psu;
pub mod relay;
pub mod servo;
pub mod spi;
pub mod tb6612;

pub use bounce::BounceSettings;
pub use hc595::{Hc595, Hc595State};
pub use library_component::LibraryComponent;
pub use psu::{BenchPsu, SupplyMode, SupplySettings};
pub use relay::{Relay, RelayState};
pub use servo::{Servo, ServoMode, ServoState};
pub use slabvolt_parts::Corner;
pub use tb6612::{Tb6612, Tb6612State};

use std::sync::Arc;

use slabvolt_engine::{ComponentSpec, Registry};

/// Models built from a parts-library part through the analog bridge.
pub const LIBRARY_MODELS: &[&str] = &[
    "rust:resistor",
    "rust:capacitor",
    "rust:inductor",
    "rust:led",
    "rust:diode",
    "rust:bjt",
    "rust:potentiometer",
    "rust:switch",
    "rust:mosfet",
    "rust:photodiode",
    "rust:half-h",
    "rust:cmos-gate",
    "rust:dc-motor",
];

/// Register the built-in models: every [`LIBRARY_MODELS`] entry and every
/// `spice:<file>` model a `subckt` part in `lib` names (the bridge flattens
/// its SPICE library) as a [`LibraryComponent`] from `lib`, and
/// `rust:bench-psu` as a [`BenchPsu`], `rust:24lc02b` as an
/// [`i2c::eeprom::Eeprom24lc02b`], `rust:bme280-lga` as an
/// [`i2c::bme280::Bme280`] and `rust:bme280` (the GY-BME280 breakout) as an
/// [`i2c::gy_bme280::GyBme280`].
pub fn register_builtin(reg: &mut Registry, lib: Arc<Library>, corner: Corner, env: Env) {
    let spice: std::collections::BTreeSet<String> = lib
        .ids()
        .filter_map(|id| lib.get(id))
        .map(|p| p.part.part.model.clone())
        .filter(|m| m.starts_with("spice:"))
        .collect();
    let models: Vec<String> = LIBRARY_MODELS.iter().map(|m| (*m).to_owned()).chain(spice).collect();
    for model in &models {
        let lib = Arc::clone(&lib);
        reg.register(
            model,
            Box::new(move |spec: ComponentSpec<'_>| {
                let c = LibraryComponent::new(
                    spec.refdes,
                    spec.part_id,
                    Arc::clone(&lib),
                    spec.numeric_params(),
                    corner,
                    env,
                )?;
                Ok(Box::new(c) as Box<dyn Component>)
            }),
        );
    }
    let hc_lib = Arc::clone(&lib);
    reg.register(
        "rust:hc595",
        Box::new(move |spec: ComponentSpec<'_>| {
            let c = LibraryComponent::new(
                spec.refdes,
                spec.part_id,
                Arc::clone(&hc_lib),
                spec.numeric_params(),
                corner,
                env,
            )?;
            Ok(Box::new(Hc595::new(c)) as Box<dyn Component>)
        }),
    );
    let relay_lib = Arc::clone(&lib);
    reg.register(
        "rust:relay",
        Box::new(move |spec: ComponentSpec<'_>| {
            let c = LibraryComponent::new(
                spec.refdes,
                spec.part_id,
                Arc::clone(&relay_lib),
                spec.numeric_params(),
                corner,
                env,
            )?;
            Ok(Box::new(Relay::new(c)) as Box<dyn Component>)
        }),
    );
    let servo_lib = Arc::clone(&lib);
    reg.register(
        "rust:servo",
        Box::new(move |spec: ComponentSpec<'_>| {
            let c = LibraryComponent::new(
                spec.refdes,
                spec.part_id,
                Arc::clone(&servo_lib),
                spec.numeric_params(),
                corner,
                env,
            )?;
            Ok(Box::new(Servo::new(c)) as Box<dyn Component>)
        }),
    );
    let tb_lib = Arc::clone(&lib);
    reg.register(
        "rust:tb6612",
        Box::new(move |spec: ComponentSpec<'_>| {
            let c = LibraryComponent::new(
                spec.refdes,
                spec.part_id,
                Arc::clone(&tb_lib),
                spec.numeric_params(),
                corner,
                env,
            )?;
            Ok(Box::new(Tb6612::new(c)) as Box<dyn Component>)
        }),
    );
    reg.register(
        "rust:24lc02b",
        Box::new(|spec: ComponentSpec<'_>| {
            let c = i2c::eeprom::Eeprom24lc02b::from_params(spec.refdes, &spec.numeric_params())?;
            Ok(Box::new(c) as Box<dyn Component>)
        }),
    );
    reg.register(
        "rust:bme280-lga",
        Box::new(|spec: ComponentSpec<'_>| {
            let settings = i2c::bme280::Bme280Settings::from_params(spec.refdes, spec.params)?;
            let c = i2c::bme280::Bme280::from_settings(spec.refdes, settings);
            Ok(Box::new(c) as Box<dyn Component>)
        }),
    );
    reg.register(
        "rust:mpu6050",
        Box::new(|spec: ComponentSpec<'_>| {
            let c = i2c::mpu6050::Mpu6050::from_params(spec.refdes, spec.params)?;
            Ok(Box::new(c) as Box<dyn Component>)
        }),
    );
    reg.register(
        "rust:sd_card",
        Box::new(|spec: ComponentSpec<'_>| {
            let c = spi::sd_card::SdCard::from_params(spec.refdes, spec.params)?;
            Ok(Box::new(c) as Box<dyn Component>)
        }),
    );
    reg.register(
        "rust:st7735",
        Box::new(|spec: ComponentSpec<'_>| {
            let c = spi::st7735::St7735::from_params(spec.refdes, spec.params)?;
            Ok(Box::new(c) as Box<dyn Component>)
        }),
    );
    let gy_lib = Arc::clone(&lib);
    reg.register(
        "rust:bme280",
        Box::new(move |spec: ComponentSpec<'_>| {
            let c = i2c::gy_bme280::GyBme280::from_params(spec.refdes, Arc::clone(&gy_lib), corner, env, spec.params)?;
            Ok(Box::new(c) as Box<dyn Component>)
        }),
    );
    reg.register(
        "rust:bench-psu",
        Box::new(|spec: ComponentSpec<'_>| {
            let mut s = SupplySettings::default();
            let p = spec.numeric_params();
            if let Some(&v) = p.get("volts") {
                s.volts = v;
            }
            if let Some(&v) = p.get("series_r") {
                s.series_r = v;
            }
            if let Some(&v) = p.get("current_limit") {
                s.current_limit = v;
            }
            if let Some(&v) = p.get("on") {
                s.on = v != 0.0;
            }
            if let (Some(&lo), Some(&hi)) = (p.get("rated_min"), p.get("rated_max")) {
                s.rated = Some((lo, hi));
            }
            Ok(Box::new(BenchPsu::new(spec.refdes, s)) as Box<dyn Component>)
        }),
    );
}

use analog::{Env, Library};
use slabvolt_component_api::{Component, ComponentInfo, ElabCtx, ElabError, PinKind, PinSpec, SolutionView};

/// Ideal resistor component (direct device, no library lookup).
#[derive(Debug, Clone)]
pub struct Resistor {
    info: ComponentInfo,
    /// Resistance in ohms.
    pub ohms: f64,
    pin_nets: [String; 2],
}

impl Resistor {
    /// New resistor with reference designator `refdes`.
    pub fn new(refdes: &str, ohms: f64) -> Self {
        Self {
            info: ComponentInfo {
                part_id: "generic.resistor".into(),
                refdes: refdes.to_owned(),
                pins: vec![
                    PinSpec {
                        name: "1".into(),
                        kind: PinKind::Passive,
                    },
                    PinSpec {
                        name: "2".into(),
                        kind: PinKind::Passive,
                    },
                ],
            },
            ohms,
            pin_nets: [String::new(), String::new()],
        }
    }
}

impl Component for Resistor {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let a = cx.pin_node("1")?;
        let b = cx.pin_node("2")?;
        self.pin_nets[0] = net_name(cx.circuit_mut(), a);
        self.pin_nets[1] = net_name(cx.circuit_mut(), b);
        let ohms = cx.param("resistance").unwrap_or(self.ohms);
        self.ohms = ohms;
        let name = self.info.refdes.to_ascii_lowercase();
        cx.add_device(Box::new(slabvolt_analog::devices::Resistor::new(&name, a, b, ohms)))?;
        Ok(())
    }

    fn terminal_currents(&self, view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
        if out.len() < 2 || self.ohms == 0.0 {
            return;
        }
        let v0 = view.value(&format!("v({})", self.pin_nets[0])).unwrap_or(0.0);
        let v1 = view.value(&format!("v({})", self.pin_nets[1])).unwrap_or(0.0);
        let i = (v0 - v1) / self.ohms;
        out[0] = i;
        out[1] = -i;
    }
}

fn net_name(circuit: &slabvolt_analog::Circuit, node: slabvolt_analog::Var) -> String {
    circuit
        .vars()
        .get(node)
        .map(|v| {
            v.name
                .strip_prefix("v(")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or("gnd")
                .to_owned()
        })
        .unwrap_or_else(|| "gnd".into())
}
