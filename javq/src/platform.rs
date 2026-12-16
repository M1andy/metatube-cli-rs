//! Windows 进程组、身份校验和进程树生命周期。
use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::null;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{ensure, Result};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, FILETIME, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{
    GenerateConsoleCtrlEvent, SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, TerminateProcess, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

pub static INTERRUPTS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn interrupt(code: u32) -> i32 {
    if matches!(code, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        INTERRUPTS.fetch_add(1, Ordering::SeqCst);
        1
    } else {
        0
    }
}

pub fn install() -> io::Result<()> {
    if unsafe { SetConsoleCtrlHandler(Some(interrupt), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn request_break(pid: u32) -> bool {
    // 独立进程组忽略 CTRL_C_EVENT，jasna 使用 CTRL_BREAK_EVENT 保存断点。
    unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) != 0 }
}

fn open(pid: u32, access: u32) -> io::Result<Option<OwnedHandle>> {
    // OpenProcess 返回的句柄交给 OwnedHandle 独占，直到完成身份校验与操作。
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | access, 0, pid) };
    if raw.is_null() {
        let err = io::Error::last_os_error();
        return if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(None)
        } else {
            Err(err)
        };
    }
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(raw) }))
}

fn token(h: &OwnedHandle) -> io::Result<Option<String>> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    if unsafe {
        GetProcessTimes(
            h.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if exited.dwHighDateTime != 0 || exited.dwLowDateTime != 0 {
        return Ok(None);
    }
    Ok(Some(format!(
        "{:08x}{:08x}",
        created.dwHighDateTime, created.dwLowDateTime
    )))
}

pub fn identity(pid: u32) -> io::Result<Option<String>> {
    if pid == 0 {
        return Ok(None);
    }
    match open(pid, 0)? {
        Some(h) => token(&h),
        None => Ok(None),
    }
}

/// 旧 worker 可能没有 Job Object。先固定句柄，核对创建时间，再从叶子进程开始回收。
pub fn terminate_tree(pid: u32, expected: &str) -> Result<()> {
    let access = PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
    let Some(root) = open(pid, access)? else {
        return Ok(());
    };
    if token(&root)?.as_deref() != Some(expected) {
        return Ok(());
    }
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error().into());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut pairs = Vec::new();
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        pairs.push((entry.th32ParentProcessID, entry.th32ProcessID));
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let mut tree = vec![(pid, expected.to_string(), root)];
    let mut i = 0;
    while i < tree.len() {
        for &(parent, child) in &pairs {
            if parent != tree[i].0 || tree.iter().any(|p| p.0 == child) {
                continue;
            }
            if let Some(h) = open(child, access)? {
                if let Some(time) = token(&h)? {
                    if time >= tree[i].1 {
                        ensure!(child != std::process::id(), "拒绝终止当前 worker");
                        tree.push((child, time, h));
                    }
                }
            }
        }
        i += 1;
    }
    for (id, _, handle) in tree.into_iter().rev() {
        if token(&handle)?.is_some() {
            unsafe {
                TerminateProcess(handle.as_raw_handle(), 1);
            }
            ensure!(
                unsafe { WaitForSingleObject(handle.as_raw_handle(), 15000) } == WAIT_OBJECT_0,
                "无法终止旧进程 PID {id}"
            );
        }
    }
    Ok(())
}

pub struct Group {
    pub child: Child,
    job: Option<OwnedHandle>,
}

impl Group {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        let child = cmd.creation_flags(CREATE_NEW_PROCESS_GROUP).spawn()?;
        // 子进程可能瞬间结束，或外层宿主禁止嵌套 Job。此时仍可按身份回收。
        let job = attach(&child).ok();
        Ok(Self { child, job })
    }
    pub fn kill(&mut self) -> Result<()> {
        if self.job.take().is_none() {
            let pid = self.child.id();
            if let Some(token) = identity(pid)? {
                terminate_tree(pid, &token)?;
            }
        }
        self.child.wait()?;
        Ok(())
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) && self.kill().is_err() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn attach(child: &Child) -> io::Result<OwnedHandle> {
    // 句柄不可继承，worker 被强制结束时 Windows 自动回收整个 Job。
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )
    } == 0
        || unsafe { AssignProcessToJobObject(raw, child.as_raw_handle()) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}
