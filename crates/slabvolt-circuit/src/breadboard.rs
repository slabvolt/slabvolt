//! 2.54 mm solderless breadboard geometry, placement, jumper routing, and
//! physical/electrical checks (#134).
//!
//! One circuit file feeds both the schematic and the breadboard view: building
//! a [`BreadboardView`] never mutates nets, components, or the simulation.
//! The data structures here are also designed to back interactive placement and
//! wiring (#172) on the same [`CircuitFile`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use slabvolt_parts::{BreadboardPackage, BreadboardSpec, PartFile};

use crate::library::PartsIndex;
use crate::{BreadboardKind, CircuitFile, ComponentEntry, NetKind, ParamValue};

/// Standard solderless breadboard hole pitch in millimetres (0.100 in).
pub const PITCH_MM: f64 = 2.54;

/// Central DIP gutter span between row `E` and row `F` in millimetres (0.300 in).
pub const GUTTER_MM: f64 = 3.0 * PITCH_MM;

/// Stripped jumper lead immersion per end into tie-strip spring clips (mm).
const LEAD_IMMERSION_MM: f64 = 7.0;

/// Standard pre-formed solid-core breadboard jumper kit lengths (mm).
const KIT_LENGTHS_MM: &[u16] = &[2, 5, 7, 10, 12, 15, 20, 22, 25, 50, 75, 100, 125];

/// Outer board horizontal margin to column 1 / last column (mm).
const MARGIN_X_MM: f64 = 4.5;

/// Outer board vertical margin to the outermost power rail row (mm).
const MARGIN_Y_MM: f64 = 4.0;

/// Gap between power rail strip and terminal rows A or J (mm).
const RAIL_GAP_MM: f64 = 5.08;

/// Terminal row letters on a standard breadboard (`A`–`E` upper, `F`–`J` lower).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalRow {
    /// Upper strip, outermost row.
    A,
    /// Upper strip, second row.
    B,
    /// Upper strip, middle row.
    C,
    /// Upper strip, fourth row.
    D,
    /// Upper strip, gutter-side row.
    E,
    /// Lower strip, gutter-side row.
    F,
    /// Lower strip, second row.
    G,
    /// Lower strip, middle row.
    H,
    /// Lower strip, fourth row.
    I,
    /// Lower strip, outermost row.
    J,
}

impl TerminalRow {
    /// All ten terminal rows from top (`A`) to bottom (`J`).
    pub const ALL: [Self; 10] = [
        Self::A,
        Self::B,
        Self::C,
        Self::D,
        Self::E,
        Self::F,
        Self::G,
        Self::H,
        Self::I,
        Self::J,
    ];

    /// Zero-based row index (`0` for `A` .. `9` for `J`).
    #[must_use]
    pub const fn index(self) -> u8 {
        match self {
            Self::A => 0,
            Self::B => 1,
            Self::C => 2,
            Self::D => 3,
            Self::E => 4,
            Self::F => 5,
            Self::G => 6,
            Self::H => 7,
            Self::I => 8,
            Self::J => 9,
        }
    }

    /// Convert a zero-based index (`0..=9`) back to a [`TerminalRow`].
    #[must_use]
    pub const fn from_index(i: u8) -> Option<Self> {
        match i {
            0 => Some(Self::A),
            1 => Some(Self::B),
            2 => Some(Self::C),
            3 => Some(Self::D),
            4 => Some(Self::E),
            5 => Some(Self::F),
            6 => Some(Self::G),
            7 => Some(Self::H),
            8 => Some(Self::I),
            9 => Some(Self::J),
            _ => None,
        }
    }

    /// Parse an ASCII row letter (`A`–`J`, case-insensitive).
    #[must_use]
    pub const fn from_char(c: char) -> Option<Self> {
        match c.to_ascii_uppercase() {
            'A' => Some(Self::A),
            'B' => Some(Self::B),
            'C' => Some(Self::C),
            'D' => Some(Self::D),
            'E' => Some(Self::E),
            'F' => Some(Self::F),
            'G' => Some(Self::G),
            'H' => Some(Self::H),
            'I' => Some(Self::I),
            'J' => Some(Self::J),
            _ => None,
        }
    }

    /// Uppercase row letter.
    #[must_use]
    pub const fn letter(self) -> char {
        match self {
            Self::A => 'A',
            Self::B => 'B',
            Self::C => 'C',
            Self::D => 'D',
            Self::E => 'E',
            Self::F => 'F',
            Self::G => 'G',
            Self::H => 'H',
            Self::I => 'I',
            Self::J => 'J',
        }
    }

    /// True for rows `A`–`E` above the central gutter.
    #[must_use]
    pub const fn is_upper(self) -> bool {
        self.index() < 5
    }

    /// Vertical offset in 2.54 mm pitch units from row `A`, accounting for
    /// the 3-pitch (7.62 mm) central gutter between `E` and `F`.
    #[must_use]
    pub const fn pitch_y(self) -> i16 {
        let idx = self.index() as i16;
        if idx < 5 { idx } else { idx + 2 }
    }

    /// Inverse of [`Self::pitch_y`]: returns `None` for coordinates inside the
    /// central gutter (`pitch_y == 5 || pitch_y == 6`) or outside `A`–`J`.
    #[must_use]
    pub const fn from_pitch_y(py: i16) -> Option<Self> {
        match py {
            0..=4 => Self::from_index(py as u8),
            7..=11 => Self::from_index((py - 2) as u8),
            _ => None,
        }
    }
}

/// Which long edge a power rail sits along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RailSide {
    /// Top power rail pair (`T+`, `T-`).
    Top,
    /// Bottom power rail pair (`B+`, `B-`).
    Bottom,
}

/// Power rail polarity marking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RailPolarity {
    /// Red `+` supply rail.
    Plus,
    /// Blue/black `-` ground/return rail.
    Minus,
}

/// A unique hole coordinate on a breadboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HoleId {
    /// Main terminal area hole (`A1`..`J63` or `J30`).
    Terminal {
        /// 1-based column number.
        col: u8,
        /// Terminal row `A`–`J`.
        row: TerminalRow,
    },
    /// Power bus rail hole (`T+1`, `T-1`, `B+1`, `B-1`, ...).
    Rail {
        /// Top or bottom rail strip.
        side: RailSide,
        /// `+` or `-` bus.
        polarity: RailPolarity,
        /// 1-based hole index along the rail.
        index: u8,
    },
}

impl HoleId {
    /// Parse a coordinate string (for example `"E12"` or `"T+4"`) for `kind`.
    #[must_use]
    pub fn parse(s: &str, kind: BreadboardKind) -> Option<Self> {
        let trimmed = s.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() < 2 {
            return None;
        }
        let first = bytes[0].to_ascii_uppercase();
        if bytes.len() >= 3 && matches!(first, b'T' | b'B') && matches!(bytes[1], b'+' | b'-') {
            let side = if first == b'T' { RailSide::Top } else { RailSide::Bottom };
            let polarity = if bytes[1] == b'+' {
                RailPolarity::Plus
            } else {
                RailPolarity::Minus
            };
            let index: u8 = trimmed[2..].parse().ok()?;
            return (1..=kind.rail_holes())
                .contains(&index)
                .then_some(Self::Rail { side, polarity, index });
        }
        let row = TerminalRow::from_char(first as char)?;
        let col: u8 = trimmed[1..].parse().ok()?;
        (1..=kind.columns())
            .contains(&col)
            .then_some(Self::Terminal { col, row })
    }

    /// The electrically tied internal strip this hole belongs to.
    #[must_use]
    pub const fn strip(self) -> StripId {
        match self {
            Self::Terminal { col, row } => StripId::Terminal {
                col,
                upper: row.is_upper(),
            },
            Self::Rail { side, polarity, .. } => StripId::Rail { side, polarity },
        }
    }
}

impl fmt::Display for HoleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Terminal { col, row } => write!(f, "{}{col}", row.letter()),
            Self::Rail { side, polarity, index } => {
                let s = match side {
                    RailSide::Top => 'T',
                    RailSide::Bottom => 'B',
                };
                let p = match polarity {
                    RailPolarity::Plus => '+',
                    RailPolarity::Minus => '-',
                };
                write!(f, "{s}{p}{index}")
            }
        }
    }
}

/// An electrically tied spring-clip strip inside the breadboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StripId {
    /// Five-hole terminal tie strip (`A..=E` when `upper`, else `F..=J`).
    Terminal {
        /// 1-based column number.
        col: u8,
        /// True for rows `A`–`E`, false for `F`–`J`.
        upper: bool,
    },
    /// Continuous power bus rail along one edge.
    Rail {
        /// Top or bottom rail.
        side: RailSide,
        /// `+` or `-` rail.
        polarity: RailPolarity,
    },
}

impl fmt::Display for StripId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Terminal { col, upper } => {
                if upper {
                    write!(f, "A{col}-E{col}")
                } else {
                    write!(f, "F{col}-J{col}")
                }
            }
            Self::Rail { side, polarity } => {
                let s = match side {
                    RailSide::Top => "Top",
                    RailSide::Bottom => "Bottom",
                };
                let p = match polarity {
                    RailPolarity::Plus => "+",
                    RailPolarity::Minus => "-",
                };
                write!(f, "{s} {p} rail")
            }
        }
    }
}

/// True 2.54 mm physical geometry of a standard solderless breadboard.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardGeometry {
    /// Board type (830-point or 400-point).
    pub kind: BreadboardKind,
    /// Total board width in millimetres.
    pub width_mm: f64,
    /// Total board height in millimetres.
    pub height_mm: f64,
    /// Y coordinate of the top rail `-` row (mm).
    pub top_minus_y: f64,
    /// Y coordinate of the top rail `+` row (mm).
    pub top_plus_y: f64,
    /// Y coordinate of row `A` (mm).
    pub row_a_y: f64,
    /// Y coordinate of the central gutter centreline (mm).
    pub gutter_center_y: f64,
    /// Y coordinate of the bottom rail `+` row (mm).
    pub bottom_plus_y: f64,
    /// Y coordinate of the bottom rail `-` row (mm).
    pub bottom_minus_y: f64,
}

impl BoardGeometry {
    /// Build true 2.54 mm geometry for `kind`.
    #[must_use]
    pub fn new(kind: BreadboardKind) -> Self {
        let cols = f64::from(kind.columns());
        let width_mm = 2.0 * MARGIN_X_MM + (cols - 1.0) * PITCH_MM;
        let top_minus_y = MARGIN_Y_MM;
        let top_plus_y = top_minus_y + PITCH_MM;
        let row_a_y = top_plus_y + RAIL_GAP_MM;
        let row_e_y = row_a_y + 4.0 * PITCH_MM;
        let row_f_y = row_e_y + GUTTER_MM;
        let gutter_center_y = 0.5 * (row_e_y + row_f_y);
        let row_j_y = row_f_y + 4.0 * PITCH_MM;
        let bottom_plus_y = row_j_y + RAIL_GAP_MM;
        let bottom_minus_y = bottom_plus_y + PITCH_MM;
        let height_mm = bottom_minus_y + MARGIN_Y_MM;
        Self {
            kind,
            width_mm,
            height_mm,
            top_minus_y,
            top_plus_y,
            row_a_y,
            gutter_center_y,
            bottom_plus_y,
            bottom_minus_y,
        }
    }

    /// Physical `[x_mm, y_mm]` centre of `hole` at true 2.54 mm pitch.
    #[must_use]
    pub fn hole_pos_mm(&self, hole: HoleId) -> [f64; 2] {
        match hole {
            HoleId::Terminal { col, row } => {
                let x = MARGIN_X_MM + f64::from(col.saturating_sub(1)) * PITCH_MM;
                let y = self.row_a_y + f64::from(row.pitch_y()) * PITCH_MM;
                [x, y]
            }
            HoleId::Rail { side, polarity, index } => {
                // Standard MB-102 rail: 5-hole groups separated by one blank
                // pitch, starting at column 2 (x offset 1.5 pitches from col 1).
                let idx0 = index.saturating_sub(1);
                let group = idx0 / 5;
                let in_group = idx0 % 5;
                let pitch_x = f64::from(group * 6 + in_group) + 1.5;
                let x = MARGIN_X_MM + pitch_x * PITCH_MM;
                let y = match (side, polarity) {
                    (RailSide::Top, RailPolarity::Minus) => self.top_minus_y,
                    (RailSide::Top, RailPolarity::Plus) => self.top_plus_y,
                    (RailSide::Bottom, RailPolarity::Plus) => self.bottom_plus_y,
                    (RailSide::Bottom, RailPolarity::Minus) => self.bottom_minus_y,
                };
                [x, y]
            }
        }
    }

    /// Enumerate every physical hole on this board (830 or 400).
    #[must_use]
    pub fn all_holes(&self) -> Vec<HoleId> {
        let mut out =
            Vec::with_capacity(usize::from(self.kind.columns()) * 10 + usize::from(self.kind.rail_holes()) * 4);
        for side in [RailSide::Top, RailSide::Bottom] {
            for polarity in [RailPolarity::Minus, RailPolarity::Plus] {
                for index in 1..=self.kind.rail_holes() {
                    out.push(HoleId::Rail { side, polarity, index });
                }
            }
        }
        for col in 1..=self.kind.columns() {
            for row in TerminalRow::ALL {
                out.push(HoleId::Terminal { col, row });
            }
        }
        out
    }

    /// Find the closest hole within half a pitch (`<= 1.27 mm`) of `(x_mm, y_mm)`.
    #[must_use]
    pub fn nearest_hole_mm(&self, x_mm: f64, y_mm: f64) -> Option<HoleId> {
        let max_d2 = (0.5 * PITCH_MM) * (0.5 * PITCH_MM);
        let mut best: Option<(HoleId, f64)> = None;
        for hole in self.all_holes() {
            let [hx, hy] = self.hole_pos_mm(hole);
            let d2 = (hx - x_mm).powi(2) + (hy - y_mm).powi(2);
            if d2 <= max_d2 && best.is_none_or(|(_, bd2)| d2 < bd2) {
                best = Some((hole, d2));
            }
        }
        best.map(|(h, _)| h)
    }
}

/// Wire insulation colour for breadboard jumpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JumperColor {
    /// Positive supply rail.
    Red,
    /// Ground / return rail.
    Black,
    /// Signal wire (brand orange).
    Orange,
    /// Signal wire.
    Yellow,
    /// Signal wire.
    Green,
    /// Signal wire.
    Blue,
    /// Signal wire.
    White,
    /// Signal wire.
    Purple,
    /// Signal wire.
    Gray,
}

impl JumperColor {
    /// Parse a colour name (case-insensitive).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "red" => Some(Self::Red),
            "black" => Some(Self::Black),
            "orange" => Some(Self::Orange),
            "yellow" => Some(Self::Yellow),
            "green" => Some(Self::Green),
            "blue" => Some(Self::Blue),
            "white" => Some(Self::White),
            "purple" | "violet" => Some(Self::Purple),
            "gray" | "grey" => Some(Self::Gray),
            _ => None,
        }
    }

    /// Canonical lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Black => "black",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::White => "white",
            Self::Purple => "purple",
            Self::Gray => "gray",
        }
    }

    /// Default jumper colour for a schematic net kind and signal index.
    #[must_use]
    pub const fn for_net(kind: NetKind, signal_idx: usize) -> Self {
        match kind {
            NetKind::Power => Self::Red,
            NetKind::Ground => Self::Black,
            NetKind::Signal => match signal_idx % 6 {
                0 => Self::Orange,
                1 => Self::Yellow,
                2 => Self::Green,
                3 => Self::Blue,
                4 => Self::Purple,
                _ => Self::White,
            },
        }
    }
}

/// One placed component pin in a breadboard hole.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedPin {
    /// Pin name or number (matching `[[pin]]`).
    pub pin: String,
    /// Breadboard hole occupied by this pin.
    pub hole: HoleId,
    /// Physical `[x_mm, y_mm]` hole coordinate.
    pub pos_mm: [f64; 2],
    /// Schematic net name connected to this pin (if any).
    pub net: Option<String>,
}

/// One component placed on the breadboard (or docked off-board for bench gear).
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedComponent {
    /// Reference designator (for example `"U1"`, `"R1"`).
    pub reference: String,
    /// Library part id.
    pub part_id: String,
    /// Human display name.
    pub name: String,
    /// Physical package style.
    pub style: BreadboardPackage,
    /// Anchor hole.
    pub anchor: HoleId,
    /// Clockwise rotation in 90° steps.
    pub rot: u16,
    /// Physical body outline `[x_min, y_min, x_max, y_max]` in mm.
    pub body_rect_mm: [f64; 4],
    /// True for off-board bench gear wired via leads.
    pub off_board: bool,
    /// Placed pins with their hole coordinates and schematic nets.
    pub pins: Vec<PlacedPin>,
    /// Compact value label (for example `"330 Ω"`) when known.
    pub value_label: Option<String>,
    /// LED peak wavelength in metres, when the part is an LED.
    pub wavelength_m: Option<f64>,
}

/// Why a component could not be placed on the breadboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnplacedReason {
    /// `part.toml` has no `[breadboard]` physical footprint yet.
    MissingBreadboardData,
    /// The part has breadboard dimensions, but this circuit did not place it.
    NotPlacedOnBoard,
    /// The part id is not present in the loaded parts library.
    UnknownPart,
}

/// A component present in the schematic that is unplaced on the breadboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnplacedComponent {
    /// Reference designator.
    pub reference: String,
    /// Library part id.
    pub part_id: String,
    /// Human name (falls back to part id if unknown).
    pub name: String,
    /// Why it is unplaced.
    pub reason: UnplacedReason,
}

/// One routed hole-to-hole breadboard jumper wire.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutedJumper {
    /// Zero-based index in the jumper list.
    pub index: usize,
    /// Starting hole.
    pub from: HoleId,
    /// Ending hole.
    pub to: HoleId,
    /// Insulation colour.
    pub color: JumperColor,
    /// Schematic net name (explicit or inferred from connected strips).
    pub net: Option<String>,
    /// Optional note.
    pub note: Option<String>,
    /// Orthogonal polyline in mm from `from` to `to`.
    pub path_mm: Vec<[f64; 2]>,
    /// Total wire length in mm (routed span + stripped lead immersion).
    pub length_mm: f64,
    /// Nearest standard breadboard jumper kit length bucket (mm).
    pub kit_length_mm: u16,
}

/// Severity of a physical or electrical breadboard finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingSeverity {
    /// Hard physical/electrical fault (rail short, shorted row, collision, overhang).
    Error,
    /// Advisory issue (unplaced part, missing jumper, unconnected power rail).
    Warning,
}

/// Category of a breadboard check finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingKind {
    /// Two different power rails (or power and ground) are shorted together.
    RailShort,
    /// Two pins from different schematic nets share a tied strip / jumper network.
    StripNetConflict,
    /// Two component pins or jumper ends occupy the exact same hole.
    DuplicateHole,
    /// A component pin or body extends outside the board boundaries.
    OutOfBounds,
    /// A flexible-lead component exceeds its allowed pin span.
    LeadSpanViolation,
    /// Two physical component bodies overlap on the board.
    BodyCollision,
    /// A power rail has loads connected without a supply feeding it.
    UnconnectedPowerRail,
    /// A schematic component has no breadboard placement.
    UnplacedPart,
    /// Pins on the same schematic net are not electrically connected on the board.
    MissingConnection,
}

/// One physical or electrical diagnostic on the breadboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreadboardFinding {
    /// Error or warning.
    pub severity: FindingSeverity,
    /// Finding category.
    pub kind: FindingKind,
    /// Clear human-readable description naming the refs / holes.
    pub message: String,
    /// Affected breadboard holes (highlighted on the board).
    pub holes: Vec<HoleId>,
    /// Affected component reference designators.
    pub refs: Vec<String>,
    /// Affected jumper index, if any.
    pub jumper: Option<usize>,
}

/// Aggregated BOM line for breadboard jumper wires (W1 jumper defaults).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumperBomLine {
    /// Wire insulation colour.
    pub color: JumperColor,
    /// Standard jumper kit length (mm).
    pub kit_length_mm: u16,
    /// Number of jumpers of this colour and length.
    pub quantity: u32,
}

/// Complete, read-only breadboard representation of a [`CircuitFile`].
#[derive(Debug, Clone, PartialEq)]
pub struct BreadboardView {
    /// Active board type.
    pub kind: BreadboardKind,
    /// True 2.54 mm board geometry.
    pub geometry: BoardGeometry,
    /// Placed components (and docked off-board bench gear).
    pub placed: Vec<PlacedComponent>,
    /// Unplaced components (never silently guessed).
    pub unplaced: Vec<UnplacedComponent>,
    /// Routed hole-to-hole jumpers.
    pub jumpers: Vec<RoutedJumper>,
    /// Physical and electrical check findings.
    pub findings: Vec<BreadboardFinding>,
    /// Schematic net names attached to each active strip.
    pub strip_nets: BTreeMap<StripId, Vec<String>>,
    /// Summarized jumper wire lines for the BOM.
    pub jumper_bom: Vec<JumperBomLine>,
    /// True when placements were synthesized as a non-mutating preview because
    /// the circuit file has no explicit `[breadboard]` section yet.
    pub is_preview_layout: bool,
}

impl BreadboardView {
    /// Count of `Error` and `Warning` findings.
    #[must_use]
    pub fn finding_counts(&self) -> (usize, usize) {
        let mut errs = 0;
        let mut warns = 0;
        for f in &self.findings {
            match f.severity {
                FindingSeverity::Error => errs += 1,
                FindingSeverity::Warning => warns += 1,
            }
        }
        (errs, warns)
    }

    /// Look up the schematic net name on `strip` when unambiguous.
    #[must_use]
    pub fn net_on_strip(&self, strip: StripId) -> Option<&str> {
        let nets = self.strip_nets.get(&strip)?;
        (nets.len() == 1).then(|| nets[0].as_str())
    }
}

/// Build the breadboard view for `file` against `lib` without mutating `file`.
#[must_use]
pub fn build_breadboard(file: &CircuitFile, lib: &PartsIndex) -> BreadboardView {
    let kind = file.breadboard.as_ref().map_or(BreadboardKind::Board830, |b| b.board);
    let geometry = BoardGeometry::new(kind);

    let pin_nets = build_pin_net_map(file);
    let net_kinds: BTreeMap<String, NetKind> = file
        .nets
        .iter()
        .map(|n| (n.name().to_ascii_lowercase(), n.kind))
        .collect();

    let has_explicit = file.breadboard.is_some() || file.components.iter().any(|c| c.breadboard.is_some());

    let mut placed = Vec::new();
    let mut unplaced = Vec::new();
    let mut findings = Vec::new();
    let mut raw_jumpers: Vec<RawJumper> = Vec::new();

    if has_explicit {
        for c in &file.components {
            place_explicit_component(c, lib, &geometry, &pin_nets, &mut placed, &mut unplaced, &mut findings);
        }
        if let Some(bb) = &file.breadboard {
            for (idx, j) in bb.jumpers.iter().enumerate() {
                if let (Some(from), Some(to)) = (
                    HoleId::parse(j.from.get_ref(), kind),
                    HoleId::parse(j.to.get_ref(), kind),
                ) {
                    let net_kind = j
                        .net
                        .as_deref()
                        .and_then(|n| net_kinds.get(&n.to_ascii_lowercase()).copied())
                        .unwrap_or(NetKind::Signal);
                    let color = j
                        .color
                        .as_deref()
                        .and_then(JumperColor::parse)
                        .unwrap_or_else(|| JumperColor::for_net(net_kind, idx));
                    raw_jumpers.push(RawJumper {
                        from,
                        to,
                        color,
                        net: j.net.clone(),
                        note: j.note.clone(),
                    });
                }
            }
        }
    } else {
        auto_preview_layout(
            file,
            lib,
            &geometry,
            &pin_nets,
            &net_kinds,
            &mut placed,
            &mut unplaced,
            &mut raw_jumpers,
        );
    }

    for u in &unplaced {
        let msg = match u.reason {
            UnplacedReason::MissingBreadboardData => format!(
                "{} ({}) has no [breadboard] dimensions in part.toml; left unplaced",
                u.reference, u.part_id
            ),
            UnplacedReason::NotPlacedOnBoard => format!(
                "{} ({}) has no [component.breadboard] placement on this board",
                u.reference, u.part_id
            ),
            UnplacedReason::UnknownPart => format!(
                "{} ({}) is not in the loaded parts library; left unplaced",
                u.reference, u.part_id
            ),
        };
        findings.push(BreadboardFinding {
            severity: FindingSeverity::Warning,
            kind: FindingKind::UnplacedPart,
            message: msg,
            holes: Vec::new(),
            refs: vec![u.reference.clone()],
            jumper: None,
        });
    }

    let jumpers = route_jumpers(&geometry, &placed, &raw_jumpers);
    let strip_nets = run_breadboard_checks(file, lib, &geometry, &placed, &jumpers, &net_kinds, &mut findings);
    let jumper_bom = summarize_jumper_bom(&jumpers);

    BreadboardView {
        kind,
        geometry,
        placed,
        unplaced,
        jumpers,
        findings,
        strip_nets,
        jumper_bom,
        is_preview_layout: !has_explicit,
    }
}

struct RawJumper {
    from: HoleId,
    to: HoleId,
    color: JumperColor,
    net: Option<String>,
    note: Option<String>,
}

fn build_pin_net_map(file: &CircuitFile) -> BTreeMap<(String, String), String> {
    let mut map = BTreeMap::new();
    for net in &file.nets {
        for pin_ref in net.pins() {
            if let Some((r, p)) = pin_ref.split_once('.') {
                map.insert((r.to_ascii_lowercase(), p.to_ascii_lowercase()), net.name().to_owned());
            }
        }
    }
    map
}

fn lookup_pin_net(
    pin_nets: &BTreeMap<(String, String), String>,
    refdes: &str,
    pin_name: &str,
    part: &PartFile,
) -> Option<String> {
    let r = refdes.to_ascii_lowercase();
    if let Some(n) = pin_nets.get(&(r.clone(), pin_name.to_ascii_lowercase())) {
        return Some(n.clone());
    }
    for p in &part.pins {
        if p.name.eq_ignore_ascii_case(pin_name)
            && let Some(n) = pin_nets.get(&(r.clone(), p.number.to_ascii_lowercase()))
        {
            return Some(n.clone());
        }
        if p.number.eq_ignore_ascii_case(pin_name)
            && let Some(n) = pin_nets.get(&(r.clone(), p.name.to_ascii_lowercase()))
        {
            return Some(n.clone());
        }
    }
    None
}

fn format_value_label(c: &ComponentEntry) -> Option<String> {
    if let Some(ParamValue::Number(r)) = c.params.get("resistance") {
        if *r >= 1e6 {
            return Some(format!("{:.1} MΩ", r / 1e6));
        } else if *r >= 1e3 {
            let k = r / 1e3;
            return if (k - k.round()).abs() < 1e-6 {
                Some(format!("{} kΩ", k.round() as i64))
            } else {
                Some(format!("{k:.1} kΩ"))
            };
        } else {
            return Some(format!("{} Ω", r.round() as i64));
        }
    }
    if let Some(ParamValue::Number(cap)) = c.params.get("capacitance") {
        if *cap >= 1e-6 {
            return Some(format!("{:.1} µF", cap * 1e6));
        } else if *cap >= 1e-9 {
            return Some(format!("{:.0} nF", cap * 1e9));
        } else {
            return Some(format!("{:.0} pF", cap * 1e12));
        }
    }
    if let Some(ParamValue::Number(v)) = c.params.get("volts") {
        return Some(format!("{v:.2} V"));
    }
    None
}

fn led_wavelength(part: &PartFile) -> Option<f64> {
    let analog = part.analog.as_ref()?;
    if analog.kind != "led" {
        return None;
    }
    analog.params.get("wavelength").and_then(|p| p.spec().typical())
}

fn rotate_offset([dx, dy]: [i16; 2], rot: u16) -> [i16; 2] {
    match rot % 360 {
        90 => [-dy, dx],
        180 => [-dx, -dy],
        270 => [dy, -dx],
        _ => [dx, dy],
    }
}

fn offset_terminal_hole(anchor: HoleId, offset: [i16; 2], kind: BreadboardKind) -> Option<HoleId> {
    let HoleId::Terminal { col, row } = anchor else {
        return None;
    };
    let next_col = i16::from(col) + offset[0];
    let next_py = row.pitch_y() + offset[1];
    let max_col = i16::from(kind.columns());
    if !(1..=max_col).contains(&next_col) {
        return None;
    }
    let next_row = TerminalRow::from_pitch_y(next_py)?;
    Some(HoleId::Terminal {
        col: next_col as u8,
        row: next_row,
    })
}

fn compute_body_rect(
    geometry: &BoardGeometry,
    spec: &BreadboardSpec,
    pins: &[PlacedPin],
    anchor: HoleId,
    rot: u16,
) -> [f64; 4] {
    let [mut bw, mut bh] = spec.body_mm;
    if matches!(rot % 360, 90 | 270) {
        std::mem::swap(&mut bw, &mut bh);
    }
    if spec.off_board {
        return [-bw - 6.0, 4.0, -6.0, 4.0 + bh];
    }
    let (cx, cy) = if pins.is_empty() {
        let p = geometry.hole_pos_mm(anchor);
        (p[0], p[1])
    } else {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for pin in pins {
            min_x = min_x.min(pin.pos_mm[0]);
            max_x = max_x.max(pin.pos_mm[0]);
            min_y = min_y.min(pin.pos_mm[1]);
            max_y = max_y.max(pin.pos_mm[1]);
        }
        (0.5 * (min_x + max_x), 0.5 * (min_y + max_y))
    };
    [cx - 0.5 * bw, cy - 0.5 * bh, cx + 0.5 * bw, cy + 0.5 * bh]
}

fn place_explicit_component(
    c: &ComponentEntry,
    lib: &PartsIndex,
    geometry: &BoardGeometry,
    pin_nets: &BTreeMap<(String, String), String>,
    placed: &mut Vec<PlacedComponent>,
    unplaced: &mut Vec<UnplacedComponent>,
    findings: &mut Vec<BreadboardFinding>,
) {
    let Some(part) = lib.get(c.part_id()) else {
        unplaced.push(UnplacedComponent {
            reference: c.reference().to_owned(),
            part_id: c.part_id().to_owned(),
            name: c.part_id().to_owned(),
            reason: UnplacedReason::UnknownPart,
        });
        return;
    };
    let Some(spec) = &part.breadboard else {
        unplaced.push(UnplacedComponent {
            reference: c.reference().to_owned(),
            part_id: c.part_id().to_owned(),
            name: part.part.name.clone(),
            reason: UnplacedReason::MissingBreadboardData,
        });
        return;
    };
    let Some(cbb) = &c.breadboard else {
        unplaced.push(UnplacedComponent {
            reference: c.reference().to_owned(),
            part_id: c.part_id().to_owned(),
            name: part.part.name.clone(),
            reason: UnplacedReason::NotPlacedOnBoard,
        });
        return;
    };
    let Some(anchor) = HoleId::parse(cbb.hole.get_ref(), geometry.kind) else {
        findings.push(BreadboardFinding {
            severity: FindingSeverity::Error,
            kind: FindingKind::OutOfBounds,
            message: format!(
                "{}: anchor hole '{}' is outside {}",
                c.reference(),
                cbb.hole.get_ref(),
                geometry.kind.as_str()
            ),
            holes: Vec::new(),
            refs: vec![c.reference().to_owned()],
            jumper: None,
        });
        return;
    };

    let mut pins = Vec::new();
    for bp in &spec.pins {
        let hole_opt = if let Some(explicit) = cbb.pin_holes.get(&bp.pin) {
            HoleId::parse(explicit, geometry.kind)
        } else if spec.off_board {
            None
        } else {
            let off = rotate_offset(bp.at, cbb.rot);
            offset_terminal_hole(anchor, off, geometry.kind)
        };
        let Some(hole) = hole_opt else {
            if !spec.off_board || cbb.pin_holes.contains_key(&bp.pin) {
                findings.push(BreadboardFinding {
                    severity: FindingSeverity::Error,
                    kind: FindingKind::OutOfBounds,
                    message: format!(
                        "{}.{}: pin falls outside valid breadboard holes (or inside the central gutter)",
                        c.reference(),
                        bp.pin
                    ),
                    holes: vec![anchor],
                    refs: vec![c.reference().to_owned()],
                    jumper: None,
                });
            }
            continue;
        };
        let net = lookup_pin_net(pin_nets, c.reference(), &bp.pin, part);
        pins.push(PlacedPin {
            pin: bp.pin.clone(),
            hole,
            pos_mm: geometry.hole_pos_mm(hole),
            net,
        });
    }

    if let Some([min_span, max_span]) = spec.flex_span
        && pins.len() == 2
    {
        let dx = pins[1].pos_mm[0] - pins[0].pos_mm[0];
        let dy = pins[1].pos_mm[1] - pins[0].pos_mm[1];
        let dist_pitches = (dx * dx + dy * dy).sqrt() / PITCH_MM;
        if dist_pitches + 0.05 < f64::from(min_span) || dist_pitches - 0.05 > f64::from(max_span) {
            findings.push(BreadboardFinding {
                severity: FindingSeverity::Error,
                kind: FindingKind::LeadSpanViolation,
                message: format!(
                    "{}: lead span {:.1} holes is outside allowed {}..={} holes",
                    c.reference(),
                    dist_pitches,
                    min_span,
                    max_span
                ),
                holes: vec![pins[0].hole, pins[1].hole],
                refs: vec![c.reference().to_owned()],
                jumper: None,
            });
        }
    }

    let body_rect_mm = compute_body_rect(geometry, spec, &pins, anchor, cbb.rot);
    if !spec.off_board
        && (body_rect_mm[0] < 0.0
            || body_rect_mm[1] < 0.0
            || body_rect_mm[2] > geometry.width_mm
            || body_rect_mm[3] > geometry.height_mm)
    {
        findings.push(BreadboardFinding {
            severity: FindingSeverity::Error,
            kind: FindingKind::OutOfBounds,
            message: format!("{}: physical body overhangs the breadboard edge", c.reference()),
            holes: pins.iter().map(|p| p.hole).collect(),
            refs: vec![c.reference().to_owned()],
            jumper: None,
        });
    }

    placed.push(PlacedComponent {
        reference: c.reference().to_owned(),
        part_id: c.part_id().to_owned(),
        name: part.part.name.clone(),
        style: spec.style,
        anchor,
        rot: cbb.rot,
        body_rect_mm,
        off_board: spec.off_board,
        pins,
        value_label: format_value_label(c),
        wavelength_m: led_wavelength(part),
    });
}

#[allow(clippy::too_many_arguments)]
fn auto_preview_layout(
    file: &CircuitFile,
    lib: &PartsIndex,
    geometry: &BoardGeometry,
    pin_nets: &BTreeMap<(String, String), String>,
    net_kinds: &BTreeMap<String, NetKind>,
    placed: &mut Vec<PlacedComponent>,
    unplaced: &mut Vec<UnplacedComponent>,
    raw_jumpers: &mut Vec<RawJumper>,
) {
    let mut cursor_col: u8 = 6;
    let mut rail_plus_idx: u8 = 1;
    let mut rail_minus_idx: u8 = 1;

    for c in &file.components {
        let Some(part) = lib.get(c.part_id()) else {
            unplaced.push(UnplacedComponent {
                reference: c.reference().to_owned(),
                part_id: c.part_id().to_owned(),
                name: c.part_id().to_owned(),
                reason: UnplacedReason::UnknownPart,
            });
            continue;
        };
        let Some(spec) = &part.breadboard else {
            unplaced.push(UnplacedComponent {
                reference: c.reference().to_owned(),
                part_id: c.part_id().to_owned(),
                name: part.part.name.clone(),
                reason: UnplacedReason::MissingBreadboardData,
            });
            continue;
        };

        if spec.off_board {
            let mut pins = Vec::new();
            let mut anchor = HoleId::Rail {
                side: RailSide::Top,
                polarity: RailPolarity::Plus,
                index: rail_plus_idx,
            };
            for bp in &spec.pins {
                let net = lookup_pin_net(pin_nets, c.reference(), &bp.pin, part);
                let is_ground = net
                    .as_deref()
                    .and_then(|n| net_kinds.get(&n.to_ascii_lowercase()))
                    .is_some_and(|k| *k == NetKind::Ground)
                    || bp.pin == "-";
                let hole = if is_ground {
                    let h = HoleId::Rail {
                        side: RailSide::Top,
                        polarity: RailPolarity::Minus,
                        index: rail_minus_idx,
                    };
                    rail_minus_idx = (rail_minus_idx + 1).min(geometry.kind.rail_holes());
                    h
                } else {
                    let h = HoleId::Rail {
                        side: RailSide::Top,
                        polarity: RailPolarity::Plus,
                        index: rail_plus_idx,
                    };
                    rail_plus_idx = (rail_plus_idx + 1).min(geometry.kind.rail_holes());
                    anchor = h;
                    h
                };
                pins.push(PlacedPin {
                    pin: bp.pin.clone(),
                    hole,
                    pos_mm: geometry.hole_pos_mm(hole),
                    net,
                });
            }
            let body_rect_mm = compute_body_rect(geometry, spec, &pins, anchor, 0);
            placed.push(PlacedComponent {
                reference: c.reference().to_owned(),
                part_id: c.part_id().to_owned(),
                name: part.part.name.clone(),
                style: spec.style,
                anchor,
                rot: 0,
                body_rect_mm,
                off_board: true,
                pins,
                value_label: format_value_label(c),
                wavelength_m: led_wavelength(part),
            });
            continue;
        }

        let min_dx = spec.pins.iter().map(|p| p.at[0]).min().unwrap_or(0);
        let max_dx = spec.pins.iter().map(|p| p.at[0]).max().unwrap_or(0);
        let span_cols = (max_dx - min_dx).max(1) as u8;
        if cursor_col.saturating_add(span_cols) > geometry.kind.columns().saturating_sub(2) {
            unplaced.push(UnplacedComponent {
                reference: c.reference().to_owned(),
                part_id: c.part_id().to_owned(),
                name: part.part.name.clone(),
                reason: UnplacedReason::NotPlacedOnBoard,
            });
            continue;
        }

        let anchor_row = if spec.spans_gutter {
            TerminalRow::E
        } else {
            TerminalRow::G
        };
        let anchor_col = (i16::from(cursor_col) - min_dx).clamp(1, i16::from(geometry.kind.columns())) as u8;
        let anchor = HoleId::Terminal {
            col: anchor_col,
            row: anchor_row,
        };

        let mut pins = Vec::new();
        for bp in &spec.pins {
            if let Some(hole) = offset_terminal_hole(anchor, bp.at, geometry.kind) {
                let net = lookup_pin_net(pin_nets, c.reference(), &bp.pin, part);
                pins.push(PlacedPin {
                    pin: bp.pin.clone(),
                    hole,
                    pos_mm: geometry.hole_pos_mm(hole),
                    net,
                });
            }
        }
        let body_rect_mm = compute_body_rect(geometry, spec, &pins, anchor, 0);
        placed.push(PlacedComponent {
            reference: c.reference().to_owned(),
            part_id: c.part_id().to_owned(),
            name: part.part.name.clone(),
            style: spec.style,
            anchor,
            rot: 0,
            body_rect_mm,
            off_board: false,
            pins,
            value_label: format_value_label(c),
            wavelength_m: led_wavelength(part),
        });
        cursor_col = cursor_col.saturating_add(span_cols + 4);
    }

    let mut occupied: BTreeSet<HoleId> = placed.iter().flat_map(|c| c.pins.iter().map(|p| p.hole)).collect();
    let mut signal_idx = 0usize;

    for net in &file.nets {
        let net_name = net.name();
        let mut net_holes: Vec<HoleId> = Vec::new();
        for comp in placed.iter() {
            for pin in &comp.pins {
                if pin.net.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(net_name)) {
                    net_holes.push(pin.hole);
                }
            }
        }
        if net_holes.len() < 2 {
            continue;
        }
        let color = JumperColor::for_net(net.kind, signal_idx);
        if net.kind == NetKind::Signal {
            signal_idx += 1;
        }
        let mut seen_strips: Vec<StripId> = Vec::new();
        for h in &net_holes {
            let s = h.strip();
            if !seen_strips.contains(&s) {
                seen_strips.push(s);
            }
        }
        for pair in seen_strips.windows(2) {
            if let (Some(a), Some(b)) = (
                pick_free_hole_in_strip(pair[0], geometry.kind, &occupied),
                pick_free_hole_in_strip(pair[1], geometry.kind, &occupied),
            ) {
                occupied.insert(a);
                occupied.insert(b);
                raw_jumpers.push(RawJumper {
                    from: a,
                    to: b,
                    color,
                    net: Some(net_name.to_owned()),
                    note: None,
                });
            }
        }
    }
}

fn pick_free_hole_in_strip(strip: StripId, kind: BreadboardKind, occupied: &BTreeSet<HoleId>) -> Option<HoleId> {
    match strip {
        StripId::Terminal { col, upper } => {
            let rows: &[TerminalRow] = if upper {
                &[
                    TerminalRow::A,
                    TerminalRow::B,
                    TerminalRow::C,
                    TerminalRow::D,
                    TerminalRow::E,
                ]
            } else {
                &[
                    TerminalRow::J,
                    TerminalRow::I,
                    TerminalRow::H,
                    TerminalRow::G,
                    TerminalRow::F,
                ]
            };
            rows.iter()
                .map(|&row| HoleId::Terminal { col, row })
                .find(|h| !occupied.contains(h))
        }
        StripId::Rail { side, polarity } => (1..=kind.rail_holes())
            .map(|index| HoleId::Rail { side, polarity, index })
            .find(|h| !occupied.contains(h)),
    }
}

fn route_jumpers(geometry: &BoardGeometry, _placed: &[PlacedComponent], raw: &[RawJumper]) -> Vec<RoutedJumper> {
    let mut out = Vec::with_capacity(raw.len());
    for (idx, j) in raw.iter().enumerate() {
        let p0 = geometry.hole_pos_mm(j.from);
        let p1 = geometry.hole_pos_mm(j.to);
        let lane = ((idx % 5) as f64 - 2.0) * 0.7;

        let path_mm = if (p0[0] - p1[0]).abs() < 1e-3 || (p0[1] - p1[1]).abs() < 1e-3 {
            vec![p0, p1]
        } else {
            let mid_y = if matches!(
                j.from,
                HoleId::Rail {
                    side: RailSide::Top,
                    ..
                }
            ) || matches!(
                j.to,
                HoleId::Rail {
                    side: RailSide::Top,
                    ..
                }
            ) {
                geometry.top_plus_y + 0.5 * RAIL_GAP_MM + lane
            } else if matches!(
                j.from,
                HoleId::Rail {
                    side: RailSide::Bottom,
                    ..
                }
            ) || matches!(
                j.to,
                HoleId::Rail {
                    side: RailSide::Bottom,
                    ..
                }
            ) {
                geometry.bottom_plus_y - 0.5 * RAIL_GAP_MM + lane
            } else {
                geometry.gutter_center_y + lane
            };
            vec![p0, [p0[0], mid_y], [p1[0], mid_y], p1]
        };

        let span_mm: f64 = path_mm
            .windows(2)
            .map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt())
            .sum();
        let length_mm = span_mm + 2.0 * LEAD_IMMERSION_MM;
        let kit_length_mm = KIT_LENGTHS_MM
            .iter()
            .copied()
            .find(|&k| f64::from(k) >= span_mm)
            .unwrap_or(*KIT_LENGTHS_MM.last().unwrap_or(&125));

        out.push(RoutedJumper {
            index: idx,
            from: j.from,
            to: j.to,
            color: j.color,
            net: j.net.clone(),
            note: j.note.clone(),
            path_mm,
            length_mm,
            kit_length_mm,
        });
    }
    out
}

fn summarize_jumper_bom(jumpers: &[RoutedJumper]) -> Vec<JumperBomLine> {
    let mut counts: BTreeMap<(JumperColor, u16), u32> = BTreeMap::new();
    for j in jumpers {
        *counts.entry((j.color, j.kit_length_mm)).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|((color, kit_length_mm), quantity)| JumperBomLine {
            color,
            kit_length_mm,
            quantity,
        })
        .collect()
}

fn run_breadboard_checks(
    file: &CircuitFile,
    lib: &PartsIndex,
    _geometry: &BoardGeometry,
    placed: &[PlacedComponent],
    jumpers: &[RoutedJumper],
    net_kinds: &BTreeMap<String, NetKind>,
    findings: &mut Vec<BreadboardFinding>,
) -> BTreeMap<StripId, Vec<String>> {
    let mut hole_owners: BTreeMap<HoleId, Vec<String>> = BTreeMap::new();
    for comp in placed {
        for pin in &comp.pins {
            hole_owners
                .entry(pin.hole)
                .or_default()
                .push(format!("{}.{}", comp.reference, pin.pin));
        }
    }
    for j in jumpers {
        hole_owners.entry(j.from).or_default().push(format!("J{}", j.index + 1));
        hole_owners.entry(j.to).or_default().push(format!("J{}", j.index + 1));
    }
    for (hole, owners) in &hole_owners {
        if owners.len() > 1 {
            findings.push(BreadboardFinding {
                severity: FindingSeverity::Error,
                kind: FindingKind::DuplicateHole,
                message: format!("hole {hole} is occupied by multiple leads: {}", owners.join(", ")),
                holes: vec![*hole],
                refs: owners.clone(),
                jumper: None,
            });
        }
    }

    let on_board: Vec<&PlacedComponent> = placed.iter().filter(|c| !c.off_board).collect();
    for (i, a) in on_board.iter().enumerate() {
        for b in on_board.iter().skip(i + 1) {
            if rects_overlap(a.body_rect_mm, b.body_rect_mm) {
                findings.push(BreadboardFinding {
                    severity: FindingSeverity::Error,
                    kind: FindingKind::BodyCollision,
                    message: format!(
                        "{} and {} physical bodies overlap on the breadboard",
                        a.reference, b.reference
                    ),
                    holes: vec![a.anchor, b.anchor],
                    refs: vec![a.reference.clone(), b.reference.clone()],
                    jumper: None,
                });
            }
        }
    }

    let mut adj: BTreeMap<StripId, Vec<(StripId, usize, HoleId, HoleId)>> = BTreeMap::new();
    let mut strip_pins: BTreeMap<StripId, Vec<(&PlacedComponent, &PlacedPin)>> = BTreeMap::new();
    for comp in placed {
        for pin in &comp.pins {
            strip_pins.entry(pin.hole.strip()).or_default().push((comp, pin));
        }
    }
    for j in jumpers {
        let sa = j.from.strip();
        let sb = j.to.strip();
        adj.entry(sa).or_default().push((sb, j.index, j.from, j.to));
        adj.entry(sb).or_default().push((sa, j.index, j.to, j.from));
    }

    let mut reported_rail_jumpers: BTreeSet<usize> = BTreeSet::new();
    for j in jumpers {
        if let (StripId::Rail { polarity: pa, .. }, StripId::Rail { polarity: pb, .. }) = (j.from.strip(), j.to.strip())
            && pa != pb
        {
            reported_rail_jumpers.insert(j.index);
            findings.push(BreadboardFinding {
                severity: FindingSeverity::Error,
                kind: FindingKind::RailShort,
                message: format!(
                    "jumper #{} shorts {} to {} ({} <-> {})",
                    j.index + 1,
                    j.from.strip(),
                    j.to.strip(),
                    j.from,
                    j.to
                ),
                holes: vec![j.from, j.to],
                refs: Vec::new(),
                jumper: Some(j.index),
            });
        }
    }

    let mut all_strips: BTreeSet<StripId> = strip_pins.keys().copied().collect();
    for s in adj.keys() {
        all_strips.insert(*s);
    }

    let mut visited: BTreeSet<StripId> = BTreeSet::new();
    let mut strip_nets: BTreeMap<StripId, Vec<String>> = BTreeMap::new();
    let mut strip_component_id: BTreeMap<StripId, usize> = BTreeMap::new();
    let mut comp_id = 0usize;

    for &start in &all_strips {
        if visited.contains(&start) {
            continue;
        }
        let mut queue = vec![start];
        let mut group = Vec::new();
        let mut group_jumpers = Vec::new();
        visited.insert(start);
        while let Some(cur) = queue.pop() {
            group.push(cur);
            strip_component_id.insert(cur, comp_id);
            if let Some(edges) = adj.get(&cur) {
                for &(next, j_idx, h_from, h_to) in edges {
                    group_jumpers.push((j_idx, h_from, h_to));
                    if visited.insert(next) {
                        queue.push(next);
                    }
                }
            }
        }
        comp_id += 1;

        let mut nets_in_group: BTreeMap<String, String> = BTreeMap::new();
        let mut group_holes: Vec<HoleId> = Vec::new();
        let mut group_refs: BTreeSet<String> = BTreeSet::new();
        let mut has_plus_rail = false;
        let mut has_minus_rail = false;
        let mut has_supply_pin = false;
        let mut has_rail = false;

        for &s in &group {
            if let StripId::Rail { polarity, .. } = s {
                has_rail = true;
                match polarity {
                    RailPolarity::Plus => has_plus_rail = true,
                    RailPolarity::Minus => has_minus_rail = true,
                }
            }
            if let Some(pins) = strip_pins.get(&s) {
                for &(comp, pin) in pins {
                    group_holes.push(pin.hole);
                    group_refs.insert(comp.reference.clone());
                    if lib.get(&comp.part_id).is_some_and(|p| p.part.model == "rust:bench-psu") {
                        has_supply_pin = true;
                    }
                    if let Some(net) = &pin.net {
                        nets_in_group
                            .entry(net.to_ascii_lowercase())
                            .or_insert_with(|| net.clone());
                    }
                }
            }
        }

        let net_list: Vec<String> = nets_in_group.values().cloned().collect();
        for &s in &group {
            if !net_list.is_empty() {
                strip_nets.insert(s, net_list.clone());
            }
        }

        let has_power_net = nets_in_group
            .keys()
            .any(|k| net_kinds.get(k).copied() == Some(NetKind::Power));
        let has_ground_net = nets_in_group
            .keys()
            .any(|k| net_kinds.get(k).copied() == Some(NetKind::Ground));

        let already_reported = group_jumpers
            .iter()
            .any(|(j_idx, _, _)| reported_rail_jumpers.contains(j_idx));

        if ((has_plus_rail && has_minus_rail) || (has_power_net && has_ground_net)) && !already_reported {
            let mut holes = group_holes.clone();
            for &(_, hf, ht) in &group_jumpers {
                holes.push(hf);
                holes.push(ht);
            }
            findings.push(BreadboardFinding {
                severity: FindingSeverity::Error,
                kind: FindingKind::RailShort,
                message: format!(
                    "power rail short between {}",
                    if net_list.is_empty() {
                        "+ and - rails".to_owned()
                    } else {
                        net_list.join(" and ")
                    }
                ),
                holes,
                refs: group_refs.iter().cloned().collect(),
                jumper: group_jumpers.first().map(|(idx, _, _)| *idx),
            });
        } else if net_list.len() > 1 {
            findings.push(BreadboardFinding {
                severity: FindingSeverity::Error,
                kind: FindingKind::StripNetConflict,
                message: format!(
                    "tied breadboard strip shorts different schematic nets: {}",
                    net_list.join(", ")
                ),
                holes: group_holes.clone(),
                refs: group_refs.iter().cloned().collect(),
                jumper: None,
            });
        }

        if has_rail && !has_supply_pin && !group_refs.is_empty() {
            findings.push(BreadboardFinding {
                severity: FindingSeverity::Warning,
                kind: FindingKind::UnconnectedPowerRail,
                message: format!(
                    "power rail used by {} has no bench supply connected",
                    group_refs.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
                holes: group_holes,
                refs: group_refs.into_iter().collect(),
                jumper: None,
            });
        }
    }

    for net in &file.nets {
        let net_name = net.name();
        let mut net_placed: Vec<(&str, HoleId, Option<usize>)> = Vec::new();
        for comp in placed {
            for pin in &comp.pins {
                if pin.net.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(net_name)) {
                    let cid = strip_component_id.get(&pin.hole.strip()).copied();
                    net_placed.push((comp.reference.as_str(), pin.hole, cid));
                }
            }
        }
        if net_placed.len() < 2 {
            continue;
        }
        let first_cid = net_placed[0].2;
        if net_placed.iter().any(|(_, _, cid)| *cid != first_cid) {
            findings.push(BreadboardFinding {
                severity: FindingSeverity::Warning,
                kind: FindingKind::MissingConnection,
                message: format!(
                    "net '{net_name}' is not fully wired on the breadboard (missing jumper between {})",
                    net_placed
                        .iter()
                        .map(|(r, h, _)| format!("{r}@{h}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                holes: net_placed.iter().map(|(_, h, _)| *h).collect(),
                refs: net_placed.iter().map(|(r, _, _)| (*r).to_owned()).collect(),
                jumper: None,
            });
        }
    }

    strip_nets
}

fn rects_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    const EPS: f64 = 0.05;
    a[0] + EPS < b[2] && a[2] - EPS > b[0] && a[1] + EPS < b[3] && a[3] - EPS > b[1]
}
