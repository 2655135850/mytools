//! 只捕获用户框出的矩形。按行匹配移动内容，避开固定页眉和滚动条。
use super::editor::Rect;
use gtk::{gdk, gdk_pixbuf::Pixbuf, glib, prelude::*};
use std::{cell::RefCell, rc::Rc, time::Duration};

const LIMIT: usize = 192 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Row(u64, bool);

fn signatures(image: &Pixbuf) -> Vec<Row> {
    let width = image.width() as usize;
    let channels = image.n_channels() as usize;
    let skip = (width / 14).min(20);
    let content = width - 2 * skip;
    let step = (content / 96).max(1);
    image
        .read_pixel_bytes()
        .chunks(image.rowstride() as usize)
        .map(|row| {
            let mut hash = 0xcbf29ce484222325u64;
            let mut textured = false;
            for x in (skip..width - skip).step_by(step) {
                let i = x * channels;
                textured |= row[i..i + 3] != row[skip * channels..skip * channels + 3];
                for b in &row[i..i + 3] {
                    hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
                }
            }
            Row(hash, textured)
        })
        .collect()
}

// 与 Windows 一样，只让变化的纹理行和色块边缘参与匹配。
fn overlap(old: &[Row], new: &[Row]) -> Option<(usize, usize)> {
    let height = old.len();
    if height != new.len() {
        return None;
    }
    let probes: Vec<_> = (1..height)
        .filter(|&i| old[i] != new[i] && (new[i].1 || new[i].0 != new[i - 1].0))
        .step_by((height / 512).max(1))
        .collect();
    let mut best = None;
    let mut score = 0;
    for shift in 1..=height.saturating_sub((height / 5).max(8)) {
        let mut seen = 0;
        let mut hits = 0;
        let mut first = 0;
        let mut last = 0;
        for &i in &probes {
            if i + shift >= height {
                break;
            }
            seen += 1;
            if old[i + shift] == new[i] {
                if hits == 0 {
                    first = i;
                }
                hits += 1;
                last = i;
            }
        }
        if hits >= 4 && hits * 3 >= seen * 2 && hits > score {
            score = hits;
            best = Some((shift, (first + last) / 2));
        }
    }
    best
}

struct Strip {
    image: Pixbuf,
    previous: Vec<Row>,
}

impl Strip {
    fn append(&mut self, next: Pixbuf) -> Result<bool, &'static str> {
        let rows = signatures(&next);
        if rows == self.previous {
            return Ok(false);
        }
        let (shift, join) = overlap(&self.previous, &rows).ok_or("重叠不足，请向上回滚少许")?;
        let height = self.image.height() + shift as i32;
        let width = self.image.width();
        if height as usize * self.image.rowstride() as usize > LIMIT || height > 32000 {
            return Err("已到长图上限，请点击完成");
        }
        let merged = Pixbuf::new(
            self.image.colorspace(),
            self.image.has_alpha(),
            8,
            width,
            height,
        )
        .ok_or("内存不足，请点击完成")?;
        let y = height - next.height() + join as i32;
        self.image.copy_area(0, 0, width, y, &merged, 0, 0);
        next.copy_area(0, join as i32, width, height - y, &merged, 0, y);
        self.image = merged;
        self.previous = rows;
        Ok(true)
    }
}

fn wheel() -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::{
        connection::Connection,
        protocol::{xproto, xtest::ConnectionExt},
    };
    let (conn, _) = x11rb::connect(None)?;
    for kind in [xproto::BUTTON_PRESS_EVENT, xproto::BUTTON_RELEASE_EVENT] {
        conn.xtest_fake_input(kind, 5, 0, 0, 0, 0, 0)?.check()?;
    }
    conn.flush()?;
    Ok(())
}

pub(super) fn start(app: &gtk::Application, root: &gdk::Window, rc: Rect, image: Pixbuf) {
    let w = gtk::ApplicationWindow::new(app);
    w.set_title("PanTools · 长截图");
    w.style_context().add_class("pan-window");
    w.set_keep_above(true);
    w.set_resizable(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_border_width(10);
    let preview = gtk::Image::new();
    preview.set_size_request(200, 135);
    let status = gtk::Label::new(Some("移入框选区域后向下滚动"));
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    let auto = gtk::ToggleButton::with_label("自动");
    let done = gtk::Button::with_label("完成");
    let copy = gtk::Button::with_label("复制");
    done.style_context().add_class("primary");
    controls.add(&auto);
    controls.add(&done);
    controls.add(&copy);
    body.add(&preview);
    body.add(&status);
    body.add(&controls);
    w.add(&body);
    let k = root.scale_factor();
    let x = if rc.x / k > 260 {
        rc.x / k - 260
    } else {
        ((rc.x + rc.w) / k + 8).min(root.width() - 255)
    };
    w.move_(x.max(0), rc.y / k);
    let strip = Rc::new(RefCell::new(Strip {
        previous: signatures(&image),
        image,
    }));
    let update = glib::clone!(@weak preview,@weak status,@strong strip=>move || {
        let image=&strip.borrow().image;
        let factor=(200./image.width() as f64).min(135./image.height() as f64);
        preview.set_from_pixbuf(image.scale_simple((image.width() as f64*factor).max(1.) as i32,(image.height() as f64*factor).max(1.) as i32,gtk::gdk_pixbuf::InterpType::Bilinear).as_ref());
        status.set_text(&format!("{} × {} · 框内向下滚动",image.width(),image.height()));
    });
    update();
    done.connect_clicked(glib::clone!(@weak w,@weak app,@strong strip=>move |_|{
        super::edit(&app,&strip.borrow().image);
        w.close();
    }));
    copy.connect_clicked(glib::clone!(@weak w,@strong strip=>move |_|{
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_image(&strip.borrow().image);
        w.close();
    }));
    w.connect_key_press_event(|w, e| {
        if e.keyval() == gdk::keys::constants::Escape {
            w.close();
        }
        glib::Propagation::Proceed
    });
    w.show_all();
    let root = root.clone();
    let owner = w.downgrade();
    let mut last = std::time::Instant::now();
    glib::timeout_add_local(Duration::from_millis(350), move || {
        let Some(w) = owner.upgrade().filter(|w| w.is_visible()) else {
            return glib::ControlFlow::Break;
        };
        let Some(pointer) = root.display().default_seat().and_then(|s| s.pointer()) else {
            return glib::ControlFlow::Break;
        };
        let (_, x, y) = pointer.position();
        if !rc.contains((x * k, y * k)) {
            return glib::ControlFlow::Continue;
        }
        let (wx, wy) = w.position();
        let (ww, wh) = w.size();
        if wx * k < rc.x + rc.w
            && (wx + ww) * k > rc.x
            && wy * k < rc.y + rc.h
            && (wy + wh) * k > rc.y
        {
            status.set_text("请将预览窗移出选区");
            return glib::ControlFlow::Continue;
        }
        // GDK 取图接受逻辑像素，返回设备像素；高分屏边缘不足一格时向外取整再裁切。
        let (dx, dy) = (rc.x % k, rc.y % k);
        if let Some(frame) = root.pixbuf(
            rc.x / k,
            rc.y / k,
            (dx + rc.w + k - 1) / k,
            (dy + rc.h + k - 1) / k,
        ) && frame.width() >= dx + rc.w
            && frame.height() >= dy + rc.h
        {
            let next = frame.new_subpixbuf(dx, dy, rc.w, rc.h);
            let result = strip.borrow_mut().append(next);
            match result {
                Ok(true) => update(),
                Err(e) => {
                    auto.set_active(false);
                    status.set_text(e);
                }
                Ok(false) => {}
            }
            if auto.is_active() && last.elapsed() >= Duration::from_millis(1050) {
                last = std::time::Instant::now();
                if wheel().is_err() {
                    auto.set_active(false);
                    status.set_text("自动滚动不可用，请手动滚动");
                }
            }
        } else {
            auto.set_active(false);
            status.set_text("屏幕区域不可读，自动滚动已暂停");
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_header_footer_and_changed_middle() {
        let first = (0..100).map(|i| Row(i, true)).collect::<Vec<_>>();
        let mut next = first.clone();
        assert_eq!(overlap(&first, &next), None);
        for i in 8..92 {
            next[i] = Row(i as u64 + 20, true);
        }
        assert_eq!(overlap(&first, &next).unwrap().0, 20);
        assert_eq!(overlap(&next, &first), None);
        assert_eq!(overlap(&first, &vec![Row(1, false); 100]), None);
    }
    #[test]
    fn stitched_image_keeps_rows_without_duplicate_content() {
        let frame = |offset: u8| {
            let pixels: Vec<u8> = (offset..offset + 60)
                .flat_map(|n| [n, 0, 1, 0, 0, 0])
                .collect();
            Pixbuf::from_bytes(
                &glib::Bytes::from_owned(pixels),
                gtk::gdk_pixbuf::Colorspace::Rgb,
                false,
                8,
                2,
                60,
                6,
            )
        };
        let mut strip = Strip {
            image: frame(0),
            previous: signatures(&frame(0)),
        };
        assert!(!strip.append(frame(0)).unwrap());
        assert!(strip.append(frame(16)).unwrap());
        assert!(strip.append(frame(44)).unwrap());
        assert_eq!(strip.image.height(), 104);
        for (index, row) in strip
            .image
            .read_pixel_bytes()
            .chunks(strip.image.rowstride() as usize)
            .enumerate()
        {
            assert_eq!(row[0], index as u8);
        }
    }
}
