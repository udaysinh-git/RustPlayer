//! Date. The local time zone is always treated as UTC.

use std::time::{SystemTime, UNIX_EPOCH};

use super::{arg, number_arg};
use crate::value::Value;
use crate::vm::{Native, Res, Vm};

const DAY: f64 = 86_400_000.0;
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Year, month, day of month, hours, minutes, seconds, milliseconds.
type Parts = [f64; 7];

fn split(time: f64) -> Parts {
    let days = (time / DAY).floor();
    let rest = time - days * DAY;
    // Civil calendar from a day count, by Howard Hinnant's method.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 2 } else { shifted - 10 };
    let year = year_of_era + era * 400 + i64::from(month <= 1);
    [
        year as f64,
        month as f64,
        day as f64,
        (rest / 3_600_000.0).floor(),
        (rest / 60_000.0).floor() % 60.0,
        (rest / 1000.0).floor() % 60.0,
        rest % 1000.0,
    ]
}

fn build(parts: Parts) -> f64 {
    if parts.iter().any(|p| !p.is_finite() || p.abs() > 1e15) {
        return f64::NAN;
    }
    let parts = parts.map(f64::trunc);
    let year = parts[0] + (parts[1] / 12.0).floor();
    let month = parts[1].rem_euclid(12.0) as i64;
    let y = year as i64 - i64::from(month <= 1);
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let shifted = (month + 10) % 12;
    let day_of_era =
        year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + (153 * shifted + 2) / 5;
    let days = (era * 146_097 + day_of_era - 719_468) as f64 + parts[2] - 1.0;
    clip(days * DAY + parts[3] * 3_600_000.0 + parts[4] * 60_000.0 + parts[5] * 1000.0 + parts[6])
}

fn clip(time: f64) -> f64 {
    if time.abs() <= 8.64e15 { time.trunc() + 0.0 } else { f64::NAN }
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

fn own(vm: &Vm, this: &Value) -> f64 {
    match this.object().map(|o| &vm.get(o).native) {
        Some(Native::Date(time)) => *time,
        _ => f64::NAN,
    }
}

fn set_own(vm: &mut Vm, this: &Value, time: f64) -> Value {
    if let Value::Object(o) = this
        && let Native::Date(old) = &mut vm.get_mut(*o).native
    {
        *old = time;
    }
    Value::Number(time)
}

pub fn register(vm: &mut Vm) {
    vm.define("", "Date", "Object")
        .dynamic()
        .alloc(|| Native::Date(f64::NAN))
        .init(init)
        .call(|_, _, _| Ok(text(now(), true, true).into()))
        .static_method("UTC", |vm, _, args| {
            let parts = read_parts(vm, args)?;
            Ok(build(parts).into())
        })
        .static_method("parse", |vm, _, args| {
            let source = vm.to_str(&arg(args, 0))?;
            Ok(parse(&source).into())
        })
        .method("getTime", |vm, this, _| Ok(own(vm, this).into()))
        .method("valueOf", |vm, this, _| Ok(own(vm, this).into()))
        .method("setTime", |vm, this, args| {
            let time = clip(number_arg(vm, args, 0, f64::NAN)?);
            Ok(set_own(vm, this, time))
        })
        .method("getTimezoneOffset", |_, _, _| Ok(Value::Number(0.0)))
        .getter("timezoneOffset", |_, _, _| Ok(Value::Number(0.0)))
        .accessor("time", |vm, this, _| Ok(own(vm, this).into()), |vm, this, args| {
            let time = clip(number_arg(vm, args, 0, f64::NAN)?);
            Ok(set_own(vm, this, time))
        })
        .method("getFullYear", get::<0>)
        .method("getMonth", get::<1>)
        .method("getDate", get::<2>)
        .method("getHours", get::<3>)
        .method("getMinutes", get::<4>)
        .method("getSeconds", get::<5>)
        .method("getMilliseconds", get::<6>)
        .method("getDay", get::<7>)
        .method("getUTCFullYear", get::<0>)
        .method("getUTCMonth", get::<1>)
        .method("getUTCDate", get::<2>)
        .method("getUTCHours", get::<3>)
        .method("getUTCMinutes", get::<4>)
        .method("getUTCSeconds", get::<5>)
        .method("getUTCMilliseconds", get::<6>)
        .method("getUTCDay", get::<7>)
        .method("setFullYear", set::<0>)
        .method("setMonth", set::<1>)
        .method("setDate", set::<2>)
        .method("setHours", set::<3>)
        .method("setMinutes", set::<4>)
        .method("setSeconds", set::<5>)
        .method("setMilliseconds", set::<6>)
        .method("setUTCFullYear", set::<0>)
        .method("setUTCMonth", set::<1>)
        .method("setUTCDate", set::<2>)
        .method("setUTCHours", set::<3>)
        .method("setUTCMinutes", set::<4>)
        .method("setUTCSeconds", set::<5>)
        .method("setUTCMilliseconds", set::<6>)
        .accessor("fullYear", get::<0>, set::<0>)
        .accessor("month", get::<1>, set::<1>)
        .accessor("date", get::<2>, set::<2>)
        .accessor("hours", get::<3>, set::<3>)
        .accessor("minutes", get::<4>, set::<4>)
        .accessor("seconds", get::<5>, set::<5>)
        .accessor("milliseconds", get::<6>, set::<6>)
        .getter("day", get::<7>)
        .accessor("fullYearUTC", get::<0>, set::<0>)
        .accessor("monthUTC", get::<1>, set::<1>)
        .accessor("dateUTC", get::<2>, set::<2>)
        .accessor("hoursUTC", get::<3>, set::<3>)
        .accessor("minutesUTC", get::<4>, set::<4>)
        .accessor("secondsUTC", get::<5>, set::<5>)
        .accessor("millisecondsUTC", get::<6>, set::<6>)
        .getter("dayUTC", get::<7>)
        .method("toString", |vm, this, _| Ok(text(own(vm, this), true, true).into()))
        .method("toDateString", |vm, this, _| Ok(text(own(vm, this), true, false).into()))
        .method("toTimeString", |vm, this, _| Ok(text(own(vm, this), false, true).into()))
        .method("toUTCString", utc_text)
        .method("toLocaleString", |vm, this, _| {
            let time = own(vm, this);
            if time.is_nan() {
                return Ok(Value::str("Invalid Date"));
            }
            let p = split(time);
            Ok(format!("{} {} {}", day_text(time), p[0], clock_text(&p)).into())
        })
        .method("toLocaleDateString", |vm, this, _| {
            let time = own(vm, this);
            if time.is_nan() {
                return Ok(Value::str("Invalid Date"));
            }
            Ok(format!("{} {}", day_text(time), split(time)[0]).into())
        })
        .method("toLocaleTimeString", |vm, this, _| {
            let time = own(vm, this);
            Ok(if time.is_nan() { "Invalid Date".into() } else { clock_text(&split(time)) }.into())
        })
        .build();
}

fn read_parts(vm: &mut Vm, args: &[Value]) -> Res<Parts> {
    let mut parts = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (part, value) in parts.iter_mut().zip(args) {
        *part = vm.to_number(value)?;
    }
    if (0.0..100.0).contains(&parts[0]) {
        parts[0] = parts[0].trunc() + 1900.0;
    }
    Ok(parts)
}

fn init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let time = match args {
        [] => now(),
        [Value::Str(source)] => parse(source),
        [value] => clip(vm.to_number(value)?),
        _ => build(read_parts(vm, args)?),
    };
    set_own(vm, this, time);
    Ok(Value::Undefined)
}

fn weekday(time: f64) -> f64 {
    ((time / DAY).floor() + 4.0).rem_euclid(7.0)
}

fn get<const PART: usize>(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let time = own(vm, this);
    if time.is_nan() {
        return Ok(time.into());
    }
    Ok(if PART == 7 { weekday(time) } else { split(time)[PART] }.into())
}

fn set<const PART: usize>(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let time = own(vm, this);
    let mut parts = split(if time.is_nan() { 0.0 } else { time });
    if time.is_nan() && PART != 0 {
        return Ok(time.into());
    }
    if args.is_empty() {
        return Ok(set_own(vm, this, f64::NAN));
    }
    // Years also accept month and day, hours also minutes and so on.
    let last = if PART < 3 { 3 } else { 7 };
    for (index, value) in args.iter().enumerate().take(last - PART) {
        parts[PART + index] = vm.to_number(value)?;
    }
    Ok(set_own(vm, this, build(parts)))
}

fn day_text(time: f64) -> String {
    let p = split(time);
    format!("{} {} {}", DAYS[weekday(time) as usize], MONTHS[p[1] as usize], p[2])
}

fn clock_text(p: &Parts) -> String {
    let hour = if p[3] % 12.0 == 0.0 { 12.0 } else { p[3] % 12.0 };
    let half = if p[3] < 12.0 { "AM" } else { "PM" };
    format!("{hour:02}:{:02}:{:02} {half}", p[4], p[5])
}

fn text(time: f64, date: bool, clock: bool) -> String {
    if time.is_nan() {
        return "Invalid Date".into();
    }
    let p = split(time);
    let clock_text = format!("{:02}:{:02}:{:02} GMT+0000", p[3], p[4], p[5]);
    match (date, clock) {
        (true, true) => format!("{} {clock_text} {}", day_text(time), p[0]),
        (true, false) => format!("{} {}", day_text(time), p[0]),
        _ => clock_text,
    }
}

fn utc_text(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    let time = own(vm, this);
    if time.is_nan() {
        return Ok(Value::str("Invalid Date"));
    }
    let p = split(time);
    Ok(format!("{} {:02}:{:02}:{:02} {} UTC", day_text(time), p[3], p[4], p[5], p[0]).into())
}

/// Accepts the formats Flash itself prints, plus `YYYY/MM/DD`.
fn parse(source: &str) -> f64 {
    let mut parts = [f64::NAN, f64::NAN, f64::NAN, 0.0, 0.0, 0.0, 0.0];
    let mut offset = 0.0;
    for word in source.split([' ', ',']).filter(|w| !w.is_empty()) {
        let lower = word.to_ascii_lowercase();
        let starts = |list: &[&str]| {
            let short = lower.get(..3)?;
            list.iter().position(|n| n.to_ascii_lowercase() == short)
        };
        if lower.contains(':') {
            for (index, piece) in lower.split(':').enumerate() {
                match piece.parse::<f64>() {
                    Ok(n) if index < 3 => parts[3 + index] = n,
                    _ => return f64::NAN,
                }
            }
        } else if lower == "pm" || lower == "am" {
            if !(1.0..=12.0).contains(&parts[3]) {
                return f64::NAN;
            }
            parts[3] = parts[3] % 12.0 + if lower == "pm" { 12.0 } else { 0.0 };
        } else if let Some(zone) = lower.strip_prefix("gmt").or_else(|| lower.strip_prefix("utc")) {
            if !zone.is_empty() {
                let Ok(n) = zone.parse::<f64>() else { return f64::NAN };
                offset = (n / 100.0).trunc() * 60.0 + n % 100.0;
            }
        } else if lower.contains('/') {
            let pieces: Vec<f64> = lower.split('/').filter_map(|p| p.parse().ok()).collect();
            let [a, b, c] = pieces[..] else { return f64::NAN };
            let (year, month, day) = if a > 31.0 { (a, b, c) } else { (c, a, b) };
            parts[..3].copy_from_slice(&[year, month - 1.0, day]);
        } else if let Ok(n) = lower.parse::<f64>() {
            // The day of the month comes before the year.
            if parts[2].is_nan() && n <= 31.0 {
                parts[2] = n;
            } else {
                parts[0] = n;
            }
        } else if let Some(month) = starts(&MONTHS) {
            parts[1] = month as f64;
        } else if starts(&DAYS).is_none() {
            return f64::NAN;
        }
    }
    build(parts) - offset * 60_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_survive_a_round_trip() {
        for time in [0.0, -1.0, 951_782_400_000.0, 1_798_675_200_123.0, -62_198_755_200_000.0] {
            assert_eq!(build(split(time)), time);
        }
        assert_eq!(split(951_782_400_000.0)[..3], [2000.0, 1.0, 29.0]);
        assert_eq!(parse(&text(951_782_400_000.0, true, true)), 951_782_400_000.0);
    }
}
