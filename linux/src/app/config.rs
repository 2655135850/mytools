use super::{CONFIG, TOOLS, hotkeys};
use gtk::{glib, prelude::*};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Config {
    pub disabled: BTreeSet<String>,
    pub hidden: BTreeSet<String>,
    pub keys: BTreeMap<String, String>,
    pub mouse_button: u8,
    pub clipboard_limit: usize,
    pub search_root: PathBuf,
    pub tray: bool,
    pub port: u16,
    pub https: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            disabled: BTreeSet::new(),
            hidden: BTreeSet::new(),
            keys: BTreeMap::from([("quick".into(), hotkeys::DEFAULT_QUICK.into())]),
            mouse_button: 9,
            clipboard_limit: 20,
            search_root: project().to_owned(),
            tray: true,
            port: 53317,
            https: true,
        }
    }
}
impl Config {
    pub fn enabled(&self, id: &str) -> bool {
        !self.disabled.contains(id)
    }
    pub fn key(&self, id: &str) -> &str {
        self.keys.get(id).map_or("", String::as_str)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.port == 0 || self.clipboard_limit > 100 || !matches!(self.mouse_button, 0 | 8 | 9) {
            return Err("端口、侧键或剪贴板容量无效".into());
        }
        crate::file_search::validate_root(&self.search_root)?;
        let mut seen = BTreeSet::new();
        for (id, k) in &self.keys {
            if k.is_empty() || !self.enabled(id) {
                continue;
            }
            let parsed = super::hotkeys::parse(k)?;
            if !seen.insert(parsed) {
                return Err(format!("快捷键 {k} 已重复使用"));
            }
        }
        Ok(())
    }
}
pub(crate) fn project() -> &'static Path {
    // 受限研发脚本指定输出根目录。单独构建时只使用 Ubuntu 工程自身。
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    match option_env!("PANTOOLS_DEV_ROOT").map(Path::new) {
        Some(root) if source.parent() == Some(root) => root,
        _ => source,
    }
}
pub(crate) fn data_dir() -> PathBuf {
    #[cfg(test)]
    return std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("desktop-test-{}", std::process::id()));
    #[cfg(not(test))]
    project().join("target/data")
}
pub(crate) fn search_root() -> PathBuf {
    CONFIG.with_borrow(|cfg| cfg.search_root.clone())
}

pub(super) fn init() -> Result<(), String> {
    let dir = data_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if fs::canonicalize(&dir).ok().as_ref() != Some(&dir) {
        return Err("用户数据目录不能经过符号链接".into());
    }
    let path = dir.join("config.json");
    let cfg = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Config>(&bytes)
            .map_err(|e| format!("设置文件解析失败，已保留原文件：{e}"))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(e.to_string()),
    };
    CONFIG.replace(cfg);
    Ok(())
}
pub(crate) fn save_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    if path.parent() != Some(data_dir().as_path()) {
        return Err("配置位置超出项目数据目录".into());
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let temp = path.with_extension(format!("{}.tmp", glib::uuid_string_random()));
    let mut f = fs::File::create_new(&temp).map_err(|e| e.to_string())?;
    let result = f
        .write_all(&bytes)
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|e| e.to_string())
}
fn row(body: &gtk::Box, title: &str, ctrl: &impl IsA<gtk::Widget>) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_width_chars(14);
    line.pack_start(&label, false, false, 0);
    line.pack_start(ctrl, true, true, 0);
    body.add(&line)
}
fn key_box(key: &str) -> gtk::Entry {
    let e = gtk::Entry::new();
    e.set_width_chars(14);
    e.set_text(key);
    e.set_placeholder_text(Some("点击录制"));
    e.set_tooltip_text(Some("按组合键录制，Backspace 清除"));
    e.set_widget_name("record-key");
    e
}

// 先于应用级动作处理录制框按键，防止录制时启动工具。
fn record_key(win: &gtk::ApplicationWindow, ev: &gtk::gdk::EventKey) -> glib::Propagation {
    let Some(e) = win
        .focused_widget()
        .filter(|w| w.widget_name() == "record-key")
        .and_then(|w| w.downcast::<gtk::Entry>().ok())
    else {
        return glib::Propagation::Proceed;
    };
    use gtk::gdk::keys::constants as k;
    let key = ev.keyval();
    if key == k::Tab || key == k::Escape {
        return glib::Propagation::Proceed;
    }
    if [k::BackSpace, k::Delete].contains(&key) {
        e.set_text("");
    } else if let Some(value) = super::hotkeys::record(key, ev.state()) {
        e.set_text(&value)
    }
    glib::Propagation::Stop
}
fn section(book: &gtk::Notebook, name: &str) -> gtk::Box {
    let pane = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    pane.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.set_border_width(16);
    pane.add(&page);
    book.append_page(&pane, Some(&gtk::Label::new(Some(name))));
    page
}
pub(super) fn system_command(id: &str) -> Result<String, String> {
    // GNOME 从任意目录启动。研发机的命令必须经过与终端相同的目录检查和隔离。
    let launch = if option_env!("PANTOOLS_DEV_ROOT").is_some() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("dev.sh");
        format!(
            "/bin/bash {} run",
            glib::shell_quote(script).to_string_lossy()
        )
    } else {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        glib::shell_quote(exe).to_string_lossy().into_owned()
    };
    Ok(format!("{launch} {id}"))
}

fn system_shortcuts(book: &gtk::Notebook, cfg: &Config) {
    let page = section(book, "系统快捷键");
    let paragraph = |s: &str| {
        let label = gtk::Label::new(Some(s));
        label.set_line_wrap(true);
        label.set_xalign(0.);
        label.set_max_width_chars(50);
        label
    };
    let title = paragraph("在其他应用中唤起 PanTools");
    title.style_context().add_class("title-text");
    page.add(&title);
    page.add(&paragraph("Wayland 下由桌面分配全局按键。选择要打开的工具，复制命令，在 Ubuntu 的键盘设置里添加一次即可。"));
    let actions = gtk::ComboBoxText::new();
    for (id, name) in [
        ("quick", "快捷启动"),
        ("home", "主界面"),
        ("settings", "本体设置"),
    ]
    .into_iter()
    .chain(
        TOOLS
            .iter()
            .filter(|t| cfg.enabled(t.id))
            .map(|t| (t.id, t.name)),
    ) {
        actions.append(Some(id), name);
    }
    row(&page, "打开", &actions);
    let command = paragraph("");
    command.set_selectable(true);
    command.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    command.style_context().add_class("panel");
    page.add(&command);
    let copy = gtk::Button::with_label("复制启动命令");
    copy.set_halign(gtk::Align::End);
    copy.style_context().add_class("primary");
    page.add(&copy);
    actions.connect_changed(glib::clone!(@weak command, @weak copy => move |combo|{
        if let Some(id)=combo.active_id(){
            let result=system_command(&id);
            copy.set_sensitive(result.is_ok());
            copy.set_label("复制启动命令");
            command.set_text(&result.unwrap_or_else(|e|format!("无法读取启动路径，{e}")));
        }
    }));
    copy.connect_clicked(glib::clone!(@weak command => move |btn|{
        let clip=gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
        clip.set_text(&command.text());
        clip.store();
        btn.set_label("已复制");
    }));
    actions.set_active_id(Some("quick"));
    let guide = paragraph(
        "1. 打开系统设置 → 键盘 → 查看及自定义快捷键 → 自定义快捷键。\n2. 点击「＋」，填写名称并粘贴上方命令。\n3. 设置一个未占用的组合键，例如 Ctrl+Alt+Space。\n\nGNOME 通常用 Alt+Space 打开窗口菜单。更改系统快捷键时，请在系统设置中编辑原来的条目。",
    );
    guide.style_context().add_class("muted");
    page.add(&guide);
}

pub(super) fn show(app: &gtk::Application) {
    let Some((win, body)) = super::tool_window(app, "settings", "PanTools 设置", 590, 584) else {
        return;
    };
    win.connect_key_press_event(record_key);
    let cfg = CONFIG.with_borrow(Clone::clone);
    let book = gtk::Notebook::new();
    body.pack_start(&book, true, true, 0);
    let general = section(&book, "常规");
    let main = key_box(cfg.key("home"));
    let quick = key_box(cfg.key("quick"));
    row(&general, "主界面", &main);
    row(&general, "快捷启动", &quick);
    let tray = gtk::CheckButton::with_label("关闭窗口后继续驻留在系统托盘");
    tray.set_active(cfg.tray);
    general.add(&tray);
    let side = gtk::ComboBoxText::new();
    for v in ["关闭", "侧键 1", "侧键 2"] {
        side.append_text(v)
    }
    side.set_active(Some(match cfg.mouse_button {
        8 => 1,
        9 => 2,
        _ => 0,
    }));
    let x11 = hotkeys::x11();
    side.set_sensitive(x11);
    row(&general, "鼠标快捷操作", &side);
    let help = gtk::Label::new(Some(if x11 {
        "在输入框内按组合键录制，按退格键清除。保存后注册全局快捷键和鼠标侧键。"
    } else {
        "录制的组合键仅在 PanTools 窗口内生效，退格键清除。跨应用唤起请看「系统快捷键」。全局鼠标侧键需要 X11。"
    }));
    help.set_line_wrap(true);
    help.set_xalign(0.0);
    help.style_context().add_class("muted");
    general.add(&help);
    let data = gtk::Label::new(Some(&format!("本机数据目录\n{}", data_dir().display())));
    data.set_selectable(true);
    data.set_xalign(0.0);
    data.set_line_wrap(true);
    general.add(&data);

    let tools = section(&book, "工具与快捷键");
    let mut rows = Vec::new();
    for t in TOOLS {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let on = gtk::CheckButton::with_label(t.name);
        on.set_active(cfg.enabled(t.id));
        let show = gtk::CheckButton::with_label("快捷启动");
        show.set_active(!cfg.hidden.contains(t.id));
        let key = key_box(cfg.key(t.id));
        line.pack_start(&on, true, true, 0);
        line.add(&show);
        line.add(&key);
        tools.add(&line);
        rows.push((t.id, on, show, key));
    }
    if !x11 {
        system_shortcuts(&book, &cfg);
    }
    let module = section(&book, "模块选项");
    let limit = gtk::SpinButton::with_range(0., 100., 1.);
    limit.set_value(cfg.clipboard_limit as f64);
    row(&module, "剪贴板保留条数", &limit);
    let path = gtk::Entry::new();
    path.set_text(&cfg.search_root.to_string_lossy());
    row(&module, "文件搜索目录", &path);
    let port = gtk::SpinButton::with_range(1., 65535., 1.);
    port.set_value(cfg.port as f64);
    row(&module, "局域网端口", &port);
    let https = gtk::CheckButton::with_label("使用 HTTPS（关闭后使用明文 HTTP）");
    https.set_active(cfg.https);
    module.add(&https);
    let note = gtk::Label::new(Some("搜索和传输设置下次打开对应窗口时生效。"));
    note.style_context().add_class("muted");
    note.set_xalign(0.);
    module.add(&note);
    let ai = gtk::Button::with_label("AI 服务商、模型与密钥");
    ai.set_sensitive(cfg.enabled("ai"));
    ai.set_tooltip_text(Some("停用时请先启用 AI 助手并保存设置"));
    ai.connect_clicked(glib::clone!(@weak app=>move |_|crate::ai::settings(&app)));
    module.add(&ai);

    let error = gtk::Label::new(None);
    error.set_line_wrap(true);
    error.set_xalign(0.);
    error.style_context().add_class("error");
    body.add(&error);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let cancel = gtk::Button::with_label("取消");
    cancel.connect_clicked(glib::clone!(@weak win=>move |_|win.close()));
    let save = gtk::Button::with_label("保存设置");
    save.style_context().add_class("primary");
    actions.pack_end(&save, false, false, 0);
    actions.pack_end(&cancel, false, false, 0);
    body.add(&actions);
    save.connect_clicked(glib::clone!(@weak win,@weak app=>move |_|{
        let mut next=Config {
            search_root:PathBuf::from(path.text().trim()),clipboard_limit:limit.value_as_int() as usize,port:port.value_as_int() as u16,
            https:https.is_active(),tray:tray.is_active(),mouse_button:match side.active(){Some(1)=>8,Some(2)=>9,_=>0},..Config::default()
        };
        next.keys.clear();
        let mut add=|id:&str,field:&gtk::Entry|{
            let s=field.text().trim().to_string();
            if !s.is_empty(){next.keys.insert(id.into(),s);}
        };
        add("home",&main);
        add("quick",&quick);
        for (id,on,show,key) in &rows{
            if !on.is_active(){next.disabled.insert((*id).into());}
            if !show.is_active(){next.hidden.insert((*id).into());}
            add(id,key);
        }
        if let Err(e)=next.validate().and_then(|_|save_json(&data_dir().join("config.json"),&next)){
            error.set_text(&e);return;
        }
        super::apply(&app,next);
        super::window::refresh(&app);
        win.close();
    }));
    win.show_all();
}
