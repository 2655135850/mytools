//! 动画期间由计时线程按截止时间通知主线程。只允许一帧待处理，空闲时阻塞等待。
use std::{
    sync::mpsc::{self, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub(super) const FRAME: u32 = WM_APP + 34;

pub(super) struct Frames {
    request: Option<Sender<Instant>>,
    worker: Option<JoinHandle<()>>,
    interval: Duration,
    deadline: Option<Instant>,
}

impl Frames {
    pub fn new(hwnd: HWND, fps: u32) -> Option<Self> {
        let (request, queue) = mpsc::channel::<Instant>();
        let handle = hwnd as usize;
        let worker = thread::Builder::new()
            .name("PanTools.Frame".into())
            .spawn(move || {
                while let Ok(deadline) = queue.recv() {
                    thread::sleep(deadline.saturating_duration_since(Instant::now()));
                    // 只发无指针的消息。面板销毁 HWND 前会先结束计时线程。
                    if unsafe { PostMessageW(handle as HWND, FRAME, 0, 0) } == 0 {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            request: Some(request),
            worker: Some(worker),
            interval: Duration::from_secs_f64(1. / fps as f64),
            deadline: None,
        })
    }

    pub fn running(&self) -> bool {
        self.deadline.is_some()
    }

    pub fn schedule(&mut self) -> bool {
        let now = Instant::now();
        // 正常帧沿用原时间线，渲染耗时不叠加到间隔中。落后时跳过错过的帧。
        let next = self.deadline.map_or(now + self.interval, |last| {
            let elapsed = now.saturating_duration_since(last).as_nanos();
            now + self.interval - Duration::from_nanos((elapsed % self.interval.as_nanos()) as u64)
        });
        self.deadline = self
            .request
            .as_ref()
            .and_then(|tx| tx.send(next).ok())
            .map(|_| next);
        self.running()
    }

    pub fn stop(&mut self) {
        self.deadline = None;
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.request.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
