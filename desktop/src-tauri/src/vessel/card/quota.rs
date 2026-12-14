//! 额度（参考项目第 9 节，用户 12-04 说「接着做额度规则」）。
//!
//! 停卡以 Orca 终端的额度提示为准。启用且匹配本机绑定的 Codex 会话可用独立额度查询补恢复时间。
//!
//! 规则照参考项目：用完了不派新卡，直接说几点恢复，不偷偷排队；到恢复时间加 5 秒接着做；
//! 接着做以后 2 分钟内又撞上，改等 15 分钟；自动接了 3 次就交给人；只提醒三次：快用完、用完、恢复。

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// 自动接着做最多几次，第 4 次起交给人。
pub(super) const MAX_TRIES: u8 = 3;
/// 恢复时间到了再等几秒。
const AFTER: i64 = 5;
/// 接着做以后这么快又撞线……
const AGAIN_WITHIN: i64 = 120;
/// ……就改等这么久。
const BACKOFF: i64 = 15 * 60;
/// 认出来的恢复时间要在这个范围里，不然当没说。
const PAST: i64 = 30 * 60;
const FUTURE: i64 = 31 * 86_400;

/// 一张卡停在额度上。
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Hold {
    /// 智能体说的恢复时间；它没说就是空。
    pub until: Option<i64>,
    /// 到这个时间舰桥替你让它接着做；空：不自动接（没说几点，或已经自动接了 3 次）。
    pub resume_at: Option<i64>,
    /// 这张卡撞线以来自动接着做了几次。
    pub tries: u8,
    /// 上次自动接着做是什么时候。
    pub resumed_at: i64,
    /// 智能体的原话（一行）。
    pub line: String,
    #[serde(default)]
    pub(super) slot_reset: bool,
}

/// 从输出里认出来的「额度用完」。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Limit {
    pub until: Option<i64>,
    pub line: String,
    pub slot_reset: bool,
}

const HIT: [&str; 7] = [
    "usage limit", "limit reached", "hit your limit", "rate limit reached", "quota exceeded", "额度用完", "额度已用完",
];
const NEAR: [&str; 6] = [
    "used over 90%", "90% of your", "approaching usage limit", "approaching your usage limit", "approaching the usage limit", "额度快用完",
];

// 文字先转成小写再认；这个程序的 regex 不带 Unicode 类：只用 ASCII 的写法（`[0-9]`、`[ \t]`），开头的 `(?-u)` 让 `\b` 只认 ASCII。
static EPOCH: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?-u)\|([0-9]{10})\b").ok());
static RELATIVE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?-u)\bin[ \t]+((?:[0-9]+[ \t]*(?:days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)\b(?:[ \t]*,?[ \t]*(?:and[ \t]+)?)?)+)").ok()
});
static PART: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?-u)([0-9]+)[ \t]*(days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)\b").ok()
});
static DATE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?-u)\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?[ \t]+([0-9]{1,2})(?:st|nd|rd|th)?,?[ \t]+(?:([0-9]{4}),?[ \t]+)?(?:at[ \t]+)?([0-9]{1,2})(?::([0-9]{2}))?[ \t]*(am|pm)?").ok()
});
static WEEKDAY: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?-u)\b(?:resets?|reset at|until)[ \t]+(sun|mon|tue|wed|thu|fri|sat)[a-z]*\.?[ \t]+([0-9]{1,2})(?::([0-9]{2}))?[ \t]*(am|pm)?").ok()
});
static AT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?-u)\b(?:at|resets?|until)[ \t]+([0-9]{1,2})(?::([0-9]{2}))?[ \t]*(am|pm)?\b").ok()
});
static CHINESE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"([0-9]{1,2})[ \t]*(?::|：|点)[ \t]*([0-9]{1,2})?[ \t]*分?[ \t]*(?:恢复|重置|再试)").ok()
});

fn find<'t>(pattern: &LazyLock<Option<Regex>>, text: &'t str) -> Option<regex::Captures<'t>> {
    pattern.as_ref()?.captures(text)
}

/// 输出里有没有「额度用完」；有的话认出几点恢复（按本机时区）。快用完的提醒不算用完。
pub(super) fn limit(text: &str, now: i64) -> Option<Limit> {
    let line = text.lines().map(str::trim).find(|line| {
        let lower = line.to_lowercase();
        HIT.iter().any(|key| lower.contains(key))
            && !NEAR.iter().any(|key| lower.contains(key))
            && !lower.contains("approaching")
            && !lower.contains("heads up")
    })?;
    let until = recovery(line, now).or_else(|| recovery(text, now));
    Some(Limit { until, line: line.chars().take(160).collect(), slot_reset: false })
}

pub(super) fn with_slot_reset(mut limit: Limit, recovery: Option<i64>, now: i64) -> Limit {
    if limit.until.is_none()
        && let Some(at) = recovery.filter(|at| (now - PAST..=now + FUTURE).contains(at))
    {
        limit.until = Some(at.max(now));
        limit.slot_reset = true;
    }
    limit
}

#[cfg(test)]
#[test]
fn slot_reset_only_fills_a_missing_terminal_time() {
    let now = 1_800_000_000;
    let known = limit("usage limit, try again in 30 minutes", now).unwrap();
    assert_eq!(with_slot_reset(known, Some(now + 120), now).until, Some(now + 1800));
    let known = limit("usage limit", now).unwrap();
    let supplied = with_slot_reset(known, Some(now + 120), now);
    let held = hold(None, supplied, now);
    assert!(held.slot_reset);
    assert_eq!(held.resume_at, Some(now + 125));
    let unknown = limit("usage limit", now).unwrap();
    assert_eq!(with_slot_reset(unknown, None, now).until, None);
}

/// 输出里有没有「快用完了」：Codex 说用了 90% 以上，Claude 说快到上限。
pub(super) fn near(text: &str) -> bool {
    let lower = text.to_lowercase();
    NEAR.iter().any(|key| lower.contains(key))
}

fn recovery(text: &str, now: i64) -> Option<i64> {
    let text = text.to_lowercase();
    let at = if let Some(found) = find(&EPOCH, &text) {
        found[1].parse().ok()
    } else if let Some(found) = find(&DATE, &text) {
        let month = month(&found[1])?;
        let day: i64 = found[2].parse().ok()?;
        let (hour, minute) = clock_of(&found[4], found.get(5).map(|m| m.as_str()), found.get(6).map(|m| m.as_str()))?;
        let offset = local_offset(now);
        let (this_year, _, _) = civil_from_days((now + offset).div_euclid(86_400));
        let year = found.get(3).and_then(|year| year.as_str().parse().ok()).unwrap_or(this_year);
        let at = |year| days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 - offset;
        if found.get(3).is_none() && at(year) < now - PAST { Some(at(year + 1)) } else { Some(at(year)) }
    } else if let Some(found) = find(&WEEKDAY, &text) {
        let weekday = weekday(&found[1])?;
        let (hour, minute) = clock_of(&found[2], found.get(3).map(|m| m.as_str()), found.get(4).map(|m| m.as_str()))?;
        Some(next_weekday(now, weekday, hour, minute))
    } else if let Some(found) = find(&RELATIVE, &text) {
        let mut seconds = 0i64;
        for part in PART.as_ref()?.captures_iter(&found[1]) {
            let n: i64 = part[1].parse().ok()?;
            let unit = match part[2].chars().next() {
                Some('d') => 86_400i64,
                Some('h') => 3600,
                Some('m') => 60,
                _ => 1,
            };
            let add = n.checked_mul(unit)?;
            seconds = seconds.checked_add(add)?;
        }
        (seconds > 0).then(|| now.checked_add(seconds)).flatten()
    } else if let Some(found) = find(&AT, &text) {
        let (hour, minute) = clock_of(&found[1], found.get(2).map(|m| m.as_str()), found.get(3).map(|m| m.as_str()))?;
        Some(next_clock(now, hour, minute))
    } else if let Some(found) = find(&CHINESE, &text) {
        let hour: i64 = found[1].parse().ok()?;
        let minute: i64 = found.get(2).map_or(Some(0), |m| m.as_str().parse().ok())?;
        (hour < 24 && minute < 60).then(|| next_clock(now, hour, minute))
    } else {
        None
    }?;
    (now - PAST..=now + FUTURE).contains(&at).then_some(at.max(now))
}

fn clock_of(hour: &str, minute: Option<&str>, meridiem: Option<&str>) -> Option<(i64, i64)> {
    let mut hour: i64 = hour.parse().ok()?;
    let minute: i64 = minute.map_or(Some(0), |m| m.parse().ok())?;
    match meridiem {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some("am") if hour == 12 => hour = 0,
        Some("pm") if hour < 12 => hour += 12,
        _ => {}
    }
    (hour < 24 && minute < 60).then_some((hour, minute))
}

fn month(name: &str) -> Option<i64> {
    let names = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let lower = name.to_lowercase();
    names.iter().position(|month| lower.starts_with(month)).map(|n| n as i64 + 1)
}

fn weekday(name: &str) -> Option<i64> {
    let names = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let lower = name.to_lowercase();
    names.iter().position(|day| lower.starts_with(day)).map(|n| n as i64)
}

/// 今天（本机时区）的这个钟点；刚过去不久的算已经到了，过去太久的算明天。
fn next_clock(now: i64, hour: i64, minute: i64) -> i64 {
    let offset = local_offset(now);
    let midnight = (now + offset).div_euclid(86_400) * 86_400 - offset;
    let at = midnight + hour * 3600 + minute * 60;
    if at < now - PAST { at + 86_400 } else { at }
}

fn next_weekday(now: i64, weekday: i64, hour: i64, minute: i64) -> i64 {
    let offset = local_offset(now);
    let today = (now + offset).div_euclid(86_400);
    let ahead = (weekday - (today + 4).rem_euclid(7)).rem_euclid(7);
    let at = (today + ahead) * 86_400 + hour * 3600 + minute * 60 - offset;
    if at < now - PAST { at + 7 * 86_400 } else { at }
}

/// 撞线了：记下几点恢复、几点自动接着做。
pub(super) fn hold(previous: Option<&Hold>, limit: Limit, now: i64) -> Hold {
    let tries = previous.map_or(0, |hold| hold.tries);
    let resumed_at = previous.map_or(0, |hold| hold.resumed_at);
    let resume_at = if tries >= MAX_TRIES {
        None
    } else if resumed_at > 0 && now - resumed_at < AGAIN_WITHIN {
        // 刚接着做又撞：至少等一刻钟；它说的恢复时间更晚，就等到那时。
        Some((now + BACKOFF).max(limit.until.map_or(0, |until| until + AFTER)))
    } else {
        limit.until.map(|until| until.max(now) + AFTER)
    };
    Hold { until: limit.until, resume_at, tries, resumed_at, line: limit.line, slot_reset: limit.slot_reset }
}

/// 卡上写的那句话。
pub(super) fn note(hold: &Hold, now: i64) -> String {
    match (hold.resume_at, hold.until) {
        (Some(at), until) if until.is_none_or(|until| at > until + AFTER) => {
            format!("额度刚接着做又用完了，{} 再接着做", clock(at, now))
        }
        (Some(_), until) => format!("额度用完，{} 恢复，到时候自动接着做", clock(until.unwrap_or(now), now)),
        (None, until) if hold.tries >= MAX_TRIES => {
            let when = until.map(|until| format!("（{} 恢复）", clock(until, now))).unwrap_or_default();
            format!("额度又用完了{when}：已经自动接着做了 {MAX_TRIES} 次，交给你")
        }
        (None, Some(until)) => format!("额度用完，{} 恢复：恢复后点「让它接着改」", clock(until, now)),
        (None, None) => "额度用完，它没说几点恢复：恢复后点「让它接着改」".into(),
    }
}

/// 智能体的名字，给人看。
pub(super) fn agent_name(agent: &str) -> &'static str {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        _ => "智能体",
    }
}

/// 本机时区的钟点：今天写「14:20」，明天写「明天 14:20」，再往后写「12月6日 14:20」。
pub(super) fn clock(at: i64, now: i64) -> String {
    let offset = local_offset(at);
    let day = |t: i64| (t + local_offset(t)).div_euclid(86_400);
    let seconds = (at + offset).rem_euclid(86_400);
    let time = format!("{:02}:{:02}", seconds / 3600, seconds % 3600 / 60);
    match day(at) - day(now) {
        0 => time,
        1 => format!("明天 {time}"),
        _ => {
            let (_, month, date) = civil_from_days(day(at));
            format!("{month}月{date}日 {time}")
        }
    }
}

/// 本机时区在 `at` 那一刻比 UTC 快几秒。查不到就当 UTC。
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // tm_gmtoff 是 c_long，各平台宽度不同。
fn local_offset(at: i64) -> i64 {
    let time = at as libc::time_t;
    // SAFETY: 两个指针都指向本函数里活着的值；localtime_r 只写 `tm`。
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff as i64
}

#[cfg(windows)]
fn local_offset(at: i64) -> i64 {
    #[repr(C)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        wday: i32,
        yday: i32,
        isdst: i32,
    }
    unsafe extern "C" {
        fn _localtime64_s(tm: *mut Tm, time: *const i64) -> i32;
    }
    let mut tm = Tm { sec: 0, min: 0, hour: 0, mday: 0, mon: 0, year: 0, wday: 0, yday: 0, isdst: 0 };
    // SAFETY: 两个指针都指向本函数里活着的值；CRT 只写 `tm`。
    if unsafe { _localtime64_s(&mut tm, &at) } != 0 {
        return 0;
    }
    let local = days_from_civil(i64::from(tm.year) + 1900, i64::from(tm.mon) + 1, i64::from(tm.mday)) * 86_400
        + i64::from(tm.hour) * 3600
        + i64::from(tm.min) * 60
        + i64::from(tm.sec);
    local - at
}

#[cfg(not(any(unix, windows)))]
fn local_offset(_at: i64) -> i64 {
    0
}

/// 公历日期到 1970-01-01 起的天数（Howard Hinnant 的算法）。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted = (month + 9) % 12;
    let day_of_year = (153 * shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_368_000; // 2026-12-04 前后，时区随这台机器

    fn local(at: i64) -> (i64, i64) {
        let seconds = (at + local_offset(at)).rem_euclid(86_400);
        (seconds / 3600, seconds % 3600 / 60)
    }

    #[test]
    fn recovery_times_in_the_shapes_agents_print() {
        // 钟点取「三个钟头以后」，在哪个时区跑都不会离现在太近。
        let (hour, _) = local(NOW + 3 * 3600);
        let (twelve, meridiem) = match hour {
            0 => (12, "AM"),
            1..=11 => (hour, "AM"),
            12 => (12, "PM"),
            _ => (hour - 12, "PM"),
        };
        let codex = limit("■ You've hit your usage limit. Upgrade to Pro or try again in 2 hours 31 minutes.", NOW).unwrap();
        assert_eq!(codex.until, Some(NOW + 2 * 3600 + 31 * 60));
        assert!(codex.line.starts_with("■ You've hit your usage limit"));
        let at = limit(&format!("You've hit your usage limit. Try again at {hour:02}:20."), NOW).unwrap().until.unwrap();
        assert_eq!(local(at), (hour, 20));
        assert!(at > NOW && at <= NOW + 86_400);
        let pm = limit(&format!("You've hit your usage limit. Try again at {twelve}:05 {meridiem}."), NOW).unwrap().until.unwrap();
        assert_eq!(local(pm), (hour, 5));
        let claude = limit(&format!("5-hour limit reached ∙ resets {twelve}{}", meridiem.to_lowercase()), NOW).unwrap().until.unwrap();
        assert_eq!(local(claude), (hour, 0));
        let old = limit("Claude AI usage limit reached|1796371600", NOW).unwrap();
        assert_eq!(old.until, Some(1_796_371_600));
        let dated = limit("usage limit reached, try again at Dec 6th, 2026 2:38 PM", NOW).unwrap().until.unwrap();
        assert_eq!(local(dated), (14, 38));
        assert!(dated > NOW && dated < NOW + 4 * 86_400);
        let weekly = limit("Weekly limit reached ∙ resets Mon 9am", NOW).unwrap().until.unwrap();
        assert_eq!(local(weekly), (9, 0));
        assert!(weekly > NOW - PAST && weekly <= NOW + 7 * 86_400);
        let chinese = limit(&format!("额度用完，{hour}:40 恢复"), NOW).unwrap().until.unwrap();
        assert_eq!(local(chinese), (hour, 40));
        assert_eq!(limit("You've hit your usage limit.", NOW).unwrap().until, None);
        // 刚过去不久的钟点：算已经恢复了。
        let (past, minute) = local(NOW - 600);
        let passed = limit(&format!("usage limit reached, try again at {past:02}:{minute:02}"), NOW).unwrap();
        assert_eq!(passed.until, Some(NOW));
    }

    #[test]
    fn warnings_and_ordinary_output_are_not_a_limit() {
        assert!(limit("⚠ Heads up, you've used over 90% of your 5h limit. Run /status for a breakdown.", NOW).is_none());
        assert!(near("⚠ Heads up, you've used over 90% of your 5h limit."));
        assert!(near("Approaching usage limit · resets at 7pm"));
        assert!(limit("Approaching usage limit · resets at 7pm", NOW).is_none());
        assert!(limit("Added a rate limiter to the export endpoint", NOW).is_none());
        assert!(!near("All tests pass."));
        // 说的时间离谱就当没说。
        assert_eq!(limit("usage limit reached|4102444800", NOW).unwrap().until, None);
        // 超大相对时间不溢出、不 panic；0pm/0am 按无效时间拒绝。
        assert_eq!(
            limit("usage limit reached, try again in 999999999999999 days", NOW).unwrap().until,
            None
        );
        assert_eq!(
            limit("usage limit reached, try again in 9223372036854775807 seconds", NOW)
                .unwrap()
                .until,
            None
        );
        assert_eq!(clock_of("0", None, Some("pm")), None);
        assert_eq!(clock_of("0", None, Some("am")), None);
        assert_eq!(limit("usage limit reached, resets at 0pm", NOW).unwrap().until, None);
    }

    #[test]
    fn resume_five_seconds_after_recovery_back_off_then_hand_over() {
        let hit = |until| Limit { until, line: "usage limit".into(), slot_reset: false };
        let first = hold(None, hit(Some(NOW + 600)), NOW);
        assert_eq!((first.resume_at, first.tries), (Some(NOW + 605), 0));
        assert!(note(&first, NOW).starts_with("额度用完，") && note(&first, NOW).ends_with("恢复，到时候自动接着做"));

        // 接着做以后不到 2 分钟又撞：改等 15 分钟。
        let resumed = Hold { tries: 1, resumed_at: NOW, resume_at: None, ..first.clone() };
        let again = hold(Some(&resumed), hit(Some(NOW + 600)), NOW + 90);
        assert_eq!(again.resume_at, Some(NOW + 90 + BACKOFF));
        assert!(note(&again, NOW + 90).starts_with("额度刚接着做又用完了"));
        // 又撞时它说的恢复时间比一刻钟还晚：等到那时。
        let far = hold(Some(&resumed), hit(Some(NOW + 7200)), NOW + 90);
        assert_eq!(far.resume_at, Some(NOW + 7205));
        assert!(note(&far, NOW + 90).ends_with("恢复，到时候自动接着做"));
        // 又撞时没说几点恢复：等一刻钟。
        assert_eq!(hold(Some(&resumed), hit(None), NOW + 90).resume_at, Some(NOW + 90 + BACKOFF));
        // 过了 2 分钟才撞：照它说的时间。
        let later = hold(Some(&resumed), hit(Some(NOW + 3600)), NOW + 600);
        assert_eq!(later.resume_at, Some(NOW + 3605));

        // 自动接了 3 次：不再接，交给你。
        let tired = Hold { tries: MAX_TRIES, resumed_at: NOW, ..first.clone() };
        let handed = hold(Some(&tired), hit(Some(NOW + 600)), NOW + 3600);
        assert_eq!(handed.resume_at, None);
        assert!(note(&handed, NOW + 3600).contains("已经自动接着做了 3 次，交给你"));

        // 没说几点恢复：不自动接。
        let unknown = hold(None, hit(None), NOW);
        assert_eq!(unknown.resume_at, None);
        assert_eq!(note(&unknown, NOW), "额度用完，它没说几点恢复：恢复后点「让它接着改」");
        // 说的时间已经过了：马上（5 秒后）接着做。
        assert_eq!(hold(None, hit(Some(NOW - 60)), NOW).resume_at, Some(NOW + AFTER));
    }

    #[test]
    fn clocks_read_like_a_person_would_say_them() {
        let (hour, minute) = local(NOW);
        assert_eq!(clock(NOW, NOW), format!("{hour:02}:{minute:02}"));
        assert!(clock(NOW + 86_400, NOW).starts_with("明天 "));
        assert!(clock(NOW + 3 * 86_400, NOW).contains('月'));
        assert_eq!((agent_name("codex"), agent_name("claude"), agent_name("x")), ("Codex", "Claude", "智能体"));
        for days in [-1_000_000, -1, 0, 1, 20_000, 1_000_000] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2026, 12, 4), 20_791);
    }
}
