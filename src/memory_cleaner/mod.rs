//! 只在用户确认后整理内存。系统级操作和普通会话的工作集整理共用结果窗口。
mod native;
mod session;
mod window;

use crate::app::{config::ToolConfig, module::*};
use std::{
    cell::RefCell,
    thread::{self, JoinHandle},
};
use windows_sys::Win32::UI::Shell::IsUserAnAdmin;

use native::{Memory, memory};

pub struct MemoryCleaner;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    WorkingSets,
    FileCache,
    ModifiedPages,
    Standby,
    LowStandby,
    FlushVolumes,
    Registry,
    Combine,
}

impl Action {
    // 与 Mem Reduct 3.5.2 的手动清理顺序一致，默认跳过两项易引起卡顿的操作。
    const ORDER: [Self; 8] = [
        Self::WorkingSets,
        Self::FileCache,
        Self::ModifiedPages,
        Self::Standby,
        Self::LowStandby,
        Self::FlushVolumes,
        Self::Registry,
        Self::Combine,
    ];

    fn risky(self) -> bool {
        matches!(self, Self::ModifiedPages | Self::Standby)
    }

    fn allowed(self, admin: bool) -> bool {
        admin || self == Self::WorkingSets
    }

    fn spec(self) -> SettingSpec {
        let (key, label, description) = match self {
            Self::WorkingSets => (
                "working_sets",
                "进程工作集",
                "普通权限仅整理本次登录中可访问的进程",
            ),
            Self::FileCache => (
                "file_cache",
                "系统文件缓存",
                "缩减文件系统缓存占用的物理内存",
            ),
            Self::ModifiedPages => (
                "modified_pages",
                "已修改页面列表",
                "可能明显卡顿。将已修改的内存页写回磁盘",
            ),
            Self::Standby => (
                "standby",
                "全部备用列表",
                "可能明显卡顿。清空所有优先级的备用页",
            ),
            Self::LowStandby => (
                "low_standby",
                "低优先级备用列表",
                "仅清空优先级为 0 的备用页",
            ),
            Self::FlushVolumes => (
                "flush_volumes",
                "已修改文件缓存",
                "将本机固定卷的待写数据刷入磁盘",
            ),
            Self::Registry => ("registry", "注册表缓存", "将注册表缓存写回磁盘"),
            Self::Combine => ("combine", "合并相同内存页", "让系统合并内容相同的物理页"),
        };
        SettingSpec {
            key,
            label,
            description,
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(!self.risky()),
        }
    }

    fn label(self) -> &'static str {
        self.spec().label
    }
}

fn selected(cfg: &ToolConfig) -> Result<Vec<Action>, String> {
    let mut plan = Vec::new();
    for action in Action::ORDER {
        let spec = action.spec();
        let enabled = match cfg.settings.get(spec.key) {
            Some(value) => value
                .as_bool()
                .ok_or_else(|| format!("请检查「{}」开关", spec.label))?,
            None => !action.risky(),
        };
        if enabled {
            plan.push(action);
        }
    }
    if plan.is_empty() {
        return Err("请至少选择一项内存清理操作".into());
    }
    Ok(plan)
}

impl ToolModule for MemoryCleaner {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "memory_cleaner",
            name: "内存清理",
            description: "查看内存占用，整理进程工作集和系统缓存",
            keywords: &[
                "memory",
                "mem reduct",
                "memreduct",
                "ram",
                "ncql",
                "neicun",
                "释放内存",
            ],
            supports_quick_launch: true,
            default_quick_launch: true,
            default_hotkey: "",
        }
    }

    fn setting_specs(&self) -> Vec<SettingSpec> {
        Action::ORDER.into_iter().map(Action::spec).collect()
    }

    fn prepare_save(&self, next: &mut ToolConfig, _: &ToolConfig) -> Result<(), String> {
        if next.enabled {
            selected(next)?;
        }
        Ok(())
    }

    fn launch(&self, ctx: &LaunchContext<'_>) -> Result<(), String> {
        window::show(selected(ctx.tool_config)?, unsafe { IsUserAnAdmin() != 0 })
    }
}

#[derive(Clone)]
struct Report {
    summary: String,
    rows: Vec<(Action, bool, String)>,
}

fn summarize(
    done: usize,
    attempted: usize,
    before: Option<Memory>,
    after: Option<Memory>,
) -> String {
    if done == 0 {
        return format!("上次完成 0/{attempted} 项，请查看上方提示");
    }
    let result = format!("上次完成 {done}/{attempted} 项");
    let (Some(before), Some(after)) = (before, after) else {
        return result;
    };
    // 全机用量会随其他应用变化。失败或净占用增加时不能声称已释放内存。
    let delta = before.used().saturating_sub(after.used());
    if delta == 0 {
        format!("{result}，内存占用未下降")
    } else if delta < 1024 * 1024 {
        format!("{result}，占用下降不足 1 MiB")
    } else {
        format!("{result}，占用下降 {} MiB", delta / (1024 * 1024))
    }
}

fn run(
    plan: Vec<Action>,
    admin: bool,
    mut execute: impl FnMut(Action) -> Result<String, String>,
) -> Report {
    let before = memory();
    let rows: Vec<_> = plan
        .into_iter()
        .filter(|action| action.allowed(admin))
        .map(|action| match execute(action) {
            Ok(text) => (action, true, text),
            Err(error) => (action, false, error),
        })
        .collect();
    let done = rows.iter().filter(|row| row.1).count();
    Report {
        summary: summarize(done, rows.len(), before, memory()),
        rows,
    }
}

#[derive(Default)]
struct Job {
    worker: Option<JoinHandle<Report>>,
    report: Option<Report>,
    discard: bool,
}

thread_local! {
    static JOB: RefCell<Job> = RefCell::default();
}

// 由浮窗刷新时回收已完成的任务。关闭浮窗不阻塞清理，重新打开也不会并发执行。
fn busy() -> bool {
    JOB.with_borrow_mut(|job| {
        if job
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
            && let Some(worker) = job.worker.take()
        {
            let report = worker.join().unwrap_or_else(|_| Report {
                summary: "上次清理意外中断".into(),
                rows: Vec::new(),
            });
            if !job.discard {
                job.report = Some(report);
            }
        }
        job.worker.is_some()
    })
}

fn last_report() -> Option<Report> {
    JOB.with_borrow(|job| job.report.clone())
}

fn start(plan: Vec<Action>, admin: bool) -> Result<(), String> {
    if busy() {
        return Err("正在清理，请稍候".into());
    }
    if !plan.iter().any(|action| action.allowed(admin)) {
        return Err("当前权限下没有可执行的项目".into());
    }
    let worker = thread::Builder::new()
        .name("memory-cleaner".into())
        .spawn(move || {
            run(plan, admin, |action| {
                if admin {
                    native::execute(action)
                } else {
                    session::trim_working_sets()
                }
            })
        })
        .map_err(|_| "无法启动内存清理线程")?;
    JOB.replace(Job {
        worker: Some(worker),
        ..Job::default()
    });
    Ok(())
}

pub(crate) fn config_changed() {
    window::close();
    JOB.with_borrow_mut(|job| {
        job.report = None;
        job.discard = true;
    });
}

pub(crate) fn shutdown() {
    window::close();
    if let Some(worker) = JOB.take().worker {
        let _ = worker.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    #[test]
    fn manual_defaults_match_the_six_selected_actions() {
        let specs = MemoryCleaner.setting_specs();
        assert_eq!(specs.len(), 8);
        let defaults = vec![
            WorkingSets,
            FileCache,
            LowStandby,
            FlushVolumes,
            Registry,
            Combine,
        ];
        assert_eq!(selected(&ToolConfig::default()).unwrap(), defaults);
        let mut cfg = ToolConfig::default();
        for (action, spec) in Action::ORDER.into_iter().zip(specs) {
            assert_eq!(spec.default, SettingValue::Bool(defaults.contains(&action)));
            cfg.settings.insert(spec.key.into(), false.into());
        }
        assert_eq!(cfg.settings.len(), 8);
        assert!(
            MemoryCleaner
                .prepare_save(&mut cfg, &ToolConfig::default())
                .is_err()
        );
        cfg.enabled = false;
        assert!(
            MemoryCleaner
                .prepare_save(&mut cfg, &ToolConfig::default())
                .is_ok()
        );
        cfg.settings.insert("standby".into(), true.into());
        assert_eq!(selected(&cfg).unwrap(), [Standby]);
        cfg.settings.insert("modified_pages".into(), "true".into());
        assert!(selected(&cfg).is_err());
    }

    #[test]
    fn unprivileged_run_skips_system_operations_and_failed_steps_do_not_stop_later_ones() {
        let report = run(Action::ORDER.to_vec(), false, |a| {
            assert_eq!(a, WorkingSets);
            Ok("已整理".into())
        });
        assert_eq!(report.rows.len(), 1);
        assert!(start(vec![FileCache], false).is_err());
        let report = run(Action::ORDER.to_vec(), true, |a| {
            if a == FileCache {
                Err("权限不足".into())
            } else {
                Ok("完成".into())
            }
        });
        assert_eq!(
            report.rows.iter().map(|row| row.0).collect::<Vec<_>>(),
            Action::ORDER
        );
        assert!(!report.rows[1].1);
        assert!(report.summary.contains("7/8"));
    }

    #[test]
    fn reports_only_observed_reductions_for_successful_work() {
        let sample = |n| {
            Some(Memory {
                total: 4 << 30,
                available: n * 1024u64 * 1024,
            })
        };
        assert!(summarize(1, 1, sample(10), sample(50)).contains("40 MiB"));
        assert!(summarize(1, 1, sample(50), sample(10)).contains("未下降"));
        assert!(!summarize(0, 1, sample(10), sample(50)).contains("MiB"));
        assert!(!summarize(1, 1, None, sample(50)).contains("MiB"));
    }

    #[test]
    fn repeated_launch_cannot_overlap_or_restore_stale_results() {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            rx.recv().unwrap();
            run(vec![WorkingSets], false, |_| Ok("完成".into()))
        });
        JOB.with_borrow_mut(|job| job.worker = Some(worker));
        assert!(busy());
        assert!(start(vec![WorkingSets], false).is_err());
        config_changed();
        tx.send(()).unwrap();
        while busy() {
            thread::yield_now();
        }
        assert!(last_report().is_none());
    }
}
