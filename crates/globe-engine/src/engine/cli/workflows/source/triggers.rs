use super::{Parser, Result, Schedule, identifier};
use crate::engine::cli::workflows::WebhookRequest;

/// A hook the workflow answers. Globe's owner still creates it, under this name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Webhook {
    pub(super) name: String,
    /// The header whose value names a run, so a sender's retry starts none.
    pub(super) key: Option<String>,
}

impl Parser<'_> {
    pub(super) fn triggers(&mut self) -> Result<(Vec<Schedule>, Vec<Webhook>)> {
        let mut schedules = Vec::new();
        let mut hooks = Vec::<Webhook>::new();
        self.list(|p| {
            let kind = p.t3()?;
            p.expect("(")?;
            match kind.as_str() {
                "every" => schedules.push(p.every()?),
                "daily" => schedules.push(p.daily()?),
                "webhook" => {
                    let hook = p.webhook()?;
                    if hooks.iter().any(|h| h.name == hook.name) {
                        return Err("Give each webhook its own name.".into());
                    }
                    hooks.push(hook);
                }
                _ => return Err("Use only T3.every, T3.daily or T3.webhook in triggers.".into()),
            }
            p.close()
        })?;
        if schedules.len() > 8 || hooks.len() > 8 {
            return Err("Use at most eight schedules or eight webhooks in one definition.".into());
        }
        if !schedules.is_empty() && !hooks.is_empty() {
            return Err("Start a workflow by schedules or by webhooks, not both.".into());
        }
        for (i, schedule) in schedules.iter().enumerate() {
            if schedules[..i].contains(schedule) {
                return Err("List each schedule only once.".into());
            }
        }
        Ok((schedules, hooks))
    }

    fn webhook(&mut self) -> Result<Webhook> {
        let name = self.string()?;
        if !identifier(&name) {
            return Err(
                "Use 1–64 letters, numbers, underscores or hyphens for the webhook name.".into(),
            );
        }
        let mut key = None;
        if self.eat(",") && !self.rest_closes() {
            self.fields(|p, option| {
                if option != "key" {
                    return Err(format!("Unsupported webhook option {option}."));
                }
                key = Some(p.key_header()?);
                Ok(())
            })?;
        }
        Ok(Webhook { name, key })
    }

    // Only a header read is accepted, so no sender's request ever runs code.
    fn key_header(&mut self) -> Result<String> {
        const SHAPE: &str =
            "Write the key as (request) => request.headers['x-delivery-id'], reading one header.";
        let parens = self.eat("(");
        let param = self.ident().map_err(|_| SHAPE)?;
        if parens {
            self.expect(")").map_err(|_| SHAPE)?;
        }
        self.expect("=>").map_err(|_| SHAPE)?;
        let reads = self.ident().ok() == Some(param)
            && self.eat(".")
            && self.ident().ok().as_deref() == Some("headers");
        if !reads {
            return Err(SHAPE.into());
        }
        let header = if self.eat("[") {
            let header = self.string()?;
            self.expect("]")?;
            header
        } else if self.eat(".") {
            self.ident()?
        } else {
            return Err(SHAPE.into());
        };
        self.trivia();
        if !self.rest().starts_with([',', '}']) {
            return Err(SHAPE.into());
        }
        if header.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err("Header names arrive in lower case, such as x-delivery-id.".into());
        }
        if !WebhookRequest::key_header(&header) {
            return Err("Use a supported delivery header such as x-delivery-id.".into());
        }
        Ok(header)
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
