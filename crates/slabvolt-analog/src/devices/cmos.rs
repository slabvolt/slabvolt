//! One gate of a 74HC-class CMOS logic package: an inverter, a two-input
//! NAND or a Schmitt-trigger inverter, with analog inputs and outputs.
//! [`CmosOutput`] is the output stage alone, driven by a run-time logic
//! level and enable (the 74HC595 outputs).
//!
//! Terminals: `a`, `b` (the second NAND input; ignored by inverters), `y`,
//! `vcc` and `g` (ground).
//!
//! Logic: the input switches at `vm·VCC` over a width of `vw·VCC` (a CMOS
//! inverter's switching point scales with the supply). A Schmitt input
//! switches at VT+ while its output is high and VT− while it is low, each a
//! quadratic in VCC (`vtp0 + vtp1·VCC + vtp2·VCC²`, `vtn0..2`). The logic
//! value `s` (1 = output high) drives two internal state nodes:
//! - `d` follows `s` with `τd` (the internal stages' delay),
//! - `r` follows a sharp comparator on `d` with `τr` (the pre-driver edge),
//!
//! both scaling with the supply as `τ = a·g(VCC) + c`, `g = VCC/(VCC − vti)^al`,
//! the way an internal stage's charge time C·V / I(VCC) does.
//!
//! The output stage is a PMOS from `vcc` to `y` with gate drive `r·VCC` and
//! an NMOS from `y` to `g` with `(1 − r)·VCC`, each a level-1 square law with
//! mobility degradation, `I = k/(1 + θ·Vov)·(Vov·Vds − Vds²/2)` below
//! saturation and `k/(1 + θ·Vov)·Vov²/2` above, `Vov` a softplus of
//! `Vgs − Vt` (50 mV). The output edge therefore follows the load and the
//! supply as a real driver's does.
//!
//! Supply current: the internal switching current of `cpd` (the datasheet's
//! power dissipation capacitance per gate), `cpd·VCC·max(dr/dt, 0)` from
//! VCC to ground, so each output cycle draws `cpd·VCC` of charge, plus the
//! static `icc`. Clamp diodes and input capacitance are separate devices
//! (the parts bridge adds them).

use std::collections::BTreeMap;

use crate::circuit::{Device, LoadCtx, Mode, Setup, Var};
use crate::matrix::Slot;

use super::dual::Dual as D;

/// Number of local unknowns: a, b, y, vcc, g, d, r.
const N: usize = 7;
type Dual = D<N>;
const A: usize = 0;
const B: usize = 1;
const Y: usize = 2;
const VCC: usize = 3;
const G: usize = 4;
const DN: usize = 5;
const RN: usize = 6;
/// Scale of the state rows (see `halfh`).
const CN: f64 = 1e-6;
/// Width of the comparator on the delay node.
const D_WIDTH: f64 = 0.02;
/// Overdrive rounding of the output transistors (V).
const VOV_ROUND: f64 = 0.05;

/// Which logic function the gate computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateKind {
    /// Inverter (`Y = !A`).
    Not,
    /// Two-input NAND (`Y = !(A & B)`).
    Nand,
    /// Two-input AND (`Y = A & B`).
    And,
    /// Two-input OR (`Y = A | B`).
    Or,
    /// Two-input NOR (`Y = !(A | B)`).
    Nor,
    /// Two-input XOR (`Y = A ^ B`).
    Xor,
    /// Schmitt-trigger inverter.
    SchmittNot,
}

/// A square-law output transistor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputFet {
    /// Transconductance parameter (A/V²).
    pub k: f64,
    /// Mobility degradation (1/V).
    pub theta: f64,
    /// Threshold voltage magnitude (V).
    pub vt: f64,
}

/// CMOS gate parameters (SI units).
#[derive(Debug, Clone, PartialEq)]
pub struct CmosGateModel {
    /// Logic function.
    pub kind: GateKind,
    /// Switching point as a fraction of VCC.
    pub vm: f64,
    /// Switching width as a fraction of VCC.
    pub vw: f64,
    /// Schmitt VT+ coefficients (V, 1, 1/V).
    pub vtp: [f64; 3],
    /// Schmitt VT− coefficients.
    pub vtn: [f64; 3],
    /// Delay scale (s) and floor (s).
    pub td_a: f64,
    /// Delay floor (s).
    pub td_c: f64,
    /// Edge scale (s).
    pub tr_a: f64,
    /// Edge floor (s).
    pub tr_c: f64,
    /// Supply law threshold (V).
    pub vti: f64,
    /// Supply law exponent.
    pub al: f64,
    /// Pull-up PMOS.
    pub p: OutputFet,
    /// Pull-down NMOS.
    pub n: OutputFet,
    /// Power dissipation capacitance (F).
    pub cpd: f64,
    /// Static supply current (A).
    pub icc: f64,
}

impl Default for CmosGateModel {
    fn default() -> Self {
        Self {
            kind: GateKind::Not,
            vm: 0.5,
            vw: 0.02,
            vtp: [0.19, 0.498, 0.0033],
            vtn: [-0.5, 0.617, -0.033],
            td_a: 1.8e-9,
            td_c: 0.6e-9,
            tr_a: 6.5e-9,
            tr_c: 0.4e-9,
            vti: 0.77,
            al: 1.6,
            p: OutputFet {
                k: 7.4e-3,
                theta: 0.0,
                vt: 1.16,
            },
            n: OutputFet {
                k: 14.3e-3,
                theta: 0.14,
                vt: 0.73,
            },
            cpd: 20e-12,
            icc: 0.0,
        }
    }
}

impl CmosGateModel {
    /// From named parameters (`vm`, `vw`, `vtp0..2`, `vtn0..2`, `td_a`,
    /// `td_c`, `tr_a`, `tr_c`, `vti`, `al`, `kp`, `thetap`, `vtop`, `kn`,
    /// `thetan`, `vton`, `cpd`, `icc`); missing ones keep [`Default`].
    /// Returns the names it did not know.
    pub fn from_params(kind: GateKind, p: &BTreeMap<String, f64>) -> (Self, Vec<String>) {
        let d = Self::default();
        let get = |k: &str, v: f64| super::param(p, &[k], v);
        let m = Self {
            kind,
            vm: get("vm", d.vm),
            vw: get("vw", d.vw).max(1e-4),
            vtp: [get("vtp0", d.vtp[0]), get("vtp1", d.vtp[1]), get("vtp2", d.vtp[2])],
            vtn: [get("vtn0", d.vtn[0]), get("vtn1", d.vtn[1]), get("vtn2", d.vtn[2])],
            td_a: get("td_a", d.td_a),
            td_c: get("td_c", d.td_c),
            tr_a: get("tr_a", d.tr_a),
            tr_c: get("tr_c", d.tr_c),
            vti: get("vti", d.vti),
            al: get("al", d.al),
            p: OutputFet {
                k: get("kp", d.p.k),
                theta: get("thetap", d.p.theta),
                vt: get("vtop", d.p.vt),
            },
            n: OutputFet {
                k: get("kn", d.n.k),
                theta: get("thetan", d.n.theta),
                vt: get("vton", d.n.vt),
            },
            cpd: get("cpd", d.cpd),
            icc: get("icc", d.icc),
        };
        const KNOWN: [&str; 23] = [
            "vm", "vw", "vtp0", "vtp1", "vtp2", "vtn0", "vtn1", "vtn2", "td_a", "td_c", "tr_a", "tr_c", "vti", "al",
            "kp", "thetap", "vtop", "kn", "thetan", "vton", "cpd", "icc", "inputs",
        ];
        let unknown = p.keys().filter(|k| !KNOWN.contains(&k.as_str())).cloned().collect();
        (m, unknown)
    }

    /// The internal time constants (s) at supply `vcc` (V): delay, edge.
    pub fn time_constants(&self, vcc: f64) -> (f64, f64) {
        let g = vcc / (vcc - self.vti).max(0.05).powf(self.al);
        (self.td_a * g + self.td_c, self.tr_a * g + self.tr_c)
    }
}

/// Drain current of `f` at `vgs`, `vds` (magnitudes for the PMOS).
fn fet(f: &OutputFet, vgs: Dual, vds: Dual) -> Dual {
    let vov = (vgs + -f.vt).softplus(VOV_ROUND);
    let kk = Dual::c(f.k) / (vov * f.theta + 1.0);
    if vds.v < 0.0 {
        // Reversed (the output pushed past the rail): resistive.
        return kk * vov * vds;
    }
    if vds.v < vov.v {
        kk * (vov * vds - vds * vds * 0.5)
    } else {
        kk * vov * vov * 0.5
    }
}

/// One CMOS gate.
#[derive(Debug, Clone)]
pub struct CmosGate {
    name: String,
    pins: [Var; 5],
    /// Parameters.
    pub model: CmosGateModel,
    vars: [Var; N],
    slots: Vec<Slot>,
    state: usize,
}

impl CmosGate {
    /// Gate `name` with terminals `[a, b, y, vcc, g]` (`b` may repeat `a`).
    pub fn new(name: &str, pins: [Var; 5], model: CmosGateModel) -> Self {
        Self {
            name: name.into(),
            pins,
            model,
            vars: [0; N],
            slots: Vec::new(),
            state: 0,
        }
    }

    fn eval(&self, x: &[f64; N]) -> [Dual; N] {
        let m = &self.model;
        let v: Vec<Dual> = (0..N).map(|k| Dual::var(x[k], k)).collect();
        let (a, b, y, vcc, g, d, r) = (v[A], v[B], v[Y], v[VCC], v[G], v[DN], v[RN]);
        let one = Dual::c(1.0);
        let mut f = [Dual::c(0.0); N];
        let vs = vcc - g;
        // Input comparators (1 = input high).
        let w = vs * m.vw + 1e-3;
        let high = |inp: Dual, th: Dual| ((inp - g - th) / w).sigmoid();
        let s = match m.kind {
            GateKind::Not => one - high(a, vs * m.vm),
            GateKind::Nand => one - high(a, vs * m.vm) * high(b, vs * m.vm),
            GateKind::And => high(a, vs * m.vm) * high(b, vs * m.vm),
            GateKind::Or => {
                let (ha, hb) = (high(a, vs * m.vm), high(b, vs * m.vm));
                ha + hb - ha * hb
            }
            GateKind::Nor => (one - high(a, vs * m.vm)) * (one - high(b, vs * m.vm)),
            GateKind::Xor => {
                let (ha, hb) = (high(a, vs * m.vm), high(b, vs * m.vm));
                ha * (one - hb) + (one - ha) * hb
            }
            GateKind::SchmittNot => {
                let poly = |c: [f64; 3]| vs * vs * c[2] + vs * c[1] + c[0];
                let (tp, tn) = (poly(m.vtp), poly(m.vtn));
                // Output high (d near 1): the input must rise past VT+.
                // Sharp, so the snap starts within a few mV of the threshold.
                let up = ((d + -0.5) * 100.0).sigmoid();
                let th = tn + (tp - tn) * up;
                one - high(a, th)
            }
        };
        // Internal time constants follow the supply.
        let span = (vs + -m.vti).softplus(0.05) + 1e-3;
        let gv = vs / span.powf(m.al);
        let td = gv * m.td_a + m.td_c;
        let tr = gv * m.tr_a + m.tr_c;
        f[DN] = (d - s) * CN / td;
        let c = ((d + -0.5) * (1.0 / D_WIDTH)).sigmoid();
        f[RN] = (r - c) * CN / tr;
        // Output stage.
        let ip = fet(&m.p, r * vs, vcc - y);
        let inn = fet(&m.n, (one - r) * vs, y - g);
        f[VCC] = f[VCC] + ip;
        f[Y] = f[Y] - ip + inn;
        f[G] = f[G] - inn;
        // Static supply current, faded in over the first volt.
        let ks = ((vs + -1.0) * 5.0).sigmoid();
        let is = ks * m.icc;
        f[VCC] = f[VCC] + is;
        f[G] = f[G] - is;
        f
    }

    fn local(&self, x: &[f64]) -> [f64; N] {
        let mut l = [0.0; N];
        for (k, &v) in self.vars.iter().enumerate() {
            l[k] = x[v];
        }
        l
    }
}

impl Device for CmosGate {
    fn name(&self) -> &str {
        &self.name
    }
    fn is_nonlinear(&self) -> bool {
        true
    }
    fn setup(&mut self, s: &mut Setup<'_>) {
        self.vars[..5].copy_from_slice(&self.pins);
        self.vars[DN] = s.internal_node(&self.name, "d");
        self.vars[RN] = s.internal_node(&self.name, "r");
        self.slots.clear();
        for r in 0..N {
            for c in 0..N {
                self.slots.push(s.slot(self.vars[r], self.vars[c]));
            }
        }
        self.state = s.states(4);
    }
    fn load(&mut self, cx: &mut LoadCtx<'_>) {
        let x = self.local(cx.x);
        let f = self.eval(&x);
        let mut jac = [[0.0; N]; N];
        let mut res = [0.0; N];
        for r in 0..N {
            jac[r] = f[r].d;
            res[r] = f[r].v;
        }
        // The two state nodes carry CN farads each. The internal switching
        // current follows the edge node's rate: cpd·VCC·max(dr/dt, 0).
        let mut drdt = (0.0, 0.0);
        for (k, node) in [DN, RN].into_iter().enumerate() {
            let st = self.state + 2 * k;
            match cx.mode {
                Mode::Dc => cx.states.now[st] = CN * x[node],
                Mode::TranInit => {
                    cx.states.now[st] = CN * x[node];
                    cx.states.now[st + 1] = 0.0;
                }
                Mode::Tran => {
                    cx.states.now[st] = CN * x[node];
                    let (geq, i) = cx.integrate(st, CN);
                    jac[node][node] += geq;
                    res[node] += i;
                    if node == RN {
                        drdt = (i / CN, geq / CN);
                    }
                }
            }
        }
        if self.model.cpd > 0.0 && drdt != (0.0, 0.0) {
            // Smooth max(rate, 0) over 1e4 /s (a 0.1 ms edge).
            let (rate, drate) = drdt;
            let s = 1e4;
            let z = rate / s;
            let (relu, drelu) = if z > 30.0 {
                (rate, 1.0)
            } else {
                let e = z.exp();
                (s * e.ln_1p(), e / (1.0 + e))
            };
            let vs = x[VCC] - x[G];
            let i = self.model.cpd * vs * relu;
            let di_dr = self.model.cpd * vs * drelu * drate;
            let di_dv = self.model.cpd * relu;
            for (row, sign) in [(VCC, 1.0), (G, -1.0)] {
                res[row] += sign * i;
                jac[row][RN] += sign * di_dr;
                jac[row][VCC] += sign * di_dv;
                jac[row][G] -= sign * di_dv;
            }
        }
        for r in 0..N {
            let mut jx = 0.0;
            for c in 0..N {
                let j = jac[r][c];
                if j != 0.0 {
                    cx.add(self.slots[r * N + c], j);
                    jx += j * x[c];
                }
            }
            cx.rhs(self.vars[r], jx - res[r]);
        }
    }
}

/// Local unknowns of a [`CmosOutput`]: y, vcc, g, d, r, e, q.
const NO: usize = 7;
type DualO = D<NO>;
const OY: usize = 0;
const OVCC: usize = 1;
const OG: usize = 2;
const OD: usize = 3;
const OR: usize = 4;
const OE: usize = 5;
const OQ: usize = 6;

/// Parameters of a [`CmosOutput`] (SI units).
#[derive(Debug, Clone, PartialEq)]
pub struct CmosOutputModel {
    /// Data path delay scale and floor (s): `d` follows `level`.
    pub td_a: f64,
    /// Data delay floor (s).
    pub td_c: f64,
    /// Edge scale (s): `r` follows a comparator on `d`.
    pub tr_a: f64,
    /// Edge floor (s).
    pub tr_c: f64,
    /// Enable path delay scale (s): `e` follows `enable` when enabling.
    pub te_a: f64,
    /// Disable path delay scale (s): `e` follows `enable` when disabling.
    pub toff_a: f64,
    /// Enable delay floor (s).
    pub te_c: f64,
    /// Gate-drive edge scale (s): `q` follows a comparator on `e`.
    pub tq_a: f64,
    /// Gate-drive edge floor (s).
    pub tq_c: f64,
    /// Supply law threshold (V).
    pub vti: f64,
    /// Supply law exponent.
    pub al: f64,
    /// Data delay scale while the output falls (`level` 0) (s).
    pub tdf_a: f64,
    /// Edge scale while the output falls (s).
    pub trf_a: f64,
    /// Supply law threshold while the output falls (V).
    pub vtif: f64,
    /// Supply law exponent while the output falls.
    pub alf: f64,
    /// Pull-up PMOS.
    pub p: OutputFet,
    /// Pull-down NMOS.
    pub n: OutputFet,
    /// Internal switching capacitance charged on each rising edge of `r` (F).
    pub cpd: f64,
}

impl Default for CmosOutputModel {
    fn default() -> Self {
        let g = CmosGateModel::default();
        Self {
            td_a: g.td_a,
            td_c: g.td_c,
            tr_a: g.tr_a,
            tr_c: g.tr_c,
            te_a: g.td_a,
            toff_a: g.td_a,
            te_c: g.td_c,
            tq_a: g.tr_a,
            tq_c: g.tr_c,
            vti: g.vti,
            al: g.al,
            tdf_a: g.td_a,
            trf_a: g.tr_a,
            vtif: g.vti,
            alf: g.al,
            p: g.p,
            n: g.n,
            cpd: 0.0,
        }
    }
}

impl CmosOutputModel {
    /// From named parameters with the given prefix stripped (`td_a`, `td_c`,
    /// `tr_a`, `tr_c`, `te_a`, `toff_a`, `te_c`, `tq_a`, `tq_c`, `vti`, `al`,
    /// `tdf_a`, `trf_a`, `vtif`, `alf`, `kp`, `thetap`, `vtop`, `kn`,
    /// `thetan`, `vton`, `cpd`); missing ones keep [`Default`], and the
    /// falling-edge set defaults to the rising one. Returns the names it did
    /// not know.
    pub fn from_params(p: &BTreeMap<String, f64>) -> (Self, Vec<String>) {
        let d = Self::default();
        let get = |k: &str, v: f64| super::param(p, &[k], v);
        let m = Self {
            td_a: get("td_a", d.td_a),
            td_c: get("td_c", d.td_c),
            tr_a: get("tr_a", d.tr_a),
            tr_c: get("tr_c", d.tr_c),
            te_a: get("te_a", d.te_a),
            toff_a: get("toff_a", d.toff_a),
            te_c: get("te_c", d.te_c),
            tq_a: get("tq_a", d.tq_a),
            tq_c: get("tq_c", d.tq_c),
            vti: get("vti", d.vti),
            al: get("al", d.al),
            tdf_a: get("tdf_a", get("td_a", d.td_a)),
            trf_a: get("trf_a", get("tr_a", d.tr_a)),
            vtif: get("vtif", get("vti", d.vti)),
            alf: get("alf", get("al", d.al)),
            p: OutputFet {
                k: get("kp", d.p.k),
                theta: get("thetap", d.p.theta),
                vt: get("vtop", d.p.vt),
            },
            n: OutputFet {
                k: get("kn", d.n.k),
                theta: get("thetan", d.n.theta),
                vt: get("vton", d.n.vt),
            },
            cpd: get("cpd", d.cpd),
        };
        const KNOWN: [&str; 22] = [
            "td_a", "td_c", "tr_a", "tr_c", "te_a", "toff_a", "te_c", "tq_a", "tq_c", "vti", "al", "tdf_a", "trf_a",
            "vtif", "alf", "kp", "thetap", "vtop", "kn", "thetan", "vton", "cpd",
        ];
        let unknown = p.keys().filter(|k| !KNOWN.contains(&k.as_str())).cloned().collect();
        (m, unknown)
    }
}

/// A CMOS output stage driven by a logic level that something else
/// computes, such as a register in a kernel engine (the 74HC595's outputs):
/// the [`CmosGate`] output path with the input comparator replaced by the
/// run-time parameter `level` (0 or 1), plus a tri-state enable.
///
/// Terminals `y`, `vcc`, `g`. State nodes: `d` follows `level` with `τd`,
/// `r` a comparator on `d` with `τr` (as in [`CmosGate`]); `e` follows the
/// parameter `enable` with `τe` (enabling) or `τoff` (disabling), and `q` a
/// comparator on `e` with `τq`. All follow the gate's supply law; `τd` and
/// `τr` use a second set (`tdf_a`, `trf_a`, `vtif`, `alf`) while `level` is
/// 0, so a falling output can be fitted apart from a rising one. The PMOS
/// gate drive is `q·r·VCC` and the NMOS `q·(1 − r)·VCC`, so `enable = 0`
/// turns both off (high impedance). `cpd` charges `cpd·VCC` on every
/// rising edge of `r`.
#[derive(Debug, Clone)]
pub struct CmosOutput {
    name: String,
    pins: [Var; 3],
    /// Parameters.
    pub model: CmosOutputModel,
    level: f64,
    enable: f64,
    vars: [Var; NO],
    slots: Vec<Slot>,
    state: usize,
}

impl CmosOutput {
    /// Output `name` with terminals `[y, vcc, g]`, starting low and enabled.
    pub fn new(name: &str, pins: [Var; 3], model: CmosOutputModel) -> Self {
        Self {
            name: name.into(),
            pins,
            model,
            level: 0.0,
            enable: 1.0,
            vars: [0; NO],
            slots: Vec::new(),
            state: 0,
        }
    }

    fn eval(&self, x: &[f64; NO]) -> [DualO; NO] {
        let m = &self.model;
        let v: Vec<DualO> = (0..NO).map(|k| DualO::var(x[k], k)).collect();
        let (y, vcc, g, d, r, e, q) = (v[OY], v[OVCC], v[OG], v[OD], v[OR], v[OE], v[OQ]);
        let one = DualO::c(1.0);
        let mut f = [DualO::c(0.0); NO];
        let vs = vcc - g;
        let span = (vs + -m.vti).softplus(0.05) + 1e-3;
        let gv = vs / span.powf(m.al);
        let (td, tr) = if self.level >= 0.5 {
            (gv * m.td_a + m.td_c, gv * m.tr_a + m.tr_c)
        } else {
            let span_f = (vs + -m.vtif).softplus(0.05) + 1e-3;
            let gf = vs / span_f.powf(m.alf);
            (gf * m.tdf_a + m.td_c, gf * m.trf_a + m.tr_c)
        };
        let te = gv * if self.enable >= 0.5 { m.te_a } else { m.toff_a } + m.te_c;
        let tq = gv * m.tq_a + m.tq_c;
        f[OD] = (d + -self.level) * CN / td;
        let c = ((d + -0.5) * (1.0 / D_WIDTH)).sigmoid();
        f[OR] = (r - c) * CN / tr;
        f[OE] = (e + -self.enable) * CN / te;
        let ce = ((e + -0.5) * (1.0 / D_WIDTH)).sigmoid();
        f[OQ] = (q - ce) * CN / tq;
        let ip = fet(&m.p, q * r * vs, vcc - y);
        let inn = fet(&m.n, q * (one - r) * vs, y - g);
        f[OVCC] = f[OVCC] + ip;
        f[OY] = f[OY] - ip + inn;
        f[OG] = f[OG] - inn;
        f
    }
}

impl Device for CmosOutput {
    fn name(&self) -> &str {
        &self.name
    }
    fn is_nonlinear(&self) -> bool {
        true
    }
    fn setup(&mut self, s: &mut Setup<'_>) {
        self.vars[..3].copy_from_slice(&self.pins);
        for (k, tag) in [(OD, "d"), (OR, "r"), (OE, "e"), (OQ, "q")] {
            self.vars[k] = s.internal_node(&self.name, tag);
        }
        self.slots.clear();
        for r in 0..NO {
            for c in 0..NO {
                self.slots.push(s.slot(self.vars[r], self.vars[c]));
            }
        }
        self.state = s.states(8);
    }
    fn set_param(&mut self, name: &str, value: f64) -> bool {
        match name {
            "level" => self.level = if value >= 0.5 { 1.0 } else { 0.0 },
            "enable" => self.enable = if value >= 0.5 { 1.0 } else { 0.0 },
            _ => return false,
        }
        true
    }
    fn get_param(&self, name: &str) -> Option<f64> {
        match name {
            "level" => Some(self.level),
            "enable" => Some(self.enable),
            _ => None,
        }
    }
    fn load(&mut self, cx: &mut LoadCtx<'_>) {
        let mut x = [0.0; NO];
        for (k, &v) in self.vars.iter().enumerate() {
            x[k] = cx.x[v];
        }
        let f = self.eval(&x);
        let mut jac = [[0.0; NO]; NO];
        let mut res = [0.0; NO];
        for r in 0..NO {
            jac[r] = f[r].d;
            res[r] = f[r].v;
        }
        let mut drdt = (0.0, 0.0);
        for (k, node) in [OD, OR, OE, OQ].into_iter().enumerate() {
            let st = self.state + 2 * k;
            match cx.mode {
                Mode::Dc => cx.states.now[st] = CN * x[node],
                Mode::TranInit => {
                    cx.states.now[st] = CN * x[node];
                    cx.states.now[st + 1] = 0.0;
                }
                Mode::Tran => {
                    cx.states.now[st] = CN * x[node];
                    let (geq, i) = cx.integrate(st, CN);
                    jac[node][node] += geq;
                    res[node] += i;
                    if node == OR {
                        drdt = (i / CN, geq / CN);
                    }
                }
            }
        }
        if self.model.cpd > 0.0 && drdt != (0.0, 0.0) {
            let (rate, drate) = drdt;
            let s = 1e4;
            let z = rate / s;
            let (relu, drelu) = if z > 30.0 {
                (rate, 1.0)
            } else {
                let e = z.exp();
                (s * e.ln_1p(), e / (1.0 + e))
            };
            let vs = x[OVCC] - x[OG];
            let i = self.model.cpd * vs * relu;
            let di_dr = self.model.cpd * vs * drelu * drate;
            let di_dv = self.model.cpd * relu;
            for (row, sign) in [(OVCC, 1.0), (OG, -1.0)] {
                res[row] += sign * i;
                jac[row][OR] += sign * di_dr;
                jac[row][OVCC] += sign * di_dv;
                jac[row][OG] -= sign * di_dv;
            }
        }
        for r in 0..NO {
            let mut jx = 0.0;
            for c in 0..NO {
                let j = jac[r][c];
                if j != 0.0 {
                    cx.add(self.slots[r * NO + c], j);
                    jx += j * x[c];
                }
            }
            cx.rhs(self.vars[r], jx - res[r]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{Options, operating_point};
    use crate::circuit::Circuit;
    use crate::devices::{Resistor, SourceValue, VoltageSource};

    fn eval_two_input(kind: GateKind, va: f64, vb: f64) -> f64 {
        let mut c = Circuit::new();
        let g = crate::circuit::GROUND;
        let vcc = c.node("vcc");
        let a = c.node("a");
        let b = c.node("b");
        let y = c.node("y");
        c.add(VoltageSource::new("vsup", vcc, g, SourceValue::dc(5.0))).unwrap();
        c.add(VoltageSource::new("va", a, g, SourceValue::dc(va))).unwrap();
        c.add(VoltageSource::new("vb", b, g, SourceValue::dc(vb))).unwrap();
        let model = CmosGateModel {
            kind,
            ..CmosGateModel::default()
        };
        c.add(CmosGate::new("g1", [a, b, y, vcc, g], model)).unwrap();
        c.add(Resistor::new("rl", y, g, 1e6)).unwrap();
        c.finalize().unwrap();
        let sol = operating_point(&mut c, &Options::default()).unwrap();
        sol.get("v(y)").unwrap()
    }

    #[test]
    fn two_input_gate_truth_tables() {
        let cases: [(GateKind, [bool; 4]); 5] = [
            (GateKind::Nand, [true, true, true, false]),
            (GateKind::And, [false, false, false, true]),
            (GateKind::Or, [false, true, true, true]),
            (GateKind::Nor, [true, false, false, false]),
            (GateKind::Xor, [false, true, true, false]),
        ];
        let inputs = [(0.0, 0.0), (0.0, 5.0), (5.0, 0.0), (5.0, 5.0)];
        for (kind, expected) in cases {
            for ((va, vb), exp_high) in inputs.into_iter().zip(expected) {
                let vy = eval_two_input(kind, va, vb);
                if exp_high {
                    assert!(vy > 4.9, "{kind:?}({va}, {vb}) expected HIGH, got {vy:.3} V");
                } else {
                    assert!(vy < 0.1, "{kind:?}({va}, {vb}) expected LOW, got {vy:.3} V");
                }
            }
        }
    }

    #[test]
    fn hct_or_gate_switches_at_ttl_compatible_threshold() {
        let eval_hct = |va: f64, vb: f64| -> f64 {
            let mut p = BTreeMap::new();
            p.insert("vm".to_owned(), 0.28);
            let (model, unknown) = CmosGateModel::from_params(GateKind::Or, &p);
            assert!(unknown.is_empty());
            let mut c = Circuit::new();
            let g = crate::circuit::GROUND;
            let vcc = c.node("vcc");
            let a = c.node("a");
            let b = c.node("b");
            let y = c.node("y");
            c.add(VoltageSource::new("vsup", vcc, g, SourceValue::dc(5.0))).unwrap();
            c.add(VoltageSource::new("va", a, g, SourceValue::dc(va))).unwrap();
            c.add(VoltageSource::new("vb", b, g, SourceValue::dc(vb))).unwrap();
            c.add(CmosGate::new("g1", [a, b, y, vcc, g], model)).unwrap();
            c.add(Resistor::new("rl", y, g, 1e6)).unwrap();
            c.finalize().unwrap();
            operating_point(&mut c, &Options::default())
                .unwrap()
                .get("v(y)")
                .unwrap()
        };
        // TTL VIH = 2.0 V (below 2.5 V HC threshold) must read HIGH on HCT (vm = 0.28 -> 1.4 V).
        assert!(eval_hct(2.0, 0.0) > 4.9, "HCT OR(2.0 V, 0 V) should be HIGH");
        // TTL VIL = 0.8 V must read LOW on HCT.
        assert!(eval_hct(0.8, 0.0) < 0.1, "HCT OR(0.8 V, 0 V) should be LOW");
    }
}
