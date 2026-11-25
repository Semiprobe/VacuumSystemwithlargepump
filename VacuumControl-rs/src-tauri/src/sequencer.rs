//! Automated pumpdown / vent, run as one tokio task so the UI never blocks.
//! Every output goes through `interlock::set_*`, so a sequence is held to
//! the same interlocks as the manual buttons.

use crate::hardware::{Hardware, Valve};
use crate::interlock;
use crate::settings::{ScrollControl, Settings};
use crate::state::SeqState;
use anyhow::{anyhow, Result};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::watch;
use tokio::time::{sleep, Duration, Instant};

/// "0.01 mbar", "1e-5 mbar".
/// Which gauges roughing waits on, for the progress message.
fn on_gauges(set: &Settings) -> &'static str {
    if set.has_foreline() { " on the chamber and foreline gauges" } else { "" }
}

/// Roughed far enough to start the turbo: the chamber, and the foreline gauge
/// when there is one (the Aachen procedure waits for that one, the red panel).
/// A foreline gauge that cannot be read is an error, not a wait.
async fn roughed(hw: &dyn Hardware, set: &Settings, target: f64) -> Result<bool> {
    if !hw.read_chamber().await?.is_some_and(|p| p <= target) { return Ok(false); }
    if !set.has_foreline() { return Ok(true); }
    Ok(hw.read_foreline().await
        .map_err(|e| anyhow!("Foreline gauge: {e}"))?
        .is_some_and(|p| p <= target))
}

fn fmt(mbar: f64) -> String {
    if mbar >= 0.01 { format!("{mbar} mbar") } else { format!("{mbar:.0e} mbar") }
}

#[derive(Debug, Clone)]
pub struct SeqUpdate {
    pub state:    SeqState,
    /// Step heading, e.g. "Step 3/7: Roughing Chamber".
    pub title:    String,
    /// 0..=1.
    pub progress: f64,
    pub message:  String,
}

impl Default for SeqUpdate {
    fn default() -> Self {
        Self { state: SeqState::Idle, title: "Idle".into(), progress: 0.0, message: "Ready for operation".into() }
    }
}

pub struct Sequencer {
    abort_flag: AtomicBool,
    running:    AtomicBool,
    pub updates: watch::Sender<SeqUpdate>,
    /// Called with every update. The watch channel above keeps only the
    /// latest, so a step that ends at once would otherwise never be shown.
    listener: std::sync::Mutex<Option<Box<dyn Fn(&SeqUpdate) + Send + Sync>>>,
}

/// Clears the running flag however the sequence ends.
struct RunGuard<'a>(&'a AtomicBool);
impl Drop for RunGuard<'_> {
    fn drop(&mut self) { self.0.store(false, Ordering::SeqCst); }
}

impl Sequencer {
    pub fn new() -> Arc<Self> {
        let (tx, _rx) = watch::channel(SeqUpdate::default());
        Arc::new(Self {
            abort_flag: AtomicBool::new(false),
            running:    AtomicBool::new(false),
            updates:    tx,
            listener:   std::sync::Mutex::new(None),
        })
    }

    pub fn set_listener(&self, f: impl Fn(&SeqUpdate) + Send + Sync + 'static) {
        *self.listener.lock().unwrap() = Some(Box::new(f));
    }

    pub fn is_running(&self) -> bool { self.running.load(Ordering::SeqCst) }

    /// Claims the sequencer for a new run; false if one is already running.
    pub fn try_begin(&self) -> bool {
        let ok = self.running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok();
        if ok { self.abort_flag.store(false, Ordering::SeqCst); }
        ok
    }

    pub fn abort(&self) { self.abort_flag.store(true, Ordering::SeqCst); }

    fn publish(&self, state: SeqState, title: &str, progress: f64, msg: &str) {
        let u = SeqUpdate { state, title: title.into(), progress, message: msg.into() };
        if let Some(f) = self.listener.lock().unwrap().as_ref() { f(&u); }
        // send_replace: keep the latest value even with no receiver.
        self.updates.send_replace(u);
    }

    /// Pumpdown (the caller has already claimed the sequencer with `try_begin`).
    /// With a roughing valve the chamber is roughed through it; without one,
    /// through the stopped turbo (the Aachen layout).
    pub async fn pump_down(self: Arc<Self>, hw: Arc<dyn Hardware>, set: Settings) -> Result<()> {
        let _run = RunGuard(&self.running);
        if set.fitted(Valve::Roughing) {
            if !set.fitted(Valve::Gate) {
                return Err(anyhow!("A roughing valve needs a gate valve to hand over to the turbo — see Settings"));
            }
            self.pump_down_bypass(&*hw, &set).await
        } else {
            self.pump_down_through_turbo(&*hw, &set).await
        }
    }

    /// Roughing through the stopped turbo (Agilent's sequence for a chamber
    /// without a rough bypass):
    ///   1. Close vent.  2. Open the backing valve and the gate, if fitted.
    ///   3. Scroll pump on (by hand: wait for the operator).
    ///   4. Rough to the turbo start pressure.  5. Start the turbo.
    ///   6. Wait for speed.  7. Wait for base pressure.
    async fn pump_down_through_turbo(&self, hw: &dyn Hardware, set: &Settings) -> Result<()> {
        let st = SeqState::PumpDown;

        let t = "Step 1/7: Initial State";
        self.publish(st, t, 0.02, "Closing vent valve");
        self.close_if_fitted(hw, set, Valve::Vent).await?;
        self.sleep_or_abort(Duration::from_millis(1000)).await?;

        let t = "Step 2/7: Opening the Pumping Path";
        let path: Vec<&str> = [(Valve::Backing, "backing"), (Valve::Gate, "gate")].iter()
            .filter(|(v, _)| set.fitted(*v)).map(|(_, n)| *n).collect();
        self.publish(st, t, 0.08, &if path.is_empty() {
            "Turbo is open to the chamber and the scroll pump".to_string()
        } else {
            format!("Opening the {} valve{}", path.join(" and "), if path.len() > 1 { "s" } else { "" })
        });
        if set.fitted(Valve::Backing) {
            interlock::set_valve(hw, set, Valve::Backing, true).await?;
        }
        if set.fitted(Valve::Gate) {
            interlock::set_valve(hw, set, Valve::Gate, true).await?;
        }
        self.sleep_or_abort(Duration::from_millis(1000)).await?;

        self.scroll_on(hw, set, "Step 3/7: Scroll Pump", 0.12).await?;

        let t = "Step 4/7: Roughing Chamber";
        let target = set.turbo_start_max_mbar;
        self.publish(st, t, 0.18, &format!("Roughing through the turbo, waiting for ≤ {}{}", fmt(target), on_gauges(set)));
        self.wait_until(set.roughing_timeout_s, st, t, 0.18, 0.45,
            "Roughing timed out — check for a leak or the scroll pump", || async {
                roughed(hw, set, target).await
            }).await?;

        let t = "Step 5/7: Starting Turbo Pump";
        self.publish(st, t, 0.50, "Turbo pump starting…");
        interlock::set_turbo(hw, set, true).await?;
        self.sleep_or_abort(Duration::from_millis(1000)).await?;

        let t = "Step 6/7: Waiting for Speed";
        let min_speed = set.gate_open_min_speed_pct;
        self.publish(st, t, 0.55, &format!("Turbo accelerating to {min_speed:.0}%{}…", if set.soft_start_due() { " (soft start, slow)" } else { "" }));
        self.wait_until(set.turbo_spinup_timeout_s(), st, t, 0.55, 0.85,
            "Turbo did not reach speed — check the scroll pump and foreline", || async {
                self.check_turbo_safety(hw, set).await?;
                Ok(hw.read_turbo().await?.speed_pct >= min_speed)
            }).await?;

        self.pump_to_base(hw, set, "Step 7/7: Pumping to Base Pressure").await
    }

    /// Roughing through the roughing valve:
    ///   1. Close gate, roughing and vent; open backing.
    ///   2. Start the scroll pump.
    ///   3. Open roughing; wait for the turbo start pressure.
    ///   4. Start the turbo (interlocked on pressure).
    ///   5. Wait for gate speed and gate pressure.
    ///   6. Close roughing, open the gate (interlocked).
    ///   7. Wait for base pressure.
    async fn pump_down_bypass(&self, hw: &dyn Hardware, set: &Settings) -> Result<()> {
        let set = set.clone();
        let st = SeqState::PumpDown;

        let t = "Step 1/7: Initial State";
        self.publish(st, t, 0.02, "Closing gate, roughing and vent valves; opening backing valve");
        interlock::set_valve(hw, &set, Valve::Gate, false).await?;
        self.close_if_fitted(hw, &set, Valve::Vent).await?;
        interlock::set_valve(hw, &set, Valve::Roughing, false).await?;
        if set.fitted(Valve::Backing) {
            interlock::set_valve(hw, &set, Valve::Backing, true).await?;
        }
        self.sleep_or_abort(Duration::from_millis(1000)).await?;

        self.scroll_on(hw, &set, "Step 2/7: Scroll Pump", 0.10).await?;

        let t = "Step 3/7: Roughing Chamber";
        let target = set.turbo_start_max_mbar;
        self.publish(st, t, 0.15, &format!("Roughing — waiting for ≤ {}{}", fmt(target), on_gauges(&set)));
        interlock::set_valve(hw, &set, Valve::Roughing, true).await?;
        self.wait_until(set.roughing_timeout_s, st, t, 0.15, 0.45,
            "Roughing timed out — check for a leak or the scroll pump", || async {
                roughed(hw, &set, target).await
            }).await?;

        let t = "Step 4/7: Starting Turbo Pump";
        self.publish(st, t, 0.50, "Turbo pump starting…");
        interlock::set_turbo(hw, &set, true).await?;
        self.sleep_or_abort(Duration::from_millis(1000)).await?;

        let t = "Step 5/7: Waiting for Speed";
        let (min_speed, gate_p) = (set.gate_open_min_speed_pct, set.gate_open_max_mbar);
        self.publish(st, t, 0.55, &format!("Turbo accelerating to {min_speed:.0}%{}…", if set.soft_start_due() { " (soft start, slow)" } else { "" }));
        self.wait_until(set.turbo_spinup_timeout_s(), st, t, 0.55, 0.80,
            "Turbo did not reach speed — check the backing pump and foreline", || async {
                self.check_turbo_safety(hw, &set).await?;
                let tr = hw.read_turbo().await?;
                let p = hw.read_chamber().await?;
                Ok(tr.speed_pct >= min_speed && p.is_some_and(|p| p <= gate_p))
            }).await?;

        let t = "Step 6/7: Opening Gate Valve";
        self.publish(st, t, 0.85, "Closing roughing valve, opening gate valve");
        interlock::set_valve(hw, &set, Valve::Roughing, false).await?;
        self.sleep_or_abort(Duration::from_millis(500)).await?;
        interlock::set_valve(hw, &set, Valve::Gate, true).await?;

        self.pump_to_base(hw, &set, "Step 7/7: Pumping to Base Pressure").await
    }

    /// Last pumpdown step: wait for base pressure. No timeout -- reaching base
    /// pressure may take a long time; Stop ends it.
    async fn pump_to_base(&self, hw: &dyn Hardware, set: &Settings, title: &str) -> Result<()> {
        let base = set.at_vacuum_mbar;
        self.publish(SeqState::PumpDown, title, 0.90, &format!("Waiting for ≤ {}", fmt(base)));
        loop {
            self.check_abort()?;
            self.check_turbo_safety(hw, set).await?;
            if hw.read_chamber().await?.is_some_and(|p| p <= base) { break; }
            sleep(Duration::from_millis(500)).await;
        }
        self.publish(SeqState::AtVacuum, "Pumpdown Complete", 1.0, "System at high vacuum");
        Ok(())
    }

    /// Scroll pump on. Serial: start it. By hand: wait for the operator to
    /// switch it on and confirm with the scroll pump's button.
    async fn scroll_on(&self, hw: &dyn Hardware, set: &Settings, title: &str, progress: f64) -> Result<()> {
        let st = SeqState::PumpDown;
        if set.scroll_control == ScrollControl::Serial {
            self.publish(st, title, progress, "Scroll pump starting…");
            interlock::set_scroll(hw, set, true).await?;
            return self.sleep_or_abort(Duration::from_millis(2000)).await;
        }
        if hw.outputs().scroll_on {
            self.publish(st, title, progress, "Scroll pump already on");
            return Ok(());
        }
        self.publish(st, title, progress,
            "Switch ON the scroll pump at the pump, then press its CONFIRM ON button here");
        // No timeout: it waits for the operator; Stop ends it.
        loop {
            self.check_abort()?;
            if hw.outputs().scroll_on { return Ok(()); }
            sleep(Duration::from_millis(250)).await;
        }
    }

    /// Close a valve the rig has; nothing for one it has not.
    async fn close_if_fitted(&self, hw: &dyn Hardware, set: &Settings, valve: Valve) -> Result<()> {
        if set.fitted(valve) { interlock::set_valve(hw, set, valve, false).await } else { Ok(()) }
    }

    /// Vent (claimed with `try_begin`):
    ///   1. Close the gate.  2. Stop the turbo; wait for spin-down.
    ///   3. Close backing, stop the scroll.  4. Open vent; wait for atmosphere; close vent.
    pub async fn vent(self: Arc<Self>, hw: Arc<dyn Hardware>, set: Settings) -> Result<()> {
        let _run = RunGuard(&self.running);
        let hw = &*hw;
        let st = SeqState::Vent;

        if !set.fitted(Valve::Vent) {
            return Err(anyhow!("No vent valve is set up — vent the chamber by hand, or set the valve up in Settings"));
        }
        self.publish(st, "Venting: Closing Gate", 0.05,
            if set.fitted(Valve::Gate) { "Closing the gate valve…" } else { "No gate valve: the turbo vents with the chamber" });
        self.close_if_fitted(hw, &set, Valve::Gate).await?;
        self.close_if_fitted(hw, &set, Valve::Roughing).await?;
        self.sleep_or_abort(Duration::from_millis(1000)).await?;

        let t = "Venting: Stopping Turbo";
        let stopped = set.turbo_stopped_pct;
        self.publish(st, t, 0.15, &format!("Turbo spinning down to below {stopped:.0}%…"));
        interlock::set_turbo(hw, &set, false).await?;
        self.wait_until(set.spindown_timeout_s, st, t, 0.15, 0.55,
            "Turbo did not spin down in time", || async {
                Ok(hw.read_turbo().await?.speed_pct < stopped)
            }).await?;

        if set.scroll_control == ScrollControl::Serial {
            self.publish(st, "Venting: Stopping Scroll", 0.60, "Closing backing valve, stopping scroll pump…");
            self.close_if_fitted(hw, &set, Valve::Backing).await?;
            interlock::set_scroll(hw, &set, false).await?;
            self.sleep_or_abort(Duration::from_millis(1000)).await?;
        } else {
            // The gate is shut, so the scroll pump can keep the turbo's side
            // pumped; the operator switches it off by hand if wanted.
            self.publish(st, "Venting: Turbo Stopped", 0.60,
                "Turbo stopped. The scroll pump can be switched off by hand now, or left running");
            self.close_if_fitted(hw, &set, Valve::Backing).await?;
            self.sleep_or_abort(Duration::from_millis(1000)).await?;
        }

        let t = "Venting: Opening Vent";
        let atm = set.vent_complete_mbar;
        self.publish(st, t, 0.65, "Venting to atmosphere…");
        interlock::set_valve(hw, &set, Valve::Vent, true).await?;
        self.wait_until(set.vent_timeout_s, st, t, 0.65, 0.95,
            "Vent did not complete — check the N₂ supply and vent valve", || async {
                // No reading while venting means the gauge is over range: vented.
                Ok(hw.read_chamber().await?.is_none_or(|p| p >= atm))
            }).await?;
        // The gauge reads roughly near atmosphere and the door only opens at
        // atmosphere, so keep venting a while longer before closing.
        if set.vent_hold_s > 0 {
            self.publish(st, "Venting: Reaching Atmosphere", 0.96,
                &format!("Holding the vent open {} s more so the chamber reaches atmosphere", set.vent_hold_s));
            self.sleep_or_abort(Duration::from_secs(set.vent_hold_s as u64)).await?;
        }
        interlock::set_valve(hw, &set, Valve::Vent, false).await?;

        self.publish(SeqState::Vented, "Vent Complete", 1.0, "Chamber at atmospheric pressure");
        Ok(())
    }

    /// Emergency stop: close the gate, stop the turbo, close roughing and vent.
    /// The scroll pump and backing valve are left as they are, so the turbo's
    /// exhaust stays pumped while it spins down. The message says what was
    /// done, and plainly what failed.
    pub async fn emergency_stop(&self, hw: &dyn Hardware, set: &Settings, reason: &str) {
        self.abort();
        let _ = Self::safe_outputs(hw, set).await;
        // A sequence caught mid-command could still send one more output after
        // the lines above, so wait for it to end and make everything safe again.
        let until = Instant::now() + Duration::from_secs(3);
        while self.is_running() && Instant::now() < until {
            sleep(Duration::from_millis(50)).await;
        }
        let failed = Self::safe_outputs(hw, set).await;
        let msg = if failed.is_empty() {
            let mut done = vec!["turbo stopping".to_string()];
            for v in [Valve::Gate, Valve::Roughing, Valve::Vent] {
                if set.fitted(v) { done.push(format!("{} closed", v.label().to_lowercase())); }
            }
            let kept = if set.fitted(Valve::Backing) { "backing valve and scroll pump left as they were" }
                       else { "scroll pump left as it was" };
            format!("{reason}: {}; {kept}", done.join(", "))
        } else {
            format!("{reason}: NOT EVERYTHING WAS MADE SAFE: {}", failed.join("; "))
        };
        self.publish(SeqState::Stopped, "Emergency Stop", 0.0, &msg);
    }

    // ── Helpers ─────────────────────────────────────────────────────────

    /// Gate closed, turbo stopped, roughing and vent closed (valves the rig
    /// has). Returns what could not be done.
    async fn safe_outputs(hw: &dyn Hardware, set: &Settings) -> Vec<String> {
        let mut failed = Vec::new();
        if set.fitted(Valve::Gate) {
            if let Err(e) = hw.set_valve(Valve::Gate, false).await { failed.push(format!("gate not closed ({e})")); }
        }
        if let Err(e) = hw.set_turbo(false).await { failed.push(format!("turbo not stopped ({e})")); }
        for v in [Valve::Roughing, Valve::Vent] {
            if set.fitted(v) {
                if let Err(e) = hw.set_valve(v, false).await {
                    failed.push(format!("{} not closed ({e})", v.label().to_lowercase()));
                }
            }
        }
        failed
    }

    fn check_abort(&self) -> Result<()> {
        if self.abort_flag.load(Ordering::SeqCst) { Err(anyhow!("Sequence stopped")) } else { Ok(()) }
    }

    async fn sleep_or_abort(&self, d: Duration) -> Result<()> {
        let until = Instant::now() + d;
        while Instant::now() < until {
            self.check_abort()?;
            sleep((until - Instant::now()).min(Duration::from_millis(100))).await;
        }
        Ok(())
    }

    async fn check_turbo_safety(&self, hw: &dyn Hardware, set: &Settings) -> Result<()> {
        let t = hw.read_turbo().await?;
        if let Some(temp) = t.temp_c {
            if temp >= set.turbo_overtemp_c {
                return Err(anyhow!("Turbo over-temperature ({temp:.1} °C, limit {:.1} °C)", set.turbo_overtemp_c));
            }
        }
        if t.state == crate::state::TurboState::Faulted {
            return Err(anyhow!("Turbo controller reported a fault"));
        }
        Ok(())
    }

    /// Polls `cond` every 500 ms until true, moving the progress bar from
    /// `lo` toward `hi` with elapsed / timeout. `timeout_s == 0` = no timeout.
    #[allow(clippy::too_many_arguments)]
    async fn wait_until<F, Fut>(&self, timeout_s: u32, state: SeqState, title: &str,
                                lo: f64, hi: f64, timeout_msg: &str, cond: F) -> Result<()>
    where
        F:   Fn() -> Fut,
        Fut: std::future::Future<Output = Result<bool>>,
    {
        let start = Instant::now();
        let base_msg = self.updates.borrow().message.clone();
        loop {
            self.check_abort()?;
            if cond().await? { return Ok(()); }
            let elapsed = start.elapsed().as_secs_f64();
            if timeout_s > 0 {
                if elapsed < 1.0 {
                    // too early to show elapsed time
                } else if elapsed >= timeout_s as f64 {
                    return Err(anyhow!("{timeout_msg} (after {timeout_s} s)"));
                } else {
                    let prog = lo + (hi - lo) * (elapsed / timeout_s as f64);
                    self.publish(state, title, prog, &format!("{base_msg} ({elapsed:.0} s)"));
                }
            }
            sleep(Duration::from_millis(500)).await;
        }
    }
}
