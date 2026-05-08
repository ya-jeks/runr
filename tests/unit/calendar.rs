use chrono::{Datelike, TimeZone, Timelike, Utc};
use runr::config::timer::Timer;

fn dt(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
}

#[test]
fn should_compute_next_for_examples() {
    // Базовая точка: вторник 2025-12-16 14:20:00 UTC
    let from = dt(2025, 12, 16, 14, 20, 0);

    // Mon,Tue *-*-01..04 12:00:00
    let data = "[Timer]\nOnCalendar=Mon,Tue *-*-01..04 12:00:00\n";
    let t = Timer::parse_from_str(data).unwrap();
    let cal = t.timer.on_calendar.as_ref().unwrap();
    let next = cal.next_after(from).unwrap();
    assert_eq!(next.hour(), 12);
    assert!(matches!(cal.day_range, Some((1, 4))));

    // Sat *-*-1..7 18:00:00
    let data = "[Timer]\nOnCalendar=Sat *-*-1..7 18:00:00\n";
    let t = Timer::parse_from_str(data).unwrap();
    let cal = t.timer.on_calendar.as_ref().unwrap();
    let next = cal.next_after(from).unwrap();
    assert_eq!(next.hour(), 18);
    assert!(next.day() >= 1 && next.day() <= 7);

    // *-*-* 4:00:00
    let data = "[Timer]\nOnCalendar=*-*-* 4:00:00\n";
    let t = Timer::parse_from_str(data).unwrap();
    let cal = t.timer.on_calendar.as_ref().unwrap();
    let next = cal.next_after(from).unwrap();
    assert_eq!(next.hour(), 4);
    assert_eq!(next.minute(), 0);
    assert_eq!(next.second(), 0);

    // Mon..Fri 22:30
    let data = "[Timer]\nOnCalendar=Mon..Fri 22:30\n";
    let t = Timer::parse_from_str(data).unwrap();
    let cal = t.timer.on_calendar.as_ref().unwrap();
    let next = cal.next_after(from).unwrap();
    assert_eq!(next.hour(), 22);
    let wd = next.weekday().num_days_from_monday();
    assert!(wd <= 4); // будний день

    // Sat,Sun 20:00
    let data = "[Timer]\nOnCalendar=Sat,Sun 20:00\n";
    let t = Timer::parse_from_str(data).unwrap();
    let cal = t.timer.on_calendar.as_ref().unwrap();
    let next = cal.next_after(from).unwrap();
    let wd = next.weekday().num_days_from_monday();
    assert!(wd >= 5); // выходной
    assert_eq!(next.hour(), 20);
}

#[test]
fn should_parse_and_load_timer_file() {
    // Создаём валидный .timer во временном файле и грузим через API
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.timer");
    let content = "[Timer]\nOnCalendar=Mon..Fri 22:30\nRandomizedDelaySec=10\n";
    std::fs::write(&path, content).unwrap();

    let t = Timer::load_from_file(&path).unwrap();
    assert!(t.timer.randomized_delay.is_some());

    // Проверяем, что next_after возвращает корректное время (22:30 в будний день)
    let from = dt(2025, 12, 16, 23, 0, 0); // уже позже 22:30 — ожидаем следующий будний день 22:30
    let cal = t.timer.on_calendar.as_ref().unwrap();
    let next = cal.next_after(from).unwrap();
    assert_eq!(next.hour(), 22);
    assert_eq!(next.minute(), 30);
    let wd = next.weekday().num_days_from_monday();
    assert!(wd <= 4);
}
