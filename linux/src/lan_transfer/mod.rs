mod cli;
mod files;
mod net;
mod receive;
mod send;
mod storage;
mod tls;
mod window;

use std::{ffi::OsString, path::PathBuf};

#[derive(Clone, PartialEq)]
struct Settings {
    port: u16,
    dir: PathBuf,
    auto: bool,
    https: bool,
}

#[cfg(test)]
fn test_root() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

fn parse_target(addr: &str, port: u16, https: bool) -> Result<net::Target, String> {
    let addresses = net::addresses(addr, port)?;
    if addresses.len() != 1 {
        return Err("请一次选择一个接收设备".into());
    }
    Ok(net::Target {
        addr: addresses[0],
        https,
        pin: None,
    })
}

fn settings() -> Settings {
    let (port, https) = crate::app::transfer_options();
    Settings {
        port,
        https,
        auto: false,
        dir: crate::app::project().join("target/received"),
    }
}
pub(crate) fn open(app: &gtk::Application) {
    if crate::app::enabled("lan_transfer") {
        window::open(app, settings());
    }
}
pub(crate) fn image(app: &gtk::Application, image: &gtk::gdk_pixbuf::Pixbuf) {
    if !crate::app::enabled("lan_transfer") {
        return;
    }
    window::open(app, settings());
    window::add_image(image);
}
pub(crate) fn text(app: &gtk::Application, text: &str) {
    window::append(app, settings(), files::Input::Text(text.into()))
}
pub(crate) fn files(app: &gtk::Application, paths: Vec<PathBuf>) {
    window::append(app, settings(), files::Input::Files(paths))
}
pub(crate) fn shutdown() {
    net::finish_shutdown()
}
pub(crate) fn cli(args: Vec<OsString>) -> Result<(), String> {
    // 终端收发使用默认 HTTPS，端口可以在命令行指定。
    cli::run(settings(), args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_private_endpoint_only() {
        let peer = parse_target("192.168.1.5", 53317, true).unwrap();
        assert!(peer.https && peer.pin.is_none());
        assert_eq!(peer.addr.to_string(), "192.168.1.5:53317");
        assert_eq!(
            parse_target("127.0.0.1:6543", 53317, true)
                .unwrap()
                .addr
                .port(),
            6543
        );
        for addr in [
            "",
            "192.168.0.2:0",
            "127.0.0.1 127.0.0.2",
            "8.8.8.8",
            "localhost",
            "[::1]:22",
        ] {
            assert!(parse_target(addr, 53317, true).is_err());
        }
    }
}
