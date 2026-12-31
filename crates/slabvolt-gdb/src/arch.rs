//! RV32IMC + ESP32-C3 target description XML and CSR access helpers.

use slabvolt_cpu_riscv::Bus;
use slabvolt_soc_esp32c3::Esp32c3;

/// Root GDB target description XML (`target.xml`).
pub const TARGET_XML: &str = r#"<?xml version="1.0"?>
<!DOCTYPE target SYSTEM "gdb-target.dtd">
<target version="1.0">
  <architecture>riscv:rv32</architecture>
  <xi:include href="riscv-32bit-cpu.xml"/>
  <xi:include href="riscv-32bit-csr.xml"/>
</target>
"#;

/// RV32I/M/C core integer register description (`riscv-32bit-cpu.xml`).
pub const CPU_XML: &str = r#"<?xml version="1.0"?>
<!DOCTYPE feature SYSTEM "gdb-target.dtd">
<feature name="org.gnu.gdb.riscv.cpu">
  <reg name="zero" bitsize="32" type="int" regnum="0"/>
  <reg name="ra" bitsize="32" type="code_ptr" regnum="1"/>
  <reg name="sp" bitsize="32" type="data_ptr" regnum="2"/>
  <reg name="gp" bitsize="32" type="data_ptr" regnum="3"/>
  <reg name="tp" bitsize="32" type="data_ptr" regnum="4"/>
  <reg name="t0" bitsize="32" type="int" regnum="5"/>
  <reg name="t1" bitsize="32" type="int" regnum="6"/>
  <reg name="t2" bitsize="32" type="int" regnum="7"/>
  <reg name="fp" bitsize="32" type="data_ptr" regnum="8"/>
  <reg name="s1" bitsize="32" type="int" regnum="9"/>
  <reg name="a0" bitsize="32" type="int" regnum="10"/>
  <reg name="a1" bitsize="32" type="int" regnum="11"/>
  <reg name="a2" bitsize="32" type="int" regnum="12"/>
  <reg name="a3" bitsize="32" type="int" regnum="13"/>
  <reg name="a4" bitsize="32" type="int" regnum="14"/>
  <reg name="a5" bitsize="32" type="int" regnum="15"/>
  <reg name="a6" bitsize="32" type="int" regnum="16"/>
  <reg name="a7" bitsize="32" type="int" regnum="17"/>
  <reg name="s2" bitsize="32" type="int" regnum="18"/>
  <reg name="s3" bitsize="32" type="int" regnum="19"/>
  <reg name="s4" bitsize="32" type="int" regnum="20"/>
  <reg name="s5" bitsize="32" type="int" regnum="21"/>
  <reg name="s6" bitsize="32" type="int" regnum="22"/>
  <reg name="s7" bitsize="32" type="int" regnum="23"/>
  <reg name="s8" bitsize="32" type="int" regnum="24"/>
  <reg name="s9" bitsize="32" type="int" regnum="25"/>
  <reg name="s10" bitsize="32" type="int" regnum="26"/>
  <reg name="s11" bitsize="32" type="int" regnum="27"/>
  <reg name="t3" bitsize="32" type="int" regnum="28"/>
  <reg name="t4" bitsize="32" type="int" regnum="29"/>
  <reg name="t5" bitsize="32" type="int" regnum="30"/>
  <reg name="t6" bitsize="32" type="int" regnum="31"/>
  <reg name="pc" bitsize="32" type="code_ptr" regnum="32"/>
</feature>
"#;

/// RV32 M-mode and ESP32-C3 CSR description (`riscv-32bit-csr.xml`).
///
/// Register numbers follow GDB's RISC-V convention: `regnum = 65 + csr_addr`.
pub const CSR_XML: &str = r#"<?xml version="1.0"?>
<!DOCTYPE feature SYSTEM "gdb-target.dtd">
<feature name="org.gnu.gdb.riscv.csr">
  <reg name="ustatus" bitsize="32" regnum="65"/>
  <reg name="uie" bitsize="32" regnum="69"/>
  <reg name="utvec" bitsize="32" regnum="70"/>
  <reg name="uscratch" bitsize="32" regnum="129"/>
  <reg name="uepc" bitsize="32" regnum="130"/>
  <reg name="ucause" bitsize="32" regnum="131"/>
  <reg name="utval" bitsize="32" regnum="132"/>
  <reg name="uip" bitsize="32" regnum="133"/>
  <reg name="mstatus" bitsize="32" regnum="833"/>
  <reg name="misa" bitsize="32" regnum="834"/>
  <reg name="mie" bitsize="32" regnum="837"/>
  <reg name="mtvec" bitsize="32" regnum="838"/>
  <reg name="mstatush" bitsize="32" regnum="849"/>
  <reg name="mcountinhibit" bitsize="32" regnum="865"/>
  <reg name="mscratch" bitsize="32" regnum="897"/>
  <reg name="mepc" bitsize="32" regnum="898"/>
  <reg name="mcause" bitsize="32" regnum="899"/>
  <reg name="mtval" bitsize="32" regnum="900"/>
  <reg name="mip" bitsize="32" regnum="901"/>
  <reg name="pmpcfg0" bitsize="32" regnum="993"/>
  <reg name="pmpcfg1" bitsize="32" regnum="994"/>
  <reg name="pmpcfg2" bitsize="32" regnum="995"/>
  <reg name="pmpcfg3" bitsize="32" regnum="996"/>
  <reg name="pmpaddr0" bitsize="32" regnum="1009"/>
  <reg name="pmpaddr1" bitsize="32" regnum="1010"/>
  <reg name="pmpaddr2" bitsize="32" regnum="1011"/>
  <reg name="pmpaddr3" bitsize="32" regnum="1012"/>
  <reg name="pmpaddr4" bitsize="32" regnum="1013"/>
  <reg name="pmpaddr5" bitsize="32" regnum="1014"/>
  <reg name="pmpaddr6" bitsize="32" regnum="1015"/>
  <reg name="pmpaddr7" bitsize="32" regnum="1016"/>
  <reg name="pmpaddr8" bitsize="32" regnum="1017"/>
  <reg name="pmpaddr9" bitsize="32" regnum="1018"/>
  <reg name="pmpaddr10" bitsize="32" regnum="1019"/>
  <reg name="pmpaddr11" bitsize="32" regnum="1020"/>
  <reg name="pmpaddr12" bitsize="32" regnum="1021"/>
  <reg name="pmpaddr13" bitsize="32" regnum="1022"/>
  <reg name="pmpaddr14" bitsize="32" regnum="1023"/>
  <reg name="pmpaddr15" bitsize="32" regnum="1024"/>
  <reg name="tselect" bitsize="32" regnum="2017"/>
  <reg name="tdata1" bitsize="32" regnum="2018"/>
  <reg name="tdata2" bitsize="32" regnum="2019"/>
  <reg name="tcontrol" bitsize="32" regnum="2022"/>
  <reg name="mpcer" bitsize="32" regnum="2081"/>
  <reg name="mpcmr" bitsize="32" regnum="2082"/>
  <reg name="mpccr" bitsize="32" regnum="2083"/>
  <reg name="upcer" bitsize="32" regnum="2113"/>
  <reg name="upcmr" bitsize="32" regnum="2114"/>
  <reg name="upccr" bitsize="32" regnum="2115"/>
  <reg name="mcycle" bitsize="32" regnum="2881"/>
  <reg name="minstret" bitsize="32" regnum="2883"/>
  <reg name="mcycleh" bitsize="32" regnum="3009"/>
  <reg name="minstreth" bitsize="32" regnum="3011"/>
  <reg name="cycle" bitsize="32" regnum="3137"/>
  <reg name="instret" bitsize="32" regnum="3139"/>
  <reg name="cycleh" bitsize="32" regnum="3265"/>
  <reg name="instreth" bitsize="32" regnum="3267"/>
  <reg name="mvendorid" bitsize="32" regnum="3922"/>
  <reg name="marchid" bitsize="32" regnum="3923"/>
  <reg name="mimpid" bitsize="32" regnum="3924"/>
  <reg name="mhartid" bitsize="32" regnum="3925"/>
  <reg name="mconfigptr" bitsize="32" regnum="3926"/>
</feature>
"#;

/// Read a RISC-V or ESP32-C3 CSR without side effects on the hart.
pub fn read_csr(soc: &mut Esp32c3, csr: u16) -> Option<u32> {
    if let Some(v) = soc.hart.csr_peek(csr) {
        return Some(v);
    }
    soc.bus.csr_cycles(soc.hart.elapsed_cycles());
    soc.bus.csr_read(csr)
}

/// Write a RISC-V or ESP32-C3 CSR from the debugger.
pub fn write_csr(soc: &mut Esp32c3, csr: u16, value: u32) -> bool {
    if soc.hart.csr_poke(csr, value) {
        return true;
    }
    soc.bus.csr_cycles(soc.hart.elapsed_cycles());
    soc.bus.csr_write(csr, value)
}

/// Look up a target description XML annex by name.
pub(crate) fn xml_annex(annex: &[u8]) -> Option<&'static [u8]> {
    match annex {
        b"target.xml" => Some(TARGET_XML.as_bytes()),
        b"riscv-32bit-cpu.xml" => Some(CPU_XML.as_bytes()),
        b"riscv-32bit-csr.xml" => Some(CSR_XML.as_bytes()),
        _ => None,
    }
}
