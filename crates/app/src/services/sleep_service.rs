//! Sleep timer: counts the time down and tells the player when to fade out. The player
//! does the fading and the pausing, and reports when it is done.

use crate::bus::EventBus;
use crate::store::{Action, Sleep, SleepTimer};
use duckify_player::{PlayerCommand, PlayerEvent};
use std::time::Duration;
use tokio::sync::broadcast::{error::RecvError, Receiver};
use tokio::sync::mpsc;
use tokio::time::Instant;

/// The end of the chosen time that the music spends fading out.
const FADE_OUT: Duration = Duration::from_secs(20);
const MINUTE: Duration = Duration::from_secs(60);

struct Countdown {
    timer: SleepTimer,
    ends: Instant,
    fading: bool,
}

impl Countdown {
    /// Rounded up, so a timer that still runs never shows zero.
    fn minutes_left(&self) -> u32 {
        let left = self.ends.saturating_duration_since(Instant::now());
        left.as_secs_f64().div_euclid(60.0) as u32 + u32::from(left.as_secs_f64() % 60.0 > 0.0)
    }

    /// When the number of minutes changes or the fade starts, whichever is first.
    fn next_step(&self) -> Option<Instant> {
        if self.fading {
            return None;
        }
        let whole = MINUTE * self.minutes_left().saturating_sub(1);
        let (minute, fade) = (self.ends - whole, self.ends - FADE_OUT);
        Some(minute.min(fade))
    }
}

pub struct SleepService {
    inbox: mpsc::UnboundedReceiver<Option<SleepTimer>>,
    actions: Receiver<Action>,
    player: mpsc::UnboundedSender<PlayerCommand>,
    bus: EventBus,
    countdown: Option<Countdown>,
}

impl SleepService {
    pub fn new(
        inbox: mpsc::UnboundedReceiver<Option<SleepTimer>>,
        player: mpsc::UnboundedSender<PlayerCommand>,
        bus: EventBus,
    ) -> Self {
        Self {
            inbox,
            actions: bus.subscribe(),
            player,
            bus,
            countdown: None,
        }
    }

    pub async fn run(mut self) {
        loop {
            let step = self.countdown.as_ref().and_then(Countdown::next_step);
            tokio::select! {
                timer = self.inbox.recv() => match timer {
                    Some(timer) => self.set(timer),
                    None => return,
                },
                action = self.actions.recv() => match action {
                    Ok(Action::Player(PlayerEvent::FellAsleep)) => {
                        self.countdown = None;
                        self.bus.publish(Action::Sleep(None));
                    }
                    Ok(Action::SignedOut) => self.set(None),
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                },
                () = async {
                    match step {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => self.step(),
            }
        }
    }

    fn set(&mut self, timer: Option<SleepTimer>) {
        self.countdown = None;
        let _ = self.player.send(PlayerCommand::StayAwake);
        match timer {
            Some(timer @ SleepTimer::Minutes(minutes)) => {
                self.countdown = Some(Countdown {
                    timer,
                    ends: Instant::now() + MINUTE * minutes,
                    fading: false,
                });
                self.show();
            }
            Some(timer @ SleepTimer::EndOfTrack) => {
                let _ = self.player.send(PlayerCommand::PauseAfterTrack);
                self.bus.publish(Action::Sleep(Some(Sleep {
                    timer,
                    minutes_left: None,
                })));
            }
            None => self.bus.publish(Action::Sleep(None)),
        }
    }

    fn step(&mut self) {
        let Some(countdown) = &mut self.countdown else {
            return;
        };
        let left = countdown.ends.saturating_duration_since(Instant::now());
        if left <= FADE_OUT {
            countdown.fading = true;
            let _ = self.player.send(PlayerCommand::FadeOut(left));
        }
        self.show();
    }

    fn show(&self) {
        let sleep = self.countdown.as_ref().map(|c| Sleep {
            timer: c.timer,
            minutes_left: Some(c.minutes_left()),
        });
        self.bus.publish(Action::Sleep(sleep));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rig {
        timer: mpsc::UnboundedSender<Option<SleepTimer>>,
        player: mpsc::UnboundedReceiver<PlayerCommand>,
        actions: Receiver<Action>,
        bus: EventBus,
    }

    fn rig() -> Rig {
        let bus = EventBus::new();
        let (timer, inbox) = mpsc::unbounded_channel();
        let (commands, player) = mpsc::unbounded_channel();
        let actions = bus.subscribe();
        tokio::spawn(SleepService::new(inbox, commands, bus.clone()).run());
        Rig {
            timer,
            player,
            actions,
            bus,
        }
    }

    impl Rig {
        async fn shown(&mut self) -> Option<Sleep> {
            loop {
                if let Action::Sleep(sleep) = self.actions.recv().await.unwrap() {
                    return sleep;
                }
            }
        }

        async fn minutes_shown(&mut self) -> Option<u32> {
            self.shown().await.and_then(|s| s.minutes_left)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn counts_down_and_fades_out_at_the_end_of_the_time() {
        let mut r = rig();
        let start = Instant::now();
        r.timer.send(Some(SleepTimer::Minutes(15))).unwrap();
        assert_eq!(r.player.recv().await, Some(PlayerCommand::StayAwake));
        for left in (1..=15).rev() {
            assert_eq!(r.minutes_shown().await, Some(left));
        }
        assert_eq!(start.elapsed().as_secs(), 14 * 60);

        let Some(PlayerCommand::FadeOut(length)) = r.player.recv().await else {
            panic!("no fade out");
        };
        let ends = start.elapsed() + length;
        assert!(ends.abs_diff(MINUTE * 15) < Duration::from_millis(10));
        assert_eq!(r.minutes_shown().await, Some(1));

        r.bus.publish(Action::Player(PlayerEvent::FellAsleep));
        assert_eq!(r.shown().await, None);
        // It works once, not again and again.
        tokio::time::sleep(MINUTE * 60).await;
        assert!(r.player.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn turning_it_off_or_logging_out_takes_everything_back() {
        for log_out in [false, true] {
            let mut r = rig();
            r.timer.send(Some(SleepTimer::Minutes(15))).unwrap();
            while !matches!(r.player.recv().await, Some(PlayerCommand::FadeOut(_))) {}
            if log_out {
                r.bus.publish(Action::SignedOut);
            } else {
                r.timer.send(None).unwrap();
            }
            assert_eq!(r.player.recv().await, Some(PlayerCommand::StayAwake));
            while r.shown().await.is_some() {}
            tokio::time::sleep(MINUTE * 60).await;
            assert!(r.player.try_recv().is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn end_of_track_replaces_the_countdown() {
        let mut r = rig();
        r.timer.send(Some(SleepTimer::Minutes(30))).unwrap();
        assert_eq!(r.minutes_shown().await, Some(30));
        r.timer.send(Some(SleepTimer::EndOfTrack)).unwrap();
        assert_eq!(
            r.shown().await,
            Some(Sleep {
                timer: SleepTimer::EndOfTrack,
                minutes_left: None
            })
        );
        tokio::time::sleep(MINUTE * 60).await;
        let mut sent = Vec::new();
        while let Ok(c) = r.player.try_recv() {
            sent.push(c);
        }
        let awake = PlayerCommand::StayAwake;
        assert_eq!(sent, [awake.clone(), awake, PlayerCommand::PauseAfterTrack]);
    }
}
