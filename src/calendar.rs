// SPDX-License-Identifier: GPL-3.0-or-later
//! Calendar events from iCalendar (.ics) files: ones added under the clock, imported files,
//! and calendars subscribed to by address (the "secret iCal address" of Google, Outlook,
//! Nextcloud and the like), which are only ever read.

use gtk::glib;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Days since 1970-01-01.
pub type Day = i64;

pub fn day_of(year: i32, month: u32, day: u32) -> Day {
    // Howard Hinnant's "days from civil".
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil(day: Day) -> (i32, u32, u32) {
    let z = day + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400 + i64::from(m <= 2)) as i32, m, d)
}

/// 0 = Monday.
fn weekday(day: Day) -> i64 {
    (day + 3).rem_euclid(7)
}

fn month_length(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        day_of(year + 1, 1, 1)
    } else {
        day_of(year, month + 1, 1)
    };
    (next - day_of(year, month, 1)) as u32
}

#[derive(Clone, Debug, PartialEq)]
enum Zone {
    /// The computer's own.
    Local,
    Utc,
    Named(String),
}

/// A date, and a time of day in minutes unless it's a whole day.
#[derive(Clone, Debug, PartialEq)]
struct Stamp {
    day: Day,
    minute: Option<u32>,
    zone: Zone,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Every {
    Day,
    Week,
    Month,
    Year,
}

#[derive(Clone, Debug)]
struct Rule {
    every: Every,
    interval: i64,
    count: Option<u32>,
    until: Option<Day>,
    /// (which one in the month, e.g. 2 or -1; 0 = every one), weekday.
    by_day: Vec<(i32, i64)>,
}

#[derive(Clone, Debug)]
struct Event {
    uid: String,
    summary: String,
    location: String,
    start: Stamp,
    /// Minutes for timed events, days for whole-day ones.
    length: i64,
    rule: Option<Rule>,
    excluded: Vec<Day>,
    /// This replaces one instance of a repeating event: the day it was on.
    replaces: Option<Day>,
    cancelled: bool,
}

/// One event on one day, in local time.
#[derive(Clone, Debug, PartialEq)]
pub struct Occurrence {
    pub day: Day,
    /// Minutes after midnight; `None` for whole-day events.
    pub minute: Option<u32>,
    pub summary: String,
    pub location: String,
    pub uid: String,
    /// Repetition frequency for a series, if any.
    pub repeat: Option<String>,
    /// The file it came from.
    pub source: PathBuf,
}

/// Time zone names Outlook uses, and what the rest of the world calls them.
const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Mountain Standard Time", "America/Denver"),
    ("Central Standard Time", "America/Chicago"),
    ("Eastern Standard Time", "America/New_York"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("GMT Standard Time", "Europe/London"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Romance Standard Time", "Europe/Paris"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("GTB Standard Time", "Europe/Athens"),
    ("India Standard Time", "Asia/Kolkata"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
];

fn parse_stamp(params: &str, value: &str) -> Option<Stamp> {
    let value = value.trim();
    let number = |r: std::ops::Range<usize>| value.get(r)?.parse::<u32>().ok();
    let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
    if !(1..=12).contains(&month) || day == 0 || day > 31 || !(1600..=3000).contains(&year) {
        return None;
    }
    let day = day_of(year as i32, month, day);
    let zone = if value.ends_with('Z') {
        Zone::Utc
    } else {
        let id = params
            .split(';')
            .find_map(|p| p.strip_prefix("TZID="))
            .map(|id| id.trim_matches('"'));
        match id {
            Some(id) => Zone::Named(
                WINDOWS_ZONES
                    .iter()
                    .find(|(w, _)| *w == id)
                    .map_or(id, |(_, z)| z)
                    .to_string(),
            ),
            None => Zone::Local,
        }
    };
    let minute = match value.as_bytes().get(8) {
        Some(b'T') => Some(number(9..11)?.min(23) * 60 + number(11..13)?.min(59)),
        _ => None,
    };
    Some(Stamp { day, minute, zone })
}

fn parse_rule(value: &str) -> Option<Rule> {
    let mut rule = Rule {
        every: Every::Day,
        interval: 1,
        count: None,
        until: None,
        by_day: Vec::new(),
    };
    let mut every = None;
    for part in value.split(';') {
        let (key, v) = part.split_once('=')?;
        match key {
            "FREQ" => {
                every = match v {
                    "DAILY" => Some(Every::Day),
                    "WEEKLY" => Some(Every::Week),
                    "MONTHLY" => Some(Every::Month),
                    "YEARLY" => Some(Every::Year),
                    _ => None,
                }
            }
            "INTERVAL" => rule.interval = v.parse().ok().filter(|i| (1..=1000).contains(i))?,
            "COUNT" => rule.count = v.parse().ok(),
            "UNTIL" => rule.until = parse_stamp("", v).map(|s| s.day),
            "BYDAY" => {
                for name in v.split(',') {
                    let at = name.len().checked_sub(2)?;
                    let (which, day) = (name.get(..at)?, name.get(at..)?);
                    let day = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"]
                        .iter()
                        .position(|d| *d == day)? as i64;
                    rule.by_day
                        .push((which.trim_start_matches('+').parse().unwrap_or(0), day));
                }
            }
            _ => {}
        }
    }
    rule.every = every?;
    Some(rule)
}

/// "PT1H30M", "P2D": a length in minutes.
fn parse_duration(value: &str) -> Option<i64> {
    let mut total = 0;
    let mut number = 0;
    for c in value.trim().strip_prefix('P')?.chars() {
        match c {
            '0'..='9' => number = number * 10 + i64::from(c as u8 - b'0'),
            'W' | 'D' | 'H' | 'M' | 'S' => {
                total += number
                    * match c {
                        'W' => 7 * 1440,
                        'D' => 1440,
                        'H' => 60,
                        'M' => 1,
                        _ => 0,
                    };
                number = 0;
            }
            'T' => {}
            _ => return None,
        }
    }
    Some(total)
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(other) => out.push(other),
                None => {}
            },
            (c, false) => out.push(c),
        }
    }
    out.trim().to_string()
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace(['\n', '\r'], " ")
}

fn parse(text: &str) -> Vec<Event> {
    // Long lines are folded: a following line starting with a space continues them.
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        match (line.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(more), Some(last)) => last.push_str(more),
            _ => lines.push(line.trim_end().to_string()),
        }
    }
    let mut events = Vec::new();
    let mut fields: Option<Vec<(String, String, String)>> = None;
    // Alarms and the like are nested inside events; their properties aren't the event's.
    let mut nested = 0;
    for line in &lines {
        match line.as_str() {
            "BEGIN:VEVENT" => fields = Some(Vec::new()),
            "END:VEVENT" => events.extend(fields.take().and_then(|f| event(&f))),
            l if l.starts_with("BEGIN:") => nested += usize::from(fields.is_some()),
            l if l.starts_with("END:") => nested = nested.saturating_sub(1),
            l => {
                let Some(fields) = fields.as_mut().filter(|_| nested == 0) else {
                    continue;
                };
                // The value starts at the first colon outside quotes.
                let mut quoted = false;
                let colon = l.char_indices().find(|&(_, c)| {
                    quoted ^= c == '"';
                    c == ':' && !quoted
                });
                if let Some((at, _)) = colon {
                    let (name, value) = (&l[..at], &l[at + 1..]);
                    let (name, params) = name.split_once(';').unwrap_or((name, ""));
                    fields.push((
                        name.to_ascii_uppercase(),
                        params.to_string(),
                        value.to_string(),
                    ));
                }
            }
        }
    }
    events
}

fn event(fields: &[(String, String, String)]) -> Option<Event> {
    let get = |name: &str| fields.iter().find(|(n, _, _)| n == name);
    let stamp = |name: &str| get(name).and_then(|(_, p, v)| parse_stamp(p, v));
    let start = stamp("DTSTART")?;
    let end = stamp("DTEND");
    let duration = get("DURATION").and_then(|(_, _, v)| parse_duration(v));
    let length = match (start.minute, end) {
        (Some(from), Some(end)) => end.minute.map_or(60, |to| {
            (end.day - start.day) * 1440 + i64::from(to) - i64::from(from)
        }),
        (Some(_), None) => duration.unwrap_or(0),
        // The end date of whole-day events is the day after the last one.
        (None, Some(end)) => end.day - start.day,
        (None, None) => duration.map_or(1, |m| m / 1440),
    };
    Some(Event {
        uid: get("UID").map(|f| f.2.clone()).unwrap_or_default(),
        summary: get("SUMMARY")
            .map(|f| unescape(&f.2))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "(No title)".into()),
        location: get("LOCATION").map(|f| unescape(&f.2)).unwrap_or_default(),
        length: if start.minute.is_some() {
            length.max(0)
        } else {
            length.clamp(1, 366)
        },
        start,
        rule: get("RRULE").and_then(|(_, _, v)| parse_rule(v)),
        excluded: fields
            .iter()
            .filter(|(n, _, _)| n == "EXDATE")
            .flat_map(|(_, p, v)| v.split(',').filter_map(|v| parse_stamp(p, v)))
            .map(|s| s.day)
            .collect(),
        replaces: stamp("RECURRENCE-ID").map(|s| s.day),
        cancelled: get("STATUS").is_some_and(|f| f.2.eq_ignore_ascii_case("CANCELLED")),
    })
}

/// The days on which `event` starts, up to `last`.
fn starts(event: &Event, last: Day) -> Vec<Day> {
    let first = event.start.day;
    let Some(rule) = &event.rule else {
        return vec![first];
    };
    let (year, month, day_of_month) = civil(first);
    let until = rule.until.map_or(last, |u| u.min(last));
    let mut days = Vec::new();
    let mut seen = 0;
    // One pass per repetition period; a bound against endless or ancient events.
    for period in 0..6000 {
        let step = period * rule.interval;
        let mut candidates: Vec<Day> = match rule.every {
            Every::Day => vec![first + step],
            Every::Week if rule.by_day.is_empty() => vec![first + 7 * step],
            Every::Week => {
                let monday = first - weekday(first) + 7 * step;
                rule.by_day.iter().map(|&(_, d)| monday + d).collect()
            }
            Every::Month | Every::Year => {
                let months = i64::from(month) - 1
                    + if rule.every == Every::Month {
                        step
                    } else {
                        12 * step
                    };
                let (y, m) = (
                    year + (months.div_euclid(12)) as i32,
                    months.rem_euclid(12) as u32 + 1,
                );
                if rule.by_day.is_empty() || rule.every == Every::Year {
                    // The 31st (or 29 February) is skipped where it doesn't exist.
                    (day_of_month <= month_length(y, m))
                        .then(|| day_of(y, m, day_of_month))
                        .into_iter()
                        .collect()
                } else {
                    let all: Vec<Day> = (1..=month_length(y, m)).map(|d| day_of(y, m, d)).collect();
                    rule.by_day
                        .iter()
                        .flat_map(|&(which, wanted)| {
                            let matching: Vec<Day> = all
                                .iter()
                                .copied()
                                .filter(|&d| weekday(d) == wanted)
                                .collect();
                            let pick = match which {
                                0 => return matching,
                                n if n > 0 => matching.get(n as usize - 1),
                                n => matching
                                    .len()
                                    .checked_sub(n.unsigned_abs() as usize)
                                    .and_then(|i| matching.get(i)),
                            };
                            pick.copied().into_iter().collect()
                        })
                        .collect()
                }
            }
        };
        candidates.sort_unstable();
        for day in candidates {
            if day < first {
                continue;
            }
            if day > until || rule.count.is_some_and(|c| seen >= c) {
                return days;
            }
            seen += 1;
            days.push(day);
        }
        // Past the end even if this period had nothing.
        if first
            + step
                * if rule.every == Every::Day {
                    1
                } else if rule.every == Every::Week {
                    7
                } else {
                    28
                }
            > until + 366
        {
            break;
        }
    }
    days
}

/// The local day and minute of a time written in `zone`.
fn to_local(day: Day, minute: u32, zone: &Zone) -> (Day, u32) {
    let zone = match zone {
        Zone::Local => return (day, minute),
        Zone::Utc => Some(glib::TimeZone::utc()),
        Zone::Named(id) => glib::TimeZone::from_identifier(Some(id)),
    };
    let (y, m, d) = civil(day);
    let local = zone
        .and_then(|z| {
            glib::DateTime::new(
                &z,
                y,
                m as i32,
                d as i32,
                (minute / 60) as i32,
                (minute % 60) as i32,
                0.0,
            )
            .ok()
        })
        .and_then(|t| t.to_local().ok());
    match local {
        Some(t) => (
            day_of(t.year(), t.month() as u32, t.day_of_month() as u32),
            (t.hour() * 60 + t.minute()) as u32,
        ),
        None => (day, minute),
    }
}

/// Every event from `text` on the days `first..=last`.
fn occurrences_in(text: &str, source: &Path, first: Day, last: Day, out: &mut Vec<Occurrence>) {
    let events = parse(text);
    // Instances of a series that were moved or removed on their own.
    let replaced: Vec<(&str, Day)> = events
        .iter()
        .filter_map(|e| Some((e.uid.as_str(), e.replaces?)))
        .collect();
    for event in events.iter().filter(|e| !e.cancelled) {
        // A day of margin on both sides for time zones.
        for start in starts(event, last + 1) {
            let overridden = event.replaces.is_none()
                && event.rule.is_some()
                && replaced.contains(&(event.uid.as_str(), start));
            if overridden || event.excluded.contains(&start) {
                continue;
            }
            let (day, minute, days) = match event.start.minute {
                Some(minute) => {
                    let (day, minute) = to_local(start, minute, &event.start.zone);
                    // The further days an event runs into.
                    (
                        day,
                        Some(minute),
                        (i64::from(minute) + event.length - 1).max(0) / 1440 + 1,
                    )
                }
                None => (start, None, event.length),
            };
            for n in 0..days.min(366) {
                if (first..=last).contains(&(day + n)) {
                    out.push(Occurrence {
                        day: day + n,
                        // Carried over from the day before: all of this day, as far as the list goes.
                        minute: minute.filter(|_| n == 0),
                        summary: event.summary.clone(),
                        location: event.location.clone(),
                        uid: event.uid.clone(),
                        repeat: event.rule.as_ref().map(|r| {
                            match r.every {
                                Every::Day => "daily",
                                Every::Week => "weekly",
                                Every::Month => "monthly",
                                Every::Year => "yearly",
                            }
                            .to_string()
                        }),
                        source: source.to_path_buf(),
                    });
                }
            }
        }
    }
}

/// Events added or imported on this computer.
pub fn folder() -> PathBuf {
    glib::user_data_dir().join("suave/calendars")
}

/// Copies of subscribed calendars.
pub fn cache_folder() -> PathBuf {
    glib::user_cache_dir().join("suave/calendars")
}

/// Events added with [`add`].
pub fn own_file() -> PathBuf {
    folder().join("my-events.ics")
}

fn cache_file(url: &str) -> PathBuf {
    let hash = glib::compute_checksum_for_string(glib::ChecksumType::Sha256, url)
        .map(|s| s.to_string())
        .unwrap_or_default();
    cache_folder().join(format!("{}.ics", hash.get(..24).unwrap_or(&hash)))
}

/// Everything on the days `first..=last`, in order: whole days before timed events.
pub fn load(urls: &[String], first: Day, last: Day) -> Vec<Occurrence> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    files.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ics")));
    files.extend(urls.iter().map(|u| cache_file(u)));
    let mut out = Vec::new();
    for file in files {
        if let Ok(text) = std::fs::read_to_string(&file) {
            occurrences_in(&text, &file, first, last, &mut out);
        }
    }
    out.sort_by(|a, b| (a.day, a.minute, &a.summary).cmp(&(b.day, b.minute, &b.summary)));
    out
}

/// The address to fetch for what someone pasted; `None` if it isn't a web address.
pub fn web_address(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text
        .strip_prefix("webcal://")
        .map_or_else(|| text.to_string(), |rest| format!("https://{rest}"));
    let fine = (text.starts_with("https://") || text.starts_with("http://"))
        && !text.contains(['"', '\\', ' ', '\n']);
    fine.then_some(text)
}

/// Downloads a subscribed calendar (blocking). The address is a secret, so it goes to curl
/// on its input rather than where other users could see it.
pub fn fetch(url: &str) -> Result<(), String> {
    let address = web_address(url).ok_or("That isn't a web address.")?;
    std::fs::create_dir_all(cache_folder()).map_err(|e| e.to_string())?;
    let target = cache_file(url);
    let part = target.with_extension("part");
    let mut curl = std::process::Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "30",
            "--max-filesize",
            "8000000",
            "--proto",
            "=http,https",
            "-K",
            "-",
            "-o",
        ])
        .arg(&part)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "curl isn't installed.".to_string())?;
    if let Some(mut input) = curl.stdin.take() {
        let _ = writeln!(input, "url = \"{address}\"");
    }
    let ok = curl.wait().is_ok_and(|s| s.success());
    let calendar =
        ok && std::fs::read_to_string(&part).is_ok_and(|t| t.contains("BEGIN:VCALENDAR"));
    if !calendar {
        let _ = std::fs::remove_file(&part);
        return Err(if ok {
            "That address isn't a calendar."
        } else {
            "Couldn't download the calendar."
        }
        .into());
    }
    std::fs::rename(part, target).map_err(|e| e.to_string())
}

/// Forgets the copy of a calendar that's no longer subscribed to.
pub fn forget(url: &str) {
    let _ = std::fs::remove_file(cache_file(url));
}

/// Splits "14:30 Dentist" or "2pm Lunch" into the time and the title.
pub fn parse_new(text: &str) -> Option<(Option<u32>, String)> {
    let text = text.trim();
    let (first, rest) = text.split_once(' ').unwrap_or((text, ""));
    let lower = first.to_lowercase();
    let (number, pm) = match (lower.strip_suffix("am"), lower.strip_suffix("pm")) {
        (Some(n), _) => (n, Some(false)),
        (_, Some(n)) => (n, Some(true)),
        _ => (lower.as_str(), None),
    };
    let (hour, minute) = number
        .split_once(':')
        .map_or((number, None), |(h, m)| (h, Some(m)));
    // A bare number ("3 eggs") isn't a time.
    let timed = pm.is_some() || minute.is_some();
    let time = timed
        .then(|| {
            let mut hour: u32 = hour.parse().ok()?;
            let minute: u32 = minute.map_or(Some(0), |m| m.parse().ok())?;
            if let Some(pm) = pm {
                hour = (1..=12)
                    .contains(&hour)
                    .then_some(hour % 12 + if pm { 12 } else { 0 })?;
            }
            (hour < 24 && minute < 60).then_some(hour * 60 + minute)
        })
        .flatten();
    let title = if time.is_some() { rest.trim() } else { text };
    (!title.is_empty()).then(|| (time, title.to_string()))
}

/// Adds an event to your own calendar.
pub fn add(day: Day, minute: Option<u32>, title: &str) -> std::io::Result<()> {
    add_with_repeat(day, minute, title, None)
}

/// Adds an event to your own calendar, optionally repeating it.
pub fn add_with_repeat(
    day: Day,
    minute: Option<u32>,
    title: &str,
    repeat: Option<&str>,
) -> std::io::Result<()> {
    let (y, m, d) = civil(day);
    let start = match minute {
        Some(t) => format!(
            "DTSTART:{y:04}{m:02}{d:02}T{:02}{:02}00\r\nDURATION:PT1H",
            t / 60,
            t % 60
        ),
        None => format!("DTSTART;VALUE=DATE:{y:04}{m:02}{d:02}"),
    };
    let rule = repeat_frequency(repeat).map_or(String::new(), |frequency| {
        format!("RRULE:FREQ={frequency}\r\n")
    });
    let block = format!(
        "BEGIN:VEVENT\r\nUID:{}@suave\r\n{start}\r\n{rule}SUMMARY:{}\r\nEND:VEVENT\r\n",
        glib::uuid_string_random(),
        escape(title)
    );
    let old = std::fs::read_to_string(own_file()).unwrap_or_default();
    let head = old
        .strip_suffix("END:VCALENDAR\r\n")
        .unwrap_or("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Suave//Calendar//EN\r\n");
    write_own(&format!("{head}{block}END:VCALENDAR\r\n"))
}

/// Changes the title and recurrence of one event in Suave's own calendar.
pub fn edit(uid: &str, title: &str, repeat: Option<&str>) -> std::io::Result<()> {
    if title.trim().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "event title must not be empty",
        ));
    }
    let old = std::fs::read_to_string(own_file())?;
    let updated = edit_own_text(&old, uid, title, repeat).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "event not found in Suave's calendar",
        )
    })?;
    write_own(&updated)
}

fn edit_own_text(old: &str, uid: &str, title: &str, repeat: Option<&str>) -> Option<String> {
    let mut out = String::new();
    let mut in_target = false;
    let mut found = false;
    for line in old.split_inclusive('\n') {
        let plain = line.trim_end_matches(['\r', '\n']);
        if plain == "BEGIN:VEVENT" {
            in_target = false;
            out.push_str(line);
        } else if plain == "END:VEVENT" {
            if in_target {
                let rule = repeat_frequency(repeat)
                    .map(|f| format!("RRULE:FREQ={f}\r\n"))
                    .unwrap_or_default();
                out.push_str(&rule);
                found = true;
            }
            in_target = false;
            out.push_str(line);
        } else if in_target && plain.starts_with("SUMMARY:") {
            out.push_str("SUMMARY:");
            out.push_str(&escape(title));
            out.push_str("\r\n");
        } else if in_target && plain.starts_with("RRULE:") {
            // The updated rule is written just before END:VEVENT.
        } else {
            if plain == format!("UID:{uid}") {
                in_target = true;
            }
            out.push_str(line);
        }
    }
    found.then_some(out)
}

fn repeat_frequency(repeat: Option<&str>) -> Option<&'static str> {
    match repeat {
        Some("daily") => Some("DAILY"),
        Some("weekly") => Some("WEEKLY"),
        Some("monthly") => Some("MONTHLY"),
        Some("yearly") => Some("YEARLY"),
        _ => None,
    }
}

/// Removes an event added with [`add`].
pub fn remove(uid: &str) -> std::io::Result<()> {
    let old = std::fs::read_to_string(own_file())?;
    let marker = format!("UID:{uid}\r\n");
    let mut kept = String::new();
    let mut parts = old.split("BEGIN:VEVENT\r\n");
    kept.push_str(parts.next().unwrap_or_default());
    for part in parts {
        if !part.contains(&marker) {
            kept.push_str("BEGIN:VEVENT\r\n");
            kept.push_str(part);
        }
    }
    if !kept.ends_with("END:VCALENDAR\r\n") {
        kept.push_str("END:VCALENDAR\r\n");
    }
    write_own(&kept)
}

fn write_own(text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(folder())?;
    let part = own_file().with_extension("part");
    std::fs::write(&part, text)?;
    std::fs::rename(part, own_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn days(ics: &str, first: Day, last: Day) -> Vec<(u32, u32, Option<u32>, String)> {
        let mut out = Vec::new();
        occurrences_in(ics, Path::new("t.ics"), first, last, &mut out);
        out.sort_by_key(|o| (o.day, o.minute));
        out.into_iter()
            .map(|o| (civil(o.day).1, civil(o.day).2, o.minute, o.summary))
            .collect()
    }

    fn event(lines: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\n{lines}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    fn dates(rule: &str, start: &str, first: Day, last: Day) -> Vec<(u32, u32)> {
        days(
            &event(&format!("DTSTART;VALUE=DATE:{start}\r\nRRULE:{rule}")),
            first,
            last,
        )
        .into_iter()
        .map(|d| (d.0, d.1))
        .collect()
    }

    #[test]
    fn calendar_arithmetic() {
        assert_eq!(day_of(1970, 1, 1), 0);
        assert_eq!(civil(day_of(2026, 12, 16)), (2026, 12, 16));
        assert_eq!(civil(day_of(2024, 2, 29) + 1), (2024, 3, 1));
        assert_eq!(weekday(day_of(2026, 12, 16)), 2); // a Wednesday
    }

    #[test]
    fn single_folded_and_escaped() {
        let ics = event(
            "DTSTART:20261216T143000\r\nSUMMARY:Dentist\\, and a\r\n  chat\r\nBEGIN:VALARM\r\nSUMMARY:no\r\nEND:VALARM",
        );
        let d = day_of(2026, 12, 16);
        assert_eq!(
            days(&ics, d, d),
            [(12, 16, Some(870), "Dentist, and a chat".to_string())]
        );
        let whole = event("DTSTART;VALUE=DATE:20261216\r\nDTEND;VALUE=DATE:20261218");
        assert_eq!(days(&whole, d, d + 5).len(), 2);
    }

    #[test]
    fn repeats() {
        let (a, b) = (day_of(2026, 1, 1), day_of(2026, 3, 31));
        assert_eq!(
            dates("FREQ=DAILY;COUNT=3", "20260105", a, b),
            [(1, 5), (1, 6), (1, 7)]
        );
        assert_eq!(
            dates(
                "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE;UNTIL=20260121",
                "20260105",
                a,
                b
            ),
            [(1, 5), (1, 7), (1, 19), (1, 21)]
        );
        assert_eq!(dates("FREQ=MONTHLY", "20260131", a, b), [(1, 31), (3, 31)]);
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=2TU", "20260113", a, b),
            [(1, 13), (2, 10), (3, 10)]
        );
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=-1FR", "20260130", a, b),
            [(1, 30), (2, 27), (3, 27)]
        );
        assert_eq!(dates("FREQ=YEARLY", "20000214", a, b), [(2, 14)]);
        // Malformed rules don't crash: the event just doesn't repeat.
        assert_eq!(dates("FREQ=MONTHLY;BYDAY=é", "20260113", a, b), [(1, 13)]);
    }

    #[test]
    fn exceptions_and_zones() {
        let ics = "BEGIN:VEVENT\r\nUID:s\r\nDTSTART:20260105T100000Z\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nEXDATE:20260112T100000Z\r\nSUMMARY:Call\r\nEND:VEVENT\r\n\
                   BEGIN:VEVENT\r\nUID:s\r\nRECURRENCE-ID:20260119T100000Z\r\nDTSTART:20260120T100000Z\r\nSUMMARY:Moved\r\nEND:VEVENT\r\n";
        let found = days(ics, day_of(2026, 1, 1), day_of(2026, 2, 1));
        assert_eq!(
            found.iter().map(|f| f.3.as_str()).collect::<Vec<_>>(),
            ["Call", "Moved"]
        );
        assert_eq!(
            parse_stamp("TZID=\"Eastern Standard Time\"", "20260105T100000")
                .unwrap()
                .zone,
            Zone::Named("America/New_York".into())
        );
    }

    #[test]
    fn quick_add() {
        assert_eq!(
            parse_new("14:30 Dentist"),
            Some((Some(870), "Dentist".into()))
        );
        assert_eq!(
            parse_new("2pm Lunch with Sam"),
            Some((Some(840), "Lunch with Sam".into()))
        );
        assert_eq!(
            parse_new("12am Midnight"),
            Some((Some(0), "Midnight".into()))
        );
        assert_eq!(parse_new("3 eggs"), Some((None, "3 eggs".into())));
        assert_eq!(parse_new("  "), None);
        assert_eq!(
            web_address("webcal://x.test/a.ics").as_deref(),
            Some("https://x.test/a.ics")
        );
        assert_eq!(web_address("file:///etc/passwd"), None);
    }

    #[test]
    fn recurring_series_is_exposed() {
        let d = day_of(2026, 12, 19);
        let ics = event("DTSTART;VALUE=DATE:20261219\r\nRRULE:FREQ=MONTHLY\r\nSUMMARY:Rent");
        let mut out = Vec::new();
        occurrences_in(&ics, Path::new("mine.ics"), d, d, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].repeat.as_deref(), Some("monthly"));
    }

    #[test]
    fn edits_only_the_selected_local_series() {
        let old = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a@suave\r\nDTSTART;VALUE=DATE:20261219\r\nRRULE:FREQ=WEEKLY\r\nSUMMARY:Old\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let updated = edit_own_text(old, "a@suave", "New, title", Some("monthly")).unwrap();
        assert!(updated.contains("RRULE:FREQ=MONTHLY\r\n"));
        assert!(updated.contains("SUMMARY:New\\, title\r\n"));
        assert!(!updated.contains("SUMMARY:Old"));
        assert!(edit_own_text(old, "missing", "No", None).is_none());
    }
}
