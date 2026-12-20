//! Calendar calculations shared by scheduling, preview, and downtime recovery.
use crate::ProjectError;
use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use peer_protocol::routine::{RoutineMisfirePolicy, RoutineTrigger};

const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const MISFIRE_AFTER: TimeDelta = TimeDelta::minutes(1);
// Eight years cover the longest Gregorian leap-day gap. Additional room
// covers a local date removed by a civil time zone change.
const SEARCH_DAYS: usize = 12 * 366;

type Result<T> = std::result::Result<T, ProjectError>;

#[derive(Debug)]
pub enum RoutineSchedule {
    Manual,
    Once(DateTime<Utc>),
    Interval { anchor: DateTime<Utc>, seconds: i64 },
    Cron(CronSchedule),
}

#[derive(Debug)]
pub struct CronSchedule {
    timezone: Tz,
    local_times: Vec<(u32, u32)>,
    days: Field,
    months: Field,
    weekdays: Field,
}

#[derive(Debug)]
struct Field {
    bits: u64,
    wildcard: bool,
}

impl Field {
    fn parse(source: &str, min: u32, max: u32, names: &[&str]) -> Result<Self> {
        let parse = |token: &str| {
            token
                .parse::<u32>()
                .ok()
                .or_else(|| {
                    names
                        .iter()
                        .position(|name| token.eq_ignore_ascii_case(name))
                        .map(|index| min + index as u32)
                })
                .filter(|value| (min..=max).contains(value))
                .ok_or_else(invalid_cron)
        };
        let mut bits = 0;
        for part in source.split(',') {
            let (range, step) = match part.split_once('/') {
                Some((range, step)) => (
                    range,
                    Some(
                        step.parse::<u32>()
                            .ok()
                            .filter(|value| (1..=max - min + 1).contains(value))
                            .ok_or_else(invalid_cron)?,
                    ),
                ),
                None => (part, None),
            };
            let (start, end) = match range {
                "*" => (min, max),
                _ => match range.split_once('-') {
                    Some((start, end)) => (parse(start)?, parse(end)?),
                    None => {
                        let value = parse(range)?;
                        (value, if step.is_some() { max } else { value })
                    }
                },
            };
            if start > end {
                return Err(invalid_cron());
            }
            for value in (start..=end).step_by(step.unwrap_or(1) as usize) {
                bits |= 1u64 << value;
            }
        }
        Ok(Self {
            bits,
            wildcard: source.starts_with('*'),
        })
    }

    fn contains(&self, value: u32) -> bool {
        self.bits & (1u64 << value) != 0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct DueSlot {
    pub scheduled_for: DateTime<Utc>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub skipped: bool,
    pub coalesced: bool,
}

impl RoutineSchedule {
    pub fn compile(trigger: &RoutineTrigger, created_at: DateTime<Utc>) -> Result<Self> {
        Ok(match trigger {
            RoutineTrigger::Manual => Self::Manual,
            RoutineTrigger::Once { at } => Self::Once(
                DateTime::parse_from_rfc3339(at)
                    .map_err(|_| ProjectError::code("INVALID_ROUTINE_ONCE"))?
                    .with_timezone(&Utc),
            ),
            RoutineTrigger::Event => return Err(ProjectError::code("TRIGGER_UNSUPPORTED")),
            RoutineTrigger::IntervalSecs { seconds, anchor_at } => {
                let seconds = i64::try_from(*seconds)
                    .ok()
                    .filter(|value| *value >= 60)
                    .and_then(|value| TimeDelta::try_seconds(value).map(|_| value))
                    .ok_or_else(|| ProjectError::code("INVALID_ROUTINE_INTERVAL"))?;
                let anchor = anchor_at
                    .as_deref()
                    .map(DateTime::parse_from_rfc3339)
                    .transpose()
                    .map_err(|_| ProjectError::code("INVALID_ROUTINE_ANCHOR"))?
                    .map_or(created_at, |instant| instant.with_timezone(&Utc));
                Self::Interval { anchor, seconds }
            }
            RoutineTrigger::Cron {
                expression,
                timezone,
            } => Self::Cron(CronSchedule::parse(expression, timezone)?),
        })
    }

    pub fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Manual => None,
            Self::Once(slot) => (*slot > after).then_some(*slot),
            Self::Interval { anchor, seconds } => {
                if after < *anchor {
                    return Some(*anchor);
                }
                let elapsed = after.signed_duration_since(*anchor).num_seconds();
                let offset = (elapsed / seconds + 1).checked_mul(*seconds)?;
                anchor.checked_add_signed(TimeDelta::try_seconds(offset)?)
            }
            Self::Cron(cron) => cron.find(after, true),
        }
    }

    pub fn latest_at_or_before(&self, time: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Manual => None,
            Self::Once(slot) => (*slot <= time).then_some(*slot),
            Self::Interval { anchor, seconds } => {
                if time < *anchor {
                    return None;
                }
                let elapsed = time.signed_duration_since(*anchor).num_seconds();
                anchor.checked_add_signed(TimeDelta::try_seconds(elapsed / seconds * seconds)?)
            }
            Self::Cron(cron) => cron.find(time, false),
        }
    }

    /// Consume at most one durable slot, regardless of the number that elapsed.
    pub fn due(
        &self,
        next: DateTime<Utc>,
        now: DateTime<Utc>,
        policy: RoutineMisfirePolicy,
    ) -> Option<DueSlot> {
        if next > now {
            return None;
        }
        let latest = self.latest_at_or_before(now)?.max(next);
        let misfire = latest > next || now.signed_duration_since(next) >= MISFIRE_AFTER;
        Some(DueSlot {
            scheduled_for: latest,
            next_run_at: self.next_after(now),
            skipped: misfire && policy == RoutineMisfirePolicy::SkipToNext,
            coalesced: misfire && latest > next && policy == RoutineMisfirePolicy::RunOnceCoalesced,
        })
    }
}

fn invalid_cron() -> ProjectError {
    ProjectError::code("INVALID_ROUTINE_CRON")
}

impl CronSchedule {
    fn parse(expression: &str, timezone: &str) -> Result<Self> {
        if expression.len() > 512 {
            return Err(invalid_cron());
        }
        let fields: Vec<_> = expression.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields.as_slice() else {
            return Err(invalid_cron());
        };
        let minutes = Field::parse(minute, 0, 59, &[])?;
        let hours = Field::parse(hour, 0, 23, &[])?;
        let mut local_times = Vec::new();
        for hour in (0..24).filter(|value| hours.contains(*value)) {
            local_times.extend(
                (0..60)
                    .filter(|value| minutes.contains(*value))
                    .map(|minute| (hour, minute)),
            );
        }
        let timezone = timezone
            .parse()
            .map_err(|_| ProjectError::code("INVALID_ROUTINE_TIMEZONE"))?;
        let result = Self {
            timezone,
            local_times,
            days: Field::parse(day, 1, 31, &[])?,
            months: Field::parse(month, 1, 12, MONTHS)?,
            weekdays: Field::parse(weekday, 0, 7, WEEKDAYS)?,
        };
        if result.next_after_year_start().is_none() {
            return Err(invalid_cron());
        }
        Ok(result)
    }

    fn next_after_year_start(&self) -> Option<DateTime<Utc>> {
        self.find(Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).single()?, true)
    }

    fn matches_date(&self, date: NaiveDate) -> bool {
        if !self.months.contains(date.month()) {
            return false;
        }
        let weekday = date.weekday().num_days_from_sunday();
        let day = self.days.contains(date.day());
        let week = self.weekdays.contains(weekday) || weekday == 0 && self.weekdays.contains(7);
        if self.days.wildcard || self.weekdays.wildcard {
            day && week
        } else {
            day || week
        }
    }

    fn find(&self, threshold: DateTime<Utc>, next: bool) -> Option<DateTime<Utc>> {
        let mut day = threshold.with_timezone(&self.timezone).date_naive();
        for _ in 0..SEARCH_DAYS {
            if self.matches_date(day) {
                let candidates = self.local_times.iter().filter_map(|&(hour, minute)| {
                    let local = day.and_hms_opt(hour, minute, 0)?;
                    // A missing wall time contributes no slot. An ambiguous
                    // wall time is identified by its first UTC instant.
                    self.timezone
                        .from_local_datetime(&local)
                        .earliest()
                        .map(|time| time.with_timezone(&Utc))
                });
                let matched = if next {
                    candidates.filter(|time| *time > threshold).min()
                } else {
                    candidates.filter(|time| *time <= threshold).max()
                };
                if matched.is_some() {
                    return matched;
                }
            }
            day = if next {
                day.succ_opt()?
            } else {
                day.pred_opt()?
            };
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(timestamp: &str) -> DateTime<Utc> {
        timestamp.parse().unwrap()
    }

    #[test]
    fn skips_spring_gap_and_chooses_first_fall_overlap() {
        let cron = |expression: &str| {
            RoutineSchedule::compile(
                &RoutineTrigger::Cron {
                    expression: expression.into(),
                    timezone: "America/New_York".into(),
                },
                at("2026-01-01T00:00:00Z"),
            )
            .unwrap()
        };
        assert_eq!(
            cron("30 2 * * *").next_after(at("2026-03-08T00:00:00Z")),
            Some(at("2026-03-09T06:30:00Z"))
        );
        let fall = cron("30 1 * * *");
        assert_eq!(
            fall.next_after(at("2026-11-01T00:00:00Z")),
            Some(at("2026-11-01T05:30:00Z"))
        );
        assert_eq!(
            fall.next_after(at("2026-11-01T05:30:00Z")),
            Some(at("2026-11-02T06:30:00Z"))
        );
        assert_eq!(
            fall.latest_at_or_before(at("2026-11-01T06:10:00Z")),
            Some(at("2026-11-01T05:30:00Z"))
        );
    }

    #[test]
    fn long_downtime_selects_one_utc_interval_slot() {
        let anchor = at("2026-01-01T00:00:30Z");
        let schedule = RoutineSchedule::compile(
            &RoutineTrigger::IntervalSecs {
                seconds: 60,
                anchor_at: None,
            },
            anchor,
        )
        .unwrap();
        let now = at("2026-03-08T01:00:45Z");
        let due = schedule
            .due(anchor, now, RoutineMisfirePolicy::RunOnceCoalesced)
            .unwrap();
        assert_eq!(due.scheduled_for, at("2026-03-08T01:00:30Z"));
        assert_eq!(due.next_run_at, Some(at("2026-03-08T01:01:30Z")));
        assert!(due.coalesced && !due.skipped);
        assert!(
            schedule
                .due(anchor, now, RoutineMisfirePolicy::SkipToNext)
                .unwrap()
                .skipped
        );
        assert!(
            schedule
                .due(now, anchor, RoutineMisfirePolicy::SkipToNext)
                .is_none()
        );
    }
}
