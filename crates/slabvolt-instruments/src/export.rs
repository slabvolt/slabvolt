//! Logic analyser waveform export: IEEE 1364 VCD and sigrok `.sr` session
//! archives (roadmap B5, `docs/design/buses.md` §5).

use std::io::{self, Write};

use crate::logic::{LogicAnalyser, LogicChannel};
use crate::signal::Signal;

impl LogicAnalyser {
    /// Export all captured channels as an IEEE 1364 VCD file suitable for
    /// GTKWave and PulseView.
    ///
    /// # Errors
    /// Returns any I/O error from `w`.
    pub fn write_vcd(&self, w: &mut impl Write) -> io::Result<()> {
        writeln!(w, "$version Slabvolt logic analyser $end")?;
        writeln!(w, "$timescale 1ps $end")?;
        writeln!(w, "$scope module logic $end")?;

        let ids: Vec<String> = (0..self.channels.len()).map(vcd_id).collect();
        for (ch, id) in self.channels.iter().zip(&ids) {
            let name = sanitize_channel_name(&ch.signal);
            writeln!(w, "$var wire 1 {id} {name} $end")?;
        }

        writeln!(w, "$upscope $end")?;
        writeln!(w, "$enddefinitions $end")?;

        let t_start = self
            .channels
            .iter()
            .filter_map(|c| c.initial.map(|(t, _)| t))
            .fold(f64::INFINITY, f64::min);
        let t0_ps = if t_start.is_finite() && t_start > 0.0 {
            secs_to_ps(t_start)
        } else {
            0
        };

        writeln!(w, "#{t0_ps}")?;
        writeln!(w, "$dumpvars")?;
        for (ch, id) in self.channels.iter().zip(&ids) {
            let bit = match ch.initial {
                Some((_, true)) => '1',
                Some((_, false)) => '0',
                None => 'x',
            };
            writeln!(w, "{bit}{id}")?;
        }
        writeln!(w, "$end")?;

        let mut events: Vec<(u64, usize, bool)> = Vec::new();
        for (idx, ch) in self.channels.iter().enumerate() {
            for &(t, state) in &ch.edges {
                events.push((secs_to_ps(t), idx, state));
            }
        }
        events.sort_by_key(|&(t_ps, idx, _)| (t_ps, idx));

        let mut i = 0;
        while i < events.len() {
            let t_ps = events[i].0;
            writeln!(w, "#{t_ps}")?;
            while i < events.len() && events[i].0 == t_ps {
                let (_, idx, state) = events[i];
                let bit = if state { '1' } else { '0' };
                writeln!(w, "{bit}{}", ids[idx])?;
                i += 1;
            }
        }

        Ok(())
    }

    /// Export all captured channels as a GTKWave / Surfer FST binary
    /// waveform file (1 ps timescale, matching [`Self::write_vcd`]).
    ///
    /// # Errors
    /// Returns any I/O error from `w`.
    pub fn write_fst(&self, w: &mut impl Write) -> io::Result<()> {
        use slabvolt_analog::fst::{FstHeader, FstSignal, FstValue, FstVarKind, write_fst};

        let names: Vec<String> = self
            .channels
            .iter()
            .map(|ch| sanitize_channel_name(&ch.signal))
            .collect();

        let t_start = self
            .channels
            .iter()
            .filter_map(|c| c.initial.map(|(t, _)| t))
            .fold(f64::INFINITY, f64::min);
        let has_samples = t_start.is_finite();
        let t0_ps = if has_samples && t_start > 0.0 {
            secs_to_ps(t_start)
        } else {
            0
        };

        let mut times: Vec<u64> = Vec::new();
        if has_samples {
            times.push(t0_ps);
            for ch in &self.channels {
                for &(t, _) in &ch.edges {
                    let t_ps = secs_to_ps(t);
                    if t_ps >= t0_ps {
                        times.push(t_ps);
                    }
                }
            }
            times.sort_unstable();
            times.dedup();
        }

        let mut signals: Vec<FstSignal<'_>> = Vec::with_capacity(self.channels.len());
        for (ch, name) in self.channels.iter().zip(&names) {
            let mut initial = match ch.initial {
                Some((_, true)) => FstValue::Bit(b'1'),
                Some((_, false)) => FstValue::Bit(b'0'),
                None => FstValue::Bit(b'x'),
            };
            let mut changes: Vec<(usize, FstValue)> = Vec::new();
            if has_samples {
                for &(t, state) in &ch.edges {
                    let t_ps = secs_to_ps(t);
                    let Ok(ti) = times.binary_search(&t_ps) else {
                        continue;
                    };
                    let val = FstValue::Bit(if state { b'1' } else { b'0' });
                    if ti == 0 {
                        initial = val;
                    } else if let Some(last) = changes.last_mut()
                        && last.0 == ti
                    {
                        last.1 = val;
                    } else {
                        changes.push((ti, val));
                    }
                }
            }
            signals.push(FstSignal {
                name: name.as_str(),
                kind: FstVarKind::Wire,
                initial,
                changes,
            });
        }

        let header = FstHeader {
            scope: "logic",
            version: concat!("Slabvolt ", env!("CARGO_PKG_VERSION")),
            date: "Slabvolt",
            timescale_exponent: -12,
        };
        write_fst(w, &header, &times, &signals)
    }

    /// Export all captured channels as a sigrok `.sr` session archive (version 2
    /// ZIP with `version`, `metadata`, and packed `logic-1-1` samples) sampled
    /// uniformly at `sample_rate_hz`.
    ///
    /// # Errors
    /// Returns [`io::ErrorKind::InvalidInput`] if `sample_rate_hz` is not
    /// finite and positive, or any I/O error from `w`.
    pub fn write_sigrok_sr(&self, sample_rate_hz: f64, w: &mut impl Write) -> io::Result<()> {
        if !sample_rate_hz.is_finite() || sample_rate_hz <= 0.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("sample_rate_hz must be finite and positive, got {sample_rate_hz}"),
            ));
        }

        let n_probes = self.channels.len();
        let unitsize = n_probes.div_ceil(8).max(1);

        let mut metadata = String::new();
        metadata.push_str("[global]\nsigrok version=0.5.2\n\n[device 1]\n");
        metadata.push_str("capturefile=logic-1\n");
        metadata.push_str(&format!("total probes={n_probes}\n"));
        metadata.push_str(&format!("samplerate={}\n", format_sigrok_rate(sample_rate_hz)));
        metadata.push_str(&format!("unitsize={unitsize}\n"));
        for (idx, ch) in self.channels.iter().enumerate() {
            let name = sanitize_channel_name(&ch.signal);
            metadata.push_str(&format!("probe{}={name}\n", idx + 1));
        }

        let logic_data = pack_sigrok_samples(&self.channels, sample_rate_hz, unitsize);

        write_stored_zip(
            w,
            &[
                ("version", b"2"),
                ("metadata", metadata.as_bytes()),
                ("logic-1-1", &logic_data),
            ],
        )
    }

    /// Export as a sigrok `.sr` session archive using this analyser's configured
    /// sample clock (or `fallback_rate_hz` when ideal / unclocked).
    ///
    /// # Errors
    /// Returns [`io::ErrorKind::InvalidInput`] if the effective rate is not
    /// finite and positive, or any I/O error from `w`.
    pub fn write_sigrok_sr_auto(&self, fallback_rate_hz: f64, w: &mut impl Write) -> io::Result<()> {
        let rate = self.period.map_or(fallback_rate_hz, |p| 1.0 / p);
        self.write_sigrok_sr(rate, w)
    }
}

fn secs_to_ps(t: f64) -> u64 {
    if t <= 0.0 || !t.is_finite() {
        0
    } else {
        (t * 1e12).round() as u64
    }
}

fn sanitize_channel_name(sig: &Signal) -> String {
    let raw = sig.to_string();
    let trimmed = raw.strip_prefix("d(").and_then(|s| s.strip_suffix(')')).unwrap_or(&raw);
    let clean: String = trimmed
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let clean = clean.trim_matches('_');
    if clean.is_empty() {
        "ch".to_owned()
    } else {
        clean.to_owned()
    }
}

fn vcd_id(mut i: usize) -> String {
    let mut s = String::new();
    loop {
        s.push((b'!' + (i % 94) as u8) as char);
        i /= 94;
        if i == 0 {
            break s;
        }
    }
}

fn format_sigrok_rate(hz: f64) -> String {
    let rounded = hz.round() as u64;
    if rounded >= 1_000_000 && rounded.is_multiple_of(1_000_000) {
        format!("{} MHz", rounded / 1_000_000)
    } else if rounded >= 1_000 && rounded.is_multiple_of(1_000) {
        format!("{} kHz", rounded / 1_000)
    } else {
        format!("{rounded} Hz")
    }
}

fn pack_sigrok_samples(channels: &[LogicChannel], sample_rate_hz: f64, unitsize: usize) -> Vec<u8> {
    if channels.is_empty() {
        return Vec::new();
    }
    let t_start = channels
        .iter()
        .filter_map(|c| c.initial.map(|(t, _)| t))
        .fold(f64::INFINITY, f64::min);
    if !t_start.is_finite() {
        return Vec::new();
    }
    let t_end = channels
        .iter()
        .filter_map(|c| c.edges.last().map(|(t, _)| *t).or_else(|| c.initial.map(|(t, _)| t)))
        .fold(t_start, f64::max);

    let dt = 1.0 / sample_rate_hz;
    let span = (t_end - t_start).max(0.0);
    let n_samples = ((span * sample_rate_hz).ceil() as usize).saturating_add(2);

    let mut cursors: Vec<usize> = vec![0; channels.len()];
    let mut states: Vec<bool> = channels.iter().map(|c| c.initial.is_some_and(|(_, s)| s)).collect();

    let mut buf = Vec::with_capacity(n_samples * unitsize);
    let mut word = vec![0u8; unitsize];
    for k in 0..n_samples {
        let t = t_start + k as f64 * dt;
        word.fill(0);
        for (i, ch) in channels.iter().enumerate() {
            while let Some(&(te, s)) = ch.edges.get(cursors[i]) {
                if te <= t + 1e-15 {
                    states[i] = s;
                    cursors[i] += 1;
                } else {
                    break;
                }
            }
            if states[i] {
                word[i / 8] |= 1u8 << (i % 8);
            }
        }
        buf.extend_from_slice(&word);
    }
    buf
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn write_stored_zip(w: &mut impl Write, entries: &[(&str, &[u8])]) -> io::Result<()> {
    struct EntryMeta {
        name: Vec<u8>,
        crc: u32,
        size: u32,
        offset: u32,
    }

    let mut metas = Vec::with_capacity(entries.len());
    let mut offset: u32 = 0;

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let size = u32::try_from(data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "sigrok capture exceeds 4 GiB ZIP limit"))?;
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "entry name too long"))?;

        w.write_all(b"PK\x03\x04")?;
        w.write_all(&20u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&crc.to_le_bytes())?;
        w.write_all(&size.to_le_bytes())?;
        w.write_all(&size.to_le_bytes())?;
        w.write_all(&name_len.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(name_bytes)?;
        w.write_all(data)?;

        metas.push(EntryMeta {
            name: name_bytes.to_vec(),
            crc,
            size,
            offset,
        });
        offset = offset
            .checked_add(30 + u32::from(name_len) + size)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "ZIP offset overflow"))?;
    }

    let cd_start = offset;
    let mut cd_size: u32 = 0;

    for m in &metas {
        let name_len = m.name.len() as u16;
        w.write_all(b"PK\x01\x02")?;
        w.write_all(&20u16.to_le_bytes())?;
        w.write_all(&20u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&m.crc.to_le_bytes())?;
        w.write_all(&m.size.to_le_bytes())?;
        w.write_all(&m.size.to_le_bytes())?;
        w.write_all(&name_len.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&0u32.to_le_bytes())?;
        w.write_all(&m.offset.to_le_bytes())?;
        w.write_all(&m.name)?;
        cd_size += 46 + u32::from(name_len);
    }

    let count = metas.len() as u16;
    w.write_all(b"PK\x05\x06")?;
    w.write_all(&0u16.to_le_bytes())?;
    w.write_all(&0u16.to_le_bytes())?;
    w.write_all(&count.to_le_bytes())?;
    w.write_all(&count.to_le_bytes())?;
    w.write_all(&cd_size.to_le_bytes())?;
    w.write_all(&cd_start.to_le_bytes())?;
    w.write_all(&0u16.to_le_bytes())?;

    Ok(())
}
