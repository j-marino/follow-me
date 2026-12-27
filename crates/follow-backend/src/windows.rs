//! Windows backend: low-level hooks for keys, buttons and pointer position;
//! Raw Input for relative motion; `SendInput` for injection.

use crate::{Check, CheckStatus, LockState};
use anyhow::{bail, Context, Result};
use follow_core::event::{mono_us, CapturedEvent, InputEvent, MouseButton};
use follow_core::hub::{Decision, Entry, Matcher, Mods};
use follow_core::keys::{Key, KeySet};
use follow_core::player::Injector;
use follow_core::screens::Area;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicI32;
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Media::timeBeginPeriod;
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSActive, WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
    WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
    DESKTOP_READOBJECTS, HDESK, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, OpenProcessToken,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VSC_TO_VK_EX,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT,
    RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const SUPPORTS_ABSOLUTE: bool = true;

/// Marks our own events, on top of the flag Windows sets on injected input.
const INJECT_TAG: usize = 0x464F_4C4C;

static SENDER: Mutex<Option<Sender<CapturedEvent>>> = Mutex::new(None);
static HELD_KEYS: Mutex<KeySet> = Mutex::new(KeySet::new());
/// Matched in the hooks so triggers can be swallowed.
static HUB: Mutex<Matcher> = Mutex::new(Matcher::new());
/// Unassigned, for `hook::Reaction::mask`.
const MASK_VK: u16 = 0xE8;
static WHEEL_Y: AtomicI32 = AtomicI32::new(0);
static WHEEL_X: AtomicI32 = AtomicI32::new(0);

pub fn init() {
    unsafe {
        // Without this, positions are scaled on high-DPI displays and clicks
        // land in the wrong place. Sleep granularity defaults to about 15 ms.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        timeBeginPeriod(1);
    }
}

fn emit(event: InputEvent, hub: Option<u16>) {
    if let Some(tx) = SENDER.lock().unwrap().as_ref() {
        let mut captured = CapturedEvent::new(mono_us(), event);
        captured.hub = hub;
        let _ = tx.send(captured);
    }
}

fn hub_decision(event: &InputEvent, fresh: bool) -> (Decision, Mods) {
    let mut matcher = HUB.lock().unwrap();
    let decision = if fresh {
        matcher.on_event(event)
    } else {
        matcher.repeat(event)
    };
    (decision, matcher.mods())
}

fn send_mask_key() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: MASK_VK,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECT_TAG,
            },
        },
    };
    let inputs = [key(0), key(KEYEVENTF_KEYUP)];
    // SAFETY: two well-formed inputs.
    unsafe { SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32) };
}

/// Whether the hook should swallow the event.
fn pass_on(event: InputEvent, fresh: bool, physical: bool) -> bool {
    let (decision, mods) = hub_decision(&event, fresh);
    let reaction = crate::hook::react(decision, mods, &event, fresh, physical);
    if let Some(hub) = reaction.send {
        emit(event, hub);
    }
    if reaction.mask {
        send_mask_key();
    }
    reaction.swallow
}

pub fn set_hub(table: Option<Vec<Entry>>) -> bool {
    HUB.lock().unwrap().set_table(table.unwrap_or_default());
    true
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let ext = info.flags & LLKHF_EXTENDED != 0;
        // F13 to F24 by their key codes, as devices differ in the scan codes
        // they send for them.
        let key = crate::hook::f_key_from_vk(info.vkCode)
            .or_else(|| Key::from_scan(info.scanCode as u16, ext));
        if info.flags & LLKHF_INJECTED != 0 {
            // Another program's, such as a mouse's software sending F13 for a
            // side button: the hub's if it matches, and never recorded or
            // counted as the user's. Never follow-me's own.
            if let (Some(key), false) = (key, info.dwExtraInfo == INJECT_TAG) {
                let fresh = note_held(&INJECTED_HELD, key, down);
                if pass_on(InputEvent::Key { key, down }, fresh, false) {
                    return 1;
                }
            }
        } else if let Some(key) = key {
            // Windows repeats key-down while a key is held. A repeated
            // hotkey would otherwise toggle recording or pause repeatedly.
            let changed = note_held(&HELD_KEYS, key, down);
            if pass_on(InputEvent::Key { key, down }, changed, true) {
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

static INJECTED_HELD: Mutex<KeySet> = Mutex::new(KeySet::new());

/// Whether a key went down or up, rather than repeated.
fn note_held(held: &Mutex<KeySet>, key: Key, down: bool) -> bool {
    let mut held = held.lock().unwrap();
    if down {
        held.insert(key)
    } else {
        held.remove(key)
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        if info.flags & LLMHF_INJECTED == 0 {
            let high = (info.mouseData >> 16) as u16;
            let x_button = if high == XBUTTON1 {
                MouseButton::Back
            } else {
                MouseButton::Forward
            };
            let button = |button, down| Some(InputEvent::Button { button, down });
            let event = match wparam as u32 {
                WM_MOUSEMOVE => Some(InputEvent::MoveAbs {
                    x: info.pt.x,
                    y: info.pt.y,
                }),
                WM_LBUTTONDOWN => button(MouseButton::Left, true),
                WM_LBUTTONUP => button(MouseButton::Left, false),
                WM_RBUTTONDOWN => button(MouseButton::Right, true),
                WM_RBUTTONUP => button(MouseButton::Right, false),
                WM_MBUTTONDOWN => button(MouseButton::Middle, true),
                WM_MBUTTONUP => button(MouseButton::Middle, false),
                WM_XBUTTONDOWN => button(x_button, true),
                WM_XBUTTONUP => button(x_button, false),
                WM_MOUSEWHEEL => match crate::hook::carry_wheel(&WHEEL_Y, i32::from(high as i16)) {
                    0 => None,
                    dy => Some(InputEvent::Wheel { dx: 0, dy }),
                },
                WM_MOUSEHWHEEL => {
                    match crate::hook::carry_wheel(&WHEEL_X, i32::from(high as i16)) {
                        0 => None,
                        dx => Some(InputEvent::Wheel { dx, dy: 0 }),
                    }
                }
                _ => None,
            };
            if let Some(event) = event {
                if pass_on(event, true, true) {
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        let mut raw: RAWINPUT = zeroed();
        let mut size = size_of::<RAWINPUT>() as u32;
        let read = GetRawInputData(
            lparam as HRAWINPUT,
            RID_INPUT,
            (&raw mut raw).cast(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        // Injected motion arrives with a null device handle.
        if read != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE && !raw.header.hDevice.is_null() {
            let mouse = raw.data.mouse;
            if u32::from(mouse.usFlags) & u32::from(MOUSE_MOVE_ABSOLUTE) == 0
                && (mouse.lLastX != 0 || mouse.lLastY != 0)
            {
                let event = InputEvent::MoveRel {
                    dx: mouse.lLastX,
                    dy: mouse.lLastY,
                };
                emit(event, None);
            }
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Hooks need a thread running a message loop, so setup happens on that thread
/// and its outcome is sent back.
unsafe fn run_capture_thread(ready: Sender<Result<()>>) {
    let setup = || -> Result<()> {
        let instance = GetModuleHandleW(null());
        let class_name: Vec<u16> = "follow-me-raw-input\0".encode_utf16().collect();
        let mut class: WNDCLASSW = zeroed();
        class.lpfnWndProc = Some(window_proc);
        class.hInstance = instance;
        class.lpszClassName = class_name.as_ptr();
        if RegisterClassW(&class) == 0 {
            bail!("RegisterClassW failed");
        }
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            bail!("CreateWindowExW failed");
        }
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        if RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) == 0 {
            bail!("RegisterRawInputDevices failed");
        }
        if SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), instance, 0).is_null() {
            bail!("installing the keyboard hook failed");
        }
        if SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), instance, 0).is_null() {
            bail!("installing the mouse hook failed");
        }
        Ok(())
    };
    let result = setup();
    let ok = result.is_ok();
    let _ = ready.send(result);
    if !ok {
        return;
    }
    let mut msg: MSG = zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

pub fn start_capture(tx: Sender<CapturedEvent>) -> Result<()> {
    *SENDER.lock().unwrap() = Some(tx);
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::spawn(move || unsafe { run_capture_thread(ready_tx) });
    ready_rx
        .recv()
        .context("the capture thread exited during setup")?
}

struct SendInputInjector;

pub fn new_injector() -> Result<Box<dyn Injector>> {
    Ok(Box::new(SendInputInjector))
}

fn mouse_input(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECT_TAG,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> Result<()> {
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        bail!("SendInput was blocked. The target window may be elevated (see `follow-me doctor`), or the screen may be locked");
    }
    Ok(())
}

/// Maps virtual-desktop pixels to the 0..=65535 range `SendInput` expects.
fn to_absolute(x: i32, y: i32) -> (i32, i32) {
    let metric = |m| unsafe { GetSystemMetrics(m) };
    let scale = |value: i32, origin: i32, size: i32| {
        ((i64::from(value) - i64::from(origin)) * 65535 / i64::from((size - 1).max(1))) as i32
    };
    (
        scale(x, metric(SM_XVIRTUALSCREEN), metric(SM_CXVIRTUALSCREEN)),
        scale(y, metric(SM_YVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN)),
    )
}

fn move_absolute_flags() -> u32 {
    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK
}

impl Injector for SendInputInjector {
    fn inject(&mut self, event: &InputEvent) -> Result<()> {
        match *event {
            InputEvent::Key { key, down } => {
                let info = key
                    .info()
                    .with_context(|| format!("key {key:?} has no Windows code"))?;
                let mut flags = KEYEVENTF_SCANCODE;
                if info.ext {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                send(&[INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            // Windows ignores this with KEYEVENTF_SCANCODE, but
                            // Wine needs it to produce characters.
                            wVk: unsafe {
                                MapVirtualKeyW(
                                    u32::from(info.scan) | if info.ext { 0xE000 } else { 0 },
                                    MAPVK_VSC_TO_VK_EX,
                                )
                            } as u16,
                            wScan: info.scan,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: INJECT_TAG,
                        },
                    },
                }])
            }
            InputEvent::Button { button, down } => {
                let (flags, data) = match (button, down) {
                    (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON1)),
                    (MouseButton::Back, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
                    (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON2)),
                    (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
                };
                send(&[mouse_input(0, 0, data, flags)])
            }
            InputEvent::MoveRel { dx, dy } => send(&[mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE)]),
            InputEvent::MoveAbs { x, y } => {
                let (ax, ay) = to_absolute(x, y);
                send(&[mouse_input(ax, ay, 0, move_absolute_flags())])
            }
            InputEvent::Wheel { dx, dy } => {
                if dy != 0 {
                    send(&[mouse_input(
                        0,
                        0,
                        (dy * crate::hook::WHEEL_DELTA) as u32,
                        MOUSEEVENTF_WHEEL,
                    )])?;
                }
                if dx != 0 {
                    send(&[mouse_input(
                        0,
                        0,
                        (dx * crate::hook::WHEEL_DELTA) as u32,
                        MOUSEEVENTF_HWHEEL,
                    )])?;
                }
                Ok(())
            }
        }
    }

    fn home(&mut self) -> Result<()> {
        send(&[mouse_input(0, 0, 0, move_absolute_flags())])
    }

    fn supports_absolute(&self) -> bool {
        SUPPORTS_ABSOLUTE
    }
}

pub fn virtual_screen() -> Option<(i32, i32, i32, i32)> {
    let metric = |m| unsafe { GetSystemMetrics(m) };
    let (w, h) = (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN));
    (w > 0 && h > 0).then(|| (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN), w, h))
}

/// This is asked 50 times a second, so it mustn't change anything, as switching
/// desktops would. The lock screen can share the user's desktop until a key is
/// pressed, so the session is asked as well as the desktop.
pub fn lock_state() -> LockState {
    if session_locked() == Some(true) {
        return LockState::Locked;
    }
    unsafe {
        let input = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        // The lock screen and UAC prompts have one that can't be opened.
        if input.is_null() {
            return LockState::Locked;
        }
        let names = (
            desktop_name(input),
            desktop_name(GetThreadDesktop(GetCurrentThreadId())),
        );
        CloseDesktop(input);
        match names {
            (Some(input), Some(ours)) if input == ours => LockState::Unlocked,
            (Some(_), Some(_)) => LockState::Locked,
            _ => LockState::Unknown,
        }
    }
}

/// `None` where Windows doesn't say, as in Wine.
fn session_locked() -> Option<bool> {
    unsafe {
        let (mut buffer, mut bytes) = (null_mut(), 0u32);
        let asked = WTSQuerySessionInformationW(
            null_mut(),
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        );
        if asked == 0 || buffer.is_null() {
            return None;
        }
        let info = buffer.cast::<WTSINFOEXW>();
        let locked = (bytes as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1).then(|| {
            let session = (*info).Data.WTSInfoExLevel1;
            session.SessionState != WTSActive
                || session.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK
        });
        WTSFreeMemory(buffer.cast());
        locked
    }
}

unsafe fn desktop_name(desktop: HDESK) -> Option<Vec<u16>> {
    let mut name = [0u16; 256];
    let mut bytes = 0;
    let got = GetUserObjectInformationW(
        desktop.cast(),
        UOI_NAME,
        name.as_mut_ptr().cast(),
        size_of_val(&name) as u32,
        &mut bytes,
    );
    (got != 0).then(|| name.into_iter().take_while(|&c| c != 0).collect())
}

pub fn monitors() -> Vec<Area> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    const PRIMARY: u32 = 1;

    unsafe extern "system" fn found(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        let list = &mut *(list as *mut Vec<(bool, Area)>);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let r = info.rcMonitor;
            let area = Area::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
            list.push((info.dwFlags & PRIMARY != 0, area));
        }
        1
    }

    let mut list: Vec<(bool, Area)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(found), &raw mut list as LPARAM);
    }
    list.sort_by_key(|(primary, area)| (!primary, area.x, area.y));
    list.into_iter().map(|(_, area)| area).collect()
}

/// Wine says so itself, as `winecfg` can claim any version of Windows.
pub fn under_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    unsafe {
        let module = GetModuleHandleW(ntdll.as_ptr());
        !module.is_null() && GetProcAddress(module, c"wine_get_version".as_ptr().cast()).is_some()
    }
}

pub fn wait_for_new_input(timeout: Option<std::time::Duration>) {
    // Rounded up, or the end of a wait would be spent going round and round.
    let ms = timeout.map_or(u32::MAX, |t| {
        t.as_micros().div_ceil(1000).min(u128::from(u32::MAX - 1)) as u32
    });
    if ms == 0 {
        return;
    }
    unsafe {
        let mut msg: MSG = zeroed();
        // Looking also makes what's there no longer new, so the wait can't be
        // ended by a paint that will never come.
        if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE) == 0 {
            MsgWaitForMultipleObjectsEx(0, null(), ms, QS_ALLINPUT, 0);
        }
    }
}

fn is_elevated() -> bool {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut info: TOKEN_ELEVATION = zeroed();
        let mut size = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut info).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        windows_sys::Win32::Foundation::CloseHandle(token);
        ok != 0 && info.TokenIsElevated != 0
    }
}

pub fn doctor() -> Vec<Check> {
    let mut checks = Vec::new();
    let mut add = |name: &str, status, detail: String| {
        checks.push(Check {
            name: name.into(),
            status,
            detail,
        })
    };
    if is_elevated() {
        add(
            "elevation",
            CheckStatus::Ok,
            "running elevated, so elevated windows can be controlled too".into(),
        );
    } else {
        add(
            "elevation",
            CheckStatus::Warn,
            "not elevated: windows running as administrator won't receive input or be recorded. Run this terminal as administrator only if you need that".into(),
        );
    }
    add(
        "lock detection",
        CheckStatus::Ok,
        format!("{:?}", lock_state()),
    );
    let (tx, _rx) = mpsc::channel();
    match start_capture(tx) {
        Ok(()) => add(
            "capture",
            CheckStatus::Ok,
            "keyboard and mouse hooks installed".into(),
        ),
        Err(e) => add("capture", CheckStatus::Fail, e.to_string()),
    }
    checks
}

const TASK_NAME: &str = "follow-me";

/// schtasks, without a console window flashing up.
fn schtasks_command(args: &[&str]) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = std::process::Command::new("schtasks");
    command.args(args).creation_flags(CREATE_NO_WINDOW);
    command
}

fn schtasks(args: &[&str]) -> Result<()> {
    let out = schtasks_command(args)
        .output()
        .context("running schtasks")?;
    if !out.status.success() {
        bail!(
            "schtasks failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Runs schtasks as administrator, which shows the UAC prompt, and waits for it.
/// Its output can't be read, so a failure only has its exit code.
fn schtasks_elevated(args: &[&str]) -> Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    let verb = wide("runas");
    let file = wide("schtasks.exe");
    let params = wide(&crate::autostart::command_line(args));
    // SAFETY: the strings outlive the call, and the process handle is closed.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            if GetLastError() == ERROR_CANCELLED {
                bail!("not done: administrator permission was refused");
            }
            bail!("couldn't run schtasks as administrator");
        }
        if info.hProcess.is_null() {
            return Ok(());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if code != 0 {
            bail!("schtasks failed as administrator (exit code {code})");
        }
    }
    Ok(())
}

fn schtasks_as_needed(args: &[&str]) -> Result<()> {
    match schtasks(args) {
        Err(_) if !is_elevated() => schtasks_elevated(args),
        r => r,
    }
}

/// `DOMAIN\user`, so the task is this user's even when another account
/// approves the UAC prompt.
fn current_user() -> Result<String> {
    let user = std::env::var("USERNAME").context("USERNAME isn't set")?;
    Ok(match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!("{domain}\\{user}"),
        _ => user,
    })
}

/// Creates the login task, for this user only, from the XML that
/// `autostart::logon_task_xml` builds.
fn create_logon_task(exe: &std::path::Path, arguments: &str) -> Result<()> {
    use crate::autostart::{logon_task_xml, utf16_file};
    let xml = logon_task_xml(&current_user()?, &exe.display().to_string(), arguments);
    let path = std::env::temp_dir().join(format!("follow-me-task-{}.xml", std::process::id()));
    // A new temporary file, removed once schtasks has read it.
    #[allow(clippy::disallowed_methods)]
    std::fs::write(&path, utf16_file(&xml)).context("writing the task file")?;
    let path_str = path.display().to_string();
    let result = schtasks_as_needed(&["/Create", "/F", "/TN", TASK_NAME, "/XML", &path_str]);
    let _ = std::fs::remove_file(&path);
    result
}

pub fn install_autostart(exe: &std::path::Path, args: &[String]) -> Result<String> {
    create_logon_task(exe, &crate::autostart::daemon_arguments(args))?;
    Ok(format!(
        "created the \"{TASK_NAME}\" task, which starts at your next login"
    ))
}

/// Replaces any daemon task.
pub fn install_hub_autostart(exe: &std::path::Path) -> Result<String> {
    create_logon_task(exe, "--background")?;
    Ok("the hub starts when you log in".into())
}

/// Slow without administrator rights, a few seconds, so not for the UI thread.
pub fn hub_autostart_installed() -> bool {
    schtasks_command(&["/Query", "/TN", TASK_NAME, "/V", "/FO", "LIST"])
        .output()
        .is_ok_and(|o| {
            o.status.success() && String::from_utf8_lossy(&o.stdout).contains("--background")
        })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Takes a named mutex for as long as this process lives. False if another
/// process has it.
fn claim(name: &str) -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    static HELD: Mutex<Vec<(String, usize)>> = Mutex::new(Vec::new());
    let mut held = HELD.lock().unwrap();
    if held.iter().any(|(n, _)| n == name) {
        return true;
    }
    let wname = wide(name);
    // SAFETY: a valid name; the handle is kept open until the process ends.
    unsafe {
        let handle = CreateMutexW(null(), 1, wname.as_ptr());
        if handle.is_null() {
            return false;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            windows_sys::Win32::Foundation::CloseHandle(handle);
            return false;
        }
        held.push((name.to_string(), handle as usize));
    }
    true
}

/// One process in the session matches combinations; this makes it this one.
pub fn claim_hub() -> bool {
    claim("Local\\follow-me-hub")
}

/// One background hub in the session.
pub fn claim_background() -> bool {
    claim("Local\\follow-me-background")
}

const QUIT_EVENT: &str = "Local\\follow-me-quit";

fn quit_event() -> usize {
    use windows_sys::Win32::System::Threading::CreateEventW;
    static EVENT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    // SAFETY: a valid name; kept for the process's life.
    *EVENT.get_or_init(|| unsafe { CreateEventW(null(), 1, 0, wide(QUIT_EVENT).as_ptr()) as usize })
}

pub fn request_background_quit() {
    use windows_sys::Win32::System::Threading::SetEvent;
    let event = quit_event();
    if event != 0 {
        // SAFETY: a handle from CreateEventW.
        unsafe { SetEvent(event as _) };
    }
}

/// For background mode: whether it's been asked to stop. Clears the request.
pub fn background_quit_requested() -> bool {
    use windows_sys::Win32::System::Threading::{ResetEvent, WaitForSingleObject};
    let event = quit_event();
    // SAFETY: a handle from CreateEventW.
    event != 0
        && unsafe {
            let set = WaitForSingleObject(event as _, 0) == 0;
            if set {
                ResetEvent(event as _);
            }
            set
        }
}

pub fn taken_elsewhere(combo: &follow_core::hub::Combo) -> bool {
    use follow_core::hub::Trigger;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    };
    let Trigger::Key(key) = combo.trigger else {
        return false;
    };
    let Some(info) = key.info() else {
        return false;
    };
    let scan = u32::from(info.scan) | if info.ext { 0xE000 } else { 0 };
    // SAFETY: plain calls; the probe is removed at once.
    unsafe {
        let vk = MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX);
        if vk == 0 {
            return false;
        }
        let m = combo.mods;
        let mut mods = MOD_NOREPEAT;
        for (bit, flag) in [
            (Mods::CTRL, MOD_CONTROL),
            (Mods::SHIFT, MOD_SHIFT),
            (Mods::ALT, MOD_ALT),
            (Mods::WIN, MOD_WIN),
        ] {
            if m.has(bit) {
                mods |= flag;
            }
        }
        const PROBE: i32 = 0x4F4D;
        if RegisterHotKey(null_mut(), PROBE, mods, vk) == 0 {
            return true;
        }
        UnregisterHotKey(null_mut(), PROBE);
    }
    false
}

pub fn uninstall_autostart() -> Result<String> {
    schtasks_as_needed(&["/Delete", "/F", "/TN", TASK_NAME])?;
    Ok(format!("removed the \"{TASK_NAME}\" task"))
}

/// The overlay: a layered window showing a software-drawn image with per-pixel
/// alpha. This is what works on Windows. An OpenGL window that asks to be
/// transparent turns black when it covers the screen, and layered windows are
/// never treated as opaque full-screen.
mod overlay {
    use crate::{NativeOverlay, OverlayEvent};
    use anyhow::{bail, Context, Result};
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyState, VK_CONTROL, VK_ESCAPE, VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_FRAME: u32 = WM_APP + 1;
    const WM_CLICK_THROUGH: u32 = WM_APP + 2;
    const WM_CLOSE_OVERLAY: u32 = WM_APP + 3;

    type Areas = Arc<Mutex<Vec<(i32, i32, i32, i32)>>>;

    /// The next image to show, and the last one's buffer to copy the one after
    /// into: a fresh whole-desktop buffer for each frame costs the GUI's thread
    /// as much again as copying into it.
    #[derive(Default)]
    struct Frames {
        next: Option<Vec<u8>>,
        spare: Option<Vec<u8>>,
    }

    /// Only the window thread reads these, through its window procedure.
    struct Shared {
        let_through: Areas,
        events: Sender<OverlayEvent>,
        wake: Arc<dyn Fn() + Send + Sync>,
        frame: Arc<Mutex<Frames>>,
        position: (i32, i32),
        size: (i32, i32),
        bitmap: HBITMAP,
        bits: *mut u8,
        dc: HDC,
    }

    unsafe fn shared<'a>(hwnd: HWND) -> Option<&'a mut Shared> {
        (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Shared).as_mut()
    }

    unsafe fn present(hwnd: HWND, s: &mut Shared) {
        let Some(frame) = s.frame.lock().unwrap().next.take() else {
            return;
        };
        let bytes = s.size.0 as usize * s.size.1 as usize * 4;
        if frame.len() != bytes {
            return;
        }
        // Windows wants BGRA; the alpha is already premultiplied.
        let out = std::slice::from_raw_parts_mut(s.bits, bytes);
        for (d, &[r, g, b, a]) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(frame.as_chunks::<4>().0)
        {
            *d = [b, g, r, a];
        }
        s.frame.lock().unwrap().spare = Some(frame);
        let screen = GetDC(null_mut());
        let at = POINT {
            x: s.position.0,
            y: s.position.1,
        };
        let size = SIZE {
            cx: s.size.0,
            cy: s.size.1,
        };
        let source = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd, screen, &at, &size, s.dc, &source, 0, &blend, ULW_ALPHA,
        );
        ReleaseDC(null_mut(), screen);
    }

    /// What the editing mouse hook needs. A hook callback takes no user data, so
    /// this has to be global; there's only ever one overlay.
    struct HookState {
        let_through: Areas,
        owner: HWND,
        hook: HHOOK,
        events: Sender<OverlayEvent>,
        wake: Arc<dyn Fn() + Send + Sync>,
        position: (i32, i32),
    }
    // The hook handle is only used from the overlay's thread.
    unsafe impl Send for HookState {}

    static HOOK: Mutex<Option<HookState>> = Mutex::new(None);

    fn over_toolbar(pt: POINT) -> bool {
        let title: Vec<u16> = crate::OVERLAY_TOOLS_TITLE
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let tools = FindWindowW(null(), title.as_ptr());
            if tools.is_null() {
                return false;
            }
            let mut rect: RECT = zeroed();
            GetWindowRect(tools, &mut rect) != 0
                && pt.x >= rect.left
                && pt.x < rect.right
                && pt.y >= rect.top
                && pt.y < rect.bottom
        }
    }

    /// The main window's way out. Only while that window is what's there, or a
    /// click would land in whatever covers it.
    fn on_our_way_out(pt: POINT) -> bool {
        let areas = match HOOK.lock().unwrap().as_ref() {
            Some(state) => state.let_through.clone(),
            None => return false,
        };
        let listed = areas
            .lock()
            .unwrap()
            .iter()
            .any(|&(left, top, right, bottom)| {
                (left..right).contains(&pt.x) && (top..bottom).contains(&pt.y)
            });
        // No lock is held here, as finding the window can run other callbacks.
        listed
            && unsafe {
                let mut process = 0;
                GetWindowThreadProcessId(WindowFromPoint(pt), &mut process);
                process == std::process::id()
            }
    }

    /// While editing, takes the mouse for the overlay, except over its toolbar.
    /// The overlay's pixels stay fully clear: giving them any alpha just to catch
    /// clicks can make them show as solid black.
    unsafe extern "system" fn edit_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code != HC_ACTION as i32 {
            return CallNextHookEx(null_mut(), code, w, l);
        }
        let info = &*(l as *const MSLLHOOKSTRUCT);
        let pt = info.pt;
        let msg = w as u32;
        if msg != WM_MOUSEMOVE && (over_toolbar(pt) || on_our_way_out(pt)) {
            return CallNextHookEx(null_mut(), code, w, l);
        }
        let guard = HOOK.lock().unwrap();
        let Some(state) = guard.as_ref() else {
            return CallNextHookEx(null_mut(), code, w, l);
        };
        let x = (pt.x - state.position.0) as f32;
        let y = (pt.y - state.position.1) as f32;
        let (event, swallow) = match msg {
            WM_LBUTTONDOWN => (Some(OverlayEvent::Press { x, y }), true),
            WM_LBUTTONUP => (Some(OverlayEvent::Release { x, y }), true),
            WM_MOUSEMOVE => {
                let shift = GetAsyncKeyState(i32::from(VK_SHIFT)) < 0;
                (Some(OverlayEvent::Move { x, y, shift }), false)
            }
            // Nothing underneath should react to other buttons during editing.
            WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MOUSEWHEEL => {
                (None, true)
            }
            _ => (None, false),
        };
        if let Some(event) = event {
            let _ = state.events.send(event);
            (state.wake)();
        }
        drop(guard);
        if swallow {
            1
        } else {
            CallNextHookEx(null_mut(), code, w, l)
        }
    }

    unsafe fn install_hook(owner: HWND, s: &Shared) {
        // No lock is held while calling into Windows, as the hook itself takes it.
        let old = HOOK.lock().unwrap().take();
        if let Some(old) = old {
            UnhookWindowsHookEx(old.hook);
        }
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(edit_hook), GetModuleHandleW(null()), 0);
        if !hook.is_null() {
            *HOOK.lock().unwrap() = Some(HookState {
                let_through: s.let_through.clone(),
                owner,
                hook,
                events: s.events.clone(),
                wake: s.wake.clone(),
                position: s.position,
            });
        }
    }

    /// Only removes this window's hook: a closing overlay's message can arrive
    /// after its replacement has installed its own.
    unsafe fn remove_hook(owner: HWND) {
        let state = {
            let mut guard = HOOK.lock().unwrap();
            if guard.as_ref().is_some_and(|state| state.owner == owner) {
                guard.take()
            } else {
                None
            }
        };
        if let Some(state) = state {
            UnhookWindowsHookEx(state.hook);
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let Some(s) = shared(hwnd) else {
            return DefWindowProcW(hwnd, msg, w, l);
        };
        let send = |s: &Shared, e| {
            let _ = s.events.send(e);
            (s.wake)();
        };
        match msg {
            WM_FRAME => {
                present(hwnd, s);
                0
            }
            WM_CLICK_THROUGH => {
                if w != 0 {
                    remove_hook(hwnd);
                } else {
                    install_hook(hwnd, s);
                }
                0
            }
            WM_CLOSE_OVERLAY => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                remove_hook(hwnd);
                PostQuitMessage(0);
                0
            }
            WM_KEYDOWN if w == usize::from(VK_ESCAPE) => {
                send(s, OverlayEvent::Escape);
                0
            }
            WM_KEYDOWN if w == usize::from(b'Z') && GetKeyState(i32::from(VK_CONTROL)) < 0 => {
                send(s, OverlayEvent::Undo);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }

    struct Handle(HWND);
    // The window belongs to its own thread, and only messages are posted to it.
    unsafe impl Send for Handle {}

    fn run(
        position: (i32, i32),
        size: (i32, i32),
        events: Sender<OverlayEvent>,
        wake: Arc<dyn Fn() + Send + Sync>,
        frame: Arc<Mutex<Frames>>,
        let_through: Areas,
        ready: Sender<Result<Handle>>,
    ) {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class_name: Vec<u16> = "follow-me-overlay\0".encode_utf16().collect();
            let mut class: WNDCLASSW = zeroed();
            class.lpfnWndProc = Some(proc);
            class.hInstance = instance;
            class.lpszClassName = class_name.as_ptr();
            class.hCursor = LoadCursorW(null_mut(), IDC_CROSS);
            // Fails harmlessly if the overlay has been opened before.
            RegisterClassW(&class);
            let title: Vec<u16> = "follow-me overlay\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                position.0,
                position.1,
                size.0,
                size.1,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                let _ = ready.send(Err(anyhow::anyhow!("couldn't create the overlay window")));
                return;
            }

            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = size.0;
            // Negative: the top row comes first, as in the image.
            info.bmiHeader.biHeight = -size.1;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            ReleaseDC(null_mut(), screen);
            if bitmap.is_null() || bits.is_null() {
                DestroyWindow(hwnd);
                let _ = ready.send(Err(anyhow::anyhow!("couldn't create the overlay's image")));
                return;
            }
            let previous = SelectObject(dc, bitmap);
            let shared = Box::into_raw(Box::new(Shared {
                let_through,
                events,
                wake,
                frame,
                position,
                size,
                bitmap,
                bits: bits.cast(),
                dc,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, shared as isize);
            // In this order: showing a window can send messages to other windows in
            // this program, and the GUI's thread doesn't answer while it's waiting
            // for this, which would deadlock.
            let _ = ready.send(Ok(Handle(hwnd)));
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let shared = Box::from_raw(shared);
            SelectObject(dc, previous);
            DeleteObject(shared.bitmap);
            DeleteDC(dc);
        }
    }

    struct Overlay {
        let_through: Areas,
        hwnd: Handle,
        events: Receiver<OverlayEvent>,
        frame: Arc<Mutex<Frames>>,
        size: (i32, i32),
    }

    impl NativeOverlay for Overlay {
        fn show_frame(&mut self, rgba: &[u8]) {
            let mut frames = self.frame.lock().unwrap();
            let mut buffer = frames
                .next
                .take()
                .or_else(|| frames.spare.take())
                .unwrap_or_default();
            buffer.clear();
            buffer.extend_from_slice(rgba);
            frames.next = Some(buffer);
            unsafe { PostMessageW(self.hwnd.0, WM_FRAME, 0, 0) };
        }

        fn set_click_through(&mut self, through: bool) {
            unsafe { PostMessageW(self.hwnd.0, WM_CLICK_THROUGH, usize::from(through), 0) };
        }

        fn set_let_through(&mut self, areas: &[(i32, i32, i32, i32)]) {
            *self.let_through.lock().unwrap() = areas.to_vec();
        }

        fn events(&mut self) -> Vec<OverlayEvent> {
            self.events.try_iter().collect()
        }

        fn size(&self) -> (i32, i32) {
            self.size
        }
    }

    impl Drop for Overlay {
        fn drop(&mut self) {
            unsafe { PostMessageW(self.hwnd.0, WM_CLOSE_OVERLAY, 0, 0) };
        }
    }

    pub fn open(
        position: (i32, i32),
        size: (i32, i32),
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn NativeOverlay>> {
        if size.0 <= 0 || size.1 <= 0 {
            bail!("the screen has no size");
        }
        let (event_tx, event_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let frame = Arc::new(Mutex::new(Frames::default()));
        let let_through = Areas::default();
        let (for_thread, areas) = (frame.clone(), let_through.clone());
        std::thread::spawn(move || {
            run(position, size, event_tx, wake, for_thread, areas, ready_tx)
        });
        // Never wait forever: this runs on the GUI's thread.
        let hwnd = ready_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .context("the overlay's window took too long to open")??;
        Ok(Box::new(Overlay {
            let_through,
            hwnd,
            events: event_rx,
            frame,
            size,
        }))
    }
}

pub fn open_overlay(
    position: (i32, i32),
    size: (i32, i32),
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
) -> Option<Result<Box<dyn crate::NativeOverlay>>> {
    Some(overlay::open(position, size, wake))
}
