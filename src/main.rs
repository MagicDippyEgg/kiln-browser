mod cookies;
mod css;
mod encoding;
mod forms;
mod html;
mod image;
mod layout;
mod location_api;
mod model;
mod paint;
mod srcset;
mod url_api;

use image::ImageMap;
use layout::{ControlKind, LayoutBox, Rect};
use minifb::{InputCallback, Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
use model::{Document, FontFamily, Frame, NodeId, NodeKind, Overflow};
use paint::FontBook as Font;
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

const WIDTH: usize = 1080;
const HEIGHT: usize = 760;
const CHROME: usize = 54;
const FETCH_LIMIT: usize = 8 * 1024 * 1024;
const CSS_LIMIT: usize = 1024 * 1024;
const SCRIPT_FETCH_RESPONSE_LIMIT: usize = 2 * 1024 * 1024;
const SCRIPT_FETCH_TOTAL_LIMIT: usize = 4 * 1024 * 1024;
const MAX_PAGE_SCRIPT_FETCHES: usize = 12;
const MAX_PAGE_IMAGES: usize = 32;
const MAX_PAGE_STYLESHEETS: usize = 6;
const MAX_PAGE_STYLESHEET_ATTEMPTS: usize = 24;
const MAX_PARALLEL_SUBRESOURCE_FETCHES: usize = 4;
const MAX_PAGE_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_PAGE_DECODED_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
const MAX_CLIENT_NAVIGATIONS: usize = 8;
const MAX_IDLE_HTTP_CONNECTIONS: usize = 16;
pub(crate) const USER_AGENT: &str = "KilnBrowser/0.1 (new HTML/CSS renderer prototype)";
const MAX_USER_INPUT_BYTES: usize = 4096;

#[derive(Debug)]
struct LoadedResource {
    bytes: Vec<u8>,
    content_type: Option<String>,
    status: u16,
    final_url: String,
    redirect_count: usize,
}

struct Page {
    url: String,
    http_status: u16,
    duckduckgo_human_verification: bool,
    duckduckgo_search_results: bool,
    base_url: Url,
    title: String,
    status: String,
    document: Document,
    script_context: script::PageScript,
    layout: LayoutBox,
    images: ImageMap,
    script_errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusTarget {
    Address,
    Control(usize),
    Link(usize),
    Element(usize),
}

#[derive(Clone, Default)]
struct InputQueue {
    characters: Rc<RefCell<Vec<char>>>,
    enter_pressed: Rc<RefCell<bool>>,
}

impl InputQueue {
    fn take_characters(&self) -> Vec<char> {
        std::mem::take(&mut *self.characters.borrow_mut())
    }

    fn take_enter_press(&self) -> bool {
        std::mem::replace(&mut *self.enter_pressed.borrow_mut(), false)
    }
}

struct BrowserInputCallback {
    queue: InputQueue,
    ctrl_down: bool,
    alt_down: bool,
    super_down: bool,
}

impl BrowserInputCallback {
    fn new(queue: InputQueue) -> Self {
        Self {
            queue,
            ctrl_down: false,
            alt_down: false,
            super_down: false,
        }
    }
}

impl InputCallback for BrowserInputCallback {
    fn add_char(&mut self, codepoint: u32) {
        if self.ctrl_down || self.alt_down || self.super_down {
            return;
        }
        let Some(character) = char::from_u32(codepoint).filter(|ch| !ch.is_control()) else {
            return;
        };
        let mut characters = self.queue.characters.borrow_mut();
        if characters.len() < MAX_USER_INPUT_BYTES {
            characters.push(character);
        }
    }

    fn set_key_state(&mut self, key: Key, is_down: bool) {
        match key {
            Key::LeftCtrl | Key::RightCtrl => self.ctrl_down = is_down,
            Key::LeftAlt | Key::RightAlt => self.alt_down = is_down,
            Key::LeftSuper | Key::RightSuper => self.super_down = is_down,
            _ => {}
        }
        if key == Key::Enter && is_down {
            *self.queue.enter_pressed.borrow_mut() = true;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryKeyAction {
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrowserShortcutAction {
    FocusAddress,
    Reload,
    Back,
    Forward,
}

#[derive(Clone, Debug, PartialEq)]
enum LinkActivation {
    Navigate(String),
    ScrollTo(f32),
}

fn history_key_action(key: Key, alt_down: bool) -> Option<HistoryKeyAction> {
    if !alt_down {
        return None;
    }
    match key {
        Key::Left => Some(HistoryKeyAction::Back),
        Key::Right => Some(HistoryKeyAction::Forward),
        _ => None,
    }
}

fn browser_shortcut_action(
    key: Key,
    ctrl_down: bool,
    alt_down: bool,
) -> Option<BrowserShortcutAction> {
    let focus_address = (key == Key::F6 && !ctrl_down && !alt_down)
        || (key == Key::L && ctrl_down && !alt_down)
        || (key == Key::D && alt_down && !ctrl_down);
    let reload =
        (key == Key::F5 && !ctrl_down && !alt_down) || (key == Key::R && ctrl_down && !alt_down);
    if focus_address {
        Some(BrowserShortcutAction::FocusAddress)
    } else if reload {
        Some(BrowserShortcutAction::Reload)
    } else if !ctrl_down {
        history_key_action(key, alt_down).map(|action| match action {
            HistoryKeyAction::Back => BrowserShortcutAction::Back,
            HistoryKeyAction::Forward => BrowserShortcutAction::Forward,
        })
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddressInputAction {
    Continue,
    Submit,
    Exit,
}

fn edit_address_input(
    key: Key,
    ctrl_down: bool,
    address: &mut String,
    selected: &mut bool,
) -> AddressInputAction {
    if key == Key::Enter {
        return AddressInputAction::Submit;
    }
    if key == Key::Escape {
        return AddressInputAction::Exit;
    }
    if key == Key::Backspace {
        if *selected {
            address.clear();
        } else {
            address.pop();
        }
        *selected = false;
    } else if ctrl_down {
        if key == Key::A {
            *selected = true;
        }
    }
    AddressInputAction::Continue
}

fn append_address_character(ch: char, address: &mut String, selected: &mut bool) -> bool {
    if ch.is_control() {
        return false;
    }
    if *selected {
        address.clear();
        *selected = false;
    }
    if address.len() + ch.len_utf8() > MAX_USER_INPUT_BYTES {
        return false;
    }
    address.push(ch);
    true
}

fn page_scroll_edge_target(key: Key, document_height: f32, viewport_height: f32) -> Option<f32> {
    match key {
        Key::Home => Some(0.0),
        Key::End => Some((document_height - viewport_height).max(0.0)),
        _ => None,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check") {
        let path = args
            .get(1)
            .map(String::as_str)
            .unwrap_or("examples/smoke.html");
        if let Err(err) = run_check(path) {
            eprintln!("Kiln check failed: {err}");
            std::process::exit(1);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--check-site") {
        let address = args.get(1).map(String::as_str).unwrap_or("");
        let font = match paint::load_default_font() {
            Ok(font) => font,
            Err(err) => {
                eprintln!("Kiln site check failed: {err}");
                std::process::exit(1);
            }
        };
        if let Err(err) = run_check_site(address, &font) {
            eprintln!("Kiln site check failed: {err}");
            std::process::exit(1);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--check-url") {
        let address = args.get(1).map(String::as_str).unwrap_or("");
        let font = match paint::load_default_font() {
            Ok(font) => font,
            Err(err) => {
                eprintln!("Kiln check failed: {err}");
                std::process::exit(1);
            }
        };
        if let Err(err) = run_check_url(address, &font) {
            eprintln!("Kiln network check failed: {err}");
            std::process::exit(1);
        }
        return;
    }

    let font = match paint::load_default_font() {
        Ok(font) => font,
        Err(err) => {
            eprintln!("Kiln could not start: {err}");
            std::process::exit(1);
        }
    };
    let start = args
        .first()
        .cloned()
        .unwrap_or_else(|| "https://example.com".to_string());
    if let Err(err) = run_browser(start, font) {
        eprintln!("Kiln could not start: {err}");
        std::process::exit(1);
    }
}

fn run_check(path: &str) -> Result<(), String> {
    let source = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let absolute =
        std::fs::canonicalize(path).map_err(|e| format!("cannot resolve {path}: {e}"))?;
    let file_url = Url::from_file_path(&absolute)
        .map_err(|_| format!("cannot create a file URL for {}", absolute.display()))?;
    let mut doc = html::parse(&source);
    let mut script_context = script::PageScript::new_with_url(file_url.as_str())?;
    let mut scripts = script_context.run_inline_scripts(&mut doc);
    let ready = script_context.dispatch_document_content_loaded(&mut doc);
    scripts.executed += ready.executed;
    scripts.skipped += ready.skipped;
    scripts.errors.extend(ready.errors);
    scripts.timeouts += ready.timeouts;
    let timers = script_context.dispatch_due_timers(&mut doc);
    scripts.executed += timers.executed;
    scripts.skipped += timers.skipped;
    scripts.errors.extend(timers.errors);
    scripts.timeouts += timers.timeouts;
    let base_url = resolve_document_base_url(&doc, file_url.as_str());
    let sheets_loaded = load_external_stylesheets(&mut doc, base_url.as_str());
    let images = load_images(&doc, base_url.as_str(), 800.0);
    let styles = css::compute_styles_for_viewport(&doc, 800.0);
    let font = paint::load_default_font()?;
    let tree = layout::layout_document_with_images(&doc, &styles, 800.0, &font, &images);
    let mut frame = Frame::new(800, 600, 0x00ff_ffff);
    paint::paint_with_images(&tree, &mut frame, 0.0, &font, &images);
    let all_text = doc.text_content(doc.root);
    let serialized = html::serialize(&doc, doc.root);
    let has_link = doc
        .elements_by_tag("a")
        .iter()
        .any(|&id| doc.attr(id, "href").is_some());
    let loaded_images = images.values().filter(|image| image.is_some()).count();
    let painted = frame.pixels.iter().any(|&c| c != 0x00ff_ffff);
    if all_text.trim().is_empty() || serialized.is_empty() || !has_link || !painted {
        return Err(format!(
            "fixture did not exercise text, a link, and painting (text={}, link={}, pixels={})",
            !all_text.trim().is_empty(),
            has_link,
            painted
        ));
    }
    println!(
        "PASS: parsed {} DOM nodes; executed {} inline JS action(s), skipped {}; loaded {} stylesheet(s) and {} image(s); laid out page height {:.0}px; rendered {} visible RGB pixels; link and text present",
        doc.nodes.len(), scripts.executed, scripts.skipped, sheets_loaded, loaded_images, tree.rect.height, frame.pixels.iter().filter(|&&c| c != 0x00ff_ffff).count()
    );
    Ok(())
}

fn run_browser(start: String, font: Font) -> Result<(), String> {
    let mut window = Window::new(
        "Kiln Browser — original renderer prototype",
        WIDTH,
        HEIGHT,
        WindowOptions {
            resize: false,
            ..WindowOptions::default()
        },
    )
    .map_err(|e| format!("window creation failed: {e}"))?;
    window.set_target_fps(60);
    let input_queue = InputQueue::default();
    window.set_input_callback(Box::new(BrowserInputCallback::new(input_queue.clone())));

    let mut address = normalize_input(&start);
    let mut focus = None::<FocusTarget>;
    let mut address_selected = false;
    let mut dirty_input = false;
    let mut status = "Handmade HTML/CSS renderer · limited JavaScript support".to_string();
    let page = load_page(&address, WIDTH as f32, &font);
    if let Ok(ref loaded) = page {
        address = loaded.url.clone();
        status = loaded.status.clone();
    }
    let mut page = page.ok();
    let mut history = page
        .as_ref()
        .map(|p| vec![p.url.clone()])
        .unwrap_or_default();
    let mut history_index = history.len().checked_sub(1);
    let mut scroll_y = 0.0f32;
    let mut last_dispatched_scroll_y = 0.0f32;
    let mut previous_left = false;

    while window.is_open() && !window.is_key_down(Key::Escape) {
        let mut timer_navigation = None;
        if let Some(current) = page.as_mut() {
            let timers = current
                .script_context
                .dispatch_due_timers(&mut current.document);
            if timers.executed > 0 {
                relayout_page(current, &font, WIDTH as f32);
            }
            if timers.timeouts > 0 {
                status = "Page timer interrupted · execution limit reached".to_string();
            } else if let Some(error) = timers.errors.first() {
                status = format!(
                    "Page timer error · {}",
                    error.chars().take(160).collect::<String>()
                );
            }
            timer_navigation = current.script_context.take_navigation_request();
        }
        let mut should_navigate = false;
        if let Some(target) = timer_navigation {
            address = target;
            should_navigate = true;
        }
        let mut should_reload = false;
        let mut form_navigation: Option<(String, forms::FormSubmission)> = None;
        let mut go_back = false;
        let mut go_forward = false;

        for character in input_queue.take_characters() {
            match focus {
                Some(FocusTarget::Address) => {
                    append_address_character(character, &mut address, &mut address_selected);
                }
                Some(FocusTarget::Control(id)) => {
                    let is_text = page
                        .as_ref()
                        .and_then(|current| find_control_in(&current.layout, id))
                        .is_some_and(|control| {
                            matches!(
                                control.control,
                                Some(
                                    ControlKind::TextInput { disabled: false }
                                        | ControlKind::Textarea { disabled: false }
                                )
                            )
                        });
                    if is_text && append_control_character(&mut page, id, character) {
                        dirty_input = true;
                        if let Some(current) = page.as_mut() {
                            dispatch_input(current, id, &font);
                        }
                    }
                }
                _ => {}
            }
        }

        let mut pressed_keys = window.get_keys_pressed(KeyRepeat::Yes);
        if input_queue.take_enter_press() && !pressed_keys.contains(&Key::Enter) {
            pressed_keys.push(Key::Enter);
        }
        for key in pressed_keys {
            let ctrl_down = window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl);
            let alt_down = window.is_key_down(Key::LeftAlt) || window.is_key_down(Key::RightAlt);
            match browser_shortcut_action(key, ctrl_down, alt_down) {
                Some(BrowserShortcutAction::FocusAddress) => {
                    dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                    focus = Some(FocusTarget::Address);
                    address_selected = true;
                    continue;
                }
                Some(BrowserShortcutAction::Reload) => {
                    dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                    should_reload = true;
                    continue;
                }
                Some(BrowserShortcutAction::Back) => {
                    go_back = true;
                    continue;
                }
                Some(BrowserShortcutAction::Forward) => {
                    go_forward = true;
                    continue;
                }
                None => {}
            }
            if focus == Some(FocusTarget::Address) {
                if key == Key::Tab {
                    address_selected = false;
                    focus = next_focus_target(
                        page.as_ref(),
                        None,
                        window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift),
                    );
                } else {
                    match edit_address_input(
                        key,
                        window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl),
                        &mut address,
                        &mut address_selected,
                    ) {
                        AddressInputAction::Submit => should_navigate = true,
                        AddressInputAction::Exit => {
                            focus = None;
                            address_selected = false;
                        }
                        AddressInputAction::Continue => {}
                    }
                }
            } else if let Some(FocusTarget::Control(id)) = focus {
                let control = page.as_ref().and_then(|p| find_control_in(&p.layout, id));
                let is_text = control.is_some_and(|c| {
                    matches!(
                        c.control,
                        Some(
                            ControlKind::TextInput { disabled: false }
                                | ControlKind::Textarea { disabled: false }
                        )
                    )
                });
                let is_textarea = control.is_some_and(|c| {
                    matches!(c.control, Some(ControlKind::Textarea { disabled: false }))
                });
                let enter_key_hints_search = page.as_ref().is_some_and(|current| {
                    current
                        .document
                        .attr(id, "enterkeyhint")
                        .is_some_and(|hint| hint.eq_ignore_ascii_case("search"))
                });
                let is_select = control.is_some_and(|c| {
                    matches!(c.control, Some(ControlKind::Select { disabled: false }))
                });
                let is_button = control.is_some_and(|c| {
                    matches!(c.control, Some(ControlKind::Button { disabled: false }))
                });
                let is_toggle = control.is_some_and(|c| {
                    matches!(
                        c.control,
                        Some(
                            ControlKind::Checkbox {
                                disabled: false,
                                ..
                            } | ControlKind::Radio {
                                disabled: false,
                                ..
                            }
                        )
                    )
                });
                if key == Key::Tab {
                    dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                    focus = next_focus_target(
                        page.as_ref(),
                        focus,
                        window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift),
                    );
                } else if (is_button && (key == Key::Enter || key == Key::Space))
                    || (is_toggle && key == Key::Space)
                {
                    let source_url = address.clone();
                    match activate_control(&mut page, id, &font, &address) {
                        Ok(Some(submission)) => {
                            address = submission.target.to_string();
                            form_navigation = Some((source_url, submission));
                            should_navigate = true;
                        }
                        Ok(None) => {}
                        Err(error) => status = format!("Form not submitted · {error}"),
                    }
                } else if is_select && matches!(key, Key::Up | Key::Down) {
                    if let Some(current) = page.as_mut() {
                        if current.document.step_select(id, key == Key::Down) {
                            dispatch_input(current, id, &font);
                            let _ = current.script_context.dispatch_event(
                                &mut current.document,
                                id,
                                "change",
                            );
                            relayout_page(current, &font, WIDTH as f32);
                        }
                    }
                } else if is_text && key == Key::Enter {
                    if is_textarea && !enter_key_hints_search {
                        if edit_input(&mut page, id, |value| {
                            if value.len() < MAX_USER_INPUT_BYTES {
                                value.push('\n');
                            }
                        }) {
                            dirty_input = true;
                            if let Some(current) = page.as_mut() {
                                dispatch_input(current, id, &font);
                            }
                        }
                    } else {
                        let source_url = address.clone();
                        match submit_from_text_control(&mut page, id, &font, &address) {
                            Ok(Some(submission)) => {
                                address = submission.target.to_string();
                                form_navigation = Some((source_url, submission));
                                should_navigate = true;
                            }
                            Ok(None) => {}
                            Err(error) => {
                                status = format!("Form not submitted · {error}");
                            }
                        }
                    }
                } else if key == Key::PageDown || key == Key::Space && !is_text && !is_select {
                    scroll_y += (HEIGHT - CHROME) as f32 * 0.8;
                } else if key == Key::PageUp {
                    scroll_y -= (HEIGHT - CHROME) as f32 * 0.8;
                } else if is_text && key == Key::Backspace {
                    edit_input(&mut page, id, |value| {
                        value.pop();
                    })
                    .then(|| {
                        dirty_input = true;
                    });
                    if let Some(current) = page.as_mut() {
                        dispatch_input(current, id, &font);
                    }
                } else if is_text
                    && (window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl))
                    && key == Key::A
                {
                    edit_input(&mut page, id, |value| value.clear()).then(|| {
                        dirty_input = true;
                    });
                    if let Some(current) = page.as_mut() {
                        dispatch_input(current, id, &font);
                    }
                } else if key == Key::PageDown || key == Key::Space && !is_select && !is_text {
                    scroll_y += (HEIGHT - CHROME) as f32 * 0.8;
                }
            } else if let Some(FocusTarget::Link(id)) = focus {
                if key == Key::Tab {
                    focus = next_focus_target(
                        page.as_ref(),
                        focus,
                        window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift),
                    );
                } else if key == Key::Enter {
                    if let Some(activation) = activate_link(&mut page, id, &font) {
                        match activation {
                            LinkActivation::Navigate(target) => {
                                address = target;
                                should_navigate = true;
                            }
                            LinkActivation::ScrollTo(y) => scroll_y = y,
                        }
                    }
                } else if key == Key::Escape {
                    focus = None;
                } else if key == Key::PageDown || key == Key::Space {
                    scroll_y += (HEIGHT - CHROME) as f32 * 0.8;
                } else if key == Key::PageUp {
                    scroll_y -= (HEIGHT - CHROME) as f32 * 0.8;
                }
            } else if let Some(FocusTarget::Element(_)) = focus {
                if key == Key::Tab {
                    focus = next_focus_target(
                        page.as_ref(),
                        focus,
                        window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift),
                    );
                } else if key == Key::Escape {
                    focus = None;
                } else if key == Key::PageDown || key == Key::Space {
                    scroll_y += (HEIGHT - CHROME) as f32 * 0.8;
                } else if key == Key::PageUp {
                    scroll_y -= (HEIGHT - CHROME) as f32 * 0.8;
                }
            } else {
                if key == Key::Tab {
                    focus = next_focus_target(
                        page.as_ref(),
                        None,
                        window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift),
                    );
                } else if key == Key::PageDown || key == Key::Space {
                    scroll_y += (HEIGHT - CHROME) as f32 * 0.8;
                } else if key == Key::PageUp {
                    scroll_y -= (HEIGHT - CHROME) as f32 * 0.8;
                }
            }
            let text_or_select_focused = match (focus, page.as_ref()) {
                (Some(FocusTarget::Control(id)), Some(current)) => {
                    find_control_in(&current.layout, id).is_some_and(|control| {
                        matches!(
                            control.control,
                            Some(
                                ControlKind::TextInput { .. }
                                    | ControlKind::Textarea { .. }
                                    | ControlKind::Select { .. }
                            )
                        )
                    })
                }
                _ => false,
            };
            if focus != Some(FocusTarget::Address)
                && !text_or_select_focused
                && !ctrl_down
                && !alt_down
            {
                if let Some(target) = page_scroll_edge_target(
                    key,
                    page.as_ref().map_or(0.0, |p| p.layout.rect.height),
                    (HEIGHT - CHROME) as f32,
                ) {
                    scroll_y = target;
                }
            }
        }

        if let Some((_, dy)) = window.get_scroll_wheel() {
            scroll_y -= dy * 46.0;
        }
        if let Some((mx, my)) = window.get_mouse_pos(MouseMode::Clamp) {
            let left = window.get_mouse_down(MouseButton::Left);
            if left && !previous_left {
                let x = mx as usize;
                let y = my as usize;
                if y < CHROME {
                    if x < 38 {
                        go_back = true;
                    } else if (38..76).contains(&x) {
                        go_forward = true;
                    } else if (76..130).contains(&x) {
                        should_reload = true;
                    } else {
                        dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                        focus = Some(FocusTarget::Address);
                        address_selected = true;
                    }
                } else if let Some(current) = page.as_ref() {
                    let doc_y = my - CHROME as f32 + scroll_y;
                    let hit = hit_control(&current.layout, mx, doc_y)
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
                    let label_hit =
                        if hit.is_none() && hit_link(&current.layout, mx, doc_y).is_none() {
                            hit_label_control(
                                &current.layout,
                                &current.layout,
                                &current.document,
                                mx,
                                doc_y,
                            )
                            .filter(|(_, id)| {
                                find_control_in(&current.layout, *id)
                                    .is_some_and(|control| !control_is_disabled(control))
                            })
                        } else {
                            None
                        };
                    if let Some((control_id, is_button)) = hit {
                        dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                        focus = Some(FocusTarget::Control(control_id));
                        if is_button {
                            let source_url = address.clone();
                            match activate_control(&mut page, control_id, &font, &address) {
                                Ok(Some(submission)) => {
                                    address = submission.target.to_string();
                                    form_navigation = Some((source_url, submission));
                                    should_navigate = true;
                                }
                                Ok(None) => {}
                                Err(error) => status = format!("Form not submitted · {error}"),
                            }
                        }
                    } else if let Some((label_id, control_id)) = label_hit {
                        dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                        focus = Some(FocusTarget::Control(control_id));
                        let source_url = address.clone();
                        match activate_label(&mut page, label_id, control_id, &font, &address) {
                            Ok(Some(submission)) => {
                                address = submission.target.to_string();
                                form_navigation = Some((source_url, submission));
                                should_navigate = true;
                            }
                            Ok(None) => {}
                            Err(error) => status = format!("Form not submitted · {error}"),
                        }
                    } else if let Some((target_node, _)) =
                        hit_link_target(&current.layout, mx, doc_y)
                    {
                        if let Some(link_id) = anchor_link_ancestor(&current.document, target_node)
                        {
                            dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                            focus = Some(FocusTarget::Link(link_id));
                            if let Some(activation) = activate_link(&mut page, link_id, &font) {
                                match activation {
                                    LinkActivation::Navigate(target) => {
                                        address = target;
                                        should_navigate = true;
                                    }
                                    LinkActivation::ScrollTo(y) => scroll_y = y,
                                }
                            }
                        }
                    } else if let Some(target_node) =
                        hit_tabindex_element(&current.layout, &current.document, mx, doc_y)
                    {
                        dirty_input = blur_control(&mut page, focus, dirty_input, &font);
                        focus = Some(FocusTarget::Element(target_node));
                    }
                }
            }
            previous_left = left;
        }

        if go_back {
            if let Some(index) = history_index.filter(|&i| i > 0) {
                history_index = Some(index - 1);
                address = history[index - 1].clone();
                should_navigate = true;
                should_reload = true;
            }
        }
        if go_forward {
            if let Some(index) = history_index.filter(|&i| i + 1 < history.len()) {
                history_index = Some(index + 1);
                address = history[index + 1].clone();
                should_navigate = true;
                should_reload = true;
            }
        }
        if let Some(target) = page
            .as_mut()
            .and_then(|current| current.script_context.take_navigation_request())
        {
            address = target;
            form_navigation = None;
            should_navigate = true;
            should_reload = false;
        }
        if should_reload {
            should_navigate = true;
        }
        if should_navigate {
            dirty_input = blur_control(&mut page, focus, dirty_input, &font);
            address = normalize_input(&address);
            let loaded_page = match form_navigation.as_ref().filter(|_| !should_reload) {
                Some((source_url, submission)) => {
                    load_page_from_form(submission, source_url, WIDTH as f32, &font)
                }
                None => load_page(&address, WIDTH as f32, &font),
            };
            match loaded_page {
                Ok(current) => {
                    address = current.url.clone();
                    status = current.status.clone();
                    if !should_reload {
                        if let Some(index) = history_index {
                            history.truncate(index + 1);
                        }
                        if history.last() != Some(&current.url) {
                            history.push(current.url.clone());
                        }
                        history_index = history.len().checked_sub(1);
                    }
                    page = Some(current);
                }
                Err(_) => {
                    page = None;
                    status = "Could not load page · check the address and connection".to_string();
                }
            }
            focus = None;
            address_selected = false;
            scroll_y = 0.0;
            last_dispatched_scroll_y = 0.0;
        }

        sync_document_focus_from_shell(&mut page, focus, &font);
        let mut frame = Frame::new(WIDTH, HEIGHT, 0x00f4_f5f7);
        fill_rect(&mut frame, 0, 0, WIDTH, CHROME, 0x00eb_edf0);
        paint::draw_text(&mut frame, "<", 13.0, 15.0, 20.0, 0x0039_4149, &font);
        paint::draw_text(&mut frame, ">", 48.0, 15.0, 20.0, 0x0039_4149, &font);
        paint::draw_text(&mut frame, "R", 91.0, 17.0, 16.0, 0x0039_4149, &font);
        fill_rect(
            &mut frame,
            132,
            8,
            WIDTH - 145,
            36,
            if focus == Some(FocusTarget::Address) {
                0x00ff_ffff
            } else {
                0x00fa_fafb
            },
        );
        stroke_rect(
            &mut frame,
            132,
            8,
            WIDTH - 145,
            36,
            if focus == Some(FocusTarget::Address) {
                0x0048_7de8
            } else {
                0x00c9_cdd2
            },
        );
        let selected_address = focus == Some(FocusTarget::Address) && address_selected;
        if selected_address && !address.is_empty() {
            let selection_width = address
                .chars()
                .map(|ch| font.advance(ch, 16.0, FontFamily::SansSerif).max(0.0))
                .sum::<f32>()
                .ceil() as usize;
            fill_rect(
                &mut frame,
                144,
                13,
                selection_width.min(WIDTH.saturating_sub(158)),
                22,
                0x0048_7de8,
            );
        }
        paint::draw_text(
            &mut frame,
            &address,
            144.0,
            16.0,
            16.0,
            if selected_address {
                0x00ff_ffff
            } else {
                0x0023_2930
            },
            &font,
        );

        let viewport_h = HEIGHT.saturating_sub(CHROME);
        let mut viewport = Frame::new(WIDTH, viewport_h, 0x00ff_ffff);
        if let Some(current) = page.as_mut() {
            let max_scroll = (current.layout.rect.height - viewport_h as f32).max(0.0);
            scroll_y = scroll_y.clamp(0.0, max_scroll);
            if (scroll_y - last_dispatched_scroll_y).abs() > f32::EPSILON {
                last_dispatched_scroll_y = scroll_y;
                let event = current
                    .script_context
                    .dispatch_viewport_scroll_event(&mut current.document, scroll_y);
                if event.executed > 0 {
                    relayout_page(current, &font, WIDTH as f32);
                    let max_scroll = (current.layout.rect.height - viewport_h as f32).max(0.0);
                    scroll_y = scroll_y.clamp(0.0, max_scroll);
                }
                if event.timeouts > 0 {
                    status =
                        "Page scroll handler interrupted · execution limit reached".to_string();
                } else if let Some(error) = event.errors.first() {
                    status = format!(
                        "Page scroll handler error · {}",
                        error.chars().take(160).collect::<String>()
                    );
                }
            }
            paint::paint_with_images(
                &current.layout,
                &mut viewport,
                scroll_y,
                &font,
                &current.images,
            );
            if let Some(
                FocusTarget::Control(id) | FocusTarget::Link(id) | FocusTarget::Element(id),
            ) = focus
            {
                if let Some(target) = find_layout_node(&current.layout, id) {
                    draw_focus_outline(&mut viewport, target.rect, scroll_y);
                }
            }
            let count = viewport
                .pixels
                .len()
                .min(frame.pixels.len().saturating_sub(CHROME * WIDTH));
            frame.pixels[CHROME * WIDTH..CHROME * WIDTH + count]
                .copy_from_slice(&viewport.pixels[..count]);
            window.set_title(&format!("{} — Kiln Browser", current.title));
        } else {
            paint::draw_text(
                &mut viewport,
                "This page could not be displayed.",
                28.0,
                32.0,
                20.0,
                0x0060_2020,
                &font,
            );
            paint::draw_text(&mut viewport, &status, 28.0, 70.0, 15.0, 0x0047_4e57, &font);
            let count = viewport
                .pixels
                .len()
                .min(frame.pixels.len().saturating_sub(CHROME * WIDTH));
            frame.pixels[CHROME * WIDTH..CHROME * WIDTH + count]
                .copy_from_slice(&viewport.pixels[..count]);
        }
        fill_rect(&mut frame, 0, HEIGHT - 22, WIDTH, 22, 0x00f4_f5f7);
        paint::draw_text(
            &mut frame,
            &status,
            12.0,
            (HEIGHT - 20) as f32,
            11.0,
            0x005c_6670,
            &font,
        );
        window
            .update_with_buffer(&frame.pixels, WIDTH, HEIGHT)
            .map_err(|e| format!("display update failed: {e}"))?;
    }
    Ok(())
}

fn run_check_url(address: &str, font: &Font) -> Result<(), String> {
    let page = load_page(&normalize_input(address), 800.0, font)?;
    if page
        .document
        .text_content(page.document.root)
        .trim()
        .is_empty()
    {
        return Err("response did not produce page text".into());
    }
    fn has_color(node: &LayoutBox, color: u32) -> bool {
        (node.text.is_some() && node.style.color == color)
            || node.children.iter().any(|child| has_color(child, color))
    }
    if !has_color(&page.layout, 0xaa2211) {
        return Err("the fetched stylesheet did not reach laid-out text".into());
    }
    println!(
        "PASS: fetched {} with {} and applied the external CSS color",
        page.url, page.status
    );
    Ok(())
}

fn is_duckduckgo_html_endpoint(address: &str) -> bool {
    Url::parse(address)
        .map(|url| {
            url.host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case("html.duckduckgo.com"))
                && url.path().trim_end_matches('/') == "/html"
        })
        .unwrap_or(false)
}

fn is_duckduckgo_regular_search_url(address: &str) -> bool {
    Url::parse(address)
        .map(|url| {
            url.host_str().is_some_and(|host| {
                host.eq_ignore_ascii_case("duckduckgo.com")
                    || host.eq_ignore_ascii_case("www.duckduckgo.com")
            }) && url
                .query_pairs()
                .any(|(key, value)| key == "q" && !value.trim().is_empty())
        })
        .unwrap_or(false)
}

fn is_duckduckgo_regular_url(address: &str) -> bool {
    Url::parse(address)
        .map(|url| {
            url.host_str().is_some_and(|host| {
                host.eq_ignore_ascii_case("duckduckgo.com")
                    || host.eq_ignore_ascii_case("www.duckduckgo.com")
            })
        })
        .unwrap_or(false)
}

fn validate_duckduckgo_regular_search_page(
    requested_url: &str,
    final_url: &str,
    has_results: bool,
) -> Result<(), String> {
    if !is_duckduckgo_regular_search_url(requested_url) {
        return Ok(());
    }
    if is_duckduckgo_html_endpoint(final_url) {
        return Err("normal DuckDuckGo search fell back to its HTML-only endpoint".into());
    }
    if !is_duckduckgo_regular_url(final_url) {
        return Err("normal DuckDuckGo search left the regular DuckDuckGo site".into());
    }
    if !has_results {
        return Err("normal DuckDuckGo search did not render search-result links".into());
    }
    Ok(())
}

fn has_duckduckgo_search_results(source: &str) -> bool {
    source.contains("class=\"result__a\"")
}
fn document_has_duckduckgo_search_results(document: &Document) -> bool {
    document.elements_by_tag("a").into_iter().any(|id| {
        let legacy_result = document.attr(id, "class").is_some_and(|classes| {
            classes
                .split_ascii_whitespace()
                .any(|class_name| class_name == "result__a")
        });
        legacy_result || document_has_modern_duckduckgo_result(document, id)
    })
}

fn document_has_modern_duckduckgo_result(document: &Document, anchor: NodeId) -> bool {
    let Some(href) = document.attr(anchor, "href") else {
        return false;
    };
    if document.text_content(anchor).trim().is_empty() {
        return false;
    }
    let Ok(url) = Url::parse(href) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none_or(|host| {
            host.eq_ignore_ascii_case("duckduckgo.com")
                || host.to_ascii_lowercase().ends_with(".duckduckgo.com")
        })
    {
        return false;
    }

    let mut current = Some(anchor);
    for _ in 0..document.nodes.len() {
        let Some(id) = current else {
            return false;
        };
        if document.tag_name(id) == Some("div")
            && document.attr(id, "data-testid") == Some("web-vertical")
        {
            return true;
        }
        current = document.nodes.get(id).and_then(|node| node.parent);
    }
    false
}

fn run_check_site(address: &str, font: &Font) -> Result<(), String> {
    let page = load_page(&normalize_input(address), 800.0, font)?;
    let document_text = page.document.text_content(page.document.root);
    if !(200..300).contains(&page.http_status) {
        let response_excerpt = document_text
            .split_whitespace()
            .take(80)
            .collect::<Vec<_>>()
            .join(" ");
        let message = format!(
            "HTTP response status {} did not indicate success",
            page.http_status
        );
        return Err(if response_excerpt.is_empty() {
            message
        } else {
            format!("{message}; response text: {response_excerpt}")
        });
    }
    if page.duckduckgo_human_verification {
        return Err(
            "response is a DuckDuckGo human-verification challenge, not search results".into(),
        );
    }
    if let Err(error) =
        validate_duckduckgo_regular_search_page(address, &page.url, page.duckduckgo_search_results)
    {
        if is_duckduckgo_regular_search_url(address) {
            let excerpt = document_text
                .split_whitespace()
                .take(50)
                .collect::<Vec<_>>()
                .join(" ");
            let script_errors = page
                .script_errors
                .iter()
                .take(6)
                .map(|error| error.chars().take(4096).collect::<String>())
                .collect::<Vec<_>>()
                .join(" | ");
            return Err(format!(
                "{error}; title: {}; page status: {}; text: {}; script errors: {}",
                page.title, page.status, excerpt, script_errors
            ));
        }
        return Err(error);
    }
    if is_duckduckgo_html_endpoint(&page.url) && !page.duckduckgo_search_results {
        return Err("DuckDuckGo HTML response did not contain search-result links".into());
    }
    if document_text.trim().is_empty() {
        return Err("response did not produce page text".into());
    }
    fn has_visible_text(node: &LayoutBox) -> bool {
        node.text
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty())
            || node.children.iter().any(has_visible_text)
    }
    if !has_visible_text(&page.layout) {
        let mut message = "page text did not reach the layout tree".to_string();
        if !page.script_errors.is_empty() {
            message.push_str("; script errors: ");
            message.push_str(
                &page
                    .script_errors
                    .iter()
                    .take(4)
                    .map(|error| error.chars().take(240).collect::<String>())
                    .collect::<Vec<_>>()
                    .join(" | "),
            );
        }
        return Err(message);
    }
    let mut frame = Frame::new(800, 600, 0x00ff_ffff);
    paint::paint_with_images(&page.layout, &mut frame, 0.0, font, &page.images);
    let painted_pixels = frame
        .pixels
        .iter()
        .filter(|&&color| color != 0x00ff_ffff)
        .count();
    println!(
        "PASS: fetched {} · {} · {} DOM nodes · {:.0}px page height · {} visible RGB pixels",
        page.url,
        page.status,
        page.document.nodes.len(),
        page.layout.rect.height,
        painted_pixels,
    );
    for (index, error) in page.script_errors.iter().enumerate() {
        println!("SCRIPT ERROR {}: {}", index + 1, error);
    }
    Ok(())
}

fn load_page(address: &str, viewport_width: f32, font: &Font) -> Result<Page, String> {
    let resource = fetch_resource(address, FETCH_LIMIT)?;
    load_page_from_resource(resource, viewport_width, font)
}

fn load_page_from_form(
    submission: &forms::FormSubmission,
    current_url: &str,
    viewport_width: f32,
    font: &Font,
) -> Result<Page, String> {
    if submission.method == forms::FormMethod::Get {
        return load_page(submission.target.as_str(), viewport_width, font);
    }
    let current =
        Url::parse(current_url).map_err(|error| format!("invalid current URL: {error}"))?;
    validate_form_submission_target(&current, submission)?;
    let resource = fetch_form_resource(submission, current.scheme() == "https")?;
    load_page_from_resource(resource, viewport_width, font)
}

fn load_page_from_resource(
    mut resource: LoadedResource,
    viewport_width: f32,
    font: &Font,
) -> Result<Page, String> {
    let mut navigation_count = 0usize;
    loop {
        let mut page = load_page_from_resource_once(resource, viewport_width, font)?;
        let script_target = page.script_context.take_navigation_request();
        let refresh_target = immediate_meta_refresh_target(&page.document, &page.base_url);
        let Some(target) = script_target.or(refresh_target) else {
            return Ok(page);
        };
        if navigation_count >= MAX_CLIENT_NAVIGATIONS {
            return Err(format!(
                "page exceeded {MAX_CLIENT_NAVIGATIONS} client-side navigations"
            ));
        }
        navigation_count += 1;
        let target =
            Url::parse(&target).map_err(|error| format!("invalid navigation URL: {error}"))?;
        let target = validate_http_url(target)?;
        resource = fetch_resource(target.as_str(), FETCH_LIMIT)?;
    }
}

fn load_page_from_resource_once(
    resource: LoadedResource,
    viewport_width: f32,
    font: &Font,
) -> Result<Page, String> {
    let final_url = resource.final_url;
    let http_status = resource.status;
    let is_plain_text = resource
        .content_type
        .as_deref()
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("text/plain"));
    let mut source = if is_plain_text {
        encoding::decode_plain_text(&resource.bytes, resource.content_type.as_deref())
    } else {
        encoding::decode_html(&resource.bytes, resource.content_type.as_deref())
    };
    let duckduckgo_human_verification = source.to_ascii_lowercase().contains(
        "please complete the following challenge to confirm this search was made by a human",
    );
    let source_has_duckduckgo_search_results = has_duckduckgo_search_results(&source);
    if is_plain_text {
        source = format!("<pre>{}</pre>", escape_html(&source));
    }
    let mut document = html::parse(&source);
    let initial_base_url = resolve_document_base_url(&document, &final_url);
    let sheets_loaded = load_external_stylesheets(&mut document, initial_base_url.as_str());
    let mut script_context = if matches!(initial_base_url.scheme(), "http" | "https") {
        let document_origin =
            Url::parse(&final_url).map_err(|error| format!("invalid document URL: {error}"))?;
        let script_fetch_base = initial_base_url.clone();
        let fetch_count = Rc::new(Cell::new(0usize));
        let fetch_total_bytes = Rc::new(Cell::new(0usize));
        script::PageScript::new_with_url_and_fetcher(&final_url, move |request_url| {
            let count = fetch_count.get();
            if count >= MAX_PAGE_SCRIPT_FETCHES {
                return Err("page script fetch count limit exceeded".into());
            }
            fetch_count.set(count + 1);
            let remaining = SCRIPT_FETCH_TOTAL_LIMIT.saturating_sub(fetch_total_bytes.get());
            if remaining == 0 {
                return Err("page script fetch byte budget exceeded".into());
            }
            let response = fetch_page_script_resource(
                &document_origin,
                &script_fetch_base,
                request_url,
                SCRIPT_FETCH_RESPONSE_LIMIT.min(remaining),
            )?;
            fetch_total_bytes.set(fetch_total_bytes.get().saturating_add(response.body.len()));
            Ok(response)
        })?
    } else {
        script::PageScript::new_with_url(&final_url)?
    };
    let base_document_url = final_url.clone();
    let mut scripts = script_context.run_scripts_with_loader(&mut document, |doc, id| {
        let script_base_url = resolve_document_base_url(doc, &base_document_url);
        fetch_external_script_source(doc, id, script_base_url.as_str())
    });
    let ready = script_context.dispatch_document_content_loaded(&mut document);
    scripts.executed += ready.executed;
    scripts.skipped += ready.skipped;
    scripts.errors.extend(ready.errors);
    scripts.timeouts += ready.timeouts;
    let dynamic_ready =
        script_context.run_pending_dynamic_scripts_with_loader(&mut document, |doc, id| {
            let script_base_url = resolve_document_base_url(doc, &base_document_url);
            fetch_external_script_source(doc, id, script_base_url.as_str())
        });
    scripts.executed += dynamic_ready.executed;
    scripts.skipped += dynamic_ready.skipped;
    scripts.errors.extend(dynamic_ready.errors);
    scripts.timeouts += dynamic_ready.timeouts;
    let timers = script_context.dispatch_due_timers(&mut document);
    scripts.executed += timers.executed;
    scripts.skipped += timers.skipped;
    scripts.errors.extend(timers.errors);
    scripts.timeouts += timers.timeouts;
    let dynamic_timers =
        script_context.run_pending_dynamic_scripts_with_loader(&mut document, |doc, id| {
            let script_base_url = resolve_document_base_url(doc, &base_document_url);
            fetch_external_script_source(doc, id, script_base_url.as_str())
        });
    scripts.executed += dynamic_timers.executed;
    scripts.skipped += dynamic_timers.skipped;
    scripts.errors.extend(dynamic_timers.errors);
    scripts.timeouts += dynamic_timers.timeouts;
    let page_load = script_context.dispatch_window_load(&mut document);
    scripts.executed += page_load.executed;
    scripts.skipped += page_load.skipped;
    scripts.errors.extend(page_load.errors);
    scripts.timeouts += page_load.timeouts;
    let load_timers = script_context.dispatch_due_timers(&mut document);
    scripts.executed += load_timers.executed;
    scripts.skipped += load_timers.skipped;
    scripts.errors.extend(load_timers.errors);
    scripts.timeouts += load_timers.timeouts;
    let load_dynamic =
        script_context.run_pending_dynamic_scripts_with_loader(&mut document, |doc, id| {
            let script_base_url = resolve_document_base_url(doc, &base_document_url);
            fetch_external_script_source(doc, id, script_base_url.as_str())
        });
    scripts.executed += load_dynamic.executed;
    scripts.skipped += load_dynamic.skipped;
    scripts.errors.extend(load_dynamic.errors);
    scripts.timeouts += load_dynamic.timeouts;
    let duckduckgo_search_results =
        source_has_duckduckgo_search_results || document_has_duckduckgo_search_results(&document);
    let base_url = resolve_document_base_url(&document, &final_url);
    let images = load_images(&document, base_url.as_str(), viewport_width);
    let title = document
        .elements_by_tag("title")
        .first()
        .map(|&id| document.text_content(id).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| final_url.clone());
    let styles = css::compute_styles_for_viewport(&document, viewport_width);
    let tree =
        layout::layout_document_with_images(&document, &styles, viewport_width, font, &images);
    let images_loaded = images.values().filter(|image| image.is_some()).count();
    let images_failed = images.len().saturating_sub(images_loaded);
    let status = format!(
        "Loaded · {} nodes · {} stylesheet(s) · {} image(s) ({} unavailable) · {} redirect(s) · {} JS action(s) · {} skipped · {} errors · {} timeouts",
        document.nodes.len(),
        sheets_loaded,
        images_loaded,
        images_failed,
        resource.redirect_count,
        scripts.executed,
        scripts.skipped,
        scripts.errors.len(),
        scripts.timeouts
    );
    Ok(Page {
        url: final_url,
        http_status,
        duckduckgo_human_verification,
        duckduckgo_search_results,
        base_url,
        title,
        status,
        document,
        script_context,
        layout: tree,
        images,
        script_errors: scripts.errors,
    })
}

fn first_base_href(document: &Document) -> Option<&str> {
    let mut pending = document
        .nodes
        .get(document.root)?
        .children
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    let mut visited = vec![false; document.nodes.len()];
    while let Some(id) = pending.pop() {
        if id >= visited.len() || visited[id] {
            continue;
        }
        visited[id] = true;
        if document
            .tag_name(id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("base"))
        {
            if let Some(href) = document.attr(id, "href") {
                return Some(href);
            }
        }
        if let Some(node) = document.nodes.get(id) {
            pending.extend(node.children.iter().rev().copied());
        }
    }
    None
}

fn resolve_document_base_url(document: &Document, document_url: &str) -> Url {
    let Ok(fallback) = Url::parse(document_url) else {
        return Url::parse("about:blank").expect("about:blank is a valid fallback URL");
    };
    let Some(href) = first_base_href(document) else {
        return fallback;
    };
    let Ok(candidate) = fallback.join(href.trim()) else {
        return fallback;
    };
    let scheme_allowed = match fallback.scheme() {
        "https" => candidate.scheme() == "https",
        "http" => matches!(candidate.scheme(), "http" | "https"),
        "file" => candidate.scheme() == "file",
        _ => false,
    };
    if !scheme_allowed {
        return fallback;
    }
    match candidate.scheme() {
        "http" | "https" => validate_http_url(candidate).unwrap_or(fallback),
        "file" if candidate.username().is_empty() && candidate.password().is_none() => candidate,
        _ => fallback,
    }
}

fn immediate_meta_refresh_target(document: &Document, base_url: &Url) -> Option<String> {
    for id in document.elements_by_tag("meta") {
        if !document
            .attr(id, "http-equiv")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("refresh"))
        {
            continue;
        }
        let Some(content) = document.attr(id, "content") else {
            continue;
        };
        let Some((delay, directive)) = content.split_once(';') else {
            continue;
        };
        let Ok(delay) = delay.trim().parse::<f64>() else {
            continue;
        };
        if !delay.is_finite() || delay > 0.0 {
            continue;
        }
        let Some((name, raw_target)) = directive.split_once('=') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("url") {
            continue;
        }
        let target = raw_target
            .trim()
            .trim_matches(|character| character == '\'' || character == '"')
            .trim();
        if target.is_empty() {
            continue;
        }
        let Ok(target) = base_url.join(target) else {
            continue;
        };
        let Ok(target) = validate_http_url(target) else {
            continue;
        };
        return Some(target.to_string());
    }
    None
}

fn without_fragment(url: &Url) -> Url {
    let mut document_url = url.clone();
    document_url.set_fragment(None);
    document_url
}

fn resolve_link_target(base_url: &Url, href: &str) -> Option<Url> {
    base_url.join(href).ok()
}

fn validate_form_submission_target(
    current_url: &Url,
    submission: &forms::FormSubmission,
) -> Result<(), String> {
    if submission.method == forms::FormMethod::Post {
        if current_url.origin() != submission.target.origin() {
            return Err("POST form target must be same-origin".into());
        }
        if current_url.scheme() == "https" && submission.target.scheme() != "https" {
            return Err("HTTPS pages cannot POST form data to an insecure target".into());
        }
    }
    Ok(())
}

fn fetch_external_script_source(
    doc: &Document,
    id: NodeId,
    document_url: &str,
) -> Result<String, String> {
    let base =
        Url::parse(document_url).map_err(|error| format!("invalid document URL: {error}"))?;
    if !matches!(base.scheme(), "http" | "https") {
        return Err("external scripts are enabled only for HTTP(S) documents".into());
    }
    let src = doc
        .attr(id, "src")
        .map(str::trim)
        .filter(|src| !src.is_empty())
        .ok_or_else(|| "external script has no usable src".to_string())?;
    let target = base
        .join(src)
        .map_err(|error| format!("invalid external script URL: {error}"))?;
    let target = validate_http_url(target)?;
    let https_only = base.scheme() == "https";
    let resource = fetch_resource_with_policy(
        target.as_str(),
        script::MAX_EXTERNAL_SCRIPT_SOURCE_BYTES,
        https_only,
    )?;
    if !(200..300).contains(&resource.status) {
        return Err(format!(
            "external script fetch failed with HTTP status {}",
            resource.status
        ));
    }
    if !is_javascript_mime_type(resource.content_type.as_deref()) {
        return Err("external script response has a non-JavaScript MIME type".into());
    }
    Ok(encoding::decode_plain_text(
        &resource.bytes,
        resource.content_type.as_deref(),
    ))
}

fn fetch_page_script_resource(
    document_origin: &Url,
    base_url: &Url,
    request_url: &str,
    response_limit: usize,
) -> Result<script::BrowserFetchResponse, String> {
    let target = base_url
        .join(request_url)
        .map_err(|error| format!("invalid fetch URL: {error}"))?;
    let target = validate_http_url(target)?;
    if target.origin() != document_origin.origin() {
        return Err("cross-origin page-script fetch is blocked".into());
    }
    let https_only = document_origin.scheme() == "https";
    let resource = fetch_resource_with_origin_policy(
        target.as_str(),
        response_limit,
        https_only,
        Some(document_origin),
    )?;
    let final_url = Url::parse(&resource.final_url)
        .map_err(|error| format!("invalid fetch response URL: {error}"))?;
    if final_url.origin() != document_origin.origin() {
        return Err("cross-origin page-script fetch redirect is blocked".into());
    }
    Ok(script::BrowserFetchResponse {
        url: resource.final_url,
        status: resource.status,
        body: encoding::decode_plain_text(&resource.bytes, resource.content_type.as_deref()),
        content_type: resource.content_type,
    })
}

fn is_javascript_mime_type(content_type: Option<&str>) -> bool {
    let Some(media_type) = content_type
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim_matches(|character: char| character.is_ascii_whitespace()))
    else {
        return false;
    };
    script::is_javascript_mime_type_essence(media_type)
}

fn validate_http_url(url: Url) -> Result<Url, String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("unsupported resource URL scheme: {}", url.scheme()));
    }
    if url.host_str().is_none() {
        return Err("HTTP(S) resource URL has no host".into());
    }
    let authority = url
        .as_str()
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""))
        .unwrap_or("");
    if authority.contains('@') || !url.username().is_empty() || url.password().is_some() {
        return Err("credentials in resource URLs are not supported".into());
    }
    Ok(url)
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn resource_size_error(limit: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if limit % MIB == 0 {
        format!("resource exceeds {} MiB limit", limit / MIB)
    } else {
        format!("resource exceeds {limit} byte limit")
    }
}

fn shared_http_agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| {
        // Keep automatic redirects disabled so every Location is validated by Kiln.
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(Duration::from_secs(8))
            .redirects(0)
            .max_idle_connections(MAX_IDLE_HTTP_CONNECTIONS)
            .build()
    })
}

fn fetch_resource(address: &str, limit: usize) -> Result<LoadedResource, String> {
    fetch_resource_with_policy(address, limit, false)
}

fn fetch_resource_with_policy(
    address: &str,
    limit: usize,
    https_only: bool,
) -> Result<LoadedResource, String> {
    fetch_resource_with_origin_policy(address, limit, https_only, None)
}

fn fetch_resource_with_origin_policy(
    address: &str,
    limit: usize,
    https_only: bool,
    same_origin: Option<&Url>,
) -> Result<LoadedResource, String> {
    let initial = Url::parse(address).map_err(|e| format!("invalid resource URL: {e}"))?;
    if https_only && initial.scheme() != "https" {
        return Err("insecure resource URL blocked for HTTPS document".into());
    }
    if initial.scheme() == "file" {
        let path = initial
            .to_file_path()
            .map_err(|_| "invalid local file URL".to_string())?;
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if bytes.len() > limit {
            return Err(resource_size_error(limit));
        }
        return Ok(LoadedResource {
            bytes,
            content_type: content_type_for_file(&path),
            status: 200,
            final_url: initial.to_string(),
            redirect_count: 0,
        });
    }

    let mut current = validate_http_url(initial)?;
    if same_origin.is_some_and(|origin| current.origin() != origin.origin()) {
        return Err("cross-origin resource request blocked".into());
    }
    let agent = shared_http_agent();
    let mut redirect_count = 0;
    loop {
        let mut request = agent.get(current.as_str()).set("User-Agent", USER_AGENT);
        if current.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("duckduckgo.com")
                || host.to_ascii_lowercase().ends_with(".duckduckgo.com")
        }) {
            request = request.set("Accept-Encoding", "identity");
        }
        if let Some(cookie_header) = cookies::request_header(&current) {
            request = request.set("Cookie", &cookie_header);
        }
        let response = match request.call() {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(error) => return Err(format!("request failed: {error}")),
        };
        let response_cookies = response.all("Set-Cookie");
        cookies::store_response_cookies(&current, &response_cookies);

        if is_redirect_status(response.status()) {
            if redirect_count >= MAX_REDIRECTS {
                return Err(format!("resource exceeded {MAX_REDIRECTS} redirects"));
            }
            let location = response
                .header("Location")
                .ok_or_else(|| "redirect response has no Location header".to_string())?;
            let target = current
                .join(location)
                .map_err(|e| format!("invalid redirect Location: {e}"))?;
            let target = validate_http_url(target)?;
            if same_origin.is_some_and(|origin| target.origin() != origin.origin()) {
                return Err("cross-origin resource redirect blocked".into());
            }
            current = target;
            if https_only && current.scheme() != "https" {
                return Err("insecure resource redirect blocked for HTTPS document".into());
            }
            redirect_count += 1;
            continue;
        }

        let response_url =
            Url::parse(response.get_url()).map_err(|e| format!("invalid response URL: {e}"))?;
        let response_url = validate_http_url(response_url)?;
        if same_origin.is_some_and(|origin| response_url.origin() != origin.origin()) {
            return Err("cross-origin resource response blocked".into());
        }
        if https_only && response_url.scheme() != "https" {
            return Err("insecure resource response URL blocked for HTTPS document".into());
        }
        let status = response.status();
        let content_type = response.header("Content-Type").map(str::to_string);
        if response
            .header("Content-Length")
            .and_then(|value| value.parse::<u64>().ok())
            .is_some_and(|length| length > limit as u64)
        {
            return Err(resource_size_error(limit));
        }
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("response read failed: {e}"))?;
        if bytes.len() > limit {
            return Err(resource_size_error(limit));
        }
        return Ok(LoadedResource {
            bytes,
            content_type,
            status,
            final_url: response_url.to_string(),
            redirect_count,
        });
    }
}

fn fetch_resources_bounded(jobs: &[(String, usize, bool)]) -> Vec<Result<LoadedResource, String>> {
    let mut results = Vec::with_capacity(jobs.len());
    for batch in jobs.chunks(MAX_PARALLEL_SUBRESOURCE_FETCHES) {
        let batch_results = std::thread::scope(|scope| {
            let handles = batch
                .iter()
                .map(|(url, limit, https_only)| {
                    let url = url.clone();
                    let limit = *limit;
                    let https_only = *https_only;
                    scope.spawn(move || fetch_resource_with_policy(&url, limit, https_only))
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err("subresource fetch worker panicked".to_string()))
                })
                .collect::<Vec<_>>()
        });
        results.extend(batch_results);
    }
    results
}

fn fetch_form_resource(
    submission: &forms::FormSubmission,
    https_only: bool,
) -> Result<LoadedResource, String> {
    if submission.method != forms::FormMethod::Post {
        return Err("form transport expected a POST submission".into());
    }
    if submission.body.len() > forms::MAX_FORM_BODY_BYTES {
        return Err(format!(
            "form body exceeds {} bytes",
            forms::MAX_FORM_BODY_BYTES
        ));
    }
    let mut current = validate_http_url(submission.target.clone())?;
    if https_only && current.scheme() != "https" {
        return Err("insecure form target blocked for HTTPS document".into());
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(8))
        .redirects(0)
        .build();
    let mut method_is_post = true;
    let mut redirect_count = 0;
    loop {
        let response = if method_is_post {
            let mut request = agent
                .post(current.as_str())
                .set("User-Agent", USER_AGENT)
                .set(
                    "Content-Type",
                    "application/x-www-form-urlencoded; charset=utf-8",
                );
            if let Some(cookie_header) = cookies::request_header(&current) {
                request = request.set("Cookie", &cookie_header);
            }
            match request.send_string(&submission.body) {
                Ok(response) => response,
                Err(ureq::Error::Status(_, response)) => response,
                Err(error) => return Err(format!("form request failed: {error}")),
            }
        } else {
            let mut request = agent.get(current.as_str()).set("User-Agent", USER_AGENT);
            if let Some(cookie_header) = cookies::request_header(&current) {
                request = request.set("Cookie", &cookie_header);
            }
            match request.call() {
                Ok(response) => response,
                Err(ureq::Error::Status(_, response)) => response,
                Err(error) => return Err(format!("form redirect request failed: {error}")),
            }
        };
        let response_cookies = response.all("Set-Cookie");
        cookies::store_response_cookies(&current, &response_cookies);

        if is_redirect_status(response.status()) {
            if redirect_count >= MAX_REDIRECTS {
                return Err(format!("form response exceeded {MAX_REDIRECTS} redirects"));
            }
            let status = response.status();
            let location = response
                .header("Location")
                .ok_or_else(|| "form redirect response has no Location header".to_string())?;
            let target = current
                .join(location)
                .map_err(|error| format!("invalid form redirect Location: {error}"))?;
            current = validate_http_url(target)?;
            if https_only && current.scheme() != "https" {
                return Err("insecure form redirect blocked for HTTPS document".into());
            }
            if method_is_post {
                if !matches!(status, 301 | 302 | 303) {
                    return Err(format!(
                        "POST redirect status {status} is unsupported; only 301, 302, and 303 switch to GET"
                    ));
                }
                method_is_post = false;
            }
            redirect_count += 1;
            continue;
        }

        let response_url = Url::parse(response.get_url())
            .map_err(|error| format!("invalid form response URL: {error}"))?;
        let response_url = validate_http_url(response_url)?;
        if https_only && response_url.scheme() != "https" {
            return Err("insecure form response URL blocked for HTTPS document".into());
        }
        let status = response.status();
        if response
            .header("Content-Length")
            .and_then(|value| value.parse::<u64>().ok())
            .is_some_and(|length| length > FETCH_LIMIT as u64)
        {
            return Err(resource_size_error(FETCH_LIMIT));
        }
        let content_type = response.header("Content-Type").map(str::to_string);
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(FETCH_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("form response read failed: {error}"))?;
        if bytes.len() > FETCH_LIMIT {
            return Err(resource_size_error(FETCH_LIMIT));
        }
        return Ok(LoadedResource {
            bytes,
            content_type,
            status,
            final_url: response_url.to_string(),
            redirect_count,
        });
    }
}

fn picture_source_for_image(
    doc: &Document,
    image_id: NodeId,
    viewport_width: f32,
) -> Option<String> {
    let parent = doc.nodes.get(image_id)?.parent?;
    if doc.tag_name(parent)? != "picture" {
        return None;
    }
    let children = &doc.nodes.get(parent)?.children;
    for &child in children {
        if child == image_id {
            break;
        }
        if doc.tag_name(child) != Some("source") {
            continue;
        }
        let Some(candidate_set) = doc.attr(child, "srcset") else {
            continue;
        };
        if doc
            .attr(child, "media")
            .is_some_and(|media| !css::media_query_list_matches(media, viewport_width))
        {
            continue;
        }
        if doc
            .attr(child, "type")
            .is_some_and(|mime| !picture_type_is_supported(mime))
        {
            continue;
        }
        let sizes = doc
            .attr(child, "sizes")
            .or_else(|| doc.attr(image_id, "sizes"));
        if let Some(source) =
            srcset::select_image_source(None, Some(candidate_set), sizes, viewport_width)
        {
            return Some(source);
        }
    }
    None
}

fn picture_type_is_supported(value: &str) -> bool {
    let essence = value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/pjpeg" | "image/webp"
    )
}

fn inside_template(doc: &Document, id: usize) -> bool {
    let mut current = Some(id);
    for _ in 0..=doc.nodes.len() {
        let Some(node_id) = current else {
            return false;
        };
        if doc.tag_name(node_id) == Some("template") {
            return true;
        }
        current = doc.nodes.get(node_id).and_then(|node| node.parent);
    }
    true
}

struct ImageFetchJob {
    key: String,
    https_only: bool,
    node_ids: Vec<NodeId>,
}

fn load_images(doc: &Document, document_url: &str, viewport_width: f32) -> ImageMap {
    let mut images = ImageMap::new();
    let Ok(base) = Url::parse(document_url) else {
        return images;
    };
    let image_nodes = doc
        .elements_by_tag("img")
        .into_iter()
        .filter(|&id| !inside_template(doc, id))
        .collect::<Vec<_>>();
    let mut jobs = Vec::<ImageFetchJob>::new();
    let mut job_by_url = std::collections::HashMap::<String, usize>::new();
    let mut encoded_bytes = 0usize;
    let mut decoded_bytes = 0usize;

    for (index, id) in image_nodes.into_iter().enumerate() {
        images.insert(id, None);
        if index >= MAX_PAGE_IMAGES {
            continue;
        }
        let source = picture_source_for_image(doc, id, viewport_width).or_else(|| {
            srcset::select_image_source(
                doc.attr(id, "src"),
                doc.attr(id, "srcset"),
                doc.attr(id, "sizes"),
                viewport_width,
            )
        });
        let Some(src) = source else {
            continue;
        };
        let Ok(mut target) = base.join(&src) else {
            continue;
        };
        let https_only = base.scheme() == "https";
        let allowed = match base.scheme() {
            "file" => target.scheme() == "file",
            "http" => matches!(target.scheme(), "http" | "https"),
            "https" => target.scheme() == "https",
            _ => false,
        };
        if !allowed {
            continue;
        }
        target.set_fragment(None);
        if target.scheme() != "file" {
            let Ok(validated) = validate_http_url(target) else {
                continue;
            };
            target = validated;
        }
        let key = target.to_string();
        if let Some(&job_index) = job_by_url.get(&key) {
            jobs[job_index].node_ids.push(id);
            continue;
        }
        job_by_url.insert(key.clone(), jobs.len());
        jobs.push(ImageFetchJob {
            key,
            https_only,
            node_ids: vec![id],
        });
    }

    let mut next_job = 0;
    while next_job < jobs.len() {
        let page_remaining = MAX_PAGE_IMAGE_BYTES.saturating_sub(encoded_bytes);
        if page_remaining == 0 {
            break;
        }
        let batch_size = (page_remaining / FETCH_LIMIT)
            .max(1)
            .min(MAX_PARALLEL_SUBRESOURCE_FETCHES)
            .min(jobs.len() - next_job);
        let limit = FETCH_LIMIT.min(page_remaining);
        let end_job = next_job + batch_size;
        let requests = jobs[next_job..end_job]
            .iter()
            .map(|job| (job.key.clone(), limit, job.https_only))
            .collect::<Vec<_>>();
        let resources = fetch_resources_bounded(&requests);

        for (job, loaded) in jobs[next_job..end_job].iter().zip(resources) {
            let decoded = match loaded {
                Ok(resource) => {
                    encoded_bytes = encoded_bytes.saturating_add(resource.bytes.len());
                    let final_url_is_safe = Url::parse(&resource.final_url).is_ok_and(|url| {
                        if job.https_only {
                            url.scheme() == "https"
                        } else {
                            matches!(url.scheme(), "http" | "https" | "file")
                        }
                    });
                    if final_url_is_safe {
                        crate::image::decode_static(
                            &resource.bytes,
                            resource.content_type.as_deref(),
                            MAX_PAGE_DECODED_IMAGE_BYTES.saturating_sub(decoded_bytes),
                        )
                        .ok()
                        .map(|asset| {
                            decoded_bytes = decoded_bytes.saturating_add(asset.rgba.len());
                            Arc::new(asset)
                        })
                    } else {
                        None
                    }
                }
                Err(_) => None,
            };
            for &id in &job.node_ids {
                images.insert(id, decoded.clone());
            }
        }
        next_job = end_job;
    }
    images
}

fn content_type_for_file(path: &std::path::Path) -> Option<String> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let media_type = match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return None,
    };
    Some(media_type.to_string())
}

fn load_external_stylesheets(doc: &mut Document, base_url: &str) -> usize {
    let Some(base) = Url::parse(base_url).ok() else {
        return 0;
    };
    let links = doc
        .elements_by_tag("link")
        .into_iter()
        .filter(|&id| !inside_template(doc, id))
        .collect::<Vec<_>>();
    let mut jobs = Vec::<(usize, String, bool)>::new();
    for link in links {
        if jobs.len() >= MAX_PAGE_STYLESHEET_ATTEMPTS {
            break;
        }
        let rel = doc.attr(link, "rel").unwrap_or("");
        if !rel
            .split_ascii_whitespace()
            .any(|r| r.eq_ignore_ascii_case("stylesheet"))
        {
            continue;
        }
        let Some(href) = doc.attr(link, "href") else {
            continue;
        };
        let Ok(url) = base.join(href) else {
            continue;
        };
        let url = if base.scheme() == "file" {
            if url.scheme() != "file" {
                continue;
            }
            url
        } else {
            let Ok(url) = validate_http_url(url) else {
                continue;
            };
            url
        };
        jobs.push((link, url.to_string(), base.scheme() == "https"));
    }
    let mut loaded = 0;
    for batch in jobs.chunks(MAX_PARALLEL_SUBRESOURCE_FETCHES) {
        let requests = batch
            .iter()
            .map(|(_, url, https_only)| (url.clone(), CSS_LIMIT, *https_only))
            .collect::<Vec<_>>();
        let resources = fetch_resources_bounded(&requests);
        for ((link, _, _), resource) in batch.iter().zip(resources) {
            if loaded >= MAX_PAGE_STYLESHEETS {
                break;
            }
            let Ok(resource) = resource else {
                continue;
            };
            if !(200..300).contains(&resource.status) {
                continue;
            }
            let css =
                encoding::decode_stylesheet(&resource.bytes, resource.content_type.as_deref());
            if insert_style_after(doc, *link, &css) {
                loaded += 1;
            }
        }
        if loaded >= MAX_PAGE_STYLESHEETS {
            break;
        }
    }
    loaded
}

fn insert_style_after(doc: &mut Document, link: usize, css: &str) -> bool {
    let Some(parent) = doc.nodes.get(link).and_then(|n| n.parent) else {
        return false;
    };
    let attrs = doc
        .attr(link, "media")
        .map(|media| vec![("media".into(), media.to_string())])
        .unwrap_or_default();
    let style = doc.create(
        NodeKind::Element {
            tag: "style".into(),
        },
        attrs,
    );
    let text = doc.create(NodeKind::Text(css.to_string()), Vec::new());
    doc.append(style, text);
    let Some(position) = doc.nodes[parent].children.iter().position(|&id| id == link) else {
        return false;
    };
    doc.nodes[style].parent = Some(parent);
    doc.nodes[parent].children.insert(position + 1, style);
    true
}

fn normalize_input(input: &str) -> String {
    let text = input.trim();
    if text.is_empty() {
        return "https://example.com".to_string();
    }
    if text.starts_with("http://")
        || text.starts_with("https://")
        || text.starts_with("file://")
        || text.contains("://")
    {
        return text.to_string();
    }
    if text.starts_with("localhost") || text.starts_with("127.0.0.1") || text.starts_with("[::1]") {
        format!("http://{text}")
    } else {
        format!("https://{text}")
    }
}

#[derive(Clone, Copy)]
struct HitClip {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl HitClip {
    fn unbounded() -> Self {
        Self {
            left: f32::NEG_INFINITY,
            top: f32::NEG_INFINITY,
            right: f32::INFINITY,
            bottom: f32::INFINITY,
        }
    }

    fn contains(self, x: f32, y: f32) -> bool {
        self.left <= x && x <= self.right && self.top <= y && y <= self.bottom
    }

    fn for_children(self, node: &LayoutBox) -> Self {
        let rect = node.rect;
        Self {
            left: if node.style.overflow_x == Overflow::Clip {
                self.left.max(rect.x)
            } else {
                self.left
            },
            top: if node.style.overflow_y == Overflow::Clip {
                self.top.max(rect.y)
            } else {
                self.top
            },
            right: if node.style.overflow_x == Overflow::Clip {
                self.right.min(rect.x + rect.width)
            } else {
                self.right
            },
            bottom: if node.style.overflow_y == Overflow::Clip {
                self.bottom.min(rect.y + rect.height)
            } else {
                self.bottom
            },
        }
    }
}

fn hit_link(node: &LayoutBox, x: f32, y: f32) -> Option<String> {
    hit_link_in_clip(node, x, y, HitClip::unbounded())
}

fn hit_link_in_clip(node: &LayoutBox, x: f32, y: f32, clip: HitClip) -> Option<String> {
    hit_link_target_in_clip(node, x, y, clip).map(|(_, href)| href)
}

fn hit_link_target(node: &LayoutBox, x: f32, y: f32) -> Option<(NodeId, String)> {
    hit_link_target_in_clip(node, x, y, HitClip::unbounded())
}

fn hit_link_target_in_clip(
    node: &LayoutBox,
    x: f32,
    y: f32,
    clip: HitClip,
) -> Option<(NodeId, String)> {
    if node.style.display == model::Display::None || !clip.contains(x, y) {
        return None;
    }
    let child_clip = clip.for_children(node);
    for child in node.children.iter().rev() {
        if let Some(target) = hit_link_target_in_clip(child, x, y, child_clip) {
            return Some(target);
        }
    }
    if node.style.visibility != model::Visibility::Visible
        || node.style.pointer_events == model::PointerEvents::None
    {
        return None;
    }
    let rect = node.rect;
    if paint::rounded_border_box_contains(rect, node.style.border_radius, x, y) {
        node.link.clone().map(|href| (node.node, href))
    } else {
        None
    }
}

fn hit_tabindex_element(node: &LayoutBox, document: &Document, x: f32, y: f32) -> Option<NodeId> {
    hit_tabindex_element_in_clip(node, document, x, y, HitClip::unbounded())
}

fn hit_tabindex_element_in_clip(
    node: &LayoutBox,
    document: &Document,
    x: f32,
    y: f32,
    clip: HitClip,
) -> Option<NodeId> {
    if node.style.display == model::Display::None || !clip.contains(x, y) {
        return None;
    }
    let child_clip = clip.for_children(node);
    for child in node.children.iter().rev() {
        if let Some(target) = hit_tabindex_element_in_clip(child, document, x, y, child_clip) {
            return Some(target);
        }
    }
    if node.style.visibility != model::Visibility::Visible
        || node.style.pointer_events == model::PointerEvents::None
        || node.control.is_some()
        || document.tag_name(node.node) == Some("a") && document.attr(node.node, "href").is_some()
    {
        return None;
    }
    let explicitly_sequential = document
        .attr(node.node, "tabindex")
        .is_some_and(is_sequential_tabindex);
    if explicitly_sequential
        && paint::rounded_border_box_contains(node.rect, node.style.border_radius, x, y)
    {
        Some(node.node)
    } else {
        None
    }
}

fn anchor_link_ancestor(document: &Document, node: NodeId) -> Option<NodeId> {
    let mut current = Some(node);
    for _ in 0..=document.nodes.len() {
        let id = current?;
        if document.tag_name(id) == Some("a") && document.attr(id, "href").is_some() {
            return Some(id);
        }
        current = document.nodes.get(id).and_then(|entry| entry.parent);
    }
    None
}

fn hit_control(node: &LayoutBox, x: f32, y: f32) -> Option<&LayoutBox> {
    hit_control_in_clip(node, x, y, HitClip::unbounded())
}

fn hit_control_in_clip<'a>(
    node: &'a LayoutBox,
    x: f32,
    y: f32,
    clip: HitClip,
) -> Option<&'a LayoutBox> {
    if node.style.display == model::Display::None || !clip.contains(x, y) {
        return None;
    }
    let child_clip = clip.for_children(node);
    for child in node.children.iter().rev() {
        if let Some(control) = hit_control_in_clip(child, x, y, child_clip) {
            return Some(control);
        }
    }
    if node.style.visibility != model::Visibility::Visible
        || node.style.pointer_events == model::PointerEvents::None
    {
        return None;
    }
    let rect = node.rect;
    if node.control.is_some()
        && paint::rounded_border_box_contains(rect, node.style.border_radius, x, y)
    {
        Some(node)
    } else {
        None
    }
}

fn hit_label_control(
    root: &LayoutBox,
    layout: &LayoutBox,
    document: &Document,
    x: f32,
    y: f32,
) -> Option<(NodeId, NodeId)> {
    hit_label_control_in_clip(root, layout, document, x, y, HitClip::unbounded())
}

fn hit_label_control_in_clip(
    root: &LayoutBox,
    layout: &LayoutBox,
    document: &Document,
    x: f32,
    y: f32,
    clip: HitClip,
) -> Option<(NodeId, NodeId)> {
    if layout.style.display == model::Display::None || !clip.contains(x, y) {
        return None;
    }
    let child_clip = clip.for_children(layout);
    for child in layout.children.iter().rev() {
        if let Some(id) = hit_label_control_in_clip(root, child, document, x, y, child_clip) {
            return Some(id);
        }
    }
    if layout.style.visibility != model::Visibility::Visible
        || layout.style.pointer_events == model::PointerEvents::None
    {
        return None;
    }
    if document.tag_name(layout.node) != Some("label") {
        return None;
    }
    let rect = layout.rect;
    if !paint::rounded_border_box_contains(rect, layout.style.border_radius, x, y) {
        return None;
    }
    let associated = label_associated_control(document, layout.node)?;
    find_control_in(root, associated).map(|control| (layout.node, control.node))
}

fn label_associated_control(document: &Document, label: NodeId) -> Option<NodeId> {
    if let Some(for_id) = document.attr(label, "for") {
        let target = document
            .nodes
            .iter()
            .enumerate()
            .find_map(|(id, _)| (document.attr(id, "id") == Some(for_id)).then_some(id))?;
        return is_labelable(document, target).then_some(target);
    }
    let mut stack = document
        .nodes
        .get(label)
        .map(|node| node.children.iter().rev().copied().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut visited = vec![false; document.nodes.len()];
    while let Some(id) = stack.pop() {
        if id >= document.nodes.len() || visited[id] {
            continue;
        }
        visited[id] = true;
        if is_labelable(document, id) {
            return Some(id);
        }
        for &child in document.nodes[id].children.iter().rev() {
            stack.push(child);
        }
    }
    None
}

fn is_labelable(document: &Document, id: NodeId) -> bool {
    match document.tag_name(id) {
        Some("textarea" | "select" | "button") => true,
        Some("input") => !document
            .attr(id, "type")
            .unwrap_or("text")
            .eq_ignore_ascii_case("hidden"),
        _ => false,
    }
}

fn control_is_disabled(node: &LayoutBox) -> bool {
    matches!(
        node.control,
        Some(
            ControlKind::TextInput { disabled: true }
                | ControlKind::Textarea { disabled: true }
                | ControlKind::Select { disabled: true }
                | ControlKind::Button { disabled: true }
                | ControlKind::Checkbox { disabled: true, .. }
                | ControlKind::Radio { disabled: true, .. }
        )
    )
}

fn find_control_in(node: &LayoutBox, id: usize) -> Option<&LayoutBox> {
    if node.style.display == model::Display::None {
        return None;
    }
    if node.node == id
        && node.control.is_some()
        && node.style.visibility == model::Visibility::Visible
    {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_control_in(child, id))
}

fn find_layout_node(node: &LayoutBox, id: NodeId) -> Option<&LayoutBox> {
    if node.style.display == model::Display::None {
        return None;
    }
    if node.node == id && node.style.visibility == model::Visibility::Visible {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_layout_node(child, id))
}

fn draw_focus_outline(frame: &mut Frame, rect: Rect, scroll_y: f32) {
    let left_f = rect.x.floor();
    let right_f = (rect.x + rect.width).ceil();
    let top_f = (rect.y - scroll_y).floor();
    let bottom_f = (rect.y - scroll_y + rect.height).ceil();
    if right_f <= 0.0
        || bottom_f <= 0.0
        || left_f >= frame.width as f32
        || top_f >= frame.height as f32
    {
        return;
    }
    let left = left_f.max(0.0) as usize;
    let top = top_f.max(0.0) as usize;
    let right = right_f.min(frame.width as f32) as usize;
    let bottom = bottom_f.min(frame.height as f32) as usize;
    stroke_rect(
        frame,
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
        0x0048_7de8,
    );
}

fn is_negative_tabindex(value: &str) -> bool {
    let value = value.trim();
    let Some(digits) = value.strip_prefix('-') else {
        return false;
    };
    !digits.is_empty()
        && digits.bytes().all(|digit| digit.is_ascii_digit())
        && digits.bytes().any(|digit| digit != b'0')
}

fn is_zero_tabindex(value: &str) -> bool {
    let value = value.trim();
    let digits = value
        .strip_prefix('+')
        .or_else(|| value.strip_prefix('-'))
        .unwrap_or(value);
    !digits.is_empty()
        && digits.bytes().all(|digit| digit.is_ascii_digit())
        && digits.bytes().all(|digit| digit == b'0')
}

fn positive_tabindex_value(value: &str) -> Option<String> {
    let value = value.trim();
    let digits = value.strip_prefix('+').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let significant = digits.trim_start_matches('0');
    (!significant.is_empty()).then(|| significant.to_owned())
}

fn is_sequential_tabindex(value: &str) -> bool {
    is_zero_tabindex(value) || positive_tabindex_value(value).is_some()
}

fn collect_focusable(node: &LayoutBox, document: &Document, out: &mut Vec<FocusTarget>) {
    if node.style.display != model::Display::None {
        let sequentially_excluded = document
            .attr(node.node, "tabindex")
            .is_some_and(is_negative_tabindex);
        if node.style.visibility == model::Visibility::Visible && !sequentially_excluded {
            if node.control.as_ref().is_some_and(|control| match control {
                ControlKind::TextInput { disabled }
                | ControlKind::Textarea { disabled }
                | ControlKind::Select { disabled }
                | ControlKind::Button { disabled }
                | ControlKind::Checkbox { disabled, .. }
                | ControlKind::Radio { disabled, .. } => !disabled,
            }) {
                out.push(FocusTarget::Control(node.node));
            } else if document.tag_name(node.node) == Some("a")
                && document.attr(node.node, "href").is_some()
            {
                out.push(FocusTarget::Link(node.node));
            } else if node.control.is_none()
                && document
                    .attr(node.node, "tabindex")
                    .is_some_and(is_sequential_tabindex)
            {
                out.push(FocusTarget::Element(node.node));
            }
        }
        for child in &node.children {
            collect_focusable(child, document, out);
        }
    }
}

fn next_focus_target(
    page: Option<&Page>,
    current: Option<FocusTarget>,
    reverse: bool,
) -> Option<FocusTarget> {
    let page = page?;
    let mut targets = Vec::new();
    collect_focusable(&page.layout, &page.document, &mut targets);
    let positive_value = |target: FocusTarget| match target {
        FocusTarget::Control(id) | FocusTarget::Link(id) | FocusTarget::Element(id) => page
            .document
            .attr(id, "tabindex")
            .and_then(positive_tabindex_value),
        FocusTarget::Address => None,
    };
    let mut ordered = targets
        .into_iter()
        .map(|target| (target, positive_value(target)))
        .collect::<Vec<_>>();
    // Stable sorting keeps equal positive values and zero/default values in tree order.
    ordered.sort_by(|(_, left), (_, right)| match (left, right) {
        (Some(left), Some(right)) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    let targets = ordered
        .into_iter()
        .map(|(target, _)| target)
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return None;
    }
    let index =
        current.and_then(|target| targets.iter().position(|&candidate| candidate == target));
    let next = if reverse {
        index.map_or(targets.len() - 1, |i| {
            i.checked_sub(1).unwrap_or(targets.len() - 1)
        })
    } else {
        index.map_or(0, |i| (i + 1) % targets.len())
    };
    Some(targets[next])
}

fn edit_input(page: &mut Option<Page>, id: usize, edit: impl FnOnce(&mut String)) -> bool {
    let Some(page) = page.as_mut() else {
        return false;
    };
    if !matches!(page.document.tag_name(id), Some("input" | "textarea")) {
        return false;
    }
    let mut value = page.document.control_value(id);
    edit(&mut value);
    if value.len() > MAX_USER_INPUT_BYTES {
        let mut boundary = MAX_USER_INPUT_BYTES;
        while !value.is_char_boundary(boundary) {
            boundary -= 1;
        }
        value.truncate(boundary);
    }
    page.document.set_control_value(id, value)
}

fn append_control_character(page: &mut Option<Page>, id: usize, character: char) -> bool {
    if character.is_control() {
        return false;
    }
    edit_input(page, id, |value| {
        if value.len() + character.len_utf8() <= MAX_USER_INPUT_BYTES {
            value.push(character);
        }
    })
}

fn dispatch_input(page: &mut Page, id: usize, font: &Font) {
    let _ = page
        .script_context
        .dispatch_event(&mut page.document, id, "input");
    relayout_page(page, font, WIDTH as f32);
}

fn input_type(doc: &Document, id: NodeId) -> String {
    forms::normalized_input_type(doc, id)
}

fn is_submit_button(doc: &Document, id: NodeId) -> bool {
    match doc.tag_name(id) {
        Some("button") => !matches!(
            doc.attr(id, "type")
                .unwrap_or("submit")
                .to_ascii_lowercase()
                .as_str(),
            "button" | "reset"
        ),
        Some("input") => input_type(doc, id) == "submit",
        _ => false,
    }
}

fn set_checked(doc: &mut Document, id: NodeId, checked: bool) -> bool {
    let Some(node) = doc.nodes.get_mut(id) else {
        return false;
    };
    let was_checked = node
        .attrs
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("checked"));
    if was_checked == checked {
        return false;
    }
    if checked {
        node.attrs.push(("checked".into(), String::new()));
    } else {
        node.attrs
            .retain(|(name, _)| !name.eq_ignore_ascii_case("checked"));
    }
    true
}

fn activate_radio(doc: &mut Document, id: NodeId) -> bool {
    if doc.attr(id, "checked").is_some() {
        return false;
    }
    let name = doc
        .attr(id, "name")
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let owners = forms::form_owner_map(doc);
    let owner = owners.get(id).copied().flatten();
    if let Some(name) = name {
        let group = (0..doc.nodes.len())
            .filter(|&other| {
                other != id
                    && doc.tag_name(other) == Some("input")
                    && input_type(doc, other) == "radio"
                    && doc.attr(other, "name") == Some(name.as_str())
                    && owners.get(other).copied().flatten() == owner
            })
            .collect::<Vec<_>>();
        for other in group {
            set_checked(doc, other, false);
        }
    }
    set_checked(doc, id, true)
}

fn default_submitter(doc: &Document, form: NodeId) -> Option<NodeId> {
    forms::controls_owned_by(doc, form)
        .into_iter()
        .find(|&id| !doc.is_disabled_form_control(id) && is_submit_button(doc, id))
}

fn submit_form(
    page: &mut Page,
    form: NodeId,
    submitter: Option<NodeId>,
    font: &Font,
    current_url: &str,
) -> Result<Option<forms::FormSubmission>, String> {
    if page.document.tag_name(form) != Some("form") {
        return Ok(None);
    }
    let bypass_validation = page.document.attr(form, "novalidate").is_some()
        || submitter.is_some_and(|id| page.document.attr(id, "formnovalidate").is_some());
    if !bypass_validation {
        if let Err(error) = forms::validate_form(&page.document, form) {
            for id in forms::invalid_control_ids(&page.document, form) {
                let _ = page
                    .script_context
                    .dispatch_event(&mut page.document, id, "invalid");
            }
            relayout_page(page, font, WIDTH as f32);
            return Err(error);
        }
    }
    let report = page
        .script_context
        .dispatch_event(&mut page.document, form, "submit");
    if report.default_prevented {
        return Ok(None);
    }
    let current =
        Url::parse(current_url).map_err(|error| format!("invalid current URL: {error}"))?;
    let submission = forms::construct_submission_with_base(
        &page.document,
        form,
        &current,
        &page.base_url,
        submitter,
    )?;
    validate_form_submission_target(&current, &submission)?;
    Ok(Some(submission))
}

fn submit_from_text_control(
    page: &mut Option<Page>,
    id: NodeId,
    font: &Font,
    current_url: &str,
) -> Result<Option<forms::FormSubmission>, String> {
    let Some(current) = page.as_ref() else {
        return Ok(None);
    };
    let Some(form) = forms::form_owner(&current.document, id) else {
        return Ok(None);
    };
    let submitter = default_submitter(&current.document, form);
    if let Some(submitter) = submitter {
        activate_control(page, submitter, font, current_url)
    } else if let Some(current) = page.as_mut() {
        let target = submit_form(current, form, None, font, current_url)?;
        relayout_page(current, font, WIDTH as f32);
        Ok(target)
    } else {
        Ok(None)
    }
}

fn activate_label(
    page: &mut Option<Page>,
    label: NodeId,
    control: NodeId,
    font: &Font,
    current_url: &str,
) -> Result<Option<forms::FormSubmission>, String> {
    let Some(current) = page.as_mut() else {
        return Ok(None);
    };
    let click = current
        .script_context
        .dispatch_event(&mut current.document, label, "click");
    if click.default_prevented {
        relayout_page(current, font, WIDTH as f32);
        return Ok(None);
    }
    activate_control(page, control, font, current_url)
}

fn activate_link(page: &mut Option<Page>, id: NodeId, font: &Font) -> Option<LinkActivation> {
    let current = page.as_mut()?;
    let click = current
        .script_context
        .dispatch_event(&mut current.document, id, "click");
    relayout_page(current, font, WIDTH as f32);
    if click.default_prevented {
        return None;
    }
    let href = current.document.attr(id, "href")?.to_owned();
    let target = resolve_link_target(&current.base_url, &href)?;
    let document_url = Url::parse(&current.url).ok()?;
    if target.fragment().is_some() && without_fragment(&target) == without_fragment(&document_url) {
        let fragment = target.fragment().unwrap_or_default();
        if fragment.is_empty() {
            return Some(LinkActivation::ScrollTo(0.0));
        }
        if let Some(y) = fragment_y(&current.document, &current.layout, fragment) {
            return Some(LinkActivation::ScrollTo(y.max(0.0)));
        }
    }
    Some(LinkActivation::Navigate(target.to_string()))
}

fn activate_control(
    page: &mut Option<Page>,
    id: NodeId,
    font: &Font,
    current_url: &str,
) -> Result<Option<forms::FormSubmission>, String> {
    let Some(page) = page.as_mut() else {
        return Ok(None);
    };
    let Some(control) = find_control_in(&page.layout, id).and_then(|node| node.control.clone())
    else {
        return Ok(None);
    };
    let disabled = matches!(
        control,
        ControlKind::TextInput { disabled: true }
            | ControlKind::Textarea { disabled: true }
            | ControlKind::Select { disabled: true }
            | ControlKind::Button { disabled: true }
            | ControlKind::Checkbox { disabled: true, .. }
            | ControlKind::Radio { disabled: true, .. }
    );
    if disabled {
        return Ok(None);
    }

    let click = page
        .script_context
        .dispatch_event(&mut page.document, id, "click");
    if click.default_prevented {
        relayout_page(page, font, WIDTH as f32);
        return Ok(None);
    }

    let target = match control {
        ControlKind::Checkbox { .. } => {
            let checked = page.document.attr(id, "checked").is_some();
            if set_checked(&mut page.document, id, !checked) {
                let _ = page
                    .script_context
                    .dispatch_event(&mut page.document, id, "input");
                let _ = page
                    .script_context
                    .dispatch_event(&mut page.document, id, "change");
            }
            None
        }
        ControlKind::Radio { .. } => {
            if activate_radio(&mut page.document, id) {
                let _ = page
                    .script_context
                    .dispatch_event(&mut page.document, id, "input");
                let _ = page
                    .script_context
                    .dispatch_event(&mut page.document, id, "change");
            }
            None
        }
        ControlKind::Button { .. } if is_submit_button(&page.document, id) => {
            let form = forms::form_owner(&page.document, id);
            if let Some(form) = form {
                submit_form(page, form, Some(id), font, current_url)?
            } else {
                None
            }
        }
        ControlKind::TextInput { .. }
        | ControlKind::Textarea { .. }
        | ControlKind::Select { .. }
        | ControlKind::Button { .. } => None,
    };
    relayout_page(page, font, WIDTH as f32);
    Ok(target)
}

fn blur_control(
    page: &mut Option<Page>,
    focus: Option<FocusTarget>,
    dirty: bool,
    font: &Font,
) -> bool {
    if dirty {
        if let (Some(page), Some(FocusTarget::Control(id))) = (page.as_mut(), focus) {
            if find_control_in(&page.layout, id).is_some_and(|node| {
                matches!(
                    node.control,
                    Some(ControlKind::TextInput { .. } | ControlKind::Textarea { .. })
                )
            }) {
                let _ = page
                    .script_context
                    .dispatch_event(&mut page.document, id, "change");
                relayout_page(page, font, WIDTH as f32);
            }
        }
    }
    false
}

fn relayout_page(page: &mut Page, font: &Font, viewport_width: f32) {
    let styles = css::compute_styles_for_viewport(&page.document, viewport_width);
    page.layout = layout::layout_document_with_images(
        &page.document,
        &styles,
        viewport_width,
        font,
        &page.images,
    );
}

fn sync_document_focus_from_shell(
    page: &mut Option<Page>,
    focus: Option<FocusTarget>,
    font: &Font,
) -> bool {
    let focused_element = match focus {
        Some(FocusTarget::Control(id) | FocusTarget::Link(id) | FocusTarget::Element(id)) => {
            Some(id)
        }
        Some(FocusTarget::Address) | None => None,
    };
    let Some(page) = page.as_mut() else {
        return false;
    };
    if !page.document.set_focused_element(focused_element) {
        return false;
    }
    relayout_page(page, font, WIDTH as f32);
    true
}

fn fragment_y(doc: &Document, root: &LayoutBox, id: &str) -> Option<f32> {
    let node = doc.nodes.iter().enumerate().find_map(|(i, n)| {
        if matches!(n.kind, NodeKind::Element { .. }) && doc.attr(i, "id") == Some(id) {
            Some(i)
        } else {
            None
        }
    })?;
    fn find(layout: &LayoutBox, id: usize) -> Option<f32> {
        if layout.node == id {
            return Some(layout.rect.y);
        }
        layout.children.iter().find_map(|c| find(c, id))
    }
    find(root, node)
}

fn fill_rect(frame: &mut Frame, x: usize, y: usize, w: usize, h: usize, color: u32) {
    let right = x.saturating_add(w).min(frame.width);
    let bottom = y.saturating_add(h).min(frame.height);
    for row in y.min(frame.height)..bottom {
        let start = row * frame.width + x.min(frame.width);
        let end = row * frame.width + right;
        for pixel in &mut frame.pixels[start..end] {
            *pixel = color & 0x00ff_ffff;
        }
    }
}

fn stroke_rect(frame: &mut Frame, x: usize, y: usize, w: usize, h: usize, color: u32) {
    if w == 0 || h == 0 {
        return;
    }
    fill_rect(frame, x, y, w, 1, color);
    fill_rect(frame, x, y.saturating_add(h - 1), w, 1, color);
    fill_rect(frame, x, y, 1, h, color);
    fill_rect(frame, x.saturating_add(w - 1), y, 1, h, color);
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::JoinHandle;

    #[test]
    fn address_selection_replaces_text_and_backspace_clears_it() {
        let mut address = "https://example.com/old".to_string();
        let mut selected = true;
        assert!(append_address_character('d', &mut address, &mut selected));
        assert_eq!(address, "d");
        assert!(!selected);

        edit_address_input(Key::A, true, &mut address, &mut selected);
        assert_eq!(address, "d");
        assert!(selected);
        edit_address_input(Key::Backspace, false, &mut address, &mut selected);
        assert!(address.is_empty());
        assert!(!selected);
    }

    #[test]
    fn immediate_meta_refresh_resolves_http_targets_and_rejects_delayed_or_script_urls() {
        let base = Url::parse("https://www.example.test/current/page").unwrap();
        let immediate = html::parse(
            r#"<base href="/assets/"><meta http-equiv="ReFrEsH" content="0; URL='../retry?sei=abc'">"#,
        );
        assert_eq!(
            immediate_meta_refresh_target(&immediate, &base),
            Some("https://www.example.test/retry?sei=abc".to_string())
        );

        let delayed = html::parse(r#"<meta http-equiv="refresh" content="2;url=/later">"#);
        assert_eq!(immediate_meta_refresh_target(&delayed, &base), None);

        let unsafe_target =
            html::parse(r#"<meta http-equiv="refresh" content="0;url=javascript:alert(1)">"#);
        assert_eq!(immediate_meta_refresh_target(&unsafe_target, &base), None);
    }

    #[test]
    fn callback_text_is_kept_and_enter_submits_the_duckduckgo_search_form() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            r#"<form method="post" action="/html/"><input id="query" type="search" name="q"><input type="submit" name="b" value=""></form>"#,
            &font,
        ));
        let query = node_with_id(&page.as_ref().unwrap().document, "query");
        let queue = InputQueue::default();
        let mut callback = BrowserInputCallback::new(queue.clone());
        let phrase = "sydney weather bureau of meteorology";
        for character in phrase.chars() {
            callback.add_char(character as u32);
        }
        callback.set_key_state(Key::Enter, true);
        callback.set_key_state(Key::Enter, false);

        for character in queue.take_characters() {
            assert!(append_control_character(&mut page, query, character));
        }
        assert_eq!(page.as_ref().unwrap().document.control_value(query), phrase);
        assert!(queue.take_enter_press());

        let submission =
            submit_from_text_control(&mut page, query, &font, "http://example.test/html/")
                .unwrap()
                .expect("Enter should submit the search form");
        assert_eq!(submission.method, forms::FormMethod::Post);
        assert_eq!(submission.target.as_str(), "http://example.test/html/");
        assert_eq!(submission.body, "q=sydney+weather+bureau+of+meteorology&b=");
    }

    #[test]
    fn duckduckgo_enter_key_hint_submits_textarea_search_form() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            r#"<form method="get" action="/search"><textarea id="query" name="q" enterkeyhint="search" required></textarea><button type="submit">Search</button></form>"#,
            &font,
        ));
        let query = node_with_id(&page.as_ref().unwrap().document, "query");
        assert!(page
            .as_mut()
            .unwrap()
            .document
            .set_control_value(query, "what's my browser".into()));

        let submission = submit_from_text_control(&mut page, query, &font, "https://example.test/")
            .unwrap()
            .expect("search textarea should submit on Enter");
        assert_eq!(submission.target.path(), "/search");
        assert_eq!(
            submission
                .target
                .query_pairs()
                .find(|(name, _)| name == "q"),
            Some(("q".into(), "what's my browser".into()))
        );
    }

    #[test]
    fn alt_arrow_keys_map_to_history_navigation() {
        assert_eq!(
            history_key_action(Key::Left, true),
            Some(HistoryKeyAction::Back)
        );
        assert_eq!(
            history_key_action(Key::Right, true),
            Some(HistoryKeyAction::Forward)
        );
        assert_eq!(history_key_action(Key::Left, false), None);
        assert_eq!(history_key_action(Key::Up, true), None);
    }

    #[test]
    fn browser_shortcuts_map_address_reload_and_history_actions() {
        assert_eq!(
            browser_shortcut_action(Key::L, true, false),
            Some(BrowserShortcutAction::FocusAddress)
        );
        assert_eq!(
            browser_shortcut_action(Key::D, false, true),
            Some(BrowserShortcutAction::FocusAddress)
        );
        assert_eq!(
            browser_shortcut_action(Key::F6, false, false),
            Some(BrowserShortcutAction::FocusAddress)
        );
        assert_eq!(
            browser_shortcut_action(Key::R, true, false),
            Some(BrowserShortcutAction::Reload)
        );
        assert_eq!(
            browser_shortcut_action(Key::F5, false, false),
            Some(BrowserShortcutAction::Reload)
        );
        assert_eq!(
            browser_shortcut_action(Key::Left, false, true),
            Some(BrowserShortcutAction::Back)
        );
        assert_eq!(
            browser_shortcut_action(Key::Right, false, true),
            Some(BrowserShortcutAction::Forward)
        );
        assert_eq!(browser_shortcut_action(Key::L, false, false), None);
        assert_eq!(browser_shortcut_action(Key::L, true, true), None);
        assert_eq!(browser_shortcut_action(Key::F6, true, false), None);
        assert_eq!(browser_shortcut_action(Key::Left, true, true), None);
    }

    #[test]
    fn home_and_end_scroll_targets_reach_page_edges_and_bound_short_pages() {
        assert_eq!(page_scroll_edge_target(Key::Home, 1800.0, 706.0), Some(0.0));
        assert_eq!(
            page_scroll_edge_target(Key::End, 1800.0, 706.0),
            Some(1094.0)
        );
        assert_eq!(page_scroll_edge_target(Key::End, 400.0, 706.0), Some(0.0));
        assert_eq!(page_scroll_edge_target(Key::PageDown, 1800.0, 706.0), None);
    }

    #[test]
    fn default_submitter_can_be_outside_its_form() {
        let document = html::parse(
            r#"<button form="search" name="go" value="external">Search</button><form id="search"><input name="q" value="term"><button name="inside" value="internal">Inside</button></form>"#,
        );
        let form = document.elements_by_tag("form")[0];
        let submitter = default_submitter(&document, form).unwrap();
        assert_eq!(document.attr(submitter, "value"), Some("external"));
    }

    #[test]
    fn srcset_can_load_a_local_candidate_when_fallback_src_is_missing() {
        let document = html::parse(
            r#"<img src="missing.png" srcset="assets/sample.jpg 400w, assets/sample.webp 800w" sizes="50vw">"#,
        );
        let image_id = document.elements_by_tag("img")[0];
        let base = Url::from_directory_path(std::fs::canonicalize("examples").unwrap()).unwrap();
        let images = load_images(&document, base.as_str(), 800.0);
        assert!(matches!(images.get(&image_id), Some(Some(_))));
    }

    #[test]
    fn picture_uses_first_matching_supported_source_and_img_sizes_fallback() {
        let document = html::parse(
            r#"<picture><source media="(min-width: 900px)" type="image/webp" srcset="too-wide.webp 1x"><source media="(max-width: 900px)" type="image/webp" srcset="small.webp 320w, assets/sample.webp 800w"><img src="fallback.jpg" sizes="400px"></picture>"#,
        );
        let image_id = document.elements_by_tag("img")[0];
        assert_eq!(
            picture_source_for_image(&document, image_id, 800.0),
            Some("assets/sample.webp".into())
        );
    }

    #[test]
    fn picture_skips_unsupported_types_and_sources_after_the_image() {
        let document = html::parse(
            r#"<picture><source type="image/avif" srcset="unsupported.avif 1x"><source type="image/webp" srcset="selected.webp 1x"><img src="fallback.jpg"></picture>"#,
        );
        let image_id = document.elements_by_tag("img")[0];
        assert_eq!(
            picture_source_for_image(&document, image_id, 800.0),
            Some("selected.webp".into())
        );

        let document = html::parse(
            r#"<picture><img src="fallback.jpg"><source srcset="too-late.webp 1x"></picture>"#,
        );
        let image_id = document.elements_by_tag("img")[0];
        assert_eq!(picture_source_for_image(&document, image_id, 800.0), None);
    }

    #[test]
    fn picture_source_candidate_loads_from_a_local_file() {
        let document = html::parse(
            r#"<picture><source type="image/webp" srcset="assets/sample.webp 1x"><img src="missing.png" alt="local picture"></picture>"#,
        );
        let image_id = document.elements_by_tag("img")[0];
        let base = Url::from_directory_path(std::fs::canonicalize("examples").unwrap()).unwrap();
        let images = load_images(&document, base.as_str(), 800.0);
        assert!(matches!(images.get(&image_id), Some(Some(_))));
    }

    #[test]
    fn image_urls_with_different_fragments_share_one_decoded_asset() {
        let document = html::parse(
            r#"<img src="assets/sample.png#first"><img src="assets/sample.png#second">"#,
        );
        let image_ids = document.elements_by_tag("img");
        let base = Url::from_directory_path(std::fs::canonicalize("examples").unwrap()).unwrap();
        let images = load_images(&document, base.as_str(), 800.0);
        let first = images.get(&image_ids[0]).and_then(Option::as_ref).unwrap();
        let second = images.get(&image_ids[1]).and_then(Option::as_ref).unwrap();

        assert!(Arc::ptr_eq(first, second));
    }

    #[test]
    fn image_page_cap_loads_32_unique_local_images_and_skips_the_33rd() {
        let markup = (1..=33)
            .map(|index| format!("<img src='assets/sample.png?image={index}' alt='image {index}'>"))
            .collect::<String>();
        let document = html::parse(&markup);
        let image_ids = document.elements_by_tag("img");
        let base = Url::from_directory_path(std::fs::canonicalize("examples").unwrap()).unwrap();

        let images = load_images(&document, base.as_str(), 800.0);
        let loaded = image_ids
            .iter()
            .filter(|id| matches!(images.get(id), Some(Some(_))))
            .count();

        assert_eq!(loaded, 32);
        assert!(matches!(images.get(&image_ids[32]), Some(None)));
    }

    #[test]
    fn valid_image_bytes_are_decoded_even_when_http_status_is_not_ok() {
        let sample_png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/assets/sample.png"),
        )
        .unwrap();
        let (base, server) = spawn_byte_http_server(
            vec![ByteRoute {
                path: "/error-image.png".into(),
                status: 404,
                location: None,
                content_type: "image/png",
                body: sample_png,
            }],
            1,
        );
        let document = html::parse("<img src='/error-image.png'>");
        let image_id = document.elements_by_tag("img")[0];
        let images = load_images(&document, &format!("{base}/page.html"), 800.0);
        let decoded = matches!(images.get(&image_id), Some(Some(_)));
        server.join().unwrap();

        assert!(decoded, "valid image bytes from HTTP 404 must be displayed");
    }

    #[test]
    fn distinct_remote_images_fetch_in_bounded_parallel_batches() {
        let sample_png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/assets/sample.png"),
        )
        .unwrap();
        let routes = (0..6)
            .map(|index| DelayedByteRoute {
                path: format!("/image-{index}.png"),
                content_type: "image/png",
                body: sample_png.clone(),
                delay: Duration::from_millis(150),
            })
            .collect();
        let (base, server) = spawn_delayed_parallel_byte_http_server(routes);
        let markup = (0..6)
            .map(|index| format!("<img src='/image-{index}.png'>"))
            .collect::<String>();
        let document = html::parse(&markup);
        let image_ids = document.elements_by_tag("img");
        let images = load_images(&document, &format!("{base}/page.html"), 800.0);

        assert!(image_ids
            .iter()
            .all(|id| matches!(images.get(id), Some(Some(_)))));
        let max_active = server.join().unwrap();
        assert!(
            (2..=MAX_PARALLEL_SUBRESOURCE_FETCHES).contains(&max_active),
            "expected overlapping requests capped at four workers, observed {max_active}"
        );
    }

    #[test]
    fn document_base_uses_first_href_in_tree_order_and_resolves_relative_values() {
        let document = html::parse(
            r#"<html><head><base href="../assets/"><base href="https://ignored.test/"></head><body></body></html>"#,
        );
        let base = resolve_document_base_url(&document, "https://example.test/docs/page.html");
        assert_eq!(base.as_str(), "https://example.test/assets/");
    }

    #[test]
    fn hyperlinks_resolve_relative_to_the_document_base() {
        let base = Url::parse("https://example.test/assets/").unwrap();
        assert_eq!(
            resolve_link_target(&base, "../next?q=1#section")
                .unwrap()
                .as_str(),
            "https://example.test/next?q=1#section"
        );
        assert_eq!(
            resolve_link_target(&base, "https://other.test/page")
                .unwrap()
                .as_str(),
            "https://other.test/page"
        );
    }

    #[test]
    fn base_element_search_terminates_on_a_cyclic_dom_tree() {
        let mut document = Document::new();
        let container = document.create(NodeKind::Element { tag: "div".into() }, Vec::new());
        let child = document.create(NodeKind::Element { tag: "span".into() }, Vec::new());
        document.append(document.root, container);
        document.append(container, child);
        document.nodes[child].children.push(container);

        assert_eq!(first_base_href(&document), None);
    }

    #[test]
    fn invalid_document_base_values_fall_back_to_the_document_url() {
        for href in [
            "javascript:alert(1)",
            "data:text/html,not-a-base",
            "https://user:secret@example.test/assets/",
            "http://example.test/assets/",
        ] {
            let source = format!("<html><head><base href=\"{href}\"></head></html>");
            let document = html::parse(&source);
            let base = resolve_document_base_url(&document, "https://example.test/page");
            assert_eq!(base.as_str(), "https://example.test/page", "{href}");
        }

        let document = html::parse(
            r#"<html><head><base href="javascript:bad()"><base href="/good/"></head></html>"#,
        );
        assert_eq!(
            resolve_document_base_url(&document, "https://example.test/page").as_str(),
            "https://example.test/page",
            "an invalid first href must not cause a later base element to win"
        );

        let file_url = Url::from_file_path("/tmp/local-page.html").unwrap();
        let document =
            html::parse(r#"<html><head><base href="https://remote.test/"></head></html>"#);
        assert_eq!(
            resolve_document_base_url(&document, file_url.as_str()).as_str(),
            file_url.as_str(),
            "a local file must not adopt a remote resource base"
        );
    }

    #[test]
    fn stylesheet_href_resolves_against_document_base() {
        let (base, server) = spawn_http_server(
            vec![
                TestRoute {
                    path: "/docs/page".into(),
                    status: 200,
                    location: None,
                    body: r#"<html><head><base href="/assets/"><link rel="stylesheet" href="layout.css"></head><body>base test</body></html>"#.into(),
                },
                TestRoute {
                    path: "/assets/layout.css".into(),
                    status: 200,
                    location: None,
                    body: "body { color: #123456; }".into(),
                },
            ],
            2,
        );
        let font = paint::load_default_font().unwrap();
        let page = load_page(&format!("{base}/docs/page"), 800.0, &font).unwrap();
        assert!(page.status.contains("1 stylesheet(s)"));
        assert_eq!(page.base_url.as_str(), format!("{base}/assets/"));
        server.join().unwrap();
    }

    #[test]
    fn six_failed_stylesheets_do_not_block_later_valid_stylesheets() {
        let mut routes = Vec::new();
        let mut markup = String::from("<html><head>");
        for index in 0..6 {
            let path = format!("/missing-{index}.css");
            markup.push_str(&format!("<link rel='stylesheet' href='{path}'>"));
            routes.push(ByteRoute {
                path,
                status: 404,
                location: None,
                content_type: "text/css",
                body: b"#target { color: #ff0000; }".to_vec(),
            });
        }
        for (path, color) in [("/valid-one.css", "#123456"), ("/valid-two.css", "#654321")] {
            markup.push_str(&format!("<link rel='stylesheet' href='{path}'>"));
            routes.push(ByteRoute {
                path: path.into(),
                status: 200,
                location: None,
                content_type: "text/css",
                body: format!("#target {{ color: {color}; }}").into_bytes(),
            });
        }
        markup.push_str("</head><body><div id='target'>status</div></body></html>");
        let mut document = html::parse(&markup);
        let (base, server) = spawn_byte_http_server(routes, 8);

        assert_eq!(load_external_stylesheets(&mut document, &base), 2);
        server.join().unwrap();
        let target = node_with_id(&document, "target");
        assert_eq!(css::compute_styles(&document)[target].color, 0x654321);
    }

    #[test]
    fn external_stylesheets_fetch_concurrently_and_preserve_document_order() {
        let colors = [0x111111, 0x222222, 0x333333, 0x444444];
        let mut routes = Vec::new();
        let mut markup = String::from("<html><head>");
        for color in colors {
            let path = format!("/style-{color:06x}.css");
            let css = format!("#target {{ color: #{color:06x}; }}");
            markup.push_str(&format!("<link rel='stylesheet' href='{path}'>"));
            routes.push(DelayedByteRoute {
                path,
                content_type: "text/css; charset=utf-8",
                body: css.into_bytes(),
                delay: Duration::from_millis(150),
            });
        }
        markup.push_str("</head><body><div id='target'>cascade</div></body></html>");
        let mut document = html::parse(&markup);
        let (base, server) = spawn_delayed_parallel_byte_http_server(routes);

        assert_eq!(
            load_external_stylesheets(&mut document, &base),
            colors.len()
        );
        let max_active = server.join().unwrap();
        assert!(
            (2..=MAX_PARALLEL_SUBRESOURCE_FETCHES).contains(&max_active),
            "expected overlapping stylesheet requests capped at four workers, observed {max_active}"
        );
        let target = document
            .elements_by_tag("div")
            .into_iter()
            .find(|&id| document.attr(id, "id") == Some("target"))
            .unwrap();
        assert_eq!(
            css::compute_styles(&document)[target].color,
            *colors.last().unwrap()
        );
    }

    #[test]
    fn local_file_base_loads_relative_stylesheet_and_image() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/base-url.html");
        let path = std::fs::canonicalize(path).unwrap();
        let url = Url::from_file_path(path).unwrap();
        let font = paint::load_default_font().unwrap();
        let page = load_page(url.as_str(), 800.0, &font).unwrap();

        assert!(page.status.contains("1 stylesheet(s)"));
        assert!(page.status.contains("1 image(s) (0 unavailable)"));
    }

    #[test]
    fn post_form_same_origin_policy_uses_the_real_document_url() {
        let current = Url::parse("https://example.test/page").unwrap();
        let same_origin = forms::FormSubmission {
            method: forms::FormMethod::Post,
            target: Url::parse("https://example.test/submit").unwrap(),
            body: String::new(),
        };
        assert!(validate_form_submission_target(&current, &same_origin).is_ok());

        let cross_origin = forms::FormSubmission {
            method: forms::FormMethod::Post,
            target: Url::parse("https://base.example.test/submit").unwrap(),
            body: String::new(),
        };
        assert!(validate_form_submission_target(&current, &cross_origin)
            .unwrap_err()
            .contains("same-origin"));
    }

    #[test]
    fn generic_site_check_fetches_layouts_and_paints_remote_html() {
        let (base, server) = spawn_http_server(
            vec![TestRoute {
                path: "/".into(),
                status: 200,
                location: None,
                body: "<html><head><title>Smoke</title></head><body><p><a href='/next'>Kiln smoke check</a></p></body></html>".into(),
            }],
            1,
        );
        let font = paint::load_default_font().unwrap();
        run_check_site(&base, &font).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn generic_site_check_rejects_non_success_http_status() {
        let (base, server) = spawn_http_server(
            vec![TestRoute {
                path: "/".into(),
                status: 404,
                location: None,
                body: "<html><body><p>Not found</p></body></html>".into(),
            }],
            1,
        );
        let font = paint::load_default_font().unwrap();
        let error = run_check_site(&base, &font).unwrap_err();
        server.join().unwrap();
        assert!(error.contains("HTTP response status 404"), "{error}");
    }

    #[test]
    fn generic_site_check_rejects_duckduckgo_human_verification_challenge() {
        let (base, server) = spawn_http_server(
            vec![TestRoute {
                path: "/html/".into(),
                status: 202,
                location: None,
                body: "<html><body><!-- Please complete the following challenge to confirm this search was made by a human --><p>DuckDuckGo search</p></body></html>".into(),
            }],
            1,
        );
        let font = paint::load_default_font().unwrap();
        let url = format!("{base}/html/");
        let error = run_check_site(&url, &font).unwrap_err();
        server.join().unwrap();
        assert!(error.contains("human-verification challenge"), "{error}");
    }

    #[test]
    fn duckduckgo_html_endpoint_requires_result_links() {
        assert!(is_duckduckgo_html_endpoint(
            "https://html.duckduckgo.com/html/?q=hello"
        ));
        assert!(is_duckduckgo_html_endpoint(
            "https://html.duckduckgo.com/html?q=hello"
        ));
        assert!(!is_duckduckgo_html_endpoint(
            "https://duckduckgo.com/?q=hello"
        ));
        assert!(!is_duckduckgo_html_endpoint("https://example.com/html/"));
        assert!(has_duckduckgo_search_results(
            "<a rel=\"nofollow\" class=\"result__a\" href=\"/\">result</a>"
        ));
        assert!(!has_duckduckgo_search_results(
            "<div class=\"anomaly-modal__description\">challenge</div>"
        ));
        let document =
            html::parse(r#"<a class="result__a" href="https://example.test/">a real result</a>"#);
        assert!(document_has_duckduckgo_search_results(&document));
    }

    #[test]
    fn normal_duckduckgo_results_require_external_links_in_the_results_region() {
        let modern_results = html::parse(
            r#"<footer><a href="https://community.example/">Community</a></footer><div data-testid="web-vertical"><article><a href="https://en.wikipedia.org/wiki/Hello">Hello - Wikipedia</a></article></div>"#,
        );
        assert!(document_has_duckduckgo_search_results(&modern_results));

        let navigation_only = html::parse(
            r#"<nav><a href="https://community.example/">Community</a></nav><footer><a href="https://example.org/">About</a></footer>"#,
        );
        assert!(!document_has_duckduckgo_search_results(&navigation_only));

        let internal_only = html::parse(
            r#"<div data-testid="web-vertical"><a href="/?q=hello&amp;ia=images">Images</a></div>"#,
        );
        assert!(!document_has_duckduckgo_search_results(&internal_only));
    }

    #[test]
    fn normal_duckduckgo_search_smoke_check_rejects_html_only_fallback() {
        let request = "https://duckduckgo.com/?q=hello";
        assert!(is_duckduckgo_regular_search_url(request));
        let fallback = validate_duckduckgo_regular_search_page(
            request,
            "https://html.duckduckgo.com/html/?q=hello",
            true,
        )
        .unwrap_err();
        assert!(fallback.contains("HTML-only endpoint"), "{fallback}");
        let missing_results = validate_duckduckgo_regular_search_page(
            request,
            "https://duckduckgo.com/?q=hello",
            false,
        )
        .unwrap_err();
        assert!(missing_results.contains("did not render search-result links"));
        assert!(validate_duckduckgo_regular_search_page(
            request,
            "https://duckduckgo.com/?q=hello",
            true
        )
        .is_ok());
    }

    #[test]
    fn page_script_fetch_uses_same_origin_and_response_size_limits() {
        let (base, server) = spawn_byte_http_server(
            vec![ByteRoute {
                path: "/search-data".into(),
                status: 200,
                location: None,
                content_type: "application/json; charset=utf-8",
                body: br#"{"results":["normal"]}"#.to_vec(),
            }],
            1,
        );
        let origin = Url::parse(&base).unwrap();
        let response = fetch_page_script_resource(&origin, &origin, "/search-data", 1024).unwrap();
        server.join().unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, r#"{"results":["normal"]}"#);

        let cross_origin =
            fetch_page_script_resource(&origin, &origin, "https://example.test/search-data", 1024)
                .unwrap_err();
        assert!(cross_origin.contains("cross-origin page-script fetch"));
    }

    #[test]
    fn page_loader_follows_script_navigation_and_sends_document_cookie() {
        let first = br#"<html><head><script>document.cookie='KilnCookieProbe=ready; Path=/'; location.replace('/results');</script></head><body>Start</body></html>"#.to_vec();
        let second = b"<html><body><p>Results page</p></body></html>".to_vec();
        let (base, server) =
            spawn_capture_http_server(vec![(200, None, first), (200, None, second)]);

        let font = paint::load_default_font().unwrap();
        let page = load_page(&format!("{base}/start"), 800.0, &font).unwrap();
        assert_eq!(page.url, format!("{base}/results"));
        assert!(page
            .document
            .text_content(page.document.root)
            .contains("Results page"));

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        let second_request = String::from_utf8_lossy(&requests[1]).to_ascii_lowercase();
        assert!(
            second_request.contains("cookie: kilncookieprobe=ready"),
            "second request did not include the script-set cookie: {second_request}"
        );
    }

    #[test]
    fn fetch_resource_reuses_keep_alive_connection() {
        use std::io::{BufRead, BufReader};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut accepted_connections = 0;
            let mut completed_requests = 0;
            while completed_requests < 2 {
                let (stream, _) = listener.accept().unwrap();
                accepted_connections += 1;
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                loop {
                    let mut request = String::new();
                    let mut complete_headers = false;
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) => break,
                            Ok(_) => {
                                complete_headers = line == "\r\n";
                                request.push_str(&line);
                                if complete_headers {
                                    break;
                                }
                            }
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) =>
                            {
                                break;
                            }
                            Err(error) => panic!("reading keep-alive request failed: {error}"),
                        }
                    }
                    if !complete_headers {
                        break;
                    }
                    assert!(request.starts_with("GET /resource HTTP/1.1"), "{request}");
                    completed_requests += 1;
                    let connection = if completed_requests < 2 {
                        "keep-alive"
                    } else {
                        "close"
                    };
                    reader
                        .get_mut()
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Type: text/plain\r\nConnection: {connection}\r\n\r\npong"
                            )
                            .as_bytes(),
                        )
                        .unwrap();
                    if completed_requests == 2 {
                        return accepted_connections;
                    }
                }
            }
            accepted_connections
        });

        let url = format!("{address}/resource");
        assert_eq!(fetch_resource(&url, 64).unwrap().bytes, b"pong");
        assert_eq!(fetch_resource(&url, 64).unwrap().bytes, b"pong");
        let accepted = server.join().unwrap();
        assert_eq!(
            accepted, 1,
            "expected connection reuse, accepted {accepted}"
        );
    }

    struct TestRoute {
        path: String,
        status: u16,
        location: Option<String>,
        body: String,
    }

    fn spawn_http_server(routes: Vec<TestRoute>, requests: usize) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            for _ in 0..requests {
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("test server did not receive a request: {error}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 512];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let Ok(count) = stream.read(&mut chunk) else {
                        break;
                    };
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..count]);
                    if request.len() > 16 * 1024 {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let method = request.split_whitespace().next().unwrap_or("");
                assert_eq!(method, "GET", "unexpected HTTP method: {request}");
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let route = routes
                    .iter()
                    .find(|route| route.path == path)
                    .unwrap_or_else(|| panic!("unexpected test request path: {path}"));
                let reason = match route.status {
                    200 => "OK",
                    301 => "Moved Permanently",
                    302 => "Found",
                    303 => "See Other",
                    307 => "Temporary Redirect",
                    308 => "Permanent Redirect",
                    _ => "Test Response",
                };
                let content_type = if route.path.ends_with(".css") {
                    "text/css"
                } else if route.body.trim_start().starts_with("<html") {
                    "text/html; charset=utf-8"
                } else {
                    "text/plain"
                };
                let mut headers = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nContent-Type: {}\r\nConnection: close\r\n",
                    route.status,
                    reason,
                    route.body.len(),
                    content_type
                );
                if let Some(location) = &route.location {
                    headers.push_str(&format!("Location: {location}\r\n"));
                }
                headers.push_str("\r\n");
                stream.write_all(headers.as_bytes()).unwrap();
                stream.write_all(route.body.as_bytes()).unwrap();
            }
        });
        (address, server)
    }

    struct ByteRoute {
        path: String,
        status: u16,
        location: Option<String>,
        content_type: &'static str,
        body: Vec<u8>,
    }

    fn spawn_byte_http_server(routes: Vec<ByteRoute>, requests: usize) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            for _ in 0..requests {
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("test server did not receive a request: {error}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 512];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let Ok(count) = stream.read(&mut chunk) else {
                        break;
                    };
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..count]);
                    if request.len() > 16 * 1024 {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let route = routes
                    .iter()
                    .find(|route| route.path == path)
                    .unwrap_or_else(|| panic!("unexpected binary test request path: {path}"));
                let reason = match route.status {
                    200 => "OK",
                    301 => "Moved Permanently",
                    302 => "Found",
                    303 => "See Other",
                    307 => "Temporary Redirect",
                    308 => "Permanent Redirect",
                    _ => "Test Response",
                };
                let mut headers = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nContent-Type: {}\r\nConnection: close\r\n",
                    route.status,
                    reason,
                    route.body.len(),
                    route.content_type
                );
                if let Some(location) = &route.location {
                    headers.push_str(&format!("Location: {location}\r\n"));
                }
                headers.push_str("\r\n");
                stream.write_all(headers.as_bytes()).unwrap();
                stream.write_all(&route.body).unwrap();
            }
        });
        (address, server)
    }

    struct DelayedByteRoute {
        path: String,
        content_type: &'static str,
        body: Vec<u8>,
        delay: Duration,
    }

    fn spawn_delayed_parallel_byte_http_server(
        routes: Vec<DelayedByteRoute>,
    ) -> (String, JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let request_count = routes.len();
        let routes = std::sync::Arc::new(routes);
        let active = std::sync::Arc::new(AtomicUsize::new(0));
        let max_active = std::sync::Arc::new(AtomicUsize::new(0));
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut workers = Vec::with_capacity(request_count);
            for _ in 0..request_count {
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => {
                            panic!("delayed test server did not receive a request: {error}")
                        }
                    }
                };
                let routes = std::sync::Arc::clone(&routes);
                let active = std::sync::Arc::clone(&active);
                let max_active = std::sync::Arc::clone(&max_active);
                workers.push(std::thread::spawn(move || {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 512];
                    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                        let Ok(count) = stream.read(&mut chunk) else {
                            break;
                        };
                        if count == 0 {
                            break;
                        }
                        request.extend_from_slice(&chunk[..count]);
                        if request.len() > 16 * 1024 {
                            break;
                        }
                    }
                    let request = String::from_utf8_lossy(&request);
                    let path = request.split_whitespace().nth(1).unwrap_or("/");
                    let route = routes
                        .iter()
                        .find(|route| route.path == path)
                        .unwrap_or_else(|| panic!("unexpected delayed test request path: {path}"));
                    let body = route.body.clone();
                    let content_type = route.content_type;
                    let delay = route.delay;

                    let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(current, Ordering::SeqCst);
                    std::thread::sleep(delay);
                    let headers = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {}\r\nConnection: close\r\n\r\n",
                        body.len(),
                        content_type
                    );
                    stream.write_all(headers.as_bytes()).unwrap();
                    stream.write_all(&body).unwrap();
                    active.fetch_sub(1, Ordering::SeqCst);
                }));
            }
            for worker in workers {
                worker.join().unwrap();
            }
            max_active.load(Ordering::SeqCst)
        });
        (address, server)
    }

    fn spawn_capture_http_server(
        responses: Vec<(u16, Option<String>, Vec<u8>)>,
    ) -> (String, JoinHandle<Vec<Vec<u8>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut captured = Vec::new();
            for (status, location, body) in responses {
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("capture server did not receive a request: {error}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 512];
                let (header_end, content_length) = loop {
                    if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&request[..end]);
                        let length = header
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        break (end + 4, length);
                    }
                    let count = stream.read(&mut chunk).unwrap_or(0);
                    assert!(count > 0, "request ended before its headers");
                    request.extend_from_slice(&chunk[..count]);
                    assert!(request.len() <= 16 * 1024, "test request exceeded cap");
                };
                while request.len() < header_end + content_length {
                    let count = stream.read(&mut chunk).unwrap_or(0);
                    assert!(count > 0, "request ended before its declared body");
                    request.extend_from_slice(&chunk[..count]);
                }
                captured.push(request);
                let reason = match status {
                    200 => "OK",
                    301 => "Moved Permanently",
                    302 => "Found",
                    303 => "See Other",
                    307 => "Temporary Redirect",
                    308 => "Permanent Redirect",
                    _ => "Test Response",
                };
                let mut headers = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n",
                    body.len()
                );
                if let Some(location) = location {
                    headers.push_str(&format!("Location: {location}\r\n"));
                }
                headers.push_str("\r\n");
                stream.write_all(headers.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
            captured
        });
        (address, server)
    }

    fn page_from_html(source: &str, font: &Font) -> Page {
        let mut document = html::parse(source);
        let mut script_context = script::PageScript::new().unwrap();
        let scripts = script_context.run_inline_scripts(&mut document);
        assert!(scripts.errors.is_empty(), "{:?}", scripts.errors);
        let ready = script_context.dispatch_document_content_loaded(&mut document);
        assert!(ready.errors.is_empty(), "{:?}", ready.errors);
        let images = ImageMap::new();
        let styles = css::compute_styles_for_viewport(&document, 800.0);
        let layout = layout::layout_document_with_images(&document, &styles, 800.0, font, &images);
        let url = "http://example.test/".to_string();
        let base_url = resolve_document_base_url(&document, &url);
        Page {
            url,
            http_status: 200,
            duckduckgo_human_verification: false,
            duckduckgo_search_results: false,
            base_url,
            title: "test".into(),
            status: "Test fixture".into(),
            document,
            script_context,
            layout,
            images,
            script_errors: Vec::new(),
        }
    }

    fn node_with_id(document: &Document, id: &str) -> NodeId {
        document
            .nodes
            .iter()
            .enumerate()
            .find_map(|(node, _)| (document.attr(node, "id") == Some(id)).then_some(node))
            .unwrap_or_else(|| panic!("missing fixture node id={id}"))
    }

    #[test]
    fn checkbox_and_radio_activation_respects_disabled_and_canceled_clicks() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            r#"<input id="check" type="checkbox"><input id="cancel" type="checkbox" onclick="event.preventDefault()"><input id="disabled" type="checkbox" disabled onclick="this.setAttribute('clicked','yes')"><form><input id="r1" type="radio" name="choice" checked><input id="r2" type="radio" name="choice"></form><form><input id="r3" type="radio" name="choice" checked></form>"#,
            &font,
        ));
        let check = node_with_id(&page.as_ref().unwrap().document, "check");
        let cancel = node_with_id(&page.as_ref().unwrap().document, "cancel");
        let disabled = node_with_id(&page.as_ref().unwrap().document, "disabled");
        let r1 = node_with_id(&page.as_ref().unwrap().document, "r1");
        let r2 = node_with_id(&page.as_ref().unwrap().document, "r2");
        let r3 = node_with_id(&page.as_ref().unwrap().document, "r3");

        assert!(
            activate_control(&mut page, check, &font, "http://example.test/")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            page.as_ref().unwrap().document.attr(check, "checked"),
            Some("")
        );
        activate_control(&mut page, check, &font, "http://example.test/").unwrap();
        assert_eq!(page.as_ref().unwrap().document.attr(check, "checked"), None);

        activate_control(&mut page, cancel, &font, "http://example.test/").unwrap();
        assert_eq!(
            page.as_ref().unwrap().document.attr(cancel, "checked"),
            None
        );
        activate_control(&mut page, disabled, &font, "http://example.test/").unwrap();
        assert_eq!(
            page.as_ref().unwrap().document.attr(disabled, "checked"),
            None
        );
        assert_eq!(
            page.as_ref().unwrap().document.attr(disabled, "clicked"),
            None
        );

        activate_control(&mut page, r2, &font, "http://example.test/").unwrap();
        let document = &page.as_ref().unwrap().document;
        assert_eq!(document.attr(r1, "checked"), None);
        assert_eq!(document.attr(r2, "checked"), Some(""));
        assert_eq!(document.attr(r3, "checked"), Some(""));
    }

    #[test]
    fn canceled_submit_event_prevents_form_navigation() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            r#"<form id="form" action="/search?old=1" onsubmit="this.setAttribute('seen','yes'); event.preventDefault()"><input name="q" value="test"><button id="send" name="go" value="yes">Send</button></form>"#,
            &font,
        ));
        let button = node_with_id(&page.as_ref().unwrap().document, "send");
        assert!(
            activate_control(&mut page, button, &font, "http://example.test/")
                .unwrap()
                .is_none()
        );
        let document = &page.as_ref().unwrap().document;
        let form = node_with_id(document, "form");
        assert_eq!(document.attr(form, "seen"), Some("yes"));
    }

    #[test]
    fn invalid_event_fires_before_required_validation_stops_submit() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            r#"<form id="form" onsubmit="this.setAttribute('submitted','yes')" oninvalid="this.setAttribute('invalid-bubbled','yes')"><input id="required" name="q" required oninvalid="this.setAttribute('invalid-fired','yes')"><button id="send" type="submit">Send</button></form>"#,
            &font,
        ));
        let button = node_with_id(&page.as_ref().unwrap().document, "send");
        assert!(activate_control(&mut page, button, &font, "http://example.test/").is_err());
        let document = &page.as_ref().unwrap().document;
        let required = node_with_id(document, "required");
        let form = node_with_id(document, "form");
        assert_eq!(document.attr(required, "invalid-fired"), Some("yes"));
        assert_eq!(document.attr(form, "submitted"), None);
        assert_eq!(document.attr(form, "invalid-bubbled"), None);
    }

    #[test]
    fn label_click_can_cancel_associated_control_activation() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            r#"<label id="cancel-label" for="cancel-check" onclick="this.setAttribute('clicked','yes'); event.preventDefault()">Cancel</label><input id="cancel-check" type="checkbox"><label id="allow-label" for="allow-check">Allow</label><input id="allow-check" type="checkbox">"#,
            &font,
        ));
        let cancel_label = node_with_id(&page.as_ref().unwrap().document, "cancel-label");
        let cancel_control = node_with_id(&page.as_ref().unwrap().document, "cancel-check");
        fn layout_node(root: &LayoutBox, id: NodeId) -> Option<&LayoutBox> {
            if root.node == id {
                return Some(root);
            }
            root.children
                .iter()
                .find_map(|child| layout_node(child, id))
        }
        let label_rect = layout_node(&page.as_ref().unwrap().layout, cancel_label)
            .expect("label should have layout geometry")
            .rect;
        assert_eq!(
            hit_label_control(
                &page.as_ref().unwrap().layout,
                &page.as_ref().unwrap().layout,
                &page.as_ref().unwrap().document,
                label_rect.x + label_rect.width / 2.0,
                label_rect.y + label_rect.height / 2.0,
            ),
            Some((cancel_label, cancel_control))
        );
        assert!(activate_label(
            &mut page,
            cancel_label,
            cancel_control,
            &font,
            "http://example.test/",
        )
        .unwrap()
        .is_none());
        let allow_label = node_with_id(&page.as_ref().unwrap().document, "allow-label");
        let allow_control = node_with_id(&page.as_ref().unwrap().document, "allow-check");
        activate_label(
            &mut page,
            allow_label,
            allow_control,
            &font,
            "http://example.test/",
        )
        .unwrap();
        let document = &page.as_ref().unwrap().document;
        assert_eq!(document.attr(cancel_label, "clicked"), Some("yes"));
        assert_eq!(document.attr(cancel_control, "checked"), None);
        assert_eq!(document.attr(allow_control, "checked"), Some(""));
    }

    #[test]
    fn edited_textarea_dispatches_change_on_blur() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            r#"<textarea id="notes" onchange="this.setAttribute('changed','yes')">old</textarea>"#,
            &font,
        ));
        let textarea = node_with_id(&page.as_ref().unwrap().document, "notes");
        assert!(edit_input(&mut page, textarea, |value| value.push_str(" edited")));
        relayout_page(page.as_mut().unwrap(), &font, WIDTH as f32);
        assert!(!blur_control(
            &mut page,
            Some(FocusTarget::Control(textarea)),
            true,
            &font,
        ));
        assert_eq!(
            page.as_ref().unwrap().document.attr(textarea, "changed"),
            Some("yes")
        );
    }

    #[test]
    fn enter_submission_sends_exact_local_get_request() {
        let form = r#"<html><body><form method="get" action="/search?old=discard"><input id="query" name="q" value="hello world"><input type="checkbox" name="only" value="yes" checked><button type="submit" name="go" value="send">Go</button></form></body></html>"#;
        let expected_path = "/search?q=hello+world&only=yes&go=send";
        let (base, server) = spawn_http_server(
            vec![
                TestRoute {
                    path: "/form".into(),
                    status: 200,
                    location: None,
                    body: form.into(),
                },
                TestRoute {
                    path: expected_path.into(),
                    status: 200,
                    location: None,
                    body: "<html><title>submitted</title></html>".into(),
                },
            ],
            2,
        );
        let font = paint::load_default_font().unwrap();
        let initial = load_page(&format!("{base}/form"), 800.0, &font).unwrap();
        let source_url = initial.url.clone();
        let query = node_with_id(&initial.document, "query");
        let mut page = Some(initial);
        let submission = submit_from_text_control(&mut page, query, &font, &source_url)
            .unwrap()
            .expect("Enter should submit the form");
        assert_eq!(submission.method, forms::FormMethod::Get);
        assert_eq!(submission.target.as_str(), format!("{base}{expected_path}"));

        let submitted = load_page_from_form(&submission, &source_url, 800.0, &font).unwrap();
        server.join().unwrap();
        assert_eq!(submitted.title, "submitted");
        assert_eq!(submitted.url, submission.target.as_str());
    }

    #[test]
    fn post_form_sends_exact_body_and_switches_to_get_on_302() {
        let form = b"<html><form method='post' action='/submit'><input name='q' value='hello world'><textarea name='note'>original</textarea><button id='send' name='go' value='yes'>Send</button></form></html>";
        let (base, server) = spawn_capture_http_server(vec![
            (200, None, form.to_vec()),
            (302, Some("/result".into()), Vec::new()),
            (
                200,
                None,
                b"<html><title>POST result</title></html>".to_vec(),
            ),
        ]);
        let font = paint::load_default_font().unwrap();
        let initial = load_page(&format!("{base}/form"), 800.0, &font).unwrap();
        let source_url = initial.url.clone();
        let button = node_with_id(&initial.document, "send");
        let mut current = Some(initial);
        let submission = activate_control(&mut current, button, &font, &source_url)
            .unwrap()
            .expect("button should produce a POST form submission");
        assert_eq!(submission.method, forms::FormMethod::Post);
        assert_eq!(submission.body, "q=hello+world&note=original&go=yes");

        let page = load_page_from_form(&submission, &source_url, 800.0, &font).unwrap();
        let requests = server.join().unwrap();

        assert_eq!(page.title, "POST result");
        assert_eq!(page.url, format!("{base}/result"));
        assert_eq!(requests.len(), 3);
        assert!(String::from_utf8_lossy(&requests[0]).starts_with("GET /form HTTP/1.1"));
        let post = String::from_utf8_lossy(&requests[1]);
        assert!(post.starts_with("POST /submit HTTP/1.1"));
        assert!(post
            .to_ascii_lowercase()
            .contains("content-type: application/x-www-form-urlencoded; charset=utf-8"));
        let body_start = requests[1]
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap()
            + 4;
        assert_eq!(&requests[1][body_start..], submission.body.as_bytes());
        assert!(String::from_utf8_lossy(&requests[2]).starts_with("GET /result HTTP/1.1"));
    }

    #[test]
    fn post_redirect_policy_rejects_body_replays_and_cross_origin_targets() {
        let font = paint::load_default_font().unwrap();
        for status in [307, 308] {
            let (base, server) = spawn_capture_http_server(vec![(
                status,
                Some("/should-not-follow".into()),
                Vec::new(),
            )]);
            let submission = forms::FormSubmission {
                method: forms::FormMethod::Post,
                target: Url::parse(&format!("{base}/submit")).unwrap(),
                body: "secret=bounded".into(),
            };
            let error =
                match load_page_from_form(&submission, &format!("{base}/form"), 800.0, &font) {
                    Ok(_) => panic!("POST redirect status {status} unexpectedly succeeded"),
                    Err(error) => error,
                };
            assert!(error.contains(&status.to_string()));
            let requests = server.join().unwrap();
            assert_eq!(requests.len(), 1);
            assert!(String::from_utf8_lossy(&requests[0]).starts_with("POST /submit HTTP/1.1"));
        }

        let submission = forms::FormSubmission {
            method: forms::FormMethod::Post,
            target: Url::parse("https://other.example/post").unwrap(),
            body: "secret=bounded".into(),
        };
        let error =
            match load_page_from_form(&submission, "https://example.test/form", 800.0, &font) {
                Ok(_) => panic!("cross-origin POST unexpectedly succeeded"),
                Err(error) => error,
            };
        assert!(error.contains("same-origin"));
    }

    #[test]
    fn post_301_and_303_redirects_switch_to_get() {
        let font = paint::load_default_font().unwrap();
        for status in [301, 303] {
            let (base, server) = spawn_capture_http_server(vec![
                (status, Some("/result".into()), Vec::new()),
                (
                    200,
                    None,
                    b"<html><title>redirected</title></html>".to_vec(),
                ),
            ]);
            let submission = forms::FormSubmission {
                method: forms::FormMethod::Post,
                target: Url::parse(&format!("{base}/submit")).unwrap(),
                body: "q=one".into(),
            };
            let page =
                load_page_from_form(&submission, &format!("{base}/form"), 800.0, &font).unwrap();
            let requests = server.join().unwrap();
            assert_eq!(page.url, format!("{base}/result"));
            assert_eq!(requests.len(), 2);
            assert!(String::from_utf8_lossy(&requests[0]).starts_with("POST /submit HTTP/1.1"));
            assert!(String::from_utf8_lossy(&requests[1]).starts_with("GET /result HTTP/1.1"));
        }
    }

    #[test]
    fn redirected_page_base_href_loads_and_paints_a_relative_png() {
        use ::image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
        use std::io::Cursor;

        let mut png = Cursor::new(Vec::new());
        PngEncoder::new(&mut png)
            .write_image(
                &[255, 0, 0, 255, 0, 0, 255, 255],
                2,
                1,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        let html = br#"<base href="assets/"><style>html,body{margin:0}</style><img src="pixel.png" width="4" height="2">"#.to_vec();
        let (base, server) = spawn_byte_http_server(
            vec![
                ByteRoute {
                    path: "/start".into(),
                    status: 302,
                    location: Some("/site/page.html".into()),
                    content_type: "text/html",
                    body: Vec::new(),
                },
                ByteRoute {
                    path: "/site/page.html".into(),
                    status: 200,
                    location: None,
                    content_type: "text/html; charset=utf-8",
                    body: html,
                },
                ByteRoute {
                    path: "/site/assets/pixel.png".into(),
                    status: 200,
                    location: None,
                    content_type: "image/png",
                    body: png.into_inner(),
                },
            ],
            3,
        );
        let font = paint::load_default_font().unwrap();
        let page = load_page(&format!("{base}/start"), 100.0, &font).unwrap();
        server.join().unwrap();

        assert_eq!(page.url, format!("{base}/site/page.html"));
        assert!(page.status.contains("1 image(s) (0 unavailable)"));
        let id = page.document.elements_by_tag("img")[0];
        let image = page.images.get(&id).unwrap().as_ref().unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        fn find(root: &LayoutBox, id: usize) -> Option<&LayoutBox> {
            if root.node == id {
                return Some(root);
            }
            root.children.iter().find_map(|child| find(child, id))
        }
        let rect = find(&page.layout, id).unwrap().rect;
        assert_eq!((rect.width, rect.height), (4.0, 2.0));
        let mut frame = Frame::new(20, 20, 0x00ff_ffff);
        paint::paint_with_images(&page.layout, &mut frame, 0.0, &font, &page.images);
        let x = rect.x.round() as usize;
        let y = rect.y.round() as usize;
        assert_eq!(frame.pixels[y * frame.width + x], 0x00ff_0000);
        assert_eq!(frame.pixels[y * frame.width + x + 2], 0x0000_00ff);
    }

    #[test]
    fn external_scripts_resolve_from_document_base_and_defer_before_dom_content_loaded() {
        let html = br#"<html><head>
          <base href="/shared/">
          <script src="block.js"></script>
          <script>document.querySelector('base').setAttribute('href', '/late/'); globalThis.order += 'B'; document.addEventListener('DOMContentLoaded', function() { document.body.setAttribute('ready', globalThis.order); });</script>
          <script defer src="defer.js"></script>
          <script async defer src="async.js"></script>
          <script>globalThis.order += 'C';</script>
        </head><body><p>External script test</p></body></html>"#
            .to_vec();
        let (base, server) = spawn_byte_http_server(
            vec![
                ByteRoute {
                    path: "/start".into(),
                    status: 302,
                    location: Some("/site/index.html".into()),
                    content_type: "text/html",
                    body: Vec::new(),
                },
                ByteRoute {
                    path: "/site/index.html".into(),
                    status: 200,
                    location: None,
                    content_type: "text/html; charset=utf-8",
                    body: html,
                },
                ByteRoute {
                    path: "/shared/block.js".into(),
                    status: 200,
                    location: None,
                    content_type: "text/javascript; charset=utf-8",
                    body: b"globalThis.order = 'A';".to_vec(),
                },
                ByteRoute {
                    path: "/late/defer.js".into(),
                    status: 200,
                    location: None,
                    content_type: "application/javascript",
                    body: b"globalThis.order += 'D';".to_vec(),
                },
            ],
            4,
        );
        let font = paint::load_default_font().unwrap();
        let page = load_page(&format!("{base}/start"), 800.0, &font).unwrap();
        server.join().unwrap();

        assert_eq!(page.url, format!("{base}/site/index.html"));
        assert_eq!(page.base_url.as_str(), format!("{base}/late/"));
        let body = page.document.elements_by_tag("body")[0];
        assert_eq!(page.document.attr(body, "ready"), Some("ABCD"));
        assert!(page.status.contains("1 redirect(s)"));
        assert!(page.status.contains("5 JS action(s)"));
    }

    #[test]
    fn shipped_external_script_example_runs_from_http() {
        let (base, server) = spawn_byte_http_server(
            vec![
                ByteRoute {
                    path: "/examples/external-scripts.html".into(),
                    status: 200,
                    location: None,
                    content_type: "text/html; charset=utf-8",
                    body: include_bytes!("../examples/external-scripts.html").to_vec(),
                },
                ByteRoute {
                    path: "/examples/external-scripts.js".into(),
                    status: 200,
                    location: None,
                    content_type: "text/javascript; charset=utf-8",
                    body: include_bytes!("../examples/external-scripts.js").to_vec(),
                },
            ],
            2,
        );
        let font = paint::load_default_font().unwrap();
        let page = load_page(
            &format!("{base}/examples/external-scripts.html"),
            800.0,
            &font,
        )
        .unwrap();
        server.join().unwrap();

        let status = node_with_id(&page.document, "status");
        assert_eq!(
            page.document.text_content(status),
            "External classic script loaded and ran before DOMContentLoaded."
        );
    }

    #[test]
    fn external_scripts_reject_non_javascript_response_mime() {
        let (base, server) = spawn_byte_http_server(
            vec![ByteRoute {
                path: "/script.js".into(),
                status: 200,
                location: None,
                content_type: "text/plain",
                body: b"document.body.setAttribute('bad', 'yes');".to_vec(),
            }],
            1,
        );
        let doc = html::parse(r#"<script src="script.js"></script>"#);
        let script_id = doc.elements_by_tag("script")[0];
        let error = fetch_external_script_source(&doc, script_id, &format!("{base}/index.html"))
            .unwrap_err();
        server.join().unwrap();
        assert!(error.contains("non-JavaScript MIME"), "{error}");
    }

    #[test]
    fn external_script_response_accepts_javascript_mime_essences_and_ignores_parameters() {
        let javascript_types = [
            "application/ecmascript",
            "application/javascript",
            "application/x-ecmascript",
            "application/x-javascript",
            "text/ecmascript",
            "text/javascript",
            "text/javascript1.0",
            "text/javascript1.1",
            "text/javascript1.2",
            "text/javascript1.3",
            "text/javascript1.4",
            "text/javascript1.5",
            "text/jscript",
            "text/livescript",
            "text/x-ecmascript",
            "text/x-javascript",
        ];
        for mime_type in javascript_types {
            assert!(is_javascript_mime_type(Some(mime_type)), "{mime_type}");
        }

        for content_type in [
            "TEXT/JAVASCRIPT; charset=utf-8",
            " application/x-ecmascript ; charset=UTF-8",
            "text/javascript; charset=utf-8; profile=classic",
        ] {
            assert!(
                is_javascript_mime_type(Some(content_type)),
                "{content_type:?}"
            );
        }

        for content_type in [
            None,
            Some(""),
            Some("text/plain"),
            Some("application/json"),
            Some("text/javascriptx"),
        ] {
            assert!(!is_javascript_mime_type(content_type), "{content_type:?}");
        }
    }

    #[test]
    fn external_scripts_reject_non_ok_http_status_even_with_javascript_mime() {
        let (base, server) = spawn_byte_http_server(
            vec![ByteRoute {
                path: "/not-found.js".into(),
                status: 404,
                location: None,
                content_type: "text/javascript",
                body: b"document.body.setAttribute('executed', 'yes');".to_vec(),
            }],
            1,
        );
        let doc = html::parse(r#"<script src="/not-found.js"></script>"#);
        let script_id = doc.elements_by_tag("script")[0];
        let error = fetch_external_script_source(&doc, script_id, &format!("{base}/index.html"))
            .unwrap_err();
        server.join().unwrap();
        assert!(error.contains("HTTP status 404"), "{error}");
    }

    #[test]
    fn address_normalization_and_html_escaping() {
        assert_eq!(normalize_input("example.com"), "https://example.com");
        assert_eq!(normalize_input("localhost:8000"), "http://localhost:8000");
        assert_eq!(escape_html("<a&>"), "&lt;a&amp;&gt;");
    }

    #[test]
    fn fetch_resource_follows_and_reports_validated_redirects() {
        let (base, server) = spawn_http_server(
            vec![
                TestRoute {
                    path: "/start".into(),
                    status: 302,
                    location: Some("/middle".into()),
                    body: String::new(),
                },
                TestRoute {
                    path: "/middle".into(),
                    status: 307,
                    location: Some("../final".into()),
                    body: String::new(),
                },
                TestRoute {
                    path: "/final".into(),
                    status: 200,
                    location: None,
                    body: "arrived".into(),
                },
            ],
            3,
        );
        let resource = fetch_resource(&format!("{base}/start"), 64).unwrap();
        server.join().unwrap();

        assert_eq!(resource.bytes, b"arrived");
        assert_eq!(resource.content_type.as_deref(), Some("text/plain"));
        assert_eq!(resource.final_url, format!("{base}/final"));
        assert_eq!(resource.redirect_count, 2);
    }

    #[test]
    fn fetch_resource_rejects_scheme_escape_before_following_it() {
        let (base, server) = spawn_http_server(
            vec![TestRoute {
                path: "/start".into(),
                status: 302,
                location: Some("file:///etc/passwd".into()),
                body: String::new(),
            }],
            1,
        );
        let error = fetch_resource(&format!("{base}/start"), 64).unwrap_err();
        server.join().unwrap();

        assert!(error.contains("unsupported resource URL scheme: file"));
        assert!(fetch_resource("ftp://example.test/file", 64)
            .unwrap_err()
            .contains("unsupported resource URL scheme: ftp"));
    }

    #[test]
    fn fetch_resource_caps_redirects_and_rejects_url_credentials() {
        let routes = (0..=MAX_REDIRECTS)
            .map(|hop| TestRoute {
                path: format!("/{hop}"),
                status: 302,
                location: Some(format!("/{}", hop + 1)),
                body: String::new(),
            })
            .collect();
        let (base, server) = spawn_http_server(routes, MAX_REDIRECTS + 1);
        let error = fetch_resource(&format!("{base}/0"), 64).unwrap_err();
        server.join().unwrap();
        assert!(error.contains("exceeded 10 redirects"));

        assert!(
            validate_http_url(Url::parse("http://user:secret@example.test/").unwrap())
                .unwrap_err()
                .contains("credentials")
        );
    }

    #[test]
    fn fetch_resource_rejects_oversized_content_length_before_body_read() {
        let (base, server) = spawn_http_server(
            vec![TestRoute {
                path: "/large".into(),
                status: 200,
                location: None,
                body: "too large".into(),
            }],
            1,
        );
        let error = fetch_resource(&format!("{base}/large"), 4).unwrap_err();
        server.join().unwrap();
        assert!(error.contains("exceeds 4 byte limit"));
    }

    #[test]
    fn redirected_page_resolves_stylesheet_from_final_url() {
        let html = "<html><head><title>Redirect test</title><link rel=\"stylesheet\" media=\"screen and (min-width: 700px)\" href=\"style.css\"></head><body><p class=\"accent\">ready</p></body></html>";
        let (base, server) = spawn_http_server(
            vec![
                TestRoute {
                    path: "/start".into(),
                    status: 301,
                    location: Some("/site/page.html".into()),
                    body: String::new(),
                },
                TestRoute {
                    path: "/site/page.html".into(),
                    status: 200,
                    location: None,
                    body: html.into(),
                },
                TestRoute {
                    path: "/site/style.css".into(),
                    status: 200,
                    location: None,
                    body: ".accent { color: blue; } @media screen and (min-width: 40em) { .accent { color: #aa2211; } }".into(),
                },
            ],
            6,
        );
        let font = paint::load_default_font().unwrap();
        let page = load_page(&format!("{base}/start"), 800.0, &font).unwrap();
        let narrow_page = load_page(&format!("{base}/start"), 600.0, &font).unwrap();
        server.join().unwrap();

        fn find_node(root: &LayoutBox, id: usize) -> Option<&LayoutBox> {
            if root.node == id {
                return Some(root);
            }
            root.children.iter().find_map(|child| find_node(child, id))
        }
        let paragraph = page.document.elements_by_tag("p")[0];
        let laid_out = find_node(&page.layout, paragraph).unwrap();
        let narrow_paragraph = narrow_page.document.elements_by_tag("p")[0];
        let narrow_laid_out = find_node(&narrow_page.layout, narrow_paragraph).unwrap();
        assert_eq!(page.url, format!("{base}/site/page.html"));
        assert!(page.status.contains("1 redirect(s)"));
        assert_eq!(laid_out.style.color, 0xaa2211);
        assert_eq!(narrow_laid_out.style.color, 0x000000);
    }

    #[test]
    fn hit_testing_finds_link_text() {
        let style = model::ComputedStyle::initial();
        let leaf = LayoutBox {
            node: 2,
            rect: Rect {
                x: 10.0,
                y: 10.0,
                width: 80.0,
                height: 20.0,
            },
            style: style.clone(),
            text: Some("go".into()),
            link: Some("/next".into()),
            control: None,
            children: vec![],
        };
        let root = LayoutBox {
            node: 0,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 40.0,
            },
            style,
            text: None,
            link: None,
            control: None,
            children: vec![leaf],
        };
        assert_eq!(hit_link(&root, 20.0, 15.0).as_deref(), Some("/next"));
        assert_eq!(hit_link(&root, 95.0, 35.0), None);
    }

    #[test]
    fn border_radius_limits_link_and_control_hit_areas_to_rounded_edges() {
        let mut style = model::ComputedStyle::initial();
        style.border_radius = [model::CornerRadius::new(
            model::RadiusValue::Percent(0.5),
            model::RadiusValue::Percent(0.5),
        ); 4];
        let link = LayoutBox {
            node: 1,
            rect: Rect {
                x: 10.0,
                y: 10.0,
                width: 100.0,
                height: 40.0,
            },
            style: style.clone(),
            text: Some("rounded link".into()),
            link: Some("/next".into()),
            control: None,
            children: vec![],
        };
        let control = LayoutBox {
            node: 2,
            rect: Rect {
                x: 10.0,
                y: 10.0,
                width: 100.0,
                height: 40.0,
            },
            style: style.clone(),
            text: None,
            link: None,
            control: Some(ControlKind::Button { disabled: false }),
            children: vec![],
        };
        let root = LayoutBox {
            node: 0,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 120.0,
                height: 60.0,
            },
            style,
            text: None,
            link: None,
            control: None,
            children: vec![link, control],
        };
        assert_eq!(hit_link(&root, 12.0, 12.0), None);
        assert_eq!(hit_link(&root, 60.0, 30.0).as_deref(), Some("/next"));
        assert_eq!(hit_control(&root, 12.0, 12.0), None);
        assert_eq!(
            hit_control(&root, 60.0, 30.0).map(|node| node.node),
            Some(2)
        );
    }

    #[test]
    fn pointer_events_none_passes_through_and_descendant_auto_remains_targetable() {
        let mut none_style = model::ComputedStyle::initial();
        none_style.pointer_events = model::PointerEvents::None;
        let mut auto_style = model::ComputedStyle::initial();
        auto_style.pointer_events = model::PointerEvents::Auto;
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 40.0,
        };
        let under = LayoutBox {
            node: 1,
            rect,
            style: model::ComputedStyle::initial(),
            text: Some("under".into()),
            link: Some("/under".into()),
            control: None,
            children: vec![],
        };
        let child_link = LayoutBox {
            node: 3,
            rect: Rect {
                x: 20.0,
                y: 10.0,
                width: 30.0,
                height: 20.0,
            },
            style: auto_style,
            text: Some("child".into()),
            link: Some("/child".into()),
            control: None,
            children: vec![],
        };
        let overlay = LayoutBox {
            node: 2,
            rect,
            style: none_style.clone(),
            text: None,
            link: Some("/overlay".into()),
            control: None,
            children: vec![child_link],
        };
        let disabled_button = LayoutBox {
            node: 4,
            rect,
            style: none_style,
            text: None,
            link: None,
            control: Some(ControlKind::Button { disabled: false }),
            children: vec![],
        };
        let root = LayoutBox {
            node: 0,
            rect,
            style: model::ComputedStyle::initial(),
            text: None,
            link: None,
            control: None,
            children: vec![under, overlay, disabled_button],
        };
        assert_eq!(hit_link(&root, 5.0, 5.0).as_deref(), Some("/under"));
        assert_eq!(hit_link(&root, 25.0, 15.0).as_deref(), Some("/child"));
        assert_eq!(hit_control(&root, 5.0, 5.0), None);

        let mut document = Document::new();
        let label = document.create(
            NodeKind::Element {
                tag: "label".into(),
            },
            vec![("for".into(), "target".into())],
        );
        let input = document.create(
            NodeKind::Element {
                tag: "input".into(),
            },
            vec![("id".into(), "target".into())],
        );
        document.append(document.root, label);
        document.append(document.root, input);
        let mut label_style = model::ComputedStyle::initial();
        label_style.pointer_events = model::PointerEvents::None;
        let label_box = LayoutBox {
            node: label,
            rect,
            style: label_style,
            text: Some("label".into()),
            link: None,
            control: None,
            children: vec![],
        };
        let input_box = LayoutBox {
            node: input,
            rect,
            style: model::ComputedStyle::initial(),
            text: None,
            link: None,
            control: Some(ControlKind::TextInput { disabled: false }),
            children: vec![],
        };
        let label_root = LayoutBox {
            node: document.root,
            rect,
            style: model::ComputedStyle::initial(),
            text: None,
            link: None,
            control: None,
            children: vec![label_box, input_box],
        };
        assert_eq!(
            hit_label_control(&label_root, &label_root, &document, 5.0, 5.0),
            None
        );
    }

    #[test]
    fn controls_hit_test_in_reverse_paint_order_and_tab_skips_disabled() {
        let style = model::ComputedStyle::initial();
        let input = LayoutBox {
            node: 1,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 40.0,
                height: 20.0,
            },
            style: style.clone(),
            text: Some("x".into()),
            link: None,
            control: Some(ControlKind::TextInput { disabled: false }),
            children: vec![],
        };
        let disabled = LayoutBox {
            node: 2,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 40.0,
                height: 20.0,
            },
            style: style.clone(),
            text: Some("no".into()),
            link: None,
            control: Some(ControlKind::Button { disabled: true }),
            children: vec![],
        };
        let root = LayoutBox {
            node: 0,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 80.0,
                height: 30.0,
            },
            style,
            text: None,
            link: None,
            control: None,
            children: vec![input, disabled],
        };
        assert_eq!(
            hit_control(&root, 10.0, 10.0).map(|node| node.node),
            Some(2)
        );
        let document = Document::new();
        let mut ids = Vec::new();
        collect_focusable(&root, &document, &mut ids);
        assert_eq!(ids, vec![FocusTarget::Control(1)]);
    }

    #[test]
    fn hidden_boxes_ignore_pointer_and_focus_but_allow_visible_descendants() {
        let document = html::parse(
            "<div id='parent'><a id='hidden-link' href='/hidden'>hidden</a><a id='visible-link' href='/visible'>visible</a><input id='hidden-control'><button id='visible-control'>button</button><label id='label' for='hidden-control'>label</label></div>",
        );
        let parent_id = node_with_id(&document, "parent");
        let hidden_link_id = node_with_id(&document, "hidden-link");
        let visible_link_id = node_with_id(&document, "visible-link");
        let hidden_control_id = node_with_id(&document, "hidden-control");
        let visible_control_id = node_with_id(&document, "visible-control");
        let label_id = node_with_id(&document, "label");
        let make_box = |node: usize,
                        rect: Rect,
                        visibility: model::Visibility,
                        link: Option<&str>,
                        control: Option<ControlKind>| {
            let mut style = model::ComputedStyle::initial();
            style.visibility = visibility;
            LayoutBox {
                node,
                rect,
                style,
                text: None,
                control,
                link: link.map(str::to_owned),
                children: Vec::new(),
            }
        };
        let rect = |x, y| Rect {
            x,
            y,
            width: 20.0,
            height: 20.0,
        };
        let hidden_link = make_box(
            hidden_link_id,
            rect(0.0, 0.0),
            model::Visibility::Hidden,
            Some("/hidden"),
            None,
        );
        let visible_link = make_box(
            visible_link_id,
            rect(30.0, 0.0),
            model::Visibility::Visible,
            Some("/visible"),
            None,
        );
        let hidden_control = make_box(
            hidden_control_id,
            rect(0.0, 30.0),
            model::Visibility::Hidden,
            None,
            Some(ControlKind::TextInput { disabled: false }),
        );
        let visible_control = make_box(
            visible_control_id,
            rect(30.0, 30.0),
            model::Visibility::Visible,
            None,
            Some(ControlKind::Button { disabled: false }),
        );
        let label = make_box(
            label_id,
            rect(0.0, 60.0),
            model::Visibility::Visible,
            None,
            None,
        );
        let mut parent_style = model::ComputedStyle::initial();
        parent_style.visibility = model::Visibility::Hidden;
        let parent = LayoutBox {
            node: parent_id,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            style: parent_style,
            text: None,
            control: None,
            link: None,
            children: vec![
                hidden_link,
                visible_link,
                hidden_control,
                visible_control,
                label,
            ],
        };
        let root = LayoutBox {
            node: document.root,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            style: model::ComputedStyle::initial(),
            text: None,
            control: None,
            link: None,
            children: vec![parent],
        };

        assert_eq!(hit_link(&root, 5.0, 5.0), None);
        assert_eq!(hit_link(&root, 35.0, 5.0).as_deref(), Some("/visible"));
        assert_eq!(hit_control(&root, 5.0, 35.0), None);
        assert_eq!(
            hit_control(&root, 35.0, 35.0).map(|control| control.node),
            Some(visible_control_id)
        );
        assert_eq!(hit_label_control(&root, &root, &document, 5.0, 65.0), None);
        assert_eq!(find_control_in(&root, hidden_control_id), None);
        assert_eq!(
            find_control_in(&root, visible_control_id).map(|c| c.node),
            Some(visible_control_id)
        );
        let mut focusable = Vec::new();
        collect_focusable(&root, &document, &mut focusable);
        assert_eq!(
            focusable,
            vec![
                FocusTarget::Link(visible_link_id),
                FocusTarget::Control(visible_control_id)
            ]
        );
    }

    #[test]
    fn sequential_focus_includes_links_and_cycles_in_tree_order() {
        let font = paint::load_default_font().unwrap();
        let page = page_from_html(
            r##"<a id="first" href="#first" style="pointer-events:none">First</a><button id="button">Button</button><a id="not-a-link">No href</a><input disabled><a id="last" href="#last">Last</a>"##,
            &font,
        );
        let first = node_with_id(&page.document, "first");
        let button = node_with_id(&page.document, "button");
        let last = node_with_id(&page.document, "last");
        assert!(find_layout_node(&page.layout, first)
            .is_some_and(|target| target.rect.width > 0.0 && target.rect.height > 0.0));
        let mut focusable = Vec::new();
        collect_focusable(&page.layout, &page.document, &mut focusable);
        let expected = vec![
            FocusTarget::Link(first),
            FocusTarget::Control(button),
            FocusTarget::Link(last),
        ];
        assert_eq!(focusable, expected);
        assert_eq!(
            next_focus_target(Some(&page), None, false),
            Some(FocusTarget::Link(first))
        );
        assert_eq!(
            next_focus_target(Some(&page), Some(FocusTarget::Link(first)), false),
            Some(FocusTarget::Control(button))
        );
        assert_eq!(
            next_focus_target(Some(&page), Some(FocusTarget::Link(first)), true),
            Some(FocusTarget::Link(last))
        );
        assert_eq!(
            next_focus_target(Some(&page), Some(FocusTarget::Link(last)), false),
            Some(FocusTarget::Link(first))
        );
    }

    #[test]
    fn shell_focus_sync_updates_document_and_recomputes_focus_styles() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(
            "<style>button:focus{color:#ff0000}</style><button id=target>Target</button>",
            &font,
        ));
        let target = node_with_id(&page.as_ref().unwrap().document, "target");

        assert!(sync_document_focus_from_shell(
            &mut page,
            Some(FocusTarget::Control(target)),
            &font,
        ));
        let focused_page = page.as_ref().unwrap();
        assert_eq!(focused_page.document.focused_element, Some(target));
        assert_eq!(
            find_layout_node(&focused_page.layout, target)
                .unwrap()
                .style
                .color,
            0xff0000
        );
        assert!(!sync_document_focus_from_shell(
            &mut page,
            Some(FocusTarget::Control(target)),
            &font,
        ));

        assert!(sync_document_focus_from_shell(&mut page, None, &font));
        let blurred_page = page.as_ref().unwrap();
        assert_eq!(blurred_page.document.focused_element, None);
        assert_ne!(
            find_layout_node(&blurred_page.layout, target)
                .unwrap()
                .style
                .color,
            0xff0000
        );
    }

    #[test]
    fn tabindex_zero_adds_rendered_elements_to_tree_order_and_mouse_focus() {
        let font = paint::load_default_font().unwrap();
        let page = page_from_html(
            r##"<a id="before" href="#before">Before</a><div id="zero" tabindex="+0" style="width:120px;height:40px">Focusable region</div><div id="negative" tabindex="-1">Negative</div><div id="positive" tabindex="2">Positive</div><button id="enabled">Enabled</button><button id="disabled" tabindex="0" disabled>Disabled</button>"##,
            &font,
        );
        let before = node_with_id(&page.document, "before");
        let zero = node_with_id(&page.document, "zero");
        let positive = node_with_id(&page.document, "positive");
        let enabled = node_with_id(&page.document, "enabled");
        let target = find_layout_node(&page.layout, zero).unwrap();
        assert!(target.rect.width > 0.0 && target.rect.height > 0.0);

        let mut focusable = Vec::new();
        collect_focusable(&page.layout, &page.document, &mut focusable);
        assert_eq!(
            focusable,
            vec![
                FocusTarget::Link(before),
                FocusTarget::Element(zero),
                FocusTarget::Element(positive),
                FocusTarget::Control(enabled),
            ]
        );
        assert_eq!(
            next_focus_target(Some(&page), None, false),
            Some(FocusTarget::Element(positive))
        );
        assert_eq!(
            next_focus_target(Some(&page), Some(FocusTarget::Link(before)), false),
            Some(FocusTarget::Element(zero))
        );
        assert_eq!(
            hit_tabindex_element(
                &page.layout,
                &page.document,
                target.rect.x + target.rect.width / 2.0,
                target.rect.y + target.rect.height / 2.0,
            ),
            Some(zero)
        );
    }

    #[test]
    fn positive_tabindex_sorts_numerically_with_tree_order_ties() {
        let font = paint::load_default_font().unwrap();
        let page = page_from_html(
            r##"<button id="two" tabindex="2">Two</button><div id="huge" tabindex="100000000000000000000">Huge</div><div id="one-first" tabindex="1">One first</div><div id="one-second" tabindex="+01">One second</div><a id="normal-first" href="#normal-first">Normal first</a><div id="zero" tabindex="0">Zero</div><a id="normal-last" href="#normal-last">Normal last</a>"##,
            &font,
        );
        let two = node_with_id(&page.document, "two");
        let one_first = node_with_id(&page.document, "one-first");
        let one_second = node_with_id(&page.document, "one-second");
        let huge = node_with_id(&page.document, "huge");
        let normal_first = node_with_id(&page.document, "normal-first");
        let zero = node_with_id(&page.document, "zero");
        let normal_last = node_with_id(&page.document, "normal-last");

        let target = find_layout_node(&page.layout, one_first).unwrap();
        assert!(target.rect.width > 0.0 && target.rect.height > 0.0);
        assert_eq!(
            hit_tabindex_element(
                &page.layout,
                &page.document,
                target.rect.x + target.rect.width / 2.0,
                target.rect.y + target.rect.height / 2.0,
            ),
            Some(one_first)
        );

        let order = [
            FocusTarget::Element(one_first),
            FocusTarget::Element(one_second),
            FocusTarget::Control(two),
            FocusTarget::Element(huge),
            FocusTarget::Link(normal_first),
            FocusTarget::Element(zero),
            FocusTarget::Link(normal_last),
        ];
        assert_eq!(next_focus_target(Some(&page), None, false), Some(order[0]));
        for pair in order.windows(2) {
            assert_eq!(
                next_focus_target(Some(&page), Some(pair[0]), false),
                Some(pair[1])
            );
        }
        assert_eq!(
            next_focus_target(Some(&page), Some(order[6]), false),
            Some(order[0])
        );
        assert_eq!(
            next_focus_target(Some(&page), Some(FocusTarget::Link(normal_first)), true),
            Some(FocusTarget::Element(huge))
        );
    }

    #[test]
    fn negative_tabindex_skips_tab_order_without_disabling_mouse_targets() {
        let font = paint::load_default_font().unwrap();
        let page = page_from_html(
            r##"<a id="first" href="#first">First</a><a id="invalid" href="#invalid" tabindex="-1x">Malformed tabindex</a><a id="skip-link" href="#skip-link" tabindex="-1">Skip link</a><button id="skip-button" tabindex="-999999999999999999999999999999">Skip button</button><button id="zero-button" tabindex="0">Zero</button><a id="last" href="#last">Last</a>"##,
            &font,
        );
        let first = node_with_id(&page.document, "first");
        let invalid = node_with_id(&page.document, "invalid");
        let skipped_link = node_with_id(&page.document, "skip-link");
        let skipped_button = node_with_id(&page.document, "skip-button");
        let zero_button = node_with_id(&page.document, "zero-button");
        let last = node_with_id(&page.document, "last");
        let mut focusable = Vec::new();
        collect_focusable(&page.layout, &page.document, &mut focusable);
        assert_eq!(
            focusable,
            vec![
                FocusTarget::Link(first),
                FocusTarget::Link(invalid),
                FocusTarget::Control(zero_button),
                FocusTarget::Link(last),
            ]
        );

        let mouse_targets = LayoutBox {
            node: page.document.root,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            style: model::ComputedStyle::initial(),
            text: None,
            link: None,
            control: None,
            children: vec![
                LayoutBox {
                    node: skipped_link,
                    rect: Rect {
                        x: 10.0,
                        y: 10.0,
                        width: 80.0,
                        height: 20.0,
                    },
                    style: model::ComputedStyle::initial(),
                    text: None,
                    link: Some("#skip-link".into()),
                    control: None,
                    children: vec![],
                },
                LayoutBox {
                    node: skipped_button,
                    rect: Rect {
                        x: 10.0,
                        y: 40.0,
                        width: 80.0,
                        height: 20.0,
                    },
                    style: model::ComputedStyle::initial(),
                    text: None,
                    link: None,
                    control: Some(ControlKind::Button { disabled: false }),
                    children: vec![],
                },
            ],
        };
        assert_eq!(
            hit_link_target(&mouse_targets, 20.0, 15.0).map(|(id, _)| id),
            Some(skipped_link)
        );
        assert_eq!(
            hit_control(&mouse_targets, 20.0, 45.0).map(|control| control.node),
            Some(skipped_button)
        );
    }

    #[test]
    fn link_activation_dispatches_click_respects_prevention_and_scrolls_to_fragments() {
        let font = paint::load_default_font().unwrap();
        let mut page = Some(page_from_html(r#"<a id="go" href="/next">Next</a>"#, &font));
        let go = node_with_id(&page.as_ref().unwrap().document, "go");
        assert_eq!(
            activate_link(&mut page, go, &font),
            Some(LinkActivation::Navigate("http://example.test/next".into()))
        );

        let mut canceled = Some(page_from_html(
            r#"<a id="cancel" href="/blocked" onclick="this.setAttribute('seen','yes'); event.preventDefault()">Cancel</a>"#,
            &font,
        ));
        let cancel = node_with_id(&canceled.as_ref().unwrap().document, "cancel");
        assert_eq!(activate_link(&mut canceled, cancel, &font), None);
        assert_eq!(
            canceled.as_ref().unwrap().document.attr(cancel, "seen"),
            Some("yes")
        );

        let mut fragment = Some(page_from_html(
            r##"<a id="jump" href="#destination">Jump</a><div style="height:80px"></div><p id="destination">Destination</p>"##,
            &font,
        ));
        let jump = node_with_id(&fragment.as_ref().unwrap().document, "jump");
        assert!(matches!(
            activate_link(&mut fragment, jump, &font),
            Some(LinkActivation::ScrollTo(y)) if y > 0.0
        ));
    }

    #[test]
    fn focus_outline_draws_a_visible_scroll_adjusted_ring() {
        let mut frame = Frame::new(10, 10, 0x00ff_ffff);
        draw_focus_outline(
            &mut frame,
            Rect {
                x: 2.0,
                y: 5.0,
                width: 4.0,
                height: 3.0,
            },
            3.0,
        );
        assert_eq!(frame.pixels[2 + 2 * frame.width], 0x0048_7de8);
        assert_eq!(frame.pixels[5 + 3 * frame.width], 0x0048_7de8);
        assert_eq!(frame.pixels[3 + 3 * frame.width], 0x00ff_ffff);
    }

    #[test]
    fn overflow_clipping_limits_link_control_and_label_hit_testing() {
        let document = html::parse(
            r#"<div id="clip"><a href="/go">go</a><label for="cb">Check</label><input id="cb" type="checkbox"></div>"#,
        );
        let clip_id = document.elements_by_tag("div")[0];
        let link_id = document.elements_by_tag("a")[0];
        let label_id = document.elements_by_tag("label")[0];
        let control_id = document.elements_by_tag("input")[0];
        let target_rect = Rect {
            x: 10.0,
            y: 10.0,
            width: 30.0,
            height: 30.0,
        };
        let link = LayoutBox {
            node: link_id,
            rect: target_rect,
            style: model::ComputedStyle::initial(),
            text: Some("go".into()),
            link: Some("/go".into()),
            control: None,
            children: vec![],
        };
        let label = LayoutBox {
            node: label_id,
            rect: target_rect,
            style: model::ComputedStyle::initial(),
            text: Some("Check".into()),
            link: None,
            control: None,
            children: vec![],
        };
        let control = LayoutBox {
            node: control_id,
            rect: target_rect,
            style: model::ComputedStyle::initial(),
            text: None,
            link: None,
            control: Some(ControlKind::Checkbox {
                disabled: false,
                checked: false,
            }),
            children: vec![],
        };
        let mut clipper = LayoutBox {
            node: clip_id,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 20.0,
            },
            style: model::ComputedStyle::initial(),
            text: None,
            link: None,
            control: None,
            children: vec![link, label, control],
        };
        let root = LayoutBox {
            node: document.root,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 30.0,
            },
            style: model::ComputedStyle::initial(),
            text: None,
            link: None,
            control: None,
            children: vec![clipper.clone()],
        };

        clipper.style.overflow_x = Overflow::Clip;
        let clipped = LayoutBox {
            children: vec![clipper.clone()],
            ..root.clone()
        };
        assert_eq!(hit_link(&clipped, 15.0, 15.0).as_deref(), Some("/go"));
        assert_eq!(
            hit_control(&clipped, 15.0, 15.0).map(|node| node.node),
            Some(control_id)
        );
        assert_eq!(
            hit_label_control(&clipped, &clipped, &document, 15.0, 15.0),
            Some((label_id, control_id))
        );
        assert_eq!(hit_link(&clipped, 30.0, 15.0), None);
        assert_eq!(hit_control(&clipped, 30.0, 15.0), None);
        assert_eq!(
            hit_label_control(&clipped, &clipped, &document, 30.0, 15.0),
            None
        );
        assert_eq!(hit_link(&clipped, 15.0, 30.0).as_deref(), Some("/go"));
        assert_eq!(
            hit_control(&clipped, 15.0, 30.0).map(|node| node.node),
            Some(control_id)
        );
        assert_eq!(
            hit_label_control(&clipped, &clipped, &document, 15.0, 30.0),
            Some((label_id, control_id))
        );

        clipper.style.overflow_x = Overflow::Visible;
        clipper.style.overflow_y = Overflow::Clip;
        let y_clipped = LayoutBox {
            children: vec![clipper.clone()],
            ..root.clone()
        };
        assert_eq!(hit_link(&y_clipped, 15.0, 15.0).as_deref(), Some("/go"));
        assert_eq!(hit_link(&y_clipped, 15.0, 30.0), None);
        assert_eq!(hit_control(&y_clipped, 15.0, 30.0), None);
        assert_eq!(
            hit_label_control(&y_clipped, &y_clipped, &document, 15.0, 30.0),
            None
        );
        clipper.style.overflow_y = Overflow::Visible;
        let visible = LayoutBox {
            children: vec![clipper],
            ..root
        };
        assert_eq!(hit_link(&visible, 30.0, 30.0).as_deref(), Some("/go"));
        assert_eq!(
            hit_control(&visible, 30.0, 30.0).map(|node| node.node),
            Some(control_id)
        );
        assert_eq!(
            hit_label_control(&visible, &visible, &document, 30.0, 30.0),
            Some((label_id, control_id))
        );
    }
}
mod script;

#[cfg(test)]
mod js_integration_tests {
    use super::*;

    fn collect_layout_text(node: &LayoutBox, out: &mut String) {
        if let Some(text) = node.text.as_deref() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(text);
        }
        for child in &node.children {
            collect_layout_text(child, out);
        }
    }

    #[test]
    fn page_loader_decodes_legacy_html_charset_before_parsing() {
        let resource = LoadedResource {
            bytes: b"<meta charset=windows-1252><title>Caf\xe9</title><p>Price: \x80</p>".to_vec(),
            content_type: Some("text/html".into()),
            status: 200,
            final_url: "https://example.test/page".into(),
            redirect_count: 0,
        };
        let font = paint::load_default_font().unwrap();
        let page = load_page_from_resource(resource, 800.0, &font).unwrap();

        assert_eq!(page.title, "Café");
        assert_eq!(
            page.document.text_content(page.document.root),
            "CaféPrice: €"
        );
    }

    #[test]
    fn inline_script_mutation_reaches_title_dom_and_layout() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/script.html");
        let address = Url::from_file_path(&fixture).unwrap().to_string();
        let font = paint::load_default_font().unwrap();
        let page = load_page(&address, 800.0, &font).unwrap();

        assert_eq!(page.title, "Kiln inline script integration");
        let result = page.document.elements_by_tag("p")[0];
        assert_eq!(
            page.document.text_content(result),
            "Script changed the DOM before layout."
        );
        let mut rendered_text = String::new();
        collect_layout_text(&page.layout, &mut rendered_text);
        assert!(rendered_text.contains("Script changed the DOM before layout."));
        assert!(page.status.contains("1 JS action(s)"));
    }

    #[test]
    fn image_constructor_source_reaches_the_existing_image_loader() {
        let mut document = html::parse(
            r#"<script>
                const image = new Image(2, 2);
                image.src = "assets/sample.png";
                document.body.appendChild(image);
            </script>"#,
        );
        let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let base = Url::from_directory_path(std::fs::canonicalize(examples).unwrap()).unwrap();
        let mut script_context = script::PageScript::new_with_url(base.as_str()).unwrap();
        let report = script_context.run_inline_scripts(&mut document);
        let image_id = document.elements_by_tag("img")[0];
        let images = load_images(&document, base.as_str(), 800.0);

        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(matches!(images.get(&image_id), Some(Some(_))));
    }

    #[test]
    fn persistent_listener_mutation_reaches_relayout() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/forms.html");
        let address = Url::from_file_path(&fixture).unwrap().to_string();
        let font = paint::load_default_font().unwrap();
        let mut page = load_page(&address, 800.0, &font).unwrap();
        let button = page
            .document
            .elements_by_tag("button")
            .into_iter()
            .find(|&id| page.document.attr(id, "id") == Some("listener-counter"))
            .unwrap();
        let result = page
            .document
            .elements_by_tag("p")
            .into_iter()
            .find(|&id| page.document.attr(id, "id") == Some("listener-count"))
            .unwrap();

        let first = page
            .script_context
            .dispatch_event(&mut page.document, button, "click");
        assert_eq!(first.executed, 3, "{first:?}");
        assert!(first.errors.is_empty(), "{first:?}");
        relayout_page(&mut page, &font, 800.0);
        assert_eq!(page.document.text_content(result), "Listener clicks: 1");

        let second = page
            .script_context
            .dispatch_event(&mut page.document, button, "click");
        assert_eq!(second.executed, 3, "{second:?}");
        relayout_page(&mut page, &font, 800.0);
        let mut rendered_text = String::new();
        collect_layout_text(&page.layout, &mut rendered_text);
        assert!(rendered_text.contains("Listener clicks: 2"));
    }
}
