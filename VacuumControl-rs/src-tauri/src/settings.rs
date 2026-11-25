use crate::hardware::Valve;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum PressureUnit {
    #[default]
    Torr,
    Mbar,
    Pascal,
    /// milliTorr (= micron), as rough-vacuum gauges like the RGC-100 show it.
    MilliTorr,
}

impl PressureUnit {
    /// Multiply a reading in this unit by this to get mbar.
    pub fn to_mbar(self) -> f64 {
        match self {
            PressureUnit::Torr   => 1.333_224,
            PressureUnit::Mbar   => 1.0,
            PressureUnit::Pascal => 0.01,
            PressureUnit::MilliTorr => 1.333_224e-3,
        }
    }
}

/// Which gauge controller reads the chamber gauge.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum GaugeType {
    /// Agilent AGC-100 single-gauge controller (ASCII mnemonics: PR1, UNI).
    /// It reports its own unit, so `gauge_unit` is not used.
    #[default]
    Agc100,
    /// Agilent XGS-600 multi-gauge controller.
    Xgs600,
}

/// The foreline (backing line) gauge, between the backing valve and the
/// scroll pump.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ForelineGauge {
    /// No foreline gauge read by the app.
    None,
    /// Agilent / Varian RGC-100 with a 531 thermocouple tube: its RS-232
    /// output only sends (9600 8N1), a reading at a time in its display unit.
    #[default]
    Rgc100,
}

/// How the scroll (backing) pump is switched.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ScrollControl {
    /// Switched on and off by hand at the pump (e.g. a TriScroll 600 without
    /// a serial port). The operator confirms each change in the app.
    #[default]
    Manual,
    /// Agilent serial protocol on `scroll_port` (IDP, TriScroll inverter).
    Serial,
}

/// What opens and closes a valve.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ValveDrive {
    /// The rig has no such valve.
    #[default]
    None,
    /// A stage-controller output, switched by sending the valve's open / close
    /// text to the Prober Interface as command 59 (raw controller command)
    /// through SemiServer. Galil: "SB3" / "CB3". Milara: ".out 3=1" / ".out 3=0".
    Stage,
    /// The turbo controller's own vent-valve output (window 122). Vent only.
    TurboVent,
}

/// Persisted, user-editable configuration. `#[serde(default)]` lets an older
/// or partial settings file load, with anything missing taking its default.
///
/// The defaults describe the RWTH Aachen SA-8 VP ("Vacuum Setup 3.pptx" on
/// T:\Systems\A\Aachen technical): TV 1001 Navigator turbo bolted straight
/// to the chamber (no gate valve), TriScroll 600 switched by hand, FRG-700 on
/// an AGC-100, and two 24 V pneumatic valves on the Galil's outputs -- the
/// backing valve V1 (turbo exhaust to scroll; the old app's "turbo valve") on
/// output 3 and the vent valve V2 on output 2. It roughs through the stopped
/// turbo: no roughing valve.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub demo_mode: bool,

    /// Agilent turbo controller (TV 1001 Navigator, TwisTorr), Agilent serial protocol.
    pub turbo_port:     String,
    pub turbo_baud:     u32,
    /// 0 on RS-232; the RS-485 address otherwise.
    pub turbo_address:  u8,
    /// Full speed in Hz. 0 = read it from the controller (window 120).
    pub turbo_nominal_hz: u32,
    /// Start the turbo in "Soft Start" (window 100) every time: a slow run-up,
    /// for a pump that has stood for a long time. Written to the controller
    /// before every start; it can only be changed while the pump is stopped.
    pub turbo_soft_start: bool,
    /// The pump's first run (always a soft start) has reached full speed.
    /// Until it has, every start is a soft start, whatever `turbo_soft_start`
    /// says. Set by the app when that happens; clear it for a new pump.
    pub turbo_first_soft_start_done: bool,

    pub scroll_control: ScrollControl,
    /// Scroll pump serial port (Agilent protocol), for `ScrollControl::Serial`.
    pub scroll_port:    String,
    pub scroll_baud:    u32,
    pub scroll_address: u8,

    pub gauge_type:     GaugeType,
    pub gauge_port:     String,
    pub gauge_baud:     u32,
    /// XGS-600: which gauge in the "read all" reply is the chamber (1 = first).
    pub gauge_index:    u8,
    /// XGS-600: the unit it is set to report in.
    pub gauge_unit:     PressureUnit,

    /// Foreline gauge (531 tube on an RGC-100), the "red panel" of the Aachen
    /// procedure: the turbo starts only once it, too, is in the 1e-2 mbar range.
    pub foreline_gauge: ForelineGauge,
    pub foreline_port:  String,
    pub foreline_baud:  u32,
    /// The unit of a reading that does not name its own (the RGC-100 shows
    /// milliTorr or mbar, whichever it is set to).
    pub foreline_unit:  PressureUnit,

    // ── Valves ────────────────────────────────────────────────────────────
    pub roughing_drive: ValveDrive,
    pub roughing_open:  String,
    pub roughing_close: String,
    pub backing_drive:  ValveDrive,
    pub backing_open:   String,
    pub backing_close:  String,
    pub gate_drive:     ValveDrive,
    pub gate_open:      String,
    pub gate_close:     String,
    pub vent_drive:     ValveDrive,
    pub vent_open:      String,
    pub vent_close:     String,

    /// SemiServer on this PC, for valves on the stage controller.
    pub semiserver_port: u16,

    // ── Interlocks ────────────────────────────────────────────────────────
    /// The turbo will not start above this chamber pressure (nor above it on
    /// the foreline gauge, when there is one).
    pub turbo_start_max_mbar:   f64,
    /// The gate valve opens only at or above this turbo speed …
    pub gate_open_min_speed_pct: f64,
    /// … and at or below this chamber pressure.
    pub gate_open_max_mbar:     f64,
    /// The turbo counts as stopped below this speed (vent / scroll stop allowed).
    pub turbo_stopped_pct:      f64,
    /// Over-temperature trip.
    pub turbo_overtemp_c:       f64,

    // ── Sequences ─────────────────────────────────────────────────────────
    /// Pumpdown is complete at or below this pressure.
    pub at_vacuum_mbar:         f64,
    /// Venting is complete at or above this pressure …
    pub vent_complete_mbar:     f64,
    /// … then the vent stays open this much longer, so the chamber really is
    /// at atmosphere (the gauge reads roughly near it; the door needs it).
    pub vent_hold_s:            u32,

    /// Per-phase timeouts in seconds. 0 = no timeout.
    pub roughing_timeout_s:    u32,
    pub turbo_accel_timeout_s: u32,
    pub spindown_timeout_s:    u32,
    pub vent_timeout_s:        u32,

    /// CSV session log directory. Blank = no CSV log.
    pub csv_log_dir: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            demo_mode: true, // safe default: never drives real hardware until asked

            turbo_port:       "COM3".into(),
            turbo_baud:       9600,
            turbo_address:    0,
            turbo_nominal_hz: 0,
            turbo_soft_start: false,
            turbo_first_soft_start_done: false,

            scroll_control: ScrollControl::Manual,
            scroll_port:    String::new(),
            scroll_baud:    9600,
            scroll_address: 0,

            gauge_type:  GaugeType::Agc100,
            gauge_port:  "COM4".into(),
            // AGC-100 factory default (BAU 4); an XGS-600 is usually 9600.
            gauge_baud:  115200,
            gauge_index: 1,
            gauge_unit:  PressureUnit::Torr,

            // The 531 gauge on the RGC-100 (Vacuum Setup 3.pptx). Its port is
            // chosen in Settings, or the gauge is set to Not fitted.
            foreline_gauge: ForelineGauge::Rgc100,
            foreline_port:  String::new(),
            foreline_baud:  9600,
            foreline_unit:  PressureUnit::Mbar,

            roughing_drive: ValveDrive::None,
            roughing_open:  String::new(),
            roughing_close: String::new(),
            backing_drive:  ValveDrive::Stage,
            backing_open:   "SB3".into(),
            backing_close:  "CB3".into(),
            gate_drive:     ValveDrive::None,
            gate_open:      String::new(),
            gate_close:     String::new(),
            vent_drive:     ValveDrive::Stage,
            vent_open:      "SB2".into(),
            vent_close:     "CB2".into(),

            semiserver_port: 42424,

            // Aachen's procedure: the turbo starts once the chamber is in the
            // 1e-2 mbar range. Not 1e-2 itself: the TriScroll 600 bottoms out
            // at 9.3e-3 mbar, so that is never reached through the turbo.
            // (Agilent's own sequence allows < 0.4 mbar.)
            turbo_start_max_mbar:    5.0e-2,
            gate_open_min_speed_pct: 90.0,
            gate_open_max_mbar:      0.5,
            turbo_stopped_pct:       10.0,
            turbo_overtemp_c:        85.0,

            at_vacuum_mbar:     1.0e-5,
            vent_complete_mbar: 800.0,
            vent_hold_s:        60,

            roughing_timeout_s:    1800, // a 3x2x2 ft chamber needs 8+ min even in theory
            turbo_accel_timeout_s: 900,
            spindown_timeout_s:    1800,
            vent_timeout_s:        300,

            csv_log_dir: String::new(),
        }
    }
}

fn settings_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("SemiProbe")
        .join("VacuumControl")
        .join("settings.json")
}

impl Settings {
    /// How `valve` is driven, with its open / close text.
    pub fn valve(&self, valve: Valve) -> (ValveDrive, &str, &str) {
        match valve {
            Valve::Roughing => (self.roughing_drive, &self.roughing_open, &self.roughing_close),
            Valve::Backing  => (self.backing_drive,  &self.backing_open,  &self.backing_close),
            Valve::Gate     => (self.gate_drive,     &self.gate_open,     &self.gate_close),
            Valve::Vent     => (self.vent_drive,     &self.vent_open,     &self.vent_close),
        }
    }

    /// The rig has this valve.
    pub fn fitted(&self, valve: Valve) -> bool {
        self.valve(valve).0 != ValveDrive::None
    }

    /// The next turbo start is a soft start: always when asked for, and on real
    /// hardware until the pump's first run has reached full speed. (The real
    /// hardware also forces one when the controller's run counter is 0.)
    pub fn soft_start_due(&self) -> bool {
        self.turbo_soft_start || (!self.demo_mode && !self.turbo_first_soft_start_done)
    }

    /// How long the turbo may take to reach speed. A soft start runs up far
    /// more slowly: 150, 250 … 650 Hz, 300 s at each step (Turbo-V 1001
    /// manual), about 30 min, so it gets 30 min on top of the normal limit.
    pub fn turbo_spinup_timeout_s(&self) -> u32 {
        if self.soft_start_due() && self.turbo_accel_timeout_s > 0 {
            self.turbo_accel_timeout_s.saturating_add(1800)
        } else {
            self.turbo_accel_timeout_s
        }
    }

    /// The app reads a foreline gauge.
    pub fn has_foreline(&self) -> bool {
        self.foreline_gauge != ForelineGauge::None
    }

    /// Any valve needs the SemiServer link.
    pub fn uses_stage_valves(&self) -> bool {
        Valve::ALL.iter().any(|&v| self.valve(v).0 == ValveDrive::Stage)
    }

    /// Settings that cannot work, as a message; Ok when usable.
    pub fn validate(&self) -> Result<(), String> {
        for v in Valve::ALL {
            let (drive, open, close) = self.valve(v);
            if drive == ValveDrive::Stage && (open.trim().is_empty() || close.trim().is_empty()) {
                return Err(format!("{}: enter the controller command that opens it and the one that closes it.", v.label()));
            }
            if drive == ValveDrive::TurboVent && v != Valve::Vent {
                return Err(format!("{}: only the vent valve can be on the turbo controller.", v.label()));
            }
        }
        if self.scroll_control == ScrollControl::Serial && self.scroll_port.trim().is_empty() {
            return Err("Scroll pump: choose its serial port, or set it to hand-switched.".into());
        }
        if self.has_foreline() && self.foreline_port.trim().is_empty() {
            return Err("Foreline gauge (RGC-100): choose its serial port, or set it to Not fitted.".into());
        }
        Ok(())
    }

    pub fn load() -> Self {
        std::fs::read_to_string(settings_path())
            .ok()
            .and_then(|d| serde_json::from_str::<Self>(&d).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = settings_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}
