use crate::stitcher::StitchStep;

/// Next physical action requested by the automatic scroll planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoScrollAction {
    /// Scroll content downward by `points` (positive magnitude in screen points).
    ScrollDown { points: i32 },
    /// Scroll content back upward by `points` to recover from an overshoot.
    Backtrack { points: i32 },
}

/// High-level state transition after processing a frame during automatic scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoScrollOutcome {
    Continue,
    Realign,
    ReachedEnd,
    LostTrack,
}

/// Controls automatic scroll step aggressiveness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSpeed {
    /// ~22% of scrollable viewport per step — best for spreadsheets (Excel/WPS) and dense tables.
    Precise,
    /// ~32% of scrollable viewport per step — balanced default for most pages and apps.
    Standard,
    /// ~42% of scrollable viewport per step — faster for long articles and rich media pages.
    Fast,
}

impl ScrollSpeed {
    pub fn target_fraction(self) -> f64 {
        match self {
            Self::Precise => 0.22,
            Self::Standard => 0.32,
            Self::Fast => 0.42,
        }
    }

    pub fn max_step_fraction(self) -> f64 {
        match self {
            Self::Precise => 0.35,
            Self::Standard => 0.48,
            Self::Fast => 0.58,
        }
    }
}

/// Adaptive automatic scroll controller:
/// - Respects detected fixed header/footer bars (`scrollable_height_pixels`)
/// - Calibrates target application scroll-wheel gain via EMA (`scroll_gain`)
/// - Performs bounded upward backtrack + step reduction on `.LostTrack`
/// - Detects end-of-page on consecutive unchanged or no-frame cycles
#[derive(Debug, Clone)]
pub struct AutoScrollPlanner {
    speed: ScrollSpeed,
    scroll_gain: f64,
    idle_steps: usize,
    estimated_steps: usize,
    recovery_attempts: usize,
    last_sent_points: i32,
    pending_backtrack: i32,
    pending_catchup_px: usize,
}

impl Default for AutoScrollPlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl AutoScrollPlanner {
    pub fn new() -> Self {
        Self::with_speed(ScrollSpeed::Standard)
    }

    pub fn with_speed(speed: ScrollSpeed) -> Self {
        Self {
            speed,
            scroll_gain: 1.0,
            idle_steps: 0,
            estimated_steps: 0,
            recovery_attempts: 0,
            last_sent_points: 0,
            pending_backtrack: 0,
            pending_catchup_px: 0,
        }
    }

    pub fn reset(&mut self) {
        let speed = self.speed;
        *self = Self::with_speed(speed);
    }

    pub fn set_speed(&mut self, speed: ScrollSpeed) {
        self.speed = speed;
    }

    pub fn scroll_gain(&self) -> f64 {
        self.scroll_gain
    }

    pub fn idle_steps(&self) -> usize {
        self.idle_steps
    }

    pub fn recovery_attempts(&self) -> usize {
        self.recovery_attempts
    }

    /// Computes the next scroll step in points.
    pub fn next_action(
        &mut self,
        frame_height_points: f64,
        scrollable_height_pixels: usize,
        scale: f64,
    ) -> AutoScrollAction {
        if self.pending_backtrack > 0 {
            let points = self.pending_backtrack;
            self.pending_backtrack = 0;
            return AutoScrollAction::Backtrack { points };
        }
        let safe_scale = scale.max(1.0);
        let scrollable_points = if scrollable_height_pixels > 0 {
            frame_height_points.min(scrollable_height_pixels as f64 / safe_scale)
        } else {
            frame_height_points
        };
        let target_actual = scrollable_points * self.speed.target_fraction();
        let catchup_points = if self.pending_catchup_px > 0 {
            let px = self.pending_catchup_px;
            self.pending_catchup_px = 0;
            (px as f64 / safe_scale) + target_actual * 0.5
        } else {
            target_actual
        };
        let desired = catchup_points / self.scroll_gain;
        let max_step = (frame_height_points * self.speed.max_step_fraction())
            .min(scrollable_points * 0.55)
            .max(20.0);
        let points = desired.min(max_step).round().max(20.0) as i32;
        self.last_sent_points = points;
        AutoScrollAction::ScrollDown { points }
    }

    /// Records the stitching outcome after an automatic scroll step.
    /// `expected_offset == None` indicates a backtrack settle cycle.
    pub fn record(
        &mut self,
        step: StitchStep,
        expected_offset: Option<usize>,
    ) -> AutoScrollOutcome {
        match step {
            StitchStep::Grew(rows @ 1..) => {
                self.idle_steps = 0;
                self.estimated_steps = 0;
                self.recovery_attempts = 0;
                if let Some(expected) = expected_offset {
                    if expected > 0 && rows >= 16 {
                        let observed = (rows as f64 / expected as f64).clamp(0.25, 6.0);
                        let weight = if observed > self.scroll_gain {
                            0.55
                        } else {
                            0.25
                        };
                        self.scroll_gain = (self.scroll_gain * (1.0 - weight) + observed * weight)
                            .clamp(0.25, 6.0);
                    }
                }
                AutoScrollOutcome::Continue
            }
            StitchStep::Estimated(_) => {
                self.idle_steps = 0;
                self.recovery_attempts = 0;
                self.estimated_steps += 1;
                if self.estimated_steps >= 6 {
                    AutoScrollOutcome::ReachedEnd
                } else {
                    AutoScrollOutcome::Continue
                }
            }
            StitchStep::ScrolledUp(up_rows) => {
                // Backtrack landed slightly above the previous anchor: queue a gentle downward catch-up.
                self.idle_steps = 0;
                self.pending_catchup_px = up_rows;
                AutoScrollOutcome::Realign
            }
            StitchStep::LostTrack => {
                if expected_offset.is_none() {
                    // Backtrack still didn't reach the overlap zone: step back gently again if budget remains.
                    self.recovery_attempts += 1;
                    if self.recovery_attempts <= 5 && self.last_sent_points > 0 {
                        self.pending_backtrack =
                            ((self.last_sent_points as f64) * 0.55).round().max(16.0) as i32;
                        return AutoScrollOutcome::Realign;
                    }
                    return AutoScrollOutcome::LostTrack;
                }
                self.recovery_attempts += 1;
                if self.recovery_attempts <= 5 && self.last_sent_points > 0 {
                    self.pending_backtrack =
                        ((self.last_sent_points as f64) * 0.60).round().max(16.0) as i32;
                    self.scroll_gain = (self.scroll_gain * 1.45).min(6.0);
                    AutoScrollOutcome::Realign
                } else {
                    AutoScrollOutcome::LostTrack
                }
            }
            StitchStep::Unchanged | StitchStep::Grew(0) => {
                if expected_offset.is_none() {
                    return AutoScrollOutcome::Continue;
                }
                self.idle_steps += 1;
                if self.idle_steps >= 3 {
                    AutoScrollOutcome::ReachedEnd
                } else {
                    AutoScrollOutcome::Continue
                }
            }
        }
    }

    /// Records an automatic scroll cycle where the screen produced no visual change at all.
    pub fn record_no_frame(&mut self) -> AutoScrollOutcome {
        self.idle_steps += 1;
        if self.idle_steps >= 3 {
            AutoScrollOutcome::ReachedEnd
        } else {
            AutoScrollOutcome::Continue
        }
    }
}
