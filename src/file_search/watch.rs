//! 每个索引根目录一个重叠 I/O 请求。空闲时连同查询事件一起等待，不轮询磁盘。
use std::{
    collections::BTreeSet,
    ffi::OsString,
    io, mem,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    Storage::FileSystem::*,
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::*,
    },
};

pub(super) fn event(manual: bool) -> io::Result<OwnedHandle> {
    let handle = unsafe { CreateEventW(ptr::null(), manual as i32, 0, ptr::null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(super) fn wake(handle: &OwnedHandle) {
    unsafe {
        SetEvent(handle.as_raw_handle());
    }
}

pub(super) struct Watch {
    root: PathBuf,
    dir: OwnedHandle,
    signal: OwnedHandle,
    op: Box<OVERLAPPED>,
    buffer: Box<[u32]>,
    pending: bool,
}

impl Watch {
    pub fn new(path: &Path) -> io::Result<Self> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let dir = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_DELETE | FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if dir == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut watch = Self {
            root: path.into(),
            dir: unsafe { OwnedHandle::from_raw_handle(dir) },
            signal: event(true)?,
            op: Box::new(unsafe { mem::zeroed() }),
            buffer: vec![0; 16 * 1024].into_boxed_slice(),
            pending: false,
        };
        watch.arm()?;
        Ok(watch)
    }
    fn arm(&mut self) -> io::Result<()> {
        unsafe {
            *self.op = mem::zeroed();
            self.op.hEvent = self.signal.as_raw_handle();
            ResetEvent(self.op.hEvent);
            // Box 地址固定，完成或取消前不会读写请求和缓冲区。
            if ReadDirectoryChangesW(
                self.dir.as_raw_handle(),
                self.buffer.as_mut_ptr().cast(),
                mem::size_of_val(&*self.buffer) as u32,
                1,
                FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_FILE_NAME,
                ptr::null_mut(),
                &mut *self.op,
                None,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        self.pending = true;
        Ok(())
    }

    pub fn collect(&mut self, changed: &mut BTreeSet<PathBuf>) -> io::Result<bool> {
        if unsafe { WaitForSingleObject(self.signal.as_raw_handle(), 0) } != WAIT_OBJECT_0 {
            return Ok(true);
        }
        let mut bytes = 0;
        let ok = unsafe { GetOverlappedResult(self.dir.as_raw_handle(), &*self.op, &mut bytes, 1) };
        self.pending = false;
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // 通知溢出会返回零字节，此时需要重建，不能继续假设目录是最新的。
        let complete = bytes > 0 && parse(&self.root, &self.buffer, bytes as usize, changed);
        self.arm()?;
        Ok(complete)
    }
}

fn parse(root: &Path, buf: &[u32], bytes: usize, changed: &mut BTreeSet<PathBuf>) -> bool {
    if bytes > mem::size_of_val(buf) {
        return false;
    }
    let mut offset = 0;
    while offset + 12 <= bytes {
        let i = offset / 4;
        let next = buf[i] as usize;
        let len = buf[i + 2] as usize;
        if len == 0 || !len.is_multiple_of(2) || offset + 12 + len > bytes {
            return false;
        }
        let wide =
            unsafe { std::slice::from_raw_parts(buf.as_ptr().add(i + 3).cast::<u16>(), len / 2) };
        let path = root.join(OsString::from_wide(wide));
        if let Some(parent) = path.parent() {
            changed.insert(parent.to_path_buf());
        }
        if next == 0 {
            return true;
        }
        if next < 12 + len || !next.is_multiple_of(4) {
            return false;
        }
        offset += next;
    }
    false
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.pending {
            // CancelIoEx 只提交取消请求，仍须等 I/O 结束才能释放内存。
            unsafe {
                CancelIoEx(self.dir.as_raw_handle(), &*self.op);
                let mut bytes = 0;
                GetOverlappedResult(self.dir.as_raw_handle(), &*self.op, &mut bytes, 1);
            }
        }
    }
}

pub(super) fn wait(signal: &OwnedHandle, watches: &[Watch], ms: u32) {
    let mut handles = [ptr::null_mut::<std::ffi::c_void>(); 64];
    handles[0] = signal.as_raw_handle();
    for (slot, w) in handles[1..].iter_mut().zip(watches) {
        *slot = w.signal.as_raw_handle();
    }
    unsafe {
        WaitForMultipleObjects(
            (watches.len() + 1) as u32,
            handles.as_ptr() as *const HANDLE,
            0,
            ms,
        );
    }
}
