#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::mem::{size_of, transmute};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

use windows::core::s;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowA, GetClassNameA};

// ==========================================
// 1. WIN32 API & TASKBAR EFFECTS
// ==========================================

#[repr(C)]
#[derive(Copy, Clone, PartialEq, Eq)]
#[allow(dead_code)]
enum AccentState {
    AccentDisabled = 0,
    AccentEnableGradient = 1,
    AccentEnableTransparentGradient = 2,
    AccentEnableBlurBehind = 3,
    AccentEnableAcrylicBlurBehind = 4,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct AccentPolicy {
    accent_state: AccentState,
    accent_flags: u32,
    gradient_color: u32, // 0xAABBGGRR
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32, // 19 = WCA_ACCENT_POLICY
    pv_data: *mut c_void,
    cb_data: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(hwnd: HWND, data: *mut WindowCompositionAttribData) -> BOOL;

#[derive(Copy, Clone, PartialEq, Eq)]
enum TaskbarMode {
    Normal,
    Clear,
    Blur,
    Acrylic,
}

impl TaskbarMode {
    fn to_accent_params(self) -> (AccentState, u32) {
        match self {
            TaskbarMode::Normal => (AccentState::AccentDisabled, 0x00000000),
            TaskbarMode::Clear => (AccentState::AccentEnableTransparentGradient, 0x00000000),
            TaskbarMode::Blur => (AccentState::AccentEnableBlurBehind, 0x00000000),
            TaskbarMode::Acrylic => (AccentState::AccentEnableAcrylicBlurBehind, 0x80000000),
        }
    }
}

fn get_set_window_composition_attribute() -> Option<SetWindowCompositionAttributeFn> {
    unsafe {
        let module = GetModuleHandleA(s!("user32.dll")).ok()?;
        let proc = GetProcAddress(module, s!("SetWindowCompositionAttribute"))?;
        Some(transmute::<*const (), SetWindowCompositionAttributeFn>(
            proc as *const (),
        ))
    }
}

fn apply_taskbar_effect(
    api: SetWindowCompositionAttributeFn,
    hwnd: HWND,
    state: AccentState,
    abgr_color: u32,
) {
    let mut policy = AccentPolicy {
        accent_state: state,
        accent_flags: 2,
        gradient_color: abgr_color,
        animation_id: 0,
    };

    let mut data = WindowCompositionAttribData {
        attrib: 19,
        pv_data: &mut policy as *mut _ as *mut c_void,
        cb_data: size_of::<AccentPolicy>(),
    };

    unsafe {
        let _ = api(hwnd, &mut data);
    }
}

struct EnumParams {
    api: SetWindowCompositionAttributeFn,
    state: AccentState,
    color: u32,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut class_name = [0u8; 256];
    let len = GetClassNameA(hwnd, &mut class_name);
    if len > 0 {
        let name = String::from_utf8_lossy(&class_name[..len as usize]);
        if name == "Shell_SecondaryTrayWnd" {
            let params = &*(lparam.0 as *const EnumParams);
            apply_taskbar_effect(params.api, hwnd, params.state, params.color);
        }
    }
    BOOL(1)
}

fn update_all_taskbars(mode: TaskbarMode) {
    let Some(api) = get_set_window_composition_attribute() else {
        return;
    };

    let (state, color) = mode.to_accent_params();
    unsafe {
        if let Ok(hwnd) = FindWindowA(s!("Shell_TrayWnd"), None) {
            if !hwnd.0.is_null() {
                apply_taskbar_effect(api, hwnd, state, color);
            }
        }
        let params = EnumParams { api, state, color };
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&params as *const _ as isize),
        );
    }
}

// ==========================================
// 2. TẠO ICON MẶC ĐỊNH TRONG BỘ NHỚ (16x16)
// ==========================================
fn create_default_icon() -> Icon {
    let width = 16;
    let height = 16;
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);

    for y in 0..height {
        for x in 0..width {
            if x == 0 || x == width - 1 || y == 0 || y == height - 1 {
                rgba.extend_from_slice(&[0, 162, 232, 255]);
            } else if y > 10 {
                rgba.extend_from_slice(&[0, 162, 232, 180]);
            } else {
                rgba.extend_from_slice(&[255, 255, 255, 40]);
            }
        }
    }

    Icon::from_rgba(rgba, width, height).expect("Không thể tạo icon")
}

// ==========================================
// 3. ỨNG DỤNG CHÍNH & SYSTEM TRAY MENU
// ==========================================
struct App {
    current_mode: Arc<Mutex<TaskbarMode>>,
    item_normal: CheckMenuItem,
    item_clear: CheckMenuItem,
    item_blur: CheckMenuItem,
    item_acrylic: CheckMenuItem,
    item_exit: MenuItem,
}

impl App {
    fn update_checkmarks(&self, mode: TaskbarMode) {
        self.item_normal.set_checked(mode == TaskbarMode::Normal);
        self.item_clear.set_checked(mode == TaskbarMode::Clear);
        self.item_blur.set_checked(mode == TaskbarMode::Blur);
        self.item_acrylic.set_checked(mode == TaskbarMode::Acrylic);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        _event: WindowEvent,
    ) {
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Ok(event) = MenuEvent::receiver().try_recv() {
            let mut mode_lock = self.current_mode.lock().unwrap();

            if event.id == self.item_normal.id() {
                *mode_lock = TaskbarMode::Normal;
            } else if event.id == self.item_clear.id() {
                *mode_lock = TaskbarMode::Clear;
            } else if event.id == self.item_blur.id() {
                *mode_lock = TaskbarMode::Blur;
            } else if event.id == self.item_acrylic.id() {
                *mode_lock = TaskbarMode::Acrylic;
            } else if event.id == self.item_exit.id() {
                update_all_taskbars(TaskbarMode::Normal);
                event_loop.exit();
                return;
            }

            let new_mode = *mode_lock;
            drop(mode_lock);

            self.update_checkmarks(new_mode);
            update_all_taskbars(new_mode);
        }
    }
}

fn main() {
    let initial_mode = TaskbarMode::Clear;
    let current_mode = Arc::new(Mutex::new(initial_mode));

    let mode_for_thread = Arc::clone(&current_mode);
    thread::spawn(move || loop {
        let mode = *mode_for_thread.lock().unwrap();
        update_all_taskbars(mode);
        thread::sleep(Duration::from_millis(150));
    });

    let tray_menu = Menu::new();
    let item_clear = CheckMenuItem::new("Clear (Trong suốt)", true, true, None);
    let item_blur = CheckMenuItem::new("Blur (Mờ)", true, false, None);
    let item_acrylic = CheckMenuItem::new("Acrylic (Kính mờ)", true, false, None);
    let item_normal = CheckMenuItem::new("Normal (Mặc định)", true, false, None);
    let item_exit = MenuItem::new("Thoát", true, None);

    let _ = tray_menu.append(&item_clear);
    let _ = tray_menu.append(&item_blur);
    let _ = tray_menu.append(&item_acrylic);
    let _ = tray_menu.append(&item_normal);
    let _ = tray_menu.append(&PredefinedMenuItem::separator());
    let _ = tray_menu.append(&item_exit);

    let _tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_tooltip("TranslucentTB Rust")
        .with_icon(create_default_icon())
        .build()
        .expect("Không thể tạo Tray Icon");

    let event_loop = EventLoop::new().unwrap();
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = App {
        current_mode,
        item_normal,
        item_clear,
        item_blur,
        item_acrylic,
        item_exit,
    };

    let _ = event_loop.run_app(&mut app);
}
