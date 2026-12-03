//! Hardware abstraction. The sequencer and the manual controls talk to the
//! real rig and the simulator through this trait, so control logic never
//! depends on which one is running.
//!
//! The rig (Agilent), with every valve fitted:
//!
//!   chamber ──[gate valve]── turbo ──[backing valve]──┐
//!      │                                              ├── scroll pump
//!      └──────────────[roughing valve]────────────────┘
//!      └──[vent valve]── N2 / air
//!
//! Valves are optional (Settings: `*_drive`). Without a roughing valve the
//! chamber is roughed through the stopped turbo with the gate open -- the
//! Aachen SA-8 VP, which has only the gate ("turbo valve") and vent valves.
//!
//! One full-range gauge (e.g. FRG-700) on the chamber, read through an
//! AGC-100 or XGS-600 gauge controller, and optionally a foreline gauge
//! (531 thermocouple on an RGC-100) between the backing valve and the scroll.

pub mod demo;
pub mod real;

use crate::state::TurboState;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Valve {
    /// Chamber → scroll pump, for roughing the chamber before the turbo starts.
    Roughing,
    /// Turbo exhaust → scroll pump (the foreline).
    Backing,
    /// Chamber → turbo inlet (high-vacuum gate).
    Gate,
    /// Admits N2 / air to the chamber.
    Vent,
}

impl Valve {
    pub const ALL: [Valve; 4] = [Valve::Roughing, Valve::Backing, Valve::Gate, Valve::Vent];

    pub fn label(self) -> &'static str {
        match self {
            Valve::Roughing => "Roughing valve",
            Valve::Backing  => "Backing valve",
            Valve::Gate     => "Gate valve",
            Valve::Vent     => "Vent valve",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TurboReading {
    pub speed_pct: f64,
    pub current_a: f64,
    pub temp_c:    Option<f64>,
    pub state:     TurboState,
    /// The controller has been told to run (start command given).
    pub powered:   bool,
    /// Set on the one reading where a soft start the app gave reached full
    /// speed: the pump's first-run soft start is then done.
    pub soft_start_completed: bool,
}

/// What the pumps and valves were last set to.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Outputs {
    pub scroll_on: bool,
    pub roughing:  bool,
    pub backing:   bool,
    pub gate:      bool,
    pub vent:      bool,
    /// Valves whose position the app does not know: real hardware has no
    /// position feedback, so a valve is unknown until the app has commanded
    /// it, and again after a command that failed or went unanswered.
    pub unknown:   ValveFlags,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ValveFlags {
    pub roughing: bool,
    pub backing:  bool,
    pub gate:     bool,
    pub vent:     bool,
}

impl ValveFlags {
    pub fn get(&self, v: Valve) -> bool {
        match v { Valve::Roughing => self.roughing, Valve::Backing => self.backing, Valve::Gate => self.gate, Valve::Vent => self.vent }
    }
    pub fn set(&mut self, v: Valve, on: bool) {
        match v { Valve::Roughing => self.roughing = on, Valve::Backing => self.backing = on, Valve::Gate => self.gate = on, Valve::Vent => self.vent = on }
    }
}

impl Outputs {
    /// Last commanded open (meaningless while unknown).
    pub fn is_open(&self, v: Valve) -> bool {
        match v { Valve::Roughing => self.roughing, Valve::Backing => self.backing, Valve::Gate => self.gate, Valve::Vent => self.vent }
    }
    pub fn is_unknown(&self, v: Valve) -> bool { self.unknown.get(v) }
    /// Record a confirmed command: the position is known again.
    pub fn set_valve(&mut self, v: Valve, open: bool) {
        match v { Valve::Roughing => self.roughing = open, Valve::Backing => self.backing = open, Valve::Gate => self.gate = open, Valve::Vent => self.vent = open }
        self.unknown.set(v, false);
    }
}

#[async_trait::async_trait]
pub trait Hardware: Send + Sync {
    /// Chamber pressure in mbar; None when the gauge is over/under range or off.
    async fn read_chamber(&self) -> Result<Option<f64>>;
    /// Foreline pressure in mbar; None when the rig has no foreline gauge or
    /// it is over / under range.
    async fn read_foreline(&self) -> Result<Option<f64>>;
    async fn read_turbo(&self)   -> Result<TurboReading>;
    fn outputs(&self) -> Outputs;

    async fn set_valve(&self,  valve: Valve, open: bool) -> Result<()>;
    async fn set_turbo(&self,  on: bool)                 -> Result<()>;
    async fn set_scroll(&self, on: bool)                 -> Result<()>;

    /// AGC-100 screen: sends one mnemonic (with `args` when setting a
    /// parameter) and returns the controller's reply.
    async fn agc(&self, _mnemonic: &str, _args: Option<&str>) -> Result<String> {
        anyhow::bail!("No AGC-100 gauge controller is connected")
    }
}
