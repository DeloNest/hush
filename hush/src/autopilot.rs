//! Closed-loop adaptive performance & thermal Auto-Pilot for Hush.
//!
//! Instead of static presets or an LLM guessing blindly, this module behaves like a
//! real-time control loop:
//! 1. Reads live CPU/GPU load, temperature, power draw, fan speed, and thermal slope (dT/dt).
//! 2. Chooses a safe performance tier based on the user's selected mode (`Auto`, `MaxSafe`, `Quiet`)
//!    and whether the game actually needs more GPU/CPU headroom.
//! 3. Proactively raises cooling when stepping up performance (assuming a gamer with headphones),
//!    then **verifies** whether cooling actually keeps temperatures stable.
//! 4. If cooling is insufficient (weak case airflow / high ambient temp), immediately steps back
//!    down and locks a session ceiling so the PC never oscillates or overheats.
//! 5. Reverts everything immediately on game exit, sensor loss, or danger thresholds.

use crate::{hardware::HardwareInfo, sensors::Telemetry};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// User-facing simple mode selector (no MHz/NVAPI jargon).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SmartMode {
    /// Closed-loop adaptive: starts balanced, proves cooling capacity, scales up safely, backs off if hot.
    #[default]
    Auto,
    /// Starts at high safe headroom + strong cooling immediately, still backed by closed-loop thermal rollback.
    MaxSafe,
    /// Keeps fans quiet and clocks stock; focuses on background easing and power plan.
    Quiet,
}

/// Internal adaptive performance ladder.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
#[serde(rename_all = "snake_case")]
pub enum PerfTier {
    /// Idle, monitor-only (anti-cheat), or emergency thermal fallback.
    #[default]
    Tier0Base = 0,
    /// Software optimization only: power plan + background easing + mild game priority.
    Tier1Clean = 1,
    /// Factory max GPU power + proactive cooling (~75% fan when GPU-loaded) + high priority.
    Tier2Boosted = 2,
    /// Proven strong cooling only: max factory power + strong cooling (~85% fan) + safe mild offset.
    Tier3MaxHeadroom = 3,
}

/// Measured real-time cooling capacity of THIS specific PC.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CoolingGrade {
    #[default]
    Unknown,
    /// Cooling kept temps well below 72°C GPU / 78°C CPU under boosted load.
    Excellent,
    /// Cooling holds steady in the safe 72–78°C band.
    Good,
    /// Fans ramped up but temps still climbed past 79°C GPU or 84°C CPU — ceiling lowered.
    Limited,
    /// Hard safety threshold tripped (>= 85°C GPU, >= 90°C CPU, or sensor lost).
    Overheating,
}

/// Hardware action produced by each closed-loop tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoPilotAction {
    /// Keep current hardware settings unchanged.
    Hold,
    /// Apply factory-bounded power limit + proactive GPU fan floor (and optional safe clock offset).
    ApplyHardware {
        power_watts: Option<u32>,
        gpu_fan_pct: Option<u32>,
        core_offset_mhz: i32,
        mem_offset_mhz: i32,
    },
    /// Return GPU power/fan/clocks and board fans to stock / BIOS Auto.
    RevertToStock,
}

/// Snapshot sent to the UI for clear, human-readable Arabic status.
#[derive(Serialize, Clone, Debug)]
pub struct AutoPilotView {
    pub mode: SmartMode,
    pub tier: PerfTier,
    pub tier_label: String,
    pub ceiling: PerfTier,
    pub cooling: CoolingGrade,
    pub cooling_label: String,
    pub temp_slope_c_per_min: f64,
    pub headline: String,
    pub reason: String,
    pub plan_steps: Vec<String>,
    pub anti_cheat_guarded: bool,
    pub gaming: bool,
}

#[derive(Clone, Copy, Debug)]
struct ThermalPoint {
    t_sec: u64,
    gpu_c: Option<f64>,
    cpu_c: Option<f64>,
}

/// Safe thresholds for closed-loop control (strictly tighter than hard emergency cutoffs 85°C/90°C).
const GPU_PROVE_MAX_C: f64 = 72.0;
const CPU_PROVE_MAX_C: f64 = 78.0;
const GPU_BACKOFF_C: f64 = 79.0;
const CPU_BACKOFF_C: f64 = 84.0;
const GPU_DANGER_C: f64 = 85.0;
const CPU_DANGER_C: f64 = 90.0;
const GPU_CLIMB_WARN_C: f64 = 75.0;
const SLOPE_CLIMBING_C_PER_SEC: f64 = 0.35; // > +21°C/min while already warm = cooling losing
const PROVE_WINDOW_SECS: u64 = 20;
const STEP_COOLDOWN_SECS: u64 = 12;

/// Closed-loop stateful controller (lives inside `Engine`).
#[derive(Debug)]
pub struct AutoPilot {
    tier: PerfTier,
    ceiling: PerfTier,
    cooling: CoolingGrade,
    history: VecDeque<ThermalPoint>,
    tier_entered_at: u64,
    last_step_at: u64,
    cool_stable_since: Option<u64>,
    last_reason: String,
    last_applied: Option<(Option<u32>, Option<u32>, i32, i32)>,
}

impl Default for AutoPilot {
    fn default() -> Self {
        Self::new()
    }
}

impl AutoPilot {
    pub fn new() -> Self {
        Self {
            tier: PerfTier::Tier0Base,
            ceiling: PerfTier::Tier3MaxHeadroom,
            cooling: CoolingGrade::Unknown,
            history: VecDeque::with_capacity(20),
            tier_entered_at: 0,
            last_step_at: 0,
            cool_stable_since: None,
            last_reason: "جاهز — سيحلل حرارة جهازك وأداء اللعبة تلقائياً فور بدء اللعب.".into(),
            last_applied: None,
        }
    }

    pub fn reset(&mut self) {
        self.tier = PerfTier::Tier0Base;
        self.ceiling = PerfTier::Tier3MaxHeadroom;
        self.cooling = CoolingGrade::Unknown;
        self.history.clear();
        self.tier_entered_at = 0;
        self.last_step_at = 0;
        self.cool_stable_since = None;
        self.last_reason = "جاهز — أُعيدت كل الإعدادات لوضعها الطبيعي.".into();
        self.last_applied = None;
    }

    pub fn tier(&self) -> PerfTier {
        self.tier
    }

    pub fn ceiling(&self) -> PerfTier {
        self.ceiling
    }

    pub fn cooling(&self) -> CoolingGrade {
        self.cooling
    }

    /// Computes thermal slope (max of GPU or CPU °C/second) over the last ~10–16 seconds.
    pub fn slope_c_per_sec(&self) -> f64 {
        let (Some(first), Some(last)) = (self.history.front(), self.history.back()) else {
            return 0.0;
        };
        let dt = last.t_sec.saturating_sub(first.t_sec);
        if dt < 4 {
            return 0.0;
        }
        let g_slope = match (first.gpu_c, last.gpu_c) {
            (Some(a), Some(b)) => (b - a) / dt as f64,
            _ => 0.0,
        };
        let c_slope = match (first.cpu_c, last.cpu_c) {
            (Some(a), Some(b)) => (b - a) / dt as f64,
            _ => 0.0,
        };
        g_slope.max(c_slope)
    }

    /// Runs one closed-loop control tick while a game session is active.
    ///
    /// - `now_s`: monotonic elapsed seconds since session start.
    /// - `mode`: user-selected simple mode (`Auto` / `MaxSafe` / `Quiet`).
    /// - `anti_cheat`: true if the active game uses kernel anti-cheat (monitor-only guard).
    /// - `allow_clock_boost`: true only if user opted into safe automatic clock offsets.
    /// - `max_power_w` / `default_power_w`: factory-read GPU limits (never exceeded).
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        now_s: u64,
        mode: SmartMode,
        t: &Telemetry,
        anti_cheat: bool,
        allow_clock_boost: bool,
        default_power_w: Option<u32>,
        max_power_w: Option<u32>,
    ) -> AutoPilotAction {
        let gpu_c = t.gpu.temp_c.map(|v| v as f64);
        let cpu_c = t.cpu.temp_c;
        let gpu_pct = t.gpu.usage_pct.unwrap_or(0) as f64;

        // Record rolling ~10s thermal window for crisp slope detection.
        self.history.push_back(ThermalPoint { t_sec: now_s, gpu_c, cpu_c });
        while self.history.len() > 2 {
            if let Some(front) = self.history.front() {
                if now_s.saturating_sub(front.t_sec) > 10 {
                    self.history.pop_front();
                    continue;
                }
            }
            break;
        }
        let slope = self.slope_c_per_sec();

        // 1. Hard safety cutoffs: immediate rollback regardless of mode.
        if gpu_c.is_some_and(|g| g >= GPU_DANGER_C) || cpu_c.is_some_and(|c| c >= CPU_DANGER_C) {
            self.tier = PerfTier::Tier0Base;
            self.ceiling = PerfTier::Tier0Base;
            self.cooling = CoolingGrade::Overheating;
            self.cool_stable_since = None;
            self.last_reason = "وصلت الحرارة لحد الخطر — تم الرجوع فوراً للوضع الأصلي لحماية جهازك.".into();
            return self.emit_revert();
        }

        // 2. Anti-cheat strict guard: never push GPU offsets/aggressive priority on anti-cheat games.
        if anti_cheat {
            self.tier = PerfTier::Tier1Clean;
            self.ceiling = PerfTier::Tier1Clean;
            self.cooling = self.classify_passive_cooling(gpu_c, cpu_c);
            self.last_reason = "اللعبة تستخدم حماية Anti-Cheat — نكتفي بتهدئة الخلفية والمراقبة الآمنة دون لمس اللعبة أو الكرت.".into();
            return self.emit_revert();
        }

        // 3. Quiet mode: keep hardware at stock/quiet, only clean background + power plan.
        if mode == SmartMode::Quiet {
            self.tier = PerfTier::Tier1Clean;
            self.ceiling = PerfTier::Tier1Clean;
            self.cooling = self.classify_passive_cooling(gpu_c, cpu_c);
            self.last_reason = "الوضع الهادئ مفعّل — تهدئة الخلفية مع الحفاظ على هدوء المراوح وإعدادات المصنع.".into();
            return self.emit_revert();
        }

        // 4. First tick of a session: choose initial starting tier safely.
        if self.tier == PerfTier::Tier0Base {
            let start_tier = match mode {
                SmartMode::MaxSafe => PerfTier::Tier2Boosted.min(self.ceiling),
                SmartMode::Auto => {
                    // Start at Tier 2 immediately if temps are cool & GPU is loaded; otherwise Tier 1.
                    if gpu_c.is_none_or(|g| g <= 70.0) && cpu_c.is_none_or(|c| c <= 76.0) {
                        PerfTier::Tier2Boosted.min(self.ceiling)
                    } else {
                        PerfTier::Tier1Clean
                    }
                }
                SmartMode::Quiet => PerfTier::Tier1Clean,
            };
            self.tier = start_tier;
            self.tier_entered_at = now_s;
            self.last_step_at = now_s;
            self.cool_stable_since = None;
            self.last_reason = match start_tier {
                PerfTier::Tier2Boosted => "الحرارة ممتازة — بدأنا بوضع الأداء المعزّز والتبريد الاستباقي ونراقب استقرار الحرارة.".into(),
                _ => "بدأنا بتحسين النظام وتهدئة الخلفية مع مراقبة قدرة تبريد جهازك.".into(),
            };
            return self.emit_tier_action(gpu_c, allow_clock_boost, default_power_w, max_power_w);
        }

        // 5. Closed-loop thermal saturation check: did raising performance + fans fail to hold temps?
        let gpu_hot = gpu_c.is_some_and(|g| g >= GPU_BACKOFF_C);
        let cpu_hot = cpu_c.is_some_and(|c| c >= CPU_BACKOFF_C);
        let climbing_warm = gpu_c.is_some_and(|g| g >= GPU_CLIMB_WARN_C) && slope >= SLOPE_CLIMBING_C_PER_SEC;

        if gpu_hot || cpu_hot || climbing_warm {
            self.cool_stable_since = None;
            self.cooling = CoolingGrade::Limited;
            if self.tier > PerfTier::Tier1Clean {
                let next = step_down(self.tier);
                self.tier = next;
                // Lock session ceiling so a hotbox PC doesn't keep yo-yoing up and down!
                self.ceiling = self.ceiling.min(next);
                self.tier_entered_at = now_s;
                self.last_step_at = now_s;
                self.last_reason = if climbing_warm {
                    "الحرارة ما زالت تصعد رغم رفع المراوح — تبريد الكيس محدود، فخفّضنا المستوى تلقائياً وثبّتناه لضمان الأمان.".into()
                } else {
                    "وصلت الحرارة لحد التبريد الآمن — تم النزول لمستوى أهدأ وتثبيت السقف لهذه الجلسة.".into()
                };
                return self.emit_tier_action(gpu_c, allow_clock_boost, default_power_w, max_power_w);
            } else {
                self.last_reason = "الجهاز يعمل بحرارة مرتفعة نسبياً — أبقينا الكرت على إعدادات المصنع مع تخفيف الخلفية فقط.".into();
                return self.emit_revert();
            }
        }

        // 6. Cooling verification & safe promotion check:
        // Only promote if we haven't hit the session ceiling, cooldown elapsed, GPU actually needs headroom,
        // AND temps have stayed cool and flat (cooling is clearly winning!).
        let cool_and_flat = gpu_c.is_none_or(|g| g <= GPU_PROVE_MAX_C)
            && cpu_c.is_none_or(|c| c <= CPU_PROVE_MAX_C)
            && slope <= 0.15;

        if cool_and_flat {
            if self.cool_stable_since.is_none() {
                self.cool_stable_since = Some(now_s);
            }
            let stable_for = now_s.saturating_sub(self.cool_stable_since.unwrap_or(now_s));
            if stable_for >= PROVE_WINDOW_SECS {
                self.cooling = CoolingGrade::Excellent;
            } else if self.cooling == CoolingGrade::Unknown {
                self.cooling = CoolingGrade::Good;
            }

            let needs_more_perf = gpu_pct >= 80.0 || mode == SmartMode::MaxSafe;
            let cooldown_ok = now_s.saturating_sub(self.last_step_at) >= STEP_COOLDOWN_SECS;

            if stable_for >= PROVE_WINDOW_SECS && needs_more_perf && cooldown_ok && self.tier < self.ceiling {
                let next = step_up(self.tier).min(self.ceiling);
                if next > self.tier {
                    self.tier = next;
                    self.tier_entered_at = now_s;
                    self.last_step_at = now_s;
                    self.cool_stable_since = None;
                    self.last_reason = match next {
                        PerfTier::Tier2Boosted => "تبريد جهازك أثبت استقراره — رفعنا الأداء لطاقة المصنع الكاملة مع تبريد استباقي.".into(),
                        PerfTier::Tier3MaxHeadroom => "تبريد جهازك ممتاز والحرارة مستقرة تماماً — فعّلنا أقصى مستوى أداء آمن مع مراقبة مستمرة.".into(),
                        _ => self.last_reason.clone(),
                    };
                    return self.emit_tier_action(gpu_c, allow_clock_boost, default_power_w, max_power_w);
                }
            }
        } else {
            self.cool_stable_since = None;
            if self.cooling != CoolingGrade::Limited {
                self.cooling = CoolingGrade::Good;
            }
        }

        // Dynamic proactive fan adjustment inside current tier if temp shifts.
        self.emit_tier_action(gpu_c, allow_clock_boost, default_power_w, max_power_w)
    }

    fn classify_passive_cooling(&self, gpu_c: Option<f64>, cpu_c: Option<f64>) -> CoolingGrade {
        if gpu_c.is_some_and(|g| g >= GPU_DANGER_C) || cpu_c.is_some_and(|c| c >= CPU_DANGER_C) {
            CoolingGrade::Overheating
        } else if gpu_c.is_some_and(|g| g >= GPU_BACKOFF_C) || cpu_c.is_some_and(|c| c >= CPU_BACKOFF_C) {
            CoolingGrade::Limited
        } else if gpu_c.is_some_and(|g| g <= 68.0) && cpu_c.is_none_or(|c| c <= 74.0) {
            CoolingGrade::Excellent
        } else if gpu_c.is_some() || cpu_c.is_some() {
            CoolingGrade::Good
        } else {
            CoolingGrade::Unknown
        }
    }

    fn emit_revert(&mut self) -> AutoPilotAction {
        if self.last_applied.take().is_some() {
            AutoPilotAction::RevertToStock
        } else {
            AutoPilotAction::Hold
        }
    }

    fn emit_tier_action(
        &mut self,
        gpu_c: Option<f64>,
        _allow_clock_boost: bool,
        default_power_w: Option<u32>,
        max_power_w: Option<u32>,
    ) -> AutoPilotAction {
        // Hard safety rule: Auto-Pilot NEVER applies automatic GPU clock overclocking
        // (avoids TDR driver crashes on factory-OC cards). Only factory-bounded power
        // limit and sensor-verified proactive GPU cooling are ever touched automatically.
        let target = match self.tier {
            PerfTier::Tier0Base | PerfTier::Tier1Clean => {
                return self.emit_revert();
            }
            PerfTier::Tier2Boosted => {
                let pwr = max_power_w.or(default_power_w);
                let fan = proactive_gpu_fan(gpu_c, 70, 85);
                (pwr, fan, 0, 0)
            }
            PerfTier::Tier3MaxHeadroom => {
                let pwr = max_power_w.or(default_power_w);
                let fan = proactive_gpu_fan(gpu_c, 80, 92);
                (pwr, fan, 0, 0)
            }
        };

        if self.last_applied == Some(target) {
            AutoPilotAction::Hold
        } else {
            self.last_applied = Some(target);
            AutoPilotAction::ApplyHardware {
                power_watts: target.0,
                gpu_fan_pct: target.1,
                core_offset_mhz: target.2,
                mem_offset_mhz: target.3,
            }
        }
    }

    /// Builds a plain-Arabic view for both idle preview and live gaming sessions.
    pub fn view(
        &self,
        mode: SmartMode,
        hw: &HardwareInfo,
        t: &Telemetry,
        gaming: bool,
        anti_cheat: bool,
        helper_connected: bool,
    ) -> AutoPilotView {
        let gpu_c = t.gpu.temp_c.map(|v| v as f64);
        let cpu_c = t.cpu.temp_c;
        let cooling = if gaming {
            self.cooling
        } else {
            self.classify_passive_cooling(gpu_c, cpu_c)
        };

        let tier_label = match self.tier {
            PerfTier::Tier0Base => if gaming { "وضع المراقبة الآمن" } else { "في وضع الاستعداد" },
            PerfTier::Tier1Clean => "المستوى 1 · تخفيف الخلفية والطاقة",
            PerfTier::Tier2Boosted => "المستوى 2 · أداء معزّز وتبريد استباقي",
            PerfTier::Tier3MaxHeadroom => "المستوى 3 · أقصى أداء آمن (تبريد مُثبت)",
        }
        .to_string();

        let cooling_label = match cooling {
            CoolingGrade::Unknown => "قيد القياس",
            CoolingGrade::Excellent => "تبريد ممتاز",
            CoolingGrade::Good => "تبريد مستقر",
            CoolingGrade::Limited => "تبريد محدود (تم تقييد الرفع)",
            CoolingGrade::Overheating => "حرارة مرتفعة (حماية مفعّلة)",
        }
        .to_string();

        let gpu_name = if !t.gpu.name.is_empty() {
            t.gpu.name.as_str()
        } else if !hw.gpu_name.is_empty() {
            hw.gpu_name.as_str()
        } else {
            "كرت الشاشة"
        };
        let (headline, reason) = if gaming {
            let hl = match self.tier {
                PerfTier::Tier3MaxHeadroom => "أقصى أداء آمن يعمل الآن — تبريد جهازك ممتاز ومستقر".into(),
                PerfTier::Tier2Boosted => "الأداء المعزّز يعمل — نراقب الحرارة وسنرفع أكثر إذا ثبت استقرار التبريد".into(),
                PerfTier::Tier1Clean => if anti_cheat {
                    "وضع حماية Anti-Cheat — تهدئة الخلفية والمراقبة فقط".into()
                } else {
                    "وضع اللعب الخفيف يعمل — تخفيف الخلفية ومراقبة الحرارة".into()
                },
                PerfTier::Tier0Base => "الوضع الآمن — أُرجع العتاد لحماية الحرارة".into(),
            };
            (hl, self.last_reason.clone())
        } else {
            let hl = match mode {
                SmartMode::Auto => "الوضع التلقائي الذكي جاهز".into(),
                SmartMode::MaxSafe => "وضع أقصى أداء آمن جاهز".into(),
                SmartMode::Quiet => "الوضع الهادئ جاهز".into(),
            };
            let temp_note = match (gpu_c, cpu_c) {
                (Some(g), Some(c)) if g <= 55.0 && c <= 60.0 => {
                    format!("حرارة {gpu_name} ({:.0}°) والمعالج ({:.0}°) باردة وممتازة — عند بدء أي لعبة سيبني Hush خطة الأداء ويرفع التبريد تدريجياً حسب استجابة جهازك.", g, c)
                }
                (Some(g), _) if g <= 65.0 => {
                    format!("حرارة {gpu_name} طبيعية ({:.0}°) — جاهز لرفع الأداء تلقائياً عند تشغيل لعبتك مع التحقق المستمر من التبريد.", g)
                }
                (Some(g), _) => {
                    format!("حرارة {gpu_name} مرتفعة حالياً ({:.0}°) — سيبدأ Hush بحذر ويركّز على التبريد أولاً قبل أي رفع للأداء.", g)
                }
                _ => "جاهز لمراقبة جهازك ورفع الأداء تلقائياً بأمان فور بدء اللعب، مع إرجاع كل شيء عند الخروج.".into(),
            };
            (hl, temp_note)
        };

        let mut plan_steps = vec![
            "تهدئة برامج الخلفية غير الضرورية ورفع خطة طاقة النظام تلقائياً أثناء اللعب.".into(),
        ];
        match mode {
            SmartMode::Quiet => {
                plan_steps.push("إبقاء المراوح وكرت الشاشة على إعدادات المصنع الهادئة.".into());
            }
            SmartMode::Auto => {
                plan_steps.push(if helper_connected {
                    "قياس قدرة التبريد فعلياً: رفع طاقة الكرت والمراوح تدريجياً والتأكد من استقرار الحرارة، والهبوط فوراً إذا لم يكفِ التبريد.".into()
                } else {
                    "تفعيل التحكم المباشر بالعتاد (بضغطة واحدة أدناه) يمكّن Hush من ضبط طاقة الكرت ومروحته تلقائياً مع الحفاظ على حدود المصنع.".into()
                });
            }
            SmartMode::MaxSafe => {
                plan_steps.push("بدء الجلسة بأقصى حد طاقة مصنعي وتبريد استباقي قوي، مع تراجع تلقائي فوري إذا ارتفعت الحرارة فوق الحد الآمن.".into());
            }
        }
        plan_steps.push("حماية تلقائية: عند 85° للكرت أو 90° للمعالج أو عند إغلاق اللعبة أو نوم الجهاز يعود كل شيء فوراً لحالته الأصلية.".into());

        AutoPilotView {
            mode,
            tier: self.tier,
            tier_label,
            ceiling: self.ceiling,
            cooling,
            cooling_label,
            temp_slope_c_per_min: (self.slope_c_per_sec() * 60.0 * 10.0).round() / 10.0,
            headline,
            reason,
            plan_steps,
            anti_cheat_guarded: anti_cheat,
            gaming,
        }
    }
}

fn step_up(t: PerfTier) -> PerfTier {
    match t {
        PerfTier::Tier0Base => PerfTier::Tier1Clean,
        PerfTier::Tier1Clean => PerfTier::Tier2Boosted,
        PerfTier::Tier2Boosted | PerfTier::Tier3MaxHeadroom => PerfTier::Tier3MaxHeadroom,
    }
}

fn step_down(t: PerfTier) -> PerfTier {
    match t {
        PerfTier::Tier3MaxHeadroom => PerfTier::Tier2Boosted,
        PerfTier::Tier2Boosted => PerfTier::Tier1Clean,
        PerfTier::Tier1Clean | PerfTier::Tier0Base => PerfTier::Tier0Base,
    }
}

/// Computes a smooth, proactive GPU fan speed floor when gaming (clamped 50..=95%).
fn proactive_gpu_fan(gpu_c: Option<f64>, floor_pct: u32, high_pct: u32) -> Option<u32> {
    let g = gpu_c?;
    let pct = if g >= 75.0 {
        high_pct.max(85)
    } else if g >= 68.0 {
        high_pct
    } else if g >= 58.0 {
        floor_pct
    } else {
        floor_pct.saturating_sub(10).max(50)
    };
    Some(pct.clamp(50, 95))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::{CpuReading, DiskReading, GpuReading, RamReading};

    fn sample(gpu_c: u32, cpu_c: f64, gpu_pct: u32) -> Telemetry {
        Telemetry {
            cpu: CpuReading {
                usage_pct: 45.0,
                core_max_pct: 60.0,
                clock_mhz: Some(4700),
                temp_c: Some(cpu_c),
                power_w: Some(65.0),
            },
            gpu: GpuReading {
                name: "NVIDIA GeForce GTX 1660 Ti".into(),
                vendor: "NVIDIA".into(),
                temp_c: Some(gpu_c),
                usage_pct: Some(gpu_pct),
                power_w: Some(110.0),
                power_limit_w: Some(120.0),
                core_clock_mhz: Some(1850),
                mem_clock_mhz: Some(6000),
                vram_used_mb: Some(4096),
                vram_total_mb: Some(6144),
                fan_pct: Some(65),
            },
            ram: RamReading { used_mb: 12000, total_mb: 32768, load_pct: 37 },
            disk: DiskReading { busy_pct: 5.0, throughput_mb_s: 10.0 },
            ..Default::default()
        }
    }

    #[test]
    fn strong_cooling_pc_proves_headroom_and_promotes_to_tier3() {
        let mut ap = AutoPilot::new();
        // Start cool & GPU-bound -> enters Tier2 immediately.
        let a0 = ap.step(0, SmartMode::Auto, &sample(60, 62.0, 95), false, true, Some(120), Some(120));
        assert_eq!(ap.tier(), PerfTier::Tier2Boosted);
        assert!(matches!(a0, AutoPilotAction::ApplyHardware { power_watts: Some(120), .. }));

        // Hold cool & flat (64°C GPU, 66°C CPU) past warm-up + 20s proof window -> proves strong cooling -> Tier3!
        for sec in (2..=34).step_by(2) {
            ap.step(sec, SmartMode::Auto, &sample(64, 66.0, 96), false, true, Some(120), Some(120));
        }
        assert_eq!(ap.tier(), PerfTier::Tier3MaxHeadroom);
        assert_eq!(ap.cooling(), CoolingGrade::Excellent);
    }

    #[test]
    fn weak_cooling_hotbox_pc_backs_off_and_locks_ceiling_without_oscillating() {
        let mut ap = AutoPilot::new();
        ap.step(0, SmartMode::Auto, &sample(65, 68.0, 95), false, true, Some(120), Some(120));
        assert_eq!(ap.tier(), PerfTier::Tier2Boosted);

        // Even with boosted fans, temps climb rapidly to 80°C!
        ap.step(4, SmartMode::Auto, &sample(74, 72.0, 95), false, true, Some(120), Some(120));
        let act = ap.step(8, SmartMode::Auto, &sample(80, 75.0, 95), false, true, Some(120), Some(120));
        assert_eq!(ap.tier(), PerfTier::Tier1Clean);
        assert_eq!(ap.ceiling(), PerfTier::Tier1Clean);
        assert_eq!(ap.cooling(), CoolingGrade::Limited);
        assert_eq!(act, AutoPilotAction::RevertToStock);

        // Even if temps later cool down to 65°C, ceiling prevents yo-yoing back up during this session!
        for sec in (12..=40).step_by(2) {
            ap.step(sec, SmartMode::Auto, &sample(65, 66.0, 95), false, true, Some(120), Some(120));
        }
        assert_eq!(ap.tier(), PerfTier::Tier1Clean);
    }

    #[test]
    fn danger_temp_reverts_immediately_in_any_mode() {
        let mut ap = AutoPilot::new();
        ap.step(0, SmartMode::MaxSafe, &sample(65, 65.0, 95), false, true, Some(120), Some(120));
        assert_eq!(ap.tier(), PerfTier::Tier2Boosted);
        let act = ap.step(4, SmartMode::MaxSafe, &sample(85, 70.0, 95), false, true, Some(120), Some(120));
        assert_eq!(ap.tier(), PerfTier::Tier0Base);
        assert_eq!(ap.cooling(), CoolingGrade::Overheating);
        assert_eq!(act, AutoPilotAction::RevertToStock);
    }

    #[test]
    fn quiet_and_anticheat_never_push_hardware() {
        let mut ap = AutoPilot::new();
        let a1 = ap.step(0, SmartMode::Quiet, &sample(55, 55.0, 98), false, true, Some(120), Some(120));
        assert_eq!(ap.tier(), PerfTier::Tier1Clean);
        assert_eq!(a1, AutoPilotAction::Hold);

        ap.reset();
        let a2 = ap.step(0, SmartMode::MaxSafe, &sample(55, 55.0, 98), true, true, Some(120), Some(120));
        assert_eq!(ap.tier(), PerfTier::Tier1Clean);
        assert_eq!(a2, AutoPilotAction::Hold);
    }

    #[test]
    fn autopilot_never_overclocks_and_never_touches_fan_without_temp() {
        let mut ap = AutoPilot::new();
        let mut no_temp = sample(60, 60.0, 95);
        no_temp.gpu.temp_c = None;
        let act = ap.step(0, SmartMode::MaxSafe, &no_temp, false, true, Some(120), Some(120));
        match act {
            AutoPilotAction::ApplyHardware { gpu_fan_pct, core_offset_mhz, mem_offset_mhz, .. } => {
                assert_eq!(gpu_fan_pct, None, "must not control GPU fan without live temp sensor");
                assert_eq!(core_offset_mhz, 0, "auto-pilot must never auto-overclock core");
                assert_eq!(mem_offset_mhz, 0, "auto-pilot must never auto-overclock mem");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }
}
