//! Safety interlocks. Every pump and valve command, manual or from a
//! sequence, is checked here against a fresh reading of the rig before it is
//! sent, so the turbo can never be started above the start pressure, the gate
//! never opened onto a slow turbo, and so on.
//!
//! Only the risky direction of each output is interlocked; stopping the
//! turbo or closing the gate / roughing / vent valve is always allowed.

use crate::hardware::{Hardware, Outputs, Valve};
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    TurboStart,
    GateOpen,
    RoughingOpen,
    VentOpen,
    BackingOpen,
    BackingClose,
    ScrollStop,
}

/// A fresh reading of everything the interlocks look at.
#[derive(Debug, Clone, Copy)]
pub struct Snapshot {
    pub chamber_mbar:  Option<f64>,
    /// None also when the foreline gauge could not be read.
    pub foreline_mbar: Option<f64>,
    pub speed_pct:     f64,
    pub turbo_powered: bool,
    pub out:           Outputs,
}

impl Snapshot {
    pub async fn read(hw: &dyn Hardware) -> Result<Self> {
        let chamber = hw.read_chamber().await?;
        // A foreline gauge that cannot be read only blocks a turbo start,
        // never closing a valve or stopping a pump.
        let foreline = hw.read_foreline().await.ok().flatten();
        let t = hw.read_turbo().await?;
        Ok(Self { chamber_mbar: chamber, foreline_mbar: foreline, speed_pct: t.speed_pct,
                  turbo_powered: t.powered, out: hw.outputs() })
    }

    /// The turbo is powered or still spinning.
    fn turbo_turning(&self, set: &Settings) -> bool {
        self.turbo_powered || self.speed_pct >= set.turbo_stopped_pct
    }
}

/// One interlock for the UI's checklist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterlockStatus {
    pub rule: String,
    /// True when the action is currently allowed.
    pub ok:   bool,
}

fn fmt_mbar(v: f64) -> String {
    if v >= 0.01 { format!("{v} mbar") } else { format!("{v:.0e} mbar") }
}

/// The valve is known to be closed (or the rig has no such valve).
fn must_be_closed(o: &Outputs, v: Valve, why: &str) -> Result<(), String> {
    if o.is_unknown(v) {
        Err(format!("{} position is unknown: close it first.", v.label()))
    } else if o.is_open(v) {
        Err(why.into())
    } else {
        Ok(())
    }
}

/// The valve is known to be open.
fn must_be_open(o: &Outputs, v: Valve, why: &str) -> Result<(), String> {
    if o.is_unknown(v) {
        Err(format!("{} position is unknown: open it first.", v.label()))
    } else if !o.is_open(v) {
        Err(why.into())
    } else {
        Ok(())
    }
}

/// Ok when `action` is allowed now; otherwise the reason it is not.
pub fn check(action: Action, s: &Snapshot, set: &Settings) -> Result<(), String> {
    let p = s.chamber_mbar;
    let p_txt = match p {
        Some(v) if v >= 1.0 => format!("{v:.1} mbar"),
        Some(v) => format!("{v:.2e} mbar"),
        None => "no reading".into(),
    };
    match action {
        Action::TurboStart => {
            if !s.out.scroll_on {
                return Err("Start the scroll pump first.".into());
            }
            if set.fitted(Valve::Backing) {
                must_be_open(&s.out, Valve::Backing, "Open the backing valve first; the turbo needs its exhaust pumped.")?;
            }
            must_be_closed(&s.out, Valve::Vent, "Close the vent valve first.")?;
            match p {
                Some(v) if v <= set.turbo_start_max_mbar => {}
                _ => return Err(format!(
                    "Chamber pressure too high to start the turbo ({p_txt}; must be at or below {}).",
                    fmt_mbar(set.turbo_start_max_mbar))),
            }
            // The Aachen procedure: wait for the foreline gauge (the red panel)
            // to reach the 1e-2 mbar range too, so the turbo starts against a
            // pumped-down exhaust.
            if set.has_foreline() {
                match s.foreline_mbar {
                    Some(v) if v <= set.turbo_start_max_mbar => {}
                    Some(v) => return Err(format!(
                        "Foreline pressure too high to start the turbo ({}; must be at or below {}).",
                        if v >= 1.0 { format!("{v:.1} mbar") } else { format!("{v:.2e} mbar") },
                        fmt_mbar(set.turbo_start_max_mbar))),
                    None => return Err("Foreline gauge has no reading; the turbo starts only once it reads low enough.".into()),
                }
            }
            Ok(())
        }
        Action::GateOpen => {
            must_be_closed(&s.out, Valve::Vent, "Close the vent valve first.")?;
            must_be_closed(&s.out, Valve::Roughing, "Close the roughing valve first.")?;
            // No roughing valve: the chamber is roughed through the turbo, so
            // the gate opens onto a stopped turbo at any pressure.
            if !set.fitted(Valve::Roughing) && !s.turbo_turning(set) {
                return Ok(());
            }
            if !s.turbo_powered || s.speed_pct < set.gate_open_min_speed_pct {
                return Err(format!(
                    "Turbo speed must be at least {:.0}% to open the gate (now {:.0}%).",
                    set.gate_open_min_speed_pct, s.speed_pct));
            }
            match p {
                Some(v) if v <= set.gate_open_max_mbar => Ok(()),
                _ => Err(format!(
                    "Chamber pressure too high to open the gate ({p_txt}; must be at or below {}).",
                    fmt_mbar(set.gate_open_max_mbar))),
            }
        }
        Action::RoughingOpen => {
            must_be_closed(&s.out, Valve::Gate, "Close the gate valve first; roughing must not open onto the running turbo.")
        }
        Action::VentOpen => {
            must_be_closed(&s.out, Valve::Gate, "Close the gate valve first.")?;
            if s.turbo_turning(set) {
                return Err(format!(
                    "Stop the turbo and wait for it to spin down below {:.0}% before venting (now {:.0}%).",
                    set.turbo_stopped_pct, s.speed_pct));
            }
            Ok(())
        }
        Action::BackingOpen => {
            // Opening the foreline onto a spinning turbo with no scroll pump
            // running would let air into the turbo's exhaust.
            if s.turbo_turning(set) && !s.out.scroll_on {
                Err(format!(
                    "Start the scroll pump first: the turbo is still turning ({:.0}%), and an unpumped foreline would vent into its exhaust.",
                    s.speed_pct))
            } else {
                Ok(())
            }
        }
        Action::BackingClose | Action::ScrollStop => {
            if s.turbo_turning(set) {
                Err(format!(
                    "The turbo is still {} ({:.0}%); its exhaust must stay pumped until it is below {:.0}%.",
                    if s.turbo_powered { "running" } else { "spinning down" },
                    s.speed_pct, set.turbo_stopped_pct))
            } else {
                Ok(())
            }
        }
    }
}

/// The interlocked action, if any, behind setting a valve.
pub fn valve_action(valve: Valve, open: bool) -> Option<Action> {
    match (valve, open) {
        (Valve::Gate, true)      => Some(Action::GateOpen),
        (Valve::Roughing, true)  => Some(Action::RoughingOpen),
        (Valve::Vent, true)      => Some(Action::VentOpen),
        (Valve::Backing, true)   => Some(Action::BackingOpen),
        (Valve::Backing, false)  => Some(Action::BackingClose),
        _ => None,
    }
}

/// The checklist shown in the UI, in the order the mock-up lists them.
pub fn status(s: &Snapshot, set: &Settings) -> Vec<InterlockStatus> {
    let row = |rule: String, action: Action| InterlockStatus { ok: check(action, s, set).is_ok(), rule };
    let backing = set.fitted(Valve::Backing);
    let start_rule = format!("Start turbo: only at ≤ {}{}, scroll on{}", fmt_mbar(set.turbo_start_max_mbar),
                             if set.has_foreline() { " (chamber and foreline)" } else { "" },
                             if backing { ", backing open" } else { "" });
    let gate_rule = if !set.fitted(Valve::Gate) {
        return vec![
            row(start_rule.clone(), Action::TurboStart),
            InterlockStatus { rule: "Gate: none fitted, the turbo is open to the chamber".into(), ok: true },
            row(format!("Stop scroll{}: only with the turbo below {:.0}%",
                        if backing { " / close backing" } else { "" }, set.turbo_stopped_pct),
                Action::ScrollStop),
            row(format!("Vent: only with the turbo below {:.0}%", set.turbo_stopped_pct), Action::VentOpen),
        ];
    } else if set.fitted(Valve::Roughing) {
        format!("Open gate: only at ≥ {:.0}% turbo speed and ≤ {}",
                set.gate_open_min_speed_pct, fmt_mbar(set.gate_open_max_mbar))
    } else {
        format!("Open gate: turbo stopped, or at ≥ {:.0}% speed and ≤ {}",
                set.gate_open_min_speed_pct, fmt_mbar(set.gate_open_max_mbar))
    };
    // Same order every time: the UI ties its buttons to these positions.
    vec![
        row(start_rule, Action::TurboStart),
        row(gate_rule, Action::GateOpen),
        row(format!("Stop scroll{}: only with the turbo below {:.0}%",
                    if backing { " / close backing" } else { "" }, set.turbo_stopped_pct),
            Action::ScrollStop),
        row(format!("Vent: only with the gate closed and the turbo below {:.0}%", set.turbo_stopped_pct),
            Action::VentOpen),
    ]
}

// ── Guarded outputs ─────────────────────────────────────────────────────────
// The only way the app changes a pump or valve: each reads the rig, checks the
// interlock, and refuses with the reason if it is not allowed.

async fn guard(hw: &dyn Hardware, set: &Settings, action: Option<Action>) -> Result<()> {
    if let Some(a) = action {
        let snap = Snapshot::read(hw).await?;
        check(a, &snap, set).map_err(anyhow::Error::msg)?;
    }
    Ok(())
}

pub async fn set_valve(hw: &dyn Hardware, set: &Settings, valve: Valve, open: bool) -> Result<()> {
    guard(hw, set, valve_action(valve, open)).await?;
    hw.set_valve(valve, open).await
}

pub async fn set_turbo(hw: &dyn Hardware, set: &Settings, on: bool) -> Result<()> {
    guard(hw, set, on.then_some(Action::TurboStart)).await?;
    hw.set_turbo(on).await
}

pub async fn set_scroll(hw: &dyn Hardware, set: &Settings, on: bool) -> Result<()> {
    guard(hw, set, (!on).then_some(Action::ScrollStop)).await?;
    hw.set_scroll(on).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::demo::DemoHardware;

    fn snap(p: f64, speed: f64, powered: bool, out: Outputs) -> Snapshot {
        Snapshot { chamber_mbar: Some(p), foreline_mbar: Some(p), speed_pct: speed, turbo_powered: powered, out }
    }
    fn backed() -> Outputs { Outputs { scroll_on: true, backing: true, ..Outputs::default() } }

    /// A rig with every valve: roughing bypass, backing and gate valves.
    fn bypass() -> Settings {
        use crate::settings::ValveDrive::Stage;
        Settings {
            roughing_drive: Stage, roughing_open: "SB4".into(), roughing_close: "CB4".into(),
            backing_drive:  Stage, backing_open:  "SB5".into(), backing_close:  "CB5".into(),
            gate_drive:     Stage, gate_open:     "SB6".into(), gate_close:     "CB6".into(),
            ..Settings::default()
        }
    }

    #[test]
    fn turbo_needs_low_pressure() {
        let set = Settings::default(); // 5e-2 mbar
        assert!(check(Action::TurboStart, &snap(1000.0, 0.0, false, backed()), &set).is_err());
        assert!(check(Action::TurboStart, &snap(0.08, 0.0, false, backed()), &set).is_err());
        assert!(check(Action::TurboStart, &snap(0.04, 0.0, false, backed()), &set).is_ok());
        // Reachable by a TriScroll 600 (ultimate 9.3e-3 mbar) through the turbo.
        assert!(set.turbo_start_max_mbar > 2.0 * 9.3e-3);
        // No reading counts as too high.
        let mut s = snap(0.005, 0.0, false, backed());
        s.chamber_mbar = None;
        assert!(check(Action::TurboStart, &s, &set).is_err());
    }

    /// The foreline gauge (RGC-100) must read low too, when the rig has one.
    #[test]
    fn turbo_needs_a_low_foreline() {
        let set = Settings::default();
        assert!(set.has_foreline());
        let mut s = snap(0.02, 0.0, false, backed());
        assert!(check(Action::TurboStart, &s, &set).is_ok());
        s.foreline_mbar = Some(0.5);
        assert!(check(Action::TurboStart, &s, &set).unwrap_err().contains("Foreline"));
        s.foreline_mbar = None;
        assert!(check(Action::TurboStart, &s, &set).unwrap_err().contains("Foreline"));
        // Without one, only the chamber counts.
        let none = Settings { foreline_gauge: crate::settings::ForelineGauge::None, ..Settings::default() };
        assert!(check(Action::TurboStart, &s, &none).is_ok());
        // An unreadable foreline never blocks a safe action.
        assert!(check(Action::BackingClose, &s, &set).is_ok());
    }

    #[test]
    fn turbo_needs_scroll_and_backing() {
        let set = bypass();
        let no_scroll = Outputs { backing: true, ..Outputs::default() };
        let no_backing = Outputs { scroll_on: true, ..Outputs::default() };
        assert!(check(Action::TurboStart, &snap(0.005, 0.0, false, no_scroll), &set).is_err());
        assert!(check(Action::TurboStart, &snap(0.005, 0.0, false, no_backing), &set).is_err());
        // Aachen has a backing valve: it must be open too.
        let aachen = Settings::default();
        assert!(check(Action::TurboStart, &snap(0.005, 0.0, false, no_backing), &aachen).is_err());
        // Without a backing valve only the scroll pump matters.
        let unvalved = Settings { backing_drive: crate::settings::ValveDrive::None, ..Settings::default() };
        assert!(check(Action::TurboStart, &snap(0.005, 0.0, false, no_backing), &unvalved).is_ok());
        assert!(check(Action::TurboStart, &snap(0.005, 0.0, false, no_scroll), &unvalved).is_err());
    }

    #[test]
    fn without_roughing_the_gate_opens_onto_a_stopped_turbo() {
        use crate::settings::ValveDrive::Stage;
        let set = Settings { gate_drive: Stage, gate_open: "SB4".into(), gate_close: "CB4".into(),
                             ..Settings::default() };
        assert!(check(Action::GateOpen, &snap(1000.0, 0.0, false, backed()), &set).is_ok());
        // Not onto a turbo that is running or still spinning at high pressure.
        assert!(check(Action::GateOpen, &snap(1000.0, 95.0, true, backed()), &set).is_err());
        assert!(check(Action::GateOpen, &snap(1000.0, 50.0, false, backed()), &set).is_err());
        // With a roughing valve the stopped turbo is not enough.
        assert!(check(Action::GateOpen, &snap(1000.0, 0.0, false, backed()), &bypass()).is_err());
        // Never with the vent open.
        let vented = Outputs { vent: true, ..backed() };
        assert!(check(Action::GateOpen, &snap(1000.0, 0.0, false, vented), &set).is_err());
    }

    #[test]
    fn gate_needs_speed_and_pressure() {
        let set = bypass();
        assert!(check(Action::GateOpen, &snap(0.1, 50.0, true, backed()), &set).is_err());
        assert!(check(Action::GateOpen, &snap(0.8, 95.0, true, backed()), &set).is_err());
        assert!(check(Action::GateOpen, &snap(0.1, 95.0, true, backed()), &set).is_ok());
    }

    #[test]
    fn scroll_and_vent_wait_for_spindown() {
        let set = Settings::default();
        assert!(check(Action::ScrollStop, &snap(0.1, 40.0, false, backed()), &set).is_err());
        assert!(check(Action::BackingClose, &snap(0.1, 0.0, true, backed()), &set).is_err());
        assert!(check(Action::VentOpen, &snap(0.1, 40.0, false, backed()), &set).is_err());
        assert!(check(Action::VentOpen, &snap(0.1, 5.0, false, backed()), &set).is_ok());
    }

    #[test]
    fn backing_open_needs_the_scroll_while_the_turbo_turns() {
        let set = Settings::default();
        let off = Outputs::default();
        assert!(check(Action::BackingOpen, &snap(0.01, 60.0, false, off), &set).is_err());
        assert!(check(Action::BackingOpen, &snap(0.01, 60.0, false, Outputs { scroll_on: true, ..off }), &set).is_ok());
        assert!(check(Action::BackingOpen, &snap(1000.0, 0.0, false, off), &set).is_ok());
    }

    #[test]
    fn unknown_valve_positions_block() {
        let set = Settings::default();
        let mut o = backed();
        o.unknown.vent = true;                      // vent might be open
        let e = check(Action::TurboStart, &snap(0.01, 0.0, false, o), &set).unwrap_err();
        assert!(e.contains("unknown"), "{e}");
        let mut o = backed();
        o.unknown.backing = true;                   // backing might be closed
        assert!(check(Action::TurboStart, &snap(0.01, 0.0, false, o), &set).is_err());
        // Once commanded, known again.
        o.set_valve(Valve::Backing, true);
        assert!(check(Action::TurboStart, &snap(0.01, 0.0, false, o), &set).is_ok());
    }

    /// The guarded output refuses on the simulator too: the turbo will not
    /// start at atmosphere, even with the scroll running and backing open.
    #[tokio::test]
    async fn simulator_refuses_turbo_at_atmosphere() {
        let set = bypass();
        let hw = DemoHardware::new(&set);
        set_scroll(&hw, &set, true).await.unwrap();
        set_valve(&hw, &set, Valve::Backing, true).await.unwrap();
        let err = set_turbo(&hw, &set, true).await.unwrap_err().to_string();
        assert!(err.contains("too high"), "{err}");
        assert!(!hw.read_turbo().await.unwrap().powered);
    }

    /// Full pumpdown then vent on the simulator, in real time (about 2 min).
    /// Run with: cargo test -- --ignored
    #[tokio::test]
    #[ignore]
    async fn simulator_pumpdown_and_vent() {
        use crate::sequencer::Sequencer;
        use crate::state::SeqState;
        use std::sync::Arc;
        use crate::settings::ScrollControl;
        // Serial scroll, so the sequence needs no operator.
        let set = Settings { at_vacuum_mbar: 1.0e-4, scroll_control: ScrollControl::Serial,
                             scroll_port: "COM9".into(), vent_hold_s: 2, ..bypass() };
        let hw: Arc<dyn Hardware> = Arc::new(DemoHardware::new(&set));
        let seq = Sequencer::new();
        assert!(seq.try_begin());
        seq.clone().pump_down(hw.clone(), set.clone()).await.unwrap();
        assert_eq!(seq.updates.borrow().state, SeqState::AtVacuum);
        let o = hw.outputs();
        assert!(o.gate && o.backing && o.scroll_on && !o.roughing && !o.vent);
        assert!(seq.try_begin());
        seq.clone().vent(hw.clone(), set).await.unwrap();
        assert_eq!(seq.updates.borrow().state, SeqState::Vented);
        assert!(hw.read_chamber().await.unwrap().unwrap() >= 800.0);
    }

    /// The Aachen layout (backing + vent valves, no gate, scroll switched by
    /// hand) on the simulator: the pumpdown waits for the operator to confirm
    /// the scroll pump, then roughs through the turbo. Run with:
    /// cargo test -- --ignored
    #[tokio::test]
    #[ignore]
    async fn simulator_aachen_pumpdown_and_vent() {
        use crate::sequencer::Sequencer;
        use crate::state::SeqState;
        use std::sync::Arc;
        let set = Settings { at_vacuum_mbar: 1.0e-4, vent_hold_s: 2, ..Settings::default() };
        let hw: Arc<dyn Hardware> = Arc::new(DemoHardware::new(&set));
        let seq = Sequencer::new();
        assert!(seq.try_begin());
        let run = tokio::spawn(seq.clone().pump_down(hw.clone(), set.clone()));
        // The "operator" switches the scroll on a moment later.
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        assert!(!run.is_finished());
        set_scroll(&*hw, &set, true).await.unwrap();
        run.await.unwrap().unwrap();
        assert_eq!(seq.updates.borrow().state, SeqState::AtVacuum);
        let o = hw.outputs();
        assert!(o.backing && o.scroll_on && !o.vent && !o.gate);
        assert!(seq.try_begin());
        seq.clone().vent(hw.clone(), set).await.unwrap();
        assert_eq!(seq.updates.borrow().state, SeqState::Vented);
        assert!(!hw.outputs().backing);
        assert!(hw.read_chamber().await.unwrap().unwrap() >= 800.0);
    }
}
