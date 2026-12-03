//! Tauri commands the frontend calls via `invoke('name', args)`.
//! Every pump / valve change goes through `interlock::set_*`.

use crate::csv_log::CsvLogger;
use crate::hardware::{demo::DemoHardware, real::RealHardware, Hardware, Valve};
use crate::interlock;
use crate::semiserver::{Link, LogFn};
use crate::sequencer::Sequencer;
use crate::settings::{ScrollControl, Settings};
use crate::state::SystemState;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub system:   Mutex<SystemState>,
    /// Swapped when demo mode or the ports change.
    pub hw:       Mutex<Arc<dyn Hardware>>,
    pub seq:      Arc<Sequencer>,
    pub csv:      Arc<CsvLogger>,
    /// SemiServer link for stage-controller valves (real hardware only).
    pub link:     Link,
    pub log:      LogFn,
}

impl AppState {
    fn snapshot(&self) -> (Arc<dyn Hardware>, Settings) {
        (self.hw.lock().unwrap().clone(), self.settings.lock().unwrap().clone())
    }

    /// Manual controls are locked out while a sequence is driving the rig.
    fn manual(&self) -> Result<(Arc<dyn Hardware>, Settings), String> {
        if self.seq.is_running() {
            return Err("A sequence is running — press Emergency Stop to take manual control.".into());
        }
        Ok(self.snapshot())
    }
}

/// Opens the hardware for these settings: the simulator in demo mode,
/// otherwise the Agilent controllers on their serial ports (and, for stage
/// valves, the SemiServer link).
pub fn open_hardware(set: &Settings, link: &Link, log: &LogFn) -> Result<Arc<dyn Hardware>, String> {
    if set.demo_mode {
        link.stop();
        Ok(Arc::new(DemoHardware::new(set)))
    } else {
        RealHardware::open(set, link.clone(), log.clone())
            .map(|h| Arc::new(h) as Arc<dyn Hardware>)
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
pub async fn save_settings(mut settings: Settings, state: State<'_, AppState>) -> Result<(), String> {
    if state.seq.is_running() {
        return Err("Stop the running sequence before changing settings.".into());
    }
    settings.validate()?;
    let (old_hw, old_set) = state.snapshot();
    // Re-opening the ports must never leave a running turbo without control.
    if !old_set.demo_mode {
        if let Ok(t) = old_hw.read_turbo().await {
            if t.powered || t.speed_pct >= old_set.turbo_stopped_pct {
                return Err(format!(
                    "Stop the turbo and let it spin down below {:.0}% before changing settings, \
                     so the app cannot lose control of it.", old_set.turbo_stopped_pct));
            }
        }
    }
    drop(old_hw);
    let mut result = Ok(());
    // Let go of the old serial ports (the poll loop may hold them for one more
    // read) before opening them again.
    *state.hw.lock().unwrap() = Arc::new(DemoHardware::new(&settings));
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let hw = match open_hardware(&settings, &state.link, &state.log) {
        Ok(h) => h,
        Err(e) => {
            // Put the previous hardware back rather than fall to the simulator.
            let previous = (!old_set.demo_mode).then(|| open_hardware(&old_set, &state.link, &state.log));
            match previous {
                Some(Ok(h)) => {
                    result = Err(format!("Could not open the hardware: {e}. The previous settings are still in use."));
                    settings = old_set;
                    h
                }
                _ => {
                    settings.demo_mode = true;
                    state.link.stop();
                    result = Err(format!("Could not open the hardware: {e}. Running in demo mode (simulated)."));
                    Arc::new(DemoHardware::new(&settings))
                }
            }
        }
    };
    settings.save();
    *state.settings.lock().unwrap() = settings.clone();
    *state.hw.lock().unwrap() = hw;
    if let Err(e) = state.csv.open_session(&settings.csv_log_dir) {
        result = result.and(Err(format!("CSV log could not be opened: {e}")));
    }
    result
}

#[tauri::command]
pub fn list_serial_ports() -> Vec<String> {
    serialport::available_ports().unwrap_or_default().into_iter().map(|p| p.port_name).collect()
}

#[tauri::command]
pub fn get_system(state: State<'_, AppState>) -> SystemState {
    state.system.lock().unwrap().clone()
}

#[tauri::command]
pub async fn set_valve(name: String, open: bool, state: State<'_, AppState>) -> Result<(), String> {
    let valve = match name.as_str() {
        "roughing" => Valve::Roughing,
        "backing"  => Valve::Backing,
        "gate"     => Valve::Gate,
        "vent"     => Valve::Vent,
        other => return Err(format!("Unknown valve: {other}")),
    };
    let (hw, set) = state.manual()?;
    interlock::set_valve(&*hw, &set, valve, open).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_turbo(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    let (hw, set) = state.manual()?;
    interlock::set_turbo(&*hw, &set, on).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_scroll(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    // A hand-switched scroll pump is confirmed by the operator, also while a
    // sequence is waiting for exactly that.
    let (hw, set) = match state.manual() {
        Ok(v) => v,
        Err(e) => {
            let (hw, set) = state.snapshot();
            if set.scroll_control != ScrollControl::Manual { return Err(e); }
            (hw, set)
        }
    };
    interlock::set_scroll(&*hw, &set, on).await.map_err(|e| e.to_string())
}

/// AGC-100 mnemonics the AGC-100 screen may read.
const AGC_READ: [&str; 9] = ["PR1", "SPS", "TID", "AYT", "ERR", "RHR", "TMP", "TLC", "BAU"];
/// ...and may also set. Not BAU: a new baud rate would cut the app off.
const AGC_SET: [&str; 26] = [
    "UNI", "SP1", "SP2", "DCD", "DGS", "FIL", "GAS", "COR", "HVC", "EUM", "FUM", "FSR", "OFS",
    "SC1", "PRE", "ERA", "DCB", "BAL", "DCS", "DCC", "LNG", "FMT", "EVA", "LOC", "SAV", "RES",
];

/// The AGC-100 screen: one mnemonic to the gauge controller (or the
/// simulated one in demo mode), with `args` when setting a parameter.
#[tauri::command]
pub async fn agc_command(mnemonic: String, args: Option<String>, state: State<'_, AppState>) -> Result<String, String> {
    let m = mnemonic.trim().to_ascii_uppercase();
    let settable = AGC_SET.contains(&m.as_str());
    if !settable && !AGC_READ.contains(&m.as_str()) {
        return Err(format!("{m} is not available from this screen"));
    }
    let args = args.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
    if let Some(a) = &args {
        if !settable { return Err(format!("{m} can only be read")); }
        if !a.chars().all(|c| c.is_ascii_alphanumeric() || ".,+-:".contains(c)) {
            return Err(format!("Invalid value for {m}: {a}"));
        }
    }
    let (hw, _) = state.snapshot();
    hw.agc(&m, args.as_deref()).await.map_err(|e| e.to_string())
}

#[derive(Clone, Copy)]
enum Run { PumpDown, Vent }

fn start(run: Run, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    if !state.seq.try_begin() {
        return Err("A sequence is already running.".into());
    }
    let seq = state.seq.clone();
    let (hw, set) = state.snapshot();
    tauri::async_runtime::spawn(async move {
        let res = match run {
            Run::PumpDown => seq.clone().pump_down(hw.clone(), set.clone()).await,
            Run::Vent     => seq.clone().vent(hw.clone(), set.clone()).await,
        };
        if let Err(e) = res {
            let msg = e.to_string();
            // A stop requested by the user has already been handled and published.
            if msg != "Sequence stopped" {
                let _ = app.emit("seq-error", &msg);
                seq.emergency_stop(&*hw, &set, &msg).await;
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn start_pump_down(state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    start(Run::PumpDown, state, app)
}

#[tauri::command]
pub fn start_vent(state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    start(Run::Vent, state, app)
}

#[tauri::command]
pub async fn emergency_stop(state: State<'_, AppState>) -> Result<(), String> {
    let (hw, set) = state.snapshot();
    state.seq.emergency_stop(&*hw, &set, "Emergency stop pressed").await;
    Ok(())
}
