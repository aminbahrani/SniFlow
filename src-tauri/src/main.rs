#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use rdev::{listen, EventType, Key as RKey};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, RwLock};
use std::{fs, thread, time::Duration};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

#[derive(Clone, Serialize, Deserialize)]
struct Snippet {
    id: String,
    name: String,
    trigger: String,
    content: String,
    #[serde(default)]
    uses: u32,
}

struct Store {
    snippets: RwLock<Vec<Snippet>>,
    path: PathBuf,
    paused: AtomicBool,
    injecting: AtomicBool,
    popup_open: AtomicBool,
}

impl Store {
    fn save(&self) {
        if let Ok(list) = self.snippets.read() {
            if let Ok(json) = serde_json::to_string_pretty(&*list) {
                let _ = fs::write(&self.path, json);
            }
        }
    }
    fn bump(&self, id: &str) {
        if let Ok(mut list) = self.snippets.write() {
            if let Some(s) = list.iter_mut().find(|s| s.id == id) {
                s.uses += 1;
            }
        }
        self.save();
    }
}

fn load_snippets(path: &PathBuf) -> Vec<Snippet> {
    if let Ok(text) = fs::read_to_string(path) {
        if let Ok(list) = serde_json::from_str(&text) {
            return list;
        }
    }
    let mk = |id: &str, name: &str, trigger: &str, content: &str| Snippet {
        id: id.into(),
        name: name.into(),
        trigger: trigger.into(),
        content: content.into(),
        uses: 0,
    };
    vec![
        mk("1", "Today's date", ";date", "{{date}}"),
        mk("2", "Email signature", ";sig", "Best regards,\nYour Name"),
        mk("3", "Quoted reply", ";quote", "\"{{cursor}}\" – {{date}}"),
    ]
}

// ---------- text rendering and injection ----------

/// Returns the final text and how many characters the caret must move left.
fn render(content: &str) -> (String, usize) {
    let now = chrono::Local::now();
    let mut t = content
        .replace("{{date}}", &now.format("%Y-%m-%d").to_string())
        .replace("{{time}}", &now.format("%H:%M").to_string())
        .replace("{{datetime}}", &now.format("%Y-%m-%d %H:%M").to_string());
    if t.contains("{{clipboard}}") {
        let clip = Clipboard::new()
            .and_then(|mut c| c.get_text())
            .unwrap_or_default();
        t = t.replace("{{clipboard}}", &clip);
    }
    if let Some(pos) = t.find("{{cursor}}") {
        let before = t[..pos].to_string();
        let after = t[pos + 10..].to_string();
        let back = after.chars().filter(|c| *c != '\r').count();
        return (format!("{before}{after}"), back);
    }
    (t, 0)
}

fn paste(e: &mut Enigo, text: &str, back: usize) {
    let mut cb = match Clipboard::new() {
        Ok(c) => c,
        Err(_) => return,
    };
    let old = cb.get_text().ok();
    if cb.set_text(text.to_string()).is_err() {
        return;
    }
    thread::sleep(Duration::from_millis(30));
    let _ = e.key(Key::Control, Direction::Press);
    let _ = e.key(Key::Unicode('v'), Direction::Click);
    let _ = e.key(Key::Control, Direction::Release);
    thread::sleep(Duration::from_millis(90));
    if let Some(o) = old {
        let _ = cb.set_text(o);
    }
    for _ in 0..back {
        let _ = e.key(Key::LeftArrow, Direction::Click);
    }
}

fn expand(store: &Store, sn: &Snippet, erase: usize) {
    store.injecting.store(true, Ordering::SeqCst);
    if let Ok(mut e) = Enigo::new(&Settings::default()) {
        for _ in 0..erase {
            let _ = e.key(Key::Backspace, Direction::Click);
        }
        let (text, back) = render(&sn.content);
        paste(&mut e, &text, back);
    }
    thread::sleep(Duration::from_millis(120));
    store.injecting.store(false, Ordering::SeqCst);
}

// ---------- keyboard engine ----------

enum Msg {
    Ch(char),
    Back,
    Clear,
    Hotkey,
}

fn start_engine(app: AppHandle, store: Arc<Store>) {
    let (tx, rx) = mpsc::channel::<Msg>();

    // Hook thread: does almost nothing, so typing is never delayed.
    let hook_store = store.clone();
    thread::spawn(move || {
        let (mut ctrl, mut alt, mut altgr) = (false, false, false);
        let _ = listen(move |ev| {
            if hook_store.injecting.load(Ordering::Relaxed) {
                return;
            }
            match ev.event_type {
                EventType::KeyPress(k) => match k {
                    RKey::ControlLeft | RKey::ControlRight => ctrl = true,
                    RKey::Alt => alt = true,
                    RKey::AltGr => altgr = true,
                    RKey::Space if ctrl && alt => {
                        let _ = tx.send(Msg::Hotkey);
                    }
                    RKey::Backspace => {
                        let _ = tx.send(Msg::Back);
                    }
                    RKey::Escape | RKey::Return | RKey::Tab | RKey::UpArrow | RKey::DownArrow
                    | RKey::LeftArrow | RKey::RightArrow | RKey::Home | RKey::End
                    | RKey::PageUp | RKey::PageDown | RKey::Delete => {
                        let _ = tx.send(Msg::Clear);
                    }
                    _ => {
                        if (!ctrl || altgr) && !alt {
                            if let Some(s) = ev.name {
                                for c in s.chars().filter(|c| !c.is_control()) {
                                    let _ = tx.send(Msg::Ch(c));
                                }
                            }
                        } else {
                            let _ = tx.send(Msg::Clear);
                        }
                    }
                },
                EventType::KeyRelease(k) => match k {
                    RKey::ControlLeft | RKey::ControlRight => ctrl = false,
                    RKey::Alt => alt = false,
                    RKey::AltGr => altgr = false,
                    _ => {}
                },
                EventType::ButtonPress(_) => {
                    let _ = tx.send(Msg::Clear);
                }
                _ => {}
            }
        });
    });

    // Worker thread: matching and expansion.
    thread::spawn(move || {
        let mut buf: Vec<char> = Vec::with_capacity(64);
        while let Ok(m) = rx.recv() {
            match m {
                Msg::Clear => buf.clear(),
                Msg::Back => {
                    buf.pop();
                }
                Msg::Hotkey => {
                    buf.clear();
                    show_popup(&app, &store);
                }
                Msg::Ch(c) => {
                    if store.paused.load(Ordering::SeqCst) || store.popup_open.load(Ordering::SeqCst) {
                        buf.clear();
                        continue;
                    }
                    buf.push(c);
                    if buf.len() > 64 {
                        buf.remove(0);
                    }
                    let hit = {
                        let list = store.snippets.read().unwrap();
                        list.iter()
                            .find(|s| {
                                let t: Vec<char> = s.trigger.chars().collect();
                                !t.is_empty() && buf.ends_with(&t)
                            })
                            .cloned()
                    };
                    if let Some(sn) = hit {
                        let n = sn.trigger.chars().count();
                        expand(&store, &sn, n);
                        store.bump(&sn.id);
                        buf.clear();
                    }
                }
            }
        }
    });
}

fn show_popup(app: &AppHandle, store: &Store) {
    if let Some(w) = app.get_webview_window("popup") {
        store.popup_open.store(true, Ordering::SeqCst);
        let _ = w.center();
        let _ = w.show();
        let _ = w.set_focus();
        let _ = app.emit_to("popup", "popup-open", ());
    }
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

// ---------- commands ----------

#[tauri::command]
fn get_snippets(s: State<Arc<Store>>) -> Vec<Snippet> {
    s.snippets.read().unwrap().clone()
}

#[tauri::command]
fn save_snippets(list: Vec<Snippet>, s: State<Arc<Store>>) {
    *s.snippets.write().unwrap() = list;
    s.save();
}

#[tauri::command]
fn get_paused(s: State<Arc<Store>>) -> bool {
    s.paused.load(Ordering::SeqCst)
}

#[tauri::command]
fn set_paused(paused: bool, s: State<Arc<Store>>) {
    s.paused.store(paused, Ordering::SeqCst);
}

#[tauri::command]
fn hide_popup(app: AppHandle, s: State<Arc<Store>>) {
    s.popup_open.store(false, Ordering::SeqCst);
    if let Some(w) = app.get_webview_window("popup") {
        let _ = w.hide();
    }
}

#[tauri::command]
fn paste_snippet(id: String, app: AppHandle, s: State<Arc<Store>>) {
    s.popup_open.store(false, Ordering::SeqCst);
    if let Some(w) = app.get_webview_window("popup") {
        let _ = w.hide();
    }
    let store = s.inner().clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(180)); // let focus return to the previous app
        let sn = store.snippets.read().unwrap().iter().find(|x| x.id == id).cloned();
        if let Some(sn) = sn {
            expand(&store, &sn, 0);
            store.bump(&sn.id);
        }
    });
}

fn main() {
    let dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("SnipFlow");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("snippets.json");
    let store = Arc::new(Store {
        snippets: RwLock::new(load_snippets(&path)),
        path,
        paused: AtomicBool::new(false),
        injecting: AtomicBool::new(false),
        popup_open: AtomicBool::new(false),
    });
    store.save();

    tauri::Builder::default()
        .manage(store.clone())
        .invoke_handler(tauri::generate_handler![
            get_snippets, save_snippets, get_paused, set_paused, hide_popup, paste_snippet
        ])
        .on_window_event(|w, ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                if w.label() == "main" {
                    api.prevent_close();
                    let _ = w.hide();
                }
            }
        })
        .setup(move |app| {
            let open = MenuItem::with_id(app, "open", "Open manager", true, None::<&str>)?;
            let pause = MenuItem::with_id(app, "pause", "Pause / resume expansion", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &pause, &quit])?;
            TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("SnipFlow")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, ev| match ev.id.as_ref() {
                    "open" => show_main(app),
                    "pause" => {
                        let s = app.state::<Arc<Store>>();
                        let p = s.paused.load(Ordering::SeqCst);
                        s.paused.store(!p, Ordering::SeqCst);
                        let _ = app.emit("paused-changed", !p);
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, ev| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;
            start_engine(app.handle().clone(), store.clone());
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running SnipFlow");
}
