//! 本机任务计划程序 2.0。调用方先核实当前用户、管理员权限和受保护的正式版路径。
use std::{
    ffi::c_void,
    mem::{transmute, zeroed},
    path::Path,
    ptr,
};
use windows_sys::{
    Win32::{
        Foundation::{RPC_E_CHANGED_MODE, SysAllocStringLen, SysFreeString},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Variant::{VARIANT, VT_BSTR},
        },
    },
    core::{BSTR, GUID},
};

use super::LOGIN_ARG;

const TASK_NS: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";
const SOURCE: &str = "mytools.login";
const TASK_CREATE: i32 = 2;
const TASK_LOGON_INTERACTIVE_TOKEN: i32 = 3;
const NOT_FOUND: i32 = 0x80070002u32 as i32;

pub(super) fn registered(exe: &Path, sid: &str) -> Result<bool, String> {
    login_task(exe, sid, None)
}

pub(super) fn set_enabled(exe: &Path, sid: &str, enabled: bool) -> Result<(), String> {
    if cfg!(any(debug_assertions, test)) {
        return Err("研发和测试版本不修改管理员登录任务".into());
    }
    login_task(exe, sid, Some(enabled)).map(|_| ())
}

struct Login<'a> {
    exe: &'a str,
    sid: &'a str,
}

impl<'a> Login<'a> {
    fn new(exe: &'a Path, sid: &'a str) -> Result<Self, String> {
        let path = exe.to_str().ok_or("程序路径无法转换为 XML")?;
        // 路径在 XPath 中作为双引号字面量使用。禁止任务计划程序展开环境变量。
        if !exe.is_absolute()
            || !path.to_ascii_lowercase().ends_with(r"\mytools\mytools.exe")
            || path.contains(['"', '%', '\0', '\r', '\n'])
            || !sid.strip_prefix("S-1-").is_some_and(|s| {
                s.split('-')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            })
        {
            return Err("管理员登录任务的程序路径或用户标识无效".into());
        }
        Ok(Self { exe: path, sid })
    }

    fn xml(&self) -> String {
        let path = self
            .exe
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let sid = self.sid;
        format!(
            r#"<Task version="1.2" xmlns="{TASK_NS}">
  <RegistrationInfo><Source>{SOURCE}</Source><Description>以管理员身份启动 mytools</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="User"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <AllowStartOnDemand>false</AllowStartOnDemand>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <Enabled>true</Enabled><Hidden>false</Hidden><ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="User"><Exec><Command>{path}</Command><Arguments>{LOGIN_ARG}</Arguments></Exec></Actions>
</Task>"#
        )
    }

    fn matches(&self, xml: &Text) -> Result<bool, String> {
        // 使用 MSXML 6 的命名空间和 XPath 匹配实际节点，忽略系统补写的注册时间和默认值。
        let sid = self.sid;
        let path = self.exe;
        let query = Text::new(&format!(
            r#"/t:Task[
            t:RegistrationInfo/t:Source='{SOURCE}'
            and count(t:Principals/*)=1
            and t:Principals/t:Principal[t:UserId='{sid}' and t:LogonType='InteractiveToken' and t:RunLevel='HighestAvailable']
            and count(t:Triggers/*)=1
            and t:Triggers/t:LogonTrigger[t:UserId='{sid}' and not(t:Enabled[.!='true'] | t:Repetition | t:StartBoundary | t:EndBoundary | t:Delay | t:ExecutionTimeLimit[.!='PT0S'])]
            and t:Settings[t:AllowStartOnDemand='false' and t:StopIfGoingOnBatteries='false' and t:DisallowStartIfOnBatteries='false'
                and t:ExecutionTimeLimit='PT0S' and not(t:Hidden[.!='false'] | t:Enabled[.!='true'])]
            and count(t:Actions/*)=1
            and t:Actions/t:Exec[t:Command="{path}" and t:Arguments='{LOGIN_ARG}' and not(t:WorkingDirectory)]
        ]"#
        ))?;
        let doc = Com::create(
            GUID::from_u128(0x88d96a05_f192_11d4_a65f_0040963251e5),
            GUID::from_u128(0x2933bf95_7b36_11d2_b20e_00c04f983e60),
        )?;
        let key = Text::new("SelectionNamespaces")?;
        let ns = Text::new(&format!("xmlns:t='{TASK_NS}'"))?;
        // SAFETY: msxml6.h，IXMLDOMDocument2::loadXML、setProperty、selectSingleNode。
        unsafe {
            let load: extern "system" fn(Raw, BSTR, *mut i16) -> i32 = transmute(doc.slot(65));
            let property: extern "system" fn(Raw, BSTR, VARIANT) -> i32 = transmute(doc.slot(80));
            let select: extern "system" fn(Raw, BSTR, *mut Raw) -> i32 = transmute(doc.slot(37));
            let mut valid = 0;
            check(load(doc.0, xml.0, &mut valid))?;
            if valid == 0 {
                return Err("无法解析管理员登录任务".into());
            }
            check(property(doc.0, key.0, ns.variant()))?;
            let mut node = ptr::null_mut();
            check(select(doc.0, query.0, &mut node))?;
            if node.is_null() {
                return Ok(false);
            }
            drop(Com(node));
            Ok(true)
        }
    }
}

fn scheduler() -> Result<Com, String> {
    let service = Com::create(
        GUID::from_u128(0x0f87369f_a4e5_4cfc_bd3e_73e6154572dd),
        GUID::from_u128(0x2faba4c7_4da9_4013_9697_20cc3fd40f85),
    )?;
    // SAFETY: taskschd.h，ITaskService::Connect，空 VARIANT 仅连接本机、使用当前令牌。
    unsafe {
        let empty: VARIANT = zeroed();
        let connect: extern "system" fn(Raw, VARIANT, VARIANT, VARIANT, VARIANT) -> i32 =
            transmute(service.slot(10));
        check(connect(service.0, empty, empty, empty, empty))?;
    }
    Ok(service)
}

fn login_task(exe: &Path, sid: &str, desired: Option<bool>) -> Result<bool, String> {
    let login = Login::new(exe, sid)?;
    let _apartment = Apartment::enter()?;
    let service = scheduler()?;
    let root = Text::new(r"\")?;
    let name = Text::new(&format!("mytools-Login-{sid}"))?;
    // SAFETY: taskschd.h，ITaskService::GetFolder 和任务文件夹接口。
    unsafe {
        let folder: extern "system" fn(Raw, BSTR, *mut Raw) -> i32 = transmute(service.slot(7));
        let folder = Com::out(|p| folder(service.0, root.0, p))?;

        // ITaskFolder::GetTask、IRegisteredTask::get_Xml。权限错误不能当成任务缺失。
        let get: extern "system" fn(Raw, BSTR, *mut Raw) -> i32 = transmute(folder.slot(13));
        let mut raw = ptr::null_mut();
        let hr = get(folder.0, name.0, &mut raw);
        if hr != NOT_FOUND {
            check(hr)?;
            let task = Com::from_raw(raw)?;
            if desired == Some(true) {
                return Err("同名登录任务已存在，请重新打开本体设置".into());
            }
            let read: extern "system" fn(Raw, *mut BSTR) -> i32 = transmute(task.slot(20));
            let mut xml = Text(ptr::null());
            check(read(task.0, &mut xml.0))?;
            if xml.0.is_null() || !login.matches(&xml)? {
                return Err("同名登录任务与当前程序不符，已保留原任务".into());
            }
            if desired == Some(false) {
                // ITaskFolder::DeleteTask，仅删除刚刚核对过的任务。
                let delete: extern "system" fn(Raw, BSTR, i32) -> i32 = transmute(folder.slot(15));
                check(delete(folder.0, name.0, 0))?;
                return Ok(false);
            }
            return Ok(true);
        }
        if desired != Some(true) {
            return Ok(false);
        }
        // ITaskFolder::RegisterTask。仅新建，不更新同名任务，不传密码，不调用 Run。
        let register: extern "system" fn(
            Raw,
            BSTR,
            BSTR,
            i32,
            VARIANT,
            VARIANT,
            i32,
            VARIANT,
            *mut Raw,
        ) -> i32 = transmute(folder.slot(16));
        let xml = Text::new(&login.xml())?;
        let user = Text::new(sid)?;
        let empty: VARIANT = zeroed();
        Com::out(|p| {
            register(
                folder.0,
                name.0,
                xml.0,
                TASK_CREATE,
                user.variant(),
                empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                empty,
                p,
            )
        })?;
        Ok(true)
    }
}

fn check(hr: i32) -> Result<(), String> {
    if hr < 0 {
        Err(format!("无法访问或修改管理员登录任务（0x{hr:08X}）"))
    } else {
        Ok(())
    }
}

struct Apartment(bool);

impl Apartment {
    fn enter() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr != RPC_E_CHANGED_MODE {
            check(hr)?;
        }
        Ok(Self(hr >= 0))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

type Raw = *mut c_void;
struct Com(Raw);

impl Com {
    fn create(class: GUID, iid: GUID) -> Result<Self, String> {
        Self::out(|p| unsafe {
            CoCreateInstance(&class, ptr::null_mut(), CLSCTX_INPROC_SERVER, &iid, p)
        })
    }

    fn out(call: impl FnOnce(*mut Raw) -> i32) -> Result<Self, String> {
        let mut raw = ptr::null_mut();
        check(call(&mut raw))?;
        Self::from_raw(raw)
    }

    fn from_raw(raw: Raw) -> Result<Self, String> {
        if raw.is_null() {
            return Err("系统未返回任务计划程序接口".into());
        }
        Ok(Self(raw))
    }

    unsafe fn slot(&self, index: usize) -> *const c_void {
        unsafe { *(*(self.0 as *const *const *const c_void)).add(index) }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        let release: extern "system" fn(Raw) -> u32 = unsafe { transmute(self.slot(2)) };
        release(self.0);
    }
}

struct Text(BSTR);

impl Text {
    fn new(s: &str) -> Result<Self, String> {
        let wide: Vec<_> = s.encode_utf16().collect();
        let text = unsafe { SysAllocStringLen(wide.as_ptr(), wide.len() as u32) };
        if text.is_null() {
            return Err("无法分配任务计划程序字符串".into());
        }
        Ok(Self(text))
    }

    // 输入参数借用现有 BSTR，所有权仍属于 Text。
    fn variant(&self) -> VARIANT {
        unsafe {
            let mut arg: VARIANT = zeroed();
            arg.Anonymous.Anonymous.vt = VT_BSTR;
            arg.Anonymous.Anonymous.Anonymous.bstrVal = self.0;
            arg
        }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        unsafe { SysFreeString(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-1-2-3-1001";
    const EXE: &str = r"C:\Apps & 工具\mytools\mytools.exe";

    #[test]
    #[ignore = "只读核对当前账户的 mytools 登录任务查询接口"]
    fn local_login_task_query_is_read_only() -> Result<(), String> {
        let sid = crate::app::elevation::user_sid()?;
        registered(&super::super::location::expected_exe()?, &sid)?;
        Ok(())
    }

    #[test]
    fn scheduler_round_trips_the_definition_without_registering_it() -> Result<(), String> {
        let _apartment = Apartment::enter()?;
        let service = scheduler()?;
        let sid = crate::app::elevation::user_sid()?;
        let login = Login::new(Path::new(EXE), &sid)?;
        let xml = Text::new(&login.xml())?;
        // 只在内存中创建 ITaskDefinition，往返 XmlText，完全不打开任务文件夹。
        unsafe {
            let new: extern "system" fn(Raw, u32, *mut Raw) -> i32 = transmute(service.slot(9));
            let definition = Com::out(|p| new(service.0, 0, p))?;
            let put: extern "system" fn(Raw, BSTR) -> i32 = transmute(definition.slot(20));
            let get: extern "system" fn(Raw, *mut BSTR) -> i32 = transmute(definition.slot(19));
            check(put(definition.0, xml.0))?;
            let mut normalized = Text(ptr::null());
            check(get(definition.0, &mut normalized.0))?;
            assert!(!normalized.0.is_null() && login.matches(&normalized)?);
        }
        Ok(())
    }

    #[test]
    fn login_task_recognizes_only_the_expected_definition_in_memory() {
        let _apartment = Apartment::enter().unwrap();
        let login = Login::new(Path::new(EXE), SID).unwrap();
        let xml = login.xml();
        let matches = |s: &str| login.matches(&Text::new(s).unwrap()).unwrap();
        assert!(matches(&xml));
        for changed in [
            xml.replace("Apps", "Other"),
            xml.replacen(SID, "S-1-5-18", 1),
            xml.replace("InteractiveToken", "Password"),
            xml.replace("HighestAvailable", "LeastPrivilege"),
            xml.replace("--autostart", "--another"),
            xml.replace(
                "</Actions>",
                "<Exec><Command>other.exe</Command></Exec></Actions>",
            ),
            xml.replace("</Triggers>", "<BootTrigger/></Triggers>"),
            xml.replace("<AllowStartOnDemand>false", "<AllowStartOnDemand>true"),
            xml.replace("PT0S", "PT72H"),
            xml.replace("<Hidden>false", "<Hidden>true"),
        ] {
            assert!(!matches(&changed));
        }
    }

    #[test]
    fn test_build_refuses_writes_and_invalid_parameters() {
        let exe = Path::new(EXE);
        assert!(set_enabled(exe, SID, true).is_err());
        assert!(set_enabled(exe, SID, false).is_err());
        assert!(Login::new(exe, "S-1-5-18\\other").is_err());
        assert!(Login::new(Path::new(r"C:\other.exe"), SID).is_err());
        assert!(Login::new(Path::new(r"C:\%TEMP%\mytools\mytools.exe"), SID).is_err());
    }
}
