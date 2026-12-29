use crate::Word;

pub const TIMER_SERVICE_REQUEST_SLEEP_MILLISECONDS: Word = 0x4001;

pub const TIMER_SERVICE_REQUEST_SLEEP_ASYNC_MILLISECONDS: Word = 0x4002;

pub const TIMER_SERVICE_REQUEST_INTERVAL_MILLISECONDS: Word = 0x4003;

pub const TIMER_SERVICE_REQUEST_MONOTONIC_TICKS: Word = 0x4004;

pub const TIMER_SERVICE_REQUEST_ALARM_TICKS: Word = 0x4005;

/// Optional native-client clocksource discovery. arg0 selects a counter kind;
/// reply details describe its physical block and counter period. Information
/// alone grants no mapping, interrupt or device-programming authority.
pub const TIMER_SERVICE_REQUEST_COUNTER_SOURCE: Word = 0x4006;
/// Replace the same one-shot as ALARM_TICKS using a relative duration.
/// arg0 is the delay in provider ticks, arg1 the notification slot.
pub const TIMER_SERVICE_REQUEST_ALARM_AFTER_TICKS: Word = 0x4007;
/// A running wide HPET: details are block base and femtoseconds per cycle.
/// Its clock is the same absolute nanosecond clock used by timer-service.
/// Narrow HPET/PIT/unsupported backends decline; clients must retain RPC.
pub const TIMER_COUNTER_SOURCE_HPET64: Word = 1;
/// Same raw HPET units, with a wide counter preserved across timer ownership
/// changes. Native clients may publish readonly guest views only after this
/// explicit capability query; kind1 alone does not promise a stable epoch.
pub const TIMER_COUNTER_SOURCE_HPET64_CONTINUOUS: Word = 2;

pub const TIMER_NOTIFICATION_IDENTIFIER_BIT: Word =
    1usize << (core::mem::size_of::<Word>() * 8 - 1);
