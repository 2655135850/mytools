//! 从 ScreenCast 门户授权的 PipeWire 连接中取一帧。仅在后台线程调用。
use std::{
    io::{self, Read},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(8);
const MAX_PNG: usize = 128 * 1024 * 1024;
const MAX_PIXELS: u64 = 40 * 1024 * 1024;
const CANCELLED: &str = "已取消截图";
const INVALID: &str = "未收到完整的屏幕图片，请重新选择共享画面";

pub(super) fn capture(
    remote: OwnedFd,
    node: u32,
    stop: &CancellationToken,
) -> Result<Vec<u8>, String> {
    if stop.is_cancelled() {
        return Err(CANCELLED.into());
    }
    // 0 是 PipeWire 核心对象，u32::MAX 会匹配任意节点。
    if matches!(node, 0 | u32::MAX) {
        return Err("授权的屏幕节点无效".into());
    }
    let mut cmd = launcher();
    cmd.arg("pipewiresrc");
    add_source_fd(&mut cmd, remote)?;
    cmd.arg(format!("path={node}"));
    single_frame(cmd, stop)
}

fn add_source_fd(cmd: &mut Command, remote: OwnedFd) -> Result<(), String> {
    // 独立的 CLOEXEC 副本避开标准流，父进程及其他并发启动的程序不会继承它。
    let stream = remote
        .try_clone()
        .map_err(|e| format!("无法复制屏幕连接，{e}"))?;
    drop(remote);
    cmd.arg(format!("fd={}", stream.as_raw_fd()));
    // SAFETY: pre_exec 在 fork 后的子进程执行，只对捕获的独立描述符调用 fcntl。
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(stream.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

fn launcher() -> Command {
    let mut cmd = Command::new("/usr/bin/gst-launch-1.0");
    cmd.args([
        "-q",
        "--gst-disable-registry-update",
        "--gst-disable-registry-fork",
    ])
    .env_remove("GST_DEBUG_FILE")
    .env_remove("GST_DEBUG_DUMP_DOT_DIR")
    .env_remove("GST_DEBUG")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    // 父进程在授权后立即退出时，传输中的子进程也必须关闭。
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: 仅限制子进程，传给 setrlimit 的结构体在调用期间有效。
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            let memory = libc::rlimit {
                rlim_cur: 2 * 1024 * 1024 * 1024,
                rlim_max: 2 * 1024 * 1024 * 1024,
            };
            let no_dump = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_AS, &memory) < 0
                || libc::setrlimit(libc::RLIMIT_CORE, &no_dump) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd
}

fn single_frame(mut cmd: Command, stop: &CancellationToken) -> Result<Vec<u8>, String> {
    cmd.args([
        "num-buffers=1",
        "!",
        "videoconvert",
        "!",
        "video/x-raw,format=RGB,width=(int)[1,16384],height=(int)[1,16384]",
        "!",
        "pngenc",
        "snapshot=true",
        "compression-level=1",
        "!",
        "fdsink",
        "fd=1",
        "sync=false",
    ]);
    run(cmd, stop)
}

fn run(mut cmd: Command, stop: &CancellationToken) -> Result<Vec<u8>, String> {
    if stop.is_cancelled() {
        return Err(CANCELLED.into());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 GStreamer 截图，{e}"))?;
    drop(cmd);
    let result = read_png(
        child.stdout.take().expect("stdout 已设为管道"),
        stop,
        TIMEOUT,
    );
    // 收齐 PNG 后无需等待源再次刷新。取消、超时、读失败也都在这里关闭并回收。
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn read_png(
    mut pipe: impl Read + AsRawFd,
    stop: &CancellationToken,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let mut data = Vec::new();
    let mut buf = [0; 64 * 1024];
    data.try_reserve_exact(buf.len())
        .map_err(|_| "无法分配截图内存")?;
    let mut fd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        if stop.is_cancelled() {
            return Err(CANCELLED.into());
        }
        if start.elapsed() >= timeout {
            return Err("等待屏幕画面超时，请重新截图".into());
        }
        // SAFETY: poll 只借用一个有效描述符。管道只有当前读取者，检查可读后再读。
        match unsafe { libc::poll(&mut fd, 1, 40) } {
            -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => continue,
            -1 => return Err("无法等待读取屏幕图片".into()),
            0 => continue,
            _ => {}
        }
        let count = match pipe.read(&mut buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("无法读取屏幕图片，{e}")),
            Ok(0) if data.is_empty() => {
                return Err(
                    "未取得屏幕画面，请检查共享授权和 GStreamer 的 PipeWire、PNG 插件".into(),
                );
            }
            Ok(0) => return Err(INVALID.into()),
            Ok(n) => n,
        };
        if count > MAX_PNG - data.len() {
            return Err("截图超过 128 MiB，请选择较小的屏幕区域".into());
        }
        data.try_reserve(count).map_err(|_| "无法分配截图内存")?;
        data.extend_from_slice(&buf[..count]);
        if data.len() >= 24 && data.len() - count < 24 {
            if !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
                return Err(INVALID.into());
            }
            let width = u32::from_be_bytes(data[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(data[20..24].try_into().unwrap());
            if !(1..=16384).contains(&width)
                || !(1..=16384).contains(&height)
                || u64::from(width) * u64::from(height) > MAX_PIXELS
            {
                return Err("截图尺寸超限，请选择单个显示器或较小窗口".into());
            }
        }
        if stop.is_cancelled() {
            return Err(CANCELLED.into());
        }
        if data.len() > 57 && data.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82") {
            return Ok(data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::net::UnixStream};

    #[test]
    fn invalid_nodes_and_cancelled_captures_do_not_start_gstreamer() {
        let stop = CancellationToken::new();
        for node in [0, u32::MAX] {
            let (remote, _) = UnixStream::pair().unwrap();
            assert!(
                capture(remote.into(), node, &stop)
                    .unwrap_err()
                    .contains("节点")
            );
        }
        stop.cancel();
        let (remote, _) = UnixStream::pair().unwrap();
        assert_eq!(capture(remote.into(), 1, &stop).unwrap_err(), CANCELLED);
    }

    #[test]
    fn missing_frames_can_time_out_or_be_cancelled() {
        let (reader, _writer) = UnixStream::pair().unwrap();
        let stop = CancellationToken::new();
        assert!(
            read_png(
                reader.try_clone().unwrap(),
                &stop,
                Duration::from_millis(10)
            )
            .unwrap_err()
            .contains("超时")
        );
        let cancel = stop.clone();
        let task = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            cancel.cancel();
        });
        assert_eq!(read_png(reader, &stop, TIMEOUT).unwrap_err(), CANCELLED);
        task.join().unwrap();
    }

    #[test]
    fn rejects_oversized_or_truncated_png() {
        for (side, error) in [(9600u32, "尺寸超限"), (1, INVALID)] {
            let (reader, mut writer) = UnixStream::pair().unwrap();
            writer.write_all(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
            writer.write_all(&side.to_be_bytes().repeat(2)).unwrap();
            drop(writer);
            assert!(
                read_png(reader, &CancellationToken::new(), TIMEOUT)
                    .unwrap_err()
                    .contains(error)
            );
        }
    }

    #[test]
    #[ignore = "需要 GStreamer 的 videotestsrc、videoconvert 和 pngenc 插件"]
    fn gstreamer_single_frame() {
        use gtk::{gdk_pixbuf::PixbufLoader, prelude::*};
        let mut cmd = launcher();
        cmd.args(["videotestsrc", "pattern=black"]);
        let bytes = single_frame(cmd, &CancellationToken::new()).unwrap();
        let loader = PixbufLoader::new();
        loader.write(&bytes).unwrap();
        loader.close().unwrap();
        let image = loader.pixbuf().unwrap();
        assert!(image.width() > 0 && image.height() > 0);

        // 用本地套接字验证与门户相同的子进程描述符传递，不需要桌面授权。
        let (remote, mut writer) = UnixStream::pair().unwrap();
        writer
            .set_write_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        writer.write_all(&bytes).unwrap();
        drop(writer);
        let mut cmd = launcher();
        cmd.arg("fdsrc");
        add_source_fd(&mut cmd, remote.into()).unwrap();
        cmd.args(["!", "fdsink", "fd=1", "sync=false"]);
        assert_eq!(run(cmd, &CancellationToken::new()).unwrap(), bytes);
    }
}
