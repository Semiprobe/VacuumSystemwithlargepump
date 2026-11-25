//! System state types, sent to the UI on every poll tick.

use crate::hardware::Outputs;
use crate::interlock::InterlockStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum TurboState {
    #[default]
    Stopped,
    Accelerating,
    AtSpeed,
    Decelerating,
    Faulted,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum SeqState {
    #[default]
    Idle,
    PumpDown,
    AtVacuum,
    Vent,
    Vented,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SystemState {
    /// Chamber pressure in mbar. None when the gauge has no valid reading.
    pub chamber_mbar:    Option<f64>,
    /// Foreline pressure in mbar. None when there is no foreline gauge or no
    /// valid reading.
    pub foreline_mbar:   Option<f64>,

    pub turbo_speed_pct: f64,
    pub turbo_current_a: f64,
    pub turbo_temp_c:    Option<f64>,
    pub turbo_state:     TurboState,
    pub turbo_powered:   bool,

    pub outputs:         Outputs,

    /// Each interlock and whether it currently allows its action.
    pub interlocks:      Vec<InterlockStatus>,
    pub sequence_running: bool,

    pub demo_mode:       bool,
    pub last_error:      Option<String>,

    /// What the configured rig has, so the UI shows only those controls.
    pub layout:          Layout,
    /// SemiServer link for stage valves: None when no valve needs it.
    pub semiserver:      Option<bool>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct Layout {
    pub roughing: bool,
    pub backing:  bool,
    pub gate:     bool,
    pub vent:     bool,
    /// The scroll pump is switched by hand; its button confirms instead.
    pub scroll_manual: bool,
    /// The rig has a foreline gauge.
    pub foreline: bool,
}
