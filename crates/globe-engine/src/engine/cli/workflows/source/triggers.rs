use super::{Parser, Result, Schedule};

impl Parser<'_> {
    pub(super) fn schedules(&mut self) -> Result<Vec<Schedule>> {
        let schedules = self.list(|p| {
            let kind = p.t3()?;
            p.expect("(")?;
            let schedule = match kind.as_str() {
                "every" => p.every()?,
                "daily" => p.daily()?,
                _ => return Err("Use only T3.every or T3.daily in triggers.".into()),
            };
            p.close()?;
            Ok(schedule)
        })?;
        if schedules.len() > 8 {
            return Err("Use at most eight schedules in one definition.".into());
        }
        for (i, schedule) in schedules.iter().enumerate() {
            if schedules[..i].contains(schedule) {
                return Err("List each schedule only once.".into());
            }
        }
        Ok(schedules)
    }

    fn every(&mut self) -> Result<Schedule> {
        const INVALID: &str =
            "Use a whole number of minutes such as every('5 minutes') or every(300000).";
        self.trivia();
        let millis = if self.rest().starts_with(['\'', '"']) {
            let value = self.string()?;
            if value.starts_with('+') || value.trim() != value {
                return Err(INVALID.into());
            }
            u64::from(Self::duration_seconds(&value)?) * 1_000
        } else {
            self.number()?.as_u64().ok_or(INVALID)?
        };
        if !millis.is_multiple_of(60_000) {
            return Err(INVALID.into());
        }
        let minutes = u32::try_from(millis / 60_000).map_err(|_| INVALID)?;
        Schedule::choose(None, Some(minutes), None, None)
    }

    fn daily(&mut self) -> Result<Schedule> {
        let time = self.string()?;
        if !time.trim().split_once(':').is_some_and(|(hour, minute)| {
            (1..=2).contains(&hour.len())
                && minute.len() == 2
                && hour
                    .bytes()
                    .chain(minute.bytes())
                    .all(|b| b.is_ascii_digit())
        }) {
            return Err("Use a 24-hour time such as 09:00 for daily.".into());
        }
        let mut days = Vec::new();
        if self.eat(",") {
            self.trivia();
            if !self.rest().starts_with(')') {
                self.fields(|p, key| {
                    if key != "weekdays" {
                        return Err(format!("Unsupported daily option {key}."));
                    }
                    days = p.list(|p| {
                        p.number()?
                            .as_u64()
                            .and_then(|n| u8::try_from(n).ok())
                            .ok_or_else(|| "Use weekday numbers from 0 to 6.".into())
                    })?;
                    Ok(())
                })?;
            }
        }
        Schedule::choose(
            None,
            None,
            Some(&time),
            (!days.is_empty()).then_some(days.as_slice()),
        )
    }
}
