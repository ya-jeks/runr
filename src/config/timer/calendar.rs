use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarSpec {
    /// Allowed weekdays (empty = any)
    pub weekdays: Option<Vec<Weekday>>, // if Some, match any of listed
    /// Allowed day-of-month range inclusive (None = any)
    pub day_range: Option<(u32, u32)>,
    /// Desired hour (None = any)
    pub hour: Option<u32>,
    /// Desired minute (None = any)
    pub minute: Option<u32>,
    /// Minutes interval: if Some(3), triggers at 0, 3, 6, ... minutes of the hour
    pub minute_interval: Option<u32>,
    /// Desired second
    pub second: u32,
    /// Seconds interval: if Some(15), triggers at 0, 15, 30, 45 seconds of the minute
    pub second_interval: Option<u32>,
    /// Allowed months (empty = any)
    pub months: Option<Vec<u32>>,
    /// Cron-subset: every minute ("* * * * *"). When true, other fields are ignored in next_after.
    pub cron_every_minute: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    fn from_str(s: &str) -> Option<Self> {
        match s {
            "Mon" | "mon" => Some(Weekday::Mon),
            "Tue" | "tue" => Some(Weekday::Tue),
            "Wed" | "wed" => Some(Weekday::Wed),
            "Thu" | "thu" => Some(Weekday::Thu),
            "Fri" | "fri" => Some(Weekday::Fri),
            "Sat" | "sat" => Some(Weekday::Sat),
            "Sun" | "sun" => Some(Weekday::Sun),
            _ => None,
        }
    }

    /// The days from `a` to `b`, inclusive. The range may wrap around the end of
    /// the week: `Fri..Mon` is Fri, Sat, Sun, Mon.
    fn all_between(a: Weekday, b: Weekday) -> Vec<Weekday> {
        use Weekday::*;
        let order = [Mon, Tue, Wed, Thu, Fri, Sat, Sun];
        let mut current = order.iter().position(|w| *w == a).unwrap();
        let last = order.iter().position(|w| *w == b).unwrap();
        let mut days = Vec::new();
        loop {
            days.push(order[current]);
            if current == last {
                return days;
            }
            current = (current + 1) % order.len();
        }
    }
}

pub(crate) fn parse_on_calendar(value: &str) -> Result<CalendarSpec, ()> {
    // Tokens separated by whitespace. Expected variants:
    // 1) "Mon..Fri 22:30"
    // 2) "Sat,Sun 20:00"
    // 3) "*-*-* 4:00:00"
    // 4) "Mon,Tue *-*-01..04 12:00:00"
    // 5) "Sat *-*-1..7 18:00:00"
    let tokens: Vec<&str> = value.split_whitespace().collect();

    // Accept cron-like minimal subset: "* * * * *" → every minute
    if tokens.len() == 5 && tokens.iter().all(|t| *t == "*") {
        return Ok(CalendarSpec {
            weekdays: None,
            day_range: None,
            hour: Some(0),
            minute: Some(0),
            minute_interval: None,
            second: 0,
            second_interval: None,
            months: None,
            cron_every_minute: true,
        });
    }

    // Handle special definitions
    match value.to_lowercase().as_str() {
        "minutely" => {
            return Ok(CalendarSpec {
                weekdays: None,
                day_range: None,
                hour: None,
                minute: None,
                minute_interval: Some(1),
                second: 0,
                second_interval: None,
                months: None,
                cron_every_minute: false,
            });
        }
        "hourly" => {
            return Ok(CalendarSpec {
                weekdays: None,
                day_range: None,
                hour: None,
                minute: Some(0),
                minute_interval: None,
                second: 0,
                second_interval: None,
                months: None,
                cron_every_minute: false,
            });
        }
        "daily" => {
            return Ok(CalendarSpec {
                weekdays: None,
                day_range: None,
                hour: Some(0),
                minute: Some(0),
                minute_interval: None,
                second: 0,
                second_interval: None,
                months: None,
                cron_every_minute: false,
            });
        }
        "weekly" => {
            return Ok(CalendarSpec {
                weekdays: Some(vec![Weekday::Mon]),
                day_range: None,
                hour: Some(0),
                minute: Some(0),
                minute_interval: None,
                second: 0,
                second_interval: None,
                months: None,
                cron_every_minute: false,
            });
        }
        "monthly" => {
            return Ok(CalendarSpec {
                weekdays: None,
                day_range: Some((1, 1)),
                hour: Some(0),
                minute: Some(0),
                minute_interval: None,
                second: 0,
                second_interval: None,
                months: None,
                cron_every_minute: false,
            });
        }
        "quarterly" => {
            return Ok(CalendarSpec {
                weekdays: None,
                day_range: Some((1, 1)),
                hour: Some(0),
                minute: Some(0),
                minute_interval: None,
                second: 0,
                second_interval: None,
                months: Some(vec![1, 4, 7, 10]),
                cron_every_minute: false,
            });
        }
        "semiannually" => {
            return Ok(CalendarSpec {
                weekdays: None,
                day_range: Some((1, 1)),
                hour: Some(0),
                minute: Some(0),
                minute_interval: None,
                second: 0,
                second_interval: None,
                months: Some(vec![1, 7]),
                cron_every_minute: false,
            });
        }
        "yearly" | "annually" => {
            return Ok(CalendarSpec {
                weekdays: None,
                day_range: Some((1, 1)),
                hour: Some(0),
                minute: Some(0),
                minute_interval: None,
                second: 0,
                second_interval: None,
                months: Some(vec![1]),
                cron_every_minute: false,
            });
        }
        _ => {}
    }

    let (weekday_part, date_part, time_part) = match tokens.as_slice() {
        // weekday + time
        [a, b] if b.contains(':') && !a.contains('-') => (Some(*a), None, *b),
        // date + time
        [a, b] if b.contains(':') && a.contains('-') => (None, Some(*a), *b),
        // weekday + date + time
        [a, b, c] if c.contains(':') => (Some(*a), Some(*b), *c),
        // only time (fallback)
        [a] if a.contains(':') => (None, None, *a),
        _ => return Err(()),
    };

    let weekdays = weekday_part.map(parse_weekday_selector).transpose()?;
    let date_sel = match date_part {
        None => DateSelector {
            months: None,
            day_range: None,
            year_wildcard: true,
        },
        Some(dp) => parse_date_selector(dp)?,
    };
    if !date_sel.year_wildcard {
        return Err(());
    }
    let (months, day_range) = (date_sel.months, date_sel.day_range);

    let mut t_str = time_part.to_string();
    let mut minute_interval = None;
    let mut second_interval = None;

    if let Some((base, interval)) = t_str.split_once('/') {
        let interval_val: u32 = interval.parse().map_err(|_| ())?;
        // In systemd, if it's HH:MM/I, it's minute interval. If HH:MM:SS/I, it's second interval.
        let colons = base.chars().filter(|c| *c == ':').count();
        if colons == 1 {
            minute_interval = Some(interval_val);
        } else {
            second_interval = Some(interval_val);
        }
        t_str = base.to_string();
    }

    let (hour, minute, second) = parse_time_with_stars(&t_str).map_err(|_| ())?;

    Ok(CalendarSpec {
        weekdays,
        day_range,
        hour,
        minute,
        minute_interval,
        second,
        second_interval,
        months,
        cron_every_minute: false,
    })
}

fn parse_time_with_stars(s: &str) -> Result<(Option<u32>, Option<u32>, u32), ()> {
    let mut it = s.split(':');
    let h_str = it.next().ok_or(())?.trim();
    let m_str = it.next().ok_or(())?.trim();
    let s_str = it.next().unwrap_or("0").trim();

    let hour = if h_str == "*" {
        None
    } else {
        let v: u32 = h_str.parse().map_err(|_| ())?;
        if v >= 24 {
            return Err(());
        }
        Some(v)
    };

    let minute = if m_str == "*" {
        None
    } else {
        let v: u32 = m_str.parse().map_err(|_| ())?;
        if v >= 60 {
            return Err(());
        }
        Some(v)
    };

    let second = s_str.parse().map_err(|_| ())?;
    if second >= 60 {
        return Err(());
    }

    Ok((hour, minute, second))
}

/// Parsed date selector components from calendar spec.
struct DateSelector {
    months: Option<Vec<u32>>,
    day_range: Option<(u32, u32)>,
    year_wildcard: bool,
}

fn parse_weekday_selector(s: &str) -> Result<Vec<Weekday>, ()> {
    if let Some((a, b)) = s.split_once("..") {
        let a = Weekday::from_str(a).ok_or(())?;
        let b = Weekday::from_str(b).ok_or(())?;
        return Ok(Weekday::all_between(a, b));
    }
    let mut out = Vec::new();
    for item in s.split(',') {
        let w = Weekday::from_str(item.trim()).ok_or(())?;
        out.push(w);
    }
    if out.is_empty() {
        return Err(());
    }
    Ok(out)
}

fn parse_date_selector(s: &str) -> Result<DateSelector, ()> {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3 {
        return Err(());
    }
    let (y, m, d) = (parts[0].trim(), parts[1].trim(), parts[2].trim());
    let year_wildcard = y == "*";
    let months = if m == "*" {
        None
    } else if let Some((a, b)) = m.split_once("..") {
        let a: u32 = a.trim().parse().map_err(|_| ())?;
        let b: u32 = b.trim().parse().map_err(|_| ())?;
        if a == 0 || b == 0 || a > 12 || b > 12 || a > b {
            return Err(());
        }
        Some((a..=b).collect())
    } else {
        let mut out = Vec::new();
        for item in m.split(',') {
            let v: u32 = item
                .trim()
                .trim_start_matches('0')
                .parse()
                .map_err(|_| ())?;
            if v == 0 || v > 12 {
                return Err(());
            }
            out.push(v);
        }
        if out.is_empty() {
            return Err(());
        }
        Some(out)
    };

    let day_range = if d == "*" {
        None
    } else if let Some((a, b)) = d.split_once("..") {
        let a: u32 = a.trim().parse().map_err(|_| ())?;
        let b: u32 = b.trim().parse().map_err(|_| ())?;
        if a == 0 || b == 0 || a > 31 || b > 31 || a > b {
            return Err(());
        }
        Some((a, b))
    } else {
        // single day like "01" or "7"
        let v: u32 = d.trim().trim_start_matches('0').parse().map_err(|_| ())?;
        if v == 0 || v > 31 {
            return Err(());
        }
        Some((v, v))
    };
    Ok(DateSelector {
        months,
        day_range,
        year_wildcard,
    })
}

impl CalendarSpec {
    pub fn next_after(&self, from: DateTime<Utc>) -> Option<DateTime<Utc>> {
        // Special case: cron every minute
        if self.cron_every_minute {
            // Round down to minute, then add one minute strictly greater than from
            let base = Utc
                .with_ymd_and_hms(
                    from.year(),
                    from.month(),
                    from.day(),
                    from.hour(),
                    from.minute(),
                    0,
                )
                .latest()?;
            let mut dt = base + chrono::Duration::minutes(1);
            if dt <= from {
                dt += chrono::Duration::minutes(1);
            }
            return Some(dt);
        }

        let mut current = from + chrono::Duration::seconds(1);
        // Limit search (e.g., 5 years)
        let limit = from + chrono::Duration::days(366 * 5);

        while current <= limit {
            if !self.matches_date_and_weekday(current.date_naive()) {
                // Not a day of this schedule: go straight to the next day instead
                // of stepping through this one second by second (a weekly timer
                // used to walk through six days for every calculation).
                let next_midnight = current.date_naive().succ_opt()?.and_hms_opt(0, 0, 0)?;
                current = Utc.from_utc_datetime(&next_midnight);
                continue;
            }

            let h_ok = self.hour.is_none_or(|h| h == current.hour());

            let m = current.minute();
            let m_ok = if let Some(interval) = self.minute_interval {
                let base_m = self.minute.unwrap_or(0);
                m >= base_m && (m - base_m).is_multiple_of(interval)
            } else {
                self.minute.is_none_or(|tm| tm == m)
            };

            if h_ok && m_ok {
                let s = current.second();
                let base_s = self.second;
                let s_ok = if let Some(interval) = self.second_interval {
                    s >= base_s && (s - base_s).is_multiple_of(interval)
                } else {
                    s == base_s
                };

                if s_ok {
                    return Some(current);
                }
            }

            // Optimization: skip to next minute if possible
            if self.second_interval.is_none() && current.second() > self.second {
                // If we have a specific second and we already passed it,
                // jump to next minute, second 0 (or self.second)
                let next_min = (current + chrono::Duration::minutes(1))
                    .with_second(self.second)
                    .and_then(|t| t.with_nanosecond(0));
                if let Some(nm) = next_min
                    && nm > current
                {
                    current = nm;
                    continue;
                }
            }

            // Optimization: skip to next hour if possible
            if self.minute_interval.is_none()
                && let Some(target_m) = self.minute
                && current.minute() > target_m
            {
                let next_h = (current + chrono::Duration::hours(1))
                    .with_minute(target_m)
                    .and_then(|t| t.with_second(self.second))
                    .and_then(|t| t.with_nanosecond(0));
                if let Some(nh) = next_h
                    && nh > current
                {
                    current = nh;
                    continue;
                }
            }

            // Optimization: skip to next day if possible
            if let Some(target_h) = self.hour
                && current.hour() > target_h
            {
                let next_d = (current + chrono::Duration::days(1))
                    .with_hour(target_h)
                    .and_then(|t| t.with_minute(self.minute.unwrap_or(0)))
                    .and_then(|t| t.with_second(self.second))
                    .and_then(|t| t.with_nanosecond(0));
                if let Some(nd) = next_d
                    && nd > current
                {
                    current = nd;
                    continue;
                }
            }

            current += chrono::Duration::seconds(1);
        }
        None
    }

    fn matches_date_and_weekday(&self, date: chrono::NaiveDate) -> bool {
        let wd_matches = match &self.weekdays {
            None => true,
            Some(list) => {
                let wd = match date.weekday().num_days_from_monday() {
                    0 => Weekday::Mon,
                    1 => Weekday::Tue,
                    2 => Weekday::Wed,
                    3 => Weekday::Thu,
                    4 => Weekday::Fri,
                    5 => Weekday::Sat,
                    _ => Weekday::Sun,
                };
                list.contains(&wd)
            }
        };
        let day_ok = match self.day_range {
            None => true,
            Some((a, b)) => {
                let d = date.day();
                d >= a && d <= b
            }
        };
        let month_ok = match &self.months {
            None => true,
            Some(m_list) => m_list.contains(&date.month()),
        };
        wd_matches && day_ok && month_ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn should_parse_documented_keywords() {
        // Every keyword listed in the README must be accepted.
        for keyword in [
            "hourly",
            "daily",
            "weekly",
            "monthly",
            "yearly",
            "minutely",
            "quarterly",
            "semiannually",
            "annually",
        ] {
            assert!(
                parse_on_calendar(keyword).is_ok(),
                "OnCalendar={keyword} must parse"
            );
        }
    }

    #[test]
    fn daily_should_fire_at_midnight_every_day() {
        let spec = parse_on_calendar("daily").unwrap();
        let from = Utc.with_ymd_and_hms(2026, 12, 9, 7, 30, 0).unwrap();
        let next = spec.next_after(from).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0).unwrap());
        let next = spec.next_after(next).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0).unwrap());
    }

    fn weekday_range(selector: &str) -> Vec<Weekday> {
        parse_on_calendar(&format!("{selector} 12:00"))
            .unwrap_or_else(|()| panic!("{selector} must parse"))
            .weekdays
            .expect("a weekday selector must give weekdays")
    }

    #[test]
    fn weekday_range_should_wrap_around_the_end_of_the_week() {
        // It used to be read as the range in the other direction (Mon..Fri).
        assert_eq!(
            weekday_range("Fri..Mon"),
            vec![Weekday::Fri, Weekday::Sat, Weekday::Sun, Weekday::Mon]
        );
        assert_eq!(weekday_range("Sat..Sun"), vec![Weekday::Sat, Weekday::Sun]);
        assert_eq!(weekday_range("Sun..Mon"), vec![Weekday::Sun, Weekday::Mon]);
    }

    #[test]
    fn weekday_range_should_stay_as_it_is_when_it_does_not_wrap() {
        assert_eq!(
            weekday_range("Mon..Fri"),
            vec![
                Weekday::Mon,
                Weekday::Tue,
                Weekday::Wed,
                Weekday::Thu,
                Weekday::Fri
            ]
        );
        assert_eq!(weekday_range("Thu..Thu"), vec![Weekday::Thu]);
    }

    #[test]
    fn wrapping_weekday_range_should_only_fire_on_its_days() {
        // 2026-12-09 is a Wednesday, 2026-12-11 a Friday, 2026-12-14 a Monday.
        let spec = parse_on_calendar("Fri..Mon 22:30").unwrap();
        let from = Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap();
        let mut next = spec.next_after(from).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 12, 11, 22, 30, 0).unwrap());
        for expected in [(12, 12), (12, 13), (12, 14), (12, 18)] {
            next = spec.next_after(next).unwrap();
            assert_eq!(
                (next.month(), next.day()),
                expected,
                "Fri..Mon must not fire on Tuesday to Thursday"
            );
        }
    }
}
