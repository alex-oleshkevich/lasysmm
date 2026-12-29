use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeZone, Timelike, Weekday};

const MONTHS: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];
const DAYS: [&str; 7] = ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье"];
pub const SHORT_DAYS: [&str; 7] = ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"];

pub fn day_month(date: NaiveDate) -> String {
    format!("{} {}", date.day(), MONTHS[date.month0() as usize])
}

pub fn weekday(date: NaiveDate) -> &'static str {
    DAYS[date.weekday().num_days_from_monday() as usize]
}

pub fn now_line(now: DateTime<Local>) -> String {
    let date = now.date_naive();
    format!(
        "Сейчас {}, {} {}, {:02}:{:02}",
        weekday(date),
        day_month(date),
        date.year(),
        now.hour(),
        now.minute()
    )
}

/// Дата и время от модели, по часам этого компьютера.
pub fn moment(date: &str, time: &str) -> Option<i64> {
    let date = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?;
    let time = NaiveTime::parse_from_str(time.trim(), "%H:%M").ok()?;
    Some(Local.from_local_datetime(&date.and_time(time)).earliest()?.timestamp())
}

/// «сегодня, 18:30», «среда, 12:00», «14 января, 09:00».
pub fn near(at: DateTime<Local>, today: NaiveDate) -> String {
    let date = at.date_naive();
    let day = match (date - today).num_days() {
        0 => "сегодня".into(),
        1 => "завтра".into(),
        2..=6 => weekday(date).to_owned(),
        _ => day_month(date),
    };
    format!("{day}, {:02}:{:02}", at.hour(), at.minute())
}

/// Общие праздники для календаря. Праздники страны клиента добавляет сама модель.
pub fn holiday(date: NaiveDate) -> Option<&'static str> {
    let name = match (date.month(), date.day()) {
        (1, 1) => "Новый год",
        (1, 7) => "Рождество",
        (2, 14) => "День влюблённых",
        (3, 8) => "8 Марта",
        (5, 1) => "1 Мая",
        (5, 9) => "День Победы",
        (6, 1) => "День защиты детей",
        (9, 1) => "День знаний",
        (10, 31) => "Хеллоуин",
        (12, 25) => "Католическое Рождество",
        (11, day) if date.weekday() == Weekday::Fri && (23..30).contains(&day) => "Чёрная пятница",
        (11, day) if date.weekday() == Weekday::Sun && day > 23 => "День матери",
        _ => return (date == easter(date.year())).then_some("Пасха"),
    };
    Some(name)
}

pub fn holidays(from: NaiveDate, days: u64) -> Vec<(NaiveDate, &'static str)> {
    (0..days)
        .filter_map(|i| from.checked_add_days(Days::new(i)))
        .filter_map(|date| Some((date, holiday(date)?)))
        .collect()
}

// Православная Пасха: формула Меёса по юлианскому календарю, сдвиг 13 дней верен до 2099 года.
fn easter(year: i32) -> NaiveDate {
    let (a, b, c) = (year % 4, year % 7, year % 19);
    let d = (19 * c + 15) % 30;
    let e = (2 * a + 4 * b - d + 34) % 7;
    let n = d + e + 114;
    NaiveDate::from_ymd_opt(year, (n / 31) as u32, (n % 31 + 1) as u32)
        .and_then(|date| date.checked_add_days(Days::new(13)))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_holidays_fall_on_known_dates() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(holiday(day(2026, 4, 12)), Some("Пасха"));
        assert_eq!(holiday(day(2027, 5, 2)), Some("Пасха"));
        assert_eq!(holiday(day(2026, 11, 27)), Some("Чёрная пятница"));
        assert_eq!(holiday(day(2026, 11, 29)), Some("День матери"));
    }
}
