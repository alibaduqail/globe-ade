//! Only fixed, finite delays are part of a saved workflow. The retry count
//! fits the eight failures kept in each step's history.
use super::{Parser, Result};

impl Parser<'_> {
    pub(super) fn resume_delays(&mut self) -> Result<Vec<u32>> {
        let delays = self.list(|p| p.duration())?;
        if delays.len() > 8 {
            return Err("Use up to eight durations in resumeAfter.".into());
        }
        Ok(delays)
    }

    pub(super) fn step_retries(&mut self, name: &str) -> Result<()> {
        let mut times = None;
        let mut first = 0;
        let mut exponential = false;
        self.fields(|p, key| {
            match key {
                "times" => {
                    times = Some(
                        p.number()?
                            .as_u64()
                            .filter(|n| *n <= 8)
                            .ok_or("Use a retry count from 0 through 8.")?,
                    );
                }
                "schedule" => {
                    if p.binding("Schedule").is_some() || p.aliases.contains_key("Schedule") {
                        return Err("Use the built-in Schedule for retry delays.".into());
                    }
                    p.expect("Schedule")?;
                    p.expect(".")?;
                    exponential = match p.ident()?.as_str() {
                        "spaced" => false,
                        "exponential" => true,
                        _ => {
                            return Err(
                                "Use Schedule.spaced or Schedule.exponential for retries.".into()
                            );
                        }
                    };
                    p.expect("(")?;
                    first = p.duration()?;
                    p.close()?;
                }
                _ => return Err(format!("Unsupported retry option {key}.")),
            }
            Ok(())
        })?;
        let count = times.ok_or("Specify how many times to retry the step.")?;
        let mut delays = Vec::new();
        let mut delay = first;
        for n in 0..count {
            if n > 0 && exponential {
                delay = delay.checked_mul(2).ok_or("The retry delay is too long.")?;
            }
            delays.push(delay);
        }
        if !delays.is_empty() {
            self.retries.insert(name.to_owned(), delays);
        }
        Ok(())
    }
}
