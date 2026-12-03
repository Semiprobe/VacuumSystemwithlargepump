//! Demo simulator for the Agilent rig (see hardware/mod.rs for the plumbing).
//!
//! Chamber pressure moves on a log scale toward a target set by which valves
//! are open and what is running, so it reads naturally from atmosphere down
//! to high vacuum. Turbo speed and temperature follow first-order lags.
//! The timings are shortened so a full pumpdown takes a couple of minutes.

use super::{Hardware, Outputs, TurboReading, Valve};
use crate::settings::{GaugeType, Settings};
use crate::state::TurboState;
use anyhow::{bail, Result};
use async_trait::async_trait;
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct DemoInner {
    last_tick:     Instant,
    /// log10(mbar). Atmosphere ≈ 3.
    log_pressure:  f64,
    /// Foreline (backing line) pressure, log10(mbar).
    log_foreline:  f64,
    /// The rig has a foreline gauge (Settings).
    has_foreline:  bool,
    speed_pct:     f64,
    temp_c:        f64,
    turbo_powered: bool,
    out:           Outputs,
    /// Which valves the configured rig has (Settings), so demo mode behaves
    /// like it: an absent valve cannot be switched, and without a backing
    /// valve the turbo exhaust is pumped whenever the scroll runs.
    fitted:        [bool; 4],
    /// Soft start (Settings): the turbo runs up several times more slowly.
    soft_start:    bool,
    /// Settings name an AGC-100 (not an XGS-600) as the gauge controller.
    agc_fitted:    bool,
    agc:           DemoAgc,
}

#[derive(Clone)]
pub struct DemoHardware {
    inner: Arc<Mutex<DemoInner>>,
}

impl DemoHardware {
    pub fn new(set: &Settings) -> Self {
        Self {
            inner: Arc::new(Mutex::new(DemoInner {
                last_tick:     Instant::now(),
                log_pressure:  3.0,
                log_foreline:  3.0,
                has_foreline:  set.has_foreline(),
                speed_pct:     0.0,
                temp_c:        25.0,
                turbo_powered: false,
                out:           Outputs::default(),
                fitted:        Valve::ALL.map(|v| set.fitted(v)),
                soft_start:    set.turbo_soft_start,
                agc_fitted:    set.gauge_type == GaugeType::Agc100,
                agc:           DemoAgc::new(),
            })),
        }
    }

    /// Advance the simulation by the wall time since the last call.
    fn tick(&self) {
        let mut s = self.inner.lock().unwrap();
        let now = Instant::now();
        let dt = (now - s.last_tick).as_secs_f64().clamp(0.0, 1.0);
        s.last_tick = now;

        let o = s.out;
        let has_backing = s.fitted[1];
        let backed   = o.scroll_on && (o.backing || !has_backing); // turbo exhaust is pumped
        let gate     = o.gate || !s.fitted[2];                     // no gate valve: always open
        let spinning = s.speed_pct > 80.0;
        let (target, tau) = if o.vent {
            (3.0, 6.0)                                     // back to atmosphere
        } else if gate && spinning && backed {
            (-7.0, 40.0)                                   // turbo on the chamber
        } else if o.roughing && o.scroll_on {
            ((1.2e-2_f64).log10(), 12.0)                   // roughing through the scroll
        } else if gate && backed {
            ((1.6e-2_f64).log10(), 20.0)                   // roughing through a stopped turbo
        } else {
            ((s.log_pressure + 0.05).min(3.0), 600.0)      // isolated: slow leak up
        };
        s.log_pressure += (target - s.log_pressure) * (dt / tau).min(1.0);

        // Foreline: the scroll pump's side of the backing valve. A TriScroll
        // 600 bottoms out at 9.3e-3 mbar; with the backing valve open and the
        // turbo stopped it follows the chamber; a running turbo exhausts a
        // little gas into it.
        let open_to_turbo = o.backing || !has_backing;
        let (f_target, f_tau) = if backed && spinning {
            ((2.0e-2_f64).log10(), 5.0)
        } else if backed {
            (s.log_pressure.max((9.3e-3_f64).log10()), 2.0)
        } else if o.scroll_on {
            ((9.3e-3_f64).log10(), 4.0)
        } else if open_to_turbo && gate && !spinning {
            (s.log_pressure, 3.0)                          // no pump: shares the chamber's pressure
        } else {
            ((s.log_foreline + 0.05).min(3.0), 600.0)      // isolated: slow leak up
        };
        s.log_foreline += (f_target - s.log_foreline) * (dt / f_tau).min(1.0);

        // The turbo only reaches full speed with its exhaust pumped.
        let speed_target = match (s.turbo_powered, backed) {
            (true, true)  => 100.0,
            (true, false) => 30.0,
            (false, _)    => 0.0,
        };
        let speed_tau = match (s.turbo_powered, s.soft_start) {
            (true, false) => 10.0,
            (true, true)  => 40.0,
            (false, _)    => 12.0,
        };
        s.speed_pct += (speed_target - s.speed_pct) * (dt / speed_tau).min(1.0);
        s.speed_pct = s.speed_pct.clamp(0.0, 100.0);

        let temp_target = 25.0 + (s.speed_pct / 100.0) * 30.0;
        s.temp_c += (temp_target - s.temp_c) * (dt / 40.0).min(1.0);
    }
}

#[async_trait]
impl Hardware for DemoHardware {
    async fn read_chamber(&self) -> Result<Option<f64>> {
        self.tick();
        let p = 10f64.powf(self.inner.lock().unwrap().log_pressure);
        // A full-range gauge covers about 5e-9 .. 1000 mbar.
        Ok(Some(p.clamp(5.0e-9, 1013.0)))
    }

    async fn read_foreline(&self) -> Result<Option<f64>> {
        self.tick();
        let s = self.inner.lock().unwrap();
        if !s.has_foreline { return Ok(None); }
        // A 531 thermocouple gauge reads 1e-3 .. 760 Torr.
        Ok(Some(10f64.powf(s.log_foreline).clamp(1.3e-3, 1013.0)))
    }

    async fn read_turbo(&self) -> Result<TurboReading> {
        self.tick();
        let s = self.inner.lock().unwrap();
        let state = match (s.turbo_powered, s.speed_pct) {
            (false, v) if v < 1.0  => TurboState::Stopped,
            (false, _)             => TurboState::Decelerating,
            (true, v) if v >= 95.0 => TurboState::AtSpeed,
            (true, _)              => TurboState::Accelerating,
        };
        Ok(TurboReading {
            speed_pct: s.speed_pct,
            current_a: if s.turbo_powered { 0.3 + (100.0 - s.speed_pct) * 0.02 } else { 0.0 },
            temp_c:    Some(s.temp_c),
            state,
            powered:   s.turbo_powered,
            soft_start_completed: false,
        })
    }

    fn outputs(&self) -> Outputs { self.inner.lock().unwrap().out }

    async fn set_valve(&self, valve: Valve, open: bool) -> Result<()> {
        self.tick();
        let mut s = self.inner.lock().unwrap();
        let i = Valve::ALL.iter().position(|&v| v == valve).unwrap_or(0);
        if !s.fitted[i] { bail!("{} is not fitted (Settings)", valve.label()); }
        s.out.set_valve(valve, open);
        Ok(())
    }

    async fn set_turbo(&self, on: bool) -> Result<()> {
        self.tick();
        self.inner.lock().unwrap().turbo_powered = on;
        Ok(())
    }

    async fn set_scroll(&self, on: bool) -> Result<()> {
        self.tick();
        self.inner.lock().unwrap().out.scroll_on = on;
        Ok(())
    }

    async fn agc(&self, mnemonic: &str, args: Option<&str>) -> Result<String> {
        self.tick();
        let mut s = self.inner.lock().unwrap();
        if !s.agc_fitted { bail!("The gauge controller in Settings is an XGS-600, not an AGC-100"); }
        let mbar = 10f64.powf(s.log_pressure);
        s.agc.command(mnemonic, args, mbar)
    }
}

// ── Simulated AGC-100 (for the AGC-100 screen) ─────────────────────────────
// Answers the same mnemonics as the real unit (manual tqna96e1, ch. 5) with
// an FRG-700 gauge on it: the reading is the simulated chamber pressure in
// the controller's unit, and the two switching functions follow it.

/// mbar per unit for UNI 0..4 (5 = volt, handled separately).
const AGC_UNIT_MBAR: [f64; 5] = [1.0, 1.333_224, 0.01, 1.333_224e-3, 1.0];

struct DemoAgc {
    unit:   u8,
    /// Switching functions: mode (0 off, 1 on, 2 channel 1), low and high
    /// threshold in mbar.
    sp:     [(u8, f64, f64); 2],
    relay:  [bool; 2],
    /// Plain settings, stored as sent: mnemonic -> value.
    params: Vec<(&'static str, String)>,
}

/// (mnemonic, factory value, highest allowed value)
const AGC_PLAIN: [(&str, &str, u32); 12] = [
    ("DCD", "0", 4), ("FIL", "2", 3), ("GAS", "0", 7), ("ERA", "0", 2),
    ("DCB", "0", 10), ("BAL", "100", 100), ("DCS", "0", 6), ("DCC", "50", 100),
    ("LNG", "0", 2), ("FMT", "0", 1), ("EVA", "0", 1), ("LOC", "0", 1),
];

impl DemoAgc {
    fn new() -> Self {
        Self {
            unit:   4, // hPa, the factory setting
            sp:     [(0, 1.0e-3, 1.0e-2), (0, 1.0e-6, 1.0e-5)],
            relay:  [false; 2],
            params: AGC_PLAIN.iter().map(|(m, v, _)| (*m, v.to_string())).collect(),
        }
    }

    /// A pressure in mbar in the current unit (FRG-700 output voltage for "volt").
    fn to_unit(&self, mbar: f64) -> f64 {
        if self.unit == 5 { (mbar.log10() + 11.33) / 1.667 } else { mbar / AGC_UNIT_MBAR[self.unit as usize] }
    }

    fn from_unit(&self, v: f64) -> f64 {
        if self.unit == 5 { 10f64.powf(1.667 * v - 11.33) } else { v * AGC_UNIT_MBAR[self.unit as usize] }
    }

    fn update_relays(&mut self, mbar: f64) {
        for i in 0..2 {
            let (mode, low, high) = self.sp[i];
            self.relay[i] = match mode {
                0 => false,
                1 => true,
                _ if mbar < low => true,
                _ if mbar > high => false,
                _ => self.relay[i],
            };
        }
    }

    fn command(&mut self, mnemonic: &str, args: Option<&str>, mbar: f64) -> Result<String> {
        self.update_relays(mbar);
        let nak = || anyhow::anyhow!("AGC-100 refused {mnemonic} (NAK)");
        match (mnemonic, args) {
            ("PR1", None) => {
                let (status, shown) = if mbar < 5.0e-9 { (1, 5.0e-9) } else { (0, mbar.min(1000.0)) };
                Ok(format!("{status},{}", agc_exp(self.to_unit(shown))))
            }
            ("SPS", None) => Ok(format!("{},{}", self.relay[0] as u8, self.relay[1] as u8)),
            ("TID", None) => Ok("FRG70x".into()),
            ("AYT", None) => Ok("AGC-100,AGC100,DEMO-0001,1.00,1.0".into()),
            ("ERR", None) => Ok("0000".into()),
            ("RHR", None) => Ok("1234".into()),
            ("TMP", None) => Ok("31".into()),
            ("TLC", None) => Ok("0".into()),
            ("BAU", None) => Ok("4".into()),
            ("RES", _) => Ok("0".into()),
            ("UNI", a) => {
                if let Some(a) = a {
                    let u: u8 = a.trim().parse().map_err(|_| nak())?;
                    if u > 5 { return Err(nak()); }
                    self.unit = u;
                }
                Ok(self.unit.to_string())
            }
            ("SP1" | "SP2", a) => {
                let i = if mnemonic == "SP1" { 0 } else { 1 };
                if let Some(a) = a {
                    let f: Vec<&str> = a.split(',').map(str::trim).collect();
                    let mode: u8 = f.first().and_then(|v| v.parse().ok()).filter(|m| *m <= 2).ok_or_else(nak)?;
                    let (mut low, mut high) = (self.sp[i].1, self.sp[i].2);
                    if f.len() == 3 {
                        low  = self.from_unit(f[1].parse().map_err(|_| nak())?);
                        high = self.from_unit(f[2].parse().map_err(|_| nak())?);
                    }
                    // The upper threshold must be at least 10 % above the lower.
                    if !(high >= low * 1.1) || low <= 0.0 { return Err(nak()); }
                    self.sp[i] = (mode, low, high);
                    self.update_relays(mbar);
                }
                let (mode, low, high) = self.sp[i];
                Ok(format!("{mode},{},{}", agc_exp(self.to_unit(low)), agc_exp(self.to_unit(high))))
            }
            ("COR", a) => {
                let i = self.params.iter().position(|(m, _)| *m == "COR");
                let current = i.map(|i| self.params[i].1.clone()).unwrap_or_else(|| "1.000".into());
                if let Some(a) = a {
                    let v: f64 = a.trim().parse().map_err(|_| nak())?;
                    if !(0.1..=10.0).contains(&v) { return Err(nak()); }
                    let v = format!("{v:.3}");
                    match i { Some(i) => self.params[i].1 = v.clone(), None => self.params.push(("COR", v.clone())) }
                    return Ok(format!("{v},{v},{v}"));
                }
                Ok(format!("{current},{current},{current}"))
            }
            ("SAV", Some(a)) => {
                if a.trim() == "0" { *self = DemoAgc::new(); }
                Ok(String::new())
            }
            (m, a) => {
                // An FRG-700 has no degas, emission, filament or offset settings.
                let Some(&(_, _, max)) = AGC_PLAIN.iter().find(|(p, _, _)| *p == m) else { return Err(nak()) };
                let i = self.params.iter().position(|(p, _)| *p == m).ok_or_else(nak)?;
                if let Some(a) = a {
                    let v: u32 = a.trim().parse().map_err(|_| nak())?;
                    if v > max { return Err(nak()); }
                    self.params[i].1 = v.to_string();
                }
                Ok(self.params[i].1.clone())
            }
        }
    }
}

/// A value in the AGC-100's exponential format, "1.2340E-03".
fn agc_exp(v: f64) -> String {
    if v == 0.0 || !v.is_finite() { return "0.0000E+00".into(); }
    let exp = v.abs().log10().floor() as i32;
    let mut mant = v / 10f64.powi(exp);
    let mut exp = exp;
    if (mant.abs() * 10_000.0).round() >= 100_000.0 { mant /= 10.0; exp += 1; }
    format!("{mant:.4}E{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_format_matches_the_manual() {
        assert_eq!(agc_exp(1.0e-9), "1.0000E-09");
        assert_eq!(agc_exp(968.0), "9.6800E+02");
        assert_eq!(agc_exp(0.234), "2.3400E-01");
        assert_eq!(agc_exp(9.99999), "1.0000E+01");
    }

    #[test]
    fn demo_agc_units_setpoints_and_refusals() {
        let mut a = DemoAgc::new();
        assert_eq!(a.command("UNI", None, 1.0).unwrap(), "4");
        // 1 mbar shown in Torr.
        a.command("UNI", Some("1"), 1.0).unwrap();
        let pr = a.command("PR1", None, 1.0).unwrap();
        assert!(pr.starts_with("0,7.50"), "{pr}");
        // Setpoint 1 on channel 1, 1e-3 .. 1e-2 Torr: on below, holds between, off above.
        a.command("SP1", Some("2,1.0E-3,1.0E-2"), 1.0).unwrap();
        assert_eq!(a.command("SPS", None, 1.0e-4).unwrap(), "1,0");
        assert_eq!(a.command("SPS", None, 5.0e-3).unwrap(), "1,0");
        assert_eq!(a.command("SPS", None, 1.0).unwrap(), "0,0");
        // Upper threshold not above the lower: refused, as the unit does.
        assert!(a.command("SP2", Some("2,1.0E-3,1.0E-3"), 1.0).is_err());
        // An FRG-700 has no degas; a value out of range is refused.
        assert!(a.command("DGS", None, 1.0).is_err());
        assert!(a.command("FIL", Some("9"), 1.0).is_err());
        assert_eq!(a.command("FIL", Some("3"), 1.0).unwrap(), "3");
        // Factory settings put the unit back to hPa.
        a.command("SAV", Some("0"), 1.0).unwrap();
        assert_eq!(a.command("UNI", None, 1.0).unwrap(), "4");
        assert_eq!(a.command("FIL", None, 1.0).unwrap(), "2");
    }
}
