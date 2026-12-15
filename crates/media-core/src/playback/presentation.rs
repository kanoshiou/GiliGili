use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayTiming {
    pub interval: Duration,
    pub sample: Instant,
}

#[derive(Default)]
pub struct FramePacer {
    display: Option<DisplayTiming>,
    previous: Option<(Instant, Instant)>,
}

impl FramePacer {
    pub fn set_display(&mut self, display: Option<DisplayTiming>) {
        self.display = display.filter(|timing| {
            (Duration::from_millis(1)..=Duration::from_millis(50)).contains(&timing.interval)
        });
        self.reset();
    }

    pub fn reset(&mut self) {
        self.previous = None;
    }

    pub fn refresh_rate(&self) -> Option<f64> {
        self.display.map(|timing| 1. / timing.interval.as_secs_f64())
    }

    pub fn already_covered(&self, target: Instant) -> bool {
        let (Some(display), Some((previous, tick))) = (self.display, self.previous) else {
            return false;
        };
        target > previous && target < tick + display.interval / 2
    }

    pub fn deadline(&mut self, target: Instant) -> Instant {
        let Some(DisplayTiming { interval, sample }) = self.display else {
            return target;
        };
        let half = interval / 2;
        let Some(elapsed) = target.checked_duration_since(sample) else {
            return target;
        };
        let phase = elapsed.as_nanos() % interval.as_nanos();
        let phase = Duration::from_nanos(phase as u64);
        let mut tick = if phase < half {
            target - phase
        } else {
            target + (interval - phase)
        };
        if let Some((last_target, last_tick)) = self.previous
            && let Some(delta) = target.checked_duration_since(last_target)
            && delta < Duration::from_secs(1)
        {
            let steps = ((delta + half).as_nanos() / interval.as_nanos()) as u32;
            let predicted = last_tick + interval * steps;
            if delta.abs_diff(interval * steps) <= interval / 10
                && predicted.max(target) - predicted.min(target) <= half + interval / 8
            {
                tick = predicted;
            }
        }
        self.previous = Some((target, tick));
        tick - half
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_and_integer_cadences_keep_the_original_timeline() {
        let sample = Instant::now();
        for hz in [50., 60., 60000. / 1001., 120., 144.] {
            let interval = Duration::from_secs_f64(1. / hz);
            for fps in [24000. / 1001., 24., 25., 30., 50., 60.] {
                let mut pacer = FramePacer::default();
                pacer.set_display(Some(DisplayTiming { interval, sample }));
                let mut last = None;
                let ratio: f64 = hz / fps;
                for n in 0..3600 {
                    let target = sample + Duration::from_secs_f64(n as f64 / fps);
                    let tick = pacer.deadline(target) + interval / 2;
                    assert!(tick.max(target) - tick.min(target) <= interval * 5 / 8);
                    if let Some(last) = last.replace(tick) {
                        let steps = (tick - last).as_nanos() as f64 / interval.as_nanos() as f64;
                        assert!(
                            steps == ratio.floor() || steps == ratio.ceil(),
                            "{fps} @ {hz}: {steps}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn small_target_jitter_at_a_tick_boundary_does_not_alternate_holds() {
        let sample = Instant::now();
        let interval = Duration::from_nanos(8_333_333);
        let mut pacer = FramePacer::default();
        pacer.set_display(Some(DisplayTiming { interval, sample }));
        let mut last = None;
        for n in 0..120 {
            let jitter = if n % 2 == 0 { 4000 } else { 4300 };
            let target = sample + interval * (n * 5) + Duration::from_micros(jitter);
            let deadline = pacer.deadline(target);
            if let Some(last) = last.replace(deadline) {
                assert_eq!(deadline - last, interval * 5);
            }
        }
    }

    #[test]
    fn faster_video_uses_each_refresh_once_and_seeks_clear_the_previous_slot() {
        let sample = Instant::now();
        let interval = Duration::from_millis(20);
        let mut pacer = FramePacer::default();
        pacer.set_display(Some(DisplayTiming { interval, sample }));
        let mut frames = 0;
        for n in 0..60 {
            let target = sample + Duration::from_secs_f64(f64::from(n) / 60.);
            if !pacer.already_covered(target) {
                pacer.deadline(target);
                frames += 1;
            }
        }
        assert_eq!(frames, 50);
        pacer.deadline(sample);
        assert!(pacer.already_covered(sample + interval / 4));
        pacer.reset();
        assert!(!pacer.already_covered(sample + interval / 4));
    }

    #[test]
    fn display_change_rephases_even_at_the_same_rate_and_unknown_uses_media_time() {
        let sample = Instant::now();
        let target = sample + Duration::from_millis(40);
        let interval = Duration::from_millis(10);
        let mut pacer = FramePacer::default();
        pacer.set_display(Some(DisplayTiming { interval, sample }));
        assert_eq!(pacer.deadline(target), target - interval / 2);
        pacer.set_display(Some(DisplayTiming { interval, sample: sample + interval / 4 }));
        assert_eq!(pacer.deadline(target), target - interval / 4);
        pacer.set_display(None);
        assert_eq!(pacer.deadline(target), target);
    }
}
