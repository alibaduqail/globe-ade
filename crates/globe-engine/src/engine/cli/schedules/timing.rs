use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use serde::{Deserialize, Serialize};

const DATE: &str = "Use a local date and time like 2027-01-02 09:30.";
const CLOCK: &str = "Choose a time from 00:00 to 23:59 and at least one day.";
const INTERVAL: &str = "Enter a whole number of minutes, at least one.";
pub(in crate::engine::cli) const GRACE_MS: i64 = 10 * 60_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Schedule {
    Once {
        at_ms: i64,
    },
    Interval {
        minutes: u32,
    },
    /// Weekdays are a bit mask with Sunday in the low bit.
    Fixed {
        hour: u8,
        minute: u8,
        weekdays: u8,
    },
}

impl Schedule {
    pub fn choose(
        once: Option<&str>,
        every_minutes: Option<u32>,
        daily: Option<&str>,
        weekdays: Option<&[u8]>,
    ) -> Result<Self, String> {
        match (once, every_minutes, daily, weekdays) {
            (Some(at), None, None, None) => Self::once(at),
            (None, Some(0), None, None) => Err(INTERVAL.into()),
            (None, Some(minutes), None, None) => Ok(Self::Interval { minutes }),
            (None, None, Some(time), days) => {
                let mut mask = 127;
                if let Some(days) = days {
                    mask = 0;
                    for &day in days {
                        if day > 6 {
                            return Err("Use weekday numbers from 0 to 6.".into());
                        }
                        mask |= 1 << day;
                    }
                }
                Self::fixed(time, mask)
            }
            _ => Err("Choose exactly one schedule. Only daily times accept weekdays.".into()),
        }
    }
    pub fn once(local: &str) -> Result<Self, String> {
        let date = DateTime::strptime("%Y-%m-%d %H:%M", local.trim()).map_err(|_| DATE)?;
        let at = TimeZone::system()
            .to_ambiguous_zoned(date)
            .unambiguous()
            .map_err(|_| "That local time is skipped or repeated. Choose another time.")?;
        Ok(Self::Once {
            at_ms: at.timestamp().as_millisecond(),
        })
    }

    pub fn fixed(local: &str, weekdays: u8) -> Result<Self, String> {
        let (hour, minute) = local.trim().split_once(':').ok_or(CLOCK)?;
        let schedule = Self::Fixed {
            hour: hour.parse().map_err(|_| CLOCK)?,
            minute: minute.parse().map_err(|_| CLOCK)?,
            weekdays,
        };
        schedule.validate()?;
        Ok(schedule)
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        match self {
            Self::Once { at_ms } if Timestamp::from_millisecond(*at_ms).is_err() => {
                Err(DATE.into())
            }
            Self::Interval { minutes: 0 } => Err(INTERVAL.into()),
            Self::Fixed {
                hour,
                minute,
                weekdays,
            } if *hour > 23 || *minute > 59 || !(1..=127).contains(weekdays) => Err(CLOCK.into()),
            _ => Ok(()),
        }
    }

    pub(in crate::engine::cli) fn next(
        &self,
        now: i64,
        due: Option<i64>,
    ) -> Result<Option<i64>, String> {
        self.next_in(now, due, &TimeZone::system())
    }

    pub(in crate::engine::cli) fn next_in(
        &self,
        now: i64,
        due: Option<i64>,
        zone: &TimeZone,
    ) -> Result<Option<i64>, String> {
        self.validate()?;
        match *self {
            Self::Once { at_ms } => Ok((at_ms > now).then_some(at_ms)),
            Self::Interval { minutes } => {
                let step = i64::from(minutes) * 60_000;
                let from = due.unwrap_or(now);
                let next = if from > now {
                    from
                } else {
                    now.checked_add(step - (now - from) % step)
                        .ok_or(INTERVAL)?
                };
                Timestamp::from_millisecond(next).map_err(|_| INTERVAL)?;
                Ok(Some(next))
            }
            Self::Fixed {
                hour,
                minute,
                weekdays,
            } => fixed_after(now, zone, hour, minute, weekdays).map(Some),
        }
    }

    pub(in crate::engine::cli) fn moved_slot(
        &self,
        slot: i64,
        now: i64,
        zone: &TimeZone,
    ) -> Result<Option<i64>, String> {
        if !matches!(self, Self::Fixed { .. }) {
            return Ok(None);
        }
        // Anchor to the saved slot, not today. Today's run may already have
        // fired in the previous zone. A week later is a different occurrence.
        const HOUR: i64 = 3_600_000;
        let nearest = self.next_in(slot - 12 * HOUR, None, zone)?;
        Ok(nearest.filter(|&ms| ms != slot && ms >= now - GRACE_MS && ms - slot <= 26 * HOUR))
    }
}

fn fixed_after(
    now: i64,
    zone: &TimeZone,
    hour: u8,
    minute: u8,
    weekdays: u8,
) -> Result<i64, String> {
    let mut date = Timestamp::from_millisecond(now)
        .map_err(|_| CLOCK)?
        .to_zoned(zone.clone())
        .date();
    for _ in 0..=7 {
        if weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0 {
            // Resolve one wall time per date. A repeated hour in autumn has just one slot.
            let candidate = date
                .at(hour as i8, minute as i8, 0, 0)
                .to_zoned(zone.clone())
                .map_err(|_| CLOCK)?
                .timestamp()
                .as_millisecond();
            if candidate > now {
                return Ok(candidate);
            }
        }
        date = date.tomorrow().map_err(|_| CLOCK)?;
    }
    Err(CLOCK.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_poll_skips_missed_intervals_without_moving_the_next_slot() {
        let every = Schedule::Interval { minutes: 2 };
        assert_eq!(every.next(0, None), Ok(Some(120_000)));
        assert_eq!(every.next(361_545, Some(120_000)), Ok(Some(480_000)));
        assert!(Schedule::Interval { minutes: 0 }.next(0, None).is_err());
    }

    #[test]
    fn travel_moves_only_the_pending_local_occurrence() {
        let ms = |utc: &str| {
            utc.parse::<Timestamp>()
                .expect("UTC instant")
                .as_millisecond()
        };
        let bangkok = TimeZone::fixed(jiff::tz::offset(7));
        let tokyo = TimeZone::fixed(jiff::tz::offset(9));
        let now = ms("2026-12-13T23:45Z");
        let daily = Schedule::fixed("07:30", 127).expect("daily");
        // Monday ran in Shanghai. Moving west should still leave Tuesday pending.
        assert_eq!(
            daily.moved_slot(ms("2026-12-14T23:30Z"), now, &bangkok),
            Ok(Some(ms("2026-12-15T00:30Z")))
        );
        let monday = Schedule::fixed("07:30", 2).expect("Monday");
        assert_eq!(
            monday.moved_slot(ms("2026-12-14T15:30Z"), now, &tokyo),
            Ok(None)
        );
    }

    #[test]
    fn a_weekly_run_survives_a_skipped_hour_and_never_repeats_the_fall_back_hour() {
        // Exercise both 2026 transitions without relying on the host's zoneinfo files.
        let ny = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").expect("US Eastern rules");
        let ms = |utc: &str| {
            utc.parse::<Timestamp>()
                .expect("UTC instant")
                .as_millisecond()
        };
        let sunday = 1;
        assert_eq!(
            fixed_after(ms("2026-03-08T06:00Z"), &ny, 2, 30, sunday),
            Ok(ms("2026-03-08T07:30Z"))
        );
        assert_eq!(
            fixed_after(ms("2026-11-01T05:30Z"), &ny, 1, 30, sunday),
            Ok(ms("2026-11-08T06:30Z"))
        );
        assert!(Schedule::fixed("24:10", 127).is_err());
        assert!(Schedule::fixed("11:30", 0).is_err());
    }
}
