//! 本地待办。按本机日历和分钟处理，重复任务保留本地时分。
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::HashSet,
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

// 对齐 Windows EDIT 控件的 UTF-16 长度单位。
pub(super) const TITLE_LIMIT: usize = 256;
pub(super) const SOURCE_LIMIT: usize = 4096;
pub(super) const NOTES_LIMIT: usize = 32768;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_TASKS: usize = 10_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    #[default]
    Open,
    Waiting,
    Done,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Repeat {
    #[default]
    None,
    Daily,
    Weekly,
    Monthly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Today,
    Overdue,
    Waiting,
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub id: u64,
    pub title: String,
    pub source: String,
    pub notes: String,
    pub due: String,
    pub status: Status,
    pub repeat: Repeat,
    pub reminded: bool,
}

impl Task {
    fn pending(&self) -> bool {
        self.status != Status::Done && !self.due.is_empty() && !self.reminded
    }

    fn needs_reminder(&self, now: &str) -> bool {
        self.pending() && self.due.as_str() <= now
    }

    pub(super) fn overdue(&self, now: &str) -> bool {
        self.status != Status::Done && !self.due.is_empty() && self.due.as_str() < now
    }

    fn check(&self) -> Result<(), String> {
        if self.title.trim().is_empty() || self.title.contains(['\r', '\n']) {
            return Err("请填写单行待办标题".into());
        }
        for (name, text, limit) in [
            ("标题", &self.title, TITLE_LIMIT),
            ("来源", &self.source, SOURCE_LIMIT),
            ("备注", &self.notes, NOTES_LIMIT),
        ] {
            if text.contains('\0') || text.encode_utf16().count() > limit {
                return Err(format!("{name}含无效字符或超过 {limit} 个 UTF-16 单元"));
            }
        }
        if self.due.is_empty() {
            if self.repeat != Repeat::None {
                return Err("请为重复待办勾选到期提醒".into());
            }
        } else {
            parse_stamp(&self.due)?;
        }
        Ok(())
    }

    fn matches(&self, words: &[String]) -> bool {
        if words.is_empty() {
            return true;
        }
        let fields = [&self.title, &self.source, &self.notes].map(|s| s.to_lowercase());
        words
            .iter()
            .all(|word| fields.iter().any(|s| s.contains(word)))
    }
}

fn local_time() -> SYSTEMTIME {
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    t
}

pub(super) fn stamp(t: &SYSTEMTIME) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute
    )
}

pub(super) fn now() -> String {
    stamp(&local_time())
}

fn remaining_ms(t: &SYSTEMTIME) -> u32 {
    60_000u32
        .saturating_sub(u32::from(t.wSecond) * 1000 + u32::from(t.wMilliseconds))
        .max(1)
}

pub(super) fn next_minute_ms() -> u32 {
    remaining_ms(&local_time())
}

// 仅用已验证的本地时间计算。跨小时先在整点校时，避免将夏令时切换当作固定时长。
pub(super) fn reminder_delay_ms(due: &str) -> u32 {
    delay_at(due, &local_time())
}

fn delay_at(due: &str, t: &SYSTEMTIME) -> u32 {
    let now = stamp(t);
    if due <= now.as_str() {
        // 首次启动或补检时留给宿主消息循环处理，不在设置保存过程中发送通知。
        return 100;
    }
    let target = if due.get(..13) == now.get(..13) {
        due.get(14..).and_then(number).unwrap_or(60)
    } else {
        60
    };
    target.saturating_sub(u32::from(t.wMinute) + 1) * 60_000 + remaining_ms(t)
}

const INVALID_TIME: &str = "到期时间无效，请重新选择日期和时间";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Date {
    year: u32,
    month: u32,
    day: u32,
}

impl Date {
    fn parse(text: &str) -> Option<Self> {
        if text.len() != 10 || !text.is_ascii() || &text[4..5] != "-" || &text[7..8] != "-" {
            return None;
        }
        let date = Self {
            year: number(&text[..4])?,
            month: number(&text[5..7])?,
            day: number(&text[8..])?,
        };
        (date.year != 0 && (1..=date.month_len()).contains(&date.day)).then_some(date)
    }

    fn month_len(self) -> u32 {
        match self.month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if self.year.is_multiple_of(400)
                || self.year.is_multiple_of(4) && !self.year.is_multiple_of(100) =>
            {
                29
            }
            2 => 28,
            _ => 0,
        }
    }

    fn ordinal(self) -> u32 {
        let y = self.year - 1;
        let months = (1..self.month)
            .map(|month| Self { month, ..self }.month_len())
            .sum::<u32>();
        365 * y + y / 4 - y / 100 + y / 400 + months + self.day
    }

    fn next_month(self) -> Self {
        Self {
            year: self.year + u32::from(self.month == 12),
            month: self.month % 12 + 1,
            day: 1,
        }
    }

    // 仅需移动至多一周，最多跨一个月界。
    fn plus_days(mut self, days: u32) -> Self {
        let remaining = self.month_len() - self.day;
        if days > remaining {
            self = self.next_month();
            self.day = days - remaining;
        } else {
            self.day += days;
        }
        self
    }

    fn at(self, (hour, minute): (u16, u16)) -> Result<SYSTEMTIME, String> {
        if self.year > 9999 {
            return Err("到期时间超出支持的日期范围".into());
        }
        Ok(SYSTEMTIME {
            wYear: self.year as u16,
            wMonth: self.month as u16,
            wDay: self.day as u16,
            wHour: hour,
            wMinute: minute,
            wDayOfWeek: 0,
            wSecond: 0,
            wMilliseconds: 0,
        })
    }
}

fn number(text: &str) -> Option<u32> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_stamp(text: &str) -> Result<(Date, (u16, u16)), String> {
    let (day, time) = text.split_once(' ').ok_or(INVALID_TIME)?;
    let date = Date::parse(day).ok_or(INVALID_TIME)?;
    if time.len() != 5 || !time.is_ascii() || &time[2..3] != ":" {
        return Err(INVALID_TIME.into());
    }
    let hour = number(&time[..2]).filter(|&n| n < 24).ok_or(INVALID_TIME)?;
    let minute = number(&time[3..]).filter(|&n| n < 60).ok_or(INVALID_TIME)?;
    Ok((date, (hour as u16, minute as u16)))
}

pub(super) fn parse_time(text: &str) -> Result<SYSTEMTIME, String> {
    let (date, time) = parse_stamp(text)?;
    date.at(time)
}

// 未勾选时只预览下一整点，避免刚启用提醒就已过期。
pub(super) fn next_hour(current: &str) -> Result<SYSTEMTIME, String> {
    let (date, (hour, _)) = parse_stamp(current)?;
    date.plus_days(u32::from(hour == 23))
        .at(((hour + 1) % 24, 0))
}

fn next_due(due: &str, repeat: Repeat, current: &str) -> Result<String, String> {
    let (date, time) = parse_stamp(due)?;
    let (today, clock) = parse_stamp(current)?;
    // 跳过已经错过的周期，提前完成也至少向后推进一期。
    let next = match repeat {
        Repeat::Daily | Repeat::Weekly => {
            let stride = if repeat == Repeat::Daily { 1 } else { 7 };
            let base = today.max(date);
            let elapsed = (base.ordinal() - date.ordinal()) % stride;
            if base == date || elapsed != 0 || time <= clock {
                base.plus_days(stride - elapsed)
            } else {
                base
            }
        }
        Repeat::Monthly => {
            // 月末任务继续落在月末，其他任务在短月内取最接近的有效日。
            let in_month = |month: Date| Date {
                day: if date.day == date.month_len() {
                    month.month_len()
                } else {
                    date.day.min(month.month_len())
                },
                ..month
            };
            let candidate = in_month(today.max(date.next_month()));
            if (candidate, time) <= (today, clock) {
                in_month(candidate.next_month())
            } else {
                candidate
            }
        }
        Repeat::None => return Err("待办未设置重复周期".into()),
    };
    Ok(stamp(&next.at(time)?))
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Records {
    next_id: u64,
    tasks: Vec<Task>,
}

impl Records {
    fn read(path: &Path) -> Result<Self, String> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    next_id: 1,
                    tasks: Vec::new(),
                });
            }
            Err(e) => return Err(format!("无法打开待办文件 {}：{e}", path.display())),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("读取待办失败：{e}"))?;
        if bytes.len() > MAX_BYTES {
            return Err("待办文件超过 8 MiB，已保留原文件".into());
        }
        let records: Self = serde_json::from_slice(&bytes)
            .map_err(|e| format!("待办文件格式错误（第 {} 行），已保留原文件", e.line()))?;
        if records.next_id == 0 || records.tasks.len() > MAX_TASKS {
            return Err("待办编号无效或数量超过上限".into());
        }
        let mut seen = HashSet::new();
        for t in &records.tasks {
            if t.id == 0 || t.id >= records.next_id || !seen.insert(t.id) {
                return Err("待办编号无效或重复，已保留原文件".into());
            }
            t.check()?;
        }
        Ok(records)
    }
}

pub(super) struct Store {
    path: PathBuf,
    data: Records,
}

impl Store {
    pub(super) fn open(path: PathBuf) -> Result<Self, String> {
        Ok(Self {
            data: Records::read(&path)?,
            path,
        })
    }

    pub(super) fn get(&self, id: u64) -> Option<&Task> {
        self.data.tasks.iter().find(|t| t.id == id)
    }

    pub(super) fn next_reminder(&self) -> Option<&str> {
        self.data
            .tasks
            .iter()
            .filter(|t| t.pending())
            .map(|t| t.due.as_str())
            .min()
    }

    #[cfg(test)]
    pub(super) fn has_pending(&self) -> bool {
        self.next_reminder().is_some()
    }

    pub(super) fn list(&self, filter: Filter, query: &str, now: &str) -> Vec<&Task> {
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut rows: Vec<_> = self
            .data
            .tasks
            .iter()
            .filter(|task| {
                let selected = match filter {
                    Filter::All => true,
                    Filter::Today => {
                        task.status != Status::Done
                            && !task.due.is_empty()
                            && task.due.get(..10) == now.get(..10)
                    }
                    Filter::Overdue => task.overdue(now),
                    Filter::Waiting => task.status == Status::Waiting,
                    Filter::Done => task.status == Status::Done,
                };
                selected && task.matches(&words)
            })
            .collect();
        rows.sort_unstable_by_key(|t| {
            (
                t.status == Status::Done,
                t.due.is_empty(),
                t.due.as_str(),
                Reverse(t.id),
            )
        });
        rows
    }

    pub(super) fn save(&mut self, task: Task) -> Result<u64, String> {
        self.save_at(task, &now())
    }

    fn save_at(&mut self, mut task: Task, current: &str) -> Result<u64, String> {
        task.check()?;
        task.title = task.title.trim().to_owned();
        task.reminded = false;
        let mut next = self.data.clone();
        let id = if task.id == 0 { next.next_id } else { task.id };
        if task.id == 0 {
            if next.tasks.len() >= MAX_TASKS {
                return Err("待办最多保存 10000 项".into());
            }
            task.id = id;
            next.next_id = id.checked_add(1).ok_or("待办编号已用尽")?;
            next.tasks.push(task);
        } else {
            let old = next
                .tasks
                .iter_mut()
                .find(|t| t.id == task.id)
                .ok_or("待办已不存在")?;
            if old.status != Status::Done
                && task.status == Status::Done
                && task.repeat != Repeat::None
            {
                task.due = next_due(&task.due, task.repeat, current)?;
                task.status = Status::Open;
            } else if old.status != Status::Done
                && task.status != Status::Done
                && old.due == task.due
            {
                task.reminded = old.reminded;
            }
            *old = task;
        }
        self.commit(next)?;
        Ok(id)
    }

    pub(super) fn delete(&mut self, id: u64) -> Result<(), String> {
        let mut next = self.data.clone();
        next.tasks.retain(|t| t.id != id);
        if next.tasks.len() == self.data.tasks.len() {
            return Err("待办已不存在".into());
        }
        self.commit(next)
    }

    pub(super) fn due(&self, now: &str) -> Vec<&Task> {
        let mut batch: Vec<_> = self
            .data
            .tasks
            .iter()
            .filter(|t| t.needs_reminder(now))
            .collect();
        batch.sort_unstable_by_key(|t| (&t.due, t.id));
        batch
    }

    // 只有系统托盘接受通知后才记录已提醒。投递失败时保留原始待办，供下次重试。
    pub(super) fn mark_due(&mut self, now: &str) -> Result<(), String> {
        parse_stamp(now)?;
        let mut next = self.data.clone();
        for task in &mut next.tasks {
            if task.needs_reminder(now) {
                task.reminded = true;
            }
        }
        self.commit(next)
    }

    fn commit(&mut self, next: Records) -> Result<(), String> {
        if next == self.data {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(&next).map_err(|e| format!("无法编码待办：{e}"))?;
        if bytes.len() > MAX_BYTES {
            return Err("待办文件将超过 8 MiB，请删减部分内容".into());
        }
        // 打开后文件可能已被外部编辑或损坏，遇到变化保留两边的原数据。
        if Records::read(&self.path)? != self.data {
            return Err("待办文件已被其他程序修改，请重新加载".into());
        }
        let dir = self.path.parent().ok_or("待办文件路径无效")?;
        fs::create_dir_all(dir).map_err(|e| format!("无法创建待办目录：{e}"))?;
        let temp = dir.join(format!(
            "tasks-{}-{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut file = File::create_new(&temp).map_err(|e| format!("无法新建待办临时文件：{e}"))?;
        let result = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = result.and_then(|_| fs::rename(&temp, &self.path)) {
            let _ = fs::remove_file(temp);
            return Err(format!("保存待办失败：{e}"));
        }
        self.data = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    const NOW: &str = "2026-12-31 11:10";

    fn task(title: &str, due: &str, status: Status) -> Task {
        Task {
            title: title.into(),
            due: due.into(),
            status,
            ..Task::default()
        }
    }

    fn with_store(case: &str, test: impl FnOnce(&mut Store)) {
        let dir =
            Path::new(env!("OUT_DIR")).join(format!("todo-test-{case}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("tasks.json");
        let mut store = Store::open(path.clone()).unwrap();
        assert!(!store.has_pending());
        assert!(store.due(NOW).is_empty());
        assert!(!path.exists());
        test(&mut store);
        fs::remove_file(path).unwrap();
        // 临时文件未清理也会使测试失败。
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn local_minutes_and_strict_calendar() {
        assert!(parse_stamp(&now()).is_ok());
        for text in ["2024-02-29 00:01", "2000-02-29 23:59", NOW] {
            assert_eq!(stamp(&parse_time(text).unwrap()), text);
        }
        for text in [
            "0000-01-01 09:00",
            "2100-02-29 09:00",
            "2026-02-29 09:00",
            "2026-12-32 09:00",
            "2026-13-01 09:00",
            "2026-01-00 09:00",
            "2026-1-01 09:00",
            "+123-01-01 09:00",
            "2026-12-31 9:00",
            "2026-12-31 24:00",
            "2026-12-31 05:60",
            "2026-12-31",
            "明天3点",
            "明天 15:00",
            "15:00",
        ] {
            assert!(parse_time(text).is_err(), "{text}");
        }
        for (current, expected) in [
            (NOW, "2026-12-31 12:00"),
            ("2024-02-28 23:59", "2024-02-29 00:00"),
            ("2026-12-31 23:00", "2027-01-01 00:00"),
        ] {
            assert_eq!(stamp(&next_hour(current).unwrap()), expected);
        }
    }

    #[test]
    fn reminder_uses_the_due_minute_or_next_hour_for_local_clock_changes() {
        let t = SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: 31,
            wHour: 23,
            wMinute: 57,
            wSecond: 45,
            wMilliseconds: 250,
            wDayOfWeek: 4,
        };
        assert_eq!(delay_at("2026-12-31 22:00", &t), 100);
        assert_eq!(delay_at("2026-12-31 23:57", &t), 100);
        assert_eq!(delay_at("2026-12-31 23:58", &t), 14_750);
        assert_eq!(delay_at("2026-12-31 23:59", &t), 74_750);
        assert_eq!(delay_at("2027-01-01 00:00", &t), 134_750);
        assert_eq!(delay_at("2027-03-02 23:57", &t), 134_750);
    }

    #[test]
    fn dates_use_local_minutes() {
        assert!(parse_stamp(&now()).is_ok());
        assert!(parse_stamp("2026-02-29 08:00").is_err());
        assert_eq!(
            stamp(&next_hour("2024-02-28 23:10").unwrap()),
            "2024-02-29 00:00"
        );
    }

    #[test]
    fn late_or_early_completion_advances_a_full_period_and_keeps_local_time() {
        use Repeat::*;
        for (repeat, due, at, expected) in [
            (Daily, "2020-03-01 12:00", NOW, "2026-12-31 12:00"),
            (Daily, NOW, NOW, "2027-01-01 11:10"),
            (Weekly, "2026-12-10 13:00", NOW, "2026-12-31 13:00"),
            (Weekly, "2026-12-16 10:00", NOW, "2027-01-06 10:00"),
            (Weekly, "2027-01-01 14:00", NOW, "2027-01-08 14:00"),
            (
                Monthly,
                "2024-01-31 10:00",
                "2024-01-31 09:00",
                "2024-02-29 10:00",
            ),
            (
                Monthly,
                "2024-02-29 10:00",
                "2024-03-15 16:00",
                "2024-03-31 10:00",
            ),
            (
                Monthly,
                "2024-01-30 13:00",
                "2026-12-30 14:00",
                "2027-01-30 13:00",
            ),
        ] {
            assert_eq!(next_due(due, repeat, at).unwrap(), expected);
        }
        assert!(next_due("9999-12-31 12:00", Monthly, NOW).is_err());
    }

    #[test]
    fn filter_sort_and_search_across_fields() {
        use Status::*;
        with_store("filters", |s| {
            let mut waiting = task("Review", "2026-12-31 10:00", Waiting);
            waiting.source = "小张".into();
            waiting.notes = "检查 API".into();
            for item in [
                task("无日期", "", Open),
                task("完成", "2026-12-31 09:00", Done),
                task("刚到期", NOW, Open),
                task("明年", "2027-01-01 09:00", Open),
                waiting,
            ] {
                s.save(item).unwrap();
            }
            let ids = |filter, query| {
                s.list(filter, query, NOW)
                    .into_iter()
                    .map(|t| t.id)
                    .collect::<Vec<_>>()
            };
            assert_eq!(ids(Filter::All, ""), [5, 3, 4, 1, 2]);
            assert_eq!(ids(Filter::All, "review 张 api"), [5]);
            assert!(ids(Filter::All, "review 李").is_empty());
            assert_eq!(ids(Filter::Today, ""), [5, 3]);
            assert_eq!(ids(Filter::Overdue, ""), [5]);
            assert_eq!(ids(Filter::Waiting, ""), [5]);
            assert_eq!(ids(Filter::Done, ""), [2]);
        });
    }

    #[test]
    fn reminders_survive_reload_and_reset_only_for_a_new_deadline_or_reopening() {
        use Status::*;
        with_store("remind", |s| {
            let id = s.save(task("回信", NOW, Waiting)).unwrap();
            let repeat = s
                .save(Task {
                    repeat: Repeat::Daily,
                    ..task("每日例会", "2026-12-30 10:00", Open)
                })
                .unwrap();
            s.save(task("完成", NOW, Done)).unwrap();
            assert_eq!(s.next_reminder(), Some("2026-12-30 10:00"));
            let batch = s.due(NOW);
            assert_eq!(batch.iter().map(|t| t.id).collect::<Vec<_>>(), [repeat, id]);
            s.mark_due(NOW).unwrap();
            assert!(!s.has_pending());
            let mut s = Store::open(s.path.clone()).unwrap();
            assert!(s.due(NOW).is_empty());
            let mut item = s.get(id).unwrap().clone();
            item.title = "跟进".into();
            item.status = Open;
            item.reminded = false;
            s.save(item.clone()).unwrap();
            assert!(!s.has_pending());
            item.status = Done;
            s.save(item.clone()).unwrap();
            item.status = Open;
            s.save(item.clone()).unwrap();
            assert_eq!(s.due(NOW).len(), 1);
            s.mark_due(NOW).unwrap();
            item.due = "2027-01-01 00:00".into();
            s.save(item).unwrap();
            assert!(s.has_pending());
            let mut meeting = s.get(repeat).unwrap().clone();
            meeting.status = Done;
            assert_eq!(s.save_at(meeting, NOW).unwrap(), repeat);
            let next = s.get(repeat).unwrap();
            assert_eq!(next.status, Open);
            assert_eq!(next.due, "2027-01-01 10:00");
            assert!(!next.reminded);
            assert_eq!(s.next_reminder(), Some("2027-01-01 00:00"));
            assert!(s.due(NOW).is_empty());
            s.delete(repeat).unwrap();
            let mut s = Store::open(s.path.clone()).unwrap();
            assert!(s.get(repeat).is_none());
            assert!(s.save(task("新增", "", Open)).unwrap() > repeat);
        });
    }

    #[test]
    fn failed_replacement_preserves_disk_and_memory_for_retry() {
        with_store("rollback", |s| {
            let id = s.save(task("测试", NOW, Status::Open)).unwrap();
            let original = fs::read(&s.path).unwrap();
            let lock = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&s.path)
                .unwrap();
            assert!(s.due("2026-12-31 09:00").is_empty());
            assert!(s.mark_due(NOW).is_err());
            assert!(s.delete(id).is_err());
            assert!(s.save(task("插入", "", Status::Open)).is_err());
            assert!(s.has_pending());
            assert_eq!(s.data.tasks.len(), 1);
            assert_eq!(fs::read(&s.path).unwrap(), original);
            drop(lock);
            s.mark_due(NOW).unwrap();
            assert!(!s.has_pending());
        });
    }

    #[test]
    fn rejects_corrupt_or_oversized_data_without_replacing_it() {
        with_store("invalid", |s| {
            for title in [
                String::new(),
                "两\n行".into(),
                "🧰".repeat(TITLE_LIMIT / 2 + 1),
            ] {
                assert!(s.save(task(&title, "", Status::Open)).is_err());
            }
            assert!(
                s.save(Task {
                    repeat: Repeat::Weekly,
                    ..task("重复", "", Status::Open)
                })
                .is_err()
            );
            let id = s.save(task("有效", NOW, Status::Open)).unwrap();
            let mut duplicate = s.data.clone();
            duplicate.tasks.push(duplicate.tasks[0].clone());
            for damaged in [
                Vec::new(),
                b"{}".to_vec(),
                serde_json::to_vec(&duplicate).unwrap(),
            ] {
                fs::write(&s.path, &damaged).unwrap();
                assert!(Store::open(s.path.clone()).is_err());
                assert!(s.delete(id).is_err());
                assert_eq!(fs::read(&s.path).unwrap(), damaged);
            }
            File::create(&s.path)
                .unwrap()
                .set_len(MAX_BYTES as u64 + 1)
                .unwrap();
            assert!(Store::open(s.path.clone()).is_err());
        });
    }
}
