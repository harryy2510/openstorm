//! GPUI omits skip boundaries without retained work. Never infer one from a signal.
use gpui_kit::profiler::journal::{
    DrainedEntries, ForegroundEvent, ForegroundJournalCollector, ForegroundJournalEntry as Entry,
    FrameSkipReason, IntervalBoundary,
};
use gpui_kit::{App, FrameRequestSource, WindowId};

pub(super) struct Capture {
    window: WindowId,
    collector: ForegroundJournalCollector,
}

#[cfg(test)]
thread_local! {
    pub(super) static LIVE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
impl Drop for Capture {
    fn drop(&mut self) {
        LIVE.set(LIVE.get() - 1);
    }
}

impl Capture {
    pub(super) fn begin(cx: &App, window: WindowId) -> Self {
        #[cfg(test)]
        LIVE.set(LIVE.get() + 1);
        Self {
            window,
            collector: cx.foreground_journal().collector(),
        }
    }

    pub(super) fn finish(mut self, valid: bool) -> String {
        summarize(self.window, self.collector.collect_unseen(), valid)
    }
}

fn summarize(window: WindowId, drain: DrainedEntries, valid: bool) -> String {
    use FrameSkipReason::*;
    use IntervalBoundary::*;

    let mut native = 0;
    let mut local = 0;
    let mut no_render = 0;
    let mut inactive = 0;
    let mut thermal = 0;
    let mut low_power = 0;
    let mut animation = 0;
    let mut reentry = 0;
    let mut draws = 0;
    let mut presents = 0;
    let lost = drain.lost;
    let mut complete = valid && lost == 0;
    for entry in drain.entries {
        match entry {
            Entry::PlatformSignal(signal) if signal.window_id == window => match signal.source {
                FrameRequestSource::NativeCallback => native += 1,
                FrameRequestSource::LocalSchedule => local += 1,
            },
            Entry::Boundary(FrameSkipped(skip)) if skip.window_id == window => match skip.reason {
                NoRenderNeeded => no_render += 1,
                InactiveFrameRateLimit => inactive += 1,
                ThermalFrameRateLimit => thermal += 1,
                LowPowerFrameRateLimit => low_power += 1,
                AnimationFrameRateLimit => animation += 1,
            },
            Entry::ReentrantFrameSkipped { window_id, .. } if window_id == window => reentry += 1,
            Entry::Event(ForegroundEvent::Draw(draw)) if draw.window_id == window => draws += 1,
            Entry::Event(ForegroundEvent::Present(p)) if p.window_id == window => presents += 1,
            Entry::Boundary(Presented(p)) if p.presentation.window_id == window => presents += 1,
            Entry::Discontinuity { .. } | Entry::Boundary(PowerTransition { .. }) => {
                complete = false;
            }
            _ => {}
        }
    }
    format!(
        " journal_complete={complete} skip_coverage=retained_only native={native} \
         local={local} no_render={no_render} \
         inactive={inactive} thermal={thermal} low_power={low_power} animation={animation} \
         reentry={reentry} draws={draws} presents={presents} lost={lost}"
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::profiler::journal::{FrameSkipped, PlatformSignal, PresentedFrame};
    use gpui_kit::profiler::{FrameTiming, PresentTiming};
    use gpui_kit::{Empty, TestAppContext};

    use super::*;

    #[gpui_kit::test]
    fn idle_journal_counts(cx: &mut TestAppContext) {
        use FrameSkipReason::*;

        let id = cx.add_window(|_, _| Empty).window_id();
        let other = cx.add_window(|_, _| Empty).window_id();
        let at = cx.background_executor.now();
        let mut entries = Vec::new();
        for window_id in [id, other] {
            for source in [
                FrameRequestSource::NativeCallback,
                FrameRequestSource::NativeCallback,
                FrameRequestSource::LocalSchedule,
            ] {
                entries.push(Entry::PlatformSignal(PlatformSignal {
                    window_id,
                    signal_at: None,
                    handled_at: at,
                    source,
                }));
            }
            for (n, reason) in [
                NoRenderNeeded,
                InactiveFrameRateLimit,
                ThermalFrameRateLimit,
                LowPowerFrameRateLimit,
                AnimationFrameRateLimit,
            ]
            .into_iter()
            .enumerate()
            {
                let skip = FrameSkipped {
                    window_id,
                    at,
                    reason,
                };
                let entry = Entry::Boundary(IntervalBoundary::FrameSkipped(skip));
                entries.extend(std::iter::repeat_n(entry, n + 1));
            }
            entries.push(Entry::ReentrantFrameSkipped { window_id, at });
            let frame = FrameTiming {
                window_id,
                draw_start: at,
                draw_end: at,
                invalidations: 1,
                dirty_at: None,
                refresh_interval: None,
                signal_at: None,
                phases: Default::default(),
            };
            let presentation = PresentTiming {
                window_id,
                present_start: at,
                present_end: at,
                animation_interval: None,
            };
            entries.push(Entry::Event(ForegroundEvent::Draw(frame)));
            entries.push(Entry::Event(ForegroundEvent::Present(presentation)));
            let pair = PresentedFrame {
                frame,
                presentation,
            };
            entries.push(Entry::Boundary(IntervalBoundary::Presented(pair)));
        }
        let mut drain = DrainedEntries { entries, lost: 0 };
        let expected = " journal_complete=true skip_coverage=retained_only native=2 \
                        local=1 no_render=1 inactive=2 thermal=3 \
                        low_power=4 animation=5 reentry=1 draws=1 presents=2 lost=0";
        assert_eq!(summarize(id, drain, true), expected);
        drain = DrainedEntries::default();
        drain.entries.push(Entry::Discontinuity { lost: 2 });
        drain.lost = 2;
        let line = summarize(id, drain, true);
        assert!(line.starts_with(" journal_complete=false "));
        assert!(line.ends_with(" lost=2"));
        let invalid = summarize(id, DrainedEntries::default(), false);
        assert!(invalid.starts_with(" journal_complete=false "));
    }
}
