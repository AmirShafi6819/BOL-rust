//! Bounded tick history buffer for Bedrock `CorrectPlayerMovePrediction` (`0xA1`)
//! rewind-and-replay reconciliation (`RES-007`).

use crate::aabb::Aabb;
use crate::movement::{PlayerState, StepInput, step_player};
use std::collections::VecDeque;

/// One recorded client prediction tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HistoryFrame {
    /// Monotonic client simulation tick.
    pub tick: u64,
    /// Input submitted for this tick.
    pub input: StepInput,
    /// Resulting predicted player state after applying `input`.
    pub state: PlayerState,
}

/// Bounded ring-style rewind buffer for server-authoritative movement corrections.
#[derive(Debug, Clone)]
pub struct RewindBuffer {
    max_ticks: usize,
    frames: VecDeque<HistoryFrame>,
}

impl RewindBuffer {
    /// Creates a new buffer retaining up to `max_ticks` recent frames.
    #[must_use]
    pub fn new(max_ticks: usize) -> Self {
        Self {
            max_ticks: max_ticks.max(1),
            frames: VecDeque::with_capacity(max_ticks.min(128)),
        }
    }

    /// Records a newly simulated prediction frame (ignores duplicate/non-monotonic ticks).
    pub fn record(&mut self, frame: HistoryFrame) {
        if let Some(last) = self.frames.back()
            && frame.tick <= last.tick
        {
            return;
        }
        if self.frames.len() >= self.max_ticks {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }

    /// Rewinds to `authoritative_tick`, substitutes the server-corrected state, and
    /// replays all buffered inputs after `authoritative_tick`.
    ///
    /// Returns `Some(replayed_state)` if `authoritative_tick` is still in history.
    pub fn rewind_and_replay(
        &mut self,
        authoritative_tick: u64,
        corrected: PlayerState,
        colliders: &[Aabb],
    ) -> Option<PlayerState> {
        let idx = self
            .frames
            .iter()
            .position(|f| f.tick == authoritative_tick)?;
        self.frames[idx].state = corrected;
        let mut current = corrected;
        for frame in self.frames.iter_mut().skip(idx + 1) {
            current = step_player(current, frame.input, colliders);
            frame.state = current;
        }
        Some(current)
    }

    /// Returns the number of retained history frames.
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Returns `true` if no frames are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aabb::Vec3f;

    #[test]
    fn rewind_replays_subsequent_inputs_from_corrected_state() {
        let floor = [Aabb::new(
            Vec3f::new(-100.0, -1.0, -100.0),
            Vec3f::new(100.0, 0.0, 100.0),
        )];
        let mut buf = RewindBuffer::new(20);
        let mut s = PlayerState::default();
        for tick in 1..=5 {
            let input = StepInput {
                forward: 1.0,
                ..Default::default()
            };
            s = step_player(s, input, &floor);
            buf.record(HistoryFrame {
                tick,
                input,
                state: s,
            });
        }

        // Shift server state at tick 2 by +5.0 on X and confirm ticks 3..=5 replay from there.
        let mut corr = PlayerState::default();
        corr.pos.x = 5.0;
        let replayed = buf.rewind_and_replay(2, corr, &floor).unwrap();
        assert!(replayed.pos.x > 4.9);
        assert!(replayed.pos.z > 0.1);
        assert_eq!(buf.len(), 5);
    }
}
