// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Self-contained, offline interactive HTML bill of materials (#139).
//!
//! Emits a single HTML document with zero external URLs, CDNs, or network
//! requests, styled in Slabvolt's brand palette (`#060608`, `#4e4e54`,
//! `#26262a`, `#ff5a14`, monospace, sharp corners, no gradients/shadows).

use std::fmt::Write as _;

use crate::Bom;

/// One pin marker on an [`HtmlSymbol`].
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlPin {
    /// Pin name or number.
    pub name: String,
    /// World X coordinate.
    pub x: f32,
    /// World Y coordinate.
    pub y: f32,
}

/// One component rectangle on an [`HtmlSchematic`].
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlSymbol {
    /// Reference designator (matches BOM line references).
    pub refdes: String,
    /// Short value or part label.
    pub label: String,
    /// Top-left X coordinate.
    pub x: f32,
    /// Top-left Y coordinate.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
    /// Pin positions.
    pub pins: Vec<HtmlPin>,
}

/// One wire polyline on an [`HtmlSchematic`].
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlWire {
    /// Net name.
    pub net: String,
    /// Polyline vertices `[x, y]`.
    pub points: Vec<[f32; 2]>,
}

/// Optional schematic geometry embedded as an interactive inline SVG.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HtmlSchematic {
    /// Canvas width.
    pub width: f32,
    /// Canvas height.
    pub height: f32,
    /// Placed symbols.
    pub symbols: Vec<HtmlSymbol>,
    /// Routed wires.
    pub wires: Vec<HtmlWire>,
}

/// Render `bom` as a self-contained offline interactive HTML page.
#[must_use]
pub fn render_html(bom: &Bom, schematic: Option<&HtmlSchematic>) -> String {
    let title = bom.title.as_deref().unwrap_or("Slabvolt BOM");
    let circuit_hash = fnv1a_64_hex(bom);
    let total_qty: u64 = bom.lines.iter().map(|l| u64::from(l.quantity)).sum();
    let total_zar = Bom::format_zar(bom.total_zar_cents());
    let json_data = build_bom_json(bom, &circuit_hash);
    let svg_markup = schematic.map(render_schematic_svg).unwrap_or_default();

    let mut out = String::with_capacity(16_384);
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n");
    out.push_str("<title>");
    escape_html(&mut out, title);
    out.push_str(" — Slabvolt BOM</title>\n<style>\n");
    out.push_str(CSS);
    out.push_str("\n</style>\n</head>\n<body>\n<header class=\"hdr\">\n");
    out.push_str("  <div class=\"hdr-top\">\n    <div><span class=\"brand\">SLABVOLT</span> <span class=\"sep\">/</span> <h1 class=\"title\">");
    escape_html(&mut out, title);
    out.push_str("</h1></div>\n    <div class=\"meta\">OFFLINE INTERACTIVE BOM &middot; HASH <code id=\"bom-hash\">");
    out.push_str(&circuit_hash);
    out.push_str("</code></div>\n  </div>\n");
    out.push_str("  <div class=\"stats\">\n");
    let _ = writeln!(
        out,
        "    <div class=\"stat\"><span class=\"k\">LINES</span><span class=\"v\">{}</span></div>",
        bom.lines.len()
    );
    let _ = writeln!(
        out,
        "    <div class=\"stat\"><span class=\"k\">PARTS</span><span class=\"v\">{total_qty}</span></div>"
    );
    out.push_str("    <div class=\"stat\"><span class=\"k\">PICKED</span><span class=\"v\" id=\"picked-count\">0 / ");
    let _ = writeln!(out, "{}</span></div>", bom.lines.len());
    out.push_str("    <div class=\"stat\"><span class=\"k\">EST. TOTAL</span><span class=\"v accent\">");
    escape_html(&mut out, &total_zar);
    out.push_str("</span></div>\n  </div>\n");
    if !bom.supplies.is_empty() {
        out.push_str("  <div class=\"rails\">");
        for s in &bom.supplies {
            out.push_str("<span class=\"rail\">");
            escape_html(&mut out, &s.reference);
            let _ = write!(out, " {:.2}V &rarr; ", s.volts);
            escape_html(&mut out, &s.rail);
            out.push_str(" / ");
            escape_html(&mut out, &s.ground);
            out.push_str("</span>");
        }
        out.push_str("</div>\n");
    }
    out.push_str("</header>\n<main class=\"main\">\n");
    out.push_str("  <div class=\"toolbar no-print\">\n");
    out.push_str("    <input id=\"q\" type=\"search\" placeholder=\"FILTER REF, PART, VALUE, FOOTPRINT, MPN, LCSC...\" autocomplete=\"off\">\n");
    out.push_str("    <button id=\"btn-group\" type=\"button\" class=\"btn active\">GROUPED</button>\n");
    out.push_str("    <button id=\"btn-ungroup\" type=\"button\" class=\"btn\">BY REF</button>\n");
    out.push_str("    <button id=\"btn-clear-sel\" type=\"button\" class=\"btn\">CLEAR HIGHLIGHT</button>\n");
    out.push_str("    <button id=\"btn-reset\" type=\"button\" class=\"btn\">RESET CHECKS</button>\n");
    out.push_str("    <button id=\"btn-print\" type=\"button\" class=\"btn\">PRINT</button>\n");
    out.push_str("  </div>\n");
    if !svg_markup.is_empty() {
        out.push_str("  <section class=\"sch-panel\">\n    <div class=\"panel-hdr\">SCHEMATIC MAP <span class=\"dim\">(CLICK PART OR ROW TO HIGHLIGHT)</span></div>\n    <div class=\"sch-wrap\">");
        out.push_str(&svg_markup);
        out.push_str("</div>\n  </section>\n");
    }
    out.push_str("  <section class=\"tbl-panel\">\n    <table id=\"bom-table\">\n      <thead>\n        <tr>\n");
    out.push_str("          <th class=\"col-chk\">OK</th>\n");
    out.push_str("          <th data-col=\"refs\" class=\"sortable\">DESIGNATORS</th>\n");
    out.push_str("          <th data-col=\"part_id\" class=\"sortable\">PART ID</th>\n");
    out.push_str("          <th data-col=\"value\" class=\"sortable\">VALUE</th>\n");
    out.push_str("          <th data-col=\"footprint\" class=\"sortable\">FOOTPRINT</th>\n");
    out.push_str("          <th data-col=\"mpn\" class=\"sortable\">MPN</th>\n");
    out.push_str("          <th data-col=\"lcsc\" class=\"sortable\">LCSC</th>\n");
    out.push_str("          <th data-col=\"qty\" class=\"sortable num\">QTY</th>\n");
    out.push_str("          <th data-col=\"unit_cents\" class=\"sortable num\">UNIT (ZAR)</th>\n");
    out.push_str("          <th data-col=\"line_cents\" class=\"sortable num\">LINE (ZAR)</th>\n");
    out.push_str("        </tr>\n      </thead>\n      <tbody id=\"bom-body\">\n");
    // Server-rendered static rows so the page works even if JS is disabled or printed raw.
    for (idx, line) in bom.lines.iter().enumerate() {
        let refs = line.references.join(", ");
        let unit = line
            .unit_price_zar_cents
            .map(Bom::format_zar)
            .unwrap_or_else(|| "-".into());
        let total = line
            .unit_price_zar_cents
            .map(|c| Bom::format_zar(c * u64::from(line.quantity)))
            .unwrap_or_else(|| "-".into());
        let _ = write!(out, "        <tr data-idx=\"{idx}\" data-refs=\"");
        escape_html(&mut out, &refs);
        out.push_str(
            "\">\n          <td class=\"col-chk\"><input type=\"checkbox\" aria-label=\"Picked\"></td>\n          <td>",
        );
        escape_html(&mut out, &refs);
        out.push_str("</td><td>");
        escape_html(&mut out, &line.part_id);
        out.push_str("</td><td>");
        escape_html(&mut out, &line.value);
        out.push_str("</td><td>");
        escape_html(&mut out, line.footprint.as_deref().unwrap_or("-"));
        out.push_str("</td><td>");
        escape_html(&mut out, &line.mpn);
        out.push_str("</td><td>");
        escape_html(&mut out, line.lcsc.as_deref().unwrap_or("-"));
        let _ = write!(out, "</td><td class=\"num\">{}</td><td class=\"num\">", line.quantity);
        escape_html(&mut out, &unit);
        out.push_str("</td><td class=\"num\">");
        escape_html(&mut out, &total);
        out.push_str("</td>\n        </tr>\n");
    }
    out.push_str("      </tbody>\n    </table>\n  </section>\n</main>\n");
    out.push_str("<script id=\"bom-data\" type=\"application/json\">");
    out.push_str(&json_data);
    out.push_str("</script>\n<script>\n");
    out.push_str(JS);
    out.push_str("\n</script>\n</body>\n</html>\n");
    out
}

fn render_schematic_svg(sch: &HtmlSchematic) -> String {
    let w = sch.width.max(120.0);
    let h = sch.height.max(80.0);
    let mut svg = String::with_capacity(4096);
    let _ = write!(
        svg,
        "<svg id=\"bom-svg\" viewBox=\"0 0 {w:.1} {h:.1}\" role=\"img\" aria-label=\"Schematic map\">",
    );
    svg.push_str("<g class=\"wires\">");
    for wire in &sch.wires {
        if wire.points.len() < 2 {
            continue;
        }
        svg.push_str("<polyline class=\"wire\" data-net=\"");
        escape_html(&mut svg, &wire.net);
        svg.push_str("\" points=\"");
        for (i, [x, y]) in wire.points.iter().enumerate() {
            if i > 0 {
                svg.push(' ');
            }
            let _ = write!(svg, "{x:.1},{y:.1}");
        }
        svg.push_str("\"/>");
    }
    svg.push_str("</g><g class=\"symbols\">");
    for sym in &sch.symbols {
        svg.push_str("<g class=\"sym\" data-ref=\"");
        escape_html(&mut svg, &sym.refdes);
        svg.push_str("\">");
        let _ = write!(
            svg,
            "<rect class=\"sym-body\" x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\"/>",
            sym.x, sym.y, sym.w, sym.h
        );
        for pin in &sym.pins {
            let _ = write!(
                svg,
                "<circle class=\"sym-pin\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"2.0\"/>",
                pin.x, pin.y
            );
        }
        let tx = sym.x + sym.w * 0.5;
        let ty = (sym.y - 4.0).max(10.0);
        let _ = write!(
            svg,
            "<text class=\"sym-ref\" x=\"{tx:.1}\" y=\"{ty:.1}\" text-anchor=\"middle\">"
        );
        escape_html(&mut svg, &sym.refdes);
        svg.push_str("</text></g>");
    }
    svg.push_str("</g></svg>");
    svg
}

fn build_bom_json(bom: &Bom, hash: &str) -> String {
    let mut j = String::with_capacity(2048);
    j.push_str("{\"hash\":\"");
    j.push_str(hash);
    j.push_str("\",\"lines\":[");
    for (i, l) in bom.lines.iter().enumerate() {
        if i > 0 {
            j.push(',');
        }
        j.push_str("{\"refs\":[");
        for (ri, r) in l.references.iter().enumerate() {
            if ri > 0 {
                j.push(',');
            }
            push_json_str(&mut j, r);
        }
        j.push_str("],\"part_id\":");
        push_json_str(&mut j, &l.part_id);
        j.push_str(",\"value\":");
        push_json_str(&mut j, &l.value);
        j.push_str(",\"footprint\":");
        push_json_str(&mut j, l.footprint.as_deref().unwrap_or(""));
        j.push_str(",\"manufacturer\":");
        push_json_str(&mut j, &l.manufacturer);
        j.push_str(",\"mpn\":");
        push_json_str(&mut j, &l.mpn);
        j.push_str(",\"lcsc\":");
        push_json_str(&mut j, l.lcsc.as_deref().unwrap_or(""));
        j.push_str(",\"supplier\":");
        push_json_str(&mut j, l.supplier.as_deref().unwrap_or(""));
        j.push_str(",\"sku\":");
        push_json_str(&mut j, l.sku.as_deref().unwrap_or(""));
        let _ = write!(j, ",\"qty\":{}", l.quantity);
        match l.unit_price_zar_cents {
            Some(c) => {
                let _ = write!(j, ",\"unit_cents\":{c},\"line_cents\":{}", c * u64::from(l.quantity));
            }
            None => j.push_str(",\"unit_cents\":null,\"line_cents\":null"),
        }
        j.push('}');
    }
    j.push_str("]}");
    j
}

pub(crate) fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Prevent </script> or <!-- breakout inside <script> tags.
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn escape_html(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

fn fnv1a_64_hex(bom: &Bom) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    if let Some(t) = &bom.title {
        feed(t.as_bytes());
    }
    for l in &bom.lines {
        feed(l.part_id.as_bytes());
        feed(l.mpn.as_bytes());
        for r in &l.references {
            feed(r.as_bytes());
        }
    }
    format!("{h:016x}")
}

const CSS: &str = r#"*{box-sizing:border-box}
html,body{margin:0;padding:0;background:#060608;color:#e6e6ea;font:13px/1.45 ui-monospace,"JetBrains Mono","Cascadia Mono","SFMono-Regular",Menlo,Consolas,monospace}
.hdr{border-bottom:1px solid #4e4e54;padding:16px 20px;background:#060608}
.hdr-top{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:baseline;gap:12px}
.brand{color:#ff5a14;font-weight:700;letter-spacing:.08em}
.sep{color:#4e4e54}
.title{display:inline;margin:0;font-size:16px;font-weight:700;color:#e6e6ea}
.meta{font-size:11px;color:#a0a0a8;letter-spacing:.04em}
.stats{display:flex;flex-wrap:wrap;gap:1px;margin-top:12px;border:1px solid #4e4e54;background:#4e4e54}
.stat{flex:1 1 130px;background:#060608;padding:8px 12px;display:flex;justify-content:space-between;align-items:baseline}
.stat .k{font-size:11px;color:#a0a0a8;letter-spacing:.06em}
.stat .v{font-size:14px;font-weight:700}
.accent{color:#ff5a14}
.rails{margin-top:8px;display:flex;flex-wrap:wrap;gap:8px;font-size:11px;color:#a0a0a8}
.rail{border:1px solid #26262a;padding:2px 6px;border-radius:1px}
.main{padding:16px 20px;display:flex;flex-direction:column;gap:16px}
.toolbar{display:flex;flex-wrap:wrap;gap:8px;align-items:center}
#q{flex:1 1 260px;background:#060608;color:#e6e6ea;border:1px solid #4e4e54;border-radius:1px;padding:7px 10px;font:inherit;outline:none}
#q:focus{border-color:#ff5a14}
.btn{background:#060608;color:#e6e6ea;border:1px solid #4e4e54;border-radius:1px;padding:7px 11px;font:inherit;font-size:11px;letter-spacing:.05em;cursor:pointer}
.btn:hover,.btn.active{background:#e6e6ea;color:#060608;border-color:#e6e6ea}
.btn.active{background:#ff5a14;color:#060608;border-color:#ff5a14}
.sch-panel,.tbl-panel{border:1px solid #4e4e54;border-radius:1px;background:#060608}
.panel-hdr{padding:8px 12px;border-bottom:1px solid #26262a;font-size:11px;letter-spacing:.06em;font-weight:700}
.dim{color:#a0a0a8;font-weight:400}
.sch-wrap{padding:12px;overflow:auto;max-height:360px}
#bom-svg{width:100%;height:auto;max-height:320px;display:block}
.wire{fill:none;stroke:#4e4e54;stroke-width:1.4}
.sym{cursor:pointer}
.sym-body{fill:#0c0c10;stroke:#a0a0a8;stroke-width:1.4}
.sym-pin{fill:#4e4e54}
.sym-ref{fill:#e6e6ea;font-size:9px;font-family:inherit}
.sym:hover .sym-body,.sym.hi .sym-body{fill:#ff5a14;stroke:#ff5a14}
.sym:hover .sym-ref,.sym.hi .sym-ref{fill:#ff5a14;font-weight:700}
table{width:100%;border-collapse:collapse;font-size:12px}
th,td{padding:8px 10px;border-bottom:1px solid #26262a;text-align:left;vertical-align:top}
thead th{border-bottom:1px solid #4e4e54;font-size:11px;letter-spacing:.05em;color:#a0a0a8;user-select:none;white-space:nowrap}
thead th.sortable{cursor:pointer}
thead th.sortable:hover{background:#e6e6ea;color:#060608}
thead th.sort-asc::after{content:" ^";color:#ff5a14}
thead th.sort-desc::after{content:" v";color:#ff5a14}
tbody tr{cursor:pointer}
tbody tr:hover{background:#e6e6ea;color:#060608}
tbody tr.hi{background:#ff5a14;color:#060608}
tbody tr.picked td{opacity:.55;text-decoration:line-through}
tbody tr.picked td.col-chk{opacity:1;text-decoration:none}
.num{text-align:right;white-space:nowrap}
.col-chk{width:40px;text-align:center}
input[type=checkbox]{accent-color:#ff5a14;cursor:pointer}
@media print{html,body{background:#fff;color:#000;font-size:10px}.no-print{display:none!important}.hdr,.sch-panel,.tbl-panel,.stats{border-color:#000;background:#fff}.stat{background:#fff;color:#000}.accent,.brand{color:#000}th,td{border-color:#666;color:#000}tbody tr.picked td{opacity:1;text-decoration:none}.wire{stroke:#444}.sym-body{fill:#fff;stroke:#000}.sym-ref{fill:#000}}"#;

const JS: &str = r#"(function(){
const dataEl=document.getElementById('bom-data');
if(!dataEl)return;
const data=JSON.parse(dataEl.textContent||'{}');
const storeKey='slabvolt-bom-'+data.hash;
let picked={};
try{picked=JSON.parse(localStorage.getItem(storeKey)||'{}')||{};}catch(_){picked={};}
let grouped=true,query='',sortCol='refs',sortDir=1,selectedRefs=new Set();
const tbody=document.getElementById('bom-body');
const pickedEl=document.getElementById('picked-count');
const qEl=document.getElementById('q');
const btnGroup=document.getElementById('btn-group');
const btnUngroup=document.getElementById('btn-ungroup');
const btnClear=document.getElementById('btn-clear-sel');
const btnReset=document.getElementById('btn-reset');
const btnPrint=document.getElementById('btn-print');
function save(){try{localStorage.setItem(storeKey,JSON.stringify(picked));}catch(_){}}
function fmtZar(c){return c==null?'-':'R '+(c/100).toFixed(2);}
function esc(s){return String(s==null?'':s).replace(/[&<>"']/g,m=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[m]));}
function buildRows(){
  const out=[];
  for(const l of data.lines){
    if(grouped){
      out.push({key:'g:'+l.part_id+':'+l.mpn,refs:l.refs,refsStr:l.refs.join(', '),part_id:l.part_id,value:l.value,footprint:l.footprint,mpn:l.mpn,lcsc:l.lcsc,qty:l.qty,unit_cents:l.unit_cents,line_cents:l.line_cents});
    }else{
      for(const r of l.refs){
        out.push({key:'r:'+r,refs:[r],refsStr:r,part_id:l.part_id,value:l.value,footprint:l.footprint,mpn:l.mpn,lcsc:l.lcsc,qty:1,unit_cents:l.unit_cents,line_cents:l.unit_cents});
      }
    }
  }
  return out;
}
function syncSvg(){
  document.querySelectorAll('#bom-svg .sym').forEach(g=>{
    const r=g.getAttribute('data-ref');
    g.classList.toggle('hi',selectedRefs.has(r));
  });
}
function render(){
  let rows=buildRows();
  const totalRows=rows.length;
  const doneRows=rows.filter(r=>!!picked[r.key]).length;
  if(pickedEl)pickedEl.textContent=doneRows+' / '+totalRows;
  if(query){
    const ql=query.toLowerCase();
    rows=rows.filter(r=>(r.refsStr+' '+r.part_id+' '+r.value+' '+r.footprint+' '+r.mpn+' '+r.lcsc).toLowerCase().includes(ql));
  }
  rows.sort((a,b)=>{
    const k=sortCol==='refs'?'refsStr':sortCol;
    const va=a[k],vb=b[k];
    if(typeof va==='number'||typeof vb==='number'){return((va??-1)-(vb??-1))*sortDir;}
    return String(va||'').localeCompare(String(vb||''),undefined,{numeric:true,sensitivity:'base'})*sortDir;
  });
  tbody.innerHTML=rows.map(r=>{
    const isPicked=!!picked[r.key];
    const isHi=r.refs.some(x=>selectedRefs.has(x));
    const cls=[isPicked?'picked':'',isHi?'hi':''].filter(Boolean).join(' ');
    return '<tr class="'+cls+'" data-key="'+esc(r.key)+'" data-refs="'+esc(r.refs.join(','))+'">'
      +'<td class="col-chk"><input type="checkbox"'+(isPicked?' checked':'')+' aria-label="Picked"></td>'
      +'<td>'+esc(r.refsStr)+'</td>'
      +'<td>'+esc(r.part_id)+'</td>'
      +'<td>'+esc(r.value)+'</td>'
      +'<td>'+esc(r.footprint||'-')+'</td>'
      +'<td>'+esc(r.mpn)+'</td>'
      +'<td>'+esc(r.lcsc||'-')+'</td>'
      +'<td class="num">'+r.qty+'</td>'
      +'<td class="num">'+fmtZar(r.unit_cents)+'</td>'
      +'<td class="num">'+fmtZar(r.line_cents)+'</td>'
      +'</tr>';
  }).join('');
  document.querySelectorAll('thead th.sortable').forEach(th=>{
    th.classList.remove('sort-asc','sort-desc');
    if(th.dataset.col===sortCol)th.classList.add(sortDir>0?'sort-asc':'sort-desc');
  });
  syncSvg();
}
tbody.addEventListener('change',e=>{
  if(e.target.type==='checkbox'){
    const tr=e.target.closest('tr');
    if(!tr)return;
    picked[tr.dataset.key]=e.target.checked;
    save();render();
  }
});
tbody.addEventListener('click',e=>{
  if(e.target.type==='checkbox')return;
  const tr=e.target.closest('tr');
  if(!tr)return;
  const refs=(tr.dataset.refs||'').split(',').filter(Boolean);
  const allSelected=refs.length>0&&refs.every(r=>selectedRefs.has(r));
  selectedRefs.clear();
  if(!allSelected)refs.forEach(r=>selectedRefs.add(r));
  render();
});
document.querySelectorAll('#bom-svg .sym').forEach(g=>{
  g.addEventListener('click',()=>{
    const r=g.getAttribute('data-ref');
    if(!r)return;
    if(selectedRefs.has(r)&&selectedRefs.size===1){selectedRefs.clear();}else{selectedRefs.clear();selectedRefs.add(r);}
    render();
  });
});
document.querySelectorAll('thead th.sortable').forEach(th=>{
  th.addEventListener('click',()=>{
    const c=th.dataset.col;
    if(sortCol===c){sortDir=-sortDir;}else{sortCol=c;sortDir=1;}
    render();
  });
});
if(qEl)qEl.addEventListener('input',e=>{query=e.target.value.trim();render();});
if(btnGroup)btnGroup.addEventListener('click',()=>{grouped=true;btnGroup.classList.add('active');btnUngroup.classList.remove('active');render();});
if(btnUngroup)btnUngroup.addEventListener('click',()=>{grouped=false;btnUngroup.classList.add('active');btnGroup.classList.remove('active');render();});
if(btnClear)btnClear.addEventListener('click',()=>{selectedRefs.clear();render();});
if(btnReset)btnReset.addEventListener('click',()=>{picked={};save();render();});
if(btnPrint)btnPrint.addEventListener('click',()=>{window.print();});
render();
})();"#;
