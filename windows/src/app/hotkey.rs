use std::collections::HashMap;

use windows_sys::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError, HWND};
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
pub(super) const MOUSE_RETRY_TIMER: usize = 9003;
const TRIGGER_ID_TODO_SELECTION: i32 = 3;
const TRIGGER_ID_LAN_SEND: i32 = 5;
const TRIGGER_ID_WINDOW_BASE: i32 = 6;
const TRIGGER_ID_PROBE: i32 = 4;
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
    LanSend,
    WindowManager(crate::window_manager::Command),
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

struct Binding {
    id: i32,
    label: &'static str,
    action: HotkeyAction,
    trigger: Result<ParsedTrigger, String>,
    scope: Option<fn() -> bool>,
}

/// 保存前检查和实际注册共用同一份启用规则、顺序和规范化结果。
fn bindings(config: &AppConfig, registry: &ModuleRegistry) -> Vec<Binding> {
    let mut result = Vec::new();
    let mut add = |id, label, action, raw: &str, scope| {
        let trigger = match parse_trigger(raw) {
            Ok(Some(key)) => Ok(key),
            Ok(None) => return,
            Err(err) => Err(err),
        };
        result.push(Binding {
            id,
            label,
            action,
            trigger,
            scope,
        });
    };
    add(
        TRIGGER_ID_QUICK_LAUNCH,
        "快捷启动入口",
        HotkeyAction::QuickLaunch,
        &config.app.quick_launch_hotkey,
        None,
    );
    add(
        TRIGGER_ID_MAIN_WINDOW,
        "呼出主界面",
        HotkeyAction::ShowMainWindow,
        &config.app.main_window_hotkey,
        None,
    );
    for (idx, module) in registry.all().iter().enumerate() {
        let meta = module.meta();
        if let Some(tool) = config.tools.get(meta.id)
            && tool.enabled
            && !tool.hotkey.is_empty()
        {
            add(
                TRIGGER_ID_TOOL_BASE + idx as i32,
                meta.name,
                HotkeyAction::LaunchTool(meta.id.to_string()),
                &tool.hotkey,
                module.mouse_scope(tool),
            );
        }
    }
    if let Some(todo) = config.tools.get("todo").filter(|t| t.enabled)
        && let Some(key) = todo
            .settings
            .get("selection_hotkey")
            .and_then(|v| v.as_str())
    {
        add(
            TRIGGER_ID_TODO_SELECTION,
            "划选建待办",
            HotkeyAction::TodoSelection,
            key,
            None,
        );
    }
    if let Some(tool) = config.tools.get("lan_transfer").filter(|t| t.enabled)
        && let Some(key) = tool.settings.get("send_hotkey").and_then(|v| v.as_str())
    {
        add(TRIGGER_ID_LAN_SEND, "选中快速发送", HotkeyAction::LanSend, key, None);
    }
    if let Some(tool) = config.tools.get("window_manager").filter(|t| t.enabled) {
        for (idx, (name, label, command)) in crate::window_manager::KEYS.into_iter().enumerate() {
            if let Some(key) = tool.settings.get(name).and_then(|v| v.as_str()) {
                add(TRIGGER_ID_WINDOW_BASE + idx as i32, label, HotkeyAction::WindowManager(command), key, None);
            }
        }
    }
    result
}

fn register_key(hwnd: HWND, id: i32, key: ParsedHotkey) -> Result<(), String> {
    if unsafe { RegisterHotKey(hwnd, id, key.modifiers | MOD_NOREPEAT, key.vk) } != 0 {
        return Ok(());
    }
    let code = unsafe { GetLastError() };
    if code == ERROR_HOTKEY_ALREADY_REGISTERED {
        Err("已被系统或其他程序占用".into())
    } else {
        Err(format!("注册失败（错误码 {code}）"))
    }
}

/// 统一管理宿主窗口上的全部全局键盘热键与全局鼠标触发器。
pub struct HotkeyManager {
    registered_kbd: HashMap<i32, HotkeyAction>,
    registered_mouse: HashMap<i32, HotkeyAction>,
    registration_errors: Vec<(HotkeyAction, String)>,
    mouse_bindings: Vec<MouseBinding>,
    listener: Option<mouse_trigger::Listener>,
    mouse_error: Option<String>,
    retry: usize,
}

impl HotkeyManager {
    pub fn new() -> Self {
        Self {
            registered_kbd: HashMap::new(),
            registered_mouse: HashMap::new(),
            registration_errors: Vec::new(),
            mouse_bindings: Vec::new(),
            listener: None,
            mouse_error: None,
            retry: 0,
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
        self.cancel_retry(hwnd);
        self.mouse_bindings.clear();
        self.listener = None;
        self.mouse_error = None;
    }

    pub(super) fn validate_change(
        &self,
        hwnd: HWND,
        old: &AppConfig,
        next: &AppConfig,
        registry: &ModuleRegistry,
    ) -> Result<(), String> {
        self.validate_with(old, next, registry, |key| {
            // 使用未分配给任何动作的 ID，探测期间原有绑定始终有效。
            if hwnd.is_null() {
                return Err("无法校验，后台窗口未就绪".into());
            }
            register_key(hwnd, TRIGGER_ID_PROBE, key)?;
            if unsafe { UnregisterHotKey(hwnd, TRIGGER_ID_PROBE) } == 0 {
                return Err("临时注册释放失败，请重启工具箱".into());
            }
            Ok(())
        })
    }

    fn validate_with(
        &self,
        old: &AppConfig,
        next: &AppConfig,
        registry: &ModuleRegistry,
        mut probe: impl FnMut(ParsedHotkey) -> Result<(), String>,
    ) -> Result<(), String> {
        let old = bindings(old, registry);
        let next = bindings(next, registry);
        // 按动作比较，避免旧配置的冲突阻止修改无关设置。重新启用也算新增绑定。
        let changed = next.iter().filter(|b| {
            !old.iter()
                .any(|prev| prev.id == b.id && prev.trigger == b.trigger)
        });
        for binding in changed.clone() {
            let key = binding
                .trigger
                .as_ref()
                .map_err(|err| format!("{}无效：{err}", binding.label))?;
            if let Some(other) = next
                .iter()
                .find(|b| b.id != binding.id && b.trigger == binding.trigger)
            {
                return Err(format!(
                    "{} 已用于「{}」，不能再分配给「{}」",
                    key.format_display(),
                    other.label,
                    binding.label
                ));
            }
        }
        for binding in changed {
            if let Ok(ParsedTrigger::Keyboard(key)) = binding.trigger
                // 交换两个已注册的按键时，本进程仍持有它们，不应误报外部占用。
                && !old.iter().any(|prev| {
                    prev.trigger == binding.trigger && self.registered_kbd.contains_key(&prev.id)
                })
            {
                probe(key)
                    .map_err(|err| format!("{} {} {err}", binding.label, key.format_canonical()))?;
            }
        }
        Ok(())
    }

    /// 重新加载全部全局触发器（键盘组合键 + 鼠标按键/侧键/长按右键）。
    pub fn reload(&mut self, hwnd: HWND, config: &AppConfig, registry: &ModuleRegistry) {
        self.unregister_all(hwnd);
        let mut mouse_bindings = Vec::new();
        for binding in bindings(config, registry) {
            if matches!(binding.action,HotkeyAction::WindowManager(_)) && !crate::window_manager::active() {
                continue;
            }
            self.register_trigger(hwnd, binding, &mut mouse_bindings);
        }
        self.mouse_bindings = mouse_bindings;
        self.restore_mouse(hwnd);
    }

    /// 会话关闭后归还切换键，保留全局开关键和其他工具的注册状态。
    pub fn window_keys(&mut self, hwnd: HWND, config: &AppConfig, registry: &ModuleRegistry) {
        for i in 0..crate::window_manager::KEYS.len() {
            let id = TRIGGER_ID_WINDOW_BASE + i as i32;
            if self.registered_kbd.remove(&id).is_some() {
                unsafe { UnregisterHotKey(hwnd, id); }
            }
        }
        self.registration_errors.retain(|(a, _)| !matches!(a, HotkeyAction::WindowManager(_)));
        if crate::window_manager::active() {
            for binding in bindings(config, registry) {
                if matches!(binding.action, HotkeyAction::WindowManager(_)) {
                    self.register_trigger(hwnd, binding, &mut Vec::new());
                }
            }
        }
    }

    fn cancel_retry(&mut self, hwnd: HWND) {
        if self.retry != 0 {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, MOUSE_RETRY_TIMER) };
            self.retry = 0;
        }
    }

    /// 仅重建当前鼠标绑定。录制时绑定为空，不抢占录制按键，也不动键盘热键。
    pub fn restore_mouse(&mut self, hwnd: HWND) {
        self.cancel_retry(hwnd);
        self.start_mouse(hwnd, 0);
    }

    pub fn retry_mouse(&mut self, hwnd: HWND) {
        let attempt = self.retry;
        if attempt != 0 {
            self.cancel_retry(hwnd);
            self.start_mouse(hwnd, attempt);
        }
    }

    fn start_mouse(&mut self, hwnd: HWND, attempt: usize) {
        const DELAYS: [u32; 3] = [500, 2_000, 8_000];
        match mouse_trigger::listen(hwnd, self.mouse_bindings.clone()) {
            Ok(listener) => {
                self.listener = listener;
                self.mouse_error = None;
            }
            Err(err) => {
                self.mouse_error = Some(err);
                if let Some(&delay) = DELAYS.get(attempt)
                    && unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::SetTimer(
                            hwnd, MOUSE_RETRY_TIMER, delay, None
                        )
                    } != 0
                {
                    self.retry = attempt + 1;
                }
            }
        }
    }

    /// 重载会注册全部触发器，配置窗只显示属于当前页面的失败项。
    pub fn registration_error(&self, tool_id: Option<&str>) -> Option<&str> {
        let belongs = |action: &HotkeyAction| {
            let owner = match action {
                HotkeyAction::LaunchTool(id) => Some(id.as_str()),
                HotkeyAction::TodoSelection => Some("todo"),
                HotkeyAction::LanSend => Some("lan_transfer"),
                HotkeyAction::WindowManager(_) => Some("window_manager"),
                HotkeyAction::QuickLaunch | HotkeyAction::ShowMainWindow => None,
            };
            owner == tool_id
        };
        self.registration_errors.iter().find_map(|(action, error)| {
            belongs(action).then_some(error.as_str())
        }).or_else(|| self.mouse_error.as_deref().filter(|_| self.registered_mouse.values().any(belongs)))
    }

    pub fn resolve(&self, id: i32) -> Option<&HotkeyAction> {
        self.registered_kbd
            .get(&id)
            .or_else(|| self.listener.as_ref().and_then(|_| self.registered_mouse.get(&id)))
    }

    fn register_trigger(
        &mut self,
        hwnd: HWND,
        binding: Binding,
        mouse_bindings: &mut Vec<MouseBinding>,
    ) {
        let Binding {
            id,
            label,
            action,
            trigger,
            scope,
        } = binding;
        match trigger {
            Ok(ParsedTrigger::Keyboard(hk)) => {
                if let Err(err) = register_key(hwnd, id, hk) {
                    let message = format!("{label} {} {err}", hk.format_canonical());
                    self.registration_errors.push((action, message));
                } else {
                    self.registered_kbd.insert(id, action);
                }
            }
            Ok(ParsedTrigger::Mouse(_)) if matches!(action,HotkeyAction::WindowManager(_)) => {
                self.registration_errors.push((action, format!("{label}仅支持键盘组合键")));
            }
            Ok(ParsedTrigger::Mouse(mt)) => {
                if mouse_bindings.iter().any(|b| b.trigger == mt) {
                    let message = format!("{label} {} 与其他触发器重复", mt.format_display());
                    self.registration_errors.push((action, message));
                } else {
                    self.registered_mouse.insert(id, action);
                    mouse_bindings.push(MouseBinding {
                        id,
                        trigger: mt,
                        scope,
                    });
                }
            }
            Err(err) => self
                .registration_errors
                .push((action, format!("{label}无效：{err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_switch_and_custom_triggers_share_conflict_checks() {
        let mut registry = ModuleRegistry::new();
        registry.register(crate::window_manager::WindowManager);
        let mut cfg = AppConfig::default();
        cfg.ensure_tool_defaults(&registry);
        let tool = &cfg.tools["window_manager"];
        assert!(tool.enabled && tool.quick_launch);
        assert_eq!(tool.hotkey, "Ctrl+Alt+W");
        assert_eq!(tool.settings["start"], false);
        assert_eq!(registry.quick_launch_items(&cfg, "ckgl"), [0]);
        let mut next = cfg.clone();
        for (key, label, _) in crate::window_manager::KEYS {
            next.tools.get_mut("window_manager").unwrap().settings.insert(key.into(), "Alt+Space".into());
            let err = HotkeyManager::new().validate_with(&cfg, &next, &registry, |_| unreachable!()).unwrap_err();
            assert!(err.contains(label));
            next = cfg.clone();
        }
    }

    #[test]
    fn changing_a_core_binding_cannot_displace_a_tool() {
        let mut registry = ModuleRegistry::new();
        registry.register(crate::mouse_actions::MouseActions);
        let manager = HotkeyManager::new();
        let mut old = AppConfig::default();
        old.ensure_tool_defaults(&registry);
        let mut next = old.clone();
        next.app.quick_launch_hotkey = "mouse5".into();
        let err = manager
            .validate_with(&old, &next, &registry, |_| unreachable!())
            .unwrap_err();
        assert!(
            err.contains("鼠标侧键2")
                && err.contains("鼠标快捷操作")
                && err.contains("快捷启动入口")
        );

        // 旧配置已有冲突，重新规范化写法或编辑其他设置不必先修复它。
        let mut unchanged = next.clone();
        unchanged.app.quick_launch_hotkey = "MouseX2".into();
        manager
            .validate_with(&next, &unchanged, &registry, |_| unreachable!())
            .unwrap();
        next.tools.get_mut("mouse_actions").unwrap().enabled = false;
        manager
            .validate_with(&old, &next, &registry, |_| unreachable!())
            .unwrap();
    }

    #[test]
    fn lan_send_is_optional_and_checks_mouse_conflicts() {
        let mut registry = ModuleRegistry::new();
        registry.register(crate::lan_transfer::LanTransfer);
        registry.register(crate::mouse_actions::MouseActions);
        let mut old = AppConfig::default();
        old.ensure_tool_defaults(&registry);
        let lan = &old.tools["lan_transfer"];
        assert!(lan.enabled && lan.quick_launch && lan.hotkey.is_empty());
        assert_eq!(lan.settings["send_hotkey"], "");
        assert_eq!(lan.settings["port"], "53317");
        assert_eq!(lan.settings["use_https"], true);
        assert_eq!(lan.settings["auto_accept"], false);
        assert_eq!(registry.quick_launch_items(&old, "局域网接收"), [0]);
        let mut next = old.clone();
        next.tools.get_mut("lan_transfer").unwrap().settings
            .insert("send_hotkey".into(), "MouseX2".into());
        let manager = HotkeyManager::new();
        let err = manager.validate_with(&old, &next, &registry, |_| unreachable!()).unwrap_err();
        assert!(err.contains("选中快速发送") && err.contains("鼠标快捷操作"));
        next.tools.get_mut("lan_transfer").unwrap().enabled = false;
        manager.validate_with(&old, &next, &registry, |_| unreachable!()).unwrap();
    }

    #[test]
    fn enabling_todo_checks_both_of_its_bindings() {
        let mut registry = ModuleRegistry::new();
        registry.register(crate::todo::Todo);
        let manager = HotkeyManager::new();
        let mut old = AppConfig::default();
        old.ensure_tool_defaults(&registry);
        old.app.main_window_hotkey = "Ctrl+Shift+T".into();
        let todo = old.tools.get_mut("todo").unwrap();
        todo.enabled = false;
        todo.settings
            .insert("selection_hotkey".into(), "shift+control+t".into());
        let mut next = old.clone();
        next.tools.get_mut("todo").unwrap().enabled = true;
        let err = manager
            .validate_with(&old, &next, &registry, |_| unreachable!())
            .unwrap_err();
        assert!(err.contains("呼出主界面") && err.contains("划选建待办"));
        next.app.main_window_hotkey.clear();
        next.tools.get_mut("todo").unwrap().hotkey = "Ctrl+Shift+T".into();
        let err = manager
            .validate_with(&old, &next, &registry, |_| unreachable!())
            .unwrap_err();
        assert!(err.contains("待办管理") && err.contains("划选建待办"));
    }

    #[test]
    fn swapping_owned_keys_skips_probes_and_external_conflicts_keep_old_bindings() {
        let registry = ModuleRegistry::new();
        let mut manager = HotkeyManager::new();
        manager
            .registered_kbd
            .insert(TRIGGER_ID_QUICK_LAUNCH, HotkeyAction::QuickLaunch);
        manager
            .registered_kbd
            .insert(TRIGGER_ID_MAIN_WINDOW, HotkeyAction::ShowMainWindow);
        let mut old = AppConfig::default();
        old.app.main_window_hotkey = "Ctrl+M".into();
        let mut next = old.clone();
        next.app.main_window_hotkey = old.app.quick_launch_hotkey.clone();
        next.app.quick_launch_hotkey = old.app.main_window_hotkey.clone();
        manager
            .validate_with(&old, &next, &registry, |_| unreachable!())
            .unwrap();

        next.app.quick_launch_hotkey = "alt+ctrl+k".into();
        let err = manager
            .validate_with(&old, &next, &registry, |key| {
                assert_eq!(key.format_canonical(), "Ctrl+Alt+K");
                Err("已占用".into())
            })
            .unwrap_err();
        assert!(
            err.contains("快捷启动入口") && err.contains("Ctrl+Alt+K") && err.contains("已占用")
        );
        assert_eq!(
            manager.resolve(TRIGGER_ID_QUICK_LAUNCH),
            Some(&HotkeyAction::QuickLaunch)
        );
        assert_eq!(
            manager.resolve(TRIGGER_ID_MAIN_WINDOW),
            Some(&HotkeyAction::ShowMainWindow)
        );
    }

    #[test]
    fn recovery_while_recording_cannot_reactivate_a_mouse_binding() {
        let mut manager = HotkeyManager::new();
        manager.registered_mouse.insert(1, HotkeyAction::QuickLaunch);
        manager.mouse_error = Some("安装失败".into());
        assert_eq!(manager.registration_error(None), Some("安装失败"));
        assert!(manager.registration_error(Some("screenshot")).is_none());
        let hwnd = std::ptr::null_mut();
        manager.unregister_all(hwnd);
        manager.restore_mouse(hwnd);
        manager.retry_mouse(hwnd);
        assert!(manager.resolve(1).is_none() && manager.listener.is_none());
        assert!(manager.mouse_error.is_none() && manager.retry == 0);
    }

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
