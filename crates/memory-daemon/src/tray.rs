//! The icon in the system tray (Windows), the menu bar (macOS) or the panel (Linux), and its
//! menu.

use std::sync::Arc;

use memory_client::{Ask, State, View};
use memory_core::chats::Tally;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::host::{Host, News};

const SIZE: u32 = 32;

/// How the icon looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Idle,
    Working,
    Paused,
    Failed,
    /// A chat waits for the user.
    NeedsYou,
    /// A chat has an answer that was not seen.
    Answered,
}

fn look(state: &State) -> Look {
    if state.chats.needs_you > 0 {
        Look::NeedsYou
    } else if state.error.is_some() && !state.paused {
        Look::Failed
    } else if state.chats.unread > 0 {
        Look::Answered
    } else if state.paused {
        Look::Paused
    } else if state.doing.is_empty() && state.chats.working == 0 {
        Look::Idle
    } else {
        Look::Working
    }
}

/// The app's icon as `look` has it: grey when paused, else with a dot when there is
/// something to say.
fn picture(look: Look) -> Vec<u8> {
    let icon = image::load_from_memory(include_bytes!(
        "../../memory-lane/assets/icon/memory-lane.png"
    ))
    .expect("the bundled icon is a valid PNG")
    .resize_exact(SIZE, SIZE, image::imageops::FilterType::Lanczos3);
    let mut icon = icon.to_rgba8();
    let dot = match look {
        Look::Idle => return icon.into_raw(),
        Look::Paused => {
            for pixel in icon.pixels_mut() {
                let [r, g, b, a] = pixel.0;
                let grey = ((u32::from(r) * 3 + u32::from(g) * 6 + u32::from(b)) / 10) as u8;
                pixel.0 = [grey, grey, grey, (u32::from(a) * 3 / 5) as u8];
            }
            return icon.into_raw();
        }
        Look::Working => [0x6B, 0xB5, 0xFF],
        Look::Failed => [0xF2, 0x5C, 0x54],
        Look::NeedsYou => [0xFF, 0x7A, 0x1A],
        Look::Answered => [0x5C, 0xC8, 0x7A],
    };
    let (middle, radius) = (SIZE as f32 - 7.5, 6.5);
    for (x, y, pixel) in icon.enumerate_pixels_mut() {
        let far = (x as f32 + 0.5 - middle).hypot(y as f32 + 0.5 - middle);
        // A gap around it keeps it apart from the icon.
        if far <= radius {
            pixel.0 = [dot[0], dot[1], dot[2], 255];
        } else if far <= radius + 1.5 {
            pixel.0[3] = 0;
        }
    }
    icon.into_raw()
}

/// A menu's text: short, and with no letter underlined.
fn line(text: &str) -> String {
    let mut short: String = text.chars().take(70).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short.replace('\n', " ").replace('&', "&&")
}

fn doing(state: &State) -> String {
    match (&state.error, state.paused) {
        (_, true) => "Paused".into(),
        (Some(error), _) => error.clone(),
        (None, _) if state.doing.is_empty() => "Up to date".into(),
        (None, _) => state.doing.clone(),
    }
}

fn tasks(state: &State) -> String {
    match state.overdue {
        0 => "Tasks".into(),
        n => format!("Tasks · {n} overdue"),
    }
}

fn chats(state: &State) -> String {
    match state.chats.text() {
        text if text.is_empty() => "Chats".into(),
        text => format!("Chats · {text}"),
    }
}

struct Tray {
    icon: TrayIcon,
    doing: MenuItem,
    spent: MenuItem,
    open: MenuItem,
    tasks: MenuItem,
    chats: MenuItem,
    paused: CheckMenuItem,
    at_login: CheckMenuItem,
    quit: MenuItem,
    look: Look,
}

impl Tray {
    fn new(state: &State) -> Result<Self, String> {
        let said = |e: tray_icon::menu::Error| e.to_string();
        let doing = MenuItem::new("", false, None);
        let spent = MenuItem::new("", false, None);
        let open = MenuItem::new("Open Memory Lane", true, None);
        let tasks = MenuItem::new("", true, None);
        let chats = MenuItem::new("", true, None);
        let paused = CheckMenuItem::new("Pause background work", true, false, None);
        let at_login = CheckMenuItem::new("Start at login", true, false, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &doing,
            &spent,
            &PredefinedMenuItem::separator(),
            &open,
            &tasks,
            &chats,
            &PredefinedMenuItem::separator(),
            &paused,
            &at_login,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(said)?;
        let look = look(state);
        let icon = TrayIconBuilder::new()
            .with_id("memory-lane")
            .with_menu(Box::new(menu))
            // There a click on an icon in the menu bar opens its menu.
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            .with_icon(Self::icon(look)?)
            .build()
            .map_err(|e| e.to_string())?;
        let mut tray = Self {
            icon,
            doing,
            spent,
            open,
            tasks,
            chats,
            paused,
            at_login,
            quit,
            look,
        };
        tray.show(state);
        Ok(tray)
    }

    fn icon(look: Look) -> Result<Icon, String> {
        Icon::from_rgba(picture(look), SIZE, SIZE).map_err(|e| e.to_string())
    }

    fn show(&mut self, state: &State) {
        let look = look(state);
        if look != self.look {
            if let Ok(icon) = Self::icon(look) {
                let _ = self.icon.set_icon(Some(icon));
            }
            self.look = look;
        }
        let doing = doing(state);
        let mut tip = format!("Memory Lane\n{doing}");
        if state.chats != Tally::default() {
            tip.push_str(&format!("\n{}", chats(state)));
        }
        let _ = self.icon.set_tooltip(Some(tip.as_str()));
        self.doing.set_text(line(&doing));
        self.spent
            .set_text(format!("Learning · ${:.2} today", state.spent));
        self.tasks.set_text(tasks(state));
        self.chats.set_text(chats(state));
        self.paused.set_checked(state.paused);
        self.at_login.set_checked(state.at_login == Some(true));
        self.at_login.set_enabled(state.at_login.is_some());
    }

    /// Do what was chosen. The host's state says what the switches are: the system has
    /// changed the item's own tick already.
    fn chosen(&self, event: &MenuEvent, host: &Arc<Host>) {
        let state = host.state();
        let ask = if event.id == *self.open.id() {
            Ask::Show { view: View::Window }
        } else if event.id == *self.tasks.id() {
            Ask::Show { view: View::Tasks }
        } else if event.id == *self.chats.id() {
            Ask::Show { view: View::Chats }
        } else if event.id == *self.paused.id() {
            Ask::Pause { on: !state.paused }
        } else if event.id == *self.at_login.id() {
            Ask::AtLogin {
                on: state.at_login != Some(true),
            }
        } else if event.id == *self.quit.id() {
            host.quit();
            return;
        } else {
            return;
        };
        carry_out(host, ask);
    }
}

/// Not on the tray's thread: a window that hangs would hold the menu up.
fn carry_out(host: &Arc<Host>, ask: Ask) {
    let host = Arc::clone(host);
    std::thread::spawn(move || {
        if let Err(why) = host.answer(ask) {
            eprintln!("{why}");
        }
    });
}

/// What the tray's thread waits for.
pub enum Wake {
    News(News),
    Menu(MenuEvent),
    Icon(TrayIconEvent),
}

/// Send what happens to the icon and its menu to the thread that has them.
fn listen(send: impl Fn(Wake) + Clone + Send + Sync + 'static) {
    let icon = send.clone();
    TrayIconEvent::set_event_handler(Some(move |event| icon(Wake::Icon(event))));
    MenuEvent::set_event_handler(Some(Arc::new(move |event| send(Wake::Menu(event)))));
}

/// The state of the thread that has the tray.
#[derive(Default)]
struct Keeper {
    host: Option<Arc<Host>>,
    tray: Option<Tray>,
}

impl Keeper {
    /// Put the icon up. Without one the daemon works on: some Linux desktops have no place
    /// for it.
    fn begin(&mut self) {
        let Some(host) = &self.host else { return };
        if self.tray.is_none() {
            match Tray::new(&host.state()) {
                Ok(tray) => self.tray = Some(tray),
                Err(why) => eprintln!("no icon in the tray: {why}"),
            }
        }
    }

    /// Take in what happened. `false` when it is time to go.
    fn take(&mut self, wake: Wake) -> bool {
        match wake {
            Wake::News(News::Quit) => {
                // Gone at once, whatever is still to be written down.
                self.tray = None;
                return false;
            }
            Wake::News(News::State(state)) => {
                if let Some(tray) = &mut self.tray {
                    tray.show(&state);
                }
            }
            Wake::Menu(event) => {
                if let (Some(tray), Some(host)) = (&mut self.tray, &self.host) {
                    tray.chosen(&event, host);
                    // Ticks are what is so, not what was clicked.
                    tray.show(&host.state());
                }
            }
            Wake::Icon(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }) if !cfg!(target_os = "macos") => {
                if let Some(host) = &self.host {
                    // What it shines for is what is shown.
                    let marked = matches!(look(&host.state()), Look::NeedsYou | Look::Answered);
                    let view = if marked { View::Chats } else { View::Window };
                    carry_out(host, Ask::Show { view });
                }
            }
            Wake::Icon(_) => {}
        }
        true
    }
}

pub use system::Loop;

#[cfg(not(target_os = "linux"))]
mod system {
    use std::sync::Arc;

    use winit::application::ApplicationHandler;
    use winit::event::{StartCause, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
    use winit::window::WindowId;

    use super::{Host, Keeper, News, Wake, listen};

    /// The system's event loop, which the icon needs. It has no window.
    pub struct Loop(EventLoop<Wake>);

    impl Loop {
        pub fn new() -> Result<Self, String> {
            let mut builder = EventLoop::with_user_event();
            #[cfg(target_os = "macos")]
            {
                use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
                // No icon in the Dock.
                builder.with_activation_policy(ActivationPolicy::Accessory);
            }
            builder.build().map(Self).map_err(|e| e.to_string())
        }

        pub fn teller(&self) -> impl Fn(News) + Send + Sync + 'static {
            let proxy = self.0.create_proxy();
            move |news| {
                let _ = proxy.send_event(Wake::News(news));
            }
        }

        /// Show the icon until the daemon is to end.
        pub fn run(self, host: &Arc<Host>) -> Result<(), String> {
            let proxy = self.0.create_proxy();
            listen(move |wake| {
                let _ = EventLoopProxy::send_event(&proxy, wake);
            });
            let mut app = App(Keeper {
                host: Some(Arc::clone(host)),
                tray: None,
            });
            self.0.run_app(&mut app).map_err(|e| e.to_string())
        }
    }

    struct App(Keeper);

    impl ApplicationHandler<Wake> for App {
        fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
            // macOS wants the loop to run before there is an icon.
            if cause == StartCause::Init {
                self.0.begin();
            }
        }

        fn resumed(&mut self, _: &ActiveEventLoop) {}

        fn user_event(&mut self, event_loop: &ActiveEventLoop, wake: Wake) {
            if !self.0.take(wake) {
                event_loop.exit();
            }
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver, Sender};

    use super::{Host, Keeper, News, Wake, listen};

    /// The icon has a thread of its own on Linux, so waiting is enough.
    pub struct Loop(Sender<Wake>, Receiver<Wake>);

    impl Loop {
        pub fn new() -> Result<Self, String> {
            let (tx, rx) = mpsc::channel();
            Ok(Self(tx, rx))
        }

        pub fn teller(&self) -> impl Fn(News) + Send + Sync + 'static {
            let tx = self.0.clone();
            move |news| {
                let _ = tx.send(Wake::News(news));
            }
        }

        /// Show the icon until the daemon is to end.
        pub fn run(self, host: &Arc<Host>) -> Result<(), String> {
            let tx = self.0.clone();
            listen(move |wake| {
                let _ = tx.send(wake);
            });
            let mut keeper = Keeper {
                host: Some(Arc::clone(host)),
                tray: None,
            };
            keeper.begin();
            while let Ok(wake) = self.1.recv() {
                if !keeper.take(wake) {
                    break;
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_and_the_first_line_say_how_it_is() {
        let mut state = State::default();
        assert_eq!(
            (look(&state), doing(&state)),
            (Look::Idle, "Up to date".into())
        );
        state.doing = "Reading a & b".into();
        assert_eq!(look(&state), Look::Working);
        assert_eq!(line(&doing(&state)), "Reading a && b");
        state.error = Some("no credit".into());
        assert_eq!(
            (look(&state), doing(&state)),
            (Look::Failed, "no credit".into())
        );
        state.paused = true;
        assert_eq!(
            (look(&state), doing(&state)),
            (Look::Paused, "Paused".into())
        );
        state.chats.unread = 1;
        assert_eq!(look(&state), Look::Answered);
        state.chats.needs_you = 1;
        assert_eq!(look(&state), Look::NeedsYou);
        assert_eq!(chats(&state), "Chats · 1 needs you · 1 finished");
        let looks = [
            Look::Idle,
            Look::Working,
            Look::Paused,
            Look::Failed,
            Look::NeedsYou,
            Look::Answered,
        ]
        .map(picture);
        for (n, one) in looks.iter().enumerate() {
            assert_eq!(one.len(), (SIZE * SIZE * 4) as usize);
            assert!(looks[n + 1..].iter().all(|other| other != one));
        }
        if let Some(folder) = std::env::var_os("MEMORY_LANE_SHOTS") {
            for (n, one) in looks.into_iter().enumerate() {
                let file = std::path::Path::new(&folder).join(format!("tray-{n}.png"));
                image::RgbaImage::from_raw(SIZE, SIZE, one)
                    .unwrap()
                    .save(file)
                    .unwrap();
            }
        }
    }
}
