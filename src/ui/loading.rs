//! When a wait shows on screen.

use std::time::{Duration, Instant};

use gpui::{Context, Task};

// Quicker answers show nothing, so they do not flash; once shown, an indicator stays long enough to be seen.
const SHOW_AFTER: Duration = Duration::from_millis(300);
const SHOWN_AT_LEAST: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct WaitIndicator {
    started: Option<Instant>,
    shown: Option<Instant>,
    wake: Option<Task<()>>,
}

impl WaitIndicator {
    // Asks for a render again when the answer changes with time alone, busy or not.
    pub fn visible<V: 'static>(&mut self, busy: bool, cx: &mut Context<V>) -> bool {
        let (visible, wake_in) = self.step(busy, Instant::now());
        if let Some(delay) = wake_in {
            self.wake = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
        visible
    }

    fn step(&mut self, busy: bool, now: Instant) -> (bool, Option<Duration>) {
        if busy {
            let started = *self.started.get_or_insert(now);
            if self.shown.is_some() {
                return (true, None);
            }
            let waited = now - started;
            if waited >= SHOW_AFTER {
                self.shown = Some(now);
                return (true, None);
            }
            return (false, Some(SHOW_AFTER - waited));
        }
        self.started = None;
        let Some(shown) = self.shown else {
            return (false, None);
        };
        let on_screen = now - shown;
        if on_screen >= SHOWN_AT_LEAST {
            self.shown = None;
            return (false, None);
        }
        (true, Some(SHOWN_AT_LEAST - on_screen))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_quick_wait_shows_nothing() {
        let (mut wait, start) = (WaitIndicator::default(), Instant::now());
        assert_eq!((false, Some(SHOW_AFTER)), wait.step(true, start));
        assert_eq!((false, None), wait.step(false, start + 200 * MS));
    }

    #[test]
    fn a_long_wait_shows_after_the_delay_and_stays_long_enough_to_be_seen() {
        let (mut wait, start) = (WaitIndicator::default(), Instant::now());
        wait.step(true, start);
        assert_eq!((true, None), wait.step(true, start + 300 * MS));
        assert_eq!((true, Some(400 * MS)), wait.step(false, start + 400 * MS));
        assert_eq!((false, None), wait.step(false, start + 800 * MS));
    }
}
