//! Pure, deterministic boost governor state machine.

use crate::config::{BatteryPolicy, Config};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    Manual,
    Battery,
    PlatformPowerSave,
    RuntimeSuspended,
    Sleeping,
    ResumeGuard,
    GameExplicit,
    GameAuto,
}

impl PauseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Battery => "battery",
            Self::PlatformPowerSave => "platform-powersave",
            Self::RuntimeSuspended => "runtime-suspended",
            Self::Sleeping => "sleeping",
            Self::ResumeGuard => "resume-guard",
            Self::GameExplicit => "game-explicit",
            Self::GameAuto => "game-auto",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    ApplyBoost,
    ReleaseBoost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Boosted,
    Paused(PauseReason),
}

/// Desired VRAM lock mode when `mem_sticky = true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyMemTarget {
    Off,
    /// Flat desktop lock (`mem_min..mem_min`) — prevents needless `P3 <-> P0` (`5501 <-> 7001`) overshoot.
    Flat,
    /// Full high-bandwidth lock (`mem_min..mem_max`) — gaming / heavy 3D load.
    Full,
}

impl StickyMemTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Flat => "flat",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Governor {
    state: State,
    boost_started_ms: u64,
    boost_deadline_ms: u64,
    last_release_ms: Option<u64>,
    resume_guard_until_ms: Option<u64>,
    pending_boost: bool,
    manual_pause: bool,
    sleeping: bool,
    runtime_suspended: bool,
    game_explicit: bool,
    game_auto: bool,
    dec_auto: bool,
    on_ac: Option<bool>,
    powersave_profile: bool,
    high_util_since_ms: Option<u64>,
    low_util_since_ms: Option<u64>,
    high_dec_since_ms: Option<u64>,
    low_dec_since_ms: Option<u64>,
    last_activity_ms: u64,
    pub boosts_applied: u64,
    pub boosts_coalesced: u64,
    pub releases_applied: u64,
    pub boosts_suppressed: u64,
}

impl Governor {
    pub fn new() -> Self {
        Self {
            state: State::Idle,
            boost_started_ms: 0,
            boost_deadline_ms: 0,
            last_release_ms: None,
            resume_guard_until_ms: None,
            pending_boost: false,
            manual_pause: false,
            sleeping: false,
            runtime_suspended: false,
            game_explicit: false,
            game_auto: false,
            dec_auto: false,
            on_ac: Some(true),
            powersave_profile: false,
            high_util_since_ms: None,
            low_util_since_ms: None,
            high_dec_since_ms: None,
            low_dec_since_ms: None,
            last_activity_ms: 0,
            boosts_applied: 0,
            boosts_coalesced: 0,
            releases_applied: 0,
            boosts_suppressed: 0,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Target sticky VRAM state for the current governor state.
    /// Any pause state (battery, quiet, sleep, manual, RTD3, game, or heavy NVDEC)
    /// fully unlocks VRAM (`Off`) so GSP-RM has unconstrained control — avoids
    /// `SetMemoryLockedClocks` flickering/stutter during 8K NVDEC playback.
    pub fn sticky_mem_target(&self, cfg: &Config) -> StickyMemTarget {
        match self.state {
            State::Idle | State::Boosted => {
                if cfg.mem_flat_desktop {
                    StickyMemTarget::Flat
                } else {
                    StickyMemTarget::Full
                }
            }
            State::Paused(_) => StickyMemTarget::Off,
        }
    }

    pub fn mark_active(&mut self, now_ms: u64) {
        self.last_activity_ms = now_ms;
    }

    /// Whether `powermizer_sticky` should hold `PREFER_MAX_PERF` in this state.
    /// Kept active across desktop, games, and movies; drops back to `adaptive`
    /// on battery, quiet/low-power, sleep, resume guard, RTD3, pause, or after
    /// `powermizer_idle_ms` with no input and idle GPU/NVDEC.
    pub fn sticky_powermizer_max(&self, now_ms: u64, cfg: &Config) -> bool {
        let state_ok = matches!(
            self.state,
            State::Idle
                | State::Boosted
                | State::Paused(PauseReason::GameExplicit | PauseReason::GameAuto)
        );
        if !state_ok {
            return false;
        }
        if matches!(
            self.state,
            State::Paused(PauseReason::GameExplicit | PauseReason::GameAuto)
        ) {
            return true;
        }
        cfg.powermizer_idle_ms == 0
            || now_ms.saturating_sub(self.last_activity_ms) < cfg.powermizer_idle_ms
    }

    pub fn set_environment(
        &mut self,
        now_ms: u64,
        on_ac: Option<bool>,
        powersave_profile: bool,
        runtime_suspended: bool,
        cfg: &Config,
    ) -> Action {
        self.on_ac = on_ac;
        self.powersave_profile = powersave_profile;
        self.runtime_suspended = runtime_suspended;
        self.reconcile(now_ms, cfg)
    }

    pub fn set_manual_pause(&mut self, now_ms: u64, paused: bool, cfg: &Config) -> Action {
        self.manual_pause = paused;
        self.reconcile(now_ms, cfg)
    }

    pub fn set_game_explicit(&mut self, now_ms: u64, active: bool, cfg: &Config) -> Action {
        self.game_explicit = active;
        self.reconcile(now_ms, cfg)
    }

    pub fn on_sleep(&mut self, now_ms: u64, cfg: &Config) -> Action {
        self.sleeping = true;
        self.pending_boost = false;
        self.reconcile(now_ms, cfg)
    }

    pub fn on_wake(&mut self, now_ms: u64, cfg: &Config) -> Action {
        self.sleeping = false;
        self.pending_boost = false;
        self.last_activity_ms = now_ms;
        self.resume_guard_until_ms = Some(now_ms.saturating_add(cfg.resume_guard_ms));
        self.reconcile(now_ms, cfg)
    }

    pub fn on_gpu_util(&mut self, now_ms: u64, gpu_util_pct: u32, cfg: &Config) -> Action {
        if cfg.game_util_threshold == 0 || cfg.game_check_ms == 0 {
            return Action::None;
        }
        if !self.game_auto {
            self.low_util_since_ms = None;
            if gpu_util_pct >= cfg.game_util_threshold {
                let since = *self.high_util_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= cfg.game_enter_ms {
                    self.game_auto = true;
                    self.high_util_since_ms = None;
                    return self.reconcile(now_ms, cfg);
                }
            } else {
                self.high_util_since_ms = None;
            }
        } else {
            self.high_util_since_ms = None;
            if gpu_util_pct < cfg.game_exit_threshold {
                let since = *self.low_util_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= cfg.game_exit_ms {
                    self.game_auto = false;
                    self.low_util_since_ms = None;
                    return self.reconcile(now_ms, cfg);
                }
            } else {
                self.low_util_since_ms = None;
            }
        }
        Action::None
    }

    pub fn on_dec_util(&mut self, now_ms: u64, dec_util_pct: u32, cfg: &Config) -> Action {
        if cfg.dec_util_threshold == 0 || cfg.dec_check_ms == 0 {
            return Action::None;
        }
        if !self.dec_auto {
            self.low_dec_since_ms = None;
            if dec_util_pct >= cfg.dec_util_threshold {
                let since = *self.high_dec_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= cfg.dec_enter_ms {
                    self.dec_auto = true;
                    self.high_dec_since_ms = None;
                    return self.reconcile(now_ms, cfg);
                }
            } else {
                self.high_dec_since_ms = None;
            }
        } else {
            self.high_dec_since_ms = None;
            if dec_util_pct < cfg.game_exit_threshold {
                let since = *self.low_dec_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= cfg.dec_exit_ms {
                    self.dec_auto = false;
                    self.low_dec_since_ms = None;
                    return self.reconcile(now_ms, cfg);
                }
            } else {
                self.low_dec_since_ms = None;
            }
        }
        Action::None
    }

    fn effective_hold_ms(&self, cfg: &Config) -> u64 {
        if self.on_ac == Some(false) && cfg.on_battery == BatteryPolicy::Tight {
            cfg.battery_hold_ms
        } else {
            cfg.hold_ms
        }
    }

    fn pause_reason(&self, now_ms: u64, cfg: &Config) -> Option<PauseReason> {
        if self.sleeping {
            return Some(PauseReason::Sleeping);
        }
        if let Some(until) = self.resume_guard_until_ms {
            if now_ms < until {
                return Some(PauseReason::ResumeGuard);
            }
        }
        if self.manual_pause {
            return Some(PauseReason::Manual);
        }
        if cfg.rtd3_aware && self.runtime_suspended {
            return Some(PauseReason::RuntimeSuspended);
        }
        if cfg.respect_platform_profile && self.powersave_profile {
            return Some(PauseReason::PlatformPowerSave);
        }
        if self.on_ac == Some(false) && cfg.on_battery == BatteryPolicy::Pause {
            return Some(PauseReason::Battery);
        }
        if self.game_explicit {
            return Some(PauseReason::GameExplicit);
        }
        if self.game_auto || self.dec_auto {
            return Some(PauseReason::GameAuto);
        }
        None
    }

    fn reconcile(&mut self, now_ms: u64, cfg: &Config) -> Action {
        if self
            .resume_guard_until_ms
            .map(|u| now_ms >= u)
            .unwrap_or(false)
        {
            self.resume_guard_until_ms = None;
        }

        if let Some(reason) = self.pause_reason(now_ms, cfg) {
            let was_boosted = self.state == State::Boosted;
            self.state = State::Paused(reason);
            self.pending_boost = false;
            if was_boosted {
                self.last_release_ms = Some(now_ms);
                self.releases_applied += 1;
                return Action::ReleaseBoost;
            }
            return Action::None;
        }

        if matches!(self.state, State::Paused(_)) {
            self.state = State::Idle;
        }
        Action::None
    }

    pub fn on_boost(&mut self, now_ms: u64, custom_hold_ms: Option<u64>, cfg: &Config) -> Action {
        self.last_activity_ms = now_ms;
        let _ = self.reconcile(now_ms, cfg);
        if matches!(self.state, State::Paused(_)) {
            self.boosts_suppressed += 1;
            return Action::None;
        }

        let hold = custom_hold_ms.unwrap_or_else(|| self.effective_hold_ms(cfg));
        match self.state {
            State::Boosted => {
                let new_deadline = now_ms.saturating_add(hold);
                if new_deadline > self.boost_deadline_ms {
                    self.boost_deadline_ms = new_deadline;
                }
                self.boosts_coalesced += 1;
                Action::None
            }
            State::Idle => {
                if let Some(rel) = self.last_release_ms {
                    if now_ms.saturating_sub(rel) < cfg.release_cooldown_ms {
                        self.pending_boost = true;
                        self.boosts_suppressed += 1;
                        return Action::None;
                    }
                }
                self.enter_boost(now_ms, hold, cfg)
            }
            State::Paused(_) => Action::None,
        }
    }

    fn enter_boost(&mut self, now_ms: u64, hold_ms: u64, cfg: &Config) -> Action {
        self.state = State::Boosted;
        self.boost_started_ms = now_ms;
        let min_end = now_ms.saturating_add(cfg.min_boost_ms);
        let hold_end = now_ms.saturating_add(hold_ms);
        self.boost_deadline_ms = min_end.max(hold_end);
        self.pending_boost = false;
        self.boosts_applied += 1;
        Action::ApplyBoost
    }

    pub fn tick(&mut self, now_ms: u64, cfg: &Config) -> Action {
        let act = self.reconcile(now_ms, cfg);
        if act != Action::None {
            return act;
        }
        match self.state {
            State::Boosted => {
                if now_ms >= self.boost_deadline_ms {
                    self.state = State::Idle;
                    self.last_release_ms = Some(now_ms);
                    self.releases_applied += 1;
                    return Action::ReleaseBoost;
                }
                Action::None
            }
            State::Idle => {
                if self.pending_boost {
                    let ready = self
                        .last_release_ms
                        .map(|r| now_ms.saturating_sub(r) >= cfg.release_cooldown_ms)
                        .unwrap_or(true);
                    if ready {
                        let hold = self.effective_hold_ms(cfg);
                        return self.enter_boost(now_ms, hold, cfg);
                    }
                }
                Action::None
            }
            State::Paused(_) => Action::None,
        }
    }

    pub fn next_timeout_ms(&self, now_ms: u64, cfg: &Config, max_ms: u64) -> u64 {
        let mut best = max_ms;
        if let Some(until) = self.resume_guard_until_ms {
            if until > now_ms {
                best = best.min(until - now_ms);
            }
        }
        match self.state {
            State::Boosted => {
                best = best.min(self.boost_deadline_ms.saturating_sub(now_ms));
            }
            State::Idle if self.pending_boost => {
                if let Some(rel) = self.last_release_ms {
                    let ready_at = rel.saturating_add(cfg.release_cooldown_ms);
                    best = best.min(ready_at.saturating_sub(now_ms));
                } else {
                    best = 0;
                }
            }
            _ => {}
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            hold_ms: 2000,
            battery_hold_ms: 600,
            min_boost_ms: 1200,
            release_cooldown_ms: 500,
            resume_guard_ms: 4000,
            on_battery: BatteryPolicy::Pause,
            respect_platform_profile: true,
            rtd3_aware: true,
            game_util_threshold: 75,
            dec_util_threshold: 70,
            dec_enter_ms: 0,
            dec_exit_ms: 15000,
            dec_check_ms: 250,
            game_enter_ms: 3000,
            game_exit_threshold: 30,
            game_exit_ms: 2000,
            game_check_ms: 1000,
            ..Config::default()
        }
    }

    #[test]
    fn immediate_attack_and_coalesced_hold() {
        let c = cfg();
        let mut g = Governor::new();
        assert_eq!(g.on_boost(100, None, &c), Action::ApplyBoost);
        assert_eq!(g.state(), State::Boosted);
        assert_eq!(g.on_boost(500, None, &c), Action::None);
        assert_eq!(g.on_boost(1200, None, &c), Action::None);
        assert_eq!(g.boosts_applied, 1);
        assert_eq!(g.boosts_coalesced, 2);
        assert_eq!(g.tick(3199, &c), Action::None);
        assert_eq!(g.tick(3200, &c), Action::ReleaseBoost);
        assert_eq!(g.state(), State::Idle);
    }

    #[test]
    fn anti_thrash_cooldown_defers_boost() {
        let c = cfg();
        let mut g = Governor::new();
        assert_eq!(g.on_boost(0, Some(100), &c), Action::ApplyBoost);
        assert_eq!(g.tick(1199, &c), Action::None);
        assert_eq!(g.tick(1200, &c), Action::ReleaseBoost);
        assert_eq!(g.on_boost(1300, None, &c), Action::None);
        assert_eq!(g.tick(1699, &c), Action::None);
        assert_eq!(g.tick(1700, &c), Action::ApplyBoost);
        assert_eq!(g.boosts_applied, 2);
    }

    #[test]
    fn respects_battery_platform_and_rtd3() {
        let c = cfg();
        let mut g = Governor::new();
        assert_eq!(g.on_boost(0, None, &c), Action::ApplyBoost);
        assert_eq!(
            g.set_environment(200, Some(true), false, true, &c),
            Action::ReleaseBoost
        );
        assert_eq!(g.state(), State::Paused(PauseReason::RuntimeSuspended));
        assert_eq!(g.on_boost(300, None, &c), Action::None);
        assert_eq!(
            g.set_environment(400, Some(false), false, false, &c),
            Action::None
        );
        assert_eq!(g.state(), State::Paused(PauseReason::Battery));
        assert_eq!(
            g.set_environment(500, Some(true), true, false, &c),
            Action::None
        );
        assert_eq!(g.state(), State::Paused(PauseReason::PlatformPowerSave));
        assert_eq!(
            g.set_environment(600, Some(true), false, false, &c),
            Action::None
        );
        assert_eq!(g.state(), State::Idle);
        assert_eq!(g.on_boost(1000, None, &c), Action::ApplyBoost);
    }

    #[test]
    fn sleep_and_resume_guard_protect_gsp() {
        let c = cfg();
        let mut g = Governor::new();
        assert_eq!(g.on_boost(0, None, &c), Action::ApplyBoost);
        assert_eq!(g.on_sleep(100, &c), Action::ReleaseBoost);
        assert_eq!(g.state(), State::Paused(PauseReason::Sleeping));
        assert_eq!(g.on_wake(5000, &c), Action::None);
        assert_eq!(g.state(), State::Paused(PauseReason::ResumeGuard));
        assert_eq!(g.on_boost(8999, None, &c), Action::None);
        assert_eq!(g.on_boost(9000, None, &c), Action::ApplyBoost);
    }

    #[test]
    fn auto_game_passthrough() {
        let c = cfg();
        let mut g = Governor::new();
        assert_eq!(g.on_boost(0, None, &c), Action::ApplyBoost);
        assert_eq!(g.on_gpu_util(1000, 90, &c), Action::None);
        assert_eq!(g.on_gpu_util(3000, 95, &c), Action::None);
        assert_eq!(g.on_gpu_util(4000, 98, &c), Action::ReleaseBoost);
        assert_eq!(g.state(), State::Paused(PauseReason::GameAuto));
        assert_eq!(g.on_gpu_util(5000, 10, &c), Action::None);
        assert_eq!(g.on_gpu_util(7000, 10, &c), Action::None);
        assert_eq!(g.state(), State::Idle);
    }

    #[test]
    fn sticky_mem_policy_tracks_active_ac_and_flat_desktop() {
        let mut c = cfg();
        c.mem_flat_desktop = true;
        let mut g = Governor::new();
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Flat); // Idle on AC
        assert_eq!(g.on_boost(0, None, &c), Action::ApplyBoost);
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Flat); // Boosted desktop
        assert_eq!(
            g.set_environment(100, Some(false), false, false, &c),
            Action::ReleaseBoost
        );
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Off); // Battery
        assert_eq!(
            g.set_environment(200, Some(true), true, false, &c),
            Action::None
        );
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Off); // Quiet/low-power
        assert_eq!(
            g.set_environment(300, Some(true), false, false, &c),
            Action::None
        );
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Flat); // Back on AC
        assert_eq!(g.on_sleep(400, &c), Action::None);
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Off); // Sleeping
        assert_eq!(g.on_wake(500, &c), Action::None);
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Off); // ResumeGuard
        assert_eq!(g.tick(5000, &c), Action::None);
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Flat); // Guard elapsed
        assert_eq!(g.set_game_explicit(5100, true, &c), Action::None);
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Off); // Full unlock in games/video
        c.mem_flat_desktop = false;
        assert_eq!(g.set_game_explicit(5200, false, &c), Action::None);
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Full);
    }

    #[test]
    fn nvdec_saturation_triggers_auto_passthrough() {
        let mut c = cfg();
        c.mem_flat_desktop = true;
        let mut g = Governor::new();
        assert_eq!(g.on_boost(0, None, &c), Action::ApplyBoost);
        // 8K YouTube: unlocks IMMEDIATELY on first high NVDEC poll (dec_enter_ms = 0).
        assert_eq!(g.on_dec_util(1000, 99, &c), Action::ReleaseBoost);
        assert_eq!(g.state(), State::Paused(PauseReason::GameAuto));
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Off);
        // Brief 10s pause stays unlocked (dec_exit_ms = 15000) -> 0ms flicker on resume.
        assert_eq!(g.on_dec_util(2000, 0, &c), Action::None);
        assert_eq!(g.on_dec_util(12000, 0, &c), Action::None);
        assert_eq!(g.state(), State::Paused(PauseReason::GameAuto));
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Off);
        // After 15s idle NVDEC, returns smoothly to flat desktop.
        assert_eq!(g.on_dec_util(17100, 0, &c), Action::None);
        assert_eq!(g.state(), State::Idle);
        assert_eq!(g.sticky_mem_target(&c), StickyMemTarget::Flat);
    }

    #[test]
    fn sticky_powermizer_tracks_ac_sleep_and_idle_timeout() {
        let mut c = cfg();
        c.powermizer_sticky = true;
        c.powermizer_idle_ms = 300_000;
        let mut g = Governor::new();
        assert!(g.sticky_powermizer_max(0, &c));
        assert!(g.sticky_powermizer_max(299_000, &c));
        // Walk away for 5 min -> drops to adaptive (P8, fans rest).
        assert!(!g.sticky_powermizer_max(300_000, &c));
        // Watching a movie (no mouse/kbd, keepalive calls mark_active) -> stays max perf.
        g.mark_active(310_000);
        assert!(g.sticky_powermizer_max(400_000, &c));
        assert!(!g.sticky_powermizer_max(610_000, &c));
        // Touching mouse/kbd wakes immediately.
        let _ = g.on_boost(611_000, None, &c);
        assert!(g.sticky_powermizer_max(611_000, &c));
        // GameMode always stays max perf regardless of idle timer.
        assert_eq!(g.set_game_explicit(1_000_000, true, &c), Action::ReleaseBoost);
        assert!(g.sticky_powermizer_max(1_500_000, &c));
        assert_eq!(g.set_game_explicit(1_500_100, false, &c), Action::None);
        // Battery / quiet / sleep drop immediately.
        assert_eq!(
            g.set_environment(1_500_200, Some(false), false, false, &c),
            Action::None
        );
        assert!(!g.sticky_powermizer_max(1_500_200, &c));
        assert_eq!(
            g.set_environment(1_500_300, Some(true), true, false, &c),
            Action::None
        );
        assert!(!g.sticky_powermizer_max(1_500_300, &c));
        assert_eq!(
            g.set_environment(1_500_400, Some(true), false, false, &c),
            Action::None
        );
        let _ = g.on_boost(1_500_400, None, &c);
        assert!(g.sticky_powermizer_max(1_500_400, &c));
        assert_eq!(g.on_sleep(1_500_500, &c), Action::ReleaseBoost);
        assert!(!g.sticky_powermizer_max(1_500_500, &c));
        assert_eq!(g.on_wake(1_500_600, &c), Action::None);
        assert!(!g.sticky_powermizer_max(1_500_600, &c)); // resume guard
        assert_eq!(g.tick(1_505_000, &c), Action::None);
        assert!(g.sticky_powermizer_max(1_505_000, &c));
    }
}
