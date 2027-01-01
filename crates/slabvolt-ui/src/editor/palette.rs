//! Placeable parts palette catalog for the schematic editor (E2).
//!
//! Pure Rust (compiles without `gui`): loads every placeable analog and logic
//! `part.toml` plus ground and power net symbols, assigns categories and
//! reference-designator prefixes, and provides search/filter queries.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use slabvolt_circuit::ParamValue;
use slabvolt_parts::PartFile;

macro_rules! embedded_parts {
    ($($dir:literal),* $(,)?) => {
        &[$(($dir, include_str!(concat!("../../../../parts/", $dir, "/part.toml")))),*]
    };
}

/// Every placeable analog, logic and firmware `part.toml` shipped with the editor.
///
/// Firmware-bearing MCUs (`espressif.esp32-c3`) joined in P3b (0.3) with the
/// firmware-file picker (#171).
pub const PALETTE_PART_SOURCES: &[(&str, &str)] = embedded_parts![
    // Passives
    "passives/resistor",
    "passives/capacitor-mlcc",
    "passives/capacitor-tantalum",
    "passives/capacitor-electrolytic",
    "passives/inductor",
    "passives/bourns-ptv09a",
    // Diodes & LEDs
    "discretes/1n4007",
    "discretes/1n4148",
    "discretes/1n5819",
    "discretes/1n4733a",
    "discretes/bzx84c3v3",
    "discretes/bzx84c5v1",
    "discretes/ss14",
    "leds/red-0603",
    "leds/green-0603",
    "leds/blue-0603",
    "leds/white-0603",
    "leds/yellow-0603",
    "optoelectronic/photodiode-bpw34",
    // Transistors
    "discretes/2n3904",
    "discretes/2n3906",
    "discretes/bc547b",
    "discretes/bc557b",
    "discretes/p2n2222a",
    "discretes/2n7002",
    "discretes/ao3400a",
    "discretes/irlz44n",
    "discretes/bss84",
    "discretes/ao3401a",
    "discretes/npn-small-signal",
    // Logic 74HC
    "logic/sn74hc00",
    "logic/sn74hc02",
    "logic/sn74hc04",
    "logic/sn74hc08",
    "logic/sn74hc14",
    "logic/sn74hc32",
    "logic/sn74hc86",
    "logic/sn74hc595",
    // Analog & ICs
    "opamps/lm358",
    "opamps/mcp6002",
    "comparators/lm393",
    "timers/ne555",
    "regulators/ams1117",
    "regulators/ams1117-5.0",
    "regulators/tl431",
    "regulators/torex-xc6206",
    "drivers/l293d",
    "drivers/tb6612fng",
    "memory/microchip-24lc02b",
    "sensors/bosch-bme280",
    "sensors/bosch-bme280-lga",
    "sensors/ntc-10k",
    "sensors/tdk-mpu6050",
    "memory/sd-card-spi",
    "displays/sitronix-st7735",
    // Switches & Motors
    "switches/pushbutton-6mm",
    "motors/mabuchi-fa-130ra",
    "motors/towerpro-sg90",
    "motors/emax-es9051",
    "relays/omron-g5le-1-5v",
    // Bench supply
    "bench/psu",
    // Firmware MCUs (P3b, #171)
    "mcu/esp32-c3",
    "mcu/esp32-c3-supermini",
    "mcu/esp32-c3-devkitm-1",
    "mcu/esp32-devkit-v1",
    "mcu/esp32-devkitc",
];

/// Embedded SPICE subcircuit libraries named by palette parts (`model = "spice:<file>"`).
pub const PALETTE_SPICE_MODELS: &[(&str, &str)] = &[
    (
        "ams1117.lib",
        include_str!("../../../../parts/regulators/ams1117/ams1117.lib"),
    ),
    (
        "xc6206.lib",
        include_str!("../../../../parts/regulators/torex-xc6206/xc6206.lib"),
    ),
    ("ne555.lib", include_str!("../../../../parts/timers/ne555/ne555.lib")),
    ("lm358.lib", include_str!("../../../../parts/opamps/lm358/lm358.lib")),
    (
        "lm393.lib",
        include_str!("../../../../parts/comparators/lm393/lm393.lib"),
    ),
    (
        "mcp6002.lib",
        include_str!("../../../../parts/opamps/mcp6002/mcp6002.lib"),
    ),
    (
        "tl431.lib",
        include_str!("../../../../parts/regulators/tl431/tl431.lib"),
    ),
];

/// Look up an embedded SPICE library by a part's `model` string (`spice:<file>`).
pub fn spice_model(model: &str) -> Option<&'static str> {
    let file = model.strip_prefix("spice:")?;
    PALETTE_SPICE_MODELS
        .iter()
        .find(|(f, _)| *f == file)
        .map(|(_, text)| *text)
}

/// Top-level palette category for grouping placeable items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PaletteCategory {
    /// Resistors, capacitors, and potentiometers.
    Passives,
    /// Signal diodes, LEDs, and photodiodes.
    DiodesLeds,
    /// Bipolar junction transistors and MOSFETs.
    Transistors,
    /// 74HC CMOS logic gates and shift registers.
    Logic,
    /// Timers, regulators, motor drivers, memory, and sensors.
    AnalogIcs,
    /// Pushbuttons and brushed DC motors.
    SwitchesMotors,
    /// Bench power supplies, ground marks, and power rail symbols.
    PowerSymbols,
    /// Firmware-bearing MCUs (ESP32-C3).
    Microcontrollers,
}

impl PaletteCategory {
    /// All categories in display order.
    pub const ALL: &'static [PaletteCategory] = &[
        Self::Passives,
        Self::DiodesLeds,
        Self::Transistors,
        Self::Logic,
        Self::AnalogIcs,
        Self::SwitchesMotors,
        Self::Microcontrollers,
        Self::PowerSymbols,
    ];

    /// Short human-readable label for the palette UI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Passives => "Passives",
            Self::DiodesLeds => "Diodes & LEDs",
            Self::Transistors => "Transistors",
            Self::Logic => "Logic 74HC",
            Self::AnalogIcs => "Analog & ICs",
            Self::SwitchesMotors => "Switches & Motors",
            Self::PowerSymbols => "Power & Symbols",
            Self::Microcontrollers => "Microcontrollers",
        }
    }
}

/// Whether a palette entry places a library `[[component]]` or a `[[symbol]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteItemKind {
    /// A component from the embedded parts library, identified by `part.id`.
    Part(String),
    /// A ground net symbol (`kind = "ground"`).
    GroundSymbol,
    /// A power net symbol (`kind = "power"`) bound to `net`.
    PowerSymbol {
        /// Default printed label / prefix (e.g. `"PWR"`).
        ref_prefix: String,
        /// Target power net name (e.g. `"3v3"`, `"5v"`, `"vcc"`).
        net: String,
    },
}

/// One placeable item in the schematic editor palette.
#[derive(Debug, Clone, PartialEq)]
pub struct PaletteEntry {
    /// Stable unique palette identifier (matches `part.id` for library parts).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Category bucket in the palette.
    pub category: PaletteCategory,
    /// Component vs. ground/power symbol.
    pub kind: PaletteItemKind,
    /// Default reference-designator prefix (e.g. `"R"`, `"C"`, `"D"`, `"Q"`, `"U"`, `"GND"`, `"PWR"`).
    pub ref_prefix: String,
    /// Pack symbol class (`"resistor"`, `"box"`, `"ground"`, `"power"`, ...).
    pub symbol_class: String,
    /// Default parameter map seeded onto newly placed components.
    pub default_params: BTreeMap<String, ParamValue>,
    /// Lowercase search haystack (id, name, category, class, keywords).
    pub search_text: String,
}

/// Loaded palette catalog of all placeable analog & logic parts and symbols.
#[derive(Debug, Clone)]
pub struct PaletteCatalog {
    entries: Vec<PaletteEntry>,
    parts: BTreeMap<String, PartFile>,
}

impl PaletteCatalog {
    /// Build the catalog from the embedded `parts/` packs and net symbols.
    pub fn embedded() -> Self {
        let mut parts = BTreeMap::new();
        let mut entries = Vec::new();

        for &(dir, src) in PALETTE_PART_SOURCES {
            let part = slabvolt_parts::parse_part(src)
                .unwrap_or_else(|e| panic!("embedded palette part parts/{dir}/part.toml failed to parse: {e}"));
            let category = category_for_part(&part);
            let ref_prefix = ref_prefix_for_part(&part).to_owned();
            let symbol_class = part
                .symbol
                .as_ref()
                .map(|s| s.class.clone())
                .unwrap_or_else(|| "box".to_owned());
            let default_params = default_params_for_part(&part);
            let title = part.symbol.as_ref().and_then(|s| s.title.as_deref()).unwrap_or("");
            let search_text = format!(
                "{} {} {} {} {} {}",
                part.part.id,
                part.part.name,
                part.part.category,
                symbol_class,
                title,
                category.label(),
            )
            .to_lowercase();

            entries.push(PaletteEntry {
                id: part.part.id.clone(),
                name: part.part.name.clone(),
                category,
                kind: PaletteItemKind::Part(part.part.id.clone()),
                ref_prefix,
                symbol_class,
                default_params,
                search_text,
            });
            parts.insert(part.part.id.clone(), part);
        }

        // Net symbols: Ground + common Power rails
        entries.push(PaletteEntry {
            id: "symbol.ground".to_owned(),
            name: "Ground (GND)".to_owned(),
            category: PaletteCategory::PowerSymbols,
            kind: PaletteItemKind::GroundSymbol,
            ref_prefix: "GND".to_owned(),
            symbol_class: "ground".to_owned(),
            default_params: BTreeMap::new(),
            search_text: "symbol.ground ground gnd 0v reference power symbols".to_owned(),
        });

        for (id, name, net) in [
            ("symbol.power.3v3", "Power +3V3", "3v3"),
            ("symbol.power.5v", "Power +5V", "5v"),
            ("symbol.power.vcc", "Power VCC", "vcc"),
        ] {
            entries.push(PaletteEntry {
                id: id.to_owned(),
                name: name.to_owned(),
                category: PaletteCategory::PowerSymbols,
                kind: PaletteItemKind::PowerSymbol {
                    ref_prefix: "PWR".to_owned(),
                    net: net.to_owned(),
                },
                ref_prefix: "PWR".to_owned(),
                symbol_class: "power".to_owned(),
                default_params: BTreeMap::new(),
                search_text: format!("{id} {name} {net} power rail vdd supply symbols").to_lowercase(),
            });
        }

        entries.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.name.cmp(&b.name)));

        Self { entries, parts }
    }

    /// All palette entries in category and name order.
    pub fn entries(&self) -> &[PaletteEntry] {
        &self.entries
    }

    /// Look up a palette entry by its stable `id`.
    pub fn by_id(&self, id: &str) -> Option<&PaletteEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Look up the parsed `PartFile` for a library part `id`.
    pub fn part_file(&self, id: &str) -> Option<&PartFile> {
        self.parts.get(id)
    }

    /// All loaded library `PartFile`s keyed by part id.
    pub fn parts(&self) -> &BTreeMap<String, PartFile> {
        &self.parts
    }

    /// Filter entries by case-insensitive substring query and optional category.
    pub fn search(&self, query: &str, category: Option<PaletteCategory>) -> Vec<&PaletteEntry> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(str::to_lowercase)
            .filter(|t| !t.is_empty())
            .collect();
        self.entries
            .iter()
            .filter(|e| category.is_none_or(|c| e.category == c))
            .filter(|e| tokens.iter().all(|t| e.search_text.contains(t)))
            .collect()
    }
}

/// Shared process-wide embedded palette catalog.
pub fn catalog() -> &'static PaletteCatalog {
    static CATALOG: OnceLock<PaletteCatalog> = OnceLock::new();
    CATALOG.get_or_init(PaletteCatalog::embedded)
}

/// Derive the default reference-designator prefix for a library part from its
/// `[symbol] class` (per M0 design §3.4).
pub fn ref_prefix_for_part(part: &PartFile) -> &'static str {
    let class = part.symbol.as_ref().map(|s| s.class.as_str()).unwrap_or("box");
    match class {
        "resistor" => "R",
        "potentiometer" => "RV",
        "capacitor" => "C",
        "inductor" => "L",
        "diode" | "led" | "photodiode" => "D",
        "npn" | "pnp" | "nmos" | "pmos" => "Q",
        "switch" => "SW",
        "motor" => "M",
        "supply" => "PSU",
        "ground" => "GND",
        "power" => "PWR",
        _ => {
            if part.part.category.starts_with("discrete/bjt") || part.part.category.starts_with("discrete/mosfet") {
                "Q"
            } else if part.part.category == "passive/inductor" {
                "L"
            } else {
                "U"
            }
        }
    }
}

fn category_for_part(part: &PartFile) -> PaletteCategory {
    let cat = part.part.category.as_str();
    if cat.starts_with("passive/") {
        PaletteCategory::Passives
    } else if cat.starts_with("discrete/diode") || cat.starts_with("optoelectronic/") || cat.starts_with("opto/") {
        PaletteCategory::DiodesLeds
    } else if cat.starts_with("discrete/bjt") || cat.starts_with("discrete/mosfet") {
        PaletteCategory::Transistors
    } else if cat.starts_with("ic/logic") {
        PaletteCategory::Logic
    } else if cat.starts_with("electromechanical/") {
        PaletteCategory::SwitchesMotors
    } else if cat.starts_with("instrument/") {
        PaletteCategory::PowerSymbols
    } else if cat.starts_with("ic/mcu") {
        PaletteCategory::Microcontrollers
    } else {
        PaletteCategory::AnalogIcs
    }
}

fn default_params_for_part(part: &PartFile) -> BTreeMap<String, ParamValue> {
    let mut out = BTreeMap::new();
    // Prefer the first variant's value params so a freshly placed passive
    // resolves cleanly against the BOM out of the box.
    if let Some(first) = part.variants.first() {
        for (k, &v) in &first.params {
            out.insert(k.clone(), ParamValue::Number(v));
        }
    }
    // Seed any value-selecting analog defaults that were not on the first variant.
    if let Some(analog) = &part.analog {
        for key in [
            "resistance",
            "capacitance",
            "inductance",
            "voltage",
            "v_limit",
            "i_limit",
        ] {
            if !out.contains_key(key)
                && let Some(spec) = analog.params.get(key)
                && let Some(typ) = match spec {
                    slabvolt_parts::ModelParam::Value(v) => Some(*v),
                    slabvolt_parts::ModelParam::Spec(s) => s.typ,
                }
            {
                out.insert(key.to_owned(), ParamValue::Number(typ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_loads_analog_logic_and_symbols() {
        let cat = PaletteCatalog::embedded();
        assert!(
            cat.entries().len() >= 25,
            "expected >= 25 palette entries, got {}",
            cat.entries().len()
        );
        // Core analog parts
        assert!(cat.by_id("generic.resistor").is_some());
        assert!(cat.by_id("generic.capacitor-mlcc").is_some());
        assert!(cat.by_id("onsemi.1n4148").is_some());
        assert!(cat.by_id("generic.led-red-0603").is_some());
        assert!(cat.by_id("onsemi.2n3904").is_some());
        assert!(cat.by_id("onsemi.2n7002").is_some());
        assert!(cat.by_id("ti.ne555").is_some());
        // Logic 74HC parts
        assert!(cat.by_id("ti.sn74hc00n").is_some());
        assert!(cat.by_id("ti.sn74hc04n").is_some());
        assert!(cat.by_id("ti.sn74hc14n").is_some());
        assert!(cat.by_id("ti.sn74hc595n").is_some());
        // Ground & power symbols
        assert!(cat.by_id("symbol.ground").is_some());
        assert!(cat.by_id("symbol.power.3v3").is_some());
        assert!(cat.by_id("symbol.power.5v").is_some());
        // Firmware MCUs joined the palette in 0.3 (#171)
        assert!(cat.by_id("espressif.esp32-c3").is_some());
    }

    #[test]
    fn every_library_part_in_catalog_has_valid_symbol() {
        let cat = PaletteCatalog::embedded();
        assert!(!cat.parts().is_empty());
        for (id, part) in cat.parts() {
            let sym = part
                .symbol
                .as_ref()
                .unwrap_or_else(|| panic!("{id} is missing [symbol]"));
            assert!(
                sym.body[2] > sym.body[0] && sym.body[3] > sym.body[1],
                "{id} has degenerate symbol body {:?}",
                sym.body
            );
        }
    }

    #[test]
    fn ref_prefix_matches_symbol_class_spec() {
        let cat = PaletteCatalog::embedded();
        let cases = [
            ("generic.resistor", "R"),
            ("bourns.ptv09a-b103", "RV"),
            ("generic.capacitor-mlcc", "C"),
            ("onsemi.1n4148", "D"),
            ("generic.led-red-0603", "D"),
            ("onsemi.2n3904", "Q"),
            ("onsemi.2n7002", "Q"),
            ("ti.sn74hc00n", "U"),
            ("ti.ne555", "U"),
            ("generic.pushbutton", "SW"),
            ("mabuchi.fa-130ra-2270", "M"),
            ("bench.psu", "PSU"),
            ("symbol.ground", "GND"),
            ("symbol.power.3v3", "PWR"),
        ];
        for (id, expected) in cases {
            let entry = cat.by_id(id).unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(entry.ref_prefix, expected, "wrong ref_prefix for {id}");
        }
    }

    #[test]
    fn search_filters_by_query_and_category_case_insensitively() {
        let cat = PaletteCatalog::embedded();
        let logic = cat.search("74hc", None);
        assert_eq!(logic.len(), 8);
        assert!(logic.iter().all(|e| e.category == PaletteCategory::Logic));

        let passives = cat.search("", Some(PaletteCategory::Passives));
        assert!(passives.iter().any(|e| e.id == "generic.resistor"));
        assert!(passives.iter().all(|e| e.category == PaletteCategory::Passives));

        let none = cat.search("resistor", Some(PaletteCategory::Logic));
        assert!(none.is_empty());
    }

    #[test]
    fn default_params_seed_resistor_and_capacitor_values() {
        let cat = PaletteCatalog::embedded();
        let r = cat.by_id("generic.resistor").expect("resistor");
        assert!(
            r.default_params.contains_key("resistance"),
            "resistor should have default resistance"
        );
        let c = cat.by_id("generic.capacitor-mlcc").expect("capacitor");
        assert!(
            c.default_params.contains_key("capacitance"),
            "capacitor should have default capacitance"
        );
    }

    #[test]
    fn e6_starter_parts_are_placeable_with_defaults_and_spice_models() {
        let cat = PaletteCatalog::embedded();
        let expected = [
            ("ti.lm358", PaletteCategory::AnalogIcs, "U"),
            ("ti.lm393", PaletteCategory::AnalogIcs, "U"),
            ("ti.sn74hc08n", PaletteCategory::Logic, "U"),
            ("ti.sn74hc32n", PaletteCategory::Logic, "U"),
            ("ti.sn74hc02n", PaletteCategory::Logic, "U"),
            ("ti.sn74hc86n", PaletteCategory::Logic, "U"),
            ("onsemi.bss84", PaletteCategory::Transistors, "Q"),
            ("onsemi.2n3906", PaletteCategory::Transistors, "Q"),
            ("onsemi.1n5819", PaletteCategory::DiodesLeds, "D"),
            ("onsemi.1n4733a", PaletteCategory::DiodesLeds, "D"),
            ("bourns.srr1260", PaletteCategory::Passives, "L"),
        ];
        for (id, cat_exp, prefix_exp) in expected {
            let entry = cat.by_id(id).unwrap_or_else(|| panic!("missing E6 part {id}"));
            assert_eq!(entry.category, cat_exp, "category for {id}");
            assert_eq!(entry.ref_prefix, prefix_exp, "ref_prefix for {id}");
        }
        let l = cat.by_id("bourns.srr1260").expect("inductor");
        assert!(
            l.default_params.contains_key("inductance"),
            "inductor should seed default inductance"
        );
        for (id, part) in cat.parts() {
            if part.part.model.starts_with("spice:") {
                assert!(
                    spice_model(&part.part.model).is_some(),
                    "{id} uses {} which must be embedded in PALETTE_SPICE_MODELS",
                    part.part.model
                );
            }
        }
    }
}
