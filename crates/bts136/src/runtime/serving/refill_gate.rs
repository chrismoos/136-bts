//! Holds a TX slot back until RX covering the slot boundary that freed its queue position has been
//! processed, so access feedback decoded from that RX reaches the slot it belongs in. A slot is
//! never held past its deadline, so a late or stalled RX path costs feedback, never TX.

/// Loop wake granularity kept between the refill deadline and the TX submission guard.
pub(super) const WAKE_SLACK_US: u64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    Commit,
    /// RX has not reached the boundary and the slot can still wait.
    Defer,
    /// RX has not reached the boundary, but the slot has reached its deadline.
    CommitPastRx,
}

pub(super) struct RefillGate {
    epoch_tick: u64,
    tick_rate_hz: u64,
    symbols_per_slot: u64,
    symbol_rate_hz: u64,
    queued_slots: u64,
    deadline_ticks: u64,
}

impl RefillGate {
    pub fn new(
        epoch_tick: u64,
        tick_rate_hz: u64,
        symbols_per_slot: u64,
        symbol_rate_hz: u64,
        queued_slots: u64,
        deadline_ticks: u64,
    ) -> Self {
        Self {
            epoch_tick,
            tick_rate_hz,
            symbols_per_slot,
            symbol_rate_hz,
            queued_slots,
            deadline_ticks,
        }
    }

    fn slot_start_tick(&self, slot: u64) -> u64 {
        let offset =
            u128::from(slot) * u128::from(self.symbols_per_slot) * u128::from(self.tick_rate_hz)
                / u128::from(self.symbol_rate_hz);
        self.epoch_tick
            .saturating_add(u64::try_from(offset).unwrap_or(u64::MAX))
    }

    /// `slot` is the next slot to commit, `rx_through` the TX tick through which RX has been
    /// processed, and `now` the latest TX hardware tick.
    pub fn decide(&self, slot: u64, rx_through: Option<u64>, now: u64) -> Decision {
        // The first queue fill precedes any RX that could need a reply.
        let Some(freed_by) = (slot + 1).checked_sub(self.queued_slots) else {
            return Decision::Commit;
        };
        let boundary = self.slot_start_tick(freed_by);
        if rx_through.is_some_and(|through| through >= boundary) {
            return Decision::Commit;
        }
        if self.slot_start_tick(slot) > now.saturating_add(self.deadline_ticks) {
            Decision::Defer
        } else {
            Decision::CommitPastRx
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 777.6 kHz ticks, 162-symbol slots at 24.3 ksym/s: 5184 ticks per slot.
    const SLOT: u64 = 5184;
    const EPOCH: u64 = 100_000;
    const DEADLINE: u64 = 5_443; // 7 ms

    fn gate() -> RefillGate {
        RefillGate::new(EPOCH, 777_600, 162, 24_300, 5, DEADLINE)
    }

    #[test]
    fn initial_fill_commits_without_rx() {
        for slot in 0..4 {
            assert_eq!(gate().decide(slot, None, 0), Decision::Commit);
        }
    }

    #[test]
    fn commits_once_rx_reaches_freeing_boundary() {
        // Slot 5 takes the queue position freed when slot 1 began.
        let boundary = EPOCH + SLOT;
        let now = boundary + 100;
        assert_eq!(gate().decide(5, Some(boundary), now), Decision::Commit);
        assert_eq!(gate().decide(5, Some(boundary - 1), now), Decision::Defer);
        assert_eq!(gate().decide(5, None, now), Decision::Defer);
    }

    #[test]
    fn deadline_commits_without_rx() {
        let start = EPOCH + 5 * SLOT;
        assert_eq!(
            gate().decide(5, None, start - DEADLINE - 1),
            Decision::Defer
        );
        assert_eq!(
            gate().decide(5, None, start - DEADLINE),
            Decision::CommitPastRx
        );
        assert_eq!(gate().decide(5, None, start), Decision::CommitPastRx);
    }

    #[test]
    fn slot_start_has_no_cumulative_rounding() {
        // 388.8 kHz: 2592 ticks per slot, exact for any slot index.
        let gate = RefillGate::new(0, 388_800, 162, 24_300, 5, 0);
        assert_eq!(gate.slot_start_tick(1_000_000), 2_592_000_000);
    }
}
