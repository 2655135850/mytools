use std::collections::HashMap;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_F1, VK_F12, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT,
    VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA,
    VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
    VK_UP,
};

use crate::app::config::AppConfig;
use crate::app::module::ModuleRegistry;
use crate::app::mouse_trigger::{self, MouseBinding};

pub const TRIGGER_ID_QUICK_LAUNCH: i32 = 1;
pub const TRIGGER_ID_MAIN_WINDOW: i32 = 2;
const TRIGGER_ID_TODO_SELECTION: i32 = 3;
const TRIGGER_ID_TOOL_BASE: i32 = 100;

/// 支持绑定的鼠标触发类型（含侧键、中键与长按右键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButtonKind {
    Middle,
    X1,
    X2,
    RightLongPress,
}

impl MouseButtonKind {
    pub fn canonical_token(self) -> &'static str {
        match self {
            Self::Middle => "MouseMiddle",
            Self::X1 => "MouseX1",
            Self::X2 => "MouseX2",
            Self::RightLongPress => "RightLongPress",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Middle => "鼠标中键",
            Self::X1 => "鼠标侧键1",
            Self::X2 => "鼠标侧键2",
            Self::RightLongPress => "长按鼠标右键",
        }
    }
}

/// 解析后的鼠标触发表示（允许可选修饰键 + 鼠标按键/侧键/长按右键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedMouseTrigger {
    pub modifiers: u32,
    pub button: MouseButtonKind,
}

impl ParsedMouseTrigger {
    pub fn format_canonical(self) -> String {
        let mut parts = format_modifier_parts(self.modifiers);
        parts.push(self.button.canonical_token().to_string());
        parts.join("+")
    }

    pub fn format_display(self) -> String {
        let mut parts = format_modifier_parts(self.modifiers);
        parts.push(self.button.display_label().to_string());
        parts.join("+")
    }
}

/// 解析后的 Windows 键盘组合键表示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl ParsedHotkey {
    /// 格式化为规范字符串（如 `Ctrl+Alt+Space`）。
    pub fn format_canonical(self) -> String {
        let mut parts = format_modifier_parts(self.modifiers);
        if let Some(key_name) = vk_to_name(self.vk) {
            parts.push(key_name);
        }
        parts.join("+")
    }
}

/// 统一触发器定义：既可以是键盘组合键，也可以是鼠标按键/侧键/长按右键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedTrigger {
    Keyboard(ParsedHotkey),
    Mouse(ParsedMouseTrigger),
}

impl ParsedTrigger {
    pub fn format_canonical(self) -> String {
        match self {
            Self::Keyboard(k) => k.format_canonical(),
            Self::Mouse(m) => m.format_canonical(),
        }
    }

    pub fn format_display(self) -> String {
        match self {
            Self::Keyboard(k) => k.format_canonical(),
            Self::Mouse(m) => m.format_display(),
        }
    }
}

/// 将配置中保存的触发字符串格式化为界面友好显示文本（如 `MouseX1` -> `鼠标侧键1`）。
pub fn format_trigger_for_display(raw: &str) -> String {
    match parse_trigger(raw) {
        Ok(Some(trigger)) => trigger.format_display(),
        Ok(None) => String::new(),
        Err(_) => raw.trim().to_string(),
    }
}

/// 触发全局热键或鼠标触发器后需要执行的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyAction {
    ShowMainWindow,
    QuickLaunch,
    TodoSelection,
    LaunchTool(String),
}

/// 解析通用触发器文本（支持键盘组合键、鼠标中键/侧键/长按右键，并兼容旧配置字段值）。
pub fn parse_trigger(input: &str) -> Result<Option<ParsedTrigger>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("disabled") {
        return Ok(None);
    }

    // 兼容旧版配置枚举值
    if trimmed.eq_ignore_ascii_case("right_long_press") {
        return Ok(Some(ParsedTrigger::Mouse(ParsedMouseTrigger {
            modifiers: 0,
            button: MouseButtonKind::RightLongPress,
        })));
    }
    if trimmed.eq_ignore_ascii_case("middle_click") {
        return Ok(Some(ParsedTrigger::Mouse(ParsedMouseTrigger {
            modifiers: 0,
            button: MouseButtonKind::Middle,
        })));
    }

    let mut modifiers = 0u32;
    let mut main_vk: Option<u32> = None;
    let mut mouse_btn: Option<MouseButtonKind> = None;

    for raw_part in trimmed.split('+') {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(format!("触发键格式无效：{input}"));
        }

        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "meta" | "super" => modifiers |= MOD_WIN,
            "mousemiddle" | "middle" | "mbutton" | "middle_click" => {
                if main_vk.is_some() || mouse_btn.is_some() {
                    return Err(format!("只能包含一个主触发键：{input}"));
                }
                mouse_btn = Some(MouseButtonKind::Middle);
            }
            "mousex1" | "x1" | "xbutton1" | "mouse4" => {
                if main_vk.is_some() || mouse_btn.is_some() {
                    return Err(format!("只能包含一个主触发键：{input}"));
                }
                mouse_btn = Some(MouseButtonKind::X1);
            }
            "mousex2" | "x2" | "xbutton2" | "mouse5" => {
                if main_vk.is_some() || mouse_btn.is_some() {
                    return Err(format!("只能包含一个主触发键：{input}"));
                }
                mouse_btn = Some(MouseButtonKind::X2);
            }
            "rightlongpress" | "right_long_press" | "mouserighthold" => {
                if main_vk.is_some() || mouse_btn.is_some() {
                    return Err(format!("只能包含一个主触发键：{input}"));
                }
                mouse_btn = Some(MouseButtonKind::RightLongPress);
            }
            other => {
                if main_vk.is_some() || mouse_btn.is_some() {
                    return Err(format!("只能包含一个主触发键：{input}"));
                }
                let vk = name_to_vk(other).ok_or_else(|| format!("不支持的按键名称：{part}"))?;
                main_vk = Some(vk);
            }
        }
    }

    if let Some(button) = mouse_btn {
        return Ok(Some(ParsedTrigger::Mouse(ParsedMouseTrigger {
            modifiers,
            button,
        })));
    }

    let vk = main_vk.ok_or_else(|| format!("快捷键缺少主键：{input}"))?;
    if modifiers == 0 && !(VK_F1 as u32..=VK_F12 as u32).contains(&vk) {
        return Err(
            "键盘全局快捷键需要搭配 Ctrl / Alt / Shift / Win 修饰键（功能键 F1-F12 除外）"
                .to_string(),
        );
    }

    Ok(Some(ParsedTrigger::Keyboard(ParsedHotkey {
        modifiers,
        vk,
    })))
}

fn format_modifier_parts(modifiers: u32) -> Vec<String> {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if modifiers & MOD_CONTROL != 0 {
        parts.push("Ctrl".to_string());
    }
    if modifiers & MOD_ALT != 0 {
        parts.push("Alt".to_string());
    }
    if modifiers & MOD_SHIFT != 0 {
        parts.push("Shift".to_string());
    }
    if modifiers & MOD_WIN != 0 {
        parts.push("Win".to_string());
    }
    parts
}

/// 判断虚拟键码是否为独立修饰键（录制快捷键时等待主键按下）。
pub fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5 | 0x5B | 0x5C)
}

/// 将虚拟键码映射为可读名称。
pub fn vk_to_name(vk: u32) -> Option<String> {
    let vk_u16 = u16::try_from(vk).ok()?;
    if (b'A' as u16..=b'Z' as u16).contains(&vk_u16)
        || (b'0' as u16..=b'9' as u16).contains(&vk_u16)
    {
        return Some((vk_u16 as u8 as char).to_string());
    }
    if (VK_F1..=VK_F12).contains(&vk_u16) {
        return Some(format!("F{}", vk_u16 - VK_F1 + 1));
    }

    let name = match vk_u16 {
        VK_SPACE => "Space",
        VK_TAB => "Tab",
        VK_RETURN => "Enter",
        VK_BACK => "Backspace",
        VK_INSERT => "Insert",
        VK_DELETE => "Delete",
        VK_HOME => "Home",
        VK_END => "End",
        VK_PRIOR => "PageUp",
        VK_NEXT => "PageDown",
        VK_UP => "Up",
        VK_DOWN => "Down",
        VK_LEFT => "Left",
        VK_RIGHT => "Right",
        VK_OEM_3 => "`",
        VK_OEM_MINUS => "-",
        VK_OEM_PLUS => "=",
        VK_OEM_4 => "[",
        VK_OEM_6 => "]",
        VK_OEM_5 => "\\",
        VK_OEM_1 => ";",
        VK_OEM_7 => "'",
        VK_OEM_COMMA => ",",
        VK_OEM_PERIOD => ".",
        VK_OEM_2 => "/",
        _ => return None,
    };
    Some(name.to_string())
}

fn name_to_vk(name_lower: &str) -> Option<u32> {
    if name_lower.len() == 1 {
        let ch = name_lower.as_bytes()[0];
        if ch.is_ascii_lowercase() {
            return Some(ch.to_ascii_uppercase() as u32);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u32);
        }
    }

    if let Some(rest) = name_lower.strip_prefix('f')
        && let Ok(num) = rest.parse::<u16>()
        && (1..=12).contains(&num)
    {
        return Some((VK_F1 + (num - 1)) as u32);
    }

    let vk = match name_lower {
        "space" => VK_SPACE,
        "tab" => VK_TAB,
        "enter" | "return" => VK_RETURN,
        "backspace" | "back" => VK_BACK,
        "insert" | "ins" => VK_INSERT,
        "delete" | "del" => VK_DELETE,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" | "pgup" => VK_PRIOR,
        "pagedown" | "pgdn" => VK_NEXT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "`" | "backquote" => VK_OEM_3,
        "-" | "minus" => VK_OEM_MINUS,
        "=" | "equal" | "plus" => VK_OEM_PLUS,
        "[" => VK_OEM_4,
        "]" => VK_OEM_6,
        "\\" => VK_OEM_5,
        ";" => VK_OEM_1,
        "'" => VK_OEM_7,
        "," => VK_OEM_COMMA,
        "." => VK_OEM_PERIOD,
        "/" => VK_OEM_2,
        _ => return None,
    };
    Some(vk as u32)
}

/// 统一管理宿主窗口上的全部全局键盘热键与全局鼠标触发器。
pub struct HotkeyManager {
    registered_kbd: HashMap<i32, HotkeyAction>,
    registered_mouse: HashMap<i32, HotkeyAction>,
    registration_errors: Vec<(HotkeyAction, String)>,
}

impl HotkeyManager {
    pub fn new() -> Self {
        Self {
            registered_kbd: HashMap::new(),
            registered_mouse: HashMap::new(),
            registration_errors: Vec::new(),
        }
    }

    pub fn unregister_all(&mut self, hwnd: HWND) {
        for id in self.registered_kbd.keys().copied() {
            // SAFETY: 仅注销本管理器已登记的键盘热键 ID。
            unsafe {
                UnregisterHotKey(hwnd, id);
            }
        }
        self.registered_kbd.clear();
        self.registered_mouse.clear();
        self.registration_errors.clear();
        mouse_trigger::clear_bindings(hwnd);
    }

    /// 重新加载全部全局触发器（键盘组合键 + 鼠标按键/侧键/长按右键）。
    pub fn reload(
        &mut self,
        hwnd: HWND,
        config: &AppConfig,
        registry: &ModuleRegistry,
    ) {
        self.unregister_all(hwnd);
        let mut mouse_bindings: Vec<MouseBinding> = Vec::new();

        // 1. 快捷启动入口触发器
        self.register_trigger(
            hwnd,
            TRIGGER_ID_QUICK_LAUNCH,
            "快捷启动入口",
            &config.app.quick_launch_hotkey,
            HotkeyAction::QuickLaunch,
            &mut mouse_bindings,
        );

        // 2. 呼出主界面触发器
        self.register_trigger(
            hwnd,
            TRIGGER_ID_MAIN_WINDOW,
            "呼出主界面",
            &config.app.main_window_hotkey,
            HotkeyAction::ShowMainWindow,
            &mut mouse_bindings,
        );

        // 3. 各启用工具的独立启动快捷键
        for (idx, module) in registry.all().iter().enumerate() {
            let meta = module.meta();
            let tool_cfg = config.tool_config(meta.id);
            if !tool_cfg.enabled || tool_cfg.hotkey.trim().is_empty() {
                continue;
            }
            let id = TRIGGER_ID_TOOL_BASE + idx as i32;
            let label = format!("工具「{}」启动快捷键", meta.name);
            self.register_trigger(
                hwnd,
                id,
                &label,
                &tool_cfg.hotkey,
                HotkeyAction::LaunchTool(meta.id.to_string()),
                &mut mouse_bindings,
            );
            if let Some(binding) = mouse_bindings.last_mut().filter(|b| b.id == id) {
                binding.scope = module.mouse_scope(&tool_cfg);
            }
        }

        if let Some(todo) = config.tools.get("todo").filter(|t| t.enabled)
            && let Some(key) = todo.settings.get("selection_hotkey").and_then(|v| v.as_str())
        {
            self.register_trigger(
                hwnd, TRIGGER_ID_TODO_SELECTION, "划选建待办", key,
                HotkeyAction::TodoSelection, &mut mouse_bindings,
            );
        }
        if let Err(err) = mouse_trigger::set_bindings(hwnd, mouse_bindings) {
            for (_, action) in self.registered_mouse.drain() {
                self.registration_errors.push((action, err.clone()));
            }
        }
    }

    /// 重载会注册全部触发器，配置窗只显示属于当前页面的失败项。
    pub fn registration_error(&self, tool_id: Option<&str>) -> Option<&str> {
        self.registration_errors.iter().find_map(|(action, error)| {
            let owner = match action {
                HotkeyAction::LaunchTool(id) => Some(id.as_str()),
                HotkeyAction::TodoSelection => Some("todo"),
                HotkeyAction::QuickLaunch | HotkeyAction::ShowMainWindow => None,
            };
            (owner == tool_id).then_some(error.as_str())
        })
    }

    pub fn resolve(&self, id: i32) -> Option<&HotkeyAction> {
        self.registered_kbd
            .get(&id)
            .or_else(|| self.registered_mouse.get(&id))
    }

    fn register_trigger(
        &mut self,
        hwnd: HWND,
        id: i32,
        label: &str,
        raw: &str,
        action: HotkeyAction,
        mouse_bindings: &mut Vec<MouseBinding>,
    ) {
        match parse_trigger(raw) {
            Ok(Some(ParsedTrigger::Keyboard(hk))) => {
                // SAFETY: 宿主窗口由 UI 线程持有，按键已通过解析校验。
                let ok = unsafe { RegisterHotKey(hwnd, id, hk.modifiers | MOD_NOREPEAT, hk.vk) };
                if ok != 0 {
                    self.registered_kbd.insert(id, action);
                } else {
                    let message = format!(
                        "{label} {} 注册失败（可能已被其他程序占用）",
                        hk.format_canonical()
                    );
                    self.registration_errors.push((action, message));
                }
            }
            Ok(Some(ParsedTrigger::Mouse(mt))) => {
                if mouse_bindings.iter().any(|b| b.trigger == mt) {
                    let message = format!("{label} {} 与其他触发器重复", mt.format_display());
                    self.registration_errors.push((action, message));
                } else {
                    self.registered_mouse.insert(id, action);
                    mouse_bindings.push(MouseBinding { id, trigger: mt, scope: None });
                }
            }
            Ok(None) => {}
            Err(err) => self.registration_errors.push((action, format!("{label}无效：{err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_errors_belong_to_their_settings_page() {
        let mut manager = HotkeyManager::new();
        manager.registration_errors.push((HotkeyAction::QuickLaunch, "Alt+Space".into()));
        assert_eq!(manager.registration_error(Some("screenshot")), None);
        manager.registration_errors.push((
            HotkeyAction::LaunchTool("screenshot".into()),
            "Ctrl+Q".into(),
        ));
        assert_eq!(manager.registration_error(Some("screenshot")), Some("Ctrl+Q"));
        assert_eq!(manager.registration_error(None), Some("Alt+Space"));
    }

    #[test]
    fn parses_and_normalizes_hotkeys_and_mouse_triggers() {
        let hk = parse_trigger("alt + space").unwrap().unwrap();
        assert_eq!(hk.format_canonical(), "Alt+Space");

        let hk2 = parse_trigger("shift+ctrl+a").unwrap().unwrap();
        assert_eq!(hk2.format_canonical(), "Ctrl+Shift+A");

        let hk3 = parse_trigger("F9").unwrap().unwrap();
        assert_eq!(hk3.format_canonical(), "F9");

        assert!(parse_trigger("").unwrap().is_none());
        assert!(parse_trigger("A").is_err());
        assert!(parse_trigger("Ctrl+Alt").is_err());

        // 鼠标侧键、中键、长按右键及旧配置兼容
        let x1 = parse_trigger("MouseX1").unwrap().unwrap();
        assert_eq!(x1.format_canonical(), "MouseX1");
        assert_eq!(x1.format_display(), "鼠标侧键1");

        let ctrl_x2 = parse_trigger("ctrl+mousex2").unwrap().unwrap();
        assert_eq!(ctrl_x2.format_canonical(), "Ctrl+MouseX2");
        assert_eq!(ctrl_x2.format_display(), "Ctrl+鼠标侧键2");

        let legacy_rhold = parse_trigger("right_long_press").unwrap().unwrap();
        assert_eq!(legacy_rhold.format_canonical(), "RightLongPress");
        assert_eq!(legacy_rhold.format_display(), "长按鼠标右键");

        let legacy_mid = parse_trigger("middle_click").unwrap().unwrap();
        assert_eq!(legacy_mid.format_canonical(), "MouseMiddle");
        assert_eq!(legacy_mid.format_display(), "鼠标中键");

        assert!(parse_trigger("disabled").unwrap().is_none());
    }
}
