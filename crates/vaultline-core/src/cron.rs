//! Schedule evaluation (Phase 5). The configuration carries two cron
//! strings — `application.schedule` (backup runs) and
//! `application.verification.schedule` (verification runs) — both
//! 5-field expressions (minute, hour, day-of-month, month, day-of-week).
//!
//! This module wraps the audited `cron` crate for validation and
//! next-occurrence computation, and translates expressions into systemd
//! `OnCalendar` values for the generated timer units. Six/seven-field
//! expressions (seconds, years) are rejected at this boundary: accepting a
//! shape we cannot schedule would be dishonest.
//!
//! `cron`'s `after()` is exclusive (it searches from the anchor plus one
//! second) — the due-ness rule "the next occurrence strictly after the
//! last run has arrived" is exactly what scheduling needs.
//!
//! Recorded finding (2026-09-07): cron 0.17's longhand parser accepts only
//! 6/7-field expressions (seconds first) — 5-field input is rejected
//! outright (the crate's own tests pin 4-field invalid, 6-field valid).
//! The user-facing contract stays 5-field; this module prepends the fixed
//! second (`0 `) before validation, which is exactly standard 5-field
//! semantics. The crate's `?` (Quartz "unspecified") on day fields maps to
//! `*` for OnCalendar translation.
//!
//! Day-of-week follows STANDARD cron numbering (0 or 7 = Sunday, 1 =
//! Monday … 6 = Saturday). The crate numbers weekdays Quartz-style
//! (1 = Sunday), so the field is expanded to explicit weekday names before
//! either evaluator sees it ([`expand_dow`]). Until 2.0.1 numbers were
//! passed through and `1-5` ran Sunday to Thursday.
//!
//! Time zone: every schedule is evaluated in UTC — `schedule run` compares
//! against `Utc::now()`, and the generated `OnCalendar=` carries an explicit
//! `UTC` suffix so systemd fires at the same instant whatever the host's
//! local zone is.

use chrono::{DateTime, Utc};
use cron::Schedule;
use std::str::FromStr;

/// Parse and validate a 5-field cron expression (minute hour day-of-month
/// month day-of-week). The audited `cron` crate evaluates the expression
/// with seconds fixed to 0.
///
/// One constraint narrows the accepted language, by evidence: when BOTH
/// day fields are restricted (e.g. `13` and `6`), the crate evaluates them
/// with AND semantics (verified empirically: `0 9 13 * 6` next fires on a
/// Friday-the-13th), while standard cron and systemd OnCalendar OR them.
/// The divergence would make `schedule run` and the generated timer fire
/// at different times for the same definition — so both-restricted day
/// fields are rejected with an explanation. One day field at a time, with
/// the other `*` (or `?`), covers the accepted language.
pub fn parse_schedule(expression: &str) -> Result<Schedule, String> {
    let parts: Vec<&str> = expression.split_whitespace().collect();
    if parts.len() != 5 {
        return Err(format!(
            "schedule \"{expression}\" has {} field(s); exactly 5 are accepted (minute hour day-of-month month day-of-week)",
            parts.len()
        ));
    }
    let restricted = |field: &str| field != "*" && field != "?";
    if restricted(parts[2]) && restricted(parts[4]) {
        return Err(format!(
            "schedule \"{expression}\" restricts both day-of-month and day-of-week — evaluation semantics differ between cron implementations (the engine ANDs them; systemd timers OR them), so the same definition could fire at different times. Restrict one day field and leave the other \"*\""
        ));
    }
    let dow = dow_names(parts[4]).map_err(|e| format!("invalid schedule \"{expression}\": {e}"))?;
    let normalized = format!(
        "0 {} {} {} {} {dow}",
        parts[0], parts[1], parts[2], parts[3]
    );
    Schedule::from_str(&normalized).map_err(|e| format!("invalid schedule \"{expression}\": {e}"))
}

/// The first occurrence strictly after `after`; `None` when the schedule
/// has none (an empty match set).
pub fn next_after(schedule: &Schedule, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    schedule.after(&after).next()
}

/// Whether a datetime matches the schedule, checked through the
/// occurrence iterator (the same code path `next_after` uses — one
/// evaluation rule everywhere). Both-restricted day fields never reach
/// this point (rejected at parse), so the AND/OR question does not arise.
pub fn includes(schedule: &Schedule, at: DateTime<Utc>) -> bool {
    next_after(schedule, at - chrono::Duration::seconds(1)) == Some(at)
}

/// Translate a 5-field cron expression into a systemd `OnCalendar=`
/// value. day-of-month and day-of-week keep cron's OR semantics (systemd
/// ORs weekday and date the same way). Supported tokens per field: `*`,
/// numbers, three-letter month/weekday names (case-insensitive), comma
/// lists, `a-b` ranges, and `/step` over `*` or a range. Anything else is
/// an error — a schedule that cannot be translated is reported, never
/// approximated.
pub fn to_on_calendar(expression: &str) -> Result<String, String> {
    // The cron crate is the validity authority; translation only reformats
    // what already parsed.
    parse_schedule(expression)?;
    let fields: Vec<&str> = expression.split_whitespace().collect();

    let minute = translate_number_field(fields[0], 0, 59, false)?;
    let hour = translate_number_field(fields[1], 0, 23, false)?;
    let dom = translate_number_field(fields[2], 1, 31, true)?;
    let month = translate_month_field(fields[3])?;
    let dow = dow_names(fields[4])?;

    // The date part carries month in every shape: a month constraint is
    // never dropped. (The both-restricted shape cannot reach this point —
    // parse_schedule rejects it.)
    let date = match (dom.as_str(), dow.as_str()) {
        ("*", "*") => format!("*-{month}-*"),
        ("*", d) => format!("{d} *-{month}-*"),
        (m, "*") => format!("*-{month}-{m}"),
        (m, d) => format!("{d} *-{month}-{m}"),
    };
    // Explicit zone: `schedule run` evaluates in UTC, and an unsuffixed
    // OnCalendar would follow the host's local zone instead.
    Ok(format!("{date} {hour}:{minute}:00 UTC"))
}

/// Translate one numeric cron field (minute/hour/day-of-month): numbers,
/// `*`, lists, ranges, and steps over `*` or a range.
fn translate_number_field(field: &str, min: u32, max: u32, pad: bool) -> Result<String, String> {
    let tokens: Vec<&str> = field.split(',').collect();
    let mut out: Vec<String> = Vec::new();
    for token in tokens {
        out.push(translate_numeric_token(token, min, max, pad)?);
    }
    Ok(out.join(","))
}

fn translate_numeric_token(token: &str, min: u32, max: u32, pad: bool) -> Result<String, String> {
    // Quartz `?` (unspecified) is semantically `*`; only day fields accept
    // it, and only on its own (the crate's validation already rejected any
    // other placement).
    if token == "?" {
        return Ok("*".to_string());
    }
    if token.contains('?') {
        return Err(format!(
            "cannot translate \"{token}\" to OnCalendar: \"?\" must stand alone"
        ));
    }
    let (base, step) = match token.split_once('/') {
        Some((base, step)) => (base, Some(step)),
        None => (token, None),
    };
    let fmt = |n: u32| {
        if pad {
            format!("{n:02}")
        } else {
            n.to_string()
        }
    };
    let rendered = if base == "*" {
        "*".to_string()
    } else if let Some((start, end)) = base.split_once('-') {
        let (start, end) = (
            parse_in_range(start, min, max, token)?,
            parse_in_range(end, min, max, token)?,
        );
        if start > end {
            return Err(format!(
                "cannot translate \"{token}\" to OnCalendar: range start exceeds end"
            ));
        }
        format!("{}..{}", fmt(start), fmt(end))
    } else {
        fmt(parse_in_range(base, min, max, token)?)
    };
    match step {
        None => Ok(rendered),
        Some(step) => {
            // OnCalendar steps apply to `*` or a range, never to a single
            // value — reject rather than emit an invalid unit.
            if base != "*" && !base.contains('-') {
                return Err(format!(
                    "cannot translate \"{token}\" to OnCalendar: steps apply to * or a range, not a single value"
                ));
            }
            let step: u32 = step
                .parse()
                .map_err(|_| format!("cannot translate \"{token}\" to OnCalendar: bad step"))?;
            if step == 0 || step > max - min + 1 {
                return Err(format!(
                    "cannot translate \"{token}\" to OnCalendar: step out of range"
                ));
            }
            Ok(format!("{rendered}/{step}"))
        }
    }
}

fn parse_in_range(text: &str, min: u32, max: u32, token: &str) -> Result<u32, String> {
    let n: u32 = text
        .parse()
        .map_err(|_| format!("cannot translate \"{token}\" to OnCalendar: not a number"))?;
    if !(min..=max).contains(&n) {
        return Err(format!(
            "cannot translate \"{token}\" to OnCalendar: out of range {min}..{max}"
        ));
    }
    Ok(n)
}

const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Translate the month field: numbers 1-12 or three-letter names.
fn translate_month_field(field: &str) -> Result<String, String> {
    let tokens: Vec<&str> = field.split(',').collect();
    let mut out: Vec<String> = Vec::new();
    for token in tokens {
        let (base, step) = match token.split_once('/') {
            Some((base, step)) => (base, Some(step)),
            None => (token, None),
        };
        let rendered = if base == "*" {
            "*".to_string()
        } else if let Some((start, end)) = base.split_once('-') {
            format!(
                "{}..{}",
                month_token(start, token)?,
                month_token(end, token)?
            )
        } else {
            month_token(base, token)?
        };
        match step {
            None => out.push(rendered),
            Some(step) => {
                if base != "*" && !base.contains('-') {
                    return Err(format!(
                        "cannot translate \"{token}\" to OnCalendar: steps apply to * or a range, not a single value"
                    ));
                }
                let step: u32 = step
                    .parse()
                    .map_err(|_| format!("cannot translate \"{token}\" to OnCalendar: bad step"))?;
                if step == 0 || step > 12 {
                    return Err(format!(
                        "cannot translate \"{token}\" to OnCalendar: step out of range"
                    ));
                }
                out.push(format!("{rendered}/{step}"));
            }
        }
    }
    Ok(out.join(","))
}

fn month_token(text: &str, token: &str) -> Result<String, String> {
    if let Ok(n) = text.parse::<u32>() {
        if (1..=12).contains(&n) {
            return Ok(format!("{n:02}"));
        }
        return Err(format!(
            "cannot translate \"{token}\" to OnCalendar: month out of range 1..12"
        ));
    }
    let lower = text.to_ascii_lowercase();
    for name in MONTH_NAMES {
        if name.to_ascii_lowercase() == lower {
            return Ok(name.to_string());
        }
    }
    Err(format!(
        "cannot translate \"{token}\" to OnCalendar: unknown month name"
    ))
}

const DOW_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Expand a STANDARD cron day-of-week field into the weekdays it selects
/// (0 = Sunday … 6 = Saturday). Standard numbering: 0-7 with both 0 and 7
/// Sunday, 1 Monday — so `1-5` is Monday to Friday. Names (`mon`, `Fri`),
/// lists, `a-b` ranges and `/step` over `*` or a range are accepted.
/// `None` means unrestricted (`*`, `?`, or every day listed).
///
/// Why expand (audit M1/M3): the `cron` crate numbers weekdays Quartz-style
/// (1 = Sunday), so passing numbers through made `1-5` run Sunday to
/// Thursday, and a weekday step became `Mon..Fri/2` for systemd. Both
/// evaluators now receive the same explicit weekday names.
pub fn expand_dow(field: &str) -> Result<Option<Vec<usize>>, String> {
    if field == "*" || field == "?" {
        return Ok(None);
    }
    let day = |text: &str| -> Result<usize, String> {
        if let Ok(n) = text.parse::<usize>() {
            return if n <= 7 {
                Ok(n)
            } else {
                Err(format!(
                    "day-of-week \"{field}\": {n} is out of range 0-7 (0 and 7 are Sunday)"
                ))
            };
        }
        DOW_NAMES
            .iter()
            .position(|name| name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("day-of-week \"{field}\": unknown weekday \"{text}\""))
    };
    let mut days = [false; 7];
    for token in field.split(',') {
        let (base, step) = match token.split_once('/') {
            Some((base, step)) => {
                let step: usize = step
                    .parse()
                    .ok()
                    .filter(|s| (1..=7).contains(s))
                    .ok_or_else(|| format!("day-of-week \"{field}\": bad step in \"{token}\""))?;
                (base, step)
            }
            None => (token, 1),
        };
        let (from, to) = if base == "*" {
            (0, 6)
        } else if let Some((a, b)) = base.split_once('-') {
            let (a, b) = (day(a)?, day(b)?);
            if a > b {
                return Err(format!(
                    "day-of-week \"{field}\": range \"{base}\" runs backwards"
                ));
            }
            (a, b)
        } else {
            if step != 1 {
                return Err(format!(
                    "day-of-week \"{field}\": a step applies to * or a range, not a single day"
                ));
            }
            let d = day(base)?;
            (d, d)
        };
        for d in (from..=to).step_by(step) {
            days[d % 7] = true; // 7 is Sunday too
        }
    }
    let selected: Vec<usize> = (0..7).filter(|&d| days[d]).collect();
    Ok((selected.len() < 7).then_some(selected))
}

/// The day-of-week field rendered as explicit weekday names (`*` when
/// unrestricted) — the one form both evaluators read the same way.
fn dow_names(field: &str) -> Result<String, String> {
    Ok(match expand_dow(field)? {
        None => "*".to_string(),
        Some(days) => days
            .iter()
            .map(|&d| DOW_NAMES[d])
            .collect::<Vec<_>>()
            .join(","),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).expect("rfc3339").to_utc()
    }

    #[test]
    fn five_field_expressions_parse() {
        for expr in [
            "0 3 * * *",
            "*/15 * * * *",
            "0 9 * * mon-fri",
            "0 0 1,15 * *",
            "30 2 * 12 sun",
        ] {
            parse_schedule(expr).unwrap_or_else(|e| panic!("{expr}: {e}"));
        }
    }

    #[test]
    fn wrong_field_count_is_rejected() {
        assert!(parse_schedule("0 3 * *").is_err());
        assert!(parse_schedule("0 0 3 * * *").is_err());
        assert!(parse_schedule("* * * * * * *").is_err());
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(parse_schedule("sixty 3 * * *").is_err());
        assert!(parse_schedule("").is_err());
    }

    #[test]
    fn next_after_is_exclusive_and_returns_the_next_occurrence() {
        // "0 3 * * *" — daily at 03:00 UTC.
        let schedule = parse_schedule("0 3 * * *").expect("parse");
        // At exactly 03:00 the next occurrence is tomorrow (exclusive).
        let next = next_after(&schedule, at("2026-09-07T03:00:00Z")).expect("next");
        assert_eq!(next, at("2026-09-08T03:00:00Z"));
        // One second before 03:00 the next occurrence is today.
        let next = next_after(&schedule, at("2026-09-07T02:59:59Z")).expect("next");
        assert_eq!(next, at("2026-09-07T03:00:00Z"));
    }

    #[test]
    fn both_restricted_day_fields_are_rejected() {
        let err = parse_schedule("0 9 13 * 6").expect_err("both restricted");
        assert!(err.contains("both day-of-month and day-of-week"), "{err}");
        // Lists/ranges count as restricted too.
        assert!(parse_schedule("0 9 1-15 * 6").is_err());
        // One field restricted, the other * — accepted.
        assert!(parse_schedule("0 9 13 * *").is_ok());
        assert!(parse_schedule("0 9 * * 6").is_ok());
        // ? (unspecified) is not a restriction.
        assert!(parse_schedule("0 9 13 * ?").is_ok());
    }

    #[test]
    fn dom_and_dow_evaluate_independently() {
        // dom-restricted: fires on the 13th regardless of weekday.
        let dom = parse_schedule("0 9 13 * *").expect("parse");
        assert!(includes(&dom, at("2026-09-13T09:00:00Z")), "the 13th");
        assert!(!includes(&dom, at("2026-09-12T09:00:00Z")), "not the 13th");
        // dow-restricted, standard numbering: 5 is Friday.
        let dow = parse_schedule("0 9 * * 5").expect("parse");
        assert!(includes(&dow, at("2026-09-11T09:00:00Z")), "Friday 11th");
        assert!(!includes(&dow, at("2026-09-12T09:00:00Z")), "Saturday 12th");
    }

    #[test]
    fn on_calendar_translations() {
        assert_eq!(to_on_calendar("0 3 * * *").expect("t"), "*-*-* 3:0:00 UTC");
        assert_eq!(
            to_on_calendar("15 2 * * *").expect("t"),
            "*-*-* 2:15:00 UTC"
        );
        assert_eq!(
            to_on_calendar("0 9 * * 1-5").expect("t"),
            "Mon,Tue,Wed,Thu,Fri *-*-* 9:0:00 UTC"
        );
        assert_eq!(
            to_on_calendar("0 0 1,15 * *").expect("t"),
            "*-*-01,15 0:0:00 UTC"
        );
        assert_eq!(
            to_on_calendar("0 9 13 * *").expect("t"),
            "*-*-13 9:0:00 UTC"
        );
        assert_eq!(
            to_on_calendar("*/15 * * * *").expect("t"),
            "*-*-* *:*/15:00 UTC"
        );
        assert_eq!(
            to_on_calendar("30 2 * 12 sun").expect("t"),
            "Sun *-12-* 2:30:00 UTC"
        );
        assert_eq!(
            to_on_calendar("0 0 * jan-jun *").expect("t"),
            "*-Jan..Jun-* 0:0:00 UTC"
        );
    }

    #[test]
    fn on_calendar_rejects_untranslatable_shapes() {
        // A step over a single value is not expressible in OnCalendar.
        assert!(to_on_calendar("0 3 1,15/2 * *").is_err());
        assert!(to_on_calendar("0 3 * * 5/2").is_err());
    }

    #[test]
    fn on_calendar_range_steps_translate() {
        // A weekday step expands to the days it selects (systemd's
        // `Mon..Fri/2` is not a valid weekday spec).
        assert_eq!(
            to_on_calendar("0 3 * * 1-5/2").expect("t"),
            "Mon,Wed,Fri *-*-* 3:0:00 UTC"
        );
    }

    #[test]
    fn weekdays_use_standard_cron_numbering() {
        // Regression (audit M1): `1-5` ran Sunday to Thursday.
        let weekdays = parse_schedule("0 9 * * 1-5").expect("parse");
        // 2026-09-06 is a Sunday; 07..11 Monday..Friday; 12 Saturday.
        assert!(!includes(&weekdays, at("2026-09-06T09:00:00Z")), "Sunday");
        for day in 7..=11 {
            let t = at(&format!("2026-09-{day:02}T09:00:00Z"));
            assert!(includes(&weekdays, t), "weekday {day}");
        }
        assert!(!includes(&weekdays, at("2026-09-12T09:00:00Z")), "Saturday");
        // 0 and 7 are both Sunday; 6 is Saturday.
        for sunday in ["0", "7", "sun", "SUN"] {
            let s = parse_schedule(&format!("0 3 * * {sunday}")).expect(sunday);
            assert!(includes(&s, at("2026-09-06T03:00:00Z")), "{sunday}");
            assert!(!includes(&s, at("2026-09-07T03:00:00Z")), "{sunday}");
            assert_eq!(
                to_on_calendar(&format!("0 3 * * {sunday}")).expect("t"),
                "Sun *-*-* 3:0:00 UTC"
            );
        }
        assert_eq!(
            to_on_calendar("0 3 * * 6").expect("t"),
            "Sat *-*-* 3:0:00 UTC"
        );
        // A range ending on 7 wraps to Sunday; every day listed is `*`.
        assert_eq!(
            to_on_calendar("0 3 * * 5-7").expect("t"),
            "Sun,Fri,Sat *-*-* 3:0:00 UTC"
        );
        assert_eq!(
            to_on_calendar("0 3 * * 0-6").expect("t"),
            "*-*-* 3:0:00 UTC"
        );
        assert_eq!(
            to_on_calendar("0 3 * * */2").expect("t"),
            "Sun,Tue,Thu,Sat *-*-* 3:0:00 UTC"
        );
        // Out of range, backwards, and step-over-a-single-day are errors.
        assert!(parse_schedule("0 3 * * 8").is_err());
        assert!(parse_schedule("0 3 * * 5-1").is_err());
        assert!(parse_schedule("0 3 * * 5/2").is_err());
        assert!(parse_schedule("0 3 * * funday").is_err());
    }

    #[test]
    fn evaluation_is_utc_on_both_sides_of_midnight() {
        // 23:30 on Friday UTC is still Friday, whatever the host zone.
        let friday_late = parse_schedule("30 23 * * 5").expect("parse");
        assert!(includes(&friday_late, at("2026-09-11T23:30:00Z")));
        // 23:30 Friday at UTC-2 is 01:30 Saturday UTC — not a match.
        assert!(!includes(&friday_late, at("2026-09-11T23:30:00-02:00")));
        let next = next_after(&friday_late, at("2026-09-11T23:30:00Z")).expect("next");
        assert_eq!(next, at("2026-09-18T23:30:00Z"));
        assert!(to_on_calendar("30 23 * * 5").expect("t").ends_with(" UTC"));
    }
}
