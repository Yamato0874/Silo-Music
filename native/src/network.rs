use std::ffi::OsStr;
use std::io;
use std::os::windows::{ffi::OsStrExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{atomic::{AtomicU32, Ordering}, mpsc};

use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenProcess, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    CREATE_NO_WINDOW, EVENT_MODIFY_STATE, PROCESS_SYNCHRONIZE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

const HELPER: &str = "--youtube-network-helper";
const PROFILE: &str = include_str!("../assets/youtube-zapret/youtube.conf");
static NEXT_SESSION: AtomicU32 = AtomicU32::new(0);

#[derive(Default)]
pub struct Network {
    session: Option<Session>,
}

struct Session {
    stop: OwnedHandle,
    ready: OwnedHandle,
    launching: mpsc::Receiver<io::Result<OwnedHandle>>,
    process: Option<OwnedHandle>,
}

impl Network {
    pub fn active(&self) -> bool {
        self.session.is_some()
    }

    pub fn running(&self) -> bool {
        self.session.as_ref().is_some_and(|session| signaled(&session.ready))
    }

    pub fn start(&mut self) -> io::Result<()> {
        let exe = std::env::current_exe()?;
        let folder = runtime_folder(&exe)?;
        if !folder.join("bin/winws2.exe").is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "youtube-zapret/bin/winws2.exe"));
        }
        let pid = std::process::id();
        let index = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        let stop = create_event(&event_name(pid, index, "stop"))?;
        let ready = create_event(&event_name(pid, index, "ready"))?;
        let (sender, launching) = mpsc::channel();
        std::thread::Builder::new().name("youtube-network".into()).spawn(move || {
            let _ = sender.send(elevate(&exe, pid, index));
        })?;
        self.session = Some(Session { stop, ready, launching, process: None });
        Ok(())
    }

    pub fn poll(&mut self) -> io::Result<()> {
        if let Some(session) = self.session.as_mut() {
            if session.process.is_none() {
                match session.launching.try_recv() {
                    Ok(result) => session.process = Some(result?),
                    Err(mpsc::TryRecvError::Empty) => return Ok(()),
                    Err(mpsc::TryRecvError::Disconnected) => return Err(io::Error::other("YouTube helper launch ended")),
                }
            }
            if session.process.as_ref().is_some_and(signaled) {
                return Err(io::Error::other("YouTube helper stopped"));
            }
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(session) = self.session.take() {
            signal(&session.stop);
        }
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.stop();
    }
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

fn signaled(handle: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_OBJECT_0 }
}

fn signal(handle: &OwnedHandle) {
    unsafe { SetEvent(handle.as_raw_handle()) };
}

fn event_name(pid: u32, index: u32, purpose: &str) -> Vec<u16> {
    wide(format!("Local\\Silo-YouTube-{pid}-{index}-{purpose}"))
}

fn create_event(name: &[u16]) -> io::Result<OwnedHandle> {
    owned(unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) })
}

fn runtime_folder(exe: &Path) -> io::Result<PathBuf> {
    let folder = exe.parent().ok_or_else(|| io::Error::other("Silo executable directory"))?;
    Ok(folder.join("youtube-zapret"))
}

fn elevate(exe: &Path, pid: u32, index: u32) -> io::Result<OwnedHandle> {
    let verb = wide("runas");
    let file = wide(exe);
    let args = wide(format!("{HELPER} {pid} {index}"));
    let mut launch: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    launch.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    launch.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    launch.lpVerb = verb.as_ptr();
    launch.lpFile = file.as_ptr();
    launch.lpParameters = args.as_ptr();
    launch.nShow = SW_HIDE;
    if unsafe { ShellExecuteExW(&mut launch) } == 0 {
        return Err(io::Error::last_os_error());
    }
    owned(launch.hProcess)
}

pub fn maybe_run_helper() -> Option<io::Result<()>> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != HELPER {
        return None;
    }
    let parse = |arg: Option<std::ffi::OsString>| {
        arg.and_then(|arg| arg.to_str()?.parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "YouTube helper argument"))
    };
    Some((|| helper(parse(args.next())?, parse(args.next())?))())
}

fn helper(pid: u32, index: u32) -> io::Result<()> {
    let parent = owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) })?;
    let stop = owned(unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, event_name(pid, index, "stop").as_ptr()) })?;
    let ready = owned(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name(pid, index, "ready").as_ptr()) })?;
    if signaled(&parent) || signaled(&stop) {
        return Ok(());
    }

    let folder = runtime_folder(&std::env::current_exe()?)?;
    let mut child = Command::new(folder.join("bin/winws2.exe"))
        .current_dir(&folder)
        .args(PROFILE.lines())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    crate::ytdlp::kill_with_us(&child);
    let handles = [parent.as_raw_handle(), stop.as_raw_handle(), child.as_raw_handle()];
    let wait = |timeout| unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, timeout) };
    if wait(400) == WAIT_TIMEOUT {
        signal(&ready);
        wait(u32::MAX);
    }
    let _ = child.kill();
    child.wait()?;
    Ok(())
}
