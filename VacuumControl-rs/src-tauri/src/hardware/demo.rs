//! Demo simulator for the Agilent rig (see hardware/mod.rs for the plumbing).
//!
//! Chamber pressure moves on a log scale toward a target set by which valves
//! are open and what is running, so it reads naturally from atmosphere down
//! to high vacuum. Turbo speed and temperature follow first-order lags.
//! The timings are shortened so a full pumpdown takes a couple of minutes.

use super::{Hardware, Outputs, TurboReading, Valve};
use crate::settings::Settings;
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
}
