//! 标题、来源、日期和原文都由用户确认后保存。图片只在编辑界面存活。
use super::{Panel, Repeat, Status, Task, combo, message, now, store};
use gtk::{
    Orientation::{Horizontal, Vertical},
    gdk,
    gdk_pixbuf::Pixbuf,
    glib,
    prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) struct Editor {
    id: Cell<u64>,
    title: gtk::Entry,
    source: gtk::Entry,
    notes: gtk::TextBuffer,
    status: gtk::ComboBoxText,
    reminder: gtk::CheckButton,
    due: gtk::Entry,
    calendar: gtk::Button,
    repeat: gtk::ComboBoxText,
    image: RefCell<Option<Pixbuf>>,
    preview: gtk::Image,
    clear: gtk::Button,
    paste: gtk::Button,
    ai: gtk::Button,
    save: gtk::Button,
    cancel: gtk::Button,
}

fn append(task: &mut Task, text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("请先复制文字或图片".into());
    }
    if crate::ai::sensitive_text(text) {
        return Err("文字可能包含 API 密钥，请移除后重试".into());
    }
    let joined = if task.notes.trim().is_empty() {
        text.to_owned()
    } else {
        format!("{}\n{text}", task.notes)
    };
    if joined.encode_utf16().count() > store::NOTES_LIMIT {
        return Err("内容超过备注长度上限".into());
    }
    task.notes = joined;
    let mut lines = text.lines().map(str::trim);
    if task.title.trim().is_empty() {
        let mut length = 0;
        task.title = lines
            .next()
            .unwrap_or_default()
            .trim_start_matches("标题：")
            .chars()
            .take_while(|c| {
                length += c.len_utf16();
                length <= store::TITLE_LIMIT
            })
            .collect();
    }
    for line in lines {
        if let Some(due) = line.strip_prefix("到期：").map(str::trim)
            && task.due.is_empty()
            && store::parse_stamp(due).is_ok()
        {
            task.due = due.into();
        }
        if let Some(s) = line.strip_prefix("来源：")
            && task.source.is_empty()
        {
            task.source = s.trim().into();
        }
    }
    Ok(())
}

impl Editor {
    pub(super) fn new(stack: &gtk::Stack) -> Self {
        let page = gtk::Box::new(Vertical, 12);
        stack.add_named(&page, "editor");
        let top = gtk::Box::new(Horizontal, 8);
        page.add(&top);
        let title = gtk::Entry::new();
        title.set_placeholder_text(Some("待办标题（必填）"));
        top.pack_start(&title, true, true, 0);
        let source = gtk::Entry::new();
        source.set_placeholder_text(Some("来源"));
        top.add(&source);
        let status = combo(&["待办", "待回复", "已完成"]);
        top.add(&status);
        let options = gtk::Box::new(Horizontal, 8);
        page.add(&options);
        let reminder = gtk::CheckButton::with_label("到期提醒");
        options.add(&reminder);
        let due = gtk::Entry::new();
        due.set_placeholder_text(Some("年-月-日 时:分"));
        due.set_width_chars(18);
        options.add(&due);
        let calendar = gtk::Button::with_label("选择日期");
        options.add(&calendar);
        let repeat = combo(&["不重复", "每天", "每周", "每月"]);
        options.add(&repeat);
        let label = gtk::Label::new(Some("备注与原文"));
        label.set_xalign(0.);
        page.add(&label);
        let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        let view = gtk::TextView::new();
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        scroll.add(&view);
        page.pack_start(&scroll, true, true, 0);
        let notes = view.buffer().unwrap();
        let preview = gtk::Image::new();
        let clear = gtk::Button::with_label("移除图片");
        let paste = gtk::Button::with_label("粘贴");
        let ai = gtk::Button::with_label("AI 整理");
        let row = gtk::Box::new(Horizontal, 8);
        row.add(&preview);
        row.add(&clear);
        row.add(&paste);
        row.add(&ai);
        let save = gtk::Button::with_label("保存");
        save.style_context().add_class("primary");
        let cancel = gtk::Button::with_label("取消");
        row.pack_end(&save, false, false, 0);
        row.pack_end(&cancel, false, false, 0);
        page.add(&row);
        let note = gtk::Label::new(Some(
            "图片仅供本次整理，保存时丢弃。点击 AI 整理后可在助手中确认发送。",
        ));
        note.set_xalign(0.);
        note.style_context().add_class("muted");
        page.add(&note);
        Self {
            id: Cell::default(),
            title,
            source,
            notes,
            status,
            reminder,
            due,
            calendar,
            repeat,
            image: RefCell::default(),
            preview,
            clear,
            paste,
            ai,
            save,
            cancel,
        }
    }

    pub(super) fn connect(&self, ui: &Rc<Panel>) {
        self.cancel
            .connect_clicked(glib::clone!(@weak ui=>move |_|ui.finish_edit()));
        self.save
            .connect_clicked(glib::clone!(@weak ui=>move |_|ui.save(ui.editor.read())));
        self.paste
            .connect_clicked(glib::clone!(@weak ui=>move |_|ui.paste()));
        self.reminder
            .connect_toggled(glib::clone!(@weak ui=>move |_|ui.editor.controls()));
        self.calendar
            .connect_clicked(glib::clone!(@weak ui=>move |_|ui.choose_date()));
        self.clear
            .connect_clicked(glib::clone!(@weak ui=>move |_|ui.editor.picture(None)));
        self.ai.connect_clicked(glib::clone!(@weak ui=>move |_|{
            let t=ui.editor.read();
            let input=if t.notes.trim().is_empty(){&t.title}else{&t.notes};
            if let Some(app)=ui.window.application() {
                if let Some(image)=ui.editor.image.borrow().as_ref() {
                    crate::ai::organize_image(&app,input,image);
                }else{
                    crate::ai::organize(&app,input);
                }
            }
        }));
    }

    fn controls(&self) {
        let active = self.reminder.is_active();
        self.due.set_sensitive(active);
        self.calendar.set_sensitive(active);
        self.repeat.set_sensitive(active);
        if !active {
            self.repeat.set_active(Some(0));
        }
    }

    pub(super) fn read(&self) -> Task {
        let (start, end) = self.notes.bounds();
        Task {
            id: self.id.get(),
            title: self.title.text().to_string(),
            source: self.source.text().to_string(),
            notes: self
                .notes
                .text(&start, &end, false)
                .unwrap_or_default()
                .to_string(),
            due: if self.reminder.is_active() {
                self.due.text().trim().to_string()
            } else {
                String::new()
            },
            status: match self.status.active() {
                Some(1) => Status::Waiting,
                Some(2) => Status::Done,
                _ => Status::Open,
            },
            repeat: match self.repeat.active() {
                Some(1) => Repeat::Daily,
                Some(2) => Repeat::Weekly,
                Some(3) => Repeat::Monthly,
                _ => Repeat::None,
            },
            ..Default::default()
        }
    }

    fn fill(&self, t: &Task) {
        self.id.set(t.id);
        self.title.set_text(&t.title);
        self.source.set_text(&t.source);
        self.notes.set_text(&t.notes);
        self.status.set_active(Some(match t.status {
            Status::Open => 0,
            Status::Waiting => 1,
            Status::Done => 2,
        }));
        self.reminder.set_active(!t.due.is_empty());
        if t.due.is_empty() {
            self.due
                .set_text(&store::next_hour_stamp(&now()).unwrap_or_default());
        } else {
            self.due.set_text(&t.due);
        }
        self.repeat.set_active(Some(match t.repeat {
            Repeat::None => 0,
            Repeat::Daily => 1,
            Repeat::Weekly => 2,
            Repeat::Monthly => 3,
        }));
        self.controls();
    }

    fn picture(&self, image: Option<&Pixbuf>) {
        self.image.replace(image.cloned());
        let small = image.and_then(|pic| {
            let scale = 64. / pic.width().max(pic.height()) as f64;
            pic.scale_simple(
                ((pic.width() as f64 * scale) as i32).max(1),
                ((pic.height() as f64 * scale) as i32).max(1),
                gtk::gdk_pixbuf::InterpType::Bilinear,
            )
        });
        self.preview.set_from_pixbuf(small.as_ref());
        self.clear.set_visible(image.is_some());
        self.ai.set_label(if image.is_some() {
            "AI 整理图文"
        } else {
            "AI 整理"
        });
        self.ai.set_sensitive(crate::app::enabled("ai"));
    }
}

impl Panel {
    pub(super) fn editing(&self) -> bool {
        self.stack.visible_child_name().as_deref() == Some("editor")
    }
    pub(super) fn edit(&self, task: Task) {
        if !self.editing() {
            self.editor.picture(None);
        }
        self.editor.fill(&task);
        self.stack.set_visible_child_name("editor");
        self.editor.title.grab_focus();
    }
    pub(super) fn finish_edit(&self) {
        self.editor.picture(None);
        self.editor.fill(&Task::default());
        self.stack.set_visible_child_name("list");
        self.search.grab_focus();
    }
    pub(super) fn import(&self, text: &str) {
        let mut task = if self.editing() {
            self.editor.read()
        } else {
            Task::default()
        };
        match append(&mut task, text) {
            Ok(()) => self.edit(task),
            Err(error) => {
                message(&self.window, &error, false);
            }
        }
    }
    pub(super) fn import_image(&self, image: &Pixbuf) {
        if i64::from(image.rowstride()) * i64::from(image.height()) > 96 * 1024 * 1024 {
            message(&self.window, "图片解码后超过 96 MiB", false);
            return;
        }
        if !self.editing() {
            self.edit(Task::default())
        }
        self.editor.picture(Some(image));
    }
    pub(super) fn paste(self: &Rc<Self>) {
        let clip = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        clip.request_contents(&gdk::Atom::intern("TARGETS"), glib::clone!(@weak self as ui=>move |clip,targets|{
            if crate::clipboard_history::excluded(targets) {
                message(&ui.window, "已跳过标记为密码的剪贴板内容",false);
            } else if targets.targets_include_image(false) {
                clip.request_image(glib::clone!(@weak ui=>move |_,pic|{
                    if let Some(pic)=pic {ui.import_image(pic);}
                }));
            } else {
                clip.request_text(glib::clone!(@weak ui=>move |_,text|ui.import(text.unwrap_or_default())));
            }
        }));
    }
    fn choose_date(&self) {
        let dialog = gtk::Dialog::with_buttons(
            Some("选择到期日期"),
            Some(&self.window),
            gtk::DialogFlags::MODAL,
            &[
                ("取消", gtk::ResponseType::Cancel),
                ("确定", gtk::ResponseType::Accept),
            ],
        );
        let calendar = gtk::Calendar::new();
        let (mut h, mut m) = (9, 0);
        if let Ok((date, (hour, minute))) = store::parse_stamp(&self.editor.due.text()) {
            calendar.select_month(date.month - 1, date.year);
            calendar.select_day(date.day);
            (h, m) = (hour, minute);
        }
        let area = dialog.content_area();
        area.set_border_width(14);
        area.set_spacing(8);
        area.add(&calendar);
        let row = gtk::Box::new(Horizontal, 8);
        let hour = gtk::SpinButton::with_range(0., 23., 1.);
        hour.set_value(h.into());
        let minute = gtk::SpinButton::with_range(0., 59., 1.);
        minute.set_value(m.into());
        row.add(&hour);
        row.add(&gtk::Label::new(Some("时")));
        row.add(&minute);
        row.add(&gtk::Label::new(Some("分")));
        area.add(&row);
        dialog.show_all();
        if dialog.run() == gtk::ResponseType::Accept {
            let (year, month, day) = calendar.date();
            self.editor.due.set_text(&format!(
                "{year:04}-{:02}-{day:02} {:02}:{:02}",
                month + 1,
                hour.value_as_int(),
                minute.value_as_int()
            ));
        }
        dialog.close();
    }
}

#[cfg(test)]
impl Editor {
    pub(super) fn submit(&self) {
        self.save.emit_clicked();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secret_is_rejected_before_draft_changes() {
        let mut draft = Task::default();
        let secret = format!("sk-{}", "x".repeat(24));
        let error = append(&mut draft, &secret).unwrap_err();
        assert!(!error.contains(&secret) && draft.title.is_empty() && draft.notes.is_empty());
    }
    #[test]
    fn draft_extracts_local_fields_and_keeps_edits() {
        let mut task = Task::default();
        append(
            &mut task,
            "  \n标题：回邮件\n到期：2026-12-28 11:00\n来源：市场部",
        )
        .unwrap();
        assert_eq!(task.title, "回邮件");
        assert_eq!(task.source, "市场部");
        append(&mut task, "补充\n到期：2026-12-30 09:00").unwrap();
        assert_eq!(task.due, "2026-12-28 11:00");
        assert!(task.notes.contains("市场部\n补充"));
        let original = task.clone();
        assert!(append(&mut task, &"a".repeat(store::NOTES_LIMIT)).is_err());
        assert_eq!(task, original);
    }
}
