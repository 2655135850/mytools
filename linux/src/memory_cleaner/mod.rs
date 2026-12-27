//! 非特权内存整理。只将本进程分配器的空闲页归还系统。
use gtk::{glib, prelude::*};
use std::fs;

#[derive(Clone, Copy)]
struct Memory {
    total: u64,
    available: u64,
    resident: u64,
}
fn kb(text: &str, key: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
}
impl Memory {
    fn read() -> Option<Self> {
        let info = fs::read_to_string("/proc/meminfo").ok()?;
        let status = fs::read_to_string("/proc/self/status").ok()?;
        let total = kb(&info, "MemTotal:")?;
        if total == 0 {
            return None;
        }
        Some(Self {
            total,
            available: kb(&info, "MemAvailable:")?.min(total),
            resident: kb(&status, "VmRSS:")?,
        })
    }
}
fn mb(k: u64) -> String {
    format!("{:.1} MiB", k as f64 / 1024.)
}
pub(crate) fn open(app: &gtk::Application) {
    let Some((win, body)) = crate::app::tool_window(app, "memory_cleaner", "内存清理", 474, 328)
    else {
        return;
    };
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
    panel.style_context().add_class("panel");
    let title = gtk::Label::new(None);
    title.style_context().add_class("title-text");
    title.set_xalign(0.);
    let usage = gtk::ProgressBar::new();
    let detail = gtk::Label::new(None);
    detail.set_xalign(0.);
    panel.add(&title);
    panel.add(&usage);
    panel.add(&detail);
    body.add(&panel);
    let notice = gtk::Label::new(Some(
        "仅释放 PanTools 已空闲的分配器内存。保留剪贴板、其他程序和系统缓存。",
    ));
    notice.set_xalign(0.);
    notice.set_line_wrap(true);
    notice.style_context().add_class("muted");
    body.add(&notice);
    let result = gtk::Label::new(None);
    result.set_xalign(0.);
    body.add(&result);
    let btn = gtk::Button::with_label("释放本进程空闲内存");
    btn.style_context().add_class("primary");
    body.pack_end(&btn, false, false, 0);
    let update = move || {
        let Some(m) = Memory::read() else {
            title.set_text("无法读取系统内存");
            return;
        };
        let used = m.total - m.available;
        let f = used as f64 / m.total as f64;
        usage.set_fraction(f);
        title.set_text(&format!(
            "系统内存占用  {:.0}%    ·    {:.1} / {:.1} GiB",
            100. * f,
            used as f64 / 1048576.,
            m.total as f64 / 1048576.
        ));
        detail.set_text(&format!(
            "可用 {}     PanTools 驻留 {}",
            mb(m.available),
            mb(m.resident)
        ));
    };
    update();
    let tick = update.clone();
    let timer = std::cell::Cell::new(Some(glib::timeout_add_seconds_local(2, move || {
        tick();
        glib::ControlFlow::Continue
    })));
    win.connect_destroy(move |_| {
        if let Some(source) = timer.take() {
            source.remove()
        }
    });
    btn.connect_clicked(move |_| {
        let before = Memory::read();
        // glibc 按分配器持有情况决定是否可回收，实际驻留变化以 /proc 为准。
        unsafe {
            libc::malloc_trim(0);
        }
        if let (Some(a), Some(b)) = (before, Memory::read()) {
            result.set_text(&format!(
                "已整理    {} → {}    驻留下降 {}",
                mb(a.resident),
                mb(b.resident),
                mb(a.resident.saturating_sub(b.resident))
            ));
        } else {
            result.set_text("已请求整理，无法读取变化量")
        }
        update();
    });
    win.show_all();
}
#[test]
fn parses_real_meminfo_units() {
    let sample = "MemTotal:       100 kB\nMemAvailable:  23 kB\n";
    assert_eq!(kb(sample, "MemAvailable:"), Some(23));
    assert!(Memory::read().is_some_and(|m| m.available <= m.total && m.resident > 0));
}
