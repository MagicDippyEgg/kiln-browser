//! The browser shell: window, tabs, toolbar, address bar, history, and
//! background page loading. The rendering engine itself lives in the other
//! modules; this file only drives it and draws the browser chrome around it.

use crate::*;
use minifb::{CursorStyle, ScaleMode};
use std::sync::mpsc;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Layout constants and palette
// ---------------------------------------------------------------------------

const TAB_H: usize = 40;
const TOOLBAR_H: usize = 46;
const CHROME_H: usize = TAB_H + TOOLBAR_H + 1;
const DEFAULT_W: usize = 1280;
const DEFAULT_H: usize = 820;
const MIN_W: usize = 360;
const MIN_H: usize = 240;
const NEW_TAB_W: f32 = 30.0;
const SCROLLBAR_W: f32 = 12.0;
const MAX_CACHED_PAGES_PER_TAB: usize = 6;
const MAX_CLOSED_TABS: usize = 20;
const LOAD_THREAD_STACK: usize = 32 * 1024 * 1024;
const NEW_TAB_URL: &str = "kiln://newtab";
const SETTINGS_URL: &str = "kiln://settings";
const HISTORY_URL: &str = "kiln://history";
const ABOUT_URL: &str = "kiln://about";
const MAX_GLOBAL_HISTORY: usize = 1000;
const MENU_W: f32 = 268.0;
const MENU_ITEM_H: f32 = 32.0;
const MENU_SEPARATOR_H: f32 = 9.0;
const MENU_PAD: f32 = 6.0;
const MENU_BUTTON_R: f32 = 17.0;
const SEARCH_ENDPOINT: &str = "https://html.duckduckgo.com/html/";

const TABSTRIP_BG: u32 = 0x00dd_e1e6;
const TAB_ACTIVE_BG: u32 = 0x00ff_ffff;
const TAB_HOVER_BG: u32 = 0x00e9_ecef;
const TAB_SEPARATOR: u32 = 0x00b9_bfc6;
const TOOLBAR_BG: u32 = 0x00ff_ffff;
const BORDER: u32 = 0x00d3_d7dc;
const FIELD_BG: u32 = 0x00ef_f1f4;
const FIELD_HOVER_BG: u32 = 0x00e6_e9ed;
const TEXT: u32 = 0x001f_2328;
const TEXT_MUTED: u32 = 0x0066_6d76;
const ICON: u32 = 0x003c_434b;
const ICON_DISABLED: u32 = 0x00b4_b9bf;
const BUTTON_HOVER: u32 = 0x00ec_eef1;
const FOCUS_BLUE: u32 = 0x002f_6fde;
const SELECTION: u32 = 0x00b9_d3fb;
const EMBER: u32 = 0x00e8_590c;

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// One frame's worth of user input, gathered from the window (or a script).
#[derive(Default, Clone)]
pub(crate) struct InputFrame {
    chars: Vec<char>,
    keys: Vec<Key>,
    ctrl: bool,
    shift: bool,
    alt: bool,
    mouse: Option<(f32, f32)>,
    left_pressed: bool,
    left_down: bool,
    middle_pressed: bool,
    wheel: (f32, f32),
}

#[derive(Clone, Default)]
struct CharQueue(Rc<RefCell<Vec<char>>>);

struct CharCallback {
    queue: CharQueue,
    ctrl: bool,
    alt: bool,
    sup: bool,
}

impl InputCallback for CharCallback {
    fn add_char(&mut self, codepoint: u32) {
        if self.ctrl || self.alt || self.sup {
            return;
        }
        if let Some(ch) = char::from_u32(codepoint).filter(|c| !c.is_control()) {
            let mut queue = self.queue.0.borrow_mut();
            if queue.len() < MAX_USER_INPUT_BYTES {
                queue.push(ch);
            }
        }
    }

    fn set_key_state(&mut self, key: Key, down: bool) {
        match key {
            Key::LeftCtrl | Key::RightCtrl => self.ctrl = down,
            Key::LeftAlt | Key::RightAlt => self.alt = down,
            Key::LeftSuper | Key::RightSuper => self.sup = down,
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Single-line text field (address bar)
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
struct TextField {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
    scroll: f32,
}

impl TextField {
    fn set(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
        self.anchor = None;
        self.scroll = 0.0;
    }

    fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }

    fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        (anchor != self.cursor).then(|| (anchor.min(self.cursor), anchor.max(self.cursor)))
    }

    fn selected_text(&self) -> Option<&str> {
        self.selection().map(|(a, b)| &self.text[a..b])
    }

    fn delete_selection(&mut self) -> bool {
        if let Some((a, b)) = self.selection() {
            self.text.replace_range(a..b, "");
            self.cursor = a;
            self.anchor = None;
            true
        } else {
            self.anchor = None;
            false
        }
    }

    fn insert(&mut self, s: &str) {
        self.delete_selection();
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        if self.text.len() + s.len() > MAX_USER_INPUT_BYTES {
            return;
        }
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    fn prev_boundary(&self, from: usize, word: bool) -> usize {
        let before = &self.text[..from];
        if !word {
            return before
                .char_indices()
                .next_back()
                .map_or(0, |(index, _)| index);
        }
        let trimmed = before.trim_end_matches(|c: char| !c.is_alphanumeric());
        trimmed
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_alphanumeric())
            .map_or(0, |(index, c)| index + c.len_utf8())
    }

    fn next_boundary(&self, from: usize, word: bool) -> usize {
        let after = &self.text[from..];
        if !word {
            return after
                .chars()
                .next()
                .map_or(self.text.len(), |c| from + c.len_utf8());
        }
        let skip = after.len() - after.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let rest = &after[skip..];
        let word_len = rest
            .char_indices()
            .find(|(_, c)| !c.is_alphanumeric())
            .map_or(rest.len(), |(index, _)| index);
        from + skip + word_len
    }

    fn move_to(&mut self, position: usize, extend: bool) {
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = position;
    }

    fn backspace(&mut self, word: bool) {
        if self.delete_selection() {
            return;
        }
        let start = self.prev_boundary(self.cursor, word);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    fn delete_forward(&mut self, word: bool) {
        if self.delete_selection() {
            return;
        }
        let end = self.next_boundary(self.cursor, word);
        self.text.replace_range(self.cursor..end, "");
    }

    /// Byte offset nearest to pixel offset `x` from the text origin.
    fn offset_at(&self, x: f32, size: f32, font: &Font) -> usize {
        let mut pen = 0.0;
        for (index, ch) in self.text.char_indices() {
            let advance = font.advance(ch, size, FontFamily::SansSerif).max(0.0);
            if x < pen + advance / 2.0 {
                return index;
            }
            pen += advance;
        }
        self.text.len()
    }
}

// ---------------------------------------------------------------------------
// Clipboard (via the desktop's command-line clipboard tools)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Clipboard {
    fallback: String,
}

impl Clipboard {
    fn copy(&mut self, text: &str) {
        use std::io::Write;
        use std::process::{Command, Stdio};
        self.fallback = text.to_string();
        let candidates: &[(&str, &[&str])] = &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        for (program, args) in candidates {
            if let Ok(mut child) = Command::new(program)
                .args(*args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                // Clipboard owners such as xclip keep running to serve pastes.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return;
            }
        }
    }

    fn paste(&self) -> String {
        use std::process::Command;
        let candidates: &[(&str, &[&str])] = &[
            ("wl-paste", &["--no-newline"]),
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ];
        for (program, args) in candidates {
            if let Ok(output) = Command::new(program).args(*args).output() {
                if output.status.success() {
                    return String::from_utf8_lossy(&output.stdout).into_owned();
                }
            }
        }
        self.fallback.clone()
    }
}

// ---------------------------------------------------------------------------
// Navigation, history, and tabs
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum NavRequest {
    Url(String),
    Form {
        submission: forms::FormSubmission,
        source: String,
    },
}

impl NavRequest {
    fn display_url(&self) -> String {
        match self {
            NavRequest::Url(url) => url.clone(),
            NavRequest::Form { submission, .. } => submission.target.to_string(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavKind {
    Push,
    Reload,
    Traverse(usize),
}

struct HistoryEntry {
    url: String,
    title: String,
    request: NavRequest,
    scroll_y: f32,
    cached: Option<Box<Page>>,
}

struct Loading {
    rx: mpsc::Receiver<Result<Page, String>>,
    request: NavRequest,
    kind: NavKind,
    started: Instant,
}

struct Tab {
    page: Option<Page>,
    history: Vec<HistoryEntry>,
    index: Option<usize>,
    scroll_y: f32,
    last_dispatched_scroll_y: f32,
    focus: Option<FocusTarget>,
    dirty_input: bool,
    loading: Option<Loading>,
    status: String,
    layout_width: f32,
    address: TextField,
}

impl Tab {
    fn new() -> Self {
        Self {
            page: None,
            history: Vec::new(),
            index: None,
            scroll_y: 0.0,
            last_dispatched_scroll_y: 0.0,
            focus: None,
            dirty_input: false,
            loading: None,
            status: String::new(),
            layout_width: 0.0,
            address: TextField::default(),
        }
    }

    fn url(&self) -> &str {
        self.page.as_ref().map_or("", |page| page.url.as_str())
    }

    fn title(&self) -> String {
        if let Some(loading) = &self.loading {
            if self.page.is_none() {
                return pretty_host(&loading.request.display_url());
            }
        }
        match &self.page {
            Some(page) if page.url == NEW_TAB_URL => "New Tab".into(),
            Some(page) if !page.title.trim().is_empty() && page.title != page.url => {
                page.title.trim().to_string()
            }
            Some(page) => pretty_host(&page.url),
            None => "New Tab".into(),
        }
    }

    fn can_go_back(&self) -> bool {
        self.index.is_some_and(|i| i > 0)
    }

    fn can_go_forward(&self) -> bool {
        self.index.is_some_and(|i| i + 1 < self.history.len())
    }

    fn address_focused(&self) -> bool {
        self.focus == Some(FocusTarget::Address)
    }

    /// The text the address bar shows when it is not being edited.
    fn display_address(&self) -> String {
        let url = match &self.loading {
            Some(loading) if loading.kind == NavKind::Push => loading.request.display_url(),
            _ => self.url().to_string(),
        };
        if url == NEW_TAB_URL {
            String::new()
        } else {
            url
        }
    }

    fn reset_address(&mut self) {
        let text = self.display_address();
        self.address.set(&text);
    }

    /// Keep at most a handful of back/forward pages alive per tab.
    fn trim_page_cache(&mut self) {
        let Some(current) = self.index else { return };
        let mut cached: Vec<usize> = self
            .history
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.cached.is_some())
            .map(|(index, _)| index)
            .collect();
        if cached.len() <= MAX_CACHED_PAGES_PER_TAB {
            return;
        }
        cached.sort_by_key(|&index| std::cmp::Reverse(index.abs_diff(current)));
        let excess = cached.len() - MAX_CACHED_PAGES_PER_TAB;
        for &index in cached.iter().take(excess) {
            self.history[index].cached = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Chrome hit regions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum ChromeHit {
    Tab(usize),
    TabClose(usize),
    NewTab,
    Back,
    Forward,
    Reload,
    Home,
    Address,
    Menu,
    Scrollbar,
}

/// Entries of the toolbar's "⋮" menu.
#[derive(Clone, Copy, PartialEq, Debug)]
enum MenuAction {
    NewTab,
    ReopenTab,
    History,
    CopyLink,
    ViewSource,
    Settings,
    About,
    Exit,
}

#[derive(Clone, Copy)]
struct MenuEntry {
    /// None draws a separator line.
    action: Option<MenuAction>,
    label: &'static str,
    shortcut: &'static str,
    enabled: bool,
}

struct MenuRow {
    top: f32,
    height: f32,
    entry: MenuEntry,
}

struct Drag {
    grab_offset: f32,
}

// ---------------------------------------------------------------------------
// The shell
// ---------------------------------------------------------------------------

pub(crate) struct Shell {
    font: Font,
    tabs: Vec<Tab>,
    active: usize,
    width: usize,
    height: usize,
    mouse: (f32, f32),
    hover_link: Option<String>,
    hover_chrome: Option<ChromeHit>,
    hover_text_control: bool,
    scroll_drag: Option<Drag>,
    clipboard: Clipboard,
    closed_tabs: Vec<String>,
    /// Every page visited this session, oldest first: (url, title).
    global_history: Vec<(String, String)>,
    menu_open: bool,
    menu_hover: Option<usize>,
    /// Write settings changes to disk (the interactive browser only).
    persist_settings: bool,
    started: Instant,
    dirty: bool,
    quit: bool,
}

/// minifb reports the wheel differently per backend: X11 gives ±1 per notch
/// with positive meaning "up", while Wayland passes through wl_pointer axis
/// values (about 10–15 per notch, positive meaning "down"). Normalize to the
/// X11 convention, which the rest of the shell uses.
fn normalize_wheel((x, y): (f32, f32), wayland: bool) -> (f32, f32) {
    if wayland {
        (-x / 10.0, -y / 10.0)
    } else {
        (x, y)
    }
}

pub(crate) fn run_browser(start: String, font: Font) -> Result<(), String> {
    crate::enable_progressive_images();
    // minifb tries Wayland first whenever a Wayland display is available.
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let mut window = Window::new(
        "Kiln",
        DEFAULT_W,
        DEFAULT_H,
        WindowOptions {
            resize: true,
            scale_mode: ScaleMode::UpperLeft,
            ..WindowOptions::default()
        },
    )
    .map_err(|e| format!("window creation failed: {e}"))?;
    window.set_target_fps(60);
    let chars = CharQueue::default();
    window.set_input_callback(Box::new(CharCallback {
        queue: chars.clone(),
        ctrl: false,
        alt: false,
        sup: false,
    }));

    load_settings();
    let mut shell = Shell::new(font, DEFAULT_W, DEFAULT_H);
    shell.persist_settings = true;
    shell.open_tab(start.trim(), true);

    let mut frame = Frame::new(DEFAULT_W, DEFAULT_H, TOOLBAR_BG);
    let mut previous_left = false;
    let mut previous_middle = false;
    let mut cursor = CursorStyle::Arrow;
    let mut last_title = String::new();
    while window.is_open() && !shell.quit {
        let (w, h) = window.get_size();
        shell.resize(w.max(MIN_W), h.max(MIN_H));

        let left = window.get_mouse_down(MouseButton::Left);
        let middle = window.get_mouse_down(MouseButton::Middle);
        let input = InputFrame {
            chars: std::mem::take(&mut *chars.0.borrow_mut()),
            keys: window.get_keys_pressed(KeyRepeat::Yes),
            ctrl: window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl),
            shift: window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift),
            alt: window.is_key_down(Key::LeftAlt) || window.is_key_down(Key::RightAlt),
            mouse: window.get_mouse_pos(MouseMode::Discard),
            left_pressed: left && !previous_left,
            left_down: left,
            middle_pressed: middle && !previous_middle,
            wheel: normalize_wheel(window.get_scroll_wheel().unwrap_or((0.0, 0.0)), wayland),
        };
        previous_left = left;
        previous_middle = middle;
        shell.handle_input(&input);
        shell.tick();

        let wanted_cursor = if shell.hover_text_control
            || shell.hover_chrome == Some(ChromeHit::Address)
        {
            CursorStyle::Ibeam
        } else {
            CursorStyle::Arrow
        };
        if wanted_cursor != cursor {
            window.set_cursor_style(wanted_cursor);
            cursor = wanted_cursor;
        }
        let title = format!("{} — Kiln", shell.tabs[shell.active].title());
        if title != last_title {
            window.set_title(&title);
            last_title = title;
        }

        if shell.dirty {
            if frame.width != shell.width || frame.height != shell.height {
                frame = Frame::new(shell.width, shell.height, TOOLBAR_BG);
            }
            shell.render(&mut frame);
            shell.dirty = false;
            window
                .update_with_buffer(&frame.pixels, frame.width, frame.height)
                .map_err(|e| format!("display update failed: {e}"))?;
        } else {
            window.update();
        }
    }
    // Exit before the window is dropped: minifb's Wayland backend tears down its
    // event queue before its surfaces, which makes libwayland print a harmless
    // "queue destroyed while proxies still attached" warning on every quit.
    std::process::exit(0);
}

impl Shell {
    pub(crate) fn new(font: Font, width: usize, height: usize) -> Self {
        set_viewport_width(width);
        css::set_viewport_size(width as f32, height.saturating_sub(CHROME_H) as f32);
        Self {
            font,
            tabs: Vec::new(),
            active: 0,
            width,
            height,
            mouse: (-1.0, -1.0),
            hover_link: None,
            hover_chrome: None,
            hover_text_control: false,
            scroll_drag: None,
            clipboard: Clipboard::default(),
            closed_tabs: Vec::new(),
            global_history: Vec::new(),
            menu_open: false,
            menu_hover: None,
            persist_settings: false,
            started: Instant::now(),
            dirty: true,
            quit: false,
        }
    }

    fn viewport_h(&self) -> f32 {
        self.height.saturating_sub(CHROME_H) as f32
    }

    fn content_width(&self) -> f32 {
        self.width as f32
    }

    // -- tabs ---------------------------------------------------------------

    fn open_tab(&mut self, input: &str, activate: bool) -> usize {
        let mut tab = Tab::new();
        tab.layout_width = self.content_width();
        let index = if self.tabs.is_empty() {
            0
        } else {
            (self.active + 1).min(self.tabs.len())
        };
        self.tabs.insert(index, tab);
        if activate || self.tabs.len() == 1 {
            self.active = index;
        } else if index <= self.active {
            self.active += 1;
        }
        if input.is_empty() || input == NEW_TAB_URL {
            self.show_new_tab_page(index);
            self.tabs[index].focus = Some(FocusTarget::Address);
            self.tabs[index].address.set("");
        } else {
            let request = interpret_address(input);
            self.navigate(index, request, NavKind::Push);
        }
        self.dirty = true;
        index
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let url = self.tabs[index].url().to_string();
        if !url.is_empty() && url != NEW_TAB_URL {
            self.closed_tabs.push(url);
            if self.closed_tabs.len() > MAX_CLOSED_TABS {
                self.closed_tabs.remove(0);
            }
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.quit = true;
            return;
        }
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.activate_tab(self.active);
    }

    fn activate_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.active = index;
        self.scroll_drag = None;
        let width = self.content_width();
        let font = self.font.clone();
        let tab = &mut self.tabs[index];
        if let Some(page) = tab.page.as_mut() {
            if (tab.layout_width - width).abs() > 0.5 {
                relayout_page(page, &font, width);
                tab.layout_width = width;
            }
        }
        if !tab.address_focused() {
            tab.reset_address();
        }
        self.dirty = true;
    }

    // -- navigation ---------------------------------------------------------

    fn navigate(&mut self, index: usize, request: NavRequest, kind: NavKind) {
        let request = rewrite_request(request);
        if let NavRequest::Url(url) = &request {
            if url == "about:blank" || url.starts_with("kiln://") {
                self.open_internal(index, url.clone(), kind);
                return;
            }
        }
        let width = self.content_width();
        let font = self.font.clone();
        let (tx, rx) = mpsc::channel();
        let job = request.clone();
        let spawned = std::thread::Builder::new()
            .name("kiln-loader".into())
            .stack_size(LOAD_THREAD_STACK)
            .spawn(move || {
                let result = match &job {
                    NavRequest::Url(url) if url.starts_with("view-source:") => {
                        load_view_source(url, width, &font)
                    }
                    NavRequest::Url(url) => load_page(url, width, &font),
                    NavRequest::Form { submission, source } => {
                        load_page_from_form(submission, source, width, &font)
                    }
                };
                let _ = tx.send(result);
            });
        let tab = &mut self.tabs[index];
        if let Err(error) = spawned {
            tab.status = format!("Could not start loading: {error}");
            return;
        }
        tab.loading = Some(Loading {
            rx,
            request,
            kind,
            started: Instant::now(),
        });
        if tab.focus != Some(FocusTarget::Address) || kind != NavKind::Push {
            tab.focus = None;
            tab.reset_address();
        }
        self.dirty = true;
    }

    /// Show one of the browser's own pages (new tab, settings, history…).
    fn open_internal(&mut self, index: usize, url: String, kind: NavKind) {
        let mut url = url;
        let mut kind = kind;
        let current = self.tabs[index].url().to_string();
        if let Some(query) = url.strip_prefix(SETTINGS_URL).and_then(|rest| rest.strip_prefix('?')) {
            // Only the settings page itself may change settings; a web page
            // linking here just opens the page.
            if current.starts_with(SETTINGS_URL) {
                let query = query.to_string();
                self.apply_settings_action(&query);
                if kind == NavKind::Push {
                    kind = NavKind::Reload;
                }
            }
            url = SETTINGS_URL.into();
        }
        let html = match url.as_str() {
            "about:blank" => String::from("<!doctype html><title>about:blank</title>"),
            NEW_TAB_URL => new_tab_html(),
            SETTINGS_URL => settings_html(self.closed_tabs.len(), self.global_history.len()),
            HISTORY_URL => history_html(&self.global_history),
            ABOUT_URL => about_html(),
            _ => error_page_html(&url, "There is no Kiln page with this address."),
        };
        match internal_page(&html, &url, self.content_width(), &self.font) {
            Ok(page) => self.commit_page(index, page, NavRequest::Url(url), kind),
            Err(error) => self.tabs[index].status = error,
        }
    }

    fn apply_settings_action(&mut self, query: &str) {
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match (key.as_ref(), value.as_ref()) {
                ("images", v) => set_images_enabled(v == "on"),
                ("javascript", v) => set_scripts_enabled(v == "on"),
                ("clear", "history") => {
                    self.global_history.clear();
                    self.closed_tabs.clear();
                }
                ("clear", "cookies") => cookies::clear_all(),
                _ => {}
            }
        }
        if self.persist_settings {
            save_settings();
        }
    }

    fn show_new_tab_page(&mut self, index: usize) {
        self.open_internal(index, NEW_TAB_URL.into(), NavKind::Push);
    }

    /// Install a freshly loaded page into a tab, updating its history.
    fn commit_page(&mut self, index: usize, page: Page, request: NavRequest, kind: NavKind) {
        let width = self.content_width();
        let font = self.font.clone();
        let viewport_h = self.viewport_h();
        let tab = &mut self.tabs[index];
        let mut page = page;
        if (viewport_width() - width).abs() > 0.5 || page.layout.rect.width > width + 0.5 {
            relayout_page(&mut page, &font, width);
        }
        // Stash the outgoing page for instant back/forward.
        if let (Some(current), Some(old)) = (tab.index, tab.page.take()) {
            if kind != NavKind::Reload {
                if let Some(entry) = tab.history.get_mut(current) {
                    entry.scroll_y = tab.scroll_y;
                    entry.cached = Some(Box::new(old));
                }
            }
        }
        if kind == NavKind::Push
            && !page.url.starts_with("kiln:")
            && !page.url.starts_with("about:")
            && !page.url.starts_with("view-source:")
        {
            let title = if page.title.trim().is_empty() { page.url.clone() } else { page.title.trim().to_string() };
            self.global_history.push((page.url.clone(), title));
            if self.global_history.len() > MAX_GLOBAL_HISTORY {
                self.global_history.remove(0);
            }
        }
        let tab = &mut self.tabs[index];
        let entry = HistoryEntry {
            url: page.url.clone(),
            title: page.title.clone(),
            request,
            scroll_y: 0.0,
            cached: None,
        };
        match kind {
            NavKind::Push => {
                if let Some(current) = tab.index {
                    tab.history.truncate(current + 1);
                }
                tab.history.push(entry);
                tab.index = Some(tab.history.len() - 1);
            }
            NavKind::Reload => match tab.index.and_then(|i| tab.history.get_mut(i)) {
                Some(existing) => {
                    existing.url = entry.url;
                    existing.title = entry.title;
                }
                None => {
                    tab.history.push(entry);
                    tab.index = Some(tab.history.len() - 1);
                }
            },
            NavKind::Traverse(target) => {
                if let Some(existing) = tab.history.get_mut(target) {
                    existing.url = entry.url;
                    existing.title = entry.title;
                    existing.cached = None;
                }
                tab.index = Some(target);
            }
        }
        tab.trim_page_cache();
        tab.status = page.status.clone();
        tab.layout_width = width;
        let fragment_scroll = Url::parse(&page.url).ok().and_then(|url| {
            url.fragment()
                .filter(|fragment| !fragment.is_empty())
                .and_then(|fragment| fragment_y(&page.document, &page.layout, fragment))
        });
        let keep_scroll = kind == NavKind::Reload;
        tab.page = Some(page);
        if !keep_scroll {
            tab.scroll_y = fragment_scroll.unwrap_or(0.0);
        }
        clamp_scroll(tab, viewport_h);
        tab.last_dispatched_scroll_y = tab.scroll_y;
        if tab.focus != Some(FocusTarget::Address) || tab.url() != NEW_TAB_URL {
            if tab.url() != NEW_TAB_URL {
                tab.focus = None;
            }
            tab.dirty_input = false;
        }
        if !tab.address_focused() {
            tab.reset_address();
        }
        self.dirty = true;
    }

    fn commit_error(&mut self, index: usize, request: NavRequest, kind: NavKind, error: &str) {
        let target = request.display_url();
        let html = error_page_html(&target, error);
        match internal_page(&html, "kiln://error", self.content_width(), &self.font) {
            Ok(mut page) => {
                page.url = target;
                page.title = "Can’t reach this page".into();
                self.commit_page(index, page, request, kind);
                self.tabs[index].status = format!("Failed · {error}");
            }
            Err(e) => self.tabs[index].status = e,
        }
    }

    fn go_back(&mut self, index: usize) {
        if let Some(current) = self.tabs[index].index.filter(|&i| i > 0) {
            self.traverse(index, current - 1);
        }
    }

    fn go_forward(&mut self, index: usize) {
        let tab = &self.tabs[index];
        if let Some(current) = tab.index.filter(|&i| i + 1 < tab.history.len()) {
            self.traverse(index, current + 1);
        }
    }

    fn traverse(&mut self, index: usize, target: usize) {
        let width = self.content_width();
        let font = self.font.clone();
        let viewport_h = self.viewport_h();
        let tab = &mut self.tabs[index];
        tab.loading = None;
        let Some(current) = tab.index else { return };
        if target >= tab.history.len() || target == current {
            return;
        }
        if let Some(mut cached) = tab.history[target].cached.take() {
            if (tab.layout_width - width).abs() > 0.5 || cached.layout.rect.width > width + 0.5 {
                relayout_page(&mut cached, &font, width);
            }
            if let Some(old) = tab.page.take() {
                tab.history[current].scroll_y = tab.scroll_y;
                tab.history[current].cached = Some(Box::new(old));
            }
            tab.index = Some(target);
            tab.scroll_y = tab.history[target].scroll_y;
            tab.status = cached.status.clone();
            tab.page = Some(*cached);
            tab.layout_width = width;
            tab.focus = None;
            tab.dirty_input = false;
            clamp_scroll(tab, viewport_h);
            tab.last_dispatched_scroll_y = tab.scroll_y;
            tab.trim_page_cache();
            tab.reset_address();
            self.dirty = true;
        } else {
            let request = tab.history[target].request.clone();
            self.navigate(index, request, NavKind::Traverse(target));
        }
    }

    fn reload(&mut self, index: usize) {
        let tab = &self.tabs[index];
        let request = match tab.index.and_then(|i| tab.history.get(i)) {
            Some(entry) => entry.request.clone(),
            None => match &tab.page {
                Some(page) => NavRequest::Url(page.url.clone()),
                None => return,
            },
        };
        self.navigate(index, request, NavKind::Reload);
    }

    fn stop(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        if tab.loading.take().is_some() {
            tab.status = "Stopped".into();
            if !tab.address_focused() {
                tab.reset_address();
            }
            self.dirty = true;
        }
    }

    fn submit_address(&mut self) {
        let index = self.active;
        let text = self.tabs[index].address.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let tab = &mut self.tabs[index];
        tab.focus = None;
        tab.address.anchor = None;
        let request = interpret_address(&text);
        self.navigate(index, request, NavKind::Push);
    }

    // -- per-frame work -------------------------------------------------------

    pub(crate) fn resize(&mut self, width: usize, height: usize) {
        if width == self.width && height == self.height {
            return;
        }
        let width_changed = width != self.width;
        self.width = width;
        self.height = height;
        set_viewport_width(width);
        css::set_viewport_size(width as f32, height.saturating_sub(CHROME_H) as f32);
        if width_changed {
            let font = self.font.clone();
            let w = self.content_width();
            let tab = &mut self.tabs[self.active];
            if let Some(page) = tab.page.as_mut() {
                relayout_page(page, &font, w);
                tab.layout_width = w;
            }
        }
        let viewport_h = self.viewport_h();
        clamp_scroll(&mut self.tabs[self.active], viewport_h);
        self.dirty = true;
    }

    /// Finish background loads, run page timers, and keep animations alive.
    pub(crate) fn tick(&mut self) {
        let font = self.font.clone();
        let width = self.content_width();
        for index in 0..self.tabs.len() {
            let finished = self.tabs[index]
                .loading
                .as_ref()
                .and_then(|loading| match loading.rx.try_recv() {
                    Ok(result) => Some(result),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(Err("the page loader stopped unexpectedly".into()))
                    }
                });
            if let Some(result) = finished {
                let loading = self.tabs[index].loading.take().expect("loading present");
                match result {
                    Ok(page) => self.commit_page(index, page, loading.request, loading.kind),
                    Err(error) => self.commit_error(index, loading.request, loading.kind, &error),
                }
            }

            let tab = &mut self.tabs[index];
            if let Some(page) = tab.page.as_mut() {
                let arrived = page.pending_images.as_ref().map(|rx| rx.try_recv());
                match arrived {
                    Some(Ok(images)) => {
                        page.pending_images = None;
                        page.images.extend(images);
                        if index == self.active {
                            relayout_page(page, &font, width);
                            tab.layout_width = width;
                            self.dirty = true;
                        } else {
                            tab.layout_width = 0.0;
                        }
                    }
                    Some(Err(mpsc::TryRecvError::Disconnected)) => page.pending_images = None,
                    _ => {}
                }
            }
            let mut navigation = None;
            if let Some(page) = tab.page.as_mut() {
                let timers = page.script_context.dispatch_due_timers(&mut page.document);
                if timers.executed > 0 {
                    if index == self.active {
                        relayout_page(page, &font, width);
                        tab.layout_width = width;
                        self.dirty = true;
                    } else {
                        tab.layout_width = 0.0;
                    }
                }
                navigation = page.script_context.take_navigation_request();
            }
            if let Some(target) = navigation {
                self.navigate(index, NavRequest::Url(target), NavKind::Push);
            }
        }

        // Scroll events for the active page.
        let viewport_h = self.viewport_h();
        let tab = &mut self.tabs[self.active];
        if let Some(page) = tab.page.as_mut() {
            if (tab.scroll_y - tab.last_dispatched_scroll_y).abs() > f32::EPSILON {
                tab.last_dispatched_scroll_y = tab.scroll_y;
                let event = page
                    .script_context
                    .dispatch_viewport_scroll_event(&mut page.document, tab.scroll_y);
                if event.executed > 0 {
                    relayout_page(page, &font, width);
                    clamp_scroll(tab, viewport_h);
                    self.dirty = true;
                }
            }
        }
        if sync_document_focus_from_shell(&mut tab.page, tab.focus, &font) {
            self.dirty = true;
        }

        if self.tabs.iter().any(|tab| tab.loading.is_some()) {
            self.dirty = true; // spinner and progress bar animate
        }
    }

    pub(crate) fn handle_input(&mut self, input: &InputFrame) {
        if !input.chars.is_empty() {
            self.handle_chars(&input.chars);
        }
        for &key in &input.keys {
            self.handle_key(key, input);
        }
        self.handle_mouse(input);
    }

    fn handle_chars(&mut self, chars: &[char]) {
        let font = self.font.clone();
        let tab = &mut self.tabs[self.active];
        match tab.focus {
            Some(FocusTarget::Address) => {
                let text: String = chars.iter().collect();
                tab.address.insert(&text);
                self.dirty = true;
            }
            Some(FocusTarget::Control(id)) if focused_text_control(tab, id) => {
                for &character in chars {
                    if append_control_character(&mut tab.page, id, character) {
                        tab.dirty_input = true;
                    }
                }
                if let Some(page) = tab.page.as_mut() {
                    dispatch_input(page, id, &font);
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn handle_key(&mut self, key: Key, input: &InputFrame) {
        let (ctrl, shift, alt) = (input.ctrl, input.shift, input.alt);
        self.dirty = true;
        let index = self.active;

        if self.menu_open {
            let rows = self.menu_rows();
            let selectable: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.entry.action.is_some() && row.entry.enabled)
                .map(|(i, _)| i)
                .collect();
            match key {
                Key::Escape => self.close_menu(),
                Key::Down | Key::Up | Key::Tab => {
                    let forward = key == Key::Down || (key == Key::Tab && !shift);
                    let position = self.menu_hover.and_then(|h| selectable.iter().position(|&i| i == h));
                    let n = selectable.len().max(1);
                    let next = match position {
                        None if forward => 0,
                        None => n - 1,
                        Some(p) if forward => (p + 1) % n,
                        Some(p) => (p + n - 1) % n,
                    };
                    self.menu_hover = selectable.get(next).copied();
                }
                Key::Enter | Key::NumPadEnter | Key::Space => {
                    let action = self.menu_hover.and_then(|h| rows.get(h)).and_then(|row| row.entry.action);
                    self.close_menu();
                    if let Some(action) = action {
                        self.run_menu_action(action);
                    }
                }
                _ => {
                    // Any other key dismisses the menu and acts as usual.
                    self.close_menu();
                    self.handle_key(key, input);
                }
            }
            return;
        }

        // Browser-wide shortcuts.
        if ctrl && !alt {
            match key {
                Key::T if shift => {
                    if let Some(url) = self.closed_tabs.pop() {
                        self.open_tab(&url, true);
                    }
                    return;
                }
                Key::T => {
                    self.open_tab("", true);
                    return;
                }
                Key::W | Key::F4 => {
                    self.close_tab(index);
                    return;
                }
                Key::Q => {
                    self.quit = true;
                    return;
                }
                Key::Tab | Key::PageDown | Key::PageUp => {
                    let backwards = key == Key::PageUp || (key == Key::Tab && shift);
                    let n = self.tabs.len();
                    let next = if backwards { (index + n - 1) % n } else { (index + 1) % n };
                    self.activate_tab(next);
                    return;
                }
                Key::Key1
                | Key::Key2
                | Key::Key3
                | Key::Key4
                | Key::Key5
                | Key::Key6
                | Key::Key7
                | Key::Key8 => {
                    let n = key as usize - Key::Key1 as usize;
                    if n < self.tabs.len() {
                        self.activate_tab(n);
                    }
                    return;
                }
                Key::Key9 => {
                    self.activate_tab(self.tabs.len() - 1);
                    return;
                }
                Key::L | Key::K | Key::E => {
                    self.focus_address(index);
                    return;
                }
                Key::R => {
                    self.reload(index);
                    return;
                }
                Key::N => {
                    self.open_tab("", true);
                    return;
                }
                Key::H => return self.run_menu_action(MenuAction::History),
                Key::U => return self.run_menu_action(MenuAction::ViewSource),
                _ => {}
            }
        }
        if alt && !ctrl {
            match key {
                Key::Left => return self.go_back(index),
                Key::Right => return self.go_forward(index),
                Key::D => return self.focus_address(index),
                Key::F | Key::E => return self.open_menu(true),
                Key::Home => {
                    self.navigate(index, NavRequest::Url(NEW_TAB_URL.into()), NavKind::Push);
                    return;
                }
                _ => {}
            }
        }
        match key {
            Key::F5 => return self.reload(index),
            Key::F6 => return self.focus_address(index),
            Key::Escape if self.tabs[index].loading.is_some() => return self.stop(index),
            _ => {}
        }

        if self.tabs[index].address_focused() {
            self.handle_address_key(key, input);
        } else {
            self.handle_page_key(key, input);
        }
    }

    fn focus_address(&mut self, index: usize) {
        let font = self.font.clone();
        let tab = &mut self.tabs[index];
        tab.dirty_input = blur_control(&mut tab.page, tab.focus, tab.dirty_input, &font);
        tab.focus = Some(FocusTarget::Address);
        tab.reset_address();
        tab.address.select_all();
        self.dirty = true;
    }

    fn handle_address_key(&mut self, key: Key, input: &InputFrame) {
        let (ctrl, shift) = (input.ctrl, input.shift);
        let index = self.active;
        let field = &mut self.tabs[index].address;
        match key {
            Key::Enter | Key::NumPadEnter => {
                if alt_or_ctrl_enter(input) && !field.text.contains('.') && !field.text.contains(' ') {
                    // Ctrl+Enter: wrap a bare word as www.<word>.com, like other browsers.
                    let word = field.text.trim().to_string();
                    field.set(&format!("www.{word}.com"));
                }
                self.submit_address();
            }
            Key::Escape => {
                let tab = &mut self.tabs[index];
                let shown = tab.display_address();
                if tab.address.text != shown {
                    tab.address.set(&shown);
                    tab.address.select_all();
                } else {
                    tab.focus = None;
                    tab.address.anchor = None;
                }
            }
            Key::Tab => {
                let tab = &mut self.tabs[index];
                tab.address.anchor = None;
                tab.focus = next_focus_target(tab.page.as_ref(), None, shift);
                if tab.focus.is_none() {
                    tab.focus = None;
                }
                tab.reset_address();
            }
            Key::Left => {
                let to = if !shift && field.selection().is_some() {
                    field.selection().unwrap().0
                } else {
                    field.prev_boundary(field.cursor, ctrl)
                };
                field.move_to(to, shift);
            }
            Key::Right => {
                let to = if !shift && field.selection().is_some() {
                    field.selection().unwrap().1
                } else {
                    field.next_boundary(field.cursor, ctrl)
                };
                field.move_to(to, shift);
            }
            Key::Home | Key::Up => field.move_to(0, shift),
            Key::End | Key::Down => {
                let end = field.text.len();
                field.move_to(end, shift);
            }
            Key::Backspace => field.backspace(ctrl),
            Key::Delete => field.delete_forward(ctrl),
            Key::A if ctrl => field.select_all(),
            Key::C if ctrl => {
                if let Some(text) = field.selected_text().map(str::to_string) {
                    self.clipboard.copy(&text);
                }
            }
            Key::X if ctrl => {
                if let Some(text) = field.selected_text().map(str::to_string) {
                    self.clipboard.copy(&text);
                    self.tabs[index].address.delete_selection();
                }
            }
            Key::V if ctrl => {
                let text = self.clipboard.paste().replace(['\n', '\r'], " ");
                self.tabs[index].address.insert(text.trim());
            }
            Key::Insert if shift => {
                let text = self.clipboard.paste().replace(['\n', '\r'], " ");
                self.tabs[index].address.insert(text.trim());
            }
            _ => {}
        }
    }

    fn handle_page_key(&mut self, key: Key, input: &InputFrame) {
        let (ctrl, shift) = (input.ctrl, input.shift);
        let font = self.font.clone();
        let viewport_h = self.viewport_h();
        let index = self.active;
        let page_step = viewport_h * 0.85;
        let mut navigation: Option<NavRequest> = None;
        let mut open_new_tab: Option<String> = None;
        {
            let tab = &mut self.tabs[index];
            let focus = tab.focus;
            let control_kind = match focus {
                Some(FocusTarget::Control(id)) => tab
                    .page
                    .as_ref()
                    .and_then(|page| find_control_in(&page.layout, id))
                    .and_then(|control| control.control.clone()),
                _ => None,
            };
            let is_text = matches!(
                control_kind,
                Some(ControlKind::TextInput { disabled: false } | ControlKind::Textarea { disabled: false })
            );
            let is_textarea =
                matches!(control_kind, Some(ControlKind::Textarea { disabled: false }));
            let is_select = matches!(control_kind, Some(ControlKind::Select { disabled: false }));
            let is_button = matches!(control_kind, Some(ControlKind::Button { disabled: false }));
            let is_toggle = matches!(
                control_kind,
                Some(
                    ControlKind::Checkbox { disabled: false, .. }
                        | ControlKind::Radio { disabled: false, .. }
                )
            );
            let page_url = tab.url().to_string();

            if key == Key::Tab {
                tab.dirty_input = blur_control(&mut tab.page, focus, tab.dirty_input, &font);
                tab.focus = next_focus_target(tab.page.as_ref(), focus, shift);
                if let Some(target) = focused_rect(tab) {
                    scroll_into_view(tab, target, viewport_h);
                }
                return;
            }
            if key == Key::Escape {
                tab.dirty_input = blur_control(&mut tab.page, focus, tab.dirty_input, &font);
                tab.focus = None;
                return;
            }

            if let Some(FocusTarget::Control(id)) = focus {
                if (is_button && matches!(key, Key::Enter | Key::NumPadEnter | Key::Space))
                    || (is_toggle && key == Key::Space)
                {
                    match activate_control(&mut tab.page, id, &font, &page_url) {
                        Ok(Some(submission)) => {
                            navigation = Some(NavRequest::Form {
                                submission,
                                source: page_url.clone(),
                            })
                        }
                        Ok(None) => {}
                        Err(error) => tab.status = format!("Form not submitted · {error}"),
                    }
                } else if is_select && matches!(key, Key::Up | Key::Down) {
                    if let Some(page) = tab.page.as_mut() {
                        if page.document.step_select(id, key == Key::Down) {
                            dispatch_input(page, id, &font);
                            let _ = page.script_context.dispatch_event(
                                &mut page.document,
                                id,
                                "change",
                            );
                            relayout_page(page, &font, viewport_width());
                        }
                    }
                    return;
                } else if is_text {
                    let mut edited = false;
                    match key {
                        Key::Enter | Key::NumPadEnter => {
                            let hints_search = tab.page.as_ref().is_some_and(|page| {
                                page.document
                                    .attr(id, "enterkeyhint")
                                    .is_some_and(|hint| hint.eq_ignore_ascii_case("search"))
                            });
                            if is_textarea && !hints_search {
                                edited = edit_input(&mut tab.page, id, |value| {
                                    if value.len() < MAX_USER_INPUT_BYTES {
                                        value.push('\n');
                                    }
                                });
                            } else {
                                match submit_from_text_control(&mut tab.page, id, &font, &page_url) {
                                    Ok(Some(submission)) => {
                                        navigation = Some(NavRequest::Form {
                                            submission,
                                            source: page_url.clone(),
                                        })
                                    }
                                    Ok(None) => {}
                                    Err(error) => {
                                        tab.status = format!("Form not submitted · {error}")
                                    }
                                }
                            }
                        }
                        Key::Backspace => {
                            edited = edit_input(&mut tab.page, id, |value| {
                                if ctrl {
                                    let trimmed = value.trim_end().len();
                                    let cut = value[..trimmed]
                                        .rfind(char::is_whitespace)
                                        .map_or(0, |i| i + 1);
                                    value.truncate(cut);
                                } else {
                                    value.pop();
                                }
                            });
                        }
                        Key::A if ctrl => {
                            edited = edit_input(&mut tab.page, id, |value| value.clear());
                        }
                        Key::V if ctrl => {
                            let pasted = self.clipboard.paste();
                            let pasted = if is_textarea {
                                pasted
                            } else {
                                pasted.replace(['\n', '\r'], " ")
                            };
                            edited = edit_input(&mut tab.page, id, |value| value.push_str(&pasted));
                        }
                        Key::C if ctrl => {
                            if let Some(page) = tab.page.as_ref() {
                                let value = page.document.control_value(id);
                                self.clipboard.copy(&value);
                            }
                        }
                        _ => {}
                    }
                    if edited {
                        tab.dirty_input = true;
                        if let Some(page) = tab.page.as_mut() {
                            dispatch_input(page, id, &font);
                        }
                    }
                    if navigation.is_none() {
                        return;
                    }
                }
            } else if let Some(FocusTarget::Link(id)) = focus {
                if matches!(key, Key::Enter | Key::NumPadEnter) {
                    let target_blank = tab.page.as_ref().is_some_and(|page| {
                        page.document
                            .attr(id, "target")
                            .is_some_and(|t| t.eq_ignore_ascii_case("_blank"))
                    });
                    if ctrl || target_blank {
                        open_new_tab = link_url(tab, id);
                    } else if let Some(activation) = activate_link(&mut tab.page, id, &font) {
                        match activation {
                            LinkActivation::Navigate(target) => {
                                navigation = Some(NavRequest::Url(target))
                            }
                            LinkActivation::ScrollTo(y) => tab.scroll_y = y,
                        }
                    }
                }
            }

            if navigation.is_none() && open_new_tab.is_none() {
                let document_height = tab.page.as_ref().map_or(0.0, |p| p.layout.rect.height);
                match key {
                    Key::Down if !is_select => tab.scroll_y += 48.0,
                    Key::Up if !is_select => tab.scroll_y -= 48.0,
                    Key::PageDown => tab.scroll_y += page_step,
                    Key::PageUp => tab.scroll_y -= page_step,
                    Key::Space if !is_button && !is_toggle => {
                        tab.scroll_y += if shift { -page_step } else { page_step }
                    }
                    Key::Home if !ctrl => tab.scroll_y = 0.0,
                    Key::End if !ctrl => {
                        tab.scroll_y = (document_height - viewport_h).max(0.0)
                    }
                    Key::Backspace if !is_text => {
                        if shift {
                            self.go_forward(index);
                        } else {
                            self.go_back(index);
                        }
                        return;
                    }
                    _ => {}
                }
                clamp_scroll(&mut self.tabs[index], viewport_h);
            }
        }
        if let Some(url) = open_new_tab {
            self.open_tab(&url, !shift);
        }
        if let Some(request) = navigation {
            self.navigate(index, request, NavKind::Push);
        }
    }

    // -- mouse --------------------------------------------------------------

    fn chrome_hit(&self, x: f32, y: f32) -> Option<ChromeHit> {
        if y < 0.0 || x < 0.0 {
            return None;
        }
        if (y as usize) < TAB_H {
            let geometry = self.tab_geometry();
            for (i, &(tx, tw)) in geometry.tabs.iter().enumerate() {
                if x >= tx && x < tx + tw && y >= 6.0 {
                    let close_x = tx + tw - 20.0;
                    if tw >= 60.0 && (x - close_x).abs() <= 9.0 && (y - 23.0).abs() <= 9.0 {
                        return Some(ChromeHit::TabClose(i));
                    }
                    return Some(ChromeHit::Tab(i));
                }
            }
            if x >= geometry.new_tab_x && x < geometry.new_tab_x + NEW_TAB_W && y >= 8.0 {
                return Some(ChromeHit::NewTab);
            }
            return None;
        }
        if (y as usize) < TAB_H + TOOLBAR_H {
            let cy = (TAB_H + TOOLBAR_H / 2) as f32;
            for (i, hit) in [ChromeHit::Back, ChromeHit::Forward, ChromeHit::Reload, ChromeHit::Home]
                .into_iter()
                .enumerate()
            {
                let cx = 26.0 + i as f32 * 38.0;
                if (x - cx).abs() <= 17.0 && (y - cy).abs() <= 17.0 {
                    return Some(hit);
                }
            }
            let (mx, my) = self.menu_button_center();
            if (x - mx).abs() <= MENU_BUTTON_R && (y - my).abs() <= MENU_BUTTON_R {
                return Some(ChromeHit::Menu);
            }
            let (fx, _, fw, _) = self.address_rect();
            if x >= fx && x < fx + fw {
                return Some(ChromeHit::Address);
            }
            return None;
        }
        if let Some((_, _, x0, _)) = self.scrollbar_geometry() {
            if y as usize >= CHROME_H && x >= x0 - 2.0 {
                return Some(ChromeHit::Scrollbar);
            }
        }
        None
    }

    fn handle_mouse(&mut self, input: &InputFrame) {
        let Some((mx, my)) = input.mouse else {
            if self.hover_link.take().is_some() || self.hover_chrome.take().is_some() {
                self.dirty = true;
            }
            return;
        };
        let moved = (mx, my) != self.mouse;
        self.mouse = (mx, my);
        let viewport_h = self.viewport_h();
        let index = self.active;
        let font = self.font.clone();

        // Scrollbar dragging.
        if let Some(drag) = &self.scroll_drag {
            if input.left_down {
                if let Some((track_top, track_h, _, thumb_h)) = self.scrollbar_geometry() {
                    let tab = &mut self.tabs[index];
                    let doc_h = tab.page.as_ref().map_or(0.0, |p| p.layout.rect.height);
                    let max_scroll = (doc_h - viewport_h).max(0.0);
                    let travel = (track_h - thumb_h).max(1.0);
                    let fraction = ((my - drag.grab_offset - track_top) / travel).clamp(0.0, 1.0);
                    tab.scroll_y = fraction * max_scroll;
                    self.dirty = true;
                }
                return;
            }
            self.scroll_drag = None;
        }

        if self.menu_open {
            self.handle_menu_mouse(mx, my, moved, input);
            return;
        }

        if input.wheel.1.abs() > 0.0 && my as usize >= CHROME_H {
            let tab = &mut self.tabs[index];
            tab.scroll_y -= input.wheel.1 * 40.0;
            clamp_scroll(tab, viewport_h);
            self.dirty = true;
        } else if input.wheel.1.abs() > 0.0 && (my as usize) < TAB_H {
            // Scrolling over the tab strip switches tabs.
            let n = self.tabs.len();
            let next = if input.wheel.1 > 0.0 { (index + n - 1) % n } else { (index + 1) % n };
            self.activate_tab(next);
        }

        let chrome = self.chrome_hit(mx, my);
        if moved || input.wheel.1.abs() > 0.0 {
            let previous_link = self.hover_link.clone();
            let previous_chrome = self.hover_chrome;
            let previous_text = self.hover_text_control;
            self.hover_chrome = chrome;
            self.hover_link = None;
            self.hover_text_control = false;
            if chrome.is_none() && my as usize >= CHROME_H {
                let tab = &self.tabs[self.active];
                if let Some(page) = tab.page.as_ref() {
                    let doc_y = my - CHROME_H as f32 + tab.scroll_y;
                    if let Some((_, href)) = hit_link_target(&page.layout, mx, doc_y) {
                        self.hover_link = resolve_link_target(&page.base_url, &href)
                            .map(|url| url.to_string())
                            .or(Some(href));
                    } else if let Some(control) = hit_control(&page.layout, mx, doc_y) {
                        self.hover_text_control = matches!(
                            control.control,
                            Some(ControlKind::TextInput { .. } | ControlKind::Textarea { .. })
                        );
                    }
                }
            }
            if previous_link != self.hover_link
                || previous_chrome != self.hover_chrome
                || previous_text != self.hover_text_control
            {
                self.dirty = true;
            }
        }

        if input.middle_pressed {
            if let Some(ChromeHit::Tab(i) | ChromeHit::TabClose(i)) = chrome {
                self.close_tab(i);
                return;
            }
            if let Some(url) = self.hover_link.clone() {
                self.open_tab(&url, false);
            }
            return;
        }

        if !input.left_pressed {
            return;
        }
        self.dirty = true;

        if let Some(hit) = chrome {
            match hit {
                ChromeHit::Tab(i) => self.activate_tab(i),
                ChromeHit::TabClose(i) => self.close_tab(i),
                ChromeHit::NewTab => {
                    self.open_tab("", true);
                }
                ChromeHit::Back => self.go_back(index),
                ChromeHit::Forward => self.go_forward(index),
                ChromeHit::Reload => {
                    if self.tabs[index].loading.is_some() {
                        self.stop(index);
                    } else {
                        self.reload(index);
                    }
                }
                ChromeHit::Home => {
                    self.navigate(index, NavRequest::Url(NEW_TAB_URL.into()), NavKind::Push)
                }
                ChromeHit::Menu => self.open_menu(false),
                ChromeHit::Address => {
                    let (fx, _, _, _) = self.address_rect();
                    let text_x = fx + ADDRESS_TEXT_INSET;
                    let tab = &mut self.tabs[index];
                    if tab.address_focused() {
                        let offset = tab.address.offset_at(
                            mx - text_x + tab.address.scroll,
                            ADDRESS_FONT,
                            &font,
                        );
                        tab.address.move_to(offset, input.shift);
                    } else {
                        self.focus_address(index);
                    }
                }
                ChromeHit::Scrollbar => {
                    if let Some((track_top, track_h, _, thumb_h)) = self.scrollbar_geometry() {
                        let tab = &mut self.tabs[index];
                        let doc_h = tab.page.as_ref().map_or(0.0, |p| p.layout.rect.height);
                        let max_scroll = (doc_h - viewport_h).max(0.0);
                        let travel = (track_h - thumb_h).max(1.0);
                        let thumb_top = track_top + travel * (tab.scroll_y / max_scroll.max(1.0));
                        let grab_offset = if my >= thumb_top && my < thumb_top + thumb_h {
                            my - thumb_top
                        } else {
                            // Click in the track: jump so the thumb centres on the pointer.
                            let fraction =
                                ((my - thumb_h / 2.0 - track_top) / travel).clamp(0.0, 1.0);
                            tab.scroll_y = fraction * max_scroll;
                            thumb_h / 2.0
                        };
                        self.scroll_drag = Some(Drag { grab_offset });
                    }
                }
            }
            return;
        }
        if (my as usize) < CHROME_H {
            return;
        }
        self.click_content(mx, my, input);
    }

    fn click_content(&mut self, mx: f32, my: f32, input: &InputFrame) {
        let font = self.font.clone();
        let index = self.active;
        let mut navigation: Option<NavRequest> = None;
        let mut new_tab: Option<(String, bool)> = None;
        {
            let tab = &mut self.tabs[index];
            if tab.address_focused() {
                tab.focus = None;
                tab.reset_address();
            }
            let Some(page) = tab.page.as_ref() else { return };
            let page_url = page.url.clone();
            let doc_y = my - CHROME_H as f32 + tab.scroll_y;
            let hit = hit_control(&page.layout, mx, doc_y)
                .filter(|control| !control_is_disabled(control))
                .map(|control| {
                    (
                        control.node,
                        matches!(
                            control.control,
                            Some(
                                ControlKind::Button { .. }
                                    | ControlKind::Checkbox { .. }
                                    | ControlKind::Radio { .. }
                            )
                        ),
                    )
                });
            let label_hit = if hit.is_none() && hit_link(&page.layout, mx, doc_y).is_none() {
                hit_label_control(&page.layout, &page.layout, &page.document, mx, doc_y).filter(
                    |(_, id)| {
                        find_control_in(&page.layout, *id)
                            .is_some_and(|control| !control_is_disabled(control))
                    },
                )
            } else {
                None
            };
            let link_hit = hit_link_target(&page.layout, mx, doc_y)
                .and_then(|(target, _)| anchor_link_ancestor(&page.document, target));
            let tabindex_hit = hit_tabindex_element(&page.layout, &page.document, mx, doc_y);
            let target_blank = link_hit.is_some_and(|link| {
                page.document
                    .attr(link, "target")
                    .is_some_and(|t| t.eq_ignore_ascii_case("_blank"))
            });

            if let Some((control_id, is_button)) = hit {
                tab.dirty_input = blur_control(&mut tab.page, tab.focus, tab.dirty_input, &font);
                tab.focus = Some(FocusTarget::Control(control_id));
                if is_button {
                    match activate_control(&mut tab.page, control_id, &font, &page_url) {
                        Ok(Some(submission)) => {
                            navigation = Some(NavRequest::Form {
                                submission,
                                source: page_url,
                            })
                        }
                        Ok(None) => {}
                        Err(error) => tab.status = format!("Form not submitted · {error}"),
                    }
                }
            } else if let Some((label_id, control_id)) = label_hit {
                tab.dirty_input = blur_control(&mut tab.page, tab.focus, tab.dirty_input, &font);
                tab.focus = Some(FocusTarget::Control(control_id));
                match activate_label(&mut tab.page, label_id, control_id, &font, &page_url) {
                    Ok(Some(submission)) => {
                        navigation = Some(NavRequest::Form {
                            submission,
                            source: page_url,
                        })
                    }
                    Ok(None) => {}
                    Err(error) => tab.status = format!("Form not submitted · {error}"),
                }
            } else if let Some(link_id) = link_hit {
                tab.dirty_input = blur_control(&mut tab.page, tab.focus, tab.dirty_input, &font);
                if input.ctrl || target_blank {
                    if let Some(url) = link_url(tab, link_id) {
                        new_tab = Some((url, target_blank && !input.ctrl));
                    }
                } else {
                    tab.focus = None;
                    if let Some(activation) = activate_link(&mut tab.page, link_id, &font) {
                        match activation {
                            LinkActivation::Navigate(target) => {
                                navigation = Some(NavRequest::Url(target))
                            }
                            LinkActivation::ScrollTo(y) => tab.scroll_y = y,
                        }
                    }
                }
            } else if let Some(target) = tabindex_hit {
                tab.dirty_input = blur_control(&mut tab.page, tab.focus, tab.dirty_input, &font);
                tab.focus = Some(FocusTarget::Element(target));
            } else {
                tab.dirty_input = blur_control(&mut tab.page, tab.focus, tab.dirty_input, &font);
                tab.focus = None;
            }
        }
        let viewport_h = self.viewport_h();
        clamp_scroll(&mut self.tabs[index], viewport_h);
        if let Some((url, activate)) = new_tab {
            self.open_tab(&url, activate);
        }
        if let Some(request) = navigation {
            self.navigate(index, request, NavKind::Push);
        }
    }

    // -- geometry -----------------------------------------------------------

    fn tab_geometry(&self) -> TabGeometry {
        let n = self.tabs.len().max(1) as f32;
        let available = self.width as f32 - 8.0 - NEW_TAB_W - 16.0;
        let tab_w = (available / n).clamp(36.0, 236.0);
        let tabs = (0..self.tabs.len())
            .map(|i| (8.0 + i as f32 * tab_w, tab_w))
            .collect::<Vec<_>>();
        let new_tab_x = 8.0 + self.tabs.len() as f32 * tab_w + 6.0;
        TabGeometry { tabs, new_tab_x }
    }

    fn address_rect(&self) -> (f32, f32, f32, f32) {
        let x = 26.0 + 3.0 * 38.0 + 30.0;
        let w = (self.width as f32 - x - 14.0 - 2.0 * MENU_BUTTON_R - 6.0).max(60.0);
        (x, (TAB_H + 6) as f32, w, (TOOLBAR_H - 12) as f32)
    }

    /// (track_top, track_height, x, thumb_height) when the page scrolls.
    fn scrollbar_geometry(&self) -> Option<(f32, f32, f32, f32)> {
        let tab = &self.tabs[self.active];
        let doc_h = tab.page.as_ref()?.layout.rect.height;
        let viewport_h = self.viewport_h();
        if doc_h <= viewport_h + 1.0 {
            return None;
        }
        let track_top = CHROME_H as f32 + 2.0;
        let track_h = viewport_h - 4.0;
        let thumb_h = (track_h * viewport_h / doc_h).max(32.0).min(track_h);
        Some((track_top, track_h, self.width as f32 - SCROLLBAR_W, thumb_h))
    }

    // -- the "⋮" menu ----------------------------------------------------------

    fn menu_button_center(&self) -> (f32, f32) {
        (self.width as f32 - 8.0 - MENU_BUTTON_R, (TAB_H + TOOLBAR_H / 2) as f32)
    }

    fn menu_entries(&self) -> Vec<MenuEntry> {
        let url = self.tabs[self.active].url();
        let web_page = url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file:");
        let item = |action, label, shortcut, enabled| MenuEntry { action: Some(action), label, shortcut, enabled };
        let separator = MenuEntry { action: None, label: "", shortcut: "", enabled: false };
        vec![
            item(MenuAction::NewTab, "New tab", "Ctrl+T", true),
            item(MenuAction::ReopenTab, "Reopen closed tab", "Ctrl+Shift+T", !self.closed_tabs.is_empty()),
            separator,
            item(MenuAction::History, "History", "Ctrl+H", true),
            separator,
            item(MenuAction::CopyLink, "Copy page link", "", web_page),
            item(MenuAction::ViewSource, "View page source", "Ctrl+U", web_page),
            separator,
            item(MenuAction::Settings, "Settings", "", true),
            item(MenuAction::About, "About Kiln", "", true),
            separator,
            item(MenuAction::Exit, "Exit", "Ctrl+Q", true),
        ]
    }

    /// The menu panel (x, y, w, h) and its rows, in window coordinates.
    fn menu_layout(&self) -> ((f32, f32, f32, f32), Vec<MenuRow>) {
        let x = (self.width as f32 - 8.0 - MENU_W).max(4.0);
        let y = (TAB_H + TOOLBAR_H) as f32 - 4.0;
        let mut top = y + MENU_PAD;
        let mut rows = Vec::new();
        for entry in self.menu_entries() {
            let height = if entry.action.is_some() { MENU_ITEM_H } else { MENU_SEPARATOR_H };
            rows.push(MenuRow { top, height, entry });
            top += height;
        }
        ((x, y, MENU_W, top + MENU_PAD - y), rows)
    }

    fn menu_rows(&self) -> Vec<MenuRow> {
        self.menu_layout().1
    }

    fn open_menu(&mut self, from_keyboard: bool) {
        self.menu_open = true;
        self.menu_hover = if from_keyboard { Some(0) } else { None };
        self.hover_link = None;
        self.dirty = true;
    }

    fn close_menu(&mut self) {
        self.menu_open = false;
        self.menu_hover = None;
        self.dirty = true;
    }

    fn handle_menu_mouse(&mut self, mx: f32, my: f32, moved: bool, input: &InputFrame) {
        let ((x, y, w, h), rows) = self.menu_layout();
        let inside = mx >= x && mx < x + w && my >= y && my < y + h;
        let row_at = rows.iter().position(|row| {
            inside && my >= row.top && my < row.top + row.height && row.entry.action.is_some() && row.entry.enabled
        });
        if moved && self.menu_hover != row_at && (row_at.is_some() || inside) {
            self.menu_hover = row_at;
            self.dirty = true;
        }
        if input.left_pressed || input.middle_pressed {
            let action = row_at.filter(|_| input.left_pressed).and_then(|i| rows[i].entry.action);
            if inside && action.is_none() {
                return; // a click on a separator or padding keeps the menu open
            }
            self.close_menu();
            if let Some(action) = action {
                self.run_menu_action(action);
            }
        }
    }

    fn run_menu_action(&mut self, action: MenuAction) {
        let index = self.active;
        self.dirty = true;
        match action {
            MenuAction::NewTab => {
                self.open_tab("", true);
            }
            MenuAction::ReopenTab => {
                if let Some(url) = self.closed_tabs.pop() {
                    self.open_tab(&url, true);
                }
            }
            MenuAction::History => self.open_or_switch(HISTORY_URL),
            MenuAction::Settings => self.open_or_switch(SETTINGS_URL),
            MenuAction::About => self.open_or_switch(ABOUT_URL),
            MenuAction::CopyLink => {
                let url = self.tabs[index].url().to_string();
                if !url.is_empty() && !url.starts_with("kiln:") {
                    self.clipboard.copy(&url);
                    self.tabs[index].status = "Link copied".into();
                }
            }
            MenuAction::ViewSource => {
                let url = self.tabs[index].url().to_string();
                if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file:") {
                    self.open_tab(&format!("view-source:{url}"), true);
                }
            }
            MenuAction::Exit => self.quit = true,
        }
    }

    /// Switch to a tab already showing `url`, or open it in a new tab
    /// (reusing the current tab when it is a blank new-tab page).
    fn open_or_switch(&mut self, url: &str) {
        if let Some(existing) = self.tabs.iter().position(|tab| tab.url() == url) {
            self.activate_tab(existing);
            self.reload(existing);
            return;
        }
        let index = self.active;
        if self.tabs[index].url() == NEW_TAB_URL && self.tabs[index].loading.is_none() {
            self.tabs[index].focus = None;
            self.navigate(index, NavRequest::Url(url.into()), NavKind::Push);
        } else {
            self.open_tab(url, true);
        }
    }

    // -- rendering ----------------------------------------------------------

    pub(crate) fn render(&mut self, frame: &mut Frame) {
        self.update_address_scroll();
        let time = self.started.elapsed().as_secs_f32();
        self.render_content(frame);
        self.render_tab_strip(frame, time);
        self.render_toolbar(frame, time);
        self.render_status_bubble(frame);
        if self.menu_open {
            self.render_menu(frame);
        }
    }

    fn render_menu(&self, frame: &mut Frame) {
        let font = &self.font;
        let ((x, y, w, h), rows) = self.menu_layout();
        let radius = 10.0;
        // Soft drop shadow.
        for k in 1..=10 {
            let k = k as f32;
            fill_rrect(frame, x - k, y - k + 4.0, w + 2.0 * k, h + 2.0 * k, radius + k, 0x0000_0000, 0.014);
        }
        fill_rrect(frame, x - 1.0, y - 1.0, w + 2.0, h + 2.0, radius + 1.0, BORDER, 1.0);
        fill_rrect(frame, x, y, w, h, radius, 0x00ff_ffff, 1.0);
        let clip = (x as i32, y as i32, (x + w) as i32, (y + h) as i32);
        for (i, row) in rows.iter().enumerate() {
            let entry = row.entry;
            if entry.action.is_none() {
                let ly = (row.top + row.height / 2.0).floor() as usize;
                fill_rect(frame, (x + 12.0) as usize, ly, (w - 24.0) as usize, 1, 0x00e4_e7eb);
                continue;
            }
            if self.menu_hover == Some(i) {
                fill_rrect(frame, x + 6.0, row.top, w - 12.0, row.height, 6.0, BUTTON_HOVER, 1.0);
            }
            let cy = row.top + row.height / 2.0;
            let size = 13.5;
            let text_y = cy - size * 0.66;
            let color = if entry.enabled { TEXT } else { ICON_DISABLED };
            paint::draw_text_clip(frame, entry.label, x + 18.0, text_y, size, color, font, clip, false);
            if !entry.shortcut.is_empty() {
                let small = 12.0;
                let sw = paint::measure_text(entry.shortcut, small, font);
                let shortcut_color = if entry.enabled { TEXT_MUTED } else { ICON_DISABLED };
                paint::draw_text_clip(frame, entry.shortcut, x + w - 18.0 - sw, cy - small * 0.66, small, shortcut_color, font, clip, false);
            }
        }
    }

    /// Scroll the address text horizontally so the caret stays visible.
    fn update_address_scroll(&mut self) {
        let (fx, _, fw, _) = self.address_rect();
        let visible_w = fw - ADDRESS_TEXT_INSET - 14.0;
        let font = self.font.clone();
        let field = &mut self.tabs[self.active].address;
        let caret_px = paint::measure_text(&field.text[..field.cursor], ADDRESS_FONT, &font);
        let text_w = paint::measure_text(&field.text, ADDRESS_FONT, &font);
        if caret_px - field.scroll > visible_w - 4.0 {
            field.scroll = caret_px - visible_w + 4.0;
        }
        if caret_px - field.scroll < 0.0 {
            field.scroll = caret_px;
        }
        field.scroll = field.scroll.min((text_w - visible_w + 4.0).max(0.0)).max(0.0);
        let _ = fx;
    }

    fn render_content(&mut self, frame: &mut Frame) {
        let viewport_h = self.viewport_h() as usize;
        let width = self.width;
        let font = self.font.clone();
        let tab = &mut self.tabs[self.active];
        let canvas = tab.page.as_ref().map_or(0x00ff_ffff, canvas_background);
        let mut viewport = Frame::new(width, viewport_h, canvas);
        clamp_scroll(tab, viewport_h as f32);
        if let Some(page) = tab.page.as_ref() {
            paint::paint_with_images(&page.layout, &mut viewport, tab.scroll_y, &font, &page.images);
            match tab.focus {
                Some(FocusTarget::Control(id)) => {
                    if let Some(target) = find_layout_node(&page.layout, id) {
                        draw_focus_ring(&mut viewport, target.rect, tab.scroll_y);
                        if focused_text_control_page(page, id) {
                            draw_text_caret(&mut viewport, page, target, tab.scroll_y, &font);
                        }
                    }
                }
                Some(FocusTarget::Link(id) | FocusTarget::Element(id)) => {
                    if let Some(target) = find_layout_node(&page.layout, id) {
                        draw_focus_ring(&mut viewport, target.rect, tab.scroll_y);
                    }
                }
                _ => {}
            }
        }
        let start = CHROME_H * width;
        let count = viewport.pixels.len().min(frame.pixels.len().saturating_sub(start));
        frame.pixels[start..start + count].copy_from_slice(&viewport.pixels[..count]);

        if let Some((track_top, track_h, x, thumb_h)) = self.scrollbar_geometry() {
            let tab = &self.tabs[self.active];
            let doc_h = tab.page.as_ref().map_or(1.0, |p| p.layout.rect.height);
            let max_scroll = (doc_h - self.viewport_h()).max(1.0);
            let thumb_top = track_top + (track_h - thumb_h) * (tab.scroll_y / max_scroll);
            let active = self.scroll_drag.is_some() || self.hover_chrome == Some(ChromeHit::Scrollbar);
            let (thumb_w, color, alpha) = if active {
                (8.0, 0x0060_6870, 0.75)
            } else {
                (6.0, 0x0060_6870, 0.45)
            };
            fill_rrect(
                frame,
                x + (SCROLLBAR_W - thumb_w) / 2.0,
                thumb_top,
                thumb_w,
                thumb_h,
                thumb_w / 2.0,
                color,
                alpha,
            );
        }
    }

    fn render_tab_strip(&self, frame: &mut Frame, time: f32) {
        let width = self.width;
        fill_rect(frame, 0, 0, width, TAB_H, TABSTRIP_BG);
        let geometry = self.tab_geometry();
        let font = &self.font;
        for (i, &(x, w)) in geometry.tabs.iter().enumerate() {
            let tab = &self.tabs[i];
            let active = i == self.active;
            let hovered = matches!(self.hover_chrome, Some(ChromeHit::Tab(h) | ChromeHit::TabClose(h)) if h == i);
            if active {
                fill_rrect_top(frame, x, 6.0, w, (TAB_H - 6) as f32 + 1.0, 9.0, TAB_ACTIVE_BG);
            } else if hovered {
                fill_rrect(frame, x + 2.0, 8.0, w - 4.0, (TAB_H - 13) as f32, 8.0, TAB_HOVER_BG, 1.0);
            } else {
                let next_active = i + 1 == self.active;
                let next_hovered = matches!(self.hover_chrome, Some(ChromeHit::Tab(h) | ChromeHit::TabClose(h)) if h == i + 1);
                if i + 1 < self.tabs.len() && !next_active && !next_hovered {
                    fill_rect(frame, (x + w) as usize - 1, 14, 1, 16, TAB_SEPARATOR);
                }
            }
            let cy = 6.0 + (TAB_H - 6) as f32 / 2.0;
            let compact = w < 60.0;
            let icon_x = if compact { x + w / 2.0 } else { x + 18.0 };
            if tab.loading.is_some() {
                draw_spinner(frame, icon_x, cy, 6.5, time);
            } else {
                draw_site_badge(frame, icon_x, cy, tab, font);
            }
            if !compact {
                let title = tab.title();
                let text_left = x + 32.0;
                let text_right = x + w - 32.0;
                let clip = (text_left as i32, 0, text_right as i32, TAB_H as i32);
                let color = if active { TEXT } else { 0x0045_4c54 };
                paint::draw_text_clip(frame, &title, text_left, cy - 9.0, 12.5, color, font, clip, false);
                // Fade the title out under the close button.
                let fade_bg = if active {
                    TAB_ACTIVE_BG
                } else if hovered {
                    TAB_HOVER_BG
                } else {
                    TABSTRIP_BG
                };
                if paint::measure_text(&title, 12.5, font) > text_right - text_left {
                    for k in 0..14 {
                        let px = text_right - 14.0 + k as f32;
                        let alpha = k as f32 / 14.0;
                        for y in (cy as usize - 9)..(cy as usize + 9) {
                            blend_px(frame, px as i32, y as i32, fade_bg, alpha);
                        }
                    }
                }
                let close_x = x + w - 20.0;
                if self.hover_chrome == Some(ChromeHit::TabClose(i)) {
                    fill_circle(frame, close_x, cy, 9.0, 0x00d2_d6db, 1.0);
                }
                if active || hovered {
                    draw_cross(frame, close_x, cy, 3.6, 1.4, ICON);
                }
            }
        }
        let nx = geometry.new_tab_x + NEW_TAB_W / 2.0;
        let ny = 6.0 + (TAB_H - 6) as f32 / 2.0;
        if self.hover_chrome == Some(ChromeHit::NewTab) {
            fill_circle(frame, nx, ny, 14.0, 0x00cf_d4da, 1.0);
        }
        draw_line(frame, nx - 6.0, ny, nx + 6.0, ny, 1.6, ICON);
        draw_line(frame, nx, ny - 6.0, nx, ny + 6.0, 1.6, ICON);
    }

    fn render_toolbar(&self, frame: &mut Frame, time: f32) {
        let width = self.width;
        let font = &self.font;
        let tab = &self.tabs[self.active];
        fill_rect(frame, 0, TAB_H, width, TOOLBAR_H, TOOLBAR_BG);
        fill_rect(frame, 0, CHROME_H - 1, width, 1, BORDER);
        let cy = (TAB_H + TOOLBAR_H / 2) as f32;
        let buttons = [
            (ChromeHit::Back, tab.can_go_back()),
            (ChromeHit::Forward, tab.can_go_forward()),
            (ChromeHit::Reload, true),
            (ChromeHit::Home, true),
        ];
        for (i, (hit, enabled)) in buttons.into_iter().enumerate() {
            let cx = 26.0 + i as f32 * 38.0;
            if enabled && self.hover_chrome == Some(hit) {
                fill_circle(frame, cx, cy, 17.0, BUTTON_HOVER, 1.0);
            }
            let color = if enabled { ICON } else { ICON_DISABLED };
            match hit {
                ChromeHit::Back => draw_arrow(frame, cx, cy, -1.0, color),
                ChromeHit::Forward => draw_arrow(frame, cx, cy, 1.0, color),
                ChromeHit::Reload if tab.loading.is_some() => draw_cross(frame, cx, cy, 5.5, 1.8, color),
                ChromeHit::Reload => draw_reload(frame, cx, cy, color),
                ChromeHit::Home => draw_home(frame, cx, cy, color),
                _ => {}
            }
        }

        // The "⋮" menu button.
        let (mcx, mcy) = self.menu_button_center();
        if self.menu_open {
            fill_circle(frame, mcx, mcy, MENU_BUTTON_R, 0x00e1_e4e8, 1.0);
        } else if self.hover_chrome == Some(ChromeHit::Menu) {
            fill_circle(frame, mcx, mcy, MENU_BUTTON_R, BUTTON_HOVER, 1.0);
        }
        for dy in [-6.0, 0.0, 6.0] {
            fill_circle(frame, mcx, mcy + dy, 1.9, ICON, 1.0);
        }

        // Address field.
        let (fx, fy, fw, fh) = self.address_rect();
        let focused = tab.address_focused();
        let hovered = self.hover_chrome == Some(ChromeHit::Address);
        if focused {
            fill_rrect(frame, fx - 1.0, fy - 1.0, fw + 2.0, fh + 2.0, fh / 2.0 + 1.0, FOCUS_BLUE, 1.0);
            fill_rrect(frame, fx + 1.0, fy + 1.0, fw - 2.0, fh - 2.0, fh / 2.0 - 1.0, 0x00ff_ffff, 1.0);
        } else {
            fill_rrect(frame, fx, fy, fw, fh, fh / 2.0, if hovered { FIELD_HOVER_BG } else { FIELD_BG }, 1.0);
        }
        let icon_cx = fx + 20.0;
        let icon_cy = fy + fh / 2.0;
        let shown_url = tab.display_address();
        if focused || shown_url.is_empty() {
            draw_search_icon(frame, icon_cx, icon_cy, TEXT_MUTED);
        } else if shown_url.starts_with("https://") {
            draw_lock(frame, icon_cx, icon_cy, TEXT_MUTED);
        } else {
            draw_info(frame, icon_cx, icon_cy, TEXT_MUTED, font);
        }
        let text_x = fx + ADDRESS_TEXT_INSET;
        let text_right = fx + fw - 14.0;
        let text_y = icon_cy - ADDRESS_FONT * 0.66;
        let clip = (text_x as i32 - 1, fy as i32, text_right as i32, (fy + fh) as i32);
        if focused {
            let field = &tab.address;
            let caret_px = paint::measure_text(&field.text[..field.cursor], ADDRESS_FONT, font);
            let ox = text_x - field.scroll;
            if let Some((a, b)) = field.selection() {
                let sa = paint::measure_text(&field.text[..a], ADDRESS_FONT, font);
                let sb = paint::measure_text(&field.text[..b], ADDRESS_FONT, font);
                let left = (ox + sa).max(text_x);
                let right = (ox + sb).min(text_right);
                if right > left {
                    fill_rect(frame, left as usize, (icon_cy - 10.0) as usize, (right - left) as usize, 20, SELECTION);
                }
            }
            if field.text.is_empty() {
                paint::draw_text_clip(frame, "Search DuckDuckGo or type a URL", text_x, text_y, ADDRESS_FONT, 0x0089_9098, font, clip, false);
            } else {
                paint::draw_text_clip(frame, &field.text, ox, text_y, ADDRESS_FONT, TEXT, font, clip, false);
            }
            if field.selection().is_none() {
                let cx = (ox + caret_px).round();
                if cx >= text_x - 1.0 && cx <= text_right {
                    fill_rect(frame, cx as usize, (icon_cy - 10.0) as usize, 1, 20, TEXT);
                }
            }
        } else if shown_url.is_empty() {
            paint::draw_text_clip(frame, "Search DuckDuckGo or type a URL", text_x, text_y, ADDRESS_FONT, 0x0089_9098, font, clip, false);
        } else {
            let (host_start, host_end) = host_span(&shown_url);
            let (prefix, host, rest) = (
                &shown_url[..host_start],
                &shown_url[host_start..host_end],
                &shown_url[host_end..],
            );
            let (prefix, rest) = if prefix == "https://" {
                ("", if rest == "/" { "" } else { rest })
            } else {
                (prefix, rest)
            };
            let mut x = text_x;
            paint::draw_text_clip(frame, prefix, x, text_y, ADDRESS_FONT, TEXT_MUTED, font, clip, false);
            x += paint::measure_text(prefix, ADDRESS_FONT, font);
            paint::draw_text_clip(frame, host, x, text_y, ADDRESS_FONT, TEXT, font, clip, false);
            x += paint::measure_text(host, ADDRESS_FONT, font);
            paint::draw_text_clip(frame, rest, x, text_y, ADDRESS_FONT, TEXT_MUTED, font, clip, false);
        }

        // Loading progress bar along the bottom edge of the toolbar.
        if let Some(loading) = &tab.loading {
            let t = loading.started.elapsed().as_secs_f32();
            let progress = 0.12 + 0.83 * (1.0 - (-t / 2.2).exp());
            let bar_w = (width as f32 * progress) as usize;
            fill_rect(frame, 0, CHROME_H - 2, bar_w, 2, EMBER);
            // A soft highlight that sweeps along the bar.
            let sweep = ((time * 0.9).fract() * bar_w as f32) as i32;
            for k in 0..60 {
                let alpha = 0.5 * (1.0 - (k as f32 - 30.0).abs() / 30.0);
                for y in (CHROME_H - 2)..CHROME_H {
                    let px = sweep - 30 + k;
                    if px >= 0 && (px as usize) < bar_w {
                        blend_px(frame, px, y as i32, 0x00ff_c08a, alpha);
                    }
                }
            }
        }
    }

    fn render_status_bubble(&self, frame: &mut Frame) {
        let tab = &self.tabs[self.active];
        let text = if let Some(link) = &self.hover_link {
            link.clone()
        } else if let Some(loading) = &tab.loading {
            let host = pretty_host(&loading.request.display_url());
            format!("Loading {host}…")
        } else {
            return;
        };
        let font = &self.font;
        let size = 12.0;
        let max_w = (self.width as f32 * 0.6).max(120.0);
        let text_w = paint::measure_text(&text, size, font).min(max_w);
        let h = 24.0;
        let x = 0.0;
        let y = self.height as f32 - h;
        fill_rrect_corners(frame, x, y, text_w + 20.0, h, [0.0, 6.0, 0.0, 0.0], 0x00f3_f4f6);
        // Hairline border on top and right.
        fill_rect(frame, 0, y as usize, (text_w + 14.0) as usize, 1, BORDER);
        fill_rect(frame, (text_w + 19.0) as usize, (y + 6.0) as usize, 1, (h - 6.0) as usize, BORDER);
        let clip = (0, y as i32, (10.0 + text_w) as i32, self.height as i32);
        paint::draw_text_clip(frame, &text, 10.0, y + 4.0, size, 0x0039_4048, font, clip, false);
    }
}

const ADDRESS_FONT: f32 = 14.5;
const ADDRESS_TEXT_INSET: f32 = 38.0;

struct TabGeometry {
    tabs: Vec<(f32, f32)>,
    new_tab_x: f32,
}

fn alt_or_ctrl_enter(input: &InputFrame) -> bool {
    input.ctrl
}

// ---------------------------------------------------------------------------
// Helpers: pages, URLs, and focus
// ---------------------------------------------------------------------------

fn clamp_scroll(tab: &mut Tab, viewport_h: f32) {
    let doc_h = tab.page.as_ref().map_or(0.0, |p| p.layout.rect.height);
    let max_scroll = (doc_h - viewport_h).max(0.0);
    tab.scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
}

/// CSS propagates the root (or, failing that, the body) background to the
/// whole canvas, so pages coloured on `html`/`body` fill the viewport.
fn canvas_background(page: &Page) -> u32 {
    let opaque = |color: u32| {
        let alpha = (color >> 24).checked_sub(1).unwrap_or(255);
        (alpha >= 200).then_some(color & 0x00ff_ffff)
    };
    let doc = &page.document;
    for tag in ["html", "body"] {
        if let Some(&id) = doc.elements_by_tag(tag).first() {
            if let Some(color) = find_layout_node(&page.layout, id)
                .and_then(|node| node.style.background)
                .and_then(opaque)
            {
                return color;
            }
        }
    }
    0x00ff_ffff
}

fn focused_text_control(tab: &Tab, id: NodeId) -> bool {
    tab.page
        .as_ref()
        .is_some_and(|page| focused_text_control_page(page, id))
}

fn focused_text_control_page(page: &Page, id: NodeId) -> bool {
    find_control_in(&page.layout, id).is_some_and(|control| {
        matches!(
            control.control,
            Some(ControlKind::TextInput { disabled: false } | ControlKind::Textarea { disabled: false })
        )
    })
}

fn focused_rect(tab: &Tab) -> Option<Rect> {
    let page = tab.page.as_ref()?;
    match tab.focus? {
        FocusTarget::Control(id) | FocusTarget::Link(id) | FocusTarget::Element(id) => {
            find_layout_node(&page.layout, id).map(|node| node.rect)
        }
        FocusTarget::Address => None,
    }
}

fn scroll_into_view(tab: &mut Tab, rect: Rect, viewport_h: f32) {
    if rect.y < tab.scroll_y + 8.0 {
        tab.scroll_y = (rect.y - 24.0).max(0.0);
    } else if rect.y + rect.height > tab.scroll_y + viewport_h - 8.0 {
        tab.scroll_y = rect.y + rect.height - viewport_h + 24.0;
    }
    clamp_scroll(tab, viewport_h);
}

fn link_url(tab: &Tab, link: NodeId) -> Option<String> {
    let page = tab.page.as_ref()?;
    let href = page.document.attr(link, "href")?;
    resolve_link_target(&page.base_url, href).map(|url| url.to_string())
}

/// Turn whatever the user typed into the address bar into a request.
fn interpret_address(input: &str) -> NavRequest {
    let text = input.trim();
    let lower = text.to_ascii_lowercase();
    if lower == "about:blank" || lower.starts_with("kiln://") {
        return NavRequest::Url(lower);
    }
    if lower.starts_with("view-source:") {
        let target = text["view-source:".len()..].trim();
        if !target.is_empty() {
            return NavRequest::Url(format!("view-source:{}", normalize_input(target)));
        }
    }
    if looks_like_url(text) {
        return NavRequest::Url(normalize_input(text));
    }
    search_request(text)
}

fn looks_like_url(text: &str) -> bool {
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("://") || lower.starts_with("file:") || lower.starts_with("about:") {
        return true;
    }
    if lower.starts_with("localhost") || lower.starts_with("127.0.0.1") || lower.starts_with("[::1]") {
        return true;
    }
    let host = lower
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit_once('@')
        .map_or(lower.split(['/', '?', '#']).next().unwrap_or(""), |(_, h)| h);
    let host = host.split(':').next().unwrap_or("");
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    let Some((name, tld)) = host.rsplit_once('.') else {
        return false;
    };
    !name.is_empty()
        && tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
        && host
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '.')
}

fn search_request(query: &str) -> NavRequest {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("q", query)
        .append_pair("b", "")
        .finish();
    NavRequest::Form {
        submission: forms::FormSubmission {
            method: forms::FormMethod::Post,
            target: Url::parse(SEARCH_ENDPOINT).expect("valid search endpoint"),
            body,
        },
        source: "https://html.duckduckgo.com/".into(),
    }
}

/// DuckDuckGo's HTML endpoint answers GET searches with a bot challenge but
/// serves results for the same query sent as its own form POST, so send
/// `html.duckduckgo.com/html/?q=…` style URLs the way its form would.
fn rewrite_request(request: NavRequest) -> NavRequest {
    if let NavRequest::Url(url) = &request {
        if is_duckduckgo_html_endpoint(url) {
            if let Ok(parsed) = Url::parse(url) {
                if parsed.query_pairs().any(|(k, v)| k == "q" && !v.trim().is_empty()) {
                    let mut target = parsed.clone();
                    target.set_query(None);
                    target.set_fragment(None);
                    return NavRequest::Form {
                        submission: forms::FormSubmission {
                            method: forms::FormMethod::Post,
                            target,
                            body: parsed.query().unwrap_or("").to_string(),
                        },
                        source: "https://html.duckduckgo.com/".into(),
                    };
                }
            }
        }
    }
    request
}

fn internal_page(html: &str, url: &str, width: f32, font: &Font) -> Result<Page, String> {
    load_page_from_resource(
        LoadedResource {
            bytes: html.as_bytes().to_vec(),
            content_type: Some("text/html; charset=utf-8".into()),
            status: 200,
            final_url: url.to_string(),
            redirect_count: 0,
        },
        width,
        font,
    )
}

fn new_tab_html() -> String {
    r#"<!doctype html>
<html><head><title>New Tab</title>
<style>
  body { margin: 0; background: #f6f7f9; font-family: sans-serif; color: #1f2328; }
  .wrap { padding-top: 120px; text-align: center; }
  .mark { font-size: 56px; font-weight: 700; letter-spacing: -2px; color: #e8590c; margin: 0; }
  .tag { color: #6b727b; font-size: 15px; margin: 6px 0 36px; }
  .hint { color: #59616a; font-size: 14px; margin: 0 0 28px; }
  .tiles { display: flex; justify-content: center; gap: 14px; flex-wrap: wrap; padding: 0 24px; }
  .tile { display: block; width: 132px; padding: 18px 10px; background: #ffffff; border: 1px solid #e1e4e8;
          border-radius: 12px; color: #1f2328; text-decoration: none; font-size: 13px; }
  .tile b { display: block; width: 40px; height: 40px; line-height: 40px; margin: 0 auto 10px; border-radius: 20px;
            color: #ffffff; font-size: 18px; }
  .keys { margin-top: 56px; color: #8a9098; font-size: 12px; line-height: 22px; }
  kbd { background: #ffffff; border: 1px solid #d5d9de; border-radius: 4px; padding: 1px 6px; color: #444b53; font-size: 11px; }
</style></head>
<body><div class="wrap">
  <p class="mark">kiln</p>
  <p class="tag">A browser with a hand-built rendering engine</p>
  <p class="hint">Type in the address bar above to search DuckDuckGo or open a site.</p>
  <div class="tiles">
    <a class="tile" href="https://html.duckduckgo.com/html/"><b style="background:#de5833">D</b>DuckDuckGo</a>
    <a class="tile" href="https://en.wikipedia.org/wiki/Main_Page"><b style="background:#3a3f45">W</b>Wikipedia</a>
    <a class="tile" href="https://lite.cnn.com/"><b style="background:#cc0000">C</b>CNN Lite</a>
    <a class="tile" href="https://news.ycombinator.com/"><b style="background:#ff6600">Y</b>Hacker News</a>
    <a class="tile" href="https://text.npr.org/"><b style="background:#2a5db0">N</b>NPR Text</a>
  </div>
  <div class="keys">
    <kbd>Ctrl</kbd> <kbd>T</kbd> new tab &nbsp; · &nbsp; <kbd>Ctrl</kbd> <kbd>W</kbd> close tab &nbsp; · &nbsp;
    <kbd>Ctrl</kbd> <kbd>L</kbd> address bar &nbsp; · &nbsp; <kbd>Alt</kbd> <kbd>←</kbd> back &nbsp; · &nbsp;
    <kbd>Ctrl</kbd> <kbd>Tab</kbd> next tab<br>
    Middle-click or <kbd>Ctrl</kbd>-click a link to open it in a new tab
  </div>
</div></body></html>"#
        .to_string()
}

// ---------------------------------------------------------------------------
// The browser's own pages
// ---------------------------------------------------------------------------

const INTERNAL_PAGE_STYLE: &str = r#"
  body { margin: 0; background: #f6f7f9; font-family: sans-serif; color: #1f2328; }
  .wrap { max-width: 720px; margin: 0 auto; padding: 44px 28px 60px; }
  h1 { font-size: 26px; font-weight: 600; margin: 0 0 22px; }
  h2 { font-size: 13px; font-weight: 600; color: #6b727b; text-transform: uppercase; letter-spacing: 1px; margin: 28px 0 10px 4px; }
  .card { background: #ffffff; border: 1px solid #e1e4e8; border-radius: 12px; }
  .row { display: flex; align-items: center; justify-content: space-between; gap: 18px; padding: 16px 20px; border-top: 1px solid #eef0f2; }
  .row.first { border-top: none; }
  .label { font-size: 15px; margin: 0 0 3px; }
  .desc { font-size: 13px; color: #6b727b; margin: 0; line-height: 19px; }
  .switch { display: block; flex: none; width: 42px; height: 24px; border-radius: 12px; background: #c4c9cf; }
  .switch.on { background: #2f6fde; }
  .switch span { display: block; width: 18px; height: 18px; margin: 3px; border-radius: 9px; background: #ffffff; }
  .switch.on span { margin-left: 21px; }
  .button { display: block; flex: none; padding: 7px 16px; border: 1px solid #d0d5db; border-radius: 16px; color: #2f6fde;
            background: #ffffff; text-decoration: none; font-size: 13px; }
  .muted { color: #6b727b; font-size: 14px; }
  .entry { display: block; padding: 10px 20px; border-top: 1px solid #eef0f2; text-decoration: none; color: #1f2328; }
  .entry.first { border-top: none; }
  .entry b { display: block; font-weight: 400; font-size: 14px; margin-bottom: 2px; }
  .entry i { display: block; font-style: normal; font-size: 12px; color: #6b727b; }
"#;

fn switch_row(first: bool, label: &str, desc: &str, key: &str, on: bool) -> String {
    format!(
        r#"<div class="row{first}"><div><p class="label">{label}</p><p class="desc">{desc}</p></div><a class="switch{on}" href="kiln://settings?{key}={next}"><span></span></a></div>"#,
        first = if first { " first" } else { "" },
        on = if on { " on" } else { "" },
        next = if on { "off" } else { "on" },
    )
}

fn settings_html(closed_tabs: usize, history_len: usize) -> String {
    let images = switch_row(
        true,
        "Load images",
        "Download pictures on web pages. Turning this off makes pages load faster.",
        "images",
        images_enabled(),
    );
    let scripts = switch_row(
        false,
        "Run JavaScript",
        "Let pages run scripts. Some sites need it; others load faster and cleaner without.",
        "javascript",
        scripts_enabled(),
    );
    let remembered = history_len + closed_tabs;
    format!(
        r#"<!doctype html><html><head><title>Settings</title><style>{INTERNAL_PAGE_STYLE}</style></head>
<body><div class="wrap">
<h1>Settings</h1>
<h2>Content</h2>
<div class="card">{images}{scripts}</div>
<p class="muted" style="margin: 10px 4px 0">Changes apply to pages you open or reload from now on.</p>
<h2>Privacy</h2>
<div class="card">
<div class="row first"><div><p class="label">Clear browsing history</p><p class="desc">{remembered} page(s) remembered this session.</p></div><a class="button" href="kiln://settings?clear=history">Clear</a></div>
<div class="row"><div><p class="label">Clear cookies</p><p class="desc">Sign out of sites and forget their stored preferences.</p></div><a class="button" href="kiln://settings?clear=cookies">Clear</a></div>
</div>
<h2>Search</h2>
<div class="card"><div class="row first"><div><p class="label">Search engine</p><p class="desc">Searches from the address bar use DuckDuckGo (HTML edition).</p></div></div></div>
</div></body></html>"#
    )
}

fn history_html(history: &[(String, String)]) -> String {
    let mut entries = String::new();
    let mut seen = std::collections::HashSet::new();
    for (url, title) in history.iter().rev() {
        if !seen.insert(url.as_str()) {
            continue;
        }
        entries.push_str(&format!(
            r#"<a class="entry{first}" href="{href}"><b>{title}</b><i>{host}</i></a>"#,
            first = if seen.len() == 1 { " first" } else { "" },
            href = escape_html(url),
            title = escape_html(title),
            host = escape_html(&pretty_host(url)),
        ));
    }
    let body = if entries.is_empty() {
        r#"<p class="muted">Pages you visit will show up here.</p>"#.to_string()
    } else {
        format!(r#"<div class="card">{entries}</div>"#)
    };
    format!(
        r#"<!doctype html><html><head><title>History</title><style>{INTERNAL_PAGE_STYLE}</style></head>
<body><div class="wrap"><h1>History</h1>{body}</div></body></html>"#
    )
}

fn about_html() -> String {
    format!(
        r#"<!doctype html><html><head><title>About Kiln</title><style>{INTERNAL_PAGE_STYLE}
  .mark {{ font-size: 44px; font-weight: 700; letter-spacing: -2px; color: #e8590c; margin: 0; }}
</style></head>
<body><div class="wrap">
<p class="mark">kiln</p>
<p class="muted">Version {version}</p>
<div class="card" style="margin-top: 24px">
<div class="row first"><div><p class="label">A browser with a hand-built engine</p><p class="desc">Kiln parses HTML, runs the CSS cascade, lays out pages and paints them with its own code, written in Rust. JavaScript runs on QuickJS.</p></div></div>
<div class="row"><div><p class="label">Source code</p><p class="desc">github.com/MagicDippyEgg/kiln-browser</p></div><a class="button" href="https://github.com/MagicDippyEgg/kiln-browser">Open</a></div>
</div>
</div></body></html>"#,
        version = env!("CARGO_PKG_VERSION"),
    )
}

/// Fetch a page and show its markup as text.
fn load_view_source(address: &str, width: f32, font: &Font) -> Result<Page, String> {
    let target = address.trim_start_matches("view-source:");
    let resource = fetch_resource(target, FETCH_LIMIT)?;
    let text = encoding::decode_html(&resource.bytes, resource.content_type.as_deref());
    let html = format!(
        r#"<!doctype html><html><head><title>view-source:{title}</title>
<style>body {{ margin: 0; background: #ffffff; }}
pre {{ margin: 0; padding: 12px 16px; font-family: monospace; font-size: 13px; line-height: 19px; color: #1f2328; white-space: pre-wrap; overflow-wrap: anywhere; }}</style>
</head><body><pre>{source}</pre></body></html>"#,
        title = escape_html(target),
        source = escape_html(&text),
    );
    internal_page(&html, address, width, font)
}

// ---------------------------------------------------------------------------
// Settings persistence
// ---------------------------------------------------------------------------

fn settings_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config")))?;
    Some(base.join("kiln-browser").join("settings.conf"))
}

fn load_settings() {
    let Some(text) = settings_path().and_then(|path| std::fs::read_to_string(path).ok()) else { return };
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            let on = value.trim() == "on";
            match key.trim() {
                "images" => set_images_enabled(on),
                "javascript" => set_scripts_enabled(on),
                _ => {}
            }
        }
    }
}

fn save_settings() {
    let Some(path) = settings_path() else { return };
    let flag = |on: bool| if on { "on" } else { "off" };
    let text = format!("images={}\njavascript={}\n", flag(images_enabled()), flag(scripts_enabled()));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, text);
}

fn error_page_html(target: &str, error: &str) -> String {
    let host = pretty_host(target);
    format!(
        r#"<!doctype html>
<html><head><title>Can’t reach this page</title>
<style>
  body {{ margin: 0; background: #ffffff; font-family: sans-serif; color: #1f2328; }}
  .wrap {{ max-width: 560px; margin: 0 auto; padding: 110px 32px 0; }}
  .icon {{ width: 48px; height: 48px; line-height: 48px; border-radius: 24px; background: #fde8dc; color: #e8590c;
           text-align: center; font-size: 26px; font-weight: 700; margin-bottom: 24px; }}
  h1 {{ font-size: 24px; font-weight: 600; margin: 0 0 12px; }}
  p {{ color: #4f565e; font-size: 15px; line-height: 23px; margin: 0 0 12px; }}
  .detail {{ color: #7a8189; font-size: 13px; background: #f5f6f8; border-radius: 8px; padding: 10px 12px; margin-top: 18px; }}
  a.button {{ display: inline-block; margin-top: 22px; background: #2f6fde; color: #ffffff; text-decoration: none;
             padding: 9px 20px; border-radius: 18px; font-size: 14px; }}
</style></head>
<body><div class="wrap">
  <div class="icon">!</div>
  <h1>Can’t reach {host}</h1>
  <p>Kiln couldn’t load this page. Check the address and your connection, then try again.</p>
  <div class="detail">{detail}</div>
  <a class="button" href="{href}">Try again</a>
</div></body></html>"#,
        host = escape_html(&host),
        detail = escape_html(error),
        href = escape_html(target),
    )
}

fn pretty_host(url: &str) -> String {
    match Url::parse(url) {
        Ok(parsed) if parsed.host_str().is_some() => {
            let host = parsed.host_str().unwrap_or_default();
            host.strip_prefix("www.").unwrap_or(host).to_string()
        }
        Ok(parsed) if parsed.scheme() == "file" => parsed
            .path_segments()
            .and_then(|mut segments| segments.next_back().map(str::to_string))
            .unwrap_or_else(|| url.to_string()),
        _ => url.to_string(),
    }
}

/// Byte span of the host inside a URL string, for emphasis in the address bar.
fn host_span(url: &str) -> (usize, usize) {
    let Some(scheme_end) = url.find("://") else {
        return (0, url.len());
    };
    let start = scheme_end + 3;
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |offset| start + offset);
    (start, end)
}

// ---------------------------------------------------------------------------
// Drawing primitives (antialiased, for chrome only)
// ---------------------------------------------------------------------------

fn blend_px(frame: &mut Frame, x: i32, y: i32, color: u32, alpha: f32) {
    if x < 0 || y < 0 || x as usize >= frame.width || y as usize >= frame.height || alpha <= 0.0 {
        return;
    }
    let i = y as usize * frame.width + x as usize;
    let a = alpha.min(1.0);
    let dst = frame.pixels[i];
    let mix = |shift: u32| {
        let d = ((dst >> shift) & 0xff) as f32;
        let s = ((color >> shift) & 0xff) as f32;
        ((d + (s - d) * a).round() as u32) << shift
    };
    frame.pixels[i] = mix(16) | mix(8) | mix(0);
}

fn sd_round_box(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = px.abs() - hw + r;
    let qy = py.abs() - hh + r;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

/// Rounded rectangle with per-corner radii: [top-left, top-right, bottom-right, bottom-left].
fn fill_rrect_corners(frame: &mut Frame, x: f32, y: f32, w: f32, h: f32, radii: [f32; 4], color: u32) {
    let cx = x + w / 2.0;
    let cy = y + h / 2.0;
    let x0 = x.floor().max(0.0) as i32;
    let y0 = y.floor().max(0.0) as i32;
    let x1 = (x + w).ceil().min(frame.width as f32) as i32;
    let y1 = (y + h).ceil().min(frame.height as f32) as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let dy = py as f32 + 0.5 - cy;
            let r = match (dx < 0.0, dy < 0.0) {
                (true, true) => radii[0],
                (false, true) => radii[1],
                (false, false) => radii[2],
                (true, false) => radii[3],
            }
            .min(w / 2.0)
            .min(h / 2.0);
            let d = sd_round_box(dx, dy, w / 2.0, h / 2.0, r);
            let alpha = (0.5 - d).clamp(0.0, 1.0);
            blend_px(frame, px, py, color, alpha);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rrect(frame: &mut Frame, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32, alpha: f32) {
    if alpha >= 1.0 {
        fill_rrect_corners(frame, x, y, w, h, [r; 4], color);
        return;
    }
    let cx = x + w / 2.0;
    let cy = y + h / 2.0;
    let r = r.min(w / 2.0).min(h / 2.0);
    for py in (y.floor().max(0.0) as i32)..((y + h).ceil().min(frame.height as f32) as i32) {
        for px in (x.floor().max(0.0) as i32)..((x + w).ceil().min(frame.width as f32) as i32) {
            let d = sd_round_box(px as f32 + 0.5 - cx, py as f32 + 0.5 - cy, w / 2.0, h / 2.0, r);
            blend_px(frame, px, py, color, (0.5 - d).clamp(0.0, 1.0) * alpha);
        }
    }
}

/// Tab shape: rounded top corners plus small outward "feet" at the bottom.
fn fill_rrect_top(frame: &mut Frame, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
    fill_rrect_corners(frame, x, y, w, h, [r, r, 0.0, 0.0], color);
    let foot = 6.0;
    let base = y + h;
    for (corner_x, dir) in [(x, -1.0f32), (x + w, 1.0f32)] {
        let x0 = if dir < 0.0 { corner_x - foot } else { corner_x };
        for py in ((base - foot).floor() as i32)..(base.ceil() as i32) {
            for px in (x0.floor() as i32)..((x0 + foot).ceil() as i32) {
                // Inverse quarter circle centred at the outer top of the foot.
                let ccx = corner_x + dir * foot;
                let ccy = base - foot;
                let d = ((px as f32 + 0.5 - ccx).powi(2) + (py as f32 + 0.5 - ccy).powi(2)).sqrt();
                let alpha = (d - foot + 0.5).clamp(0.0, 1.0);
                blend_px(frame, px, py, color, alpha);
            }
        }
    }
}

fn fill_circle(frame: &mut Frame, cx: f32, cy: f32, r: f32, color: u32, alpha: f32) {
    for py in ((cy - r).floor() as i32)..((cy + r).ceil() as i32 + 1) {
        for px in ((cx - r).floor() as i32)..((cx + r).ceil() as i32 + 1) {
            let d = ((px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt() - r;
            blend_px(frame, px, py, color, (0.5 - d).clamp(0.0, 1.0) * alpha);
        }
    }
}

fn draw_line(frame: &mut Frame, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: u32) {
    let pad = width + 1.0;
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len2 = (dx * dx + dy * dy).max(1e-6);
    for py in ((y0.min(y1) - pad).floor() as i32)..((y0.max(y1) + pad).ceil() as i32) {
        for px in ((x0.min(x1) - pad).floor() as i32)..((x0.max(x1) + pad).ceil() as i32) {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let t = (((fx - x0) * dx + (fy - y0) * dy) / len2).clamp(0.0, 1.0);
            let (nx, ny) = (x0 + t * dx, y0 + t * dy);
            let d = ((fx - nx).powi(2) + (fy - ny).powi(2)).sqrt() - width / 2.0;
            blend_px(frame, px, py, color, (0.5 - d).clamp(0.0, 1.0));
        }
    }
}

/// Arc from angle `a0` sweeping `sweep` radians (clockwise in screen space).
#[allow(clippy::too_many_arguments)]
fn draw_arc(frame: &mut Frame, cx: f32, cy: f32, r: f32, width: f32, a0: f32, sweep: f32, color: u32) {
    let pad = r + width;
    let tau = std::f32::consts::TAU;
    for py in ((cy - pad).floor() as i32)..((cy + pad).ceil() as i32) {
        for px in ((cx - pad).floor() as i32)..((cx + pad).ceil() as i32) {
            let (fx, fy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            let dist = (fx * fx + fy * fy).sqrt();
            let radial = (0.5 - ((dist - r).abs() - width / 2.0)).clamp(0.0, 1.0);
            if radial <= 0.0 {
                continue;
            }
            let angle = fy.atan2(fx);
            let rel = (angle - a0).rem_euclid(tau);
            if rel <= sweep {
                blend_px(frame, px, py, color, radial);
            }
        }
    }
}

fn draw_cross(frame: &mut Frame, cx: f32, cy: f32, r: f32, width: f32, color: u32) {
    draw_line(frame, cx - r, cy - r, cx + r, cy + r, width, color);
    draw_line(frame, cx - r, cy + r, cx + r, cy - r, width, color);
}

/// Horizontal arrow; `dir` is -1 for left (back) and 1 for right (forward).
fn draw_arrow(frame: &mut Frame, cx: f32, cy: f32, dir: f32, color: u32) {
    let w = 1.8;
    let tip = cx + 7.0 * dir;
    draw_line(frame, cx - 7.0 * dir, cy, tip, cy, w, color);
    draw_line(frame, tip, cy, tip - 5.5 * dir, cy - 5.5, w, color);
    draw_line(frame, tip, cy, tip - 5.5 * dir, cy + 5.5, w, color);
}

fn draw_reload(frame: &mut Frame, cx: f32, cy: f32, color: u32) {
    let r = 6.5;
    let pi = std::f32::consts::PI;
    // Clockwise circular arrow with its gap at the top right and the head at the top.
    let gap = 1.0;
    draw_arc(frame, cx, cy, r, 1.8, -pi / 2.0 + gap, 2.0 * pi - gap, color);
    let (tx, ty) = (cx + 1.5, cy - r);
    draw_line(frame, tx, ty, tx - 4.2, ty - 3.8, 1.8, color);
    draw_line(frame, tx, ty, tx - 4.2, ty + 3.8, 1.8, color);
}

fn draw_home(frame: &mut Frame, cx: f32, cy: f32, color: u32) {
    let w = 1.7;
    draw_line(frame, cx - 8.0, cy - 0.5, cx, cy - 7.5, w, color);
    draw_line(frame, cx, cy - 7.5, cx + 8.0, cy - 0.5, w, color);
    draw_line(frame, cx - 5.5, cy - 2.0, cx - 5.5, cy + 7.0, w, color);
    draw_line(frame, cx + 5.5, cy - 2.0, cx + 5.5, cy + 7.0, w, color);
    draw_line(frame, cx - 5.5, cy + 7.0, cx + 5.5, cy + 7.0, w, color);
}

fn draw_search_icon(frame: &mut Frame, cx: f32, cy: f32, color: u32) {
    draw_arc(frame, cx - 1.5, cy - 1.5, 5.0, 1.6, 0.0, std::f32::consts::TAU, color);
    draw_line(frame, cx + 2.2, cy + 2.2, cx + 6.0, cy + 6.0, 1.8, color);
}

fn draw_lock(frame: &mut Frame, cx: f32, cy: f32, color: u32) {
    fill_rrect(frame, cx - 5.5, cy - 1.5, 11.0, 8.5, 2.0, color, 1.0);
    draw_arc(frame, cx, cy - 2.0, 3.6, 1.6, std::f32::consts::PI, std::f32::consts::PI, color);
    draw_line(frame, cx - 3.6, cy - 2.0, cx - 3.6, cy - 1.0, 1.6, color);
    draw_line(frame, cx + 3.6, cy - 2.0, cx + 3.6, cy - 1.0, 1.6, color);
}

fn draw_info(frame: &mut Frame, cx: f32, cy: f32, color: u32, font: &Font) {
    draw_arc(frame, cx, cy, 6.5, 1.4, 0.0, std::f32::consts::TAU, color);
    paint::draw_text_clip(frame, "i", cx - 1.6, cy - 8.0, 11.0, color, font, (0, 0, frame.width as i32, frame.height as i32), true);
}

fn draw_spinner(frame: &mut Frame, cx: f32, cy: f32, r: f32, time: f32) {
    let tau = std::f32::consts::TAU;
    draw_arc(frame, cx, cy, r, 2.0, 0.0, tau, 0x00f6_d3bf);
    draw_arc(frame, cx, cy, r, 2.0, (time * 6.0) % tau, tau * 0.3, EMBER);
}

/// A round badge with the site's initial in a colour derived from its host.
fn draw_site_badge(frame: &mut Frame, cx: f32, cy: f32, tab: &Tab, font: &Font) {
    let url = tab.url();
    if url == NEW_TAB_URL || url.is_empty() {
        fill_circle(frame, cx, cy, 7.5, EMBER, 1.0);
        paint::draw_text_clip(frame, "k", cx - 3.4, cy - 8.6, 12.0, 0x00ff_ffff, font, (0, 0, frame.width as i32, frame.height as i32), true);
        return;
    }
    let full_host = pretty_host(url);
    let host = psl::domain_str(&full_host).unwrap_or(&full_host).to_string();
    let hash = host.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let palette = [0x002f_6fde, 0x0013_8a5e, 0x00b4_3c8c, 0x00c2_410c, 0x0059_57c9, 0x0000_8291, 0x00a1_6207, 0x0047_5569];
    let color = palette[(hash as usize) % palette.len()];
    fill_circle(frame, cx, cy, 7.5, color, 1.0);
    let initial = host
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "•".into());
    let w = paint::measure_text(&initial, 10.5, font);
    paint::draw_text_clip(frame, &initial, cx - w / 2.0, cy - 7.7, 10.5, 0x00ff_ffff, font, (0, 0, frame.width as i32, frame.height as i32), true);
}

fn draw_focus_ring(frame: &mut Frame, rect: Rect, scroll_y: f32) {
    let x = rect.x - 2.0;
    let y = rect.y - scroll_y - 2.0;
    let w = rect.width + 4.0;
    let h = rect.height + 4.0;
    if y + h < 0.0 || y > frame.height as f32 {
        return;
    }
    // Two-pixel ring drawn as four filled strips.
    let strip = |frame: &mut Frame, x: f32, y: f32, w: f32, h: f32| {
        for py in (y.max(0.0) as i32)..((y + h).min(frame.height as f32) as i32) {
            for px in (x.max(0.0) as i32)..((x + w).min(frame.width as f32) as i32) {
                blend_px(frame, px, py, FOCUS_BLUE, 0.85);
            }
        }
    };
    strip(frame, x, y, w, 2.0);
    strip(frame, x, y + h - 2.0, w, 2.0);
    strip(frame, x, y + 2.0, 2.0, h - 4.0);
    strip(frame, x + w - 2.0, y + 2.0, 2.0, h - 4.0);
}

fn draw_text_caret(frame: &mut Frame, page: &Page, node: &LayoutBox, scroll_y: f32, font: &Font) {
    let value = page.document.control_value(node.node);
    let style = &node.style;
    let border_left = if style.border_explicit { style.border_width[3].max(0.0) } else { 1.0 };
    let border_top = if style.border_explicit { style.border_width[0].max(0.0) } else { 1.0 };
    let left = border_left + style.padding[3].max(0.0) + 4.0;
    let top = border_top + style.padding[0].max(0.0) + 1.0;
    let is_textarea = matches!(node.control, Some(ControlKind::Textarea { .. }));
    let last_line = if is_textarea {
        value.rsplit('\n').next().unwrap_or("")
    } else {
        value.as_str()
    };
    let lines = if is_textarea { value.matches('\n').count() } else { 0 };
    let line_h = style.font_size * 1.2;
    let text_w: f32 = last_line
        .chars()
        .map(|ch| font.advance(ch, style.font_size, style.font_family).max(0.0) + style.letter_spacing)
        .sum();
    let x = (node.rect.x + left + text_w).min(node.rect.x + node.rect.width - 3.0);
    let y = node.rect.y + top + lines as f32 * line_h - scroll_y;
    let h = style.font_size * 1.15;
    if y + h < 0.0 || y > frame.height as f32 || x < 0.0 {
        return;
    }
    fill_rect(frame, x.round() as usize, y.max(0.0) as usize, 1, h as usize, style.color);
}

// ---------------------------------------------------------------------------
// Scripted, headless driving (for automated checks and screenshots)
// ---------------------------------------------------------------------------

/// `kiln-browser --shot WxH step...` drives the real shell without a window.
/// Steps: `go:TEXT` `type:TEXT` `key:NAME` `ctrl:KEY` `click:X,Y` `mclick:X,Y`
/// `hover:X,Y` `wheel:DY` `wait` `resize:WxH` `shot:FILE.png` `assert-url:SUBSTR`
/// `assert-text:SUBSTR` `tab:N`.
pub(crate) fn run_script(args: &[String], font: Font) -> Result<(), String> {
    crate::enable_progressive_images();
    let (w, h) = args
        .first()
        .and_then(|size| size.split_once('x'))
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .unwrap_or((DEFAULT_W, DEFAULT_H));
    let mut shell = Shell::new(font, w, h);
    shell.open_tab("", true);
    let mut frame = Frame::new(w, h, TOOLBAR_BG);
    let step_frame = |shell: &mut Shell, input: InputFrame| {
        shell.handle_input(&input);
        shell.tick();
    };
    for step in args.iter().skip(1) {
        let (command, argument) = step.split_once(':').unwrap_or((step.as_str(), ""));
        let point = || -> Result<(f32, f32), String> {
            let (x, y) = argument.split_once(',').ok_or("expected X,Y")?;
            Ok((
                x.trim().parse().map_err(|_| "bad X")?,
                y.trim().parse().map_err(|_| "bad Y")?,
            ))
        };
        match command {
            "go" => {
                shell.focus_address(shell.active);
                shell.tabs[shell.active].address.set(argument);
                shell.submit_address();
            }
            "type" => step_frame(
                &mut shell,
                InputFrame {
                    chars: argument.chars().collect(),
                    ..InputFrame::default()
                },
            ),
            "key" | "ctrl" | "shift" | "alt" => {
                let key = key_by_name(argument).ok_or_else(|| format!("unknown key {argument}"))?;
                step_frame(
                    &mut shell,
                    InputFrame {
                        keys: vec![key],
                        ctrl: command == "ctrl",
                        shift: command == "shift",
                        alt: command == "alt",
                        ..InputFrame::default()
                    },
                );
            }
            "hover" => {
                let p = point()?;
                step_frame(&mut shell, InputFrame { mouse: Some(p), ..InputFrame::default() });
            }
            "click" | "mclick" | "cclick" => {
                let p = point()?;
                step_frame(&mut shell, InputFrame { mouse: Some(p), ..InputFrame::default() });
                step_frame(
                    &mut shell,
                    InputFrame {
                        mouse: Some(p),
                        left_pressed: command != "mclick",
                        left_down: command != "mclick",
                        middle_pressed: command == "mclick",
                        ctrl: command == "cclick",
                        ..InputFrame::default()
                    },
                );
                step_frame(
                    &mut shell,
                    InputFrame { mouse: Some(p), ..InputFrame::default() },
                );
            }
            "wheel" => {
                let dy: f32 = argument.parse().map_err(|_| "bad wheel delta")?;
                let mouse = Some((w as f32 / 2.0, h as f32 / 2.0));
                step_frame(&mut shell, InputFrame { mouse, wheel: (0.0, dy), ..InputFrame::default() });
            }
            "wait" => {
                let deadline = Instant::now() + Duration::from_secs(40);
                while shell.tabs.iter().any(|tab| {
                    tab.loading.is_some()
                        || tab.page.as_ref().is_some_and(|page| page.pending_images.is_some())
                }) {
                    if Instant::now() > deadline {
                        return Err("timed out waiting for page load".into());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    shell.tick();
                }
            }
            "resize" => {
                let (nw, nh) = argument
                    .split_once('x')
                    .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
                    .ok_or("expected WxH")?;
                shell.resize(nw, nh);
            }
            "tab" => {
                let n: usize = argument.parse().map_err(|_| "bad tab index")?;
                shell.activate_tab(n);
            }
            "shot" => {
                if frame.width != shell.width || frame.height != shell.height {
                    frame = Frame::new(shell.width, shell.height, TOOLBAR_BG);
                }
                shell.render(&mut frame);
                let bytes: Vec<u8> = frame
                    .pixels
                    .iter()
                    .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
                    .collect();
                ::image::save_buffer(
                    argument,
                    &bytes,
                    frame.width as u32,
                    frame.height as u32,
                    ::image::ColorType::Rgb8,
                )
                .map_err(|e| format!("cannot write {argument}: {e}"))?;
            }
            "dump" => {
                let tab = &shell.tabs[shell.active];
                let page = tab.page.as_ref().ok_or("no page to dump")?;
                let mut out = String::new();
                dump_layout(&page.layout, &page.document, 0, &mut out);
                std::fs::write(argument, out).map_err(|e| format!("cannot write {argument}: {e}"))?;
            }
            "assert-url" => {
                let url = shell.tabs[shell.active].url();
                if !url.contains(argument) {
                    return Err(format!("expected URL containing {argument:?}, got {url:?}"));
                }
            }
            "assert-text" => {
                let tab = &shell.tabs[shell.active];
                let text = tab
                    .page
                    .as_ref()
                    .map(|p| p.document.rendered_text(p.document.root))
                    .unwrap_or_default();
                if !text.contains(argument) {
                    return Err(format!("expected page text containing {argument:?}"));
                }
            }
            other => return Err(format!("unknown step {other:?}")),
        }
        let tab = &shell.tabs[shell.active];
        println!(
            "{step:<40} → tabs={} active={} url={} title={:?} status={}",
            shell.tabs.len(),
            shell.active,
            tab.url(),
            tab.title(),
            tab.status.chars().take(100).collect::<String>()
        );
    }
    Ok(())
}

fn dump_layout(node: &LayoutBox, doc: &Document, depth: usize, out: &mut String) {
    use std::fmt::Write;
    let tag = doc.tag_name(node.node).unwrap_or("#");
    let class = doc.attr(node.node, "class").unwrap_or("");
    let id = doc.attr(node.node, "id").unwrap_or("");
    let r = node.rect;
    let _ = write!(
        out,
        "{:indent$}{tag}{}{} [{:.0},{:.0} {:.0}x{:.0}] {:?} pos={:?}",
        "",
        if id.is_empty() { String::new() } else { format!("#{id}") },
        if class.is_empty() { String::new() } else { format!(".{}", class.replace(' ', ".")) },
        r.x,
        r.y,
        r.width,
        r.height,
        node.style.display,
        node.style.position,
        indent = depth * 2
    );
    if !matches!(node.style.width, crate::model::Width::Auto) {
        let _ = write!(out, " width={:?}", node.style.width);
    }
    if node.style.float != crate::model::Float::None {
        let _ = write!(out, " float={:?}", node.style.float);
    }
    if node.style.opacity < 1.0 {
        let _ = write!(out, " opacity={}", node.style.opacity);
    }
    if node.style.visibility != crate::model::Visibility::Visible {
        let _ = write!(out, " visibility={:?}", node.style.visibility);
    }
    if node.text.is_some() && node.style.color != 0 {
        let _ = write!(out, " color={:#x}", node.style.color);
    }
    if let Some(text) = &node.text {
        let _ = write!(out, " {:?}", text.chars().take(50).collect::<String>());
    }
    out.push('\n');
    for child in &node.children {
        dump_layout(child, doc, depth + 1, out);
    }
}

fn key_by_name(name: &str) -> Option<Key> {
    Some(match name.to_ascii_lowercase().as_str() {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "escape" | "esc" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "home" => Key::Home,
        "end" => Key::End,
        "pagedown" => Key::PageDown,
        "pageup" => Key::PageUp,
        "space" => Key::Space,
        "f5" => Key::F5,
        "a" => Key::A,
        "c" => Key::C,
        "l" => Key::L,
        "r" => Key::R,
        "t" => Key::T,
        "v" => Key::V,
        "w" => Key::W,
        "x" => Key::X,
        "1" => Key::Key1,
        "2" => Key::Key2,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_interpretation_distinguishes_urls_from_searches() {
        assert!(looks_like_url("example.com"));
        assert!(looks_like_url("en.wikipedia.org/wiki/Rust"));
        assert!(looks_like_url("localhost:8080"));
        assert!(looks_like_url("https://example.com"));
        assert!(looks_like_url("192.168.1.1"));
        assert!(!looks_like_url("rust language"));
        assert!(!looks_like_url("rust"));
        assert!(!looks_like_url("what is 3.5"));
        assert!(!looks_like_url("v1.2"));
        assert!(matches!(interpret_address("rust language"), NavRequest::Form { .. }));
        assert!(matches!(interpret_address("example.com"), NavRequest::Url(u) if u == "https://example.com"));
    }

    #[test]
    fn duckduckgo_html_get_searches_become_form_posts() {
        let request = rewrite_request(NavRequest::Url(
            "https://html.duckduckgo.com/html/?q=rust+lang".into(),
        ));
        match request {
            NavRequest::Form { submission, .. } => {
                assert_eq!(submission.method, forms::FormMethod::Post);
                assert_eq!(submission.target.as_str(), "https://html.duckduckgo.com/html/");
                assert_eq!(submission.body, "q=rust+lang");
            }
            NavRequest::Url(_) => panic!("expected a POST"),
        }
        assert!(matches!(
            rewrite_request(NavRequest::Url("https://html.duckduckgo.com/html/".into())),
            NavRequest::Url(_)
        ));
    }

    #[test]
    fn text_field_editing() {
        let mut field = TextField::default();
        field.insert("hello world");
        field.backspace(true);
        assert_eq!(field.text, "hello ");
        field.select_all();
        field.insert("x");
        assert_eq!(field.text, "x");
        field.set("abc def");
        field.move_to(0, false);
        let next = field.next_boundary(0, true);
        assert_eq!(next, 3);
        field.move_to(next, true);
        assert_eq!(field.selected_text(), Some("abc"));
    }

    #[test]
    fn only_the_settings_page_can_change_settings() {
        let font = crate::paint::load_default_font().unwrap();
        let mut shell = Shell::new(font, 800, 600);
        shell.open_tab("about:blank", true);
        shell.global_history.push(("https://example.com/".into(), "Example".into()));
        // A link from any other page only opens the settings page.
        shell.navigate(0, NavRequest::Url("kiln://settings?clear=history".into()), NavKind::Push);
        assert_eq!(shell.tabs[0].url(), SETTINGS_URL);
        assert_eq!(shell.global_history.len(), 1);
        // From the settings page itself the action applies, in place.
        let depth = shell.tabs[0].history.len();
        shell.navigate(0, NavRequest::Url("kiln://settings?clear=history".into()), NavKind::Push);
        assert!(shell.global_history.is_empty());
        assert_eq!(shell.tabs[0].history.len(), depth);
    }

    #[test]
    fn menu_opens_from_its_button_and_runs_entries() {
        let font = crate::paint::load_default_font().unwrap();
        let mut shell = Shell::new(font, 900, 600);
        shell.open_tab("", true);
        let (bx, by) = shell.menu_button_center();
        assert_eq!(shell.chrome_hit(bx, by), Some(ChromeHit::Menu));
        let click = |x: f32, y: f32| InputFrame {
            mouse: Some((x, y)),
            left_pressed: true,
            left_down: true,
            ..InputFrame::default()
        };
        shell.handle_input(&click(bx, by));
        assert!(shell.menu_open);
        let (_, rows) = shell.menu_layout();
        let settings = rows.iter().find(|row| row.entry.action == Some(MenuAction::Settings)).unwrap();
        let (x, y) = (shell.width as f32 - 100.0, settings.top + 4.0);
        shell.handle_input(&InputFrame { mouse: Some((x, y)), ..InputFrame::default() });
        shell.handle_input(&click(x, y));
        assert!(!shell.menu_open);
        // The blank new-tab page is reused for Settings.
        assert_eq!(shell.tabs.len(), 1);
        assert_eq!(shell.tabs[0].url(), SETTINGS_URL);
        // A click outside the open menu just closes it.
        shell.open_menu(true);
        shell.handle_input(&click(20.0, 400.0));
        assert!(!shell.menu_open);
    }

    #[test]
    fn wayland_wheel_is_flipped_to_the_x11_convention() {
        assert_eq!(normalize_wheel((0.0, 10.0), true), (-0.0, -1.0));
        assert_eq!(normalize_wheel((0.0, 1.0), false), (0.0, 1.0));
    }

    #[test]
    fn host_span_and_pretty_host() {
        let url = "https://www.example.com/path?q=1";
        let (a, b) = host_span(url);
        assert_eq!(&url[a..b], "www.example.com");
        assert_eq!(pretty_host(url), "example.com");
    }
}
