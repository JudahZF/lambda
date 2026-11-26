//! The link check of the web client. A browser cannot send WebSocket
//! pings, so the link sends `ClientMessage::Ping` and counts any engine
//! message as a sign of life, as the desktop client counts its pongs
//! (`lambda-client`'s `PING_INTERVAL` and `SILENCE_LIMIT`).

/// How often the link pings the engine, in milliseconds.
pub const PING_INTERVAL_MS: f64 = 2_000.0;

/// How long the link waits with no message before it takes the link as
/// lost, in milliseconds.
pub const SILENCE_LIMIT_MS: f64 = 6_000.0;

/// What the link must do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beat {
    /// Nothing.
    Wait,
    /// Send a ping.
    Ping,
    /// Nothing came for [`SILENCE_LIMIT_MS`]: close the link and open it
    /// again.
    Lost,
}

/// The times of the last message and the last ping, in milliseconds.
#[derive(Clone, Copy, Debug)]
pub struct Heartbeat {
    heard: f64,
    pinged: f64,
}

impl Heartbeat {
    /// A check of a link that opened at `now`.
    pub const fn new(now: f64) -> Self {
        Self {
            heard: now,
            pinged: now,
        }
    }

    /// A message came at `now`.
    pub const fn heard(&mut self, now: f64) {
        self.heard = now;
    }

    /// What to do at `now`. A ping that is due counts as sent.
    pub fn beat(&mut self, now: f64) -> Beat {
        if now - self.heard > SILENCE_LIMIT_MS {
            Beat::Lost
        } else if now - self.pinged >= PING_INTERVAL_MS {
            self.pinged = now;
            Beat::Ping
        } else {
            Beat::Wait
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review finding: a web link that lost its network showed Online. A
    /// link that hears nothing for the silence limit is lost, though it
    /// pings; one message keeps it open.
    #[test]
    fn a_silent_link_is_lost_and_a_message_keeps_it() {
        let mut heartbeat = Heartbeat::new(0.0);
        assert_eq!(heartbeat.beat(1_000.0), Beat::Wait);
        assert_eq!(heartbeat.beat(2_000.0), Beat::Ping);
        assert_eq!(heartbeat.beat(4_000.0), Beat::Ping);
        heartbeat.heard(4_500.0);
        assert_eq!(heartbeat.beat(10_000.0), Beat::Ping);
        assert_eq!(heartbeat.beat(10_600.0), Beat::Lost);
    }
}
