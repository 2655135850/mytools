use super::{
    client::{Client, Provider, valid_key, valid_model},
    *,
};
use serde::{Deserialize, Serialize};

const LANGUAGES: &[(&str, &str)] = &[
    ("auto", "智能互译"),
    ("zh-Hans", "简体中文"),
    ("zh-Hant", "繁体中文"),
    ("en", "英语"),
    ("ja", "日语"),
    ("ko", "韩语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("es", "西班牙语"),
    ("pt", "葡萄牙语"),
    ("it", "意大利语"),
    ("ru", "俄语"),
    ("nl", "荷兰语"),
    ("pl", "波兰语"),
    ("uk", "乌克兰语"),
    ("sv", "瑞典语"),
    ("da", "丹麦语"),
    ("no", "挪威语"),
    ("fi", "芬兰语"),
    ("cs", "捷克语"),
    ("ar", "阿拉伯语"),
    ("he", "希伯来语"),
    ("tr", "土耳其语"),
    ("el", "希腊语"),
    ("hi", "印地语"),
    ("th", "泰语"),
    ("vi", "越南语"),
    ("id", "印度尼西亚语"),
    ("ms", "马来语"),
    ("fa", "波斯语"),
];

pub(super) fn language(code: &str) -> gtk::ComboBoxText {
    let combo = gtk::ComboBoxText::new();
    for &(id, name) in LANGUAGES {
        combo.append(Some(id), name);
    }
    if !combo.set_active_id(Some(code)) {
        combo.set_active(Some(0));
    }
    combo
}

pub(super) fn instruction(code: &str) -> String {
    let rule = match LANGUAGES.iter().find(|(id, _)| *id == code) {
        None | Some(("auto", _)) => "原文以中文为主时译为英语，其他情况译为简体中文。".to_owned(),
        Some((_, name)) => format!("目标语言为{name}。"),
    };
    format!(
        "自动识别文字或图片中的语言并翻译。{rule}多种语言混排时按段识别，统一译为同一目标语言。保留符合目标语言的原文、代码、网址和段落格式。仅输出译文。"
    )
}

#[derive(Serialize, Deserialize)]
pub(super) struct Config {
    pub provider: Provider,
    pub language: String,
    pub models: [String; 2],
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: Provider::default(),
            language: "auto".into(),
            models: Provider::ALL.map(|p| p.default_model().into()),
        }
    }
}

// 会话密钥和可序列化设置分开保存。
pub(super) struct Session {
    pub cfg: Config,
    pub keys: [String; 2],
}

impl Session {
    pub fn load() -> Self {
        let cfg = std::fs::read(app::data_dir().join("ai.json"))
            .ok()
            .and_then(|data| serde_json::from_slice::<Config>(&data).ok())
            .filter(|cfg| cfg.models.iter().all(|m| valid_model(m)))
            .unwrap_or_default();
        Self {
            cfg,
            keys: Default::default(),
        }
    }
}

struct Row {
    key: gtk::Entry,
    model: gtk::Entry,
}

impl Row {
    fn new(
        provider: Provider,
        body: &gtk::Box,
        note: &gtk::Label,
        window: &gtk::ApplicationWindow,
    ) -> Self {
        let panel = gtk::Box::new(Vertical, 8);
        panel.style_context().add_class("panel");
        body.pack_start(&panel, false, false, 0);
        let line = gtk::Box::new(Horizontal, 8);
        line.add(&gtk::Label::new(Some(&format!(
            "{} API Key",
            provider.name()
        ))));
        let key = gtk::Entry::new();
        key.set_visibility(false);
        key.set_input_purpose(gtk::InputPurpose::Password);
        key.set_placeholder_text(Some("仅当前会话有效，清空并保存可移除"));
        line.pack_start(&key, true, true, 0);
        panel.add(&line);
        let line = gtk::Box::new(Horizontal, 8);
        line.add(&gtk::Label::new(Some("模型")));
        let models = gtk::ComboBoxText::with_entry();
        let model = models.child().unwrap().downcast::<gtk::Entry>().unwrap();
        model.set_placeholder_text(Some(provider.default_model()));
        SESSION.with_borrow(|s| {
            key.set_text(&s.keys[provider as usize]);
            model.set_text(&s.cfg.models[provider as usize]);
        });
        line.pack_start(&models, true, true, 0);
        let refresh = gtk::Button::with_label("刷新模型");
        line.add(&refresh);
        panel.add(&line);
        let token = Rc::new(RefCell::new(CancellationToken::new()));
        window.connect_destroy(glib::clone!(@strong token => move |_|token.borrow().cancel()));
        key.connect_changed(
            glib::clone!(@strong token, @weak refresh, @weak models, @weak model => move |_|{
                token.borrow().cancel();
                refresh.set_sensitive(true);
                let current = model.text();
                models.remove_all();
                model.set_text(&current);
            }),
        );
        refresh.connect_clicked(glib::clone!(@weak key, @weak models, @weak model, @weak note => move |refresh|{
            if !app::enabled("ai") {
                note.set_text("请先启用 AI 助手"); return;
            }
            let value = key.text().trim().to_owned();
            if !valid_key(&value) {
                note.set_text("请填写对应服务商的完整 API Key"); return;
            }
            refresh.set_sensitive(false);
            note.set_text("正在查询模型列表…");
            let stop = CancellationToken::new();
            token.replace(stop.clone()).cancel();
            let client = Client {provider,key:value,stop:stop.clone()};
            background(move ||client.models(),glib::clone!(@weak models, @weak refresh, @weak model, @weak note => move |result:Result<Vec<String>, String>|{
                if stop.is_cancelled(){return;}
                refresh.set_sensitive(true);
                match result {
                    Ok(ids) => {
                        let current = model.text();
                        models.remove_all();
                        for id in &ids { models.append_text(id); }
                        model.set_text(&current);
                        if !current.is_empty() && !ids.iter().any(|id|id == current.as_str()) {
                            note.set_text("列表中没有当前模型，可保留名称或展开选择其他模型。");
                        } else {
                            note.set_text("模型已刷新，展开列表选择或手动填写。");
                        }
                    }
                    Err(e) => note.set_text(&e),
                }
            }));
        }));
        Self { key, model }
    }
}

pub(super) fn show(app: &gtk::Application) {
    let Some((window, body)) = app::tool_window(app, "ai-settings", "AI 设置", 550, 410) else {
        return;
    };
    let line = gtk::Box::new(Horizontal, 10);
    let provider = gtk::ComboBoxText::new();
    for p in Provider::ALL {
        provider.append_text(p.name());
    }
    let language = SESSION.with_borrow(|s| {
        provider.set_active(Some(s.cfg.provider as u32));
        language(&s.cfg.language)
    });
    line.add(&gtk::Label::new(Some("服务商")));
    line.pack_start(&provider, true, true, 0);
    line.add(&gtk::Label::new(Some("默认目标")));
    line.pack_start(&language, true, true, 0);
    body.pack_start(&line, false, false, 0);
    let note = gtk::Label::new(Some(
        "API Key 仅保留至程序退出。刷新模型不会发送原文或图片。",
    ));
    note.set_line_wrap(true);
    note.set_xalign(0.);
    note.style_context().add_class("muted");
    let rows = Provider::ALL.map(|p| Row::new(p, &body, &note, &window));
    body.pack_start(&note, false, false, 0);
    let save = gtk::Button::with_label("保存设置");
    save.style_context().add_class("primary");
    save.set_halign(gtk::Align::End);
    body.pack_end(&save, false, false, 0);
    save.connect_clicked(glib::clone!(@weak window => move |_|{
        let keys = rows.each_ref().map(|row|row.key.text().trim().to_owned());
        if keys.iter().any(|key|!key.is_empty() && !valid_key(key)) {
            note.set_text("请检查密钥格式，或清空以移除密钥"); return;
        }
        let models = Provider::ALL.map(|p|{
            let value = rows[p as usize].model.text();
            if value.trim().is_empty(){p.default_model().to_owned()} else {value.trim().to_owned()}
        });
        if models.iter().any(|m|!valid_model(m) || keys.contains(m)){
            note.set_text("请检查模型名称，勿在模型栏填写密钥"); return;
        }
        let cfg = Config { provider: Provider::ALL[provider.active().unwrap_or_default() as usize],
            language: language.active_id().unwrap_or_default().to_string(), models };
        if let Err(e) = app::save_json(&app::data_dir().join("ai.json"), &cfg) {
            note.set_text(&e); return;
        }
        SESSION.replace(Session { cfg, keys });
        PANEL.with_borrow(|p| if let Some(p)=p {p.refresh();});
        window.close();
    }));
    window.show_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_do_not_serialize_keys_or_inject_language_prompts() {
        let s = Session {
            cfg: Config::default(),
            keys: ["dummy-test-key".into(), String::new()],
        };
        let json = serde_json::to_string(&s.cfg).unwrap();
        assert!(!json.contains("dummy"));
        assert_eq!(instruction("custom text"), instruction("auto"));
        assert!(instruction("fr").contains("法语"));
    }
}
